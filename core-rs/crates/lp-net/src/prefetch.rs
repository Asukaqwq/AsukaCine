//! 多线程流式环形预取代理（4 MiB 边收边吐 Live + 3 槽位钉住环形磁盘缓存 + 坏交织直透 + 302 max-age，对齐 core/net/prefetch）。

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::{Client, redirect};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, oneshot};

pub const CHUNK_SIZE: i64 = 4 * 1024 * 1024;
pub const MAX_READ_AHEAD: i64 = 64 * 1024 * 1024;
const DEFAULT_CHUNK_TIMEOUT: Duration = Duration::from_secs(20);
const RESOLVE_MARGIN: Duration = Duration::from_secs(30);
const THRASH_JUMP_BYTES: i64 = 32 * 1024 * 1024;
const THRASH_WINDOW: Duration = Duration::from_secs(3);
const THRASH_THRESHOLD: usize = 6;

pub type ResignFn = Arc<dyn Fn() -> String + Send + Sync>;
pub type ResignWithHeadersFn = Arc<dyn Fn() -> (String, HashMap<String, String>) + Send + Sync>;

static CACHE_SEQ: AtomicU64 = AtomicU64::new(0);

fn read_ahead_bytes(threads: usize, cache_limit: i64) -> i64 {
    let floor = (CHUNK_SIZE * threads as i64).min(MAX_READ_AHEAD);
    cache_limit.clamp(floor, MAX_READ_AHEAD)
}

// ---------------------------------------------------------------- Live 边收边吐载体

struct LiveInner {
    data: Vec<u8>,
    done: bool,
}

struct Live {
    base: usize,
    cap: usize,
    inner: Mutex<LiveInner>,
    notify: Notify,
}

impl Live {
    fn new(cap: usize) -> Arc<Self> {
        Self::new_based(0, cap)
    }

    fn new_based(base: usize, cap: usize) -> Arc<Self> {
        Arc::new(Self {
            base,
            cap,
            inner: Mutex::new(LiveInner {
                data: Vec::with_capacity(cap.min(256 * 1024)),
                done: false,
            }),
            notify: Notify::new(),
        })
    }

    fn len(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).data.len()
    }

    fn feed(&self, skip: &mut usize, mut b: &[u8]) {
        if *skip >= b.len() {
            *skip -= b.len();
            return;
        }
        b = &b[*skip..];
        *skip = 0;
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let room = self.cap.saturating_sub(g.data.len());
            if room > 0 {
                let take = room.min(b.len());
                g.data.extend_from_slice(&b[..take]);
            }
        }
        self.notify.notify_waiters();
    }

    fn slice_from(&self, at: usize) -> Option<Vec<u8>> {
        if at < self.base {
            return None;
        }
        let i = at - self.base;
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.data.len() <= i {
            return None;
        }
        Some(g.data[i..].to_vec())
    }

    fn bytes(&self) -> Vec<u8> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .data
            .clone()
    }

    fn finish(&self) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).done = true;
        self.notify.notify_waiters();
    }

    fn is_done(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).done
    }
}

// ---------------------------------------------------------------- 环形磁盘缓存（头 + 尾 2 段钉住）

struct TempDiskFile {
    file: Option<File>,
    path: PathBuf,
}

impl TempDiskFile {
    fn as_file(&self) -> Option<&File> {
        self.file.as_ref()
    }
}

impl Drop for TempDiskFile {
    fn drop(&mut self) {
        // Windows 必须先关闭打开句柄再删文件，保证最后一个并发读/写 Arc 释放后 .part 必删不泄漏
        drop(self.file.take());
        let _ = fs::remove_file(&self.path);
    }
}

struct DiskInner {
    file: Option<Arc<TempDiskFile>>,
    slots: HashMap<i64, i64>,
    writing_slots: HashSet<i64>,
}

struct DiskCache {
    inner: Mutex<DiskInner>,
    ring: i64,
    total: i64,
}

fn sweep_orphans(dir: &std::path::Path) {
    let me = format!("s{}_", std::process::id());
    let Ok(ents) = fs::read_dir(dir) else { return };
    for ent in ents.flatten() {
        let name = ent.file_name();
        let s = name.to_string_lossy();
        if s.ends_with(".part") && !s.starts_with(&me) {
            let _ = fs::remove_file(ent.path());
        }
    }
}

#[cfg(windows)]
fn file_write_at(f: &File, data: &[u8], offset: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    let mut written = 0usize;
    while written < data.len() {
        let n = f.seek_write(&data[written..], offset + written as u64)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "write zero",
            ));
        }
        written += n;
    }
    Ok(())
}

#[cfg(not(windows))]
fn file_write_at(f: &File, data: &[u8], offset: u64) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    let mut written = 0usize;
    while written < data.len() {
        let n = f.write_at(&data[written..], offset + written as u64)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "write zero",
            ));
        }
        written += n;
    }
    Ok(())
}

#[cfg(windows)]
fn file_read_at(f: &File, buf: &mut [u8], offset: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    let mut read = 0usize;
    while read < buf.len() {
        let n = f.seek_read(&mut buf[read..], offset + read as u64)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "eof",
            ));
        }
        read += n;
    }
    Ok(())
}

#[cfg(not(windows))]
fn file_read_at(f: &File, buf: &mut [u8], offset: u64) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    let mut read = 0usize;
    while read < buf.len() {
        let n = f.read_at(&mut buf[read..], offset + read as u64)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "eof",
            ));
        }
        read += n;
    }
    Ok(())
}

impl DiskCache {
    fn new(total: i64, cache_bytes: i64, threads: usize) -> Result<Self, String> {
        let dir = lp_paths::prefetch_cache();
        fs::create_dir_all(&dir).map_err(|e| format!("建预取目录失败: {e}"))?;
        sweep_orphans(&dir);
        let seq = CACHE_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("s{}_{total}_{seq}.part", std::process::id()));
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(true)
            .open(&path)
            .map_err(|e| format!("建缓存文件失败: {e}"))?;
        let mut want = (cache_bytes / CHUNK_SIZE).max((threads * 2) as i64);
        let all = (total + CHUNK_SIZE - 1) / CHUNK_SIZE;
        if want > all {
            want = all;
        }
        want = want.max(1);
        Ok(Self {
            inner: Mutex::new(DiskInner {
                file: Some(Arc::new(TempDiskFile {
                    file: Some(file),
                    path,
                })),
                slots: HashMap::new(),
                writing_slots: HashSet::new(),
            }),
            ring: want,
            total,
        })
    }

    fn slot_of(&self, c: i64) -> i64 {
        if self.ring < 5 || self.total <= 0 {
            return c % self.ring;
        }
        let last = (self.total + CHUNK_SIZE - 1) / CHUNK_SIZE - 1;
        if c == 0 {
            self.ring - 3
        } else if c == last - 1 {
            self.ring - 2
        } else if c == last {
            self.ring - 1
        } else {
            c % (self.ring - 3)
        }
    }

    fn pinned(&self, c: i64) -> bool {
        if self.ring < 5 || self.total <= 0 {
            return false;
        }
        let last = (self.total + CHUNK_SIZE - 1) / CHUNK_SIZE - 1;
        c == 0 || c == last || c == last - 1
    }

    fn has(&self, c: i64) -> bool {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.slots.get(&self.slot_of(c)).copied() == Some(c)
    }

    fn slots_snapshot(&self) -> HashMap<i64, i64> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .slots
            .clone()
    }

    fn put(&self, c: i64, data: &[u8]) -> bool {
        let slot = self.slot_of(c);
        let file = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if g.writing_slots.contains(&slot) {
                return false;
            }
            g.slots.remove(&slot);
            let Some(f) = g.file.as_ref().cloned() else {
                return false;
            };
            g.writing_slots.insert(slot);
            f
        };
        let res = match file.as_file() {
            Some(f) => file_write_at(f, data, (slot * CHUNK_SIZE) as u64),
            None => Err(std::io::Error::other("closed")),
        };
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.writing_slots.remove(&slot);
        if res.is_err() || g.file.is_none() {
            return false;
        }
        g.slots.insert(slot, c);
        true
    }

    fn get(&self, c: i64, len: usize) -> Option<Vec<u8>> {
        let slot = self.slot_of(c);
        let file = {
            let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if g.writing_slots.contains(&slot) || g.slots.get(&slot).copied() != Some(c) {
                return None;
            }
            Arc::clone(g.file.as_ref()?)
        };
        let mut buf = vec![0u8; len];
        file_read_at(file.as_file()?, &mut buf, (slot * CHUNK_SIZE) as u64).ok()?;
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.slots.get(&slot).copied() != Some(c) {
            return None;
        }
        Some(buf)
    }

    async fn put_async(self: &Arc<Self>, c: i64, data: Vec<u8>) -> bool {
        let disk = Arc::clone(self);
        tokio::task::spawn_blocking(move || disk.put(c, &data))
            .await
            .unwrap_or(false)
    }

    async fn get_async(self: &Arc<Self>, c: i64, len: usize) -> Option<Vec<u8>> {
        let disk = Arc::clone(self);
        tokio::task::spawn_blocking(move || disk.get(c, len))
            .await
            .ok()
            .flatten()
    }

    fn close(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        // 丢弃最后持有者时由 TempDiskFile::drop 先关句柄再删文件，彻底杜绝 Windows 句柄占用导致的 .part 残留
        let _old = g.file.take();
        g.slots.clear();
    }
}

// ---------------------------------------------------------------- Origin & Handle

struct UpstreamState {
    url: String,
    resolved: String,
    resolved_exp: Option<Instant>,
    resign_disabled: bool,
    headers: HashMap<String, String>,
    ua: String,
}

#[derive(Default)]
struct ThrashState {
    last_start: i64,
    last_at: Option<Instant>,
    hits: usize,
}

struct Origin {
    up: Mutex<UpstreamState>,
    total_size: i64,
    content_type: String,
    threads: usize,
    read_ahead_chunks: i64,
    closed: AtomicBool,
    stop_notify: Notify,
    resign_mu: tokio::sync::Mutex<()>,
    on_invalid: Option<ResignFn>,
    on_invalid_headers: Option<ResignWithHeadersFn>,
    disk: Arc<DiskCache>,
    live_map: Mutex<HashMap<i64, Arc<Live>>>,
    thrash: Mutex<ThrashState>,
    direct_bypass: AtomicBool,
    probes: AtomicI64,
}

pub struct PrefetchHandle {
    pub url: String,
    pub cached_url: String,
    origin: Arc<Origin>,
    stop_tx: Mutex<Option<oneshot::Sender<()>>>,
}

impl PrefetchHandle {
    pub fn upstream(&self) -> String {
        self.origin
            .up
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .url
            .clone()
    }

    pub fn cached_spans(&self) -> Vec<[f64; 2]> {
        let total_size = self.origin.total_size;
        if total_size <= 0 {
            return Vec::new();
        }
        let total = total_size as f64;
        let chunks = (total_size + CHUNK_SIZE - 1) / CHUNK_SIZE;
        let slots = self.origin.disk.slots_snapshot();
        let mut out = Vec::new();
        let mut run: Option<i64> = None;
        for c in 0..chunks {
            if slots.get(&self.origin.disk.slot_of(c)).copied() == Some(c) {
                if run.is_none() {
                    run = Some(c);
                }
            } else if let Some(s) = run.take() {
                let a = (s * CHUNK_SIZE) as f64 / total;
                let b = ((c * CHUNK_SIZE) as f64 / total).min(1.0);
                out.push([a, b]);
            }
        }
        if let Some(s) = run {
            let a = (s * CHUNK_SIZE) as f64 / total;
            let b = ((chunks * CHUNK_SIZE) as f64 / total).min(1.0);
            out.push([a, b]);
        }
        out
    }

    pub fn close(&self) {
        if self.origin.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        self.origin.stop_notify.notify_waiters();
        if let Some(tx) = self.stop_tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = tx.send(());
        }
        self.origin.disk.close();
    }
}

impl Drop for PrefetchHandle {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn start(
    upstream_url: &str,
    threads: usize,
    cache_limit: i64,
    on_invalid: Option<ResignFn>,
) -> Result<PrefetchHandle, String> {
    let threads = threads.clamp(2, 4);
    let read_ahead = (read_ahead_bytes(threads, cache_limit) / CHUNK_SIZE).max(1);
    start_internal(
        upstream_url,
        threads,
        cache_limit,
        read_ahead,
        lp_httpx::preload_ua(),
        HashMap::new(),
        on_invalid,
        None,
    )
}

pub fn start_with_headers(
    upstream_url: &str,
    threads: usize,
    cache_limit: i64,
    ua: &str,
    headers: HashMap<String, String>,
    on_invalid_headers: Option<ResignWithHeadersFn>,
) -> Result<PrefetchHandle, String> {
    let threads = threads.clamp(2, 4);
    let ua_eff = if ua.trim().is_empty() {
        lp_httpx::ua()
    } else {
        ua.trim().to_string()
    };
    let read_ahead = (read_ahead_bytes(threads, cache_limit) / CHUNK_SIZE).max(1);
    start_internal(
        upstream_url,
        threads,
        cache_limit,
        read_ahead,
        ua_eff,
        headers,
        None,
        on_invalid_headers,
    )
}

pub fn start_passthrough(
    upstream_url: &str,
    cache_limit: i64,
    on_invalid: Option<ResignFn>,
) -> Result<PrefetchHandle, String> {
    start_internal(
        upstream_url,
        2,
        cache_limit,
        1,
        lp_httpx::ua(),
        HashMap::new(),
        on_invalid,
        None,
    )
}

fn max_age_from_header(val: &str) -> Option<Duration> {
    for part in val.split(',') {
        let p = part.trim();
        if p.eq_ignore_ascii_case("no-store") || p.eq_ignore_ascii_case("no-cache") {
            return None;
        }
        if let Some((k, v)) = p.split_once('=') {
            if k.trim().eq_ignore_ascii_case("max-age") {
                if let Ok(secs) = v.trim().trim_matches('"').parse::<u64>() {
                    if secs > 0 {
                        return Some(Duration::from_secs(secs));
                    }
                }
            }
        }
    }
    None
}

struct CachedNoRedirectClients {
    proxy: String,
    strict: Client,
    lax: Client,
}

static NO_REDIRECT_CLIENTS: std::sync::OnceLock<Mutex<Option<CachedNoRedirectClients>>> =
    std::sync::OnceLock::new();

fn build_no_redirect_client_raw(allow_insecure: bool, proxy: &str) -> Result<Client, String> {
    let mut b = Client::builder()
        .redirect(redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(DEFAULT_CHUNK_TIMEOUT)
        .danger_accept_invalid_certs(allow_insecure);
    if !proxy.is_empty() {
        let p_owned = proxy.to_string();
        b = b.proxy(reqwest::Proxy::custom(move |u| {
            if lp_httpx::is_loopback_url(u.as_str()) {
                None::<String>
            } else {
                Some(p_owned.clone())
            }
        }));
    } else {
        b = b.no_proxy();
    }
    b.build().map_err(|e| format!("构建预取 Client 失败: {e}"))
}

fn no_redirect_client(url: &str) -> Result<Client, String> {
    let allow_insecure = lp_httpx::tlspolicy::allows_url(url);
    let proxy = lp_httpx::proxy_url();
    let cache = NO_REDIRECT_CLIENTS.get_or_init(|| Mutex::new(None));
    let mut g = cache.lock().unwrap_or_else(|e| e.into_inner());
    let need_rebuild = match g.as_ref() {
        Some(c) => c.proxy != proxy,
        None => true,
    };
    if need_rebuild {
        let strict = build_no_redirect_client_raw(false, &proxy)?;
        let lax = build_no_redirect_client_raw(true, &proxy)?;
        *g = Some(CachedNoRedirectClients {
            proxy,
            strict,
            lax,
        });
    }
    let entry = g.as_ref().unwrap();
    Ok(if allow_insecure {
        entry.lax.clone()
    } else {
        entry.strict.clone()
    })
}

/// 手动跟随最多 10 跳 3xx，同时捕获每跳最小的 `Cache-Control: max-age` 与自定义 Header 透传。
async fn send_following_redirects(
    start_url: &str,
    range: Option<&str>,
    ua: &str,
    headers: &HashMap<String, String>,
) -> Result<(reqwest::Response, String, Option<Duration>), String> {
    let mut cur = start_url.to_string();
    let mut min_ttl: Option<Duration> = None;
    for _ in 0..10 {
        let client = no_redirect_client(&cur)?;
        let mut req = client.get(&cur);
        if !ua.is_empty() {
            req = req.header("User-Agent", ua);
        }
        for (k, v) in headers {
            req = req.header(k.as_str(), v.as_str());
        }
        if let Some(rng) = range {
            req = req.header("Range", rng);
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        let status = resp.status();
        if status.is_redirection() {
            if let Some(cc) = resp.headers().get("cache-control").and_then(|v| v.to_str().ok()) {
                if let Some(d) = max_age_from_header(cc) {
                    min_ttl = Some(min_ttl.map(|old| old.min(d)).unwrap_or(d));
                }
            }
            let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok()) else {
                return Ok((resp, cur, min_ttl));
            };
            let base = url::Url::parse(&cur).map_err(|e| e.to_string())?;
            cur = base.join(loc).map_err(|e| e.to_string())?.to_string();
            continue;
        }
        return Ok((resp, cur, min_ttl));
    }
    Err("重定向超过 10 跳".into())
}

#[allow(clippy::too_many_arguments)]
fn start_internal(
    upstream_url: &str,
    threads: usize,
    cache_limit: i64,
    read_ahead_chunks: i64,
    ua: String,
    headers: HashMap<String, String>,
    on_invalid: Option<ResignFn>,
    on_invalid_headers: Option<ResignWithHeadersFn>,
) -> Result<PrefetchHandle, String> {
    let up_str = upstream_url.to_string();
    lp_httpx::runtime().block_on(async move {
        // 探总大小 + Content-Type + 302 落点
        let (resp, final_url, ttl) = tokio::time::timeout(
            Duration::from_secs(8),
            send_following_redirects(&up_str, Some("bytes=0-0"), &ua, &headers),
        )
        .await
        .map_err(|_| "探测文件大小超时".to_string())??;

        let ct = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .filter(|s| !s.is_empty())
            .unwrap_or("video/mp4")
            .to_string();
        let total_size = resp
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok())
            .and_then(|cr| cr.rsplit_once('/').map(|(_, t)| t.trim()))
            .and_then(|t| t.parse::<i64>().ok())
            .unwrap_or(0);
        drop(resp);

        if total_size <= 0 {
            return Err("上游没给文件大小,无法代理(调用方回退直连)".into());
        }

        let disk = Arc::new(DiskCache::new(total_size, cache_limit, threads)?);
        let (resolved, resolved_exp) = if final_url != up_str {
            let exp = ttl.map(|d| {
                if d > RESOLVE_MARGIN {
                    Instant::now() + (d - RESOLVE_MARGIN)
                } else {
                    Instant::now() + d
                }
            });
            (final_url, exp)
        } else {
            (String::new(), None)
        };

        let origin = Arc::new(Origin {
            up: Mutex::new(UpstreamState {
                url: up_str,
                resolved,
                resolved_exp,
                resign_disabled: false,
                headers,
                ua,
            }),
            total_size,
            content_type: ct,
            threads,
            read_ahead_chunks,
            closed: AtomicBool::new(false),
            stop_notify: Notify::new(),
            resign_mu: tokio::sync::Mutex::new(()),
            on_invalid,
            on_invalid_headers,
            disk,
            live_map: Mutex::new(HashMap::new()),
            thrash: Mutex::new(ThrashState::default()),
            direct_bypass: AtomicBool::new(false),
            probes: AtomicI64::new(0),
        });

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("起本地预取代理失败: {e}"))?;
        let local_addr = listener.local_addr().map_err(|e| e.to_string())?;
        let (tx, mut rx) = oneshot::channel::<()>();

        let o_loop = Arc::clone(&origin);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut rx => break,
                    acc = listener.accept() => {
                        let Ok((stream, _)) = acc else { break };
                        let o_c = Arc::clone(&o_loop);
                        tokio::spawn(async move {
                            let _ = o_c.handle_conn(stream).await;
                        });
                    }
                }
            }
        });

        Ok(PrefetchHandle {
            url: format!("http://{local_addr}/stream"),
            cached_url: format!("http://{local_addr}/cached"),
            origin,
            stop_tx: Mutex::new(Some(tx)),
        })
    })
}

impl Origin {
    fn chunk_len(&self, c: i64) -> usize {
        let start = c * CHUNK_SIZE;
        let end = (start + CHUNK_SIZE).min(self.total_size);
        (end - start).max(0) as usize
    }

    fn over(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    fn upstream_url(&self) -> (String, bool, String, HashMap<String, String>) {
        let mut g = self.up.lock().unwrap_or_else(|e| e.into_inner());
        if !g.resolved.is_empty() {
            if let Some(exp) = g.resolved_exp {
                if Instant::now() >= exp {
                    g.resolved.clear();
                    g.resolved_exp = None;
                }
            }
        }
        if !g.resolved.is_empty() {
            (g.resolved.clone(), true, g.ua.clone(), g.headers.clone())
        } else {
            (g.url.clone(), false, g.ua.clone(), g.headers.clone())
        }
    }

    fn note_resolved(&self, requested: &str, final_url: &str, ttl: Option<Duration>) {
        if final_url.is_empty() || final_url == requested {
            return;
        }
        let mut g = self.up.lock().unwrap_or_else(|e| e.into_inner());
        g.resolved = final_url.to_string();
        g.resolved_exp = ttl.map(|d| {
            if d > RESOLVE_MARGIN {
                Instant::now() + (d - RESOLVE_MARGIN)
            } else {
                Instant::now() + d
            }
        });
    }

    fn drop_resolved(&self) {
        let mut g = self.up.lock().unwrap_or_else(|e| e.into_inner());
        g.resolved.clear();
        g.resolved_exp = None;
    }

    async fn refresh_upstream(&self) {
        let prev_url = {
            let g = self.up.lock().unwrap_or_else(|e| e.into_inner());
            if (self.on_invalid.is_none() && self.on_invalid_headers.is_none())
                || g.resign_disabled
                || self.over()
            {
                return;
            }
            g.url.clone()
        };
        let _guard = self.resign_mu.lock().await;
        {
            let g = self.up.lock().unwrap_or_else(|e| e.into_inner());
            if g.resign_disabled || self.over() || g.url != prev_url {
                return;
            }
        }
        let (fresh, fresh_headers) = if let Some(ref cb) = self.on_invalid_headers {
            let cb = Arc::clone(cb);
            tokio::task::spawn_blocking(move || cb())
                .await
                .unwrap_or_default()
        } else if let Some(ref cb) = self.on_invalid {
            let cb = Arc::clone(cb);
            let u = tokio::task::spawn_blocking(move || cb())
                .await
                .unwrap_or_default();
            (u, HashMap::new())
        } else {
            return;
        };
        let mut g = self.up.lock().unwrap_or_else(|e| e.into_inner());
        if fresh.trim().is_empty() {
            if !self.over() {
                g.resign_disabled = true;
            }
            return;
        }
        g.url = fresh;
        if !fresh_headers.is_empty() {
            g.headers = fresh_headers;
        }
        g.resolved.clear();
        g.resolved_exp = None;
    }

    fn live_begin(&self, c: i64) -> (Arc<Live>, bool) {
        let mut m = self.live_map.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = m.get(&c) {
            // 多连接同 chunk 去重：直接复用在途 Live，不重复发 4 MiB 上游请求
            return (Arc::clone(existing), false);
        }
        let l = Live::new(self.chunk_len(c));
        m.insert(c, Arc::clone(&l));
        (l, true)
    }

    fn live_end(&self, c: i64, me: &Arc<Live>, registered: bool) {
        me.finish();
        if !registered {
            return;
        }
        let mut m = self.live_map.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cur) = m.get(&c) {
            if Arc::ptr_eq(cur, me) {
                m.remove(&c);
            }
        }
    }

    fn live_get(&self, c: i64) -> Option<Arc<Live>> {
        self.live_map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&c)
            .cloned()
    }

    fn note_range_jump(&self, start: i64) -> bool {
        if self.direct_bypass.load(Ordering::Acquire) {
            return true;
        }
        let mut g = self.thrash.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if g.last_at
            .map(|t| now.duration_since(t) > THRASH_WINDOW)
            .unwrap_or(true)
        {
            g.last_at = Some(now);
            g.last_start = start;
            g.hits = 0;
            return false;
        }
        let delta = (start - g.last_start).abs();
        g.last_start = start;
        g.last_at = Some(now);
        if delta >= THRASH_JUMP_BYTES {
            g.hits += 1;
            if g.hits >= THRASH_THRESHOLD {
                self.direct_bypass.store(true, Ordering::Release);
                return true;
            }
        }
        false
    }

    async fn fetch_chunk(&self, c: i64, live: &Arc<Live>, cancel: &AtomicBool) -> Option<Vec<u8>> {
        let start = c * CHUNK_SIZE + live.base as i64;
        let end = c * CHUNK_SIZE + self.chunk_len(c) as i64 - 1;
        let want = live.cap;

        for attempt in 0..3 {
            if self.over() || cancel.load(Ordering::Acquire) {
                return None;
            }
            let (u, used_resolved, ua, hdrs) = self.upstream_url();
            self.probes.fetch_add(1, Ordering::Relaxed);
            let rng = format!("bytes={start}-{end}");

            let mut bad_addr = false;
            match tokio::time::timeout(
                DEFAULT_CHUNK_TIMEOUT,
                send_following_redirects(&u, Some(&rng), &ua, &hdrs),
            )
            .await
            {
                Ok(Ok((mut resp, final_url, ttl))) => {
                    let st = resp.status().as_u16();
                    if st == 429 {
                        let ra = resp
                            .headers()
                            .get("retry-after")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        lp_httpx::cooldown::record_cooldown(&u, ra, Duration::from_secs(15));
                        return None;
                    }
                    let range_required = start > 0 || (want as i64) < self.total_size;
                    if (range_required && st != 206) || (!range_required && st != 206 && st != 200) {
                        bad_addr = true;
                    } else {
                        self.note_resolved(&u, &final_url, ttl);
                        let mut skip = live.len();
                        loop {
                            if self.over() || cancel.load(Ordering::Acquire) {
                                return None;
                            }
                            if live.len() >= want {
                                break;
                            }
                            match tokio::time::timeout(DEFAULT_CHUNK_TIMEOUT, resp.chunk()).await {
                                Ok(Ok(Some(chunk))) => {
                                    live.feed(&mut skip, &chunk);
                                    if live.len() >= want {
                                        break;
                                    }
                                }
                                Ok(Ok(None)) => break,
                                Ok(Err(_)) => break,
                                Err(_) => {
                                    bad_addr = true;
                                    break;
                                }
                            }
                        }
                        if !bad_addr && live.len() == want {
                            return Some(live.bytes());
                        }
                    }
                }
                Ok(Err(_)) => {}
                Err(_) => bad_addr = true,
            }

            if bad_addr {
                if used_resolved {
                    self.drop_resolved();
                } else {
                    self.refresh_upstream().await;
                }
            }
            if attempt < 2 {
                tokio::time::sleep(Duration::from_millis(300 * (attempt + 1) as u64)).await;
            }
        }
        None
    }

    fn cached_run(&self, start: i64, end: i64) -> i64 {
        let mut n = 0i64;
        let mut pos = start;
        while pos <= end {
            let c = pos / CHUNK_SIZE;
            if !self.disk.has(c) {
                break;
            }
            let seg_end = (c * CHUNK_SIZE + self.chunk_len(c) as i64 - 1).min(end);
            n += seg_end - pos + 1;
            pos = seg_end + 1;
        }
        n
    }

    async fn serve_direct(
        &self,
        mut sock: TcpStream,
        start: i64,
        end: i64,
        has_range: bool,
    ) -> std::io::Result<()> {
        for attempt in 0..2 {
            if self.over() {
                return Ok(());
            }
            let (u, used_resolved, ua, hdrs) = self.upstream_url();
            let rng = if has_range {
                Some(format!("bytes={start}-{end}"))
            } else {
                None
            };
            match send_following_redirects(&u, rng.as_deref(), &ua, &hdrs).await {
                Ok((mut resp, final_url, ttl)) => {
                    let st = resp.status().as_u16();
                    if st == 206 || (200..300).contains(&st) {
                        self.note_resolved(&u, &final_url, ttl);
                        let ct = resp
                            .headers()
                            .get("content-type")
                            .and_then(|v| v.to_str().ok())
                            .filter(|s| !s.is_empty())
                            .unwrap_or(&self.content_type);
                        let cl = resp
                            .content_length()
                            .map(|v| v as i64)
                            .unwrap_or(end - start + 1);
                        let mut head = String::new();
                        if has_range && st == 206 {
                            head.push_str("HTTP/1.1 206 Partial Content\r\n");
                            if let Some(cr) =
                                resp.headers().get("content-range").and_then(|v| v.to_str().ok())
                            {
                                head.push_str(&format!("Content-Range: {cr}\r\n"));
                            } else {
                                head.push_str(&format!(
                                    "Content-Range: bytes {start}-{end}/{}\r\n",
                                    self.total_size
                                ));
                            }
                        } else {
                            head.push_str("HTTP/1.1 200 OK\r\n");
                        }
                        head.push_str("Accept-Ranges: bytes\r\nConnection: close\r\n");
                        head.push_str(&format!("Content-Type: {ct}\r\nContent-Length: {cl}\r\n\r\n"));
                        sock.write_all(head.as_bytes()).await?;
                        while let Ok(Some(chunk)) = resp.chunk().await {
                            if self.over() {
                                break;
                            }
                            sock.write_all(&chunk).await?;
                        }
                        return Ok(());
                    }
                    if attempt == 0 {
                        if used_resolved {
                            self.drop_resolved();
                        } else {
                            self.refresh_upstream().await;
                        }
                    }
                }
                Err(_) if attempt == 0 => {
                    if used_resolved {
                        self.drop_resolved();
                    }
                }
                Err(_) => return Ok(()),
            }
        }
        Ok(())
    }

    async fn handle_conn(self: Arc<Self>, sock: TcpStream) -> std::io::Result<()> {
        let mut br = BufReader::new(sock);
        let mut method = "GET".to_string();
        let mut path = "/".to_string();
        let mut range_start = 0i64;
        let mut range_end = -1i64;
        let mut has_range = false;
        let mut first = true;
        loop {
            let mut line = String::new();
            let n = br.read_line(&mut line).await?;
            if n == 0 {
                return Ok(());
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if first {
                let mut parts = trimmed.split_whitespace();
                if let Some(m) = parts.next() {
                    method = m.to_string();
                }
                if let Some(p) = parts.next() {
                    path = p.to_string();
                }
                first = false;
                continue;
            }
            if trimmed.is_empty() {
                break;
            }
            if let Some((k, v)) = trimmed.split_once(':') {
                if k.trim().eq_ignore_ascii_case("range") {
                    if let Some((s, e)) = parse_range(v.trim()) {
                        range_start = s;
                        range_end = e;
                        has_range = true;
                    }
                }
            }
        }
        let mut sock = br.into_inner();
        let cached_only = path == "/cached";

        if has_range && range_start >= self.total_size {
            sock.write_all(
                b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await?;
            return Ok(());
        }

        let start = if has_range { range_start } else { 0 };
        let mut end = self.total_size - 1;
        if has_range && range_end >= 0 && range_end < end {
            end = range_end;
        }
        if end < start {
            end = start;
        }

        if cached_only {
            let run = self.cached_run(start, end);
            if run <= 0 {
                sock.write_all(
                    b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await?;
                return Ok(());
            }
            end = start + run - 1;
        }

        if !cached_only && method != "HEAD" && has_range && self.note_range_jump(start) {
            return self.serve_direct(sock, start, end, has_range).await;
        }

        let mut head = String::new();
        if has_range {
            head.push_str("HTTP/1.1 206 Partial Content\r\n");
            head.push_str(&format!(
                "Content-Range: bytes {start}-{end}/{}\r\n",
                self.total_size
            ));
        } else {
            head.push_str("HTTP/1.1 200 OK\r\n");
        }
        head.push_str("Accept-Ranges: bytes\r\nConnection: close\r\n");
        head.push_str(&format!(
            "Content-Type: {}\r\nContent-Length: {}\r\n\r\n",
            self.content_type,
            end - start + 1
        ));
        sock.write_all(head.as_bytes()).await?;
        if method == "HEAD" {
            return Ok(());
        }

        if cached_only {
            let mut pos = start;
            while pos <= end {
                let c = pos / CHUNK_SIZE;
                let Some(b) = self.disk.get_async(c, self.chunk_len(c)).await else {
                    break;
                };
                let within = (pos - c * CHUNK_SIZE) as usize;
                if within >= b.len() {
                    break;
                }
                let need = (end - pos + 1) as usize;
                let take = (b.len() - within).min(need);
                sock.write_all(&b[within..within + take]).await?;
                pos += take as i64;
            }
            return Ok(());
        }

        // 每连接独立顺序预取窗口
        let first_chunk = start / CHUNK_SIZE;
        let last_chunk = end / CHUNK_SIZE;
        let stream = Arc::new(StreamState {
            o: Arc::clone(&self),
            first_chunk,
            last_chunk,
            head_within: (start - first_chunk * CHUNK_SIZE) as usize,
            head_live: Mutex::new(None),
            win: Mutex::new(WinCursors {
                serve_chunk: first_chunk,
                fetch_cursor: first_chunk,
                in_flight: HashSet::new(),
                failed: HashSet::new(),
            }),
            data_notify: Notify::new(),
            window_notify: Notify::new(),
            done: AtomicBool::new(false),
        });

        for _ in 0..self.threads {
            let st_w = Arc::clone(&stream);
            tokio::spawn(async move { st_w.worker().await });
        }

        let mut pos = start;
        let mut write_err = Ok(());
        while pos <= end && !stream.over() {
            let c = pos / CHUNK_SIZE;
            let within = (pos - c * CHUNK_SIZE) as usize;
            let Some(piece) = stream.next_bytes(c, within).await else {
                break;
            };
            let need = (end - pos + 1) as usize;
            let n = piece.len().min(need);
            if let Err(e) = sock.write_all(&piece[..n]).await {
                write_err = Err(e);
                break;
            }
            pos += n as i64;
            if within + n >= self.chunk_len(c) {
                stream.advance_serve(c + 1);
            }
        }
        stream.finish();
        write_err
    }
}

struct WinCursors {
    serve_chunk: i64,
    fetch_cursor: i64,
    in_flight: HashSet<i64>,
    failed: HashSet<i64>,
}

struct StreamState {
    o: Arc<Origin>,
    first_chunk: i64,
    last_chunk: i64,
    head_within: usize,
    head_live: Mutex<Option<Arc<Live>>>,
    win: Mutex<WinCursors>,
    data_notify: Notify,
    window_notify: Notify,
    done: AtomicBool,
}

impl StreamState {
    fn over(&self) -> bool {
        self.done.load(Ordering::Acquire) || self.o.over()
    }

    fn finish(&self) {
        self.done.store(true, Ordering::Release);
        self.window_notify.notify_waiters();
        self.data_notify.notify_waiters();
    }

    fn advance_serve(&self, next: i64) {
        {
            let mut g = self.win.lock().unwrap_or_else(|e| e.into_inner());
            if next <= g.serve_chunk {
                return;
            }
            for c in g.serve_chunk..next {
                g.failed.remove(&c);
            }
            g.serve_chunk = next;
        }
        if next > self.first_chunk {
            *self.head_live.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        self.window_notify.notify_waiters();
    }

    async fn worker(&self) {
        while !self.over() {
            // 先注册并 enable window_notify 再检查条件，消除丢失唤醒导致的 250ms 周期空等
            let win_fut = self.window_notify.notified();
            tokio::pin!(win_fut);
            win_fut.as_mut().enable();

            let claimed = {
                let mut g = self.win.lock().unwrap_or_else(|e| e.into_inner());
                if g.fetch_cursor <= self.last_chunk
                    && g.fetch_cursor <= g.serve_chunk + self.o.read_ahead_chunks - 1
                {
                    let c = g.fetch_cursor;
                    g.fetch_cursor += 1;
                    Some(c)
                } else {
                    None
                }
            };

            let Some(c) = claimed else {
                let _ = tokio::time::timeout(Duration::from_millis(250), win_fut).await;
                continue;
            };

            if self.o.disk.has(c) {
                continue;
            }
            self.win
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .in_flight
                .insert(c);

            let pin = self.o.disk.pinned(c);
            let partial = c == self.first_chunk && self.head_within > 0 && !pin;
            let (live, registered) = if partial {
                let l = Live::new_based(self.head_within, self.o.chunk_len(c) - self.head_within);
                *self.head_live.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&l));
                (l, false)
            } else {
                self.o.live_begin(c)
            };

            let ok = if !partial && !registered {
                // 另一连接正在下载同一 chunk：复用在途 Live 等待其完成，避免重复 4 MiB 流量
                while !live.is_done() && !self.over() {
                    let lf = live.notify.notified();
                    tokio::pin!(lf);
                    lf.as_mut().enable();
                    if live.is_done() || self.over() {
                        break;
                    }
                    let _ = tokio::time::timeout(Duration::from_millis(250), lf).await;
                }
                self.o.disk.has(c)
            } else {
                // 钉住段（头/尾）不因单条连接提前关闭而取消，确保缩略图重新打开流时头尾索引完备。
                let cancel_ref: &AtomicBool = if pin { &self.o.closed } else { &self.done };
                let data = self.o.fetch_chunk(c, &live, cancel_ref).await;
                let ok = match data {
                    Some(_) if partial => true,
                    Some(bytes) => self.o.disk.put_async(c, bytes).await,
                    None => false,
                };
                self.o.live_end(c, &live, registered);
                ok
            };

            {
                let mut g = self.win.lock().unwrap_or_else(|e| e.into_inner());
                g.in_flight.remove(&c);
                if !ok {
                    g.failed.insert(c);
                }
            }
            self.data_notify.notify_waiters();
        }
    }

    async fn next_bytes(&self, c: i64, within: usize) -> Option<Vec<u8>> {
        loop {
            if self.over() {
                return None;
            }
            // 先注册 data_notify 再检查条件，避免 worker 在条件判断与 await 间隙完成通知丢失
            let data_fut = self.data_notify.notified();
            tokio::pin!(data_fut);
            data_fut.as_mut().enable();

            if self.o.disk.has(c) {
                if let Some(b) = self.o.disk.get_async(c, self.o.chunk_len(c)).await {
                    if within < b.len() {
                        return Some(b[within..].to_vec());
                    }
                }
            }

            let live = if c == self.first_chunk {
                self.head_live
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
                    .or_else(|| self.o.live_get(c))
            } else {
                self.o.live_get(c)
            };

            if let Some(l) = live {
                let lf = l.notify.notified();
                tokio::pin!(lf);
                lf.as_mut().enable();
                if let Some(part) = l.slice_from(within) {
                    return Some(part);
                }
                if !l.is_done() {
                    let _ = tokio::time::timeout(Duration::from_millis(250), lf).await;
                    continue;
                }
            }

            let should_wake_workers = {
                let mut g = self.win.lock().unwrap_or_else(|e| e.into_inner());
                if g.failed.contains(&c) {
                    return None;
                }
                if g.fetch_cursor > c && !g.in_flight.contains(&c) {
                    g.fetch_cursor = c;
                    true
                } else {
                    false
                }
            };
            if should_wake_workers {
                self.window_notify.notify_waiters();
            }
            let _ = tokio::time::timeout(Duration::from_millis(250), data_fut).await;
        }
    }
}

fn parse_range(v: &str) -> Option<(i64, i64)> {
    let spec = v.strip_prefix("bytes=")?;
    let first = spec.split(',').next()?.trim();
    let (s, e) = first.split_once('-')?;
    let start = s.trim().parse::<i64>().ok()?;
    let end = if e.trim().is_empty() {
        -1
    } else {
        e.trim().parse::<i64>().unwrap_or(-1)
    };
    Some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actor_avatar::{actor_fallback_cache_key, parse_actor_sources};

    #[test]
    fn parse_range_and_actor_sources_work() {
        assert_eq!(parse_range("bytes=0-1023"), Some((0, 1023)));
        assert_eq!(parse_range("bytes=4096-"), Some((4096, -1)));
        assert_eq!(parse_range("bytes=-500"), None);
        assert_eq!(
            parse_actor_sources("http://avatar1.example:8099，http://avatar2.example:8099\nhttp://avatar1.example:8099"),
            vec![
                "http://avatar1.example:8099".to_string(),
                "http://avatar2.example:8099".to_string(),
            ]
        );
        assert_eq!(actor_fallback_cache_key(" 楪カレン "), "lp-actor:v1:楪カレン");
    }

    #[test]
    fn cf_split_and_local_base_preserve_subpath() {
        assert_eq!(
            crate::cf::split_upstream("https://emby.example.com:8920/emby"),
            ("https".into(), "emby.example.com".into(), 8920)
        );
        assert_eq!(
            crate::cf::split_upstream("http://[::1]:8096/emby"),
            ("http".into(), "[::1]".into(), 8096)
        );
        assert_eq!(
            crate::cf::local_base("https://emby.example.com/emby/", 51234),
            "http://127.0.0.1:51234/emby"
        );
    }

    #[test]
    fn localserve_enforces_token_and_allowlist_and_serves_local_actor_avatar() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("lp_net_srv_{nanos}"));
        let actors = dir.join("actors");
        fs::create_dir_all(&actors).unwrap();
        lp_paths::set_root(&dir);
        lp_imgcache::clear();

        // 合法最小 PNG 字节头（>=12 bytes）
        let fake_png: Vec<u8> = vec![
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
        ];
        fs::write(actors.join("TestActor.png"), &fake_png).unwrap();

        let srv = crate::localserve::LocalServer::start().unwrap();
        assert_eq!(
            crate::localserve::with_size(
                "http://emby.example:8096/Items/1/Images/Primary?quality=90",
                "",
                "240"
            )
            .unwrap(),
            "http://emby.example:8096/Items/1/Images/Primary?maxHeight=240&quality=90"
        );
        srv.set_actor_avatar_source(&actors.to_string_lossy());

        let base = srv.base_url();
        let tok = srv.token.clone();
        lp_httpx::runtime().block_on(async {
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            // 1) 无 token -> 401
            let r1 = client
                .get(format!("{base}/img?src=https://evil.example/a.jpg"))
                .send()
                .await
                .unwrap();
            assert_eq!(r1.status().as_u16(), 401);

            // 2) 非白名单 -> 404
            let r2 = client
                .get(format!("{base}/img?src=https://evil.example/a.jpg"))
                .header("X-LP-Token", &tok)
                .send()
                .await
                .unwrap();
            assert_eq!(r2.status().as_u16(), 404);

            // 3) 多源演员头像本地目录回退命中 + 持久化缓存
            let actor_src = crate::actor_avatar::build_actor_avatar_url("TestActor", "");
            let enc = url::form_urlencoded::byte_serialize(actor_src.as_bytes()).collect::<String>();
            let r3 = client
                .get(format!("{base}/img?src={enc}"))
                .header("X-LP-Token", &tok)
                .send()
                .await
                .unwrap();
            assert_eq!(r3.status().as_u16(), 200);
            assert_eq!(r3.headers().get("content-type").unwrap(), "image/png");
            assert_eq!(r3.bytes().await.unwrap().as_ref(), fake_png.as_slice());

            // 第二次命中 L1/L2 缓存
            let r4 = client
                .get(format!("{base}/img?src={enc}"))
                .header("X-LP-Token", &tok)
                .send()
                .await
                .unwrap();
            assert_eq!(r4.headers().get("x-lp-cache").unwrap(), "hit");
        });

        srv.close();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_cache_close_removes_part_file_after_inflight_io_drops() {
        let dir = std::env::temp_dir().join(format!(
            "lp_prefetch_drop_{}_{}",
            std::process::id(),
            fastrand::u64(..)
        ));
        fs::create_dir_all(&dir).unwrap();
        lp_paths::set_root(&dir);

        let disk = Arc::new(DiskCache::new(CHUNK_SIZE * 2, CHUNK_SIZE * 4, 2).unwrap());
        let file_arc = {
            let g = disk.inner.lock().unwrap();
            Arc::clone(g.file.as_ref().unwrap())
        };
        let part_path = file_arc.path.clone();
        assert!(part_path.exists());

        // 模拟后台 put_async/get_async 仍持有 Arc<TempDiskFile> 时触发 close()
        disk.close();
        // 最后一个引用释放后（先关句柄再 remove_file），Windows 下 .part 文件也必被删除
        drop(file_arc);
        assert!(
            !part_path.exists(),
            ".part file must be removed once last TempDiskFile Arc drops"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
