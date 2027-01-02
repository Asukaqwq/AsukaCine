//! 播放器偏好、Anime4K 超分自愈闸、片头片尾三层来源与会话解析（对齐 prefscmds.go / shaderguard.go / skipcmds.go）。

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Map, Value, json};

use lp_bus::{Args, BusError, E_AUTH, E_INTERNAL, E_INVALID, E_NOTFOUND};
use lp_config::{
    Prefs, SkipRange,
    prefs::{SPEED_MAX, SPEED_MIN, WATCHED_MIN_PERCENT},
};
use lp_emby::{ChapterInfo, Item, Range as EmbyRange, Session, provider_of};

use crate::engine::{has_active_mpv, set_prop};
use crate::interp_cmds::{apply_saved_interp, cur_interp_mounted, current_interp_level};

// ---------------------------------------------------------------- 着色器自愈闸 + 坏文件记忆

#[derive(Default)]
struct ShaderGuardState {
    err: String,
    bad_files: HashMap<String, String>,
    good_files: HashMap<String, bool>,
    bad_levels: HashMap<String, String>,
    last_mpv_err: String,
}

static GUARD: OnceLock<Mutex<ShaderGuardState>> = OnceLock::new();
static CUR_SHADER: OnceLock<Mutex<String>> = OnceLock::new();
static SHADER_SCOPE: OnceLock<Mutex<String>> = OnceLock::new();

fn guard() -> &'static Mutex<ShaderGuardState> {
    GUARD.get_or_init(|| Mutex::new(ShaderGuardState::default()))
}

fn is_shader_compile_error(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    t.contains("shader compile log")
        || t.contains("fragment shader source")
        || t.contains("vertex shader source")
        || t.contains("no matching overloaded function")
        || t.contains("failed dispatching")
        || t.contains("shader link log")
}

fn is_diagnostic_line(s: &str) -> bool {
    let u = s.to_ascii_uppercase();
    u.contains("ERROR:") || u.contains("WARNING:")
}

pub(crate) fn note_mpv_log(text: &str) {
    if !is_shader_compile_error(text) {
        return;
    }
    let t = text.trim().to_string();
    let mut g = guard().lock().unwrap_or_else(|e| e.into_inner());
    if g.err.is_empty() || (!is_diagnostic_line(&g.err) && is_diagnostic_line(&t)) {
        g.err = t;
    }
}

pub(crate) fn note_last_error(text: &str) {
    let t = text.trim();
    if !t.is_empty() {
        guard()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_mpv_err = first_line(t);
    }
}

pub(crate) fn clear_mpv_error() {
    guard()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .last_mpv_err
        .clear();
}

pub fn last_mpv_error() -> String {
    guard()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .last_mpv_err
        .clone()
}

pub(crate) fn first_line(s: &str) -> String {
    let line = s.split('\n').next().unwrap_or(s).trim();
    if line.chars().count() > 200 {
        let trunc: String = line.chars().take(200).collect();
        format!("{trunc}…")
    } else {
        line.to_string()
    }
}

fn clear_shader_err() {
    guard().lock().unwrap_or_else(|e| e.into_inner()).err.clear();
}

fn take_shader_err() -> String {
    std::mem::take(&mut guard().lock().unwrap_or_else(|e| e.into_inner()).err)
}

fn wait_shader_compile_error() -> String {
    let deadline = Instant::now() + Duration::from_millis(600);
    while Instant::now() < deadline {
        let e = take_shader_err();
        if !e.is_empty() {
            return e;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    take_shader_err()
}

fn mark_shader_ok(level: &str, files: &[String]) {
    let mut g = guard().lock().unwrap_or_else(|e| e.into_inner());
    for f in files {
        g.good_files.insert(f.clone(), true);
    }
    g.bad_levels.remove(level);
}

fn mark_shader_bad(level: &str, files: &[String], reason: &str) {
    let mut g = guard().lock().unwrap_or_else(|e| e.into_inner());
    g.bad_levels.insert(level.to_string(), reason.to_string());
    let suspects: Vec<String> = files
        .iter()
        .filter(|f| !g.good_files.contains_key(*f) && !g.bad_files.contains_key(*f))
        .cloned()
        .collect();
    if suspects.len() == 1 {
        g.bad_files.insert(suspects[0].clone(), reason.to_string());
    }
}

fn known_bad_reason(level: &str, files: &[String]) -> String {
    let g = guard().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = g.bad_levels.get(level) {
        return r.clone();
    }
    for f in files {
        if let Some(r) = g.bad_files.get(f) {
            return r.clone();
        }
    }
    String::new()
}

fn path_list_sep() -> &'static str {
    #[cfg(windows)]
    {
        ";"
    }
    #[cfg(not(windows))]
    {
        ":"
    }
}

// ---------------------------------------------------------------- 按剧作用域记忆

pub(crate) fn set_shader_scope(key: &str) {
    *SHADER_SCOPE
        .get_or_init(|| Mutex::new(String::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = key.to_string();
}

pub(crate) fn current_scope() -> String {
    SHADER_SCOPE
        .get_or_init(|| Mutex::new(String::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

pub(crate) fn scoped_level(
    global: &str,
    by_series: &HashMap<String, String>,
    scope: &str,
) -> String {
    if !scope.is_empty() {
        if let Some(v) = by_series.get(scope) {
            return v.clone();
        }
    }
    global.to_string()
}

pub(crate) fn remember_scoped(
    global: &mut String,
    by_series: &mut HashMap<String, String>,
    scope: &str,
    level: &str,
) -> bool {
    if scope.is_empty() {
        if global == level {
            return false;
        }
        *global = level.to_string();
        return true;
    }
    if by_series.get(scope).map(String::as_str) == Some(level) {
        return false;
    }
    by_series.insert(scope.to_string(), level.to_string());
    true
}

pub(crate) fn shader_level_for(p: &Prefs, scope: &str) -> String {
    scoped_level(&p.shader_level, &p.shader_by_series, scope)
}

fn current_shader_tier() -> lp_shaders::Tier {
    lp_shaders::parse_tier(&lp_config::current().prefs_of().shader_tier)
}

fn shader_guard_key(level: &str, tier: lp_shaders::Tier) -> String {
    format!("{level}@{}", tier.as_str())
}

fn current_shader_level() -> String {
    let v = CUR_SHADER
        .get_or_init(|| Mutex::new(String::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let v = if v.is_empty() {
        shader_level_for(&lp_config::current().prefs_of(), &current_scope())
    } else {
        v
    };
    if v.is_empty() { "off".into() } else { v }
}

fn set_cur_shader(lv: &str) {
    *CUR_SHADER
        .get_or_init(|| Mutex::new(String::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = lv.to_string();
}

fn remember_shader(level: &str) {
    set_cur_shader(level);
    let scope = current_scope();
    if let Err(e) = lp_config::try_update_prefs(false, |_, p| {
        if !remember_scoped(&mut p.shader_level, &mut p.shader_by_series, &scope, level) {
            return Err(());
        }
        Ok(())
    }) {
        lp_bus::logf("warn", &format!("画面增强档位没记住: {e}"));
    }
}

pub(crate) fn apply_saved_shader(level: &str) {
    if level.is_empty() || level == "off" {
        return;
    }
    let tier = current_shader_tier();
    let guard_key = shader_guard_key(level, tier);
    let Ok(list) = lp_shaders::paths_unrestricted_tier(&lp_paths::shader_source_dir(), level, tier)
    else {
        return;
    };
    if list.is_empty() {
        return;
    }
    let r = known_bad_reason(&guard_key, &list);
    if !r.is_empty() {
        set_prop("glsl-shader-opts", "");
        set_prop("glsl-shaders", "");
        lp_bus::logf(
            "warn",
            &format!("记住的画面增强档位 {guard_key} 在这台机器上跑不起来,不挂:{r}"),
        );
        set_cur_shader("off");
        return;
    }
    clear_shader_err();
    set_prop("glsl-shader-opts", lp_shaders::opts(level));
    set_prop("glsl-shaders", &list.join(path_list_sep()));
    set_cur_shader(level);
    std::thread::spawn(move || {
        let e = wait_shader_compile_error();
        if !e.is_empty() {
            set_prop("glsl-shader-opts", "");
            set_prop("glsl-shaders", "");
            mark_shader_bad(&guard_key, &list, &e);
            set_cur_shader("off");
            lp_bus::logf(
                "error",
                &format!("记住的画面增强档位 {guard_key} 跑不起来,已退回关闭:{e}"),
            );
            return;
        }
        mark_shader_ok(&guard_key, &list);
    });
}

#[derive(Serialize)]
struct PlaybackPrefsReply {
    hwdec: String,
    video_renderer: String,
    shader_tier: String,
    default_speed: f64,
    interp_eco_mode: String,
    interp_skip_4k: bool,
    interp_pause_shader: bool,
    skip_intro: bool,
    skip_outro: bool,
    skip_auto: bool,
    skip_use_online: bool,
    preview_thumbs: bool,
    dolby_auto_sw: bool,
    fast_seek: bool,
    external_player: String,
    external_player_default: bool,
    watched_threshold_percent: i64,
    shortcuts: HashMap<String, String>,
}

#[derive(Serialize)]
struct ShaderLevelReply {
    id: &'static str,
    name: &'static str,
    group: &'static str,
    selected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    will_run: Option<bool>,
}

#[derive(Serialize)]
struct ShaderAppliedReply {
    level: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    tier: String,
    count: usize,
    #[serde(skip_serializing_if = "is_false")]
    reverted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    will_run: Option<bool>,
    #[serde(skip_serializing_if = "String::is_empty")]
    note: String,
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn reverted_result(level: &str, reason: &str, tier: &str) -> ShaderAppliedReply {
    ShaderAppliedReply {
        level: level.to_string(),
        tier: tier.to_string(),
        count: 0,
        reverted: true,
        will_run: Some(false),
        note: format!(
            "这档在你这台机器的渲染后端上跑不起来,已自动退回「关闭」(画面不会被弄坏)。mpv 的原话:{}",
            first_line(reason)
        ),
    }
}

// ---------------------------------------------------------------- 片头片尾三层来源

fn skip_owner_of(s: &Session, item_id: &str, runtime: f64) -> (String, String, Option<Item>, f64) {
    let Ok(it) = lp_emby::shared().item_for_history(s, item_id) else {
        return (String::new(), String::new(), None, runtime);
    };
    let eff_rt = if runtime <= 0.0 && it.runtime_secs > 0.0 {
        it.runtime_secs
    } else {
        runtime
    };
    let owner = it
        .series_id
        .as_deref()
        .filter(|v| !v.is_empty())
        .unwrap_or(&it.id)
        .to_string();
    let key = format!("{}|{owner}", s.server);
    (key, owner, Some(it), eff_rt)
}

fn skip_meta_of(s: &Session, it: &Item, owner: &str, runtime: f64) -> lp_segments::Meta {
    let client = lp_emby::shared();
    let mut m = lp_segments::Meta {
        runtime_secs: runtime,
        ..Default::default()
    };
    let mut ids = it.provider_ids.clone();
    if let Some(sid) = it.series_id.as_deref().filter(|v| !v.is_empty()) {
        let sids = client.series_providers(s, sid);
        if !sids.is_empty() {
            ids = sids;
        }
    } else {
        m.is_movie = it.type_ != "Episode";
    }
    if let Some(sn) = it.season_no {
        m.season = sn as i32;
    }
    if let Some(ep) = it.episode_no {
        m.episode = ep as i32;
    }
    m.imdb = provider_of(&ids, "Imdb");
    m.tmdb = provider_of(&ids, "Tmdb");
    m.tvdb = provider_of(&ids, "Tvdb");
    m.mal = provider_of(&ids, "MyAnimeList");
    if m.mal.is_empty() {
        m.mal = provider_of(&ids, "Mal");
    }
    if !m.is_movie {
        m.prefer_anime = !m.mal.is_empty()
            || lp_emby::client::is_anime_genres(&it.genres)
            || client.series_is_anime(s, owner);
    }
    if !m.is_movie && m.episode > 0 {
        m.abs_episode = m.episode;
        if !m.tmdb.is_empty() && lp_config::current().api_enabled_for(&s.server) {
            let (ns, ne) = lp_emby::resolve_tmdb_season_episode(&m.tmdb, m.season, m.episode);
            m.season = ns;
            m.episode = ne;
        }
    }
    m
}

fn fill_skip(
    s: &Session,
    item_id: &str,
    mut runtime: f64,
    info: &mut ChapterInfo,
    pf: &Prefs,
) -> (String, bool) {
    if !pf.skip_intro {
        info.intro = None;
    }
    if !pf.skip_outro {
        info.outro = None;
    }
    if !pf.skip_intro && !pf.skip_outro && pf.skip_overrides.is_empty() {
        return (String::new(), false);
    }
    let mut from = if info.intro.is_some() || info.outro.is_some() {
        "服务端章节".to_string()
    } else {
        String::new()
    };
    let mut has_manual = false;

    let (key, owner, it_opt, eff_rt) = skip_owner_of(s, item_id, runtime);
    if runtime <= 0.0 && eff_rt > 0.0 {
        runtime = eff_rt;
    }
    if !key.is_empty() {
        if let Some(ov) = pf.skip_overrides.get(&key) {
            has_manual = true;
            if ov.intro_end > ov.intro_start {
                info.intro = Some(EmbyRange {
                    start: ov.intro_start,
                    end: ov.intro_end,
                });
                from = "手动设定".into();
            }
            if ov.outro_len > 0.0 && runtime > ov.outro_len {
                let end = if ov.outro_tail > 0.0 && ov.outro_tail < ov.outro_len {
                    runtime - ov.outro_tail
                } else {
                    runtime
                };
                info.outro = Some(EmbyRange {
                    start: runtime - ov.outro_len,
                    end,
                });
                from = "手动设定".into();
            } else if ov.outro_end > ov.outro_start {
                info.outro = Some(EmbyRange {
                    start: ov.outro_start,
                    end: ov.outro_end,
                });
                from = "手动设定".into();
            }
        }
    }

    let need = (pf.skip_intro && info.intro.is_none()) || (pf.skip_outro && info.outro.is_none());
    if !pf.skip_use_online || !need {
        return (from, has_manual);
    }
    let Some(it) = it_opt else {
        return (from, has_manual);
    };
    let meta = skip_meta_of(s, &it, &owner, runtime);
    let Some(r) = lp_segments::lookup(&meta) else {
        return (from, has_manual);
    };
    let mut got = false;
    if pf.skip_intro && info.intro.is_none() {
        if let Some(i) = r.intro {
            info.intro = Some(EmbyRange {
                start: i.start,
                end: i.end,
            });
            got = true;
        }
    }
    if pf.skip_outro && info.outro.is_none() {
        if let Some(o) = r.outro {
            info.outro = Some(EmbyRange {
                start: o.start,
                end: o.end,
            });
            got = true;
        }
    }
    if !got {
        return (from, has_manual);
    }
    let out_from = if from.is_empty() {
        r.from
    } else {
        format!("{from} + {}", r.from)
    };
    (out_from, has_manual)
}

// ---------------------------------------------------------------- 公用配置 & 会话提取

pub fn session_from(a: &Args) -> Result<Session, BusError> {
    let get = |k: &str| {
        a.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let c = lp_config::current();
    let sid = get("server_id");
    if !sid.is_empty() {
        let Some((srv, tok, uid, dev)) = c.session_of(&sid) else {
            return Err(BusError::new(E_NOTFOUND, format!("没有这个服务器:{sid}")));
        };
        let kind = c
            .resolve(&sid)
            .map(|a| a.source_kind())
            .unwrap_or_else(|| "emby".into());
        return Ok(Session {
            server: srv,
            token: tok,
            user_id: uid,
            device_id: dev,
            source_kind: kind,
        });
    }
    let srv = get("server");
    let uid = get("user_id");
    if !srv.is_empty() && !uid.is_empty() {
        let mut kind = get("source_kind");
        if kind.is_empty() {
            kind = c
                .resolve(&srv)
                .map(|a| a.source_kind())
                .unwrap_or_else(|| "emby".into());
        }
        return Ok(Session {
            server: srv,
            token: get("token"),
            user_id: uid,
            device_id: get("device_id"),
            source_kind: kind,
        });
    }
    let Some(acc) = c.active_account() else {
        return Err(BusError::new(E_AUTH, "没有活跃的媒体服务器账号"));
    };
    if acc.is_file_browse() {
        return Err(BusError::new(E_AUTH, "没有活跃的媒体服务器账号"));
    }
    Ok(Session {
        server: acc.active_line_url(),
        token: acc.token.clone(),
        user_id: acc.user_id.clone(),
        device_id: c.device_id.clone(),
        source_kind: acc.source_kind(),
    })
}

fn settings_of(a: &Args) -> &Map<String, Value> {
    a.get("settings").and_then(Value::as_object).unwrap_or(a)
}

pub fn register_prefs_commands() {
    lp_bus::register("player.shaderLevels", |_ctx, _seq, _a| {
        let cur = current_shader_level();
        let out: Vec<ShaderLevelReply> = lp_shaders::levels()
            .into_iter()
            .map(|l| ShaderLevelReply {
                id: l.id,
                name: l.name,
                group: l.group,
                selected: l.id == cur,
                will_run: if l.id == "off" { None } else { Some(true) },
            })
            .collect();
        Ok(serde_json::to_value(out).unwrap_or(json!([])))
    });

    lp_bus::register("player.setShaderLevel", |_ctx, _seq, a| {
        let level = a
            .get("level")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if let Some(raw_tier) = a.get("tier").and_then(Value::as_str) {
            let t = raw_tier.trim().to_ascii_lowercase();
            if !t.is_empty() {
                if t != "high" && t != "medium" {
                    return Err(BusError::new(
                        E_INVALID,
                        format!("未知的超分模型档位: {raw_tier}(仅支持 high / medium)"),
                    ));
                }
                let norm = lp_shaders::parse_tier(&t).as_str().to_string();
                let _ = lp_config::try_update_prefs(false, |_, pf| {
                    if pf.shader_tier == norm {
                        return Err(());
                    }
                    pf.shader_tier = norm;
                    Ok(())
                })
                .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))?;
            }
        }
        let tier = current_shader_tier();
        let guard_key = shader_guard_key(&level, tier);
        let list = lp_shaders::paths_unrestricted_tier(&lp_paths::shader_source_dir(), &level, tier)
            .map_err(|e| BusError::new(E_INTERNAL, e))?;
        let r = known_bad_reason(&guard_key, &list);
        if !r.is_empty() {
            remember_shader("off");
            return Ok(serde_json::to_value(reverted_result(&level, &r, tier.as_str()))
                .unwrap_or(Value::Null));
        }

        clear_shader_err();
        set_prop("glsl-shader-opts", lp_shaders::opts(&level));
        set_prop("glsl-shaders", &list.join(path_list_sep()));

        let mut out = ShaderAppliedReply {
            level: level.clone(),
            tier: tier.as_str().into(),
            count: list.len(),
            reverted: false,
            will_run: None,
            note: String::new(),
        };
        if list.is_empty() {
            remember_shader("off");
            return Ok(serde_json::to_value(out).unwrap_or(Value::Null));
        }

        let e = wait_shader_compile_error();
        if !e.is_empty() {
            set_prop("glsl-shader-opts", "");
            set_prop("glsl-shaders", "");
            mark_shader_bad(&guard_key, &list, &e);
            remember_shader("off");
            lp_bus::logf(
                "error",
                &format!("着色器档位 {guard_key} 跑不起来,已退回关闭:{e}"),
            );
            return Ok(serde_json::to_value(reverted_result(&level, &e, tier.as_str()))
                .unwrap_or(Value::Null));
        }
        mark_shader_ok(&guard_key, &list);
        remember_shader(&level);
        out.will_run = Some(true);
        Ok(serde_json::to_value(out).unwrap_or(Value::Null))
    });

    lp_bus::register("player.validateTrackRegex", |_ctx, _seq, a| {
        let pat = a.get("pattern").and_then(Value::as_str).unwrap_or_default();
        lp_emby::media::validate_track_regex(pat)
            .map_err(|e| BusError::new(E_INVALID, format!("正则不合法: {e}")))?;
        Ok(json!({"ok": true}))
    });

    lp_bus::register("player.setTrackRegexes", |_ctx, _seq, a| {
        let ver = a
            .get("version_regex")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let sub = a
            .get("sub_regex")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let aud = a
            .get("audio_regex")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        for p in [&ver, &sub, &aud] {
            lp_emby::media::validate_track_regex(p)
                .map_err(|e| BusError::new(E_INVALID, format!("正则不合法({p}): {e}")))?;
        }
        let pf = lp_config::update_prefs(false, |pf| {
            pf.version_regex = ver;
            pf.sub_regex = sub;
            pf.audio_regex = aud;
            pf.clone()
        })
        .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))?;
        Ok(serde_json::to_value(pf).unwrap_or(Value::Null))
    });

    lp_bus::register("player.getPlaybackPrefs", |_ctx, _seq, _a| {
        let p = lp_config::current().prefs_of();
        let vr = if p.video_renderer == "gpu" || p.video_renderer == "gpu-next" {
            p.video_renderer
        } else {
            "gpu-next".into()
        };
        let reply = PlaybackPrefsReply {
            hwdec: p.hwdec,
            video_renderer: vr,
            shader_tier: current_shader_tier().as_str().into(),
            default_speed: p.default_speed,
            interp_eco_mode: lp_interp::normalize_eco_mode(&p.interp_eco_mode).into(),
            interp_skip_4k: p.interp_skip_4k,
            interp_pause_shader: p.interp_pause_shader,
            skip_intro: p.skip_intro,
            skip_outro: p.skip_outro,
            skip_auto: p.skip_auto,
            skip_use_online: p.skip_use_online,
            preview_thumbs: p.preview_thumbs,
            dolby_auto_sw: p.dolby_auto_sw,
            fast_seek: p.fast_seek,
            external_player: p.external_player,
            external_player_default: p.external_player_default,
            watched_threshold_percent: p.watched_threshold_percent,
            shortcuts: p.shortcuts,
        };
        Ok(serde_json::to_value(reply).unwrap_or(Value::Null))
    });

    lp_bus::register("player.setPlaybackPrefs", |_ctx, _seq, a| {
        let s = settings_of(&a);
        let mut shader_tier_changed = false;
        let mut interp_eco_changed = false;
        let mut clear_segments = false;
        let p = lp_config::try_update_prefs(false, |_, p| {
            if let Some(v) = s.get("hwdec").and_then(Value::as_str) {
                if !matches!(
                    v,
                    "auto-safe" | "mediacodec,mediacodec-copy" | "mediacodec-copy" | "no"
                ) {
                    return Err(BusError::new(E_INVALID, format!("未知的解码方式: {v}")));
                }
                p.hwdec = v.to_string();
            }
            if let Some(v) = s.get("shader_tier").and_then(Value::as_str) {
                let t = v.trim().to_ascii_lowercase();
                if t != "high" && t != "medium" {
                    return Err(BusError::new(
                        E_INVALID,
                        format!("未知的超分模型档位: {v}(仅支持 high / medium)"),
                    ));
                }
                let norm = lp_shaders::parse_tier(&t).as_str().to_string();
                if lp_shaders::parse_tier(&p.shader_tier).as_str() != norm {
                    shader_tier_changed = true;
                }
                p.shader_tier = norm;
            }
            if let Some(v) = s.get("video_renderer").and_then(Value::as_str) {
                if v != "gpu" && v != "gpu-next" {
                    return Err(BusError::new(
                        E_INVALID,
                        format!("未知的渲染后端: {v}(仅支持 gpu / gpu-next)"),
                    ));
                }
                p.video_renderer = v.to_string();
            }
            if let Some(v) = s
                .get("default_speed")
                .and_then(|x| x.as_f64().or_else(|| x.as_i64().map(|n| n as f64)))
            {
                if !(SPEED_MIN..=SPEED_MAX).contains(&v) {
                    return Err(BusError::new(
                        E_INVALID,
                        format!("默认倍速只支持 {SPEED_MIN:.2}~{SPEED_MAX:.2}×,实得 {v}"),
                    ));
                }
                p.default_speed = v;
            }
            if let Some(v) = s.get("external_player").and_then(Value::as_str) {
                let ext = v.trim().to_string();
                if !ext.is_empty() && !Path::new(&ext).is_file() {
                    return Err(BusError::new(E_INVALID, format!("找不到外部播放器: {ext}")));
                }
                p.external_player = ext.clone();
                if ext.is_empty() {
                    p.external_player_default = false;
                }
            }
            if let Some(v) = s.get("external_player_default").and_then(Value::as_bool) {
                p.external_player_default = v && !p.external_player.trim().is_empty();
            }
            if let Some(v) = s.get("skip_intro").and_then(Value::as_bool) {
                p.skip_intro = v;
            }
            if let Some(v) = s.get("skip_outro").and_then(Value::as_bool) {
                p.skip_outro = v;
            }
            if let Some(v) = s.get("skip_auto").and_then(Value::as_bool) {
                p.skip_auto = v;
            }
            if let Some(v) = s.get("skip_use_online").and_then(Value::as_bool) {
                p.skip_use_online = v;
                clear_segments = true;
            }
            if let Some(m) = s.get("shortcuts").and_then(Value::as_object) {
                let mut next = HashMap::new();
                for (k, val) in m {
                    if let Some(sv) = val.as_str().filter(|x| !x.is_empty()) {
                        next.insert(k.clone(), sv.to_string());
                    }
                }
                p.shortcuts = next;
            }
            if let Some(v) = s.get("preview_thumbs").and_then(Value::as_bool) {
                p.preview_thumbs = v;
            }
            if let Some(v) = s.get("dolby_auto_sw").and_then(Value::as_bool) {
                p.dolby_auto_sw = v;
            }
            if let Some(v) = s.get("fast_seek").and_then(Value::as_bool) {
                p.fast_seek = v;
            }
            if let Some(v) = s.get("interp_eco_mode").and_then(Value::as_str) {
                let m = v.trim().to_ascii_lowercase();
                if !matches!(m.as_str(), "ultra" | "balanced" | "quality") {
                    return Err(BusError::new(
                        E_INVALID,
                        format!("未知的补帧功耗档位: {v}(仅支持 ultra / balanced / quality)"),
                    ));
                }
                if lp_interp::normalize_eco_mode(&p.interp_eco_mode) != m {
                    interp_eco_changed = true;
                }
                p.interp_eco_mode = m;
            }
            if let Some(v) = s.get("interp_skip_4k").and_then(Value::as_bool) {
                if p.interp_skip_4k != v {
                    interp_eco_changed = true;
                }
                p.interp_skip_4k = v;
            }
            if let Some(v) = s.get("interp_pause_shader").and_then(Value::as_bool) {
                if p.interp_pause_shader != v {
                    interp_eco_changed = true;
                }
                p.interp_pause_shader = v;
            }
            if let Some(v) = s
                .get("watched_threshold_percent")
                .and_then(|x| x.as_i64().or_else(|| x.as_f64().map(|f| f as i64)))
            {
                if !(WATCHED_MIN_PERCENT..=100).contains(&v) {
                    return Err(BusError::new(
                        E_INVALID,
                        format!("观看阈值只支持 {WATCHED_MIN_PERCENT}~100%,实得 {v}"),
                    ));
                }
                p.watched_threshold_percent = v;
            }
            Ok(p.clone())
        })
        .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))??;
        if clear_segments {
            lp_segments::clear();
        }
        if shader_tier_changed && has_active_mpv() {
            let cur = current_shader_level();
            if !cur.is_empty() && cur != "off" {
                apply_saved_shader(&cur);
            }
        }
        if interp_eco_changed && lp_interp::IS_ANDROID && has_active_mpv() && cur_interp_mounted() {
            apply_saved_interp(&current_interp_level());
        }
        Ok(serde_json::to_value(p).unwrap_or(Value::Null))
    });

    lp_bus::register("player.chapterInfo", |_ctx, _seq, a| {
        let id = a
            .get("item_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if id.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 item_id"));
        }
        let sess = session_from(&a)?;
        let runtime = a
            .get("runtime_secs")
            .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|n| n as f64)))
            .unwrap_or(0.0);
        let w = a
            .get("thumb_width")
            .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
            .filter(|&n| n > 0)
            .unwrap_or(320);

        let mut info = lp_emby::shared().chapter_info_of(&sess, &id, runtime, w as i32);
        let pf = lp_config::current().prefs_of();
        let (mut from, has_manual) = fill_skip(&sess, &id, runtime, &mut info, &pf);
        if info.intro.is_none() && info.outro.is_none() {
            from.clear();
        }
        Ok(json!({
            "chapters": info.chapters,
            "intro": info.intro,
            "outro": info.outro,
            "skip_source": from,
            "has_manual_skip": has_manual,
            "skip_auto": pf.skip_auto,
            "thumbs": pf.preview_thumbs,
        }))
    });

    lp_bus::register("player.setSkipRange", |_ctx, _seq, a| {
        let id = a
            .get("item_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if id.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 item_id"));
        }
        let sess = session_from(&a)?;
        let num = |k: &str| {
            a.get(k)
                .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|n| n as f64)))
                .unwrap_or(0.0)
        };
        let r = SkipRange {
            intro_start: num("intro_start"),
            intro_end: num("intro_end"),
            outro_start: num("outro_start"),
            outro_end: num("outro_end"),
            outro_len: num("outro_len"),
            outro_tail: num("outro_tail"),
        };
        if r.intro_end < r.intro_start
            || r.outro_end < r.outro_start
            || r.outro_len < 0.0
            || r.outro_tail < 0.0
            || (r.outro_len > 0.0 && r.outro_tail >= r.outro_len)
        {
            return Err(BusError::new(E_INVALID, "结束时间不能早于开始时间"));
        }
        let (key, _, _, _) = skip_owner_of(&sess, &id, 0.0);
        if key.is_empty() {
            return Err(BusError::new(
                E_INTERNAL,
                "取不到这一集所属的剧,先确认服务器连得上",
            ));
        }
        lp_config::update_prefs(true, |pf| {
            if r == SkipRange::default() {
                pf.skip_overrides.remove(&key);
            } else {
                pf.skip_overrides.insert(key.clone(), r.clone());
            }
        })
        .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))?;
        Ok(json!({"key": key, "range": r}))
    });

    lp_bus::register("player.getSkipRange", |_ctx, _seq, a| {
        let id = a
            .get("item_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if id.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 item_id"));
        }
        let sess = session_from(&a)?;
        let (key, _, _, _) = skip_owner_of(&sess, &id, 0.0);
        let pf = lp_config::reload_if_disk_exists().prefs_of();
        if let Some(ov) = pf.skip_overrides.get(&key) {
            Ok(json!({"key": key, "range": ov}))
        } else {
            Ok(json!({"key": key, "range": Value::Null}))
        }
    });
}
