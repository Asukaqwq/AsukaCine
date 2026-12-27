use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{OnceLock, RwLock};

use linplayer_core::LinPlayerCommands;
use serde_json::{Value, json};
use slint::{ModelRc, SharedString, VecModel};

use crate::{BrowseCrumbData, BrowseEntryData};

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

#[derive(Default)]
struct BrowseState {
    server_id: String,
    stack: Vec<(String, String)>, // (dir_id, label)
    search_query: String,
    entries: Vec<CachedEntry>,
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
    ctx.load_local_progress_from_disk();
    let pref_idx = load_quality_pref_from_disk(ctx);
    let srv_id = active_browse_server_id(ctx);
    let stack = vec![(String::new(), "全部文件".to_string())];
    {
        if let Ok(mut g) = state().write() {
            g.server_id = srv_id.clone();
            g.stack = stack.clone();
            g.search_query.clear();
            g.entries.clear();
            g.quality_pref_idx = pref_idx;
        }
    }
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_browse_search_query("".into());
        }
    });
    sync_crumbs_ui(ctx, &stack, "", pref_idx);
    fetch_dir(ctx, srv_id, String::new());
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
        ctx.load_local_progress_from_disk();
        let (entries, stack, sq, pref_idx) = state()
            .read()
            .map(|g| (g.entries.clone(), g.stack.clone(), g.search_query.clone(), g.quality_pref_idx))
            .unwrap_or_default();
        sync_crumbs_ui(ctx, &stack, &sq, pref_idx);
        render_entries_ui(ctx, &entries);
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
    let (srv_id, quality_id, target, siblings) = {
        let Ok(g) = state().read() else {
            return;
        };
        let Some(t) = g.entries.iter().find(|e| e.id == entry_id).cloned() else {
            return;
        };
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
            preferred_quality_id(g.quality_pref_idx),
            t,
            sibs,
        )
    };
    player_ctrl.play_source_entry(
        ctx,
        srv_id,
        target.id,
        target.name,
        target.raw,
        quality_id,
        siblings,
    );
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
