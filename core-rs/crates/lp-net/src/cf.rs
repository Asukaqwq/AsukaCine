//! Cloudflare 线路优选反代、官方 IP 抽样与三阶段测速引擎（对齐 core/net/cf）。

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Either, Full};
use hyper::body::{Body, Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use reqwest::{Client, redirect};
use serde::Serialize;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};

const CF_IPV4_CIDRS: &[(&str, u32)] = &[
    ("173.245.48.0", 20),
    ("103.21.244.0", 22),
    ("103.22.200.0", 22),
    ("103.31.4.0", 22),
    ("141.101.64.0", 18),
    ("108.162.192.0", 18),
    ("190.93.240.0", 20),
    ("188.114.96.0", 20),
    ("197.234.240.0", 22),
    ("198.41.128.0", 17),
    ("162.158.0.0", 15),
    ("104.16.0.0", 13),
    ("104.24.0.0", 14),
    ("172.64.0.0", 13),
    ("131.0.72.0", 22),
];

const CF_IPV6_PREFIXES: &[&str] = &[
    "2400:cb00:2049",
    "2400:cb00:f00e",
    "2606:4700",
    "2606:4700:10",
    "2606:4700:130",
    "2606:4700:a",
    "2606:4700:a0",
    "2606:4700:a1",
    "2606:4700:a8",
    "2606:4700:a9",
    "2606:4700:b",
    "2606:4700:c",
    "2606:4700:d",
    "2606:4700:d0",
    "2606:4700:d1",
    "2606:4700:e",
    "2606:4700:e0",
    "2606:4700:e1",
    "2606:4700:e2",
    "2606:4700:e3",
    "2606:4700:e4",
    "2606:4700:e5",
    "2606:4700:e6",
    "2606:4700:e7",
    "2606:4700:f",
    "2606:4700:f1",
    "2606:4700:f2",
    "2606:4700:f3",
    "2606:4700:f4",
    "2606:4700:f5",
    "2803:f800:50",
    "2803:f800:51",
    "2a06:98c1:3100",
    "2a06:98c1:3101",
    "2a06:98c1:3102",
    "2a06:98c1:3103",
    "2a06:98c1:3104",
    "2a06:98c1:3105",
    "2a06:98c1:3106",
    "2a06:98c1:3107",
    "2a06:98c1:3108",
    "2a06:98c1:3109",
    "2a06:98c1:310a",
    "2a06:98c1:310b",
];

const BUILTIN_DOWNLOAD_FALLBACK: &str = "https://speed.cloudflare.com/__down?bytes=25000000";

static ROUTES: OnceLock<RwLock<HashMap<String, String>>> = OnceLock::new();

fn routes_lock() -> &'static RwLock<HashMap<String, String>> {
    ROUTES.get_or_init(|| RwLock::new(HashMap::new()))
}

fn norm_key(line_url: &str) -> String {
    line_url.trim().trim_end_matches('/').to_string()
}

pub fn local_url_for(line_url: &str) -> Option<String> {
    routes_lock()
        .read()
        .ok()?
        .get(&norm_key(line_url))
        .cloned()
}

pub fn bind(line_url: &str, local_url: &str) {
    if let Ok(mut g) = routes_lock().write() {
        g.insert(norm_key(line_url), local_url.to_string());
    }
}

pub fn unbind(line_url: &str) {
    if let Ok(mut g) = routes_lock().write() {
        g.remove(&norm_key(line_url));
    }
}

pub fn is_active(line_url: &str) -> bool {
    local_url_for(line_url).is_some()
}

pub fn all() -> HashMap<String, String> {
    routes_lock()
        .read()
        .map(|g| g.clone())
        .unwrap_or_default()
}

pub fn clear() {
    if let Ok(mut g) = routes_lock().write() {
        g.clear();
    }
}

pub fn local_base(upstream_url: &str, port: u16) -> String {
    let rest = upstream_url
        .split_once("://")
        .map(|(_, a)| a)
        .unwrap_or(upstream_url);
    let path = rest
        .find('/')
        .map(|i| rest[i..].trim_end_matches('/'))
        .unwrap_or("");
    format!("http://127.0.0.1:{port}{path}")
}

pub fn split_upstream(raw_url: &str) -> (String, String, u16) {
    let (scheme, rest) = match raw_url.split_once("://") {
        Some((s, a)) if !s.is_empty() => (s.to_string(), a),
        Some((_, a)) => ("https".to_string(), a),
        None => ("https".to_string(), raw_url),
    };
    let authority = rest.split('/').next().unwrap_or(rest);
    let default_port: u16 = if scheme.eq_ignore_ascii_case("http") {
        80
    } else {
        443
    };
    let split_at = if let Some(b) = authority.rfind(']') {
        authority[b..].find(':').map(|i| b + i)
    } else {
        authority.rfind(':')
    };
    let Some(idx) = split_at else {
        return (scheme, authority.to_string(), default_port);
    };
    let port = authority[idx + 1..].parse::<u16>().unwrap_or(default_port);
    (scheme, authority[..idx].to_string(), port)
}

pub fn sample_v4(n: usize) -> Vec<String> {
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let (base_s, ones) = CF_IPV4_CIDRS[fastrand::usize(..CF_IPV4_CIDRS.len())];
        let Ok(base_ip) = base_s.parse::<Ipv4Addr>() else {
            continue;
        };
        let base = u32::from(base_ip);
        let host_bits = 32 - ones;
        let mut host = if host_bits > 0 && host_bits < 32 {
            fastrand::u32(..) & ((1u32 << host_bits) - 1)
        } else {
            0
        };
        if (host & 0xFF) == 0 || (host & 0xFF) == 0xFF {
            host = (host & !0xFF) | 1;
        }
        out.push(Ipv4Addr::from(base | host).to_string());
    }
    out
}

pub fn sample_v6(n: usize) -> Vec<String> {
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let prefix = CF_IPV6_PREFIXES[fastrand::usize(..CF_IPV6_PREFIXES.len())];
        let hi = fastrand::u16(..);
        let lo = fastrand::u16(..);
        out.push(format!("{prefix}::{hi:x}:{lo:x}"));
    }
    out
}

fn build_pinned_client(host: &str, port: u16, ip: &str, allow_insecure: bool, timeout: Option<Duration>) -> Result<Client, String> {
    let parsed_ip: IpAddr = ip
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse()
        .map_err(|_| format!("无效的优选 IP: {ip}"))?;
    let host_clean = host.trim_start_matches('[').trim_end_matches(']');
    let sock = SocketAddr::new(parsed_ip, port);
    let mut b = Client::builder()
        .no_proxy()
        .redirect(redirect::Policy::none())
        .resolve(host_clean, sock)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .danger_accept_invalid_certs(allow_insecure);
    if let Some(t) = timeout {
        b = b.timeout(t);
    }
    b.build().map_err(|e| e.to_string())
}

struct ProxyInner {
    ip: String,
    client: Client,
    scheme: String,
    host: String,
    port: u16,
    allow_insecure: bool,
}

/// 运行中的本地 CF 优选反代句柄。
pub struct CfHandle {
    pub port: u16,
    inner: Arc<RwLock<ProxyInner>>,
    closed: AtomicBool,
    stop_tx: Mutex<Option<oneshot::Sender<()>>>,
}

impl CfHandle {
    pub fn pinned_ip(&self) -> String {
        self.inner
            .read()
            .map(|g| g.ip.clone())
            .unwrap_or_default()
    }

    pub fn update_ip(&self, ip: &str) {
        if ip.is_empty() {
            return;
        }
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if g.ip == ip {
            return;
        }
        if let Ok(c) = build_pinned_client(&g.host, g.port, ip, g.allow_insecure, None) {
            g.ip = ip.to_string();
            g.client = c;
        }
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

impl Drop for CfHandle {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn start_proxy(
    scheme: &str,
    host: &str,
    port: u16,
    ip: &str,
    allow_insecure: bool,
) -> Result<CfHandle, String> {
    if ip.trim().is_empty() {
        return Err("没有可用的优选 IP".into());
    }
    let client = build_pinned_client(host, port, ip, allow_insecure, None)?;
    let inner = Arc::new(RwLock::new(ProxyInner {
        ip: ip.to_string(),
        client,
        scheme: scheme.to_string(),
        host: host.to_string(),
        port,
        allow_insecure,
    }));

    let (port_bound, stop_tx) = lp_httpx::runtime().block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("起本地反代失败: {e}"))?;
        let local_port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let (tx, mut rx) = oneshot::channel::<()>();
        let st = Arc::clone(&inner);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut rx => break,
                    acc = listener.accept() => {
                        let Ok((stream, _)) = acc else { break };
                        let st_conn = Arc::clone(&st);
                        tokio::spawn(async move {
                            let io = TokioIo::new(stream);
                            let svc = service_fn(move |req: Request<Incoming>| {
                                let st_req = Arc::clone(&st_conn);
                                async move { Ok::<_, Infallible>(proxy_once(st_req, req).await) }
                            });
                            let _ = http1::Builder::new().keep_alive(false).serve_connection(io, svc).await;
                        });
                    }
                }
            }
        });
        Ok::<_, String>((local_port, tx))
    })?;

    Ok(CfHandle {
        port: port_bound,
        inner,
        closed: AtomicBool::new(false),
        stop_tx: Mutex::new(Some(stop_tx)),
    })
}

pub(crate) struct StreamChannelBody {
    pub(crate) rx: mpsc::Receiver<Result<Bytes, std::io::Error>>,
}

impl Body for StreamChannelBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(Ok(b))) => Poll::Ready(Some(Ok(Frame::data(b)))),
            Poll::Ready(Some(Err(e))) => Poll::Ready(Some(Err(e))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

pub(crate) type ProxyBody = Either<Full<Bytes>, StreamChannelBody>;

async fn proxy_once(state: Arc<RwLock<ProxyInner>>, req: Request<Incoming>) -> Response<ProxyBody> {
    let (client, scheme, host, port) = {
        let g = state.read().unwrap_or_else(|e| e.into_inner());
        (g.client.clone(), g.scheme.clone(), g.host.clone(), g.port)
    };
    let path_q = req
        .uri()
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or("/");
    let target_url = format!("{scheme}://{host}:{port}{path_q}");
    let method = req.method().clone();
    let in_headers = req.headers().clone();

    let body_bytes = match req.into_body().collect().await {
        Ok(b) => b.to_bytes(),
        Err(e) => {
            return Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .header("Connection", "close")
                .body(Either::Left(Full::new(Bytes::from(format!("读请求体失败: {e}")))))
                .unwrap();
        }
    };

    let mut out_req = client.request(method, &target_url);
    for (k, v) in &in_headers {
        let name = k.as_str();
        if name.eq_ignore_ascii_case("host")
            || name.eq_ignore_ascii_case("connection")
            || name.eq_ignore_ascii_case("x-forwarded-for")
            || name.eq_ignore_ascii_case("content-length")
        {
            continue;
        }
        out_req = out_req.header(k, v);
    }
    if !body_bytes.is_empty() {
        out_req = out_req.body(body_bytes);
    }

    match out_req.send().await {
        Ok(mut resp) => {
            let status = resp.status();
            let hdrs = resp.headers().clone();
            let mut builder = Response::builder().status(status);
            for (k, v) in &hdrs {
                if k.as_str().eq_ignore_ascii_case("connection")
                    || k.as_str().eq_ignore_ascii_case("transfer-encoding")
                {
                    continue;
                }
                builder = builder.header(k, v);
            }
            // 流式转发响应体（有界背压通道），避免大视频整片读入内存 OOM；客户端断开时自动终止上游拉取。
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
                            let _ = tx
                                .send(Err(std::io::Error::new(
                                    std::io::ErrorKind::Other,
                                    e.to_string(),
                                )))
                                .await;
                            break;
                        }
                    }
                }
            });
            // 必须声明 Connection: close，避免 mpv/ffmpeg 管线化 Range 卡死；保留上游原始 Content-Length 不重复追加。
            builder
                .header("Connection", "close")
                .body(Either::Right(StreamChannelBody { rx }))
                .unwrap()
        }
        Err(e) => Response::builder()
            .status(StatusCode::BAD_GATEWAY)
            .header("Connection", "close")
            .body(Either::Left(Full::new(Bytes::from(format!("反代上游连不上: {e}")))))
            .unwrap(),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TestResult {
    pub ip: String,
    pub latency_ms: i64,
    pub loss_rate: f64,
    pub download_kbps: Option<f64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub colo: String,
}

#[derive(Debug, Clone)]
pub struct SpeedOptions {
    pub sample_count: usize,
    pub latency_concurrency: usize,
    pub ping_samples: usize,
    pub ping_timeout: Duration,
    pub max_loss_rate: f64,
    pub max_latency_ms: i64,
    pub latency_keep_top: usize,
    pub download_wanted: usize,
    pub download_duration: Duration,
    pub min_download_kbps: f64,
    pub test_url: String,
    pub ip_mode: String,
    pub validate_host: String,
}

impl Default for SpeedOptions {
    fn default() -> Self {
        Self {
            sample_count: 256,
            latency_concurrency: 64,
            ping_samples: 4,
            ping_timeout: Duration::from_secs(1),
            max_loss_rate: 0.5,
            max_latency_ms: 500,
            latency_keep_top: 24,
            download_wanted: 8,
            download_duration: Duration::from_secs(4),
            min_download_kbps: 2000.0,
            test_url: std::env::var("LP_CF_TEST_URL").unwrap_or_default(),
            ip_mode: "auto".to_string(),
            validate_host: String::new(),
        }
    }
}

fn score(r: &TestResult) -> f64 {
    let mbps = r.download_kbps.map(|k| (k / 1000.0).min(100.0)).unwrap_or(0.0);
    r.latency_ms as f64 - mbps * 3.0
}

fn sock_addr_443(ip: &str) -> Option<SocketAddr> {
    let addr: IpAddr = ip.parse().ok()?;
    Some(SocketAddr::new(addr, 443))
}

async fn has_ipv6() -> bool {
    for ip in ["2606:4700:4700::1111", "2606:4700:4700::1001"] {
        if let Some(sa) = sock_addr_443(ip) {
            if tokio::time::timeout(Duration::from_millis(800), TcpStream::connect(sa))
                .await
                .map(|r| r.is_ok())
                .unwrap_or(false)
            {
                return true;
            }
        }
    }
    false
}

async fn measure_latency(ip: String, samples: usize, timeout: Duration) -> Option<TestResult> {
    let sa = sock_addr_443(&ip)?;
    let mut ok_cnt = 0usize;
    let mut total_ms = 0i64;
    for _ in 0..samples.max(1) {
        let t0 = Instant::now();
        if tokio::time::timeout(timeout, TcpStream::connect(sa))
            .await
            .map(|r| r.is_ok())
            .unwrap_or(false)
        {
            ok_cnt += 1;
            total_ms += t0.elapsed().as_millis() as i64;
        }
    }
    if ok_cnt == 0 {
        return None;
    }
    Some(TestResult {
        ip,
        latency_ms: ((total_ms as f64) / (ok_cnt as f64) + 0.5) as i64,
        loss_rate: (samples.saturating_sub(ok_cnt) as f64) / (samples.max(1) as f64),
        download_kbps: None,
        colo: String::new(),
    })
}

async fn http_validate_rtt(ip: &str, host: &str) -> Option<(i64, String)> {
    let client = build_pinned_client(host, 443, ip, true, Some(Duration::from_secs(4))).ok()?;
    let url = format!("https://{host}/cdn-cgi/trace");
    let t0 = Instant::now();
    let resp = client
        .get(&url)
        .header("User-Agent", "Mozilla/5.0 LinPlayer-SpeedTest")
        .send()
        .await
        .ok()?;
    let rtt = t0.elapsed().as_millis() as i64;
    let status = resp.status().as_u16();
    let is_cf = resp.headers().contains_key("cf-ray")
        || resp
            .headers()
            .get("server")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_ascii_lowercase().contains("cloudflare"))
            .unwrap_or(false);
    let body = resp.text().await.unwrap_or_default();
    let mut colo = String::new();
    for line in body.lines() {
        if let Some(v) = line.trim().strip_prefix("colo=") {
            colo = v.trim().to_string();
            break;
        }
    }
    let valid = (200..400).contains(&status)
        || (is_cf && !matches!(status, 521 | 522 | 523 | 525));
    if valid { Some((rtt, colo)) } else { None }
}

async fn measure_download(ip: &str, opts: &SpeedOptions) -> Option<f64> {
    let dl_url = if opts.test_url.trim().is_empty() {
        BUILTIN_DOWNLOAD_FALLBACK
    } else {
        opts.test_url.trim()
    };
    let parsed = url::Url::parse(dl_url).ok()?;
    let host = parsed.host_str()?;
    let client = build_pinned_client(
        host,
        443,
        ip,
        true,
        Some(opts.download_duration + Duration::from_secs(8)),
    )
    .ok()?;
    let mut resp = client
        .get(dl_url)
        .header("User-Agent", "Mozilla/5.0 LinPlayer-SpeedTest")
        .send()
        .await
        .ok()?;
    if resp.status().as_u16() != 200 {
        return None;
    }
    let t0 = Instant::now();
    let mut total: usize = 0;
    while t0.elapsed() < opts.download_duration {
        match resp.chunk().await {
            Ok(Some(c)) => total += c.len(),
            _ => break,
        }
    }
    let secs = t0.elapsed().as_secs_f64();
    if secs <= 0.05 || total < 65536 {
        return None;
    }
    Some((total as f64 / 1024.0) / secs)
}

pub fn speed_test(opts: SpeedOptions) -> Vec<TestResult> {
    lp_httpx::runtime().block_on(speed_test_async(opts))
}

async fn speed_test_async(opts: SpeedOptions) -> Vec<TestResult> {
    let mode = match opts.ip_mode.as_str() {
        "v4" | "v6" | "dual" => opts.ip_mode.as_str(),
        _ => {
            if has_ipv6().await {
                "dual"
            } else {
                "v4"
            }
        }
    };
    let ips: Vec<String> = match mode {
        "v4" => sample_v4(opts.sample_count),
        "v6" => sample_v6(opts.sample_count),
        _ => {
            let half = (opts.sample_count + 1) / 2;
            let mut v = sample_v4(half);
            v.extend(sample_v6(half));
            v
        }
    };
    if ips.is_empty() {
        return Vec::new();
    }

    // 阶段 1：并发 TCP 握手测延迟
    let sem = Arc::new(tokio::sync::Semaphore::new(opts.latency_concurrency.max(1)));
    let mut handles = Vec::with_capacity(ips.len());
    for ip in ips {
        let s = Arc::clone(&sem);
        let samples = opts.ping_samples;
        let to = opts.ping_timeout;
        handles.push(tokio::spawn(async move {
            let _p = s.acquire().await.ok()?;
            measure_latency(ip, samples, to).await
        }));
    }
    let mut latency = Vec::new();
    for h in handles {
        if let Ok(Some(r)) = h.await {
            if r.loss_rate <= opts.max_loss_rate && r.latency_ms <= opts.max_latency_ms {
                latency.push(r);
            }
        }
    }
    if latency.is_empty() {
        return Vec::new();
    }
    latency.sort_by(|a, b| {
        a.latency_ms
            .cmp(&b.latency_ms)
            .then_with(|| a.loss_rate.total_cmp(&b.loss_rate))
    });
    latency.truncate(opts.latency_keep_top);

    // 阶段 2：HTTPS /cdn-cgi/trace 真实 RTT 校验
    let check_host = if opts.validate_host.trim().is_empty() {
        "speed.cloudflare.com".to_string()
    } else {
        opts.validate_host.trim().to_string()
    };
    let sem2 = Arc::new(tokio::sync::Semaphore::new(16));
    let mut v_handles = Vec::with_capacity(latency.len());
    for mut cand in latency {
        let s = Arc::clone(&sem2);
        let host = check_host.clone();
        v_handles.push(tokio::spawn(async move {
            let _p = s.acquire().await.ok()?;
            let (rtt, colo) = http_validate_rtt(&cand.ip, &host).await?;
            if rtt > 0 {
                cand.latency_ms = rtt;
            }
            cand.colo = colo;
            Some(cand)
        }));
    }
    let mut validated = Vec::new();
    for h in v_handles {
        if let Ok(Some(r)) = h.await {
            validated.push(r);
        }
    }
    if validated.is_empty() {
        return Vec::new();
    }
    validated.sort_by_key(|r| r.latency_ms);

    // 阶段 3：顺序下载测速
    let mut downloaded = Vec::new();
    for mut cand in validated.clone() {
        if downloaded.len() >= opts.download_wanted {
            break;
        }
        if let Some(kbps) = measure_download(&cand.ip, &opts).await {
            if kbps > 0.0 {
                cand.download_kbps = Some(kbps);
                downloaded.push(cand);
            }
        }
    }
    if downloaded.is_empty() {
        return validated;
    }
    downloaded.sort_by(|a, b| score(a).total_cmp(&score(b)));
    if opts.min_download_kbps > 0.0 {
        let qualified: Vec<TestResult> = downloaded
            .iter()
            .filter(|r| r.download_kbps.unwrap_or(0.0) >= opts.min_download_kbps)
            .cloned()
            .collect();
        if !qualified.is_empty() {
            return qualified;
        }
    }
    downloaded
}
