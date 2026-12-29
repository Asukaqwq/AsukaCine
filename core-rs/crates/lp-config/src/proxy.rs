//! 出网代理配置（对齐 core/config/proxy.go）。

use serde::{Deserialize, Serialize};
use serde_json::Value;

fn default_proxy_type() -> String {
    "none".to_string()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProxyConfig {
    #[serde(rename = "type", default = "default_proxy_type")]
    pub kind: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: i32,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default = "default_true")]
    pub proxy_media: bool,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            kind: "none".to_string(),
            host: String::new(),
            port: 0,
            username: String::new(),
            password: String::new(),
            proxy_media: true,
        }
    }
}

impl ProxyConfig {
    pub fn enabled(&self) -> bool {
        !self.kind.is_empty()
            && self.kind != "none"
            && !self.host.trim().is_empty()
            && self.port > 0
    }

    /// 拼成 reqwest / mpv 兼容的代理 URL；`socks4` 自动升级为 `socks4a` 让远端解析域名，
    /// 用户名与密码做百分号编码防止 `@`/`:` 破坏 URL。
    pub fn proxy_url(&self) -> String {
        if !self.enabled() {
            return String::new();
        }
        let scheme = match self.kind.as_str() {
            "http" | "https" => "http",
            "socks5" => "socks5",
            "socks4" => "socks4a",
            _ => return String::new(),
        };
        let auth = if !self.username.is_empty() {
            format!(
                "{}:{}@",
                percent_encode_component(&self.username),
                percent_encode_component(&self.password)
            )
        } else {
            String::new()
        };
        format!("{scheme}://{auth}{}:{}", self.host.trim(), self.port)
    }

    pub fn from_raw(raw: Option<&Value>) -> Self {
        let Some(v) = raw else {
            return Self::default();
        };
        if v.is_null() {
            return Self::default();
        }
        let mut cleaned = v.clone();
        crate::strip_null_fields(&mut cleaned);
        let mut p: Self = serde_json::from_value(cleaned).unwrap_or_default();
        if p.kind.is_empty() {
            p.kind = "none".to_string();
        }
        p
    }
}

fn percent_encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push_str(&format!("%{b:02X}"));
            }
        }
    }
    out
}
