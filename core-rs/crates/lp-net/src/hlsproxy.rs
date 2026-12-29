//! 本地 HLS (.m3u8) 转发代理（绕开 Android libmpv 系统 CA 限制并支持自定义 Header，对齐 core/net/hlsproxy）。

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use bytes::Bytes;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::header::{HeaderName, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use regex::Regex;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use url::Url;

const MAX_PLAYLIST_BYTES: usize = 8 * 1024 * 1024;
const MAX_ENTRIES: usize = 65536;

fn uri_attr_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"URI="([^"]+)""#).unwrap())
}

fn safe_ext_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\.[a-z0-9]{1,8}$").unwrap())
}

#[derive(Clone)]
struct Entry {
    upstream: String,
    is_playlist: bool,
    ext: String,
}

struct HlsInner {
    upstream: String,
    token: String,
    ua: String,
    headers: HashMap<String, String>,
    reg: RwLock<(HashMap<usize, Entry>, HashMap<String, usize>, usize)>,
}

pub struct HlsHandle {
    pub url: String,
    inner: Arc<HlsInner>,
    closed: AtomicBool,
    stop_tx: Mutex<Option<oneshot::Sender<()>>>,
}

impl HlsHandle {
    pub fn upstream(&self) -> &str {
        &self.inner.upstream
    }

    pub fn close(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(tx) = self.stop_tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for HlsHandle {
    fn drop(&mut self) {
        self.close();
    }
}

fn safe_ext_of(raw_url: &str) -> String {
    let Ok(u) = Url::parse(raw_url) else {
        return String::new();
    };
    let path = u.path();
    let Some(dot) = path.rfind('.') else {
        return String::new();
    };
    if path[dot..].contains('/') {
        return String::new();
    }
    let ext = path[dot..].to_ascii_lowercase();
    if safe_ext_re().is_match(&ext) {
        ext
    } else {
        String::new()
    }
}

fn is_playlist_path(raw_url: &str) -> bool {
    matches!(safe_ext_of(raw_url).as_str(), ".m3u8" | ".m3u")
}

impl HlsInner {
    fn local_path_for(&self, id: usize, e: &Entry) -> String {
        if e.is_playlist {
            format!("/{}/m/{id}.m3u8", self.token)
        } else {
            format!("/{}/s/{id}{}", self.token, e.ext)
        }
    }

    fn register(&self, upstream: &str, is_playlist: bool) -> Option<String> {
        let mut g = self.reg.write().unwrap_or_else(|e| e.into_inner());
        if let Some(&id) = g.1.get(upstream) {
            if let Some(e) = g.0.get_mut(&id) {
                if is_playlist {
                    e.is_playlist = true;
                }
                return Some(self.local_path_for(id, e));
            }
        }
        if g.0.len() >= MAX_ENTRIES {
            return None;
        }
        let id = g.2;
        g.2 += 1;
        let e = Entry {
            upstream: upstream.to_string(),
            is_playlist,
            ext: safe_ext_of(upstream),
        };
        let lp = self.local_path_for(id, &e);
        g.0.insert(id, e);
        g.1.insert(upstream.to_string(), id);
        Some(lp)
    }

    fn lookup(&self, id: usize) -> Option<Entry> {
        self.reg
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .0
            .get(&id)
            .cloned()
    }

    fn resolve_and_register(&self, raw_ref: &str, base: &Url, force_playlist: bool) -> String {
        let r = raw_ref.trim();
        if r.is_empty() {
            return raw_ref.to_string();
        }
        if let Ok(abs) = Url::parse(r) {
            if abs.scheme() != "http" && abs.scheme() != "https" {
                return raw_ref.to_string();
            }
        }
        let Ok(resolved) = base.join(r) else {
            return raw_ref.to_string();
        };
        if (resolved.scheme() != "http" && resolved.scheme() != "https") || resolved.host_str().is_none() {
            return raw_ref.to_string();
        }
        let s = resolved.as_str();
        let as_pl = force_playlist || is_playlist_path(s);
        self.register(s, as_pl).unwrap_or_else(|| raw_ref.to_string())
    }

    fn rewrite_m3u8(&self, body: &str, base: &Url) -> String {
        let mut out = Vec::new();
        let mut next_is_playlist = false;
        for raw_line in body.split('\n') {
            let line = raw_line.trim_end_matches('\r');
            let trimmed = line.trim();
            if trimmed.is_empty() {
                out.push(line.to_string());
                continue;
            }
            if trimmed.starts_with('#') {
                let upper = trimmed.to_ascii_uppercase();
                if upper.starts_with("#EXT-X-STREAM-INF:") {
                    next_is_playlist = true;
                }
                if line.contains("URI=\"") {
                    let tag_is_pl = upper.starts_with("#EXT-X-MEDIA:")
                        || upper.starts_with("#EXT-X-I-FRAME-STREAM-INF:")
                        || upper.starts_with("#EXT-X-RENDITION-REPORT:");
                    let rewritten = uri_attr_re()
                        .replace_all(line, |caps: &regex::Captures| {
                            let u = self.resolve_and_register(&caps[1], base, tag_is_pl);
                            format!("URI=\"{u}\"")
                        })
                        .into_owned();
                    out.push(rewritten);
                } else {
                    out.push(line.to_string());
                }
                continue;
            }
            let rewritten = self.resolve_and_register(trimmed, base, next_is_playlist);
            next_is_playlist = false;
            out.push(rewritten);
        }
        out.join("\n")
    }
}

pub fn start(
    master_url: &str,
    ua: &str,
    headers: HashMap<String, String>,
) -> Result<HlsHandle, String> {
    let parsed = Url::parse(master_url.trim()).map_err(|_| "无效的 HLS 上游地址".to_string())?;
    if (parsed.scheme() != "http" && parsed.scheme() != "https") || parsed.host_str().is_none() {
        return Err("无效的 HLS 上游地址".into());
    }
    let mut tok = [0u8; 16];
    for b in &mut tok {
        *b = fastrand::u8(..);
    }
    let token = hex::encode(tok);
    let ua_eff = if ua.trim().is_empty() {
        lp_httpx::ua()
    } else {
        ua.trim().to_string()
    };
    let inner = Arc::new(HlsInner {
        upstream: parsed.to_string(),
        token,
        ua: ua_eff,
        headers,
        reg: RwLock::new((HashMap::new(), HashMap::new(), 0)),
    });
    let root_path = inner
        .register(parsed.as_str(), true)
        .ok_or_else(|| "注册 HLS 根地址失败".to_string())?;

    let (addr, stop_tx) = lp_httpx::runtime().block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("监听本地 HLS 代理端口失败: {e}"))?;
        let local = listener.local_addr().map_err(|e| e.to_string())?;
        let (tx, mut rx) = oneshot::channel::<()>();
        let st = Arc::clone(&inner);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut rx => break,
                    acc = listener.accept() => {
                        let Ok((stream, _)) = acc else { break };
                        let st_c = Arc::clone(&st);
                        tokio::spawn(async move {
                            let io = TokioIo::new(stream);
                            let svc = service_fn(move |req: Request<Incoming>| {
                                let s = Arc::clone(&st_c);
                                async move { Ok::<_, Infallible>(serve_hls(s, req).await) }
                            });
                            let _ = http1::Builder::new().serve_connection(io, svc).await;
                        });
                    }
                }
            }
        });
        Ok::<_, String>((local, tx))
    })?;

    Ok(HlsHandle {
        url: format!("http://{addr}{root_path}"),
        inner,
        closed: AtomicBool::new(false),
        stop_tx: Mutex::new(Some(stop_tx)),
    })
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

async fn serve_hls(st: Arc<HlsInner>, req: Request<Incoming>) -> Response<Full<Bytes>> {
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return Response::builder()
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .body(Full::new(Bytes::from_static(b"method not allowed")))
            .unwrap();
    }
    let parts: Vec<&str> = req.uri().path().trim_start_matches('/').split('/').collect();
    if parts.len() != 3 || !ct_eq(parts[0].as_bytes(), st.token.as_bytes()) {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Full::new(Bytes::new()))
            .unwrap();
    }
    if parts[1] != "m" && parts[1] != "s" {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Full::new(Bytes::new()))
            .unwrap();
    }
    let id_str = parts[2].split('.').next().unwrap_or("");
    let Ok(id) = id_str.parse::<usize>() else {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Full::new(Bytes::new()))
            .unwrap();
    };
    let Some(ent) = st.lookup(id) else {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Full::new(Bytes::new()))
            .unwrap();
    };

    let client = lp_httpx::client_for_url(lp_httpx::Lane::Emby, &ent.upstream);
    let mut out = client.request(req.method().clone(), &ent.upstream);
    out = out.header("User-Agent", &st.ua);
    for (k, v) in &st.headers {
        out = out.header(k, v);
    }
    for k in ["range", "if-range"] {
        if let Some(v) = req.headers().get(k) {
            out = out.header(k, v);
        }
    }

    let resp = match out.send().await {
        Ok(r) => r,
        Err(e) => {
            return Response::builder()
                .status(StatusCode::BAD_GATEWAY)
                .body(Full::new(Bytes::from(format!("upstream error: {e}"))))
                .unwrap();
        }
    };
    let status = resp.status();
    let final_url = resp.url().clone();
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let looks_pl = ent.is_playlist
        || ct.contains("mpegurl")
        || ct.contains("application/vnd.apple.mpegurl");

    let mut pass_headers = Vec::new();
    for k in ["content-type", "content-range", "accept-ranges"] {
        if let Some(v) = resp.headers().get(k) {
            if let (Ok(hn), Ok(hv)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_bytes(v.as_bytes()),
            ) {
                pass_headers.push((hn, hv));
            }
        }
    }

    if req.method() == Method::HEAD || !status.is_success() || !looks_pl {
        let data = if req.method() == Method::HEAD {
            Bytes::new()
        } else {
            resp.bytes().await.unwrap_or_default()
        };
        let mut b = Response::builder().status(status);
        for (k, v) in pass_headers {
            b = b.header(k, v);
        }
        return b
            .header("Content-Length", data.len().to_string())
            .body(Full::new(data))
            .unwrap();
    }

    let raw = match resp.bytes().await {
        Ok(b) if b.len() <= MAX_PLAYLIST_BYTES => b,
        _ => {
            return Response::builder()
                .status(StatusCode::BAD_GATEWAY)
                .body(Full::new(Bytes::from_static(b"playlist read error")))
                .unwrap();
        }
    };
    let trimmed = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&raw);
    let text = String::from_utf8_lossy(trimmed);
    if !text.trim_start().starts_with("#EXTM3U") {
        let mut b = Response::builder().status(status);
        for (k, v) in pass_headers {
            b = b.header(k, v);
        }
        return b
            .header("Content-Length", raw.len().to_string())
            .body(Full::new(raw))
            .unwrap();
    }

    let rewritten = st.rewrite_m3u8(&text, &final_url);
    let out_bytes = Bytes::from(rewritten);
    Response::builder()
        .status(status)
        .header("Content-Type", "application/vnd.apple.mpegurl; charset=utf-8")
        .header("Cache-Control", "no-store")
        .header("Content-Length", out_bytes.len().to_string())
        .body(Full::new(out_bytes))
        .unwrap()
}
