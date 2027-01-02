//! 媒体库视图、网格筛选、首页轨道、收藏排序、合集与按 TMDB 查询（对齐 core/emby/lists.go & bytmdb.go）。

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::client::{CARD_FIELDS, EmbyClient, HISTORY_FIELDS, filter_blocked, provider_of, url_enc};
use crate::httperr::EmbyError;
use crate::ratelimit::{cooldown_err, is_rate_limited, rate_limit_remaining};
use crate::types::{Item, Page, RawItem, Session, from_raw};

pub const SERVER_PAGE_CAP: usize = 90;

pub fn clamp_limit(limit: usize, def: usize) -> usize {
    let mut l = if limit == 0 { def } else { limit };
    if l == 0 || l > SERVER_PAGE_CAP {
        l = SERVER_PAGE_CAP;
    }
    l
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ItemQuery {
    pub limit: Option<usize>,
    pub start_index: Option<usize>,
    pub sort_by: Option<String>,
    pub sort_order: Option<String>,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub studios: Vec<String>,
    #[serde(default)]
    pub studio_ids: Vec<String>,
    #[serde(default)]
    pub years: Vec<i64>,
    pub rating_min: Option<f64>,
    pub rating_max: Option<f64>,
    pub played: Option<bool>,
}

fn any_fold(want: &[String], have: &[String]) -> bool {
    if want.is_empty() {
        return true;
    }
    want.iter()
        .any(|w| have.iter().any(|h| w.eq_ignore_ascii_case(h)))
}

impl ItemQuery {
    pub(crate) fn needs_local_filter(&self) -> bool {
        !self.genres.is_empty()
            || !self.tags.is_empty()
            || !self.studios.is_empty()
            || !self.years.is_empty()
            || self.rating_min.is_some()
            || self.rating_max.is_some()
            || self.played.is_some()
    }

    pub(crate) fn matches(&self, it: &Item) -> bool {
        if !any_fold(&self.genres, &it.genres) {
            return false;
        }
        if !any_fold(&self.tags, &it.tags) {
            return false;
        }
        if !self.studios.is_empty() {
            let names: Vec<String> = it.studios.iter().map(|s| s.name.clone()).collect();
            if !any_fold(&self.studios, &names) {
                return false;
            }
        }
        if !self.years.is_empty() {
            let hit = it.year.map(|y| self.years.contains(&y)).unwrap_or(false);
            if !hit {
                return false;
            }
        }
        if let Some(min) = self.rating_min {
            if it.rating.map(|r| r < min).unwrap_or(true) {
                return false;
            }
        }
        if let Some(max) = self.rating_max {
            if it.rating.map(|r| r > max).unwrap_or(true) {
                return false;
            }
        }
        if let Some(pl) = self.played {
            if it.played != pl {
                return false;
            }
        }
        true
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CollectionItems {
    pub movies: Vec<Item>,
    pub series: Vec<Item>,
    pub others: Vec<Item>,
}

pub const FAVORITE_SORTS: &[&str] = &["更新时间", "名称", "评分", "年份"];

fn sort_key(it: &Item) -> &str {
    match it.sort_name.as_deref() {
        Some(s) if !s.is_empty() => s,
        _ => &it.name,
    }
}

pub fn sort_favorites(items: &mut [Item], by: &str) {
    match by {
        "名称" => items.sort_by(|a, b| sort_key(a).cmp(sort_key(b))),
        "评分" => items.sort_by(|a, b| {
            let fa = a.rating.unwrap_or(-1.0);
            let fb = b.rating.unwrap_or(-1.0);
            fb.partial_cmp(&fa).unwrap_or(std::cmp::Ordering::Equal)
        }),
        "年份" => items.sort_by(|a, b| b.year.unwrap_or(-1).cmp(&a.year.unwrap_or(-1))),
        _ => items.sort_by(|a, b| {
            let sa = a.date_updated.as_deref().unwrap_or("");
            let sb = b.date_updated.as_deref().unwrap_or("");
            sb.cmp(sa)
        }),
    }
}

pub fn sort_favorites_by(items: &mut [Item], by: &str, order: &str) {
    if !matches!(by, "name" | "updated" | "rating") {
        return;
    }
    let desc = order == "desc" || (order.is_empty() && by != "name");
    items.sort_by(|a, b| {
        let (ha, hb) = match by {
            "name" => (!sort_key(a).is_empty(), !sort_key(b).is_empty()),
            "updated" => (
                !a.date_updated.as_deref().unwrap_or("").is_empty(),
                !b.date_updated.as_deref().unwrap_or("").is_empty(),
            ),
            "rating" => (a.rating.is_some(), b.rating.is_some()),
            _ => (true, true),
        };
        if ha != hb {
            return if ha {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            };
        }
        if !ha {
            return std::cmp::Ordering::Equal;
        }
        let ord = match by {
            "name" => sort_key(a).cmp(sort_key(b)),
            "updated" => a
                .date_updated
                .as_deref()
                .unwrap_or("")
                .cmp(b.date_updated.as_deref().unwrap_or("")),
            "rating" => a
                .rating
                .unwrap_or(-1.0)
                .partial_cmp(&b.rating.unwrap_or(-1.0))
                .unwrap_or(std::cmp::Ordering::Equal),
            _ => std::cmp::Ordering::Equal,
        };
        if desc { ord.reverse() } else { ord }
    });
}

pub fn filter_blocked_libraries(items: Vec<Item>, include_blocked: bool) -> Vec<Item> {
    if include_blocked {
        return items;
    }
    items
        .into_iter()
        .filter(|it| !lp_blocklist::is_blocked_id(&it.id))
        .collect()
}

fn push_list(b: &mut String, key: &str, vals: &[String], sep: &str) {
    if vals.is_empty() {
        return;
    }
    let joined: Vec<String> = vals.iter().map(|v| url_enc(v)).collect();
    b.push('&');
    b.push_str(key);
    b.push('=');
    b.push_str(&joined.join(sep));
}

impl EmbyClient {
    pub(crate) fn fetch_all_paged(
        &self,
        s: &Session,
        base_url: &str,
        max: usize,
    ) -> Result<Vec<Item>, EmbyError> {
        let mut out = Vec::new();
        loop {
            if is_rate_limited(&s.server) {
                if !out.is_empty() {
                    return Ok(out);
                }
                return Err(cooldown_err(rate_limit_remaining(&s.server)));
            }
            let u = format!("{base_url}&StartIndex={}&Limit={SERVER_PAGE_CAP}", out.len());
            match self.fetch_items(s, &u) {
                Ok(page) => {
                    let got = page.len();
                    out.extend(page);
                    if got < SERVER_PAGE_CAP || out.len() >= max {
                        break;
                    }
                }
                Err(e) if !out.is_empty() && e.status_code() == 429 => return Ok(out),
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    pub fn views(&self, s: &Session) -> Result<Vec<Item>, EmbyError> {
        let u = format!("{}/Users/{}/Views", s.server, url_enc(&s.user_id));
        let mut items = self.fetch_page(s, &u)?.items;
        crate::zspace::augment_views(self, s, &mut items);
        Ok(items)
    }

    pub fn items(&self, s: &Session, parent_id: &str, q: &ItemQuery) -> Result<Page, EmbyError> {
        if parent_id == crate::zspace::VIRTUAL_BOXSETS_ID {
            return Ok(crate::zspace::list_virtual_boxsets(self, s, Some(q)));
        }
        let limit = clamp_limit(q.limit.unwrap_or(SERVER_PAGE_CAP), SERVER_PAGE_CAP);
        let sort_by = q
            .sort_by
            .as_deref()
            .filter(|v| !v.is_empty())
            .unwrap_or("SortName");
        let sort_order = q
            .sort_order
            .as_deref()
            .filter(|v| !v.is_empty())
            .unwrap_or("Ascending");

        let mut base = format!(
            "{}/Users/{}/Items?ParentId={}&Recursive=true&IncludeItemTypes=Movie,Series&Fields=PrimaryImageAspectRatio,Genres,Tags,Studios,ProductionYear,CommunityRating,MediaSources",
            s.server,
            url_enc(&s.user_id),
            url_enc(parent_id),
        );
        base.push_str(&format!(
            "&SortBy={}&SortOrder={}",
            url_enc(sort_by),
            url_enc(sort_order)
        ));
        push_list(&mut base, "Genres", &q.genres, "|");
        push_list(&mut base, "Tags", &q.tags, "|");
        push_list(&mut base, "Studios", &q.studios, "|");
        push_list(&mut base, "StudioIds", &q.studio_ids, ",");
        if !q.years.is_empty() {
            let ys: Vec<String> = q.years.iter().map(ToString::to_string).collect();
            base.push_str(&format!("&Years={}", ys.join(",")));
        }
        if let Some(min) = q.rating_min {
            base.push_str(&format!("&MinCommunityRating={min}"));
        }
        if let Some(pl) = q.played {
            base.push_str(&format!("&IsPlayed={pl}"));
        }

        let mut u = format!("{base}&Limit={limit}");
        if let Some(si) = q.start_index {
            u.push_str(&format!("&StartIndex={si}"));
        }

        let mut page = self.fetch_page(s, &u)?;
        if q.needs_local_filter() {
            let before = page.items.len();
            page.items.retain(|it| q.matches(it));
            if page.items.len() != before {
                page.total = page.items.len() as i64;
            }
        }
        crate::zspace::postprocess_library_page(self, s, parent_id, q, &base, &mut page);
        Ok(page)
    }

    pub fn latest(&self, s: &Session, parent_id: &str, limit: usize) -> Result<Vec<Item>, EmbyError> {
        let limit = clamp_limit(limit, 20);
        if parent_id == crate::zspace::VIRTUAL_BOXSETS_ID {
            return Ok(crate::zspace::latest_virtual_boxsets(self, s, limit));
        }
        let u = format!(
            "{}/Users/{}/Items/Latest?ParentId={}&GroupItems=true&Limit={limit}&Fields=PrimaryImageAspectRatio,MediaSources",
            s.server,
            url_enc(&s.user_id),
            url_enc(parent_id)
        );
        let b = self.get_bytes(s, &u)?;
        let raws: Vec<RawItem> =
            serde_json::from_slice(&b).map_err(|e| EmbyError::Parse(format!("解析失败: {e}")))?;
        let mut items = filter_blocked(raws.into_iter().map(from_raw).collect());
        crate::zspace::postprocess_latest(self, s, parent_id, &mut items, limit);
        Ok(items)
    }

    pub fn resume(&self, s: &Session, limit: usize) -> Result<Vec<Item>, EmbyError> {
        let limit = clamp_limit(limit, 20);
        let u = format!(
            "{}/Users/{}/Items/Resume?Limit={limit}&MediaTypes=Video&Recursive=true&Fields=PrimaryImageAspectRatio,MediaSources",
            s.server,
            url_enc(&s.user_id)
        );
        self.fetch_items(s, &u)
    }

    pub fn next_up(&self, s: &Session, limit: usize) -> Result<Vec<Item>, EmbyError> {
        let limit = clamp_limit(limit, 20);
        let u = format!(
            "{}/Shows/NextUp?UserId={}&Limit={limit}&Fields=PrimaryImageAspectRatio,Genres,ProductionYear,CommunityRating,MediaSources",
            s.server,
            url_enc(&s.user_id)
        );
        self.fetch_items(s, &u)
    }

    pub fn collections(&self, s: &Session) -> Result<Vec<Item>, EmbyError> {
        if crate::zspace::is_zspace(s) {
            return Ok(crate::zspace::list_virtual_boxsets(self, s, None).items);
        }
        let u = format!(
            "{}/Users/{}/Items?IncludeItemTypes=BoxSet&Recursive=true&SortBy=SortName&SortOrder=Ascending&Fields=PrimaryImageAspectRatio,Genres,ProductionYear,CommunityRating,MediaSources&Limit={SERVER_PAGE_CAP}",
            s.server,
            url_enc(&s.user_id)
        );
        self.fetch_items(s, &u)
    }

    pub fn favorites(&self, s: &Session) -> Result<Vec<Item>, EmbyError> {
        let base = format!(
            "{}/Users/{}/Items?Filters=IsFavorite&Recursive=true&IncludeItemTypes=Movie,Series,Episode&Fields=PrimaryImageAspectRatio,CommunityRating,DateCreated,DateLastMediaAdded,SortName,MediaSources",
            s.server,
            url_enc(&s.user_id)
        );
        let mut items = self.fetch_all_paged(s, &base, 2000)?;
        crate::zspace::enrich_series_items(self, s, &mut items);
        Ok(items)
    }

    pub fn collection(&self, s: &Session, boxset_id: &str) -> Result<CollectionItems, EmbyError> {
        let fields = "&Fields=PrimaryImageAspectRatio,Genres,ProductionYear,CommunityRating,MediaSources&SortBy=SortName&SortOrder=Ascending";
        let base = format!(
            "{}/Users/{}/Items?ParentId={}",
            s.server,
            url_enc(&s.user_id),
            url_enc(boxset_id)
        );
        let mut items = self.fetch_items(s, &format!("{base}{fields}&Limit={SERVER_PAGE_CAP}"))?;
        if items.is_empty() {
            items = self.fetch_items(
                s,
                &format!(
                    "{base}&Recursive=true&IncludeItemTypes=Movie,Series{fields}&Limit={SERVER_PAGE_CAP}"
                ),
            )?;
        }
        crate::zspace::postprocess_collection_items(self, s, boxset_id, &mut items);
        let mut movies = Vec::new();
        let mut series = Vec::new();
        let mut others = Vec::new();
        for it in items {
            match it.type_.as_str() {
                "Movie" => movies.push(it),
                "Series" => series.push(it),
                _ => others.push(it),
            }
        }
        Ok(CollectionItems {
            movies,
            series,
            others,
        })
    }

    pub fn by_tmdb(&self, s: &Session, typ: &str, ids: &[String]) -> Result<Vec<Item>, EmbyError> {
        let mut want = HashSet::new();
        let mut uniq = Vec::new();
        for id in ids {
            if !id.is_empty() && want.insert(id.clone()) {
                uniq.push(id.clone());
            }
        }
        let mut out = Vec::new();
        for chunk in uniq.chunks(20) {
            let keys: Vec<String> = chunk.iter().map(|id| format!("tmdb.{id}")).collect();
            let u = format!(
                "{}/Users/{}/Items?Recursive=true&IncludeItemTypes={}&AnyProviderIdEquals={}&Fields={CARD_FIELDS},{HISTORY_FIELDS}&Limit={SERVER_PAGE_CAP}",
                s.server,
                url_enc(&s.user_id),
                url_enc(typ),
                url_enc(&keys.join(",")),
            );
            let items = self.fetch_items(s, &u)?;
            for it in items {
                if it.type_ == typ && want.contains(&provider_of(&it.provider_ids, "Tmdb")) {
                    out.push(it);
                }
            }
        }
        Ok(out)
    }
}
