//! 夸克网盘与文件源本地播放历史记录（userdata/source_history.json，对齐 core/sourcecmd/history.go）。

use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use lp_bus::{Args, BusError, E_INTERNAL, E_INVALID};

const SOURCE_HISTORY_MAX: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceHistoryRecord {
    pub server_id: String,
    pub server_name: String,
    pub source_kind: String,
    pub file_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub dir_path: String,
    pub pos_secs: f64,
    pub dur_secs: f64,
    pub finished: bool,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<Value>,
}

static HIST_MU: OnceLock<Mutex<()>> = OnceLock::new();

fn mu() -> &'static Mutex<()> {
    HIST_MU.get_or_init(|| Mutex::new(()))
}

fn hist_file() -> Option<PathBuf> {
    let root = lp_paths::root();
    if root.as_os_str().is_empty() {
        None
    } else {
        Some(root.join("source_history.json"))
    }
}

fn load_locked() -> Vec<SourceHistoryRecord> {
    let Some(p) = hist_file() else {
        return Vec::new();
    };
    let Ok(b) = fs::read(&p) else {
        return Vec::new();
    };
    if b.is_empty() {
        return Vec::new();
    }
    serde_json::from_slice(&b).unwrap_or_default()
}

fn write_locked(list: &[SourceHistoryRecord]) -> Result<(), String> {
    let Some(p) = hist_file() else {
        return Ok(());
    };
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let b = serde_json::to_vec_pretty(list).map_err(|e| e.to_string())?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = p.with_file_name(format!(".source-history-{nanos}.tmp"));
    fs::write(&tmp, &b).map_err(|e| e.to_string())?;
    if fs::rename(&tmp, &p).is_err() {
        let _ = fs::remove_file(&p);
        fs::rename(&tmp, &p).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            e.to_string()
        })?;
    }
    Ok(())
}

fn norm_srv(s: &str) -> String {
    s.trim().trim_end_matches('/').to_string()
}

fn str_arg(a: &Args, k: &str) -> String {
    a.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn num_arg(a: &Args, k: &str) -> f64 {
    a.get(k)
        .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|n| n as f64)))
        .unwrap_or(0.0)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(crate) fn register_history_commands() {
    lp_bus::register("source.historySave", |_ctx, _seq, a| {
        let file_id = str_arg(&a, "file_id").trim().to_string();
        if file_id.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 file_id"));
        }
        let mut srv_id = norm_srv(&str_arg(&a, "server_id"));
        let mut srv_name = str_arg(&a, "server_name").trim().to_string();
        let mut kind = str_arg(&a, "source_kind").trim().to_ascii_lowercase();
        if !srv_id.is_empty() {
            let c = lp_config::current();
            if let Some(acc) = c.resolve(&srv_id) {
                srv_id = norm_srv(&acc.server);
                if srv_name.is_empty() {
                    srv_name = acc.display_name();
                }
                if kind.is_empty() {
                    kind = acc.source_kind().to_ascii_lowercase();
                }
            }
        }
        if srv_name.is_empty() {
            srv_name = if kind == "local" {
                "本机文件夹".into()
            } else {
                "夸克网盘".into()
            };
        }
        if kind.is_empty() {
            kind = "quark".into();
        }
        let mut name = str_arg(&a, "name").trim().to_string();
        let mut dir_path = str_arg(&a, "dir_path").trim().to_string();
        let mut pos = num_arg(&a, "pos_secs").max(0.0);
        let mut dur = num_arg(&a, "dur_secs").max(0.0);
        let has_finished = a.get("finished").and_then(Value::as_bool);
        let finished = match has_finished {
            Some(f) => f,
            None => dur > 60.0 && pos >= dur * 0.92,
        };
        let mut raw_val = a.get("raw").filter(|v| !v.is_null()).cloned();

        let _g = mu().lock().unwrap_or_else(|e| e.into_inner());
        let list = load_locked();
        let mut prev: Option<SourceHistoryRecord> = None;
        let mut kept = Vec::with_capacity(list.len() + 1);
        for item in list {
            if norm_srv(&item.server_id) == srv_id && item.file_id == file_id {
                prev = Some(item);
            } else {
                kept.push(item);
            }
        }
        if let Some(p) = prev {
            if name.is_empty() {
                name = p.name;
            }
            if dir_path.is_empty() {
                dir_path = p.dir_path;
            }
            if srv_name.is_empty() {
                srv_name = p.server_name;
            }
            if kind.is_empty() {
                kind = p.source_kind;
            }
            if raw_val.is_none() {
                raw_val = p.raw;
            }
            if dur <= 0.0 && p.dur_secs > 0.0 {
                dur = p.dur_secs;
            }
            if has_finished == Some(true) && pos <= 0.0 && p.pos_secs > 0.0 {
                pos = p.pos_secs;
            }
        }
        if name.is_empty() {
            name = file_id.clone();
        }
        let rec = SourceHistoryRecord {
            server_id: srv_id,
            server_name: srv_name,
            source_kind: kind,
            file_id,
            name,
            dir_path,
            pos_secs: pos,
            dur_secs: dur,
            finished,
            updated_at: now_ms(),
            raw: raw_val,
        };
        let mut out = Vec::with_capacity(kept.len() + 1);
        out.push(rec.clone());
        out.extend(kept);
        out.truncate(SOURCE_HISTORY_MAX);
        write_locked(&out)
            .map_err(|e| BusError::new(E_INTERNAL, format!("保存网盘播放记录失败: {e}")))?;
        Ok(serde_json::to_value(rec).unwrap())
    });

    lp_bus::register("source.historyList", |_ctx, _seq, a| {
        let filter_srv = norm_srv(&str_arg(&a, "server_id"));
        let include_finished = a
            .get("include_finished")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let mut limit = num_arg(&a, "limit") as usize;
        if limit == 0 || limit > SOURCE_HISTORY_MAX {
            limit = 60;
        }
        let mut list = {
            let _g = mu().lock().unwrap_or_else(|e| e.into_inner());
            load_locked()
        };
        list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        let mut out = Vec::new();
        for r in list {
            if !filter_srv.is_empty() && norm_srv(&r.server_id) != filter_srv {
                continue;
            }
            if !include_finished && r.finished {
                continue;
            }
            out.push(r);
            if out.len() >= limit {
                break;
            }
        }
        Ok(serde_json::to_value(out).unwrap())
    });

    lp_bus::register("source.historyDelete", |_ctx, _seq, a| {
        let file_id = str_arg(&a, "file_id").trim().to_string();
        if file_id.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 file_id"));
        }
        let srv_id = norm_srv(&str_arg(&a, "server_id"));
        let _g = mu().lock().unwrap_or_else(|e| e.into_inner());
        let kept: Vec<SourceHistoryRecord> = load_locked()
            .into_iter()
            .filter(|r| !(r.file_id == file_id && (srv_id.is_empty() || norm_srv(&r.server_id) == srv_id)))
            .collect();
        write_locked(&kept)
            .map_err(|e| BusError::new(E_INTERNAL, format!("删除网盘播放记录失败: {e}")))?;
        Ok(json!({ "ok": true }))
    });

    lp_bus::register("source.historyClear", |_ctx, _seq, a| {
        let srv_id = norm_srv(&str_arg(&a, "server_id"));
        let _g = mu().lock().unwrap_or_else(|e| e.into_inner());
        let kept = if srv_id.is_empty() {
            Vec::new()
        } else {
            load_locked()
                .into_iter()
                .filter(|r| norm_srv(&r.server_id) != srv_id)
                .collect()
        };
        write_locked(&kept)
            .map_err(|e| BusError::new(E_INTERNAL, format!("清空网盘播放记录失败: {e}")))?;
        Ok(json!({ "ok": true }))
    });
}
