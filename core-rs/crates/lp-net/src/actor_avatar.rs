//! 演职员多源兜底头像代理与跨线路统一持久化缓存（对齐 core/net/localserve/actor_avatar.go）。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::Full;
use hyper::{Response, StatusCode};
use tokio::sync::{Mutex, Notify};
use url::Url;

use crate::localserve::{
    LocalServer, UpstreamErr, all_digits, origin_of, with_size, write_image,
};
use crate::resize::{HEAL_SIZE_THRESHOLD, downscale_limited};

pub const ACTOR_AVATAR_SCHEME: &str = "lp-actor://";

const ACTOR_INDEX_TTL: Duration = Duration::from_secs(10 * 60);
const ACTOR_PRIMARY_NEG_TTL: Duration = Duration::from_secs(10 * 60);
const ACTOR_FALLBACK_NEG_TTL: Duration = Duration::from_secs(5 * 60);
const ACTOR_SOURCE_DOWN_TTL: Duration = Duration::from_secs(60);
const ACTOR_MULTI_PROBE_TIMEOUT: Duration = Duration::from_millis(2500);
const ACTOR_INDEX_MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_ONE_IMAGE: u64 = 32 * 1024 * 1024;

static ACTOR_SOURCE_GLOBAL: OnceLock<RwLock<String>> = OnceLock::new();

fn global_source_lock() -> &'static RwLock<String> {
    ACTOR_SOURCE_GLOBAL.get_or_init(|| RwLock::new(String::new()))
}

pub fn set_actor_avatar_source_default(raw: &str) {
    let cleaned = raw.trim().to_string();
    if let Ok(mut g) = global_source_lock().write() {
        *g = cleaned.clone();
    }
    if let Some(s) = crate::localserve::default() {
        s.set_actor_avatar_source(&cleaned);
    }
}

pub fn actor_avatar_source() -> String {
    global_source_lock()
        .read()
        .map(|g| g.clone())
        .unwrap_or_default()
}

/// 解析多兜底源：支持换行、中英文逗号与分号分隔，保持优先级并去重。
pub fn parse_actor_sources(raw: &str) -> Vec<String> {
    let s = raw.trim();
    if s.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for part in s.split(['\n', '\r', ',', ';', '，', '；']) {
        let item = part.trim().trim_matches(['"', '\'']).trim();
        if !item.is_empty() && seen.insert(item.to_string()) {
            out.push(item.to_string());
        }
    }
    out
}

pub fn build_actor_avatar_url(name: &str, primary_url: &str) -> String {
    let name = name.trim();
    if name.is_empty() {
        return String::new();
    }
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    ser.append_pair("name", name);
    let p = primary_url.trim();
    if !p.is_empty() {
        ser.append_pair("primary", p);
    }
    format!("{ACTOR_AVATAR_SCHEME}avatar?{}", ser.finish())
}

/// 跨线路统一持久化缓存键（不绑定局域网/Tailscale 具体 IP）。
pub fn actor_fallback_cache_key(name: &str) -> String {
    format!("lp-actor:v1:{}", name.trim())
}

#[derive(Clone)]
struct ActorIndexCache {
    fetched_at: Instant,
    exact: HashMap<String, String>,
    folded: HashMap<String, String>,
    base_url: String,
    is_local: bool,
}

#[derive(Default)]
pub(crate) struct ActorAvatarState {
    source: String,
    indexes: HashMap<String, Arc<ActorIndexCache>>,
    inflight: HashMap<String, Arc<Notify>>,
    primary_neg: HashMap<String, Instant>,
    fallback_neg: HashMap<String, Instant>,
    source_down: HashMap<String, Instant>,
}

impl ActorAvatarState {
    pub(crate) fn set_source(&mut self, cleaned: String) {
        self.source = cleaned;
        self.indexes.clear();
        self.primary_neg.clear();
        self.fallback_neg.clear();
        self.source_down.clear();
    }
}

pub fn is_likely_image(b: &[u8]) -> bool {
    if b.len() < 12 {
        return false;
    }
    if b[0] == 0xFF && b[1] == 0xD8 && b[2] == 0xFF {
        return true;
    }
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        return true;
    }
    if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        return true;
    }
    if b.starts_with(b"RIFF") && &b[8..12] == b"WEBP" {
        return true;
    }
    if b[0] == b'B' && b[1] == b'M' {
        return true;
    }
    if &b[4..8] == b"ftyp" {
        return true;
    }
    let head = &b[..b.len().min(256)];
    let low = String::from_utf8_lossy(head).trim().to_ascii_lowercase();
    (low.starts_with("<svg") || low.starts_with("<?xml")) && low.contains("<svg")
}

fn is_http_source(src: &str) -> bool {
    let low = src.to_ascii_lowercase();
    low.starts_with("http://") || low.starts_with("https://")
}

fn is_not_found_err(e: &UpstreamErr) -> bool {
    matches!(e, UpstreamErr::Status(404 | 410, _) | UpstreamErr::NotFound)
}

fn pct_encode_segment(seg: &str) -> String {
    if seg.contains('%') {
        let mut valid_pct = false;
        let bs = seg.as_bytes();
        let mut i = 0;
        while i + 2 < bs.len() {
            if bs[i] == b'%'
                && bs[i + 1].is_ascii_hexdigit()
                && bs[i + 2].is_ascii_hexdigit()
            {
                valid_pct = true;
                break;
            }
            i += 1;
        }
        if valid_pct {
            return seg.to_string();
        }
    }
    let mut out = String::with_capacity(seg.len());
    for &b in seg.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn add_index_entry(out: &mut ActorIndexCache, name: &str, rel: &str) {
    let name = name.trim();
    let rel = rel.trim();
    if name.is_empty() || rel.is_empty() {
        return;
    }
    out.exact
        .entry(name.to_string())
        .or_insert_with(|| rel.to_string());
    let folded: String = name
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("")
        .to_lowercase();
    if !folded.is_empty() {
        out.folded.entry(folded).or_insert_with(|| rel.to_string());
    }
}

fn lookup_index(idx: &ActorIndexCache, name: &str) -> Option<String> {
    let name = name.trim();
    if let Some(v) = idx.exact.get(name) {
        if !v.is_empty() {
            return Some(v.clone());
        }
    }
    let folded: String = name
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("")
        .to_lowercase();
    idx.folded.get(&folded).filter(|v| !v.is_empty()).cloned()
}

fn parse_actor_index_json(bytes: &[u8], out: &mut ActorIndexCache) {
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return;
    };
    if let Some(arr) = val.as_array() {
        for item in arr {
            if let Some(f) = item.as_str() {
                let f = f.trim();
                if f.is_empty() {
                    continue;
                }
                let norm = f.replace('\\', "/");
                let base = norm.rsplit('/').next().unwrap_or(&norm);
                let name = base
                    .rsplit_once('.')
                    .map(|(stem, _)| stem)
                    .unwrap_or(base);
                add_index_entry(out, name, f);
            }
        }
        return;
    }
    let Some(obj) = val.as_object() else { return };
    if let Some(bu) = obj.get("base_url").and_then(|v| v.as_str()) {
        if origin_of(bu).is_some() {
            out.base_url = format!("{}/", bu.trim().trim_end_matches('/'));
        }
    }
    for wrapper in ["actors", "items", "map"] {
        if let Some(sub) = obj.get(wrapper).and_then(|v| v.as_object()) {
            for (k, v) in sub {
                if let Some(sv) = v.as_str() {
                    add_index_entry(out, k, sv);
                }
            }
            return;
        }
    }
    for (k, v) in obj {
        if let Some(sv) = v.as_str() {
            add_index_entry(out, k, sv);
        }
    }
}

fn resolve_indexed_url(source: &str, base_url: &str, rel: &str) -> Option<String> {
    let rel = rel.trim().replace('\\', "/");
    if rel.is_empty() {
        return None;
    }
    let src_origin = origin_of(source)?;
    if is_http_source(&rel) {
        let rel_origin = origin_of(&rel)?;
        if rel_origin != src_origin {
            return None;
        }
        return Some(rel);
    }
    if rel.split('/').any(|seg| seg == "..") {
        return None;
    }
    let (prefix, rest) = if let Some(stripped) = rel.strip_prefix('/') {
        (src_origin, stripped)
    } else {
        let p = if !base_url.is_empty() && origin_of(base_url).as_deref() == Some(&src_origin) {
            base_url.trim_end_matches('/').to_string()
        } else {
            source.trim_end_matches('/').to_string()
        };
        (p, rel.as_str())
    };
    let escaped: Vec<String> = rest
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .map(pct_encode_segment)
        .collect();
    if escaped.is_empty() {
        return None;
    }
    Some(format!("{prefix}/{}", escaped.join("/")))
}

fn is_safe_actor_filename(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', '\0'])
        && !name.contains("..")
}

fn is_under_dir(target: &Path, root: &Path) -> bool {
    let Ok(canon_root) = fs::canonicalize(root) else {
        return false;
    };
    let Ok(canon_target) = fs::canonicalize(target) else {
        return false;
    };
    canon_target != canon_root && canon_target.starts_with(&canon_root)
}

fn read_local_image(p: &Path) -> Option<Vec<u8>> {
    let meta = fs::metadata(p).ok()?;
    if meta.is_dir() || meta.len() == 0 || meta.len() > MAX_ONE_IMAGE {
        return None;
    }
    let b = fs::read(p).ok()?;
    if is_likely_image(&b) { Some(b) } else { None }
}

impl LocalServer {
    pub fn set_actor_avatar_source(&self, raw: &str) {
        let cleaned = raw.trim().to_string();
        if let Ok(mut st) = self.actor_state.try_lock() {
            st.set_source(cleaned);
        } else {
            let arc = Arc::clone(&self.actor_state);
            lp_httpx::runtime().spawn(async move {
                let mut st = arc.lock().await;
                st.set_source(cleaned);
            });
        }
    }

    async fn current_actor_source(&self) -> String {
        let st = self.actor_state.lock().await;
        if !st.source.is_empty() {
            st.source.clone()
        } else {
            actor_avatar_source()
        }
    }

    async fn is_actor_neg(&self, primary: bool, key: &str) -> bool {
        if key.is_empty() {
            return false;
        }
        let mut st = self.actor_state.lock().await;
        let map = if primary {
            &mut st.primary_neg
        } else {
            &mut st.fallback_neg
        };
        let Some(&exp) = map.get(key) else {
            return false;
        };
        if Instant::now() > exp {
            map.remove(key);
            false
        } else {
            true
        }
    }

    async fn mark_actor_neg(&self, primary: bool, key: &str, ttl: Duration) {
        if key.is_empty() {
            return;
        }
        let mut st = self.actor_state.lock().await;
        let map = if primary {
            &mut st.primary_neg
        } else {
            &mut st.fallback_neg
        };
        if map.len() >= 4096 {
            map.clear();
        }
        map.insert(key.to_string(), Instant::now() + ttl);
    }

    async fn is_source_down(&self, src: &str) -> bool {
        let mut st = self.actor_state.lock().await;
        let Some(&exp) = st.source_down.get(src) else {
            return false;
        };
        if Instant::now() > exp {
            st.source_down.remove(src);
            false
        } else {
            true
        }
    }

    async fn mark_source_down(&self, src: &str) {
        let mut st = self.actor_state.lock().await;
        st.source_down
            .insert(src.to_string(), Instant::now() + ACTOR_SOURCE_DOWN_TTL);
    }

    async fn clear_source_down(&self, src: &str) {
        let mut st = self.actor_state.lock().await;
        st.source_down.remove(src);
    }

    pub(crate) async fn handle_actor_avatar(
        &self,
        raw_src: &str,
        q: &HashMap<String, String>,
    ) -> Response<Full<Bytes>> {
        let Ok(u) = Url::parse(raw_src) else {
            return text_resp(StatusCode::BAD_REQUEST, "无效的演员头像地址");
        };
        let aq: HashMap<String, String> = u
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        let name = aq.get("name").map(|s| s.trim()).unwrap_or("");
        let primary = aq.get("primary").map(|s| s.trim()).unwrap_or("");
        if name.is_empty() && primary.is_empty() {
            return text_resp(StatusCode::NOT_FOUND, "缺少演员名称");
        }

        let wq = q.get("w").map(String::as_str).unwrap_or("");
        let hq = q.get("h").map(String::as_str).unwrap_or("");
        let want_h: u32 = if all_digits(hq) {
            hq.parse().unwrap_or(0)
        } else {
            0
        };
        let force_refresh = q.get("refresh").map(String::as_str) == Some("1");
        let cache_only = q.get("cache_only").map(String::as_str) == Some("1");

        // 1) 校验可选 Emby 主图地址（严格复用白名单）
        let primary_info = if !primary.is_empty() {
            if let (Some(hdrs), Some(origin)) = (self.lookup(primary), origin_of(primary)) {
                let p_raw = self.is_raw(&origin);
                let (pw, ph) = if p_raw { ("", "") } else { (wq, hq) };
                with_size(primary, pw, ph).ok().map(|up| {
                    let key = self.canonical_key(&origin, &up);
                    (hdrs, origin, up, key, p_raw)
                })
            } else {
                None
            }
        } else {
            None
        };

        let sources = parse_actor_sources(&self.current_actor_source().await);
        let fb_key = if !sources.is_empty() && !name.is_empty() {
            actor_fallback_cache_key(name)
        } else {
            String::new()
        };

        // 2) 优先命中持久化缓存（L1 内存零拷贝 + L2 磁盘异步不阻塞 Tokio worker）
        if !force_refresh {
            if let Some((_, ref origin, ref up, ref key, p_raw)) = primary_info {
                if let Some(b) = self
                    .lookup_cached_async(origin, primary, up, key, wq, hq, p_raw)
                    .await
                {
                    if is_likely_image(&b) {
                        if !p_raw && b.len() > HEAL_SIZE_THRESHOLD {
                            let orig_len = b.len();
                            let shrunk = downscale_limited(b.to_vec(), want_h).await;
                            if shrunk.len() < orig_len {
                                let arc: Arc<[u8]> = Arc::from(shrunk.as_slice());
                                lp_imgcache::mem_put(key, Arc::clone(&arc));
                                let k_disk = key.clone();
                                tokio::task::spawn_blocking(move || {
                                    lp_imgcache::put_disk(&k_disk, &arc)
                                });
                                return write_image(shrunk, true, p_raw);
                            }
                        }
                        return write_image(Bytes::from_owner(b), true, p_raw);
                    }
                }
            }
            let primary_is_neg = match &primary_info {
                Some((_, _, _, key, _)) => self.is_actor_neg(true, key).await,
                None => true,
            };
            if !fb_key.is_empty() && primary_is_neg {
                let hit = match lp_imgcache::mem_get(&fb_key) {
                    Some(b) => Some(b),
                    None => {
                        let k_disk = fb_key.clone();
                        tokio::task::spawn_blocking(move || {
                            let b = lp_imgcache::get_disk(&k_disk)?;
                            lp_imgcache::mem_put(&k_disk, Arc::clone(&b));
                            Some(b)
                        })
                        .await
                        .ok()
                        .flatten()
                    }
                };
                if let Some(b) = hit {
                    if is_likely_image(&b) {
                        return write_image(Bytes::from_owner(b), true, true);
                    }
                }
            }
        }

        if cache_only {
            return Response::builder()
                .status(StatusCode::NO_CONTENT)
                .body(Full::new(Bytes::new()))
                .unwrap();
        }

        // 3) 优先回源 Emby 主图
        if let Some((hdrs, origin, up, key, p_raw)) = primary_info {
            let skip_primary = !force_refresh && self.is_actor_neg(true, &key).await;
            if !skip_primary && self.cooldown_remaining(&origin).is_zero() {
                match self
                    .fetch_singleflight(&origin, &key, &up, &hdrs, want_h, p_raw, force_refresh)
                    .await
                {
                    Ok(b) if is_likely_image(&b) => {
                        return crate::localserve::write_image_ex(b, false, p_raw, force_refresh);
                    }
                    Ok(_) => {
                        self.mark_actor_neg(true, &key, ACTOR_PRIMARY_NEG_TTL).await;
                    }
                    Err(e) => {
                        if is_not_found_err(&e) {
                            self.mark_actor_neg(true, &key, ACTOR_PRIMARY_NEG_TTL).await;
                        }
                    }
                }
            }
        }

        // 4) 多源容灾兜底（顺序切换 + 60s 冷却 + 跨线路共享持久化缓存）
        if sources.is_empty() || name.is_empty() || fb_key.is_empty() {
            return text_resp(StatusCode::NOT_FOUND, "演员头像不可用");
        }
        if !force_refresh {
            let hit = match lp_imgcache::mem_get(&fb_key) {
                Some(b) => Some(b),
                None => {
                    let k_disk = fb_key.clone();
                    tokio::task::spawn_blocking(move || {
                        let b = lp_imgcache::get_disk(&k_disk)?;
                        lp_imgcache::mem_put(&k_disk, Arc::clone(&b));
                        Some(b)
                    })
                    .await
                    .ok()
                    .flatten()
                }
            };
            if let Some(b) = hit {
                if is_likely_image(&b) {
                    return write_image(Bytes::from_owner(b), true, true);
                }
            }
            if self.is_actor_neg(false, &fb_key).await {
                return text_resp(StatusCode::NOT_FOUND, "演员头像未命中");
            }
        }

        match self
            .fetch_actor_fallback_multi(&sources, name, force_refresh)
            .await
        {
            Ok(mut b) if is_likely_image(&b) => {
                if want_h > 0 && b.len() > 128 * 1024 {
                    let shrunk = downscale_limited(b.clone(), want_h).await;
                    if is_likely_image(&shrunk) {
                        b = shrunk;
                    }
                }
                let arc: Arc<[u8]> = Arc::from(b.as_slice());
                lp_imgcache::mem_put(&fb_key, Arc::clone(&arc));
                let k_disk = fb_key.clone();
                tokio::task::spawn_blocking(move || lp_imgcache::put_disk(&k_disk, &arc));
                write_image(b, false, true)
            }
            Ok(_) => {
                self.mark_actor_neg(false, &fb_key, ACTOR_FALLBACK_NEG_TTL)
                    .await;
                text_resp(StatusCode::NOT_FOUND, "演员头像未命中")
            }
            Err(e) => {
                if is_not_found_err(&e) {
                    self.mark_actor_neg(false, &fb_key, ACTOR_FALLBACK_NEG_TTL)
                        .await;
                }
                text_resp(StatusCode::NOT_FOUND, "演员头像未命中")
            }
        }
    }

    async fn fetch_actor_fallback_multi(
        &self,
        sources: &[String],
        name: &str,
        force_refresh: bool,
    ) -> Result<Vec<u8>, UpstreamErr> {
        let multi = sources.len() > 1;
        let mut candidates: Vec<&String> = Vec::with_capacity(sources.len());
        if force_refresh || !multi {
            candidates.extend(sources.iter());
        } else {
            for src in sources {
                if !self.is_source_down(src).await {
                    candidates.push(src);
                }
            }
            if candidates.is_empty() {
                candidates.extend(sources.iter());
            }
        }

        let mut last_err = UpstreamErr::NotFound;
        for src in candidates {
            let fut = self.fetch_actor_single(src, name, force_refresh);
            let res = if multi && is_http_source(src) {
                match tokio::time::timeout(ACTOR_MULTI_PROBE_TIMEOUT, fut).await {
                    Ok(r) => r,
                    Err(_) => Err(UpstreamErr::Network("探测超时".into())),
                }
            } else {
                fut.await
            };
            match res {
                Ok(b) if is_likely_image(&b) => {
                    self.clear_source_down(src).await;
                    return Ok(b);
                }
                Ok(_) => {
                    last_err = UpstreamErr::NotFound;
                }
                Err(e) => {
                    if multi && is_http_source(src) && !is_not_found_err(&e) {
                        self.mark_source_down(src).await;
                    }
                    last_err = e;
                }
            }
        }
        Err(last_err)
    }

    async fn fetch_actor_single(
        &self,
        source: &str,
        name: &str,
        force_refresh: bool,
    ) -> Result<Vec<u8>, UpstreamErr> {
        if is_http_source(source) {
            self.fetch_actor_http(source, name, force_refresh).await
        } else {
            self.fetch_actor_local(source, name, force_refresh).await
        }
    }

    async fn fetch_actor_http(
        &self,
        source: &str,
        name: &str,
        force_refresh: bool,
    ) -> Result<Vec<u8>, UpstreamErr> {
        if source.contains("{name}") {
            let target = source.replace("{name}", &pct_encode_segment(name));
            let b = self.fetch_upstream(&target, &[]).await?;
            return if is_likely_image(&b) {
                Ok(b)
            } else {
                Err(UpstreamErr::NotFound)
            };
        }

        let base_no_q = source.split('?').next().unwrap_or(source);
        let is_direct_idx = base_no_q.to_ascii_lowercase().ends_with(".json");

        match self
            .get_or_load_http_index(source, is_direct_idx, force_refresh)
            .await
        {
            Ok(idx) => {
                if let Some(rel) = lookup_index(&idx, name) {
                    if let Some(target) = resolve_indexed_url(source, &idx.base_url, &rel) {
                        match self.fetch_upstream(&target, &[]).await {
                            Ok(b) if is_likely_image(&b) => return Ok(b),
                            Ok(_) => {}
                            Err(e) if !is_not_found_err(&e) => return Err(e),
                            Err(_) => {}
                        }
                    }
                }
                if is_direct_idx {
                    return Err(UpstreamErr::NotFound);
                }
            }
            Err(e) if !is_not_found_err(&e) => return Err(e),
            Err(_) => {
                if is_direct_idx {
                    return Err(UpstreamErr::NotFound);
                }
            }
        }

        let base = source.trim_end_matches('/');
        let escaped = pct_encode_segment(name);
        for ext in [".jpg", ".jpeg", ".png", ".webp"] {
            let target = format!("{base}/{escaped}{ext}");
            match self.fetch_upstream(&target, &[]).await {
                Ok(b) if is_likely_image(&b) => return Ok(b),
                Ok(_) => {}
                Err(e) if !is_not_found_err(&e) => return Err(e),
                Err(_) => {}
            }
        }
        Err(UpstreamErr::NotFound)
    }

    async fn get_or_load_http_index(
        &self,
        source: &str,
        is_direct_idx: bool,
        mut force_refresh: bool,
    ) -> Result<Arc<ActorIndexCache>, UpstreamErr> {
        loop {
            let mut leader_notify: Option<Arc<Notify>> = None;
            let waiter = {
                let mut st = self.actor_state.lock().await;
                if !force_refresh {
                    if let Some(c) = st.indexes.get(source) {
                        if !c.is_local && c.fetched_at.elapsed() < ACTOR_INDEX_TTL {
                            return Ok(Arc::clone(c));
                        }
                    }
                }
                if let Some(n) = st.inflight.get(source) {
                    let n_arc = Arc::clone(n);
                    Some((Arc::clone(&n_arc), n_arc.notified_owned()))
                } else {
                    let n = Arc::new(Notify::new());
                    st.inflight.insert(source.to_string(), Arc::clone(&n));
                    leader_notify = Some(n);
                    None
                }
            };
            if let Some((n, fut)) = waiter {
                let mut fut = std::pin::pin!(fut);
                fut.as_mut().enable();
                let still_inflight = {
                    let st = self.actor_state.lock().await;
                    st.inflight
                        .get(source)
                        .is_some_and(|cur| Arc::ptr_eq(cur, &n))
                };
                if still_inflight {
                    fut.await;
                }
                force_refresh = false;
                continue;
            }

            struct ActorInflightGuard {
                state: Arc<Mutex<ActorAvatarState>>,
                key: String,
                notify: Arc<Notify>,
                done: bool,
            }
            impl Drop for ActorInflightGuard {
                fn drop(&mut self) {
                    if self.done {
                        return;
                    }
                    let st = Arc::clone(&self.state);
                    let key = std::mem::take(&mut self.key);
                    let n = Arc::clone(&self.notify);
                    if let Ok(mut g) = st.try_lock() {
                        if g.inflight.get(&key).is_some_and(|cur| Arc::ptr_eq(cur, &n)) {
                            g.inflight.remove(&key);
                        }
                        n.notify_waiters();
                    } else if let Ok(h) = tokio::runtime::Handle::try_current() {
                        h.spawn(async move {
                            let mut g = st.lock().await;
                            if g.inflight.get(&key).is_some_and(|cur| Arc::ptr_eq(cur, &n)) {
                                g.inflight.remove(&key);
                            }
                            n.notify_waiters();
                        });
                    }
                }
            }
            let mut guard = ActorInflightGuard {
                state: Arc::clone(&self.actor_state),
                key: source.to_string(),
                notify: leader_notify.unwrap(),
                done: false,
            };

            let (index_url, base_url) = if is_direct_idx {
                let b = Url::parse(source)
                    .ok()
                    .and_then(|mut u| {
                        let p = u.path().to_string();
                        let dir = p.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
                        u.set_path(&format!("{}/", dir.trim_end_matches('/')));
                        u.set_query(None);
                        u.set_fragment(None);
                        Some(u.to_string())
                    })
                    .unwrap_or_default();
                (source.to_string(), b)
            } else {
                let b = format!("{}/", source.trim_end_matches('/'));
                (format!("{b}index.json"), b)
            };

            let mut loaded = ActorIndexCache {
                fetched_at: Instant::now(),
                exact: HashMap::new(),
                folded: HashMap::new(),
                base_url,
                is_local: false,
            };

            let fetch_res = tokio::time::timeout(
                Duration::from_secs(8),
                self.fetch_raw_bounded(&index_url, ACTOR_INDEX_MAX_BYTES),
            )
            .await
            .unwrap_or_else(|_| Err(UpstreamErr::Network("index timeout".into())));

            let (cache_it, ret_err) = match fetch_res {
                Ok(bytes) => {
                    parse_actor_index_json(&bytes, &mut loaded);
                    (true, None)
                }
                Err(e) if is_not_found_err(&e) => (true, None),
                Err(e) => (false, Some(e)),
            };

            let arc = Arc::new(loaded);
            {
                let mut st = self.actor_state.lock().await;
                if cache_it {
                    st.indexes.insert(source.to_string(), Arc::clone(&arc));
                }
                if st
                    .inflight
                    .get(source)
                    .is_some_and(|cur| Arc::ptr_eq(cur, &guard.notify))
                {
                    st.inflight.remove(source);
                }
            }
            guard.done = true;
            guard.notify.notify_waiters();
            if let Some(e) = ret_err {
                return Err(e);
            }
            return Ok(arc);
        }
    }

    async fn fetch_actor_local(
        &self,
        root: &str,
        name: &str,
        force_refresh: bool,
    ) -> Result<Vec<u8>, UpstreamErr> {
        let clean_root = PathBuf::from(root);
        if clean_root.as_os_str().is_empty() {
            return Err(UpstreamErr::NotFound);
        }
        if is_safe_actor_filename(name) {
            let root_c = clean_root.clone();
            let name_c = name.to_string();
            if let Ok(Some(b)) = tokio::task::spawn_blocking(move || {
                for ext in [".jpg", ".jpeg", ".png", ".webp"] {
                    let cand = root_c.join(format!("{name_c}{ext}"));
                    if is_under_dir(&cand, &root_c) {
                        if let Some(b) = read_local_image(&cand) {
                            return Some(b);
                        }
                    }
                }
                None
            })
            .await
            {
                return Ok(b);
            }
        }
        let idx = self
            .get_or_load_local_index(&clean_root, force_refresh)
            .await;
        if let Some(target) = lookup_index(&idx, name) {
            let tp = PathBuf::from(target);
            let root_c = clean_root;
            if let Ok(Some(b)) = tokio::task::spawn_blocking(move || {
                if is_under_dir(&tp, &root_c) {
                    read_local_image(&tp)
                } else {
                    None
                }
            })
            .await
            {
                return Ok(b);
            }
        }
        Err(UpstreamErr::NotFound)
    }

    async fn get_or_load_local_index(
        &self,
        clean_root: &Path,
        mut force_refresh: bool,
    ) -> Arc<ActorIndexCache> {
        let key = clean_root.to_string_lossy().to_string();
        loop {
            let mut leader_notify: Option<Arc<Notify>> = None;
            let waiter = {
                let mut st = self.actor_state.lock().await;
                if !force_refresh {
                    if let Some(c) = st.indexes.get(&key) {
                        if c.is_local && c.fetched_at.elapsed() < ACTOR_INDEX_TTL {
                            return Arc::clone(c);
                        }
                    }
                }
                if let Some(n) = st.inflight.get(&key) {
                    let n_arc = Arc::clone(n);
                    Some((Arc::clone(&n_arc), n_arc.notified_owned()))
                } else {
                    let n = Arc::new(Notify::new());
                    st.inflight.insert(key.clone(), Arc::clone(&n));
                    leader_notify = Some(n);
                    None
                }
            };
            if let Some((n, fut)) = waiter {
                let mut fut = std::pin::pin!(fut);
                fut.as_mut().enable();
                let still_inflight = {
                    let st = self.actor_state.lock().await;
                    st.inflight
                        .get(&key)
                        .is_some_and(|cur| Arc::ptr_eq(cur, &n))
                };
                if still_inflight {
                    fut.await;
                }
                force_refresh = false;
                continue;
            }

            struct LocalInflightGuard {
                state: Arc<Mutex<ActorAvatarState>>,
                key: String,
                notify: Arc<Notify>,
                done: bool,
            }
            impl Drop for LocalInflightGuard {
                fn drop(&mut self) {
                    if self.done {
                        return;
                    }
                    let st = Arc::clone(&self.state);
                    let key = std::mem::take(&mut self.key);
                    let n = Arc::clone(&self.notify);
                    if let Ok(mut g) = st.try_lock() {
                        if g.inflight.get(&key).is_some_and(|cur| Arc::ptr_eq(cur, &n)) {
                            g.inflight.remove(&key);
                        }
                        n.notify_waiters();
                    } else if let Ok(h) = tokio::runtime::Handle::try_current() {
                        h.spawn(async move {
                            let mut g = st.lock().await;
                            if g.inflight.get(&key).is_some_and(|cur| Arc::ptr_eq(cur, &n)) {
                                g.inflight.remove(&key);
                            }
                            n.notify_waiters();
                        });
                    }
                }
            }
            let mut guard = LocalInflightGuard {
                state: Arc::clone(&self.actor_state),
                key: key.clone(),
                notify: leader_notify.unwrap(),
                done: false,
            };

            let root_clone = clean_root.to_path_buf();
            let loaded = tokio::task::spawn_blocking(move || {
                let mut out = ActorIndexCache {
                    fetched_at: Instant::now(),
                    exact: HashMap::new(),
                    folded: HashMap::new(),
                    base_url: String::new(),
                    is_local: true,
                };
                walk_local_actors(&root_clone, &root_clone, 0, &mut out);
                out
            })
            .await
            .unwrap_or_else(|_| ActorIndexCache {
                fetched_at: Instant::now(),
                exact: HashMap::new(),
                folded: HashMap::new(),
                base_url: String::new(),
                is_local: true,
            });

            let arc = Arc::new(loaded);
            {
                let mut st = self.actor_state.lock().await;
                st.indexes.insert(key.clone(), Arc::clone(&arc));
                if st
                    .inflight
                    .get(&key)
                    .is_some_and(|cur| Arc::ptr_eq(cur, &guard.notify))
                {
                    st.inflight.remove(&key);
                }
            }
            guard.done = true;
            guard.notify.notify_waiters();
            return arc;
        }
    }
}

fn walk_local_actors(root: &Path, dir: &Path, depth: usize, out: &mut ActorIndexCache) {
    if depth > 3 {
        return;
    }
    let Ok(ents) = fs::read_dir(dir) else { return };
    for ent in ents.flatten() {
        let p = ent.path();
        if p.is_dir() {
            walk_local_actors(root, &p, depth + 1, out);
            continue;
        }
        let ext = p
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp") {
            continue;
        }
        let parent_base = p
            .parent()
            .and_then(|d| d.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if depth > 0 && parent_base != ".actors" && parent_base != "actors" {
            continue;
        }
        if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
            add_index_entry(out, stem, &p.to_string_lossy());
        }
    }
}

pub(crate) fn text_resp(status: StatusCode, msg: &str) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header("Content-Type", "text/plain; charset=utf-8")
        .body(Full::new(Bytes::from(msg.to_string())))
        .unwrap()
}

pub(crate) fn new_actor_state() -> Arc<Mutex<ActorAvatarState>> {
    Arc::new(Mutex::new(ActorAvatarState::default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_under_dir_rejects_parent_traversal() {
        let base = std::env::temp_dir().join(format!(
            "lp_actor_traversal_{}",
            std::process::id()
        ));
        let root = base.join("avatars");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&root).unwrap();
        let outside = base.join("secret.png");
        let inside = root.join("alice.png");
        let png = b"\x89PNG\r\n\x1a\n00000000";
        fs::write(&outside, png).unwrap();
        fs::write(&inside, png).unwrap();

        assert!(is_under_dir(&inside, &root));
        assert!(!is_under_dir(&root.join("../secret.png"), &root));
        assert!(!is_under_dir(&outside, &root));
        assert!(!is_safe_actor_filename("../secret"));
        assert!(!is_safe_actor_filename("..\\secret"));
        assert!(is_safe_actor_filename("alice"));

        let _ = fs::remove_dir_all(&base);
    }
}
