//! 观看记录与跨服续播模块（5 条 emby.watchHistory* 命令，对齐 core/history）。

pub mod match_logic;
pub mod restore;
pub mod store;

use std::sync::{Arc, OnceLock};

use serde_json::{Value, json};

use lp_bus::{Args, BusError, E_INTERNAL, E_INVALID, E_NETWORK};
use lp_emby::Session;

pub use match_logic::{
    Candidate, Confidence, Fingerprint, MatchResult, MediaKind, Record, RestoreCandidate,
    TICKS_PER_SEC, WriteSource, WritebackRange, candidate_from_item, match_candidates,
    match_record_to_candidate, scope_key, server_from_scope,
};
pub use restore::{RestoreReport, restore_one, scan_restore};
pub use store::{CaptureOpts, Store};

static SHARED: OnceLock<Arc<Store>> = OnceLock::new();

pub fn shared() -> Arc<Store> {
    SHARED
        .get_or_init(|| Arc::new(Store::default_store()))
        .clone()
}

fn mark_played_locally(s: &Session, item_id: &str, played: bool) {
    let client = lp_emby::shared();
    let it = match client.item_for_history(s, item_id) {
        Ok(i) => i,
        Err(e) => {
            lp_bus::logf(
                "warn",
                &format!("标记已看/未看:本地记录没跟上(取条目失败 item={item_id}): {e}"),
            );
            return;
        }
    };
    let cand = candidate_from_item(&it);
    if MediaKind::from_item_type(&cand.type_).is_none() {
        return;
    }
    let st = cand
        .series_id
        .as_deref()
        .filter(|v| !v.is_empty())
        .and_then(|sid| client.series_tmdb_id(s, sid));
    shared().capture(CaptureOpts {
        scope_key: scope_key(&s.server, &s.user_id),
        candidate: cand,
        series_tmdb_id: st,
        position_ticks: 0,
        source: WriteSource::InternalPlayer,
        watched_threshold_percent: 0,
        increment_play_count: false,
        force_played: Some(played),
        force: true,
        source_ref: None,
    });
}

fn filter_blocked_records(recs: Vec<Record>) -> Vec<Record> {
    if lp_blocklist::list().is_empty() || recs.is_empty() {
        return recs;
    }
    recs.into_iter()
        .filter(|r| {
            let eid = r.last_emby_item_id.as_deref().unwrap_or("");
            let st = r.series_title.as_deref().unwrap_or("");
            !lp_blocklist::is_blocked_history(eid, &r.title, st)
        })
        .collect()
}

fn session_of(a: &Args) -> Result<Session, BusError> {
    let get = |k: &str| {
        a.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let srv = get("server");
    let uid = get("user_id");
    if !srv.is_empty() && !uid.is_empty() {
        return Ok(Session {
            server: srv,
            token: get("token"),
            user_id: uid,
            device_id: get("device_id"),
            source_kind: "emby".into(),
        });
    }
    let c = lp_config::current();
    let Some(acc) = c.active_account() else {
        return Err(BusError::new(E_INVALID, "没有活跃的服务器账号"));
    };
    Ok(Session {
        server: acc.server.clone(),
        token: acc.token.clone(),
        user_id: acc.user_id.clone(),
        device_id: c.device_id.clone(),
        source_kind: acc.source_kind(),
    })
}

pub fn register_commands() {
    let _ = shared();
    lp_emby::set_on_played_changed(mark_played_locally);

    lp_bus::register("emby.watchHistoryList", |_ctx, _seq, a| {
        let recs = if a.get("current_only").and_then(Value::as_bool).unwrap_or(false) {
            let c = lp_config::current();
            let Some(acc) = c.active_account() else {
                return Ok(Value::Array(Vec::new()));
            };
            shared().load_scope(&scope_key(&acc.server, &acc.user_id))
        } else {
            shared().load_all()
        };
        Ok(serde_json::to_value(filter_blocked_records(recs)).unwrap())
    });

    lp_bus::register("emby.watchHistoryDelete", |_ctx, _seq, a| {
        let id = a.get("record_id").and_then(Value::as_str).unwrap_or("");
        if id.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 record_id"));
        }
        shared()
            .delete_record(id)
            .map_err(|e| BusError::new(E_INTERNAL, format!("删除失败: {e}")))?;
        Ok(json!({ "deleted": id }))
    });

    lp_bus::register("emby.watchHistoryClear", |_ctx, _seq, _a| {
        let n = shared().load_all().len();
        shared()
            .clear_all()
            .map_err(|e| BusError::new(E_INTERNAL, format!("清空失败: {e}")))?;
        Ok(json!({ "cleared": n }))
    });

    lp_bus::register("emby.watchHistoryScanRestore", |_ctx, _seq, a| {
        let s = session_of(&a)?;
        let sk = scope_key(&s.server, &s.user_id);
        let rep = scan_restore(&lp_emby::shared(), &s, &shared(), &sk);
        Ok(serde_json::to_value(rep).unwrap())
    });

    lp_bus::register("emby.watchHistoryRestoreCandidate", |_ctx, _seq, a| {
        let raw = a.get("candidate").cloned().unwrap_or(Value::Null);
        let cand: RestoreCandidate = serde_json::from_value(raw)
            .map_err(|e| BusError::new(E_INVALID, format!("candidate 不合法: {e}")))?;
        if cand.matched_item.id.is_empty() {
            return Err(BusError::new(E_INVALID, "candidate 不合法(缺 matched_item.id)"));
        }
        let s = session_of(&a)?;
        let done = restore_one(&lp_emby::shared(), &s, &shared(), &cand)
            .map_err(|e| BusError::new(E_NETWORK, e))?;
        Ok(json!({ "restored": done }))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_key_and_cross_server_resume_work() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("lp_hist_{nanos}.json"));
        let st = Store::new(path.clone());
        let cand_a = Candidate {
            id: "a1".into(),
            name: "The Matrix".into(),
            type_: "Movie".into(),
            tmdb_id: Some("603".into()),
            year: Some(1999),
            run_time_ticks: Some(7200 * TICKS_PER_SEC),
            ..Candidate::default()
        };
        let rec = st
            .capture(CaptureOpts {
                scope_key: scope_key("https://srv-a.example", "u1"),
                candidate: cand_a.clone(),
                series_tmdb_id: None,
                position_ticks: 1800 * TICKS_PER_SEC,
                source: WriteSource::InternalPlayer,
                watched_threshold_percent: 90,
                increment_play_count: true,
                force_played: None,
                force: true,
                source_ref: None,
            })
            .unwrap();
        assert_eq!(rec.canonical_key, "movie:tmdb:603");
        assert!(!rec.played);

        let cand_b = Candidate {
            id: "b9".into(),
            ..cand_a
        };
        let res = st.resolve_resume_ticks(
            &scope_key("https://srv-b.example", "u2"),
            &cand_b,
            None,
            Some(300 * TICKS_PER_SEC),
            false,
            true,
        );
        assert_eq!(res, Some(1800 * TICKS_PER_SEC));
        let _ = std::fs::remove_file(&path);
    }
}
