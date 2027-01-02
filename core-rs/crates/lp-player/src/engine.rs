//! libmpv 进程级单例引擎、事件线程、4Hz 状态推流、通道 A（Windows HWND / Android Surface）与通道 B（OpenGL）。

use std::ffi::c_void;
use std::fs;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::json;

use crate::interp_cmds::{note_interp_log, trigger_pending_interp};
use crate::mpv_api::{
    EV_END_FILE, EV_FILE_LOADED, EV_LOG_MESSAGE, EV_PLAYBACK_RESTART, MPV_RENDER_FRAME_INFO_REDRAW,
    MpvHandle, RenderCtxHandle, api, gl_strings,
};
use crate::playback::{current, on_file_loaded};
use crate::prefs_cmds::{clear_mpv_error, note_last_error, note_mpv_log};
use crate::subtitle::{apply_sub_style, ensure_conf_dir};
use crate::transport::{cancel_sleep_timer, flush_pending_volume};
use crate::warm::close_shared_proxy;

pub const MPV_DOWN_MSG: &str = "mpv 播放器引擎未就绪";

struct MpvState {
    h: Option<MpvHandle>,
    rctx: Option<RenderCtxHandle>,
    drain_thread: Option<std::thread::JoinHandle<()>>,
    status_thread: Option<std::thread::JoinHandle<()>>,
}

static MPV: OnceLock<Mutex<MpvState>> = OnceLock::new();
static HANDLE_RW: OnceLock<RwLock<Option<MpvHandle>>> = OnceLock::new();
static RCTX_RW: OnceLock<RwLock<Option<RenderCtxHandle>>> = OnceLock::new();
static RCTX_SET: AtomicBool = AtomicBool::new(false);
static SURF_READY: AtomicBool = AtomicBool::new(false);
pub(crate) static MPV_PLAYING: AtomicBool = AtomicBool::new(false);
pub(crate) static DRAIN_STOP: AtomicBool = AtomicBool::new(false);

pub(crate) static RENDER_CALLS: AtomicI64 = AtomicI64::new(0);
pub(crate) static SWAP_CALLS: AtomicI64 = AtomicI64::new(0);
pub(crate) static ADVANCE_CALLS: AtomicI64 = AtomicI64::new(0);

static STATUS_WAKE: OnceLock<(Mutex<u64>, Condvar)> = OnceLock::new();

fn mpv_lock() -> &'static Mutex<MpvState> {
    MPV.get_or_init(|| {
        Mutex::new(MpvState {
            h: None,
            rctx: None,
            drain_thread: None,
            status_thread: None,
        })
    })
}

fn handle_rw() -> &'static RwLock<Option<MpvHandle>> {
    HANDLE_RW.get_or_init(|| RwLock::new(None))
}

fn rctx_rw() -> &'static RwLock<Option<RenderCtxHandle>> {
    RCTX_RW.get_or_init(|| RwLock::new(None))
}

fn with_mpv_handle<R>(f: impl FnOnce(MpvHandle) -> R) -> Option<R> {
    let g = handle_rw().read().unwrap_or_else(|e| e.into_inner());
    let h = (*g)?;
    Some(f(h))
}

fn with_rctx<R>(f: impl FnOnce(RenderCtxHandle) -> R) -> Option<R> {
    let g = rctx_rw().read().unwrap_or_else(|e| e.into_inner());
    let rc = (*g)?;
    Some(f(rc))
}

fn status_wake() -> &'static (Mutex<u64>, Condvar) {
    STATUS_WAKE.get_or_init(|| (Mutex::new(0), Condvar::new()))
}

pub fn wake_status() {
    let (m, cv) = status_wake();
    if let Ok(mut g) = m.lock() {
        *g = g.wrapping_add(1);
    }
    cv.notify_all();
}

pub fn video_out_ready() -> bool {
    RCTX_SET.load(Ordering::Acquire) || SURF_READY.load(Ordering::Acquire)
}

pub fn has_active_mpv() -> bool {
    handle_rw()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .is_some()
}

pub fn base_options(hwdec: &str, shader_cache_dir: &str, conf_dir: &str) -> Vec<(String, String)> {
    let mut opts: Vec<(String, String)> = Vec::new();
    if !conf_dir.is_empty() {
        opts.push(("config".into(), "yes".into()));
        opts.push(("config-dir".into(), conf_dir.into()));
        opts.push(("input-default-bindings".into(), "no".into()));
    }
    opts.extend([
        ("vo".into(), "libmpv".into()),
        ("hwdec".into(), hwdec.into()),
        ("terminal".into(), "no".into()),
        ("keep-open".into(), "yes".into()),
        ("ytdl".into(), "no".into()),
        ("stop-screensaver".into(), "yes".into()),
        // N1: CVE-2026-8461
        ("vd".into(), "-magicyuv".into()),
        ("demuxer-mkv-subtitle-preroll".into(), "yes".into()),
        ("demuxer-mkv-subtitle-preroll-secs".into(), "8".into()),
    ]);
    if !shader_cache_dir.is_empty() {
        opts.push(("gpu-shader-cache".into(), "yes".into()));
        opts.push(("gpu-shader-cache-dir".into(), shader_cache_dir.into()));
    }
    opts
}

pub fn ensure_mpv() -> i32 {
    let Ok(mpv) = api() else {
        lp_bus::logf("error", "libmpv 未加载");
        return -1;
    };
    let mut g = mpv_lock().lock().unwrap_or_else(|e| e.into_inner());
    if g.h.is_some() {
        return 0;
    }
    let Some(h) = mpv.create() else {
        return -1;
    };
    let hw = std::env::var("LP_HWDEC")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "auto".into());
    let sc_path = lp_paths::shader_cache_dir();
    let sc = match fs::create_dir_all(&sc_path) {
        Ok(()) => sc_path.to_string_lossy().to_string(),
        Err(e) => {
            lp_bus::logf("warn", &format!("着色器缓存目录建不出来,本次运行不缓存: {e}"));
            String::new()
        }
    };
    let mut opts = base_options(&hw, &sc, &ensure_conf_dir());
    opts.extend(platform_options());
    if let Ok(lp) = std::env::var("LP_MPV_LOG") {
        if !lp.is_empty() {
            opts.push(("log-file".into(), lp));
            opts.push(("msg-level".into(), "all=v".into()));
        }
    }
    for (k, v) in &opts {
        let r = mpv.set_option_string(h, k, v);
        if r < 0 {
            lp_bus::logf(
                "error",
                &format!("mpv 选项没设上:{k}={v}(错误码 {r})—— 这一项的功能现在是关的"),
            );
        }
    }
    if mpv.initialize(h) < 0 {
        mpv.terminate_destroy(h);
        return -1;
    }
    let _ = mpv.request_log_messages(h, "error");
    DRAIN_STOP.store(false, Ordering::Release);
    g.h = Some(h);
    *handle_rw().write().unwrap_or_else(|e| e.into_inner()) = Some(h);
    g.drain_thread = std::thread::Builder::new()
        .name("lp-mpv-events".into())
        .spawn(move || drain_events(h))
        .ok();
    g.status_thread = std::thread::Builder::new()
        .name("lp-mpv-status".into())
        .spawn(pump_status)
        .ok();
    drop(g);
    0
}

fn drain_events(h: MpvHandle) {
    let Ok(mpv) = api() else { return };
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        while !DRAIN_STOP.load(Ordering::Acquire) {
            let Some((id, log_msg)) = mpv.wait_event(h, -1.0) else {
                continue;
            };
            match id {
                EV_FILE_LOADED => on_file_loaded(),
                EV_PLAYBACK_RESTART => trigger_pending_interp(),
                EV_LOG_MESSAGE => {
                    if let Some((pfx, txt)) = log_msg {
                        note_mpv_log(&txt);
                        note_interp_log(&pfx, &txt);
                        note_last_error(&txt);
                        lp_bus::logf("warn", &format!("mpv: {}", txt.trim()));
                    }
                }
                EV_END_FILE => {
                    lp_bus::logf("info", "mpv END_FILE(keep-open 下本不该出现)");
                }
                _ => {}
            }
        }
    }));
}

#[derive(Default, PartialEq, Eq)]
struct StatusSnap {
    pos_ms: i64,
    dur_ms: i64,
    paused: bool,
    buf: bool,
    eof: bool,
    vol: i64,
    drop: i64,
    hwdec: String,
    item: String,
}

fn pump_status() {
    let mut last_snap = StatusSnap::default();
    let mut have_snap = false;
    let mut idle_ticks: u32 = 0;

    while !DRAIN_STOP.load(Ordering::Acquire) {
        let active = video_out_ready() || (MPV_PLAYING.load(Ordering::Acquire) && current().is_some());
        if !active {
            have_snap = false;
            idle_ticks = 0;
            let (m, cv) = status_wake();
            let g = m.lock().unwrap_or_else(|e| e.into_inner());
            if DRAIN_STOP.load(Ordering::Acquire) {
                return;
            }
            drop(cv.wait(g));
            continue;
        }
        {
            let (m, cv) = status_wake();
            let g = m.lock().unwrap_or_else(|e| e.into_inner());
            let seq = *g;
            let (g2, _) = cv
                .wait_timeout(g, Duration::from_millis(250))
                .unwrap_or_else(|e| e.into_inner());
            if DRAIN_STOP.load(Ordering::Acquire) {
                return;
            }
            if *g2 != seq {
                continue;
            }
        }
        if DRAIN_STOP.load(Ordering::Acquire) {
            return;
        }
        if !(video_out_ready() || (MPV_PLAYING.load(Ordering::Acquire) && current().is_some())) {
            have_snap = false;
            idle_ticks = 0;
            continue;
        }
        if have_snap && (last_snap.paused || last_snap.eof) {
            idle_ticks += 1;
            if idle_ticks % 4 != 0 {
                continue;
            }
        } else {
            idle_ticks = 0;
        }

        let pos = prop_f("time-pos");
        let dur = prop_f("duration");
        let paused = prop("pause") == "yes";
        let buf = prop("paused-for-cache") == "yes";
        let eof = prop("eof-reached") == "yes";
        let vol = prop_f("volume");
        let drop_cnt = prop_f("frame-drop-count");
        let hwdec = prop("hwdec-current");
        let item_id = current().map(|t| t.item_id).unwrap_or_default();
        let snap = StatusSnap {
            pos_ms: (pos * 1000.0) as i64,
            dur_ms: (dur * 1000.0) as i64,
            paused,
            buf,
            eof,
            vol: (vol * 10.0) as i64,
            drop: drop_cnt as i64,
            hwdec: hwdec.clone(),
            item: item_id.clone(),
        };
        if have_snap && (snap.paused || snap.eof) && snap == last_snap {
            continue;
        }
        last_snap = snap;
        have_snap = true;
        lp_bus::emit(
            "player.status",
            &json!({
                "position": pos,
                "duration": dur,
                "paused": paused,
                "buffering": buf,
                "eof": eof,
                "volume": vol,
                "dropped": drop_cnt,
                "hwdec": hwdec,
                "renderFps": RENDER_CALLS.load(Ordering::Relaxed),
                "item_id": item_id,
            }),
            "player.status",
        );
    }
}

pub fn prop(name: &str) -> String {
    let Ok(mpv) = api() else {
        return String::new();
    };
    with_mpv_handle(|h| mpv.get_property_string(h, name).unwrap_or_default()).unwrap_or_default()
}

pub fn prop_f(name: &str) -> f64 {
    let s = prop(name);
    let Ok(f) = s.trim().parse::<f64>() else {
        return 0.0;
    };
    if f.is_nan() || f.is_infinite() {
        0.0
    } else {
        f
    }
}

pub fn set_prop(name: &str, value: &str) {
    let Ok(mpv) = api() else { return };
    with_mpv_handle(|h| {
        if mpv.set_property_string(h, name, value) < 0 {
            lp_bus::logf(
                "debug",
                &format!("mpv 属性设不上 {name}={value}(没在播时是正常的)"),
            );
        }
    });
}

pub fn command(args: &[&str]) -> Result<(), String> {
    let mpv = api()?;
    let rc = with_mpv_handle(|h| mpv.command(h, args)).ok_or_else(|| "mpv 未就绪".to_string())?;
    if rc < 0 {
        return Err(format!("mpv 命令失败: {args:?}"));
    }
    Ok(())
}

pub fn wait_render_ctx(d: Duration) -> bool {
    let deadline = Instant::now() + d;
    while Instant::now() < deadline {
        if video_out_ready() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    video_out_ready()
}

pub fn play_file(path: &str) -> Result<(), String> {
    clear_mpv_error();
    if ensure_mpv() != 0 {
        return Err(MPV_DOWN_MSG.into());
    }
    if !wait_render_ctx(Duration::from_secs(5)) {
        return Err("视频通道未就绪:UI 还没调 lp_gl_init。起播必须排在它之后(SPEC §7.2 约束 6)".into());
    }
    apply_sub_style();
    crate::danmaku::load_danmaku_style();
    command(&["loadfile", path]).map_err(|_| "loadfile 失败".to_string())
}

pub fn close() {
    cancel_sleep_timer();
    flush_pending_volume();
    close_shared_proxy();
    crate::thumb::close_thumbs();
    MPV_PLAYING.store(false, Ordering::Release);
    DRAIN_STOP.store(true, Ordering::Release);
    wake_status();
    let (h_wake, drain_th, status_th) = {
        let mut g = mpv_lock().lock().unwrap_or_else(|e| e.into_inner());
        RCTX_SET.store(false, Ordering::Release);
        SURF_READY.store(false, Ordering::Release);
        g.rctx = None;
        (g.h.take(), g.drain_thread.take(), g.status_thread.take())
    };
    // 先唤醒并等待后台事件/状态线程彻底退出（此时 HANDLE_RW 仍活跃，避免回调 prop() 死锁）
    if let (Some(h), Ok(mpv)) = (h_wake, api()) {
        mpv.wakeup(h);
    }
    if let Some(th) = drain_th {
        if th.thread().id() != std::thread::current().id() {
            let _ = th.join();
        }
    }
    if let Some(th) = status_th {
        if th.thread().id() != std::thread::current().id() {
            let _ = th.join();
        }
    }
    // 再持写锁排空所有外部在途 GL/FFI 调用，按 libmpv C API 契约先释放 render context 再销毁 mpv handle
    if let Ok(mpv) = api() {
        {
            let mut rw = rctx_rw().write().unwrap_or_else(|e| e.into_inner());
            if let Some(rc) = rw.take() {
                mpv.rc_free(rc);
            }
        }
        {
            let mut hw = handle_rw().write().unwrap_or_else(|e| e.into_inner());
            if let Some(h) = hw.take() {
                mpv.terminate_destroy(h);
            }
        }
    }
}

// ---------------------------------------------------------------- 通道 B (OpenGL Render API)

pub fn gl_init(get_proc_address: *mut c_void, ctx: *mut c_void) -> i32 {
    if get_proc_address.is_null() {
        return -3;
    }
    if ensure_mpv() != 0 {
        lp_bus::logf("error", "mpv 起不来");
        return -99;
    }
    let Ok(mpv) = api() else { return -99 };
    let mut g = mpv_lock().lock().unwrap_or_else(|e| e.into_inner());
    if g.rctx.is_some() {
        return 0;
    }
    let Some(h) = g.h else { return -99 };
    match mpv.rc_create(h, get_proc_address, ctx) {
        Ok(rc) => {
            g.rctx = Some(rc);
            *rctx_rw().write().unwrap_or_else(|e| e.into_inner()) = Some(rc);
            RCTX_SET.store(true, Ordering::Release);
            drop(g);
            wake_status();
            lp_bus::logf("info", "视频通道 B 已就绪(render context 已建立)");
            if let Some((ver, rend, glsl)) = gl_strings(get_proc_address, ctx) {
                lp_bus::logf(
                    "info",
                    &format!("GL 后端:{ver} | 显卡:{rend} | 着色器语言:{glsl}"),
                );
            }
            0
        }
        Err(_) => {
            lp_bus::logf("error", "mpv_render_context_create 失败");
            -99
        }
    }
}

pub fn gl_wants_redraw() -> i32 {
    let Ok(mpv) = api() else { return 0 };
    with_rctx(|rc| if (mpv.rc_update(rc) & 1) != 0 { 1 } else { 0 }).unwrap_or(0)
}

pub fn gl_render(fbo: u32, w: i32, h: i32, flip_y: i32) -> i32 {
    let Ok(mpv) = api() else { return -1 };
    static BLOCK_TARGET_TIME: OnceLock<i32> = OnceLock::new();
    let block = *BLOCK_TARGET_TIME.get_or_init(|| {
        if std::env::var("LP_BLOCK_FOR_TARGET_TIME").as_deref() == Ok("0") {
            0
        } else {
            1
        }
    });
    with_rctx(|rc| {
        let advance = (mpv.rc_update(rc) & 1) != 0;
        if advance {
            with_mpv_handle(|mh| note_lead(rc, mh));
        }
        let t0 = Instant::now();
        let r = mpv.rc_render(rc, fbo, w, h, flip_y, block);
        note_render_cost(t0.elapsed().as_secs_f64() * 1000.0);
        RENDER_CALLS.fetch_add(1, Ordering::Relaxed);
        if advance {
            ADVANCE_CALLS.fetch_add(1, Ordering::Relaxed);
            note_cadence();
        }
        if r < 0 { -99 } else { 0 }
    })
    .unwrap_or(-1)
}

pub fn gl_swapped() {
    let Ok(mpv) = api() else { return };
    with_rctx(|rc| {
        mpv.rc_report_swap(rc);
        SWAP_CALLS.fetch_add(1, Ordering::Relaxed);
    });
}

pub fn gl_uninit() {
    {
        let mut g = mpv_lock().lock().unwrap_or_else(|e| e.into_inner());
        RCTX_SET.store(false, Ordering::Release);
        g.rctx = None;
    }
    let mut rw = rctx_rw().write().unwrap_or_else(|e| e.into_inner());
    if let (Some(rc), Ok(mpv)) = (rw.take(), api()) {
        mpv.rc_free(rc);
    }
}

// ---------------------------------------------------------------- 节拍 / 渲染耗时 / 提前量统计

#[derive(Default)]
struct CadenceStat {
    last_ns: i64,
    n: i64,
    sum: f64,
    sum_sq: f64,
}

#[derive(Default)]
struct RenderCostStat {
    n: i64,
    sum: f64,
    max: f64,
    slow: i64,
}

#[derive(Default)]
struct LeadStat {
    n: i64,
    sum: f64,
}

static CAD: OnceLock<Mutex<CadenceStat>> = OnceLock::new();
static RC_STAT: OnceLock<Mutex<RenderCostStat>> = OnceLock::new();
static LEAD: OnceLock<Mutex<LeadStat>> = OnceLock::new();

fn note_cadence() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0);
    let mut g = CAD
        .get_or_init(|| Mutex::new(CadenceStat::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if g.last_ns > 0 {
        let d = (now - g.last_ns) as f64 / 1e6;
        if d > 0.0 && d < 200.0 {
            g.n += 1;
            g.sum += d;
            g.sum_sq += d * d;
        }
    }
    g.last_ns = now;
}

pub fn reset_cadence() {
    let mut g = CAD
        .get_or_init(|| Mutex::new(CadenceStat::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    *g = CadenceStat::default();
}

pub fn cadence() -> (f64, f64, i64) {
    let g = CAD
        .get_or_init(|| Mutex::new(CadenceStat::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if g.n < 2 {
        return (0.0, 0.0, g.n);
    }
    let mean = g.sum / g.n as f64;
    let var = (g.sum_sq / g.n as f64 - mean * mean).max(0.0);
    (mean, var.sqrt(), g.n)
}

fn note_render_cost(ms: f64) {
    let mut g = RC_STAT
        .get_or_init(|| Mutex::new(RenderCostStat::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    g.n += 1;
    g.sum += ms;
    if ms > g.max {
        g.max = ms;
    }
    if ms > 16.0 {
        g.slow += 1;
    }
}

pub fn render_cost() -> (f64, f64, i64, i64) {
    let g = RC_STAT
        .get_or_init(|| Mutex::new(RenderCostStat::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    (g.sum, g.max, g.slow, g.n)
}

fn note_lead(rc: RenderCtxHandle, mh: MpvHandle) {
    let Ok(mpv) = api() else { return };
    let Some(fi) = mpv.rc_next_frame(rc) else {
        return;
    };
    if fi.target_time == 0 || (fi.flags & MPV_RENDER_FRAME_INFO_REDRAW) != 0 {
        return;
    }
    let ms = (fi.target_time - mpv.get_time_ns(mh)) as f64 / 1e6;
    if !(-2000.0..=2000.0).contains(&ms) {
        return;
    }
    let mut g = LEAD
        .get_or_init(|| Mutex::new(LeadStat::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    g.n += 1;
    g.sum += ms;
}

pub fn lead() -> (f64, i64) {
    let g = LEAD
        .get_or_init(|| Mutex::new(LeadStat::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if g.n < 2 {
        (0.0, g.n)
    } else {
        (g.sum / g.n as f64, g.n)
    }
}

// ---------------------------------------------------------------- 通道 A：平台原生表面绑定

#[cfg(windows)]
mod surface {
    use super::*;

    pub const SURFACE_KIND_HWND: i32 = 2;

    static SURF_MU: OnceLock<Mutex<i64>> = OnceLock::new();
    static PENDING_WID: AtomicI64 = AtomicI64::new(0);
    static PENDING_VO: OnceLock<Mutex<String>> = OnceLock::new();

    fn surf_mu() -> &'static Mutex<i64> {
        SURF_MU.get_or_init(|| Mutex::new(0))
    }

    fn pending_vo() -> &'static Mutex<String> {
        PENDING_VO.get_or_init(|| Mutex::new(String::new()))
    }

    fn preferred_win_vo() -> String {
        let v = lp_config::current().prefs_of().video_renderer;
        if v == "gpu" || v == "gpu-next" {
            v
        } else {
            "gpu-next".into()
        }
    }

    pub fn windows_surface_options_with_vo(wid: i64, vo: &str) -> Vec<(String, String)> {
        let vo = if vo == "gpu" || vo == "gpu-next" {
            vo
        } else {
            "gpu-next"
        };
        vec![
            ("wid".into(), wid.to_string()),
            ("force-window".into(), "yes".into()),
            ("gpu-api".into(), "d3d11".into()),
            ("gpu-context".into(), "d3d11".into()),
            ("vo".into(), vo.into()),
            ("scale".into(), "ewa_lanczossharp".into()),
            ("cscale".into(), "ewa_lanczos".into()),
            ("dscale".into(), "mitchell".into()),
            ("correct-downscaling".into(), "yes".into()),
            ("linear-downscaling".into(), "yes".into()),
            ("sub-hdr-peak".into(), "203".into()),
            ("image-subs-hdr-peak".into(), "203".into()),
        ]
    }

    pub fn platform_options() -> Vec<(String, String)> {
        let wid = PENDING_WID.load(Ordering::Acquire);
        if wid == 0 {
            return Vec::new();
        }
        let vo = {
            let s = pending_vo().lock().unwrap_or_else(|e| e.into_inner()).clone();
            if s == "gpu" || s == "gpu-next" {
                s
            } else {
                preferred_win_vo()
            }
        };
        windows_surface_options_with_vo(wid, &vo)
    }

    fn detach_locked(surf_wid: &mut i64, h: MpvHandle) {
        if *surf_wid == 0 {
            return;
        }
        if let Ok(mpv) = api() {
            let _ = mpv.set_property_string(h, "vo", "null");
            let _ = mpv.set_option_string(h, "force-window", "no");
            let _ = mpv.set_option_string(h, "wid", "0");
            // 同步屏障：确保 mpv 已释放 D3D11 SwapChain
            let _ = mpv.get_property_string(h, "vo");
        }
        *surf_wid = 0;
        lp_bus::logf("info", "Windows 原生表面已解绑");
    }

    pub fn set_surface(kind: i32, handle: i64, width: i32, height: i32) -> i32 {
        if kind != 0 && kind != SURFACE_KIND_HWND {
            lp_bus::logf(
                "warn",
                &format!("lp_set_surface(windows):仅支持 kind=0 或 kind=2(HWND),收到 {kind}"),
            );
            return -1;
        }
        if kind == SURFACE_KIND_HWND && handle <= 0 {
            lp_bus::logf("warn", &format!("lp_set_surface(windows):无效 HWND={handle}"));
            return -1;
        }
        let mut surf_wid = surf_mu().lock().unwrap_or_else(|e| e.into_inner());
        if kind == 0 {
            PENDING_WID.store(0, Ordering::Release);
            SURF_READY.store(false, Ordering::Release);
            with_mpv_handle(|h| detach_locked(&mut surf_wid, h));
            return 0;
        }
        if handle == *surf_wid && SURF_READY.load(Ordering::Acquire) {
            return 0;
        }
        if !has_active_mpv() {
            let mut vo = preferred_win_vo();
            PENDING_WID.store(handle, Ordering::Release);
            *pending_vo().lock().unwrap_or_else(|e| e.into_inner()) = vo.clone();
            let mut rc = ensure_mpv();
            if rc != 0 && vo == "gpu-next" {
                lp_bus::logf("warn", &format!("mpv vo=gpu-next 初始化失败({rc}),自动回落 vo=gpu"));
                vo = "gpu".into();
                *pending_vo().lock().unwrap_or_else(|e| e.into_inner()) = vo.clone();
                rc = ensure_mpv();
            }
            if rc != 0 {
                PENDING_WID.store(0, Ordering::Release);
                return rc;
            }
            *surf_wid = handle;
            SURF_READY.store(true, Ordering::Release);
            wake_status();
            lp_bus::logf(
                "info",
                &format!("Windows 原生表面已首次绑定 hwnd={handle} ({width}x{height}, vo={vo})"),
            );
            return 0;
        }
        let Ok(mpv) = api() else { return -1 };
        with_mpv_handle(|h| {
            detach_locked(&mut surf_wid, h);
            for (k, v) in [
                ("wid", handle.to_string()),
                ("force-window", "yes".into()),
                ("gpu-api", "d3d11".into()),
                ("gpu-context", "d3d11".into()),
            ] {
                let rc = mpv.set_option_string(h, k, &v);
                if rc < 0 {
                    lp_bus::logf("error", &format!("mpv {k}={v} 没设上(错误码 {rc})"));
                    return -1;
                }
            }
            let mut vo = preferred_win_vo();
            let rc = mpv.set_property_string(h, "vo", &vo);
            if rc < 0 {
                if vo == "gpu-next" {
                    lp_bus::logf("warn", &format!("mpv vo=gpu-next 失败({rc}),回落 vo=gpu"));
                    if mpv.set_property_string(h, "vo", "gpu") < 0 {
                        return -1;
                    }
                    vo = "gpu".into();
                } else {
                    return -1;
                }
            }
            *surf_wid = handle;
            SURF_READY.store(true, Ordering::Release);
            wake_status();
            lp_bus::logf(
                "info",
                &format!("Windows 原生表面已绑定 hwnd={handle} ({width}x{height}, vo={vo})"),
            );
            0
        })
        .unwrap_or(-1)
    }
}

#[cfg(target_os = "android")]
mod surface {
    use super::*;

    const ANDROID_DEFAULT_VO: &str = "gpu-next";

    struct AndroidSurf {
        wid: i64,
        vo_alt: bool,
    }

    static SURF_MU: OnceLock<Mutex<AndroidSurf>> = OnceLock::new();

    fn surf_mu() -> &'static Mutex<AndroidSurf> {
        SURF_MU.get_or_init(|| Mutex::new(AndroidSurf { wid: 0, vo_alt: false }))
    }

    fn decode_threads() -> usize {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(1, 8)
    }

    pub fn platform_options() -> Vec<(String, String)> {
        let mut opts = vec![
            ("vo".into(), ANDROID_DEFAULT_VO.into()),
            ("gpu-context".into(), "android".into()),
            ("opengl-es".into(), "yes".into()),
            ("sub-fonts-dir".into(), "/system/fonts".into()),
            ("sub-font-provider".into(), "none".into()),
            ("vd-lavc-threads".into(), decode_threads().to_string()),
            ("vd-lavc-skiploopfilter".into(), "nonref".into()),
            ("vd-lavc-fast".into(), "yes".into()),
            ("hdr-compute-peak".into(), "no".into()),
            ("demuxer-max-bytes".into(), "64MiB".into()),
            ("demuxer-max-back-bytes".into(), "16MiB".into()),
        ];
        let font = crate::subfont::system_sub_font("/system/fonts");
        if !font.is_empty() {
            opts.push(("sub-font".into(), font));
        }
        opts
    }

    fn detach_locked(st: &mut AndroidSurf, h: MpvHandle) {
        if st.wid == 0 {
            return;
        }
        if let Ok(mpv) = api() {
            let _ = mpv.set_property_string(h, "vo", "null");
            let _ = mpv.set_option_string(h, "force-window", "no");
            let _ = mpv.set_option_string(h, "wid", "0");
            let _ = mpv.get_property_string(h, "vo");
        }
        st.wid = 0;
        lp_bus::logf("info", "surface 已解绑");
    }

    pub fn set_surface(kind: i32, handle: i64, width: i32, height: i32) -> i32 {
        if kind != 0 && kind != 1 && kind != 3 {
            lp_bus::logf(
                "warn",
                &format!("lp_set_surface:安卓只认 kind=0/1/3(android.view.Surface),收到 {kind}"),
            );
            return -1;
        }
        let rc = ensure_mpv();
        if rc != 0 {
            return rc;
        }
        let Ok(mpv) = api() else { return -1 };
        let mut st = surf_mu().lock().unwrap_or_else(|e| e.into_inner());
        with_mpv_handle(|h| {
            if kind == 0 {
                SURF_READY.store(false, Ordering::Release);
                detach_locked(&mut st, h);
                return 0;
            }
            let size_s = format!("{width}x{height}");
            if handle == st.wid {
                let _ = mpv.set_property_string(h, "android-surface-size", &size_s);
                return 0;
            }
            if kind == 3 && st.wid != 0 {
                let r = mpv.set_option_string(h, "wid", &handle.to_string());
                if r < 0 {
                    lp_bus::logf("error", &format!("mpv 热切 wid 失败(错误码 {r})"));
                    return -1;
                }
                let _ = mpv.set_property_string(h, "android-surface-size", &size_s);
                st.vo_alt = !st.vo_alt;
                let next_vo = if st.vo_alt {
                    "gpu-next,gpu"
                } else {
                    ANDROID_DEFAULT_VO
                };
                let r2 = mpv.set_property_string(h, "vo", next_vo);
                if r2 < 0 {
                    lp_bus::logf("error", &format!("mpv 热切 vo={next_vo} 失败(错误码 {r2})"));
                    return -1;
                }
                let _ = mpv.set_property_string(h, "force-window", "yes");
                let _ = mpv.get_property_string(h, "vo");
                st.wid = handle;
                SURF_READY.store(true, Ordering::Release);
                wake_status();
                lp_bus::logf("info", &format!("surface 已热切 {size_s} (vo={next_vo})"));
                return 0;
            }
            detach_locked(&mut st, h);
            let r = mpv.set_option_string(h, "wid", &handle.to_string());
            if r < 0 {
                lp_bus::logf("error", &format!("mpv wid 没设上(错误码 {r})—— 这次不会有画面"));
                return -1;
            }
            let _ = mpv.set_option_string(h, "force-window", "yes");
            let _ = mpv.set_property_string(h, "android-surface-size", &size_s);
            let mut vo_name = ANDROID_DEFAULT_VO;
            let r2 = mpv.set_property_string(h, "vo", vo_name);
            if r2 < 0 {
                lp_bus::logf("error", &format!("mpv vo={vo_name} 没设上(错误码 {r2}),回退 gpu"));
                if mpv.set_property_string(h, "vo", "gpu") < 0 {
                    return -1;
                }
                vo_name = "gpu";
            }
            st.wid = handle;
            SURF_READY.store(true, Ordering::Release);
            wake_status();
            lp_bus::logf("info", &format!("surface 已绑定 {size_s} (vo={vo_name})"));
            0
        })
        .unwrap_or(-1)
    }
}

#[cfg(not(any(windows, target_os = "android")))]
mod surface {
    pub fn platform_options() -> Vec<(String, String)> {
        Vec::new()
    }
    pub fn set_surface(_kind: i32, _handle: i64, _width: i32, _height: i32) -> i32 {
        -1
    }
}

pub fn platform_options() -> Vec<(String, String)> {
    surface::platform_options()
}

pub fn set_surface(kind: i32, handle: i64, width: i32, height: i32) -> i32 {
    surface::set_surface(kind, handle, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn handle_and_rctx_rwlock_barriers_drain_inflight_before_destroy() {
        let lock = Arc::new(RwLock::new(Some(MpvHandle(0x1234 as *mut c_void))));
        let inflight = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let mut readers = Vec::new();
        for _ in 0..6 {
            let l = Arc::clone(&lock);
            let c = Arc::clone(&inflight);
            let s = Arc::clone(&stop);
            readers.push(std::thread::spawn(move || {
                while !s.load(Ordering::Acquire) {
                    let g = l.read().unwrap();
                    if g.is_some() {
                        c.fetch_add(1, Ordering::SeqCst);
                        std::hint::spin_loop();
                        c.fetch_sub(1, Ordering::SeqCst);
                    }
                }
            }));
        }
        for i in 0..200usize {
            let mut w = lock.write().unwrap();
            let _taken = w.take();
            assert_eq!(
                inflight.load(Ordering::SeqCst),
                0,
                "destroy while inflight FFI active at round {i}"
            );
            *w = Some(MpvHandle((0x2000 + i) as *mut c_void));
            drop(w);
            std::thread::yield_now();
        }
        stop.store(true, Ordering::Release);
        for r in readers {
            r.join().unwrap();
        }
    }
}
