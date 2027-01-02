//! 多线程分段下载管理器与全部 9 条 download.* 命令（对齐 core/download）。

pub mod manager;

use std::collections::HashSet;
use std::sync::{Arc, OnceLock};

use serde::Serialize;
use serde_json::{Value, json};

use lp_bus::{Args, BusError, E_AUTH, E_INVALID, E_NETWORK, E_NOTFOUND, E_UNSUPPORTED};
use lp_emby::{Item as EmbyItem, SERVER_PAGE_CAP, Session};

use manager::{Item, Manager, Status};

static SHARED: OnceLock<Arc<Manager>> = OnceLock::new();

pub fn shared() -> Option<Arc<Manager>> {
    SHARED.get().cloned()
}

pub fn close() {
    if let Some(m) = shared() {
        m.close();
    }
}

#[derive(Serialize)]
struct SeasonQueued {
    queued: usize,
    skipped: usize,
    ids: Vec<String>,
}

#[derive(Serialize)]
struct ThreadsReply {
    threads: i32,
}

fn str_arg(a: &Args, k: &str) -> String {
    a.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn opt_str_arg(a: &Args, k: &str) -> Option<String> {
    let s = str_arg(a, k);
    if s.is_empty() { None } else { Some(s) }
}

fn opt_i64_arg(a: &Args, k: &str) -> Option<i64> {
    a.get(k)
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
}

fn all_episodes(sess: &Session, parent_id: &str) -> Result<Vec<EmbyItem>, String> {
    let client = lp_emby::shared();
    let mut out = Vec::new();
    loop {
        let page = client
            .season_episodes(sess, parent_id, out.len(), SERVER_PAGE_CAP)
            .map_err(|e| e.to_string())?;
        let n = page.items.len();
        out.extend(page.items);
        if n < SERVER_PAGE_CAP || (out.len() as i64) >= page.total {
            return Ok(out);
        }
    }
}

pub fn register_commands() {
    let mgr = match Manager::new(lp_paths::downloads_dir()) {
        Ok(m) => {
            let _ = SHARED.set(Arc::clone(&m));
            m
        }
        Err(e) => {
            lp_bus::logf("error", &format!("下载目录建不出来,下载功能不可用: {e}"));
            return;
        }
    };

    // 挂接播放器本地已完成下载路径查询器（打破循环依赖）。
    let m_res = Arc::clone(&mgr);
    lp_player::register_download_path_resolver(Arc::new(move |id| m_res.completed_path(id)));

    let m = Arc::clone(&mgr);
    lp_bus::register("download.enqueue", move |_ctx, _seq, a| {
        let item_id = str_arg(&a, "item_id");
        if item_id.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 item_id"));
        }
        let cfg = lp_config::current();
        let Some(acc) = cfg.active_account() else {
            return Err(BusError::new(E_AUTH, "请先登录媒体服务器"));
        };
        if acc.is_file_browse() {
            return Err(BusError::new(E_AUTH, "请先登录媒体服务器"));
        }
        let server = acc.active_line_url().trim_end_matches('/').to_string();
        let url = format!("{server}/Items/{item_id}/Download?api_key={}", acc.token);
        let it = Item {
            id: String::new(),
            item_id,
            media_source_id: None,
            type_: str_arg(&a, "type_"),
            title: str_arg(&a, "title"),
            series_id: None,
            series_name: opt_str_arg(&a, "series_name"),
            season_number: opt_i64_arg(&a, "season_number"),
            episode_number: opt_i64_arg(&a, "episode_number"),
            poster_url: opt_str_arg(&a, "poster_url"),
            container: str_arg(&a, "container"),
            url,
            file_path: String::new(),
            total_bytes: 0,
            status: Status::Queued,
            error: None,
            added_at: 0,
            supports_range: false,
            segments: Vec::new(),
            received_bytes: 0,
            progress: 0.0,
        };
        Ok(json!(m.enqueue(it)))
    });

    let m = Arc::clone(&mgr);
    lp_bus::register("download.enqueueSeason", move |_ctx, _seq, a| {
        let parent_id = str_arg(&a, "parent_id");
        if parent_id.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 parent_id"));
        }
        let cfg = lp_config::current();
        let Some(acc) = cfg.active_account() else {
            return Err(BusError::new(E_AUTH, "请先登录媒体服务器"));
        };
        if acc.is_file_browse() {
            return Err(BusError::new(E_AUTH, "请先登录媒体服务器"));
        }
        let sess = Session {
            server: acc.active_line_url(),
            token: acc.token.clone(),
            user_id: acc.user_id.clone(),
            device_id: cfg.device_id.clone(),
            source_kind: acc.source_kind(),
        };
        let mut eps = all_episodes(&sess, &parent_id)
            .map_err(|e| BusError::new(E_NETWORK, e).retryable())?;
        if let Some(season) = opt_i64_arg(&a, "season") {
            eps.retain(|ep| ep.season_no == Some(season));
        }
        if eps.is_empty() {
            return Err(BusError::new(E_NOTFOUND, "这一季一集都没有"));
        }
        let queued_ids: HashSet<String> = m.list().into_iter().map(|one| one.item_id).collect();
        let server = acc.active_line_url().trim_end_matches('/').to_string();
        let poster = opt_str_arg(&a, "poster_url");
        let mut out = SeasonQueued {
            queued: 0,
            skipped: 0,
            ids: Vec::new(),
        };
        let mut batch = Vec::new();
        for ep in eps {
            if queued_ids.contains(&ep.id) {
                out.skipped += 1;
                continue;
            }
            let dl_url = format!("{server}/Items/{}/Download?api_key={}", ep.id, acc.token);
            batch.push(Item {
                id: String::new(),
                item_id: ep.id,
                media_source_id: None,
                type_: ep.type_,
                title: ep.name,
                series_id: ep.series_id,
                series_name: ep.series_name,
                season_number: ep.season_no,
                episode_number: ep.episode_no,
                poster_url: poster.clone(),
                container: String::new(),
                url: dl_url,
                file_path: String::new(),
                total_bytes: 0,
                status: Status::Queued,
                error: None,
                added_at: 0,
                supports_range: false,
                segments: Vec::new(),
                received_bytes: 0,
                progress: 0.0,
            });
        }
        out.queued = batch.len();
        out.ids = m.enqueue_batch(batch);
        Ok(serde_json::to_value(out).unwrap())
    });

    let m = Arc::clone(&mgr);
    lp_bus::register("download.list", move |_ctx, _seq, _a| {
        Ok(serde_json::to_value(m.list()).unwrap())
    });

    let m = Arc::clone(&mgr);
    lp_bus::register("download.pause", move |_ctx, _seq, a| {
        m.pause(&str_arg(&a, "id"));
        Ok(Value::Null)
    });

    let m = Arc::clone(&mgr);
    lp_bus::register("download.resume", move |_ctx, _seq, a| {
        m.resume(&str_arg(&a, "id"));
        Ok(Value::Null)
    });

    let m = Arc::clone(&mgr);
    lp_bus::register("download.remove", move |_ctx, _seq, a| {
        m.remove(&str_arg(&a, "id"));
        Ok(Value::Null)
    });

    let m = Arc::clone(&mgr);
    lp_bus::register("download.clearCompleted", move |_ctx, _seq, _a| {
        Ok(json!(m.clear_completed()))
    });

    let m = Arc::clone(&mgr);
    lp_bus::register("download.setThreads", move |_ctx, _seq, a| {
        if let Some(n) = opt_i64_arg(&a, "threads") {
            m.set_threads(n as i32);
        }
        Ok(serde_json::to_value(ThreadsReply {
            threads: m.threads(),
        })
        .unwrap())
    });

    lp_bus::register("download.andApplyUpdate", |_ctx, _seq, _a| {
        Err(BusError::new(
            E_UNSUPPORTED,
            "自动更新还没接上(等 core/update)",
        ))
    });
}

#[cfg(test)]
mod tests {
    use super::manager::*;

    #[test]
    fn safe_name_and_segment_recompute_work() {
        assert_eq!(safe_name("A:B/C*D?"), "A_B_C_D_");
        assert_eq!(safe_name("   "), "video");
        let mut it = Item {
            id: "1".into(),
            item_id: "i1".into(),
            media_source_id: None,
            type_: "Movie".into(),
            title: "T".into(),
            series_id: None,
            series_name: None,
            season_number: None,
            episode_number: None,
            poster_url: None,
            container: "mkv".into(),
            url: String::new(),
            file_path: String::new(),
            total_bytes: 1000,
            status: Status::Downloading,
            error: None,
            added_at: 0,
            supports_range: true,
            segments: vec![
                Segment { start: 0, end: 499, downloaded: 250 },
                Segment { start: 500, end: 999, downloaded: 250 },
            ],
            received_bytes: 0,
            progress: 0.0,
        };
        it.recompute();
        assert_eq!(it.received_bytes, 500);
        assert!((it.progress - 0.5).abs() < 1e-6);
    }
}
