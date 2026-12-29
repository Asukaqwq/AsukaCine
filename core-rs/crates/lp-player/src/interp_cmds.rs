//! 补帧命令、首帧异步挂载、丢帧自愈闸与 TensorRT 引擎预建（对齐 interpcmds.go & interp_warm_windows.go）。

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

use lp_bus::{Args, BusError, E_INTERNAL, E_INVALID, E_NETWORK, E_UNSUPPORTED};
use lp_config::Prefs;
use lp_interp::Spec;

use crate::engine::{DRAIN_STOP, has_active_mpv, prop, prop_f, set_prop};
use crate::mpv_api::{EV_END_FILE, EV_LOG_MESSAGE, EV_START_FILE, api};
use crate::playback::restore_playback_hwdec;
use crate::prefs_cmds::{current_scope, first_line, remember_scoped, save_prefs, scoped_level};

#[derive(Serialize)]
struct InterpLevelReply {
    id: String,
    name: String,
    group: String,
    multi: i32,
    selected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    will_run: Option<bool>,
    #[serde(skip_serializing_if = "String::is_empty")]
    note: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    fps: String,
}

#[derive(Serialize)]
struct InterpTRTReply {
    available: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    reason: String,
    ready: bool,
    bytes: i64,
    preparing: bool,
}

#[derive(Serialize)]
struct InterpStateReply {
    supported: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    reason: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    gpu: String,
    installed: bool,
    installing: bool,
    download_bytes: i64,
    levels: Vec<InterpLevelReply>,
    #[serde(skip_serializing_if = "String::is_empty")]
    backend: String,
    #[serde(skip_serializing_if = "is_zero_f64")]
    display_hz: f64,
    #[serde(skip_serializing_if = "String::is_empty")]
    eco_mode: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    current: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    trt: Option<InterpTRTReply>,
}

#[derive(Serialize)]
struct InterpAppliedReply {
    level: String,
    #[serde(skip_serializing_if = "is_false")]
    reverted: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    note: String,
}

fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}
fn is_false(v: &bool) -> bool {
    !*v
}

static CUR_INTERP: OnceLock<Mutex<String>> = OnceLock::new();
static INTERP_GEN: AtomicI64 = AtomicI64::new(0);
static INTERP_INST_MU: OnceLock<Mutex<()>> = OnceLock::new();
static INTERP_INST_BUSY: AtomicBool = AtomicBool::new(false);
static INTERP_WARMING: AtomicBool = AtomicBool::new(false);
static PENDING_INTERP: OnceLock<Mutex<String>> = OnceLock::new();
static PENDING_INTERP_GEN: AtomicI64 = AtomicI64::new(0);
static INTERP_ERR: OnceLock<Mutex<String>> = OnceLock::new();

fn set_cur_interp(lv: &str) {
    *CUR_INTERP
        .get_or_init(|| Mutex::new(String::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = lv.to_string();
}

pub(crate) fn cur_interp_mounted() -> bool {
    let v = CUR_INTERP
        .get_or_init(|| Mutex::new(String::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    !v.is_empty() && v != "off"
}

pub(crate) fn interp_level_for(p: &Prefs, scope: &str) -> String {
    scoped_level(&p.interp_level, &p.interp_by_series, scope)
}

pub(crate) fn current_interp_level() -> String {
    let v = CUR_INTERP
        .get_or_init(|| Mutex::new(String::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let v = if v.is_empty() {
        interp_level_for(&lp_config::current().prefs_of(), &current_scope())
    } else {
        v
    };
    if v.is_empty() { "off".into() } else { v }
}

fn remember_interp(level: &str) {
    set_cur_interp(level);
    let mut c = lp_config::current();
    let mut p = c.prefs_of();
    if !remember_scoped(&mut p.interp_level, &mut p.interp_by_series, &current_scope(), level) {
        return;
    }
    if let Err(e) = save_prefs(&mut c, p) {
        lp_bus::logf("warn", &format!("补帧档位没记住: {}", e.msg));
    }
}

pub(crate) fn cancel_pending_interp() {
    PENDING_INTERP_GEN.fetch_add(1, Ordering::AcqRel);
    PENDING_INTERP
        .get_or_init(|| Mutex::new(String::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

pub(crate) fn trigger_pending_interp() {
    let (level, seq_gen) = {
        let mut g = PENDING_INTERP
            .get_or_init(|| Mutex::new(String::new()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let lv = std::mem::take(&mut *g);
        (lv, PENDING_INTERP_GEN.load(Ordering::Acquire))
    };
    if level.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(120));
        if PENDING_INTERP_GEN.load(Ordering::Acquire) != seq_gen || DRAIN_STOP.load(Ordering::Acquire) {
            return;
        }
        if let Ok(spec) = lp_interp::spec_of(&level) {
            let src = prop_f("container-fps");
            if src > 0.0 {
                let why = lp_interp::why_not(&spec, src, lp_interp::display_hz());
                if !why.is_empty() {
                    interp_off();
                    lp_bus::logf("info", &format!("补帧:首帧后检查跳过 {level}({why})"));
                    return;
                }
            }
        }
        let why = mount_interp(&level);
        if !why.is_empty() {
            interp_off();
            lp_bus::logf("warn", &format!("记住的补帧档位 {level} 异步挂载失败:{why}"));
        }
    });
}

fn apply_android_render_eco(on: bool) {
    if !lp_interp::IS_ANDROID {
        return;
    }
    if on {
        set_prop("dscale", "bilinear");
        set_prop("dither-depth", "no");
        set_prop("deband", "no");
        set_prop("correct-downscaling", "no");
    } else {
        set_prop("dscale", "mitchell");
        set_prop("dither-depth", "auto");
    }
}

fn video_height() -> f64 {
    prop_f("video-params/h").max(prop_f("dheight"))
}

pub(crate) fn interp_off() {
    INTERP_GEN.fetch_add(1, Ordering::AcqRel);
    set_prop("vf", "");
    set_prop("interpolation", "no");
    set_prop("tscale", "oversample");
    set_prop("tscale-clamp", "0.0");
    set_prop("video-sync", "audio");
    set_prop("hr-seek-framedrop", "yes");
    if lp_interp::IS_ANDROID {
        set_prop("override-display-fps", "0");
        apply_android_render_eco(false);
    }
    restore_playback_hwdec();
    set_cur_interp("off");
}

pub(crate) fn note_interp_log(prefix: &str, text: &str) {
    let p = prefix.to_ascii_lowercase();
    let t = text.to_ascii_lowercase();
    if p != "vapoursynth" && !p.starts_with("lpinterp") && !t.contains("lpinterp") {
        return;
    }
    let mut g = INTERP_ERR
        .get_or_init(|| Mutex::new(String::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if g.is_empty() {
        *g = text.trim().to_string();
    }
}

fn take_interp_err() -> String {
    std::mem::take(
        &mut *INTERP_ERR
            .get_or_init(|| Mutex::new(String::new()))
            .lock()
            .unwrap_or_else(|e| e.into_inner()),
    )
}

fn mount_interp(level: &str) -> String {
    let mut spec = match lp_interp::spec_of(level) {
        Ok(s) => s,
        Err(e) => return e,
    };
    if spec.algo == "mpv" {
        INTERP_GEN.fetch_add(1, Ordering::AcqRel);
        set_prop("vf", "");
        set_prop("hr-seek-framedrop", "yes");
        set_prop("video-sync", "display-resample");
        if lp_interp::IS_ANDROID {
            let hz = lp_interp::display_hz();
            if hz > 0.0 {
                set_prop("override-display-fps", &format!("{hz:.3}"));
            } else {
                set_prop("override-display-fps", "0");
            }
            let eco = lp_interp::normalize_eco_mode(&lp_config::current().prefs_of().interp_eco_mode);
            if eco == "quality" {
                set_prop("tscale", "catmull_rom");
                set_prop("tscale-clamp", "1.0");
                apply_android_render_eco(false);
            } else {
                set_prop("tscale", "oversample");
                set_prop("tscale-clamp", "0.0");
                apply_android_render_eco(true);
            }
            set_prop("interpolation", "yes");
            set_cur_interp(level);
            lp_bus::logf(
                "info",
                &format!("补帧:安卓开启原生平滑补帧(vo=gpu-next, eco={eco}, display_hz={hz:.2})"),
            );
            return String::new();
        }
        set_prop("tscale", "catmull_rom");
        set_prop("tscale-clamp", "1.0");
        set_prop("interpolation", "yes");
        set_cur_interp(level);
        lp_bus::logf(
            "info",
            "补帧:开启原生 GPU 时域平滑补帧(video-sync=display-resample + tscale=catmull_rom + tscale-clamp=1.0)",
        );
        return String::new();
    }
    if lp_interp::NEEDS_RUNTIME && !lp_interp::runtime::installed() {
        return "补帧组件还没下载".into();
    }
    let (name, idx) = match lp_interp::device() {
        Ok(v) => v,
        Err(e) => return e,
    };
    if let Err(e) = lp_interp::preload() {
        return e;
    }
    let script = match lp_interp::script_path() {
        Ok(s) => s,
        Err(e) => return e,
    };
    let prefs = lp_config::current().prefs_of();
    if lp_interp::IS_ANDROID && spec.algo == "ocl" {
        lp_interp::set_eco_mode(&prefs.interp_eco_mode);
        if prefs.interp_pause_shader {
            set_prop("glsl-shader-opts", "");
            set_prop("glsl-shaders", "");
            lp_bus::logf("info", "补帧:已按省电策略自动暂停超分着色器");
        }
        apply_android_render_eco(lp_interp::eco_mode_level(&prefs.interp_eco_mode) > 0);
    }
    take_interp_err();
    let seq_gen = INTERP_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    if prefs.hwdec != "no" {
        set_prop("hwdec", "auto-copy");
    }
    set_prop("interpolation", "no");
    set_prop("video-sync", "audio");
    if lp_interp::IS_ANDROID {
        set_prop("override-display-fps", "0");
    }
    set_prop("hr-seek-framedrop", "no");
    if matches!(spec.algo.as_str(), "fxfg" | "fxfgb" | "fxfgp") {
        spec.backend = "d3d11".into();
    } else if lp_interp::trt_ready() {
        spec.backend = "trt".into();
    }
    let vf = lp_interp::filter_string(&script, &spec, idx);
    set_prop("vf", &vf);
    set_cur_interp(level);
    lp_bus::logf(
        "info",
        &format!("补帧:挂上 {level}({vf},设备 #{idx} {name},hwdec=auto-copy)"),
    );
    let lv_owned = level.to_string();
    std::thread::spawn(move || guard_interp(seq_gen, &lv_owned, spec));
    String::new()
}

#[derive(Default)]
struct DropCounter {
    last: f64,
    carry: f64,
}

impl DropCounter {
    fn read(&mut self) -> f64 {
        let now = prop_f("frame-drop-count") + prop_f("decoder-frame-drop-count");
        if now < self.last {
            self.carry += self.last;
        }
        self.last = now;
        self.carry + now
    }
}

fn guard_interp(seq_gen: i64, level: &str, spec: Spec) {
    const TICK: Duration = Duration::from_millis(500);
    const START_WINDOW: Duration = Duration::from_secs(15);
    const DROP_WINDOW: Duration = Duration::from_secs(8);
    const MAX_DROP_RATIO: f64 = 0.10;
    const EARLY_DROP_RATIO: f64 = 0.25;

    let mut playing = Duration::ZERO;
    let mut measured = Duration::ZERO;
    let mut drop_base = 0.0;
    let mut started = false;
    let mut dc = DropCounter::default();

    while INTERP_GEN.load(Ordering::Acquire) == seq_gen {
        std::thread::sleep(TICK);
        if INTERP_GEN.load(Ordering::Acquire) != seq_gen {
            return;
        }
        let e = take_interp_err();
        if !e.is_empty() {
            revert_interp(
                seq_gen,
                level,
                &format!("补帧脚本跑不起来,已退回关闭。mpv 的原话:{}", first_line(&e)),
            );
            return;
        }
        if prop("pause") == "yes" || prop("core-idle") == "yes" {
            continue;
        }
        let src = prop_f("container-fps");
        if src <= 0.0 {
            continue;
        }
        if lp_interp::IS_ANDROID
            && spec.algo == "ocl"
            && lp_config::current().prefs_of().interp_skip_4k
            && video_height() > 1152.0
        {
            fallback_to_smooth(
                seq_gen,
                level,
                "高分辨率片源（>1080p）已自动切为零拷贝原生平滑以降低功耗",
            );
            return;
        }
        let why = lp_interp::why_not(&spec, src, lp_interp::display_hz());
        if !why.is_empty() {
            revert_interp(seq_gen, level, &format!("{why},这一集先不补帧"));
            return;
        }
        playing += TICK;
        let out = prop_f("estimated-vf-fps");
        let expect_fps = spec.expected_fps(src);
        if !started {
            let start_floor = if spec.target_fps > 0 {
                src + (expect_fps - src) * 0.6
            } else {
                src * (spec.multi as f64 - 0.5)
            };
            if out > start_floor {
                started = true;
                drop_base = dc.read();
                lp_bus::logf(
                    "info",
                    &format!("补帧:{level} 起来了,输出 {out:.2} 帧(源 {src:.3}),播放 {playing:?} 后"),
                );
            } else if playing >= START_WINDOW {
                revert_interp(
                    seq_gen,
                    level,
                    &format!(
                        "补帧没有生效(播了 {:.0} 秒输出仍是 {out:.1} 帧),已退回关闭",
                        playing.as_secs_f64()
                    ),
                );
                return;
            }
            continue;
        }
        measured += TICK;
        let lost = dc.read() - drop_base;
        let want = measured.as_secs_f64() * expect_fps;
        let early = measured >= Duration::from_secs(2) && lost > want * EARLY_DROP_RATIO;
        if measured < DROP_WINDOW && !early {
            continue;
        }
        lp_bus::logf(
            "info",
            &format!(
                "补帧:{level} 量了 {:.0} 秒,丢 {lost:.0} 帧 / 应出 {want:.0} 帧",
                measured.as_secs_f64()
            ),
        );
        if lost > want * MAX_DROP_RATIO {
            revert_interp(
                seq_gen,
                level,
                &format!(
                    "显卡跟不上{}({:.0} 秒丢了 {lost:.0} 帧),已退回关闭。可以试试降低目标帧率或倍数",
                    spec.label(),
                    measured.as_secs_f64()
                ),
            );
        }
        return;
    }
}

fn fallback_to_smooth(seq_gen: i64, level: &str, note: &str) {
    if INTERP_GEN
        .compare_exchange(seq_gen, seq_gen + 1, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    set_prop("vf", "");
    restore_playback_hwdec();
    let _ = mount_interp(lp_interp::NATIVE_SMOOTH_ID);
    lp_bus::logf("info", &format!("补帧:{level} 回退原生平滑 —— {note}"));
    lp_bus::emit(
        "player.interpReverted",
        &InterpAppliedReply {
            level: lp_interp::NATIVE_SMOOTH_ID.into(),
            reverted: true,
            note: note.into(),
        },
        "",
    );
}

fn revert_interp(seq_gen: i64, level: &str, note: &str) {
    if INTERP_GEN
        .compare_exchange(seq_gen, seq_gen + 1, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    set_prop("vf", "");
    set_prop("interpolation", "no");
    set_prop("tscale", "oversample");
    set_prop("tscale-clamp", "0.0");
    set_prop("video-sync", "audio");
    set_prop("hr-seek-framedrop", "yes");
    if lp_interp::IS_ANDROID {
        set_prop("override-display-fps", "0");
        apply_android_render_eco(false);
    }
    restore_playback_hwdec();
    set_cur_interp("off");
    lp_bus::logf("warn", &format!("补帧:{level} 撤掉 —— {note}"));
    lp_bus::emit(
        "player.interpReverted",
        &InterpAppliedReply {
            level: level.into(),
            reverted: true,
            note: note.into(),
        },
        "",
    );
}

pub(crate) fn apply_saved_interp(level: &str) {
    cancel_pending_interp();
    if level.is_empty() || level == "off" {
        if cur_interp_mounted() {
            interp_off();
        }
        return;
    }
    let spec = match lp_interp::spec_of(level) {
        Ok(s) => s,
        Err(e) => {
            interp_off();
            lp_bus::logf("warn", &format!("记住的补帧档位 {level} 无效:{e}"));
            return;
        }
    };
    if spec.algo == "mpv" || !lp_interp::NEEDS_RUNTIME {
        if lp_interp::IS_ANDROID
            && spec.algo == "ocl"
            && lp_config::current().prefs_of().interp_skip_4k
            && video_height() > 1152.0
        {
            let _ = mount_interp(lp_interp::NATIVE_SMOOTH_ID);
            return;
        }
        let why = mount_interp(level);
        if !why.is_empty() {
            interp_off();
            lp_bus::logf("warn", &format!("记住的补帧档位 {level} 挂不上:{why}"));
        }
        return;
    }
    if !lp_interp::runtime::installed() {
        interp_off();
        lp_bus::logf("warn", &format!("记住的补帧档位 {level} 挂不上:补帧组件还没下载"));
        return;
    }
    interp_off();
    if lp_config::current().prefs_of().hwdec != "no" {
        set_prop("hwdec", "auto-copy");
    }
    set_cur_interp(level);
    *PENDING_INTERP
        .get_or_init(|| Mutex::new(String::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = level.to_string();
    std::thread::spawn(|| {
        let _ = lp_interp::device();
        let _ = lp_interp::preload();
    });
    lp_bus::logf("info", &format!("补帧:起播先秒出首帧，已预约首帧后异步挂载 {level}"));
}

// ---------------------------------------------------------------- TRT 引擎预建

fn warm_trt<F: Fn(usize, usize, &str, i32)>(on_step: F) -> Result<(), String> {
    if lp_interp::engines_built() {
        lp_bus::logf("info", "补帧:TensorRT 引擎文件已全部在盘上,直接标记就绪");
        return lp_interp::mark_engines_ready();
    }
    lp_interp::preload()?;
    let script = lp_interp::script_path()?;
    let algos = ["drba", "rife"];
    let total = algos.len() * lp_interp::TRT_HEIGHTS.len();
    let mut step = 0usize;
    for algo in algos {
        if lp_interp::engine_count(algo) >= lp_interp::TRT_HEIGHTS.len() {
            step += lp_interp::TRT_HEIGHTS.len();
            lp_bus::logf("info", &format!("补帧:{algo} 两档 TensorRT 引擎已存在,跳过"));
            continue;
        }
        for (hi, &height) in lp_interp::TRT_HEIGHTS.iter().enumerate() {
            step += 1;
            on_step(step, total, algo, height);
            warm_one_trt(&script, algo, height, hi + 1)?;
        }
    }
    if !lp_interp::engines_built() {
        return Err("N 卡加速引擎没建出来(显卡驱动或显存不够),继续用通用版".into());
    }
    lp_interp::mark_engines_ready()
}

fn warm_one_trt(script: &str, algo: &str, height: i32, want_count: usize) -> Result<(), String> {
    let mpv = api()?;
    let h = mpv.create().ok_or_else(|| "mpv_create 失败".to_string())?;
    struct DropGuard(crate::mpv_api::MpvHandle);
    impl Drop for DropGuard {
        fn drop(&mut self) {
            if let Ok(m) = api() {
                m.terminate_destroy(self.0);
            }
        }
    }
    let _dg = DropGuard(h);

    for (k, v) in [
        ("vo", "null"),
        ("ao", "null"),
        ("audio", "no"),
        ("untimed", "yes"),
        ("terminal", "no"),
        ("config", "no"),
        ("load-scripts", "no"),
        ("osc", "no"),
        ("ytdl", "no"),
        ("hwdec", "no"),
        ("idle", "yes"),
    ] {
        let _ = mpv.set_option_string(h, k, v);
    }
    let r = mpv.initialize(h);
    if r < 0 {
        return Err(format!("mpv_initialize 失败: {r}"));
    }
    let _ = mpv.request_log_messages(h, "error");
    let vf = lp_interp::filter_string(
        script,
        &Spec {
            algo: algo.into(),
            multi: 2,
            target_fps: 0,
            height,
            backend: "trt".into(),
        },
        0,
    );
    let _ = mpv.set_property_string(h, "vf", &vf);
    while matches!(mpv.wait_event(h, 0.0), Some((id, _)) if id != 0) {}

    let src = format!(
        "av://lavfi:color=c=gray:s={}x{height}:r=24000/1001:d=2",
        height * 16 / 9
    );
    let rc = mpv.command(h, &["loadfile", &src]);
    if rc < 0 {
        return Err(format!("预建引擎 loadfile 失败: {rc}"));
    }

    let mut started = false;
    let mut last_err = String::new();
    let deadline = Instant::now() + Duration::from_secs(600);
    while Instant::now() < deadline {
        if let Some((id, log)) = mpv.wait_event(h, 0.5) {
            if id == EV_LOG_MESSAGE {
                if let Some((_, txt)) = log {
                    last_err = txt.trim().to_string();
                    lp_bus::logf(
                        "warn",
                        &format!("补帧:预建 {algo} {height}p 时 mpv 报错:{last_err}"),
                    );
                }
            } else if id == EV_START_FILE {
                started = true;
            } else if id == EV_END_FILE
                && (started || !last_err.is_empty() || lp_interp::engine_count(algo) >= want_count)
            {
                break;
            }
        }
    }
    if lp_interp::engine_count(algo) < want_count {
        return Err(format!(
            "N 卡加速引擎({algo} {height}p)没建出来,继续用通用版。mpv 的原话:{last_err}"
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------- 命令注册

fn note_display_hz(a: &Args) {
    if let Some(hz) = a
        .get("display_hz")
        .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|n| n as f64)))
    {
        lp_interp::set_display_hz(hz);
    }
}

pub fn register_interp_commands() {
    lp_bus::register("player.setDisplayHz", |_ctx, _seq, a| {
        note_display_hz(&a);
        let hz = lp_interp::display_hz();
        if lp_interp::IS_ANDROID
            && has_active_mpv()
            && current_interp_level() == lp_interp::NATIVE_SMOOTH_ID
            && hz > 0.0
        {
            set_prop("override-display-fps", &format!("{hz:.3}"));
        }
        Ok(json!({"display_hz": hz}))
    });

    lp_bus::register("player.interpLevels", |_ctx, _seq, a| {
        note_display_hz(&a);
        let mut st = InterpStateReply {
            supported: lp_interp::SUPPORTED,
            reason: String::new(),
            gpu: String::new(),
            installed: !lp_interp::NEEDS_RUNTIME || lp_interp::runtime::installed(),
            installing: INTERP_INST_BUSY.load(Ordering::Acquire),
            download_bytes: if lp_interp::NEEDS_RUNTIME {
                lp_interp::runtime::RUNTIME_SIZE
            } else {
                0
            },
            levels: Vec::new(),
            backend: String::new(),
            display_hz: 0.0,
            eco_mode: String::new(),
            current: String::new(),
            trt: None,
        };
        if !st.supported {
            st.reason = "这个平台还没有补帧".into();
            return Ok(serde_json::to_value(st).unwrap_or(Value::Null));
        }
        let mut opencl_ok = true;
        match lp_interp::device() {
            Ok((name, _)) => st.gpu = name,
            Err(e) => {
                if !lp_interp::IS_ANDROID {
                    st.supported = false;
                    st.reason = e;
                    return Ok(serde_json::to_value(st).unwrap_or(Value::Null));
                }
                opencl_ok = false;
                st.reason = e;
            }
        }
        st.display_hz = lp_interp::display_hz();
        st.eco_mode =
            lp_interp::normalize_eco_mode(&lp_config::current().prefs_of().interp_eco_mode).into();
        if lp_interp::NEEDS_RUNTIME {
            st.backend = if lp_interp::trt_ready() {
                "trt".into()
            } else {
                "dml".into()
            };
            let nv = lp_interp::nvidia_gpu();
            if !nv.name.is_empty() {
                let (arch, mut size, why) = lp_interp::trt_offer(&nv);
                if !arch.is_empty() && !lp_interp::runtime::installed() {
                    size += lp_interp::runtime::RUNTIME_SIZE;
                }
                st.trt = Some(InterpTRTReply {
                    available: !arch.is_empty(),
                    reason: why,
                    ready: lp_interp::trt_ready(),
                    bytes: size,
                    preparing: INTERP_WARMING.load(Ordering::Acquire),
                });
            }
        }
        let cur = current_interp_level();
        st.current = cur.clone();
        let src = prop_f("container-fps");
        let hz = lp_interp::display_hz();
        for l in lp_interp::levels() {
            if !opencl_ok && l.id != "off" && l.id != lp_interp::NATIVE_SMOOTH_ID {
                continue;
            }
            let (will_run, note) = if src > 0.0 {
                if let Ok(spec) = lp_interp::spec_of(&l.id) {
                    let why = lp_interp::why_not(&spec, src, hz);
                    (Some(why.is_empty()), why)
                } else {
                    (None, String::new())
                }
            } else {
                (None, String::new())
            };
            st.levels.push(InterpLevelReply {
                selected: l.id == cur,
                fps: lp_interp::fps_note(l.multi, src),
                id: l.id,
                name: l.name,
                group: l.group,
                multi: l.multi,
                will_run,
                note,
            });
        }
        Ok(serde_json::to_value(st).unwrap_or(Value::Null))
    });

    lp_bus::register("player.setInterpLevel", |_ctx, _seq, a| {
        note_display_hz(&a);
        cancel_pending_interp();
        let level = a
            .get("level")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if level.is_empty() || level == "off" {
            interp_off();
            remember_interp("off");
            return Ok(serde_json::to_value(InterpAppliedReply {
                level: "off".into(),
                reverted: false,
                note: String::new(),
            })
            .unwrap_or(Value::Null));
        }
        let spec = lp_interp::spec_of(&level).map_err(|e| BusError::new(E_INVALID, e))?;
        if lp_interp::IS_ANDROID
            && spec.algo == "ocl"
            && lp_config::current().prefs_of().interp_skip_4k
            && video_height() > 1152.0
        {
            let _ = mount_interp(lp_interp::NATIVE_SMOOTH_ID);
            return Ok(serde_json::to_value(InterpAppliedReply {
                level: lp_interp::NATIVE_SMOOTH_ID.into(),
                reverted: false,
                note: "高分辨率片源（>1080p）已自动切为零拷贝原生平滑以降低功耗".into(),
            })
            .unwrap_or(Value::Null));
        }
        let src = prop_f("container-fps");
        if src > 0.0 {
            let why = lp_interp::why_not(&spec, src, lp_interp::display_hz());
            if !why.is_empty() {
                return Ok(serde_json::to_value(InterpAppliedReply {
                    level,
                    reverted: true,
                    note: why,
                })
                .unwrap_or(Value::Null));
            }
        }
        let why = mount_interp(&level);
        if !why.is_empty() {
            interp_off();
            return Ok(serde_json::to_value(InterpAppliedReply {
                level,
                reverted: true,
                note: why,
            })
            .unwrap_or(Value::Null));
        }
        remember_interp(&level);
        Ok(serde_json::to_value(InterpAppliedReply {
            level,
            reverted: false,
            note: String::new(),
        })
        .unwrap_or(Value::Null))
    });

    lp_bus::register("player.interpInstall", |_ctx, _seq, a| {
        if !lp_interp::NEEDS_RUNTIME {
            return Err(BusError::new(E_UNSUPPORTED, "这个平台的补帧不用下载组件"));
        }
        let mu = INTERP_INST_MU.get_or_init(|| Mutex::new(()));
        let Ok(_g) = mu.try_lock() else {
            return Err(BusError::new(E_INVALID, "补帧组件正在下载"));
        };
        INTERP_INST_BUSY.store(true, Ordering::Release);
        struct BusyGuard;
        impl Drop for BusyGuard {
            fn drop(&mut self) {
                INTERP_INST_BUSY.store(false, Ordering::Release);
            }
        }
        let _bg = BusyGuard;

        let last_emit = std::sync::Arc::new(Mutex::new(Instant::now() - Duration::from_secs(1)));
        let make_progress = || {
            let le = std::sync::Arc::clone(&last_emit);
            move |done: i64, total: i64| {
                let mut g = le.lock().unwrap_or_else(|e| e.into_inner());
                if g.elapsed() < Duration::from_millis(200) && done != total {
                    return;
                }
                *g = Instant::now();
                lp_bus::emit(
                    "player.interpInstall",
                    &json!({"stage": "download", "done": done, "total": total}),
                    "player.interpInstall",
                );
            }
        };

        let pack = a.get("pack").and_then(Value::as_str).unwrap_or_default();
        if pack != "trt" {
            if let Err(e) = lp_interp::runtime::install(make_progress()) {
                lp_bus::emit(
                    "player.interpInstall",
                    &json!({"stage": "error", "error": e}),
                    "player.interpInstall",
                );
                return Err(BusError::new(E_NETWORK, e));
            }
            lp_bus::emit(
                "player.interpInstall",
                &json!({"stage": "done", "pack": ""}),
                "player.interpInstall",
            );
            return Ok(json!({"ok": true}));
        }

        let t0 = Instant::now();
        if lp_interp::trt_installed() {
            lp_bus::logf("info", "补帧:N 卡加速包已在,只预建引擎");
        } else {
            lp_bus::logf("info", "补帧:开始下载 N 卡加速包(上游 vsNV 完整包)");
            if let Err(e) = lp_interp::install_trt(make_progress(), |stage| {
                lp_bus::logf(
                    "info",
                    &format!(
                        "补帧:N 卡加速包下载完,开始解压(下载用时 {:.0} 秒)",
                        t0.elapsed().as_secs_f64()
                    ),
                );
                lp_bus::emit(
                    "player.interpInstall",
                    &json!({"stage": stage}),
                    "player.interpInstall",
                );
            }) {
                lp_bus::logf("warn", &format!("补帧:N 卡加速包没装上 —— {e}"));
                lp_bus::emit(
                    "player.interpInstall",
                    &json!({"stage": "error", "error": e}),
                    "player.interpInstall",
                );
                return Err(BusError::new(E_NETWORK, e));
            }
        }
        INTERP_WARMING.store(true, Ordering::Release);
        let warm_res = warm_trt(|i, n, algo, height| {
            lp_bus::emit(
                "player.interpInstall",
                &json!({"stage": "prepare", "step": i, "steps": n, "algo": algo, "height": height}),
                "player.interpInstall",
            );
        });
        INTERP_WARMING.store(false, Ordering::Release);
        if let Err(e) = warm_res {
            lp_bus::logf("warn", &format!("补帧:预建引擎失败 —— {e}"));
            lp_bus::emit(
                "player.interpInstall",
                &json!({"stage": "error", "error": e}),
                "player.interpInstall",
            );
            return Err(BusError::new(E_INTERNAL, e));
        }
        lp_bus::logf("info", "补帧:引擎建好,之后走 N 卡加速");
        let lv = current_interp_level();
        if lv != "off" && cur_interp_mounted() && !mount_interp(&lv).is_empty() {
            interp_off();
        }
        lp_bus::emit(
            "player.interpInstall",
            &json!({"stage": "done", "pack": "trt"}),
            "player.interpInstall",
        );
        Ok(json!({"ok": true}))
    });
}
