//! Bangumi 条目号解析与官方作品名反查（对齐 core/danmaku/bgm.go）。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use regex::Regex;
use serde_json::Value;

use crate::merge_unique;
use crate::types::MatchInput;

const BGM_API_BASE: &str = "https://api.bgm.tv";
const BGM_NAMES_MAX: usize = 512;

fn bgm_ref_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:bgm|bangumi)(?:\.tv|\.moe)?[/:]?(?:\s*subject/)?\s*(\d{1,8})").unwrap()
    })
}

static BGM_CACHE: OnceLock<Mutex<HashMap<i64, Vec<String>>>> = OnceLock::new();

pub fn bgm_subject_id(s: &str) -> i64 {
    let Some(cap) = bgm_ref_re().captures(s.trim()) else {
        return 0;
    };
    cap[1].parse::<i64>().unwrap_or(0)
}

pub fn bgm_titles(id: i64) -> Vec<String> {
    if id <= 0 {
        return Vec::new();
    }
    let cache = BGM_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(v) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&id) {
        return v.clone();
    }
    let url = format!("{BGM_API_BASE}/v0/subjects/{id}");
    let Ok((body, status)) = lp_httpx::get_json_blocking(lp_httpx::Lane::Api, &url, &[]) else {
        return Vec::new();
    };
    if status != 200 {
        return Vec::new();
    }
    let Ok(j) = serde_json::from_slice::<Value>(&body) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for k in ["name", "name_cn"] {
        if let Some(s) = j.get(k).and_then(Value::as_str).map(str::trim) {
            if !s.is_empty() {
                names.push(s.to_string());
            }
        }
    }
    let mut g = cache.lock().unwrap_or_else(|e| e.into_inner());
    if g.len() >= BGM_NAMES_MAX {
        g.clear();
    }
    g.insert(id, names.clone());
    names
}

pub fn with_bgm_titles(input: &MatchInput) -> MatchInput {
    let Some(id) = input.bgm_id.filter(|&x| x > 0) else {
        return input.clone();
    };
    let names = bgm_titles(id);
    if names.is_empty() {
        return input.clone();
    }
    let mut cp = input.clone();
    cp.title = names[0].clone();
    let mut alts: Vec<String> = names[1..].to_vec();
    alts.push(input.title.clone());
    cp.alt_titles = merge_unique(&alts, &input.alt_titles);
    cp
}
