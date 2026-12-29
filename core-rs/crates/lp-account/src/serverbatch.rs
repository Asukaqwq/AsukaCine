//! 分享文本与 `linplayer://add-server` 深链纯逻辑解析（对齐 core/serverbatch/serverbatch.go）。

use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Line {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub url: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Block {
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub lines: Vec<Line>,
    #[serde(default)]
    pub danmaku_lines: Vec<Line>,
}

impl Block {
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.danmaku_lines.is_empty()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeepLink {
    #[serde(default)]
    pub name: Option<String>,
    pub block: Block,
}

const USER_KEYS: &[&str] = &[
    "用户名称", "用户名", "账户名", "账号名", "账户", "账号", "帐号", "用户",
    "username", "user", "account", "name",
];

const PASS_KEYS: &[&str] = &[
    "用户密码", "登录密码", "登陆密码", "密码", "password", "passwd", "pwd", "pass",
];

const IGNORE_KEYS: &[&str] = &[
    "安全密码", "安全密碼", "到期时间", "到期時間", "过期时间", "有效期", "expire",
    "expiry", "到期", "剩余", "当前线路", "当前線路",
];

fn re_kv_same_line_url() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)^(.{1,40}?)\s*[\|:：]\s*((?:https?://)\S+)").unwrap())
}

fn re_kv_field() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^([^\|:：]{1,16})\s*[\|:：]\s*(.+)$").unwrap())
}

fn re_url() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)https?://[^\s|，,\)）；;]+").unwrap())
}

fn re_leading_bullets() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^[\s·•\-\*▎▍►>《　]+").unwrap())
}

fn re_block_header() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"创建用户|【\s*服务器\s*】|账号信息|开通成功").unwrap())
}

fn re_paren_note() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"[（(].*$").unwrap())
}

fn re_trailing_punct() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"[，,。；;、\)）】\]]+$").unwrap())
}

pub fn parse_share_text(text: &str) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut current = Block::default();
    let mut pending_label: Option<String> = None;

    for raw in text.split('\n') {
        let stripped = re_leading_bullets().replace(raw, "");
        let line = stripped.trim();
        if line.is_empty() {
            continue;
        }

        if re_block_header().is_match(line) && !current.is_empty() {
            flush(&mut blocks, &mut current, &mut pending_label);
            continue;
        }

        // ① 同一行「标签: URL」
        if let Some(c) = re_kv_same_line_url().captures(line) {
            let label = c[1].trim().to_string();
            let raw_u = re_url()
                .find(&c[2])
                .map(|m| m.as_str())
                .unwrap_or(&c[2]);
            let u = clean_url(raw_u);
            let lbl = if !label.is_empty() {
                Some(label.as_str())
            } else {
                pending_label.as_deref()
            };
            add_url(&mut current, lbl, &u);
            pending_label = None;
            continue;
        }

        // ② 行内直接含 URL
        let urls: Vec<&str> = re_url().find_iter(line).map(|m| m.as_str()).collect();
        if !urls.is_empty() {
            for u in urls {
                let cu = clean_url(u);
                add_url(&mut current, pending_label.as_deref(), &cu);
            }
            pending_label = None;
            continue;
        }

        // ③ 无 URL：键值字段或纯标签
        if let Some(c) = re_kv_field().captures(line) {
            let label = c[1].trim().to_string();
            let key = label.to_lowercase();
            let value = c[2].trim();
            if matches_any(&key, IGNORE_KEYS) {
                continue;
            }
            // 先判密码，避免「用户密码」被「用户」吞掉
            if matches_any(&key, PASS_KEYS) {
                if current.password.is_none() {
                    current.password = Some(strip_note(value));
                }
                continue;
            }
            if matches_any(&key, USER_KEYS) {
                if current.username.is_some()
                    || !current.lines.is_empty()
                    || !current.danmaku_lines.is_empty()
                {
                    flush(&mut blocks, &mut current, &mut pending_label);
                }
                current.username = Some(strip_note(value));
                continue;
            }
            pending_label = Some(label);
            continue;
        }

        // ④ 纯文本行 → 下一条 URL 的标签
        pending_label = Some(line.to_string());
    }

    flush(&mut blocks, &mut current, &mut pending_label);
    blocks.retain(|b| !b.is_empty());
    blocks
}

fn flush(blocks: &mut Vec<Block>, current: &mut Block, pending: &mut Option<String>) {
    let done = std::mem::take(current);
    if !done.is_empty() || done.username.is_some() {
        blocks.push(done);
    }
    *pending = None;
}

fn add_url(b: &mut Block, label: Option<&str>, u: &str) {
    if u.is_empty() {
        return;
    }
    let name = match label {
        Some(l) if !l.is_empty() => strip_note(l),
        _ => host_of(u),
    };
    let is_dm = looks_danmaku(label) || looks_danmaku(Some(u));
    let target = if is_dm {
        &mut b.danmaku_lines
    } else {
        &mut b.lines
    };
    if target.iter().any(|l| l.url == u) {
        return;
    }
    target.push(Line {
        name,
        url: u.to_string(),
    });
}

fn looks_danmaku(s: Option<&str>) -> bool {
    let Some(s) = s else { return false };
    let t = s.to_lowercase();
    t.contains("danmu") || t.contains("danmaku") || t.contains("弹幕")
}

fn matches_any(key: &str, keys: &[&str]) -> bool {
    keys.iter().any(|k| key.contains(&k.to_lowercase()))
}

fn strip_note(v: &str) -> String {
    re_paren_note().replace(v.trim(), "").trim().to_string()
}

fn clean_url(u: &str) -> String {
    re_trailing_punct().replace(u.trim(), "").to_string()
}

fn host_of(raw: &str) -> String {
    if let Ok(u) = Url::parse(raw) {
        if let Some(h) = u.host_str() {
            if !h.is_empty() {
                return h.to_string();
            }
        }
    }
    "线路".to_string()
}

pub fn normalize_url(raw: &str) -> String {
    let u = raw.trim();
    if u.is_empty() {
        return String::new();
    }
    let lower = u.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return u.to_string();
    }
    format!("https://{u}")
}

pub fn build_icon_url(base_url: &str, user_id: &str, primary_image_tag: &str) -> String {
    let b = base_url.trim().trim_end_matches('/');
    if !user_id.is_empty() && !primary_image_tag.is_empty() {
        format!("{b}/Users/{user_id}/Images/Primary?tag={primary_image_tag}")
    } else {
        format!("{b}/web/touchicon.png")
    }
}

// ---------- 深链 ----------

struct QueryParams {
    pairs: Vec<(String, String)>,
}

impl QueryParams {
    fn from_url(u: &Url) -> Self {
        let mut pairs = Vec::new();
        if let Some(q) = u.query() {
            for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
                pairs.push((k.into_owned(), v.into_owned()));
            }
        }
        Self { pairs }
    }

    fn last(&self, key: &str) -> Option<String> {
        self.pairs
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    }

    fn all(&self, key: &str) -> Vec<String> {
        self.pairs
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .collect()
    }
}

pub fn parse_deep_link(raw: &str) -> Option<DeepLink> {
    let u = Url::parse(raw).ok()?;
    if u.scheme() != "linplayer" {
        return None;
    }
    let host = u.host_str().unwrap_or("").to_ascii_lowercase();
    if host != "add-server" && !u.path().contains("add-server") {
        return None;
    }
    let q = QueryParams::from_url(&u);
    let mut block = block_from_query(&q)?;
    if block.is_empty() {
        return None;
    }
    if let Some(usr) = q.last("user") {
        block.username = Some(usr.trim().to_string());
    }
    if let Some(pwd) = q.last("pwd") {
        block.password = Some(pwd);
    }
    Some(DeepLink {
        name: q.last("name"),
        block,
    })
}

fn block_from_query(q: &QueryParams) -> Option<Block> {
    if let Some(t) = q.last("text") {
        if !t.trim().is_empty() {
            let mut bs = parse_share_text(&t);
            if bs.is_empty() {
                return None;
            }
            return Some(bs.remove(0));
        }
    }
    let line_urls = q.all("line");
    let dm_urls = q.all("danmaku");
    if line_urls.is_empty() && dm_urls.is_empty() {
        return None;
    }
    let mut b = Block {
        username: q.last("user"),
        password: q.last("pwd"),
        lines: Vec::new(),
        danmaku_lines: Vec::new(),
    };
    for u in line_urls {
        let t = u.trim();
        if !t.is_empty() {
            b.lines.push(Line {
                name: host_of(&normalize_url(t)),
                url: t.to_string(),
            });
        }
    }
    for u in dm_urls {
        let t = u.trim();
        if !t.is_empty() {
            b.danmaku_lines.push(Line {
                name: "弹幕".to_string(),
                url: t.to_string(),
            });
        }
    }
    Some(b)
}
