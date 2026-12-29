//! 网络图标库（24h 落盘缓存 + 断网旧缓存兜底，对齐 core/prefs/iconlibrary.go）。

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use lp_bus::{BusError, E_INTERNAL};

const CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IconEntry {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub source: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct IconLibraryReply {
    pub items: Vec<IconEntry>,
    pub configured: bool,
    pub builtin: usize,
    pub sources: Vec<String>,
}

#[derive(Deserialize)]
struct SourceDoc {
    #[serde(default)]
    name: String,
    #[serde(default)]
    icons: Vec<SourceIcon>,
}

#[derive(Deserialize)]
struct SourceIcon {
    #[serde(default)]
    name: String,
    #[serde(default)]
    url: String,
}

#[derive(Serialize, Deserialize)]
struct IconCache {
    at: u64,
    entries: Vec<IconEntry>,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn builtin_icon_sources() -> Vec<String> {
    if let Ok(v) = std::env::var("LP_ICON_LIBRARY_SOURCES") {
        let t = v.trim();
        if !t.is_empty() {
            return t
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
        }
    }
    Vec::new()
}

pub fn user_icon_sources() -> Vec<String> {
    lp_config::current()
        .prefs_of()
        .icon_sources_extra
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn icon_sources() -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for s in builtin_icon_sources().into_iter().chain(user_icon_sources()) {
        let norm = s.trim().trim_end_matches('/').to_string();
        if !norm.is_empty() && seen.insert(norm.clone()) {
            out.push(norm);
        }
    }
    out
}

fn icon_cache_path() -> PathBuf {
    lp_paths::cache_dir().join("icon_library.json")
}

fn parse_source(body: &str) -> Vec<IconEntry> {
    let Ok(doc) = serde_json::from_str::<SourceDoc>(body) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for i in doc.icons {
        if !i.url.trim().starts_with("http") {
            continue;
        }
        let name = if i.name.trim().is_empty() {
            i.url.clone()
        } else {
            i.name
        };
        out.push(IconEntry {
            name,
            url: i.url,
            source: doc.name.clone(),
        });
    }
    out
}

fn fetch_all() -> Vec<IconEntry> {
    let sources = icon_sources();
    if sources.is_empty() {
        return Vec::new();
    }
    lp_httpx::runtime().block_on(async move {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for u in sources {
            let client = lp_httpx::client_for_url(lp_httpx::Lane::Api, &u);
            let Ok(resp) = client
                .get(&u)
                .timeout(Duration::from_secs(15))
                .send()
                .await
            else {
                continue;
            };
            let code = resp.status().as_u16();
            if !(200..300).contains(&code) {
                continue;
            }
            let Ok(body) = resp.text().await else {
                continue;
            };
            for e in parse_source(&body) {
                if seen.insert(e.url.clone()) {
                    out.push(e);
                }
            }
        }
        out
    })
}

fn icon_cache_get(allow_stale: bool) -> Option<Vec<IconEntry>> {
    let raw = fs::read(icon_cache_path()).ok()?;
    let c: IconCache = serde_json::from_slice(&raw).ok()?;
    let age = now_unix().saturating_sub(c.at);
    if allow_stale || age <= CACHE_TTL.as_secs() {
        Some(c.entries)
    } else {
        None
    }
}

fn icon_cache_put(entries: &[IconEntry]) {
    if fs::create_dir_all(lp_paths::cache_dir()).is_err() {
        return;
    }
    let cache = IconCache {
        at: now_unix(),
        entries: entries.to_vec(),
    };
    if let Ok(b) = serde_json::to_vec(&cache) {
        let _ = fs::write(icon_cache_path(), b);
    }
}

pub fn icon_library(force: bool) -> Vec<IconEntry> {
    if !force {
        if let Some(c) = icon_cache_get(false) {
            return c;
        }
    }
    let fresh = fetch_all();
    if !fresh.is_empty() {
        icon_cache_put(&fresh);
        return fresh;
    }
    icon_cache_get(true).unwrap_or_default()
}

pub(crate) fn register_icon_library_commands() {
    lp_bus::register("prefs.iconLibrary", |_ctx, _seq, a| {
        let force = a.get("force").and_then(Value::as_bool).unwrap_or(false);
        let items = icon_library(force);
        Ok(serde_json::to_value(IconLibraryReply {
            items,
            configured: !icon_sources().is_empty(),
            builtin: builtin_icon_sources().len(),
            sources: user_icon_sources(),
        })
        .unwrap())
    });

    lp_bus::register("prefs.setIconSources", |_ctx, _seq, a| {
        let mut list = Vec::new();
        if let Some(arr) = a.get("sources").and_then(Value::as_array) {
            for v in arr {
                if let Some(s) = v.as_str() {
                    let norm = s.trim().trim_end_matches('/').to_string();
                    if norm.starts_with("http") {
                        list.push(norm);
                    }
                }
            }
        }
        let mut c = lp_config::current();
        let mut p = c.prefs_of();
        p.icon_sources_extra = list.clone();
        c.set_prefs(p)
            .map_err(|e| BusError::new(E_INTERNAL, e.to_string()))?;
        c.save()
            .map_err(|e| BusError::new(E_INTERNAL, e.to_string()))?;
        let _ = fs::remove_file(icon_cache_path());
        Ok(json!({ "sources": list }))
    });
}
