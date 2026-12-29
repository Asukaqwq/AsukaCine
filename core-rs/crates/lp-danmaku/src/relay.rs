//! 集号接力与最近一次自动匹配状态记忆（对齐 core/danmaku/relay.go）。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use crate::get_comments_cached;
use crate::score::core_name;
use crate::types::{Comment, MatchCandidate, MatchInput, SourceConfig};

const RELAY_MAX_GAP: i64 = 26;
const RELAY_TAB_MAX: usize = 1024;

#[derive(Clone)]
struct RelayPoint {
    source_id: String,
    anime_id: String,
    title: String,
    episode_id: String,
    episode_no: i64,
}

static RELAY_TAB: OnceLock<Mutex<HashMap<String, RelayPoint>>> = OnceLock::new();
static LAST_MATCH: OnceLock<Mutex<Option<MatchCandidate>>> = OnceLock::new();

pub fn next_episode_id(base: &str, delta: i64) -> Option<String> {
    let b = base.trim();
    if b.is_empty() || delta == 0 || !(-RELAY_MAX_GAP..=RELAY_MAX_GAP).contains(&delta) {
        return None;
    }
    let n = b.parse::<i64>().ok()?;
    if n <= 0 {
        return None;
    }
    let next = n + delta;
    if next <= 0 {
        return None;
    }
    Some(next.to_string())
}

fn relay_key_of(input: &MatchInput) -> String {
    if let Some(id) = input.bgm_id.filter(|&x| x > 0) {
        return format!("bgm:{id}");
    }
    let name = core_name(&input.title).trim().to_lowercase();
    if name.is_empty() {
        return String::new();
    }
    let season = input.season_no.unwrap_or(0);
    format!("{name}|s{season}")
}

pub fn relay_remember(input: &MatchInput, c: &MatchCandidate) {
    let key = relay_key_of(input);
    let Some(ep_no) = input.episode_no else {
        return;
    };
    if key.is_empty() || next_episode_id(&c.episode_id, 1).is_none() {
        return;
    }
    let tab = RELAY_TAB.get_or_init(|| Mutex::new(HashMap::new()));
    let mut g = tab.lock().unwrap_or_else(|e| e.into_inner());
    if g.len() >= RELAY_TAB_MAX {
        g.clear();
    }
    g.insert(
        key,
        RelayPoint {
            source_id: c.source_id.clone(),
            anime_id: c.anime_id.clone(),
            title: c.anime_title.clone(),
            episode_id: c.episode_id.clone(),
            episode_no: ep_no,
        },
    );
}

fn relay_guess(cfgs: &[SourceConfig], input: &MatchInput) -> Option<MatchCandidate> {
    let key = relay_key_of(input);
    let ep_no = input.episode_no?;
    if key.is_empty() {
        return None;
    }
    let p = RELAY_TAB
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned()?;
    let cfg = cfgs.iter().find(|c| c.id == p.source_id)?;
    let next = next_episode_id(&p.episode_id, ep_no - p.episode_no)?;
    Some(MatchCandidate {
        source_id: cfg.id.clone(),
        source_name: cfg.name.clone(),
        anime_id: p.anime_id,
        anime_title: p.title,
        episode_id: next,
        episode_title: String::new(),
        score: 1.6,
    })
}

pub fn relay_load(
    cfgs: &[SourceConfig],
    input: &MatchInput,
    ch_convert: i32,
) -> Option<(Vec<Comment>, MatchCandidate)> {
    let c = relay_guess(cfgs, input)?;
    let cfg = cfgs.iter().find(|x| x.id == c.source_id)?;
    let items = get_comments_cached(cfg, &c.episode_id, ch_convert).ok()?;
    if items.is_empty() {
        return None;
    }
    relay_remember(input, &c);
    Some((items, c))
}

pub fn set_last_match(c: Option<MatchCandidate>) {
    *LAST_MATCH
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = c;
}

pub fn last_match() -> Option<MatchCandidate> {
    LAST_MATCH
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}
