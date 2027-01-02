//! 条目详情、多 CD 分段电影、季列表、分集分页与演职员头像回退（对齐 core/emby/detail.go）。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::client::{EmbyClient, url_enc};
use crate::httperr::EmbyError;
use crate::lists::{SERVER_PAGE_CAP, clamp_limit};
use crate::tmdb_episodes::cache_providers_from_detail;
use crate::types::{Item, ItemsResponse, Named, Page, Session, any_id, from_raw};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub role: Option<String>,
    pub type_: String,
    pub has_primary: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub image_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeasonInfo {
    pub id: String,
    pub name: String,
    pub index_no: Option<i64>,
    pub child_count: i64,
    pub unplayed: i64,
    pub has_primary: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub poster_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ItemDetail {
    pub id: String,
    pub name: String,
    pub type_: String,
    pub overview: String,
    pub year: Option<i64>,
    pub genres: Vec<String>,
    pub rating: Option<f64>,
    pub runtime_secs: f64,
    pub resume_secs: f64,
    pub has_primary: bool,
    pub has_backdrop: bool,
    pub is_favorite: bool,
    pub played: bool,
    pub series_name: Option<String>,
    pub series_id: Option<String>,
    pub season_id: Option<String>,
    pub season_no: Option<i64>,
    pub episode_no: Option<i64>,
    pub official_rating: Option<String>,
    pub status: Option<String>,
    pub tagline: Option<String>,
    pub child_count: Option<i64>,
    pub bgm_id: Option<i64>,
    pub tags: Vec<String>,
    pub studios: Vec<Named>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trailer_url: Option<String>,
    pub children: Vec<Item>,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub part_count: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_parts: Vec<Item>,
    pub people: Vec<Person>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub poster_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub backdrop_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub logo_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmdb_id: Option<i64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub imdb_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub premiere_date: String,
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

static SERIES_BGM_TAB: OnceLock<Mutex<HashMap<String, Option<i64>>>> = OnceLock::new();
static SEASON_TO_SERIES: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn bgm_from_providers(j: &Value) -> Option<i64> {
    let obj = j["ProviderIds"].as_object()?;
    for (k, v) in obj {
        let lk = k.to_ascii_lowercase();
        if lk != "bangumi" && lk != "bgm" {
            continue;
        }
        if let Some(s) = v.as_str() {
            if let Ok(n) = s.trim().parse::<i64>() {
                if n > 0 {
                    return Some(n);
                }
            }
        }
    }
    None
}

fn provider_id_from_val(j: &Value, target: &str) -> String {
    let Some(obj) = j["ProviderIds"].as_object() else {
        return String::new();
    };
    for (k, v) in obj {
        if k.eq_ignore_ascii_case(target) {
            if let Some(s) = v.as_str() {
                let t = s.trim();
                if !t.is_empty() {
                    return t.to_string();
                }
            }
        }
    }
    String::new()
}

pub(crate) fn actor_fallback_image_url(
    server: &str,
    person_id: &str,
    name: &str,
    primary_tag: &str,
) -> String {
    if lp_net::actor_avatar::actor_avatar_source().trim().is_empty() {
        return String::new();
    }
    let name = name.trim();
    if name.is_empty() {
        return String::new();
    }
    let primary = if !person_id.trim().is_empty() && !primary_tag.trim().is_empty() {
        format!(
            "{}/Items/{}/Images/Primary?quality=90&tag={}",
            server.trim_end_matches('/'),
            url_enc(person_id),
            url_enc(primary_tag)
        )
    } else {
        String::new()
    };
    lp_net::actor_avatar::build_actor_avatar_url(name, &primary)
}

impl EmbyClient {
    fn series_bgm_id(&self, s: &Session, series_id: &str) -> Option<i64> {
        if series_id.is_empty() {
            return None;
        }
        let cache = SERIES_BGM_TAB.get_or_init(|| Mutex::new(HashMap::new()));
        if let Some(&v) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(series_id) {
            return v;
        }
        let u = format!(
            "{}/Users/{}/Items/{}?Fields=ProviderIds",
            s.server,
            url_enc(&s.user_id),
            url_enc(series_id)
        );
        let out = self
            .get_bytes(s, &u)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|j| bgm_from_providers(&j));
        let mut g = cache.lock().unwrap_or_else(|e| e.into_inner());
        if g.len() >= 2048 {
            let keys: Vec<String> = g.keys().take(512).cloned().collect();
            for k in keys {
                g.remove(&k);
            }
        }
        g.insert(series_id.to_string(), out);
        out
    }

    pub fn detail(&self, s: &Session, item_id: &str, with_children: bool) -> Result<ItemDetail, EmbyError> {
        let u = format!(
            "{}/Users/{}/Items/{}?Fields=Overview,Genres,Tags,Studios,ProductionYear,CommunityRating,PremiereDate,People,Taglines,OfficialRating,Status,ChildCount,PartCount,ProviderIds,OriginalTitle,Path,RemoteTrailers",
            s.server,
            url_enc(&s.user_id),
            url_enc(item_id)
        );
        let b = self.get_bytes(s, &u)?;
        let j: Value =
            serde_json::from_slice(&b).map_err(|e| EmbyError::Parse(format!("解析失败: {e}")))?;

        let typ = j["Type"].as_str().unwrap_or_default().to_string();
        let id = j["Id"]
            .as_str()
            .filter(|v| !v.is_empty())
            .unwrap_or(item_id)
            .to_string();
        if typ == "Series" {
            cache_providers_from_detail(s, &id, &j);
        }

        let children = if with_children && (typ == "Series" || typ == "Season") {
            self.episodes(s, item_id).unwrap_or_default()
        } else {
            Vec::new()
        };

        let genres: Vec<String> = j["Genres"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();

        let mut people = Vec::new();
        if let Some(arr) = j["People"].as_array() {
            for p in arr {
                let name = p["Name"].as_str().unwrap_or_default().to_string();
                if name.is_empty() {
                    continue;
                }
                let role = p["Role"]
                    .as_str()
                    .filter(|r| !r.is_empty())
                    .map(ToString::to_string);
                let ptype = p["Type"].as_str().unwrap_or_default().to_string();
                let primary_tag = p["PrimaryImageTag"].as_str().unwrap_or("");
                let pid = p["Id"].as_str().unwrap_or_default().to_string();
                let mut has_img = !primary_tag.is_empty();
                let mut img_url = String::new();
                if ptype.is_empty() || ptype.eq_ignore_ascii_case("Actor") {
                    img_url = actor_fallback_image_url(&s.server, &pid, &name, primary_tag);
                    if !img_url.is_empty() {
                        has_img = true;
                    }
                }
                people.push(Person {
                    id: pid,
                    name,
                    role,
                    type_: ptype,
                    has_primary: has_img,
                    image_url: img_url,
                });
            }
        }

        let ud = &j["UserData"];
        let has_backdrop = match &j["BackdropImageTags"] {
            Value::Array(a) => !a.is_empty(),
            Value::String(st) => !st.is_empty(),
            _ => false,
        };
        let has_primary = j["ImageTags"].as_object().map(|m| m.contains_key("Primary")).unwrap_or(false);
        let tagline = j["Taglines"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .map(ToString::to_string);

        let bgm_id = bgm_from_providers(&j).or_else(|| {
            let sid = j["SeriesId"].as_str().unwrap_or("");
            self.series_bgm_id(s, sid)
        });

        let file_name = j["Path"].as_str().filter(|p| !p.is_empty()).map(|raw| {
            let norm = raw.replace('\\', "/");
            norm.rsplit('/').next().unwrap_or(&norm).to_string()
        });

        let trailer_url = j["RemoteTrailers"].as_array().and_then(|arr| {
            arr.iter().find_map(|it| {
                let u = it["Url"].as_str()?.trim();
                if u.starts_with("http://") || u.starts_with("https://") {
                    Some(u.to_string())
                } else {
                    None
                }
            })
        });

        let mut part_count = j["PartCount"].as_i64().unwrap_or(0);
        let mut additional_parts = Vec::new();
        if part_count > 1 {
            if let Ok(extra) = self.additional_parts(s, &id) {
                if !extra.is_empty() {
                    let mut first = Item {
                        id: id.clone(),
                        name: j["Name"].as_str().unwrap_or_default().to_string(),
                        type_: typ.clone(),
                        episode_no: Some(1),
                        runtime_secs: j["RunTimeTicks"].as_i64().unwrap_or(0) as f64 / 1e7,
                        resume_secs: ud["PlaybackPositionTicks"].as_i64().unwrap_or(0) as f64 / 1e7,
                        played: ud["Played"].as_bool().unwrap_or(false),
                        has_primary,
                        ..Item::default()
                    };
                    if first.name.is_empty() {
                        first.name = "CD 1".into();
                    }
                    additional_parts.push(first);
                    for (idx, mut ep) in extra.into_iter().enumerate() {
                        let pno = (idx + 2) as i64;
                        ep.episode_no = Some(pno);
                        if ep.name.trim().is_empty() {
                            ep.name = format!("CD {pno}");
                        }
                        additional_parts.push(ep);
                    }
                    if (additional_parts.len() as i64) > part_count {
                        part_count = additional_parts.len() as i64;
                    }
                }
            }
        }

        let mut detail_name = j["Name"].as_str().unwrap_or_default().to_string();
        let mut detail_overview = j["Overview"].as_str().unwrap_or_default().to_string();
        let mut detail_poster_url = String::new();
        let detail_season_no = j["ParentIndexNumber"].as_i64();
        let detail_episode_no = j["IndexNumber"].as_i64();
        if typ == "Episode" {
            let sid = j["SeriesId"].as_str().unwrap_or("");
            self.enrich_single_episode_with_tmdb(
                s,
                sid,
                detail_season_no,
                detail_episode_no,
                &mut detail_name,
                &mut detail_overview,
                &mut detail_poster_url,
            );
        }

        let mut tmdb_str = provider_id_from_val(&j, "tmdb");
        let mut imdb_str = provider_id_from_val(&j, "imdb");
        if (typ == "Episode" || typ == "Season") && tmdb_str.is_empty() && imdb_str.is_empty() {
            if let Some(sid) = j["SeriesId"].as_str().filter(|v| !v.is_empty()) {
                let pm = self.series_providers(s, sid);
                for (k, v) in pm {
                    if k.eq_ignore_ascii_case("tmdb") && tmdb_str.is_empty() {
                        tmdb_str = v.trim().to_string();
                    } else if k.eq_ignore_ascii_case("imdb") && imdb_str.is_empty() {
                        imdb_str = v.trim().to_string();
                    }
                }
            }
        }
        let tmdb_id = tmdb_str.parse::<i64>().ok().filter(|&n| n > 0);
        let premiere_date = j["PremiereDate"]
            .as_str()
            .and_then(|pd| {
                let head: String = pd.chars().take(10).collect();
                (head.chars().count() >= 10).then(|| head.replace('-', "/"))
            })
            .unwrap_or_default();

        let tags: Vec<String> = j["Tags"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .filter(|x| !x.is_empty())
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();

        let studios: Vec<Named> = j["Studios"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| {
                        let nm = v["Name"].as_str().filter(|x| !x.is_empty())?.to_string();
                        Some(Named {
                            name: nm,
                            id: any_id(&v["Id"]),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        let mut detail_played = ud["Played"].as_bool().unwrap_or(false);
        let mut detail_child_count = j["ChildCount"].as_i64();
        crate::zspace::patch_item_detail(
            self,
            s,
            &id,
            &typ,
            &mut detail_child_count,
            &mut detail_played,
        );

        Ok(ItemDetail {
            id,
            name: detail_name,
            type_: typ,
            overview: detail_overview,
            year: j["ProductionYear"].as_i64(),
            genres,
            rating: j["CommunityRating"].as_f64(),
            runtime_secs: j["RunTimeTicks"].as_i64().unwrap_or(0) as f64 / 1e7,
            resume_secs: ud["PlaybackPositionTicks"].as_i64().unwrap_or(0) as f64 / 1e7,
            has_primary,
            has_backdrop,
            is_favorite: ud["IsFavorite"].as_bool().unwrap_or(false),
            played: detail_played,
            season_id: j["SeasonId"].as_str().map(ToString::to_string),
            series_name: j["SeriesName"].as_str().map(ToString::to_string),
            series_id: j["SeriesId"].as_str().map(ToString::to_string),
            season_no: detail_season_no,
            episode_no: detail_episode_no,
            bgm_id,
            official_rating: j["OfficialRating"]
                .as_str()
                .filter(|v| !v.is_empty())
                .map(ToString::to_string),
            status: j["Status"]
                .as_str()
                .filter(|v| !v.is_empty())
                .map(ToString::to_string),
            tagline,
            child_count: detail_child_count,
            tags,
            studios,
            original_title: j["OriginalTitle"]
                .as_str()
                .filter(|v| !v.is_empty())
                .map(ToString::to_string),
            file_name,
            trailer_url,
            children,
            part_count,
            additional_parts,
            people,
            poster_url: detail_poster_url,
            backdrop_url: String::new(),
            logo_url: String::new(),
            tmdb_id,
            imdb_id: imdb_str,
            premiere_date,
        })
    }

    fn additional_parts(&self, s: &Session, item_id: &str) -> Result<Vec<Item>, EmbyError> {
        let u = format!(
            "{}/Videos/{}/AdditionalParts?UserId={}&Fields=Overview,RunTimeTicks,UserData,ImageTags",
            s.server,
            url_enc(item_id),
            url_enc(&s.user_id)
        );
        let b = self.get_bytes(s, &u)?;
        let resp: ItemsResponse =
            serde_json::from_slice(&b).map_err(|e| EmbyError::Parse(e.to_string()))?;
        Ok(resp.items.into_iter().map(from_raw).collect())
    }

    pub fn seasons(&self, s: &Session, series_id: &str) -> Result<Vec<SeasonInfo>, EmbyError> {
        let std_u = format!(
            "{}/Shows/{}/Seasons?UserId={}&Fields=ChildCount",
            s.server,
            url_enc(series_id),
            url_enc(&s.user_id)
        );
        let b = match self.get_bytes(s, &std_u) {
            Ok(b) => b,
            Err(_) => {
                let fb = format!(
                    "{}/Users/{}/Items?ParentId={}&IncludeItemTypes=Season&SortBy=IndexNumber&SortOrder=Ascending&Fields=ChildCount&Limit={SERVER_PAGE_CAP}",
                    s.server,
                    url_enc(&s.user_id),
                    url_enc(series_id)
                );
                self.get_bytes(s, &fb)?
            }
        };
        let j: Value =
            serde_json::from_slice(&b).map_err(|e| EmbyError::Parse(format!("解析失败: {e}")))?;
        let mut out = Vec::new();
        if let Some(arr) = j["Items"].as_array() {
            let map = SEASON_TO_SERIES.get_or_init(|| Mutex::new(HashMap::new()));
            for m in arr {
                let typ = m["Type"].as_str().unwrap_or("");
                if !typ.is_empty() && typ != "Season" {
                    continue;
                }
                let sid = m["Id"].as_str().unwrap_or_default().to_string();
                if !sid.is_empty() && !series_id.is_empty() {
                    let mut g = map.lock().unwrap_or_else(|e| e.into_inner());
                    if g.len() >= 2048 {
                        g.clear();
                    }
                    g.insert(format!("{}|{sid}", s.server), series_id.to_string());
                }
                let has_img = m["ImageTags"]
                    .as_object()
                    .map(|t| t.contains_key("Primary"))
                    .unwrap_or(false);
                out.push(SeasonInfo {
                    id: sid,
                    name: m["Name"].as_str().unwrap_or_default().to_string(),
                    index_no: m["IndexNumber"].as_i64(),
                    child_count: m["ChildCount"].as_i64().unwrap_or(0),
                    unplayed: m["UserData"]["UnplayedItemCount"].as_i64().unwrap_or(0),
                    has_primary: has_img,
                    poster_url: String::new(),
                });
            }
        }
        crate::zspace::patch_seasons(self, s, series_id, &mut out);
        Ok(out)
    }

    pub fn season_episodes(
        &self,
        s: &Session,
        parent_id: &str,
        start_index: usize,
        limit: usize,
    ) -> Result<Page, EmbyError> {
        let limit = clamp_limit(limit, 60);
        let mapped = SEASON_TO_SERIES
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&format!("{}|{parent_id}", s.server))
            .cloned();

        let (series_id, is_season) = if let Some(v) = mapped {
            let is_s = !v.is_empty();
            (v, is_s)
        } else if let Some(rest) = parent_id.strip_prefix("season_") {
            (format!("collection_{rest}"), true)
        } else {
            (String::new(), false)
        };

        if is_season {
            let std_u = format!(
                "{}/Shows/{}/Episodes?UserId={}&SeasonId={}&Fields=PrimaryImageAspectRatio,Overview,PremiereDate&StartIndex={start_index}&Limit={limit}",
                s.server,
                url_enc(&series_id),
                url_enc(&s.user_id),
                url_enc(parent_id),
            );
            if let Ok(mut page) = self.fetch_page(s, &std_u) {
                if !page.items.is_empty() || page.total == 0 {
                    crate::zspace::patch_episodes_played(self, s, &series_id, &mut page.items);
                    self.enrich_episodes_with_tmdb(s, &series_id, &mut page.items);
                    return Ok(page);
                }
            }
        } else {
            let std_u = format!(
                "{}/Shows/{}/Episodes?UserId={}&Fields=PrimaryImageAspectRatio,Overview,PremiereDate&StartIndex={start_index}&Limit={limit}",
                s.server,
                url_enc(parent_id),
                url_enc(&s.user_id),
            );
            if let Ok(mut page) = self.fetch_page(s, &std_u) {
                if !page.items.is_empty() {
                    crate::zspace::patch_episodes_played(self, s, parent_id, &mut page.items);
                    self.enrich_episodes_with_tmdb(s, parent_id, &mut page.items);
                    return Ok(page);
                }
            }
        }

        let u = format!(
            "{}/Users/{}/Items?ParentId={}&IncludeItemTypes=Episode&Recursive=true&SortBy=ParentIndexNumber,IndexNumber&SortOrder=Ascending&Fields=PrimaryImageAspectRatio,Overview,PremiereDate&StartIndex={start_index}&Limit={limit}",
            s.server,
            url_enc(&s.user_id),
            url_enc(parent_id),
        );
        let mut page = self.fetch_page(s, &u)?;
        let enrich_sid = if !is_season && series_id.is_empty() {
            parent_id
        } else {
            &series_id
        };
        crate::zspace::patch_episodes_played(self, s, enrich_sid, &mut page.items);
        self.enrich_episodes_with_tmdb(s, enrich_sid, &mut page.items);
        Ok(page)
    }

    pub fn all_episodes(&self, s: &Session, series_id: &str) -> Result<Vec<Item>, EmbyError> {
        self.episodes(s, series_id)
    }

    fn episodes(&self, s: &Session, series_id: &str) -> Result<Vec<Item>, EmbyError> {
        let std_base = format!(
            "{}/Shows/{}/Episodes?UserId={}&Fields=PrimaryImageAspectRatio,MediaSources,Overview",
            s.server,
            url_enc(series_id),
            url_enc(&s.user_id)
        );
        if let Ok(mut items) = self.fetch_all_paged(s, &std_base, 3000) {
            if !items.is_empty() {
                crate::zspace::patch_episodes_played(self, s, series_id, &mut items);
                self.enrich_episodes_with_tmdb(s, series_id, &mut items);
                return Ok(items);
            }
        }
        let base = format!(
            "{}/Users/{}/Items?ParentId={}&IncludeItemTypes=Episode&Recursive=true&SortBy=ParentIndexNumber,IndexNumber&SortOrder=Ascending&Fields=PrimaryImageAspectRatio,MediaSources,Overview",
            s.server,
            url_enc(&s.user_id),
            url_enc(series_id)
        );
        let mut items = self.fetch_all_paged(s, &base, 3000)?;
        if !items.is_empty() {
            crate::zspace::patch_episodes_played(self, s, series_id, &mut items);
            self.enrich_episodes_with_tmdb(s, series_id, &mut items);
        }
        Ok(items)
    }
}
