//! 追剧日历媒体库匹配、开播提醒去重、代发代理与爱发电兼容桩（对齐 library.go / proxyreq.go / afdian.go）。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use reqwest::Method;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use lp_bus::{BusError, E_AUTH, E_INVALID, E_NETWORK, E_UPSTREAM};
use lp_emby::{EmbyClient, Item as EmbyItem, Session, provider_of, ratelimit::is_rate_limited};

use crate::bangumi::{bangumi_api_official, bangumi_calendar, bangumi_ensure_valid};
use crate::calendar::{
    CalendarEntry, civil_from_days, norm_title, now_secs, parse_rfc3339_unix, weekday_from_days,
};
use crate::trakt::{
    load_account, trakt_api_base, trakt_calendar, trakt_client_id, trakt_ensure_valid,
};

#[derive(Debug, Clone, Serialize)]
pub struct LibraryHit {
    pub series_id: String,
    pub item_id: String,
    pub playable: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LibQuery {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub title: String,
    pub tmdb_id: Option<i64>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
}

struct CacheEntry {
    series_id: String,
    exp: Instant,
}

const CAL_LIB_TTL: Duration = Duration::from_secs(15 * 60);
static CAL_LIB_CACHE: OnceLock<Mutex<HashMap<String, CacheEntry>>> = OnceLock::new();

fn cache_get(key: &str) -> Option<String> {
    let g = CAL_LIB_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let it = g.get(key)?;
    if Instant::now() > it.exp {
        return None;
    }
    Some(it.series_id.clone())
}

fn cache_put(key: String, series_id: String) {
    let mut g = CAL_LIB_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if g.len() > 2000 {
        g.clear();
    }
    g.insert(
        key,
        CacheEntry {
            series_id,
            exp: Instant::now() + CAL_LIB_TTL,
        },
    );
}

pub fn calendar_library(emby: &EmbyClient, qs: &[LibQuery]) -> HashMap<String, LibraryHit> {
    let mut out = HashMap::new();
    let cfg = lp_config::current();
    let Some(acc) = cfg.active_account() else {
        return out;
    };
    if acc.is_file_browse() {
        return out;
    }
    let s = Session {
        server: acc.active_line_url(),
        token: acc.token.clone(),
        user_id: acc.user_id.clone(),
        device_id: cfg.device_id.clone(),
        source_kind: acc.source_kind(),
    };
    if is_rate_limited(&s.server) {
        return out;
    }
    let prefix = format!("{}|{}|", s.server, s.user_id);

    let mut series: HashMap<String, String> = HashMap::new();
    let mut tmdb_ids = Vec::new();
    let mut by_tmdb: HashMap<String, Vec<String>> = HashMap::new();

    for q in qs {
        if let Some(tid_num) = q.tmdb_id {
            let t = tid_num.to_string();
            if let Some(sid) = cache_get(&format!("{prefix}tmdb:{t}")) {
                if !sid.is_empty() {
                    series.insert(q.key.clone(), sid);
                }
                continue;
            }
            if !by_tmdb.contains_key(&t) {
                tmdb_ids.push(t.clone());
            }
            by_tmdb.entry(t).or_default().push(q.key.clone());
        }
    }

    if !tmdb_ids.is_empty() && !is_rate_limited(&s.server) {
        if let Ok(items) = emby.by_tmdb(&s, "Series", &tmdb_ids) {
            let mut hit_tmdb = HashMap::new();
            for it in items {
                let tid = provider_of(&it.provider_ids, "Tmdb");
                if !tid.is_empty() {
                    hit_tmdb.insert(tid.clone(), it.id.clone());
                    if let Some(keys) = by_tmdb.get(&tid) {
                        for k in keys {
                            series.insert(k.clone(), it.id.clone());
                        }
                    }
                }
            }
            if !is_rate_limited(&s.server) {
                for tid in &tmdb_ids {
                    let found = hit_tmdb.get(tid).cloned().unwrap_or_default();
                    cache_put(format!("{prefix}tmdb:{tid}"), found);
                }
            }
        }
    }

    struct TitleGroup {
        title: String,
        norm: String,
        keys: Vec<String>,
    }
    let mut group_idx: HashMap<String, usize> = HashMap::new();
    let mut groups: Vec<TitleGroup> = Vec::new();
    for q in qs {
        if series.contains_key(&q.key) {
            continue;
        }
        let t = q.title.trim();
        if t.is_empty() {
            continue;
        }
        let nt = norm_title(t);
        if nt.is_empty() {
            continue;
        }
        if let Some(sid) = cache_get(&format!("{prefix}title:{nt}")) {
            if !sid.is_empty() {
                series.insert(q.key.clone(), sid);
            }
            continue;
        }
        if let Some(&idx) = group_idx.get(&nt) {
            groups[idx].keys.push(q.key.clone());
        } else {
            group_idx.insert(nt.clone(), groups.len());
            groups.push(TitleGroup {
                title: t.to_string(),
                norm: nt,
                keys: vec![q.key.clone()],
            });
        }
    }

    // 限制并发度为 2，遇 429 立即熔断中止
    let series_mu = Arc::new(Mutex::new(series));
    for chunk in groups.chunks(2) {
        if is_rate_limited(&s.server) {
            break;
        }
        std::thread::scope(|sc| {
            for g in chunk {
                let s_ref = &s;
                let prefix_ref = &prefix;
                let series_c = Arc::clone(&series_mu);
                sc.spawn(move || {
                    if is_rate_limited(&s_ref.server) {
                        return;
                    }
                    let Ok(items) = emby.search(s_ref, &g.title, &["Series".into()], 5, "") else {
                        return;
                    };
                    let found = items
                        .into_iter()
                        .find(|it| norm_title(&it.name) == g.norm)
                        .map(|it| it.id)
                        .unwrap_or_default();
                    if !is_rate_limited(&s_ref.server) {
                        cache_put(format!("{prefix_ref}title:{}", g.norm), found.clone());
                    }
                    if !found.is_empty() {
                        let mut map = series_c.lock().unwrap_or_else(|e| e.into_inner());
                        for k in &g.keys {
                            map.insert(k.clone(), found.clone());
                        }
                    }
                });
            }
        });
    }

    let series = Arc::try_unwrap(series_mu)
        .map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner()))
        .unwrap_or_default();

    // 收集去重后的剧集 ID，限制 4 路并发拉取剧集分集，避免追剧日历 N+1 串行阻塞
    let mut unique_sids: Vec<String> = Vec::new();
    let mut seen_sids: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for q in qs {
        if q.episode.is_some() {
            if let Some(sid) = series.get(&q.key) {
                if seen_sids.insert(sid.as_str()) {
                    unique_sids.push(sid.clone());
                }
            }
        }
    }
    let eps_cache_mu = Arc::new(Mutex::new(HashMap::<String, Vec<EmbyItem>>::new()));
    for chunk in unique_sids.chunks(4) {
        if is_rate_limited(&s.server) {
            break;
        }
        std::thread::scope(|sc| {
            for sid in chunk {
                let s_ref = &s;
                let ec = Arc::clone(&eps_cache_mu);
                sc.spawn(move || {
                    if is_rate_limited(&s_ref.server) {
                        return;
                    }
                    let list = emby.all_episodes(s_ref, sid).unwrap_or_default();
                    ec.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(sid.clone(), list);
                });
            }
        });
    }
    let eps_cache = Arc::try_unwrap(eps_cache_mu)
        .map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner()))
        .unwrap_or_default();

    for q in qs {
        let Some(sid) = series.get(&q.key) else {
            continue;
        };
        let mut hit = LibraryHit {
            series_id: sid.clone(),
            item_id: sid.clone(),
            playable: false,
        };
        if let Some(ep_no) = q.episode {
            if let Some(list) = eps_cache.get(sid) {
                for e in list.iter() {
                    if e.episode_no == Some(ep_no as i64)
                        && (q.season.is_none()
                            || e.season_no.is_none()
                            || e.season_no == q.season.map(|x| x as i64))
                    {
                        hit.item_id = e.id.clone();
                        hit.playable = true;
                        break;
                    }
                }
            }
        }
        out.insert(q.key.clone(), hit);
    }
    out
}

#[derive(Default, Serialize, Deserialize)]
struct NotifiedFile {
    #[serde(default)]
    seen: HashMap<String, i64>,
}

fn notified_path() -> PathBuf {
    lp_paths::root().join("calendar_notified.json")
}

fn entry_key(e: &CalendarEntry, day: &str) -> String {
    let id = if let Some(tid) = e.tmdb_id {
        format!("tmdb{tid}")
    } else if let Some(bid) = e.bangumi_id {
        format!("bgm{bid}")
    } else {
        e.title.clone()
    };
    if let (Some(s), Some(ep)) = (e.season, e.episode) {
        format!("{id}#S{s}E{ep}")
    } else {
        format!("{id}@{day}")
    }
}

pub fn calendar_due() -> Vec<CalendarEntry> {
    let mut all = Vec::new();
    if let Some(a) = load_account("trakt") {
        all.extend(trakt_calendar(&a, 2, 4, true));
    }
    if let Some(a) = load_account("bangumi") {
        all.extend(bangumi_calendar(Some(&a), true));
    }
    let path = notified_path();
    let mut nf: NotifiedFile = fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();

    let now = now_secs();
    let days = now.div_euclid(86_400);
    let (y, mo, d) = civil_from_days(days);
    let today_str = format!("{y:04}-{mo:02}-{d:02}");
    let today_wd = weekday_from_days(days);
    let today_midnight = days * 86_400;
    let window = 24 * 3600i64;

    let mut due = Vec::new();
    let mut emitted_keys = HashSet::new();
    for e in all {
        let at = if let Some(ref ad) = e.air_date {
            match parse_rfc3339_unix(ad) {
                Some(ts) => ts,
                None => continue,
            }
        } else if let Some(wd) = e.weekday {
            if wd != today_wd {
                continue;
            }
            let mut t = today_midnight;
            if let Some(ref bc) = e.broadcast_at {
                if let Some(b_ts) = parse_rfc3339_unix(bc) {
                    let rem = b_ts.rem_euclid(86_400);
                    t = today_midnight + (rem / 60) * 60;
                }
            }
            t
        } else {
            continue;
        };

        if at > now || now - at > window {
            continue;
        }
        let k = entry_key(&e, &today_str);
        if nf.seen.contains_key(&k) || !emitted_keys.insert(k.clone()) {
            continue;
        }
        nf.seen.insert(k, now);
        due.push(e);
    }

    nf.seen.retain(|_, &mut ts| now - ts <= 14 * 24 * 3600);
    if let Ok(b) = serde_json::to_vec(&nf) {
        let _ = fs::write(&path, b);
    }
    due
}

fn service_auth(service: &str) -> Result<(String, HeaderMap), BusError> {
    let Some(a) = load_account(service) else {
        return Err(BusError::new(E_AUTH, format!("还没有连接 {service}")));
    };
    let mut hdr = HeaderMap::new();
    match service {
        "trakt" => {
            let Some(v) = trakt_ensure_valid(&a) else {
                return Err(BusError::new(E_AUTH, "Trakt 登录已过期,请重新连接"));
            };
            if let Ok(val) = HeaderValue::from_str(&format!("Bearer {}", v.access_token)) {
                hdr.insert(AUTHORIZATION, val);
            }
            hdr.insert(
                HeaderName::from_static("trakt-api-version"),
                HeaderValue::from_static("2"),
            );
            if let Ok(val) = HeaderValue::from_str(&trakt_client_id()) {
                hdr.insert(HeaderName::from_static("trakt-api-key"), val);
            }
            Ok((trakt_api_base(), hdr))
        }
        "bangumi" => {
            let Some(v) = bangumi_ensure_valid(&a) else {
                return Err(BusError::new(E_AUTH, "Bangumi 登录已过期,请重新连接"));
            };
            if let Ok(val) = HeaderValue::from_str(&format!("Bearer {}", v.access_token)) {
                hdr.insert(AUTHORIZATION, val);
            }
            Ok((bangumi_api_official(), hdr))
        }
        _ => Err(BusError::new(E_INVALID, format!("未知服务 {service}"))),
    }
}

pub fn proxy_request(
    service: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<Value, BusError> {
    let (base, mut hdr) = service_auth(service)?;
    let mut p = path.trim().to_string();
    if p.is_empty() || p.contains("://") {
        return Err(BusError::new(
            E_INVALID,
            "path 只能是相对路径(带 token 的请求不许发去任意地址)",
        ));
    }
    if !p.starts_with('/') {
        p.insert(0, '/');
    }
    let m = match method.trim().to_ascii_uppercase().as_str() {
        "GET" => Method::GET,
        "POST" => Method::POST,
        "PUT" => Method::PUT,
        "PATCH" => Method::PATCH,
        "DELETE" => Method::DELETE,
        _ => return Err(BusError::new(E_INVALID, format!("不支持的方法 {method}"))),
    };
    let payload = if let Some(b) = body.filter(|v| !v.is_null()) {
        hdr.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        Some(
            serde_json::to_vec(b)
                .map_err(|e| BusError::new(E_INVALID, format!("body 序列化失败: {e}")))?,
        )
    } else {
        None
    };
    let url = format!("{base}{p}");
    let client = lp_httpx::client_for_url(lp_httpx::Lane::Api, &url);
    let (status, raw) = lp_httpx::runtime()
        .block_on(async {
            let mut req = client.request(m, &url).headers(hdr);
            if let Some(p) = payload {
                req = req.body(p);
            }
            let resp = req.send().await.map_err(|e| e.to_string())?;
            let status = resp.status().as_u16();
            let bytes = resp.bytes().await.unwrap_or_default();
            let capped = if bytes.len() > (8 << 20) {
                bytes[..(8 << 20)].to_vec()
            } else {
                bytes.to_vec()
            };
            Ok::<_, String>((status, capped))
        })
        .map_err(|e| BusError::new(E_NETWORK, e).retryable())?;

    if status >= 400 {
        let mut detail = String::from_utf8_lossy(&raw).into_owned();
        if detail.len() > 512 {
            let mut end = 512;
            while !detail.is_char_boundary(end) && end > 0 {
                end -= 1;
            }
            detail.truncate(end);
            detail.push('…');
        }
        let mut err = BusError::with_detail(E_UPSTREAM, format!("{service} 返回 HTTP {status}"), detail);
        if status == 429 || status >= 500 {
            err = err.retryable();
        }
        return Err(err);
    }
    if raw.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(json!({"status": status}));
    }
    match serde_json::from_slice::<Value>(&raw) {
        Ok(v) => Ok(v),
        Err(_) => Ok(Value::String(String::from_utf8_lossy(&raw).into_owned())),
    }
}

#[derive(Serialize)]
pub struct AfdianVerifyResult {
    pub valid: bool,
    pub plan_title: String,
    pub amount: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
}
