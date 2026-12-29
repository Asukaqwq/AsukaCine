//! 按 host 粒度放行自签名证书（对齐 core/net/tlspolicy）。

use std::collections::HashSet;
use std::sync::{OnceLock, RwLock};

use url::Url;

static ALLOWED: OnceLock<RwLock<HashSet<String>>> = OnceLock::new();

fn allowed_lock() -> &'static RwLock<HashSet<String>> {
    ALLOWED.get_or_init(|| RwLock::new(HashSet::new()))
}

pub fn host_of(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    let normalized = if s.contains("://") {
        s.to_string()
    } else {
        format!("http://{s}")
    };
    let Ok(u) = Url::parse(&normalized) else {
        return String::new();
    };
    let Some(host) = u.host_str() else {
        return String::new();
    };
    match u.port() {
        Some(port) => format!("{}:{}", host.to_ascii_lowercase(), port),
        None => host.to_ascii_lowercase(),
    }
}

pub fn set_insecure_hosts(addrs: &[String]) {
    let next: HashSet<String> = addrs
        .iter()
        .map(|a| host_of(a))
        .filter(|h| !h.is_empty())
        .collect();
    if let Ok(mut g) = allowed_lock().write() {
        *g = next;
    }
}

pub fn allows_url(raw_url: &str) -> bool {
    let Ok(u) = Url::parse(raw_url) else {
        return false;
    };
    if u.scheme() != "https" {
        return false;
    }
    let Some(host) = u.host_str() else {
        return false;
    };
    let key = match u.port() {
        Some(port) => format!("{}:{}", host.to_ascii_lowercase(), port),
        None => host.to_ascii_lowercase(),
    };
    allowed_lock()
        .read()
        .map(|g| g.contains(&key))
        .unwrap_or(false)
}
