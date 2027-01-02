use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use linplayer_core::LinPlayerCommands;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde_json::{Value, json};
use slint::{
    Color, ComponentHandle, Image, Model, ModelRc, PhysicalPosition, PhysicalSize, SharedString,
    VecModel,
};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetCursorPos, GetWindowRect, IsIconic, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos, ShowWindow,
};

use crate::core::images;
use crate::player::{DanmakuLayout, VideoSurfaceHost};
use crate::{
    ChapterMarkData, DanmakuEpisodeHit, DanmakuLineData, DanmakuSearchHit, EpisodeItemData,
    InterpLevelData, MediaInfoKv, PlayerHostWindow, PlayerOverlayWindow, ServerLineItem,
    StreamChoiceData, TrackItemData, win_chrome,
};

use super::{AppCtx, str_field};

struct PlaybackClock {
    base_pos: f64,
    duration: f64,
    paused: bool,
    muted: bool,
    volume_set_at: Option<Instant>,
    speed: f64,
    pre_boost_speed: Option<f64>,
    audio_delay: f64,
    audio_loudness_norm: bool,
    audio_voice_boost: bool,
    sub_delay: f64,
    updated_at: Instant,
    viewport_w: f64,
    viewport_h: f64,
    scale_factor: f64,
    parent_hwnd: isize,
    in_top_zone: bool,
    in_bottom_zone: bool,
    cursor_in_client: bool,
    cursor_foreground: bool,
    last_cursor_pos: Option<(i32, i32)>,
    last_cursor_move: Instant,
    last_top_hover: Option<Instant>,
    last_bottom_hover: Option<Instant>,
    bottom_peek_until: Option<Instant>,
    seek_dragging: bool,
    last_seek_sent: Option<Instant>,
    drawer_open: bool,
    intro_range: Option<(f64, f64)>,
    outro_range: Option<(f64, f64)>,
    skip_auto: bool,
    skip_source: String,
    skip_has_manual: bool,
    intro_auto_skipped: bool,
    outro_auto_skipped: bool,
    chapters_loaded_dur: f64,
    skip_editing_open: bool,
    resume_prompt_until: Option<Instant>,
    seek_hud_until: Option<Instant>,
    volume_osd_until: Option<Instant>,
    eof_handled: bool,
    sleep_timer_mode: String,
    sleep_timer_deadline: Option<Instant>,
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct SourceSiblingSpec {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub size_text: String,
    #[serde(default)]
    pub raw: Value,
}

#[derive(Clone, Default)]
struct ActivePlayItem {
    item_id: String,
    server: String,
    series_id: String,
    season_id: String,
    local_path: String,
    sibling_ids: Vec<String>,
    source_server_id: String,
    source_entry_id: String,
    source_entry_name: String,
    source_entry_raw: Value,
    source_dir_path: String,
    source_quality_id: String,
    source_siblings: Vec<SourceSiblingSpec>,
}

impl ActivePlayItem {
    fn season_scope(&self) -> Option<String> {
        if self.server.is_empty() {
            return None;
        }
        if !self.season_id.is_empty() {
            Some(format!("{}|season:{}", self.server, self.season_id))
        } else if !self.series_id.is_empty() {
            Some(format!("{}|series:{}", self.server, self.series_id))
        } else {
            None
        }
    }
}

#[derive(Clone, Debug)]
struct TrackRecord {
    id: String,
    kind: String,
    title: String,
    lang: String,
}

#[derive(Clone, Debug)]
struct TrackSig {
    lang: String,
    title: String,
    disabled: bool,
}

#[derive(Clone, Default, Debug)]
struct SeasonTrackPref {
    audio: Option<TrackSig>,
    sub: Option<TrackSig>,
    secondary_sub: Option<TrackSig>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayTarget {
    Default,
    Internal,
    External,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct PlayerLaunchPrefs {
    pub volume: f32,
    pub danmaku_enabled: bool,
    pub danmaku_opacity: f32,
    pub danmaku_area: f32,
    pub danmaku_scale: f32,
    pub danmaku_speed: f32,
    pub danmaku_top_lines: i32,
    pub danmaku_bottom_lines: i32,
    pub danmaku_merge: bool,
    pub danmaku_bold: bool,
    pub danmaku_heatmap: bool,
    pub skip_auto: bool,
    pub sub_scale: f32,
    pub sub_position: i32,
    pub default_speed: f64,
    #[serde(default)]
    pub initial_title: String,
    #[serde(default)]
    pub initial_subtitle: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct PlaybackExitSyncItem {
    pub item_id: String,
    pub season_id: String,
    pub series_id: String,
    pub pos_secs: f64,
    pub dur_secs: f64,
    pub played: bool,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct PlaybackExitSync {
    pub updates: Vec<PlaybackExitSyncItem>,
    #[serde(default)]
    pub error_toast: Option<String>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct PlayerLaunchSpec {
    pub mode: String, // "item" | "downloaded" | "local_file" | "source_entry"
    pub item_id: String,
    pub resume_override: f64,
    pub download_id: String,
    pub local_path: String,
    pub session: Option<crate::core::Session>,
    pub selected_media_source_id: String,
    pub selected_tracks_for_item: String,
    pub selected_audio_index: Option<String>,
    pub selected_sub_index: Option<String>,
    pub detail_season_episodes: Vec<super::detail::DetailEpisodeMeta>,
    #[serde(default)]
    pub init_prefs: Option<PlayerLaunchPrefs>,
    #[serde(default)]
    pub result_path: String,
    #[serde(default)]
    pub source_server_id: String,
    #[serde(default)]
    pub source_entry_id: String,
    #[serde(default)]
    pub source_entry_name: String,
    #[serde(default)]
    pub source_entry_raw: Value,
    #[serde(default)]
    pub source_dir_path: String,
    #[serde(default)]
    pub source_quality_id: String,
    #[serde(default)]
    pub source_siblings: Vec<SourceSiblingSpec>,
}

impl PlayerLaunchSpec {
    fn from_ctx(ctx: &AppCtx, mode: &str) -> Self {
        let init_prefs = ctx.ui.upgrade().map(|ui| {
            let vol = ctx
                .overlay_ui
                .upgrade()
                .map(|ov| ov.get_volume().clamp(0.0, 130.0))
                .unwrap_or(100.0);
            let initial_title = if ui.get_current_route().as_str() == "detail" {
                ui.get_detail_title().to_string()
            } else {
                String::new()
            };
            PlayerLaunchPrefs {
                volume: vol,
                danmaku_enabled: ui.get_pref_danmaku_enabled(),
                danmaku_opacity: (ui.get_pref_danmaku_opacity() / 100.0).clamp(0.1, 1.0),
                danmaku_area: ui.get_pref_danmaku_area().clamp(0.1, 1.0),
                danmaku_scale: ui.get_pref_danmaku_scale().clamp(0.2, 4.0),
                danmaku_speed: ui.get_pref_danmaku_speed().clamp(0.2, 4.0),
                danmaku_top_lines: ui.get_pref_danmaku_top_lines().clamp(0, 999),
                danmaku_bottom_lines: ui.get_pref_danmaku_bottom_lines().clamp(0, 999),
                danmaku_merge: ui.get_pref_danmaku_merge(),
                danmaku_bold: ui.get_pref_danmaku_bold(),
                danmaku_heatmap: ui.get_pref_danmaku_heatmap(),
                skip_auto: ui.get_pref_skip_auto(),
                sub_scale: ui.get_pref_sub_scale().clamp(0.5, 2.0),
                sub_position: (ui.get_pref_sub_position().round() as i32).clamp(0, 150),
                default_speed: ui
                    .get_pref_default_speed()
                    .as_str()
                    .trim()
                    .trim_end_matches('x')
                    .parse::<f64>()
                    .unwrap_or(1.0)
                    .clamp(0.25, 4.0),
                initial_title,
                initial_subtitle: String::new(),
            }
        });
        Self {
            mode: mode.to_string(),
            item_id: String::new(),
            resume_override: 0.0,
            download_id: String::new(),
            local_path: String::new(),
            session: ctx.current_session(),
            selected_media_source_id: ctx
                .selected_media_source_id
                .read()
                .map(|s| s.clone())
                .unwrap_or_default(),
            selected_tracks_for_item: ctx
                .selected_tracks_for_item
                .read()
                .map(|s| s.clone())
                .unwrap_or_default(),
            selected_audio_index: ctx
                .selected_audio_index
                .read()
                .ok()
                .and_then(|g| g.clone()),
            selected_sub_index: ctx
                .selected_sub_index
                .read()
                .ok()
                .and_then(|g| g.clone()),
            detail_season_episodes: ctx
                .detail_season_episodes
                .read()
                .map(|v| v.clone())
                .unwrap_or_default(),
            init_prefs,
            result_path: String::new(),
            source_server_id: String::new(),
            source_entry_id: String::new(),
            source_entry_name: String::new(),
            source_entry_raw: Value::Null,
            source_dir_path: String::new(),
            source_quality_id: String::new(),
            source_siblings: Vec::new(),
        }
    }
}

static ACTIVE_PLAYER_WINDOWS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static STANDALONE_PLAYER_PIDS: std::sync::OnceLock<Mutex<Vec<u32>>> = std::sync::OnceLock::new();

/// 终止全部仍在运行的独立播放子进程（供托盘退出或起播新视频替旧窗调用，杜绝孤儿进程与双窗同时出声）。
pub fn terminate_standalone_players() {
    let pids: Vec<u32> = STANDALONE_PLAYER_PIDS
        .get()
        .and_then(|m| m.lock().ok())
        .map(|mut g| std::mem::take(&mut *g))
        .unwrap_or_default();
    for pid in pids {
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            let _ = std::process::Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/F"])
                .creation_flags(0x0800_0000)
                .status();
        }
    }
}

fn spawn_player_window(ctx: &AppCtx, spec: &PlayerLaunchSpec) -> anyhow::Result<()> {
    static LAUNCH_LOCK: std::sync::OnceLock<Mutex<()>> = std::sync::OnceLock::new();
    static LAUNCH_GEN: AtomicU64 = AtomicU64::new(0);
    let my_gen = LAUNCH_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let exe = std::env::current_exe()?;
    let c = ctx.clone();
    let spec_owned = spec.clone();
    // 把旧进程清理（taskkill）、启动参数落盘与子进程派生全部移出 UI 主线程，杜绝点击播放瞬时掉帧；
    // 通过 LAUNCH_LOCK + LAUNCH_GEN 串行化并跳过被覆盖的连点，杜绝双击同时拉起两个独立播放窗。
    std::thread::spawn(move || {
        let _launch_guard = LAUNCH_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if LAUNCH_GEN.load(Ordering::Acquire) != my_gen {
            return;
        }
        let launch = (|| -> anyhow::Result<(std::process::Child, u32, std::path::PathBuf)> {
            terminate_standalone_players();
            let cache_dir = c.data_dir.join("cache");
            std::fs::create_dir_all(&cache_dir)?;
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let spec_path = cache_dir.join(format!("launch_{}_{}.json", std::process::id(), nanos));
            let result_path = cache_dir.join(format!("result_{}_{}.json", std::process::id(), nanos));
            let mut spec_to_write = spec_owned;
            spec_to_write.result_path = result_path.to_string_lossy().to_string();
            let raw = serde_json::to_vec(&spec_to_write)?;
            std::fs::write(&spec_path, raw)?;
            let mut cmd = std::process::Command::new(exe);
            cmd.arg("--player-window").arg(&spec_path);
            let rt_dir = c.data_dir.join("components").join("interp").join("runtime-1");
            let vsscript = rt_dir.join("VSScript.dll");
            if vsscript.is_file() {
                cmd.env("VSSCRIPT_PATH", &vsscript)
                    .env("PYTHONHOME", &rt_dir)
                    .env_remove("PYTHONPATH");
            }
            let child = cmd.spawn()?;
            let child_pid = child.id();
            Ok((child, child_pid, result_path))
        })();

        let (mut child, child_pid, result_path) = match launch {
            Ok(v) => v,
            Err(e) => {
                c.toast(format!("打开独立播放窗口失败: {e}"), true);
                return;
            }
        };

        if let Ok(mut g) = STANDALONE_PLAYER_PIDS
            .get_or_init(|| Mutex::new(Vec::new()))
            .lock()
        {
            g.push(child_pid);
        }
        drop(_launch_guard);
        ACTIVE_PLAYER_WINDOWS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        c.main_visible.store(false, std::sync::atomic::Ordering::Relaxed);
        win_chrome::set_high_res_timer(false);
        crate::core::images::set_active_route("");
        crate::core::images::trim_memory_cache(24 * 1024 * 1024);
        let _ = c.core.call("system.trimMemory", json!({}));
        let ui_hide = c.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_hide.upgrade() {
                crate::pages::release_inactive_page_posters(&ui, "");
                let _ = ui.hide();
            }
        });

        let ui_weak = c.ui.clone();
        let exit_ok = child.wait().map(|s| s.success()).unwrap_or(false);
        if let Some(m) = STANDALONE_PLAYER_PIDS.get() {
            if let Ok(mut g) = m.lock() {
                g.retain(|&p| p != child_pid);
            }
        }
        let remaining = ACTIVE_PLAYER_WINDOWS
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst)
            .saturating_sub(1);
        // 读取独立播放子进程回传的切集/终态进度（供主进程 0ms 原地刷新本地缓存与详情页）
        let exit_sync: Option<PlaybackExitSync> = std::fs::read(&result_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<PlaybackExitSync>(&bytes).ok());
        let _ = std::fs::remove_file(&result_path);

        c.load_local_progress_from_disk();
        // 从 core 同步独立播放窗期间改动的音量/弹幕/字幕/跳过偏好回主进程，避免下次起播被旧快照覆盖
        let synced_prefs = c.core.prefs_get_prefs(json!({})).ok();
        let synced_pb = c.core.player_get_playback_prefs(json!({})).ok();
        let synced_dm = c.core.player_get_danmaku_style(json!({})).ok();
        let synced_sub = c.core.player_get_sub_style(json!({})).ok();

        // 0ms 原地 patch 本地 MetaCache 并准备好 UI 补丁（先于 ui.show() 同步上屏，杜绝先闪旧画面）
        let (ui_patch, focus_ep_hint) = exit_sync
            .as_ref()
            .filter(|s| !s.updates.is_empty())
            .map(|s| crate::pages::detail::prepare_playback_sync(&c, s))
            .unwrap_or((None, None));
        let exit_error_toast = exit_sync.as_ref().and_then(|s| s.error_toast.clone());
        crate::pages::home::refresh_resume_only(&c);
        crate::pages::browse::refresh_after_playback(&c);
        let c2 = c.clone();
        let ov_weak = c.overlay_ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ref p) = synced_prefs {
                if let Some(v) = p.get("player_volume").and_then(Value::as_f64) {
                    if let Some(ov) = ov_weak.upgrade() {
                        ov.set_volume((v as f32).clamp(0.0, 130.0));
                    }
                }
            }
            if let Some(ui) = ui_weak.upgrade() {
                if ui.get_current_route().as_str() == "aggregate" {
                    crate::pages::favorites::load_aggregate(&c2);
                }
                if let Some(ref p) = synced_prefs {
                    if let Some(dm_on) = p.get("danmaku_enabled").and_then(Value::as_bool) {
                        ui.set_pref_danmaku_enabled(dm_on);
                    }
                }
                if let Some(ref pb) = synced_pb {
                    if let Some(sa) = pb.get("skip_auto").and_then(Value::as_bool) {
                        ui.set_pref_skip_auto(sa);
                    }
                }
                if let Some(ref dm) = synced_dm {
                    if let Some(v) = dm.get("opacity").and_then(Value::as_f64) {
                        ui.set_pref_danmaku_opacity((v * 100.0).round().clamp(10.0, 100.0) as f32);
                    }
                    if let Some(v) = dm.get("area").and_then(Value::as_f64) {
                        ui.set_pref_danmaku_area(v.clamp(0.1, 1.0) as f32);
                    }
                    if let Some(v) = dm.get("scale").and_then(Value::as_f64) {
                        ui.set_pref_danmaku_scale(v.clamp(0.2, 4.0) as f32);
                    }
                    if let Some(v) = dm.get("speed").and_then(Value::as_f64) {
                        ui.set_pref_danmaku_speed(v.clamp(0.2, 4.0) as f32);
                    }
                    if let Some(v) = dm.get("top_lines").and_then(Value::as_i64) {
                        ui.set_pref_danmaku_top_lines(v.clamp(0, 999) as i32);
                    }
                    if let Some(v) = dm.get("bottom_lines").and_then(Value::as_i64) {
                        ui.set_pref_danmaku_bottom_lines(v.clamp(0, 999) as i32);
                    }
                    if let Some(v) = dm.get("merge").and_then(Value::as_bool) {
                        ui.set_pref_danmaku_merge(v);
                    }
                    if let Some(v) = dm.get("bold").and_then(Value::as_bool) {
                        ui.set_pref_danmaku_bold(v);
                    }
                    if let Some(v) = dm.get("heatmap").and_then(Value::as_bool) {
                        ui.set_pref_danmaku_heatmap(v);
                    }
                }
                if let Some(ref sub) = synced_sub {
                    if let Some(v) = sub.get("scale").and_then(Value::as_f64) {
                        ui.set_pref_sub_scale(v.clamp(0.5, 2.0) as f32);
                    }
                    if let Some(v) = sub.get("position").and_then(Value::as_f64) {
                        ui.set_pref_sub_position(v.clamp(0.0, 150.0) as f32);
                    }
                }
                if let Some(patch) = ui_patch {
                    crate::pages::detail::apply_playback_ui_patch(&ui, &c2, patch);
                }
                if remaining == 0 {
                    c2.main_visible.store(true, std::sync::atomic::Ordering::Relaxed);
                    win_chrome::set_high_res_timer(true);
                    let active_route = ui.get_current_route().to_string();
                    crate::core::images::set_active_route(&active_route);
                    crate::pages::restore_route_posters(&c2, &ui, &active_route);
                    let _ = ui.show();
                    win_chrome::restore_and_focus(ui.window());
                    if let Some(ref err_msg) = exit_error_toast {
                        c2.toast(err_msg.clone(), true);
                    } else if !exit_ok {
                        c2.toast("播放窗口异常退出，已自动恢复主界面", true);
                    }
                }
                if ui.get_current_route().as_str() == "detail" {
                    crate::pages::detail::reconcile_current_after_playback(&c2, focus_ep_hint);
                }
            }
        });
    });
    Ok(())
}

const DRAWER_EP_PAGE_SIZE: usize = 30;

#[derive(Clone)]
struct DrawerEpisodeEntry {
    id: String,
    index_label: String,
    name: String,
    duration: String,
    played: bool,
    current: bool,
    thumb_url: Option<String>,
}

pub struct PlayerController {
    host: Arc<Mutex<VideoSurfaceHost>>,
    host_ui: Option<slint::Weak<PlayerHostWindow>>,
    overlay: slint::Weak<PlayerOverlayWindow>,
    danmaku: Arc<RwLock<DanmakuLayout>>,
    playing: Arc<AtomicBool>,
    /// 帧循环代际号：快速停播再起播时旧线程唤醒即自退，杜绝双帧循环并发竞态
    tick_gen: Arc<AtomicU64>,
    danmaku_on: Arc<AtomicBool>,
    dm_style_seq: Arc<AtomicU64>,
    dm_style_pending: Arc<Mutex<serde_json::Map<String, Value>>>,
    clock: Arc<Mutex<PlaybackClock>>,
    active_item: Arc<RwLock<ActivePlayItem>>,
    last_tracks: Arc<RwLock<Vec<TrackRecord>>>,
    season_tracks: Arc<RwLock<HashMap<String, SeasonTrackPref>>>,
    overlay_drop_installed: Mutex<bool>,
    /// 独立播放窗启动时从主进程透传的偏好快照（运行时同步更新，切集/切源不再回弹旧值）
    launch_prefs: Mutex<Option<PlayerLaunchPrefs>>,
    /// 退出软件前先在 UI 线程瞬时隐藏所有窗口并暂存待上报位置与落盘数据，由事件循环结束后的 stop_for_exit 同步落盘
    pending_exit_stop_pos: Mutex<Option<f64>>,
    pending_exit_player_window_json: Mutex<Option<Vec<u8>>>,
    pending_exit_local_save: Mutex<Option<(String, f64, f64, f64)>>,
    /// 左上角实时统计浮层显隐与后台 1Hz 轮询保护标志
    stats_visible: Arc<AtomicBool>,
    stats_loop_running: Arc<AtomicBool>,
    /// 选集抽屉全量数据（前端仅渲染当前 30 集切片，彻底消除隐藏节点空白与长剧集卡顿）
    drawer_all_episodes: Arc<RwLock<Vec<DrawerEpisodeEntry>>>,
    /// 选集抽屉分页切换版本号，防旧页缩略图异步回调串页写入
    drawer_ep_gen: Arc<AtomicU64>,
    /// 本次播放会话内经历的切集与退播进度记录（供主进程 0ms 原地同步详情页与本地缓存）
    exit_sync_updates: Mutex<Vec<PlaybackExitSyncItem>>,
    /// 独立播放窗起播失败时的错误提示（经 result_path 回传主进程弹窗，避免静默弹回详情页）
    pending_error_toast: Mutex<Option<String>>,
    /// 独立播放窗退出时回传给主进程的轻量 JSON 路径
    result_path: Mutex<Option<std::path::PathBuf>>,
}

impl PlayerController {
    pub fn new(ctx: &AppCtx, overlay: &PlayerOverlayWindow) -> Arc<Self> {
        Self::new_inner(ctx, None, overlay, None, None)
    }

    pub fn new_standalone(
        ctx: &AppCtx,
        host_ui: &PlayerHostWindow,
        overlay: &PlayerOverlayWindow,
        launch_prefs: Option<PlayerLaunchPrefs>,
        result_path: Option<std::path::PathBuf>,
    ) -> Arc<Self> {
        Self::new_inner(ctx, Some(host_ui.as_weak()), overlay, launch_prefs, result_path)
    }

    fn is_standalone(&self) -> bool {
        self.host_ui.is_some()
    }

    fn with_host_window<R>(
        &self,
        ctx: &AppCtx,
        f: impl FnOnce(&slint::Window) -> R,
    ) -> Option<R> {
        if let Some(ref hw) = self.host_ui {
            hw.upgrade().map(|w| f(w.window()))
        } else {
            ctx.ui.upgrade().map(|u| f(u.window()))
        }
    }

    fn new_inner(
        ctx: &AppCtx,
        host_ui: Option<slint::Weak<PlayerHostWindow>>,
        overlay: &PlayerOverlayWindow,
        launch_prefs: Option<PlayerLaunchPrefs>,
        result_path: Option<std::path::PathBuf>,
    ) -> Arc<Self> {
        let ctrl = Arc::new(Self {
            host: Arc::new(Mutex::new(VideoSurfaceHost::new())),
            host_ui,
            overlay: overlay.as_weak(),
            danmaku: Arc::new(RwLock::new(DanmakuLayout::default())),
            playing: Arc::new(AtomicBool::new(false)),
            tick_gen: Arc::new(AtomicU64::new(0)),
            danmaku_on: Arc::new(AtomicBool::new(true)),
            dm_style_seq: Arc::new(AtomicU64::new(0)),
            dm_style_pending: Arc::new(Mutex::new(serde_json::Map::new())),
            clock: Arc::new(Mutex::new(PlaybackClock {
                base_pos: 0.0,
                duration: 0.0,
                paused: false,
                muted: false,
                volume_set_at: None,
                speed: 1.0,
                pre_boost_speed: None,
                audio_delay: 0.0,
                audio_loudness_norm: false,
                audio_voice_boost: false,
                sub_delay: 0.0,
                updated_at: Instant::now(),
                viewport_w: 1280.0,
                viewport_h: 720.0,
                scale_factor: 1.0,
                parent_hwnd: 0,
                in_top_zone: false,
                in_bottom_zone: false,
                cursor_in_client: false,
                cursor_foreground: false,
                last_cursor_pos: None,
                last_cursor_move: Instant::now(),
                last_top_hover: None,
                last_bottom_hover: None,
                bottom_peek_until: None,
                seek_dragging: false,
                last_seek_sent: None,
                drawer_open: false,
                intro_range: None,
                outro_range: None,
                skip_auto: false,
                skip_source: String::new(),
                skip_has_manual: false,
                intro_auto_skipped: false,
                outro_auto_skipped: false,
                chapters_loaded_dur: 0.0,
                skip_editing_open: false,
                resume_prompt_until: None,
                seek_hud_until: None,
                volume_osd_until: None,
                eof_handled: false,
                sleep_timer_mode: "off".into(),
                sleep_timer_deadline: None,
            })),
            active_item: Arc::new(RwLock::new(ActivePlayItem::default())),
            last_tracks: Arc::new(RwLock::new(Vec::new())),
            season_tracks: Arc::new(RwLock::new(HashMap::new())),
            overlay_drop_installed: Mutex::new(false),
            launch_prefs: Mutex::new(launch_prefs),
            pending_exit_stop_pos: Mutex::new(None),
            pending_exit_player_window_json: Mutex::new(None),
            pending_exit_local_save: Mutex::new(None),
            stats_visible: Arc::new(AtomicBool::new(false)),
            stats_loop_running: Arc::new(AtomicBool::new(false)),
            drawer_all_episodes: Arc::new(RwLock::new(Vec::new())),
            drawer_ep_gen: Arc::new(AtomicU64::new(0)),
            exit_sync_updates: Mutex::new(Vec::new()),
            pending_error_toast: Mutex::new(None),
            result_path: Mutex::new(result_path),
        });

        // 播放 / 暂停
        {
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_consume_activation_click(move || {
                ctrl_c
                    .overlay
                    .upgrade()
                    .map(|ov| win_chrome::consume_overlay_activation_click(ov.window()))
                    .unwrap_or(false)
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_toggle_pause(move || {
                let next_paused = {
                    let mut c = ctrl_c.clock.lock().unwrap();
                    c.paused = !c.paused;
                    c.updated_at = Instant::now();
                    c.paused
                };
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    ov.set_paused(next_paused);
                }
                win_chrome::set_keep_awake(win_chrome::should_keep_awake(true, next_paused));
                let c = ctx.clone();
                std::thread::spawn(move || {
                    let _ = c.core.player_set_pause(json!({ "paused": next_paused }));
                });
            });
        }

        // 进度跳转（即时更新进度条与时间戳；单工作线程合批队列防拖拽乱序与双重 seek 竞态）
        let abs_seek_queue: Arc<Mutex<(Option<f64>, bool)>> = Arc::new(Mutex::new((None, false)));
        let enqueue_abs_seek = {
            let ctx = ctx.clone();
            let q = Arc::clone(&abs_seek_queue);
            Arc::new(move |pos: f64| {
                let start_worker = {
                    let mut g = q.lock().unwrap();
                    g.0 = Some(pos);
                    if !g.1 {
                        g.1 = true;
                        true
                    } else {
                        false
                    }
                };
                if start_worker {
                    let c = ctx.clone();
                    let pq = Arc::clone(&q);
                    std::thread::spawn(move || loop {
                        let next = {
                            let mut g = pq.lock().unwrap();
                            if let Some(p) = g.0.take() {
                                Some(p)
                            } else {
                                g.1 = false;
                                None
                            }
                        };
                        let Some(p) = next else {
                            break;
                        };
                        let _ = c.core.player_seek(json!({ "pos": p }));
                    });
                }
            })
        };
        {
            let ctrl_c = Arc::clone(&ctrl);
            let enqueue = Arc::clone(&enqueue_abs_seek);
            overlay.on_seek(move |sec| {
                let (clamped_pos, dur, should_send) = {
                    let mut ck = ctrl_c.clock.lock().unwrap();
                    if ck.duration <= 0.0 {
                        return;
                    }
                    let clamped = (sec as f64).clamp(0.0, ck.duration);
                    ck.base_pos = clamped;
                    ck.updated_at = Instant::now();
                    let now = Instant::now();
                    let send_now = if ck.seek_dragging {
                        ck.last_seek_sent
                            .map(|t| now.saturating_duration_since(t) >= Duration::from_millis(90))
                            .unwrap_or(true)
                    } else {
                        true
                    };
                    if send_now {
                        ck.last_seek_sent = Some(now);
                    }
                    (clamped, ck.duration, send_now)
                };
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    ov.set_position_secs(clamped_pos as f32);
                    ov.set_time_text(format!("{} / {}", fmt_time(clamped_pos), fmt_time(dur)).into());
                }
                if should_send {
                    enqueue(clamped_pos);
                }
            });
        }

        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            let seek_hud_acc = Arc::new(std::sync::Mutex::new((0.0_f64, Instant::now() - Duration::from_secs(10))));
            let pending_seek: Arc<Mutex<(Option<f64>, bool)>> = Arc::new(Mutex::new((None, false)));
            overlay.on_seek_relative(move |delta| {
                let (target, dur) = {
                    let mut ck = ctrl_c.clock.lock().unwrap();
                    if ck.duration <= 0.0 {
                        return;
                    }
                    let now_pos = if ck.paused {
                        ck.base_pos
                    } else {
                        ck.base_pos + ck.updated_at.elapsed().as_secs_f64() * ck.speed
                    };
                    let next = (now_pos + delta as f64).clamp(0.0, ck.duration);
                    ck.base_pos = next;
                    ck.updated_at = Instant::now();
                    ck.seek_hud_until = Some(Instant::now() + Duration::from_millis(950));
                    // 键盘快进/快退不再弹出整块底部控制栏，仅触发底部贴边极简细进度条与时间胶囊
                    (next, ck.duration)
                };
                let accum_delta = {
                    let mut acc = seek_hud_acc.lock().unwrap();
                    let now = Instant::now();
                    if now.saturating_duration_since(acc.1) < Duration::from_millis(950)
                        && ((acc.0 >= 0.0 && delta >= 0.0) || (acc.0 <= 0.0 && delta <= 0.0))
                    {
                        acc.0 += delta as f64;
                    } else {
                        acc.0 = delta as f64;
                    }
                    acc.1 = now;
                    acc.0
                };
                let delta_i = accum_delta.round() as i64;
                let dir_label = if delta_i >= 0 {
                    format!("快进 +{}s", delta_i)
                } else {
                    format!("快退 {}s", delta_i)
                };
                let time_str = format!("{} / {}", fmt_time(target), fmt_time(dur));
                let hud_text = format!("{dir_label} · {time_str}");
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    ov.set_position_secs(target as f32);
                    ov.set_time_text(time_str.into());
                    ov.set_seek_hud_text(hud_text.into());
                    ov.set_seek_hud_visible(true);
                }
                // 合并连按快进 IPC：单后台工作线程按序消费最新目标位置，避免每次按键派生 2 个 OS 线程
                let spawn_worker = {
                    let mut g = pending_seek.lock().unwrap();
                    g.0 = Some(target);
                    if !g.1 {
                        g.1 = true;
                        true
                    } else {
                        false
                    }
                };
                if spawn_worker {
                    let c = ctx.clone();
                    let pq = Arc::clone(&pending_seek);
                    std::thread::spawn(move || loop {
                        let next_pos = {
                            let mut g = pq.lock().unwrap();
                            if let Some(p) = g.0.take() {
                                Some(p)
                            } else {
                                g.1 = false;
                                None
                            }
                        };
                        let Some(p) = next_pos else {
                            break;
                        };
                        let _ = c.core.player_seek(json!({ "pos": p }));
                    });
                }
            });
        }

        // 音量 & 静音（隐藏倒计时并入 20Hz 播放循环，音量拖拽走单线程合批防线程风暴与乱序）
        let trigger_vol_osd = {
            let ctrl_c = Arc::clone(&ctrl);
            move || {
                {
                    let mut ck = ctrl_c.clock.lock().unwrap();
                    ck.volume_osd_until = Some(Instant::now() + Duration::from_millis(1100));
                }
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    ov.set_volume_osd_visible(true);
                }
            }
        };
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            let trigger = trigger_vol_osd.clone();
            let pending_vol: Arc<Mutex<(Option<f32>, bool, bool)>> =
                Arc::new(Mutex::new((None, false, false)));
            overlay.on_set_volume(move |vol| {
                let clamped = vol.clamp(0.0, 130.0);
                let unmute = {
                    let mut ck = ctrl_c.clock.lock().unwrap();
                    ck.volume_set_at = Some(Instant::now());
                    if clamped > 0.0 && ck.muted {
                        ck.muted = false;
                        true
                    } else {
                        false
                    }
                };
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    ov.set_volume(clamped);
                    if unmute {
                        ov.set_muted(false);
                    }
                }
                trigger();
                let spawn_worker = {
                    let mut g = pending_vol.lock().unwrap();
                    g.0 = Some(clamped);
                    g.1 = g.1 || unmute;
                    if !g.2 {
                        g.2 = true;
                        true
                    } else {
                        false
                    }
                };
                if spawn_worker {
                    let c = ctx.clone();
                    let pq = Arc::clone(&pending_vol);
                    std::thread::spawn(move || loop {
                        let work = {
                            let mut g = pq.lock().unwrap();
                            if let Some(v) = g.0.take() {
                                let um = g.1;
                                g.1 = false;
                                Some((v, um))
                            } else {
                                g.2 = false;
                                None
                            }
                        };
                        let Some((v, um)) = work else {
                            break;
                        };
                        if um {
                            let _ = c.core.player_set_mute(json!({ "mute": false }));
                        }
                        let _ = c.core.player_set_volume(json!({ "volume": v }));
                        std::thread::sleep(Duration::from_millis(35));
                    });
                }
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            let trigger = trigger_vol_osd.clone();
            overlay.on_toggle_mute(move || {
                let next_muted = {
                    let mut ck = ctrl_c.clock.lock().unwrap();
                    ck.muted = !ck.muted;
                    ck.muted
                };
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    ov.set_muted(next_muted);
                }
                trigger();
                let c = ctx.clone();
                std::thread::spawn(move || {
                    let _ = c.core.player_set_mute(json!({ "mute": next_muted }));
                });
            });
        }

        // 倍速调节 & 鼠标右键长按临时 2.0x 快进(UI_PC.md §5.1 & §8.2)
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_set_speed(move |spd| {
                let clamped = (spd as f64).clamp(0.25, 4.0);
                {
                    let mut ck = ctrl_c.clock.lock().unwrap();
                    ck.speed = clamped;
                }
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    ov.set_speed(clamped as f32);
                }
                let c = ctx.clone();
                std::thread::spawn(move || {
                    let _ = c.core.player_set_speed(json!({ "speed": clamped }));
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_set_temp_boost(move |active| {
                let next_speed = {
                    let mut ck = ctrl_c.clock.lock().unwrap();
                    if active {
                        if ck.pre_boost_speed.is_none() {
                            ck.pre_boost_speed = Some(ck.speed);
                        }
                        let base = ck.pre_boost_speed.unwrap_or(ck.speed);
                        let boosted = compute_temp_boost_speed(base);
                        ck.speed = boosted;
                        boosted
                    } else if let Some(orig) = ck.pre_boost_speed.take() {
                        ck.speed = orig;
                        orig
                    } else {
                        return;
                    }
                };
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    ov.set_boost_active(active);
                    ov.set_boost_speed_text(format!("{next_speed:.1}x").into());
                    ov.set_speed(next_speed as f32);
                }
                let c = ctx.clone();
                std::thread::spawn(move || {
                    let _ = c.core.player_set_speed(json!({ "speed": next_speed }));
                });
            });
        }

        // 上一集 / 下一集 / 选集切换
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_step_episode(move |delta| {
                let (target_id, source_next) = {
                    let act = ctrl_c.active_item.read().unwrap();
                    if !act.source_entry_id.is_empty() {
                        let next_sib = act
                            .source_siblings
                            .iter()
                            .position(|s| s.id == act.source_entry_id)
                            .and_then(|pos| {
                                let next = pos as isize + delta as isize;
                                if next >= 0 && (next as usize) < act.source_siblings.len() {
                                    Some((
                                        act.source_server_id.clone(),
                                        act.source_siblings[next as usize].clone(),
                                        act.source_quality_id.clone(),
                                        act.source_siblings.clone(),
                                    ))
                                } else {
                                    None
                                }
                            });
                        (None, next_sib)
                    } else {
                        let emby_next = act
                            .sibling_ids
                            .iter()
                            .position(|id| id == &act.item_id)
                            .and_then(|pos| {
                                let next = pos as isize + delta as isize;
                                if next >= 0 && (next as usize) < act.sibling_ids.len() {
                                    Some(act.sibling_ids[next as usize].clone())
                                } else {
                                    None
                                }
                            });
                        (emby_next, None)
                    }
                };
                if let Some((srv_id, sib, qid, sibs)) = source_next {
                    ctrl_c.save_current_source_progress(&ctx, false);
                    ctrl_c.play_source_entry_at(&ctx, srv_id, sib.id, sib.name, sib.raw, qid, sibs, None);
                } else if let Some(tid) = target_id {
                    ctrl_c.record_outgoing_episode_progress(&ctx, false);
                    ctrl_c.play_item(&ctx, tid);
                } else {
                    ctx.toast(if delta > 0 { "已经是最后一集了" } else { "已经是第一集了" }, false);
                }
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_play_episode_id(move |id| {
                let id_s: String = id.into();
                let source_pick = {
                    let act = ctrl_c.active_item.read().unwrap();
                    if !act.source_entry_id.is_empty() {
                        act.source_siblings
                            .iter()
                            .find(|s| s.id == id_s)
                            .cloned()
                            .map(|sib| {
                                (
                                    act.source_server_id.clone(),
                                    sib,
                                    act.source_quality_id.clone(),
                                    act.source_siblings.clone(),
                                )
                            })
                    } else {
                        None
                    }
                };
                if let Some((srv_id, sib, qid, sibs)) = source_pick {
                    ctrl_c.save_current_source_progress(&ctx, false);
                    ctrl_c.play_source_entry_at(&ctx, srv_id, sib.id, sib.name, sib.raw, qid, sibs, None);
                    return;
                }
                ctrl_c.record_outgoing_episode_progress(&ctx, false);
                ctrl_c.mark_active_drawer_episode(&ctx, &id_s);
                ctrl_c.play_item(&ctx, id_s);
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_select_drawer_ep_page(move |pg| {
                ctrl_c.apply_drawer_episode_page(&ctx, pg.max(0) as usize, false);
            });
        }

        // 切音轨 / 主字幕 / 副字幕 / 外挂字幕 / 延迟调节（同步写入按季轨道记忆）
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_select_track(move |kind, id| {
                let k = kind.to_string();
                let tid = id.to_string();
                ctrl_c.remember_manual_track(&k, &tid);
                let c = ctx.clone();
                let ctrl_bg = Arc::clone(&ctrl_c);
                std::thread::spawn(move || {
                    let _ = c.core.player_set_track(json!({ "kind": k, "id": tid }));
                    ctrl_bg.refresh_tracks(&c);
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ov_weak = ctrl.overlay.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_select_secondary_sub(move |id| {
                let sid = id.to_string();
                ctrl_c.remember_manual_track("secondary_sub", &sid);
                if let Some(ov) = ov_weak.upgrade() {
                    ov.set_active_secondary_sub(sid.clone().into());
                }
                let c = ctx.clone();
                std::thread::spawn(move || {
                    let _ = c.core.player_set_secondary_sub(json!({ "id": sid }));
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_restart_from_beginning(move || {
                {
                    let mut ck = ctrl_c.clock.lock().unwrap();
                    ck.base_pos = 0.0;
                    ck.updated_at = Instant::now();
                    ck.resume_prompt_until = None;
                }
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    ov.set_resume_prompt_text("".into());
                }
                let c = ctx.clone();
                std::thread::spawn(move || {
                    let _ = c.core.player_seek(json!({ "pos": 0.0, "exact": true }));
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_add_external_sub(move || {
                let c = ctx.clone();
                let ctrl_bg = Arc::clone(&ctrl_c);
                std::thread::spawn(move || {
                    let Some(path) = win_chrome::pick_file(
                        "加载本地外挂字幕",
                        "字幕文件",
                        "*.srt;*.ass;*.ssa;*.vtt;*.sub;*.sup",
                    ) else {
                        return;
                    };
                    match c.core.player_add_subtitle(json!({ "url": path })) {
                        Ok(_) => {
                            c.toast("已挂载外挂字幕", false);
                            ctrl_bg.refresh_tracks(&c);
                        }
                        Err(e) => c.toast(e.advice(), true),
                    }
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_start_ai_translate(move || {
                let media_title = ctrl_c
                    .overlay
                    .upgrade()
                    .map(|ov| ov.get_media_title().to_string())
                    .unwrap_or_default();
                let c = ctx.clone();
                let ctrl_bg = Arc::clone(&ctrl_c);
                std::thread::spawn(move || {
                    match c.core.player_translate_subtitle(json!({
                        "media_title": media_title,
                    })) {
                        Ok(st) => {
                            ctrl_bg.apply_ai_translate_status(&st);
                        }
                        Err(e) => {
                            let msg = e.advice();
                            ctrl_bg.apply_ai_translate_status(&json!({
                                "state": "error",
                                "message": msg,
                            }));
                            c.toast(msg, true);
                        }
                    }
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_cancel_ai_translate(move || {
                let c = ctx.clone();
                let ctrl_bg = Arc::clone(&ctrl_c);
                std::thread::spawn(move || {
                    if let Ok(st) = c.core.player_cancel_translate(json!({})) {
                        ctrl_bg.apply_ai_translate_status(&st);
                    }
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_start_asr_translate(move |model, backend, lang| {
                let media_title = ctrl_c
                    .overlay
                    .upgrade()
                    .map(|ov| ov.get_media_title().to_string())
                    .unwrap_or_default();
                let c = ctx.clone();
                let ctrl_bg = Arc::clone(&ctrl_c);
                let m = model.to_string();
                let b = backend.to_string();
                let l = lang.to_string();
                std::thread::spawn(move || {
                    match c.core.player_asr_translate(json!({
                        "model": m,
                        "backend": b,
                        "language": l,
                        "media_title": media_title,
                    })) {
                        Ok(st) => ctrl_bg.apply_asr_status(&st),
                        Err(e) => {
                            let msg = e.advice();
                            ctrl_bg.apply_asr_status(&json!({
                                "state": "error",
                                "message": msg,
                            }));
                            c.toast(msg, true);
                        }
                    }
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_cancel_asr_translate(move || {
                let c = ctx.clone();
                let ctrl_bg = Arc::clone(&ctrl_c);
                std::thread::spawn(move || {
                    if let Ok(st) = c.core.player_cancel_asr_translate(json!({})) {
                        ctrl_bg.apply_asr_status(&st);
                    }
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_restyle_ai_sub(move |style_preset, layout_order, force_style| {
                let c = ctx.clone();
                let ctrl_bg = Arc::clone(&ctrl_c);
                let lo = layout_order.to_string();
                std::thread::spawn(move || {
                    match c.core.player_restyle_translated_sub(json!({
                        "style_preset": style_preset,
                        "layout_order": lo,
                        "force_style": force_style,
                    })) {
                        Ok(st) => {
                            ctrl_bg.apply_ai_translate_status(&st);
                        }
                        Err(e) => c.toast(e.advice(), true),
                    }
                });
            });
        }
        {
            let ctx = ctx.clone();
            overlay.on_export_ai_sub(move |fmt| {
                let c = ctx.clone();
                let format = fmt.to_string();
                std::thread::spawn(move || {
                    let st = c.core.player_translate_status(json!({})).unwrap_or(Value::Null);
                    let mut def_name = str_field(&st, "suggested_name");
                    if def_name.is_empty() {
                        def_name = "subtitle.chs.ass".to_string();
                    }
                    if format == "srt" && def_name.to_lowercase().ends_with(".ass") {
                        def_name.truncate(def_name.len() - 4);
                        def_name.push_str(".srt");
                    }
                    let (filter_name, filter_spec) = if format == "srt" {
                        ("SRT 字幕文件", "*.srt")
                    } else {
                        ("ASS 字幕文件", "*.ass")
                    };
                    let Some(path) =
                        win_chrome::save_file("导出 AI 翻译字幕", &def_name, filter_name, filter_spec)
                    else {
                        return;
                    };
                    match c.core.player_export_translated_sub(json!({
                        "path": path,
                        "format": format,
                    })) {
                        Ok(v) => {
                            let fname = str_field(&v, "filename");
                            c.toast(format!("已导出字幕：{}", fname), false);
                        }
                        Err(e) => c.toast(e.advice(), true),
                    }
                });
            });
        }
        {
            let ctx = ctx.clone();
            overlay.on_open_ai_sub_folder(move || {
                let c = ctx.clone();
                std::thread::spawn(move || {
                    if let Err(e) = c.core.player_open_translated_sub_folder(json!({})) {
                        c.toast(e.advice(), true);
                    }
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_adjust_audio_delay(move |delta| {
                let next = {
                    let mut ck = ctrl_c.clock.lock().unwrap();
                    ck.audio_delay = ((ck.audio_delay + delta as f64) * 10.0).round() / 10.0;
                    ck.audio_delay
                };
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    ov.set_audio_delay_text(format!("{next:+.1}s").into());
                }
                let c = ctx.clone();
                std::thread::spawn(move || {
                    let _ = c.core.player_set_audio_delay(json!({ "secs": next }));
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_toggle_audio_loudness_norm(move |enabled| {
                let prev = {
                    let mut ck = ctrl_c.clock.lock().unwrap();
                    let p = ck.audio_loudness_norm;
                    ck.audio_loudness_norm = enabled;
                    p
                };
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    ov.set_audio_loudness_norm(enabled);
                }
                let c = ctx.clone();
                let ctrl_err = Arc::clone(&ctrl_c);
                std::thread::spawn(move || {
                    if let Err(e) = c
                        .core
                        .player_set_audio_effects(json!({ "loudness_norm": enabled }))
                    {
                        {
                            let mut ck = ctrl_err.clock.lock().unwrap();
                            ck.audio_loudness_norm = prev;
                        }
                        let ov_w = ctrl_err.overlay.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(ov) = ov_w.upgrade() {
                                ov.set_audio_loudness_norm(prev);
                            }
                        });
                        c.toast(e.advice(), true);
                    }
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_toggle_audio_voice_boost(move |enabled| {
                let prev = {
                    let mut ck = ctrl_c.clock.lock().unwrap();
                    let p = ck.audio_voice_boost;
                    ck.audio_voice_boost = enabled;
                    p
                };
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    ov.set_audio_voice_boost(enabled);
                }
                let c = ctx.clone();
                let ctrl_err = Arc::clone(&ctrl_c);
                std::thread::spawn(move || {
                    if let Err(e) = c
                        .core
                        .player_set_audio_effects(json!({ "voice_boost": enabled }))
                    {
                        {
                            let mut ck = ctrl_err.clock.lock().unwrap();
                            ck.audio_voice_boost = prev;
                        }
                        let ov_w = ctrl_err.overlay.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(ov) = ov_w.upgrade() {
                                ov.set_audio_voice_boost(prev);
                            }
                        });
                        c.toast(e.advice(), true);
                    }
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_set_sleep_timer(move |mode| {
                let mode_s = mode.to_string();
                let (prev_mode, prev_deadline) = {
                    let mut ck = ctrl_c.clock.lock().unwrap();
                    let p = (ck.sleep_timer_mode.clone(), ck.sleep_timer_deadline);
                    ck.sleep_timer_mode = mode_s.clone();
                    ck.sleep_timer_deadline = match mode_s.as_str() {
                        "15" => Some(Instant::now() + Duration::from_secs(15 * 60)),
                        "30" => Some(Instant::now() + Duration::from_secs(30 * 60)),
                        "60" => Some(Instant::now() + Duration::from_secs(60 * 60)),
                        _ => None,
                    };
                    p
                };
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    let txt = match mode_s.as_str() {
                        "15" => "15:00".to_string(),
                        "30" => "30:00".to_string(),
                        "60" => "60:00".to_string(),
                        "episode" => "播完本集".to_string(),
                        _ => "关".to_string(),
                    };
                    ov.set_sleep_timer_mode(mode_s.clone().into());
                    ov.set_sleep_timer_text(txt.into());
                }
                let c = ctx.clone();
                let ctrl_err = Arc::clone(&ctrl_c);
                let req_mode = mode_s.clone();
                std::thread::spawn(move || {
                    match c.core.player_set_sleep_timer(json!({ "mode": req_mode })) {
                        Ok(res) => {
                            let rem = res
                                .get("remaining_secs")
                                .and_then(Value::as_i64)
                                .unwrap_or(0);
                            let mut ck = ctrl_err.clock.lock().unwrap();
                            ck.sleep_timer_mode = req_mode.clone();
                            ck.sleep_timer_deadline = if rem > 0 {
                                Some(Instant::now() + Duration::from_secs(rem as u64))
                            } else {
                                None
                            };
                        }
                        Err(e) => {
                            let txt = match prev_mode.as_str() {
                                "episode" => "播完本集".to_string(),
                                "off" => "关".to_string(),
                                _ => prev_deadline
                                    .map(|dl| {
                                        let s = dl.saturating_duration_since(Instant::now()).as_secs();
                                        format!("{:02}:{:02}", s / 60, s % 60)
                                    })
                                    .unwrap_or_else(|| "关".to_string()),
                            };
                            {
                                let mut ck = ctrl_err.clock.lock().unwrap();
                                ck.sleep_timer_mode = prev_mode.clone();
                                ck.sleep_timer_deadline = prev_deadline;
                            }
                            let ov_w = ctrl_err.overlay.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(ov) = ov_w.upgrade() {
                                    ov.set_sleep_timer_mode(prev_mode.into());
                                    ov.set_sleep_timer_text(txt.into());
                                }
                            });
                            c.toast(e.advice(), true);
                        }
                    }
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_adjust_sub_delay(move |delta| {
                let next = {
                    let mut ck = ctrl_c.clock.lock().unwrap();
                    ck.sub_delay = ((ck.sub_delay + delta as f64) * 10.0).round() / 10.0;
                    ck.sub_delay
                };
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    ov.set_sub_delay_text(format!("{next:+.1}s").into());
                }
                let c = ctx.clone();
                std::thread::spawn(move || {
                    let _ = c.core.player_set_sub_delay(json!({ "secs": next }));
                });
            });
        }
        // #56: 观看中实时调整 ASS/SRT 字幕缩放(sub-scale)与竖直位置(sub-pos 0~150)
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            let ov_weak = ctrl.overlay.clone();
            overlay.on_adjust_sub_scale(move |raw| {
                let scale = ((raw as f64 * 20.0).round() / 20.0).clamp(0.5, 2.0);
                if let Ok(mut g) = ctrl_c.launch_prefs.lock() {
                    if let Some(ref mut lp) = *g {
                        lp.sub_scale = scale as f32;
                    }
                }
                if let Some(ov) = ov_weak.upgrade() {
                    ov.set_sub_scale(scale as f32);
                }
                if let Some(ui) = ctx.ui.upgrade() {
                    ui.set_pref_sub_scale(scale as f32);
                }
                let c = ctx.clone();
                std::thread::spawn(move || {
                    let _ = c.core.player_set_sub_style(json!({ "scale": scale }));
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            let ov_weak = ctrl.overlay.clone();
            overlay.on_adjust_sub_pos(move |raw| {
                let pos = raw.clamp(0, 150);
                if let Ok(mut g) = ctrl_c.launch_prefs.lock() {
                    if let Some(ref mut lp) = *g {
                        lp.sub_position = pos;
                    }
                }
                if let Some(ov) = ov_weak.upgrade() {
                    ov.set_sub_position(pos);
                }
                if let Some(ui) = ctx.ui.upgrade() {
                    ui.set_pref_sub_position(pos as f32);
                }
                let c = ctx.clone();
                std::thread::spawn(move || {
                    let _ = c.core.player_set_sub_style(json!({ "position": pos as f64 }));
                });
            });
        }
        // #63: 外壳未消费的键盘按键透传给 mpv keypress，让 userdata/mpv/effective/input.conf 生效
        {
            let ctx = ctx.clone();
            overlay.on_forward_key_to_mpv(move |text, ctrl, alt, shift| {
                let Some(mpv_key) = slint_key_to_mpv_name(text.as_str(), ctrl, alt, shift) else {
                    return;
                };
                let c = ctx.clone();
                std::thread::spawn(move || {
                    let _ = c
                        .core
                        .player_mpv_command(json!({ "args": ["keypress", mpv_key] }));
                });
            });
        }

        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_toggle_stats(move || {
                ctrl_c.toggle_stats(&ctx);
            });
        }

        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_dispatch_player_key(move |text, ctrl_mod, alt_mod, shift_mod, meta_mod| {
                ctrl_c.dispatch_shortcut_key(&ctx, text.as_str(), ctrl_mod, alt_mod, shift_mod, meta_mod)
            });
        }

        // 版本切换 / 线路测速与切换（网盘模式下直接热切原画直链 / 云端转码清晰度）
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_select_version(move |ms_id| {
                let q_str = ms_id.to_string();
                let cur_pos = ctrl_c.clock.lock().unwrap().base_pos;
                let source_ctx = {
                    let act = ctrl_c.active_item.read().unwrap();
                    if !act.source_entry_id.is_empty() {
                        Some((
                            act.source_server_id.clone(),
                            act.source_entry_id.clone(),
                            act.source_entry_name.clone(),
                            act.source_entry_raw.clone(),
                            act.source_siblings.clone(),
                        ))
                    } else {
                        None
                    }
                };
                if let Some((srv_id, eid, ename, eraw, sibs)) = source_ctx {
                    ctrl_c.play_source_entry_at(&ctx, srv_id, eid, ename, eraw, q_str, sibs, Some(cur_pos));
                    return;
                }
                if let Ok(mut g) = ctx.selected_media_source_id.write() {
                    *g = q_str;
                }
                let item_id = ctrl_c.active_item.read().unwrap().item_id.clone();
                if !item_id.is_empty() {
                    ctrl_c.play_item_at(&ctx, item_id, cur_pos);
                }
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_select_line(move |idx| {
                let Some(sess) = ctx.current_session() else {
                    return;
                };
                let c = ctx.clone();
                let ctrl_bg = Arc::clone(&ctrl_c);
                let item_id = ctrl_bg.active_item.read().unwrap().item_id.clone();
                let cur_pos = ctrl_bg.clock.lock().unwrap().base_pos;
                std::thread::spawn(move || {
                    let canon = sess.canonical_server().to_string();
                    if c.core
                        .account_set_active_line(json!({
                            "server_id": canon,
                            "index": idx,
                        }))
                        .is_ok()
                    {
                        if let Ok(list) = c.core.account_list_accounts(json!({})) {
                            if let Some(arr) = list.as_array() {
                                let canon_norm = canon.trim_end_matches('/');
                                if let Some(acc) = arr.iter().find(|a| {
                                    str_field(a, "server").trim_end_matches('/') == canon_norm
                                        || a.get("active").and_then(Value::as_bool).unwrap_or(false)
                                }) {
                                    if let Some(lines) = acc.get("lines").and_then(Value::as_array) {
                                        if let Some(l) = lines.get(idx as usize) {
                                            let u = str_field(l, "url");
                                            if !u.is_empty() {
                                                let mut next_sess = sess.clone();
                                                next_sess.server = u;
                                                c.set_session(Some(next_sess));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        c.toast("已切换播放线路并续播", false);
                        if !item_id.is_empty() {
                            let c2 = c.clone();
                            let ctrl2 = Arc::clone(&ctrl_bg);
                            let _ = slint::invoke_from_event_loop(move || {
                                ctrl2.play_item_at(&c2, item_id, cur_pos);
                            });
                        }
                    }
                });
            });
        }

        // 画质(比例 / 超分 / 补帧)
        {
            let ctx = ctx.clone();
            let ov_weak = ctrl.overlay.clone();
            overlay.on_select_aspect(move |ratio| {
                let r = ratio.to_string();
                if let Some(ov) = ov_weak.upgrade() {
                    ov.set_active_aspect(r.clone().into());
                }
                let c = ctx.clone();
                std::thread::spawn(move || {
                    let _ = std::fs::write(c.data_dir.join("aspect_ratio.txt"), &r);
                    apply_aspect_ratio(&c, &r);
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ov_weak = ctrl.overlay.clone();
            overlay.on_select_shader(move |lvl| {
                let l = lvl.to_string();
                if let Some(ov) = ov_weak.upgrade() {
                    ov.set_active_shader(l.clone().into());
                }
                let c = ctx.clone();
                let ov_w = ov_weak.clone();
                std::thread::spawn(move || {
                    match c.core.player_set_shader_level(json!({ "level": l })) {
                        Ok(v) => {
                            let reverted = v.get("reverted").and_then(Value::as_bool).unwrap_or(false);
                            let note = str_field(&v, "note");
                            if reverted {
                                let _ = slint::invoke_from_event_loop(move || {
                                    if let Some(ov) = ov_w.upgrade() {
                                        ov.set_active_shader("off".into());
                                    }
                                });
                                let msg = if note.is_empty() {
                                    "当前画质档位无法在本机生效，已自动退回关闭".to_string()
                                } else {
                                    note
                                };
                                c.toast(msg, true);
                            } else if l == "off" {
                                c.toast("已关闭 Anime4K 画面增强", false);
                            } else {
                                c.toast("已启用 Anime4K 画面增强", false);
                            }
                        }
                        Err(e) => {
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(ov) = ov_w.upgrade() {
                                    ov.set_active_shader("off".into());
                                }
                            });
                            c.toast(e.advice(), true);
                        }
                    }
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ov_weak = ctrl.overlay.clone();
            overlay.on_select_shader_tier(move |tier| {
                let t = if tier == "medium" { "medium" } else { "high" };
                let was_active = if let Some(ov) = ov_weak.upgrade() {
                    let on = ov.get_active_shader() != "off";
                    ov.set_active_shader_tier(t.into());
                    on
                } else {
                    false
                };
                let c = ctx.clone();
                let ov_w = ov_weak.clone();
                std::thread::spawn(move || {
                    match c
                        .core
                        .player_set_playback_prefs(json!({ "settings": { "shader_tier": t } }))
                    {
                        Ok(_) => {
                            let label = if t == "medium" {
                                "轻量模型 (M+S)"
                            } else {
                                "高质模型 (VL+M)"
                            };
                            let msg = if was_active {
                                format!("已切换为 Anime4K {label}")
                            } else {
                                format!("超分模型已设为 {label}（开启超分后生效）")
                            };
                            c.toast(msg, false);
                        }
                        Err(e) => {
                            c.toast(e.advice(), true);
                            let prev = c
                                .core
                                .player_get_playback_prefs(json!({}))
                                .ok()
                                .map(|pb| {
                                    if str_field(&pb, "shader_tier") == "medium" {
                                        "medium".to_string()
                                    } else {
                                        "high".to_string()
                                    }
                                })
                                .unwrap_or_else(|| "high".to_string());
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(ov) = ov_w.upgrade() {
                                    ov.set_active_shader_tier(prev.into());
                                }
                            });
                        }
                    }
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_select_interp(move |lvl| {
                let raw = lvl.to_string();
                let l = if let Some((algo, raw_fps)) = raw.split_once("_fps") {
                    match raw_fps.trim().parse::<u32>() {
                        Ok(fps) if (30..=360).contains(&fps) => format!("{algo}_fps{fps}"),
                        _ => {
                            ctx.toast("请输入 30–360 之间的整数目标帧率", true);
                            return;
                        }
                    }
                } else {
                    raw
                };
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    ov.set_drawer_interp_current(l.clone().into());
                    ov.set_drawer_interp_summary(format_interp_summary(&l).into());
                }
                let c = ctx.clone();
                let ctrl_bg = Arc::clone(&ctrl_c);
                std::thread::spawn(move || match c.core.player_set_interp_level(json!({ "level": l })) {
                    Ok(v) => {
                        let reverted = v.get("reverted").and_then(Value::as_bool).unwrap_or(false);
                        let note = str_field(&v, "note");
                        if reverted {
                            let msg = if note.is_empty() {
                                "补帧档位未能生效，已自动退回关闭".to_string()
                            } else if note.contains("没下载") {
                                format!("{note}（请到 设置 → 播放与画质 中下载组件，或改选免下载的「原生平滑补帧」）")
                            } else {
                                note
                            };
                            c.toast(msg, true);
                        } else if l == "off" {
                            c.toast("已关闭补帧", false);
                        } else if l == "mpv_smooth" {
                            c.toast("已开启原生 GPU 时域平滑补帧", false);
                        } else if let Some((algo, fps)) = l.split_once("_fps") {
                            let name = match algo {
                                "rife" => "RIFE",
                                "fxfg" => "Frayxel · 标准",
                                "fxfgb" => "Frayxel · 平衡",
                                "fxfgp" => "Frayxel · 性能",
                                _ => "DRBA",
                            };
                            c.toast(format!("{name} 目标 {fps}fps 补帧已挂载，正在启动管线..."), false);
                        } else if l.starts_with("fxfgp_") {
                            c.toast("Frayxel · 性能补帧已挂载，正在启动管线...", false);
                        } else if l.starts_with("fxfgb_") {
                            c.toast("Frayxel · 平衡补帧已挂载，正在启动管线...", false);
                        } else if l.starts_with("fxfg_") {
                            c.toast("Frayxel · 标准补帧已挂载，正在启动管线...", false);
                        } else {
                            c.toast("AI 补帧已挂载，正在启动管线...", false);
                        }
                        ctrl_bg.refresh_interp_levels(&c);
                    }
                    Err(e) => {
                        c.toast(e.advice(), true);
                        ctrl_bg.refresh_interp_levels(&c);
                    }
                });
            });
        }

        // 截图 / 复制时间 / 手动片头片尾 / 跳过片头片尾
        {
            let ctx = ctx.clone();
            overlay.on_take_screenshot(move || {
                let c = ctx.clone();
                std::thread::spawn(move || match c.core.player_screenshot(json!({})) {
                    Ok(v) => {
                        let p = v.as_str().unwrap_or("");
                        c.toast(if p.is_empty() { "已保存视频截图".into() } else { format!("截图已保存：{p}") }, false);
                    }
                    Err(e) => c.toast(e.advice(), true),
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_copy_current_time(move || {
                let pos = ctrl_c.clock.lock().unwrap().base_pos;
                let t = fmt_time(pos);
                win_chrome::copy_to_clipboard(&t);
                ctx.toast(format!("已复制当前播放时间 {t}"), false);
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_set_skip_auto_mode(move |auto_on| {
                {
                    let mut ck = ctrl_c.clock.lock().unwrap();
                    ck.skip_auto = auto_on;
                }
                if let Ok(mut g) = ctrl_c.launch_prefs.lock() {
                    if let Some(ref mut lp) = *g {
                        lp.skip_auto = auto_on;
                    }
                }
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    ov.set_skip_auto_mode(auto_on);
                }
                super::settings::update_playback_bool(&ctx, "skip_auto".into(), auto_on);
                ctx.toast(
                    if auto_on {
                        "跳过行为已切换为：自动跳过"
                    } else {
                        "跳过行为已切换为：手动确认跳过（按 Enter 确认）"
                    },
                    false,
                );
            });
        }
        {
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_preview_skip_range(move |kind, start_s, end_s| {
                let dur = ctrl_c.clock.lock().unwrap().duration;
                let s = (start_s as f64).max(0.0);
                let e = (end_s as f64).max(s);
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    if kind.as_str() == "intro" {
                        ov.set_intro_start_text(fmt_time(s).into());
                        ov.set_intro_end_text(fmt_time(e).into());
                        ov.set_intro_range_text(format_intro_range_label(s, e).into());
                    } else {
                        ov.set_outro_start_text(fmt_time(s).into());
                        ov.set_outro_end_text(fmt_time(e).into());
                        ov.set_outro_range_text(format_outro_range_label(s, e, dur).into());
                    }
                }
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_commit_skip_range(move |kind, start_s, end_s| {
                let s = (start_s as f64).max(0.0);
                let e = (end_s as f64).max(s);
                let range_opt = if e > s + 0.5 { Some((s, e)) } else { None };
                ctrl_c.save_manual_skip_update(&ctx, kind.as_str(), range_opt);
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_mark_skip_point(move |kind| {
                let k = kind.to_string();
                if k == "clear" {
                    let item_id = ctrl_c.active_item.read().unwrap().item_id.clone();
                    let dur = ctrl_c.clock.lock().unwrap().duration;
                    if item_id.is_empty() {
                        return;
                    }
                    let c = ctx.clone();
                    let ctrl_bg = Arc::clone(&ctrl_c);
                    std::thread::spawn(move || {
                        let payload = json!({
                            "item_id": item_id,
                            "intro_start": 0.0, "intro_end": 0.0,
                            "outro_start": 0.0, "outro_end": 0.0,
                            "outro_len": 0.0, "outro_tail": 0.0,
                        });
                        if c.core.player_set_skip_range(payload).is_ok() {
                            c.toast("已清除本剧手动片头片尾，恢复自动识别", false);
                            ctrl_bg.load_chapters(&c, &item_id, dur);
                        }
                    });
                    return;
                }
                let (pos, dur, cur_intro, cur_outro) = {
                    let ck = ctrl_c.clock.lock().unwrap();
                    (ck.base_pos, ck.duration, ck.intro_range, ck.outro_range)
                };
                match k.as_str() {
                    "intro_start" => {
                        let s = pos.floor();
                        let prev_e = cur_intro.map(|(_, e)| e).unwrap_or(0.0);
                        let e = if prev_e > s + 2.0 {
                            prev_e
                        } else if dur > s + 5.0 {
                            (s + 90.0).min(dur)
                        } else {
                            s + 90.0
                        };
                        ctrl_c.save_manual_skip_update(&ctx, "intro", Some((s, e)));
                    }
                    "intro_end" | "intro" => {
                        let e = pos.floor();
                        let prev_s = cur_intro.map(|(s, _)| s).unwrap_or(0.0);
                        let s = if prev_s < e - 1.0 { prev_s } else { 0.0 };
                        if e > s + 0.5 {
                            ctrl_c.save_manual_skip_update(&ctx, "intro", Some((s, e)));
                        } else {
                            ctx.toast("请先播放到片头结束位置后再点击", true);
                        }
                    }
                    "intro_clear" => {
                        ctrl_c.save_manual_skip_update(&ctx, "intro", None);
                    }
                    "outro_start" | "outro" => {
                        let s = pos.floor();
                        let prev_e = cur_outro.map(|(_, e)| e).unwrap_or(dur);
                        let e = if prev_e > s + 2.0 && (dur <= 0.0 || prev_e <= dur) {
                            prev_e
                        } else {
                            dur
                        };
                        if e > s + 0.5 {
                            ctrl_c.save_manual_skip_update(&ctx, "outro", Some((s, e)));
                        } else {
                            ctx.toast("当前已接近本集结尾，无法设置片尾起点", true);
                        }
                    }
                    "outro_end" => {
                        let e = pos.floor();
                        let prev_s = cur_outro.map(|(s, _)| s).unwrap_or(0.0);
                        let s = if prev_s > 0.0 && prev_s < e - 1.0 {
                            prev_s
                        } else {
                            (e - 90.0).max(0.0)
                        };
                        if e > s + 0.5 {
                            ctrl_c.save_manual_skip_update(&ctx, "outro", Some((s, e)));
                        } else {
                            ctx.toast("请先播放到片尾结束位置后再点击", true);
                        }
                    }
                    "outro_clear" => {
                        ctrl_c.save_manual_skip_update(&ctx, "outro", None);
                    }
                    _ => {}
                }
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_trigger_skip_prompt(move || {
                ctrl_c.execute_skip_now(&ctx);
            });
        }

        // 弹幕开关 / 排版显示同步 / 搜索 / 选集加载 / 本地弹幕
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_toggle_danmaku(move || {
                let next = !ctrl_c.danmaku_on.fetch_xor(true, Ordering::AcqRel);
                if let Ok(mut g) = ctrl_c.launch_prefs.lock() {
                    if let Some(ref mut lp) = *g {
                        lp.danmaku_enabled = next;
                    }
                }
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    ov.set_danmaku_enabled(next);
                }
                if let Some(ui) = ctx.ui.upgrade() {
                    ui.set_pref_danmaku_enabled(next);
                }
                let c = ctx.clone();
                std::thread::spawn(move || {
                    let _ = c.core.player_set_danmaku_enabled(json!({ "enabled": next }));
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_set_danmaku_float(move |key, val| {
                let k = key.to_string();
                let clamped = match k.as_str() {
                    "opacity" | "area" => val.clamp(0.1, 1.0),
                    "scale" | "speed" => val.clamp(0.2, 4.0),
                    _ => val,
                };
                if let Ok(mut g) = ctrl_c.launch_prefs.lock() {
                    if let Some(ref mut lp) = *g {
                        match k.as_str() {
                            "opacity" => lp.danmaku_opacity = clamped,
                            "area" => lp.danmaku_area = clamped,
                            "scale" => lp.danmaku_scale = clamped,
                            "speed" => lp.danmaku_speed = clamped,
                            _ => {}
                        }
                    }
                }
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    match k.as_str() {
                        "opacity" => ov.set_danmaku_opacity(clamped),
                        "area" => ov.set_danmaku_area(clamped),
                        "scale" => ov.set_danmaku_scale(clamped),
                        "speed" => ov.set_danmaku_speed(clamped),
                        _ => {}
                    }
                }
                if let Some(ui) = ctx.ui.upgrade() {
                    match k.as_str() {
                        "opacity" => ui.set_pref_danmaku_opacity((clamped * 100.0).round()),
                        "area" => ui.set_pref_danmaku_area(clamped),
                        "scale" => ui.set_pref_danmaku_scale(clamped),
                        "speed" => ui.set_pref_danmaku_speed(clamped),
                        _ => {}
                    }
                }
                ctrl_c.schedule_danmaku_style_commit(&ctx, k, json!(clamped));
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_set_danmaku_int(move |key, val| {
                let k = key.to_string();
                let clamped = val.clamp(0, 999);
                if let Ok(mut g) = ctrl_c.launch_prefs.lock() {
                    if let Some(ref mut lp) = *g {
                        match k.as_str() {
                            "top_lines" => lp.danmaku_top_lines = clamped,
                            "bottom_lines" => lp.danmaku_bottom_lines = clamped,
                            _ => {}
                        }
                    }
                }
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    match k.as_str() {
                        "top_lines" => ov.set_danmaku_top_lines(clamped),
                        "bottom_lines" => ov.set_danmaku_bottom_lines(clamped),
                        _ => {}
                    }
                }
                if let Some(ui) = ctx.ui.upgrade() {
                    match k.as_str() {
                        "top_lines" => ui.set_pref_danmaku_top_lines(clamped),
                        "bottom_lines" => ui.set_pref_danmaku_bottom_lines(clamped),
                        _ => {}
                    }
                }
                ctrl_c.schedule_danmaku_style_commit(&ctx, k, json!(clamped));
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_set_danmaku_bool(move |key, val| {
                let k = key.to_string();
                if let Ok(mut g) = ctrl_c.launch_prefs.lock() {
                    if let Some(ref mut lp) = *g {
                        match k.as_str() {
                            "merge" => lp.danmaku_merge = val,
                            "bold" => lp.danmaku_bold = val,
                            "heatmap" => lp.danmaku_heatmap = val,
                            _ => {}
                        }
                    }
                }
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    match k.as_str() {
                        "merge" => ov.set_danmaku_merge(val),
                        "bold" => ov.set_danmaku_bold(val),
                        "heatmap" => ov.set_danmaku_heatmap(val),
                        _ => {}
                    }
                }
                if let Some(ui) = ctx.ui.upgrade() {
                    match k.as_str() {
                        "merge" => ui.set_pref_danmaku_merge(val),
                        "bold" => ui.set_pref_danmaku_bold(val),
                        "heatmap" => ui.set_pref_danmaku_heatmap(val),
                        _ => {}
                    }
                }
                ctrl_c.schedule_danmaku_style_commit(&ctx, k, json!(val));
            });
        }
        {
            let ctx = ctx.clone();
            let ov_weak = ctrl.overlay.clone();
            overlay.on_search_danmaku(move |kw| {
                let q = kw.trim().to_string();
                if q.is_empty() {
                    return;
                }
                let c = ctx.clone();
                let ov_w = ov_weak.clone();
                std::thread::spawn(move || match c.core.danmaku_search(json!({ "keyword": q })) {
                    Ok(v) => {
                        let mut hits = Vec::new();
                        let mut errs = Vec::new();
                        if let Some(groups) = v.as_array() {
                            for grp in groups {
                                let sid = str_field(grp, "source_id");
                                let sname = str_field(grp, "source_name");
                                let err_msg = str_field(grp, "error");
                                if !err_msg.is_empty() {
                                    errs.push(if sname.is_empty() {
                                        err_msg
                                    } else {
                                        format!("{sname}: {err_msg}")
                                    });
                                }
                                if let Some(animes) = grp.get("animes").and_then(Value::as_array) {
                                    for a in animes.iter().take(8) {
                                        hits.push(DanmakuSearchHit {
                                            source_id: SharedString::from(sid.as_str()),
                                            anime_id: SharedString::from(str_field(a, "anime_id")),
                                            title: SharedString::from(str_field(a, "anime_title")),
                                            source_name: SharedString::from(sname.as_str()),
                                        });
                                    }
                                }
                            }
                        }
                        if hits.is_empty() && !errs.is_empty() {
                            c.toast(errs.join("；"), true);
                        }
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(ov) = ov_w.upgrade() {
                                ov.set_dm_search_hits(ModelRc::from(Rc::new(VecModel::from(hits))));
                                ov.set_dm_episode_hits(ModelRc::from(Rc::new(
                                    VecModel::<DanmakuEpisodeHit>::default(),
                                )));
                            }
                        });
                    }
                    Err(e) => c.toast(e.advice(), true),
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ov_weak = ctrl.overlay.clone();
            overlay.on_select_danmaku_anime(move |sid, aid, title| {
                let c = ctx.clone();
                let ov_w = ov_weak.clone();
                let (sid_s, aid_s, t_s) = (sid.to_string(), aid.to_string(), title.to_string());
                std::thread::spawn(move || match c.core.danmaku_episodes(json!({
                    "source_id": sid_s,
                    "anime_id": aid_s,
                    "anime_title": t_s,
                })) {
                    Ok(v) => {
                        let mut eps = Vec::new();
                        if let Some(arr) = v.as_array() {
                            for ep in arr.iter().take(40) {
                                eps.push(DanmakuEpisodeHit {
                                    episode_id: SharedString::from(str_field(ep, "episode_id")),
                                    source_id: SharedString::from(sid_s.as_str()),
                                    title: SharedString::from(str_field(ep, "episode_title")),
                                });
                            }
                        }
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(ov) = ov_w.upgrade() {
                                ov.set_dm_episode_hits(ModelRc::from(Rc::new(VecModel::from(eps))));
                            }
                        });
                    }
                    Err(e) => c.toast(e.advice(), true),
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_load_danmaku_episode(move |sid, eid| {
                let c = ctx.clone();
                let ctrl_bg = Arc::clone(&ctrl_c);
                let (sid_s, eid_s) = (sid.to_string(), eid.to_string());
                std::thread::spawn(move || match c.core.danmaku_load(json!({
                    "episode_id": eid_s,
                    "source_id": sid_s,
                })) {
                    Ok(items) => {
                        ctrl_bg.apply_danmaku_items(&c, items);
                        c.toast("已载入所选弹幕", false);
                    }
                    Err(e) => c.toast(e.advice(), true),
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_load_local_danmaku(move || {
                let c = ctx.clone();
                let ctrl_bg = Arc::clone(&ctrl_c);
                std::thread::spawn(move || {
                    let Some(path) = win_chrome::pick_file("加载本地弹幕文件", "弹幕文件", "*.xml;*.ass") else {
                        return;
                    };
                    match c.core.danmaku_load_local(json!({ "path": path })) {
                        Ok(items) => {
                            ctrl_bg.apply_danmaku_items(&c, items);
                            c.toast("已载入本地弹幕文件", false);
                        }
                        Err(e) => c.toast(e.advice(), true),
                    }
                });
            });
        }

        // 面板打开(线路面板打开时自动触发逐条测速, UI_PC.md §8.2)
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_open_drawer(move |tab| {
                let t = tab.to_string();
                let (want_top, want_bottom) = {
                    let mut ck = ctrl_c.clock.lock().unwrap();
                    ck.drawer_open = !t.is_empty();
                    ck.skip_editing_open = t == "more";
                    compute_osd_visibility(&ck, Instant::now())
                };
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    ov.set_drawer_tab(tab);
                    if t == "more" {
                        ctrl_c.sync_skip_ui_to_overlay(&ov);
                    }
                    ov.set_top_bar_visible(want_top);
                    ov.set_bottom_bar_visible(want_bottom);
                    if t.is_empty() {
                        ov.invoke_focus_player();
                    }
                }
                if t == "episodes" {
                    ctrl_c.focus_current_episode_page(&ctx);
                } else if t == "lines" {
                    ctrl_c.refresh_and_probe_lines(&ctx);
                } else if t == "quality" {
                    ctrl_c.refresh_shader_level(&ctx);
                    ctrl_c.refresh_interp_levels(&ctx);
                } else if t == "audio" || t == "subtitle" {
                    let c = ctx.clone();
                    let ctrl_bg = Arc::clone(&ctrl_c);
                    let is_sub = t == "subtitle";
                    std::thread::spawn(move || {
                        ctrl_bg.refresh_tracks(&c);
                        if is_sub {
                            ctrl_bg.refresh_ai_translate_status(&c);
                        }
                    });
                }
            });
        }

        // 全屏(走统一单出口契约 win_chrome::set_fullscreen_safe, UI_PC.md §3.3)
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_toggle_fullscreen(move || {
                ctrl_c.with_host_window(&ctx, |win| {
                    let want = !win.is_fullscreen();
                    let fs = win_chrome::set_fullscreen_safe(win, want);
                    if let Ok(mut ck) = ctrl_c.clock.lock() {
                        ck.last_cursor_move = Instant::now();
                    }
                    if let Some(ov) = ctrl_c.overlay.upgrade() {
                        win_chrome::set_overlay_cursor_hidden(ov.window(), false);
                        ov.set_is_fullscreen(fs);
                        ov.set_is_maximized(win_chrome::is_maximized(win));
                        win_chrome::focus_window(ov.window());
                        ov.invoke_focus_player();
                    }
                });
            });
        }

        // 播放页窗口拖拽与最小化 / 最大化 / 关闭（代理到宿主窗口，覆盖窗通过 WM_WINDOWPOSCHANGED 锁步跟随）
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_window_drag(move || {
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    ctrl_c.with_host_window(&ctx, |win| {
                        if !win.is_fullscreen() {
                            win_chrome::begin_drag_from_overlay(win, ov.window());
                        }
                    });
                }
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_window_minimize(move || {
                ctrl_c.with_host_window(&ctx, |win| {
                    win_chrome::minimize(win);
                });
            });
        }
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_window_toggle_maximize(move || {
                ctrl_c.with_host_window(&ctx, |win| {
                    if win.is_fullscreen() {
                        let fs = win_chrome::set_fullscreen_safe(win, false);
                        if let Some(ov) = ctrl_c.overlay.upgrade() {
                            ov.set_is_fullscreen(fs);
                            ov.set_is_maximized(win_chrome::is_maximized(win));
                        }
                        return;
                    }
                    let maxed = win_chrome::toggle_maximize(win);
                    if let Some(ui) = ctx.ui.upgrade() {
                        ui.set_is_maximized(maxed);
                    }
                    if let Some(ov) = ctrl_c.overlay.upgrade() {
                        ov.set_is_maximized(maxed);
                    }
                });
            });
        }
        // 播放页右上角退出键：仅退出播放回到主界面（独立播放窗则关闭该播放窗）
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_window_close(move || {
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    ov.set_drawer_tab("".into());
                }
                ctrl_c.stop(&ctx);
            });
        }

        // 左上角返回箭头：退出播放（独立播放窗则关闭该播放窗）
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_exit_player(move || {
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    ov.set_drawer_tab("".into());
                }
                ctrl_c.stop(&ctx);
            });
        }

        // Esc 分级返回(面板 -> 全屏 -> 退出播放)
        {
            let ctx = ctx.clone();
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_close_player(move || {
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    if !ov.get_drawer_tab().is_empty() {
                        // 走统一关抽屉通路，确保同步清掉 drawer_open / skip_editing_open 并归还焦点
                        ov.invoke_open_drawer("".into());
                        return;
                    }
                }
                let exited_fs = ctrl_c
                    .with_host_window(&ctx, |win| {
                        if win.is_fullscreen() {
                            let fs = win_chrome::set_fullscreen_safe(win, false);
                            let is_max = win_chrome::is_maximized(win);
                            if let Some(ov) = ctrl_c.overlay.upgrade() {
                                ov.set_is_fullscreen(fs);
                                ov.set_is_maximized(is_max);
                                win_chrome::focus_window(ov.window());
                                ov.invoke_focus_player();
                            }
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if exited_fs {
                    return;
                }
                ctrl_c.stop(&ctx);
            });
        }

        {
            let ctrl_c = Arc::clone(&ctrl);
            let last_activity = std::cell::Cell::new(None::<Instant>);
            overlay.on_pointer_activity(move || {
                let now = Instant::now();
                // 节流至 ~40Hz：避免 500–1000Hz 高回报率鼠标在播放页滑动时高频抢锁与触发 Win32 热区查询；
                // 光标自动隐藏阈值 2.2s 远大于 25ms，故静止后首次移动始终立即放行。
                if let Some(prev) = last_activity.get() {
                    if now.duration_since(prev) < Duration::from_millis(25) {
                        return;
                    }
                }
                last_activity.set(Some(now));
                let (want_top, want_bottom, want_cursor_hidden) = ctrl_c.refresh_cursor_hover_zones();
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    if ov.get_top_bar_visible() != want_top {
                        ov.set_top_bar_visible(want_top);
                    }
                    if ov.get_bottom_bar_visible() != want_bottom {
                        ov.set_bottom_bar_visible(want_bottom);
                    }
                    if !want_cursor_hidden {
                        win_chrome::set_overlay_cursor_hidden(ov.window(), false);
                    }
                }
            });
        }
        {
            let ctrl_c = Arc::clone(&ctrl);
            overlay.on_set_seek_dragging(move |dragging| {
                let (want_top, want_bottom, final_seek) = {
                    let mut ck = ctrl_c.clock.lock().unwrap();
                    let was_dragging = ck.seek_dragging;
                    ck.seek_dragging = dragging;
                    if dragging {
                        ck.last_bottom_hover = Some(Instant::now());
                    }
                    let send_pos = if was_dragging && !dragging && ck.duration > 0.0 {
                        ck.last_seek_sent = Some(Instant::now());
                        Some(ck.base_pos)
                    } else {
                        None
                    };
                    let (wt, wb) = compute_osd_visibility(&ck, Instant::now());
                    (wt, wb, send_pos)
                };
                if let Some(ov) = ctrl_c.overlay.upgrade() {
                    ov.set_top_bar_visible(want_top);
                    ov.set_bottom_bar_visible(want_bottom);
                }
                if let Some(pos) = final_seek {
                    enqueue_abs_seek(pos);
                }
            });
        }

        // 订阅 4Hz player.status(含缓冲速度 & 播完自动上报总时长与连播) 以及 player.interpReverted
        {
            let ctrl_c = Arc::clone(&ctrl);
            let ctx_sub = ctx.clone();
            let last_paused_snap: std::sync::Mutex<
                Option<(String, u32, u32, u32, Option<u32>, String, String, String, String)>,
            > = std::sync::Mutex::new(None);
            ctx.core.subscribe(move |ev| {
                if ev.name == "player.interpReverted" {
                    let note = str_field(&ev.data, "note");
                    if !note.is_empty() {
                        ctx_sub.toast(note, true);
                    }
                    ctrl_c.refresh_interp_levels(&ctx_sub);
                    return;
                }
                if ev.name == "player.translateProgress" {
                    ctrl_c.apply_ai_translate_status(&ev.data);
                    let state = str_field(&ev.data, "state");
                    let sub_id = ev.data.get("sub_id").and_then(Value::as_i64).unwrap_or(0);
                    if sub_id > 0 || state == "done" {
                        let c2 = ctx_sub.clone();
                        let ctrl2 = Arc::clone(&ctrl_c);
                        std::thread::spawn(move || ctrl2.refresh_tracks(&c2));
                    }
                    return;
                }
                if ev.name == "player.asrProgress" {
                    ctrl_c.apply_asr_status(&ev.data);
                    let state = str_field(&ev.data, "state");
                    let sub_id = ev.data.get("sub_id").and_then(Value::as_i64).unwrap_or(0);
                    if sub_id > 0 || state == "done" {
                        let c2 = ctx_sub.clone();
                        let ctrl2 = Arc::clone(&ctrl_c);
                        std::thread::spawn(move || ctrl2.refresh_tracks(&c2));
                    }
                    return;
                }
                if ev.name == "player.sleepTimer" {
                    let kind = str_field(&ev.data, "event");
                    let mode = str_field(&ev.data, "mode");
                    let rem = ev
                        .data
                        .get("remaining_secs")
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    let eff_mode = if kind == "triggered" {
                        "off".to_string()
                    } else {
                        mode.clone()
                    };
                    let txt = if eff_mode == "episode" {
                        "播完本集".to_string()
                    } else if rem > 0 {
                        format!("{:02}:{:02}", rem / 60, rem % 60)
                    } else {
                        "关".to_string()
                    };
                    {
                        let mut ck = ctrl_c.clock.lock().unwrap();
                        ck.sleep_timer_mode = eff_mode.clone();
                        ck.sleep_timer_deadline = if rem > 0 && eff_mode != "off" && eff_mode != "episode" {
                            Some(Instant::now() + Duration::from_secs(rem as u64))
                        } else {
                            None
                        };
                    }
                    let ov_w = ctrl_c.overlay.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ov) = ov_w.upgrade() {
                            ov.set_sleep_timer_mode(eff_mode.into());
                            ov.set_sleep_timer_text(txt.into());
                        }
                    });
                    if kind == "triggered" {
                        ctx_sub.toast("睡眠定时已到，已自动暂停", false);
                    }
                    return;
                }
                if ev.name != "player.status" {
                    return;
                }
                if !ctrl_c.playing.load(Ordering::Acquire) {
                    return;
                }
                let pos = ev.data.get("position").and_then(Value::as_f64).unwrap_or(0.0);
                let dur_raw = ev.data.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
                let paused = ev.data.get("paused").and_then(Value::as_bool).unwrap_or(false);
                let eof = ev.data.get("eof").and_then(Value::as_bool).unwrap_or(false);
                let buffered = ev.data.get("buffered").and_then(Value::as_f64).unwrap_or(0.0);
                let vol_opt = ev.data.get("volume").and_then(Value::as_f64);
                let speed_bps = ev
                    .data
                    .get("cache_speed")
                    .or_else(|| ev.data.get("net_speed"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                // UI_PC.md §8.2: 缓冲速度 0 或负数 -> 什么都不画
                let net_text = if speed_bps >= 1_048_576.0 {
                    format!("{:.1} MB/s", speed_bps / 1_048_576.0)
                } else if speed_bps >= 1024.0 {
                    format!("{:.0} KB/s", speed_bps / 1024.0)
                } else {
                    String::new()
                };

                let has_next_ep = {
                    let act = ctrl_c.active_item.read().unwrap();
                    act.sibling_ids
                        .iter()
                        .position(|id| id == &act.item_id)
                        .and_then(|p| act.sibling_ids.get(p + 1))
                        .is_some()
                };
                let cur_item_id = ctrl_c.active_item.read().unwrap().item_id.clone();

                let (dur, skip_label, auto_action, need_reload_chapters, dur_unlocked, should_finish, cur_speed, is_seek_dragging) = {
                    let mut ck = ctrl_c.clock.lock().unwrap();
                    let prev_dur = ck.duration;
                    // UI_PC.md §8.4: 不许用 0 盖掉已知时长
                    if dur_raw > 0.0 {
                        ck.duration = dur_raw;
                    }
                    let eff_dur = ck.duration;
                    let unlocked = prev_dur <= 1.0 && eff_dur > 1.0;
                    let dragging = ck.seek_dragging;
                    if !dragging {
                        ck.base_pos = pos;
                        ck.updated_at = Instant::now();
                    }
                    ck.paused = paused;

                    // 若起播时 Emby/UHD 未返回片长，mpv 探出真实片长后补拉一次章节以准确换算相对片尾
                    let reload_ch = eff_dur > 10.0 && ck.chapters_loaded_dur <= 1.0 && !cur_item_id.is_empty();
                    if reload_ch {
                        ck.chapters_loaded_dur = eff_dur;
                    }

                    let (action, mut skip) = decide_skip_action(pos, eff_dur, ck.intro_range, ck.outro_range, has_next_ep);
                    let mut fire_auto: Option<SkipAction> = None;

                    if ck.skip_auto && !paused && !ck.skip_editing_open {
                        match action {
                            Some(SkipAction::SeekIntro(s, e)) if !ck.intro_auto_skipped && pos < e - 1.0 => {
                                ck.intro_auto_skipped = true;
                                fire_auto = Some(SkipAction::SeekIntro(s, e));
                                skip.clear();
                            }
                            Some(SkipAction::SeekOutroPreview(s, e)) if !ck.outro_auto_skipped && pos < e - 1.0 => {
                                ck.outro_auto_skipped = true;
                                fire_auto = Some(SkipAction::SeekOutroPreview(s, e));
                                skip.clear();
                            }
                            Some(SkipAction::NextEpisodeOutro) if !ck.outro_auto_skipped => {
                                ck.outro_auto_skipped = true;
                                fire_auto = Some(SkipAction::NextEpisodeOutro);
                                skip.clear();
                            }
                            _ => {}
                        }
                    }

                    let fire_eof = eof && !ck.eof_handled && eff_dur > 10.0;
                    if fire_eof {
                        ck.eof_handled = true;
                    }
                    (eff_dur, skip, fire_auto, reload_ch, unlocked, fire_eof, ck.speed, dragging)
                };

                if need_reload_chapters {
                    let c_ch = ctx_sub.clone();
                    let ctrl_ch = Arc::clone(&ctrl_c);
                    let id_ch = cur_item_id.clone();
                    std::thread::spawn(move || {
                        ctrl_ch.load_chapters(&c_ch, &id_ch, dur);
                    });
                }

                if let Some(act) = auto_action {
                    ctrl_c.perform_skip_action(&ctx_sub, act, true);
                }

                if should_finish {
                    let _ = (pos, paused, cur_speed);
                }

                let time_text = format!("{} / {}", fmt_time(pos), fmt_time(dur));
                // #67: 实时同步防待机状态（播放中防息屏，暂停即恢复系统电源策略）
                win_chrome::set_keep_awake(win_chrome::should_keep_awake(true, paused));
                let sync_vol = vol_opt.filter(|_| {
                    ctrl_c
                        .clock
                        .lock()
                        .ok()
                        .and_then(|ck| ck.volume_set_at)
                        .map(|t| t.elapsed() >= Duration::from_millis(600))
                        .unwrap_or(true)
                });
                let (smode, stxt) = {
                    let ck = ctrl_c.clock.lock().unwrap();
                    let txt = match ck.sleep_timer_mode.as_str() {
                        "episode" => "播完本集".to_string(),
                        "15" | "30" | "60" => ck
                            .sleep_timer_deadline
                            .map(|dl| {
                                let s = dl.saturating_duration_since(Instant::now()).as_secs();
                                format!("{:02}:{:02}", s / 60, s % 60)
                            })
                            .unwrap_or_else(|| "00:00".to_string()),
                        _ => "关".to_string(),
                    };
                    (ck.sleep_timer_mode.clone(), txt)
                };
                let skip_ui_push = if paused && !dur_unlocked && !is_seek_dragging {
                    let snap = (
                        cur_item_id.clone(),
                        (pos as f32).to_bits(),
                        (dur as f32).to_bits(),
                        (buffered as f32).to_bits(),
                        sync_vol.map(|v| (v as f32).to_bits()),
                        net_text.clone(),
                        skip_label.clone(),
                        smode.clone(),
                        stxt.clone(),
                    );
                    let mut guard = last_paused_snap.lock().unwrap();
                    if guard.as_ref() == Some(&snap) {
                        true
                    } else {
                        *guard = Some(snap);
                        false
                    }
                } else {
                    if let Ok(mut guard) = last_paused_snap.lock() {
                        *guard = None;
                    }
                    false
                };
                if !skip_ui_push {
                    let ov_weak = ctrl_c.overlay.clone();
                    let ctrl_sync = Arc::clone(&ctrl_c);
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ov) = ov_weak.upgrade() {
                            let show_progress = ov.get_bottom_bar_visible() || ov.get_seek_hud_visible();
                            if show_progress {
                                if !is_seek_dragging {
                                    ov.set_position_secs(pos as f32);
                                    ov.set_time_text(time_text.into());
                                }
                                if (ov.get_buffered_secs() - buffered as f32).abs() > 0.25 {
                                    ov.set_buffered_secs(buffered as f32);
                                }
                            }
                            if (ov.get_duration_secs() - dur as f32).abs() > 0.25 {
                                ov.set_duration_secs(dur as f32);
                            }
                            if ov.get_paused() != paused {
                                ov.set_paused(paused);
                            }
                            if let Some(v) = sync_vol {
                                if (ov.get_volume() - v as f32).abs() > 0.25 {
                                    ov.set_volume(v as f32);
                                }
                            }
                            if ov.get_top_bar_visible() && ov.get_net_speed_text().as_str() != net_text {
                                ov.set_net_speed_text(net_text.into());
                            }
                            if ov.get_skip_prompt_text().as_str() != skip_label {
                                ov.set_skip_prompt_text(skip_label.into());
                            }
                            if dur_unlocked {
                                ctrl_sync.sync_skip_ui_to_overlay(&ov);
                            }
                            if ov.get_sleep_timer_mode().as_str() != smode {
                                ov.set_sleep_timer_mode(smode.into());
                            }
                            if ov.get_sleep_timer_text().as_str() != stxt {
                                ov.set_sleep_timer_text(stxt.into());
                            }
                        }
                    });
                }

                // UI_PC.md §8.4: 播完收尾传总时长(不是差零点几秒的当前位置) + 自动连播下一集
                if should_finish {
                    let c_eof = ctx_sub.clone();
                    let ctrl_eof = Arc::clone(&ctrl_c);
                    std::thread::spawn(move || {
                        let (is_source, source_next, cur_id, next_id) = {
                            let act = ctrl_eof.active_item.read().unwrap();
                            if !act.source_entry_id.is_empty() {
                                let ns = act
                                    .source_siblings
                                    .iter()
                                    .position(|s| s.id == act.source_entry_id)
                                    .and_then(|p| act.source_siblings.get(p + 1).cloned())
                                    .map(|sib| {
                                        (
                                            act.source_server_id.clone(),
                                            sib,
                                            act.source_quality_id.clone(),
                                            act.source_siblings.clone(),
                                        )
                                    });
                                (true, ns, String::new(), None)
                            } else {
                                let nid = act
                                    .sibling_ids
                                    .iter()
                                    .position(|id| id == &act.item_id)
                                    .and_then(|p| act.sibling_ids.get(p + 1).cloned());
                                (false, None, act.item_id.clone(), nid)
                            }
                        };
                        if is_source {
                            ctrl_eof.save_current_source_progress(&c_eof, true);
                        } else {
                            ctrl_eof.record_current_sync_item(dur, dur, true);
                            let _ = c_eof.core.emby_report_progress(json!({
                                "pos": dur,
                                "paused": true,
                            }));
                            if !cur_id.is_empty() {
                                if let Some(sess) = c_eof.current_session() {
                                    let _ = c_eof.core.emby_set_played(sess.to_args_with(json!({
                                        "item_id": cur_id,
                                        "played": true,
                                    })));
                                }
                            }
                        }
                        let stop_after_ep = {
                            let mut ck = ctrl_eof.clock.lock().unwrap();
                            if ck.sleep_timer_mode == "episode" {
                                ck.sleep_timer_mode = "off".into();
                                ck.sleep_timer_deadline = None;
                                true
                            } else {
                                false
                            }
                        };
                        if stop_after_ep {
                            let _ = c_eof.core.player_set_pause(json!({ "paused": true }));
                            let _ = c_eof.core.player_set_sleep_timer(json!({ "mode": "off" }));
                            let ov_w = ctrl_eof.overlay.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(ov) = ov_w.upgrade() {
                                    ov.set_sleep_timer_mode("off".into());
                                    ov.set_sleep_timer_text("关".into());
                                }
                            });
                            c_eof.toast("睡眠定时：本集已播完，已停止连播", false);
                        } else if let Some((srv_id, sib, qid, sibs)) = source_next {
                            let c2 = c_eof.clone();
                            let ctrl2 = Arc::clone(&ctrl_eof);
                            let _ = slint::invoke_from_event_loop(move || {
                                ctrl2.play_source_entry_at(&c2, srv_id, sib.id, sib.name, sib.raw, qid, sibs, Some(0.0));
                            });
                        } else if let Some(nid) = next_id {
                            let c2 = c_eof.clone();
                            let ctrl2 = Arc::clone(&ctrl_eof);
                            let _ = slint::invoke_from_event_loop(move || {
                                ctrl2.play_item(&c2, nid);
                            });
                        }
                    });
                }
            });
        }

        ctrl
    }

    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Acquire)
    }

    fn schedule_danmaku_style_commit(self: &Arc<Self>, ctx: &AppCtx, key: String, val: Value) {
        if let Ok(mut pending) = self.dm_style_pending.lock() {
            pending.insert(key, val);
        }
        let ticket = self.dm_style_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let c = ctx.clone();
        let ctrl_c = Arc::clone(self);
        slint::Timer::single_shot(Duration::from_millis(80), move || {
            if ctrl_c.dm_style_seq.load(Ordering::SeqCst) != ticket {
                return;
            }
            let payload = ctrl_c
                .dm_style_pending
                .lock()
                .ok()
                .map(|mut g| std::mem::take(&mut *g))
                .unwrap_or_default();
            if payload.is_empty() {
                return;
            }
            std::thread::spawn(move || {
                let _ = c.core.player_set_danmaku_style(Value::Object(payload));
                ctrl_c.relayout_danmaku(&c);
            });
        });
    }

    /// 播放态统一快捷键分发（支持用户自定义改键 + 主窗/浮层双窗口兜底 + 中文输入法全角标点）。
    pub fn dispatch_shortcut_key(
        &self,
        ctx: &AppCtx,
        text: &str,
        ctrl: bool,
        alt: bool,
        shift: bool,
        meta: bool,
    ) -> bool {
        let Some(combo) = crate::shortcuts::combo_from_slint_key(text, ctrl, alt, shift, meta) else {
            return false;
        };
        let Some(ov) = self.overlay.upgrade() else {
            return false;
        };

        if combo == "escape" {
            ov.invoke_close_player();
            return true;
        }
        if combo == "tab" || combo == "i" {
            ov.invoke_toggle_stats();
            return true;
        }

        let cmd = ctx
            .shortcuts
            .read()
            .ok()
            .and_then(|reg| reg.resolve_command("player", &combo));

        let Some(cmd) = cmd else {
            return false;
        };

        let toggle_drawer = |tab: &str| {
            let next = if ov.get_drawer_tab().as_str() == tab {
                ""
            } else {
                tab
            };
            ov.invoke_open_drawer(next.into());
        };

        match cmd {
            "player.pause" | "player.pause_alt" => ov.invoke_toggle_pause(),
            "player.seek_back" => ov.invoke_seek_relative(-10.0),
            "player.seek_fwd" => ov.invoke_seek_relative(10.0),
            "player.seek_back_long" => ov.invoke_seek_relative(-60.0),
            "player.seek_fwd_long" => ov.invoke_seek_relative(60.0),
            "player.vol_up" => ov.invoke_set_volume(ov.get_volume() + 5.0),
            "player.vol_down" => ov.invoke_set_volume(ov.get_volume() - 5.0),
            "player.mute" => ov.invoke_toggle_mute(),
            "player.fullscreen" => ov.invoke_toggle_fullscreen(),
            "player.prev_ep" => ov.invoke_step_episode(-1),
            "player.next_ep" => ov.invoke_step_episode(1),
            "player.skip_segment" => ov.invoke_trigger_skip_prompt(),
            "player.speed_down" => ov.invoke_set_speed((ov.get_speed() - 0.25).max(0.25)),
            "player.speed_up" => ov.invoke_set_speed((ov.get_speed() + 0.25).min(4.0)),
            "player.speed_reset" => ov.invoke_set_speed(1.0),
            "player.screenshot" => ov.invoke_take_screenshot(),
            "player.copy_time" => ov.invoke_copy_current_time(),
            "player.danmaku" => ov.invoke_toggle_danmaku(),
            "panel.episodes" => toggle_drawer("episodes"),
            "panel.audio" => toggle_drawer("audio"),
            "panel.sub" => toggle_drawer("subtitle"),
            "panel.danmaku" => toggle_drawer("danmaku"),
            "panel.quality" => toggle_drawer("quality"),
            "panel.lines" => toggle_drawer("lines"),
            "panel.versions" => toggle_drawer("versions"),
            "panel.speed" => toggle_drawer("speed"),
            "panel.more" => toggle_drawer("more"),
            _ => return false,
        }
        true
    }

    pub fn play_item(self: &Arc<Self>, ctx: &AppCtx, item_id: String) {
        self.play_item_with_target(ctx, item_id, 0.0, PlayTarget::Default);
    }

    pub fn play_item_with_mode(self: &Arc<Self>, ctx: &AppCtx, item_id: String, use_external: bool) {
        self.play_item_with_target(
            ctx,
            item_id,
            0.0,
            if use_external {
                PlayTarget::External
            } else {
                PlayTarget::Internal
            },
        );
    }

    pub fn play_item_at(self: &Arc<Self>, ctx: &AppCtx, item_id: String, resume_override: f64) {
        self.play_item_with_target(ctx, item_id, resume_override, PlayTarget::Default);
    }

    pub fn play_item_internal_at(self: &Arc<Self>, ctx: &AppCtx, item_id: String, resume_override: f64) {
        self.play_item_with_target(ctx, item_id, resume_override, PlayTarget::Internal);
    }

    fn play_item_with_target(
        self: &Arc<Self>,
        ctx: &AppCtx,
        item_id: String,
        resume_override: f64,
        target: PlayTarget,
    ) {
        let Some(sess) = ctx.current_session() else {
            ctx.toast("请先连接媒体服务器", true);
            return;
        };
        let ms_id = ctx
            .selected_media_source_id
            .read()
            .map(|s| s.clone())
            .unwrap_or_default();

        // UI_PC.md §8.4: 外部播放器必须在调 player.play 之前判断(杜绝双播放器同时出声!)
        // 直接从 MainWindow 已同步属性读取外部播放器偏好，不在 UI 线程同步阻塞 Go IPC。
        if target != PlayTarget::Internal && !self.is_standalone() {
            if let Some(ui) = ctx.ui.upgrade() {
                let ext = ui.get_pref_external_player().to_string();
                let ext_default = ui.get_pref_external_player_default();
                let want_ext = match target {
                    PlayTarget::External => true,
                    PlayTarget::Default => ext_default && !ext.trim().is_empty(),
                    PlayTarget::Internal => false,
                };
                if want_ext {
                    if ext.trim().is_empty() {
                        ctx.toast("尚未配置外部播放器，请先在「设置 → 播放」指定程序路径", true);
                        return;
                    }
                    let c = ctx.clone();
                    let sess_c = sess.clone();
                    let iid = item_id.clone();
                    let ms = ms_id.clone();
                    std::thread::spawn(move || {
                        let mut payload = json!({
                            "item_id": iid,
                            "resume_secs": resume_override,
                            "engine": ext,
                        });
                        if !ms.is_empty() {
                            payload["media_source_id"] = json!(ms);
                        }
                        match c.core.player_play_external(sess_c.to_args_with(payload)) {
                            Ok(_) => c.toast("已调用外部播放器打开影片", false),
                            Err(e) => c.toast(e.advice(), true),
                        }
                    });
                    return;
                }
            }
        }

        if !self.is_standalone() {
            let mut spec = PlayerLaunchSpec::from_ctx(ctx, "item");
            spec.item_id = item_id;
            spec.resume_override = resume_override;
            if let Err(e) = spawn_player_window(ctx, &spec) {
                ctx.toast(format!("打开独立播放窗口失败: {e}"), true);
            }
            return;
        }

        let Some((parent_hwnd, bind_handle)) = self.prepare_surface(ctx) else {
            return;
        };
        // 仅当详情页预选轨道与当前播放 item_id 匹配时消费并立刻清空，绝不串台污染下一部片
        let matches_detail_item = ctx
            .selected_tracks_for_item
            .read()
            .map(|id| *id == item_id)
            .unwrap_or(false);
        let pre_audio = if matches_detail_item {
            ctx.selected_audio_index.write().ok().and_then(|mut g| g.take())
        } else {
            None
        };
        let pre_sub = if matches_detail_item {
            ctx.selected_sub_index.write().ok().and_then(|mut g| g.take())
        } else {
            None
        };

        {
            let mut act = self.active_item.write().unwrap();
            act.item_id = item_id.clone();
            act.server = sess.server.clone();
            act.series_id.clear();
            act.season_id.clear();
            act.local_path.clear();
        }

        // 并发线 A：立即拉取条目详情并补齐标题、章节、选集抽屉与弹幕，绝不阻塞 player_play 首帧起播
        {
            let ctx_meta = ctx.clone();
            let ctrl_meta = Arc::clone(self);
            let sess_meta = sess.clone();
            let item_meta = item_id.clone();
            std::thread::spawn(move || {
                let Ok(detail) = ctx_meta
                    .core
                    .emby_item_detail(sess_meta.to_args_with(json!({ "item_id": item_meta })))
                else {
                    return;
                };
                // 若用户在详情返回前已切换下一集/停播，放弃陈旧元数据写入
                let still_same = ctrl_meta
                    .active_item
                    .read()
                    .map(|a| a.item_id == item_meta)
                    .unwrap_or(false);
                if !still_same {
                    return;
                }

                let mut dm_alt_titles: Vec<String> = Vec::new();
                let mut dm_season_no: Option<i64> = None;
                let mut dm_episode_no: Option<i64> = None;
                let mut dm_genres: Vec<String> = Vec::new();
                let mut movie_parts: Vec<Value> = Vec::new();

                if let Some(parts) = detail
                    .get("additional_parts")
                    .and_then(Value::as_array)
                    .filter(|a| a.len() > 1)
                {
                    movie_parts = parts.clone();
                }
                let name = str_field(&detail, "name");
                let series = str_field(&detail, "series_name");
                let raw_type = str_field(&detail, "type_");
                let orig_title = str_field(&detail, "original_title");
                let dm_file_name = str_field(&detail, "file_name");
                let series_id = str_field(&detail, "series_id");
                let season_id = str_field(&detail, "season_id");
                let runtime_secs = detail
                    .get("runtime_secs")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                // 仅 Episode 传 season_no / episode_no，电影明确不传避免误匹配为 E1 (同 Rodel #484)
                if raw_type == "Episode" {
                    dm_season_no = detail.get("season_no").and_then(Value::as_i64);
                    dm_episode_no = detail.get("episode_no").and_then(Value::as_i64);
                }
                let dm_bgm_id = detail.get("bgm_id").and_then(Value::as_i64).filter(|n| *n > 0);
                if let Some(gs) = detail.get("genres").and_then(Value::as_array) {
                    dm_genres.extend(gs.iter().filter_map(Value::as_str).map(String::from));
                }
                if let Some(ts) = detail.get("tags").and_then(Value::as_array) {
                    dm_genres.extend(ts.iter().filter_map(Value::as_str).map(String::from));
                }
                if !orig_title.is_empty() && orig_title != name && orig_title != series {
                    dm_alt_titles.push(orig_title);
                }
                let (title, sub) = if series.is_empty() {
                    (name.clone(), String::new())
                } else {
                    (series.clone(), name.clone())
                };
                let dm_title = if series.is_empty() {
                    name
                } else {
                    if !name.is_empty() && name != series {
                        dm_alt_titles.push(name);
                    }
                    series
                };

                {
                    let mut act = ctrl_meta.active_item.write().unwrap();
                    if act.item_id == item_meta {
                        act.series_id = series_id.clone();
                        act.season_id = season_id.clone();
                    }
                }

                let ov_weak = ctrl_meta.overlay.clone();
                let host_weak = ctrl_meta.host_ui.clone();
                let dm_query_default = dm_title.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(hw) = host_weak.as_ref().and_then(|w| w.upgrade()) {
                        let win_t = if sub.is_empty() {
                            title.clone()
                        } else {
                            format!("{title} · {sub}")
                        };
                        hw.set_window_title(win_t.into());
                    }
                    if let Some(ov) = ov_weak.upgrade() {
                        ov.set_media_title(title.into());
                        ov.set_media_subtitle(sub.into());
                        if !dm_query_default.is_empty() {
                            ov.set_dm_search_input(dm_query_default.into());
                        }
                    }
                });

                // 章节与片头片尾 / 选集抽屉 / 弹幕各自并行拉取，不再互相阻塞
                {
                    let c_ch = ctx_meta.clone();
                    let ctrl_ch = Arc::clone(&ctrl_meta);
                    let id_ch = item_meta.clone();
                    std::thread::spawn(move || {
                        ctrl_ch.load_chapters(&c_ch, &id_ch, runtime_secs);
                    });
                }
                if !season_id.is_empty() || !series_id.is_empty() {
                    let target_parent = if !season_id.is_empty() {
                        season_id
                    } else {
                        series_id
                    };
                    ctrl_meta.load_episode_drawer(&ctx_meta, &sess_meta, &target_parent, &item_meta);
                } else if movie_parts.len() > 1 {
                    // #68: 多 CD 电影装入分段队列，支持选段播放与 CD1 播完自动连播 CD2
                    ctrl_meta.load_parts_drawer(&ctx_meta, &sess_meta, &movie_parts, &item_meta);
                } else {
                    ctrl_meta.clear_episode_drawer();
                }

                if !dm_title.is_empty() {
                    let mut input = json!({ "title": dm_title });
                    if !dm_alt_titles.is_empty() {
                        input["alt_titles"] = json!(dm_alt_titles);
                    }
                    if !dm_file_name.is_empty() {
                        input["file_name"] = json!(dm_file_name);
                    }
                    if let Some(sn) = dm_season_no {
                        input["season_no"] = json!(sn);
                    }
                    if let Some(en) = dm_episode_no {
                        input["episode_no"] = json!(en);
                    }
                    if runtime_secs > 1.0 {
                        input["duration_secs"] = json!(runtime_secs);
                    }
                    if !dm_genres.is_empty() {
                        input["genres"] = json!(dm_genres);
                    }
                    if let Some(bgm) = dm_bgm_id {
                        input["bgm_id"] = json!(bgm);
                    }
                    if let Ok(items) = ctx_meta
                        .core
                        .danmaku_auto_load(json!({ "input": input }))
                    {
                        let still_now = ctrl_meta
                            .active_item
                            .read()
                            .map(|a| a.item_id == item_meta)
                            .unwrap_or(false);
                        if still_now {
                            ctrl_meta.apply_danmaku_items(&ctx_meta, items);
                        }
                    }
                }
            });
        }

        // 并发线 B（起播关键路径）：先等 set_surface 绑定完成再发 player_play，杜绝 --wid 竞态黑屏
        let ctx_bg = ctx.clone();
        let ctrl_bg = Arc::clone(self);
        std::thread::spawn(move || {
            if let Some(h) = bind_handle {
                let _ = h.join();
            }
            let mut play_args = json!({
                "item_id": item_id,
                "resume_secs": resume_override,
            });
            if !ms_id.is_empty() {
                play_args["media_source_id"] = json!(ms_id);
            }
            let play_res = match ctx_bg.core.player_play(sess.to_args_with(play_args)) {
                Ok(v) => v,
                Err(e) => {
                    let is_current = ctrl_bg
                        .active_item
                        .read()
                        .map(|a| a.item_id == item_id)
                        .unwrap_or(true);
                    if !is_current {
                        return;
                    }
                    let msg = e.advice();
                    if let Ok(mut g) = ctrl_bg.pending_error_toast.lock() {
                        *g = Some(msg.clone());
                    }
                    ctx_bg.toast(msg, true);
                    let ctx_exit = ctx_bg.clone();
                    let ctrl_exit = Arc::clone(&ctrl_bg);
                    let _ = slint::invoke_from_event_loop(move || {
                        ctrl_exit.stop(&ctx_exit);
                    });
                    return;
                }
            };

            // 若本次起播恢复了 >15s 的历史进度，在左下角弹出轻盈微胶囊并提供一键「从头播放」
            let actual_resume = play_res
                .get("resume_secs")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            if actual_resume > 15.0 {
                ctrl_bg.show_resume_prompt(actual_resume);
            }

            let persisted_aspect = load_persisted_aspect(&ctx_bg.data_dir);
            if persisted_aspect != "auto" {
                apply_aspect_ratio(&ctx_bg, &persisted_aspect);
            }
            ctrl_bg.load_versions(&ctx_bg, &sess, &item_id, &ms_id);

            std::thread::sleep(Duration::from_millis(450));
            ctrl_bg.refresh_tracks(&ctx_bg);
            if let Some(aid) = pre_audio {
                let _ = ctx_bg.core.player_set_track(json!({ "kind": "audio", "id": aid }));
                ctrl_bg.refresh_tracks(&ctx_bg);
            }
            if let Some(sid) = pre_sub {
                let _ = ctx_bg.core.player_set_track(json!({ "kind": "sub", "id": sid }));
                ctrl_bg.refresh_tracks(&ctx_bg);
            } else {
                // 若未在详情页显式覆写，则自动还原该季/剧记住的手动音轨/主字幕/第二字幕选择
                ctrl_bg.apply_remembered_season_tracks(&ctx_bg);
            }
            let _ = parent_hwnd;
        });
    }

    /// 播放已下载离线条目(UI_PC.md §7.9: 走核心层 player.playLocal, 进度同步服务器与本地)。
    pub fn play_downloaded(self: &Arc<Self>, ctx: &AppCtx, download_id: String) {
        if !self.is_standalone() {
            let mut spec = PlayerLaunchSpec::from_ctx(ctx, "downloaded");
            spec.download_id = download_id;
            if let Err(e) = spawn_player_window(ctx, &spec) {
                ctx.toast(format!("打开独立播放窗口失败: {e}"), true);
            }
            return;
        }
        let Some((_, bind_handle)) = self.prepare_surface(ctx) else {
            return;
        };
        let ctx_bg = ctx.clone();
        let ctrl_bg = Arc::clone(self);
        std::thread::spawn(move || {
            if let Some(h) = bind_handle {
                let _ = h.join();
            }
            if let Err(e) = ctx_bg.core.player_play_local(json!({
                "id": download_id,
                "resume_secs": 0,
            })) {
                let msg = e.advice();
                if let Ok(mut g) = ctrl_bg.pending_error_toast.lock() {
                    *g = Some(msg.clone());
                }
                ctx_bg.toast(msg, true);
                let c2 = ctx_bg.clone();
                let ctrl2 = Arc::clone(&ctrl_bg);
                let _ = slint::invoke_from_event_loop(move || ctrl2.stop(&c2));
                return;
            }
            std::thread::sleep(Duration::from_millis(400));
            ctrl_bg.refresh_tracks(&ctx_bg);
        });
    }

    /// 统一处理拖入主窗口或播放浮层的文件（视频立即播 / 字幕即时挂载 / XML 本地弹幕即时加载）。
    pub fn handle_dropped_file(
        self: &Arc<Self>,
        ctx: &AppCtx,
        dropped: win_chrome::DroppedFile,
    ) {
        match dropped {
            win_chrome::DroppedFile::Video(path) => self.play_local_file(ctx, path),
            win_chrome::DroppedFile::Subtitle(path) => {
                if !self.playing.load(Ordering::Acquire) {
                    ctx.toast("请先播放视频后再拖入外挂字幕文件", true);
                    return;
                }
                let c = ctx.clone();
                let ctrl_bg = Arc::clone(self);
                let name = Path::new(&path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("外挂字幕")
                    .to_string();
                std::thread::spawn(move || match c.core.player_add_subtitle(json!({ "url": path })) {
                    Ok(_) => {
                        c.toast(format!("已拖入挂载字幕：{name}"), false);
                        ctrl_bg.refresh_tracks(&c);
                    }
                    Err(e) => c.toast(e.advice(), true),
                });
            }
            win_chrome::DroppedFile::Danmaku(path) => {
                if !self.playing.load(Ordering::Acquire) {
                    ctx.toast("请先播放视频后再拖入本地弹幕文件", true);
                    return;
                }
                let c = ctx.clone();
                let ctrl_bg = Arc::clone(self);
                let name = Path::new(&path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("本地弹幕")
                    .to_string();
                std::thread::spawn(move || match c.core.danmaku_load_local(json!({ "path": path })) {
                    Ok(items) => {
                        ctrl_bg.apply_danmaku_items(&c, items);
                        c.toast(format!("已拖入载入弹幕：{name}"), false);
                    }
                    Err(e) => c.toast(e.advice(), true),
                });
            }
        }
    }

    /// 播放本机任意视频文件(来自本地文件夹浏览或拖入窗口, UI_PC.md §5.6 & §7.7)。
    pub fn play_local_file(self: &Arc<Self>, ctx: &AppCtx, path: String) {
        if !win_chrome::is_allowed_video_path(&path) {
            ctx.toast("不支持的视频文件格式", true);
            return;
        }
        if !self.is_standalone() {
            let mut spec = PlayerLaunchSpec::from_ctx(ctx, "local_file");
            spec.local_path = path;
            if let Err(e) = spawn_player_window(ctx, &spec) {
                ctx.toast(format!("打开独立播放窗口失败: {e}"), true);
            }
            return;
        }
        let Some((_, bind_handle)) = self.prepare_surface(ctx) else {
            return;
        };
        let file_name = Path::new(&path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("本地视频")
            .to_string();
        let stem = Path::new(&path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&file_name)
            .to_string();
        let saved_resume = ctx.get_local_progress(&path);
        {
            let mut act = self.active_item.write().unwrap();
            act.item_id.clear();
            act.server.clear();
            act.series_id.clear();
            act.season_id.clear();
            act.sibling_ids.clear();
            act.local_path = path.clone();
        }
        let ov_weak = self.overlay.clone();
        let host_weak = self.host_ui.clone();
        let title_ui = file_name.clone();
        let dm_query_default = stem.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(hw) = host_weak.as_ref().and_then(|w| w.upgrade()) {
                hw.set_window_title(title_ui.clone().into());
            }
            if let Some(ov) = ov_weak.upgrade() {
                ov.set_media_title(title_ui.into());
                ov.set_media_subtitle("本地文件播放".into());
                if !dm_query_default.is_empty() {
                    ov.set_dm_search_input(dm_query_default.into());
                }
            }
        });
        let ctx_bg = ctx.clone();
        let ctrl_bg = Arc::clone(self);
        std::thread::spawn(move || {
            if let Some(h) = bind_handle {
                let _ = h.join();
            }
            if let Err(e) = ctx_bg.core.player_play_url(json!({
                "url": path,
                "title": file_name,
                "start_secs": saved_resume,
            })) {
                let msg = e.advice();
                if let Ok(mut g) = ctrl_bg.pending_error_toast.lock() {
                    *g = Some(msg.clone());
                }
                ctx_bg.toast(msg, true);
                let c2 = ctx_bg.clone();
                let ctrl2 = Arc::clone(&ctrl_bg);
                let _ = slint::invoke_from_event_loop(move || ctrl2.stop(&c2));
                return;
            }
            if saved_resume > 15.0 {
                ctrl_bg.show_resume_prompt(saved_resume);
            }
            std::thread::sleep(Duration::from_millis(400));
            ctrl_bg.refresh_tracks(&ctx_bg);
            // 本地视频也自动按文件名 + 文件大小尝试匹配弹幕
            let mut dm_in = json!({ "title": stem, "file_name": file_name });
            if let Ok(meta) = std::fs::metadata(&path) {
                dm_in["file_size"] = json!(meta.len() as i64);
            }
            if let Ok(items) = ctx_bg.core.danmaku_auto_load(json!({ "input": dm_in })) {
                ctrl_bg.apply_danmaku_items(&ctx_bg, items);
            }
        });
    }

    fn persist_source_history(&self, ctx: &AppCtx, pos: f64, dur: f64, finished: bool) {
        let info = self
            .active_item
            .read()
            .ok()
            .filter(|a| !a.source_entry_id.is_empty())
            .map(|a| {
                (
                    a.source_server_id.clone(),
                    a.source_entry_id.clone(),
                    a.source_entry_name.clone(),
                    a.source_dir_path.clone(),
                    a.source_entry_raw.clone(),
                )
            });
        let Some((srv_id, file_id, name, dir_path, raw)) = info else {
            return;
        };
        let is_done = finished || (dur > 60.0 && pos >= dur * 0.92);
        let mut payload = serde_json::Map::new();
        if !srv_id.is_empty() {
            payload.insert("server_id".into(), json!(srv_id));
        }
        payload.insert("source_kind".into(), json!("quark"));
        payload.insert("file_id".into(), json!(file_id));
        if !name.is_empty() {
            payload.insert("name".into(), json!(name));
        }
        if !dir_path.is_empty() {
            payload.insert("dir_path".into(), json!(dir_path));
        }
        payload.insert("pos_secs".into(), json!(pos.max(0.0)));
        if dur > 0.0 {
            payload.insert("dur_secs".into(), json!(dur));
        }
        payload.insert("finished".into(), json!(is_done));
        if !raw.is_null() {
            payload.insert("raw".into(), raw);
        }
        let _ = ctx.core.call("source.historySave", Value::Object(payload));
    }

    fn save_current_source_progress(&self, ctx: &AppCtx, finished: bool) {
        let local_key = self
            .active_item
            .read()
            .ok()
            .map(|a| a.local_path.clone())
            .unwrap_or_default();
        if local_key.is_empty() {
            return;
        }
        let (pos, dur) = {
            let ck = self.clock.lock().unwrap();
            (ck.base_pos, ck.duration)
        };
        let save_pos = if finished || (dur > 30.0 && pos / dur >= 0.92) {
            0.0
        } else {
            pos
        };
        ctx.save_local_progress(&local_key, save_pos);
        self.persist_source_history(ctx, pos, dur, finished);
    }

    /// 播放网盘/文件浏览源视频（夸克直链多线程预取 + 云端转码热切 + 同目录连播 + 本地断点续播）。
    pub fn play_source_entry_with_dir(
        self: &Arc<Self>,
        ctx: &AppCtx,
        server_id: String,
        entry_id: String,
        entry_name: String,
        entry_raw: Value,
        dir_path: String,
        quality_id: String,
        siblings: Vec<SourceSiblingSpec>,
    ) {
        if !self.is_standalone() {
            let mut spec = PlayerLaunchSpec::from_ctx(ctx, "source_entry");
            spec.source_server_id = server_id;
            spec.source_entry_id = entry_id;
            spec.source_entry_name = entry_name.clone();
            spec.source_entry_raw = entry_raw;
            spec.source_dir_path = dir_path;
            spec.source_quality_id = quality_id;
            spec.source_siblings = siblings;
            if let Some(ref mut lp) = spec.init_prefs {
                lp.initial_title = entry_name;
                lp.initial_subtitle = "夸克网盘".to_string();
            }
            if let Err(e) = spawn_player_window(ctx, &spec) {
                ctx.toast(format!("打开独立播放窗口失败: {e}"), true);
            }
            return;
        }
        if let Ok(mut act) = self.active_item.write() {
            act.source_dir_path = dir_path;
        }
        self.play_source_entry_at(ctx, server_id, entry_id, entry_name, entry_raw, quality_id, siblings, None);
    }

    pub fn play_source_entry_at(
        self: &Arc<Self>,
        ctx: &AppCtx,
        server_id: String,
        entry_id: String,
        entry_name: String,
        entry_raw: Value,
        quality_id: String,
        siblings: Vec<SourceSiblingSpec>,
        resume_override: Option<f64>,
    ) {
        let Some((_, bind_handle)) = self.prepare_surface(ctx) else {
            return;
        };
        let progress_key = format!("quark:{entry_id}");
        let resume_secs = resume_override.unwrap_or_else(|| ctx.get_local_progress(&progress_key));
        let stem = Path::new(&entry_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&entry_name)
            .to_string();

        {
            let mut ck = self.clock.lock().unwrap();
            ck.eof_handled = false;
        }
        {
            let mut act = self.active_item.write().unwrap();
            act.item_id.clear();
            act.server.clear();
            act.series_id.clear();
            act.season_id.clear();
            act.sibling_ids.clear();
            act.local_path = progress_key;
            act.source_server_id = server_id.clone();
            act.source_entry_id = entry_id.clone();
            act.source_entry_name = entry_name.clone();
            act.source_entry_raw = entry_raw.clone();
            act.source_quality_id = quality_id.clone();
            act.source_siblings = siblings.clone();
        }
        {
            let ctx_hist = ctx.clone();
            let ctrl_hist = Arc::clone(self);
            std::thread::spawn(move || {
                ctrl_hist.persist_source_history(&ctx_hist, resume_secs, 0.0, false);
            });
        }

        let cur_idx = siblings
            .iter()
            .position(|s| s.id == entry_id)
            .map(|i| i as i32)
            .unwrap_or(-1);
        let sib_total = siblings.len() as i32;
        let sibs_ui = siblings;
        let cur_eid_ui = entry_id.clone();

        let ov_weak = self.overlay.clone();
        let host_weak = self.host_ui.clone();
        let title_ui = entry_name.clone();
        let dm_query_default = stem.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(hw) = host_weak.as_ref().and_then(|w| w.upgrade()) {
                hw.set_window_title(title_ui.clone().into());
            }
            if let Some(ov) = ov_weak.upgrade() {
                let drawer_rows: Vec<EpisodeItemData> = sibs_ui
                    .iter()
                    .enumerate()
                    .map(|(i, s)| EpisodeItemData {
                        id: SharedString::from(s.id.as_str()),
                        index_label: SharedString::from(format!("P{}", i + 1)),
                        name: SharedString::from(s.name.as_str()),
                        overview: SharedString::new(),
                        duration: SharedString::from(s.size_text.as_str()),
                        progress: 0.0,
                        played: false,
                        current: s.id == cur_eid_ui,
                        thumb: Image::default(),
                        has_thumb: false,
                    })
                    .collect();
                ov.set_media_title(title_ui.into());
                ov.set_media_subtitle("夸克网盘 · 正在解析播放地址...".into());
                ov.set_drawer_episodes(ModelRc::from(Rc::new(VecModel::from(drawer_rows))));
                ov.set_drawer_ep_total(sib_total);
                ov.set_drawer_ep_page(0);
                ov.set_drawer_current_ep_index(cur_idx);
                if !dm_query_default.is_empty() {
                    ov.set_dm_search_input(dm_query_default.into());
                }
            }
        });

        let ctx_bg = ctx.clone();
        let ctrl_bg = Arc::clone(self);
        std::thread::spawn(move || {
            if let Some(h) = bind_handle {
                let _ = h.join();
            }
            let res = ctx_bg.core.source_play(json!({
                "server_id": server_id,
                "entry_id": entry_id,
                "entry_name": entry_name,
                "resume_secs": resume_secs,
                "quality_id": quality_id,
                "raw": entry_raw,
            }));
            let val = match res {
                Ok(v) => v,
                Err(e) => {
                    let is_current = ctrl_bg
                        .active_item
                        .read()
                        .map(|a| a.source_entry_id == entry_id)
                        .unwrap_or(true);
                    if !is_current {
                        return;
                    }
                    let msg = e.advice();
                    if let Ok(mut g) = ctrl_bg.pending_error_toast.lock() {
                        *g = Some(msg.clone());
                    }
                    ctx_bg.toast(msg, true);
                    let c2 = ctx_bg.clone();
                    let ctrl2 = Arc::clone(&ctrl_bg);
                    let _ = slint::invoke_from_event_loop(move || ctrl2.stop(&c2));
                    return;
                }
            };
            let is_current = ctrl_bg
                .active_item
                .read()
                .map(|a| a.source_entry_id == entry_id)
                .unwrap_or(true);
            if !is_current {
                return;
            }

            let selected_q = str_field(&val, "selected_quality_id");
            let stream_mode = str_field(&val, "stream_mode");
            if !selected_q.is_empty() {
                if let Ok(mut act) = ctrl_bg.active_item.write() {
                    act.source_quality_id = selected_q.clone();
                }
            }

            let mut selected_label = String::new();
            let mut q_rows: Vec<StreamChoiceData> = Vec::new();
            if let Some(arr) = val.get("qualities").and_then(Value::as_array) {
                for q in arr {
                    let qid = str_field(q, "id");
                    let qlbl = str_field(q, "label");
                    if qid.is_empty() {
                        continue;
                    }
                    let is_sel = qid == selected_q;
                    if is_sel {
                        selected_label = qlbl.clone();
                    }
                    let sub = if qid == "original" {
                        "多线程 Range 预取 · 无损原画".to_string()
                    } else {
                        "云端 HLS 转码流 · 起播/拖动快".to_string()
                    };
                    q_rows.push(StreamChoiceData {
                        id: SharedString::from(qid),
                        label: SharedString::from(qlbl),
                        sublabel: SharedString::from(sub),
                        active: is_sel,
                    });
                }
            }
            let sub_line = match (selected_label.is_empty(), stream_mode.as_str()) {
                (false, "proxy") => format!("夸克网盘 · {selected_label}"),
                (false, "hls") => format!("夸克网盘 · {selected_label} (HLS)"),
                (false, _) => format!("夸克网盘 · {selected_label}"),
                (true, "proxy") => "夸克网盘 · 原画多线程预取".to_string(),
                (true, "hls") => "夸克网盘 · 云端转码流".to_string(),
                (true, _) => "夸克网盘 · 直连播放".to_string(),
            };
            let ov_w = ctrl_bg.overlay.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ov) = ov_w.upgrade() {
                    ov.set_media_subtitle(sub_line.into());
                    ov.set_version_choices(ModelRc::from(Rc::new(VecModel::from(q_rows))));
                }
            });

            if resume_secs > 15.0 && resume_override.is_none() {
                ctrl_bg.show_resume_prompt(resume_secs);
            }
            std::thread::sleep(Duration::from_millis(450));
            ctrl_bg.refresh_tracks(&ctx_bg);
            let dm_in = json!({ "title": stem, "file_name": entry_name });
            if let Ok(items) = ctx_bg.core.danmaku_auto_load(json!({ "input": dm_in })) {
                ctrl_bg.apply_danmaku_items(&ctx_bg, items);
            }
        });
    }

    fn prepare_surface(
        self: &Arc<Self>,
        ctx: &AppCtx,
    ) -> Option<(isize, Option<std::thread::JoinHandle<()>>)> {
        let parent_hwnd = self.with_host_window(ctx, |win| hwnd_from_slint_window(win)).flatten();
        let Some(parent_hwnd) = parent_hwnd else {
            ctx.toast("无法获取 Win32 窗口句柄", true);
            return None;
        };

        let (
            init_dm_on,
            init_dm_op,
            init_dm_area,
            init_dm_scale,
            init_dm_speed,
            init_dm_top,
            init_dm_bot,
            init_dm_merge,
            init_dm_bold,
            init_dm_heat,
            init_skip_auto,
            init_sub_scale,
            init_sub_pos,
            init_speed,
        ) = if let Some(ui) = ctx.ui.upgrade() {
            (
                ui.get_pref_danmaku_enabled(),
                (ui.get_pref_danmaku_opacity() / 100.0).clamp(0.1, 1.0),
                ui.get_pref_danmaku_area().clamp(0.1, 1.0),
                ui.get_pref_danmaku_scale().clamp(0.2, 4.0),
                ui.get_pref_danmaku_speed().clamp(0.2, 4.0),
                ui.get_pref_danmaku_top_lines().clamp(0, 999),
                ui.get_pref_danmaku_bottom_lines().clamp(0, 999),
                ui.get_pref_danmaku_merge(),
                ui.get_pref_danmaku_bold(),
                ui.get_pref_danmaku_heatmap(),
                ui.get_pref_skip_auto(),
                ui.get_pref_sub_scale().clamp(0.5, 2.0),
                (ui.get_pref_sub_position().round() as i32).clamp(0, 150),
                ui.get_pref_default_speed()
                    .as_str()
                    .trim()
                    .trim_end_matches('x')
                    .parse::<f64>()
                    .unwrap_or(1.0)
                    .clamp(0.25, 4.0),
            )
        } else if let Some(lp) = self.launch_prefs.lock().ok().and_then(|g| g.clone()) {
            (
                lp.danmaku_enabled,
                lp.danmaku_opacity.clamp(0.1, 1.0),
                lp.danmaku_area.clamp(0.1, 1.0),
                lp.danmaku_scale.clamp(0.2, 4.0),
                lp.danmaku_speed.clamp(0.2, 4.0),
                lp.danmaku_top_lines.clamp(0, 999),
                lp.danmaku_bottom_lines.clamp(0, 999),
                lp.danmaku_merge,
                lp.danmaku_bold,
                lp.danmaku_heatmap,
                lp.skip_auto,
                lp.sub_scale.clamp(0.5, 2.0),
                lp.sub_position.clamp(0, 150),
                lp.default_speed.clamp(0.25, 4.0),
            )
        } else {
            // 绝不在 UI 线程同步阻塞 4 次 RPC；先以默认偏好瞬时建面，后台异步拉取后回填浮层
            let c_bg = ctx.clone();
            let ctrl_bg = Arc::clone(self);
            std::thread::spawn(move || {
                let prefs = c_bg.core.prefs_get_prefs(json!({})).unwrap_or(Value::Null);
                let pb = c_bg.core.player_get_playback_prefs(json!({})).unwrap_or(Value::Null);
                let dm = c_bg.core.player_get_danmaku_style(json!({})).unwrap_or(Value::Null);
                let sub = c_bg.core.player_get_sub_style(json!({})).unwrap_or(Value::Null);
                let dm_on = prefs.get("danmaku_enabled").and_then(Value::as_bool).unwrap_or(false);
                let dm_op = dm.get("opacity").and_then(Value::as_f64).unwrap_or(0.85).clamp(0.1, 1.0) as f32;
                let dm_area = dm.get("area").and_then(Value::as_f64).unwrap_or(0.5).clamp(0.1, 1.0) as f32;
                let dm_scale = dm.get("scale").and_then(Value::as_f64).unwrap_or(1.0).clamp(0.2, 4.0) as f32;
                let dm_speed = dm.get("speed").and_then(Value::as_f64).unwrap_or(1.0).clamp(0.2, 4.0) as f32;
                let dm_top = dm.get("top_lines").and_then(Value::as_i64).unwrap_or(0).clamp(0, 999) as i32;
                let dm_bot = dm.get("bottom_lines").and_then(Value::as_i64).unwrap_or(0).clamp(0, 999) as i32;
                let dm_merge = dm.get("merge").and_then(Value::as_bool).unwrap_or(true);
                let dm_bold = dm.get("bold").and_then(Value::as_bool).unwrap_or(true);
                let dm_heat = dm.get("heatmap").and_then(Value::as_bool).unwrap_or(false);
                let skip_auto = pb.get("skip_auto").and_then(Value::as_bool).unwrap_or(false);
                let sub_scale = sub.get("scale").and_then(Value::as_f64).unwrap_or(1.0).clamp(0.5, 2.0) as f32;
                let sub_pos = sub.get("position").and_then(Value::as_f64).unwrap_or(100.0).round().clamp(0.0, 150.0) as i32;
                let def_speed = pb.get("default_speed").and_then(Value::as_f64).unwrap_or(1.0).clamp(0.25, 4.0);
                ctrl_bg.danmaku_on.store(dm_on, Ordering::Release);
                if let Ok(mut ck) = ctrl_bg.clock.lock() {
                    ck.skip_auto = skip_auto;
                    ck.speed = def_speed;
                }
                let ov_weak = ctrl_bg.overlay.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ov) = ov_weak.upgrade() {
                        ov.set_danmaku_enabled(dm_on);
                        ov.set_danmaku_opacity(dm_op);
                        ov.set_danmaku_area(dm_area);
                        ov.set_danmaku_scale(dm_scale);
                        ov.set_danmaku_speed(dm_speed);
                        ov.set_danmaku_top_lines(dm_top);
                        ov.set_danmaku_bottom_lines(dm_bot);
                        ov.set_danmaku_merge(dm_merge);
                        ov.set_danmaku_bold(dm_bold);
                        ov.set_danmaku_heatmap(dm_heat);
                        ov.set_skip_auto_mode(skip_auto);
                        ov.set_sub_scale(sub_scale);
                        ov.set_sub_position(sub_pos);
                        ov.set_speed(def_speed as f32);
                    }
                });
            });
            (false, 0.85, 0.5, 1.0, 1.0, 0, 0, true, true, false, false, 1.0, 100, 1.0)
        };
        let skip_key_label = ctx
            .shortcuts
            .read()
            .ok()
            .and_then(|reg| {
                crate::shortcuts::SHORTCUT_DEFS
                    .iter()
                    .find(|d| d.id == "player.skip_segment")
                    .map(|d| format_shortcut_badge(&reg.effective_combo(d)))
            })
            .unwrap_or_else(|| "Enter".into());
        let init_aspect = load_persisted_aspect(&ctx.data_dir);
        self.danmaku_on.store(init_dm_on, Ordering::Release);
        win_chrome::set_keep_awake_on_current_thread(true);

        if let Some(ui) = ctx.ui.upgrade() {
            ui.set_playing_active(true);
        }
        let (w, h) = client_size(parent_hwnd);
        // 仅在 UI 线程做 <1ms 的 Win32 子窗创建，把耗时的 mpv D3D11/gpu-next 初始化移至后台与网络取流并发
        let (video_hwnd, already_bound, surface_op_mu) = {
            let mut host = self.host.lock().unwrap();
            let (vh, ab) = host.ensure_window(parent_hwnd, w, h);
            (vh, ab, host.op_lock())
        };
        let bind_handle = if video_hwnd != 0 && !already_bound {
            let core_bind = ctx.core.clone();
            let ctrl_bind = Arc::clone(self);
            Some(std::thread::spawn(move || {
                VideoSurfaceHost::bind_surface_guarded(
                    &surface_op_mu,
                    &ctrl_bind.host,
                    &core_bind,
                    video_hwnd,
                    w,
                    h,
                );
            }))
        } else {
            None
        };
        {
            let mut ck = self.clock.lock().unwrap();
            ck.base_pos = 0.0;
            ck.duration = 0.0;
            ck.paused = false;
            ck.speed = init_speed;
            ck.pre_boost_speed = None;
            ck.audio_delay = 0.0;
            ck.audio_loudness_norm = false;
            ck.audio_voice_boost = false;
            ck.sub_delay = 0.0;
            ck.intro_range = None;
            ck.outro_range = None;
            ck.skip_auto = init_skip_auto;
            ck.skip_source.clear();
            ck.skip_has_manual = false;
            ck.intro_auto_skipped = false;
            ck.outro_auto_skipped = false;
            ck.chapters_loaded_dur = 0.0;
            ck.skip_editing_open = false;
            ck.resume_prompt_until = None;
            ck.eof_handled = false;
            ck.updated_at = Instant::now();
            ck.parent_hwnd = parent_hwnd;
            ck.in_top_zone = false;
            ck.in_bottom_zone = false;
            ck.last_top_hover = None;
            ck.last_bottom_hover = None;
            ck.bottom_peek_until = None;
            ck.seek_dragging = false;
            ck.drawer_open = false;
            ck.viewport_w = w as f64;
            ck.viewport_h = h as f64;
        }
        let already_looping = self.playing.swap(true, Ordering::AcqRel);

        // 切集/换片时立刻清空上一集的弹幕布局，防止旧弹幕残留漂浮到新片上
        if let Ok(mut dm) = self.danmaku.write() {
            dm.items.clear();
        }
        let host_is_max = self
            .with_host_window(ctx, |win| win_chrome::is_maximized(win))
            .unwrap_or(false);
        let init_title = if already_looping {
            "正在缓冲...".to_string()
        } else {
            self.launch_prefs
                .lock()
                .ok()
                .and_then(|g| g.as_ref().map(|p| p.initial_title.clone()))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "正在缓冲...".to_string())
        };
        if let Some(ov) = self.overlay.upgrade() {
            ov.set_media_title(init_title.into());
            ov.set_danmaku_lines(ModelRc::from(Rc::new(VecModel::<DanmakuLineData>::default())));
            ov.set_media_subtitle("".into());
            ov.set_top_bar_visible(false);
            ov.set_bottom_bar_visible(false);
            ov.set_drawer_tab("".into());
            ov.set_is_maximized(host_is_max);
            ov.set_skip_prompt_text("".into());
            ov.set_skip_prompt_key(skip_key_label.into());
            ov.set_skip_auto_mode(init_skip_auto);
            ov.set_skip_source_text("".into());
            ov.set_skip_has_manual(false);
            ov.set_intro_start_secs(0.0);
            ov.set_intro_end_secs(0.0);
            ov.set_intro_window_max(600.0);
            ov.set_intro_range_text("未设置".into());
            ov.set_intro_start_text("00:00".into());
            ov.set_intro_end_text("00:00".into());
            ov.set_outro_start_secs(0.0);
            ov.set_outro_end_secs(0.0);
            ov.set_outro_window_min(0.0);
            ov.set_outro_range_text("未设置".into());
            ov.set_outro_start_text("00:00".into());
            ov.set_outro_end_text("00:00".into());
            ov.set_resume_prompt_text("".into());
            ov.set_boost_active(false);
            ov.set_speed(init_speed as f32);
            ov.set_audio_delay_text("+0.0s".into());
            ov.set_audio_loudness_norm(false);
            ov.set_audio_voice_boost(false);
            ov.set_sub_delay_text("+0.0s".into());
            ov.set_sub_scale(init_sub_scale);
            ov.set_sub_position(init_sub_pos);
            ov.set_danmaku_enabled(init_dm_on);
            ov.set_danmaku_opacity(init_dm_op);
            ov.set_danmaku_area(init_dm_area);
            ov.set_danmaku_scale(init_dm_scale);
            ov.set_danmaku_speed(init_dm_speed);
            ov.set_danmaku_top_lines(init_dm_top);
            ov.set_danmaku_bottom_lines(init_dm_bot);
            ov.set_danmaku_merge(init_dm_merge);
            ov.set_danmaku_bold(init_dm_bold);
            ov.set_danmaku_heatmap(init_dm_heat);
            ov.set_danmaku_count_text("".into());
            ov.set_active_aspect(init_aspect.clone().into());
            ov.set_chapters(ModelRc::from(Rc::new(VecModel::<ChapterMarkData>::default())));
            let _ = ov.show();
            let vid_hwnd = self.host.lock().unwrap().video_hwnd();
            self.with_host_window(ctx, |win| {
                win_chrome::attach_player_overlay(win, ov.window(), vid_hwnd);
            });
            {
                let ov_focus_weak = ov.as_weak();
                win_chrome::set_overlay_focus_callback(ov.window(), move || {
                    if let Some(ov_ref) = ov_focus_weak.upgrade() {
                        if ov_ref.get_drawer_tab().is_empty() {
                            ov_ref.invoke_focus_player();
                        }
                    }
                });
                let ov_deact_weak = ov.as_weak();
                win_chrome::set_overlay_deactivate_callback(ov.window(), move || {
                    if let Some(ov_ref) = ov_deact_weak.upgrade() {
                        if ov_ref.get_boost_active() {
                            ov_ref.invoke_set_temp_boost(false);
                        }
                        win_chrome::set_overlay_cursor_hidden(ov_ref.window(), false);
                    }
                });
            }
            self.sync_overlay_geometry(parent_hwnd, &ov);
            // 起播后把 Win32 键盘焦点与 Slint FocusScope 同步交到覆盖窗，确保所有播放快捷键即刻生效
            win_chrome::focus_window(ov.window());
            ov.invoke_focus_player();
            self.refresh_shader_level(ctx);
            self.refresh_interp_levels(ctx);
            let mut drop_reg = self.overlay_drop_installed.lock().unwrap();
            if !*drop_reg {
                *drop_reg = true;
                let c_drop = ctx.clone();
                let ctrl_drop = Arc::clone(self);
                win_chrome::install_drop_target(ov.window(), move |dropped| {
                    let c2 = c_drop.clone();
                    let pc2 = Arc::clone(&ctrl_drop);
                    let _ = slint::invoke_from_event_loop(move || {
                        pc2.handle_dropped_file(&c2, dropped);
                    });
                });
            }
        }

        if !already_looping {
            // 自适应帧循环：
            // - 有滚动弹幕且未暂停时按显示器刷新率（60~240Hz）丝滑推进；
            // - 无弹幕 / 暂停时自动降频至 20Hz，且仅在弹幕/OSD/几何状态真正变化时唤醒 UI 线程，
            //   彻底消除透明播放浮层空转重绘。
            let my_tick_gen = self.tick_gen.fetch_add(1, Ordering::AcqRel) + 1;
            let ctrl_tick = Arc::clone(self);
            std::thread::spawn(move || {
                let mut display_hz = win_chrome::monitor_refresh_hz(parent_hwnd);
                let mut last_geo_sync = Instant::now() - Duration::from_secs(1);
                let mut last_top: Option<bool> = None;
                let mut last_bottom: Option<bool> = None;
                let mut last_cursor_hidden: Option<bool> = None;
                let mut last_dm_empty = true;
                let mut last_dm_pos: f64 = -1.0;
                let mut last_layout_sig: (usize, usize) = (0, 0);
                // 稳定槽位池：每条存活弹幕固定占用一个槽位，前一条滚出仅释放 1 槽，避免 60Hz 全表前移与 89 次 SharedString 重分配
                let mut slot_owner: Vec<Option<usize>> = Vec::with_capacity(90);
                let mut slot_cache: Vec<DanmakuLineData> = Vec::with_capacity(90);
                let mut active_buf: Vec<(usize, f64, f64)> = Vec::with_capacity(96);
                let mut active_pos_map: HashMap<usize, (f64, f64)> = HashMap::with_capacity(96);
                let mut new_active_ids: Vec<(usize, f64, f64)> = Vec::with_capacity(96);
                let mut last_geo: Option<(bool, i32, i32, i32, i32)> = None;

                while ctrl_tick.tick_gen.load(Ordering::Acquire) == my_tick_gen
                    && ctrl_tick.playing.load(Ordering::Acquire)
                {
                    let tick_start = Instant::now();
                    let poll_20hz = last_geo_sync.elapsed() >= Duration::from_millis(50);
                    if poll_20hz {
                        last_geo_sync = tick_start;
                    }

                    // 后台先检查宿主窗几何是否真有变化，未变时不唤醒 UI 线程也不触碰 SetWindowPos
                    let geo_dirty = if poll_20hz {
                        let hwnd = HWND(parent_hwnd as *mut std::ffi::c_void);
                        let cur_geo = unsafe {
                            if IsIconic(hwnd).as_bool() {
                                Some((true, 0, 0, 0, 0))
                            } else {
                                let mut rc = RECT::default();
                                if GetClientRect(hwnd, &mut rc).is_ok() {
                                    let mut tl = POINT { x: rc.left, y: rc.top };
                                    let _ = ClientToScreen(hwnd, &mut tl);
                                    Some((
                                        false,
                                        tl.x,
                                        tl.y,
                                        (rc.right - rc.left).max(1),
                                        (rc.bottom - rc.top).max(1),
                                    ))
                                } else {
                                    None
                                }
                            }
                        };
                        if cur_geo.is_some() && cur_geo != last_geo {
                            last_geo = cur_geo;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if geo_dirty {
                        display_hz = win_chrome::monitor_refresh_hz(parent_hwnd);
                    }
                    let is_minimized = last_geo.map(|g| g.0).unwrap_or(false);
                    if is_minimized {
                        if geo_dirty {
                            let ov_weak = ctrl_tick.overlay.clone();
                            let ctrl_inner = Arc::clone(&ctrl_tick);
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(ov) = ov_weak.upgrade() {
                                    ctrl_inner.sync_overlay_geometry(parent_hwnd, &ov);
                                }
                            });
                        }
                        std::thread::sleep(Duration::from_millis(250));
                        continue;
                    }

                    // 20Hz 校验光标是否在顶部/底部热区与是否静止超 2.2s（即使光标未动也可主动隐藏）
                    let (want_top, want_bottom, want_cursor_hidden) = if poll_20hz {
                        ctrl_tick.refresh_cursor_hover_zones()
                    } else {
                        let ck = ctrl_tick.clock.lock().unwrap();
                        let now_t = Instant::now();
                        let (wt, wb) = compute_osd_visibility(&ck, now_t);
                        (wt, wb, compute_cursor_hidden(&ck, now_t, wt, wb))
                    };

                    let (now_pos, now_dur, is_paused, vw, vh, expire_resume_pill, expire_seek_hud, expire_vol_osd) = {
                        let mut ck = ctrl_tick.clock.lock().unwrap();
                        let now_t = Instant::now();
                        let pos = if ck.paused {
                            ck.base_pos
                        } else {
                            ck.base_pos + ck.updated_at.elapsed().as_secs_f64() * ck.speed
                        };
                        let expired = ck
                            .resume_prompt_until
                            .map(|t| now_t >= t)
                            .unwrap_or(false);
                        if expired {
                            ck.resume_prompt_until = None;
                        }
                        let seek_exp = ck
                            .seek_hud_until
                            .map(|t| now_t >= t)
                            .unwrap_or(false);
                        if seek_exp {
                            ck.seek_hud_until = None;
                        }
                        let vol_exp = ck
                            .volume_osd_until
                            .map(|t| now_t >= t)
                            .unwrap_or(false);
                        if vol_exp {
                            ck.volume_osd_until = None;
                        }
                        (
                            pos,
                            ck.duration,
                            ck.paused,
                            ck.viewport_w.max(1.0),
                            ck.viewport_h.max(1.0),
                            expired,
                            seek_exp,
                            vol_exp,
                        )
                    };

                    let dm_enabled = ctrl_tick.danmaku_on.load(Ordering::Acquire);
                    let dm_active_motion = if dm_enabled {
                        let layout = ctrl_tick.danmaku.read().unwrap();
                        !layout.items.is_empty()
                    } else {
                        false
                    };

                    let mut dm_update: Option<Vec<DanmakuLineData>> = None;
                    let mut has_visible_dm = false;
                    if dm_enabled && dm_active_motion {
                        if !is_paused || last_dm_empty || (now_pos - last_dm_pos).abs() > 0.005 {
                            let layout = ctrl_tick.danmaku.read().unwrap();
                            let sig = (layout.items.as_ptr() as usize, layout.items.len());
                            let mut changed = false;
                            if sig != last_layout_sig {
                                last_layout_sig = sig;
                                slot_owner.clear();
                                slot_cache.clear();
                                changed = true;
                            }
                            layout.active_at_indices_into(now_pos, vw, vh, &mut active_buf);
                            active_pos_map.clear();
                            for &(item_idx, x, y) in active_buf.iter().take(90) {
                                active_pos_map.insert(item_idx, (x, y));
                            }
                            let min_dx = (0.5 / vw) as f32;
                            // 1) 更新仍存活的已有槽位；释放已过期槽位
                            for s in 0..slot_owner.len() {
                                if let Some(owner_idx) = slot_owner[s] {
                                    if let Some((x, y)) = active_pos_map.remove(&owner_idx) {
                                        let it = &layout.items[owner_idx];
                                        let x_frac = (x / vw) as f32;
                                        let y_frac = (y / vh).clamp(0.02, 0.92) as f32;
                                        let color = Color::from_rgb_u8(
                                            ((it.color >> 16) & 0xFF) as u8,
                                            ((it.color >> 8) & 0xFF) as u8,
                                            (it.color & 0xFF) as u8,
                                        );
                                        let slot = &mut slot_cache[s];
                                        if (slot.x_frac - x_frac).abs() >= min_dx
                                            || (slot.y_frac - y_frac).abs() >= min_dx
                                            || slot.color != color
                                        {
                                            slot.x_frac = x_frac;
                                            slot.y_frac = y_frac;
                                            slot.color = color;
                                            changed = true;
                                        }
                                    } else {
                                        slot_owner[s] = None;
                                        if !slot_cache[s].text.is_empty() {
                                            slot_cache[s].text = SharedString::new();
                                            slot_cache[s].x_frac = -2.0;
                                            changed = true;
                                        }
                                    }
                                }
                            }
                            // 2) 为新进入视口的弹幕分配空闲槽位或追加槽位（总槽位封顶 90）
                            new_active_ids.clear();
                            for &(item_idx, x, y) in active_buf.iter().take(90) {
                                if active_pos_map.remove(&item_idx).is_some() {
                                    new_active_ids.push((item_idx, x, y));
                                }
                            }
                            for &(item_idx, x, y) in &new_active_ids {
                                let it = &layout.items[item_idx];
                                let line = DanmakuLineData {
                                    text: SharedString::from(it.text.as_str()),
                                    x_frac: (x / vw) as f32,
                                    y_frac: (y / vh).clamp(0.02, 0.92) as f32,
                                    color: Color::from_rgb_u8(
                                        ((it.color >> 16) & 0xFF) as u8,
                                        ((it.color >> 8) & 0xFF) as u8,
                                        (it.color & 0xFF) as u8,
                                    ),
                                };
                                if let Some(free_s) = slot_owner.iter().position(|o| o.is_none()) {
                                    slot_owner[free_s] = Some(item_idx);
                                    slot_cache[free_s] = line;
                                    changed = true;
                                } else if slot_owner.len() < 90 {
                                    slot_owner.push(Some(item_idx));
                                    slot_cache.push(line);
                                    changed = true;
                                }
                            }
                            // 3) 裁剪尾部连续空槽，避免空闲期保留无意义空项
                            while slot_owner.last().is_some_and(|o| o.is_none()) {
                                slot_owner.pop();
                                slot_cache.pop();
                                changed = true;
                            }
                            has_visible_dm = slot_owner.iter().any(|o| o.is_some());
                            if changed || (has_visible_dm != !last_dm_empty) {
                                last_dm_empty = !has_visible_dm;
                                last_dm_pos = now_pos;
                                dm_update = Some(slot_cache.clone());
                            }
                        } else {
                            has_visible_dm = !last_dm_empty;
                        }
                    } else if !last_dm_empty {
                        last_dm_empty = true;
                        last_dm_pos = -1.0;
                        slot_owner.clear();
                        slot_cache.clear();
                        dm_update = Some(Vec::new());
                    }

                    let osd_changed =
                        last_top != Some(want_top) || last_bottom != Some(want_bottom);
                    let cursor_changed = last_cursor_hidden != Some(want_cursor_hidden);
                    let bottom_revealed = want_bottom && last_bottom != Some(true);
                    if geo_dirty
                        || osd_changed
                        || cursor_changed
                        || expire_resume_pill
                        || expire_seek_hud
                        || expire_vol_osd
                        || dm_update.is_some()
                    {
                        last_top = Some(want_top);
                        last_bottom = Some(want_bottom);
                        last_cursor_hidden = Some(want_cursor_hidden);
                        let reveal_time = if bottom_revealed {
                            Some((now_pos as f32, format!("{} / {}", fmt_time(now_pos), fmt_time(now_dur))))
                        } else {
                            None
                        };
                        let ov_weak = ctrl_tick.overlay.clone();
                        let ctrl_inner = Arc::clone(&ctrl_tick);
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(ov) = ov_weak.upgrade() {
                                if geo_dirty {
                                    ctrl_inner.sync_overlay_geometry(parent_hwnd, &ov);
                                }
                                if cursor_changed {
                                    win_chrome::set_overlay_cursor_hidden(ov.window(), want_cursor_hidden);
                                }
                                if let Some((p_sec, t_str)) = reveal_time {
                                    ov.set_position_secs(p_sec);
                                    ov.set_time_text(t_str.into());
                                }
                                if ov.get_top_bar_visible() != want_top {
                                    ov.set_top_bar_visible(want_top);
                                }
                                if ov.get_bottom_bar_visible() != want_bottom {
                                    ov.set_bottom_bar_visible(want_bottom);
                                }
                                if expire_resume_pill {
                                    ov.set_resume_prompt_text("".into());
                                }
                                if expire_seek_hud {
                                    ov.set_seek_hud_visible(false);
                                }
                                if expire_vol_osd {
                                    ov.set_volume_osd_visible(false);
                                }
                                if let Some(dm_lines) = dm_update {
                                    let model = ov.get_danmaku_lines();
                                    if let Some(vm) =
                                        model.as_any().downcast_ref::<VecModel<DanmakuLineData>>()
                                    {
                                        let old_len = vm.row_count();
                                        let new_len = dm_lines.len();
                                        let common = old_len.min(new_len);
                                        let mut iter = dm_lines.into_iter();
                                        for i in 0..common {
                                            if let Some(row) = iter.next() {
                                                if vm.row_data(i).map(|o| o != row).unwrap_or(true) {
                                                    vm.set_row_data(i, row);
                                                }
                                            }
                                        }
                                        if new_len > old_len {
                                            for row in iter {
                                                vm.push(row);
                                            }
                                        } else if old_len > new_len {
                                            for i in (new_len..old_len).rev() {
                                                vm.remove(i);
                                            }
                                        }
                                    } else {
                                        ov.set_danmaku_lines(ModelRc::from(Rc::new(
                                            VecModel::from(dm_lines),
                                        )));
                                    }
                                }
                            }
                        });
                    }

                    let target_interval = if has_visible_dm && !is_paused {
                        if win_chrome::is_player_window_foreground(parent_hwnd) {
                            // 封顶 60Hz：高刷屏（144/240Hz）下降低 2.4~4× 浮层 Skia 合成与主线程唤醒开销
                            Duration::from_micros(
                                (1_000_000.0 / display_hz.clamp(30.0, 60.0)).round() as u64,
                            )
                        } else {
                            Duration::from_millis(40)
                        }
                    } else {
                        // 无滚动弹幕或暂停时降频至 20Hz，既保证悬停热区灵敏响应，又彻底消除高刷空转
                        Duration::from_millis(50)
                    };
                    let elapsed = tick_start.elapsed();
                    if target_interval > elapsed {
                        std::thread::sleep(target_interval - elapsed);
                    }
                }
            });
        }

        Some((parent_hwnd, bind_handle))
    }

    fn relayout_danmaku(&self, ctx: &AppCtx) {
        if let Ok(layout_json) = ctx.core.player_danmaku_layout(json!({})) {
            if let Some(parsed) = DanmakuLayout::from_json(&layout_json) {
                *self.danmaku.write().unwrap() = parsed;
            }
        }
    }

    fn apply_danmaku_items(&self, ctx: &AppCtx, items: Value) {
        let count = items.as_array().map(|a| a.len()).unwrap_or(0);
        let _ = ctx.core.player_danmaku_set(json!({ "items": items }));
        self.relayout_danmaku(ctx);
        let ov_weak = self.overlay.clone();
        let msg = if count > 0 {
            format!("当前已载入 {count} 条弹幕")
        } else {
            String::new()
        };
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ov) = ov_weak.upgrade() {
                ov.set_danmaku_count_text(msg.into());
            }
        });
    }

    fn sync_skip_ui_to_overlay(&self, ov: &PlayerOverlayWindow) {
        let (dur, intro, outro, skip_auto, source, has_manual) = {
            let ck = self.clock.lock().unwrap();
            (
                ck.duration,
                ck.intro_range,
                ck.outro_range,
                ck.skip_auto,
                ck.skip_source.clone(),
                ck.skip_has_manual,
            )
        };
        let (is, ie) = intro.unwrap_or((0.0, 0.0));
        let intro_wmax = skip_intro_window_max(dur, ie);
        let (os, oe) = outro.unwrap_or_else(|| if dur > 0.0 { (dur, dur) } else { (0.0, 0.0) });
        let outro_wmin = skip_outro_window_min(dur, if outro.is_some() { os } else { 0.0 });

        ov.set_skip_auto_mode(skip_auto);
        ov.set_skip_source_text(source.into());
        ov.set_skip_has_manual(has_manual);
        ov.set_intro_window_max(intro_wmax as f32);
        ov.set_intro_start_secs(is.clamp(0.0, intro_wmax) as f32);
        ov.set_intro_end_secs(ie.clamp(0.0, intro_wmax) as f32);
        ov.set_intro_start_text(fmt_time(is).into());
        ov.set_intro_end_text(fmt_time(ie).into());
        ov.set_intro_range_text(format_intro_range_label(is, ie).into());

        ov.set_outro_window_min(outro_wmin as f32);
        let max_o = if dur > 0.0 { dur } else { outro_wmin + 1.0 };
        ov.set_outro_start_secs(os.clamp(outro_wmin, max_o) as f32);
        ov.set_outro_end_secs(oe.clamp(outro_wmin, max_o) as f32);
        ov.set_outro_start_text(fmt_time(os).into());
        ov.set_outro_end_text(fmt_time(oe).into());
        ov.set_outro_range_text(format_outro_range_label(os, oe, dur).into());
    }

    fn save_manual_skip_update(
        self: &Arc<Self>,
        ctx: &AppCtx,
        kind: &str,
        updated: Option<(f64, f64)>,
    ) {
        let item_id = self.active_item.read().unwrap().item_id.clone();
        if item_id.is_empty() {
            return;
        }
        let (dur, next_intro, next_outro) = {
            let mut ck = self.clock.lock().unwrap();
            if kind == "intro" {
                ck.intro_range = updated;
            } else {
                ck.outro_range = updated;
            }
            let has_any = ck.intro_range.is_some() || ck.outro_range.is_some();
            ck.skip_has_manual = has_any;
            ck.skip_source = if has_any { "手动设定".into() } else { String::new() };
            (ck.duration, ck.intro_range, ck.outro_range)
        };
        if let Some(ov) = self.overlay.upgrade() {
            self.sync_skip_ui_to_overlay(&ov);
        }

        let (is, ie) = next_intro.unwrap_or((0.0, 0.0));
        let (os, oe) = next_outro.unwrap_or((0.0, 0.0));
        // 片尾同时以「距本集结尾的起止偏移(outro_len / outro_tail)」保存，保证同剧集不同时长自动对齐且保留结尾预告
        let (outro_len, outro_tail) = if oe > os + 0.5 && dur > os {
            ((dur - os).max(0.0), (dur - oe).max(0.0))
        } else {
            (0.0, 0.0)
        };

        let c = ctx.clone();
        let ctrl_bg = Arc::clone(self);
        let kind_owned = kind.to_string();
        std::thread::spawn(move || {
            let payload = json!({
                "item_id": item_id,
                "intro_start": is,
                "intro_end": ie,
                "outro_start": os,
                "outro_end": oe,
                "outro_len": outro_len,
                "outro_tail": outro_tail,
            });
            match c.core.player_set_skip_range(payload) {
                Ok(_) => {
                    let msg = match (kind_owned.as_str(), updated) {
                        ("intro", Some((s, e))) if s >= 3.0 => format!(
                            "已保存片头 {} ~ {}（保留开头 {}）",
                            fmt_time(s),
                            fmt_time(e),
                            fmt_time(s)
                        ),
                        ("intro", Some((s, e))) => {
                            format!("已保存片头 {} ~ {}", fmt_time(s), fmt_time(e))
                        }
                        ("intro", None) => "已清除片头区间".into(),
                        ("outro", Some((s, e))) if dur > 0.0 && e < dur - 5.0 => format!(
                            "已保存片尾 {} ~ {}（保留预告 {}）",
                            fmt_time(s),
                            fmt_time(e),
                            fmt_time(dur - e)
                        ),
                        ("outro", Some((s, e))) => {
                            format!("已保存片尾 {} ~ {}（播至片尾切下一集）", fmt_time(s), fmt_time(e))
                        }
                        ("outro", None) => "已清除片尾区间".into(),
                        _ => "已更新片头片尾区间".into(),
                    };
                    c.toast(msg, false);
                    if next_intro.is_none() && next_outro.is_none() {
                        ctrl_bg.load_chapters(&c, &item_id, dur);
                    }
                }
                Err(e) => {
                    c.toast(e.advice(), true);
                }
            }
        });
    }

    fn execute_skip_now(self: &Arc<Self>, ctx: &AppCtx) {
        let has_next_ep = {
            let act = self.active_item.read().unwrap();
            act.sibling_ids
                .iter()
                .position(|id| id == &act.item_id)
                .and_then(|p| act.sibling_ids.get(p + 1))
                .is_some()
        };
        let action = {
            let mut ck = self.clock.lock().unwrap();
            let (act, _) = decide_skip_action(
                ck.base_pos,
                ck.duration,
                ck.intro_range,
                ck.outro_range,
                has_next_ep,
            );
            match act {
                Some(SkipAction::SeekIntro(_, _)) => ck.intro_auto_skipped = true,
                Some(SkipAction::SeekOutroPreview(_, _) | SkipAction::NextEpisodeOutro) => {
                    ck.outro_auto_skipped = true;
                }
                None => {}
            }
            act
        };
        if let Some(act) = action {
            self.perform_skip_action(ctx, act, false);
        }
    }

    fn perform_skip_action(self: &Arc<Self>, ctx: &AppCtx, action: SkipAction, is_auto: bool) {
        let ov_weak = self.overlay.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ov) = ov_weak.upgrade() {
                ov.set_skip_prompt_text("".into());
            }
        });
        match action {
            SkipAction::SeekIntro(s, e) => {
                let c = ctx.clone();
                let msg = if is_auto {
                    format!("已自动跳过片头（{} → {}）", fmt_time(s), fmt_time(e))
                } else {
                    format!("已跳过片头（→ {}）", fmt_time(e))
                };
                c.toast(msg, false);
                std::thread::spawn(move || {
                    let _ = c.core.player_seek(json!({ "pos": e, "exact": true }));
                });
            }
            SkipAction::SeekOutroPreview(_s, e) => {
                let c = ctx.clone();
                let dur = self.clock.lock().unwrap().duration;
                let has_preview = dur > 0.0 && e < dur - 5.0;
                let msg = match (is_auto, has_preview) {
                    (true, true) => format!("已自动跳过片尾，保留结尾预告（→ {}）", fmt_time(e)),
                    (false, true) => format!("已跳过片尾，继续播放结尾预告（→ {}）", fmt_time(e)),
                    (true, false) => "已自动跳过片尾".into(),
                    (false, false) => "已跳过片尾".into(),
                };
                c.toast(msg, false);
                std::thread::spawn(move || {
                    let _ = c.core.player_seek(json!({ "pos": e, "exact": true }));
                });
            }
            SkipAction::NextEpisodeOutro => {
                if is_auto {
                    let is_ep_sleep = self.clock.lock().unwrap().sleep_timer_mode == "episode";
                    if is_ep_sleep {
                        ctx.toast("睡眠定时：将在本集播完后自动停止", false);
                        return;
                    }
                }
                let (cur_id, next_id) = {
                    let act = self.active_item.read().unwrap();
                    let nid = act
                        .sibling_ids
                        .iter()
                        .position(|id| id == &act.item_id)
                        .and_then(|p| act.sibling_ids.get(p + 1).cloned());
                    (act.item_id.clone(), nid)
                };
                if let Some(nid) = next_id {
                    self.record_outgoing_episode_progress(ctx, true);
                    if !cur_id.is_empty() {
                        let c_mark = ctx.clone();
                        std::thread::spawn(move || {
                            if let Some(sess) = c_mark.current_session() {
                                let _ = c_mark.core.emby_set_played(sess.to_args_with(json!({
                                    "item_id": cur_id,
                                    "played": true,
                                })));
                            }
                        });
                    }
                    ctx.toast(
                        if is_auto {
                            "已自动跳过片尾，切换下一集"
                        } else {
                            "已跳过片尾，正在播放下一集"
                        },
                        false,
                    );
                    let c2 = ctx.clone();
                    let ctrl2 = Arc::clone(self);
                    let _ = slint::invoke_from_event_loop(move || {
                        ctrl2.play_item(&c2, nid);
                    });
                }
            }
        }
    }

    fn load_chapters(self: &Arc<Self>, ctx: &AppCtx, item_id: &str, runtime_secs: f64) {
        let Ok(ch) = ctx.core.player_chapter_info(json!({
            "item_id": item_id,
            "runtime_secs": runtime_secs,
        })) else {
            return;
        };
        // 防串集：网络查在线片头库期间若用户已切集，丢弃旧结果
        if self.active_item.read().unwrap().item_id != item_id {
            return;
        }
        let intro = ch.get("intro").and_then(|o| {
            let s = o.get("start").and_then(Value::as_f64)?;
            let e = o.get("end").and_then(Value::as_f64)?;
            if e > s { Some((s, e)) } else { None }
        });
        let outro = ch.get("outro").and_then(|o| {
            let s = o.get("start").and_then(Value::as_f64)?;
            let e = o.get("end").and_then(Value::as_f64)?;
            if e > s { Some((s, e)) } else { None }
        });
        let skip_auto = ch.get("skip_auto").and_then(Value::as_bool);
        let skip_source = str_field(&ch, "skip_source");
        let has_manual = ch.get("has_manual_skip").and_then(Value::as_bool).unwrap_or(false);
        {
            let mut ck = self.clock.lock().unwrap();
            ck.intro_range = intro;
            ck.outro_range = outro;
            if let Some(auto) = skip_auto {
                ck.skip_auto = auto;
            }
            ck.skip_source = skip_source;
            ck.skip_has_manual = has_manual;
            if runtime_secs > 1.0 {
                if ck.duration <= 1.0 {
                    ck.duration = runtime_secs;
                }
                ck.chapters_loaded_dur = runtime_secs;
            }
        }
        let mut marks = Vec::new();
        if runtime_secs > 0.0 {
            if let Some(arr) = ch.get("chapters").and_then(Value::as_array) {
                for c in arr {
                    let start = c.get("start_secs").and_then(Value::as_f64).unwrap_or(0.0);
                    let title = str_field(c, "name");
                    if start > 1.0 && start < runtime_secs {
                        marks.push(ChapterMarkData {
                            title: SharedString::from(title),
                            start_frac: (start / runtime_secs).clamp(0.0, 1.0) as f32,
                            start_secs: start as f32,
                        });
                    }
                }
            }
        }
        let ov_weak = self.overlay.clone();
        let ctrl_sync = Arc::clone(self);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ov) = ov_weak.upgrade() {
                ov.set_chapters(ModelRc::from(Rc::new(VecModel::from(marks))));
                ctrl_sync.sync_skip_ui_to_overlay(&ov);
            }
        });
    }

    fn load_versions(
        &self,
        ctx: &AppCtx,
        sess: &crate::core::Session,
        item_id: &str,
        selected_ms: &str,
    ) {
        let Ok(v) = ctx
            .core
            .emby_item_media(sess.to_args_with(json!({ "item_id": item_id })))
        else {
            return;
        };
        let Some(arr) = v
            .as_array()
            .or_else(|| v.get("sources").and_then(Value::as_array))
        else {
            return;
        };
        let mut items: Vec<(i64, StreamChoiceData)> = arr
            .iter()
            .map(|s| {
                let id = str_field(s, "id");
                let name = str_field(s, "name");
                let pref = s.get("preferred").and_then(Value::as_bool).unwrap_or(false);
                let active = if !selected_ms.is_empty() {
                    id == selected_ms
                } else {
                    pref
                };
                let container = str_field(s, "container").to_lowercase();
                let bitrate = s.get("bitrate").and_then(Value::as_i64).unwrap_or(0);
                let size_bytes = s.get("size_bytes").and_then(Value::as_f64).unwrap_or(0.0);
                let sublabel = format_version_sublabel(&container, bitrate, size_bytes);
                (
                    bitrate,
                    StreamChoiceData {
                        id: SharedString::from(id),
                        label: SharedString::from(name),
                        sublabel: SharedString::from(sublabel),
                        active,
                    },
                )
            })
            .collect();
        // 按码率降序排列（画质优先），同码率保持后端返回顺序；重复线路保留并列不合并（R-0012）
        items.sort_by(|a, b| b.0.cmp(&a.0));
        let rows: Vec<StreamChoiceData> = items.into_iter().map(|(_, row)| row).collect();
        let ov_weak = self.overlay.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ov) = ov_weak.upgrade() {
                ov.set_version_choices(ModelRc::from(Rc::new(VecModel::from(rows))));
            }
        });
    }

    fn clear_episode_drawer(&self) {
        self.drawer_all_episodes.write().unwrap().clear();
        let my_gen = self.drawer_ep_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let ep_gen = Arc::clone(&self.drawer_ep_gen);
        let ov_weak = self.overlay.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if ep_gen.load(Ordering::SeqCst) != my_gen {
                return;
            }
            if let Some(ov) = ov_weak.upgrade() {
                ov.set_drawer_episodes(ModelRc::from(Rc::new(VecModel::<EpisodeItemData>::default())));
                ov.set_drawer_ep_total(0);
                ov.set_drawer_ep_page(0);
                ov.set_drawer_current_ep_index(-1);
            }
        });
    }

    fn mark_active_drawer_episode(&self, ctx: &AppCtx, item_id: &str) {
        let target_page = {
            let mut all = self.drawer_all_episodes.write().unwrap();
            let mut found = None;
            for (i, ep) in all.iter_mut().enumerate() {
                let is_cur = ep.id == item_id;
                ep.current = is_cur;
                if is_cur {
                    found = Some(i);
                }
            }
            found.map(|i| i / DRAWER_EP_PAGE_SIZE)
        };
        if let Some(pg) = target_page {
            self.apply_drawer_episode_page(ctx, pg, true);
        }
    }

    fn focus_current_episode_page(&self, ctx: &AppCtx) {
        let cur_page = {
            let all = self.drawer_all_episodes.read().unwrap();
            all.iter()
                .position(|e| e.current)
                .map(|i| i / DRAWER_EP_PAGE_SIZE)
        };
        let Some(target_page) = cur_page else {
            return;
        };
        let current_shown_page = self
            .overlay
            .upgrade()
            .map(|ov| ov.get_drawer_ep_page())
            .unwrap_or(-1);
        if current_shown_page != target_page as i32 {
            self.apply_drawer_episode_page(ctx, target_page, true);
        } else if let Some(ov) = self.overlay.upgrade() {
            ov.invoke_scroll_to_current_episode();
        }
    }

    fn apply_drawer_episode_page(&self, ctx: &AppCtx, page: usize, auto_scroll: bool) {
        let (total, clamped_page, slice, local_cur_idx) = {
            let all = self.drawer_all_episodes.read().unwrap();
            let total = all.len();
            if total == 0 {
                (0usize, 0usize, Vec::new(), -1i32)
            } else {
                let page_count = (total + DRAWER_EP_PAGE_SIZE - 1) / DRAWER_EP_PAGE_SIZE;
                let clamped = page.min(page_count.saturating_sub(1));
                let start = clamped * DRAWER_EP_PAGE_SIZE;
                let end = (start + DRAWER_EP_PAGE_SIZE).min(total);
                let slice = all[start..end].to_vec();
                let local_cur = slice
                    .iter()
                    .position(|e| e.current)
                    .map(|i| i as i32)
                    .unwrap_or(-1);
                (total, clamped, slice, local_cur)
            }
        };

        let my_gen = self.drawer_ep_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let mut prefilled: Vec<(DrawerEpisodeEntry, Option<images::DecodedImage>)> =
            Vec::with_capacity(slice.len());
        let mut missing_urls: Vec<(usize, String)> = Vec::new();
        for (local_idx, ep) in slice.into_iter().enumerate() {
            let cached = if let Some(ref u) = ep.thumb_url {
                match images::try_cached_best(u, 180) {
                    Some(images::CachedMatch::Exact(d)) => Some(d),
                    Some(images::CachedMatch::Preview(d)) => {
                        missing_urls.push((local_idx, u.clone()));
                        Some(d)
                    }
                    None => {
                        missing_urls.push((local_idx, u.clone()));
                        None
                    }
                }
            } else {
                None
            };
            prefilled.push((ep, cached));
        }

        if local_cur_idx >= 0 {
            let cur_u = local_cur_idx as usize;
            missing_urls.sort_by_key(|(idx, _)| idx.abs_diff(cur_u));
        }

        let ov_weak = self.overlay.clone();
        let ep_gen_ui = Arc::clone(&self.drawer_ep_gen);
        let _ = slint::invoke_from_event_loop(move || {
            if ep_gen_ui.load(Ordering::SeqCst) != my_gen {
                return;
            }
            if let Some(ov) = ov_weak.upgrade() {
                let rows: Vec<EpisodeItemData> = prefilled
                    .into_iter()
                    .map(|(ep, dec)| {
                        let (thumb, has_thumb) = match dec {
                            Some(d) => (d.to_slint(), true),
                            None => (Image::default(), false),
                        };
                        EpisodeItemData {
                            id: SharedString::from(ep.id),
                            index_label: SharedString::from(ep.index_label),
                            name: SharedString::from(ep.name),
                            overview: SharedString::new(),
                            duration: SharedString::from(ep.duration),
                            progress: 0.0,
                            played: ep.played,
                            current: ep.current,
                            thumb,
                            has_thumb,
                        }
                    })
                    .collect();
                ov.set_drawer_episodes(ModelRc::from(Rc::new(VecModel::from(rows))));
                ov.set_drawer_ep_total(total as i32);
                ov.set_drawer_ep_page(clamped_page as i32);
                ov.set_drawer_current_ep_index(local_cur_idx);
                if ov.get_drawer_tab().as_str() == "episodes" {
                    if auto_scroll {
                        ov.invoke_scroll_to_current_episode();
                    } else {
                        ov.invoke_reset_drawer_scroll();
                    }
                }
            }
        });

        if !missing_urls.is_empty() {
            let ov_w = self.overlay.clone();
            let ep_gen_img = Arc::clone(&self.drawer_ep_gen);
            let pending: Arc<Mutex<(Vec<(usize, images::DecodedImage)>, bool)>> =
                Arc::new(Mutex::new((Vec::new(), false)));
            images::batch_load_for_indices_scoped(
                &ctx.core,
                images::Scope::Global,
                images::Priority::Normal,
                missing_urls,
                180,
                move |local_idx, dec| {
                    if ep_gen_img.load(Ordering::SeqCst) != my_gen {
                        return;
                    }
                    let need_schedule = {
                        let Ok(mut g) = pending.lock() else {
                            return;
                        };
                        g.0.push((local_idx, dec));
                        if !g.1 {
                            g.1 = true;
                            true
                        } else {
                            false
                        }
                    };
                    if !need_schedule {
                        return;
                    }
                    let ov_w = ov_w.clone();
                    let ep_gen_inner = Arc::clone(&ep_gen_img);
                    let pending_flush = Arc::clone(&pending);
                    let _ = slint::invoke_from_event_loop(move || {
                        slint::Timer::single_shot(Duration::from_millis(16), move || {
                            let batch = {
                                let Ok(mut g) = pending_flush.lock() else {
                                    return;
                                };
                                g.1 = false;
                                std::mem::take(&mut g.0)
                            };
                            if batch.is_empty() || ep_gen_inner.load(Ordering::SeqCst) != my_gen {
                                return;
                            }
                            if let Some(ov) = ov_w.upgrade() {
                                let model = ov.get_drawer_episodes();
                                if let Some(vm) =
                                    model.as_any().downcast_ref::<VecModel<EpisodeItemData>>()
                                {
                                    for (idx, d) in batch {
                                        if let Some(mut row) = vm.row_data(idx) {
                                            row.thumb = d.to_slint();
                                            row.has_thumb = true;
                                            vm.set_row_data(idx, row);
                                        }
                                    }
                                }
                            }
                        });
                    });
                },
            );
        }
    }

    fn load_episode_drawer(
        &self,
        ctx: &AppCtx,
        sess: &crate::core::Session,
        parent_id: &str,
        current_id: &str,
    ) {
        // 分页拉满全季分集（最多 2000 集），彻底解决超长剧集 40 集截断和自动连播中断问题
        let arr = super::fetch_all_season_episodes(ctx, sess, parent_id);
        if arr.is_empty() {
            self.clear_episode_drawer();
            return;
        }
        let mut ids = Vec::with_capacity(arr.len());
        let mut entries = Vec::with_capacity(arr.len());
        let mut cur_idx: usize = 0;
        for (i, ep) in arr.iter().enumerate() {
            let id = str_field(ep, "id");
            ids.push(id.clone());
            let s_no = ep.get("season_no").and_then(Value::as_i64);
            let e_no = ep.get("episode_no").and_then(Value::as_i64);
            let idx_label = match (s_no, e_no) {
                (Some(s), Some(e)) => format!("S{s}E{e}"),
                (None, Some(e)) => format!("E{e:02}"),
                _ => format!("EP{}", i + 1),
            };
            let runtime = ep.get("runtime_secs").and_then(Value::as_f64).unwrap_or(0.0);
            let mins = (runtime / 60.0).round() as i64;
            let dur = if mins > 0 { format!("{mins} 分钟") } else { String::new() };
            let played = ep.get("played").and_then(Value::as_bool).unwrap_or(false);
            let cur = id == current_id;
            if cur {
                cur_idx = i;
            }
            let direct_ep_poster = str_field(ep, "poster_url");
            let thumb_url = if !direct_ep_poster.is_empty() {
                Some(direct_ep_poster)
            } else if ep.get("has_primary").and_then(Value::as_bool).unwrap_or(true) {
                Some(images::emby_image_url(&sess.server, &id, "Primary"))
            } else {
                None
            };
            entries.push(DrawerEpisodeEntry {
                id,
                index_label: idx_label,
                name: str_field(ep, "name"),
                duration: dur,
                played,
                current: cur,
                thumb_url,
            });
        }
        {
            let mut act = self.active_item.write().unwrap();
            act.sibling_ids = ids;
        }
        *self.drawer_all_episodes.write().unwrap() = entries;
        self.apply_drawer_episode_page(ctx, cur_idx / DRAWER_EP_PAGE_SIZE, true);
    }

    /// #68: 多 CD / 多分段电影装入播放器的选集/分段抽屉与连播队列。
    fn load_parts_drawer(
        &self,
        ctx: &AppCtx,
        sess: &crate::core::Session,
        parts: &[Value],
        current_id: &str,
    ) {
        let mut ids = Vec::with_capacity(parts.len());
        let mut entries = Vec::with_capacity(parts.len());
        let mut cur_idx: usize = 0;
        for (i, part) in parts.iter().enumerate() {
            let id = str_field(part, "id");
            ids.push(id.clone());
            let p_no = part
                .get("episode_no")
                .and_then(Value::as_i64)
                .unwrap_or((i + 1) as i64);
            let idx_label = format!("CD {p_no}");
            let name = {
                let raw = str_field(part, "name");
                if raw.is_empty() { idx_label.clone() } else { raw }
            };
            let runtime = part.get("runtime_secs").and_then(Value::as_f64).unwrap_or(0.0);
            let mins = (runtime / 60.0).round() as i64;
            let dur = if mins > 0 { format!("{mins} 分钟") } else { String::new() };
            let played = part.get("played").and_then(Value::as_bool).unwrap_or(false);
            let cur = id == current_id;
            if cur {
                cur_idx = i;
            }
            let thumb_url = if part.get("has_primary").and_then(Value::as_bool).unwrap_or(true) {
                Some(images::emby_image_url(&sess.server, &id, "Primary"))
            } else {
                None
            };
            entries.push(DrawerEpisodeEntry {
                id,
                index_label: idx_label,
                name,
                duration: dur,
                played,
                current: cur,
                thumb_url,
            });
        }
        {
            let mut act = self.active_item.write().unwrap();
            act.sibling_ids = ids;
        }
        *self.drawer_all_episodes.write().unwrap() = entries;
        self.apply_drawer_episode_page(ctx, cur_idx / DRAWER_EP_PAGE_SIZE, true);
    }

    fn refresh_and_probe_lines(&self, ctx: &AppCtx) {
        let Some(sess) = ctx.current_session() else {
            return;
        };
        let c = ctx.clone();
        let ov_weak = self.overlay.clone();
        std::thread::spawn(move || {
            let Ok(list) = c.core.account_list_accounts(json!({})) else {
                return;
            };
            let mut items = Vec::new();
            let mut matched_server_id = sess.canonical_server().to_string();
            if let Some(arr) = list.as_array() {
                let canon_norm = sess.canonical_server().trim_end_matches('/');
                let srv_norm = sess.server.trim_end_matches('/');
                let matched_acc = arr
                    .iter()
                    .find(|acc| {
                        let a_srv = str_field(acc, "server");
                        let a_norm = a_srv.trim_end_matches('/');
                        if a_norm == canon_norm || a_norm == srv_norm {
                            return true;
                        }
                        acc.get("lines")
                            .and_then(Value::as_array)
                            .map(|ls| {
                                ls.iter().any(|l| {
                                    str_field(l, "url").trim_end_matches('/') == srv_norm
                                })
                            })
                            .unwrap_or(false)
                    })
                    .or_else(|| {
                        arr.iter()
                            .find(|acc| acc.get("active").and_then(Value::as_bool).unwrap_or(false))
                    });

                if let Some(acc) = matched_acc {
                    let a_srv = str_field(acc, "server");
                    if !a_srv.is_empty() {
                        matched_server_id = a_srv;
                    }
                    let act = acc.get("active_line").and_then(Value::as_i64).unwrap_or(0) as usize;
                    if let Some(lines) = acc.get("lines").and_then(Value::as_array) {
                        for (idx, l) in lines.iter().enumerate() {
                            let n = str_field(l, "name");
                            items.push(ServerLineItem {
                                index: idx as i32,
                                name: SharedString::from(if n.is_empty() {
                                    format!("线路 {}", idx + 1)
                                } else {
                                    n
                                }),
                                url: SharedString::new(),
                                latency_text: SharedString::from("测速中..."),
                                latency_tier: SharedString::from("pending"),
                                active: idx == act,
                            });
                        }
                    }
                    if items.is_empty() {
                        items.push(ServerLineItem {
                            index: 0,
                            name: SharedString::from("主线路"),
                            url: SharedString::new(),
                            latency_text: SharedString::from("测速中..."),
                            latency_tier: SharedString::from("pending"),
                            active: true,
                        });
                    }
                }
            }
            let cnt = items.len();
            let ov_w = ov_weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ov) = ov_w.upgrade() {
                    ov.set_drawer_lines(ModelRc::from(Rc::new(VecModel::from(items))));
                }
            });
            for idx in 0..cnt {
                let c2 = c.clone();
                let srv = matched_server_id.clone();
                let ov_w2 = ov_weak.clone();
                std::thread::spawn(move || {
                    let (txt, tier) = match c2.core.account_probe_line(json!({
                        "server_id": srv,
                        "index": idx,
                    })) {
                        Ok(v) => match v.get("ms").and_then(Value::as_i64) {
                            Some(ms) => {
                                let t = if ms < 150 { "good" } else if ms < 400 { "mid" } else { "slow" };
                                (format!("{ms} ms"), t.to_string())
                            }
                            None => ("—".into(), "dead".into()),
                        },
                        Err(_) => ("—".into(), "dead".into()),
                    };
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ov) = ov_w2.upgrade() {
                            let model = ov.get_drawer_lines();
                            if let Some(vm) = model.as_any().downcast_ref::<VecModel<ServerLineItem>>() {
                                if let Some(mut r) = vm.row_data(idx) {
                                    r.latency_text = SharedString::from(txt);
                                    r.latency_tier = SharedString::from(tier);
                                    vm.set_row_data(idx, r);
                                }
                            }
                        }
                    });
                });
            }
        });
    }

    fn refresh_shader_level(&self, ctx: &AppCtx) {
        let c = ctx.clone();
        let ov_weak = self.overlay.clone();
        std::thread::spawn(move || {
            let active = c
                .core
                .player_shader_levels(json!({}))
                .ok()
                .and_then(|v| {
                    v.as_array().and_then(|arr| {
                        arr.iter()
                            .find(|it| {
                                it.get("selected").and_then(Value::as_bool).unwrap_or(false)
                            })
                            .map(|it| str_field(it, "id"))
                    })
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "off".to_string());
            let tier = c
                .core
                .player_get_playback_prefs(json!({}))
                .ok()
                .map(|pb| {
                    if str_field(&pb, "shader_tier") == "medium" {
                        "medium".to_string()
                    } else {
                        "high".to_string()
                    }
                })
                .unwrap_or_else(|| "high".to_string());
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ov) = ov_weak.upgrade() {
                    ov.set_active_shader(active.into());
                    ov.set_active_shader_tier(tier.into());
                }
            });
        });
    }

    pub fn refresh_interp_levels(&self, ctx: &AppCtx) {
        let c = ctx.clone();
        let ov_weak = self.overlay.clone();
        std::thread::spawn(move || {
            let Ok(st) = c.core.player_interp_levels(json!({})) else {
                return;
            };
            let mut rows = Vec::new();
            let mut has_frayxel = false;
            let mut fps_2x = String::new();
            let mut fps_3x = String::new();
            let mut fps_4x = String::new();
            let mut hint = String::new();
            if let Some(arr) = st.get("levels").and_then(Value::as_array) {
                for lv in arr {
                    let id = str_field(lv, "id");
                    if id.starts_with("fxfg_") || id.starts_with("fxfgb_") || id.starts_with("fxfgp_") {
                        has_frayxel = true;
                    }
                    let fps = str_field(lv, "fps");
                    let note = str_field(lv, "note");
                    if fps_2x.is_empty() && id.ends_with("_2") && !fps.is_empty() {
                        fps_2x = fps.clone();
                    }
                    if fps_3x.is_empty() && id.ends_with("_3") && !fps.is_empty() {
                        fps_3x = fps.clone();
                    }
                    if fps_4x.is_empty() && id.ends_with("_4") && !fps.is_empty() {
                        fps_4x = fps.clone();
                    }
                    if hint.is_empty() && id != "off" && id != "mpv_smooth" && !note.is_empty() {
                        hint = note.clone();
                    }
                    let requires_runtime = id != "off" && id != "mpv_smooth";
                    rows.push(InterpLevelData {
                        id: SharedString::from(id),
                        name: SharedString::from(str_field(lv, "name")),
                        group: SharedString::from(str_field(lv, "group")),
                        note: SharedString::from(note),
                        selected: lv.get("selected").and_then(Value::as_bool).unwrap_or(false),
                        requires_runtime,
                    });
                }
            }
            let current_raw = str_field(&st, "current");
            let current = if current_raw.is_empty() {
                "off".to_string()
            } else {
                current_raw
            };
            let summary = format_interp_summary(&current);
            let mut custom_active = String::new();
            let mut sync_algo: Option<String> = None;
            let mut sync_fps: Option<String> = None;
            let mut sync_tab: Option<String> = None;
            let mut sync_fxfg_mode: Option<String> = None;
            if let Some((algo, fps)) = current.split_once("_fps") {
                let label = match algo {
                    "rife" => "RIFE",
                    "fxfg" => "Frayxel · 标准",
                    "fxfgb" => "Frayxel · 平衡",
                    "fxfgp" => "Frayxel · 性能",
                    _ => "DRBA",
                };
                custom_active = format!("当前：{label} · {fps} fps");
                if algo == "rife" || algo == "drba" {
                    sync_algo = Some(algo.to_string());
                    sync_tab = Some(algo.to_string());
                }
                sync_fps = Some(fps.to_string());
            } else if current.starts_with("fxfgp_") {
                sync_tab = Some("fxfg".to_string());
                sync_fxfg_mode = Some("fxfgp".to_string());
            } else if current.starts_with("fxfgb_") {
                sync_tab = Some("fxfg".to_string());
                sync_fxfg_mode = Some("fxfgb".to_string());
            } else if current.starts_with("fxfg_") {
                sync_tab = Some("fxfg".to_string());
                sync_fxfg_mode = Some("fxfg".to_string());
            } else if current.starts_with("rife_") {
                sync_algo = Some("rife".to_string());
                sync_tab = Some("rife".to_string());
            } else if current.starts_with("drba_") {
                sync_algo = Some("drba".to_string());
                sync_tab = Some("drba".to_string());
            }
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ov) = ov_weak.upgrade() {
                    ov.set_drawer_interp_levels(ModelRc::from(Rc::new(VecModel::from(rows))));
                    ov.set_drawer_interp_current(current.into());
                    ov.set_drawer_interp_summary(summary.into());
                    ov.set_drawer_interp_has_frayxel(has_frayxel);
                    ov.set_drawer_interp_fps_2x(fps_2x.into());
                    ov.set_drawer_interp_fps_3x(fps_3x.into());
                    ov.set_drawer_interp_fps_4x(fps_4x.into());
                    ov.set_drawer_interp_hint(hint.into());
                    ov.set_drawer_interp_custom_active(custom_active.into());
                    if let Some(t) = sync_tab {
                        ov.set_drawer_interp_tab(t.into());
                    } else {
                        let cur_tab = ov.get_drawer_interp_tab();
                        let valid = (cur_tab == "fxfg" && has_frayxel)
                            || cur_tab == "drba"
                            || cur_tab == "rife";
                        if !valid {
                            ov.set_drawer_interp_tab(
                                if has_frayxel { "fxfg" } else { "drba" }.into(),
                            );
                        }
                    }
                    if let Some(m) = sync_fxfg_mode {
                        ov.set_drawer_interp_fxfg_mode(m.into());
                    }
                    if let Some(a) = sync_algo {
                        ov.set_drawer_interp_custom_algo(a.into());
                    }
                    if let Some(f) = sync_fps {
                        ov.set_drawer_interp_custom_fps(f.into());
                    }
                }
            });
        });
    }

    fn show_resume_prompt(&self, secs: f64) {
        let label = format!("已从 {} 续播", fmt_time(secs));
        {
            let mut ck = self.clock.lock().unwrap();
            ck.resume_prompt_until = Some(Instant::now() + Duration::from_secs(7));
        }
        let ov_weak = self.overlay.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ov) = ov_weak.upgrade() {
                ov.set_resume_prompt_text(label.into());
            }
        });
    }

    fn remember_manual_track(&self, kind: &str, track_id: &str) {
        let Some(scope) = self.active_item.read().ok().and_then(|a| a.season_scope()) else {
            return;
        };
        let sig = if track_id.is_empty() || track_id == "no" {
            TrackSig {
                lang: String::new(),
                title: String::new(),
                disabled: true,
            }
        } else {
            let match_kind = if kind == "secondary_sub" { "sub" } else { kind };
            let rec = self.last_tracks.read().ok().and_then(|list| {
                list.iter()
                    .find(|t| t.kind == match_kind && t.id == track_id)
                    .cloned()
            });
            let Some(r) = rec else {
                return;
            };
            TrackSig {
                lang: r.lang,
                title: r.title,
                disabled: false,
            }
        };
        if let Ok(mut map) = self.season_tracks.write() {
            let entry = map.entry(scope).or_default();
            match kind {
                "audio" => entry.audio = Some(sig),
                "sub" => entry.sub = Some(sig),
                "secondary_sub" => entry.secondary_sub = Some(sig),
                _ => {}
            }
        }
    }

    fn apply_remembered_season_tracks(&self, ctx: &AppCtx) {
        let Some(scope) = self.active_item.read().ok().and_then(|a| a.season_scope()) else {
            return;
        };
        let pref = self
            .season_tracks
            .read()
            .ok()
            .and_then(|m| m.get(&scope).cloned());
        let Some(pref) = pref else {
            return;
        };
        let tracks = self
            .last_tracks
            .read()
            .ok()
            .map(|v| v.clone())
            .unwrap_or_default();
        let find_match = |kind: &str, sig: &TrackSig| -> Option<String> {
            if sig.disabled {
                return Some("no".to_string());
            }
            // 优先语言+标题全匹配，再退到标题匹配，最后语言匹配
            if !sig.lang.is_empty() && !sig.title.is_empty() {
                if let Some(t) = tracks
                    .iter()
                    .find(|t| t.kind == kind && t.lang == sig.lang && t.title == sig.title)
                {
                    return Some(t.id.clone());
                }
            }
            if !sig.title.is_empty() {
                if let Some(t) = tracks.iter().find(|t| t.kind == kind && t.title == sig.title) {
                    return Some(t.id.clone());
                }
            }
            if !sig.lang.is_empty() {
                if let Some(t) = tracks.iter().find(|t| t.kind == kind && t.lang == sig.lang) {
                    return Some(t.id.clone());
                }
            }
            None
        };

        let mut changed = false;
        if let Some(ref sig) = pref.audio {
            if let Some(id) = find_match("audio", sig) {
                let _ = ctx.core.player_set_track(json!({ "kind": "audio", "id": id }));
                changed = true;
            }
        }
        if let Some(ref sig) = pref.sub {
            if let Some(id) = find_match("sub", sig) {
                let _ = ctx.core.player_set_track(json!({ "kind": "sub", "id": id }));
                changed = true;
            }
        }
        if let Some(ref sig) = pref.secondary_sub {
            if let Some(id) = find_match("sub", sig) {
                let _ = ctx.core.player_set_secondary_sub(json!({ "id": id }));
                let ov_weak = self.overlay.clone();
                let id_ui = id.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ov) = ov_weak.upgrade() {
                        ov.set_active_secondary_sub(id_ui.into());
                    }
                });
            }
        }
        if changed {
            self.refresh_tracks(ctx);
        }
    }

    fn apply_ai_translate_status(&self, st: &Value) {
        let state = str_field(st, "state");
        let pct = st.get("percent").and_then(Value::as_f64).unwrap_or(0.0) as f32;
        let msg = str_field(st, "message");
        let style = st.get("style_preset").and_then(Value::as_i64).unwrap_or(0) as i32;
        let layout = str_field(st, "layout_order");
        let force = st.get("force_style").and_then(Value::as_bool);
        let can_export = st.get("can_export").and_then(Value::as_bool).unwrap_or(false);

        let ov_weak = self.overlay.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ov) = ov_weak.upgrade() {
                if !state.is_empty() {
                    ov.set_ai_sub_state(state.into());
                }
                ov.set_ai_sub_percent(pct);
                ov.set_ai_sub_message(msg.into());
                if (1..=5).contains(&style) {
                    ov.set_ai_sub_style(style);
                }
                if !layout.is_empty() {
                    ov.set_ai_sub_layout(layout.into());
                }
                if let Some(f) = force {
                    ov.set_ai_sub_force_style(f);
                }
                ov.set_ai_sub_can_export(can_export);
            }
        });
    }

    pub fn refresh_ai_translate_status(&self, ctx: &AppCtx) {
        if let Ok(cfg) = ctx.core.prefs_get_ai_translate(json!({})) {
            let style = cfg.get("style_preset").and_then(Value::as_i64).unwrap_or(1) as i32;
            let layout = str_field(&cfg, "layout_order");
            let force = cfg.get("force_style").and_then(Value::as_bool).unwrap_or(false);
            let ov_weak = self.overlay.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ov) = ov_weak.upgrade() {
                    ov.set_ai_sub_style(style);
                    if !layout.is_empty() {
                        ov.set_ai_sub_layout(layout.into());
                    }
                    ov.set_ai_sub_force_style(force);
                }
            });
        }
        if let Ok(st) = ctx.core.player_translate_status(json!({})) {
            self.apply_ai_translate_status(&st);
        }
        if let Ok(cfg) = ctx.core.prefs_get_asr(json!({})) {
            let model = str_field(&cfg, "default_model");
            let backend = str_field(&cfg, "backend");
            let lang = str_field(&cfg, "language");
            let ov_weak = self.overlay.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ov) = ov_weak.upgrade() {
                    if !model.is_empty() {
                        ov.set_asr_model(model.into());
                    }
                    if !backend.is_empty() {
                        ov.set_asr_backend(backend.into());
                    }
                    if !lang.is_empty() {
                        ov.set_asr_language(lang.into());
                    }
                }
            });
        }
        if let Ok(st) = ctx.core.player_asr_translate_status(json!({})) {
            self.apply_asr_status(&st);
        }
    }

    pub fn apply_asr_status(&self, st: &Value) {
        let state = str_field(st, "state");
        let msg = str_field(st, "message");
        let model = str_field(st, "model");
        let backend = str_field(st, "backend");
        let lang = str_field(st, "language");
        let has_text_subs = st.get("has_text_subs").and_then(Value::as_bool).unwrap_or(true);
        let can_export = st.get("can_export").and_then(Value::as_bool).unwrap_or(false);
        let ov_weak = self.overlay.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ov) = ov_weak.upgrade() {
                if !state.is_empty() {
                    ov.set_asr_state(state.into());
                }
                ov.set_asr_message(msg.into());
                if !model.is_empty() {
                    ov.set_asr_model(model.into());
                }
                if !backend.is_empty() {
                    ov.set_asr_backend(backend.into());
                }
                if !lang.is_empty() {
                    ov.set_asr_language(lang.into());
                }
                ov.set_asr_has_text_subs(has_text_subs);
                if can_export {
                    ov.set_ai_sub_can_export(true);
                }
            }
        });
    }

    pub fn refresh_tracks(&self, ctx: &AppCtx) {
        let Ok(val) = ctx.core.player_tracks(json!({})) else {
            return;
        };
        let Some(arr) = val.as_array() else {
            return;
        };
        let mut audio = Vec::new();
        let mut sub = Vec::new();
        let mut records = Vec::new();
        for t in arr {
            let id = str_field(t, "id");
            let kind = str_field(t, "kind");
            let title = {
                let tt = str_field(t, "title");
                if tt.is_empty() { format!("轨道 {id}") } else { tt }
            };
            let lang = str_field(t, "lang");
            let selected = t.get("selected").and_then(Value::as_bool).unwrap_or(false);
            records.push(TrackRecord {
                id: id.clone(),
                kind: kind.clone(),
                title: title.clone(),
                lang: lang.clone(),
            });
            let item = TrackItemData {
                id: SharedString::from(id),
                kind: SharedString::from(kind.as_str()),
                title: SharedString::from(title),
                lang: SharedString::from(lang),
                selected,
            };
            if kind == "audio" {
                audio.push(item);
            } else if kind == "sub" {
                sub.push(item);
            }
        }
        if let Ok(mut g) = self.last_tracks.write() {
            *g = records;
        }
        let ov_weak = self.overlay.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ov) = ov_weak.upgrade() {
                ov.set_audio_tracks(ModelRc::from(Rc::new(VecModel::from(audio))));
                ov.set_subtitle_tracks(ModelRc::from(Rc::new(VecModel::from(sub))));
            }
        });
    }

    pub fn stop(&self, ctx: &AppCtx) {
        // playback stopped
        if self.is_standalone() {
            self.shutdown_app(ctx);
            return;
        }
        self.stop_inner(ctx, false);
    }

    /// 记录某集在本次播放会话中的最新断点或已看状态（供切集与退播同步给主进程详情页）。
    fn record_current_sync_item(&self, pos_secs: f64, dur_secs: f64, force_played: bool) {
        let (local_path, item_id, season_id, series_id) = self
            .active_item
            .read()
            .ok()
            .map(|a| {
                (
                    a.local_path.clone(),
                    a.item_id.clone(),
                    a.season_id.clone(),
                    a.series_id.clone(),
                )
            })
            .unwrap_or_default();
        if !local_path.is_empty() || item_id.is_empty() {
            return;
        }
        let reported = if dur_secs > 0.0 && pos_secs >= dur_secs - 2.0 {
            dur_secs
        } else {
            pos_secs.max(0.0)
        };
        let played = force_played || (dur_secs > 0.0 && reported >= dur_secs * 0.90);
        if !played && reported <= 0.5 {
            return;
        }
        let effective_pos = if played { 0.0 } else { reported };
        if let Ok(mut list) = self.exit_sync_updates.lock() {
            list.retain(|it| it.item_id != item_id);
            list.push(PlaybackExitSyncItem {
                item_id,
                season_id,
                series_id,
                pos_secs: effective_pos,
                dur_secs,
                played,
            });
        }
    }

    /// 切集前保存上一集本地进度（手动切集顺手异步报一次断点，跳过片尾则直接标记已看）。
    fn record_outgoing_episode_progress(&self, ctx: &AppCtx, mark_watched: bool) {
        let (pos, dur) = {
            let ck = self.clock.lock().unwrap();
            (ck.base_pos, ck.duration)
        };
        if mark_watched {
            self.record_current_sync_item(dur.max(pos), dur, true);
            return;
        }
        if pos > 2.0 {
            self.record_current_sync_item(pos, dur, false);
            let c = ctx.clone();
            std::thread::spawn(move || {
                let _ = c.core.emby_report_progress(json!({
                    "pos": pos,
                    "paused": true,
                }));
            });
        }
    }

    /// 独立播放窗退出时把会话期间所有切集/终态进度（以及起播错误提示）原子写入 result_path 供主进程 0ms 读取。
    fn flush_exit_sync_file(&self) {
        let Some(path) = self.result_path.lock().ok().and_then(|g| g.clone()) else {
            return;
        };
        let updates = self
            .exit_sync_updates
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let error_toast = self
            .pending_error_toast
            .lock()
            .ok()
            .and_then(|g| g.clone());
        if updates.is_empty() && error_toast.is_none() {
            return;
        }
        let payload = PlaybackExitSync {
            updates,
            error_toast,
        };
        if let Ok(bytes) = serde_json::to_vec(&payload) {
            let tmp = path.with_extension("tmp");
            if std::fs::write(&tmp, &bytes).is_ok() {
                if std::fs::rename(&tmp, &path).is_err() {
                    let _ = std::fs::remove_file(&path);
                    let _ = std::fs::rename(&tmp, &path);
                }
            }
        }
    }

    /// 进程退出路径：在事件循环结束后统一完成窗口几何、本地进度、解绑与停播上报（绝不阻塞 UI 线程）。
    pub fn stop_for_exit(&self, ctx: &AppCtx) {
        if let Some(bytes) = self.pending_exit_player_window_json.lock().unwrap().take() {
            let _ = std::fs::write(ctx.data_dir.join("player_window.json"), bytes);
        }
        if let Some((local_path, save_pos, final_pos, final_dur)) =
            self.pending_exit_local_save.lock().unwrap().take()
        {
            ctx.save_local_progress(&local_path, save_pos);
            self.persist_source_history(ctx, final_pos, final_dur, false);
        }
        let pending_pos = self.pending_exit_stop_pos.lock().unwrap().take();
        if self.is_standalone() {
            self.flush_exit_sync_file();
            if let Some(pos) = pending_pos {
                let _ = ctx
                    .core
                    .player_stop_playback(json!({ "pos": pos, "fast_exit": true }));
            }
            return;
        }
        let op_mu = self.host.lock().unwrap().op_lock();
        VideoSurfaceHost::detach_guarded(&op_mu, &self.host, &ctx.core);
        if let Some(pos) = pending_pos {
            let _ = ctx.core.player_stop_playback(json!({ "pos": pos }));
            return;
        }
        self.stop_inner(ctx, true);
    }

    /// 统一整机关闭出口（右上角 × / 任务栏关闭 / Alt+F4，无论焦点在主窗还是播放浮层）：
    /// 0ms 纯内存采样 + 瞬时隐藏所有窗口并退出事件循环，把磁盘写入、detach 与停播 RPC 统一交由退出后的 stop_for_exit 完成。
    pub fn shutdown_app(&self, ctx: &AppCtx) {
        self.tick_gen.fetch_add(1, Ordering::AcqRel);
        let was_playing = self.playing.swap(false, Ordering::AcqRel);
        win_chrome::set_keep_awake_on_current_thread(false);

        if was_playing {
            let (final_pos, final_dur) = {
                let ck = self.clock.lock().unwrap();
                (ck.base_pos, ck.duration)
            };
            let local_path = self
                .active_item
                .read()
                .ok()
                .map(|a| a.local_path.clone())
                .unwrap_or_default();
            if !local_path.is_empty() {
                let save_pos = if final_dur > 30.0 && final_pos / final_dur >= 0.92 {
                    0.0
                } else {
                    final_pos
                };
                *self.pending_exit_local_save.lock().unwrap() =
                    Some((local_path, save_pos, final_pos, final_dur));
            }
            let final_reported = if final_dur > 0.0 && final_pos >= final_dur - 2.0 {
                final_dur
            } else {
                final_pos
            };
            self.record_current_sync_item(final_reported, final_dur, false);
            *self.pending_exit_stop_pos.lock().unwrap() = Some(final_reported);
        }

        self.with_host_window(ctx, |win| {
            win_chrome::detach_player_overlay(win);
        });
        if let Some(ov) = self.overlay.upgrade() {
            win_chrome::set_overlay_cursor_hidden(ov.window(), false);
            ov.set_drawer_tab("".into());
            let _ = ov.hide();
        }
        // 纯内存采样播放窗口位置/尺寸，随后 0ms 立即隐藏视频层与宿主窗（落盘交由 stop_for_exit）
        if let Some(hw) = self.host_ui.as_ref().and_then(|w| w.upgrade()) {
            if let Some((w, h, maxed)) = win_chrome::read_window_memory(hw.window()) {
                let mut v = json!({
                    "w": w,
                    "h": h,
                    "max": maxed,
                });
                if let Some((x, y)) = win_chrome::read_window_pos(hw.window()) {
                    v["x"] = json!(x);
                    v["y"] = json!(y);
                }
                if let Ok(bytes) = serde_json::to_vec_pretty(&v) {
                    *self.pending_exit_player_window_json.lock().unwrap() = Some(bytes);
                }
            }
            {
                let host = self.host.lock().unwrap();
                host.hide();
            }
            let _ = hw.hide();
        }
        if let Some(ui) = ctx.ui.upgrade() {
            ui.set_playing_active(false);
            let _ = ui.hide();
        }
        let _ = slint::quit_event_loop();
    }

    fn stop_inner(&self, ctx: &AppCtx, wait_report: bool) {
        self.tick_gen.fetch_add(1, Ordering::AcqRel);
        self.stats_visible.store(false, Ordering::SeqCst);
        let was_playing = self.playing.swap(false, Ordering::AcqRel);
        // #67: 停播立即释放防待机状态，恢复系统电源休眠策略
        win_chrome::set_keep_awake_on_current_thread(false);

        let (final_pos, final_dur) = {
            let ck = self.clock.lock().unwrap();
            (ck.base_pos, ck.duration)
        };
        let (local_path, played_item_id) = self
            .active_item
            .read()
            .ok()
            .map(|a| (a.local_path.clone(), a.item_id.clone()))
            .unwrap_or_default();
        self.with_host_window(ctx, |win| {
            win_chrome::detach_player_overlay(win);
        });
        if let Some(ov) = self.overlay.upgrade() {
            win_chrome::set_overlay_cursor_hidden(ov.window(), false);
            let _ = ov.hide();
        }
        // UI 线程先 0ms 隐藏视频子窗，解绑 mpv/SwapChain 与磁盘落盘统一后置到后台线程，消除退播瞬间卡死
        let op_mu = {
            let host = self.host.lock().unwrap();
            host.hide();
            host.op_lock()
        };
        if let Some(ui) = ctx.ui.upgrade() {
            ui.set_playing_active(false);
            if ui.window().is_fullscreen() {
                let _ = win_chrome::set_fullscreen_safe(ui.window(), false);
            }
            // 退播后把键盘焦点交回主窗 FocusScope，全局快捷键立即恢复响应
            win_chrome::focus_window(ui.window());
            ui.invoke_focus_root();
        }
        if was_playing {
            let final_reported = if final_dur > 0.0 && final_pos >= final_dur - 2.0 {
                final_dur
            } else {
                final_pos
            };
            self.record_current_sync_item(final_reported, final_dur, false);
            let exit_sync = self
                .exit_sync_updates
                .lock()
                .map(|mut g| PlaybackExitSync {
                    updates: std::mem::take(&mut *g),
                    error_toast: None,
                })
                .unwrap_or_default();
            let has_emby = local_path.is_empty() && !played_item_id.is_empty();
            let save_local = if !local_path.is_empty() {
                let save_pos = if final_dur > 30.0 && final_pos / final_dur >= 0.92 {
                    0.0
                } else {
                    final_pos
                };
                Some((local_path, save_pos))
            } else {
                None
            };
            let source_hist_snap = save_local.as_ref().and_then(|_| {
                self.active_item
                    .read()
                    .ok()
                    .filter(|a| !a.source_entry_id.is_empty())
                    .map(|a| {
                        (
                            a.source_server_id.clone(),
                            a.source_entry_id.clone(),
                            a.source_entry_name.clone(),
                            a.source_dir_path.clone(),
                            a.source_entry_raw.clone(),
                        )
                    })
            });

            if wait_report {
                VideoSurfaceHost::detach_guarded(&op_mu, &self.host, &ctx.core);
                if let Some((lp, save_pos)) = save_local {
                    ctx.save_local_progress(&lp, save_pos);
                    self.persist_source_history(ctx, final_pos, final_dur, false);
                }
                let _ = ctx
                    .core
                    .player_stop_playback(json!({ "pos": final_reported }));
            } else {
                let c = ctx.clone();
                let should_sync_detail = has_emby && !exit_sync.updates.is_empty();
                let core_stop = ctx.core.clone();
                let host_bg = Arc::clone(&self.host);
                // 将 mpv 解绑、本地/源历史落盘与 MetaCache/详情页同步全部移出 UI 线程，op_mu 保证与快速重播串行无竞态
                std::thread::spawn(move || {
                    VideoSurfaceHost::detach_guarded(&op_mu, &host_bg, &core_stop);
                    if let Some((lp, save_pos)) = save_local {
                        c.save_local_progress(&lp, save_pos);
                        if let Some((srv_id, file_id, name, dir_path, raw)) = source_hist_snap {
                            let is_done = final_dur > 60.0 && final_pos >= final_dur * 0.92;
                            let mut payload = serde_json::Map::new();
                            if !srv_id.is_empty() {
                                payload.insert("server_id".into(), json!(srv_id));
                            }
                            payload.insert("source_kind".into(), json!("quark"));
                            payload.insert("file_id".into(), json!(file_id));
                            if !name.is_empty() {
                                payload.insert("name".into(), json!(name));
                            }
                            if !dir_path.is_empty() {
                                payload.insert("dir_path".into(), json!(dir_path));
                            }
                            payload.insert("pos_secs".into(), json!(final_pos.max(0.0)));
                            if final_dur > 0.0 {
                                payload.insert("dur_secs".into(), json!(final_dur));
                            }
                            payload.insert("finished".into(), json!(is_done));
                            if !raw.is_null() {
                                payload.insert("raw".into(), raw);
                            }
                            let _ = c.core.call("source.historySave", Value::Object(payload));
                        }
                    }
                    let focus_ep_hint = if should_sync_detail {
                        let (ui_patch, hint) =
                            crate::pages::detail::prepare_playback_sync(&c, &exit_sync);
                        if let Some(patch) = ui_patch {
                            let c_ui = c.clone();
                            let ui_w = c.ui.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(ui) = ui_w.upgrade() {
                                    crate::pages::detail::apply_playback_ui_patch(&ui, &c_ui, patch);
                                }
                            });
                        }
                        hint
                    } else {
                        None
                    };
                    let _ = core_stop.player_stop_playback(json!({ "pos": final_reported }));
                    if has_emby {
                        crate::pages::detail::reconcile_current_after_playback(&c, focus_ep_hint);
                        crate::pages::home::refresh_resume_only(&c);
                    }
                });
            }
        } else if wait_report {
            VideoSurfaceHost::detach_guarded(&op_mu, &self.host, &ctx.core);
        } else {
            let host_bg = Arc::clone(&self.host);
            let core_stop = ctx.core.clone();
            std::thread::spawn(move || {
                VideoSurfaceHost::detach_guarded(&op_mu, &host_bg, &core_stop);
            });
        }
    }

    fn refresh_cursor_hover_zones(&self) -> (bool, bool, bool) {
        let (parent_hwnd, scale) = {
            let ck = self.clock.lock().unwrap();
            (ck.parent_hwnd, ck.scale_factor.max(1.0))
        };
        let (in_client, is_fg, screen_pos, in_top, in_bottom) =
            sample_cursor_state(parent_hwnd, scale);
        let now = Instant::now();
        let mut ck = self.clock.lock().unwrap();
        ck.cursor_in_client = in_client;
        ck.cursor_foreground = is_fg;
        if let Some(pos) = screen_pos {
            let moved = ck
                .last_cursor_pos
                .map(|prev| win_chrome::cursor_moved_past_jitter(prev, pos))
                .unwrap_or(true);
            if moved {
                ck.last_cursor_pos = Some(pos);
                ck.last_cursor_move = now;
            }
        }
        ck.in_top_zone = in_top;
        ck.in_bottom_zone = in_bottom;
        if in_top {
            ck.last_top_hover = Some(now);
        }
        if in_bottom {
            ck.last_bottom_hover = Some(now);
        }
        let (wt, wb) = compute_osd_visibility(&ck, now);
        let hide = compute_cursor_hidden(&ck, now, wt, wb);
        (wt, wb, hide)
    }

    fn sync_overlay_geometry(&self, parent_hwnd: isize, ov: &PlayerOverlayWindow) {
        if !self.playing.load(Ordering::Acquire) {
            return;
        }
        let hwnd = HWND(parent_hwnd as *mut std::ffi::c_void);
        unsafe {
            if IsIconic(hwnd).as_bool() {
                if let Some(ov_hwnd) = hwnd_from_slint_window(ov.window()) {
                    let _ = ShowWindow(HWND(ov_hwnd as *mut std::ffi::c_void), SW_HIDE);
                }
                return;
            }
        }
        let mut rc = RECT::default();
        unsafe {
            if GetClientRect(hwnd, &mut rc).is_err() {
                return;
            }
        }
        let w = (rc.right - rc.left).max(1);
        let h = (rc.bottom - rc.top).max(1);
        {
            let mut ck = self.clock.lock().unwrap();
            ck.viewport_w = w as f64;
            ck.viewport_h = h as f64;
            ck.scale_factor = ov.window().scale_factor().max(1.0) as f64;
            ck.parent_hwnd = parent_hwnd;
        }

        let screen_rect = {
            let host = self.host.lock().unwrap();
            host.sync_bounds(0, 0, w, h);
            host.screen_rect(rc)
        };

        if let Some(sr) = screen_rect {
            let sw = (sr.right - sr.left).max(1);
            let sh = (sr.bottom - sr.top).max(1);
            if let Some(ov_hwnd) = hwnd_from_slint_window(ov.window()) {
                let oh = HWND(ov_hwnd as *mut std::ffi::c_void);
                let mut cur = RECT::default();
                let already_aligned = unsafe { GetWindowRect(oh, &mut cur).is_ok() }
                    && cur.left == sr.left
                    && cur.top == sr.top
                    && (cur.right - cur.left) == sw
                    && (cur.bottom - cur.top) == sh;
                if !already_aligned {
                    // 仅用一次原生 Win32 SetWindowPos 同步位置与尺寸，避免与 Slint set_position/set_size 重复触发双次重排与抖动
                    unsafe {
                        let _ = SetWindowPos(
                            oh,
                            None,
                            sr.left,
                            sr.top,
                            sw,
                            sh,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                        let _ = ShowWindow(oh, SW_SHOWNOACTIVATE);
                    }
                }
            } else {
                ov.window()
                    .set_position(PhysicalPosition::new(sr.left, sr.top));
                ov.window()
                    .set_size(PhysicalSize::new(sw as u32, sh as u32));
            }
        }
    }
}

fn hwnd_from_slint_window(w: &slint::Window) -> Option<isize> {
    let wh = w.window_handle();
    let handle = wh.window_handle().ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

fn client_size(parent_hwnd: isize) -> (i32, i32) {
    let mut rc = RECT::default();
    unsafe {
        if GetClientRect(HWND(parent_hwnd as *mut std::ffi::c_void), &mut rc).is_ok() {
            return ((rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1));
        }
    }
    (1280, 720)
}

fn fmt_time(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    let h = s / 3600;
    let m = (s % 3600) / 60;
    let sec = s % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{sec:02}")
    } else {
        format!("{m:02}:{sec:02}")
    }
}

/// #55: 计算长按右键的临时快进倍速：当当前/默认倍速本身已 ≥2.0x 时自动递增至更高档，
/// 杜绝「默认 2.0x 时长按快进还是 2.0x 等于没加速」。
pub fn compute_temp_boost_speed(base: f64) -> f64 {
    let b = base.clamp(0.25, 4.0);
    if b < 1.5 {
        2.0
    } else if b < 2.0 {
        3.0
    } else {
        ((b * 1.5) * 10.0).round() / 10.0
    }
    .min(4.0)
}

/// #63: 将 Slint `KeyEvent` 文本与修饰键转换为 mpv `keypress` 认识的键名，
/// 使 `userdata/mpv/effective/input.conf` 中的自定义快捷键正常生效。
pub fn slint_key_to_mpv_name(text: &str, ctrl: bool, alt: bool, shift: bool) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    let ch = text.chars().next()?;
    let special = match ch {
        '\u{0008}' => Some("BS"),
        '\u{0009}' => Some("TAB"),
        '\u{000a}' | '\u{000d}' => Some("ENTER"),
        '\u{001b}' => Some("ESC"),
        '\u{007f}' => Some("DEL"),
        ' ' => Some("SPACE"),
        '\u{f700}' => Some("UP"),
        '\u{f701}' => Some("DOWN"),
        '\u{f702}' => Some("LEFT"),
        '\u{f703}' => Some("RIGHT"),
        '\u{f704}' => Some("F1"),
        '\u{f705}' => Some("F2"),
        '\u{f706}' => Some("F3"),
        '\u{f707}' => Some("F4"),
        '\u{f708}' => Some("F5"),
        '\u{f709}' => Some("F6"),
        '\u{f70a}' => Some("F7"),
        '\u{f70b}' => Some("F8"),
        '\u{f70c}' => Some("F9"),
        '\u{f70d}' => Some("F10"),
        '\u{f70e}' => Some("F11"),
        '\u{f70f}' => Some("F12"),
        '\u{f727}' => Some("INS"),
        '\u{f728}' => Some("DEL"),
        '\u{f729}' => Some("HOME"),
        '\u{f72b}' => Some("END"),
        '\u{f72c}' => Some("PGUP"),
        '\u{f72d}' => Some("PGDWN"),
        _ => None,
    };

    let (base, include_shift) = if let Some(sp) = special {
        (sp.to_string(), shift)
    } else if ch.is_control() || ('\u{e000}'..='\u{f8ff}').contains(&ch) {
        // 忽略独立修饰键或未知私有区码位
        return None;
    } else {
        // 可打印字符：Shift+字母在 mpv 里直接表示大写字母（如 G），仅对非字母或特殊键显式加 Shift+
        (text.to_string(), shift && !ch.is_ascii_alphabetic() && !ch.is_ascii_punctuation())
    };

    let mut out = String::new();
    if ctrl {
        out.push_str("Ctrl+");
    }
    if alt {
        out.push_str("Alt+");
    }
    if include_shift {
        out.push_str("Shift+");
    }
    out.push_str(&base);
    Some(out)
}

const OSD_TOP_HOT_ZONE_LOGICAL: f64 = 78.0;
const OSD_BOTTOM_HOT_ZONE_LOGICAL: f64 = 118.0;
const OSD_LEAVE_GRACE_MS: u64 = 180;
const CURSOR_AUTO_HIDE_MS: u64 = 2200;

/// 纯逻辑判定光标坐标（相对窗口顶部的逻辑像素）落入顶部热区还是底部热区。
fn classify_osd_hover_zone(rel_y_logical: f64, win_h_logical: f64) -> (bool, bool) {
    if win_h_logical <= 1.0 || rel_y_logical < 0.0 || rel_y_logical > win_h_logical {
        return (false, false);
    }
    let in_top = rel_y_logical <= OSD_TOP_HOT_ZONE_LOGICAL;
    let in_bottom = rel_y_logical >= (win_h_logical - OSD_BOTTOM_HOT_ZONE_LOGICAL).max(0.0);
    (in_top, in_bottom)
}

/// 复用一次 `GetCursorPos` + `GetWindowRect` 返回 `(in_client, is_foreground, screen_pos, in_top, in_bottom)`。
fn sample_cursor_state(
    parent_hwnd: isize,
    scale_factor: f64,
) -> (bool, bool, Option<(i32, i32)>, bool, bool) {
    if parent_hwnd == 0 {
        return (false, false, None, false, false);
    }
    let is_fg = win_chrome::is_player_window_foreground(parent_hwnd);
    let mut pt = POINT::default();
    let mut wrc = RECT::default();
    let ok = unsafe {
        GetCursorPos(&mut pt).is_ok()
            && GetWindowRect(HWND(parent_hwnd as *mut std::ffi::c_void), &mut wrc).is_ok()
    };
    if !ok {
        return (false, is_fg, None, false, false);
    }
    let in_client = pt.x >= wrc.left && pt.x <= wrc.right && pt.y >= wrc.top && pt.y <= wrc.bottom;
    if !is_fg || !in_client {
        return (in_client, is_fg, Some((pt.x, pt.y)), false, false);
    }
    let sf = scale_factor.max(1.0);
    let rel_y = (pt.y - wrc.top) as f64 / sf;
    let win_h = (wrc.bottom - wrc.top) as f64 / sf;
    let (in_top, in_bottom) = classify_osd_hover_zone(rel_y, win_h);
    (true, true, Some((pt.x, pt.y)), in_top, in_bottom)
}

/// 播放中光标静止超过 2.2 秒且无任何 OSD/抽屉/暂停/倍速状态时自动隐藏系统光标。
fn compute_cursor_hidden(ck: &PlaybackClock, now: Instant, top_bar: bool, bottom_bar: bool) -> bool {
    ck.cursor_foreground
        && ck.cursor_in_client
        && !top_bar
        && !bottom_bar
        && !ck.drawer_open
        && !ck.paused
        && ck.pre_boost_speed.is_none()
        && now.saturating_duration_since(ck.last_cursor_move) >= Duration::from_millis(CURSOR_AUTO_HIDE_MS)
}

/// 顶栏与底部进度条独立显隐规则：
/// - 鼠标在顶部热区（或右侧抽屉打开）→ 显示上栏；移开约 180ms 后隐藏
/// - 鼠标在底部进度条热区（或正在拖动进度条 / 抽屉打开 / 键盘快进短暂预览）→ 显示底部控制栏；移开约 180ms 后隐藏
/// - 鼠标在画面中间移动或移出窗口 → 两者均隐藏，绝不遮挡画面与字幕
fn compute_osd_visibility(ck: &PlaybackClock, now: Instant) -> (bool, bool) {
    let grace = Duration::from_millis(OSD_LEAVE_GRACE_MS);
    let top_grace = ck
        .last_top_hover
        .map(|t| now.saturating_duration_since(t) < grace)
        .unwrap_or(false);
    let bottom_grace = ck
        .last_bottom_hover
        .map(|t| now.saturating_duration_since(t) < grace)
        .unwrap_or(false);
    let bottom_peek = ck.bottom_peek_until.map(|t| now < t).unwrap_or(false);

    let top = ck.drawer_open || ck.in_top_zone || top_grace;
    let bottom = ck.drawer_open || ck.seek_dragging || ck.in_bottom_zone || bottom_grace || bottom_peek;
    (top, bottom)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum SkipAction {
    SeekIntro(f64, f64),
    SeekOutroPreview(f64, f64),
    NextEpisodeOutro,
}

fn decide_skip_action(
    pos: f64,
    dur: f64,
    intro: Option<(f64, f64)>,
    outro: Option<(f64, f64)>,
    has_next_ep: bool,
) -> (Option<SkipAction>, String) {
    if let Some((s, e)) = intro {
        if e > s + 0.5 && pos >= (s - 0.5).max(0.0) && pos < e - 0.3 {
            return (Some(SkipAction::SeekIntro(s, e)), "跳过片头".into());
        }
    }
    if let Some((s, e)) = outro {
        if e > s + 0.5 && pos >= (s - 0.5).max(0.0) && pos < e - 0.3 {
            // 若片尾结束点距离本集结尾超过 5 秒，说明后面有结尾预告/彩蛋，跳过片尾后精准落到预告起点
            if dur > 0.0 && e < dur - 5.0 {
                return (Some(SkipAction::SeekOutroPreview(s, e)), "跳过片尾 · 看预告".into());
            }
            if has_next_ep {
                return (Some(SkipAction::NextEpisodeOutro), "跳过片尾 · 下一集".into());
            }
            return (Some(SkipAction::SeekOutroPreview(s, e)), "跳过片尾".into());
        }
    }
    (None, String::new())
}

fn skip_intro_window_max(dur: f64, intro_end: f64) -> f64 {
    if dur <= 1.0 {
        return 600.0_f64.max(intro_end + 60.0);
    }
    let base = (dur * 0.45).min(600.0).max(60.0_f64.min(dur));
    let needed = if intro_end > 0.0 { (intro_end + 60.0).min(dur) } else { 0.0 };
    base.max(needed).clamp(1.0, dur)
}

fn skip_outro_window_min(dur: f64, outro_start: f64) -> f64 {
    if dur <= 1.0 {
        return 0.0;
    }
    let base_span = (dur * 0.45).min(600.0).max(60.0_f64.min(dur));
    let needed_span = if outro_start > 0.0 && outro_start < dur {
        (dur - outro_start + 60.0).min(dur)
    } else {
        0.0
    };
    (dur - base_span.max(needed_span)).max(0.0)
}

fn format_intro_range_label(start: f64, end: f64) -> String {
    if end <= start + 0.5 {
        return "未设置".into();
    }
    if start >= 3.0 {
        format!("跳过 {} · 留开头 {}", fmt_time(end - start), fmt_time(start))
    } else {
        format!("跳过 {}", fmt_time(end - start))
    }
}

fn format_outro_range_label(start: f64, end: f64, dur: f64) -> String {
    if end <= start + 0.5 {
        return "未设置".into();
    }
    if dur > 0.0 && end < dur - 5.0 {
        format!("跳过 {} · 留预告 {}", fmt_time(end - start), fmt_time(dur - end))
    } else {
        format!("跳过 {} · 切下一集", fmt_time(end - start))
    }
}

fn format_shortcut_badge(combo: &str) -> String {
    combo
        .split('+')
        .map(|part| match part {
            "enter" => "Enter".to_string(),
            "space" => "Space".to_string(),
            "escape" => "Esc".to_string(),
            "tab" => "Tab".to_string(),
            "ctrl" => "Ctrl".to_string(),
            "alt" => "Alt".to_string(),
            "shift" => "Shift".to_string(),
            other => {
                let mut chs = other.chars();
                match chs.next() {
                    Some(c) => format!("{}{}", c.to_ascii_uppercase(), chs.as_str()),
                    None => String::new(),
                }
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

fn load_persisted_aspect(data_dir: &std::path::Path) -> String {
    let raw = std::fs::read_to_string(data_dir.join("aspect_ratio.txt")).unwrap_or_default();
    let trimmed = raw.trim();
    match trimmed {
        "auto" | "cover" | "autocrop" | "stretch" | "4:3" | "16:9" | "16:10" | "2.35:1"
        | "21:9" | "mirror" => trimmed.to_string(),
        _ => "auto".to_string(),
    }
}

fn apply_aspect_ratio(ctx: &AppCtx, mode: &str) {
    let _ = ctx
        .core
        .player_mpv_command(json!({ "args": ["vf", "remove", "@autocrop"] }));
    let _ = ctx
        .core
        .player_mpv_command(json!({ "args": ["vf", "remove", "@mirror"] }));
    match mode {
        "auto" => {
            let _ = ctx.core.player_set_aspect_ratio(json!({ "ratio": "-1" }));
        }
        "cover" => {
            let _ = ctx.core.player_set_aspect_ratio(json!({ "ratio": "cover" }));
        }
        "stretch" => {
            let _ = ctx.core.player_set_aspect_ratio(json!({ "ratio": "-2" }));
        }
        "autocrop" => {
            let _ = ctx.core.player_set_aspect_ratio(json!({ "ratio": "-1" }));
            let _ = ctx
                .core
                .player_mpv_command(json!({ "args": ["vf", "add", "@autocrop:cropdetect=24:2:0"] }));
        }
        "mirror" => {
            let _ = ctx.core.player_set_aspect_ratio(json!({ "ratio": "-1" }));
            let _ = ctx.core.player_mpv_command(json!({
                "args": [
                    "vf",
                    "add",
                    "@mirror:lavfi=[split[a][b];[a]scale=iw*16/9:ih,boxblur=20:5[bg];[b]scale=iw:ih[fg];[bg][fg]overlay=(W-w)/2:(H-h)/2]"
                ]
            }));
        }
        other => {
            let _ = ctx.core.player_set_aspect_ratio(json!({ "ratio": other }));
        }
    }
}

fn format_version_sublabel(container: &str, bitrate: i64, size_bytes: f64) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(3);
    if !container.trim().is_empty() {
        parts.push(container.trim().to_string());
    }
    if bitrate > 0 {
        if bitrate >= 1_000_000 {
            parts.push(format!("{:.2} Mbps", bitrate as f64 / 1_000_000.0));
        } else {
            parts.push(format!("{} kbps", bitrate / 1000));
        }
    }
    if size_bytes > 0.0 {
        if size_bytes >= 1_073_741_824.0 {
            parts.push(format!("{:.2} GB", size_bytes / 1_073_741_824.0));
        } else {
            parts.push(format!("{:.0} MB", size_bytes / 1_048_576.0));
        }
    }
    parts.join(" · ")
}

impl PlayerController {
    fn toggle_stats(self: &Arc<Self>, ctx: &AppCtx) {
        let next = !self.stats_visible.load(Ordering::SeqCst);
        self.stats_visible.store(next, Ordering::SeqCst);
        if let Some(ov) = self.overlay.upgrade() {
            ov.set_stats_visible(next);
            if next && ov.get_stats_rows().row_count() == 0 {
                let loading = vec![MediaInfoKv {
                    key: SharedString::from("状态"),
                    value: SharedString::from("正在读取实时播放参数..."),
                }];
                ov.set_stats_rows(ModelRc::from(Rc::new(VecModel::from(loading))));
            }
        }
        if !next {
            return;
        }
        if self.stats_loop_running.swap(true, Ordering::SeqCst) {
            return;
        }
        let ctx_c = ctx.clone();
        let ctrl_c = Arc::clone(self);
        std::thread::spawn(move || {
            loop {
                if !ctrl_c.stats_visible.load(Ordering::SeqCst)
                    || !ctrl_c.playing.load(Ordering::Acquire)
                {
                    break;
                }
                let iconic = ctrl_c
                    .host
                    .lock()
                    .ok()
                    .and_then(|h| {
                        let raw = h.parent_hwnd();
                        if raw != 0 {
                            Some(unsafe { IsIconic(HWND(raw as *mut std::ffi::c_void)).as_bool() })
                        } else {
                            None
                        }
                    })
                    .unwrap_or(false);
                if iconic {
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
                let speed_cur = ctrl_c.clock.lock().map(|c| c.speed).unwrap_or(1.0);
                let rows = match ctx_c.core.call("player.opts", json!({})) {
                    Ok(opts) => format_player_stats_rows(&opts, speed_cur),
                    Err(e) => vec![("读取失败".into(), e.advice().to_string())],
                };
                let ov_w = ctrl_c.overlay.clone();
                let vis_flag = Arc::clone(&ctrl_c.stats_visible);
                let post_ok = slint::invoke_from_event_loop(move || {
                    if let Some(ov) = ov_w.upgrade() {
                        if ov.get_stats_visible() {
                            let existing = ov.get_stats_rows();
                            if let Some(vm) =
                                existing.as_any().downcast_ref::<VecModel<MediaInfoKv>>()
                            {
                                if vm.row_count() == rows.len() {
                                    for (i, (k, v)) in rows.into_iter().enumerate() {
                                        let next = MediaInfoKv {
                                            key: SharedString::from(k),
                                            value: SharedString::from(v),
                                        };
                                        if vm.row_data(i).as_ref() != Some(&next) {
                                            vm.set_row_data(i, next);
                                        }
                                    }
                                    return;
                                }
                            }
                            let model: Vec<MediaInfoKv> = rows
                                .into_iter()
                                .map(|(k, v)| MediaInfoKv {
                                    key: SharedString::from(k),
                                    value: SharedString::from(v),
                                })
                                .collect();
                            ov.set_stats_rows(ModelRc::from(Rc::new(VecModel::from(model))));
                        }
                    } else {
                        vis_flag.store(false, Ordering::SeqCst);
                    }
                })
                .is_ok();
                if !post_ok {
                    break;
                }
                for _ in 0..10 {
                    if !ctrl_c.stats_visible.load(Ordering::SeqCst) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            ctrl_c.stats_loop_running.store(false, Ordering::SeqCst);
        });
    }
}

fn opt_str(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "no" && *s != "none" && *s != "nil")
        .unwrap_or("")
        .to_string()
}

fn opt_f64(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(|x| {
        x.as_f64()
            .or_else(|| x.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
    })
}

fn fmt_bitrate_bps(bps: f64) -> String {
    if bps <= 0.0 {
        return String::new();
    }
    if bps >= 1_000_000.0 {
        format!("{:.2} Mbps", bps / 1_000_000.0)
    } else {
        format!("{:.0} kbps", bps / 1_000.0)
    }
}

fn format_player_stats_rows(opts: &Value, speed: f64) -> Vec<(String, String)> {
    let mut rows: Vec<(String, String)> = Vec::new();

    // 1. 视频编码 + 容器
    let vcodec = opt_str(opts, "video-codec");
    let vfmt = opt_str(opts, "video-format");
    let ffmt = opt_str(opts, "file-format");
    let codec_main = if !vcodec.is_empty() {
        vcodec
    } else {
        vfmt.to_uppercase()
    };
    if !codec_main.is_empty() {
        let mut s = codec_main;
        if let Some(first_fmt) = ffmt.split(',').next().filter(|x| !x.is_empty()) {
            if !s.to_lowercase().contains(&first_fmt.to_lowercase()) {
                s = format!("{s} ({first_fmt})");
            }
        }
        rows.push(("视频编码".into(), s));
    }

    // 2. 分辨率
    let vw = opt_str(opts, "video-params/w");
    let vh = opt_str(opts, "video-params/h");
    let dw = opt_str(opts, "dwidth");
    let dh = opt_str(opts, "dheight");
    if !vw.is_empty() && !vh.is_empty() {
        let res = if !dw.is_empty() && !dh.is_empty() && (dw != vw || dh != vh) {
            format!("{vw}×{vh} → {dw}×{dh}")
        } else {
            format!("{vw}×{vh}")
        };
        rows.push(("画面分辨率".into(), res));
    } else if !dw.is_empty() && !dh.is_empty() {
        rows.push(("画面分辨率".into(), format!("{dw}×{dh}")));
    }

    // 3. 解码方式（硬解 / 软解）
    let hwdec_cur = opt_str(opts, "hwdec-current");
    let vo_cur = opt_str(opts, "current-vo");
    let dec_str = if !hwdec_cur.is_empty() {
        format!("{hwdec_cur}（硬解）")
    } else {
        "软解 (CPU)".into()
    };
    let dec_full = if !vo_cur.is_empty() {
        format!("{dec_str} · {vo_cur}")
    } else {
        dec_str
    };
    rows.push(("解码 / 渲染".into(), dec_full));

    // 4. 色彩与像素格式
    let pix = {
        let hw = opt_str(opts, "video-params/hw-pixelformat");
        let sw = opt_str(opts, "video-params/pixelformat");
        if !hw.is_empty() { hw } else { sw }
    };
    let prim = opt_str(opts, "video-params/primaries");
    let gamma = opt_str(opts, "video-params/gamma");
    let mut color_parts = Vec::new();
    if !pix.is_empty() {
        color_parts.push(pix);
    }
    if !prim.is_empty() || !gamma.is_empty() {
        let hdr = matches!(gamma.as_str(), "pq" | "hlg" | "dovi");
        let cg = match (prim.is_empty(), gamma.is_empty()) {
            (false, false) => format!("{prim}/{gamma}"),
            (false, true) => prim,
            (true, false) => gamma,
            _ => String::new(),
        };
        if hdr {
            color_parts.push(format!("{cg} HDR"));
        } else if !cg.is_empty() {
            color_parts.push(cg);
        }
    }
    if !color_parts.is_empty() {
        rows.push(("像素 / 色彩".into(), color_parts.join(" · ")));
    }

    // 5. 帧率（原片 → 实时输出 / 屏幕刷新率）
    let src_fps = opt_f64(opts, "container-fps").unwrap_or(0.0);
    let out_fps = opt_f64(opts, "estimated-vf-fps").unwrap_or(0.0);
    let disp_fps = opt_f64(opts, "display-fps").unwrap_or(0.0);
    if src_fps > 0.0 || out_fps > 0.0 {
        let mut s = if src_fps > 0.0 && out_fps > 0.0 {
            format!("{src_fps:.2} → {out_fps:.2} fps")
        } else if out_fps > 0.0 {
            format!("{out_fps:.2} fps")
        } else {
            format!("{src_fps:.2} fps")
        };
        if disp_fps > 1.0 {
            s.push_str(&format!("（屏 {:.0}Hz）", disp_fps));
        }
        rows.push(("帧率 (原→实)".into(), s));
    }

    // 6. 丢帧统计
    let drop_vo = opt_f64(opts, "frame-drop-count").unwrap_or(0.0).round() as i64;
    let drop_dec = opt_f64(opts, "decoder-frame-drop-count").unwrap_or(0.0).round() as i64;
    rows.push(("丢帧统计".into(), format!("渲染 {drop_vo} · 解码 {drop_dec}")));

    // 7. 实时码率
    let vb = opt_f64(opts, "video-bitrate").unwrap_or(0.0);
    let ab = opt_f64(opts, "audio-bitrate").unwrap_or(0.0);
    if vb > 0.0 || ab > 0.0 {
        let mut bp = Vec::new();
        if vb > 0.0 {
            bp.push(format!("视频 {}", fmt_bitrate_bps(vb)));
        }
        if ab > 0.0 {
            bp.push(format!("音频 {}", fmt_bitrate_bps(ab)));
        }
        rows.push(("实时码率".into(), bp.join(" · ")));
    }

    // 8. 音频参数
    let acodec = opt_str(opts, "audio-codec-name");
    let ch = opt_str(opts, "audio-params/channel-count");
    let sr = opt_f64(opts, "audio-params/samplerate").unwrap_or(0.0);
    if !acodec.is_empty() {
        let mut ap = vec![acodec.to_uppercase()];
        if !ch.is_empty() {
            ap.push(format!("{ch}ch"));
        }
        if sr > 0.0 {
            ap.push(format!("{:.1} kHz", sr / 1000.0));
        }
        rows.push(("音频参数".into(), ap.join(" · ")));
    }

    // 9. 着色器 / 补帧滤镜状态
    let shaders = opt_str(opts, "glsl-shaders");
    let vf = opt_str(opts, "vf");
    let mut enh = Vec::new();
    if !shaders.is_empty() {
        let cnt = shaders
            .split(|c| c == ';' || c == ',')
            .filter(|s| !s.trim().is_empty())
            .count();
        let low_shaders = shaders.to_lowercase();
        if low_shaders.contains("anime4k") {
            let tier_tag = if low_shaders.contains("_vl.glsl") {
                "高质"
            } else if low_shaders.contains("_s.glsl") || low_shaders.contains("_m.glsl") {
                "轻量"
            } else {
                ""
            };
            if tier_tag.is_empty() {
                enh.push(format!("Anime4K ({cnt} 链)"));
            } else {
                enh.push(format!("Anime4K {tier_tag} ({cnt} 链)"));
            }
        } else {
            enh.push(format!("着色器 ({cnt})"));
        }
    }
    if !vf.is_empty() {
        let low = vf.to_lowercase();
        if low.contains("rife") || low.contains("vapoursynth") || low.contains("interp") {
            let mut algo = String::new();
            let mut mult = String::new();
            let mut tfps = String::new();
            let mut be = String::new();
            for part in low.split(|c: char| c == ';' || c == ':' || c == '%' || c == ',' || c == ' ') {
                if let Some(v) = part.strip_prefix("algo=") {
                    algo = v.to_uppercase();
                } else if let Some(v) = part.strip_prefix("x=") {
                    mult = v.to_string();
                } else if let Some(v) = part.strip_prefix("tfps=") {
                    tfps = v.to_string();
                } else if let Some(v) = part.strip_prefix("be=") {
                    be = v.to_uppercase();
                }
            }
            let detail = if !algo.is_empty() && !tfps.is_empty() {
                if !be.is_empty() {
                    format!("{algo} 目标 {tfps}fps ({be})")
                } else {
                    format!("{algo} 目标 {tfps}fps")
                }
            } else if !algo.is_empty() && !mult.is_empty() {
                if !be.is_empty() {
                    format!("{algo} {mult}x ({be})")
                } else {
                    format!("{algo} {mult}x")
                }
            } else {
                "GPU 补帧运行中".into()
            };
            enh.push(detail);
        } else {
            enh.push(vf);
        }
    }
    rows.push((
        "画质 / 补帧".into(),
        if enh.is_empty() {
            "未开启".into()
        } else {
            enh.join(" + ")
        },
    ));

    // 10. 缓冲时长 + 音画同步 + 倍速
    let cache_s = opt_f64(opts, "demuxer-cache-duration").unwrap_or(0.0);
    let avsync_ms = opt_f64(opts, "avsync").unwrap_or(0.0) * 1000.0;
    rows.push((
        "缓冲 / 同步".into(),
        format!(
            "{:.1} 秒 · A/V {:+.0}ms · {:.2}x",
            cache_s.max(0.0),
            avsync_ms,
            speed
        ),
    ));

    rows
}

fn format_interp_summary(current: &str) -> String {
    match current {
        "" | "off" => String::new(),
        "mpv_smooth" => "原生平滑".to_string(),
        _ => {
            if let Some((algo, fps)) = current.split_once("_fps") {
                let name = match algo {
                    "rife" => "RIFE",
                    "fxfg" => "Frayxel 标准",
                    "fxfgb" => "Frayxel 平衡",
                    "fxfgp" => "Frayxel 性能",
                    _ => "DRBA",
                };
                format!("{name} · {fps} fps")
            } else if let Some((algo, mult)) = current.split_once('_') {
                let name = match algo {
                    "rife" => "RIFE",
                    "fxfg" => "Frayxel 标准",
                    "fxfgb" => "Frayxel 平衡",
                    "fxfgp" => "Frayxel 性能",
                    "drba" => "DRBA",
                    _ => return current.to_string(),
                };
                format!("{name} · {mult}×")
            } else {
                current.to_string()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_action_respects_cold_open_and_outro_preview() {
        // 片头 45~135s：开头 0~45s 不跳，进入 45~135s 跳到 135s
        assert_eq!(decide_skip_action(20.0, 1440.0, Some((45.0, 135.0)), None, true).0, None);
        assert_eq!(
            decide_skip_action(60.0, 1440.0, Some((45.0, 135.0)), None, true),
            (Some(SkipAction::SeekIntro(45.0, 135.0)), "跳过片头".into())
        );

        // 片尾 1260~1350s（距结尾 1440s 留 90s 预告）：跳到 1350s 看预告，不误切下一集
        assert_eq!(
            decide_skip_action(1270.0, 1440.0, None, Some((1260.0, 1350.0)), true),
            (Some(SkipAction::SeekOutroPreview(1260.0, 1350.0)), "跳过片尾 · 看预告".into())
        );

        // 片尾 1320~1440s（直达结尾且有下一集）：切下一集
        assert_eq!(
            decide_skip_action(1330.0, 1440.0, None, Some((1320.0, 1440.0)), true),
            (Some(SkipAction::NextEpisodeOutro), "跳过片尾 · 下一集".into())
        );
    }

    #[test]
    fn dual_range_windows_and_labels_stay_bounded() {
        assert_eq!(skip_intro_window_max(1440.0, 135.0), 600.0);
        assert_eq!(skip_outro_window_min(1440.0, 1260.0), 840.0);
        assert!(format_intro_range_label(45.0, 135.0).contains("留开头"));
        assert!(format_outro_range_label(1260.0, 1350.0, 1440.0).contains("留预告"));
        assert!(format_outro_range_label(1320.0, 1440.0, 1440.0).contains("切下一集"));
        assert_eq!(format_shortcut_badge("enter"), "Enter");
    }

    #[test]
    fn osd_hover_zones_only_reveal_top_or_bottom_independently() {
        assert_eq!(classify_osd_hover_zone(20.0, 1000.0), (true, false));
        assert_eq!(classify_osd_hover_zone(78.0, 1000.0), (true, false));
        assert_eq!(classify_osd_hover_zone(450.0, 1000.0), (false, false));
        assert_eq!(classify_osd_hover_zone(920.0, 1000.0), (false, true));
        assert_eq!(classify_osd_hover_zone(-5.0, 1000.0), (false, false));
        assert_eq!(classify_osd_hover_zone(1005.0, 1000.0), (false, false));
    }

    #[test]
    fn temp_boost_speed_always_accelerates_above_current() {
        assert_eq!(compute_temp_boost_speed(1.0), 2.0);
        assert_eq!(compute_temp_boost_speed(1.25), 2.0);
        assert_eq!(compute_temp_boost_speed(1.5), 3.0);
        assert_eq!(compute_temp_boost_speed(2.0), 3.0);
        assert_eq!(compute_temp_boost_speed(2.5), 3.8);
        assert_eq!(compute_temp_boost_speed(3.0), 4.0);
    }

    #[test]
    fn maps_slint_keys_to_mpv_keypress_names() {
        assert_eq!(slint_key_to_mpv_name("g", false, false, false), Some("g".into()));
        assert_eq!(slint_key_to_mpv_name("G", false, false, true), Some("G".into()));
        assert_eq!(slint_key_to_mpv_name("1", true, false, false), Some("Ctrl+1".into()));
        assert_eq!(slint_key_to_mpv_name("s", true, true, false), Some("Ctrl+Alt+s".into()));
        assert_eq!(slint_key_to_mpv_name("\u{f700}", false, false, true), Some("Shift+UP".into()));
        assert_eq!(slint_key_to_mpv_name("\u{f704}", false, false, false), Some("F1".into()));
        assert_eq!(slint_key_to_mpv_name("", false, false, false), None);
        assert_eq!(slint_key_to_mpv_name("\u{e010}", true, false, false), None);
    }

    #[test]
    fn formats_version_sublabel_with_container_bitrate_and_size() {
        assert_eq!(
            format_version_sublabel("mkv", 12_680_000, 2.14 * 1_073_741_824.0),
            "mkv · 12.68 Mbps · 2.14 GB"
        );
        assert_eq!(
            format_version_sublabel("mp4", 5_210_000, 902.0 * 1_048_576.0),
            "mp4 · 5.21 Mbps · 902 MB"
        );
        assert_eq!(format_version_sublabel("", 800_000, 0.0), "800 kbps");
    }

    #[test]
    fn formats_interp_summary_badges() {
        assert_eq!(format_interp_summary("off"), "");
        assert_eq!(format_interp_summary(""), "");
        assert_eq!(format_interp_summary("mpv_smooth"), "原生平滑");
        assert_eq!(format_interp_summary("fxfg_4"), "Frayxel 标准 · 4×");
        assert_eq!(format_interp_summary("fxfgb_4"), "Frayxel 平衡 · 4×");
        assert_eq!(format_interp_summary("fxfgp_3"), "Frayxel 性能 · 3×");
        assert_eq!(format_interp_summary("drba_2"), "DRBA · 2×");
        assert_eq!(format_interp_summary("rife_fps120"), "RIFE · 120 fps");
    }

    #[test]
    fn cursor_auto_hide_requires_idle_playing_foreground_and_clear_osd() {
        let t0 = Instant::now();
        let make_ck = || PlaybackClock {
            base_pos: 0.0,
            duration: 100.0,
            paused: false,
            muted: false,
            volume_set_at: None,
            speed: 1.0,
            pre_boost_speed: None,
            audio_delay: 0.0,
            audio_loudness_norm: false,
            audio_voice_boost: false,
            sub_delay: 0.0,
            updated_at: t0,
            viewport_w: 1280.0,
            viewport_h: 720.0,
            scale_factor: 1.0,
            parent_hwnd: 1,
            in_top_zone: false,
            in_bottom_zone: false,
            cursor_in_client: true,
            cursor_foreground: true,
            last_cursor_pos: Some((640, 360)),
            last_cursor_move: t0,
            last_top_hover: None,
            last_bottom_hover: None,
            bottom_peek_until: None,
            seek_dragging: false,
            last_seek_sent: None,
            drawer_open: false,
            intro_range: None,
            outro_range: None,
            skip_auto: false,
            skip_source: String::new(),
            skip_has_manual: false,
            intro_auto_skipped: false,
            outro_auto_skipped: false,
            chapters_loaded_dur: 0.0,
            skip_editing_open: false,
            resume_prompt_until: None,
            seek_hud_until: None,
            volume_osd_until: None,
            eof_handled: false,
            sleep_timer_mode: "off".into(),
            sleep_timer_deadline: None,
        };
        let idle = t0 + Duration::from_millis(CURSOR_AUTO_HIDE_MS + 10);
        let soon = t0 + Duration::from_millis(CURSOR_AUTO_HIDE_MS - 10);

        let ck = make_ck();
        assert!(!compute_cursor_hidden(&ck, soon, false, false));
        assert!(compute_cursor_hidden(&ck, idle, false, false));
        assert!(!compute_cursor_hidden(&ck, idle, true, false));
        assert!(!compute_cursor_hidden(&ck, idle, false, true));

        let mut paused = make_ck();
        paused.paused = true;
        assert!(!compute_cursor_hidden(&paused, idle, false, false));

        let mut drawer = make_ck();
        drawer.drawer_open = true;
        assert!(!compute_cursor_hidden(&drawer, idle, false, false));

        let mut bg = make_ck();
        bg.cursor_foreground = false;
        assert!(!compute_cursor_hidden(&bg, idle, false, false));

        let mut out = make_ck();
        out.cursor_in_client = false;
        assert!(!compute_cursor_hidden(&out, idle, false, false));

        let mut boost = make_ck();
        boost.pre_boost_speed = Some(1.0);
        assert!(!compute_cursor_hidden(&boost, idle, false, false));
    }
}
