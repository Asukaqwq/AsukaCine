//! 片头片尾外部众投数据源（IntroDB / TheIntroDB v4 / AniSkip v2 + ARM MAL 映射，对齐 core/segments）。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use url::Url;

const INTRODB_BASE: &str = "https://api.introdb.app";
const THEINTRODB_BASE: &str = "https://api.theintrodb.org/v4";
const ANISKIP_BASE: &str = "https://api.aniskip.com/v2";
const ARM_BASE: &str = "https://arm.haglund.dev/api/v2";

const CACHE_MAX: usize = 1024;
const NEG_TTL: Duration = Duration::from_secs(12 * 3600);
const MAL_TTL: Duration = Duration::from_secs(180 * 24 * 3600);
const MAL_NEG_TTL: Duration = Duration::from_secs(24 * 3600);
const ANISKIP_EXACT_DRIFT: f64 = 8.0;
const ANISKIP_FALLBACK_DRIFT: f64 = 30.0;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Range {
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Meta {
    pub imdb: String,
    pub tmdb: String,
    pub tvdb: String,
    pub mal: String,
    pub season: i32,
    pub episode: i32,
    pub abs_episode: i32,
    pub prefer_anime: bool,
    pub runtime_secs: f64,
    pub is_movie: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct LookupResult {
    pub intro: Option<Range>,
    pub outro: Option<Range>,
    pub from: String,
    #[serde(skip)]
    fallback_intro: Option<Range>,
    #[serde(skip)]
    fallback_outro: Option<Range>,
}

#[derive(Clone)]
struct Cached {
    res: Option<LookupResult>,
    at: Instant,
    empty: bool,
}

static CACHE: OnceLock<Mutex<HashMap<String, Cached>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<String, Cached>> {
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn clear() {
    cache().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

fn key_of(m: &Meta) -> String {
    let pa = if m.prefer_anime { "1" } else { "0" };
    let rt = if m.runtime_secs > 0.0 {
        m.runtime_secs.round() as i64
    } else {
        0
    };
    format!(
        "{}|{}|{}|{}|{}|{}|{}|{}|{}",
        m.imdb, m.tmdb, m.tvdb, m.mal, m.season, m.episode, m.abs_episode, pa, rt
    )
}

pub fn sane(r: Option<Range>, runtime_secs: f64) -> Option<Range> {
    let r = r?;
    if r.end <= r.start || r.start < 0.0 {
        return None;
    }
    if runtime_secs > 0.0 && r.end > runtime_secs + 1.0 {
        return None;
    }
    if r.end - r.start < 3.0 {
        return None;
    }
    Some(r)
}

pub fn sane_intro(r: Option<Range>, runtime_secs: f64, is_movie: bool) -> Option<Range> {
    let r = sane(r, runtime_secs)?;
    let dur = r.end - r.start;
    let (max_dur, max_start, max_end) = if is_movie {
        (600.0, 0.30, 0.40)
    } else {
        (300.0, 0.40, 0.50)
    };
    if dur > max_dur {
        return None;
    }
    if runtime_secs > 0.0 {
        if dur > runtime_secs * 0.35
            || r.start >= runtime_secs * max_start
            || r.end > runtime_secs * max_end
        {
            return None;
        }
    } else if r.start > 900.0 {
        return None;
    }
    Some(r)
}

pub fn sane_outro(r: Option<Range>, runtime_secs: f64, is_movie: bool) -> Option<Range> {
    let r = sane(r, runtime_secs)?;
    let dur = r.end - r.start;
    let max_dur = if is_movie { 1800.0 } else { 600.0 };
    if dur > max_dur {
        return None;
    }
    if runtime_secs > 0.0 && (dur > runtime_secs * 0.40 || r.start < runtime_secs * 0.60) {
        return None;
    }
    Some(r)
}

fn http_get_json(u: &str) -> Result<Option<Vec<u8>>, String> {
    let url = u.to_string();
    let client = lp_httpx::client_for_url(lp_httpx::Lane::Api, &url);
    lp_httpx::runtime().block_on(async move {
        let resp = client
            .get(&url)
            .timeout(Duration::from_secs(4))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let code = resp.status().as_u16();
        if code == 404 {
            return Ok(None);
        }
        if code == 429 {
            return Err("对方在限流(429)".into());
        }
        if !(200..300).contains(&code) {
            return Err(format!("HTTP {code}"));
        }
        let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
        Ok(Some(bytes.to_vec()))
    })
}

fn query_introdb(m: &Meta) -> Result<Option<LookupResult>, String> {
    if m.imdb.is_empty() {
        return Ok(None);
    }
    let mut u = Url::parse(&format!("{INTRODB_BASE}/segments")).map_err(|e| e.to_string())?;
    {
        let mut q = u.query_pairs_mut();
        q.append_pair("imdb_id", &m.imdb);
        if m.is_movie {
            q.append_pair("is_movie", "true");
        } else {
            if m.season <= 0 || m.episode <= 0 {
                return Ok(None);
            }
            q.append_pair("season", &m.season.to_string());
            q.append_pair("episode", &m.episode.to_string());
        }
    }
    let Some(body) = http_get_json(u.as_str())? else {
        return Ok(None);
    };
    #[derive(Deserialize)]
    struct Seg {
        start_sec: Option<f64>,
        end_sec: Option<f64>,
    }
    #[derive(Deserialize)]
    struct Raw {
        intro: Option<Seg>,
        outro: Option<Seg>,
    }
    let raw: Raw = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    let mut out = LookupResult::default();
    if let Some(s) = raw.intro {
        if let (Some(a), Some(b)) = (s.start_sec, s.end_sec) {
            out.intro = sane_intro(Some(Range { start: a, end: b }), m.runtime_secs, m.is_movie);
        }
    }
    if let Some(s) = raw.outro {
        if let (Some(a), Some(b)) = (s.start_sec, s.end_sec) {
            out.outro = sane_outro(Some(Range { start: a, end: b }), m.runtime_secs, m.is_movie);
        }
    }
    Ok(Some(out))
}

#[derive(Deserialize)]
struct MsRange {
    start_ms: Option<i64>,
    end_ms: Option<i64>,
}

fn pick_valid_ms_range(list: &[MsRange], runtime: f64, is_movie: bool, is_outro: bool) -> Option<Range> {
    for r in list {
        let start = r.start_ms.map(|v| v as f64 / 1000.0).unwrap_or(0.0);
        let end = r.end_ms.map(|v| v as f64 / 1000.0).unwrap_or(runtime);
        if end <= 0.0 {
            continue;
        }
        let cand = Some(Range { start, end });
        let ok = if is_outro {
            sane_outro(cand, runtime, is_movie)
        } else {
            sane_intro(cand, runtime, is_movie)
        };
        if ok.is_some() {
            return ok;
        }
    }
    None
}

fn query_theintrodb(m: &Meta) -> Result<Option<LookupResult>, String> {
    let (id_k, id_v) = if !m.tvdb.is_empty() {
        ("tvdb_id", m.tvdb.as_str())
    } else if !m.tmdb.is_empty() {
        ("tmdb_id", m.tmdb.as_str())
    } else if !m.imdb.is_empty() {
        ("imdb_id", m.imdb.as_str())
    } else {
        return Ok(None);
    };
    let mut u = Url::parse(&format!("{THEINTRODB_BASE}/media")).map_err(|e| e.to_string())?;
    {
        let mut q = u.query_pairs_mut();
        q.append_pair(id_k, id_v);
        if !m.is_movie && m.season > 0 && m.episode > 0 {
            q.append_pair("season", &m.season.to_string());
            q.append_pair("episode", &m.episode.to_string());
        }
        if m.runtime_secs > 0.0 {
            q.append_pair("duration_ms", &((m.runtime_secs * 1000.0) as i64).to_string());
        }
    }
    let Some(body) = http_get_json(u.as_str())? else {
        return Ok(None);
    };
    #[derive(Deserialize)]
    struct Raw {
        #[serde(default)]
        intro: Vec<MsRange>,
        #[serde(default)]
        credits: Vec<MsRange>,
    }
    let raw: Raw = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    Ok(Some(LookupResult {
        intro: pick_valid_ms_range(&raw.intro, m.runtime_secs, m.is_movie, false),
        outro: pick_valid_ms_range(&raw.credits, m.runtime_secs, m.is_movie, true),
        ..Default::default()
    }))
}

#[derive(Clone, Copy)]
struct AniSkipPick {
    seg: Range,
    exact: bool,
    pure: bool,
    drift: f64,
}

fn better_aniskip(cand: AniSkipPick, cur: Option<AniSkipPick>) -> bool {
    let Some(c) = cur else { return true };
    if cand.exact != c.exact {
        return cand.exact;
    }
    if cand.pure != c.pure {
        return cand.pure;
    }
    cand.drift < c.drift
}

fn query_aniskip_once(
    mal_id: &str,
    ep_no: i32,
    runtime_secs: f64,
    is_movie: bool,
) -> Result<Option<LookupResult>, String> {
    let mut u = Url::parse(&format!("{ANISKIP_BASE}/skip-times/{mal_id}/{ep_no}"))
        .map_err(|e| e.to_string())?;
    {
        let mut q = u.query_pairs_mut();
        for t in ["op", "ed", "mixed-op", "mixed-ed"] {
            q.append_pair("types", t);
        }
        q.append_pair("episodeLength", &format!("{runtime_secs:.3}"));
    }
    let Some(body) = http_get_json(u.as_str())? else {
        return Ok(None);
    };
    #[derive(Deserialize)]
    struct Interval {
        #[serde(rename = "startTime")]
        start_time: f64,
        #[serde(rename = "endTime")]
        end_time: f64,
    }
    #[derive(Deserialize)]
    struct Entry {
        interval: Interval,
        #[serde(rename = "skipType")]
        skip_type: String,
        #[serde(rename = "episodeLength", default)]
        episode_length: f64,
    }
    #[derive(Deserialize)]
    struct Raw {
        #[serde(default)]
        found: bool,
        #[serde(default)]
        results: Vec<Entry>,
    }
    let raw: Raw = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    if !raw.found {
        return Ok(None);
    }
    let mut best_intro: Option<AniSkipPick> = None;
    let mut best_outro: Option<AniSkipPick> = None;
    for r in raw.results {
        let is_intro = r.skip_type == "op" || r.skip_type == "mixed-op";
        let is_outro = r.skip_type == "ed" || r.skip_type == "mixed-ed";
        if !is_intro && !is_outro {
            continue;
        }
        let cand = Some(Range {
            start: r.interval.start_time,
            end: r.interval.end_time,
        });
        let seg = if is_intro {
            sane_intro(cand, runtime_secs, is_movie)
        } else {
            sane_outro(cand, runtime_secs, is_movie)
        };
        let Some(seg) = seg else { continue };
        let (drift, exact) = if runtime_secs > 0.0 && r.episode_length > 0.0 {
            let d = (r.episode_length - runtime_secs).abs();
            if d > ANISKIP_FALLBACK_DRIFT {
                continue;
            }
            (d, d <= ANISKIP_EXACT_DRIFT)
        } else {
            (0.0, true)
        };
        let pick = AniSkipPick {
            seg,
            exact,
            pure: r.skip_type == "op" || r.skip_type == "ed",
            drift,
        };
        if is_intro {
            if better_aniskip(pick, best_intro) {
                best_intro = Some(pick);
            }
        } else if better_aniskip(pick, best_outro) {
            best_outro = Some(pick);
        }
    }
    let mut out = LookupResult::default();
    if let Some(p) = best_intro {
        if p.exact {
            out.intro = Some(p.seg);
        } else {
            out.fallback_intro = Some(p.seg);
        }
    }
    if let Some(p) = best_outro {
        if p.exact {
            out.outro = Some(p.seg);
        } else {
            out.fallback_outro = Some(p.seg);
        }
    }
    if out.intro.is_none()
        && out.outro.is_none()
        && out.fallback_intro.is_none()
        && out.fallback_outro.is_none()
    {
        return Ok(None);
    }
    Ok(Some(out))
}

fn query_aniskip(m: &Meta) -> Result<Option<LookupResult>, String> {
    if m.episode <= 0 && m.abs_episode <= 0 {
        return Ok(None);
    }
    let mal_ids = resolve_mal_candidates(m);
    if mal_ids.is_empty() {
        return Ok(None);
    }
    let mut eps = Vec::with_capacity(2);
    if m.abs_episode > 0 {
        eps.push(m.abs_episode);
    }
    if m.episode > 0 && m.episode != m.abs_episode {
        eps.push(m.episode);
    }
    let mut last_err = None;
    let mut fallback = None;
    for mid in mal_ids {
        for &ep in &eps {
            match query_aniskip_once(&mid, ep, m.runtime_secs, m.is_movie) {
                Err(e) => last_err = Some(e),
                Ok(None) => {}
                Ok(Some(r)) => {
                    if r.intro.is_some() || r.outro.is_some() {
                        return Ok(Some(r));
                    }
                    if fallback.is_none()
                        && (r.fallback_intro.is_some() || r.fallback_outro.is_some())
                    {
                        fallback = Some(r);
                    }
                }
            }
        }
    }
    if let Some(fb) = fallback {
        return Ok(Some(fb));
    }
    if let Some(e) = last_err {
        return Err(e);
    }
    Ok(None)
}

// ---------------------------------------------------------------- ARM MAL resolver

#[derive(Serialize, Deserialize)]
struct MalDiskEntry {
    ids: Vec<String>,
    fetched_at: i64,
}

#[derive(Clone)]
struct MalMemEntry {
    ids: Vec<String>,
    fetched_at: SystemTime,
}

struct MalState {
    cache: HashMap<String, MalMemEntry>,
    flight: HashMap<String, Arc<(Mutex<bool>, Condvar)>>,
}

static MAL_STATE: OnceLock<Mutex<MalState>> = OnceLock::new();

fn mal_state() -> &'static Mutex<MalState> {
    MAL_STATE.get_or_init(|| {
        Mutex::new(MalState {
            cache: HashMap::new(),
            flight: HashMap::new(),
        })
    })
}

fn sanitize_key(s: &str) -> String {
    let out: String = s
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if out.is_empty() { "x".into() } else { out }
}

fn mal_disk_path(kind: &str, id: &str) -> Option<PathBuf> {
    let root = lp_paths::meta_cache();
    if root.as_os_str().is_empty() {
        return None;
    }
    Some(root.join("segments-mal").join(format!("{kind}_{}.json", sanitize_key(id))))
}

fn check_mal_mem(key: &str) -> Option<Vec<String>> {
    let g = mal_state().lock().unwrap_or_else(|e| e.into_inner());
    let e = g.cache.get(key)?;
    let ttl = if e.ids.is_empty() { MAL_NEG_TTL } else { MAL_TTL };
    if e.fetched_at.elapsed().ok()? < ttl {
        Some(e.ids.clone())
    } else {
        None
    }
}

fn save_mal_cache(key: &str, disk_path: Option<&PathBuf>, ids: &[String]) {
    let now = SystemTime::now();
    {
        let mut g = mal_state().lock().unwrap_or_else(|e| e.into_inner());
        if g.cache.len() >= CACHE_MAX {
            g.cache.clear();
        }
        g.cache.insert(
            key.to_string(),
            MalMemEntry {
                ids: ids.to_vec(),
                fetched_at: now,
            },
        );
    }
    if let Some(p) = disk_path {
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let unix = now
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        if let Ok(bytes) = serde_json::to_vec(&MalDiskEntry {
            ids: ids.to_vec(),
            fetched_at: unix,
        }) {
            let tmp = p.with_extension("json.tmp");
            if fs::write(&tmp, bytes).is_ok() {
                let _ = fs::rename(&tmp, p);
            }
        }
    }
}

fn query_arm(kind: &str, id: &str) -> Option<Vec<String>> {
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    let key = format!("{kind}:{id}");
    if let Some(v) = check_mal_mem(&key) {
        return Some(v);
    }

    let waiter: Arc<(Mutex<bool>, Condvar)> = loop {
        let existing = {
            let mut g = mal_state().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(w) = g.flight.get(&key) {
                Err(Arc::clone(w))
            } else {
                let w = Arc::new((Mutex::new(false), Condvar::new()));
                g.flight.insert(key.clone(), Arc::clone(&w));
                Ok(w)
            }
        };
        match existing {
            Ok(w) => break w,
            Err(w) => {
                let (m, cv) = &*w;
                let mut done = m.lock().unwrap_or_else(|e| e.into_inner());
                while !*done {
                    done = cv.wait(done).unwrap_or_else(|e| e.into_inner());
                }
                if let Some(v) = check_mal_mem(&key) {
                    return Some(v);
                }
            }
        }
    };

    struct FlightGuard {
        key: String,
        waiter: Arc<(Mutex<bool>, Condvar)>,
    }
    impl Drop for FlightGuard {
        fn drop(&mut self) {
            mal_state()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .flight
                .remove(&self.key);
            let (m, cv) = &*self.waiter;
            *m.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cv.notify_all();
        }
    }
    let _fg = FlightGuard {
        key: key.clone(),
        waiter,
    };

    let dp = mal_disk_path(kind, id);
    if let Some(ref p) = dp {
        if let (Ok(meta), Ok(bytes)) = (fs::metadata(p), fs::read(p)) {
            if let (Ok(mt), Ok(de)) = (meta.modified(), serde_json::from_slice::<MalDiskEntry>(&bytes)) {
                let ttl = if de.ids.is_empty() { MAL_NEG_TTL } else { MAL_TTL };
                if mt.elapsed().map(|d| d < ttl).unwrap_or(false) {
                    let mut g = mal_state().lock().unwrap_or_else(|e| e.into_inner());
                    if g.cache.len() >= CACHE_MAX {
                        g.cache.clear();
                    }
                    g.cache.insert(
                        key.clone(),
                        MalMemEntry {
                            ids: de.ids.clone(),
                            fetched_at: mt,
                        },
                    );
                    return Some(de.ids);
                }
            }
        }
    }

    let mut u = Url::parse(&format!("{ARM_BASE}/{kind}")).ok()?;
    u.query_pairs_mut()
        .append_pair("id", id)
        .append_pair("include", "myanimelist");
    let body = match http_get_json(u.as_str()) {
        Ok(None) => {
            save_mal_cache(&key, dp.as_ref(), &[]);
            return Some(Vec::new());
        }
        Ok(Some(b)) => b,
        Err(e) => {
            lp_bus::logf("debug", &format!("[片头源] ARM({kind}): {e}"));
            return None;
        }
    };
    #[derive(Deserialize)]
    struct Row {
        myanimelist: Option<i64>,
    }
    let Ok(rows) = serde_json::from_slice::<Vec<Row>>(&body) else {
        return None;
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for r in rows {
        if let Some(n) = r.myanimelist.filter(|&v| v > 0) {
            let s = n.to_string();
            if seen.insert(s.clone()) {
                out.push(s);
            }
        }
    }
    save_mal_cache(&key, dp.as_ref(), &out);
    Some(out)
}

fn resolve_mal_candidates(m: &Meta) -> Vec<String> {
    if !m.mal.is_empty() {
        return vec![m.mal.clone()];
    }
    if m.is_movie {
        return Vec::new();
    }
    let mut ids = Vec::new();
    if !m.imdb.is_empty() {
        if let Some(got) = query_arm("imdb", &m.imdb) {
            if !got.is_empty() {
                ids = got;
            }
        }
    }
    if ids.is_empty() && !m.tmdb.is_empty() {
        if let Some(got) = query_arm("themoviedb", &m.tmdb) {
            if !got.is_empty() {
                ids = got;
            }
        }
    }
    if ids.is_empty() {
        return Vec::new();
    }
    let mut ordered = Vec::with_capacity(3);
    let mut push = |s: &str| {
        if ordered.len() < 3 && !ordered.iter().any(|x| x == s) {
            ordered.push(s.to_string());
        }
    };
    if m.season >= 1 && (m.season as usize) <= ids.len() {
        push(&ids[m.season as usize - 1]);
    }
    for s in &ids {
        push(s);
    }
    ordered
}

pub fn lookup(m: &Meta) -> Option<LookupResult> {
    if m.imdb.is_empty() && m.tmdb.is_empty() && m.tvdb.is_empty() && m.mal.is_empty() {
        return None;
    }
    let key = key_of(m);
    {
        let g = cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = g.get(&key) {
            if !c.empty || c.at.elapsed() < NEG_TTL {
                return c.res.clone();
            }
        }
    }

    type SrcFn = fn(&Meta) -> Result<Option<LookupResult>, String>;
    let sources: Vec<(&'static str, SrcFn)> = if m.prefer_anime || !m.mal.is_empty() {
        vec![
            ("AniSkip", query_aniskip),
            ("TheIntroDB", query_theintrodb),
            ("IntroDB", query_introdb),
        ]
    } else {
        vec![("IntroDB", query_introdb), ("TheIntroDB", query_theintrodb)]
    };

    let mut out = LookupResult::default();
    let mut from: Vec<&'static str> = Vec::new();
    let mut fb_intro: Option<(Range, &'static str)> = None;
    let mut fb_outro: Option<(Range, &'static str)> = None;
    let mut add_from = |name: &'static str| {
        if !name.is_empty() && !from.contains(&name) {
            from.push(name);
        }
    };

    for (name, f) in sources {
        if out.intro.is_some() && out.outro.is_some() {
            break;
        }
        match f(m) {
            Err(e) => lp_bus::logf("debug", &format!("[片头源] {name}: {e}")),
            Ok(None) => {}
            Ok(Some(r)) => {
                let mut hit = false;
                if out.intro.is_none() && r.intro.is_some() {
                    out.intro = r.intro;
                    hit = true;
                }
                if out.outro.is_none() && r.outro.is_some() {
                    out.outro = r.outro;
                    hit = true;
                }
                if hit {
                    add_from(name);
                }
                if fb_intro.is_none() {
                    if let Some(fi) = r.fallback_intro {
                        fb_intro = Some((fi, name));
                    }
                }
                if fb_outro.is_none() {
                    if let Some(fo) = r.fallback_outro {
                        fb_outro = Some((fo, name));
                    }
                }
            }
        }
    }
    if out.intro.is_none() {
        if let Some((fi, src)) = fb_intro {
            out.intro = Some(fi);
            add_from(src);
        }
    }
    if out.outro.is_none() {
        if let Some((fo, src)) = fb_outro {
            out.outro = Some(fo);
            add_from(src);
        }
    }
    if let (Some(i), Some(o)) = (out.intro, out.outro) {
        if i.end >= o.start {
            out.outro = None;
        }
    }
    out.from = from.join(" + ");
    let res = if out.intro.is_none() && out.outro.is_none() {
        None
    } else {
        Some(out)
    };
    let mut g = cache().lock().unwrap_or_else(|e| e.into_inner());
    if g.len() >= CACHE_MAX {
        g.retain(|_, v| !(v.empty && v.at.elapsed() >= NEG_TTL));
        if g.len() >= CACHE_MAX {
            g.clear();
        }
    }
    g.insert(
        key,
        Cached {
            res: res.clone(),
            at: Instant::now(),
            empty: res.is_none(),
        },
    );
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sane_intro_and_outro_reject_bogus_crowdsource_ranges() {
        assert!(sane_intro(Some(Range { start: 30.0, end: 120.0 }), 1440.0, false).is_some());
        assert!(sane_intro(Some(Range { start: 1000.0, end: 1090.0 }), 1440.0, false).is_none());
        assert!(sane_outro(Some(Range { start: 1320.0, end: 1410.0 }), 1440.0, false).is_some());
        assert!(sane_outro(Some(Range { start: 100.0, end: 200.0 }), 1440.0, false).is_none());
    }
}
