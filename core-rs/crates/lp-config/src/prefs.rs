//! 播放与全局偏好（对齐 core/config/prefs.go，所有非零默认值显式绑定 serde default）。

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::account::norm_line_url;

pub const SPEED_MIN: f64 = 0.25;
pub const SPEED_MAX: f64 = 4.0;
pub const PREFETCH_CACHE_MIN: i64 = 64 * 1024 * 1024;
pub const PREFETCH_CACHE_MAX: i64 = 4 * 1024 * 1024 * 1024;
pub const PRELOAD_HEAD_MB_MAX: i64 = 512;
pub const WATCHED_MIN_PERCENT: i64 = 50;
pub const SUB_SCALE_MIN: f64 = 0.2;
pub const SUB_SCALE_MAX: f64 = 4.0;
pub const SUB_POS_MAX: i32 = 150;
pub const SUB_BORDER_MAX: f64 = 10.0;
pub const DANMAKU_SCALE_MIN: f64 = 0.1;
pub const DANMAKU_SCALE_MAX: f64 = 4.0;
pub const DANMAKU_SPEED_MIN: f64 = 0.1;
pub const DANMAKU_SPEED_MAX: f64 = 4.0;
pub const DANMAKU_LINES_MAX: i32 = 999;
pub const DANMAKU_AREA_MIN: f64 = 0.10;
pub const SEARCH_HISTORY_MAX: usize = 50;

fn d_true() -> bool { true }
fn d_one_f64() -> f64 { 1.0 }
fn d_ten_i32() -> i32 { 10 }
fn d_neg_one_i32() -> i32 { -1 }
fn d_neg_one_f64() -> f64 { -1.0 }
fn d_three_i32() -> i32 { 3 }
fn d_prefetch_cache() -> i64 { 128 * 1024 * 1024 }
fn d_preload_head() -> i64 { 32 }
fn d_watched_pct() -> i64 { 90 }
fn d_detail_blur() -> i32 { 40 }
fn d_all() -> String { "all".to_string() }
fn d_hwdec() -> String { "auto-safe".to_string() }
fn d_video_renderer() -> String { "gpu-next".to_string() }
fn d_interp_eco() -> String { "balanced".to_string() }
fn d_stable() -> String { "stable".to_string() }

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SkipRange {
    #[serde(default)]
    pub intro_start: f64,
    #[serde(default)]
    pub intro_end: f64,
    #[serde(default)]
    pub outro_start: f64,
    #[serde(default)]
    pub outro_end: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub outro_len: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub outro_tail: f64,
}

fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AITranslatePrefs {
    #[serde(default = "d_ai_provider")]
    pub provider: String,
    #[serde(default = "d_ai_base")]
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "d_ai_model")]
    pub model: String,
    #[serde(default = "d_ai_lang")]
    pub target_lang: String,
    #[serde(default = "d_one_i32")]
    pub style_preset: i32,
    #[serde(default = "d_ai_layout")]
    pub layout_order: String,
    #[serde(default)]
    pub force_style: bool,
    #[serde(default = "d_ai_bilingual")]
    pub bilingual_mode: String,
    #[serde(default = "d_three_i32")]
    pub concurrency: i32,
    #[serde(default)]
    pub glossary: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub custom_orig_font: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub custom_trans_font: String,
    #[serde(default = "d_orig_size", skip_serializing_if = "is_zero_i32")]
    pub custom_orig_size: i32,
    #[serde(default = "d_trans_size", skip_serializing_if = "is_zero_i32")]
    pub custom_trans_size: i32,
    #[serde(default = "d_line_gap", skip_serializing_if = "is_zero_i32")]
    pub custom_line_gap: i32,
    #[serde(default = "d_orig_color", skip_serializing_if = "String::is_empty")]
    pub custom_orig_color: String,
    #[serde(default = "d_black_color", skip_serializing_if = "String::is_empty")]
    pub custom_orig_outline: String,
    #[serde(default = "d_white_color", skip_serializing_if = "String::is_empty")]
    pub custom_trans_color: String,
    #[serde(default = "d_black_color", skip_serializing_if = "String::is_empty")]
    pub custom_trans_outline: String,
}

fn d_ai_provider() -> String { "deepseek".into() }
fn d_ai_base() -> String { "https://api.deepseek.com".into() }
fn d_ai_model() -> String { "deepseek-chat".into() }
fn d_ai_lang() -> String { "zh-CN".into() }
fn d_one_i32() -> i32 { 1 }
fn d_ai_layout() -> String { "trans_top".into() }
fn d_ai_bilingual() -> String { "bilingual".into() }
fn d_orig_size() -> i32 { 72 }
fn d_trans_size() -> i32 { 56 }
fn d_line_gap() -> i32 { 4 }
fn d_orig_color() -> String { "#FFD54F".into() }
fn d_black_color() -> String { "#000000".into() }
fn d_white_color() -> String { "#FFFFFF".into() }
fn is_zero_i32(v: &i32) -> bool { *v == 0 }

impl Default for AITranslatePrefs {
    fn default() -> Self {
        Self {
            provider: d_ai_provider(),
            base_url: d_ai_base(),
            api_key: String::new(),
            model: d_ai_model(),
            target_lang: d_ai_lang(),
            style_preset: 1,
            layout_order: d_ai_layout(),
            force_style: false,
            bilingual_mode: d_ai_bilingual(),
            concurrency: 3,
            glossary: String::new(),
            custom_orig_font: String::new(),
            custom_trans_font: String::new(),
            custom_orig_size: 72,
            custom_trans_size: 56,
            custom_line_gap: 4,
            custom_orig_color: d_orig_color(),
            custom_orig_outline: d_black_color(),
            custom_trans_color: d_white_color(),
            custom_trans_outline: d_black_color(),
        }
    }
}

impl AITranslatePrefs {
    pub fn clamped(mut self) -> Self {
        let p = self.provider.trim().to_lowercase();
        self.provider = match p.as_str() {
            "deepseek" | "openai" | "siliconflow" | "ollama" | "custom" => p,
            _ => "deepseek".to_string(),
        };
        self.base_url = self.base_url.trim().trim_end_matches('/').to_string();
        if self.base_url.is_empty() {
            self.base_url = match self.provider.as_str() {
                "deepseek" => "https://api.deepseek.com".into(),
                "openai" => "https://api.openai.com/v1".into(),
                "siliconflow" => "https://api.siliconflow.cn/v1".into(),
                "ollama" => "http://127.0.0.1:11434/v1".into(),
                _ => String::new(),
            };
        }
        self.api_key = self.api_key.trim().to_string();
        self.model = self.model.trim().to_string();
        if self.model.is_empty() {
            self.model = match self.provider.as_str() {
                "deepseek" => "deepseek-chat".into(),
                "openai" => "gpt-4o-mini".into(),
                "siliconflow" => "Qwen/Qwen2.5-7B-Instruct".into(),
                "ollama" => "qwen2.5:7b".into(),
                _ => String::new(),
            };
        }
        if self.target_lang.trim().is_empty() {
            self.target_lang = "zh-CN".into();
        }
        if !(1..=4).contains(&self.style_preset) {
            self.style_preset = 1;
        }
        if self.layout_order != "trans_bottom" {
            self.layout_order = "trans_top".into();
        }
        if self.bilingual_mode != "target_only" {
            self.bilingual_mode = "bilingual".into();
        }
        if self.concurrency < 1 {
            self.concurrency = 3;
        } else if self.concurrency > 6 {
            self.concurrency = 6;
        }
        self.glossary = self.glossary.trim().to_string();
        self.custom_orig_font = self.custom_orig_font.trim().to_string();
        self.custom_trans_font = self.custom_trans_font.trim().to_string();
        self.custom_orig_size = if self.custom_orig_size == 0 {
            72
        } else {
            self.custom_orig_size.clamp(28, 120)
        };
        self.custom_trans_size = if self.custom_trans_size == 0 {
            56
        } else {
            self.custom_trans_size.clamp(28, 120)
        };
        self.custom_line_gap = self.custom_line_gap.clamp(-20, 60);
        self.custom_orig_color = normalize_hex_rgb(&self.custom_orig_color, "#FFD54F");
        self.custom_orig_outline = normalize_hex_rgb(&self.custom_orig_outline, "#000000");
        self.custom_trans_color = normalize_hex_rgb(&self.custom_trans_color, "#FFFFFF");
        self.custom_trans_outline = normalize_hex_rgb(&self.custom_trans_outline, "#000000");
        self
    }
}

fn normalize_hex_rgb(raw: &str, fallback: &str) -> String {
    let s = raw.trim().trim_start_matches('#');
    if s.len() == 6 && s.chars().all(|c| c.is_ascii_hexdigit()) {
        format!("#{}", s.to_ascii_uppercase())
    } else {
        fallback.to_string()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ASRPrefs {
    #[serde(default = "d_true")]
    pub enabled: bool,
    #[serde(default = "d_asr_model")]
    pub default_model: String,
    #[serde(default = "d_auto")]
    pub backend: String,
    #[serde(default = "d_auto")]
    pub language: String,
    #[serde(default = "d_true")]
    pub auto_translate: bool,
    #[serde(default)]
    pub mirror_base: String,
}

fn d_asr_model() -> String { "whisper-turbo".into() }
fn d_auto() -> String { "auto".into() }

impl Default for ASRPrefs {
    fn default() -> Self {
        Self {
            enabled: true,
            default_model: d_asr_model(),
            backend: d_auto(),
            language: d_auto(),
            auto_translate: true,
            mirror_base: String::new(),
        }
    }
}

impl ASRPrefs {
    pub fn clamped(mut self) -> Self {
        let m = self.default_model.trim().to_lowercase();
        self.default_model = match m.as_str() {
            "sensevoice-small" | "kotoba-whisper" | "whisper-turbo" => m,
            _ => "whisper-turbo".into(),
        };
        let b = self.backend.trim().to_lowercase();
        self.backend = match b.as_str() {
            "auto" | "cpu" | "gpu" => b,
            _ => "auto".into(),
        };
        let l = self.language.trim().to_lowercase();
        self.language = match l.as_str() {
            "auto" | "ja" | "ko" | "en" | "zh" => l,
            _ => "auto".into(),
        };
        self.mirror_base = self.mirror_base.trim().trim_end_matches('/').to_string();
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Prefs {
    #[serde(default)]
    pub audio_lang: Option<String>,
    #[serde(default)]
    pub sub_lang: Option<String>,
    #[serde(default = "d_true")]
    pub sub_enabled: bool,

    #[serde(default)]
    pub danmaku_enabled: bool,
    #[serde(default = "d_one_f64")]
    pub danmaku_area: f64,
    #[serde(default = "d_one_f64")]
    pub danmaku_scale: f64,
    #[serde(default = "d_one_f64")]
    pub danmaku_opacity: f64,
    #[serde(default = "d_one_f64")]
    pub danmaku_speed: f64,
    #[serde(default = "d_ten_i32")]
    pub danmaku_top_lines: i32,
    #[serde(default = "d_ten_i32")]
    pub danmaku_bottom_lines: i32,
    #[serde(default)]
    pub danmaku_merge: bool,
    #[serde(default)]
    pub danmaku_bold: bool,
    #[serde(default)]
    pub danmaku_heatmap: bool,
    #[serde(default)]
    pub danmaku_blockwords: Vec<String>,
    #[serde(default)]
    pub danmaku_block_users: Vec<String>,

    #[serde(default)]
    pub version_regex: String,
    #[serde(default)]
    pub sub_regex: String,
    #[serde(default)]
    pub audio_regex: String,

    #[serde(default)]
    pub cross_server_resume: bool,
    #[serde(default)]
    pub cross_server_writeback: bool,
    #[serde(default = "d_all")]
    pub cross_server_writeback_range: String,
    #[serde(default = "d_true")]
    pub cross_server_writeback_progress: bool,

    #[serde(default)]
    pub prefetch_servers: Vec<String>,
    #[serde(default)]
    pub prefetch_lines: Vec<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub cf_pinned_lines: HashMap<String, String>,
    #[serde(default = "d_three_i32")]
    pub prefetch_threads: i32,
    #[serde(default = "d_prefetch_cache")]
    pub prefetch_cache_bytes: i64,

    #[serde(default = "d_true")]
    pub preload_enabled: bool,
    #[serde(default = "d_preload_head")]
    pub preload_head_mb: i64,

    #[serde(default = "d_hwdec")]
    pub hwdec: String,
    #[serde(default = "d_one_f64")]
    pub default_speed: f64,
    #[serde(default)]
    pub shader_level: String,
    #[serde(default)]
    pub shader_tier: String,
    #[serde(default)]
    pub shader_by_series: HashMap<String, String>,
    #[serde(default)]
    pub interp_level: String,
    #[serde(default)]
    pub interp_by_series: HashMap<String, String>,
    #[serde(default = "d_interp_eco")]
    pub interp_eco_mode: String,
    #[serde(default = "d_true")]
    pub interp_skip_4k: bool,
    #[serde(default = "d_true")]
    pub interp_pause_shader: bool,

    #[serde(default)]
    pub skip_intro: bool,
    #[serde(default)]
    pub skip_outro: bool,
    #[serde(default)]
    pub skip_auto: bool,
    #[serde(default = "d_true")]
    pub skip_use_online: bool,
    #[serde(default)]
    pub skip_overrides: HashMap<String, SkipRange>,

    #[serde(default = "d_true")]
    pub preview_thumbs: bool,
    #[serde(default = "d_true")]
    pub dolby_auto_sw: bool,
    #[serde(default = "d_true")]
    pub fast_seek: bool,
    #[serde(default = "d_video_renderer")]
    pub video_renderer: String,
    #[serde(default)]
    pub external_player: String,
    #[serde(default)]
    pub external_player_default: bool,
    #[serde(default)]
    pub screenshot_dir: Option<String>,

    #[serde(default)]
    pub shortcuts: HashMap<String, String>,
    #[serde(default)]
    pub hide_collection_servers: Vec<String>,

    #[serde(default = "d_stable")]
    pub update_channel: String,
    #[serde(default)]
    pub update_proxy: String,
    #[serde(default)]
    pub actor_avatar_source: String,

    #[serde(default)]
    pub tmdb_api_key: String,
    #[serde(default)]
    pub mdblist_api_key: String,
    #[serde(default)]
    pub dandanplay_app_id: String,
    #[serde(default)]
    pub dandanplay_app_secret: String,

    #[serde(default = "d_all")]
    pub api_scope_mode: String,
    #[serde(default)]
    pub api_allowed_servers: Vec<String>,
    #[serde(default)]
    pub icon_sources_extra: Vec<String>,
    #[serde(default)]
    pub update_auto_check_optin: bool,

    #[serde(default)]
    pub window_w: i32,
    #[serde(default)]
    pub window_h: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_x: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_y: Option<i32>,
    #[serde(default)]
    pub window_max: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player_volume: Option<f64>,

    #[serde(default = "d_watched_pct")]
    pub watched_threshold_percent: i64,
    #[serde(default)]
    pub ui_font: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub search_history: Vec<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub source_lines: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub dev_mode: bool,

    #[serde(default = "d_true")]
    pub calendar_notify: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub calendar_unlock_order: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub active_theme: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub theme_failed: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub active_wallpaper: String,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub episode_desc: HashMap<String, bool>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub library_view: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub library_sort: String,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub library_sort_by_view: HashMap<String, String>,

    #[serde(default)]
    pub sub_scale: f64,
    #[serde(default = "d_neg_one_i32")]
    pub sub_pos: i32,
    #[serde(default = "d_neg_one_f64")]
    pub sub_border_size: f64,
    #[serde(default)]
    pub sub_bold: bool,
    #[serde(default)]
    pub sub_scale_by_window: Option<bool>,
    #[serde(default = "d_detail_blur")]
    pub detail_blur: i32,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_translate: Option<AITranslatePrefs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asr: Option<ASRPrefs>,

    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            audio_lang: None,
            sub_lang: None,
            sub_enabled: true,
            danmaku_enabled: false,
            danmaku_area: 1.0,
            danmaku_scale: 1.0,
            danmaku_opacity: 1.0,
            danmaku_speed: 1.0,
            danmaku_top_lines: 10,
            danmaku_bottom_lines: 10,
            danmaku_merge: false,
            danmaku_bold: false,
            danmaku_heatmap: false,
            danmaku_blockwords: Vec::new(),
            danmaku_block_users: Vec::new(),
            version_regex: String::new(),
            sub_regex: String::new(),
            audio_regex: String::new(),
            cross_server_resume: false,
            cross_server_writeback: false,
            cross_server_writeback_range: "all".into(),
            cross_server_writeback_progress: true,
            prefetch_servers: Vec::new(),
            prefetch_lines: Vec::new(),
            cf_pinned_lines: HashMap::new(),
            prefetch_threads: 3,
            prefetch_cache_bytes: 128 * 1024 * 1024,
            preload_enabled: true,
            preload_head_mb: 32,
            hwdec: "auto-safe".into(),
            default_speed: 1.0,
            shader_level: String::new(),
            shader_tier: String::new(),
            shader_by_series: HashMap::new(),
            interp_level: String::new(),
            interp_by_series: HashMap::new(),
            interp_eco_mode: "balanced".into(),
            interp_skip_4k: true,
            interp_pause_shader: true,
            skip_intro: false,
            skip_outro: false,
            skip_auto: false,
            skip_use_online: true,
            skip_overrides: HashMap::new(),
            preview_thumbs: true,
            dolby_auto_sw: true,
            fast_seek: true,
            video_renderer: "gpu-next".into(),
            external_player: String::new(),
            external_player_default: false,
            screenshot_dir: None,
            shortcuts: HashMap::new(),
            hide_collection_servers: Vec::new(),
            update_channel: "stable".into(),
            update_proxy: String::new(),
            actor_avatar_source: String::new(),
            tmdb_api_key: String::new(),
            mdblist_api_key: String::new(),
            dandanplay_app_id: String::new(),
            dandanplay_app_secret: String::new(),
            api_scope_mode: "all".into(),
            api_allowed_servers: Vec::new(),
            icon_sources_extra: Vec::new(),
            update_auto_check_optin: false,
            window_w: 0,
            window_h: 0,
            window_x: None,
            window_y: None,
            window_max: false,
            player_volume: None,
            watched_threshold_percent: 90,
            ui_font: String::new(),
            search_history: Vec::new(),
            source_lines: HashMap::new(),
            dev_mode: false,
            calendar_notify: true,
            calendar_unlock_order: String::new(),
            active_theme: String::new(),
            theme_failed: String::new(),
            active_wallpaper: String::new(),
            episode_desc: HashMap::new(),
            library_view: String::new(),
            library_sort: String::new(),
            library_sort_by_view: HashMap::new(),
            sub_scale: 0.0,
            sub_pos: -1,
            sub_border_size: -1.0,
            sub_bold: false,
            sub_scale_by_window: None,
            detail_blur: 40,
            ai_translate: None,
            asr: None,
            rest: Map::new(),
        }
    }
}

impl Prefs {
    pub fn from_raw(raw: Option<&Value>) -> Self {
        let Some(v) = raw else {
            return Self::default();
        };
        if v.is_null() {
            return Self::default();
        }
        let mut cleaned = v.clone();
        crate::strip_null_fields(&mut cleaned);
        serde_json::from_value::<Self>(cleaned)
            .unwrap_or_default()
            .clamped()
    }

    pub fn ai_translate_of(&self) -> AITranslatePrefs {
        self.ai_translate
            .clone()
            .map(AITranslatePrefs::clamped)
            .unwrap_or_default()
    }

    pub fn asr_of(&self) -> ASRPrefs {
        self.asr.clone().map(ASRPrefs::clamped).unwrap_or_default()
    }

    pub fn gpu_render_active(&self) -> bool {
        let s = self.shader_level.trim().to_lowercase();
        let i = self.interp_level.trim().to_lowercase();
        (!s.is_empty() && s != "off") || (!i.is_empty() && i != "off")
    }

    pub fn clamped(mut self) -> Self {
        if !(SPEED_MIN..=SPEED_MAX).contains(&self.default_speed) {
            self.default_speed = 1.0;
        }
        self.prefetch_threads = self.prefetch_threads.clamp(2, 4);
        self.prefetch_cache_bytes = self
            .prefetch_cache_bytes
            .clamp(PREFETCH_CACHE_MIN, PREFETCH_CACHE_MAX);
        self.preload_head_mb = self.preload_head_mb.clamp(0, PRELOAD_HEAD_MB_MAX);
        self.detail_blur = self.detail_blur.clamp(0, 100);
        match self.cross_server_writeback_range.trim().to_lowercase().as_str() {
            "all" | "first" | "latest" => {}
            _ => self.cross_server_writeback_range = "all".into(),
        }
        if self.hwdec.trim().is_empty() {
            self.hwdec = "auto-safe".into();
        }
        if self.update_channel != "stable" && self.update_channel != "prerelease" {
            self.update_channel = "stable".into();
        }
        if self.api_scope_mode != "selected" {
            self.api_scope_mode = "all".into();
        }
        if !(WATCHED_MIN_PERCENT..=100).contains(&self.watched_threshold_percent) {
            self.watched_threshold_percent = 90;
        }
        if self.sub_scale != 0.0 && !(SUB_SCALE_MIN..=SUB_SCALE_MAX).contains(&self.sub_scale) {
            self.sub_scale = 0.0;
        }
        if !(0..=SUB_POS_MAX).contains(&self.sub_pos) {
            self.sub_pos = -1;
        }
        if !(0.0..=SUB_BORDER_MAX).contains(&self.sub_border_size) {
            self.sub_border_size = -1.0;
        }
        if !(DANMAKU_AREA_MIN..=1.0).contains(&self.danmaku_area) {
            self.danmaku_area = 1.0;
        }
        if !(DANMAKU_SCALE_MIN..=DANMAKU_SCALE_MAX).contains(&self.danmaku_scale) {
            self.danmaku_scale = 1.0;
        }
        if self.danmaku_opacity <= 0.0 || self.danmaku_opacity > 1.0 {
            self.danmaku_opacity = 1.0;
        }
        if !(DANMAKU_SPEED_MIN..=DANMAKU_SPEED_MAX).contains(&self.danmaku_speed) {
            self.danmaku_speed = 1.0;
        }
        if self.danmaku_top_lines < 0 || self.danmaku_top_lines > DANMAKU_LINES_MAX {
            self.danmaku_top_lines = DANMAKU_LINES_MAX;
        }
        if self.danmaku_bottom_lines < 0 || self.danmaku_bottom_lines > DANMAKU_LINES_MAX {
            self.danmaku_bottom_lines = DANMAKU_LINES_MAX;
        }
        if let Some(ai) = self.ai_translate.take() {
            self.ai_translate = Some(ai.clamped());
        }
        if let Some(asr) = self.asr.take() {
            self.asr = Some(asr.clamped());
        }
        self
    }

    pub fn collections_enabled_for(&self, server: &str) -> bool {
        !self.hide_collection_servers.iter().any(|s| s == server)
    }

    pub fn watched_at(&self, pos: f64, runtime: f64) -> bool {
        if runtime <= 0.0 || pos <= 0.0 {
            return false;
        }
        pos / runtime * 100.0 >= self.watched_threshold_percent as f64
    }

    pub fn api_enabled_for_server(&self, canonical_server: &str) -> bool {
        if self.api_scope_mode != "selected" {
            return true;
        }
        let target = norm_line_url(canonical_server);
        if target.is_empty() {
            return false;
        }
        self.api_allowed_servers
            .iter()
            .any(|s| norm_line_url(s) == target)
    }

    pub fn prefetch_enabled_for(&self, server: &str) -> bool {
        self.prefetch_servers.iter().any(|s| s == server)
    }

    pub fn prefetch_enabled_for_line(&self, server: &str, line_url: &str) -> bool {
        let want = norm_line_url(line_url);
        if self.prefetch_lines.iter().any(|l| norm_line_url(l) == want) {
            return true;
        }
        if self.prefetch_lines.is_empty() {
            return self.prefetch_enabled_for(server);
        }
        false
    }
}

pub fn clamp_search_history(input: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in input {
        let s = raw.trim();
        if s.is_empty() || !seen.insert(s.to_string()) {
            continue;
        }
        out.push(s.to_string());
        if out.len() >= SEARCH_HISTORY_MAX {
            break;
        }
    }
    out
}
