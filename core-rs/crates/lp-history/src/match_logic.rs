//! 本地观看记录纯匹配与指纹逻辑（对齐 core/history/match.go & candidate.go）。

use std::collections::HashMap;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const TICKS_PER_SEC: i64 = 10_000_000;
pub const POSITION_TOLERANCE_TICKS: i64 = 30 * TICKS_PER_SEC;
pub const MAX_SCAN_RECORDS: usize = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Movie,
    Episode,
}

impl MediaKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::Episode => "episode",
        }
    }

    pub fn from_item_type(t: &str) -> Option<Self> {
        match t.to_ascii_lowercase().as_str() {
            "movie" => Some(Self::Movie),
            "episode" => Some(Self::Episode),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteSource {
    #[default]
    InternalPlayer,
    ExternalMpv,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    #[default]
    None,
    Weak,
    Possible,
    Strong,
}

impl Confidence {
    pub fn is_trusted(&self) -> bool {
        matches!(self, Self::Strong | Self::Possible)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WritebackRange {
    All,
    First,
    Latest,
}

impl WritebackRange {
    pub fn from_wire(v: &str) -> Self {
        match v {
            "first" => Self::First,
            "latest" => Self::Latest,
            _ => Self::All,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub record_id: String,
    pub scope_key: String,
    pub media_kind: MediaKind,
    pub canonical_key: String,
    #[serde(default)]
    pub tmdb_id: Option<String>,
    #[serde(default)]
    pub series_tmdb_id: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub series_title: Option<String>,
    #[serde(default)]
    pub season_number: Option<i64>,
    #[serde(default)]
    pub episode_number: Option<i64>,
    #[serde(default)]
    pub year: Option<i64>,
    #[serde(default)]
    pub last_position_ticks: i64,
    #[serde(default)]
    pub run_time_ticks: Option<i64>,
    #[serde(default)]
    pub played: bool,
    #[serde(default)]
    pub play_count: i64,
    #[serde(default)]
    pub last_played_at: i64,
    #[serde(default)]
    pub first_played_at: Option<i64>,
    #[serde(default)]
    pub last_emby_item_id: Option<String>,
    #[serde(default)]
    pub match_confidence: Confidence,
    #[serde(default)]
    pub restored_at: Option<i64>,
    #[serde(default)]
    pub last_write_source: WriteSource,
    #[serde(default)]
    pub presentation_unique_key: Option<String>,
    #[serde(default)]
    pub media_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_ref: Option<Value>,
}

impl Record {
    pub fn effective_first_played_at(&self) -> i64 {
        self.first_played_at.unwrap_or(self.last_played_at)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Candidate {
    pub id: String,
    pub name: String,
    pub type_: String,
    #[serde(default)]
    pub tmdb_id: Option<String>,
    #[serde(default)]
    pub series_id: Option<String>,
    #[serde(default)]
    pub series_name: Option<String>,
    #[serde(default)]
    pub presentation_unique_key: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub season_no: Option<i64>,
    #[serde(default)]
    pub episode_no: Option<i64>,
    #[serde(default)]
    pub year: Option<i64>,
    #[serde(default)]
    pub run_time_ticks: Option<i64>,
    #[serde(default)]
    pub played: bool,
    #[serde(default)]
    pub position_ticks: i64,
}

#[derive(Debug, Clone)]
pub struct Fingerprint {
    pub media_kind: MediaKind,
    pub canonical_key: String,
    pub title: String,
    pub normalized_title: String,
    pub series_title: Option<String>,
    pub normalized_series_title: String,
    pub tmdb_id: Option<String>,
    pub series_tmdb_id: Option<String>,
    pub season_number: Option<i64>,
    pub episode_number: Option<i64>,
    pub year: Option<i64>,
    pub presentation_key: Option<String>,
    pub normalized_puk: Option<String>,
    pub media_path: Option<String>,
    pub normalized_path_stem: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MatchResult {
    pub confidence: Confidence,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestoreCandidate {
    pub record: Record,
    pub matched_item: Candidate,
    pub confidence: Confidence,
    pub reason: String,
}

fn is_zero_provider_id(s: &str) -> bool {
    s.is_empty() || s.bytes().all(|b| b == b'0')
}

fn valid_provider_id(p: Option<&str>) -> Option<String> {
    let t = p?.trim();
    if is_zero_provider_id(t) {
        None
    } else {
        Some(t.to_string())
    }
}

pub fn extract_provider_id(ids: &HashMap<String, String>, key: &str) -> Option<String> {
    for (k, v) in ids {
        if k.eq_ignore_ascii_case(key) {
            return valid_provider_id(Some(v));
        }
    }
    None
}

pub fn candidate_from_item(it: &lp_emby::Item) -> Candidate {
    let rt = (it.runtime_secs * TICKS_PER_SEC as f64) as i64;
    Candidate {
        id: it.id.clone(),
        name: it.name.clone(),
        type_: it.type_.clone(),
        tmdb_id: extract_provider_id(&it.provider_ids, "Tmdb"),
        series_id: it.series_id.clone(),
        series_name: it.series_name.clone(),
        presentation_unique_key: it.presentation_unique_key.clone(),
        path: it.path.clone(),
        season_no: it.season_no,
        episode_no: it.episode_no,
        year: it.year,
        run_time_ticks: Some(rt),
        played: it.played,
        position_ticks: (it.resume_secs * TICKS_PER_SEC as f64) as i64,
    }
}

pub fn normalize_text(value: &str) -> String {
    static RE_BR: OnceLock<Regex> = OnceLock::new();
    static RE_PA: OnceLock<Regex> = OnceLock::new();
    static RE_JK: OnceLock<Regex> = OnceLock::new();

    let lowered = value.trim().to_lowercase();
    if lowered.is_empty() {
        return String::new();
    }
    let s = RE_BR
        .get_or_init(|| Regex::new(r"\[[^\]]*\]").unwrap())
        .replace_all(&lowered, " ");
    let s = RE_PA
        .get_or_init(|| Regex::new(r"\([^)]*\)").unwrap())
        .replace_all(&s, " ");
    RE_JK
        .get_or_init(|| Regex::new(r"[^a-z0-9\u{4e00}-\u{9fff}]+").unwrap())
        .replace_all(&s, " ")
        .trim()
        .to_string()
}

pub fn normalize_puk(value: Option<&str>) -> Option<String> {
    let v = value?.trim().to_lowercase();
    if v.is_empty() { None } else { Some(v) }
}

pub fn normalize_path_stem(value: Option<&str>) -> Option<String> {
    let text = value?.trim();
    if text.is_empty() {
        return None;
    }
    let base = text
        .rfind(['/', '\\'])
        .map(|i| &text[i + 1..])
        .unwrap_or(text);
    let stem = match base.rfind('.') {
        Some(i) if i > 0 => &base[..i],
        _ => base,
    };
    Some(normalize_text(stem))
}

#[allow(clippy::too_many_arguments)]
pub fn build_canonical_key(
    kind: MediaKind,
    item_id: &str,
    tmdb_id: Option<&str>,
    series_tmdb_id: Option<&str>,
    presentation_key: Option<&str>,
    normalized_title: &str,
    normalized_series_title: &str,
    season_number: Option<i64>,
    episode_number: Option<i64>,
    year: Option<i64>,
) -> String {
    let puk = normalize_puk(presentation_key);
    let tmdb_id = valid_provider_id(tmdb_id);
    let series_tmdb_id = valid_provider_id(series_tmdb_id);

    if kind == MediaKind::Movie {
        if let Some(t) = tmdb_id {
            return format!("movie:tmdb:{t}");
        }
        if let Some(p) = puk {
            return format!("movie:puk:{p}");
        }
        if !normalized_title.is_empty() {
            let y = year
                .map(|v| v.to_string())
                .unwrap_or_else(|| "unknown".into());
            return format!("movie:title:{normalized_title}:year:{y}");
        }
        return format!("movie:item:{item_id}");
    }

    if let (Some(st), Some(sn), Some(en)) = (series_tmdb_id, season_number, episode_number) {
        return format!("series:tmdb:{st}:s{sn:02}:e{en:02}");
    }
    if let (Some(t), Some(sn), Some(en)) = (tmdb_id, season_number, episode_number) {
        return format!("episode:tmdb:{t}:s{sn:02}:e{en:02}");
    }
    if let Some(p) = puk {
        return format!("episode:puk:{p}");
    }
    if !normalized_series_title.is_empty() {
        if let (Some(sn), Some(en)) = (season_number, episode_number) {
            return format!("episode:title:{normalized_series_title}:s{sn:02}:e{en:02}");
        }
    }
    format!("episode:item:{item_id}")
}

pub fn build_record_id(scope_key: &str, kind: MediaKind, canonical_key: &str) -> String {
    format!("{scope_key}:{}:{canonical_key}", kind.as_str())
}

pub fn scope_key(server: &str, user_id: &str) -> String {
    format!("{server}:{user_id}")
}

pub fn server_from_scope(scope: &str) -> &str {
    match scope.rfind(':') {
        Some(i) if i > 0 => &scope[..i],
        _ => scope,
    }
}

pub fn fingerprint_of_candidate(
    c: &Candidate,
    series_tmdb_id: Option<&str>,
) -> Option<Fingerprint> {
    let kind = MediaKind::from_item_type(&c.type_)?;
    let resolved_series_tmdb = if kind == MediaKind::Episode {
        valid_provider_id(series_tmdb_id)
    } else {
        None
    };
    let nt = normalize_text(&c.name);
    let nst = normalize_text(c.series_name.as_deref().unwrap_or(""));
    let clean_tmdb = valid_provider_id(c.tmdb_id.as_deref());
    let ck = build_canonical_key(
        kind,
        &c.id,
        clean_tmdb.as_deref(),
        resolved_series_tmdb.as_deref(),
        c.presentation_unique_key.as_deref(),
        &nt,
        &nst,
        c.season_no,
        c.episode_no,
        c.year,
    );
    Some(Fingerprint {
        media_kind: kind,
        canonical_key: ck,
        title: c.name.clone(),
        normalized_title: nt,
        series_title: c.series_name.clone(),
        normalized_series_title: nst,
        tmdb_id: clean_tmdb,
        series_tmdb_id: resolved_series_tmdb,
        season_number: c.season_no,
        episode_number: c.episode_no,
        year: c.year,
        presentation_key: c.presentation_unique_key.clone(),
        normalized_puk: normalize_puk(c.presentation_unique_key.as_deref()),
        media_path: c.path.clone(),
        normalized_path_stem: normalize_path_stem(c.path.as_deref()),
    })
}

pub fn fingerprint_of_record(r: &Record) -> Fingerprint {
    Fingerprint {
        media_kind: r.media_kind,
        canonical_key: r.canonical_key.clone(),
        title: r.title.clone(),
        normalized_title: normalize_text(&r.title),
        series_title: r.series_title.clone(),
        normalized_series_title: normalize_text(r.series_title.as_deref().unwrap_or("")),
        tmdb_id: valid_provider_id(r.tmdb_id.as_deref()),
        series_tmdb_id: valid_provider_id(r.series_tmdb_id.as_deref()),
        season_number: r.season_number,
        episode_number: r.episode_number,
        year: r.year,
        presentation_key: r.presentation_unique_key.clone(),
        normalized_puk: normalize_puk(r.presentation_unique_key.as_deref()),
        media_path: r.media_path.clone(),
        normalized_path_stem: normalize_path_stem(r.media_path.as_deref()),
    }
}

fn same_some<T: PartialEq>(l: &Option<T>, r: &Option<T>) -> bool {
    matches!((l, r), (Some(a), Some(b)) if a == b)
}

fn titles_close_enough(l: &str, r: &str) -> bool {
    if l.is_empty() || r.is_empty() {
        return false;
    }
    l == r || l.contains(r) || r.contains(l)
}

fn match_movie(record: &Fingerprint, candidate: &Fingerprint, unique: bool) -> MatchResult {
    let same_tmdb = same_some(&record.tmdb_id, &candidate.tmdb_id);
    let same_title =
        !record.normalized_title.is_empty() && record.normalized_title == candidate.normalized_title;
    let close_title = titles_close_enough(&record.normalized_title, &candidate.normalized_title);
    let same_year = same_some(&record.year, &candidate.year);
    let same_path_stem = same_some(&record.normalized_path_stem, &candidate.normalized_path_stem);
    let maybe = if unique {
        Confidence::Possible
    } else {
        Confidence::Weak
    };

    if same_tmdb && same_title {
        MatchResult {
            confidence: Confidence::Strong,
            reason: "标题 + TMDB 匹配".into(),
        }
    } else if same_title && same_year {
        MatchResult {
            confidence: maybe,
            reason: "标题 + 年份匹配".into(),
        }
    } else if close_title && same_path_stem {
        MatchResult {
            confidence: maybe,
            reason: "标题 + 文件名匹配".into(),
        }
    } else if close_title && unique {
        MatchResult {
            confidence: Confidence::Possible,
            reason: "标题接近且候选唯一".into(),
        }
    } else {
        MatchResult {
            confidence: Confidence::None,
            reason: "电影关键信息不足".into(),
        }
    }
}

fn match_episode(record: &Fingerprint, candidate: &Fingerprint, unique: bool) -> MatchResult {
    let same_series_tmdb = same_some(&record.series_tmdb_id, &candidate.series_tmdb_id);
    let same_ep_tmdb = same_some(&record.tmdb_id, &candidate.tmdb_id);
    let same_se = record.season_number.is_some()
        && record.episode_number.is_some()
        && same_some(&record.season_number, &candidate.season_number)
        && same_some(&record.episode_number, &candidate.episode_number);
    let same_series_title = !record.normalized_series_title.is_empty()
        && record.normalized_series_title == candidate.normalized_series_title;
    let same_path_stem = same_some(&record.normalized_path_stem, &candidate.normalized_path_stem);
    let maybe = if unique {
        Confidence::Possible
    } else {
        Confidence::Weak
    };

    if same_series_tmdb && same_se {
        MatchResult {
            confidence: Confidence::Strong,
            reason: "剧集 TMDB + 季集号匹配".into(),
        }
    } else if same_ep_tmdb && same_se {
        MatchResult {
            confidence: Confidence::Strong,
            reason: "单集 TMDB + 季集号匹配".into(),
        }
    } else if same_se && same_series_title {
        MatchResult {
            confidence: maybe,
            reason: "剧名 + 季集号匹配".into(),
        }
    } else if same_se && same_path_stem {
        MatchResult {
            confidence: maybe,
            reason: "文件名 + 季集号匹配".into(),
        }
    } else {
        MatchResult {
            confidence: Confidence::None,
            reason: "剧集关键信息不足".into(),
        }
    }
}

pub fn match_record_to_candidate(
    record: &Record,
    candidate: &Candidate,
    candidate_series_tmdb_id: Option<&str>,
    unique_candidate: bool,
) -> MatchResult {
    let rp = fingerprint_of_record(record);
    let Some(cp) = fingerprint_of_candidate(candidate, candidate_series_tmdb_id) else {
        return MatchResult {
            confidence: Confidence::None,
            reason: "类型不匹配".into(),
        };
    };
    if rp.media_kind != cp.media_kind {
        return MatchResult {
            confidence: Confidence::None,
            reason: "类型不匹配".into(),
        };
    }
    if same_some(&rp.normalized_puk, &cp.normalized_puk) {
        return MatchResult {
            confidence: Confidence::Strong,
            reason: "PresentationUniqueKey 匹配".into(),
        };
    }
    if record.media_kind == MediaKind::Movie {
        match_movie(&rp, &cp, unique_candidate)
    } else {
        match_episode(&rp, &cp, unique_candidate)
    }
}

pub fn match_candidates(
    self_cand: &Candidate,
    other: &Candidate,
    self_series_tmdb: Option<&str>,
    other_series_tmdb: Option<&str>,
    unique: bool,
) -> MatchResult {
    let (Some(sp), Some(op)) = (
        fingerprint_of_candidate(self_cand, self_series_tmdb),
        fingerprint_of_candidate(other, other_series_tmdb),
    ) else {
        return MatchResult {
            confidence: Confidence::None,
            reason: "类型不匹配".into(),
        };
    };
    if sp.media_kind != op.media_kind {
        return MatchResult {
            confidence: Confidence::None,
            reason: "类型不匹配".into(),
        };
    }
    if sp.media_kind == MediaKind::Movie {
        match_movie(&sp, &op, unique)
    } else {
        match_episode(&sp, &op, unique)
    }
}

pub fn max_position_ticks(l: Option<i64>, r: Option<i64>) -> Option<i64> {
    match (l, r) {
        (None, x) | (x, None) => x,
        (Some(a), Some(b)) => Some(a.max(b)),
    }
}

pub fn needs_restore(record: &Record, item: &Candidate) -> bool {
    if record.played {
        return !item.played;
    }
    if item.played {
        return false;
    }
    let target = record.last_position_ticks;
    if target <= 0 {
        return false;
    }
    if item.position_ticks <= 0 {
        return true;
    }
    item.position_ticks + POSITION_TOLERANCE_TICKS < target
}

pub fn restore_search_query(record: &Record) -> Option<String> {
    let q = if record.media_kind == MediaKind::Episode {
        match record.series_title.as_deref() {
            Some(s) if !s.trim().is_empty() => s,
            _ => &record.title,
        }
    } else {
        &record.title
    };
    let trimmed = q.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}
