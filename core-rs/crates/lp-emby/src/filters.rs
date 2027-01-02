//! 媒体库筛选分面与 5 分钟缓存（对齐 core/emby/filters.go）。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::client::{EmbyClient, url_enc};
use crate::httperr::EmbyError;
use crate::ratelimit::is_rate_limited;
use crate::types::Session;

#[derive(Debug, Clone, Default, Serialize)]
pub struct Filters {
    pub genres: Vec<String>,
    pub tags: Vec<String>,
    pub years: Vec<i64>,
    pub studios: Vec<String>,
    pub official_ratings: Vec<String>,
}

struct FilterEntry {
    val: Filters,
    exp: Instant,
}

const FILTER_CACHE_TTL: Duration = Duration::from_secs(5 * 60);

static FILTER_CACHE: OnceLock<Mutex<HashMap<String, FilterEntry>>> = OnceLock::new();

fn filter_cache() -> &'static Mutex<HashMap<String, FilterEntry>> {
    FILTER_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

impl EmbyClient {
    pub fn filters_of(&self, s: &Session, parent_id: &str) -> Result<Filters, EmbyError> {
        let key = format!("{}|{}|{parent_id}", s.server, s.user_id);
        {
            let g = filter_cache().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(e) = g.get(&key) {
                if Instant::now() < e.exp {
                    return Ok(e.val.clone());
                }
            }
        }
        let mut out = Filters::default();
        if is_rate_limited(&s.server) {
            return Ok(out);
        }

        // 限制并发度，避免瞬发请求触发反代 429
        let c1 = self.clone();
        let c2 = self.clone();
        let s1 = s.clone();
        let s2 = s.clone();
        let p1 = parent_id.to_string();
        let p2 = parent_id.to_string();

        let h1 = std::thread::spawn(move || {
            let genres = if is_rate_limited(&s1.server) {
                Vec::new()
            } else {
                c1.facet(&s1, "Genres", &p1)
            };
            let tags = if is_rate_limited(&s1.server) {
                Vec::new()
            } else {
                c1.facet(&s1, "Tags", &p1)
            };
            let years = if is_rate_limited(&s1.server) {
                Vec::new()
            } else {
                c1.year_range(&s1, &p1)
            };
            (genres, tags, years)
        });
        let h2 = std::thread::spawn(move || {
            let studios = if is_rate_limited(&s2.server) {
                Vec::new()
            } else {
                c2.facet(&s2, "Studios", &p2)
            };
            let ratings = if is_rate_limited(&s2.server) {
                Vec::new()
            } else {
                c2.facet(&s2, "OfficialRatings", &p2)
            };
            (studios, ratings)
        });

        if let Ok((g, t, y)) = h1.join() {
            out.genres = g;
            out.tags = t;
            out.years = y;
        }
        if let Ok((st, or)) = h2.join() {
            out.studios = st;
            out.official_ratings = or;
        }
        if out.genres.is_empty() && !is_rate_limited(&s.server) {
            out.genres = crate::zspace::fallback_genres(self, s, parent_id);
        }

        if !is_rate_limited(&s.server)
            && (!out.genres.is_empty()
                || !out.tags.is_empty()
                || !out.studios.is_empty()
                || !out.years.is_empty()
                || !out.official_ratings.is_empty())
        {
            filter_cache()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    key,
                    FilterEntry {
                        val: out.clone(),
                        exp: Instant::now() + FILTER_CACHE_TTL,
                    },
                );
        }
        Ok(out)
    }

    fn facet(&self, s: &Session, endpoint: &str, parent_id: &str) -> Vec<String> {
        let u = format!(
            "{}/{endpoint}?UserId={}&ParentId={}&Recursive=true",
            s.server,
            url_enc(&s.user_id),
            url_enc(parent_id)
        );
        let Ok(b) = self.get_bytes(s, &u) else {
            return Vec::new();
        };
        #[derive(Deserialize)]
        struct Wrap {
            #[serde(rename = "Items", default, deserialize_with = "lp_config::de_null_default")]
            items: Vec<NameOnly>,
        }
        #[derive(Deserialize)]
        struct NameOnly {
            #[serde(rename = "Name", default, deserialize_with = "lp_config::de_null_default")]
            name: String,
        }
        serde_json::from_slice::<Wrap>(&b)
            .map(|w| {
                w.items
                    .into_iter()
                    .map(|i| i.name)
                    .filter(|n| !n.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn year_range(&self, s: &Session, parent_id: &str) -> Vec<i64> {
        let probe = |order: &str| -> Option<i64> {
            let u = format!(
                "{}/Users/{}/Items?ParentId={}&Recursive=true&IncludeItemTypes=Movie,Series&SortBy=ProductionYear&SortOrder={order}&Limit=1&Fields=ProductionYear",
                s.server,
                url_enc(&s.user_id),
                url_enc(parent_id)
            );
            let items = self.fetch_items(s, &u).ok()?;
            items.first().and_then(|i| i.year)
        };
        let newest = probe("Descending");
        let oldest = probe("Ascending");
        match (newest, oldest) {
            (Some(n), Some(o)) if n >= o => (o..=n).rev().collect(),
            _ => Vec::new(),
        }
    }
}
