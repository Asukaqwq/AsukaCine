//! 弹幕公共数据结构与持久化读写（对齐 core/danmaku/types.go）。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthType {
    #[default]
    #[serde(rename = "none", alias = "")]
    None,
    #[serde(rename = "dandanplaySignature")]
    Signature,
    #[serde(rename = "pathToken")]
    PathToken,
    #[serde(rename = "headerToken")]
    HeaderToken,
    #[serde(rename = "queryToken")]
    QueryToken,
}

impl AuthType {
    pub fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SourceConfig {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub api_url: String,
    #[serde(default)]
    pub official: bool,
    #[serde(default, skip_serializing_if = "AuthType::is_none")]
    pub auth_type: AuthType,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub app_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub app_secret: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Comment {
    pub time: f64,
    pub text: String,
    pub mode: i32,
    pub color: i32,
    pub source: String,
    pub cid: Option<String>,
    pub user_id: Option<String>,
    #[serde(default = "one_i32")]
    pub count: i32,
}

fn one_i32() -> i32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Episode {
    pub episode_id: String,
    pub episode_title: String,
    pub episode_number: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Anime {
    pub anime_id: String,
    pub anime_title: String,
    pub type_: Option<String>,
    pub type_description: Option<String>,
    pub image_url: Option<String>,
    pub year: Option<i64>,
    pub episode_count: Option<i64>,
    pub episodes: Vec<Episode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatchItem {
    pub episode_id: String,
    pub anime_id: String,
    pub anime_title: String,
    pub episode_title: String,
    pub type_: Option<String>,
    pub type_description: Option<String>,
    pub shift: Option<i64>,
    pub source_id: String,
    pub source_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatchResult {
    pub is_matched: bool,
    pub matches: Vec<MatchItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatchCandidate {
    pub source_id: String,
    pub source_name: String,
    pub anime_id: String,
    pub anime_title: String,
    pub episode_id: String,
    pub episode_title: String,
    pub score: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MatchInput {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub alt_titles: Vec<String>,
    #[serde(default)]
    pub episode_no: Option<i64>,
    #[serde(default)]
    pub season_no: Option<i64>,
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub file_hash: Option<String>,
    #[serde(default)]
    pub file_size: Option<i64>,
    #[serde(default)]
    pub duration_secs: Option<f64>,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub bgm_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceGroup {
    pub source_id: String,
    pub source_name: String,
    pub animes: Vec<Anime>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Blocklist {
    pub words: Vec<String>,
    pub users: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlocklistImported {
    pub text_words: Vec<String>,
    pub user_ids: Vec<String>,
    pub skipped_count: usize,
    pub total_words: usize,
    pub total_users: usize,
}

pub fn load_sources() -> Vec<SourceConfig> {
    let Some(mut raw) = lp_config::current().danmaku_sources else {
        return Vec::new();
    };
    lp_config::strip_null_fields(&mut raw);
    serde_json::from_value::<Option<Vec<SourceConfig>>>(raw)
        .ok()
        .flatten()
        .unwrap_or_default()
}

pub fn save_sources(list: &[SourceConfig]) -> Result<(), String> {
    let val = serde_json::to_value(list).map_err(|e| e.to_string())?;
    lp_config::update(|c| {
        c.danmaku_sources = Some(val);
    })
    .map_err(|e| e.to_string())
}

pub fn load_blocklist() -> (Vec<String>, Vec<String>) {
    let p = lp_config::current().prefs_of();
    (p.danmaku_blockwords, p.danmaku_block_users)
}

pub fn save_blocklist(words: Vec<String>, users: Vec<String>) -> Result<(), String> {
    let mut c = lp_config::current();
    let mut p = c.prefs_of();
    p.danmaku_blockwords = words;
    p.danmaku_block_users = users;
    c.set_prefs(p).map_err(|e| e.to_string())?;
    c.save().map_err(|e| e.to_string())
}
