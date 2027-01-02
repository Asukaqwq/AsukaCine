use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{OnceLock, RwLock};

use linplayer_core::LinPlayerCommands;
use serde_json::{Value, json};
use slint::{ModelRc, SharedString, VecModel};

use crate::{BrowseCrumbData, BrowseEntryData, BrowseHistoryItem};

use super::player::{PlayerController, SourceSiblingSpec};
use super::{AppCtx, str_field};

#[derive(Clone)]
struct CachedEntry {
    id: String,
    name: String,
    is_dir: bool,
    is_video: bool,
    size: i64,
    raw: Value,
}

#[derive(Clone)]
struct CachedHistoryItem {
    server_id: String,
    file_id: String,
    name: String,
    dir_path: String,
    pos_secs: f64,
    dur_secs: f64,
    finished: bool,
    raw: Value,
}

#[derive(Default)]
struct BrowseState {
    server_id: String,
    stack: Vec<(String, String)>, // (dir_id, label)
    search_query: String,
    entries: Vec<CachedEntry>,
    history: Vec<CachedHistoryItem>,
    quality_pref_idx: i32, // 0 = original, 1 = transcode
}

static STATE: OnceLock<RwLock<BrowseState>> = OnceLock::new();
static REQ_GEN: AtomicU64 = AtomicU64::new(0);

fn state() -> &'static RwLock<BrowseState> {
    STATE.get_or_init(|| RwLock::new(BrowseState::default()))
}

fn load_quality_pref_from_disk(ctx: &AppCtx) -> i32 {
    let p = ctx.data_dir.join("quark_pref.txt");
    if let Ok(s) = std::fs::read_to_string(p) {
        if s.trim().eq_ignore_ascii_case("transcode") {
            return 1;
        }
    }
    0
}

fn save_quality_pref_to_disk(ctx: &AppCtx, idx: i32) {
    let p = ctx.data_dir.join("quark_pref.txt");
    let val = if idx == 1 { "transcode" } else { "original" };
    let _ = std::fs::write(p, val);
}

fn preferred_quality_id(idx: i32) -> String {
    if idx == 1 {
        "transcode".to_string()
    } else {
        "original".to_string()
    }
}

pub fn preferred_quality_id_for_ctx(ctx: &AppCtx) -> String {
    preferred_quality_id(load_quality_pref_from_disk(ctx))
}

fn format_size(bytes: i64) -> String {
    if bytes <= 0 {
        return String::new();
    }
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn format_hms(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    let h = s / 3600;
    let m = (s % 3600) / 60;
    let sec = s % 60;
    if h > 0 {
        format!("{h}:{m:02}:{sec:02}")
    } else {
        format!("{m:02}:{sec:02}")
    }
}

fn parse_entries(v: &Value) -> Vec<CachedEntry> {
    let Some(arr) = v.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let id = str_field(item, "id");
        if id.is_empty() {
            continue;
        }
        let name = str_field(item, "name");
        let is_dir = item.get("is_dir").and_then(Value::as_bool).unwrap_or(false);
        let is_video = item.get("is_video").and_then(Value::as_bool).unwrap_or(false);
        let size = item.get("size").and_then(Value::as_i64).unwrap_or(0);
        let raw = item.get("raw").cloned().unwrap_or(Value::Null);
        out.push(CachedEntry {
            id,
            name,
            is_dir,
            is_video,
            size,
            raw,
        });
    }
    out
}

fn sync_crumbs_ui(ctx: &AppCtx, stack: &[(String, String)], active_search: &str, quality_idx: i32) {
    let crumbs: Vec<BrowseCrumbData> = stack
        .iter()
        .map(|(id, lbl)| BrowseCrumbData {
            dir_id: SharedString::from(id.as_str()),
            label: SharedString::from(lbl.as_str()),
        })
        .collect();
    let active_q = active_search.to_string();
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_browse_crumbs(ModelRc::from(Rc::new(VecModel::from(crumbs))));
            ui.set_browse_active_search(SharedString::from(active_q));
            ui.set_browse_quality_pref(quality_idx);
        }
    });
}

fn render_entries_ui(ctx: &AppCtx, entries: &[CachedEntry]) {
    let rows: Vec<BrowseEntryData> = entries
        .iter()
        .map(|e| {
            let prog = if e.is_video {
                ctx.get_local_progress(&format!("quark:{}", e.id))
            } else {
                0.0
            };
            let (has_progress, progress_text) = if prog > 10.0 {
                (true, format!("上次看到 {}", format_hms(prog)))
            } else {
                (false, String::new())
            };
            let subtitle_text = if e.is_dir {
                "文件夹".to_string()
            } else if e.is_video {
                "视频文件".to_string()
            } else {
                "其他文件".to_string()
            };
            BrowseEntryData {
                id: SharedString::from(e.id.as_str()),
                name: SharedString::from(e.name.as_str()),
                is_dir: e.is_dir,
                is_video: e.is_video,
                size_text: SharedString::from(format_size(e.size)),
                subtitle_text: SharedString::from(subtitle_text),
                progress_text: SharedString::from(progress_text),
                has_progress,
            }
        })
        .collect();
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_browse_entries(ModelRc::from(Rc::new(VecModel::from(rows))));
        }
    });
}

fn active_browse_server_id(ctx: &AppCtx) -> String {
    ctx.current_session()
        .filter(|s| s.is_file_browse())
        .map(|s| s.canonical_server().to_string())
        .unwrap_or_default()
}

pub fn load_root(ctx: &AppCtx) {
    let srv_id = active_browse_server_id(ctx);
    let stack = vec![(String::new(), "全部文件".to_string())];
    let initial_pref = state().read().map(|g| g.quality_pref_idx).unwrap_or(0);
    {
        if let Ok(mut g) = state().write() {
            g.server_id = srv_id.clone();
            g.stack = stack.clone();
            g.search_query.clear();
            g.entries.clear();
        }
    }
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_browse_search_query("".into());
        }
    });
    sync_crumbs_ui(ctx, &stack, "", initial_pref);
    let ctx_bg = ctx.clone();
    let stack_bg = stack;
    let srv_bg = srv_id.clone();
    std::thread::spawn(move || {
        ctx_bg.load_local_progress_from_disk();
        let pref_idx = load_quality_pref_from_disk(&ctx_bg);
        if let Ok(mut g) = state().write() {
            g.quality_pref_idx = pref_idx;
        }
        if pref_idx != initial_pref {
            sync_crumbs_ui(&ctx_bg, &stack_bg, "", pref_idx);
        }
        refresh_history(&ctx_bg, srv_bg.clone());
        fetch_dir(&ctx_bg, srv_bg, String::new());
    });
}

pub fn ensure_loaded(ctx: &AppCtx) {
    let srv_id = active_browse_server_id(ctx);
    let need_load = state()
        .read()
        .map(|g| g.server_id != srv_id || g.stack.is_empty())
        .unwrap_or(true);
    if need_load {
        load_root(ctx);
    } else {
        let (entries, stack, sq, pref_idx) = state()
            .read()
            .map(|g| (g.entries.clone(), g.stack.clone(), g.search_query.clone(), g.quality_pref_idx))
            .unwrap_or_default();
        sync_crumbs_ui(ctx, &stack, &sq, pref_idx);
        render_entries_ui(ctx, &entries);
        let ctx_bg = ctx.clone();
        let srv_bg = srv_id;
        std::thread::spawn(move || {
            ctx_bg.load_local_progress_from_disk();
            if let Ok(g) = state().read() {
                if g.server_id == srv_bg && !g.entries.is_empty() {
                    let latest = g.entries.clone();
                    drop(g);
                    render_entries_ui(&ctx_bg, &latest);
                }
            }
            refresh_history(&ctx_bg, srv_bg);
        });
    }
}

pub fn open_dir(ctx: &AppCtx, dir_id: String, label: String) {
    let (srv_id, stack, pref_idx) = {
        let Ok(mut g) = state().write() else {
            return;
        };
        if g.server_id.is_empty() {
            g.server_id = active_browse_server_id(ctx);
        }
        if g.stack.is_empty() {
            g.stack.push((String::new(), "全部文件".to_string()));
        }
        g.search_query.clear();
        g.stack.push((dir_id.clone(), label));
        (g.server_id.clone(), g.stack.clone(), g.quality_pref_idx)
    };
    sync_crumbs_ui(ctx, &stack, "", pref_idx);
    fetch_dir(ctx, srv_id, dir_id);
}

pub fn jump_crumb(ctx: &AppCtx, idx: i32) {
    if idx < 0 {
        return;
    }
    let (srv_id, dir_id, stack, pref_idx) = {
        let Ok(mut g) = state().write() else {
            return;
        };
        let keep = (idx as usize + 1).min(g.stack.len());
        if keep == 0 {
            return;
        }
        g.stack.truncate(keep);
        g.search_query.clear();
        let did = g.stack.last().map(|x| x.0.clone()).unwrap_or_default();
        (g.server_id.clone(), did, g.stack.clone(), g.quality_pref_idx)
    };
    sync_crumbs_ui(ctx, &stack, "", pref_idx);
    fetch_dir(ctx, srv_id, dir_id);
}

pub fn go_up(ctx: &AppCtx) -> bool {
    let (srv_id, dir_id, stack, pref_idx, handled) = {
        let Ok(mut g) = state().write() else {
            return false;
        };
        if !g.search_query.is_empty() {
            g.search_query.clear();
            let did = g.stack.last().map(|x| x.0.clone()).unwrap_or_default();
            (g.server_id.clone(), did, g.stack.clone(), g.quality_pref_idx, true)
        } else if g.stack.len() > 1 {
            g.stack.pop();
            let did = g.stack.last().map(|x| x.0.clone()).unwrap_or_default();
            (g.server_id.clone(), did, g.stack.clone(), g.quality_pref_idx, true)
        } else {
            (String::new(), String::new(), Vec::new(), 0, false)
        }
    };
    if !handled {
        return false;
    }
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_browse_search_query("".into());
        }
    });
    sync_crumbs_ui(ctx, &stack, "", pref_idx);
    fetch_dir(ctx, srv_id, dir_id);
    true
}

pub fn search(ctx: &AppCtx, query: String) {
    let q = query.trim().to_string();
    if q.is_empty() {
        clear_search(ctx);
        return;
    }
    let (srv_id, stack, pref_idx) = {
        let Ok(mut g) = state().write() else {
            return;
        };
        if g.server_id.is_empty() {
            g.server_id = active_browse_server_id(ctx);
        }
        g.search_query = q.clone();
        (g.server_id.clone(), g.stack.clone(), g.quality_pref_idx)
    };
    sync_crumbs_ui(ctx, &stack, &q, pref_idx);

    let req_gen = REQ_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_browse_loading(true);
            ui.set_browse_error("".into());
            ui.set_browse_auth_error(false);
        }
    });

    let ctx_bg = ctx.clone();
    std::thread::spawn(move || {
        ctx_bg.load_local_progress_from_disk();
        let res = ctx_bg.core.source_search(json!({
            "server_id": srv_id,
            "query": q,
        }));
        if REQ_GEN.load(Ordering::SeqCst) != req_gen {
            return;
        }
        match res {
            Ok(v) => {
                let list = parse_entries(&v);
                if let Ok(mut g) = state().write() {
                    g.entries = list.clone();
                }
                render_entries_ui(&ctx_bg, &list);
                let ui_w = ctx_bg.ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_w.upgrade() {
                        ui.set_browse_loading(false);
                        ui.set_browse_error("".into());
                        ui.set_browse_auth_error(false);
                    }
                });
            }
            Err(e) => {
                let is_auth = e.code == "E_AUTH";
                let msg = e.advice();
                let ui_w = ctx_bg.ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_w.upgrade() {
                        ui.set_browse_loading(false);
                        ui.set_browse_error(msg.into());
                        ui.set_browse_auth_error(is_auth);
                    }
                });
            }
        }
    });
}

pub fn clear_search(ctx: &AppCtx) {
    let (srv_id, dir_id, stack, pref_idx) = {
        let Ok(mut g) = state().write() else {
            return;
        };
        g.search_query.clear();
        let did = g.stack.last().map(|x| x.0.clone()).unwrap_or_default();
        (g.server_id.clone(), did, g.stack.clone(), g.quality_pref_idx)
    };
    sync_crumbs_ui(ctx, &stack, "", pref_idx);
    fetch_dir(ctx, srv_id, dir_id);
}

pub fn refresh(ctx: &AppCtx) {
    let (srv_id, dir_id, sq) = {
        let Ok(g) = state().read() else {
            return;
        };
        let did = g.stack.last().map(|x| x.0.clone()).unwrap_or_default();
        (g.server_id.clone(), did, g.search_query.clone())
    };
    if !sq.is_empty() {
        search(ctx, sq);
    } else if srv_id.is_empty() {
        load_root(ctx);
    } else {
        refresh_history(ctx, srv_id.clone());
        fetch_dir(ctx, srv_id, dir_id);
    }
}

pub fn set_quality_pref(ctx: &AppCtx, idx: i32) {
    let clamped = if idx == 1 { 1 } else { 0 };
    if let Ok(mut g) = state().write() {
        g.quality_pref_idx = clamped;
    }
    save_quality_pref_to_disk(ctx, clamped);
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_browse_quality_pref(clamped);
        }
    });
    ctx.toast(
        if clamped == 1 {
            "夸克默认播放模式：云端转码优先（起播快）"
        } else {
            "夸克默认播放模式：原画直链 + 多线程预取"
        },
        false,
    );
}

pub fn play_entry(ctx: &AppCtx, player_ctrl: &std::sync::Arc<PlayerController>, entry_id: String) {
    let (srv_id, dir_path, quality_id, target, siblings) = {
        let Ok(g) = state().read() else {
            return;
        };
        let Some(t) = g.entries.iter().find(|e| e.id == entry_id).cloned() else {
            return;
        };
        let dir_path = g
            .stack
            .iter()
            .map(|x| x.1.as_str())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" / ");
        let sibs: Vec<SourceSiblingSpec> = g
            .entries
            .iter()
            .filter(|e| !e.is_dir && e.is_video)
            .map(|e| SourceSiblingSpec {
                id: e.id.clone(),
                name: e.name.clone(),
                size_text: format_size(e.size),
                raw: e.raw.clone(),
            })
            .collect();
        (
            g.server_id.clone(),
            dir_path,
            preferred_quality_id(g.quality_pref_idx),
            t,
            sibs,
        )
    };
    player_ctrl.play_source_entry_with_dir(
        ctx,
        srv_id,
        target.id,
        target.name,
        target.raw,
        dir_path,
        quality_id,
        siblings,
    );
}

pub fn refresh_history(ctx: &AppCtx, srv_id: String) {
    let ctx_bg = ctx.clone();
    std::thread::spawn(move || {
        let mut args = serde_json::Map::new();
        if !srv_id.is_empty() {
            args.insert("server_id".into(), json!(srv_id));
        }
        args.insert("limit".into(), json!(20));
        let Ok(v) = ctx_bg.core.call("source.historyList", Value::Object(args)) else {
            return;
        };
        let mut items = Vec::new();
        if let Some(arr) = v.as_array() {
            for it in arr {
                let fid = str_field(it, "file_id");
                if fid.is_empty() {
                    continue;
                }
                items.push(CachedHistoryItem {
                    server_id: str_field(it, "server_id"),
                    file_id: fid.clone(),
                    name: {
                        let n = str_field(it, "name");
                        if n.is_empty() { fid } else { n }
                    },
                    dir_path: str_field(it, "dir_path"),
                    pos_secs: it.get("pos_secs").and_then(Value::as_f64).unwrap_or(0.0),
                    dur_secs: it.get("dur_secs").and_then(Value::as_f64).unwrap_or(0.0),
                    finished: it.get("finished").and_then(Value::as_bool).unwrap_or(false),
                    raw: it.get("raw").cloned().unwrap_or(Value::Null),
                });
            }
        }
        if let Ok(mut g) = state().write() {
            g.history = items.clone();
        }
        let ui_weak = ctx_bg.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let rows: Vec<BrowseHistoryItem> = items
                    .into_iter()
                    .map(|h| {
                        let progress = if h.finished {
                            1.0f32
                        } else if h.dur_secs > 0.0 && h.pos_secs > 0.0 {
                            (h.pos_secs / h.dur_secs).clamp(0.0, 1.0) as f32
                        } else {
                            0.0
                        };
                        let progress_text = if h.finished {
                            "已看完".to_string()
                        } else if h.pos_secs > 5.0 && h.dur_secs > 0.0 {
                            format!("{} / {}", format_hms(h.pos_secs), format_hms(h.dur_secs))
                        } else if h.pos_secs > 5.0 {
                            format!("上次看到 {}", format_hms(h.pos_secs))
                        } else {
                            "刚刚播放".to_string()
                        };
                        BrowseHistoryItem {
                            server_id: SharedString::from(h.server_id),
                            file_id: SharedString::from(h.file_id),
                            name: SharedString::from(h.name),
                            dir_path: SharedString::from(h.dir_path),
                            progress_text: SharedString::from(progress_text),
                            progress,
                            finished: h.finished,
                        }
                    })
                    .collect();
                ui.set_browse_history(ModelRc::from(Rc::new(VecModel::from(rows))));
            }
        });
    });
}

pub fn play_history(ctx: &AppCtx, player_ctrl: &std::sync::Arc<PlayerController>, file_id: String) {
    let (item, quality_id) = {
        let Ok(g) = state().read() else {
            return;
        };
        let Some(h) = g.history.iter().find(|x| x.file_id == file_id).cloned() else {
            return;
        };
        (h, preferred_quality_id(g.quality_pref_idx))
    };
    let resume_pos = if item.finished { 0.0 } else { item.pos_secs };
    ctx.save_local_progress(&format!("quark:{}", item.file_id), resume_pos);
    let sib = SourceSiblingSpec {
        id: item.file_id.clone(),
        name: item.name.clone(),
        size_text: String::new(),
        raw: item.raw.clone(),
    };
    player_ctrl.play_source_entry_with_dir(
        ctx,
        item.server_id,
        item.file_id,
        item.name,
        item.raw,
        item.dir_path,
        quality_id,
        vec![sib],
    );
}

pub fn delete_history(ctx: &AppCtx, file_id: String) {
    let srv_id = active_browse_server_id(ctx);
    let ctx_bg = ctx.clone();
    std::thread::spawn(move || {
        let _ = ctx_bg.core.call(
            "source.historyDelete",
            json!({ "server_id": srv_id, "file_id": file_id }),
        );
        ctx_bg.save_local_progress(&format!("quark:{file_id}"), 0.0);
        refresh_history(&ctx_bg, srv_id);
    });
}

pub fn clear_history(ctx: &AppCtx) {
    let srv_id = active_browse_server_id(ctx);
    let ctx_bg = ctx.clone();
    std::thread::spawn(move || {
        let _ = ctx_bg
            .core
            .call("source.historyClear", json!({ "server_id": srv_id }));
        refresh_history(&ctx_bg, srv_id);
        ctx_bg.toast("已清空夸克网盘最近观看记录", false);
    });
}

/// 独立播放窗退出后立即同步刷新当前网盘目录的续播徽章与顶部最近观看条。
pub fn refresh_after_playback(ctx: &AppCtx) {
    let (srv_id, entries) = {
        let Ok(g) = state().read() else {
            return;
        };
        (g.server_id.clone(), g.entries.clone())
    };
    if srv_id.is_empty() {
        return;
    }
    if !entries.is_empty() {
        render_entries_ui(ctx, &entries);
    }
    refresh_history(ctx, srv_id);
}

fn fetch_dir(ctx: &AppCtx, srv_id: String, dir_id: String) {
    let req_gen = REQ_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_browse_loading(true);
            ui.set_browse_error("".into());
            ui.set_browse_auth_error(false);
        }
    });

    let ctx_bg = ctx.clone();
    std::thread::spawn(move || {
        ctx_bg.load_local_progress_from_disk();
        let res = ctx_bg.core.source_list_dir(json!({
            "server_id": srv_id,
            "dir_id": dir_id,
        }));
        if REQ_GEN.load(Ordering::SeqCst) != req_gen {
            return;
        }
        match res {
            Ok(v) => {
                let list = parse_entries(&v);
                if let Ok(mut g) = state().write() {
                    g.entries = list.clone();
                }
                render_entries_ui(&ctx_bg, &list);
                let ui_w = ctx_bg.ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_w.upgrade() {
                        ui.set_browse_loading(false);
                        ui.set_browse_error("".into());
                        ui.set_browse_auth_error(false);
                    }
                });
            }
            Err(e) => {
                let is_auth = e.code == "E_AUTH";
                let msg = e.advice();
                let ui_w = ctx_bg.ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_w.upgrade() {
                        ui.set_browse_loading(false);
                        ui.set_browse_error(msg.into());
                        ui.set_browse_auth_error(is_auth);
                    }
                });
            }
        }
    });
}
