use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use linplayer_core::LinPlayerCommands;
use serde_json::{Value, json};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::{
    BlockedItemRow, CfSpeedResultRow, DanmakuSourceRow, InterpLevelData,
    NetworkLineRow, PrefetchServerRow, ShaderLevelData, ShortcutRowData, Theme, WatchHistoryRow,
    win_chrome,
};

use super::{AppCtx, servers, str_field};

static DETAIL_BLUR_SEQ: AtomicU64 = AtomicU64::new(0);
static WATCHED_THRESHOLD_SEQ: AtomicU64 = AtomicU64::new(0);
static SUB_STYLE_SEQ: AtomicU64 = AtomicU64::new(0);
static DM_STYLE_SEQ: AtomicU64 = AtomicU64::new(0);
static DM_STYLE_PENDING: OnceLock<Mutex<serde_json::Map<String, Value>>> = OnceLock::new();
static TRAKT_AUTH_RUNNING: AtomicBool = AtomicBool::new(false);
static UPDATE_DOWNLOAD_RUNNING: AtomicBool = AtomicBool::new(false);

struct AtomicFlagGuard(&'static AtomicBool);
impl Drop for AtomicFlagGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn schedule_danmaku_style_commit(ctx: &AppCtx, key: String, val: Value) {
    if let Ok(mut map) = DM_STYLE_PENDING
        .get_or_init(|| Mutex::new(serde_json::Map::new()))
        .lock()
    {
        map.insert(key, val);
    }
    let ticket = DM_STYLE_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    let ctx = ctx.clone();
    let _ = slint::invoke_from_event_loop(move || {
        slint::Timer::single_shot(Duration::from_millis(80), move || {
            if DM_STYLE_SEQ.load(Ordering::SeqCst) != ticket {
                return;
            }
            let payload = DM_STYLE_PENDING
                .get()
                .and_then(|m| m.lock().ok())
                .map(|mut g| std::mem::take(&mut *g))
                .unwrap_or_default();
            if payload.is_empty() {
                return;
            }
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                if let Err(e) = ctx.core.player_set_danmaku_style(Value::Object(payload)) {
                    ctx.toast(e.advice(), true);
                }
            });
        });
    });
}

#[derive(Clone)]
struct ShaderLevelDto {
    id: String,
    name: String,
    subtitle: String,
    group: String,
    selected: bool,
}

impl ShaderLevelDto {
    fn into_slint(self) -> ShaderLevelData {
        ShaderLevelData {
            id: SharedString::from(self.id),
            name: SharedString::from(self.name),
            subtitle: SharedString::from(self.subtitle),
            group: SharedString::from(self.group),
            selected: self.selected,
        }
    }
}

fn shader_subtitle_for(id: &str) -> &'static str {
    match id {
        "off" => "原画直出 · 最低 GPU 负载",
        "ak_a" => "标准线条恢复 + 2× 超分 · 全分辨率适用",
        "ak_b" => "柔和去噪 + 2× 超分 · 全分辨率适用",
        "ak_c" => "强力降噪与轮廓锐化 · 全分辨率适用",
        "ak_aa" => "双重 Restore · 精细纹理超采样",
        "ak_bb" => "双重柔和修复 · 推荐独显全分辨率",
        "ak_ca" => "深度去噪 + 二次细节重建 · 全分辨率",
        _ => "Anime4K 实时着色器链",
    }
}

/// 左侧设置导航关键词实时匹配(支持中文功能名与英文参数关键词)
pub fn tab_matches(tab_id: i32, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let hay = match tab_id {
        0 => "外观 首页 主题 深色 浅色 纯黑 纯白 vidhub 蓝灰 详情页 背景 模糊 日历 提醒 通知 theme dark light blur calendar",
        1 => "播放 解码 硬解 软解 渲染 后端 d3d11va gpu gpu-next libplacebo 倍速 速度 跳过 片头 片尾 在线 杜比 缩略图 阈值 已看 字幕 音轨 语言 正则 缩放 位置 黑边 描边 粗体 窗口 截图 外部 mpv.conf hwdec renderer vo speed skip dolby subtitle audio regex screenshot",
        8 => "ai 字幕 翻译 听译 语音 识别 asr whisper sensevoice kotoba cpu gpu vulkan cuda deepseek openai ollama 硅基流动 样式 排布 术语 导出 模型 引擎 translate",
        2 => "画质 增强 超分 着色器 anime4k 清晰 补帧 帧率 显卡 gpu 插帧 shader upscale interp",
        3 => "弹幕 透明 不透明度 区域 字号 速度 行数 置顶 置底 合并 加粗 热力图 弹幕源 弹弹play 开放弹幕网络 凭据 密钥 屏蔽词 缓存 danmaku dandanplay appid appsecret",
        4 => "网络 加速 代理 http socks5 多线程 预取 缓存 线程 预加载 预热 片头 cf cloudflare 优选 ip 测速 proxy prefetch preload",
        5 => "同步 账号 跨服 续播 回传 trakt bangumi 番组 观看 记录 历史 恢复 屏蔽 解除 sync history blocked",
        6 => "快捷键 键位 改键 鼠标 手势 冲突 shortcut hotkey mouse",
        7 => "存储 数据 目录 缓存 清理 快捷方式 备份 导出 导入 口令 搬迁 更新 检查 镜像 诊断 版本 关于 演员 头像 兜底 评分 密钥 排行榜 白名单 服务器 范围 电报 storage cache backup update diagnostics about actor avatar nfo tmdb mdblist api key scope whitelist",
        _ => "",
    };
    q.split_whitespace().all(|tok| hay.contains(tok))
}

/// 读取持久化主题预设（支持 hills-dark / hills-light / dark / light / vidhub-dark / vidhub-light，默认 hills-dark）
pub fn load_persisted_theme_preset(data_dir: &Path) -> String {
    let path = data_dir.join("ui_theme.txt");
    match std::fs::read_to_string(path).ok().as_deref().map(str::trim) {
        Some("hills-light") => "hills-light".into(),
        Some("hills-dark") => "hills-dark".into(),
        Some("light") => "light".into(),
        Some("dark") => "dark".into(),
        Some("vidhub-dark") => "vidhub-dark".into(),
        Some("vidhub-light") => "vidhub-light".into(),
        _ => "hills-dark".into(),
    }
}

/// 读取持久化主题明暗（兼容保留）
#[allow(dead_code)]
pub fn load_persisted_dark_theme(data_dir: &Path) -> bool {
    let preset = load_persisted_theme_preset(data_dir);
    preset == "hills-dark" || preset == "dark" || preset == "vidhub-dark"
}

#[derive(Clone)]
struct InterpLevelDto {
    id: String,
    name: String,
    group: String,
    note: String,
    selected: bool,
    requires_runtime: bool,
}

impl InterpLevelDto {
    fn into_slint(self) -> InterpLevelData {
        InterpLevelData {
            id: SharedString::from(self.id),
            name: SharedString::from(self.name),
            group: SharedString::from(self.group),
            note: SharedString::from(self.note),
            selected: self.selected,
            requires_runtime: self.requires_runtime,
        }
    }
}

/// 即时无闪烁切换主题预设，同步 Win11 DWM Mica / 边框并落盘记忆。
pub fn set_theme_preset(ctx: &AppCtx, preset: &str) {
    let normalized = match preset {
        "hills-light" => "hills-light",
        "hills-dark" => "hills-dark",
        "light" => "light",
        "dark" => "dark",
        "vidhub-dark" => "vidhub-dark",
        "vidhub-light" => "vidhub-light",
        _ => "hills-dark",
    };
    let dark = normalized == "hills-dark" || normalized == "dark" || normalized == "vidhub-dark";
    let want_mica = normalized == "hills-dark" || normalized == "hills-light";
    let _ = std::fs::create_dir_all(&ctx.data_dir);
    let _ = std::fs::write(ctx.data_dir.join("ui_theme.txt"), normalized);
    let preset_owned = normalized.to_string();
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            let mica_on = win_chrome::set_window_mica(ui.window(), want_mica, dark);
            ui.global::<Theme>().set_mica_active(mica_on);
            ui.global::<Theme>().set_preset(preset_owned.clone().into());
            ui.global::<Theme>().set_dark(dark);
            ui.set_theme_preset(preset_owned.into());
            ui.set_dark_theme(dark);
        }
    });
}

/// 顶栏日月键 / 快捷键 T 明暗切换：保留当前色系（Hills 云母 / 经典黑白 / VidHub 蓝灰）。
pub fn set_dark_theme(ctx: &AppCtx, dark: bool) {
    let cur = load_persisted_theme_preset(&ctx.data_dir);
    let next = if cur.starts_with("hills") {
        if dark { "hills-dark" } else { "hills-light" }
    } else if cur.starts_with("vidhub") {
        if dark { "vidhub-dark" } else { "vidhub-light" }
    } else if dark {
        "dark"
    } else {
        "light"
    };
    set_theme_preset(ctx, next);
}

/// 并发拉取设置页全部核心层真值(改完即生效，失败回滚)。
pub fn load(ctx: &AppCtx, app_version: &str) {
    let ctx = ctx.clone();
    let ver = app_version.to_string();
    refresh_shaders(&ctx);
    refresh_interp(&ctx);
    refresh_ai_translate(&ctx);
    refresh_asr(&ctx);
    refresh_network_settings(&ctx);
    refresh_sync_and_history(&ctx);
    refresh_blocked_and_storage(&ctx);
    refresh_api_server_scope(&ctx);
    refresh_update_and_about(&ctx, &ver);

    std::thread::spawn(move || {
        let prefs = ctx.core.prefs_get_prefs(json!({})).unwrap_or(Value::Null);
        let danmaku_on = prefs
            .get("danmaku_enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let detail_blur = prefs
            .get("detail_blur")
            .and_then(Value::as_i64)
            .unwrap_or(40) as i32;
        let calendar_notify = prefs
            .get("calendar_notify")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let sub_enabled = prefs
            .get("sub_enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let audio_lang = str_field(&prefs, "audio_lang");
        let sub_lang = str_field(&prefs, "sub_lang");
        let version_rx = str_field(&prefs, "version_regex");
        let audio_rx = str_field(&prefs, "audio_regex");
        let sub_rx = str_field(&prefs, "sub_regex");
        let actor_avatar_source = str_field(&prefs, "actor_avatar_source");
        let tmdb_api_key = str_field(&prefs, "tmdb_api_key");
        let mdblist_api_key = str_field(&prefs, "mdblist_api_key");
        let dandanplay_app_id = str_field(&prefs, "dandanplay_app_id");
        let dandanplay_app_secret = str_field(&prefs, "dandanplay_app_secret");

        // 播放器偏好 + 快捷键表
        let pb = ctx
            .core
            .player_get_playback_prefs(json!({}))
            .unwrap_or(Value::Null);
        let hwdec = {
            let h = str_field(&pb, "hwdec");
            if h.is_empty() { "auto-safe".to_string() } else { h }
        };
        let video_renderer = {
            let v = str_field(&pb, "video_renderer");
            if v == "gpu" { "gpu".to_string() } else { "gpu-next".to_string() }
        };
        let shader_tier = if str_field(&pb, "shader_tier") == "medium" {
            "medium".to_string()
        } else {
            "high".to_string()
        };
        let def_speed = pb
            .get("default_speed")
            .and_then(Value::as_f64)
            .filter(|s| *s > 0.0)
            .map(|s| format!("{s:.2}").trim_end_matches('0').trim_end_matches('.').to_string())
            .map(|s| if s == "1" || s == "2" { format!("{s}.0") } else { s })
            .unwrap_or_else(|| "1.0".to_string());
        let watched_threshold = pb
            .get("watched_threshold_percent")
            .and_then(Value::as_i64)
            .unwrap_or(90)
            .clamp(50, 100) as i32;
        let skip_intro = pb.get("skip_intro").and_then(Value::as_bool).unwrap_or(false);
        let skip_outro = pb.get("skip_outro").and_then(Value::as_bool).unwrap_or(false);
        let skip_auto = pb.get("skip_auto").and_then(Value::as_bool).unwrap_or(false);
        let skip_use_online = pb.get("skip_use_online").and_then(Value::as_bool).unwrap_or(true);
        let preview_thumbs = pb.get("preview_thumbs").and_then(Value::as_bool).unwrap_or(true);
        let dolby_auto_sw = pb.get("dolby_auto_sw").and_then(Value::as_bool).unwrap_or(true);
        let fast_seek = pb.get("fast_seek").and_then(Value::as_bool).unwrap_or(true);
        let external_player = str_field(&pb, "external_player");
        let external_player_default = pb
            .get("external_player_default")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            && !external_player.trim().is_empty();
        let external_player_name = external_player_display_name(&external_player);

        if let Some(sc_map) = pb.get("shortcuts").and_then(Value::as_object) {
            if let Ok(mut reg) = ctx.shortcuts.write() {
                reg.load_overrides(sc_map);
            }
        }
        sync_shortcuts_to_ui(&ctx);

        // 字幕样式(对齐 core/player/subtitle.go 哨兵: 0/-1/nil = mpv 默认值)
        let sub_st = ctx.core.player_get_sub_style(json!({})).unwrap_or(Value::Null);
        let sub_scale = sub_st
            .get("scale")
            .and_then(Value::as_f64)
            .filter(|v| *v > 0.0)
            .unwrap_or(1.0) as f32;
        let sub_pos = sub_st
            .get("position")
            .and_then(Value::as_f64)
            .filter(|v| *v >= 0.0)
            .unwrap_or(100.0) as f32;
        let sub_border = sub_st
            .get("border_size")
            .and_then(Value::as_f64)
            .filter(|v| *v >= 0.0)
            .unwrap_or(2.0) as f32;
        let sub_bold = sub_st
            .get("bold")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let sub_scale_by_window = sub_st
            .get("scale_by_window")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let sub_bg = sub_st
            .get("background")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        // 截图目录 & mpv.conf (核心层字段是 dir / resolved)
        let screenshot_dir = ctx
            .core
            .player_get_screenshot_dir(json!({}))
            .ok()
            .map(|v| {
                let d = str_field(&v, "dir");
                if d.is_empty() { str_field(&v, "resolved") } else { d }
            })
            .unwrap_or_default();
        let mpv_conf = ctx
            .core
            .player_get_mpv_conf(json!({}))
            .ok()
            .map(|v| str_field(&v, "text"))
            .unwrap_or_default();

        // 弹幕样式 + 官方弹幕源 + 自建源 + 屏蔽词 + 缓存
        let dm_style = ctx
            .core
            .player_get_danmaku_style(json!({}))
            .unwrap_or(Value::Null);
        let dm_opacity = dm_style
            .get("opacity")
            .and_then(Value::as_f64)
            .map(|v| (v * 100.0).clamp(10.0, 100.0) as f32)
            .unwrap_or(85.0);
        let dm_area = dm_style
            .get("area")
            .and_then(Value::as_f64)
            .filter(|v| *v > 0.0)
            .unwrap_or(0.5) as f32;
        let dm_scale = dm_style
            .get("scale")
            .and_then(Value::as_f64)
            .filter(|v| *v > 0.0)
            .unwrap_or(1.0) as f32;
        let dm_speed = dm_style
            .get("speed")
            .and_then(Value::as_f64)
            .filter(|v| *v > 0.0)
            .unwrap_or(1.0) as f32;
        let dm_top = dm_style.get("top_lines").and_then(Value::as_i64).unwrap_or(4) as i32;
        let dm_bot = dm_style.get("bottom_lines").and_then(Value::as_i64).unwrap_or(2) as i32;
        let dm_merge = dm_style.get("merge").and_then(Value::as_bool).unwrap_or(true);
        let dm_bold = dm_style.get("bold").and_then(Value::as_bool).unwrap_or(true);
        let dm_heat = dm_style.get("heatmap").and_then(Value::as_bool).unwrap_or(true);

        let (official_dm_ready, official_dm_note) = ctx
            .core
            .danmaku_get_official_danmaku(json!({}))
            .ok()
            .map(|v| {
                let enabled = v.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                if enabled {
                    (true, "弹弹play 官方源已就绪".to_string())
                } else {
                    let r = str_field(&v, "reason");
                    (false, if r.is_empty() { "官方源未启用".into() } else { r })
                }
            })
            .unwrap_or((false, String::new()));

        let dm_sources: Vec<DanmakuSourceRow> = ctx
            .core
            .danmaku_get_danmaku_config(json!({}))
            .ok()
            .and_then(|v| {
                v.as_array().map(|arr| {
                    arr.iter()
                        .map(|s| DanmakuSourceRow {
                            id: SharedString::from(str_field(s, "id")),
                            name: SharedString::from(str_field(s, "name")),
                            url: SharedString::from(str_field(s, "api_url")),
                            official: s.get("official").and_then(Value::as_bool).unwrap_or(false),
                        })
                        .collect()
                })
            })
            .unwrap_or_default();

        let blockwords = ctx
            .core
            .danmaku_get_blockwords(json!({}))
            .ok()
            .and_then(|v| {
                v.get("words")
                    .and_then(Value::as_array)
                    .or_else(|| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(",")
                    })
            })
            .unwrap_or_default();

        let cache_size = ctx
            .core
            .danmaku_cache_size(json!({}))
            .ok()
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.get("bytes").and_then(Value::as_u64))
                    .or_else(|| v.get("size_bytes").and_then(Value::as_u64))
            })
            .map(fmt_bytes)
            .unwrap_or_else(|| "0 KB".to_string());

        let core_ver = ctx
            .core
            .system_capabilities(json!({}))
            .ok()
            .and_then(|v| v.get("version").and_then(Value::as_str).map(ToString::to_string))
            .unwrap_or_else(|| ver.clone());
        let status = format!("Go 核心层 ({core_ver}) + libmpv D3D11 零拷贝管线运行正常");

        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_app_version(ver.into());
                ui.set_settings_core_status(status.into());
                ui.set_pref_detail_blur(detail_blur);
                ui.set_pref_calendar_notify(calendar_notify);
                ui.set_pref_actor_avatar_source(actor_avatar_source.into());
                ui.set_pref_tmdb_api_key(tmdb_api_key.into());
                ui.set_pref_mdblist_api_key(mdblist_api_key.into());

                ui.set_pref_hwdec_mode(hwdec.into());
                ui.set_pref_video_renderer(video_renderer.into());
                ui.set_pref_shader_tier(shader_tier.into());
                ui.set_pref_default_speed(def_speed.into());
                ui.set_pref_watched_threshold(watched_threshold);
                ui.set_pref_skip_intro(skip_intro);
                ui.set_pref_skip_outro(skip_outro);
                ui.set_pref_skip_auto(skip_auto);
                ui.set_pref_skip_use_online(skip_use_online);
                ui.set_pref_preview_thumbs(preview_thumbs);
                ui.set_pref_dolby_auto_sw(dolby_auto_sw);
                ui.set_pref_fast_seek(fast_seek);
                ui.set_pref_external_player(external_player.into());
                ui.set_pref_external_player_default(external_player_default);
                ui.set_pref_external_player_name(external_player_name.into());
                ui.set_pref_sub_enabled(sub_enabled);
                ui.set_pref_audio_lang(audio_lang.into());
                ui.set_pref_sub_lang(sub_lang.into());
                ui.set_pref_version_regex(version_rx.into());
                ui.set_pref_audio_regex(audio_rx.into());
                ui.set_pref_sub_regex(sub_rx.into());
                ui.set_pref_sub_scale(sub_scale);
                ui.set_pref_sub_position(sub_pos);
                ui.set_pref_sub_border_size(sub_border);
                ui.set_pref_sub_bold(sub_bold);
                ui.set_pref_sub_scale_by_window(sub_scale_by_window);
                ui.set_pref_sub_background(sub_bg);
                ui.set_pref_screenshot_dir(screenshot_dir.into());
                ui.set_pref_mpv_conf(mpv_conf.into());

                ui.set_pref_danmaku_enabled(danmaku_on);
                ui.set_pref_danmaku_opacity(dm_opacity);
                ui.set_pref_danmaku_area(dm_area);
                ui.set_pref_danmaku_scale(dm_scale);
                ui.set_pref_danmaku_speed(dm_speed);
                ui.set_pref_danmaku_top_lines(dm_top);
                ui.set_pref_danmaku_bottom_lines(dm_bot);
                ui.set_pref_danmaku_merge(dm_merge);
                ui.set_pref_danmaku_bold(dm_bold);
                ui.set_pref_danmaku_heatmap(dm_heat);
                ui.set_pref_danmaku_official_ready(official_dm_ready);
                ui.set_pref_danmaku_official_note(official_dm_note.into());
                ui.set_pref_dandanplay_app_id(dandanplay_app_id.into());
                ui.set_pref_dandanplay_app_secret(dandanplay_app_secret.into());
                ui.set_pref_danmaku_sources(ModelRc::from(Rc::new(VecModel::from(dm_sources))));
                ui.set_pref_danmaku_blockwords(blockwords.into());
                ui.set_pref_danmaku_cache_size(cache_size.into());
            }
        });
    });
}

// ── 1. 外观与首页 ──────────────────────────────────────────────────────
pub fn set_detail_blur(ctx: &AppCtx, val: i32) {
    let ticket = DETAIL_BLUR_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    let ui_weak = ctx.ui.clone();
    let ctx = ctx.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_pref_detail_blur(val);
        }
        slint::Timer::single_shot(Duration::from_millis(80), move || {
            if DETAIL_BLUR_SEQ.load(Ordering::SeqCst) != ticket {
                return;
            }
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                if let Err(e) = ctx.core.prefs_set_detail_blur(json!({ "value": val })) {
                    ctx.toast(e.advice(), true);
                }
            });
        });
    });
}

pub fn set_calendar_notify(ctx: &AppCtx, enabled: bool) {
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_pref_calendar_notify(enabled);
        }
    });
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        if let Err(e) = ctx
            .core
            .prefs_set_prefs(json!({ "calendar_notify": enabled }))
        {
            ctx.toast(e.advice(), true);
            load(&ctx, &ctx.app_version);
        }
    });
}

/// 从核心层实时拉取真实 Anime4K 画面增强档位表(已解除分辨率门槛，全档位均可用)
pub fn refresh_shaders(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let Ok(raw) = ctx.core.player_shader_levels(json!({})) else {
            return;
        };
        let mut selected_id = "off".to_string();
        let mut list = Vec::new();
        if let Some(arr) = raw.as_array() {
            for it in arr {
                let id = str_field(it, "id");
                let name = str_field(it, "name");
                let group = str_field(it, "group");
                let selected = it.get("selected").and_then(Value::as_bool).unwrap_or(false);
                if selected {
                    selected_id = id.clone();
                }
                let subtitle = shader_subtitle_for(&id).to_string();
                list.push(ShaderLevelDto {
                    id,
                    name,
                    subtitle,
                    group,
                    selected,
                });
            }
        }
        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_pref_shader_level(selected_id.into());
                let rows: Vec<ShaderLevelData> =
                    list.into_iter().map(ShaderLevelDto::into_slint).collect();
                ui.set_pref_shader_levels(ModelRc::from(Rc::new(VecModel::from(rows))));
            }
        });
    });
}

// ── 2. 播放器(超分/补帧/字幕样式/正则/截图目录/外部播放器/mpv.conf) ──
pub fn refresh_interp(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let Ok(st) = ctx.core.player_interp_levels(json!({})) else {
            return;
        };
        let supported = st.get("supported").and_then(Value::as_bool).unwrap_or(false);
        let installed = st.get("installed").and_then(Value::as_bool).unwrap_or(false);
        let installing = st.get("installing").and_then(Value::as_bool).unwrap_or(false);
        let gpu = str_field(&st, "gpu");
        let reason = str_field(&st, "reason");
        let backend = str_field(&st, "backend");
        let current = str_field(&st, "current");
        let display_hz = st
            .get("display_hz")
            .and_then(Value::as_i64)
            .filter(|v| *v >= 30 && *v <= 500)
            .map(|v| v as i32)
            .unwrap_or_else(|| win_chrome::monitor_refresh_hz(0) as i32);
        let dl_size = st
            .get("download_bytes")
            .and_then(Value::as_u64)
            .filter(|b| *b > 0)
            .map(fmt_bytes)
            .unwrap_or_default();

        let trt = st.get("trt");
        let trt_available = trt
            .and_then(|t| t.get("available"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let trt_ready = trt
            .and_then(|t| t.get("ready"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let trt_preparing = trt
            .and_then(|t| t.get("preparing"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let trt_size = trt
            .and_then(|t| t.get("bytes"))
            .and_then(Value::as_u64)
            .filter(|b| *b > 0)
            .map(fmt_bytes)
            .unwrap_or_default();

                let mut has_frayxel = false;
        let mut levels = Vec::new();
        if let Some(arr) = st.get("levels").and_then(Value::as_array) {
            for lv in arr {
                let id = str_field(lv, "id");
                if id.starts_with("fxfg_") || id.starts_with("fxfgb_") || id.starts_with("fxfgp_") {
                    has_frayxel = true;
                }
                let name = str_field(lv, "name");
                let fps = str_field(lv, "fps");
                let note_raw = str_field(lv, "note");
                let group = str_field(lv, "group");
                let note = if !note_raw.is_empty() {
                    note_raw
                } else if !fps.is_empty() {
                    fps
                } else {
                    group.clone()
                };
                let selected = lv.get("selected").and_then(Value::as_bool).unwrap_or(false);
                let requires_runtime = id != "off" && id != "mpv_smooth";
                levels.push(InterpLevelDto {
                    id,
                    name,
                    group,
                    note,
                    selected,
                    requires_runtime,
                });
            }
        }

        let sync_tab = if current.starts_with("fxfg_") || current.starts_with("fxfgb_") || current.starts_with("fxfgp_") {
            Some("fxfg".to_string())
        } else if current.starts_with("rife_") {
            Some("rife".to_string())
        } else if current.starts_with("drba_") {
            Some("drba".to_string())
        } else {
            None
        };
        let sync_fxfg_mode = if current.starts_with("fxfgp_") {
            Some("fxfgp".to_string())
        } else if current.starts_with("fxfgb_") {
            Some("fxfgb".to_string())
        } else if current.starts_with("fxfg_") {
            Some("fxfg".to_string())
        } else {
            None
        };
        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_pref_interp_supported(supported);
                ui.set_pref_interp_installed(installed);
                ui.set_pref_interp_installing(installing);
                ui.set_pref_interp_gpu(gpu.into());
                ui.set_pref_interp_reason(reason.into());
                ui.set_pref_interp_download_size(dl_size.into());
                ui.set_pref_interp_backend(backend.into());
                ui.set_pref_interp_current(current.into());
                ui.set_pref_interp_has_frayxel(has_frayxel);
                if let Some(t) = sync_tab {
                    ui.set_pref_interp_tab(t.into());
                } else {
                    let cur_tab = ui.get_pref_interp_tab();
                    let valid = (cur_tab == "fxfg" && has_frayxel)
                        || cur_tab == "drba"
                        || cur_tab == "rife";
                    if !valid {
                        ui.set_pref_interp_tab(if has_frayxel { "fxfg" } else { "drba" }.into());
                    }
                }
                if let Some(m) = sync_fxfg_mode {
                    ui.set_pref_interp_fxfg_mode(m.into());
                }
                ui.set_pref_interp_display_hz(display_hz);
                ui.set_pref_interp_trt_available(trt_available);
                ui.set_pref_interp_trt_ready(trt_ready);
                ui.set_pref_interp_trt_preparing(trt_preparing);
                ui.set_pref_interp_trt_size(trt_size.into());
                if !installing && !trt_preparing {
                    ui.set_pref_interp_progress("".into());
                }
                let rows: Vec<InterpLevelData> =
                    levels.into_iter().map(InterpLevelDto::into_slint).collect();
                ui.set_pref_interp_levels(ModelRc::from(Rc::new(VecModel::from(rows))));
            }
        });
    });
}

pub fn select_interp_level(ctx: &AppCtx, level: String) {
    let ctx = ctx.clone();
    let normalized = if let Some((algo, raw_fps)) = level.split_once("_fps") {
        let trimmed = raw_fps.trim();
        match trimmed.parse::<u32>() {
            Ok(fps) if (30..=360).contains(&fps) => format!("{algo}_fps{fps}"),
            _ => {
                ctx.toast("请输入 30–360 之间的整数目标帧率", true);
                return;
            }
        }
    } else {
        level
    };
    let ui_weak = ctx.ui.clone();
    let norm_ui = normalized.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_pref_interp_current(norm_ui.into());
        }
    });
    std::thread::spawn(move || match ctx.core.player_set_interp_level(json!({ "level": normalized })) {
        Ok(v) => {
            let reverted = v.get("reverted").and_then(Value::as_bool).unwrap_or(false);
            let note = str_field(&v, "note");
            if reverted {
                ctx.toast(
                    if note.is_empty() {
                        "补帧档位未能生效，已退回关闭".to_string()
                    } else {
                        note
                    },
                    true,
                );
            } else {
                ctx.toast("补帧档位已更新", false);
            }
            refresh_interp(&ctx);
        }
        Err(e) => {
            ctx.toast(e.advice(), true);
            refresh_interp(&ctx);
        }
    });
}

pub fn install_interp(ctx: &AppCtx, pack: String) {
    let is_trt = pack.trim() == "trt";
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            if is_trt {
                ui.set_pref_interp_trt_preparing(true);
                ui.set_pref_interp_progress("正在准备 N 卡 TensorRT 加速包...".into());
            } else {
                ui.set_pref_interp_installing(true);
                ui.set_pref_interp_progress("正在准备 AI 补帧运行库...".into());
            }
        }
    });
    let ctx = ctx.clone();
    ctx.toast(
        if is_trt {
            "正在后台下载并预建 TensorRT 补帧引擎，请稍候..."
        } else {
            "开始后台下载 AI 补帧运行库，请稍候..."
        },
        false,
    );
    std::thread::spawn(move || {
        let args = if is_trt {
            json!({ "pack": "trt" })
        } else {
            json!({})
        };
        match ctx.core.player_interp_install(args) {
            Ok(_) => {
                ctx.toast(
                    if is_trt {
                        "TensorRT 补帧加速包已就绪"
                    } else {
                        "AI 补帧运行库安装完成"
                    },
                    false,
                );
                refresh_interp(&ctx);
            }
            Err(e) => {
                ctx.toast(e.advice(), true);
                refresh_interp(&ctx);
            }
        }
    });
}

pub fn update_playback_bool(ctx: &AppCtx, key: String, val: bool) {
    let ui_weak = ctx.ui.clone();
    let k_ui = key.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            match k_ui.as_str() {
                "skip_intro" => ui.set_pref_skip_intro(val),
                "skip_outro" => ui.set_pref_skip_outro(val),
                "skip_auto" => ui.set_pref_skip_auto(val),
                "skip_use_online" => ui.set_pref_skip_use_online(val),
                "preview_thumbs" => ui.set_pref_preview_thumbs(val),
                "dolby_auto_sw" => ui.set_pref_dolby_auto_sw(val),
                "fast_seek" => ui.set_pref_fast_seek(val),
                _ => {}
            }
        }
    });
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let mut s = serde_json::Map::new();
        s.insert(key.clone(), json!(val));
        if let Err(e) = ctx
            .core
            .player_set_playback_prefs(json!({ "settings": Value::Object(s) }))
        {
            // UI_PC.md §6.2: 失败必须回滚
            ctx.toast(e.advice(), true);
            load(&ctx, &ctx.app_version);
        }
    });
}

pub fn set_shader_level(ctx: &AppCtx, level: String) {
    let ui_weak = ctx.ui.clone();
    let lvl_ui = level.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_pref_shader_level(lvl_ui.into());
        }
    });
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx.core.player_set_shader_level(json!({ "level": level })) {
        Ok(res) => {
            let reverted = res.get("reverted").and_then(Value::as_bool).unwrap_or(false);
            let note = str_field(&res, "note");
            if reverted {
                let msg = if note.is_empty() {
                    "当前显卡无法编译该着色器，已自动回退为关闭".to_string()
                } else {
                    note
                };
                ctx.toast(msg, true);
            } else {
                ctx.toast("画面增强档位已更新（已记住）", false);
            }
            refresh_shaders(&ctx);
        }
        Err(e) => {
            ctx.toast(e.advice(), true);
            refresh_shaders(&ctx);
        }
    });
}

pub fn set_watched_threshold(ctx: &AppCtx, pct: i32) {
    let clamped = pct.clamp(50, 100);
    let ticket = WATCHED_THRESHOLD_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    let ui_weak = ctx.ui.clone();
    let ctx = ctx.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_pref_watched_threshold(clamped);
        }
        slint::Timer::single_shot(Duration::from_millis(80), move || {
            if WATCHED_THRESHOLD_SEQ.load(Ordering::SeqCst) != ticket {
                return;
            }
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                if let Err(e) = ctx.core.player_set_playback_prefs(json!({
                    "settings": { "watched_threshold_percent": clamped }
                })) {
                    ctx.toast(e.advice(), true);
                    load(&ctx, &ctx.app_version);
                }
            });
        });
    });
}

pub fn save_lang_prefs(ctx: &AppCtx, sub_enabled: bool, audio_lang: String, sub_lang: String) {
    let ui_weak = ctx.ui.clone();
    let al_ui = audio_lang.trim().to_string();
    let sl_ui = sub_lang.trim().to_string();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_pref_sub_enabled(sub_enabled);
            ui.set_pref_audio_lang(al_ui.into());
            ui.set_pref_sub_lang(sl_ui.into());
        }
    });
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx.core.prefs_set_prefs(json!({
        "sub_enabled": sub_enabled,
        "audio_lang": audio_lang.trim(),
        "sub_lang": sub_lang.trim(),
    })) {
        Ok(_) => ctx.toast("默认音轨与字幕语言偏好已生效", false),
        Err(e) => {
            ctx.toast(e.advice(), true);
            load(&ctx, &ctx.app_version);
        }
    });
}

pub fn set_hwdec(ctx: &AppCtx, mode: String) {
    let ui_weak = ctx.ui.clone();
    let m_ui = mode.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_pref_hwdec_mode(m_ui.into());
        }
    });
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        if let Err(e) = ctx
            .core
            .player_set_playback_prefs(json!({ "settings": { "hwdec": mode } }))
        {
            ctx.toast(e.advice(), true);
            load(&ctx, &ctx.app_version);
        } else {
            ctx.toast(format!("解码策略已切换为 {mode}"), false);
        }
    });
}

pub fn set_shader_tier(ctx: &AppCtx, tier: String) {
    let t = if tier == "medium" { "medium".to_string() } else { "high".to_string() };
    let ui_weak = ctx.ui.clone();
    let t_ui = t.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_pref_shader_tier(t_ui.into());
        }
    });
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        if let Err(e) = ctx
            .core
            .player_set_playback_prefs(json!({ "settings": { "shader_tier": t } }))
        {
            ctx.toast(e.advice(), true);
            load(&ctx, &ctx.app_version);
        } else {
            let label = if t == "medium" {
                "轻量模型 (M+S)"
            } else {
                "高质模型 (VL+M)"
            };
            ctx.toast(format!("超分模型权重已切换为 {label}"), false);
        }
    });
}

pub fn set_video_renderer(ctx: &AppCtx, vo: String) {
    let ui_weak = ctx.ui.clone();
    let vo_ui = vo.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_pref_video_renderer(vo_ui.into());
        }
    });
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        if let Err(e) = ctx
            .core
            .player_set_playback_prefs(json!({ "settings": { "video_renderer": vo } }))
        {
            ctx.toast(e.advice(), true);
            load(&ctx, &ctx.app_version);
        } else {
            ctx.toast(format!("渲染后端已切换为 {vo}（下次打开播放窗口生效）"), false);
        }
    });
}

pub fn set_default_speed(ctx: &AppCtx, speed_str: String) {
    let ui_weak = ctx.ui.clone();
    let s_ui = speed_str.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_pref_default_speed(s_ui.into());
        }
    });
    let spd: f64 = speed_str.parse().unwrap_or(1.0);
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _ = ctx
            .core
            .player_set_playback_prefs(json!({ "settings": { "default_speed": spd } }));
        ctx.toast(format!("默认播放倍速已设为 {speed_str}x"), false);
    });
}

pub fn update_sub_style(
    ctx: &AppCtx,
    scale: f32,
    pos: f32,
    border_size: f32,
    bold: bool,
    scale_by_window: bool,
    bg: bool,
) {
    let sc = scale.clamp(0.2, 4.0);
    let ps = pos.clamp(0.0, 150.0);
    let bdr = border_size.clamp(0.0, 10.0);
    let ticket = SUB_STYLE_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    let ui_weak = ctx.ui.clone();
    let ctx = ctx.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_pref_sub_scale(sc);
            ui.set_pref_sub_position(ps);
            ui.set_pref_sub_border_size(bdr);
            ui.set_pref_sub_bold(bold);
            ui.set_pref_sub_scale_by_window(scale_by_window);
            ui.set_pref_sub_background(bg);
        }
        slint::Timer::single_shot(Duration::from_millis(80), move || {
            if SUB_STYLE_SEQ.load(Ordering::SeqCst) != ticket {
                return;
            }
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                if let Err(e) = ctx.core.player_set_sub_style(json!({
                    "scale": sc,
                    "position": ps,
                    "border_size": bdr,
                    "bold": bold,
                    "scale_by_window": scale_by_window,
                    "background": bg,
                })) {
                    ctx.toast(e.advice(), true);
                }
            });
        });
    });
}

pub fn save_track_regexes(ctx: &AppCtx, version_rx: String, audio_rx: String, sub_rx: String) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        for (label, pat) in [
            ("版本正则", &version_rx),
            ("音轨正则", &audio_rx),
            ("字幕正则", &sub_rx),
        ] {
            if !pat.trim().is_empty() {
                if let Err(e) = ctx
                    .core
                    .player_validate_track_regex(json!({ "pattern": pat.trim() }))
                {
                    ctx.toast(format!("{label}语法错误：{}", e.advice()), true);
                    return;
                }
            }
        }
        match ctx.core.player_set_track_regexes(json!({
            "version_regex": version_rx.trim(),
            "audio_regex": audio_rx.trim(),
            "sub_regex": sub_rx.trim(),
        })) {
            Ok(_) => ctx.toast("自动选轨正则已生效", false),
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

pub fn pick_screenshot_dir(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let Some(dir) = win_chrome::pick_folder("选择截图保存目录") else {
            return;
        };
        match ctx.core.player_set_screenshot_dir(json!({ "dir": dir })) {
            Ok(_) => {
                let ui_weak = ctx.ui.clone();
                let d_ui = dir.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_pref_screenshot_dir(d_ui.into());
                    }
                });
                ctx.toast("截图保存目录已更新", false);
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

pub fn external_player_display_name(path: &str) -> String {
    let p = path.trim();
    if p.is_empty() {
        return String::new();
    }
    std::path::Path::new(p)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(p)
        .to_string()
}

pub fn pick_external_player(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let Some(exe) = win_chrome::pick_file("选择外部播放器程序", "可执行程序", "*.exe") else {
            return;
        };
        set_external_player(&ctx, exe);
    });
}

pub fn set_external_player(ctx: &AppCtx, path: String) {
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx
        .core
        .player_set_playback_prefs(json!({ "settings": { "external_player": path.trim() } }))
    {
        Ok(_) => {
            let p_ui = path.trim().to_string();
            let name_ui = external_player_display_name(&p_ui);
            let cleared = p_ui.is_empty();
            let ui_weak = ctx.ui.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_weak.upgrade() {
                    ui.set_pref_external_player(p_ui.into());
                    ui.set_pref_external_player_name(name_ui.into());
                    if cleared {
                        ui.set_pref_external_player_default(false);
                    }
                }
            });
            ctx.toast(
                if cleared {
                    "已清空外部播放器路径（默认使用内置播放器）"
                } else {
                    "外部播放器路径已保存"
                },
                false,
            );
        }
        Err(e) => ctx.toast(e.advice(), true),
    });
}

pub fn set_external_player_default(ctx: &AppCtx, use_external: bool) {
    let has_path = ctx
        .ui
        .upgrade()
        .map(|ui| !ui.get_pref_external_player().trim().is_empty())
        .unwrap_or(false);
    if use_external && !has_path {
        if let Some(ui) = ctx.ui.upgrade() {
            ui.set_pref_external_player_default(false);
        }
        ctx.toast("请先在下方选择外部播放器程序路径，再设为默认", true);
        return;
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx.core.player_set_playback_prefs(json!({
        "settings": { "external_player_default": use_external }
    })) {
        Ok(_) => {
            let ui_weak = ctx.ui.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_weak.upgrade() {
                    ui.set_pref_external_player_default(use_external);
                }
            });
            ctx.toast(
                if use_external {
                    "已设为默认使用外部播放器（详情页下拉仍可临时切内置）"
                } else {
                    "已设为默认使用内置播放器（详情页下拉可临时切外部）"
                },
                false,
            );
        }
        Err(e) => ctx.toast(e.advice(), true),
    });
}

pub fn save_mpv_conf(ctx: &AppCtx, text: String) {
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx.core.player_set_mpv_conf(json!({ "text": text })) {
        Ok(_) => ctx.toast("mpv.conf 已保存（下次起播生效）", false),
        Err(e) => ctx.toast(e.advice(), true),
    });
}

// ── 3. 快捷键管理(含同范围冲突标红, UI_PC.md §5.1) ─────────────────────
pub fn sync_shortcuts_to_ui(ctx: &AppCtx) {
    let rows: Vec<ShortcutRowData> = ctx
        .shortcuts
        .read()
        .map(|reg| {
            reg.rows()
                .into_iter()
                .map(|r| ShortcutRowData {
                    id: SharedString::from(r.id),
                    scope: SharedString::from(r.scope),
                    label: SharedString::from(r.label),
                    combo: SharedString::from(r.combo),
                    editable: r.editable,
                    conflict: r.conflict,
                    conflict_with: SharedString::from(r.conflict_with),
                })
                .collect()
        })
        .unwrap_or_default();
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_shortcuts_rows(ModelRc::from(Rc::new(VecModel::from(rows))));
        }
    });
}

pub fn update_shortcut(ctx: &AppCtx, id: String, combo: String) {
    let (res, map_val) = {
        let Ok(mut reg) = ctx.shortcuts.write() else {
            return;
        };
        match reg.find_conflict_for_id(&id, &combo) {
            Ok(Some((norm, conflict_label))) => {
                ctx.toast(
                    format!("快捷键冲突：「{norm}」已被「{conflict_label}」占用，请先修改对方或换一个组合键"),
                    true,
                );
                return;
            }
            Err(msg) => {
                ctx.toast(msg, true);
                return;
            }
            Ok(None) => {}
        }
        let r = reg.set_binding(&id, &combo);
        let m = reg.to_json_map();
        (r, m)
    };
    match res {
        Ok(Some(conflict_label)) => {
            ctx.toast(format!("警告：该快捷键与「{conflict_label}」冲突（已标红）"), true);
        }
        Ok(None) => ctx.toast("快捷键已更新", false),
        Err(msg) => {
            ctx.toast(msg, true);
            return;
        }
    }
    sync_shortcuts_to_ui(ctx);
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.invoke_focus_root();
        }
    });
    let c = ctx.clone();
    std::thread::spawn(move || {
        let _ = c
            .core
            .player_set_playback_prefs(json!({ "settings": { "shortcuts": Value::Object(map_val) } }));
    });
}

pub fn reset_shortcuts(ctx: &AppCtx) {
    if let Ok(mut reg) = ctx.shortcuts.write() {
        reg.reset_all();
    }
    sync_shortcuts_to_ui(ctx);
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.invoke_focus_root();
        }
    });
    let c = ctx.clone();
    std::thread::spawn(move || {
        let _ = c
            .core
            .player_set_playback_prefs(json!({ "settings": { "shortcuts": {} } }));
        c.toast("已恢复全部默认快捷键", false);
    });
}

// ── 4. 弹幕(开关 / 9 项样式 / 源管理 / 屏蔽词 / 缓存) ──────────────────
pub fn set_danmaku_enabled(ctx: &AppCtx, enabled: bool) {
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_pref_danmaku_enabled(enabled);
        }
    });
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        if let Err(e) = ctx
            .core
            .player_set_danmaku_enabled(json!({ "enabled": enabled }))
        {
            ctx.toast(e.advice(), true);
        }
    });
}

pub fn update_danmaku_num(ctx: &AppCtx, key: String, val: f32) {
    // 支持 SliderNumberRow 手动数字输入回传（"<field>_text:<raw>"）
    if let Some((prefix, raw)) = key.split_once("_text:") {
        let trimmed = raw.trim().trim_end_matches(['%', '×', 'x', 'X', '行']).trim();
        match prefix {
            "opacity" => match trimmed.parse::<f32>() {
                Ok(n) => {
                    let clamped = n.clamp(10.0, 100.0);
                    update_danmaku_num(ctx, "opacity".into(), clamped / 100.0);
                }
                Err(_) => ctx.toast("请输入 10~100 之间的数字", true),
            },
            "area" => match trimmed.parse::<f32>() {
                Ok(n) => {
                    let clamped = n.clamp(10.0, 100.0);
                    update_danmaku_num(ctx, "area".into(), clamped / 100.0);
                }
                Err(_) => ctx.toast("请输入 10~100 之间的数字", true),
            },
            "scale" => match trimmed.parse::<f32>() {
                Ok(n) => {
                    let clamped = n.clamp(0.1, 4.0);
                    update_danmaku_num(ctx, "scale".into(), clamped);
                }
                Err(_) => ctx.toast("请输入 0.1~4.0 之间的倍率", true),
            },
            "speed" => match trimmed.parse::<f32>() {
                Ok(n) => {
                    let clamped = n.clamp(0.1, 4.0);
                    update_danmaku_num(ctx, "speed".into(), clamped);
                }
                Err(_) => ctx.toast("请输入 0.1~4.0 之间的速度倍率", true),
            },
            "top_lines" => match trimmed.parse::<i32>() {
                Ok(n) => update_danmaku_int(ctx, "top_lines".into(), n.clamp(0, 999)),
                Err(_) => ctx.toast("请输入 0~999 之间的整数行数", true),
            },
            "bottom_lines" => match trimmed.parse::<i32>() {
                Ok(n) => update_danmaku_int(ctx, "bottom_lines".into(), n.clamp(0, 999)),
                Err(_) => ctx.toast("请输入 0~999 之间的整数行数", true),
            },
            _ => {}
        }
        return;
    }

    let ui_weak = ctx.ui.clone();
    let k_ui = key.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            match k_ui.as_str() {
                "opacity" => ui.set_pref_danmaku_opacity((val * 100.0).clamp(10.0, 100.0)),
                "area" => ui.set_pref_danmaku_area(val.clamp(0.1, 1.0)),
                "scale" => ui.set_pref_danmaku_scale(val.clamp(0.1, 4.0)),
                "speed" => ui.set_pref_danmaku_speed(val.clamp(0.1, 4.0)),
                _ => {}
            }
        }
    });
    schedule_danmaku_style_commit(ctx, key, json!(val));
}

pub fn update_danmaku_int(ctx: &AppCtx, key: String, val: i32) {
    let clamped = val.clamp(0, 999);
    let ui_weak = ctx.ui.clone();
    let k_ui = key.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            match k_ui.as_str() {
                "top_lines" => ui.set_pref_danmaku_top_lines(clamped),
                "bottom_lines" => ui.set_pref_danmaku_bottom_lines(clamped),
                _ => {}
            }
        }
    });
    schedule_danmaku_style_commit(ctx, key, json!(clamped));
}

pub fn update_danmaku_bool(ctx: &AppCtx, key: String, val: bool) {
    let ui_weak = ctx.ui.clone();
    let k_ui = key.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            match k_ui.as_str() {
                "merge" => ui.set_pref_danmaku_merge(val),
                "bold" => ui.set_pref_danmaku_bold(val),
                "heatmap" => ui.set_pref_danmaku_heatmap(val),
                _ => {}
            }
        }
    });
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let mut obj = serde_json::Map::new();
        obj.insert(key, json!(val));
        if let Err(e) = ctx.core.player_set_danmaku_style(Value::Object(obj)) {
            ctx.toast(e.advice(), true);
        }
    });
}

pub fn add_danmaku_source(ctx: &AppCtx, name: String, url: String) {
    let raw = url.trim();
    if raw.is_empty() {
        ctx.toast("请输入弹幕源 API 地址", true);
        return;
    }
    let u = if raw.contains("://") {
        raw.to_string()
    } else {
        format!("https://{raw}")
    };
    let u_low = u.to_ascii_lowercase();
    let is_official_host = u_low
        .strip_prefix("https://")
        .or_else(|| u_low.strip_prefix("http://"))
        .unwrap_or("")
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        == "api.dandanplay.net";
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let mut list = ctx
            .core
            .danmaku_get_danmaku_config(json!({}))
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        let n = if name.trim().is_empty() {
            format!("自建弹幕源 {}", list.len() + 1)
        } else {
            name.trim().to_string()
        };
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        list.push(json!({
            "id": format!("custom-{ts}-{}", list.len() + 1),
            "name": n,
            "api_url": u,
            "official": false,
        }));
        match ctx
            .core
            .danmaku_set_danmaku_config(json!({ "sources": list }))
        {
            Ok(_) => {
                if is_official_host {
                    let ready = ctx
                        .core
                        .danmaku_get_official_danmaku(json!({}))
                        .ok()
                        .and_then(|v| v.get("enabled").and_then(Value::as_bool))
                        .unwrap_or(false);
                    if ready {
                        ctx.toast("已添加弹幕源（将复用上方弹弹play 官方签名凭据）", false);
                    } else {
                        ctx.toast("弹弹play 官方接口需在上方填写 AppId 与 AppSecret 才能鉴权生效", true);
                    }
                } else {
                    ctx.toast("已添加弹幕源", false);
                }
                load(&ctx, &ctx.app_version);
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

pub fn remove_danmaku_source(ctx: &AppCtx, id: String) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let list: Vec<Value> = ctx
            .core
            .danmaku_get_danmaku_config(json!({}))
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
            .into_iter()
            .filter(|s| str_field(s, "id") != id)
            .collect();
        match ctx
            .core
            .danmaku_set_danmaku_config(json!({ "sources": list }))
        {
            Ok(_) => {
                ctx.toast("已移除弹幕源", false);
                load(&ctx, &ctx.app_version);
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

pub fn save_danmaku_blockwords(ctx: &AppCtx, raw: String) {
    let words: Vec<String> = raw
        .split([',', '，', '\n'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx
        .core
        .danmaku_set_blockwords(json!({ "words": words }))
    {
        Ok(_) => ctx.toast("弹幕屏蔽词已生效", false),
        Err(e) => ctx.toast(e.advice(), true),
    });
}

/// 导入弹弹Play 导出的 XML 屏蔽列表（合并去重并持久化）
pub fn import_danmaku_blocklist(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let Some(path) = win_chrome::pick_file("选择弹弹Play 屏蔽词 XML 文件", "XML 文件", "*.xml") else {
            return;
        };
        let xml = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                ctx.toast(format!("读取屏蔽词文件失败：{e}"), true);
                return;
            }
        };
        match ctx.core.danmaku_import_blocklist(json!({ "xml": xml })) {
            Ok(res) => {
                let added_w = res
                    .get("text_words")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0);
                let added_u = res
                    .get("user_ids")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0);
                let total_w = res.get("total_words").and_then(Value::as_u64).unwrap_or(0);
                ctx.toast(
                    format!("导入成功：解析 {added_w} 个屏蔽词、{added_u} 个用户（现共 {total_w} 条）"),
                    false,
                );
                load(&ctx, &ctx.app_version);
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

pub fn clear_danmaku_cache(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx.core.danmaku_cache_clear(json!({})) {
        Ok(_) => {
            ctx.toast("弹幕缓存已清空", false);
            let ui_weak = ctx.ui.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_weak.upgrade() {
                    ui.set_pref_danmaku_cache_size("0 KB".into());
                }
            });
        }
        Err(e) => ctx.toast(e.advice(), true),
    });
}

fn normalize_line_key(u: &str) -> String {
    u.trim().trim_end_matches('/').to_lowercase()
}

fn extract_host(raw_url: &str) -> String {
    let trimmed = raw_url.trim();
    let no_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let authority = no_scheme.split('/').next().unwrap_or("");
    let no_userinfo = authority.rsplit('@').next().unwrap_or(authority);
    if no_userinfo.starts_with('[') {
        no_userinfo
            .split(']')
            .next()
            .unwrap_or("")
            .trim_start_matches('[')
            .to_string()
    } else {
        no_userinfo.split(':').next().unwrap_or("").to_string()
    }
}

// ── 5-8. 网络(按线路粒度的 CF 优选 / 多线程预取 / 详情预加载 / 代理) ──────
pub fn refresh_network_settings(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        // 多线程预取：按「服务器名：线路名」列出全部线路，默认不开启，按需单条选择
        let pf = ctx
            .core
            .prefs_get_prefetch_settings(json!({}))
            .unwrap_or(Value::Null);
        let pf_threads = pf.get("threads").and_then(Value::as_i64).unwrap_or(3) as i32;
        let pf_cache_mb = (pf
            .get("cache_bytes")
            .and_then(Value::as_i64)
            .unwrap_or(536_870_912)
            / 1_048_576) as i32;
        let enabled_lines: HashSet<String> = pf
            .get("lines")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(normalize_line_key)
                    .collect()
            })
            .unwrap_or_default();

        // CF 反代活跃映射表（normalized line_url -> pinned_ip）
        let cf_arr = ctx
            .core
            .prefs_cf_proxy_status(json!({}))
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        let mut cf_pinned: HashMap<String, String> = HashMap::new();
        for item in &cf_arr {
            let lu = normalize_line_key(&str_field(item, "line_url"));
            let ip = str_field(item, "ip");
            if !lu.is_empty() && !ip.is_empty() {
                cf_pinned.insert(lu, ip);
            }
        }

        // 读取全量线路（格式：服务器名：线路名）
        let mut all_lines_raw: Vec<(String, String, String, bool, bool)> = Vec::new();
        if let Some(arr) = pf.get("all_lines").and_then(Value::as_array) {
            for l in arr {
                let server = str_field(l, "server");
                let line_url = str_field(l, "line_url");
                let display = str_field(l, "display_name");
                let active = l.get("active").and_then(Value::as_bool).unwrap_or(false);
                let enabled = l
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or_else(|| enabled_lines.contains(&normalize_line_key(&line_url)));
                if !line_url.is_empty() {
                    all_lines_raw.push((server, line_url, display, enabled, active));
                }
            }
        }

        let enabled_count = all_lines_raw.iter().filter(|x| x.3).count();
        let default_cf_line = all_lines_raw
            .iter()
            .find(|x| x.4)
            .or_else(|| all_lines_raw.first())
            .map(|x| x.1.clone())
            .unwrap_or_default();

        let cf_status = if cf_pinned.is_empty() {
            "未启用优选反代 · 请在上方选择线路后测速并一键启用".to_string()
        } else {
            format!("已为 {} 条线路启用 CF 优选反代", cf_pinned.len())
        };

        // 详情预加载
        let pl = ctx
            .core
            .prefs_get_preload_settings(json!({}))
            .unwrap_or(Value::Null);
        let pl_enabled = pl.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let pl_head_mb = pl.get("head_mb").and_then(Value::as_i64).unwrap_or(8) as i32;

        // 代理
        let px = ctx.core.prefs_get_proxy(json!({})).unwrap_or(Value::Null);
        let px_type = {
            let t = str_field(&px, "type");
            if t.is_empty() { "none".into() } else { t }
        };
        let px_host = str_field(&px, "host");
        let px_port = px
            .get("port")
            .and_then(Value::as_i64)
            .filter(|p| *p > 0)
            .map(|p| p.to_string())
            .unwrap_or_default();
        let px_user = str_field(&px, "username");
        let px_pass = str_field(&px, "password");

        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_pref_prefetch_threads(pf_threads);
                ui.set_pref_prefetch_cache_mb(pf_cache_mb);

                let pf_rows: Vec<NetworkLineRow> = all_lines_raw
                    .iter()
                    .map(|(server, line_url, display, enabled, active)| NetworkLineRow {
                        server: SharedString::from(server.as_str()),
                        line_url: SharedString::from(line_url.as_str()),
                        display_name: SharedString::from(display.as_str()),
                        enabled: *enabled,
                        active: *active,
                        pinned_ip: SharedString::default(),
                    })
                    .collect();
                let cf_rows: Vec<NetworkLineRow> = all_lines_raw
                    .iter()
                    .map(|(server, line_url, display, _, active)| {
                        let pin = cf_pinned
                            .get(&normalize_line_key(line_url))
                            .cloned()
                            .unwrap_or_default();
                        NetworkLineRow {
                            server: SharedString::from(server.as_str()),
                            line_url: SharedString::from(line_url.as_str()),
                            display_name: SharedString::from(display.as_str()),
                            enabled: !pin.is_empty(),
                            active: *active,
                            pinned_ip: SharedString::from(pin),
                        }
                    })
                    .collect();

                ui.set_pref_prefetch_lines(ModelRc::from(Rc::new(VecModel::from(pf_rows))));
                ui.set_pref_cf_lines(ModelRc::from(Rc::new(VecModel::from(cf_rows))));
                let cur_sel = ui.get_pref_cf_selected_line().to_string();
                let sel_exists = !cur_sel.is_empty()
                    && all_lines_raw
                        .iter()
                        .any(|x| normalize_line_key(&x.1) == normalize_line_key(&cur_sel));
                if !sel_exists && !default_cf_line.is_empty() {
                    ui.set_pref_cf_selected_line(default_cf_line.into());
                }

                ui.set_pref_prefetch_summary(
                    format!("已对 {enabled_count} 条线路启用多线程预取").into(),
                );
                ui.set_pref_preload_enabled(pl_enabled);
                ui.set_pref_preload_head_mb(pl_head_mb);
                ui.set_pref_proxy_type(px_type.into());
                ui.set_pref_proxy_host(px_host.into());
                ui.set_pref_proxy_port(px_port.into());
                ui.set_pref_proxy_user(px_user.into());
                ui.set_pref_proxy_pass(px_pass.into());
                ui.set_pref_cf_status(cf_status.into());
            }
        });
    });
}

pub fn run_cf_speed_test(ctx: &AppCtx, line_url: String) {
    let target_line = line_url.trim().to_string();
    let validate_host = extract_host(&target_line);
    let ui_weak = ctx.ui.clone();
    let status_msg = if validate_host.is_empty() {
        "正在三阶段直连测速 Cloudflare 节点（真实 TLS 握手 + 吞吐压测）...".to_string()
    } else {
        format!("正在针对 {validate_host} 三阶段直连优选测速（绕过代理）...")
    };
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_pref_cf_testing(true);
            ui.set_pref_cf_status(status_msg.into());
        }
    });
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let mut req = serde_json::Map::new();
        req.insert("top_n".into(), json!(8));
        if !validate_host.is_empty() {
            req.insert("validate_host".into(), json!(validate_host));
        }
        match ctx.core.prefs_cf_speed_test(Value::Object(req)) {
            Ok(v) => {
                // 核心层返回 { "results": [...], "configured": bool }，同时兼容直接数组
                let arr = v
                    .get("results")
                    .and_then(Value::as_array)
                    .or_else(|| v.as_array());
                let rows: Vec<CfSpeedResultRow> = arr
                    .map(|items| {
                        items
                            .iter()
                            .take(12)
                            .map(|r| {
                                let ip = str_field(r, "ip");
                                let colo = str_field(r, "colo");
                                let ms = r.get("latency_ms").and_then(Value::as_i64).unwrap_or(0) as i32;
                                let kbps = r.get("download_kbps").and_then(Value::as_f64).unwrap_or(0.0);
                                let speed_text = if kbps > 0.0 {
                                    let mbps = kbps / 1024.0;
                                    if mbps >= 1.0 {
                                        format!("{mbps:.2} MB/s")
                                    } else {
                                        format!("{kbps:.0} KB/s")
                                    }
                                } else {
                                    format!("{ms} ms")
                                };
                                CfSpeedResultRow {
                                    ip: SharedString::from(ip),
                                    colo: SharedString::from(colo),
                                    latency_ms: ms,
                                    speed_text: SharedString::from(speed_text),
                                    active: false,
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let cnt = rows.len();
                let best_hint = rows
                    .first()
                    .map(|r| format!("最优 {}（{} · {}ms）", r.ip, r.speed_text, r.latency_ms))
                    .unwrap_or_else(|| "未找到可用节点，请检查网络或尝试关闭代理后重试".to_string());
                let ui_weak = ctx.ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_pref_cf_testing(false);
                        ui.set_pref_cf_results(ModelRc::from(Rc::new(VecModel::from(rows))));
                        ui.set_pref_cf_status(
                            format!("测速完成（{cnt} 个节点）：{best_hint}").into(),
                        );
                    }
                });
            }
            Err(e) => {
                let msg = e.advice();
                let ui_weak = ctx.ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_pref_cf_testing(false);
                        ui.set_pref_cf_status(msg.into());
                    }
                });
            }
        }
    });
}

pub fn enable_cf_ip(ctx: &AppCtx, line_url: String, ip: String) {
    let target = line_url.trim().to_string();
    if target.is_empty() {
        ctx.toast("请先在上方选择要加速的目标线路", true);
        return;
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx.core.prefs_cf_proxy_enable(json!({
        "line_url": target,
        "ip": ip,
    })) {
        Ok(res) => {
            let local_url = str_field(&res, "local_url");
            ctx.toast(
                if local_url.is_empty() {
                    format!("已为所选线路启用优选 IP {ip}")
                } else {
                    format!("已启用优选 IP {ip}（反代出口 {local_url}）")
                },
                false,
            );
            // 关键：立即刷新 Rust Session，使后续 Emby API/封面/起播马上切到 127.0.0.1 反代口
            servers::refresh_accounts_silent(&ctx);
            refresh_network_settings(&ctx);
        }
        Err(e) => ctx.toast(e.advice(), true),
    });
}

pub fn disable_cf_proxy(ctx: &AppCtx, line_url: String) {
    let target = line_url.trim().to_string();
    if target.is_empty() {
        return;
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx
        .core
        .prefs_cf_proxy_disable(json!({ "line_url": target }))
    {
        Ok(_) => {
            ctx.toast("已停用该线路的 CF 优选反代", false);
            servers::refresh_accounts_silent(&ctx);
            refresh_network_settings(&ctx);
        }
        Err(e) => ctx.toast(e.advice(), true),
    });
}

pub fn save_prefetch(ctx: &AppCtx, threads: i32, cache_mb: i32) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let pf = ctx
            .core
            .prefs_get_prefetch_settings(json!({}))
            .unwrap_or(Value::Null);
        let lines: Vec<String> = pf
            .get("lines")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let cache_bytes = (cache_mb as i64) * 1_048_576;
        match ctx.core.prefs_set_prefetch_settings(json!({
            "settings": {
                "lines": lines,
                "threads": threads,
                "cache_bytes": cache_bytes,
            }
        })) {
            Ok(_) => {
                ctx.toast("多线程预取参数已生效", false);
                refresh_network_settings(&ctx);
            }
            Err(e) => {
                ctx.toast(e.advice(), true);
                refresh_network_settings(&ctx);
            }
        }
    });
}

pub fn toggle_prefetch_line(ctx: &AppCtx, line_url: String, enabled: bool) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let pf = ctx
            .core
            .prefs_get_prefetch_settings(json!({}))
            .unwrap_or(Value::Null);
        let threads = pf.get("threads").and_then(Value::as_i64).unwrap_or(3) as i32;
        let cache_bytes = pf
            .get("cache_bytes")
            .and_then(Value::as_i64)
            .unwrap_or(536_870_912);
        let target_norm = normalize_line_key(&line_url);
        let mut lines: Vec<String> = pf
            .get("lines")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        lines.retain(|l| normalize_line_key(l) != target_norm);
        if enabled {
            lines.push(line_url.trim().trim_end_matches('/').to_string());
        }
        match ctx.core.prefs_set_prefetch_settings(json!({
            "settings": {
                "lines": lines,
                "threads": threads,
                "cache_bytes": cache_bytes,
            }
        })) {
            Ok(_) => {
                ctx.toast(
                    if enabled {
                        "已为该线路开启多线程预取"
                    } else {
                        "已为该线路关闭多线程预取"
                    },
                    false,
                );
                refresh_network_settings(&ctx);
            }
            Err(e) => {
                ctx.toast(e.advice(), true);
                refresh_network_settings(&ctx);
            }
        }
    });
}

pub fn save_preload(ctx: &AppCtx, enabled: bool, head_mb: i32) {
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx.core.prefs_set_preload_settings(json!({
        "settings": {
            "enabled": enabled,
            "head_mb": head_mb,
        }
    })) {
        Ok(_) => {
            ctx.toast("详情预加载设置已生效", false);
            refresh_network_settings(&ctx);
        }
        Err(e) => {
            ctx.toast(e.advice(), true);
            refresh_network_settings(&ctx);
        }
    });
}

pub fn save_proxy(ctx: &AppCtx, ptype: String, host: String, port_str: String, user: String, pass: String) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let port: i64 = port_str.trim().parse().unwrap_or(0);
        match ctx.core.prefs_set_proxy(json!({
            "config": {
                "type": ptype,
                "host": host.trim(),
                "port": port,
                "username": user.trim(),
                "password": pass,
            }
        })) {
            Ok(_) => {
                ctx.toast("代理设置已即时生效", false);
                refresh_network_settings(&ctx);
            }
            Err(e) => {
                ctx.toast(e.advice(), true);
                refresh_network_settings(&ctx);
            }
        }
    });
}

// ── 9. 同步记录 · 跨服回传 · Trakt & Bangumi · 观看历史 ─────────────────
pub fn refresh_sync_and_history(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let cross_resume = ctx
            .core
            .account_get_cross_server_resume(json!({}))
            .ok()
            .and_then(|v| v.as_bool().or_else(|| v.get("enabled").and_then(Value::as_bool)))
            .unwrap_or(true);

        let wb = ctx
            .core
            .prefs_get_writeback_settings(json!({}))
            .unwrap_or(Value::Null);
        let wb_en = wb.get("enabled").and_then(Value::as_bool).unwrap_or(false);
        let wb_range = {
            let r = str_field(&wb, "range");
            if r.is_empty() { "all".into() } else { r }
        };
        let wb_prog = wb
            .get("include_progress")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let trakt_user = ctx
            .core
            .sync_trakt_account(json!({}))
            .ok()
            .and_then(|v| {
                let u = str_field(&v, "username");
                if u.is_empty() { None } else { Some(u) }
            })
            .unwrap_or_default();
        let bgm_user = ctx
            .core
            .sync_bangumi_account(json!({}))
            .ok()
            .and_then(|v| {
                let u = str_field(&v, "username");
                if u.is_empty() { None } else { Some(u) }
            })
            .unwrap_or_default();

        let history: Vec<WatchHistoryRow> = ctx
            .core
            .emby_watch_history_list(json!({ "current_only": false }))
            .ok()
            .and_then(|v| {
                v.as_array().map(|arr| {
                    arr.iter()
                        .take(40)
                        .map(|r| {
                            let id = str_field(r, "id");
                            let item_id = str_field(r, "item_id");
                            let title = {
                                let t = str_field(r, "title");
                                if t.is_empty() { str_field(r, "name") } else { t }
                            };
                            let series = str_field(r, "series_name");
                            let srv = str_field(r, "server_name");
                            let pos = r.get("position_secs").and_then(Value::as_f64).unwrap_or(0.0);
                            let dur = r.get("duration_secs").and_then(Value::as_f64).unwrap_or(0.0);
                            let pct = if dur > 0.0 {
                                format!("{:.0}%", (pos / dur * 100.0).clamp(0.0, 100.0))
                            } else {
                                "已记录".into()
                            };
                            WatchHistoryRow {
                                id: SharedString::from(id),
                                item_id: SharedString::from(item_id),
                                title: SharedString::from(if series.is_empty() {
                                    title
                                } else {
                                    format!("{series} · {title}")
                                }),
                                subtitle: SharedString::from(str_field(r, "type_")),
                                server_name: SharedString::from(srv),
                                progress_text: SharedString::from(pct),
                                watched_at: SharedString::from(str_field(r, "updated_at")),
                            }
                        })
                        .collect()
                })
            })
            .unwrap_or_default();

        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_pref_cross_server_resume(cross_resume);
                ui.set_pref_writeback_enabled(wb_en);
                ui.set_pref_writeback_range(wb_range.into());
                ui.set_pref_writeback_progress(wb_prog);
                ui.set_pref_trakt_user(trakt_user.into());
                ui.set_pref_bangumi_user(bgm_user.into());
                ui.set_pref_watch_history(ModelRc::from(Rc::new(VecModel::from(history))));
            }
        });
    });
}

pub fn set_cross_server_resume(ctx: &AppCtx, enabled: bool) {
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_pref_cross_server_resume(enabled);
        }
    });
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        if let Err(e) = ctx
            .core
            .account_set_cross_server_resume(json!({ "enabled": enabled }))
        {
            ctx.toast(e.advice(), true);
        }
    });
}

pub fn save_writeback(ctx: &AppCtx, enabled: bool, range: String, include_progress: bool) {
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx.core.prefs_set_writeback_settings(json!({
        "settings": {
            "enabled": enabled,
            "range": range,
            "include_progress": include_progress,
        }
    })) {
        Ok(_) => {
            ctx.toast("跨服进度回传设置已更新", false);
            refresh_sync_and_history(&ctx);
        }
        Err(e) => {
            ctx.toast(e.advice(), true);
            refresh_sync_and_history(&ctx);
        }
    });
}

pub fn start_trakt_auth(ctx: &AppCtx) {
    if TRAKT_AUTH_RUNNING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        ctx.toast("Trakt 授权轮询正在进行中，请在浏览器完成确认", false);
        return;
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _guard = AtomicFlagGuard(&TRAKT_AUTH_RUNNING);
        match ctx.core.sync_trakt_device_code(json!({})) {
            Ok(v) => {
                let user_code = str_field(&v, "user_code");
                let dev_code = str_field(&v, "device_code");
                let url = str_field(&v, "verification_url");
                let interval = v.get("interval").and_then(Value::as_u64).unwrap_or(5).max(3);
                if !url.is_empty() {
                    win_chrome::open_external(&url);
                }
                let _ = win_chrome::copy_to_clipboard(&user_code);
                let note = format!("已打开授权页并复制设备码 {user_code}，请在浏览器确认授权...");
                let ui_weak = ctx.ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_pref_trakt_code_hint(note.into());
                    }
                });
                // 后台轮询授权(最多 24 次)
                for _ in 0..24 {
                    std::thread::sleep(std::time::Duration::from_secs(interval));
                    let Ok(p) = ctx.core.sync_trakt_poll(json!({ "device_code": dev_code })) else {
                        break;
                    };
                    match str_field(&p, "state").as_str() {
                        "authorized" => {
                            ctx.toast("Trakt 账号连接成功", false);
                            let ui_w = ctx.ui.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(ui) = ui_w.upgrade() {
                                    ui.set_pref_trakt_code_hint("".into());
                                }
                            });
                            refresh_sync_and_history(&ctx);
                            return;
                        }
                        "expired" | "denied" => {
                            ctx.toast("Trakt 授权已过期或被取消", true);
                            break;
                        }
                        _ => {}
                    }
                }
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

pub fn logout_trakt(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _ = ctx.core.sync_trakt_logout(json!({}));
        ctx.toast("已断开 Trakt 连接", false);
        refresh_sync_and_history(&ctx);
    });
}

pub fn login_bangumi_token(ctx: &AppCtx, token: String) {
    let tok = token.trim().to_string();
    if tok.is_empty() {
        ctx.toast("请输入 Bangumi Access Token", true);
        return;
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx
        .core
        .sync_bangumi_login_token(json!({ "token": tok }))
    {
        Ok(_) => {
            ctx.toast("Bangumi 账号连接成功", false);
            refresh_sync_and_history(&ctx);
        }
        Err(e) => ctx.toast(e.advice(), true),
    });
}

pub fn logout_bangumi(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _ = ctx.core.sync_bangumi_logout(json!({}));
        ctx.toast("已断开 Bangumi 连接", false);
        refresh_sync_and_history(&ctx);
    });
}

pub fn delete_watch_history(ctx: &AppCtx, id: String) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _ = ctx
            .core
            .emby_watch_history_delete(json!({ "record_id": id }));
        refresh_sync_and_history(&ctx);
    });
}

pub fn clear_watch_history(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _ = ctx.core.emby_watch_history_clear(json!({}));
        ctx.toast("本地观看记录已清空", false);
        refresh_sync_and_history(&ctx);
    });
}

pub fn scan_restore_watch_history(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx.core.emby_watch_history_scan_restore(json!({})) {
        Ok(v) => {
            let cnt = v
                .get("candidates")
                .and_then(Value::as_array)
                .map(|a| a.len())
                .unwrap_or(0);
            ctx.toast(format!("扫描完成，发现 {cnt} 条可恢复的跨服观看记录"), false);
        }
        Err(e) => ctx.toast(e.advice(), true),
    });
}

// ── 10-11. 已屏蔽内容 · 存储与数据目录 · 桌面快捷方式 ──────────────────
pub fn refresh_blocked_and_storage(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let blocked: Vec<BlockedItemRow> = ctx
            .core
            .emby_blocked_list(json!({}))
            .ok()
            .and_then(|v| {
                v.as_array().map(|arr| {
                    arr.iter()
                        .map(|it| BlockedItemRow {
                            id: SharedString::from(str_field(it, "id")),
                            name: SharedString::from(str_field(it, "name")),
                            kind: SharedString::from(str_field(it, "kind")),
                        })
                        .collect()
                })
            })
            .unwrap_or_default();

        let paths = ctx.core.system_data_paths(json!({})).unwrap_or(Value::Null);
        let root_dir = str_field(&paths, "root");
        let cache_dir = str_field(&paths, "cache");
        let dl_dir = str_field(&paths, "downloads");
        let data_kind = str_field(&paths, "kind");

        let sys_cache = ctx
            .core
            .system_cache_size(json!({}))
            .ok()
            .and_then(|v| v.get("bytes").and_then(Value::as_u64))
            .map(fmt_bytes)
            .unwrap_or_else(|| "0 KB".into());

        let sc_status: String = ctx
            .core
            .system_shortcut_status(json!({}))
            .ok()
            .map(|v| {
                if !v.get("supported").and_then(Value::as_bool).unwrap_or(false) {
                    "当前平台不支持桌面快捷方式体检".to_string()
                } else if v.get("ok").and_then(Value::as_bool).unwrap_or(false) {
                    "桌面快捷方式指向正常".to_string()
                } else {
                    "未建桌面快捷方式或指向已过期（可一键创建/修复）".to_string()
                }
            })
            .unwrap_or_default();

        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_pref_blocked_items(ModelRc::from(Rc::new(VecModel::from(blocked))));
                ui.set_pref_data_root(root_dir.into());
                ui.set_pref_data_kind(data_kind.into());
                ui.set_pref_cache_dir(cache_dir.into());
                ui.set_pref_downloads_dir(dl_dir.into());
                ui.set_pref_system_cache_size(sys_cache.into());
                ui.set_pref_shortcut_status(sc_status.into());
            }
        });
    });
}

pub fn unblock_item(ctx: &AppCtx, id: String, name: String) {
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx.core.emby_set_blocked(json!({
        "id": id,
        "name": name,
        "blocked": false,
    })) {
        Ok(_) => {
            ctx.invalidate_home_views_cache();
            ctx.toast("已解除屏蔽", false);
            refresh_blocked_and_storage(&ctx);
            super::home::load_force(&ctx);
            super::library::load_views_only_force(&ctx);
        }
        Err(e) => ctx.toast(e.advice(), true),
    });
}

pub fn clear_system_cache(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        // 同步清空前端内存解码封面 + 持久化元数据缓存 + 核心层磁盘/内存图片缓存
        crate::core::images::clear_memory_cache();
        crate::core::metacache::clear_all();
        ctx.clear_caches();
        match ctx.core.system_clear_cache(json!({})) {
            Ok(v) => {
                let freed = v.get("freed_bytes").and_then(Value::as_u64).unwrap_or(0);
                ctx.toast(format!("已清理缓存，释放 {}", fmt_bytes(freed)), false);
                refresh_blocked_and_storage(&ctx);
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

pub fn open_data_dir(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        if ctx.core.system_open_data_dir(json!({})).is_err() {
            if let Ok(p) = ctx.core.system_data_paths(json!({})) {
                let root = str_field(&p, "root");
                if !root.is_empty() {
                    win_chrome::open_external(&root);
                }
            }
        }
    });
}

pub fn fix_desktop_shortcut(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx.core.system_make_shortcut(json!({})) {
        Ok(_) => {
            ctx.toast("桌面快捷方式已创建/修复", false);
            refresh_blocked_and_storage(&ctx);
        }
        Err(e) => ctx.toast(e.advice(), true),
    });
}

pub fn save_actor_avatar_source(ctx: &AppCtx, raw: String) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let trimmed = raw.trim().trim_matches(|c| c == '"' || c == '\'').to_string();
        match ctx
            .core
            .prefs_set_prefs(json!({ "actor_avatar_source": trimmed }))
        {
            Ok(_) => {
                // 清理已缓存的详情 JSON 与图片负缓存，重进详情页即可立刻命中新兜底源
                crate::core::images::clear_memory_cache();
                crate::core::metacache::clear_all();
                ctx.clear_caches();
                let ui_weak = ctx.ui.clone();
                let saved = trimmed.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_pref_actor_avatar_source(saved.into());
                    }
                });
                if trimmed.is_empty() {
                    ctx.toast("已关闭自定义演员头像兜底源", false);
                } else {
                    ctx.toast("演员头像兜底源已保存，重进影片详情即可生效", false);
                }
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

pub fn save_metadata_api_keys(ctx: &AppCtx, tmdb_raw: String, mdblist_raw: String) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let tmdb = tmdb_raw.trim().to_string();
        let mdblist = mdblist_raw.trim().to_string();
        match ctx.core.prefs_set_prefs(json!({
            "tmdb_api_key": tmdb,
            "mdblist_api_key": mdblist,
        })) {
            Ok(_) => {
                super::clear_external_ratings_cache();
                crate::core::metacache::clear_all();
                ctx.clear_caches();
                let ui_weak = ctx.ui.clone();
                let t_ui = tmdb.clone();
                let m_ui = mdblist.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_pref_tmdb_api_key(t_ui.into());
                        ui.set_pref_mdblist_api_key(m_ui.into());
                    }
                });
                if tmdb.is_empty() && mdblist.is_empty() {
                    ctx.toast("已清空自定义 TMDB / MDBList API Key", false);
                } else {
                    ctx.toast("API Key 已保存并生效（重进详情页/排行榜即可刷新）", false);
                }
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

pub fn save_dandanplay_creds(ctx: &AppCtx, app_id_raw: String, app_secret_raw: String) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let app_id = app_id_raw.trim().to_string();
        let app_secret = app_secret_raw.trim().to_string();
        match ctx.core.prefs_set_prefs(json!({
            "dandanplay_app_id": app_id,
            "dandanplay_app_secret": app_secret,
        })) {
            Ok(_) => {
                let (ready, note) = ctx
                    .core
                    .danmaku_get_official_danmaku(json!({}))
                    .ok()
                    .map(|v| {
                        let enabled = v.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                        if enabled {
                            (true, "弹弹play 官方源已就绪".to_string())
                        } else {
                            let r = str_field(&v, "reason");
                            (false, if r.is_empty() { "官方源未启用".into() } else { r })
                        }
                    })
                    .unwrap_or((false, String::new()));
                let ui_weak = ctx.ui.clone();
                let id_ui = app_id.clone();
                let sec_ui = app_secret.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_pref_dandanplay_app_id(id_ui.into());
                        ui.set_pref_dandanplay_app_secret(sec_ui.into());
                        ui.set_pref_danmaku_official_ready(ready);
                        ui.set_pref_danmaku_official_note(note.into());
                    }
                });
                if app_id.is_empty() && app_secret.is_empty() {
                    ctx.toast("已清空自定义弹弹play 官方凭据", false);
                } else if ready {
                    ctx.toast("弹弹play 官方凭据已保存并生效", false);
                } else {
                    ctx.toast("已保存，请同时填写 AppId 与 AppSecret 以启用官方源", false);
                }
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

fn norm_server_key(s: &str) -> String {
    s.trim().trim_end_matches('/').to_string()
}

pub fn refresh_api_server_scope(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let prefs = ctx.core.prefs_get_prefs(json!({})).unwrap_or(Value::Null);
        let mode = if str_field(&prefs, "api_scope_mode") == "selected" {
            "selected".to_string()
        } else {
            "all".to_string()
        };
        let allowed: HashSet<String> = prefs
            .get("api_allowed_servers")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(norm_server_key)
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();

        let accs = ctx
            .core
            .account_list_accounts(json!({}))
            .unwrap_or(Value::Null);
        let mut rows_raw: Vec<(String, String, bool, bool)> = Vec::new();
        if let Some(arr) = accs.as_array() {
            for a in arr {
                if a.get("plugin").is_some_and(|v| !v.is_null()) {
                    continue;
                }
                let kind = str_field(a, "source_kind").to_ascii_lowercase();
                if !kind.is_empty() && kind != "emby" {
                    continue;
                }
                let srv = norm_server_key(&str_field(a, "server"));
                if srv.is_empty() {
                    continue;
                }
                let name = {
                    let n = str_field(a, "name");
                    if n.is_empty() { srv.clone() } else { n }
                };
                let active = a.get("active").and_then(Value::as_bool).unwrap_or(false);
                let enabled = allowed.contains(&srv);
                rows_raw.push((srv, name, enabled, active));
            }
        }
        let enabled_cnt = rows_raw.iter().filter(|x| x.2).count();
        let summary = if mode == "selected" {
            if enabled_cnt == 0 {
                "已暂停（未勾选任何服务器）".to_string()
            } else {
                format!("仅已选 {enabled_cnt} 台服务器")
            }
        } else {
            "全部媒体服务器".to_string()
        };

        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let rows: Vec<PrefetchServerRow> = rows_raw
                    .into_iter()
                    .map(|(server, name, enabled, active)| PrefetchServerRow {
                        server: SharedString::from(server),
                        name: SharedString::from(name),
                        enabled,
                        active,
                    })
                    .collect();
                ui.set_pref_api_scope_mode(mode.into());
                ui.set_pref_api_servers(ModelRc::from(Rc::new(VecModel::from(rows))));
                ui.set_pref_api_scope_summary(summary.into());
            }
        });
    });
}

pub fn set_api_scope_mode(ctx: &AppCtx, mode_raw: String) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let mode = if mode_raw.trim() == "selected" { "selected" } else { "all" };
        match ctx.core.prefs_set_prefs(json!({ "api_scope_mode": mode })) {
            Ok(_) => {
                super::clear_external_ratings_cache();
                crate::core::metacache::clear_all();
                ctx.clear_caches();
                refresh_api_server_scope(&ctx);
                if mode == "selected" {
                    ctx.toast("已切换为白名单模式，请勾选允许调用 API 的服务器", false);
                } else {
                    ctx.toast("外部 API 已恢复对全部媒体服务器生效", false);
                }
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

pub fn toggle_api_server(ctx: &AppCtx, server_raw: String, enabled: bool) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let target = norm_server_key(&server_raw);
        if target.is_empty() {
            return;
        }
        let prefs = ctx.core.prefs_get_prefs(json!({})).unwrap_or(Value::Null);
        let mut list: Vec<String> = prefs
            .get("api_allowed_servers")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(norm_server_key)
                    .filter(|s| !s.is_empty() && s != &target)
                    .collect()
            })
            .unwrap_or_default();
        if enabled {
            list.push(target);
        }
        match ctx.core.prefs_set_prefs(json!({
            "api_scope_mode": "selected",
            "api_allowed_servers": list,
        })) {
            Ok(_) => {
                super::clear_external_ratings_cache();
                crate::core::metacache::clear_all();
                ctx.clear_caches();
                refresh_api_server_scope(&ctx);
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

// ── 12. 更新 · 备份搬迁 · 诊断反馈 · 关于 ──────────────────────────────
pub fn refresh_update_and_about(ctx: &AppCtx, _ver: &str) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let upd = ctx
            .core
            .prefs_get_update_settings(json!({}))
            .unwrap_or(Value::Null);
        let ch = {
            let c = str_field(&upd, "channel");
            if c.is_empty() { "stable".into() } else { c }
        };
        let auto = upd
            .get("auto_check")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let proxy = str_field(&upd, "proxy");

        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_pref_update_channel(ch.into());
                ui.set_pref_update_auto(auto);
                ui.set_pref_update_proxy(proxy.into());
            }
        });
    });
}

pub fn save_update_settings(ctx: &AppCtx, channel: String, auto_check: bool, proxy: String) {
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx.core.prefs_set_update_settings(json!({
        "channel": channel,
        "auto_check": auto_check,
        "proxy": proxy.trim(),
    })) {
        Ok(_) => {
            ctx.toast("更新设置已保存", false);
            refresh_update_and_about(&ctx, &ctx.app_version);
        }
        Err(e) => ctx.toast(e.advice(), true),
    });
}

pub fn check_update(ctx: &AppCtx) {
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_pref_update_status("正在检查新版本...".into());
        }
    });
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx.core.system_check_update(json!({})) {
        Ok(v) => {
            let has = v.get("has_update").and_then(Value::as_bool).unwrap_or(false);
            let upd = v.get("update");
            let latest = upd.map(|u| str_field(u, "version")).unwrap_or_default();
            let notes = upd.map(|u| str_field(u, "notes")).unwrap_or_default();
            let has_asset = upd
                .map(|u| !str_field(u, "asset_url").is_empty())
                .unwrap_or(false);
            let msg = if has {
                if has_asset {
                    format!("发现新版本 v{latest}（点击下方下载安装即可自动升级）")
                } else {
                    format!("发现新版本 v{latest}（暂无本平台直链，请前往 GitHub Release 下载）")
                }
            } else {
                "当前已是最新版本".into()
            };
            let ui_weak = ctx.ui.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_weak.upgrade() {
                    ui.set_update_available_badge(has);
                    ui.set_pref_update_has_new(has && has_asset);
                    ui.set_pref_update_status(msg.into());
                    ui.set_pref_update_notes(notes.into());
                }
            });
        }
        Err(e) => {
            let msg = format!("检查更新失败：{}", e.advice());
            let ui_weak = ctx.ui.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_weak.upgrade() {
                    ui.set_pref_update_status(msg.into());
                }
            });
        }
    });
}

pub fn download_and_install_update(ctx: &AppCtx) {
    if UPDATE_DOWNLOAD_RUNNING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        ctx.toast("更新包已在后台下载中", false);
        return;
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _guard = AtomicFlagGuard(&UPDATE_DOWNLOAD_RUNNING);
        match ctx.core.system_download_update(json!({})) {
            Ok(_) => {
                ctx.toast("开始后台下载更新包，可继续使用软件", false);
                for _ in 0..600 {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    let Ok(p) = ctx.core.system_update_progress(json!({})) else {
                        break;
                    };
                    let phase = str_field(&p, "phase");
                    let got = p.get("downloaded").and_then(Value::as_u64).unwrap_or(0);
                    let total = p.get("total").and_then(Value::as_u64).unwrap_or(0);
                    let msg = match phase.as_str() {
                        "downloading" => {
                            if total > 0 {
                                let pct = (got as f64 / total as f64) * 100.0;
                                format!(
                                    "正在下载更新包… {pct:.0}% ({} / {})",
                                    fmt_bytes(got),
                                    fmt_bytes(total)
                                )
                            } else {
                                format!("正在下载更新包… {}", fmt_bytes(got))
                            }
                        }
                        "ready" => "更新包已下载完毕，正在准备替换升级...".into(),
                        "failed" => format!("更新下载失败：{}", str_field(&p, "error")),
                        _ => String::new(),
                    };
                    if !msg.is_empty() {
                        let ui_weak = ctx.ui.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(ui) = ui_weak.upgrade() {
                                ui.set_pref_update_status(msg.into());
                            }
                        });
                    }
                    if phase == "ready" {
                        match ctx.core.system_install_update(json!({})) {
                            Ok(res) => {
                                let action = str_field(&res, "action");
                                if action == "restart" {
                                    ctx.toast("更新已就位，程序即将退出并自动替换重启…", false);
                                    std::thread::sleep(std::time::Duration::from_millis(650));
                                    let _ = slint::invoke_from_event_loop(|| {
                                        let _ = slint::quit_event_loop();
                                    });
                                } else {
                                    ctx.toast("更新已准备就绪，重启软件即可完成升级", false);
                                }
                            }
                            Err(e) => ctx.toast(e.advice(), true),
                        }
                        break;
                    }
                    if phase == "failed" || phase == "idle" {
                        break;
                    }
                }
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

pub fn export_backup_file(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let Some(path) = win_chrome::save_file(
            "导出 AsukaCine 配置备份（含凭据，请勿公开分享）",
            "AsukaCine-backup.lpbak",
            "AsukaCine 备份文件",
            "*.lpbak",
        ) else {
            return;
        };
        match ctx.core.prefs_backup_export(json!({
            "accounts": true,
            "settings": true,
            "path": path,
        })) {
            Ok(v) => {
                let warn = str_field(&v, "warning");
                let msg = if warn.is_empty() {
                    format!("备份已导出至 {path}")
                } else {
                    format!("备份已导出 · 注意：{warn}")
                };
                ctx.toast(msg, false);
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

pub fn import_backup_file(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let Some(path) = win_chrome::pick_file(
            "选择要合并导入的备份文件",
            "AsukaCine / LinPlayer 备份文件",
            "*.lpbak",
        ) else {
            return;
        };
        match ctx.core.prefs_backup_import(json!({
            "path": path,
            "accounts": true,
            "settings": true,
        })) {
            Ok(v) => {
                let imp = v.get("imported").and_then(Value::as_i64).unwrap_or(0);
                let tot = v.get("total").and_then(Value::as_i64).unwrap_or(0);
                ctx.toast(format!("备份合并导入完成：导入 {imp} 台，共 {tot} 台服务器"), false);
                super::servers::refresh_accounts_silent(&ctx);
                load(&ctx, &ctx.app_version);
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

pub fn export_qr_payload(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx.core.prefs_config_export_qr(json!({})) {
        Ok(v) => {
            let payload = str_field(&v, "payload");
            let warning = str_field(&v, "warning");
            let _ = win_chrome::copy_to_clipboard(&payload);
            let ui_weak = ctx.ui.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_weak.upgrade() {
                    ui.set_pref_transfer_payload(payload.into());
                }
            });
            ctx.toast(
                if warning.is_empty() {
                    "搬迁口令已复制到剪贴板"
                } else {
                    "搬迁口令已复制（含服务器凭据，请勿公开分享）"
                },
                false,
            );
        }
        Err(e) => ctx.toast(e.advice(), true),
    });
}

pub fn import_qr_payload(ctx: &AppCtx, payload: String) {
    let p = payload.trim().to_string();
    if p.is_empty() {
        ctx.toast("请先粘贴搬迁口令", true);
        return;
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx
        .core
        .prefs_config_import_qr(json!({ "payload": p }))
    {
        Ok(v) => {
            let imp = v.get("imported").and_then(Value::as_i64).unwrap_or(0);
            ctx.toast(format!("已合并导入 {imp} 台服务器"), false);
            super::servers::refresh_accounts_silent(&ctx);
        }
        Err(e) => ctx.toast(e.advice(), true),
    });
}

pub fn copy_diagnostics(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx.core.system_export_diagnostics(json!({})) {
        Ok(v) => {
            let pretty = serde_json::to_string_pretty(&v).unwrap_or_default();
            win_chrome::copy_to_clipboard(&pretty);
            ctx.toast("已复制脱敏诊断信息到剪贴板", false);
        }
        Err(e) => ctx.toast(e.advice(), true),
    });
}

fn fmt_bytes(b: u64) -> String {
    if b >= 1_073_741_824 {
        format!("{:.1} GB", b as f64 / 1_073_741_824.0)
    } else if b >= 1_048_576 {
        format!("{:.1} MB", b as f64 / 1_048_576.0)
    } else {
        format!("{:.0} KB", (b as f64 / 1024.0).max(0.0))
    }
}

pub fn refresh_ai_translate(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let Ok(v) = ctx.core.prefs_get_ai_translate(json!({})) else {
            return;
        };
        let provider = str_field(&v, "provider");
        let base_url = str_field(&v, "base_url");
        let api_key = str_field(&v, "api_key");
        let model = str_field(&v, "model");
        let target_lang = str_field(&v, "target_lang");
        let style_preset = v.get("style_preset").and_then(Value::as_i64).unwrap_or(1) as i32;
        let layout_order = str_field(&v, "layout_order");
        let force_style = v.get("force_style").and_then(Value::as_bool).unwrap_or(false);
        let bilingual_mode = str_field(&v, "bilingual_mode");
        let concurrency = v.get("concurrency").and_then(Value::as_i64).unwrap_or(3) as i32;
        let glossary = str_field(&v, "glossary");
        let custom_orig_font = str_field(&v, "custom_orig_font");
        let custom_trans_font = str_field(&v, "custom_trans_font");
        let custom_orig_size = v.get("custom_orig_size").and_then(Value::as_i64).unwrap_or(72) as i32;
        let custom_trans_size = v.get("custom_trans_size").and_then(Value::as_i64).unwrap_or(56) as i32;
        let custom_line_gap = v.get("custom_line_gap").and_then(Value::as_i64).unwrap_or(4) as i32;
        let custom_orig_color = {
            let s = str_field(&v, "custom_orig_color");
            if s.is_empty() { "#FFD54F".to_string() } else { s }
        };
        let custom_orig_outline = {
            let s = str_field(&v, "custom_orig_outline");
            if s.is_empty() { "#000000".to_string() } else { s }
        };
        let custom_trans_color = {
            let s = str_field(&v, "custom_trans_color");
            if s.is_empty() { "#FFFFFF".to_string() } else { s }
        };
        let custom_trans_outline = {
            let s = str_field(&v, "custom_trans_outline");
            if s.is_empty() { "#000000".to_string() } else { s }
        };

        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_pref_ai_provider(provider.into());
                ui.set_pref_ai_base_url(base_url.into());
                ui.set_pref_ai_api_key(api_key.into());
                ui.set_pref_ai_model(model.into());
                ui.set_pref_ai_target_lang(target_lang.into());
                ui.set_pref_ai_style_preset(style_preset);
                ui.set_pref_ai_layout_order(layout_order.into());
                ui.set_pref_ai_force_style(force_style);
                ui.set_pref_ai_bilingual_mode(bilingual_mode.into());
                ui.set_pref_ai_concurrency(concurrency);
                ui.set_pref_ai_glossary(glossary.into());
                ui.set_pref_ai_custom_orig_font(custom_orig_font.into());
                ui.set_pref_ai_custom_trans_font(custom_trans_font.into());
                ui.set_pref_ai_custom_orig_size(custom_orig_size);
                ui.set_pref_ai_custom_trans_size(custom_trans_size);
                ui.set_pref_ai_custom_line_gap(custom_line_gap);
                ui.set_pref_ai_custom_orig_color_val(parse_hex_color(&custom_orig_color, slint::Color::from_rgb_u8(255, 213, 79)));
                ui.set_pref_ai_custom_orig_outline_val(parse_hex_color(&custom_orig_outline, slint::Color::from_rgb_u8(0, 0, 0)));
                ui.set_pref_ai_custom_trans_color_val(parse_hex_color(&custom_trans_color, slint::Color::from_rgb_u8(255, 255, 255)));
                ui.set_pref_ai_custom_trans_outline_val(parse_hex_color(&custom_trans_outline, slint::Color::from_rgb_u8(0, 0, 0)));
                ui.set_pref_ai_custom_orig_color(custom_orig_color.into());
                ui.set_pref_ai_custom_orig_outline(custom_orig_outline.into());
                ui.set_pref_ai_custom_trans_color(custom_trans_color.into());
                ui.set_pref_ai_custom_trans_outline(custom_trans_outline.into());
            }
        });
    });
}

pub fn select_ai_provider(ctx: &AppCtx, provider: String) {
    let (def_url, def_model) = match provider.as_str() {
        "deepseek" => ("https://api.deepseek.com", "deepseek-chat"),
        "openai" => ("https://api.openai.com/v1", "gpt-4o-mini"),
        "siliconflow" => ("https://api.siliconflow.cn/v1", "Qwen/Qwen2.5-7B-Instruct"),
        "ollama" => ("http://127.0.0.1:11434/v1", "qwen2.5:7b"),
        _ => ("", ""),
    };
    let ui_weak = ctx.ui.clone();
    let p_clone = provider.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_pref_ai_provider(p_clone.into());
            if !def_url.is_empty() {
                ui.set_pref_ai_base_url(def_url.into());
            }
            if !def_model.is_empty() {
                ui.set_pref_ai_model(def_model.into());
            }
            ui.set_pref_ai_test_status("".into());
        }
    });
}

#[allow(clippy::too_many_arguments)]
pub fn save_ai_translate(
    ctx: &AppCtx,
    provider: String,
    base_url: String,
    api_key: String,
    model: String,
    target_lang: String,
    style_preset: i32,
    layout_order: String,
    force_style: bool,
    bilingual_mode: String,
    concurrency: i32,
    glossary: String,
) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        match ctx.core.prefs_set_ai_translate(json!({
            "provider": provider,
            "base_url": base_url,
            "api_key": api_key,
            "model": model,
            "target_lang": target_lang,
            "style_preset": style_preset,
            "layout_order": layout_order,
            "force_style": force_style,
            "bilingual_mode": bilingual_mode,
            "concurrency": concurrency,
            "glossary": glossary,
        })) {
            Ok(_) => {
                ctx.toast("已保存 AI 字幕翻译设置", false);
                refresh_ai_translate(&ctx);
    refresh_asr(&ctx);
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

fn parse_hex_color(raw: &str, fallback: slint::Color) -> slint::Color {
    let s = raw.trim().trim_start_matches('#');
    if s.len() != 6 {
        return fallback;
    }
    let Ok(r) = u8::from_str_radix(&s[0..2], 16) else { return fallback; };
    let Ok(g) = u8::from_str_radix(&s[2..4], 16) else { return fallback; };
    let Ok(b) = u8::from_str_radix(&s[4..6], 16) else { return fallback; };
    slint::Color::from_rgb_u8(r, g, b)
}

pub fn preview_ai_custom_colors(
    ctx: &AppCtx,
    orig_color: String,
    orig_outline: String,
    trans_color: String,
    trans_outline: String,
) {
    if let Some(ui) = ctx.ui.upgrade() {
        let cur_oc = ui.get_pref_ai_custom_orig_color_val();
        let cur_oo = ui.get_pref_ai_custom_orig_outline_val();
        let cur_tc = ui.get_pref_ai_custom_trans_color_val();
        let cur_to = ui.get_pref_ai_custom_trans_outline_val();
        ui.set_pref_ai_custom_orig_color_val(parse_hex_color(&orig_color, cur_oc));
        ui.set_pref_ai_custom_orig_outline_val(parse_hex_color(&orig_outline, cur_oo));
        ui.set_pref_ai_custom_trans_color_val(parse_hex_color(&trans_color, cur_tc));
        ui.set_pref_ai_custom_trans_outline_val(parse_hex_color(&trans_outline, cur_to));
    }
}

#[allow(clippy::too_many_arguments)]
pub fn save_ai_custom_style(
    ctx: &AppCtx,
    orig_font: String,
    trans_font: String,
    orig_size: i32,
    trans_size: i32,
    line_gap: i32,
    orig_color: String,
    orig_outline: String,
    trans_color: String,
    trans_outline: String,
) {
    let ui_weak = ctx.ui.clone();
    let oc = orig_color.clone();
    let oo = orig_outline.clone();
    let tc = trans_color.clone();
    let to = trans_outline.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_pref_ai_style_preset(4);
            ui.set_pref_ai_custom_orig_color_val(parse_hex_color(&oc, slint::Color::from_rgb_u8(255, 213, 79)));
            ui.set_pref_ai_custom_orig_outline_val(parse_hex_color(&oo, slint::Color::from_rgb_u8(0, 0, 0)));
            ui.set_pref_ai_custom_trans_color_val(parse_hex_color(&tc, slint::Color::from_rgb_u8(255, 255, 255)));
            ui.set_pref_ai_custom_trans_outline_val(parse_hex_color(&to, slint::Color::from_rgb_u8(0, 0, 0)));
        }
    });
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        match ctx.core.prefs_set_ai_translate(json!({
            "style_preset": 4,
            "custom_orig_font": orig_font,
            "custom_trans_font": trans_font,
            "custom_orig_size": orig_size,
            "custom_trans_size": trans_size,
            "custom_line_gap": line_gap,
            "custom_orig_color": orig_color,
            "custom_orig_outline": orig_outline,
            "custom_trans_color": trans_color,
            "custom_trans_outline": trans_outline,
        })) {
            Ok(_) => {
                ctx.toast("已保存自定义字幕样式", false);
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

pub fn test_ai_translate(
    ctx: &AppCtx,
    provider: String,
    base_url: String,
    api_key: String,
    model: String,
) {
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_pref_ai_testing(true);
            ui.set_pref_ai_test_status("正在测试接口连通性…".into());
        }
    });
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let res = ctx.core.prefs_test_ai_translate(json!({
            "provider": provider,
            "base_url": base_url,
            "api_key": api_key,
            "model": model,
        }));
        let msg = match res {
            Ok(v) => {
                let lat = v.get("latency_ms").and_then(Value::as_i64).unwrap_or(0);
                let mdl = str_field(&v, "model");
                let reply = str_field(&v, "reply");
                ctx.toast(format!("AI 接口连接成功（{} ms）", lat), false);
                format!("连接成功 · 模型：{} · 延迟 {} ms · 试译：「{}」", mdl, lat, reply)
            }
            Err(e) => {
                let err_txt = e.advice();
                ctx.toast(err_txt.clone(), true);
                format!("连接失败：{}", err_txt)
            }
        };
        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_pref_ai_testing(false);
                ui.set_pref_ai_test_status(msg.into());
            }
        });
    });
}

fn apply_asr_snapshot_to_ui(ctx: &AppCtx, v: &Value) {
    let enabled = v.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let default_model = str_field(v, "default_model");
    let backend = str_field(v, "backend");
    let language = str_field(v, "language");
    let auto_translate = v.get("auto_translate").and_then(Value::as_bool).unwrap_or(true);
    let mirror_base = str_field(v, "mirror_base");

    let mut sv_dl = false;
    let mut ko_dl = false;
    let mut tb_dl = false;
    if let Some(models) = v.get("models").and_then(Value::as_array) {
        for m in models {
            let key = str_field(m, "key");
            let dl = m.get("downloaded").and_then(Value::as_bool).unwrap_or(false);
            match key.as_str() {
                "sensevoice-small" => sv_dl = dl,
                "kotoba-whisper" => ko_dl = dl,
                "whisper-turbo" => tb_dl = dl,
                _ => {}
            }
        }
    }

    let eng = v.get("engine").unwrap_or(&Value::Null);
    let cpu_ready = eng.get("cpu_ready").and_then(Value::as_bool).unwrap_or(false);
    let gpu_ready = eng.get("gpu_ready").and_then(Value::as_bool).unwrap_or(false);
    let ffmpeg_ready = eng.get("ffmpeg_ready").and_then(Value::as_bool).unwrap_or(false);

    let hw = v.get("hardware").unwrap_or(&Value::Null);
    let has_vulkan = hw.get("has_vulkan").and_then(Value::as_bool).unwrap_or(false);
    let has_cuda = hw.get("has_cuda").and_then(Value::as_bool).unwrap_or(false);
    let gpu_render_active = hw.get("gpu_render_active").and_then(Value::as_bool).unwrap_or(false);
    let hw_reason = str_field(hw, "reason");
    let recommended_mode = str_field(hw, "recommended_mode");

    let mut legacy_count = 0i32;
    let mut legacy_bytes = 0u64;
    if let Some(arr) = v.get("legacy_models").and_then(Value::as_array) {
        legacy_count = arr.len() as i32;
        for item in arr {
            legacy_bytes += item.get("size").and_then(Value::as_u64).unwrap_or(0);
        }
    }
    let legacy_size = fmt_bytes(legacy_bytes);

    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_pref_asr_enabled(enabled);
            if !default_model.is_empty() {
                ui.set_pref_asr_default_model(default_model.into());
            }
            if !backend.is_empty() {
                ui.set_pref_asr_backend(backend.into());
            }
            if !language.is_empty() {
                ui.set_pref_asr_language(language.into());
            }
            ui.set_pref_asr_auto_translate(auto_translate);
            ui.set_pref_asr_mirror_base(mirror_base.into());
            ui.set_pref_asr_model_sensevoice_dl(sv_dl);
            ui.set_pref_asr_model_kotoba_dl(ko_dl);
            ui.set_pref_asr_model_turbo_dl(tb_dl);
            ui.set_pref_asr_cpu_ready(cpu_ready);
            ui.set_pref_asr_gpu_ready(gpu_ready);
            ui.set_pref_asr_ffmpeg_ready(ffmpeg_ready);
            ui.set_pref_asr_has_vulkan(has_vulkan);
            ui.set_pref_asr_has_cuda(has_cuda);
            ui.set_pref_asr_gpu_render_active(gpu_render_active);
            ui.set_pref_asr_hw_reason(hw_reason.into());
            if !recommended_mode.is_empty() {
                ui.set_pref_asr_recommended_mode(recommended_mode.into());
            }
            ui.set_pref_asr_legacy_count(legacy_count);
            ui.set_pref_asr_legacy_size(legacy_size.into());
        }
    });
}

pub fn refresh_asr(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        if let Ok(v) = ctx.core.prefs_get_asr(json!({})) {
            apply_asr_snapshot_to_ui(&ctx, &v);
        }
    });
}

pub fn save_asr_prefs(
    ctx: &AppCtx,
    enabled: bool,
    default_model: String,
    backend: String,
    language: String,
    auto_translate: bool,
    mirror_base: String,
) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        match ctx.core.prefs_set_asr(json!({
            "enabled": enabled,
            "default_model": default_model,
            "backend": backend,
            "language": language,
            "auto_translate": auto_translate,
            "mirror_base": mirror_base,
        })) {
            Ok(v) => {
                apply_asr_snapshot_to_ui(&ctx, &v);
                ctx.toast("已保存 AI 听译设置", false);
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

pub fn download_asr_engine(ctx: &AppCtx, mode: String) {
    let ui_weak = ctx.ui.clone();
    let mode_label = match mode.as_str() {
        "cpu" => "CPU 引擎",
        "gpu" => "GPU 引擎",
        "ffmpeg" => "FFmpeg",
        _ => "CPU + GPU 双引擎",
    };
    let start_msg = format!("正在准备下载 {}…", mode_label);
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_pref_asr_downloading(true);
            ui.set_pref_asr_download_percent(0);
            ui.set_pref_asr_download_status(start_msg.into());
        }
    });
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let res = ctx.core.prefs_download_asr_engine(json!({ "mode": mode }));
        let (ok_msg, is_err) = match res {
            Ok(v) => {
                apply_asr_snapshot_to_ui(&ctx, &v);
                ctx.toast(format!("{} 安装完成", mode_label), false);
                (format!("{} 已就绪", mode_label), false)
            }
            Err(e) => {
                let err = e.advice();
                ctx.toast(err.clone(), true);
                (format!("下载失败：{}", err), true)
            }
        };
        let _ = is_err;
        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_pref_asr_downloading(false);
                ui.set_pref_asr_download_status(ok_msg.into());
            }
        });
    });
}

pub fn download_asr_model(ctx: &AppCtx, model: String, mirror_base: String) {
    let ui_weak = ctx.ui.clone();
    let start_msg = format!("正在下载模型 {}…", model);
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_pref_asr_downloading(true);
            ui.set_pref_asr_download_percent(0);
            ui.set_pref_asr_download_status(start_msg.into());
        }
    });
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let res = ctx.core.prefs_download_asr_model(json!({
            "model": model,
            "mirror_base": mirror_base,
        }));
        let msg = match res {
            Ok(v) => {
                apply_asr_snapshot_to_ui(&ctx, &v);
                ctx.toast("模型下载完成", false);
                "模型已下载就绪".to_string()
            }
            Err(e) => {
                let err = e.advice();
                ctx.toast(err.clone(), true);
                format!("模型下载失败：{}", err)
            }
        };
        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_pref_asr_downloading(false);
                ui.set_pref_asr_download_status(msg.into());
            }
        });
    });
}

pub fn delete_asr_model(ctx: &AppCtx, model: String) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        match ctx.core.prefs_delete_asr_model(json!({ "model": model })) {
            Ok(v) => {
                apply_asr_snapshot_to_ui(&ctx, &v);
                ctx.toast("已删除听写模型", false);
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

pub fn purge_legacy_asr_models(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        match ctx.core.prefs_purge_legacy_whisper_models(json!({})) {
            Ok(v) => {
                if let Some(st) = v.get("settings") {
                    apply_asr_snapshot_to_ui(&ctx, st);
                }
                let removed = v.get("removed").and_then(Value::as_u64).unwrap_or(0);
                let freed = v.get("freed_bytes").and_then(Value::as_u64).unwrap_or(0);
                ctx.toast(format!("已清理 {} 个旧模型，释放 {}", removed, fmt_bytes(freed)), false);
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

pub fn handle_asr_download_progress(ctx: &AppCtx, data: &Value) {
    let stage = str_field(data, "stage");
    let pct = data.get("percent").and_then(Value::as_i64).unwrap_or(0) as i32;
    let done = data.get("done").and_then(Value::as_u64).unwrap_or(0);
    let total = data.get("total").and_then(Value::as_u64).unwrap_or(0);
    let msg = if total > 0 {
        format!("{} · {}%（{} / {}）", stage, pct, fmt_bytes(done), fmt_bytes(total))
    } else {
        format!("{} · {}", stage, fmt_bytes(done))
    };
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_pref_asr_downloading(true);
            ui.set_pref_asr_download_percent(pct.clamp(0, 100));
            ui.set_pref_asr_download_status(msg.into());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_nav_search_matches_chinese_and_english_keywords() {
        assert!(tab_matches(0, ""));
        assert!(tab_matches(0, "深色"));
        assert!(!tab_matches(0, "mpv.conf"));
        assert!(tab_matches(1, "mpv.conf"));
        assert!(tab_matches(1, "字幕 黑边"));
        assert!(tab_matches(8, "AI 翻译 DeepSeek"));
        assert!(tab_matches(8, "听译 SenseVoice GPU"));
        assert!(tab_matches(2, "Anime4K"));
        assert!(tab_matches(2, "补帧"));
        assert!(tab_matches(3, "弹幕"));
        assert!(tab_matches(4, "SOCKS5"));
        assert!(tab_matches(4, "优选"));
        assert!(tab_matches(5, "Trakt"));
        assert!(tab_matches(6, "快捷键"));
        assert!(tab_matches(7, "备份"));
        assert!(tab_matches(7, "TMDB MDBList"));
    }

    #[test]
    fn shader_subtitles_cover_all_official_anime4k_levels() {
        for id in ["off", "ak_a", "ak_b", "ak_c", "ak_aa", "ak_bb", "ak_ca"] {
            assert!(!shader_subtitle_for(id).is_empty());
        }
    }
}
