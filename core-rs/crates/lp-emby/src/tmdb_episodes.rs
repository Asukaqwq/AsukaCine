//! TMDB 分集中文元数据与剧照补全（受 api_scope_mode 控制，180 天磁盘缓存，对齐 core/emby/tmdb_episodes.go）。

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::client::{EmbyClient, has_anime_provider, is_anime_genres, prov_cache, url_enc};
use crate::types::{Item, Session};

const TMDB_API_BASE: &str = "https://api.themoviedb.org/3";
const TMDB_STILL_BASE: &str = "https://image.tmdb.org/t/p/w500";
const TMDB_CACHE_TTL: Duration = Duration::from_secs(180 * 24 * 3600);
const TMDB_NEG_TTL: Duration = Duration::from_secs(5 * 60);
const TMDB_REQ_TIMEOUT: Duration = Duration::from_secs(5);
const TMDB_MEM_MAX: usize = 128;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SeasonSummary {
    season_number: i32,
    episode_count: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SeriesMeta {
    tmdb_id: String,
    seasons: Vec<SeasonSummary>,
    fetched_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EpMeta {
    episode_number: i32,
    #[serde(default)]
    name: String,
    #[serde(default)]
    overview: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    still_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SeasonCache {
    tmdb_id: String,
    season_no: i32,
    episodes: HashMap<i32, EpMeta>,
    fetched_at: i64,
}

#[derive(Clone)]
struct MemEntry<T> {
    val: Option<T>,
    fetched_at: Instant,
    failed: bool,
}

#[derive(Default)]
struct TmdbMem {
    series: HashMap<String, MemEntry<SeriesMeta>>,
    seasons: HashMap<String, MemEntry<SeasonCache>>,
}

static TMDB_MEM: OnceLock<Mutex<TmdbMem>> = OnceLock::new();
static HOOK_REG: OnceLock<()> = OnceLock::new();

fn mem() -> &'static Mutex<TmdbMem> {
    HOOK_REG.get_or_init(|| {
        lp_secrets::register_api_keys_changed_hook(|| {
            if let Some(m) = TMDB_MEM.get() {
                if let Ok(mut g) = m.lock() {
                    g.series.retain(|_, e| !e.failed);
                    g.seasons.retain(|_, e| !e.failed);
                }
            }
        });
    });
    TMDB_MEM.get_or_init(|| Mutex::new(TmdbMem::default()))
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn put_mem<T>(map: &mut HashMap<String, MemEntry<T>>, k: String, e: MemEntry<T>) {
    if map.len() >= TMDB_MEM_MAX {
        let drop_keys: Vec<String> = map.keys().take(TMDB_MEM_MAX / 4).cloned().collect();
        for dk in drop_keys {
            map.remove(&dk);
        }
    }
    map.insert(k, e);
}

fn is_placeholder_episode_name(name: &str) -> bool {
    static RE_DIGITS: OnceLock<Regex> = OnceLock::new();
    static RE_EXT: OnceLock<Regex> = OnceLock::new();
    static RE_PH: OnceLock<Regex> = OnceLock::new();

    let s = name.trim();
    if s.is_empty() {
        return true;
    }
    if RE_EXT
        .get_or_init(|| {
            Regex::new(r"(?i)\.(mp4|mkv|avi|mov|flv|wmv|ts|m2ts|webm|rmvb|mpg|mpeg|m4v)$").unwrap()
        })
        .is_match(s)
    {
        return true;
    }
    if RE_DIGITS
        .get_or_init(|| Regex::new(r"^[0-9]+$").unwrap())
        .is_match(s)
    {
        return true;
    }
    if RE_PH
        .get_or_init(|| Regex::new(r"(?i)^(s\d+\s*)?(e|ep|episode)\s*\d+$|^第\s*\d+\s*[集话話回]$").unwrap())
        .is_match(s)
    {
        return true;
    }
    !s.chars().any(char::is_alphabetic)
}

fn episode_needs_tmdb(name: &str, overview: &str) -> bool {
    overview.trim().is_empty() || is_placeholder_episode_name(name)
}

fn sanitize_token(s: &str) -> String {
    let out: String = s
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if out.is_empty() { "x".into() } else { out }
}

fn cache_dir() -> Option<PathBuf> {
    let root = lp_paths::meta_cache();
    if root.as_os_str().is_empty() {
        None
    } else {
        Some(root.join("tmdb-episodes"))
    }
}

fn read_disk<T: for<'de> Deserialize<'de>>(p: &PathBuf) -> Option<T> {
    let meta = fs::metadata(p).ok()?;
    let modified = meta.modified().ok()?;
    if modified.elapsed().ok()? > TMDB_CACHE_TTL {
        return None;
    }
    let b = fs::read(p).ok()?;
    serde_json::from_slice(&b).ok()
}

fn write_disk<T: Serialize>(p: &PathBuf, v: &T) {
    if let Some(parent) = p.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(b) = serde_json::to_vec(v) {
        let tmp = p.with_extension("json.tmp");
        if fs::write(&tmp, b).is_ok() {
            let _ = fs::rename(&tmp, p);
        }
    }
}

fn tmdb_get(path_and_query: &str, timeout: Duration) -> Option<Vec<u8>> {
    let key = lp_secrets::tmdb_key();
    if key.is_empty() {
        return None;
    }
    let mut url = format!("{TMDB_API_BASE}{path_and_query}");
    let bearer = if key.contains('.') {
        Some(format!("Bearer {key}"))
    } else {
        let sep = if url.contains('?') { '&' } else { '?' };
        url.push_str(&format!("{sep}api_key={}", url_enc(&key)));
        None
    };
    let client = lp_httpx::client_for_url(lp_httpx::Lane::Api, &url);
    lp_httpx::runtime().block_on(async move {
        let mut req = client.get(&url).timeout(timeout);
        if let Some(b) = bearer {
            req = req.header("Authorization", b);
        }
        let resp = req.send().await.ok()?;
        let code = resp.status().as_u16();
        if !(200..300).contains(&code) {
            return None;
        }
        resp.bytes().await.ok().map(|b| b.to_vec())
    })
}

fn get_series_meta(tmdb_id: &str, timeout: Duration) -> Option<SeriesMeta> {
    let id = tmdb_id.trim();
    if id.is_empty() {
        return None;
    }
    {
        let g = mem().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ent) = g.series.get(id) {
            let ttl = if ent.failed { TMDB_NEG_TTL } else { TMDB_CACHE_TTL };
            if ent.fetched_at.elapsed() < ttl {
                return ent.val.clone();
            }
        }
    }
    let disk_path = cache_dir().map(|d| d.join(format!("tv_{}.json", sanitize_token(id))));
    if let Some(ref p) = disk_path {
        if let Some(v) = read_disk::<SeriesMeta>(p) {
            put_mem(
                &mut mem().lock().unwrap_or_else(|e| e.into_inner()).series,
                id.to_string(),
                MemEntry {
                    val: Some(v.clone()),
                    fetched_at: Instant::now(),
                    failed: false,
                },
            );
            return Some(v);
        }
    }
    let Some(body) = tmdb_get(&format!("/tv/{}?language=zh-CN", url_enc(id)), timeout) else {
        put_mem(
            &mut mem().lock().unwrap_or_else(|e| e.into_inner()).series,
            id.to_string(),
            MemEntry {
                val: None,
                fetched_at: Instant::now(),
                failed: true,
            },
        );
        return None;
    };
    #[derive(Deserialize)]
    struct RawTv {
        #[serde(default)]
        seasons: Vec<SeasonSummary>,
    }
    let Ok(raw) = serde_json::from_slice::<RawTv>(&body) else {
        return None;
    };
    let mut regular: Vec<SeasonSummary> = raw
        .seasons
        .into_iter()
        .filter(|s| s.season_number > 0 && s.episode_count > 0)
        .collect();
    regular.sort_by_key(|s| s.season_number);
    let meta = SeriesMeta {
        tmdb_id: id.to_string(),
        seasons: regular,
        fetched_at: now_unix(),
    };
    put_mem(
        &mut mem().lock().unwrap_or_else(|e| e.into_inner()).series,
        id.to_string(),
        MemEntry {
            val: Some(meta.clone()),
            fetched_at: Instant::now(),
            failed: false,
        },
    );
    if let Some(ref p) = disk_path {
        write_disk(p, &meta);
    }
    Some(meta)
}

fn get_season_episodes(tmdb_id: &str, season_no: i32, timeout: Duration) -> Option<SeasonCache> {
    let id = tmdb_id.trim();
    if id.is_empty() || season_no < 0 {
        return None;
    }
    let key = format!("{id}|{season_no}");
    {
        let g = mem().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ent) = g.seasons.get(&key) {
            let ttl = if ent.failed { TMDB_NEG_TTL } else { TMDB_CACHE_TTL };
            if ent.fetched_at.elapsed() < ttl {
                return ent.val.clone();
            }
        }
    }
    let disk_path =
        cache_dir().map(|d| d.join(format!("tv_{}_s{season_no}_v2.json", sanitize_token(id))));
    if let Some(ref p) = disk_path {
        if let Some(v) = read_disk::<SeasonCache>(p) {
            put_mem(
                &mut mem().lock().unwrap_or_else(|e| e.into_inner()).seasons,
                key,
                MemEntry {
                    val: Some(v.clone()),
                    fetched_at: Instant::now(),
                    failed: false,
                },
            );
            return Some(v);
        }
    }
    let Some(body) = tmdb_get(
        &format!("/tv/{}/season/{season_no}?language=zh-CN", url_enc(id)),
        timeout,
    ) else {
        put_mem(
            &mut mem().lock().unwrap_or_else(|e| e.into_inner()).seasons,
            key,
            MemEntry {
                val: None,
                fetched_at: Instant::now(),
                failed: true,
            },
        );
        return None;
    };
    #[derive(Deserialize)]
    struct RawSeason {
        #[serde(default)]
        episodes: Vec<EpMeta>,
    }
    let Ok(raw) = serde_json::from_slice::<RawSeason>(&body) else {
        return None;
    };
    let mut episodes = HashMap::with_capacity(raw.episodes.len());
    for mut ep in raw.episodes {
        ep.name = ep.name.trim().to_string();
        ep.overview = ep.overview.trim().to_string();
        ep.still_path = ep.still_path.trim().to_string();
        episodes.insert(ep.episode_number, ep);
    }
    let sc = SeasonCache {
        tmdb_id: id.to_string(),
        season_no,
        episodes,
        fetched_at: now_unix(),
    };
    put_mem(
        &mut mem().lock().unwrap_or_else(|e| e.into_inner()).seasons,
        key,
        MemEntry {
            val: Some(sc.clone()),
            fetched_at: Instant::now(),
            failed: false,
        },
    );
    if let Some(ref p) = disk_path {
        write_disk(p, &sc);
    }
    Some(sc)
}

fn map_to_tmdb_season_episode(meta: Option<&SeriesMeta>, mut local_s: i32, local_e: i32) -> Option<(i32, i32)> {
    if local_e <= 0 {
        return None;
    }
    if local_s == 0 {
        return Some((0, local_e));
    }
    if local_s < 0 {
        local_s = 1;
    }
    let Some(m) = meta else {
        return Some((local_s, local_e));
    };
    if m.seasons.is_empty() {
        return Some((local_s, local_e));
    }
    if m.seasons
        .iter()
        .any(|s| s.season_number == local_s && local_e <= s.episode_count)
    {
        return Some((local_s, local_e));
    }
    if local_s == 1 {
        let mut rem = local_e;
        for s in &m.seasons {
            if rem <= s.episode_count {
                return Some((s.season_number, rem));
            }
            rem -= s.episode_count;
        }
    }
    Some((local_s, local_e))
}

pub fn resolve_tmdb_season_episode(tmdb_id: &str, local_s: i32, local_e: i32) -> (i32, i32) {
    if local_e <= 0 || tmdb_id.trim().is_empty() || !lp_secrets::tmdb_configured() {
        return (local_s, local_e);
    }
    let meta = get_series_meta(tmdb_id, TMDB_REQ_TIMEOUT);
    map_to_tmdb_season_episode(meta.as_ref(), local_s, local_e).unwrap_or((local_s, local_e))
}

pub(crate) fn cache_providers_from_detail(s: &Session, series_id: &str, j: &Value) {
    if series_id.is_empty() {
        return;
    }
    let key = format!("{}|{series_id}", s.server);
    let mut m = HashMap::new();
    if let Some(obj) = j["ProviderIds"].as_object() {
        for (k, v) in obj {
            if let Some(sv) = v.as_str() {
                let t = sv.trim();
                if !t.is_empty() {
                    m.insert(k.clone(), t.to_string());
                }
            }
        }
    }
    let genres: Vec<String> = j["Genres"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|x| !x.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    let is_anime = is_anime_genres(&genres) || has_anime_provider(&m);
    let mut g = prov_cache().lock().unwrap_or_else(|e| e.into_inner());
    if !m.is_empty() {
        g.prov.insert(key.clone(), m);
    }
    if !genres.is_empty() || is_anime {
        g.anime.insert(key, is_anime);
    }
}

impl EmbyClient {
    pub(crate) fn enrich_episodes_with_tmdb(
        &self,
        s: &Session,
        series_id: &str,
        items: &mut [Item],
    ) {
        if items.is_empty() || !lp_secrets::tmdb_configured() {
            return;
        }
        if !lp_config::current().api_enabled_for(&s.server) {
            return;
        }
        let mut need_idx = Vec::new();
        for (i, it) in items.iter().enumerate() {
            if !it.type_.is_empty() && it.type_ != "Episode" {
                continue;
            }
            if it.episode_no.unwrap_or(0) <= 0 {
                continue;
            }
            if episode_needs_tmdb(&it.name, &it.overview) {
                need_idx.push(i);
            }
        }
        if need_idx.is_empty() {
            return;
        }
        let mut sid = series_id.to_string();
        if sid.is_empty() {
            for &idx in &need_idx {
                if let Some(ref s0) = items[idx].series_id {
                    if !s0.is_empty() {
                        sid = s0.clone();
                        break;
                    }
                }
            }
        }
        if sid.is_empty() {
            return;
        }
        let Some(tmdb_id) = self.series_tmdb_id(s, &sid) else {
            return;
        };
        let budget = Duration::from_millis(1500);
        let meta = get_series_meta(&tmdb_id, budget);
        let mut targets = Vec::with_capacity(need_idx.len());
        let mut needed_seasons = BTreeSet::new();
        for idx in need_idx {
            let it = &items[idx];
            let ls = it.season_no.unwrap_or(1) as i32;
            let le = it.episode_no.unwrap_or(0) as i32;
            if let Some((ts, te)) = map_to_tmdb_season_episode(meta.as_ref(), ls, le) {
                targets.push((idx, ts, te));
                needed_seasons.insert(ts);
            }
        }
        let mut season_data = HashMap::new();
        for sn in needed_seasons {
            if let Some(sc) = get_season_episodes(&tmdb_id, sn, budget) {
                season_data.insert(sn, sc);
            }
        }
        for (idx, ts, te) in targets {
            let Some(sc) = season_data.get(&ts) else {
                continue;
            };
            let Some(ep) = sc.episodes.get(&te) else {
                continue;
            };
            let it = &mut items[idx];
            if it.overview.trim().is_empty() && !ep.overview.is_empty() {
                it.overview = ep.overview.clone();
            }
            if is_placeholder_episode_name(&it.name) && !ep.name.is_empty() {
                it.name = ep.name.clone();
            }
            if it.poster_url.trim().is_empty() && !ep.still_path.is_empty() {
                it.poster_url = format!("{TMDB_STILL_BASE}{}", ep.still_path);
            }
        }
    }

    pub(crate) fn enrich_single_episode_with_tmdb(
        &self,
        s: &Session,
        series_id: &str,
        season_no: Option<i64>,
        ep_no: Option<i64>,
        name: &mut String,
        overview: &mut String,
        poster_url: &mut String,
    ) {
        if !lp_secrets::tmdb_configured() || series_id.is_empty() || ep_no.unwrap_or(0) <= 0 {
            return;
        }
        if !lp_config::current().api_enabled_for(&s.server) {
            return;
        }
        if !episode_needs_tmdb(name, overview) {
            return;
        }
        let Some(tmdb_id) = self.series_tmdb_id(s, series_id) else {
            return;
        };
        let meta = get_series_meta(&tmdb_id, TMDB_REQ_TIMEOUT);
        let ls = season_no.unwrap_or(1) as i32;
        let le = ep_no.unwrap_or(0) as i32;
        let Some((ts, te)) = map_to_tmdb_season_episode(meta.as_ref(), ls, le) else {
            return;
        };
        let Some(sc) = get_season_episodes(&tmdb_id, ts, TMDB_REQ_TIMEOUT) else {
            return;
        };
        let Some(ep) = sc.episodes.get(&te) else {
            return;
        };
        if overview.trim().is_empty() && !ep.overview.is_empty() {
            *overview = ep.overview.clone();
        }
        if is_placeholder_episode_name(name) && !ep.name.is_empty() {
            *name = ep.name.clone();
        }
        if poster_url.trim().is_empty() && !ep.still_path.is_empty() {
            *poster_url = format!("{TMDB_STILL_BASE}{}", ep.still_path);
        }
    }
}
