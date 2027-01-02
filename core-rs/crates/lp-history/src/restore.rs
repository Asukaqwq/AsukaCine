//! 换服/重装观看记录恢复扫描与回写（对齐 core/history/restore.go）。

use std::collections::HashMap;

use serde::Serialize;

use lp_emby::{EmbyClient, PlaybackTarget, Session};

use crate::match_logic::{
    Candidate, Confidence, MAX_SCAN_RECORDS, MatchResult, MediaKind, Record, RestoreCandidate,
    TICKS_PER_SEC, candidate_from_item, match_record_to_candidate, needs_restore,
    restore_search_query,
};
use crate::store::{Store, now_ms};

fn ticks_to_secs(t: i64) -> f64 {
    t as f64 / TICKS_PER_SEC as f64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    UpdateOnly,
    Auto,
    Prompt,
    Ignore,
}

pub fn restore_action(record: &Record, item: &Candidate, conf: Confidence) -> Action {
    if !needs_restore(record, item) {
        return Action::UpdateOnly;
    }
    match conf {
        Confidence::Strong => Action::Auto,
        Confidence::Possible => Action::Prompt,
        _ => Action::Ignore,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteKind {
    Nothing,
    MarkPlayed,
    Progress,
}

pub fn restore_write(r: &Record) -> (WriteKind, i64) {
    if r.played {
        return (WriteKind::MarkPlayed, 0);
    }
    if r.last_position_ticks > 0 {
        return (WriteKind::Progress, r.last_position_ticks);
    }
    (WriteKind::Nothing, 0)
}

pub fn restore_fallback_ticks(r: &Record, item: &Candidate) -> Option<i64> {
    if !r.played {
        return None;
    }
    for v in [item.run_time_ticks, r.run_time_ticks] {
        if let Some(rt) = v {
            if rt > 0 {
                return Some(rt);
            }
        }
    }
    None
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RestoreReport {
    pub scanned: usize,
    pub auto_restored: usize,
    pub prompt_candidates: Vec<RestoreCandidate>,
    pub updated_records: usize,
    pub errors: Vec<String>,
}

fn report_target(s: &Session, item_id: &str) -> PlaybackTarget {
    PlaybackTarget {
        item_id: item_id.to_string(),
        media_source_id: item_id.to_string(),
        play_session_id: format!("{}-wh-{item_id}", s.device_id),
        play_method: "DirectStream".into(),
        ..PlaybackTarget::default()
    }
}

fn report_triplet(c: &EmbyClient, s: &Session, t: &PlaybackTarget, ticks: i64) -> Result<(), String> {
    let secs = ticks_to_secs(ticks);
    c.report_start(s, t, 0.0).map_err(|e| e.to_string())?;
    c.report_progress(s, t, secs, true)
        .map_err(|e| e.to_string())?;
    c.report_stopped(s, t, secs).map_err(|e| e.to_string())
}

fn restore_one_remote(c: &EmbyClient, s: &Session, cand: &RestoreCandidate) -> Result<bool, String> {
    let r = &cand.record;
    let item = &cand.matched_item;
    let t = report_target(s, &item.id);
    let (kind, ticks) = restore_write(r);
    let err = match kind {
        WriteKind::MarkPlayed => c.set_played(s, &item.id, true).map_err(|e| e.to_string()),
        WriteKind::Progress => report_triplet(c, s, &t, ticks),
        WriteKind::Nothing => return Ok(false),
    };
    if let Err(e) = err {
        let Some(rt) = restore_fallback_ticks(r, item) else {
            return Err(e);
        };
        c.report_start(s, &t, 0.0)
            .map_err(|e2| format!("{e};兜底上报也失败: {e2}"))?;
        c.report_stopped(s, &t, ticks_to_secs(rt))
            .map_err(|e2| format!("{e};兜底上报也失败: {e2}"))?;
    }
    Ok(true)
}

pub fn restore_one(
    c: &EmbyClient,
    s: &Session,
    st: &Store,
    cand: &RestoreCandidate,
) -> Result<bool, String> {
    if !restore_one_remote(c, s, cand)? {
        return Ok(false);
    }
    let mut upd = cand.record.clone();
    upd.last_emby_item_id = Some(cand.matched_item.id.clone());
    upd.restored_at = Some(now_ms());
    upd.match_confidence = cand.confidence;
    let _ = st.save_record(upd, &[]);
    Ok(true)
}

fn series_tmdb(
    c: &EmbyClient,
    s: &Session,
    cand: &Candidate,
    cache: &mut HashMap<String, Option<String>>,
) -> Option<String> {
    if !cand.type_.eq_ignore_ascii_case("episode") {
        return None;
    }
    let sid = cand.series_id.as_deref().filter(|v| !v.is_empty())?;
    if let Some(v) = cache.get(sid) {
        return v.clone();
    }
    let v = c.series_tmdb_id(s, sid);
    cache.insert(sid.to_string(), v.clone());
    v
}

fn resolve_candidate(
    c: &EmbyClient,
    s: &Session,
    r: &Record,
    cache: &mut HashMap<String, Option<String>>,
    errs: &mut Vec<String>,
) -> Option<(Candidate, MatchResult)> {
    if let Some(ref id) = r.last_emby_item_id {
        if !id.is_empty() {
            match c.item_for_history(s, id) {
                Ok(it) => {
                    let cand = candidate_from_item(&it);
                    let st = series_tmdb(c, s, &cand, cache);
                    let m = match_record_to_candidate(r, &cand, st.as_deref(), true);
                    if m.confidence != Confidence::None {
                        return Some((cand, m));
                    }
                }
                Err(e) => {
                    errs.push(format!("取条目 {id} 失败(改走搜索): {e}"));
                }
            }
        }
    }

    let query = restore_search_query(r)?;
    let items = match c.search(s, &query, &[], 0, "") {
        Ok(v) => v,
        Err(e) => {
            errs.push(format!("搜索「{query}」失败: {e}"));
            return None;
        }
    };

    let mut pool: Vec<(Candidate, Option<String>)> = Vec::new();
    for it in &items {
        let cand = candidate_from_item(it);
        if MediaKind::from_item_type(&cand.type_) != Some(r.media_kind) {
            continue;
        }
        if pool.len() >= 10 {
            break;
        }
        pool.push((cand, None));
    }
    for (cand, st) in &mut pool {
        *st = series_tmdb(c, s, cand, cache);
    }

    let mut matches = Vec::new();
    let mut results = Vec::new();
    for (i, (cand, st)) in pool.iter().enumerate() {
        let m = match_record_to_candidate(r, cand, st.as_deref(), false);
        if m.confidence != Confidence::None {
            matches.push(i);
            results.push(m);
        }
    }
    if matches.is_empty() {
        return None;
    }
    let strong: Vec<usize> = results
        .iter()
        .enumerate()
        .filter(|(_, m)| m.confidence == Confidence::Strong)
        .map(|(i, _)| i)
        .collect();
    if strong.len() == 1 {
        let i = strong[0];
        return Some((pool[matches[i]].0.clone(), results[i].clone()));
    }
    if strong.len() > 1 || matches.len() != 1 {
        return None;
    }
    let idx = matches[0];
    let m = match_record_to_candidate(r, &pool[idx].0, pool[idx].1.as_deref(), true);
    Some((pool[idx].0.clone(), m))
}

pub fn scan_restore(c: &EmbyClient, s: &Session, st: &Store, scope_key: &str) -> RestoreReport {
    let mut rep = RestoreReport::default();
    let records = st.load_scope(scope_key);
    if records.is_empty() {
        return rep;
    }
    let mut cache = HashMap::new();
    let mut pending: HashMap<String, Record> = HashMap::new();

    for r in records.into_iter().take(MAX_SCAN_RECORDS) {
        rep.scanned += 1;
        let Some((item, m)) = resolve_candidate(c, s, &r, &mut cache, &mut rep.errors) else {
            continue;
        };
        let mut upd = r.clone();
        upd.last_emby_item_id = Some(item.id.clone());
        upd.match_confidence = m.confidence;

        match restore_action(&r, &item, m.confidence) {
            Action::UpdateOnly => {
                pending.insert(r.record_id.clone(), upd);
            }
            Action::Auto => {
                let cand = RestoreCandidate {
                    record: upd.clone(),
                    matched_item: item,
                    confidence: m.confidence,
                    reason: m.reason,
                };
                match restore_one_remote(c, s, &cand) {
                    Err(e) => rep.errors.push(format!("恢复「{}」失败: {e}", r.title)),
                    Ok(true) => {
                        rep.auto_restored += 1;
                        upd.restored_at = Some(now_ms());
                        upd.match_confidence = Confidence::Strong;
                        pending.insert(r.record_id.clone(), upd);
                    }
                    Ok(false) => {}
                }
            }
            Action::Prompt => {
                rep.prompt_candidates.push(RestoreCandidate {
                    record: upd.clone(),
                    matched_item: item,
                    confidence: m.confidence,
                    reason: m.reason,
                });
                pending.insert(r.record_id.clone(), upd);
            }
            Action::Ignore => {}
        }
    }

    if !pending.is_empty() {
        rep.updated_records = pending.len();
        let _ = st.save_records_batch(pending.into_values().collect());
    }
    rep
}
