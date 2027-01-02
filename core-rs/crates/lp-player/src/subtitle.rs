//! 字幕样式、次字幕、截图、mpv.conf 过滤、字幕缓存与多路径字幕提取（对齐 subtitle.go / subtext.go / extract_sub.go / mkv_cached.go）。

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use lp_bus::{BusError, E_INTERNAL, E_INVALID, E_NOTFOUND, E_UNSUPPORTED, E_UPSTREAM};
use lp_config::{
    Prefs,
    prefs::{SUB_BORDER_MAX, SUB_POS_MAX, SUB_SCALE_MAX, SUB_SCALE_MIN},
};
use lp_emby::EmbeddedSub;

use crate::engine::{command, prop, prop_f, set_prop};
use crate::playback::current;
use crate::prefs_cmds::last_mpv_error;
use crate::warm::local_source;

// ---------------------------------------------------------------- FFmpeg 路径解析钩子（Phase 4 lp-transcribe 注入）

type FfmpegResolverFn = Arc<dyn Fn() -> Option<String> + Send + Sync>;
static FFMPEG_RESOLVER: OnceLock<RwLock<Option<FfmpegResolverFn>>> = OnceLock::new();

pub fn register_ffmpeg_resolver(f: FfmpegResolverFn) {
    let cell = FFMPEG_RESOLVER.get_or_init(|| RwLock::new(None));
    if let Ok(mut g) = cell.write() {
        *g = Some(f);
    }
}

pub fn resolve_ffmpeg_bin() -> Option<String> {
    if let Some(cell) = FFMPEG_RESOLVER.get() {
        if let Ok(g) = cell.read() {
            if let Some(ref f) = *g {
                if let Some(p) = f() {
                    if !p.is_empty() {
                        return Some(p);
                    }
                }
            }
        }
    }
    // 兜底：检查 exe 同级或 PATH 中的 ffmpeg
    let exe_name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p = dir.join(exe_name);
            if p.is_file() {
                return Some(p.to_string_lossy().to_string());
            }
        }
    }
    if let Ok(path_env) = std::env::var("PATH") {
        let sep = if cfg!(windows) { ';' } else { ':' };
        for d in path_env.split(sep) {
            let p = PathBuf::from(d).join(exe_name);
            if p.is_file() {
                return Some(p.to_string_lossy().to_string());
            }
        }
    }
    None
}

pub fn hide_cmd_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

// ---------------------------------------------------------------- 字幕样式 + mpv.conf

pub fn should_set_font(font: &str) -> bool {
    let f = font.trim();
    !f.is_empty() && f != "默认"
}

fn set_sub_font(font: &str) {
    if should_set_font(font) {
        set_prop("sub-font", font);
    }
}

fn clamp_sub_scale(scale: f64) -> f64 {
    scale.clamp(SUB_SCALE_MIN, SUB_SCALE_MAX)
}

fn set_sub_scale(scale: f64) {
    set_prop("sub-scale", &format!("{:.2}", clamp_sub_scale(scale)));
}

fn clamp_sub_pos(pos: f64) -> i32 {
    (pos.clamp(0.0, SUB_POS_MAX as f64) + 0.5) as i32
}

fn set_sub_position(prop_name: &str, pos: f64) {
    set_prop(prop_name, &clamp_sub_pos(pos).to_string());
}

fn clamp_sub_border(px: f64) -> f64 {
    px.clamp(0.0, SUB_BORDER_MAX)
}

fn set_sub_border(px: f64) {
    let v = format!("{:.2}", clamp_sub_border(px));
    set_prop("sub-outline-size", &v);
    set_prop("sub-border-size", &v);
    set_prop("sub-outline-color", "#FF000000");
    set_prop("sub-border-color", "#FF000000");
}

fn set_sub_bold(on: bool) {
    set_prop("sub-bold", if on { "yes" } else { "no" });
}

fn set_sub_scale_by_window(on: bool) {
    set_prop("sub-scale-by-window", if on { "yes" } else { "no" });
}

#[derive(Serialize)]
struct SubStyleReply {
    scale: f64,
    position: i32,
    border_size: f64,
    bold: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    scale_by_window: Option<bool>,
    scale_max: f64,
    scale_min: f64,
    position_max: i32,
    border_max: f64,
}

fn sub_style_of(p: &Prefs) -> SubStyleReply {
    SubStyleReply {
        scale: p.sub_scale,
        position: p.sub_pos,
        border_size: p.sub_border_size,
        bold: p.sub_bold,
        scale_by_window: p.sub_scale_by_window,
        scale_max: SUB_SCALE_MAX,
        scale_min: SUB_SCALE_MIN,
        position_max: SUB_POS_MAX,
        border_max: SUB_BORDER_MAX,
    }
}

pub fn apply_sub_style() {
    let p = lp_config::current().prefs_of();
    if p.sub_scale != 0.0 {
        set_sub_scale(p.sub_scale);
    }
    if p.sub_pos >= 0 {
        set_sub_position("sub-pos", p.sub_pos as f64);
    }
    if p.sub_border_size >= 0.0 {
        set_sub_border(p.sub_border_size);
    }
    if p.sub_bold {
        set_sub_bold(true);
    }
    if let Some(sbw) = p.sub_scale_by_window {
        set_sub_scale_by_window(sbw);
    }
}

fn resolve_screenshot_dir(configured: Option<&str>) -> String {
    if let Some(d) = configured.map(str::trim).filter(|s| !s.is_empty()) {
        return d.to_string();
    }
    #[cfg(windows)]
    if let Ok(home) = std::env::var("USERPROFILE") {
        if !home.is_empty() {
            return PathBuf::from(home)
                .join("Pictures")
                .join("LinPlayer")
                .to_string_lossy()
                .to_string();
        }
    }
    #[cfg(not(windows))]
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home)
                .join("Pictures")
                .join("LinPlayer")
                .to_string_lossy()
                .to_string();
        }
    }
    lp_paths::root()
        .join("screenshots")
        .to_string_lossy()
        .to_string()
}

fn user_conf_path() -> PathBuf {
    lp_paths::root().join("mpv").join("mpv.conf")
}

pub fn sanitize_mpv_conf(text: &str) -> (String, Vec<String>) {
    let mut dropped = Vec::new();
    let mut out_lines = Vec::new();
    for ln in text.split('\n') {
        let t = ln.trim();
        if t.is_empty() || t.starts_with('#') || t.starts_with('[') {
            out_lines.push(ln.to_string());
            continue;
        }
        let key = t
            .split('=')
            .next()
            .unwrap_or(t)
            .trim()
            .trim_start_matches('-')
            .to_ascii_lowercase();
        let banned = matches!(
            key.as_str(),
            "vo" | "wid" | "gpu-context" | "opengl-es" | "config" | "config-dir" | "include" | "terminal"
        );
        if banned {
            dropped.push(t.to_string());
            out_lines.push(format!("# [LinPlayer 忽略] {ln}"));
        } else {
            out_lines.push(ln.to_string());
        }
    }
    (out_lines.join("\n"), dropped)
}

pub fn ensure_conf_dir() -> String {
    let p = user_conf_path();
    let Ok(bytes) = fs::read(&p) else {
        return String::new();
    };
    if bytes.is_empty() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    let (clean, dropped) = sanitize_mpv_conf(&text);
    for d in dropped {
        lp_bus::logf("warn", &format!("mpv.conf 里这一行被忽略(它会砸掉画面输出):{d}"));
    }
    let dir = p.parent().unwrap_or_else(|| Path::new(".")).join("effective");
    if let Err(e) = fs::create_dir_all(&dir) {
        lp_bus::logf("warn", &format!("生成 mpv 有效配置目录失败,本次不读用户配置: {e}"));
        return String::new();
    }
    if let Err(e) = fs::write(dir.join("mpv.conf"), clean) {
        lp_bus::logf("warn", &format!("写有效 mpv.conf 失败,本次不读用户配置: {e}"));
        return String::new();
    }
    dir.to_string_lossy().to_string()
}

#[derive(Serialize)]
struct MpvConfReply {
    text: String,
    path: String,
    active: bool,
}

fn mpv_conf_now() -> MpvConfReply {
    let p = user_conf_path();
    let text = fs::read_to_string(&p).unwrap_or_default();
    let active = p.is_file();
    MpvConfReply {
        text,
        path: p.to_string_lossy().to_string(),
        active,
    }
}

fn write_user_conf(text: &str) -> Result<(), String> {
    let p = user_conf_path();
    if text.trim().is_empty() {
        if p.exists() {
            fs::remove_file(&p).map_err(|e| format!("删除 mpv.conf 失败: {e}"))?;
        }
        return Ok(());
    }
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("建 mpv 配置目录失败: {e}"))?;
    }
    fs::write(&p, text).map_err(|e| format!("写入 mpv.conf 失败: {e}"))
}

// ---------------------------------------------------------------- 字幕缓存 + 提取

pub fn sub_cache_dir() -> PathBuf {
    lp_paths::cache_dir().join("subs")
}

pub fn cache_subtitle(text: &str, format: &str) -> Result<String, String> {
    let f = match format.trim().to_ascii_lowercase().as_str() {
        "ass" | "ssa" => "ass",
        "vtt" => "vtt",
        _ => "srt",
    };
    let dir = sub_cache_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("建字幕缓存目录失败: {e}"))?;
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    let sum = hex::encode(&h.finalize()[..10]);
    let p = dir.join(format!("{sum}.{f}"));
    if !p.exists() {
        fs::write(&p, text).map_err(|e| format!("写字幕缓存失败: {e}"))?;
    }
    Ok(p.to_string_lossy().to_string())
}

#[cfg(target_os = "android")]
const SUB_FETCH_MAX_BYTES: usize = 8 * 1024 * 1024;
#[cfg(target_os = "android")]
const SUB_LOCAL_MAX_BYTES: usize = 16 * 1024 * 1024;
#[cfg(target_os = "android")]
const SUB_FETCH_TIMEOUT: Duration = Duration::from_secs(8);

fn tld_from_lang_hint(lang_hint: Option<&str>) -> Option<&'static [u8]> {
    let s = lang_hint?.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    if s.contains("cht")
        || s.contains("hant")
        || s.contains("big5")
        || s.contains("tw")
        || s.contains("hk")
        || s == "tc"
    {
        return Some(b"tw");
    }
    if s.contains("chi")
        || s.contains("zho")
        || s.contains("zh")
        || s.contains("chs")
        || s.contains("hans")
        || s.contains("gb")
        || s.contains("cn")
        || s == "sc"
    {
        return Some(b"cn");
    }
    if s.contains("jpn") || s == "ja" || s.contains("jp") {
        return Some(b"jp");
    }
    if s.contains("kor") || s == "ko" || s.contains("kr") {
        return Some(b"kr");
    }
    None
}

fn detect_bomless_utf16(raw: &[u8]) -> Option<&'static encoding_rs::Encoding> {
    let sample_len = raw.len().min(512) & !1;
    if sample_len < 4 || raw.len() % 2 != 0 {
        return None;
    }
    let pairs = sample_len / 2;
    let mut even_nul = 0usize;
    let mut odd_nul = 0usize;
    for chunk in raw[..sample_len].chunks_exact(2) {
        if chunk[0] == 0 {
            even_nul += 1;
        }
        if chunk[1] == 0 {
            odd_nul += 1;
        }
    }
    // ASS / SRT / VTT 头部含大量 ASCII 字符，UTF-16LE 表现为奇数字节密集为 0x00，UTF-16BE 反之。
    if odd_nul * 5 >= pairs * 2 && even_nul * 10 <= pairs {
        Some(encoding_rs::UTF_16LE)
    } else if even_nul * 5 >= pairs * 2 && odd_nul * 10 <= pairs {
        Some(encoding_rs::UTF_16BE)
    } else {
        None
    }
}

/// 将任意常见字符集（UTF-8 / UTF-16 / GB18030 / GBK / Big5 / Shift-JIS / EUC-KR / Windows-1252）
/// 的文本字幕字节解码为规范 UTF-8。遇到图形/二进制字幕（非 UTF-16 含 0x00）返回 `None`。
pub fn decode_subtitle_to_utf8(
    raw: &[u8],
    lang_hint: Option<&str>,
) -> Option<(String, &'static str)> {
    if raw.is_empty() {
        return Some((String::new(), "utf-8"));
    }
    if raw.starts_with(&[0xEF, 0xBB, 0xBF]) {
        if let Ok(s) = std::str::from_utf8(&raw[3..]) {
            if !s.as_bytes().contains(&0) {
                return Some((s.to_string(), "utf-8-bom"));
            }
        }
    }
    if raw.starts_with(&[0xFF, 0xFE]) {
        let (s, _) = encoding_rs::UTF_16LE.decode_without_bom_handling(&raw[2..]);
        return Some((s.into_owned(), "utf-16le"));
    }
    if raw.starts_with(&[0xFE, 0xFF]) {
        let (s, _) = encoding_rs::UTF_16BE.decode_without_bom_handling(&raw[2..]);
        return Some((s.into_owned(), "utf-16be"));
    }

    if raw.contains(&0) {
        let enc = detect_bomless_utf16(raw)?;
        let (s, _) = enc.decode_without_bom_handling(raw);
        return Some((s.into_owned(), enc.name()));
    }

    if let Ok(s) = std::str::from_utf8(raw) {
        return Some((s.to_string(), "utf-8"));
    }

    let mut det = chardetng::EncodingDetector::new();
    let probe = &raw[..raw.len().min(256 * 1024)];
    det.feed(probe, probe.len() == raw.len());
    let tld = tld_from_lang_hint(lang_hint);
    let mut enc = det.guess(tld, true);

    // 短 GBK/GB18030 字幕在大量 ASCII ASS 标签包裹下偶发被保守猜成 windows-1252：
    // 若 GB18030 可零替换字符完整解码且包含汉字，则优先采信 GB18030。
    if enc == encoding_rs::WINDOWS_1252 {
        if let Some(decoded) =
            encoding_rs::GB18030.decode_without_bom_handling_and_without_replacement(raw)
        {
            let cjk = decoded
                .chars()
                .filter(|&c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
                .take(2)
                .count();
            if cjk >= 2 {
                return Some((decoded.into_owned(), "gb18030"));
            }
        }
        // 带中文语言线索时也允许容错回落 GB18030（兼容个别含生僻/损坏字节的旧字幕）
        if matches!(tld, Some(b"cn")) {
            enc = encoding_rs::GB18030;
        }
    }

    // GB18030 严格兼容全部 GBK 码位且额外支持四字节扩展汉字，统一用 GB18030 解码更稳妥
    if enc == encoding_rs::GBK {
        enc = encoding_rs::GB18030;
    }

    let (text, _) = enc.decode_without_bom_handling(raw);
    Some((text.into_owned(), enc.name()))
}

pub fn sniff_subtitle_format(text: &str, url_or_path: &str) -> &'static str {
    let head: String = text.chars().take(1024).collect();
    if head.contains("[Script Info]")
        || head.contains("[V4+ Styles]")
        || head.contains("[V4 Styles]")
    {
        return "ass";
    }
    if head.trim_start().starts_with("WEBVTT") {
        return "vtt";
    }
    let clean = url_or_path
        .split(['?', '#'])
        .next()
        .unwrap_or(url_or_path)
        .to_ascii_lowercase();
    if clean.ends_with(".ass") || clean.ends_with(".ssa") {
        "ass"
    } else if clean.ends_with(".vtt") {
        "vtt"
    } else {
        "srt"
    }
}

#[cfg(target_os = "android")]
fn is_bitmap_sub_path(url_or_path: &str) -> bool {
    let clean = url_or_path
        .split(['?', '#'])
        .next()
        .unwrap_or(url_or_path)
        .to_ascii_lowercase();
    clean.ends_with(".sup") || clean.ends_with(".idx")
}

#[cfg(target_os = "android")]
fn fetch_sub_bytes(
    url: &str,
    headers: &HashMap<String, String>,
    ua: &str,
) -> Result<Vec<u8>, String> {
    let client = lp_httpx::client_for_url(lp_httpx::Lane::Api, url);
    let url_owned = url.to_string();
    let headers_owned = headers.clone();
    let ua_owned = ua.to_string();
    lp_httpx::runtime().block_on(async move {
        let mut req = client.get(&url_owned).timeout(SUB_FETCH_TIMEOUT);
        if !ua_owned.trim().is_empty() {
            req = req.header(reqwest::header::USER_AGENT, ua_owned.trim());
        }
        for (k, v) in &headers_owned {
            if !k.trim().is_empty() && !v.is_empty() {
                req = req.header(k.trim(), v.as_str());
            }
        }
        let mut resp = req.send().await.map_err(|e| format!("拉取外挂字幕失败: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("外挂字幕 HTTP {}", resp.status().as_u16()));
        }
        if let Some(len) = resp.content_length() {
            if len as usize > SUB_FETCH_MAX_BYTES {
                return Err(format!("外挂字幕体积超过上限 ({len} B)"));
            }
        }
        let mut buf = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("读取外挂字幕流失败: {e}"))?
        {
            if buf.len().saturating_add(chunk.len()) > SUB_FETCH_MAX_BYTES {
                return Err("外挂字幕体积超过 8 MiB 上限".into());
            }
            buf.extend_from_slice(&chunk);
        }
        Ok(buf)
    })
}

/// 安卓端 `libmpv.so` 未编入 `libiconv / uchardet`，无法自行将 GBK / GB18030 / UTF-16 等
/// 外挂字幕转码为 UTF-8。此函数在安卓端 `sub-add` 之前拉取/读取外挂文本字幕并转码缓存为 UTF-8；
/// 任何失败均安全回退原地址，不影响正常挂载。Windows 端 `libmpv-2.dll` 原生带 iconv/uchardet，直通返回。
pub fn prepare_external_sub_for_mpv(
    url_or_path: &str,
    lang_hint: Option<&str>,
    title: &str,
    headers: &HashMap<String, String>,
    ua: &str,
) -> String {
    #[cfg(not(target_os = "android"))]
    {
        let _ = (lang_hint, title, headers, ua);
        return url_or_path.to_string();
    }

    #[cfg(target_os = "android")]
    {
        let raw_ref = url_or_path.trim();
        if raw_ref.is_empty() || is_bitmap_sub_path(raw_ref) {
            return url_or_path.to_string();
        }
        let low = raw_ref.to_ascii_lowercase();
        let is_http = low.starts_with("http://") || low.starts_with("https://");
        let bytes = if is_http {
            match fetch_sub_bytes(raw_ref, headers, ua) {
                Ok(b) => b,
                Err(e) => {
                    lp_bus::logf("warn", &format!("外挂字幕预转码拉取跳过({title}): {e}"));
                    return url_or_path.to_string();
                }
            }
        } else {
            let p = Path::new(raw_ref);
            let Ok(meta) = fs::metadata(p) else {
                return url_or_path.to_string();
            };
            if !meta.is_file() || meta.len() as usize > SUB_LOCAL_MAX_BYTES {
                return url_or_path.to_string();
            }
            match fs::read(p) {
                Ok(b) => b,
                Err(_) => return url_or_path.to_string(),
            }
        };

        let Some((utf8, enc_name)) = decode_subtitle_to_utf8(&bytes, lang_hint) else {
            return url_or_path.to_string();
        };
        // 本地文件本身已是无 BOM UTF-8 时直接挂载原路径，零额外落盘
        if !is_http && enc_name == "utf-8" {
            return url_or_path.to_string();
        }
        let fmt = sniff_subtitle_format(&utf8, raw_ref);
        match cache_subtitle(&utf8, fmt) {
            Ok(cached) => {
                if enc_name != "utf-8" {
                    lp_bus::logf(
                        "info",
                        &format!("外挂字幕已转码 UTF-8 ({enc_name} -> utf-8, .{fmt}): {title}"),
                    );
                }
                cached
            }
            Err(e) => {
                lp_bus::logf("warn", &format!("外挂字幕缓存失败({title}): {e}"));
                url_or_path.to_string()
            }
        }
    }
}

pub fn sub_id_of() -> i32 {
    prop("sid").trim().parse().unwrap_or(0)
}

#[derive(Debug, Clone)]
pub struct MpvSubTrack {
    pub id: i32,
    pub sub_order: i32,
    pub ff_index: i64,
    pub external: bool,
    pub ext_file: String,
    pub codec: String,
    pub lang: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExtractedSubtitle {
    pub track_id: i32,
    pub format: String,
    pub text: String,
    pub track_lang: String,
    pub track_title: String,
    pub codec: String,
    pub source: String,
    pub partial: bool,
    pub cached_start_sec: f64,
    pub cached_end_sec: f64,
}

pub fn is_bitmap_codec(codec: &str) -> bool {
    let c = codec.trim().to_ascii_lowercase();
    matches!(
        c.as_str(),
        "pgs"
            | "pgssub"
            | "hdmv_pgs_subtitle"
            | "dvdsub"
            | "dvd_subtitle"
            | "dvbsub"
            | "dvb_subtitle"
            | "vobsub"
            | "xsub"
    ) || c.contains("pgs")
        || c.contains("dvdsub")
        || c.contains("vobsub")
}

pub fn lookup_sub_track(track_id: i32) -> Option<MpvSubTrack> {
    let n: usize = prop("track-list/count").trim().parse().ok()?;
    let mut embedded_order = 0i32;
    for i in 0..n {
        let p = format!("track-list/{i}/");
        if prop(&format!("{p}type")).trim() != "sub" {
            continue;
        }
        let ext_file = prop(&format!("{p}external-filename")).trim().to_string();
        let is_ext = prop(&format!("{p}external")) == "yes" || !ext_file.is_empty();
        let cur_order = if !is_ext {
            let o = embedded_order;
            embedded_order += 1;
            o
        } else {
            -1
        };
        let id: i32 = prop(&format!("{p}id")).trim().parse().unwrap_or(-1);
        if id != track_id {
            continue;
        }
        let ff: i64 = prop(&format!("{p}ff-index")).trim().parse().unwrap_or(-1);
        return Some(MpvSubTrack {
            id,
            sub_order: cur_order,
            ff_index: ff,
            external: is_ext,
            ext_file,
            codec: prop(&format!("{p}codec")).trim().to_ascii_lowercase(),
            lang: prop(&format!("{p}lang")).trim().to_string(),
            title: prop(&format!("{p}title")).trim().to_string(),
        });
    }
    None
}

pub fn find_sub_track_by_file(target_path: &str) -> i32 {
    let want = target_path.trim();
    if want.is_empty() {
        return 0;
    }
    let want_p = Path::new(want);
    let n: usize = prop("track-list/count").trim().parse().unwrap_or(0);
    for i in 0..n {
        let p = format!("track-list/{i}/");
        if prop(&format!("{p}type")).trim() != "sub" {
            continue;
        }
        let ext = prop(&format!("{p}external-filename")).trim().to_string();
        if ext.is_empty() {
            continue;
        }
        let matched = if cfg!(windows) {
            ext.eq_ignore_ascii_case(want) || Path::new(&ext) == want_p
        } else {
            Path::new(&ext) == want_p
        };
        if matched {
            if let Ok(id) = prop(&format!("{p}id")).trim().parse::<i32>() {
                if id > 0 {
                    return id;
                }
            }
        }
    }
    0
}

pub fn is_chinese_sub_lang(lang: &str) -> bool {
    let l = lang.trim().to_ascii_lowercase();
    matches!(
        l.as_str(),
        "zh" | "chi" | "zho" | "chs" | "cht" | "zh-cn" | "zh-tw" | "zh-hk" | "zh-hans" | "zh-hant" | "cmn" | "yue"
    ) || l.starts_with("zh-")
        || l.starts_with("zh_")
}

pub fn is_ai_translated_track(tr: &MpvSubTrack, mounted_sub_id: i32, ai_cache_dir: &Path) -> bool {
    if mounted_sub_id > 0 && tr.id == mounted_sub_id {
        return true;
    }
    if tr.title.trim().starts_with("AI 翻译") {
        return true;
    }
    if !tr.ext_file.is_empty() {
        let ext = Path::new(&tr.ext_file);
        if cfg!(windows) {
            let a = ext.to_string_lossy().to_ascii_lowercase();
            let b = ai_cache_dir.to_string_lossy().to_ascii_lowercase();
            if !b.is_empty() && a.starts_with(&b) {
                return true;
            }
        } else if ext.starts_with(ai_cache_dir) {
            return true;
        }
    }
    false
}

pub fn find_first_non_ai_sub_track_id(mounted_sub_id: i32, ai_cache_dir: &Path) -> i32 {
    let n: usize = prop("track-list/count").trim().parse().unwrap_or(0);
    let mut fallback = 0;
    for i in 0..n {
        let p = format!("track-list/{i}/");
        if prop(&format!("{p}type")).trim() != "sub" {
            continue;
        }
        let id: i32 = prop(&format!("{p}id")).trim().parse().unwrap_or(0);
        if id <= 0 {
            continue;
        }
        let Some(tr) = lookup_sub_track(id) else {
            continue;
        };
        if is_ai_translated_track(&tr, mounted_sub_id, ai_cache_dir) || is_bitmap_codec(&tr.codec) {
            continue;
        }
        if fallback == 0 {
            fallback = id;
        }
        if !is_chinese_sub_lang(&tr.lang) {
            return id;
        }
    }
    fallback
}

pub fn mount_or_reload_ai_sub_track(out_path: &str, style_name: &str, prev_sub_id: i32) -> i32 {
    let title = format!("AI 翻译 · {style_name}");
    if prev_sub_id > 0 && lookup_sub_track(prev_sub_id).is_some() {
        let sid_s = prev_sub_id.to_string();
        if command(&["sub-reload", &sid_s]).is_ok() {
            set_prop("sid", &sid_s);
            return prev_sub_id;
        }
    }
    let existing = find_sub_track_by_file(out_path);
    if existing > 0 {
        let sid_s = existing.to_string();
        if command(&["sub-reload", &sid_s]).is_ok() {
            set_prop("sid", &sid_s);
            return existing;
        }
    }
    let _ = command(&["sub-add", out_path, "select", &title]);
    let found = find_sub_track_by_file(out_path);
    if found > 0 {
        set_prop("sid", &found.to_string());
        found
    } else {
        sub_id_of()
    }
}

pub fn format_of(src: &str, text: &str) -> String {
    let clean = src.split('?').next().unwrap_or(src);
    let ext = Path::new(clean)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "ass" | "ssa" => return "ass".into(),
        "vtt" => return "vtt".into(),
        "srt" => return "srt".into(),
        _ => {}
    }
    let head: String = text.chars().take(200).collect();
    if head.contains("[Script Info]") {
        "ass".into()
    } else if head.trim_start().starts_with("WEBVTT") {
        "vtt".into()
    } else {
        "srt".into()
    }
}

fn read_subtitle_source(src: &str) -> Result<String, String> {
    if src.starts_with("http://") || src.starts_with("https://") {
        let u = src.to_string();
        let client = lp_httpx::client_for_url(lp_httpx::Lane::Api, &u);
        return lp_httpx::runtime().block_on(async move {
            let resp = client
                .get(&u)
                .timeout(Duration::from_secs(30))
                .send()
                .await
                .map_err(|e| e.to_string())?;
            let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        });
    }
    fs::read_to_string(src).map_err(|e| e.to_string())
}

fn fetch_emby_subtitle(u: &str, headers: &HashMap<String, String>) -> Result<String, String> {
    let url = u.to_string();
    let hdrs = headers.clone();
    let client = lp_httpx::client_for_url(lp_httpx::Lane::Emby, &url);
    lp_httpx::runtime().block_on(async move {
        let mut req = client.get(&url).timeout(Duration::from_secs(45));
        for (k, v) in hdrs {
            req = req.header(k, v);
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        let code = resp.status().as_u16();
        if !(200..300).contains(&code) {
            return Err(format!("HTTP {code}"));
        }
        let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
        let take = bytes.len().min(16 * 1024 * 1024);
        Ok(String::from_utf8_lossy(&bytes[..take]).into_owned())
    })
}

fn match_embedded_sub<'a>(list: &'a [EmbeddedSub], tr: &MpvSubTrack) -> Option<&'a EmbeddedSub> {
    if tr.ff_index >= 0 {
        if let Some(es) = list.iter().find(|e| e.index == tr.ff_index) {
            return Some(es);
        }
    }
    if tr.sub_order >= 0 && (tr.sub_order as usize) < list.len() {
        return Some(&list[tr.sub_order as usize]);
    }
    None
}

fn ffmpeg_sub_format(codec: &str) -> &'static str {
    match codec.trim().to_ascii_lowercase().as_str() {
        "ass" | "ssa" => "ass",
        "webvtt" | "vtt" => "vtt",
        _ => "srt",
    }
}

pub fn extract_subtitle_with_ffmpeg(
    ffmpeg_bin: &str,
    input: &str,
    ff_index: i64,
    sub_order: i32,
    out_fmt: &str,
    start_sec: f64,
    end_sec: f64,
) -> Result<String, String> {
    let map_spec = if ff_index >= 0 {
        format!("0:{ff_index}")
    } else if sub_order >= 0 {
        format!("0:s:{sub_order}")
    } else {
        "0:s:0".to_string()
    };
    let (mux_fmt, codec_arg) = match out_fmt.to_ascii_lowercase().as_str() {
        "ass" => ("ass", "ass"),
        "vtt" => ("webvtt", "webvtt"),
        _ => ("srt", "srt"),
    };
    let mut args = vec![
        "-nostdin".to_string(),
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
    ];
    if start_sec > 0.0 {
        args.push("-ss".into());
        args.push(format!("{start_sec:.3}"));
    }
    args.push("-i".into());
    args.push(input.to_string());
    if start_sec > 0.0 || (end_sec > start_sec && end_sec > 0.0) {
        args.push("-copyts".into());
    }
    if end_sec > start_sec && end_sec > 0.0 {
        args.push("-to".into());
        args.push(format!("{end_sec:.3}"));
    }
    args.extend([
        "-map".into(),
        map_spec,
        "-vn".into(),
        "-an".into(),
        "-c:s".into(),
        codec_arg.into(),
        "-f".into(),
        mux_fmt.into(),
        "pipe:1".into(),
    ]);

    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args(&args);
    hide_cmd_window(&mut cmd);
    let out = cmd.output().map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !stdout.is_empty() {
        return Ok(stdout);
    }
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !stderr.is_empty() {
        let tail: String = stderr.chars().rev().take(240).collect::<String>().chars().rev().collect();
        Err(tail)
    } else {
        Err("未抽取出任何字幕内容".into())
    }
}

pub fn select_cached_time_window(spans: &[[f64; 2]], dur: f64, pos: f64) -> Option<(f64, f64)> {
    if spans.is_empty() {
        return None;
    }
    if dur <= 0.0 {
        return Some((0.0, 0.0));
    }
    for sp in spans {
        let s = (sp[0] * dur).max(0.0);
        let e = (sp[1] * dur).min(dur);
        if e <= s {
            continue;
        }
        if pos >= s - 5.0 && pos <= e + 5.0 {
            return Some((s, e));
        }
    }
    let mut best = None;
    let mut best_len = 0.0;
    for sp in spans {
        let s = (sp[0] * dur).max(0.0);
        let e = (sp[1] * dur).min(dur);
        if e - s > best_len {
            best_len = e - s;
            best = Some((s, e));
        }
    }
    best
}

pub fn contiguous_head_end_sec(spans: &[[f64; 2]], dur: f64) -> f64 {
    if spans.is_empty() || dur <= 0.0 {
        return 0.0;
    }
    if spans[0][0] * dur <= 5.0 {
        return (spans[0][1] * dur).min(dur).max(0.0);
    }
    0.0
}

// ---------------------------------------------------------------- MKV 只读缓存 Cluster 拼接直喂 pipe:0

const EBML_MAGIC: [u8; 4] = [0x1A, 0x45, 0xDF, 0xA3];
const MKV_CLUSTER_MAGIC: [u8; 4] = [0x1F, 0x43, 0xB6, 0x75];

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn fetch_cached_range(u: &str, start: i64, end: i64) -> Result<(Vec<u8>, i64), String> {
    let url = u.to_string();
    let client = lp_httpx::client_for_url(lp_httpx::Lane::Api, &url);
    lp_httpx::runtime().block_on(async move {
        let mut buf = Vec::new();
        let mut cur = start;
        let mut total_size = 0i64;
        while cur <= end {
            let resp = match client
                .get(&url)
                .header("Range", format!("bytes={cur}-{end}"))
                .timeout(Duration::from_secs(15))
                .send()
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    if !buf.is_empty() {
                        return Ok((buf, total_size));
                    }
                    return Err(e.to_string());
                }
            };
            let code = resp.status().as_u16();
            if code == 416 {
                break;
            }
            if code != 206 && code != 200 {
                if !buf.is_empty() {
                    return Ok((buf, total_size));
                }
                return Err(format!("HTTP {code}"));
            }
            if total_size == 0 {
                if let Some(cr) = resp.headers().get("content-range").and_then(|v| v.to_str().ok()) {
                    if let Some((_, tot)) = cr.rsplit_once('/') {
                        total_size = tot.trim().parse().unwrap_or(0);
                    }
                }
            }
            let chunk = resp.bytes().await.unwrap_or_default();
            if chunk.is_empty() {
                break;
            }
            cur += chunk.len() as i64;
            buf.extend_from_slice(&chunk);
            if code == 200 {
                break;
            }
        }
        Ok((buf, total_size))
    })
}

pub fn build_cached_mkv_span_stream(
    cached_url: &str,
    span_start_ratio: f64,
    span_end_ratio: f64,
    start_hint_ratio: f64,
) -> Result<(Vec<u8>, Vec<u8>, bool), String> {
    if span_end_ratio <= span_start_ratio {
        return Err("无效的缓存比例区间".into());
    }
    let (mut head_buf, total_size) = fetch_cached_range(cached_url, 0, 4 * 1024 * 1024 - 1)?;
    if head_buf.len() < 64 || !head_buf.starts_with(&EBML_MAGIC) {
        return Err("非 MKV 头或头部未缓存".into());
    }
    let mut first_cluster = find_bytes(&head_buf, &MKV_CLUSTER_MAGIC);
    if first_cluster.is_none() && total_size > head_buf.len() as i64 {
        if let Ok((b2, _)) = fetch_cached_range(cached_url, 0, 8 * 1024 * 1024 - 1) {
            if b2.len() > head_buf.len() {
                head_buf = b2;
                first_cluster = find_bytes(&head_buf, &MKV_CLUSTER_MAGIC);
            }
        }
    }
    let Some(first_off) = first_cluster.filter(|&o| o > 0 && o <= head_buf.len()) else {
        return Err("未能定位 MKV 第一个 Cluster 边界".into());
    };
    let mkv_header = head_buf[..first_off].to_vec();
    if total_size <= 0 {
        return Err("未知媒体总大小".into());
    }
    let mut eff_start = span_start_ratio;
    if start_hint_ratio > eff_start && start_hint_ratio < span_end_ratio - 0.002 {
        eff_start = start_hint_ratio;
    }
    let byte_start = ((eff_start * total_size as f64) as i64).max(first_off as i64);
    let mut byte_end = (span_end_ratio * total_size as f64) as i64 - 1;
    if byte_end <= byte_start {
        return Err("目标缓存字节区间为空".into());
    }
    const MAX_SPAN_BYTES: i64 = 96 * 1024 * 1024;
    let mut truncated = false;
    if byte_end - byte_start + 1 > MAX_SPAN_BYTES {
        byte_end = byte_start + MAX_SPAN_BYTES - 1;
        truncated = true;
    }
    let (span_data, _) = fetch_cached_range(cached_url, byte_start, byte_end)?;
    if span_data.len() < 32 {
        return Err("读取目标缓存区间失败".into());
    }
    let Some(cluster_off) = find_bytes(&span_data, &MKV_CLUSTER_MAGIC) else {
        return Err("目标缓存区间内未对齐到有效 MKV Cluster".into());
    };
    Ok((mkv_header, span_data[cluster_off..].to_vec(), truncated))
}

fn extract_subtitle_from_cached_mkv_span(
    ffmpeg_bin: &str,
    cached_url: &str,
    ff_index: i64,
    sub_order: i32,
    out_fmt: &str,
    r0: f64,
    r1: f64,
    hint: f64,
) -> Result<(String, bool), String> {
    let (header, clusters, truncated) = build_cached_mkv_span_stream(cached_url, r0, r1, hint)?;
    let map_spec = if ff_index >= 0 {
        format!("0:{ff_index}")
    } else if sub_order >= 0 {
        format!("0:s:{sub_order}")
    } else {
        "0:s:0".to_string()
    };
    let (mux_fmt, codec_arg) = match out_fmt.to_ascii_lowercase().as_str() {
        "ass" => ("ass", "ass"),
        "vtt" => ("webvtt", "webvtt"),
        _ => ("srt", "srt"),
    };
    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args([
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-i",
        "pipe:0",
        "-copyts",
        "-map",
        &map_spec,
        "-vn",
        "-an",
        "-c:s",
        codec_arg,
        "-f",
        mux_fmt,
        "pipe:1",
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    hide_cmd_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        std::thread::spawn(move || {
            let _ = stdin.write_all(&header);
            let _ = stdin.write_all(&clusters);
        });
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !stdout.is_empty() {
        return Ok((stdout, truncated));
    }
    Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
}

pub fn extract_audio_from_cached_mkv_span(
    ffmpeg_bin: &str,
    cached_url: &str,
    r0: f64,
    r1: f64,
    hint: f64,
    start_sec: f64,
    dur_sec: f64,
    out_wav: &str,
) -> Result<(), String> {
    let (header, clusters, _) = build_cached_mkv_span_stream(cached_url, r0, r1, hint)?;
    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args([
        "-nostdin",
        "-y",
        "-hide_banner",
        "-loglevel",
        "error",
        "-i",
        "pipe:0",
        "-copyts",
        "-ss",
        &format!("{start_sec:.3}"),
        "-t",
        &format!("{dur_sec:.3}"),
        "-vn",
        "-ar",
        "16000",
        "-ac",
        "1",
        "-f",
        "wav",
        out_wav,
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
    hide_cmd_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        std::thread::spawn(move || {
            let _ = stdin.write_all(&header);
            let _ = stdin.write_all(&clusters);
        });
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "ffmpeg 缓存音频切片失败: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let sz = fs::metadata(out_wav).map(|m| m.len()).unwrap_or(0);
    if sz < 1024 {
        return Err("缓存音频切片为空".into());
    }
    Ok(())
}

pub fn extract_subtitle_by_track_id(track_id: i32) -> Result<ExtractedSubtitle, BusError> {
    extract_subtitle_by_track_id_with_opts(track_id, false, 0.0)
}

pub fn extract_subtitle_by_track_id_with_opts(
    mut track_id: i32,
    skip_emby: bool,
    resume_hint_sec: f64,
) -> Result<ExtractedSubtitle, BusError> {
    if track_id <= 0 {
        let cur: i32 = prop("sid").trim().parse().unwrap_or(0);
        if cur <= 0 {
            return Err(BusError::new(
                E_NOTFOUND,
                "当前没有选中的字幕轨，请先选择一条外挂或内封文本字幕",
            ));
        }
        track_id = cur;
    }
    let Some(tr) = lookup_sub_track(track_id) else {
        return Err(BusError::new(E_NOTFOUND, format!("找不到第 {track_id} 号字幕轨")));
    };
    if is_bitmap_codec(&tr.codec) {
        return Err(BusError::new(
            E_UNSUPPORTED,
            format!(
                "图形字幕（{}）无法直接文本翻译，请选择外挂文本字幕或其它文本内封轨",
                tr.codec
            ),
        ));
    }

    if !tr.ext_file.is_empty() {
        let text = read_subtitle_source(&tr.ext_file)
            .map_err(|e| BusError::new(E_UPSTREAM, format!("读取外挂字幕失败: {e}")))?;
        if text.trim().is_empty() {
            return Err(BusError::new(E_NOTFOUND, "外挂字幕内容为空"));
        }
        let fmt = format_of(&tr.ext_file, &text);
        return Ok(ExtractedSubtitle {
            track_id,
            format: fmt,
            text,
            track_lang: tr.lang,
            track_title: tr.title,
            codec: tr.codec,
            source: "external".into(),
            partial: false,
            cached_start_sec: 0.0,
            cached_end_sec: 0.0,
        });
    }

    let mut emby_err: Option<String> = None;
    if !skip_emby {
        if let Some(target) = current() {
            if let Some(es) = match_embedded_sub(&target.embedded_subs, &tr) {
                if es.is_bitmap {
                    return Err(BusError::new(
                        E_UNSUPPORTED,
                        format!("图形字幕（{}）无法直接文本翻译，请选择文本字幕轨", es.codec),
                    ));
                }
                if !es.delivery_url.is_empty() {
                    match fetch_emby_subtitle(&es.delivery_url, &target.headers) {
                        Ok(text) if !text.trim().is_empty() => {
                            let fmt = format_of(&es.delivery_url, &text);
                            let lang = if !tr.lang.is_empty() {
                                tr.lang
                            } else {
                                es.lang.clone().unwrap_or_default()
                            };
                            let title = if !tr.title.is_empty() {
                                tr.title
                            } else {
                                es.title.clone()
                            };
                            let codec = if !tr.codec.is_empty() {
                                tr.codec
                            } else {
                                es.codec.clone()
                            };
                            return Ok(ExtractedSubtitle {
                                track_id,
                                format: fmt,
                                text,
                                track_lang: lang,
                                track_title: title,
                                codec,
                                source: "emby_embedded".into(),
                                partial: false,
                                cached_start_sec: 0.0,
                                cached_end_sec: 0.0,
                            });
                        }
                        Ok(_) => {}
                        Err(e) => {
                            lp_bus::logf(
                                "info",
                                &format!("Emby 服务端导出内封字幕未成功（可能是 .strm/302 直链），尝试本地缓存/FFmpeg 兜底: {e}"),
                            );
                            emby_err = Some(e);
                        }
                    }
                }
            }
        }
    }

    let (src, spans, kind) = local_source();
    if src.is_empty() {
        return Err(if let Some(e) = emby_err {
            BusError::new(
                E_UPSTREAM,
                format!("Emby 服务端无法导出该内封字幕（{e}），且当前未启用本地预取缓存；请开启多线程/本地缓存或改选外挂字幕"),
            )
        } else {
            BusError::new(
                E_NOTFOUND,
                format!("第 {track_id} 轨为内封字幕，但无法获取媒体源；请先开启本地缓存或改选外挂字幕"),
            )
        });
    }

    let Some(ffmpeg_bin) = resolve_ffmpeg_bin() else {
        return Err(if emby_err.is_some() {
            BusError::new(
                E_UPSTREAM,
                "服务端无法导出内封字幕（.strm/302 直链常见），本地兜底抽取需要 FFmpeg，但未检测到 ffmpeg.exe",
            )
        } else {
            BusError::new(
                E_NOTFOUND,
                "提取内封字幕需要 FFmpeg，请将 ffmpeg.exe 放到程序目录或系统 PATH 中",
            )
        });
    };

    let out_fmt = ffmpeg_sub_format(&tr.codec);
    if kind == "file" {
        let text = extract_subtitle_with_ffmpeg(
            &ffmpeg_bin,
            &src,
            tr.ff_index,
            tr.sub_order,
            out_fmt,
            0.0,
            0.0,
        )
        .map_err(|e| BusError::new(E_INTERNAL, format!("FFmpeg 提取本地内封字幕失败: {e}")))?;
        return Ok(ExtractedSubtitle {
            track_id,
            format: out_fmt.into(),
            text,
            track_lang: tr.lang,
            track_title: tr.title,
            codec: tr.codec,
            source: "local_ffmpeg".into(),
            partial: false,
            cached_start_sec: 0.0,
            cached_end_sec: 0.0,
        });
    }

    let dur = prop_f("duration");
    let pos = prop_f("time-pos").max(0.0);
    let Some((t_start, t_end)) = select_cached_time_window(&spans, dur, pos) else {
        return Err(BusError::new(
            E_NOTFOUND,
            "本地环形缓存尚无可用区间，请稍等片刻缓冲后再试，或改选外挂字幕",
        ));
    };

    let mut actual_start = t_start;
    let actual_end = t_end;
    let text = if t_start <= 5.0 {
        actual_start = 0.0;
        extract_subtitle_with_ffmpeg(&ffmpeg_bin, &src, tr.ff_index, tr.sub_order, out_fmt, 0.0, 0.0)
            .map_err(|e| BusError::new(E_UPSTREAM, format!("本地缓存提取字幕失败: {e}")))?
    } else {
        let ratio_span = spans
            .iter()
            .find(|sp| dur > 0.0 && (sp[0] * dur - t_start).abs() < 10.0)
            .copied();
        let mkv_try = ratio_span.and_then(|sp| {
            let hint = if resume_hint_sec > t_start && dur > 0.0 {
                resume_hint_sec / dur
            } else {
                0.0
            };
            extract_subtitle_from_cached_mkv_span(
                &ffmpeg_bin,
                &src,
                tr.ff_index,
                tr.sub_order,
                out_fmt,
                sp[0],
                sp[1],
                hint,
            )
            .ok()
        });
        if let Some((txt, _)) = mkv_try {
            txt
        } else {
            match extract_subtitle_with_ffmpeg(
                &ffmpeg_bin,
                &src,
                tr.ff_index,
                tr.sub_order,
                out_fmt,
                t_start,
                t_end,
            ) {
                Ok(t) if !t.trim().is_empty() => t,
                _ => {
                    actual_start = 0.0;
                    extract_subtitle_with_ffmpeg(
                        &ffmpeg_bin,
                        &src,
                        tr.ff_index,
                        tr.sub_order,
                        out_fmt,
                        0.0,
                        0.0,
                    )
                    .map_err(|e| {
                        BusError::new(
                            E_UPSTREAM,
                            format!("已从本地缓存尝试提取内封字幕（{t_start:.0}s~{t_end:.0}s）但未取得有效文本（{e}）；建议等待更多缓存或改选外挂字幕"),
                        )
                    })?
                }
            }
        }
    };

    Ok(ExtractedSubtitle {
        track_id,
        format: out_fmt.into(),
        text,
        track_lang: tr.lang,
        track_title: tr.title,
        codec: tr.codec,
        source: "cached_ffmpeg".into(),
        partial: actual_end > 0.0 && dur > 0.0 && (actual_start > 5.0 || actual_end < dur - 5.0),
        cached_start_sec: actual_start,
        cached_end_sec: actual_end,
    })
}

// ---------------------------------------------------------------- 命令注册

pub fn register_subtitle_commands() {
    lp_bus::register("player.setSubStyle", |_ctx, _seq, a| {
        if let Some(v) = a.get("font").and_then(Value::as_str) {
            set_sub_font(v);
        }
        let scale = a
            .get("scale")
            .and_then(|x| x.as_f64().or_else(|| x.as_i64().map(|n| n as f64)));
        if let Some(v) = scale {
            set_sub_scale(v);
        }
        let pos = a
            .get("position")
            .and_then(|x| x.as_f64().or_else(|| x.as_i64().map(|n| n as f64)));
        if let Some(v) = pos {
            set_sub_position("sub-pos", v);
        }
        let border = a
            .get("border_size")
            .and_then(|x| x.as_f64().or_else(|| x.as_i64().map(|n| n as f64)));
        if let Some(v) = border {
            set_sub_border(v);
        }
        let bold = a.get("bold").and_then(Value::as_bool);
        if let Some(v) = bold {
            set_sub_bold(v);
        }
        let sbw = a.get("scale_by_window").and_then(Value::as_bool);
        if let Some(v) = sbw {
            set_sub_scale_by_window(v);
        }
        if let Some(v) = a.get("background").and_then(Value::as_bool) {
            set_prop("sub-back-color", if v { "#80000000" } else { "#00000000" });
        }
        if let Some(v) = a.get("blend_mode").and_then(Value::as_str) {
            set_prop("blend-subtitles", v);
        }
        if scale.is_some()
            || pos.is_some()
            || border.is_some()
            || bold.is_some()
            || sbw.is_some()
        {
            lp_config::update_prefs(false, |p| {
                if let Some(v) = scale {
                    p.sub_scale = clamp_sub_scale(v);
                }
                if let Some(v) = pos {
                    p.sub_pos = clamp_sub_pos(v);
                }
                if let Some(v) = border {
                    p.sub_border_size = clamp_sub_border(v);
                }
                if let Some(v) = bold {
                    p.sub_bold = v;
                }
                if let Some(v) = sbw {
                    p.sub_scale_by_window = Some(v);
                }
            })
            .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))?;
        }
        Ok(json!({"ok": true}))
    });

    lp_bus::register("player.getSubStyle", |_ctx, _seq, _a| {
        Ok(serde_json::to_value(sub_style_of(&lp_config::current().prefs_of()))
            .unwrap_or(Value::Null))
    });

    lp_bus::register("player.setSecondarySub", |_ctx, _seq, a| {
        let mut id = a
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if id.is_empty() {
            id = "no".into();
        }
        set_prop("secondary-sid", &id);
        Ok(json!({"id": id}))
    });

    lp_bus::register("player.setSecondarySubOpts", |_ctx, _seq, a| {
        if let Some(v) = a
            .get("delay")
            .and_then(|x| x.as_f64().or_else(|| x.as_i64().map(|n| n as f64)))
        {
            set_prop("secondary-sub-delay", &format!("{v:.3}"));
        }
        if let Some(v) = a
            .get("position")
            .and_then(|x| x.as_f64().or_else(|| x.as_i64().map(|n| n as f64)))
        {
            set_sub_position("secondary-sub-pos", v);
        }
        if let Some(v) = a.get("ass_override").and_then(Value::as_str) {
            match v {
                "no" | "scale" | "force" | "strip" => set_prop("secondary-sub-ass-override", v),
                _ => {
                    return Err(BusError::new(
                        E_INVALID,
                        format!("未知的 ass_override: {v}(只认 no/scale/force/strip)"),
                    ));
                }
            }
        }
        Ok(json!({"ok": true}))
    });

    lp_bus::register("player.getScreenshotDir", |_ctx, _seq, _a| {
        let p = lp_config::current().prefs_of();
        let resolved = resolve_screenshot_dir(p.screenshot_dir.as_deref());
        Ok(json!({"dir": p.screenshot_dir.unwrap_or_default(), "resolved": resolved}))
    });

    lp_bus::register("player.setScreenshotDir", |_ctx, _seq, a| {
        let dir_arg = a.get("dir").and_then(Value::as_str).map(|s| s.trim().to_string());
        if let Some(ref d) = dir_arg {
            if !d.is_empty() {
                fs::create_dir_all(d)
                    .map_err(|e| BusError::new(E_INVALID, format!("这个目录建不出来: {e}")))?;
            }
        }
        let (dir_s, resolved) = lp_config::update_prefs(false, |p| {
            if let Some(d) = dir_arg {
                p.screenshot_dir = if d.is_empty() { None } else { Some(d) };
            }
            let dir_s = p.screenshot_dir.clone().unwrap_or_default();
            let resolved = resolve_screenshot_dir(p.screenshot_dir.as_deref());
            (dir_s, resolved)
        })
        .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))?;
        Ok(json!({"dir": dir_s, "resolved": resolved}))
    });

    lp_bus::register("player.screenshot", |_ctx, _seq, a| {
        let base = a
            .get("dir")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                resolve_screenshot_dir(lp_config::current().prefs_of().screenshot_dir.as_deref())
            });
        fs::create_dir_all(&base)
            .map_err(|e| BusError::new(E_INTERNAL, format!("建截图目录失败: {e}")))?;
        let at = (prop_f("time-pos").max(0.0)) as i64;
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let p = PathBuf::from(&base).join(format!("shot-{ts}-{at}s.png"));
        let ps = p.to_string_lossy().to_string();
        command(&["screenshot-to-file", &ps, "video"])
            .map_err(|e| BusError::new(E_INTERNAL, format!("截图失败: {e}")))?;
        Ok(json!({"path": ps}))
    });

    lp_bus::register("player.getMpvConf", |_ctx, _seq, _a| {
        Ok(serde_json::to_value(mpv_conf_now()).unwrap_or(Value::Null))
    });

    lp_bus::register("player.setMpvConf", |_ctx, _seq, a| {
        let text = a.get("text").and_then(Value::as_str).unwrap_or_default();
        write_user_conf(text).map_err(|e| BusError::new(E_INTERNAL, e))?;
        Ok(serde_json::to_value(mpv_conf_now()).unwrap_or(Value::Null))
    });

    lp_bus::register("player.opts", |_ctx, _seq, _a| {
        let mut out = serde_json::Map::new();
        for k in [
            "hwdec",
            "hwdec-current",
            "vo",
            "current-vo",
            "gpu-api",
            "gpu-context",
            "video-codec",
            "audio-codec-name",
            "container-fps",
            "estimated-vf-fps",
            "display-fps",
            "dwidth",
            "dheight",
            "video-format",
            "video-params/w",
            "video-params/h",
            "video-params/pixelformat",
            "video-params/hw-pixelformat",
            "video-params/primaries",
            "video-params/gamma",
            "video-bitrate",
            "audio-bitrate",
            "audio-params/channel-count",
            "audio-params/samplerate",
            "frame-drop-count",
            "decoder-frame-drop-count",
            "demuxer-cache-duration",
            "avsync",
            "file-format",
            "glsl-shaders",
            "vf",
            "interpolation",
            "tscale",
            "sub-scale",
            "sub-pos",
            "secondary-sub-ass-override",
            "speed",
            "volume",
        ] {
            out.insert(k.into(), json!(prop(k)));
        }
        out.insert("last_error".into(), json!(last_mpv_error()));
        Ok(Value::Object(out))
    });
}

#[cfg(test)]
mod encoding_tests {
    use super::*;

    #[test]
    fn decodes_gbk_and_gb18030_ass_to_utf8_without_mojibake() {
        let ass = "[Script Info]\r\nTitle: 测试字幕\r\n[V4+ Styles]\r\nStyle: Default,Microsoft YaHei,20\r\n[Events]\r\nDialogue: 0,0:00:01.00,0:00:04.00,Default,,0,0,0,,严禁违规行为，被发现会罚款，严重情况会被警察带走\r\n";
        let (gbk_bytes, _, had_err) = encoding_rs::GB18030.encode(ass);
        assert!(!had_err);
        assert!(std::str::from_utf8(&gbk_bytes).is_err());

        let (decoded, enc) = decode_subtitle_to_utf8(&gbk_bytes, Some("chi")).unwrap();
        assert_eq!(decoded, ass);
        assert_eq!(enc.to_ascii_lowercase(), "gb18030");
        assert_eq!(sniff_subtitle_format(&decoded, "http://emby/Subtitles/3/Stream"), "ass");

        // 即使没有语言线索，也能从短 GBK 文本正确识别而非误判 Latin-1
        let (decoded_no_hint, _) = decode_subtitle_to_utf8(&gbk_bytes, None).unwrap();
        assert_eq!(decoded_no_hint, ass);
    }

    #[test]
    fn decodes_utf16le_utf8_bom_big5_and_skips_binary() {
        let ass = "[Script Info]\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,你好世界\n";
        let mut utf16le = vec![0xFFu8, 0xFE];
        for u in ass.encode_utf16() {
            utf16le.extend_from_slice(&u.to_le_bytes());
        }
        let (d16, enc16) = decode_subtitle_to_utf8(&utf16le, None).unwrap();
        assert_eq!(d16, ass);
        assert_eq!(enc16, "utf-16le");

        // 无 BOM UTF-16LE 不应被 std::str::from_utf8 误放行
        let (d16_nobom, _) = decode_subtitle_to_utf8(&utf16le[2..], None).unwrap();
        assert_eq!(d16_nobom, ass);

        let mut utf8_bom = vec![0xEFu8, 0xBB, 0xBF];
        utf8_bom.extend_from_slice(ass.as_bytes());
        let (dbom, encbom) = decode_subtitle_to_utf8(&utf8_bom, None).unwrap();
        assert_eq!(dbom, ass);
        assert_eq!(encbom, "utf-8-bom");

        let big5_src = "[Script Info]\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,繁體中文字幕測試，這是傳統字幕編碼\n";
        let (big5_bytes, _, _) = encoding_rs::BIG5.encode(big5_src);
        let (dbig5, _) = decode_subtitle_to_utf8(&big5_bytes, Some("cht")).unwrap();
        assert_eq!(dbig5, big5_src);

        // PGS 等二进制图形字幕返回 None，不做破坏性转码
        let pgs = b"PG\x00\x00\x12\x34\x00\x00\x16\x00\x0b\x07\x80";
        assert!(decode_subtitle_to_utf8(pgs, None).is_none());
    }
}
