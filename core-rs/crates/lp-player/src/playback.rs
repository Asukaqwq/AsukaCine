//! 起播链（Emby / 源 / 本地文件）、停播上报三件套与观看记录对接（对齐 core/player/playback.go & source.go）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

use serde::Serialize;
use serde_json::{Map, Value, json};

use lp_bus::{BusError, E_INTERNAL};
use lp_config::Prefs;
use lp_emby::{ExternalSub, PlaybackTarget, Session};
use lp_history::{Candidate, CaptureOpts, TICKS_PER_SEC, WriteSource, candidate_from_item, scope_key};
use lp_net::prefetch::ResignWithHeadersFn;
use lp_source::SourcePlayExecutor;

use crate::danmaku::{clear_danmaku, load_danmaku_style};
use crate::engine::{
    MPV_DOWN_MSG, MPV_PLAYING, command, ensure_mpv, prop_f, set_prop, video_out_ready,
    wait_render_ctx,
};
use crate::interp_cmds::{apply_saved_interp, cancel_pending_interp, interp_level_for};
use crate::load::load_with;
use crate::prefs_cmds::{apply_saved_shader, current_scope, set_shader_scope, shader_level_for};
use crate::subtitle::apply_sub_style;
use crate::transport::{apply_track_prefs, flush_pending_volume};
use crate::warm::{
    close_shared_proxy, current_proxy, preloader, proxy_for, start_hls_proxy, start_source_prefetch,
    swap_proxies,
};

static CUR_PLAY_DV: AtomicBool = AtomicBool::new(false);
static CUR_PLAY_HDR: AtomicBool = AtomicBool::new(false);

#[derive(Clone)]
pub struct HistoryContext {
    pub scope: String,
    pub candidate: Candidate,
    pub series_tmdb_id: Option<String>,
    pub source_ref: Option<Value>,
}

struct CurrentState {
    target: Option<PlaybackTarget>,
    pending_subs: Vec<ExternalSub>,
    pending_sub_headers: HashMap<String, String>,
    pending_sub_ua: String,
    history_ctx: Option<HistoryContext>,
}

static CURRENT: OnceLock<Mutex<CurrentState>> = OnceLock::new();
static CANCEL_HOOKS: OnceLock<RwLock<Vec<Arc<dyn Fn() + Send + Sync>>>> = OnceLock::new();

fn cur_lock() -> &'static Mutex<CurrentState> {
    CURRENT.get_or_init(|| {
        Mutex::new(CurrentState {
            target: None,
            pending_subs: Vec::new(),
            pending_sub_headers: HashMap::new(),
            pending_sub_ua: String::new(),
            history_ctx: None,
        })
    })
}

/// Phase 4 `lp-translate` / `lp-transcribe` 注册切片/停播取消回调，打破 crate 环。
pub fn register_cancel_hook(f: Arc<dyn Fn() + Send + Sync>) {
    let cell = CANCEL_HOOKS.get_or_init(|| RwLock::new(Vec::new()));
    if let Ok(mut g) = cell.write() {
        g.push(f);
    }
}

pub(crate) fn run_cancel_hooks() {
    if let Some(cell) = CANCEL_HOOKS.get() {
        let hooks = cell.read().map(|g| g.clone()).unwrap_or_default();
        for h in hooks {
            h();
        }
    }
}

pub fn current() -> Option<PlaybackTarget> {
    cur_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .target
        .clone()
}

pub(crate) fn on_file_loaded() {
    run_cancel_hooks();
    let (subs, sub_headers, sub_ua) = {
        let mut g = cur_lock().lock().unwrap_or_else(|e| e.into_inner());
        (
            std::mem::take(&mut g.pending_subs),
            std::mem::take(&mut g.pending_sub_headers),
            std::mem::take(&mut g.pending_sub_ua),
        )
    };
    let prepared: Vec<String> = if cfg!(target_os = "android") && subs.len() > 1 {
        std::thread::scope(|sc| {
            let handles: Vec<_> = subs
                .iter()
                .map(|s| {
                    let h = &sub_headers;
                    let ua = sub_ua.as_str();
                    sc.spawn(move || {
                        crate::subtitle::prepare_external_sub_for_mpv(
                            &s.url,
                            s.lang.as_deref(),
                            &s.title,
                            h,
                            ua,
                        )
                    })
                })
                .collect();
            handles
                .into_iter()
                .enumerate()
                .map(|(i, jh)| jh.join().unwrap_or_else(|_| subs[i].url.clone()))
                .collect()
        })
    } else {
        subs.iter()
            .map(|s| {
                crate::subtitle::prepare_external_sub_for_mpv(
                    &s.url,
                    s.lang.as_deref(),
                    &s.title,
                    &sub_headers,
                    &sub_ua,
                )
            })
            .collect()
    };
    for (s, src) in subs.iter().zip(prepared.iter()) {
        let res = match s.lang.as_deref().map(str::trim).filter(|l| !l.is_empty()) {
            Some(lang) => command(&["sub-add", src, "auto", &s.title, lang]),
            None => command(&["sub-add", src, "auto", &s.title]),
        };
        if let Err(e) = res {
            lp_bus::logf("warn", &format!("挂外挂字幕失败 {}: {e}", s.title));
        }
    }
    if !subs.is_empty() {
        lp_bus::logf("info", &format!("挂载外挂字幕 {} 条", subs.len()));
    }
    apply_track_prefs();
    lp_bus::emit("player.fileLoaded", &json!({"subs": subs.len()}), "");
}

pub fn effective_hwdec(
    is_android: bool,
    p: &Prefs,
    is_dv: bool,
    is_hdr: bool,
) -> (String, &'static str) {
    let mut hw = p.hwdec.trim().to_string();
    if hw.is_empty() {
        hw = "auto-safe".into();
    }
    if !is_android && hw.starts_with("mediacodec") {
        hw = "auto-safe".into();
    }
    if is_dv && p.dolby_auto_sw {
        return ("no".into(), "杜比视界:自动切软解(hwdec=no)");
    }
    if is_android && hw == "mediacodec,mediacodec-copy" && (is_hdr || is_dv) {
        return (
            "mediacodec-copy".into(),
            "HDR/杜比视界:零拷贝档自动回落 mediacodec-copy 保留 10-bit 色彩精度",
        );
    }
    (hw, "")
}

pub fn restore_playback_hwdec() {
    let (hw, _) = effective_hwdec(
        lp_interp::IS_ANDROID,
        &lp_config::current().prefs_of(),
        CUR_PLAY_DV.load(Ordering::Relaxed),
        CUR_PLAY_HDR.load(Ordering::Relaxed),
    );
    if !hw.is_empty() {
        set_prop("hwdec", &hw);
    }
}

pub fn apply_playback_defaults(p: &Prefs, is_dv: bool, is_hdr: bool) {
    CUR_PLAY_DV.store(is_dv, Ordering::Relaxed);
    CUR_PLAY_HDR.store(is_hdr, Ordering::Relaxed);
    let (hw, note) = effective_hwdec(lp_interp::IS_ANDROID, p, is_dv, is_hdr);
    if !note.is_empty() {
        lp_bus::logf("info", note);
    }
    set_prop("hwdec", &hw);
    set_prop("speed", &format!("{}", p.default_speed));
    apply_sub_style();
    load_danmaku_style();
    let scope = current_scope();
    apply_saved_shader(&shader_level_for(p, &scope));
    apply_saved_interp(&interp_level_for(p, &scope));
}

#[derive(Debug, Clone, Serialize)]
pub struct PlayResult {
    pub resume_secs: f64,
    pub play_session_id: String,
    pub media_source_id: String,
    pub play_method: String,
    pub is_dolby_vision: bool,
    pub external_subs: Vec<ExternalSub>,
    pub play_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
}

pub fn is_direct_http_media_url(raw: &str) -> bool {
    let u = raw.trim().to_ascii_lowercase();
    if !u.starts_with("http://") && !u.starts_with("https://") {
        return false;
    }
    let path_part = u.split(['?', '#']).next().unwrap_or("");
    !path_part.ends_with(".m3u8") && !path_part.ends_with(".mpd")
}

pub fn is_m3u8_url(raw: &str) -> bool {
    let u = raw.trim().to_ascii_lowercase();
    if !u.starts_with("http://") && !u.starts_with("https://") {
        return false;
    }
    let path_part = u.split(['?', '#']).next().unwrap_or("");
    path_part.ends_with(".m3u8")
}

pub fn is_hls_url(raw: &str) -> bool {
    let u = raw.trim().to_ascii_lowercase();
    let path_part = u.split(['?', '#']).next().unwrap_or("");
    path_part.ends_with(".m3u8") || path_part.ends_with(".mpd")
}

pub fn resume_for(caller: f64, server_ticks: i64) -> f64 {
    if caller > 0.0 || server_ticks <= 0 {
        caller
    } else {
        server_ticks as f64 / TICKS_PER_SEC as f64
    }
}

pub fn build_history_context(s: &Session, item_id: &str) -> Option<HistoryContext> {
    let client = lp_emby::shared();
    let it = match client.item_for_history(s, item_id) {
        Ok(i) => i,
        Err(e) => {
            lp_bus::logf("warn", &format!("取观看记录判据失败(本次播放不进本地记录): {e}"));
            return None;
        }
    };
    let cand = candidate_from_item(&it);
    let series_tmdb_id = cand
        .series_id
        .as_deref()
        .filter(|v| !v.is_empty())
        .and_then(|sid| client.series_tmdb_id(s, sid));
    Some(HistoryContext {
        scope: scope_key(&s.server, &s.user_id),
        candidate: cand,
        series_tmdb_id,
        source_ref: None,
    })
}

fn series_scope(server: &str, h: Option<&HistoryContext>) -> String {
    let Some(ctx) = h else {
        return String::new();
    };
    match ctx.candidate.series_id.as_deref() {
        Some(sid) if !sid.is_empty() => format!("{server}|{sid}"),
        _ => String::new(),
    }
}

fn start_prefetch(target: &PlaybackTarget, p: &Prefs) -> String {
    if target.play_method != "DirectStream" {
        close_shared_proxy();
        return target.url.clone();
    }
    let c = lp_config::current();
    let on = c
        .active_account()
        .map(|acc| p.prefetch_enabled_for_line(&acc.server, &acc.direct_line_url()))
        .unwrap_or(false);
    let warm_hit = current_proxy()
        .map(|h| h.upstream() == target.url)
        .unwrap_or(false);
    let Some(h) = proxy_for(&target.url, p, on) else {
        return target.url.clone();
    };
    if warm_hit {
        lp_bus::logf("info", "复用预热好的本地代理(缓存已就位)");
    } else if on {
        lp_bus::logf(
            "info",
            &format!(
                "多线程加载已开({} 线程,缓存上限 {} MB)",
                p.prefetch_threads,
                p.prefetch_cache_bytes >> 20
            ),
        );
    } else {
        lp_bus::logf("info", "本地代理旁路模式(不超前拉,只把读过的字节落盘给缩略图用)");
    }
    h.url.clone()
}

pub fn play(
    s: &Session,
    item_id: &str,
    resume_secs: f64,
    media_source_id: &str,
) -> Result<PlayResult, String> {
    play_inner(s, item_id, resume_secs, media_source_id, true)
}

pub fn play_resolve(
    s: &Session,
    item_id: &str,
    resume_secs: f64,
    media_source_id: &str,
) -> Result<PlayResult, String> {
    play_inner(s, item_id, resume_secs, media_source_id, false)
}

fn play_inner(
    s: &Session,
    item_id: &str,
    mut resume_secs: f64,
    media_source_id: &str,
    use_mpv: bool,
) -> Result<PlayResult, String> {
    let prefs = lp_config::current().prefs_of();

    // 并发获取观看记录上下文与取流地址，消除起播路径上的串行网络往返
    let s_bg = s.clone();
    let id_bg = item_id.to_string();
    let hist_handle = std::thread::spawn(move || build_history_context(&s_bg, &id_bg));

    let target = lp_emby::shared()
        .resolve_stream(s, item_id, media_source_id, &prefs.version_regex)
        .map_err(|e| e.to_string())?;

    preloader().cancel();
    let play_url = start_prefetch(&target, &prefs);

    let wh_ctx = hist_handle.join().ok().flatten();
    let from_start = resume_secs < 0.0;
    if from_start {
        resume_secs = 0.0;
    }
    if let (Some(ctx), false) = (wh_ctx.as_ref(), from_start) {
        resume_secs = resume_for(resume_secs, ctx.candidate.position_ticks);
        let remote = (resume_secs * TICKS_PER_SEC as f64) as i64;
        if let Some(t) = lp_history::shared().resolve_resume_ticks(
            &ctx.scope,
            &ctx.candidate,
            ctx.series_tmdb_id.as_deref(),
            Some(remote),
            ctx.candidate.played,
            prefs.cross_server_resume,
        ) {
            resume_secs = t as f64 / TICKS_PER_SEC as f64;
        }
        if let Some(rt) = ctx.candidate.run_time_ticks.filter(|&v| v > 0) {
            let runtime = rt as f64 / TICKS_PER_SEC as f64;
            if prefs.watched_at(resume_secs, runtime) {
                lp_bus::logf(
                    "info",
                    &format!(
                        "这一集已经看到 {:.0}%(阈值 {}%),从头放",
                        resume_secs / runtime * 100.0,
                        prefs.watched_threshold_percent
                    ),
                );
                resume_secs = 0.0;
            }
        }
    }

    lp_bus::logf(
        "info",
        &format!(
            "PLAY item={item_id} resume={resume_secs:.1} psid={} method={}",
            target.play_session_id, target.play_method
        ),
    );

    set_shader_scope(&series_scope(&s.server, wh_ctx.as_ref()));
    if use_mpv {
        if !video_out_ready() && current().is_none() && !wait_render_ctx(Duration::from_secs(5)) {
            return Err("视频通道未就绪:UI 还没调 lp_gl_init 或 lp_set_surface(SPEC §7.2 约束 6)".into());
        }
        if ensure_mpv() != 0 {
            return Err(MPV_DOWN_MSG.into());
        }
        apply_playback_defaults(&prefs, target.is_dolby_vision, target.is_hdr);
    }

    {
        let mut g = cur_lock().lock().unwrap_or_else(|e| e.into_inner());
        g.history_ctx = wh_ctx;
        g.pending_subs = target.external_subs.clone();
        g.pending_sub_headers = target.headers.clone();
        g.pending_sub_ua.clear();
        g.target = Some(target.clone());
    }

    if use_mpv {
        let mut mpv_url = play_url.clone();
        let mut mpv_headers = target.headers.clone();
        let mut next_hls = None;
        if target.play_method != "DirectStream"
            && is_m3u8_url(&play_url)
            && play_url.trim().to_ascii_lowercase().starts_with("https://")
        {
            if let Some(h) = start_hls_proxy(&play_url, "", target.headers.clone()) {
                mpv_url = h.url.clone();
                mpv_headers.clear();
                next_hls = Some(h);
            }
        }
        if let Err(e) = load_with(&mpv_url, resume_secs, &mpv_headers, "") {
            if let Some(h) = next_hls {
                h.close();
            }
            return Err(e);
        }
        if next_hls.is_some() {
            swap_proxies(None, next_hls);
        }
    }

    // 异步上报 report_start，绝不阻塞起播
    let s_rep = s.clone();
    let t_rep = target.clone();
    let pos_rep = resume_secs;
    std::thread::spawn(move || {
        if let Err(e) = lp_emby::shared().report_start(&s_rep, &t_rep, pos_rep) {
            lp_bus::logf("warn", &format!("report_start 失败(不影响播放): {e}"));
        }
    });

    Ok(PlayResult {
        resume_secs,
        play_session_id: target.play_session_id,
        media_source_id: target.media_source_id,
        play_method: target.play_method,
        is_dolby_vision: target.is_dolby_vision,
        external_subs: target.external_subs,
        play_url,
        path: String::new(),
    })
}

pub fn capture_history(pos_secs: f64, force: bool) {
    let mut ctx = {
        let g = cur_lock().lock().unwrap_or_else(|e| e.into_inner());
        match g.history_ctx.clone() {
            Some(c) => c,
            None => return,
        }
    };
    if ctx.candidate.run_time_ticks.is_none() && ctx.source_ref.is_some() {
        let d = prop_f("duration");
        if d > 0.0 {
            let t = (d * TICKS_PER_SEC as f64) as i64;
            ctx.candidate.run_time_ticks = Some(t);
            let mut g = cur_lock().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref mut hc) = g.history_ctx {
                hc.candidate.run_time_ticks = Some(t);
            }
        }
    }
    let threshold = lp_config::current().prefs_of().watched_threshold_percent;
    lp_history::shared().capture(CaptureOpts {
        scope_key: ctx.scope,
        candidate: ctx.candidate,
        series_tmdb_id: ctx.series_tmdb_id,
        position_ticks: (pos_secs * TICKS_PER_SEC as f64) as i64,
        source: WriteSource::InternalPlayer,
        watched_threshold_percent: threshold,
        increment_play_count: false,
        force_played: None,
        force,
        source_ref: ctx.source_ref,
    });
}

fn watched_now(ctx: Option<&HistoryContext>, pos: f64) -> bool {
    let Some(c) = ctx else { return false };
    let Some(rt) = c.candidate.run_time_ticks.filter(|&v| v > 0) else {
        return false;
    };
    let runtime = rt as f64 / TICKS_PER_SEC as f64;
    lp_config::current().prefs_of().watched_at(pos, runtime)
}

pub fn stop_with_options(s: &Session, pos: f64, fast_exit: bool) {
    flush_pending_volume();
    run_cancel_hooks();
    cancel_pending_interp();
    MPV_PLAYING.store(false, Ordering::Release);
    let t = {
        let mut g = cur_lock().lock().unwrap_or_else(|e| e.into_inner());
        g.pending_subs.clear();
        g.pending_sub_headers.clear();
        g.pending_sub_ua.clear();
        g.target.take()
    };
    clear_danmaku();
    set_shader_scope("");
    if fast_exit {
        set_prop("mute", "yes");
        set_prop("pause", "yes");
    } else {
        let _ = command(&["stop"]);
        close_shared_proxy();
        crate::thumb::close_thumbs();
    }
    capture_history(pos, true);
    let watched = {
        let mut g = cur_lock().lock().unwrap_or_else(|e| e.into_inner());
        let w = watched_now(g.history_ctx.as_ref(), pos);
        g.history_ctx = None;
        w
    };
    let Some(target) = t else { return };
    if watched {
        if let Err(e) = lp_emby::shared().set_played(s, &target.item_id, true) {
            lp_bus::logf("warn", &format!("标记已观看失败(不影响播放): {e}"));
        } else {
            lp_bus::logf(
                "info",
                &format!("看到 {pos:.0}s 越过阈值,已标记为看完 item={}", target.item_id),
            );
        }
    }
    if let Err(e) = lp_emby::shared().report_stopped(s, &target, pos) {
        lp_bus::logf("warn", &format!("report_stopped 失败: {e}"));
    }
}

pub fn play_local(path: &str, resume_secs: f64) -> Result<Value, String> {
    set_shader_scope("");
    load_with(path, resume_secs, &HashMap::new(), "")?;
    let mut g = cur_lock().lock().unwrap_or_else(|e| e.into_inner());
    g.target = None;
    g.history_ctx = None;
    g.pending_subs.clear();
    g.pending_sub_headers.clear();
    g.pending_sub_ua.clear();
    Ok(json!({"resume_secs": resume_secs}))
}

pub fn clear_playback_context() {
    let mut g = cur_lock().lock().unwrap_or_else(|e| e.into_inner());
    g.target = None;
    g.history_ctx = None;
    g.pending_subs.clear();
    g.pending_sub_headers.clear();
    g.pending_sub_ua.clear();
}

pub fn play_source_with_proxy(
    url: &str,
    title: &str,
    resume_secs: f64,
    headers: HashMap<String, String>,
    ua: &str,
    subs: Vec<ExternalSub>,
    on_invalid: Option<ResignWithHeadersFn>,
) -> Result<Map<String, Value>, BusError> {
    if ensure_mpv() != 0 {
        return Err(BusError::new(E_INTERNAL, MPV_DOWN_MSG));
    }
    if !wait_render_ctx(Duration::from_secs(5)) {
        return Err(BusError::new(
            E_INTERNAL,
            "视频通道未就绪:UI 还没调 lp_gl_init。起播必须排在它之后(SPEC §7.2 约束 6)",
        ));
    }
    let prefs = lp_config::current().prefs_of();
    set_shader_scope("");
    apply_playback_defaults(&prefs, false, false);

    let sub_headers_orig = headers.clone();
    let sub_ua_orig = ua.to_string();
    let mut play_target = url.to_string();
    let mut play_headers = headers;
    let mut play_ua = ua.to_string();
    let mut stream_mode = "direct";
    let mut next_pf = None;
    let mut next_hls = None;

    if is_m3u8_url(url) {
        stream_mode = "hls";
        if let Some(h) = start_hls_proxy(url, ua, play_headers.clone()) {
            play_target = h.url.clone();
            play_headers.clear();
            play_ua.clear();
            next_hls = Some(h);
        }
    } else if is_hls_url(url) {
        stream_mode = "hls";
    } else if is_direct_http_media_url(url) {
        if let Some(h) = start_source_prefetch(url, &prefs, ua, play_headers.clone(), on_invalid) {
            play_target = h.url.clone();
            play_headers.clear();
            play_ua.clear();
            stream_mode = "proxy";
            next_pf = Some(h);
        }
    }

    let sub_count = subs.len();
    {
        let mut g = cur_lock().lock().unwrap_or_else(|e| e.into_inner());
        g.target = None;
        g.history_ctx = None;
        g.pending_subs = subs;
        g.pending_sub_headers = sub_headers_orig;
        g.pending_sub_ua = sub_ua_orig;
    }

    lp_bus::logf(
        "info",
        &format!(
            "SOURCE PLAY {title} mode={stream_mode} resume={resume_secs:.1} headers={} subs={sub_count}",
            play_headers.len()
        ),
    );

    if let Err(e) = load_with(&play_target, resume_secs, &play_headers, &play_ua) {
        if let Some(h) = next_pf {
            h.close();
        }
        if let Some(h) = next_hls {
            h.close();
        }
        return Err(BusError::new(E_INTERNAL, e));
    }
    swap_proxies(next_pf, next_hls);

    let mut out = Map::new();
    out.insert("resume_secs".into(), json!(resume_secs));
    out.insert("external_subs".into(), json!(sub_count));
    out.insert("stream_mode".into(), json!(stream_mode));
    Ok(out)
}

pub struct PlayerSourceExecutor;

impl SourcePlayExecutor for PlayerSourceExecutor {
    fn play_source_with_proxy(
        &self,
        url: &str,
        title: &str,
        resume_secs: f64,
        headers: HashMap<String, String>,
        ua: &str,
        subs: Vec<ExternalSub>,
        resign: Option<ResignWithHeadersFn>,
    ) -> Result<Map<String, Value>, BusError> {
        play_source_with_proxy(url, title, resume_secs, headers, ua, subs, resign)
    }
}
