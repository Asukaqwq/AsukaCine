//! 播放控制命令、轨道选择、睡眠定时、外部播放器与播放窗中转（对齐 transport.go / applyprefs.go / sleeptimer.go / external.go / localcmds.go / playurl.go）。

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use lp_bus::{Args, BusError, E_INTERNAL, E_INVALID, E_NETWORK, E_NOTFOUND};
use lp_config::{Prefs, prefs::SPEED_MAX, prefs::SPEED_MIN};
use lp_emby::{ExternalSub, SERVER_PAGE_CAP, Session};
use lp_history::TICKS_PER_SEC;

use crate::engine::{
    ADVANCE_CALLS, cadence, command, lead, play_file, prop, prop_f, render_cost, set_prop,
};
use crate::load::load_with;
use crate::playback::{
    PlayResult, build_history_context, capture_history, clear_playback_context, current, play,
    play_local, play_resolve, resume_for, stop_with_options,
};
use crate::prefs_cmds::{session_from, set_shader_scope};
use crate::subtitle::{
    cache_subtitle, extract_subtitle_by_track_id, prepare_external_sub_for_mpv, sub_id_of,
};
use crate::warm::{cached_kind, cached_spans};

const AUDIO_FILTER_VOICE: &str =
    "@lpvoice:lavfi=[equalizer=f=300:t=q:w=1.0:g=-1.5,equalizer=f=2200:t=q:w=1.2:g=3.5]";
const AUDIO_FILTER_LOUDNORM: &str =
    "@lpnorm:lavfi=[dynaudnorm=f=150:g=15:p=0.92:m=4.0:s=12.0]";

#[derive(Default)]
struct VolSaveState {
    val: f64,
    dirty: bool,
    deadline: Option<Instant>,
    timer_armed: bool,
}

#[derive(Default)]
struct AudioFxState {
    loudness_norm: bool,
    voice_boost: bool,
}

static VOL_SAVE: OnceLock<Mutex<VolSaveState>> = OnceLock::new();
static AUDIO_FX: OnceLock<Mutex<AudioFxState>> = OnceLock::new();
static PENDING_PLAY: OnceLock<Mutex<Option<Value>>> = OnceLock::new();
static DOWNLOAD_RESOLVER: OnceLock<RwLock<Option<Arc<dyn Fn(&str) -> Option<String> + Send + Sync>>>> =
    OnceLock::new();

/// Phase 4 `lp-download` 注入已完成下载文件路径解析器（供 `player.playLocal` 使用）。
pub fn register_download_path_resolver(f: Arc<dyn Fn(&str) -> Option<String> + Send + Sync>) {
    let cell = DOWNLOAD_RESOLVER.get_or_init(|| RwLock::new(None));
    if let Ok(mut g) = cell.write() {
        *g = Some(f);
    }
}

fn resolve_downloaded_path(id: &str) -> Result<String, BusError> {
    let resolver = DOWNLOAD_RESOLVER
        .get()
        .and_then(|c| c.read().ok())
        .and_then(|g| g.clone());
    let Some(f) = resolver else {
        return Err(BusError::new(E_INTERNAL, "下载模块没起来"));
    };
    f(id).ok_or_else(|| BusError::new(E_NOTFOUND, "这个条目还没下载完成"))
}

fn build_audio_filter(loudness_norm: bool, voice_boost: bool) -> String {
    let mut parts = Vec::new();
    if voice_boost {
        parts.push(AUDIO_FILTER_VOICE);
    }
    if loudness_norm {
        parts.push(AUDIO_FILTER_LOUDNORM);
    }
    parts.join(",")
}

fn apply_audio_effects(loudness_norm: bool, voice_boost: bool) {
    set_prop(
        "audio-normalize-downmix",
        if voice_boost { "yes" } else { "no" },
    );
    set_prop("af", &build_audio_filter(loudness_norm, voice_boost));
}

pub(crate) fn reset_audio_effects() {
    {
        let mut g = AUDIO_FX
            .get_or_init(|| Mutex::new(AudioFxState::default()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.loudness_norm = false;
        g.voice_boost = false;
    }
    apply_audio_effects(false, false);
}

fn schedule_save_volume(v: f64) {
    let should_spawn = {
        let mut g = VOL_SAVE
            .get_or_init(|| Mutex::new(VolSaveState::default()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.val = v;
        g.dirty = true;
        g.deadline = Some(Instant::now() + Duration::from_millis(400));
        if g.timer_armed {
            false
        } else {
            g.timer_armed = true;
            true
        }
    };
    if !should_spawn {
        return;
    }
    // 复用全局 Tokio 运行时单异步防抖任务，消除拖动音量滑块时的 OS 线程风暴
    lp_httpx::runtime().spawn(async move {
        loop {
            let wait = {
                let mut g = VOL_SAVE
                    .get_or_init(|| Mutex::new(VolSaveState::default()))
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if !g.dirty {
                    g.timer_armed = false;
                    return;
                }
                match g.deadline {
                    Some(dl) if dl > Instant::now() => dl.saturating_duration_since(Instant::now()),
                    _ => {
                        g.timer_armed = false;
                        break;
                    }
                }
            };
            tokio::time::sleep(wait).await;
        }
        let _ = tokio::task::spawn_blocking(flush_pending_volume).await;
    });
}

pub(crate) fn flush_pending_volume() {
    let v = {
        let mut g = VOL_SAVE
            .get_or_init(|| Mutex::new(VolSaveState::default()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !g.dirty {
            return;
        }
        g.dirty = false;
        g.val
    };
    let _ = lp_config::update_prefs(true, |pf| {
        pf.player_volume = Some(v);
    });
}

// ---------------------------------------------------------------- 睡眠定时

const SLEEP_FADE_SECS: f64 = 5.0;

struct SleepState {
    mode: String,
    deadline: Option<Instant>,
    stop: Option<Arc<AtomicBool>>,
    seq_gen: u64,
    fading: bool,
    orig_vol: f64,
    paused_at: bool,
}

static SLEEP: OnceLock<Mutex<SleepState>> = OnceLock::new();

fn sleep_lock() -> &'static Mutex<SleepState> {
    SLEEP.get_or_init(|| {
        Mutex::new(SleepState {
            mode: "off".into(),
            deadline: None,
            stop: None,
            seq_gen: 0,
            fading: false,
            orig_vol: 100.0,
            paused_at: false,
        })
    })
}

fn sleep_duration_of(mode: &str) -> Option<Duration> {
    match mode {
        "15" => Some(Duration::from_secs(15 * 60)),
        "30" => Some(Duration::from_secs(30 * 60)),
        "60" => Some(Duration::from_secs(60 * 60)),
        _ => None,
    }
}

fn valid_sleep_mode(mode: &str) -> bool {
    matches!(mode, "off" | "15" | "30" | "60" | "episode")
}

fn sleep_snapshot_locked(g: &SleepState, now: Instant) -> (String, i64) {
    if sleep_duration_of(&g.mode).is_some() {
        if let Some(dl) = g.deadline {
            if now >= dl {
                return (g.mode.clone(), 0);
            }
            return (g.mode.clone(), (dl - now).as_secs_f64().ceil() as i64);
        }
    }
    (g.mode.clone(), 0)
}

fn emit_sleep_event(event: &str, mode: &str, rem: i64) {
    lp_bus::emit(
        "player.sleepTimer",
        &json!({
            "event": event,
            "mode": mode,
            "remaining_secs": rem,
        }),
        "",
    );
}

fn note_sleep_manual_volume(v: f64) {
    let mut g = sleep_lock().lock().unwrap_or_else(|e| e.into_inner());
    g.seq_gen += 1;
    if g.fading {
        g.orig_vol = v;
        g.fading = false;
    }
}

pub(crate) fn cancel_sleep_timer() {
    let (old_stop, restore, orig_vol) = {
        let mut g = sleep_lock().lock().unwrap_or_else(|e| e.into_inner());
        let old = g.stop.take();
        g.seq_gen += 1;
        let r = g.fading;
        let v = g.orig_vol;
        g.fading = false;
        g.mode = "off".into();
        g.deadline = None;
        g.paused_at = false;
        (old, r, v)
    };
    if let Some(flag) = old_stop {
        flag.store(true, Ordering::Release);
    }
    if restore {
        set_prop("volume", &format!("{orig_vol}"));
    }
}

fn set_sleep_timer_mode(mode: &str) -> (String, i64) {
    let (old_stop, restore, orig_vol, new_stop, deadline, seq_gen, cur_mode, rem) = {
        let mut g = sleep_lock().lock().unwrap_or_else(|e| e.into_inner());
        let old = g.stop.take();
        g.seq_gen += 1;
        let seq_gen = g.seq_gen;
        let r = g.fading;
        let v = g.orig_vol;
        g.fading = false;
        g.mode = mode.to_string();
        g.deadline = None;
        g.paused_at = false;
        let mut new_stop = None;
        let mut dl = None;
        if let Some(d) = sleep_duration_of(mode) {
            let d_at = Instant::now() + d;
            g.deadline = Some(d_at);
            dl = Some(d_at);
            let flag = Arc::new(AtomicBool::new(false));
            g.stop = Some(Arc::clone(&flag));
            new_stop = Some(flag);
        }
        let (cm, rem) = sleep_snapshot_locked(&g, Instant::now());
        (old, r, v, new_stop, dl, seq_gen, cm, rem)
    };
    if let Some(flag) = old_stop {
        flag.store(true, Ordering::Release);
    }
    if restore {
        set_prop("volume", &format!("{orig_vol}"));
    }
    if let (Some(stop), Some(dl)) = (new_stop, deadline) {
        let mode_s = mode.to_string();
        std::thread::spawn(move || run_sleep_timer_loop(&mode_s, dl, seq_gen, stop));
    }
    emit_sleep_event("updated", &cur_mode, rem);
    (cur_mode, rem)
}

fn run_sleep_timer_loop(mode: &str, deadline: Instant, seq_gen: u64, stop: Arc<AtomicBool>) {
    let fade_dur = Duration::from_secs_f64(SLEEP_FADE_SECS);
    while !stop.load(Ordering::Acquire) {
        let now = Instant::now();
        if deadline > now + fade_dur {
            let step = (deadline - now - fade_dur).min(Duration::from_millis(500));
            std::thread::sleep(step);
            continue;
        }
        break;
    }
    while !stop.load(Ordering::Acquire) {
        let now = Instant::now();
        if now < deadline {
            let rem = (deadline - now).as_secs_f64();
            let (need_probe, mut fading, mut orig_vol) = {
                let g = sleep_lock().lock().unwrap_or_else(|e| e.into_inner());
                if g.seq_gen != seq_gen {
                    return;
                }
                (!g.fading && !g.paused_at, g.fading, g.orig_vol)
            };
            if need_probe {
                let paused = prop("pause") == "yes";
                let cur_vol = if paused { 0.0 } else { prop_f("volume") };
                let mut g = sleep_lock().lock().unwrap_or_else(|e| e.into_inner());
                if g.seq_gen != seq_gen {
                    return;
                }
                if !g.fading && !g.paused_at {
                    if paused {
                        g.paused_at = true;
                    } else if cur_vol > 0.0 {
                        g.orig_vol = cur_vol;
                        g.fading = true;
                    }
                }
                fading = g.fading;
                orig_vol = g.orig_vol;
            }
            if fading {
                let scale = (rem / SLEEP_FADE_SECS).clamp(0.0, 1.0);
                set_prop("volume", &format!("{:.2}", orig_vol * scale));
            }
            std::thread::sleep(Duration::from_millis(500));
        } else {
            let (restore, orig_vol) = {
                let mut g = sleep_lock().lock().unwrap_or_else(|e| e.into_inner());
                if g.seq_gen != seq_gen {
                    return;
                }
                g.stop = None;
                let r = g.fading;
                let v = g.orig_vol;
                g.fading = false;
                g.mode = "off".into();
                g.deadline = None;
                g.paused_at = false;
                (r, v)
            };
            set_prop("pause", "yes");
            if restore {
                std::thread::sleep(Duration::from_millis(120));
                let still_valid = sleep_lock()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .seq_gen
                    == seq_gen;
                if still_valid {
                    set_prop("volume", &format!("{orig_vol}"));
                }
            }
            emit_sleep_event("triggered", mode, 0);
            return;
        }
    }
}

// ---------------------------------------------------------------- 轨道解析与偏好选轨

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub lang: String,
    pub default: bool,
    pub selected: bool,
    pub external: bool,
    pub ff_index: i64,
    pub codec: String,
}

pub fn parse_tracks(raw: &str) -> Vec<Track> {
    if raw.trim().is_empty() {
        return Vec::new();
    }
    #[derive(Deserialize)]
    struct RawTrack {
        id: i64,
        #[serde(rename = "type")]
        kind: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        lang: Option<String>,
        #[serde(default)]
        default: bool,
        #[serde(default)]
        selected: bool,
        #[serde(default)]
        external: bool,
        #[serde(rename = "ff-index", default)]
        ff_index: Option<i64>,
        #[serde(default)]
        codec: Option<String>,
    }
    let list: Vec<RawTrack> = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(e) => {
            lp_bus::logf("warn", &format!("track-list 解不动: {e}"));
            return Vec::new();
        }
    };
    list.into_iter()
        .filter(|t| matches!(t.kind.as_str(), "sub" | "audio" | "video"))
        .map(|t| Track {
            id: t.id.to_string(),
            kind: t.kind,
            title: t.title.unwrap_or_default(),
            lang: t.lang.unwrap_or_default(),
            default: t.default,
            selected: t.selected,
            external: t.external,
            ff_index: t.ff_index.unwrap_or(-1),
            codec: t.codec.unwrap_or_default(),
        })
        .collect()
}

pub fn apply_track_prefs() -> bool {
    let tracks = parse_tracks(&prop("track-list"));
    if tracks.is_empty() {
        return false;
    }
    let (sid, aid) = choose_tracks(&tracks, &lp_config::current().prefs_of());
    if !sid.is_empty() {
        set_prop("sid", &sid);
    }
    if !aid.is_empty() {
        set_prop("aid", &aid);
    }
    true
}

pub fn choose_tracks(tracks: &[Track], p: &Prefs) -> (String, String) {
    let sid = if !p.sub_enabled {
        "no".to_string()
    } else {
        let picked = pick_track(tracks, "sub", p.sub_lang.as_deref(), &p.sub_regex);
        if picked.is_empty() {
            fallback_sub(tracks)
        } else {
            picked
        }
    };
    let aid = pick_track(tracks, "audio", p.audio_lang.as_deref(), &p.audio_regex);
    (sid, aid)
}

fn fallback_sub(tracks: &[Track]) -> String {
    let mut first = String::new();
    for t in tracks {
        if t.kind != "sub" {
            continue;
        }
        if t.selected {
            return String::new();
        }
        if first.is_empty() {
            first = t.id.clone();
        }
    }
    first
}

fn pick_track(tracks: &[Track], kind: &str, lang: Option<&str>, pattern: &str) -> String {
    let mut texts = Vec::new();
    let mut ids = Vec::new();
    for t in tracks {
        if t.kind != kind {
            continue;
        }
        texts.push(format!("{} {}", t.title, t.lang).trim().to_string());
        ids.push(t.id.clone());
    }
    if ids.is_empty() {
        return String::new();
    }
    if !pattern.trim().is_empty() {
        if let Some(i) = lp_emby::media::pick_index(&texts, pattern) {
            return ids[i].clone();
        }
    }
    if let Some(want) = lang.map(str::trim).filter(|s| !s.is_empty()) {
        for t in tracks {
            if t.kind == kind && t.lang.eq_ignore_ascii_case(want) {
                return t.id.clone();
            }
        }
    }
    String::new()
}

// ---------------------------------------------------------------- 外部播放器

const EXTERNAL_QUEUE_MAX: usize = 12;

struct ExtEntry {
    url: String,
    title: String,
    subs: Vec<ExternalSub>,
}

fn is_mpv_like(exe: &str) -> bool {
    let stem = Path::new(exe)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    stem.contains("mpv")
}

fn item_title(
    series: Option<&str>,
    season: Option<i64>,
    episode: Option<i64>,
    name: &str,
) -> String {
    let mut parts = Vec::new();
    if let Some(s) = series.filter(|v| !v.is_empty()) {
        parts.push(s.to_string());
    }
    if let (Some(sn), Some(ep)) = (season, episode) {
        parts.push(format!("S{sn:02}E{ep:02}"));
    }
    if !name.is_empty() && (parts.is_empty() || name != parts[0]) {
        parts.push(name.to_string());
    }
    parts.join(" ")
}

fn external_queue(
    s: &Session,
    id: &str,
    url: &str,
    head_subs: Vec<ExternalSub>,
) -> Vec<ExtEntry> {
    let mut head = ExtEntry {
        url: url.to_string(),
        title: String::new(),
        subs: head_subs,
    };
    let client = lp_emby::shared();
    let Ok(d) = client.detail(s, id, false) else {
        return vec![head];
    };
    head.title = item_title(
        d.series_name.as_deref(),
        d.season_no,
        d.episode_no,
        &d.name,
    );
    if d.type_ != "Episode" {
        return vec![head];
    }
    let Some(season_id) = d.season_id.as_deref() else {
        return vec![head];
    };
    let Ok(page) = client.season_episodes(s, season_id, 0, SERVER_PAGE_CAP) else {
        return vec![head];
    };
    let ver_re = lp_config::current().prefs_of().version_regex;
    let mut out = vec![head];
    let mut after = false;
    for it in &page.items {
        if it.id == id {
            after = true;
            continue;
        }
        if !after || out.len() >= EXTERNAL_QUEUE_MAX {
            continue;
        }
        let Ok(t) = client.resolve_stream(s, &it.id, "", &ver_re) else {
            break;
        };
        out.push(ExtEntry {
            url: t.url,
            title: item_title(
                it.series_name.as_deref(),
                it.season_no,
                it.episode_no,
                &it.name,
            ),
            subs: t.external_subs,
        });
    }
    out
}

fn external_args(mpv_like: bool, resume: f64, q: &[ExtEntry]) -> Vec<String> {
    if !mpv_like {
        return vec![q[0].url.clone()];
    }
    let mut args = Vec::new();
    for (i, e) in q.iter().enumerate() {
        args.push("--{".into());
        if i == 0 && resume > 1.0 {
            args.push(format!("--start={resume:.3}"));
        }
        if !e.title.is_empty() {
            args.push(format!("--force-media-title={}", e.title));
        }
        for sub in &e.subs {
            let u = sub.url.trim();
            if !u.is_empty() {
                args.push(format!("--sub-file={u}"));
            }
        }
        args.push(e.url.clone());
        args.push("--}".into());
    }
    args
}

// ---------------------------------------------------------------- 参数读取辅助

fn resume_arg(a: &Args) -> f64 {
    if a.get("from_start").and_then(Value::as_bool).unwrap_or(false) {
        return -1.0;
    }
    a.get("resume_secs")
        .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|n| n as f64)))
        .unwrap_or(0.0)
}

fn seek_mode(a: &Args, fast_seek: bool) -> &'static str {
    if let Some(exact) = a.get("exact").and_then(Value::as_bool) {
        return if exact {
            "absolute+exact"
        } else {
            "absolute+keyframes"
        };
    }
    if fast_seek {
        "absolute+keyframes"
    } else {
        "absolute+exact"
    }
}

fn bool_str(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

fn num_opt(a: &Args, k: &str) -> Option<f64> {
    a.get(k)
        .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|n| n as f64)))
}

fn str_arg(a: &Args, k: &str) -> String {
    a.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

// ---------------------------------------------------------------- 命令注册

pub fn register_transport() {
    lp_bus::register("player.play", |_ctx, _seq, a| {
        let id = str_arg(&a, "item_id");
        if id.is_empty() {
            let p = str_arg(&a, "path");
            if !p.is_empty() {
                play_file(&p).map_err(|e| BusError::new(E_INTERNAL, e))?;
                return Ok(serde_json::to_value(PlayResult {
                    resume_secs: 0.0,
                    play_session_id: String::new(),
                    media_source_id: String::new(),
                    play_method: String::new(),
                    is_dolby_vision: false,
                    external_subs: Vec::new(),
                    play_url: String::new(),
                    path: p,
                })
                .unwrap_or(Value::Null));
            }
            return Err(BusError::new(E_INVALID, "缺少 item_id"));
        }
        let s = session_from(&a)?;
        let resume = resume_arg(&a);
        let msid = str_arg(&a, "media_source_id");
        let engine = str_arg(&a, "engine");
        let out = if engine == "exo" {
            play_resolve(&s, &id, resume, &msid)
        } else {
            play(&s, &id, resume, &msid)
        }
        .map_err(|e| BusError::new(E_NETWORK, e).retryable())?;
        Ok(serde_json::to_value(out).unwrap_or(Value::Null))
    });

    lp_bus::register("player.stopPlayback", |_ctx, _seq, a| {
        cancel_sleep_timer();
        let pos = num_opt(&a, "pos").unwrap_or(0.0);
        let fast_exit = a.get("fast_exit").and_then(Value::as_bool).unwrap_or(false);
        let Ok(s) = session_from(&a) else {
            if !fast_exit {
                let _ = command(&["stop"]);
            }
            return Ok(json!({"stopped": true, "reported": false}));
        };
        stop_with_options(&s, pos, fast_exit);
        Ok(json!({"stopped": true, "reported": true}))
    });

    lp_bus::register("emby.reportProgress", |_ctx, _seq, a| {
        let Some(t) = current() else {
            return Ok(json!({"reported": false, "why": "没有正在进行的播放"}));
        };
        let s = session_from(&a)?;
        let pos = num_opt(&a, "pos").unwrap_or(0.0);
        let paused = a.get("paused").and_then(Value::as_bool).unwrap_or(false);
        capture_history(pos, false);
        match lp_emby::shared().report_progress(&s, &t, pos, paused) {
            Ok(()) => Ok(json!({"reported": true})),
            Err(e) => {
                lp_bus::logf("warn", &format!("report_progress 失败: {e}"));
                Ok(json!({"reported": false}))
            }
        }
    });

    lp_bus::register("player.seek", |_ctx, _seq, a| {
        let Some(pos) = num_opt(&a, "pos") else {
            return Err(BusError::new(E_INVALID, "缺少 pos"));
        };
        let mode = seek_mode(&a, lp_config::current().prefs_of().fast_seek);
        let ps = format!("{pos:.3}");
        command(&["seek", &ps, mode]).map_err(|e| BusError::new(E_INTERNAL, e))?;
        Ok(json!({"pos": pos}))
    });

    lp_bus::register("player.setPause", |_ctx, _seq, a| {
        let paused = a.get("paused").and_then(Value::as_bool).unwrap_or(false);
        set_prop("pause", bool_str(paused));
        Ok(json!({"paused": paused}))
    });

    lp_bus::register("player.setSpeed", |_ctx, _seq, a| {
        let Some(v) = num_opt(&a, "speed") else {
            return Err(BusError::new(
                E_INVALID,
                format!("倍速只支持 {SPEED_MIN:.2}~{SPEED_MAX:.2}×"),
            ));
        };
        if !(SPEED_MIN..=SPEED_MAX).contains(&v) {
            return Err(BusError::new(
                E_INVALID,
                format!("倍速只支持 {SPEED_MIN:.2}~{SPEED_MAX:.2}×"),
            ));
        }
        set_prop("speed", &format!("{v}"));
        Ok(json!({"speed": v}))
    });

    lp_bus::register("player.setVolume", |_ctx, _seq, a| {
        let Some(v) = num_opt(&a, "volume") else {
            return Err(BusError::new(E_INVALID, "音量只支持 0~130"));
        };
        if !(0.0..=130.0).contains(&v) {
            return Err(BusError::new(E_INVALID, "音量只支持 0~130"));
        }
        note_sleep_manual_volume(v);
        set_prop("volume", &format!("{v}"));
        let persist = a.get("persist").and_then(Value::as_bool).unwrap_or(true);
        if persist {
            schedule_save_volume(v);
        }
        Ok(json!({"volume": v}))
    });

    lp_bus::register("player.setMute", |_ctx, _seq, a| {
        let m = a.get("mute").and_then(Value::as_bool).unwrap_or(false);
        set_prop("mute", bool_str(m));
        Ok(json!({"mute": m}))
    });

    lp_bus::register("player.setHwdec", |_ctx, _seq, a| {
        let mode = str_arg(&a, "mode");
        if mode != "auto-safe" && mode != "no" {
            return Err(BusError::new(E_INVALID, format!("未知的解码方式: {mode}")));
        }
        set_prop("hwdec", &mode);
        Ok(json!({"mode": mode, "current": prop("hwdec-current")}))
    });

    lp_bus::register("player.setAspectRatio", |_ctx, _seq, a| {
        let r = str_arg(&a, "ratio");
        match r.as_str() {
            "-2" => {
                set_prop("panscan", "0");
                set_prop("keepaspect", "no");
                Ok(json!({"ratio": r, "keepaspect": "no"}))
            }
            "cover" => {
                set_prop("keepaspect", "yes");
                set_prop("video-aspect-override", "-1");
                set_prop("panscan", "1");
                Ok(json!({"ratio": r, "panscan": "1"}))
            }
            _ => {
                set_prop("panscan", "0");
                set_prop("keepaspect", "yes");
                set_prop("video-aspect-override", &r);
                Ok(json!({"ratio": r, "keepaspect": "yes"}))
            }
        }
    });

    lp_bus::register("player.setSubDelay", |_ctx, _seq, a| {
        let v = num_opt(&a, "secs").unwrap_or(0.0);
        set_prop("sub-delay", &format!("{v:.3}"));
        Ok(json!({"secs": v}))
    });

    lp_bus::register("player.setAudioDelay", |_ctx, _seq, a| {
        let v = num_opt(&a, "secs").unwrap_or(0.0);
        set_prop("audio-delay", &format!("{v:.3}"));
        Ok(json!({"secs": v}))
    });

    lp_bus::register("player.setAudioEffects", |_ctx, _seq, a| {
        let (ln, vb, changed) = {
            let mut g = AUDIO_FX
                .get_or_init(|| Mutex::new(AudioFxState::default()))
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut ch = false;
            if let Some(v) = a.get("loudness_norm").and_then(Value::as_bool) {
                g.loudness_norm = v;
                ch = true;
            }
            if let Some(v) = a.get("voice_boost").and_then(Value::as_bool) {
                g.voice_boost = v;
                ch = true;
            }
            (g.loudness_norm, g.voice_boost, ch)
        };
        if changed {
            apply_audio_effects(ln, vb);
        }
        Ok(json!({"loudness_norm": ln, "voice_boost": vb}))
    });

    lp_bus::register("player.setSleepTimer", |_ctx, _seq, a| {
        let mode = str_arg(&a, "mode");
        if mode.is_empty() {
            let g = sleep_lock().lock().unwrap_or_else(|e| e.into_inner());
            let (m, rem) = sleep_snapshot_locked(&g, Instant::now());
            return Ok(json!({"mode": m, "remaining_secs": rem}));
        }
        if !valid_sleep_mode(&mode) {
            return Err(BusError::new(
                E_INVALID,
                format!("未知的睡眠定时档位: {mode}"),
            ));
        }
        let (m, rem) = set_sleep_timer_mode(&mode);
        Ok(json!({"mode": m, "remaining_secs": rem}))
    });

    lp_bus::register("player.setTrack", |_ctx, _seq, a| {
        let kind = str_arg(&a, "kind");
        let prop_name = match kind.as_str() {
            "audio" => "aid",
            "sub" => "sid",
            "video" => "vid",
            _ => return Err(BusError::new(E_INVALID, format!("未知的轨道类型: {kind}"))),
        };
        let mut id = str_arg(&a, "id");
        if id.is_empty() {
            id = "no".into();
        }
        set_prop(prop_name, &id);
        Ok(json!({"kind": kind, "id": id}))
    });

    lp_bus::register("player.addSubtitle", |_ctx, _seq, a| {
        let mut u = str_arg(&a, "url");
        let mut title = str_arg(&a, "title");
        if title.is_empty() {
            title = "外挂字幕".into();
        }
        let txt = str_arg(&a, "text");
        let mut from_text = false;
        if !txt.trim().is_empty() {
            let fmt = str_arg(&a, "format");
            u = cache_subtitle(&txt, &fmt).map_err(|e| BusError::new(E_INTERNAL, e))?;
            from_text = true;
        }
        if u.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 url 或 text"));
        }
        if !from_text {
            let lang_hint = str_arg(&a, "lang");
            u = prepare_external_sub_for_mpv(
                &u,
                (!lang_hint.is_empty()).then_some(lang_hint.as_str()),
                &title,
                &HashMap::new(),
                "",
            );
        }
        let sel = if a.get("select").and_then(Value::as_bool) == Some(false) {
            "auto"
        } else {
            "select"
        };
        command(&["sub-add", &u, sel, &title]).map_err(|e| BusError::new(E_INTERNAL, e))?;
        Ok(json!({"url": u, "title": title, "id": sub_id_of()}))
    });

    lp_bus::register("player.getSubtitleText", |_ctx, _seq, a| {
        let id = num_opt(&a, "track_id").map(|v| v as i32).unwrap_or(-1);
        let ext = extract_subtitle_by_track_id(id)?;
        Ok(json!({
            "format": ext.format,
            "text": ext.text,
            "source": ext.source,
            "track_lang": ext.track_lang,
            "track_title": ext.track_title,
            "partial": ext.partial,
            "cached_end_sec": ext.cached_end_sec,
        }))
    });

    lp_bus::register("player.mpvCommand", |_ctx, _seq, a| {
        let args: Vec<String> = a
            .get("args")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if args.is_empty() {
            return Err(BusError::new(E_INVALID, "args 是空的"));
        }
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        command(&refs).map_err(|e| BusError::new(E_INTERNAL, e))?;
        Ok(json!({"ok": true}))
    });

    lp_bus::register("player.mpvGet", |_ctx, _seq, a| {
        let name = str_arg(&a, "name");
        if name.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 name"));
        }
        let v = prop(&name);
        if v.is_empty() {
            Ok(json!({"name": name, "value": Value::Null}))
        } else {
            Ok(json!({"name": name, "value": v}))
        }
    });

    lp_bus::register("player.mpvSet", |_ctx, _seq, a| {
        let name = str_arg(&a, "name");
        if name.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 name"));
        }
        let value = str_arg(&a, "value");
        set_prop(&name, &value);
        Ok(json!({"name": name, "value": value}))
    });

    lp_bus::register("player.status", |_ctx, _seq, _a| {
        let t = current();
        let mut out = serde_json::Map::new();
        out.insert("position".into(), json!(prop_f("time-pos")));
        out.insert("duration".into(), json!(prop_f("duration")));
        out.insert("paused".into(), json!(prop("pause") == "yes"));
        out.insert("eof".into(), json!(prop("eof-reached") == "yes"));
        out.insert("speed".into(), json!(prop_f("speed")));
        out.insert("volume".into(), json!(prop_f("volume")));
        out.insert("mute".into(), json!(prop("mute") == "yes"));
        out.insert("hwdec".into(), json!(prop("hwdec-current")));
        out.insert("buffered".into(), json!(prop_f("demuxer-cache-time")));
        out.insert("cached".into(), json!(cached_spans()));
        out.insert("cached_kind".into(), json!(cached_kind()));
        out.insert("avsync".into(), json!(prop_f("avsync")));
        out.insert("drops".into(), json!(prop_f("frame-drop-count")));
        out.insert("aspect_override".into(), json!(prop_f("video-aspect-override")));
        out.insert("vo_delayed".into(), json!(prop_f("vo-delayed-frame-count")));
        out.insert("vsync_jitter".into(), json!(prop_f("vsync-jitter")));
        let (mean, jit, n) = cadence();
        if n >= 2 {
            out.insert("frame_gap_ms".into(), json!(mean));
            out.insert("frame_jitter_ms".into(), json!(jit));
            out.insert("frame_samples".into(), json!(n));
        }
        let (sum, mx, slow, rn) = render_cost();
        if rn >= 2 {
            out.insert("render_ms_sum".into(), json!(sum));
            out.insert("render_ms_max".into(), json!(mx));
            out.insert("render_slow16".into(), json!(slow));
            out.insert("render_calls".into(), json!(rn));
            out.insert("advance_calls".into(), json!(ADVANCE_CALLS.load(Ordering::Relaxed)));
        }
        let (lm, ln) = lead();
        if ln >= 2 {
            out.insert("lead_ms".into(), json!(lm));
            out.insert("lead_samples".into(), json!(ln));
        }
        if let Some(t) = t {
            out.insert("item_id".into(), json!(t.item_id));
            out.insert("play_session_id".into(), json!(t.play_session_id));
            out.insert("media_source_id".into(), json!(t.media_source_id));
        }
        Ok(Value::Object(out))
    });

    lp_bus::register("prefs.applyPrefs", |_ctx, _seq, _a| {
        if !apply_track_prefs() {
            return Err(BusError::new(E_INVALID, "现在没有正在播放的文件"));
        }
        Ok(json!({"audio": prop("aid"), "sub": prop("sid")}))
    });

    lp_bus::register("player.playExternal", |_ctx, _seq, a| {
        let prefs = lp_config::current().prefs_of();
        let exe = prefs.external_player.trim().to_string();
        if exe.is_empty() {
            return Err(BusError::new(E_INVALID, "未设置外部播放器"));
        }
        let exe_path = Path::new(&exe);
        if !exe_path.is_file() {
            return Err(BusError::new(E_INVALID, format!("外部播放器不存在: {exe}")));
        }
        let id = str_arg(&a, "item_id");
        if id.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 item_id"));
        }
        let s = session_from(&a)?;
        let mut resume = num_opt(&a, "resume_secs").unwrap_or(0.0);
        let msid = str_arg(&a, "media_source_id");
        let target = lp_emby::shared()
            .resolve_stream(&s, &id, &msid, &prefs.version_regex)
            .map_err(|e| BusError::new(E_NETWORK, e.to_string()).retryable())?;
        if resume < 0.0 {
            resume = 0.0;
        } else if resume == 0.0 {
            if let Some(wh) = build_history_context(&s, &id) {
                resume = resume_for(0.0, wh.candidate.position_ticks);
                let remote = (resume * TICKS_PER_SEC as f64) as i64;
                if let Some(t) = lp_history::shared().resolve_resume_ticks(
                    &wh.scope,
                    &wh.candidate,
                    wh.series_tmdb_id.as_deref(),
                    Some(remote),
                    wh.candidate.played,
                    prefs.cross_server_resume,
                ) {
                    resume = t as f64 / TICKS_PER_SEC as f64;
                }
                if let Some(rt) = wh.candidate.run_time_ticks.filter(|&v| v > 0) {
                    if prefs.watched_at(resume, rt as f64 / TICKS_PER_SEC as f64) {
                        resume = 0.0;
                    }
                }
            }
        }
        let mpv_like = is_mpv_like(&exe);
        let queue = if mpv_like {
            external_queue(&s, &id, &target.url, target.external_subs)
        } else {
            vec![ExtEntry {
                url: target.url.clone(),
                title: String::new(),
                subs: target.external_subs,
            }]
        };
        let args = external_args(mpv_like, resume, &queue);
        Command::new(&exe)
            .args(&args)
            .spawn()
            .map_err(|e| BusError::new(E_INTERNAL, format!("启动外部播放器失败: {e}")))?;
        lp_bus::logf(
            "info",
            &format!("外部播放器 {exe} <- {} 条,首条 {}", queue.len(), queue[0].title),
        );
        Ok(json!({"url": target.url, "count": queue.len()}))
    });

    lp_bus::register("player.windowOpen", |_ctx, _seq, a| {
        *PENDING_PLAY
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = a.get("payload").cloned();
        lp_bus::emit("player.windowOpen", &json!({}), "");
        Ok(json!({"ok": true}))
    });

    lp_bus::register("player.takePending", |_ctx, _seq, _a| {
        let v = PENDING_PLAY
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .unwrap_or(Value::Null);
        Ok(v)
    });

    lp_bus::register("player.windowClose", |_ctx, _seq, _a| {
        let _ = command(&["stop"]);
        lp_bus::emit("player.windowClose", &json!({}), "");
        Ok(json!({"ok": true}))
    });

    lp_bus::register("player.playLocal", |_ctx, _seq, a| {
        let id = str_arg(&a, "id");
        if id.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 id"));
        }
        let path = resolve_downloaded_path(&id)?;
        if !Path::new(&path).is_file() {
            return Err(BusError::new(E_NOTFOUND, format!("文件已不存在:{path}")));
        }
        let resume = num_opt(&a, "resume_secs").unwrap_or(0.0);
        play_local(&path, resume).map_err(|e| BusError::new(E_INTERNAL, e))
    });

    lp_bus::register("player.playUrl", |_ctx, _seq, a| {
        let u = str_arg(&a, "url").trim().to_string();
        if u.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 url"));
        }
        if !u.contains("://") {
            return Err(BusError::new(E_INVALID, format!("不是一条可播的地址:{u}")));
        }
        let mut headers = HashMap::new();
        let mut ua = String::new();
        if let Some(m) = a.get("headers").and_then(Value::as_object) {
            for (k, v) in m {
                if let Some(s) = v.as_str().filter(|s| !s.is_empty()) {
                    if k.eq_ignore_ascii_case("User-Agent") {
                        ua = s.to_string();
                    } else {
                        headers.insert(k.clone(), s.to_string());
                    }
                }
            }
        }
        let start = num_opt(&a, "start_secs").unwrap_or(0.0);
        set_shader_scope("");
        load_with(&u, start, &headers, &ua).map_err(|e| BusError::new(E_INTERNAL, e))?;
        clear_playback_context();
        let title = str_arg(&a, "title");
        if !title.is_empty() {
            set_prop("force-media-title", &title);
        }
        Ok(json!({"url": u, "title": title}))
    });

    lp_bus::register("player.tracks", |_ctx, _seq, _a| {
        Ok(serde_json::to_value(parse_tracks(&prop("track-list"))).unwrap_or(json!([])))
    });
}
