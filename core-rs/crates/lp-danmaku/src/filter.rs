//! 弹幕过滤、去重与弹弹Play XML 屏蔽表导入（对齐 core/danmaku/filter.go）。

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::types::Comment;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilterOptions {
    #[serde(default)]
    pub blockwords: Vec<String>,
    #[serde(default)]
    pub user_blocklist: Vec<String>,
    #[serde(default)]
    pub blocked_modes: Vec<i32>,
    #[serde(default)]
    pub dedup: bool,
    #[serde(default = "default_dedup_window")]
    pub dedup_window: f64,
}

fn default_dedup_window() -> f64 {
    10.0
}

impl Default for FilterOptions {
    fn default() -> Self {
        Self {
            blockwords: Vec::new(),
            user_blocklist: Vec::new(),
            blocked_modes: Vec::new(),
            dedup: false,
            dedup_window: 10.0,
        }
    }
}

fn should_filter(
    text: &str,
    user_id: Option<&str>,
    words: &[&str],
    users: &HashSet<&str>,
) -> bool {
    if let Some(uid) = user_id {
        if !users.is_empty() && users.contains(uid) {
            return true;
        }
    }
    words.iter().any(|&w| text.contains(w))
}

pub fn apply_filter_and_dedup(mut items: Vec<Comment>, opts: &FilterOptions) -> Vec<Comment> {
    if !opts.blockwords.is_empty() || !opts.user_blocklist.is_empty() {
        let words: Vec<&str> = opts
            .blockwords
            .iter()
            .map(String::as_str)
            .filter(|w| !w.is_empty())
            .collect();
        let users: HashSet<&str> = opts
            .user_blocklist
            .iter()
            .map(String::as_str)
            .filter(|u| !u.is_empty())
            .collect();
        if !words.is_empty() || !users.is_empty() {
            items.retain(|it| !should_filter(&it.text, it.user_id.as_deref(), &words, &users));
        }
    }
    if !opts.blocked_modes.is_empty() {
        let blocked: HashSet<i32> = opts.blocked_modes.iter().copied().collect();
        items.retain(|it| !blocked.contains(&it.mode));
    }
    if opts.dedup {
        let w = if opts.dedup_window > 0.0 {
            opts.dedup_window
        } else {
            10.0
        };
        items = dedup(items, w);
    }
    items
}

fn dedup(mut items: Vec<Comment>, window_secs: f64) -> Vec<Comment> {
    items.sort_by(|a, b| a.time.total_cmp(&b.time));
    let mut used = vec![false; items.len()];
    let mut out = Vec::with_capacity(items.len());
    for i in 0..items.len() {
        if used[i] {
            continue;
        }
        let mut count = 1i32;
        for j in (i + 1)..items.len() {
            if used[j] {
                continue;
            }
            if items[j].time - items[i].time > window_secs {
                break;
            }
            if items[j].text == items[i].text && items[j].mode == items[i].mode {
                count += 1;
                used[j] = true;
            }
        }
        let mut c = items[i].clone();
        c.count = count;
        out.push(c);
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportResult {
    pub text_words: Vec<String>,
    pub user_ids: Vec<String>,
    pub skipped_count: usize,
}

fn item_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)<item\b([^>]*)>(.*?)</item>").unwrap())
}

pub fn unescape_xml(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

pub fn import_dandanplay_blocklist_xml(xml: &str) -> ImportResult {
    let mut out = ImportResult {
        text_words: Vec::new(),
        user_ids: Vec::new(),
        skipped_count: 0,
    };
    let mut seen_w = HashSet::new();
    let mut seen_u = HashSet::new();
    for cap in item_re().captures_iter(xml) {
        let attrs = &cap[1];
        let body = &cap[2];
        if attrs.contains("enabled=\"false\"") || attrs.contains("enabled='false'") {
            out.skipped_count += 1;
            continue;
        }
        let content = unescape_xml(body.trim());
        if content.is_empty() {
            out.skipped_count += 1;
            continue;
        }
        if let Some(rest) = content.strip_prefix("t=") {
            let w = rest.trim().to_string();
            if !w.is_empty() && seen_w.insert(w.clone()) {
                out.text_words.push(w);
            }
        } else if let Some(rest) = content.strip_prefix("x=uid=") {
            let u = rest.trim().to_string();
            if !u.is_empty() && seen_u.insert(u.clone()) {
                out.user_ids.push(u);
            }
        }
    }
    out
}
