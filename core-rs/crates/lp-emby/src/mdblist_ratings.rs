//! MDBList 外部专业评分查询与 180 天磁盘/内存双级缓存（对齐 core/emby/mdblist_ratings.go）。

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use crate::client::url_enc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalRating {
    pub source: String,
    pub label: String,
    pub value: f64,
    pub text: String,
}

const MDBLIST_API_BASE: &str = "https://api.mdblist.com";
const MDBLIST_CACHE_TTL_SECS: i64 = 180 * 24 * 3600;
const MDBLIST_NEGATIVE_TTL_SECS: i64 = 24 * 3600;
const MDBLIST_MEM_MAX: usize = 256;

#[derive(Clone, Serialize, Deserialize)]
struct CacheEntry {
    ratings: Vec<ExternalRating>,
    fetched_at: i64,
    #[serde(default)]
    empty: bool,
}

struct MdbState {
    mem: HashMap<String, CacheEntry>,
    inflight: HashMap<String, Arc<Notify>>,
}

static STATE: OnceLock<Mutex<MdbState>> = OnceLock::new();
static KEY_CHANGED_AT: AtomicI64 = AtomicI64::new(0);
static HOOK_REGISTERED: OnceLock<()> = OnceLock::new();

fn state() -> &'static Mutex<MdbState> {
    HOOK_REGISTERED.get_or_init(|| {
        lp_secrets::register_api_keys_changed_hook(|| {
            KEY_CHANGED_AT.store(now_unix(), Ordering::Release);
            if let Some(m) = STATE.get() {
                if let Ok(mut g) = m.lock() {
                    g.mem.retain(|_, e| !e.empty);
                }
            }
        });
    });
    STATE.get_or_init(|| {
        Mutex::new(MdbState {
            mem: HashMap::new(),
            inflight: HashMap::new(),
        })
    })
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn normalize_media_type(t: &str) -> &'static str {
    match t.trim().to_ascii_lowercase().as_str() {
        "show" | "series" | "season" | "episode" | "tv" => "show",
        _ => "movie",
    }
}

fn disk_path(cache_key: &str) -> Option<PathBuf> {
    let root = lp_paths::meta_cache();
    if root.as_os_str().is_empty() {
        return None;
    }
    let safe = cache_key.replace(['/', '\\', ':', '|'], "_");
    Some(root.join("mdblist-ratings").join(format!("{safe}.json")))
}

fn put_mem_locked(mem: &mut HashMap<String, CacheEntry>, key: String, entry: CacheEntry) {
    if mem.len() >= MDBLIST_MEM_MAX {
        let drop_keys: Vec<String> = mem.keys().take(MDBLIST_MEM_MAX / 4).cloned().collect();
        for k in drop_keys {
            mem.remove(&k);
        }
    }
    mem.insert(key, entry);
}

fn read_cache(cache_key: &str) -> Option<Vec<ExternalRating>> {
    let now = now_unix();
    let changed_at = KEY_CHANGED_AT.load(Ordering::Acquire);
    {
        let g = state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = g.mem.get(cache_key) {
            let ttl = if e.empty {
                MDBLIST_NEGATIVE_TTL_SECS
            } else {
                MDBLIST_CACHE_TTL_SECS
            };
            if (!e.empty || e.fetched_at >= changed_at) && now - e.fetched_at < ttl {
                return Some(e.ratings.clone());
            }
        }
    }
    let p = disk_path(cache_key)?;
    let raw = fs::read(&p).ok()?;
    let e: CacheEntry = serde_json::from_slice(&raw).ok()?;
    if e.fetched_at <= 0 || (e.empty && e.fetched_at < changed_at) {
        return None;
    }
    let ttl = if e.empty {
        MDBLIST_NEGATIVE_TTL_SECS
    } else {
        MDBLIST_CACHE_TTL_SECS
    };
    if now - e.fetched_at >= ttl {
        return None;
    }
    let out = e.ratings.clone();
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    put_mem_locked(&mut g.mem, cache_key.to_string(), e);
    Some(out)
}

fn write_cache(cache_key: &str, ratings: &[ExternalRating]) {
    let e = CacheEntry {
        ratings: ratings.to_vec(),
        fetched_at: now_unix(),
        empty: ratings.is_empty(),
    };
    {
        let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
        put_mem_locked(&mut g.mem, cache_key.to_string(), e.clone());
    }
    if let Some(p) = disk_path(cache_key) {
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(b) = serde_json::to_vec(&e) {
            let _ = fs::write(p, b);
        }
    }
}

pub fn parse_mdblist_ratings(body: &[u8]) -> Vec<ExternalRating> {
    #[derive(Deserialize)]
    struct RawResp {
        #[serde(default)]
        ratings: Vec<RawR>,
    }
    #[derive(Deserialize)]
    struct RawR {
        #[serde(default)]
        source: String,
        value: Option<f64>,
    }
    let Ok(raw) = serde_json::from_slice::<RawResp>(body) else {
        return Vec::new();
    };
    let mut by_src: HashMap<&'static str, ExternalRating> = HashMap::new();
    for r in raw.ratings {
        let Some(v) = r.value else { continue };
        if v <= 0.0 {
            continue;
        }
        match r.source.trim().to_ascii_lowercase().as_str() {
            "imdb" => {
                by_src.insert(
                    "imdb",
                    ExternalRating {
                        source: "imdb".into(),
                        label: "IMDb".into(),
                        value: v,
                        text: format!("{v:.1}"),
                    },
                );
            }
            "trakt" => {
                let d = if v > 10.0 { v / 10.0 } else { v };
                by_src.insert(
                    "trakt",
                    ExternalRating {
                        source: "trakt".into(),
                        label: "Trakt".into(),
                        value: d,
                        text: format!("{d:.1}"),
                    },
                );
            }
            "tomatoes" | "rottentomatoes" => {
                by_src.insert(
                    "tomatoes",
                    ExternalRating {
                        source: "tomatoes".into(),
                        label: "烂番茄".into(),
                        value: v,
                        text: format!("{v:.0}%"),
                    },
                );
            }
            "popcorn" | "tomatoesaudience" => {
                by_src.insert(
                    "popcorn",
                    ExternalRating {
                        source: "popcorn".into(),
                        label: "爆米花".into(),
                        value: v,
                        text: format!("{v:.0}%"),
                    },
                );
            }
            "tmdb" => {
                let d = if v > 10.0 { v / 10.0 } else { v };
                by_src.insert(
                    "tmdb",
                    ExternalRating {
                        source: "tmdb".into(),
                        label: "TMDB".into(),
                        value: d,
                        text: format!("{d:.1}"),
                    },
                );
            }
            "myanimelist" => {
                by_src.insert(
                    "mal",
                    ExternalRating {
                        source: "mal".into(),
                        label: "MAL".into(),
                        value: v,
                        text: format!("{v:.1}"),
                    },
                );
            }
            _ => {}
        }
    }
    let mut out = Vec::with_capacity(4);
    for k in ["imdb", "trakt", "tomatoes", "popcorn", "tmdb", "mal"] {
        if let Some(item) = by_src.remove(k) {
            out.push(item);
            if out.len() >= 4 {
                break;
            }
        }
    }
    out
}

pub fn fetch_external_ratings(media_type: &str, tmdb_id: &str, imdb_id: &str) -> Vec<ExternalRating> {
    let tmdb_id = tmdb_id.trim();
    let imdb_id = imdb_id.trim();
    if tmdb_id.is_empty() && imdb_id.is_empty() {
        return Vec::new();
    }
    let key = lp_secrets::mdblist_key();
    if key.trim().is_empty() {
        return Vec::new();
    }
    let mt = normalize_media_type(media_type);
    let cache_key = if !tmdb_id.is_empty() {
        format!("{mt}_tmdb_{tmdb_id}")
    } else {
        format!("{mt}_imdb_{imdb_id}")
    };
    if let Some(hit) = read_cache(&cache_key) {
        return hit;
    }

    let req_url = if !tmdb_id.is_empty() {
        format!(
            "{MDBLIST_API_BASE}/tmdb/{mt}/{}?apikey={}",
            url_enc(tmdb_id),
            url_enc(key.trim())
        )
    } else {
        format!(
            "{MDBLIST_API_BASE}/?apikey={}&i={}",
            url_enc(key.trim()),
            url_enc(imdb_id)
        )
    };

    lp_httpx::runtime().block_on(async move {
        let notify = loop {
            let waiter = {
                let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
                if let Some(n) = g.inflight.get(&cache_key) {
                    let n_arc = Arc::clone(n);
                    Some((Arc::clone(&n_arc), n_arc.notified_owned()))
                } else {
                    let n = Arc::new(Notify::new());
                    g.inflight.insert(cache_key.clone(), Arc::clone(&n));
                    break n;
                }
            };
            if let Some((n, fut)) = waiter {
                let mut fut = std::pin::pin!(fut);
                fut.as_mut().enable();
                let still_inflight = state()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .inflight
                    .get(&cache_key)
                    .is_some_and(|cur| Arc::ptr_eq(cur, &n));
                if still_inflight {
                    fut.await;
                }
                if let Some(hit) = read_cache(&cache_key) {
                    return hit;
                }
            }
        };

        struct InflightGuard {
            key: String,
            notify: Arc<Notify>,
        }
        impl Drop for InflightGuard {
            fn drop(&mut self) {
                {
                    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
                    g.inflight.remove(&self.key);
                }
                self.notify.notify_waiters();
            }
        }
        let _guard = InflightGuard {
            key: cache_key.clone(),
            notify,
        };

        let result = async {
            if let Some(hit) = read_cache(&cache_key) {
                return hit;
            }
            let client = lp_httpx::client_for_url(lp_httpx::Lane::Api, &req_url);
            let Ok(resp) = client
                .get(&req_url)
                .timeout(Duration::from_secs(6))
                .header("User-Agent", lp_httpx::ua())
                .send()
                .await
            else {
                return Vec::new();
            };
            let status = resp.status().as_u16();
            if status == 404 {
                write_cache(&cache_key, &[]);
                return Vec::new();
            }
            if !(200..300).contains(&status) {
                lp_bus::logf(
                    "warn",
                    &format!("mdblist 评分查询失败: HTTP {status} ({cache_key})"),
                );
                return Vec::new();
            }
            let Ok(bytes) = resp.bytes().await else {
                return Vec::new();
            };
            let parsed = parse_mdblist_ratings(&bytes);
            write_cache(&cache_key, &parsed);
            parsed
        }
        .await;

        result
    })
}
