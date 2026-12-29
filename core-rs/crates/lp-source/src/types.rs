//! 文件浏览型数据源统一数据结构、错误分类与自然排序（对齐 core/source/source.go）。

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const KIND_EMBY: &str = "emby";
pub const KIND_LOCAL: &str = "local";
pub const KIND_QUARK: &str = "quark";

pub fn legacy_debug_label(kind: &str) -> String {
    let mut chars = kind.chars();
    match chars.next() {
        None => String::new(),
        Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub is_dir: bool,
    pub is_video: bool,
    pub size: Option<i64>,
    pub thumb_url: Option<String>,
    #[serde(default)]
    pub raw: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayQuality {
    pub id: String,
    pub label: String,
    pub rank: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Subtitle {
    pub url: String,
    pub title: Option<String>,
    pub language: Option<String>,
    #[serde(default)]
    pub http_headers: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedPlay {
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub http_headers: HashMap<String, String>,
    pub user_agent_override: Option<String>,
    #[serde(default)]
    pub subtitles: Vec<Subtitle>,
    #[serde(default)]
    pub qualities: Vec<PlayQuality>,
    pub selected_quality_id: Option<String>,
}

impl ResolvedPlay {
    pub fn simple(url: String, title: String, http_headers: HashMap<String, String>) -> Self {
        Self {
            url,
            title,
            http_headers,
            user_agent_override: None,
            subtitles: Vec::new(),
            qualities: Vec::new(),
            selected_quality_id: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SourceError {
    pub message: String,
    pub is_auth: bool,
    pub unsupported: bool,
}

impl SourceError {
    pub fn msg(s: impl Into<String>) -> Self {
        Self {
            message: s.into(),
            is_auth: false,
            unsupported: false,
        }
    }

    pub fn auth(s: impl Into<String>) -> Self {
        Self {
            message: s.into(),
            is_auth: true,
            unsupported: false,
        }
    }

    pub fn unsupported() -> Self {
        Self {
            message: "该源不支持搜索".into(),
            is_auth: false,
            unsupported: true,
        }
    }
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Server {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub extra: HashMap<String, String>,
}

const VIDEO_EXTS: &[&str] = &[
    "mp4", "mkv", "avi", "mov", "wmv", "flv", "webm", "m4v", "mpg", "mpeg", "ts", "m2ts", "mts",
    "rmvb", "rm", "vob", "3gp", "f4v", "ogv", "m3u8", "iso", "divx", "asf", "mxf",
];

pub fn is_video_file_name(name: &str) -> bool {
    let Some((_, ext)) = name.rsplit_once('.') else {
        return false;
    };
    let low = ext.to_ascii_lowercase();
    VIDEO_EXTS.contains(&low.as_str())
}

pub fn sort_entries(entries: &mut [Entry]) {
    entries.sort_by(|a, b| match (a.is_dir, b.is_dir) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
    });
}

pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let ab = a.to_lowercase();
    let bb = b.to_lowercase();
    let (ax, bx) = (ab.as_bytes(), bb.as_bytes());
    let (mut i, mut j) = (0usize, 0usize);
    while i < ax.len() && j < bx.len() {
        let da = ax[i].is_ascii_digit();
        let db = bx[j].is_ascii_digit();
        if da && db {
            let (i0, j0) = (i, j);
            while i < ax.len() && ax[i].is_ascii_digit() {
                i += 1;
            }
            while j < bx.len() && bx[j].is_ascii_digit() {
                j += 1;
            }
            let sa = &ab[i0..i];
            let sb = &bb[j0..j];
            let na = sa.trim_start_matches('0');
            let nb = sb.trim_start_matches('0');
            if na.len() != nb.len() {
                return na.len().cmp(&nb.len());
            }
            if na != nb {
                return na.cmp(nb);
            }
            if (i - i0) != (j - j0) {
                return (i - i0).cmp(&(j - j0));
            }
            continue;
        }
        if ax[i] != bx[j] {
            return ax[i].cmp(&bx[j]);
        }
        i += 1;
        j += 1;
    }
    ax.len().cmp(&bx.len())
}

pub fn sort_entries_natural(entries: &mut [Entry]) {
    entries.sort_by(|a, b| match (a.is_dir, b.is_dir) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => natural_cmp(&a.name, &b.name),
    });
}
