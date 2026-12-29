//! 本地 HTTP 图片数据通道（对齐 core/net/localserve/localserve.go 与 SPEC §6）。

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::sync::{Arc, Mutex as StdMutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio::sync::{Mutex as AsyncMutex, Notify, Semaphore, oneshot};
use url::Url;

use crate::actor_avatar::{
    ACTOR_AVATAR_SCHEME, ActorAvatarState, is_likely_image, new_actor_state, text_resp,
};
use crate::resize::{HEAL_SIZE_THRESHOLD, downscale_limited};

const FETCH_SLOTS: usize = 10;
const FETCH_TIMEOUT: Duration = Duration::from_secs(20);
const DEFAULT_MIN_FETCH_INTERVAL: Duration = Duration::from_millis(15);
const MAX_ONE_IMAGE: usize = 32 * 1024 * 1024;
const IMG_HEIGHT_RUNGS: &[u32] = &[120, 180, 240, 330, 450, 600, 800, 1080, 1440, 1920];

#[derive(Debug, Clone)]
pub(crate) enum UpstreamErr {
    Status(u16, String),
    NotFound,
    Network(String),
}

impl std::fmt::Display for UpstreamErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Status(code, _) => write!(f, "上游 HTTP {code}"),
            Self::NotFound => write!(f, "未找到"),
            Self::Network(s) => write!(f, "{s}"),
        }
    }
}

struct InflightCall {
    notify: Arc<Notify>,
    result: StdMutex<Option<Result<Vec<u8>, UpstreamErr>>>,
}

#[derive(Default)]
struct PaceState {
    next_allowed: HashMap<String, Instant>,
    cooldown: HashMap<String, Instant>,
}

pub struct LocalServer {
    pub addr: String,
    pub token: String,
    allow: RwLock<HashMap<String, Vec<(String, String)>>>,
    raw: RwLock<HashSet<String>>,
    alias: RwLock<HashMap<String, String>>,
    gate: Semaphore,
    pace: StdMutex<PaceState>,
    inflight: StdMutex<HashMap<String, Arc<InflightCall>>>,
    pub(crate) actor_state: Arc<AsyncMutex<ActorAvatarState>>,
    stop_tx: StdMutex<Option<oneshot::Sender<()>>>,
}

static DEFAULT_SERVER: OnceLock<RwLock<Option<Arc<LocalServer>>>> = OnceLock::new();

fn def_lock() -> &'static RwLock<Option<Arc<LocalServer>>> {
    DEFAULT_SERVER.get_or_init(|| RwLock::new(None))
}

pub fn set_default(s: Option<Arc<LocalServer>>) {
    if let Ok(mut g) = def_lock().write() {
        *g = s;
    }
}

pub fn default() -> Option<Arc<LocalServer>> {
    def_lock().read().ok()?.clone()
}

pub fn allow_default(origin: &str, headers: Vec<(String, String)>) {
    if let Some(s) = default() {
        s.allow(origin, headers);
    }
}

pub fn revoke_default(origin: &str) {
    if let Some(s) = default() {
        s.revoke(origin);
    }
}

pub fn origin_of(raw: &str) -> Option<String> {
    let u = Url::parse(raw.trim()).ok()?;
    let scheme = u.scheme();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let host = u.host_str()?;
    let low_host = host.to_ascii_lowercase();
    Some(match u.port() {
        Some(p) => format!("{scheme}://{low_host}:{p}"),
        None => format!("{scheme}://{low_host}"),
    })
}

pub(crate) fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn with_size(src: &str, w: &str, h: &str) -> Result<String, String> {
    let mut u = Url::parse(src).map_err(|e| format!("src 不是合法 URL: {e}"))?;
    if !all_digits(w) && !all_digits(h) {
        return Ok(src.to_string());
    }
    let mut pairs: Vec<(String, String)> = u
        .query_pairs()
        .filter(|(k, _)| {
            !(all_digits(w) && k == "maxWidth") && !(all_digits(h) && k == "maxHeight")
        })
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    if all_digits(w) {
        pairs.push(("maxWidth".to_string(), w.to_string()));
    }
    if all_digits(h) {
        pairs.push(("maxHeight".to_string(), h.to_string()));
    }
    // 按键名字典序排序，与 Go `url.Values.Encode()` 完全一致，100% 复用既有 L2 磁盘图片缓存。
    pairs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    {
        let mut qp = u.query_pairs_mut();
        qp.clear();
        for (k, v) in pairs {
            qp.append_pair(&k, &v);
        }
    }
    Ok(u.to_string())
}

fn max_reusable_height(want_h: u32) -> u32 {
    if want_h <= 450 {
        800
    } else if want_h <= 800 {
        1440
    } else {
        1920
    }
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub(crate) fn write_image(bytes: Vec<u8>, cached: bool, raw: bool) -> Response<Full<Bytes>> {
    let ct = lp_imgcache::sniff(&bytes);
    let len = bytes.len();
    let mut b = Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", ct)
        .header("Content-Length", len.to_string())
        .header("Cache-Control", "public, max-age=604800")
        .header("Access-Control-Allow-Origin", "*")
        .header("X-LP-Cache", if cached { "hit" } else { "miss" });
    if raw {
        b = b.header("X-LP-Raw", "1");
    }
    b.body(Full::new(Bytes::from(bytes))).unwrap()
}

impl LocalServer {
    pub fn start() -> Result<Arc<Self>, String> {
        let mut tok = [0u8; 24];
        for b in &mut tok {
            *b = fastrand::u8(..);
        }
        let token = hex::encode(tok);

        let (addr, tx, srv) = lp_httpx::runtime().block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .map_err(|e| format!("本地服务起不来: {e}"))?;
            let local = listener.local_addr().map_err(|e| e.to_string())?;
            let (tx, mut rx) = oneshot::channel::<()>();

            let srv = Arc::new(LocalServer {
                addr: local.to_string(),
                token,
                allow: RwLock::new(HashMap::new()),
                raw: RwLock::new(HashSet::new()),
                alias: RwLock::new(HashMap::new()),
                gate: Semaphore::new(FETCH_SLOTS),
                pace: StdMutex::new(PaceState::default()),
                inflight: StdMutex::new(HashMap::new()),
                actor_state: new_actor_state(),
                stop_tx: StdMutex::new(None),
            });

            let srv_loop = Arc::clone(&srv);
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = &mut rx => break,
                        acc = listener.accept() => {
                            let Ok((stream, _)) = acc else { break };
                            let s = Arc::clone(&srv_loop);
                            tokio::spawn(async move {
                                let io = TokioIo::new(stream);
                                let svc = service_fn(move |req: Request<Incoming>| {
                                    let sr = Arc::clone(&s);
                                    async move { Ok::<_, Infallible>(sr.handle_req(req).await) }
                                });
                                let _ = http1::Builder::new().serve_connection(io, svc).await;
                            });
                        }
                    }
                }
            });
            Ok::<_, String>((local.to_string(), tx, srv))
        })?;

        *srv.stop_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        let _ = addr;
        Ok(srv)
    }

    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn close(&self) {
        if let Some(tx) = self.stop_tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = tx.send(());
        }
    }

    pub fn allow(&self, raw_origin: &str, headers: Vec<(String, String)>) {
        let Some(o) = origin_of(raw_origin) else {
            return;
        };
        self.allow
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(o.clone(), headers);
        self.raw
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(o);
    }

    pub fn revoke(&self, raw_origin: &str) {
        let Some(o) = origin_of(raw_origin) else {
            return;
        };
        self.allow
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&o);
    }

    pub fn replace_allowlist(&self, entries: Vec<(String, Vec<(String, String)>)>) {
        let mut next = HashMap::with_capacity(entries.len());
        for (raw, hdrs) in entries {
            if let Some(o) = origin_of(&raw) {
                next.insert(o, hdrs);
            }
        }
        *self.allow.write().unwrap_or_else(|e| e.into_inner()) = next;
    }

    pub fn mark_raw_origins(&self, origins: &[String]) {
        let mut g = self.raw.write().unwrap_or_else(|e| e.into_inner());
        for raw in origins {
            if let Some(o) = origin_of(raw) {
                g.insert(o);
            }
        }
    }

    pub fn set_origin_aliases(&self, aliases: &HashMap<String, String>) {
        let mut next = HashMap::with_capacity(aliases.len());
        for (from, to) in aliases {
            if let (Some(fo), Some(to_o)) = (origin_of(from), origin_of(to)) {
                if fo != to_o {
                    next.insert(fo, to_o);
                }
            }
        }
        *self.alias.write().unwrap_or_else(|e| e.into_inner()) = next;
    }

    pub(crate) fn lookup(&self, raw_url: &str) -> Option<Vec<(String, String)>> {
        let o = origin_of(raw_url)?;
        self.allow
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&o)
            .cloned()
    }

    pub(crate) fn is_raw(&self, origin: &str) -> bool {
        self.raw
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(origin)
    }

    pub(crate) fn canonical_key(&self, origin: &str, upstream: &str) -> String {
        let canon = self
            .alias
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(origin)
            .cloned();
        let Some(canon) = canon else {
            return upstream.to_string();
        };
        if canon.is_empty() || canon == origin {
            return upstream.to_string();
        }
        let (Ok(mut u), Ok(cu)) = (Url::parse(upstream), Url::parse(&canon)) else {
            return upstream.to_string();
        };
        let _ = u.set_scheme(cu.scheme());
        let _ = u.set_host(cu.host_str());
        let _ = u.set_port(cu.port());
        u.to_string()
    }

    pub(crate) fn lookup_cached(
        &self,
        origin: &str,
        src: &str,
        upstream: &str,
        key: &str,
        wq: &str,
        hq: &str,
        raw: bool,
    ) -> Option<Arc<[u8]>> {
        if let Some(b) = lp_imgcache::get_2l(key) {
            return Some(b);
        }
        if key != upstream {
            if let Some(b) = lp_imgcache::get_2l(upstream) {
                lp_imgcache::mem_put(key, Arc::clone(&b));
                return Some(b);
            }
        }
        if raw || !wq.is_empty() || !all_digits(hq) {
            return None;
        }
        let want_h: u32 = hq.parse().ok()?;
        if want_h == 0 {
            return None;
        }
        let cap_h = max_reusable_height(want_h);
        for &r in IMG_HEIGHT_RUNGS {
            if r <= want_h || r > cap_h {
                continue;
            }
            let r_str = r.to_string();
            let Ok(alt_up) = with_size(src, "", &r_str) else {
                continue;
            };
            let alt_key = self.canonical_key(origin, &alt_up);
            if let Some(b) = lp_imgcache::get_2l(&alt_key) {
                return Some(b);
            }
            if alt_key != alt_up {
                if let Some(b) = lp_imgcache::get_2l(&alt_up) {
                    lp_imgcache::mem_put(&alt_key, Arc::clone(&b));
                    return Some(b);
                }
            }
        }
        None
    }

    pub(crate) fn cooldown_remaining(&self, origin: &str) -> Duration {
        if origin.is_empty() {
            return Duration::ZERO;
        }
        let mut rem = Duration::ZERO;
        {
            let mut g = self.pace.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(&until) = g.cooldown.get(origin) {
                let now = Instant::now();
                if until > now {
                    rem = until - now;
                } else {
                    g.cooldown.remove(origin);
                }
            }
        }
        rem.max(lp_httpx::cooldown::cooldown_remaining(origin))
    }

    fn record_cooldown(&self, origin: &str, retry_after: &str) -> Duration {
        let wait = lp_httpx::cooldown::parse_retry_after(retry_after, Duration::from_secs(10))
            .min(Duration::from_secs(60));
        if origin.is_empty() {
            return wait;
        }
        lp_httpx::cooldown::record_cooldown(origin, retry_after, wait);
        let until = Instant::now() + wait;
        let mut g = self.pace.lock().unwrap_or_else(|e| e.into_inner());
        let replace = g.cooldown.get(origin).map(|p| until > *p).unwrap_or(true);
        if replace {
            g.cooldown.insert(origin.to_string(), until);
        }
        wait
    }

    async fn pace_origin(&self, origin: &str) {
        if origin.is_empty() {
            return;
        }
        let wait = {
            let mut g = self.pace.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            let slot = g.next_allowed.get(origin).copied().unwrap_or(now).max(now);
            g.next_allowed
                .insert(origin.to_string(), slot + DEFAULT_MIN_FETCH_INTERVAL);
            slot.saturating_duration_since(now)
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }

    pub(crate) async fn fetch_raw_bounded(
        &self,
        url: &str,
        limit: usize,
    ) -> Result<Vec<u8>, UpstreamErr> {
        let client = lp_httpx::client_for_url(lp_httpx::Lane::Emby, url);
        let mut resp = client
            .get(url)
            .send()
            .await
            .map_err(|e| UpstreamErr::Network(e.to_string()))?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            let ra = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            return Err(UpstreamErr::Status(status, ra));
        }
        let mut out = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| UpstreamErr::Network(e.to_string()))?
        {
            if out.len() + chunk.len() > limit {
                return Err(UpstreamErr::Network("响应超过上限".into()));
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }

    pub(crate) async fn fetch_upstream(
        &self,
        url: &str,
        headers: &[(String, String)],
    ) -> Result<Vec<u8>, UpstreamErr> {
        let client = lp_httpx::client_for_url(lp_httpx::Lane::Emby, url);
        let mut req = client.get(url);
        for (k, v) in headers {
            req = req.header(k.as_str(), v.as_str());
        }
        let mut resp = tokio::time::timeout(FETCH_TIMEOUT, req.send())
            .await
            .map_err(|_| UpstreamErr::Network("取图超时".into()))?
            .map_err(|e| UpstreamErr::Network(format!("取图失败: {e}")))?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            let ra = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            return Err(UpstreamErr::Status(status, ra));
        }
        let mut out = Vec::new();
        while let Some(chunk) = tokio::time::timeout(FETCH_TIMEOUT, resp.chunk())
            .await
            .map_err(|_| UpstreamErr::Network("读图超时".into()))?
            .map_err(|e| UpstreamErr::Network(format!("读图失败: {e}")))?
        {
            let take = chunk.len().min(MAX_ONE_IMAGE.saturating_sub(out.len()));
            out.extend_from_slice(&chunk[..take]);
            if out.len() >= MAX_ONE_IMAGE {
                break;
            }
        }
        if out.is_empty() {
            return Err(UpstreamErr::Network("上游给了空响应".into()));
        }
        Ok(out)
    }

    pub(crate) async fn fetch_singleflight(
        &self,
        origin: &str,
        key: &str,
        upstream: &str,
        headers: &[(String, String)],
        want_h: u32,
        raw: bool,
    ) -> Result<Vec<u8>, UpstreamErr> {
        let (call, is_leader) = {
            let mut g = self.inflight.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = g.get(key) {
                (Arc::clone(existing), false)
            } else {
                let c = Arc::new(InflightCall {
                    notify: Arc::new(Notify::new()),
                    result: StdMutex::new(None),
                });
                g.insert(key.to_string(), Arc::clone(&c));
                (c, true)
            }
        };

        if !is_leader {
            loop {
                if let Some(res) = call.result.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                    return res;
                }
                call.notify.notified().await;
            }
        }

        let res = self
            .do_fetch_gated(origin, key, upstream, headers, want_h, raw)
            .await;

        *call.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(res.clone());
        self.inflight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key);
        call.notify.notify_waiters();
        res
    }

    async fn do_fetch_gated(
        &self,
        origin: &str,
        key: &str,
        upstream: &str,
        headers: &[(String, String)],
        want_h: u32,
        raw: bool,
    ) -> Result<Vec<u8>, UpstreamErr> {
        let _permit = tokio::time::timeout(FETCH_TIMEOUT, self.gate.acquire())
            .await
            .map_err(|_| UpstreamErr::Network("等待回源名额超时".into()))?
            .map_err(|_| UpstreamErr::Network("服务已关闭".into()))?;

        if let Some(b) = lp_imgcache::get_2l(key) {
            return Ok(b.to_vec());
        }
        let rem = self.cooldown_remaining(origin);
        if !rem.is_zero() {
            let secs = rem.as_secs().max(1);
            return Err(UpstreamErr::Status(429, secs.to_string()));
        }

        self.pace_origin(origin).await;
        let mut data = match self.fetch_upstream(upstream, headers).await {
            Ok(b) => b,
            Err(e) => {
                if let UpstreamErr::Status(429, ref ra) = e {
                    self.record_cooldown(origin, ra);
                }
                return Err(e);
            }
        };
        if !raw {
            data = downscale_limited(data, want_h).await;
        }
        if is_likely_image(&data) {
            lp_imgcache::put_2l(key, Arc::from(data.as_slice()));
        }
        Ok(data)
    }

    async fn handle_req(&self, req: Request<Incoming>) -> Response<Full<Bytes>> {
        if req.uri().path() != "/img" {
            return text_resp(StatusCode::NOT_FOUND, "not found");
        }
        let tok_hdr = req
            .headers()
            .get("x-lp-token")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if tok_hdr.is_empty() || !ct_eq(tok_hdr.as_bytes(), self.token.as_bytes()) {
            return text_resp(StatusCode::UNAUTHORIZED, "缺少或不正确的 X-LP-Token");
        }

        let q: HashMap<String, String> = req
            .uri()
            .query()
            .map(|qs| {
                url::form_urlencoded::parse(qs.as_bytes())
                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                    .collect()
            })
            .unwrap_or_default();

        let src = q.get("src").map(String::as_str).unwrap_or("");
        if src.starts_with(ACTOR_AVATAR_SCHEME) {
            return self.handle_actor_avatar(src, &q).await;
        }

        let Some(headers) = self.lookup(src) else {
            return text_resp(StatusCode::NOT_FOUND, "src 不在白名单里");
        };
        let Some(origin) = origin_of(src) else {
            return text_resp(StatusCode::NOT_FOUND, "src 无效");
        };

        let raw = self.is_raw(&origin);
        let (wq, hq) = if raw {
            ("", "")
        } else {
            (
                q.get("w").map(String::as_str).unwrap_or(""),
                q.get("h").map(String::as_str).unwrap_or(""),
            )
        };
        let upstream = match with_size(src, wq, hq) {
            Ok(u) => u,
            Err(e) => return text_resp(StatusCode::BAD_REQUEST, &e),
        };
        let want_h: u32 = if !raw && all_digits(hq) {
            hq.parse().unwrap_or(0)
        } else {
            0
        };
        let key = self.canonical_key(&origin, &upstream);
        let force_refresh = q.get("refresh").map(String::as_str) == Some("1");

        if !force_refresh {
            if let Some(b) = self.lookup_cached(&origin, src, &upstream, &key, wq, hq, raw) {
                let mut data = b.to_vec();
                if !raw && data.len() > HEAL_SIZE_THRESHOLD {
                    let shrunk = downscale_limited(data.clone(), want_h).await;
                    if shrunk.len() < data.len() {
                        data = shrunk;
                        lp_imgcache::put_2l(&key, Arc::from(data.as_slice()));
                    }
                }
                return write_image(data, true, raw);
            }
        }

        if q.get("cache_only").map(String::as_str) == Some("1") {
            return Response::builder()
                .status(StatusCode::NO_CONTENT)
                .body(Full::new(Bytes::new()))
                .unwrap();
        }

        let rem = self.cooldown_remaining(&origin);
        if !rem.is_zero() {
            let secs = rem.as_secs().max(1);
            return Response::builder()
                .status(StatusCode::TOO_MANY_REQUESTS)
                .header("Retry-After", secs.to_string())
                .body(Full::new(Bytes::from(format!(
                    "上游限流冷却中,请 {secs} 秒后重试"
                ))))
                .unwrap();
        }

        match self
            .fetch_singleflight(&origin, &key, &upstream, &headers, want_h, raw)
            .await
        {
            Ok(b) => write_image(b, false, raw),
            Err(UpstreamErr::Status(404 | 410, _)) | Err(UpstreamErr::NotFound) => {
                text_resp(StatusCode::NOT_FOUND, "上游图片不存在")
            }
            Err(UpstreamErr::Status(429, ra)) => {
                let wait = self.record_cooldown(&origin, &ra);
                let secs = wait.as_secs().max(1);
                Response::builder()
                    .status(StatusCode::TOO_MANY_REQUESTS)
                    .header("Retry-After", secs.to_string())
                    .body(Full::new(Bytes::from("上游 HTTP 429")))
                    .unwrap()
            }
            Err(e) => text_resp(StatusCode::BAD_GATEWAY, &e.to_string()),
        }
    }
}
