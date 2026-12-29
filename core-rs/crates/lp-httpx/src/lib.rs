//! 统一 HTTP 出口：三通道 UA、热切换代理（回环直连）、按 host 放行自签名、空闲读超时、共享 Tokio 运行时（对齐 core/httpx）。

pub mod cooldown;
pub mod tlspolicy;

use std::sync::{OnceLock, RwLock};
use std::time::Duration;

use reqwest::header::{ACCEPT, HeaderMap, HeaderName, HeaderValue, USER_AGENT};
use reqwest::{Client, Proxy};
use tokio::runtime::Runtime;

pub const APP_NAME: &str = "LinPlayer";
pub const REPO_URL: &str = "https://github.com/Asukaqwq/AsukaCine";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const READ_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    Api = 0,
    Emby = 1,
    Preload = 2,
}

#[derive(Clone)]
struct ClientPair {
    strict: Client,
    lax: Client,
}

struct HttpState {
    version: String,
    proxy: String,
    cached: [Option<ClientPair>; 3],
}

static STATE: OnceLock<RwLock<HttpState>> = OnceLock::new();
static RUNTIME: OnceLock<Runtime> = OnceLock::new();

fn state() -> &'static RwLock<HttpState> {
    STATE.get_or_init(|| {
        RwLock::new(HttpState {
            version: "0.0.0".to_string(),
            proxy: String::new(),
            cached: [None, None, None],
        })
    })
}

/// 进程内共享 Tokio 多线程运行时（供 HTTP/代理/预取/下载/同步模块复用）。
pub fn runtime() -> &'static Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .thread_name("lp-tokio")
            .enable_all()
            .build()
            .expect("创建 lp-tokio 运行时失败")
    })
}

pub fn set_version(v: &str) {
    let mut g = state().write().unwrap_or_else(|e| e.into_inner());
    let trimmed = v.trim();
    if !trimmed.is_empty() {
        g.version = trimmed.to_string();
    }
    g.cached = [None, None, None];
}

pub fn ua() -> String {
    let g = state().read().unwrap_or_else(|e| e.into_inner());
    format!("{APP_NAME}/{}", g.version)
}

pub fn preload_ua() -> String {
    let g = state().read().unwrap_or_else(|e| e.into_inner());
    format!("{APP_NAME}Preload/{}", g.version)
}

pub fn api_ua() -> String {
    let g = state().read().unwrap_or_else(|e| e.into_inner());
    format!("{APP_NAME}/{} (+{REPO_URL})", g.version)
}

pub fn set_proxy(u: &str) {
    let mut g = state().write().unwrap_or_else(|e| e.into_inner());
    g.proxy = u.trim().to_string();
    g.cached = [None, None, None];
}

pub fn proxy_url() -> String {
    state()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .proxy
        .clone()
}

pub fn invalidate() {
    let mut g = state().write().unwrap_or_else(|e| e.into_inner());
    g.cached = [None, None, None];
}

/// 将任意字符串安全编码为 RFC 7230 HTTP 头属性值（用于 `X-Emby-Authorization` 的 Device / DeviceId / Version 字段）。
/// 保留常见可打印 ASCII 字符，将非 ASCII（如中文计算机名）及引号/控制字符做百分号编码，防止 `reqwest` 报 `builder error`。
pub fn encode_header_param(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim();
    let src = if trimmed.is_empty() { fallback } else { trimmed };
    let mut out = String::with_capacity(src.len());
    for b in src.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b' ') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    if out.trim().is_empty() {
        fallback.to_string()
    } else {
        out
    }
}

/// 判断地址是否为本机回环（永不走用户代理）。
pub fn is_loopback_url(raw: &str) -> bool {
    let h = host_of(raw).to_ascii_lowercase();
    let h = h.trim_start_matches('[').trim_end_matches(']');
    h == "localhost" || h == "::1" || h.starts_with("127.")
}

pub fn host_of(input: &str) -> String {
    let mut rest = input;
    if let Some((_, after)) = rest.split_once("://") {
        rest = after;
    }
    if let Some(i) = rest.find(['/', '?', '#']) {
        rest = &rest[..i];
    }
    if let Some((_, after)) = rest.rsplit_once('@') {
        rest = after;
    }
    if let Some(b) = rest.rfind(']') {
        return rest[..=b].to_string();
    }
    if let Some((h, _)) = rest.split_once(':') {
        return h.to_string();
    }
    rest.to_string()
}

fn build_client(default_ua: &str, proxy: &str, allow_insecure: bool) -> Client {
    let mut headers = HeaderMap::new();
    if let Ok(val) = HeaderValue::from_str(default_ua) {
        headers.insert(USER_AGENT, val);
    }
    let mut builder = Client::builder()
        .default_headers(headers)
        .connect_timeout(CONNECT_TIMEOUT)
        // 空闲读超时（不是整体超时），慢链路合法拉流不会被一刀切死。
        .read_timeout(READ_IDLE_TIMEOUT)
        .pool_idle_timeout(Duration::from_secs(60))
        .danger_accept_invalid_certs(allow_insecure);

    if !proxy.is_empty() {
        let proxy_owned = proxy.to_string();
        builder = builder.proxy(Proxy::custom(move |url| {
            if is_loopback_url(url.as_str()) {
                None::<String>
            } else {
                Some(proxy_owned.clone())
            }
        }));
    } else {
        builder = builder.no_proxy();
    }

    builder.build().expect("构造 reqwest Client 失败")
}

fn pair_for(lane: Lane) -> ClientPair {
    let idx = lane as usize;
    {
        let g = state().read().unwrap_or_else(|e| e.into_inner());
        if let Some(ref p) = g.cached[idx] {
            return p.clone();
        }
    }
    let ua_str = match lane {
        Lane::Api => api_ua(),
        Lane::Emby => ua(),
        Lane::Preload => preload_ua(),
    };
    let proxy = proxy_url();
    let pair = ClientPair {
        strict: build_client(&ua_str, &proxy, false),
        lax: build_client(&ua_str, &proxy, true),
    };
    let mut g = state().write().unwrap_or_else(|e| e.into_inner());
    if g.cached[idx].is_none() {
        g.cached[idx] = Some(pair.clone());
    }
    g.cached[idx].clone().unwrap()
}

/// 根据目标 URL 的自签名放行白名单自动选择严格/宽松客户端。
pub fn client_for_url(lane: Lane, target_url: &str) -> Client {
    let pair = pair_for(lane);
    if tlspolicy::allows_url(target_url) {
        pair.lax
    } else {
        pair.strict
    }
}

/// 同步执行一次性 GET JSON（在共享 Tokio 运行时上运行）。
pub fn get_json_blocking(
    lane: Lane,
    url: &str,
    extra_headers: &[(&str, &str)],
) -> Result<(Vec<u8>, u16), String> {
    let client = client_for_url(lane, url);
    let url_owned = url.to_string();
    let mut hdr = HeaderMap::new();
    hdr.insert(ACCEPT, HeaderValue::from_static("application/json"));
    for &(k, v) in extra_headers {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            hdr.insert(name, val);
        }
    }
    runtime().block_on(async move {
        let resp = client
            .get(&url_owned)
            .headers(hdr)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
        Ok((bytes.to_vec(), status))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_detection_matches_go_contract() {
        assert!(is_loopback_url("http://127.0.0.1:51234/img"));
        assert!(is_loopback_url("http://localhost:8096/emby"));
        assert!(is_loopback_url("http://[::1]:8080/test"));
        assert!(!is_loopback_url("https://emby.example.com:8920"));
    }

    #[test]
    fn tls_allowlist_scoped_to_explicit_https_host() {
        tlspolicy::set_insecure_hosts(&["https://self.local:8920/emby".into()]);
        assert!(tlspolicy::allows_url("https://self.local:8920/Users"));
        assert!(!tlspolicy::allows_url("https://api.github.com/repos"));
        assert!(!tlspolicy::allows_url("http://self.local:8920/Users"));
    }

    #[test]
    fn cooldown_parses_retry_after_and_resets_streak() {
        let u = "https://rate-test.example/Items";
        cooldown::clear_cooldown(u);
        let d = cooldown::record_cooldown(u, "12", Duration::from_secs(15));
        assert_eq!(d, Duration::from_secs(12));
        assert!(cooldown::cooldown_remaining(u) > Duration::ZERO);
        cooldown::reset_cooldown_streak(u);
        cooldown::clear_cooldown(u);
        assert_eq!(cooldown::cooldown_remaining(u), Duration::ZERO);
    }
}
