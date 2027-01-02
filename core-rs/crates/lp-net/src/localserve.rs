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
    unshrinkable: StdMutex<HashSet<String>>,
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

pub(crate) fn write_image_ex(
    bytes: impl Into<Bytes>,
    cached: bool,
    raw: bool,
    no_store: bool,
) -> Response<Full<Bytes>> {
    let bytes: Bytes = bytes.into();
    let ct = lp_imgcache::sniff(&bytes);
    let len = bytes.len();
    let cc = if no_store {
        "no-store"
    } else {
        "public, max-age=604800"
    };
    let mut b = Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", ct)
        .header("Content-Length", len.to_string())
        .header("Cache-Control", cc)
        .header("Access-Control-Allow-Origin", "*")
        .header("X-LP-Cache", if cached { "hit" } else { "miss" });
    if raw {
        b = b.header("X-LP-Raw", "1");
    }
    b.body(Full::new(bytes)).unwrap()
}

pub(crate) fn write_image(bytes: impl Into<Bytes>, cached: bool, raw: bool) -> Response<Full<Bytes>> {
    write_image_ex(bytes, cached, raw, false)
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
                unshrinkable: StdMutex::new(HashSet::new()),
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

    fn collect_lookup_candidates(
        &self,
        origin: &str,
        src: &str,
        upstream: &str,
        key: &str,
        wq: &str,
        hq: &str,
        raw: bool,
    ) -> Vec<(String, Option<String>)> {
        // 每项为 (查询键, 命中后需要额外回填到 L1 的 canonical 别名)
        let mut cands = Vec::with_capacity(8);
        cands.push((key.to_string(), None));
        if key != upstream {
            cands.push((upstream.to_string(), Some(key.to_string())));
        }
        if raw || !wq.is_empty() || !all_digits(hq) {
            return cands;
        }
        let Ok(want_h) = hq.parse::<u32>() else {
            return cands;
        };
        if want_h == 0 {
            return cands;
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
            cands.push((alt_key.clone(), None));
            if alt_key != alt_up {
                cands.push((alt_up, Some(alt_key)));
            }
        }
        cands
    }

    pub(crate) async fn lookup_cached_async(
        &self,
        origin: &str,
        src: &str,
        upstream: &str,
        key: &str,
        wq: &str,
        hq: &str,
        raw: bool,
    ) -> Option<Arc<[u8]>> {
        let cands = self.collect_lookup_candidates(origin, src, upstream, key, wq, hq, raw);
        // 1) 快路径：纯内存 L1 查询，微秒级零磁盘阻塞
        for (k, alias) in &cands {
            if let Some(b) = lp_imgcache::mem_get(k) {
                if let Some(ak) = alias {
                    lp_imgcache::mem_put(ak, Arc::clone(&b));
                }
                return Some(b);
            }
        }
        // 2) 慢路径：把全部 L2 磁盘 stat/read 移出 4 线程 Tokio worker，避免拖垮全局网络吞吐
        tokio::task::spawn_blocking(move || {
            for (k, alias) in cands {
                if let Some(b) = lp_imgcache::get_disk(&k) {
                    lp_imgcache::mem_put(&k, Arc::clone(&b));
                    if let Some(ak) = alias {
                        lp_imgcache::mem_put(&ak, Arc::clone(&b));
                    }
                    return Some(b);
                }
            }
            None
        })
        .await
        .ok()
        .flatten()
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

    pub(crate) async fn evict_cached_variants_async(&self, origin: &str, src: &str, keep_key: &str) {
        const EVICT_RUNGS: &[u32] = &[
            120, 180, 220, 240, 330, 450, 480, 600, 720, 800, 1080, 1440, 1920,
        ];
        let mut keys = HashSet::new();
        let raw_key = self.canonical_key(origin, src);
        keys.insert(src.to_string());
        keys.insert(raw_key);
        for &r in EVICT_RUNGS {
            let r_str = r.to_string();
            if let Ok(alt_up) = with_size(src, "", &r_str) {
                let alt_key = self.canonical_key(origin, &alt_up);
                keys.insert(alt_up);
                keys.insert(alt_key);
            }
        }
        let mut disk_keys = Vec::with_capacity(keys.len());
        for k in keys {
            if k != keep_key {
                lp_imgcache::mem_remove(&k);
                disk_keys.push(k);
            }
        }
        if !disk_keys.is_empty() {
            let _ = tokio::task::spawn_blocking(move || {
                for k in disk_keys {
                    lp_imgcache::remove_disk(&k);
                }
            })
            .await;
        }
    }

    pub(crate) async fn fetch_singleflight(
        &self,
        origin: &str,
        key: &str,
        upstream: &str,
        headers: &[(String, String)],
        want_h: u32,
        raw: bool,
        force_refresh: bool,
    ) -> Result<Vec<u8>, UpstreamErr> {
        let flight_key = if force_refresh {
            format!("{key}#refresh")
        } else {
            key.to_string()
        };
        let call = loop {
            let (call, is_leader, notified) = {
                let mut g = self.inflight.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(existing) = g.get(&flight_key) {
                    let c = Arc::clone(existing);
                    let n = c.notify.clone().notified_owned();
                    (c, false, Some(n))
                } else {
                    let c = Arc::new(InflightCall {
                        notify: Arc::new(Notify::new()),
                        result: StdMutex::new(None),
                    });
                    g.insert(flight_key.clone(), Arc::clone(&c));
                    (c, true, None)
                }
            };

            if is_leader {
                break call;
            }
            let mut notified = std::pin::pin!(notified.unwrap());
            notified.as_mut().enable();
            if let Some(res) = call.result.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                return res;
            }
            notified.await;
            if let Some(res) = call.result.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                return res;
            }
        };

        struct InflightGuard<'a> {
            inflight: &'a StdMutex<HashMap<String, Arc<InflightCall>>>,
            key: String,
            call: Arc<InflightCall>,
            done: bool,
        }
        impl Drop for InflightGuard<'_> {
            fn drop(&mut self) {
                if !self.done {
                    let mut rg = self.call.result.lock().unwrap_or_else(|e| e.into_inner());
                    if rg.is_none() {
                        *rg = Some(Err(UpstreamErr::Network("请求已取消".into())));
                    }
                    drop(rg);
                    self.inflight
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&self.key);
                    self.call.notify.notify_waiters();
                }
            }
        }
        let mut guard = InflightGuard {
            inflight: &self.inflight,
            key: flight_key.clone(),
            call: Arc::clone(&call),
            done: false,
        };

        let res = self
            .do_fetch_gated(origin, key, upstream, headers, want_h, raw, force_refresh)
            .await;

        *call.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(res.clone());
        self.inflight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&flight_key);
        guard.done = true;
        call.notify.notify_waiters();
        res
    }

    #[allow(clippy::too_many_arguments)]
    async fn do_fetch_gated(
        &self,
        origin: &str,
        key: &str,
        upstream: &str,
        headers: &[(String, String)],
        want_h: u32,
        raw: bool,
        force_refresh: bool,
    ) -> Result<Vec<u8>, UpstreamErr> {
        let _permit = tokio::time::timeout(FETCH_TIMEOUT, self.gate.acquire())
            .await
            .map_err(|_| UpstreamErr::Network("等待回源名额超时".into()))?
            .map_err(|_| UpstreamErr::Network("服务已关闭".into()))?;

        if !force_refresh {
            if let Some(b) = lp_imgcache::mem_get(key) {
                return Ok(b.to_vec());
            }
            let k_disk = key.to_string();
            if let Ok(Some(b)) = tokio::task::spawn_blocking(move || {
                let b = lp_imgcache::get_disk(&k_disk)?;
                lp_imgcache::mem_put(&k_disk, Arc::clone(&b));
                Some(b)
            })
            .await
            {
                return Ok(b.to_vec());
            }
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
            let arc: Arc<[u8]> = Arc::from(data.as_slice());
            lp_imgcache::mem_put(key, Arc::clone(&arc));
            let k_disk = key.to_string();
            tokio::task::spawn_blocking(move || lp_imgcache::put_disk(&k_disk, &arc));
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
            if let Some(b) = self
                .lookup_cached_async(&origin, src, &upstream, &key, wq, hq, raw)
                .await
            {
                let should_heal = !raw
                    && b.len() > HEAL_SIZE_THRESHOLD
                    && !self
                        .unshrinkable
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .contains(&key);
                if should_heal {
                    let orig_len = b.len();
                    let shrunk = downscale_limited(b.to_vec(), want_h).await;
                    if shrunk.len() < orig_len {
                        let arc: Arc<[u8]> = Arc::from(shrunk.as_slice());
                        lp_imgcache::mem_put(&key, Arc::clone(&arc));
                        let k_disk = key.clone();
                        tokio::task::spawn_blocking(move || lp_imgcache::put_disk(&k_disk, &arc));
                        return write_image(shrunk, true, raw);
                    } else {
                        let mut g = self.unshrinkable.lock().unwrap_or_else(|e| e.into_inner());
                        if g.len() >= 2048 {
                            g.clear();
                        }
                        g.insert(key.clone());
                    }
                }
                // L1 命中零拷贝输出：Bytes::from_owner 直接复用 Arc<[u8]>，免整图 to_vec() 拷贝
                return write_image(Bytes::from_owner(b), true, raw);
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
            .fetch_singleflight(&origin, &key, &upstream, &headers, want_h, raw, force_refresh)
            .await
        {
            Ok(b) => {
                if force_refresh {
                    self.evict_cached_variants_async(&origin, src, &key).await;
                }
                write_image_ex(b, false, raw, force_refresh)
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn force_refresh_bypasses_imgcache_and_evicts_other_rungs() {
        let tmp = std::env::temp_dir().join(format!("lp-localserve-refresh-{}", fastrand::u64(..)));
        let _ = std::fs::create_dir_all(&tmp);
        lp_paths::set_root(tmp.to_string_lossy().as_ref());

        // 1x1 valid PNGs with distinct trailing bytes so we can distinguish v1 vs v2
        let png_v1: Vec<u8> = vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D,
            0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82, 0x01,
        ];
        let mut png_v2 = png_v1.clone();
        *png_v2.last_mut().unwrap() = 0x02;

        let hits = Arc::new(AtomicUsize::new(0));
        let (up_addr, up_tx) = lp_httpx::runtime().block_on(async {
            let ln = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = ln.local_addr().unwrap();
            let (tx, mut rx) = oneshot::channel::<()>();
            let hits_c = Arc::clone(&hits);
            let b1 = png_v1.clone();
            let b2 = png_v2.clone();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = &mut rx => break,
                        acc = ln.accept() => {
                            let Ok((stream, _)) = acc else { break };
                            let h = Arc::clone(&hits_c);
                            let p1 = b1.clone();
                            let p2 = b2.clone();
                            tokio::spawn(async move {
                                let io = TokioIo::new(stream);
                                let svc = service_fn(move |_req: Request<Incoming>| {
                                    let n = h.fetch_add(1, Ordering::SeqCst);
                                    let body = if n == 0 { p1.clone() } else { p2.clone() };
                                    async move {
                                        Ok::<_, Infallible>(
                                            Response::builder()
                                                .status(StatusCode::OK)
                                                .header("Content-Type", "image/png")
                                                .body(Full::new(Bytes::from(body)))
                                                .unwrap(),
                                        )
                                    }
                                });
                                let _ = http1::Builder::new().serve_connection(io, svc).await;
                            });
                        }
                    }
                }
            });
            (addr, tx)
        });

        let srv = LocalServer::start().unwrap();
        let origin = format!("http://{up_addr}");
        srv.replace_allowlist(vec![(origin.clone(), vec![])]);

        let src = format!("{origin}/Items/view1/Images/Primary?quality=90");
        // 预先在另一高度档位写入旧缓存（模拟 MediaHubPage h=720 已缓存旧图）
        let other_rung_key = with_size(&src, "", "720").unwrap();
        lp_imgcache::put_2l(&other_rung_key, Arc::from(png_v1.as_slice()));

        let client = lp_httpx::client_for_url(lp_httpx::Lane::Emby, &srv.base_url());
        let enc_src: String = url::form_urlencoded::byte_serialize(src.as_bytes()).collect();
        let u_normal = format!("{}/img?src={enc_src}&h=480", srv.base_url());
        let u_refresh = format!("{}/img?src={enc_src}&h=480&refresh=1&v=1", srv.base_url());
        let tok = srv.token.clone();

        lp_httpx::runtime().block_on(async {
            // 1) 首次拉取（h=480）命中上游 v1
            let r1 = client
                .get(&u_normal)
                .header("X-LP-Token", &tok)
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap();
            assert_eq!(r1.as_ref(), png_v1.as_slice());
            assert_eq!(hits.load(Ordering::SeqCst), 1);

            // 2) 带 refresh=1 必须绕过 L1/L2 缓存回源拿到 v2，并清除 h=720 旧缓存
            let r2 = client
                .get(&u_refresh)
                .header("X-LP-Token", &tok)
                .send()
                .await
                .unwrap();
            assert_eq!(
                r2.headers()
                    .get("cache-control")
                    .and_then(|v| v.to_str().ok()),
                Some("no-store")
            );
            let b2 = r2.bytes().await.unwrap();
            assert_eq!(b2.as_ref(), png_v2.as_slice());
            assert_eq!(hits.load(Ordering::SeqCst), 2);
            assert!(lp_imgcache::get_2l(&other_rung_key).is_none());

            // 3) 后续普通请求（h=480）命中刚更新的 v2
            let r3 = client
                .get(&u_normal)
                .header("X-LP-Token", &tok)
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap();
            assert_eq!(r3.as_ref(), png_v2.as_slice());
            assert_eq!(hits.load(Ordering::SeqCst), 2);
        });

        srv.close();
        let _ = up_tx.send(());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn singleflight_leader_cancellation_does_not_deadlock_followers() {
        let srv = LocalServer::start().unwrap();
        let (up_addr, up_tx) = lp_httpx::runtime().block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let (tx, mut rx) = oneshot::channel::<()>();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = &mut rx => break,
                        acc = listener.accept() => {
                            let Ok((stream, _)) = acc else { break };
                            tokio::spawn(async move {
                                let io = TokioIo::new(stream);
                                let svc = service_fn(|_req: Request<Incoming>| async move {
                                    // 刻意延迟，让首个 leader 请求超时取消
                                    tokio::time::sleep(Duration::from_millis(600)).await;
                                    Ok::<_, Infallible>(
                                        Response::builder()
                                            .status(StatusCode::OK)
                                            .header("Content-Type", "image/png")
                                            .body(Full::new(Bytes::from_static(b"\x89PNG\r\n\x1a\n12345678")))
                                            .unwrap(),
                                    )
                                });
                                let _ = http1::Builder::new().serve_connection(io, svc).await;
                            });
                        }
                    }
                }
            });
            (addr, tx)
        });

        let origin = format!("http://{up_addr}");
        let url = format!("{origin}/slow.png");
        let inner = Arc::clone(&srv);
        lp_httpx::runtime().block_on(async {
            let i1 = Arc::clone(&inner);
            let o1 = origin.clone();
            let u1 = url.clone();
            let leader = tokio::spawn(async move {
                let _ = tokio::time::timeout(
                    Duration::from_millis(80),
                    i1.fetch_singleflight(&o1, &u1, &u1, &[], 0, true, false),
                )
                .await;
            });

            // 稍等让 leader 进入 inflight，再发 follower
            tokio::time::sleep(Duration::from_millis(25)).await;
            let res = tokio::time::timeout(
                Duration::from_secs(2),
                inner.fetch_singleflight(&origin, &url, &url, &[], 0, true, false),
            )
            .await;
            let _ = leader.await;
            assert!(res.is_ok(), "follower must not deadlock after leader cancellation");
            assert!(inner.inflight.lock().unwrap().is_empty());
        });

        srv.close();
        let _ = up_tx.send(());
    }
}
