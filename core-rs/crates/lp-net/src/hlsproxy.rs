//! 本地 HLS (.m3u8) 转发代理（绕开 Android libmpv 系统 CA 限制并支持自定义 Header，对齐 core/net/hlsproxy）。

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use bytes::Bytes;
use http_body_util::{Either, Full};
use hyper::body::Incoming;
use hyper::header::{HeaderName, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use regex::Regex;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use url::Url;

use crate::cf::{ProxyBody, StreamChannelBody};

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

async fn serve_hls(st: Arc<HlsInner>, req: Request<Incoming>) -> Response<ProxyBody> {
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return Response::builder()
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .body(Either::Left(Full::new(Bytes::from_static(
                b"method not allowed",
            ))))
            .unwrap();
    }
    let parts: Vec<&str> = req.uri().path().trim_start_matches('/').split('/').collect();
    if parts.len() != 3 || !ct_eq(parts[0].as_bytes(), st.token.as_bytes()) {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Either::Left(Full::new(Bytes::new())))
            .unwrap();
    }
    if parts[1] != "m" && parts[1] != "s" {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Either::Left(Full::new(Bytes::new())))
            .unwrap();
    }
    let id_str = parts[2].split('.').next().unwrap_or("");
    let Ok(id) = id_str.parse::<usize>() else {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Either::Left(Full::new(Bytes::new())))
            .unwrap();
    };
    let Some(ent) = st.lookup(id) else {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Either::Left(Full::new(Bytes::new())))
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

    let mut resp = match out.send().await {
        Ok(r) => r,
        Err(e) => {
            return Response::builder()
                .status(StatusCode::BAD_GATEWAY)
                .body(Either::Left(Full::new(Bytes::from(format!(
                    "upstream error: {e}"
                )))))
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
        let mut b = Response::builder().status(status);
        for (k, v) in pass_headers {
            b = b.header(k, v);
        }
        if let Some(cl) = resp.headers().get("content-length") {
            if let Ok(hv) = HeaderValue::from_bytes(cl.as_bytes()) {
                b = b.header("content-length", hv);
            }
        }
        if req.method() == Method::HEAD {
            return b.body(Either::Left(Full::new(Bytes::new()))).unwrap();
        }
        // 媒体分片（.ts/.m4s/byte-range fMP4）走有界背压流式转发：避免整片进堆 OOM、降低 TTFB，且向上传播断流错误
        let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(8);
        tokio::spawn(async move {
            loop {
                match resp.chunk().await {
                    Ok(Some(chunk)) => {
                        if !chunk.is_empty() && tx.send(Ok(chunk)).await.is_err() {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        let _ = tx.send(Err(std::io::Error::other(e.to_string()))).await;
                        break;
                    }
                }
            }
        });
        return b
            .header("Connection", "close")
            .body(Either::Right(StreamChannelBody { rx }))
            .unwrap();
    }

    let raw = match resp.bytes().await {
        Ok(b) if b.len() <= MAX_PLAYLIST_BYTES => b,
        _ => {
            return Response::builder()
                .status(StatusCode::BAD_GATEWAY)
                .body(Either::Left(Full::new(Bytes::from_static(
                    b"playlist read error",
                ))))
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
            .body(Either::Left(Full::new(raw)))
            .unwrap();
    }

    let rewritten = st.rewrite_m3u8(&text, &final_url);
    let out_bytes = Bytes::from(rewritten);
    Response::builder()
        .status(status)
        .header("Content-Type", "application/vnd.apple.mpegurl; charset=utf-8")
        .header("Cache-Control", "no-store")
        .header("Content-Length", out_bytes.len().to_string())
        .body(Either::Left(Full::new(out_bytes)))
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[test]
    fn hls_segment_streams_without_buffering_and_propagates_truncation() {
        let rt = lp_httpx::runtime();
        let (upstream_addr, full_done) = rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let full_done = Arc::new(AtomicBool::new(false));
            let done_c = Arc::clone(&full_done);
            tokio::spawn(async move {
                for _ in 0..3 {
                    let Ok((mut s, _)) = listener.accept().await else {
                        break;
                    };
                    let mut req_buf = [0u8; 1024];
                    let n = tokio::io::AsyncReadExt::read(&mut s, &mut req_buf)
                        .await
                        .unwrap_or(0);
                    let req_line = String::from_utf8_lossy(&req_buf[..n]);
                    if req_line.starts_with("GET /index.m3u8") {
                        let body = "#EXTM3U\n#EXTINF:4.0,\nseg_ok.ts\n#EXTINF:4.0,\nseg_drop.ts\n";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = s.write_all(resp.as_bytes()).await;
                    } else if req_line.starts_with("GET /seg_ok.ts") {
                        let total = 2 * 1024 * 1024usize;
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                        );
                        let _ = s.write_all(hdr.as_bytes()).await;
                        let chunk = vec![0xABu8; 64 * 1024];
                        for _ in 0..(total / chunk.len()) {
                            if s.write_all(&chunk).await.is_err() {
                                break;
                            }
                            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                        }
                        done_c.store(true, Ordering::Release);
                    } else if req_line.starts_with("GET /seg_drop.ts") {
                        let hdr = "HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nContent-Length: 1048576\r\nConnection: close\r\n\r\n";
                        let _ = s.write_all(hdr.as_bytes()).await;
                        let _ = s.write_all(&vec![0xCDu8; 16 * 1024]).await;
                    }
                }
            });
            (addr, full_done)
        });

        let handle = start(
            &format!("http://{upstream_addr}/index.m3u8"),
            "test-ua",
            HashMap::new(),
        )
        .unwrap();

        rt.block_on(async {
            let cli = reqwest::Client::new();
            let base = Url::parse(&handle.url).unwrap();
            let pl = cli.get(&handle.url).send().await.unwrap().text().await.unwrap();
            let urls: Vec<String> = pl
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .map(|l| base.join(l).unwrap().to_string())
                .collect();
            assert_eq!(urls.len(), 2);

            let mut r1 = cli.get(&urls[0]).send().await.unwrap();
            assert_eq!(r1.status(), reqwest::StatusCode::OK);
            assert_eq!(r1.content_length(), Some(2 * 1024 * 1024));
            let first = r1.chunk().await.unwrap().unwrap();
            assert!(!first.is_empty());
            assert!(
                !full_done.load(Ordering::Acquire),
                "first chunk should arrive before upstream finishes sending"
            );
            let mut total = first.len();
            while let Some(c) = r1.chunk().await.unwrap() {
                total += c.len();
            }
            assert_eq!(total, 2 * 1024 * 1024);

            let r2 = cli.get(&urls[1]).send().await.unwrap();
            assert_eq!(r2.content_length(), Some(1_048_576));
            let body_res = r2.bytes().await;
            assert!(
                body_res.is_err() || body_res.unwrap().len() < 1_048_576,
                "truncated upstream must not silently succeed with complete body"
            );
        });
        handle.close();
    }
}
