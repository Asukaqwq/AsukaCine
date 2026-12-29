//! 4 套双语 ASS 样式渲染器、单行自适应缩窄、SRT 导出与 Emby 规范命名（对齐 core/translate/style.go）。

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::config::{LAYOUT_TRANS_BOTTOM, LAYOUT_TRANS_TOP, MODE_TARGET_ONLY};
use crate::subtitle::{Document, is_han, is_hangul, is_kana};

#[derive(Debug, Clone, Serialize)]
pub struct StylePreset {
    pub id: i32,
    pub name: &'static str,
    pub desc: &'static str,
    pub orig_primary: &'static str,
    pub orig_outline: &'static str,
    pub trans_primary: &'static str,
    pub trans_outline: &'static str,
    pub orig_preview_hex: &'static str,
    pub trans_preview_hex: &'static str,
    pub outline_hex: &'static str,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CustomStyle {
    pub orig_font: String,
    pub trans_font: String,
    pub orig_size: i32,
    pub trans_size: i32,
    pub line_gap: i32,
    pub orig_color: String,
    pub orig_outline: String,
    pub trans_color: String,
    pub trans_outline: String,
}

impl CustomStyle {
    pub fn from_prefs(p: &lp_config::AITranslatePrefs) -> Self {
        let c = p.clone().clamped();
        Self {
            orig_font: c.custom_orig_font,
            trans_font: c.custom_trans_font,
            orig_size: c.custom_orig_size,
            trans_size: c.custom_trans_size,
            line_gap: c.custom_line_gap,
            orig_color: c.custom_orig_color,
            orig_outline: c.custom_orig_outline,
            trans_color: c.custom_trans_color,
            trans_outline: c.custom_trans_outline,
        }
    }
}

pub const STYLE_PRESETS: &[StylePreset] = &[
    StylePreset {
        id: 1,
        name: "欧美剧经典双语",
        desc: "原文黄字黑边 · 译文白字黑边",
        orig_primary: "&H004FD5FF",
        orig_outline: "&H00000000",
        trans_primary: "&H00FFFFFF",
        trans_outline: "&H00000000",
        orig_preview_hex: "#FFD54F",
        trans_preview_hex: "#FFFFFF",
        outline_hex: "#000000",
    },
    StylePreset {
        id: 2,
        name: "日韩剧清新白字",
        desc: "双语纯白填充 · 黑色描边",
        orig_primary: "&H00FFFFFF",
        orig_outline: "&H00000000",
        trans_primary: "&H00FFFFFF",
        trans_outline: "&H00000000",
        orig_preview_hex: "#FFFFFF",
        trans_preview_hex: "#FFFFFF",
        outline_hex: "#000000",
    },
    StylePreset {
        id: 3,
        name: "樱花粉描边白字",
        desc: "白色填充 · 全粉色描边",
        orig_primary: "&H00FFFFFF",
        orig_outline: "&H009D6BFF",
        trans_primary: "&H00FFFFFF",
        trans_outline: "&H009D6BFF",
        orig_preview_hex: "#FFFFFF",
        trans_preview_hex: "#FFFFFF",
        outline_hex: "#FF6B9D",
    },
    StylePreset {
        id: 4,
        name: "自定义样式",
        desc: "自定义字体、字号、间距与填充/描边色",
        orig_primary: "&H004FD5FF",
        orig_outline: "&H00000000",
        trans_primary: "&H00FFFFFF",
        trans_outline: "&H00000000",
        orig_preview_hex: "#FFD54F",
        trans_preview_hex: "#FFFFFF",
        outline_hex: "#000000",
    },
];

pub fn lookup_style(id: i32) -> &'static StylePreset {
    STYLE_PRESETS
        .iter()
        .find(|s| s.id == id)
        .unwrap_or(&STYLE_PRESETS[0])
}

pub fn hex_to_ass_color(hex_str: &str, fallback: &str) -> String {
    let s = hex_str.trim().trim_start_matches('#').trim();
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return fallback.to_string();
    }
    let up = s.to_ascii_uppercase();
    format!("&H00{}{}{}", &up[4..6], &up[2..4], &up[0..2])
}

pub struct RenderOptions<'a> {
    pub style_preset: i32,
    pub layout_order: &'a str,
    pub bilingual_mode: &'a str,
    pub apply_preset: bool,
    pub title: &'a str,
    pub custom_style: Option<&'a CustomStyle>,
}

pub fn render_ass(doc: &Document, translations: &HashMap<i32, String>, opt: &RenderOptions<'_>) -> String {
    if !opt.apply_preset && doc.format == "ass" && !doc.raw_header.is_empty() {
        return render_preserve_ass(doc, translations, opt);
    }
    let preset = lookup_style(opt.style_preset);
    let layout = if opt.layout_order == LAYOUT_TRANS_BOTTOM {
        LAYOUT_TRANS_BOTTOM
    } else {
        LAYOUT_TRANS_TOP
    };
    let bilingual = opt.bilingual_mode != MODE_TARGET_ONLY;
    let title = {
        let t = opt.title.trim();
        if t.is_empty() {
            "LinPlayer AI Translated Subtitle"
        } else {
            t
        }
    };

    let orig_is_cjk = matches!(doc.detected_src_lang.as_str(), "jpn" | "kor" | "chs");
    let mut orig_font = if orig_is_cjk {
        "Microsoft YaHei".to_string()
    } else {
        "Segoe UI".to_string()
    };
    let mut trans_font = "Microsoft YaHei".to_string();

    let (mut orig_size, mut orig_margin_v, orig_outline, orig_shadow, mut trans_size, mut trans_margin_v, trans_outline, trans_shadow) =
        if layout == LAYOUT_TRANS_TOP && bilingual {
            (72, 4, 2.4f64, 0.9f64, 56, 64, 2.2f64, 0.8f64)
        } else {
            (56, 64, 2.2f64, 0.8f64, 72, 4, 2.4f64, 0.9f64)
        };
    let mut orig_primary = preset.orig_primary.to_string();
    let mut orig_outline_col = preset.orig_outline.to_string();
    let mut trans_primary = preset.trans_primary.to_string();
    let mut trans_outline_col = preset.trans_outline.to_string();

    if opt.style_preset == 4 {
        if let Some(cs) = opt.custom_style {
            let fn_o = sanitize_ass_header_value(&cs.orig_font);
            if !fn_o.is_empty() {
                orig_font = fn_o;
            }
            let fn_t = sanitize_ass_header_value(&cs.trans_font);
            if !fn_t.is_empty() {
                trans_font = fn_t;
            }
            if (28..=120).contains(&cs.orig_size) {
                orig_size = cs.orig_size;
            }
            if (28..=120).contains(&cs.trans_size) {
                trans_size = cs.trans_size;
            }
            let gap = cs.line_gap.clamp(-20, 60);
            if layout == LAYOUT_TRANS_TOP && bilingual {
                orig_margin_v = 4;
                trans_margin_v = (orig_margin_v + ((orig_size as f64) * 0.78) as i32 + gap).max(4);
            } else {
                trans_margin_v = 4;
                orig_margin_v = (trans_margin_v + ((trans_size as f64) * 0.78) as i32 + gap).max(4);
            }
            orig_primary = hex_to_ass_color(&cs.orig_color, &orig_primary);
            orig_outline_col = hex_to_ass_color(&cs.orig_outline, &orig_outline_col);
            trans_primary = hex_to_ass_color(&cs.trans_color, &trans_primary);
            trans_outline_col = hex_to_ass_color(&cs.trans_outline, &trans_outline_col);
        }
    }

    let mut b = String::new();
    b.push_str("[Script Info]\n");
    b.push_str(&format!("Title: {}\n", sanitize_ass_header_value(title)));
    b.push_str("ScriptType: v4.00+\nWrapStyle: 2\nScaledBorderAndShadow: yes\nPlayResX: 1920\nPlayResY: 1080\nYCbCr Matrix: TV.709\n\n");
    b.push_str("[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n");
    let back_colour = "&H64000000";
    b.push_str(&format!(
        "Style: Trans,{trans_font},{trans_size},{trans_primary},&H000000FF,{trans_outline_col},{back_colour},-1,0,0,0,100,100,0,0,1,{trans_outline:.1},{trans_shadow:.1},2,48,48,{trans_margin_v},1\n"
    ));
    b.push_str(&format!(
        "Style: Orig,{orig_font},{orig_size},{orig_primary},&H000000FF,{orig_outline_col},{back_colour},-1,0,0,0,100,100,0,0,1,{orig_outline:.1},{orig_shadow:.1},2,48,48,{orig_margin_v},1\n\n"
    ));
    b.push_str("[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n");

    for c in &doc.cues {
        let start = format_ass_time(c.start_sec);
        let end = format_ass_time(c.end_sec);
        let orig_esc = flatten_single_line(&c.text);
        if orig_esc.is_empty() {
            continue;
        }
        let trans_esc = translations
            .get(&c.index)
            .map(|s| flatten_single_line(s))
            .unwrap_or_default();
        let orig_fit = format!("{}{orig_esc}", fit_single_line_tags(&orig_esc, orig_size));
        let trans_fit = format!("{}{trans_esc}", fit_single_line_tags(&trans_esc, trans_size));

        if trans_esc.is_empty() {
            b.push_str(&format!(
                "Dialogue: {},{start},{end},Orig,,0,0,0,,{}{orig_fit}\n",
                c.layer, c.prefix_tags
            ));
            continue;
        }
        if !bilingual {
            b.push_str(&format!(
                "Dialogue: {},{start},{end},Trans,,0,0,0,,{}{trans_fit}\n",
                c.layer, c.prefix_tags
            ));
            continue;
        }
        if !c.prefix_tags.is_empty() {
            if layout == LAYOUT_TRANS_TOP {
                b.push_str(&format!(
                    "Dialogue: {},{start},{end},Trans,,0,0,0,,{}{trans_fit}\\N{orig_esc}\n",
                    c.layer, c.prefix_tags
                ));
            } else {
                b.push_str(&format!(
                    "Dialogue: {},{start},{end},Trans,,0,0,0,,{}{orig_esc}\\N{trans_fit}\n",
                    c.layer, c.prefix_tags
                ));
            }
            continue;
        }
        if layout == LAYOUT_TRANS_TOP {
            b.push_str(&format!(
                "Dialogue: {},{start},{end},Orig,,0,0,0,,{orig_fit}\n",
                c.layer
            ));
            b.push_str(&format!(
                "Dialogue: {},{start},{end},Trans,,0,0,0,,{trans_fit}\n",
                c.layer
            ));
        } else {
            b.push_str(&format!(
                "Dialogue: {},{start},{end},Trans,,0,0,0,,{trans_fit}\n",
                c.layer
            ));
            b.push_str(&format!(
                "Dialogue: {},{start},{end},Orig,,0,0,0,,{orig_fit}\n",
                c.layer
            ));
        }
    }
    b
}

fn render_preserve_ass(
    doc: &Document,
    translations: &HashMap<i32, String>,
    opt: &RenderOptions<'_>,
) -> String {
    let mut b = String::new();
    b.push_str(&doc.raw_header);
    b.push_str("\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n");
    let bilingual = opt.bilingual_mode != MODE_TARGET_ONLY;
    for c in &doc.cues {
        let start = format_ass_time(c.start_sec);
        let end = format_ass_time(c.end_sec);
        let style = if c.style.is_empty() { "Default" } else { &c.style };
        let trans = translations.get(&c.index).map(|s| s.trim()).unwrap_or("");
        if c.skip_translate || trans.is_empty() {
            b.push_str(&format!(
                "Dialogue: {},{start},{end},{style},{},{},{},{},{},{}\n",
                c.layer, c.name, c.margin_l, c.margin_r, c.margin_v, c.effect, c.raw_text
            ));
            continue;
        }
        let lead = leading_override_tags(&c.raw_text);
        let trans_esc = flatten_single_line(trans);
        let orig_esc = flatten_single_line(&c.text);
        let text_out = if !bilingual {
            format!("{lead}{trans_esc}")
        } else if opt.layout_order == LAYOUT_TRANS_TOP {
            format!("{lead}{trans_esc}\\N{orig_esc}")
        } else {
            format!("{lead}{orig_esc}\\N{trans_esc}")
        };
        b.push_str(&format!(
            "Dialogue: {},{start},{end},{style},{},{},{},{},{},{text_out}\n",
            c.layer, c.name, c.margin_l, c.margin_r, c.margin_v, c.effect
        ));
    }
    b
}

pub fn render_srt(
    doc: &Document,
    translations: &HashMap<i32, String>,
    bilingual: bool,
    layout_order: &str,
) -> String {
    let mut b = String::new();
    let mut seq = 0usize;
    for c in &doc.cues {
        if c.text.is_empty() {
            continue;
        }
        seq += 1;
        let orig = flatten_single_line(&c.text);
        let trans = translations
            .get(&c.index)
            .map(|s| flatten_single_line(s))
            .unwrap_or_default();
        b.push_str(&format!(
            "{seq}\n{} --> {}\n",
            format_srt_time(c.start_sec),
            format_srt_time(c.end_sec)
        ));
        if trans.is_empty() {
            b.push_str(&orig);
        } else if !bilingual {
            b.push_str(&trans);
        } else if layout_order != LAYOUT_TRANS_BOTTOM {
            b.push_str(&format!("{trans}\n{orig}"));
        } else {
            b.push_str(&format!("{orig}\n{trans}"));
        }
        b.push_str("\n\n");
    }
    b
}

pub fn format_ass_time(sec: f64) -> String {
    let total_cs = (sec.max(0.0) * 100.0 + 0.5) as i64;
    let cs = total_cs % 100;
    let total_s = total_cs / 100;
    let s = total_s % 60;
    let total_m = total_s / 60;
    let m = total_m % 60;
    let h = total_m / 60;
    format!("{h}:{m:02}:{s:02}.{cs:02}")
}

pub fn format_srt_time(sec: f64) -> String {
    let total_ms = (sec.max(0.0) * 1000.0 + 0.5) as i64;
    let ms = total_ms % 1000;
    let total_s = total_ms / 1000;
    let s = total_s % 60;
    let total_m = total_s / 60;
    let m = total_m % 60;
    let h = total_m / 60;
    format!("{h:02}:{m:02}:{s:02},{ms:03}")
}

pub fn is_cjk_or_punct(r: char) -> bool {
    is_han(r)
        || is_kana(r)
        || is_hangul(r)
        || matches!(
            r,
            '，' | '。'
                | '！'
                | '？'
                | '、'
                | '；'
                | '：'
                | '…'
                | '—'
                | '“'
                | '”'
                | '‘'
                | '’'
                | '（'
                | '）'
                | '《'
                | '》'
                | '【'
                | '】'
                | '「'
                | '」'
                | '『'
                | '』'
        )
}

pub fn flatten_single_line(s: &str) -> String {
    let s = s.trim();
    if s.is_empty() {
        return String::new();
    }
    let norm = s
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace("\\N", "\n")
        .replace("\\n", "\n");
    let lines: Vec<&str> = norm
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    let mut b = String::from(lines[0]);
    for i in 1..lines.len() {
        let prev = lines[i - 1];
        let cur = lines[i];
        if cur.starts_with('-') || cur.starts_with('—') {
            b.push_str("  ");
            b.push_str(cur);
            continue;
        }
        let prev_cjk = prev.chars().last().map(is_cjk_or_punct).unwrap_or(false);
        let cur_cjk = cur.chars().next().map(is_cjk_or_punct).unwrap_or(false);
        if prev_cjk && cur_cjk {
            b.push_str(cur);
        } else {
            b.push(' ');
            b.push_str(cur);
        }
    }
    b.trim().to_string()
}

const ASS_SAFE_LINE_WIDTH_PX: f64 = 1720.0;

fn fit_single_line_tags(text: &str, base_font_size: i32) -> String {
    if text.is_empty() || base_font_size <= 0 {
        return String::new();
    }
    let est = estimate_ass_line_width_px(text, base_font_size);
    if est <= ASS_SAFE_LINE_WIDTH_PX {
        return String::new();
    }
    let ratio = ASS_SAFE_LINE_WIDTH_PX / est;
    let min_fs = if base_font_size >= 64 { 34 } else { 28 };
    let mut target_fs = ((base_font_size as f64) * ratio + 0.5) as i32;
    if target_fs < min_fs {
        target_fs = min_fs;
    }
    if target_fs >= base_font_size {
        target_fs = base_font_size - 1;
    }
    let rem_width = est * (target_fs as f64 / base_font_size as f64);
    if rem_width > ASS_SAFE_LINE_WIDTH_PX {
        let fscx = ((ASS_SAFE_LINE_WIDTH_PX / rem_width) * 100.0 + 0.5) as i32;
        let fscx = fscx.max(60);
        if fscx < 98 {
            return format!("{{\\fs{target_fs}\\fscx{fscx}}}");
        }
    }
    format!("{{\\fs{target_fs}}}")
}

fn estimate_ass_line_width_px(text: &str, font_size: i32) -> f64 {
    let mut units = 0.0;
    for r in text.chars() {
        units += if is_han(r) || is_kana(r) || is_hangul(r) {
            1.02
        } else if is_cjk_or_punct(r) {
            1.00
        } else if matches!(r, 'W' | 'M' | 'w' | 'm' | '@' | '%') {
            0.78
        } else if matches!(
            r,
            ' ' | 'i' | 'l' | 'I' | 'j' | 't' | 'f' | 'r' | '.' | ',' | ':' | ';' | '!' | '\'' | '"'
        ) {
            0.34
        } else if r.is_ascii_uppercase() {
            0.64
        } else {
            0.54
        };
    }
    units * (font_size as f64)
}

fn leading_override_tags(raw: &str) -> String {
    let mut s = raw.trim_start();
    let mut out = String::new();
    while s.starts_with('{') {
        let Some(end) = s.find('}') else { break };
        out.push_str(&s[..=end]);
        s = &s[end + 1..];
    }
    out
}

fn sanitize_ass_header_value(s: &str) -> String {
    s.replace(['\r', '\n'], " ").trim().to_string()
}

fn re_invalid_win_chars() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"[<>:"/\\|?*\x00-\x1f]+"#).unwrap())
}

pub fn emby_subtitle_filename(
    media_name: &str,
    target_lang: &str,
    src_lang: &str,
    bilingual: bool,
    format: &str,
) -> String {
    let ext = if format.trim().eq_ignore_ascii_case("srt") {
        "srt"
    } else {
        "ass"
    };
    let mut base = media_name.trim().to_string();
    if !base.is_empty() {
        if let Some(name) = Path::new(&base).file_name().and_then(|s| s.to_str()) {
            base = name.to_string();
        }
        if let Some(e) = Path::new(&base).extension().and_then(|s| s.to_str()) {
            if matches!(
                e.to_ascii_lowercase().as_str(),
                "mkv" | "mp4" | "avi" | "mov" | "m4v" | "ts" | "m2ts" | "webm" | "wmv" | "flv" | "strm" | "iso" | "ass" | "srt" | "vtt"
            ) {
                let drop_len = e.len() + 1;
                if base.len() > drop_len {
                    base.truncate(base.len() - drop_len);
                }
            }
        }
    }
    base = re_invalid_win_chars()
        .replace_all(&base, "_")
        .trim()
        .trim_matches(['.', ' '])
        .to_string();
    if base.is_empty() {
        base = "subtitle".into();
    }
    let suffix = emby_lang_suffix(target_lang, src_lang, bilingual);
    format!("{base}.{suffix}.{ext}")
}

fn emby_lang_suffix(target_lang: &str, src_lang: &str, bilingual: bool) -> String {
    let tgt = map_lang_code(target_lang);
    if !bilingual {
        return tgt.to_string();
    }
    let src = map_lang_code(src_lang);
    if src.is_empty() || src == tgt {
        tgt.to_string()
    } else {
        format!("{tgt}_{src}")
    }
}

fn map_lang_code(lang: &str) -> &'static str {
    match lang.trim().to_ascii_lowercase().as_str() {
        "zh-cn" | "zh_cn" | "zh-hans" | "chs" | "sc" | "zh" | "chi" | "zho" => "chs",
        "zh-tw" | "zh_tw" | "zh-hk" | "zh-hant" | "cht" | "tc" => "cht",
        "en" | "en-us" | "en-gb" | "eng" | "english" => "eng",
        "ja" | "jp" | "jpn" | "japanese" => "jpn",
        "ko" | "kr" | "kor" | "korean" => "kor",
        "fr" | "fra" | "fre" | "french" => "fre",
        "de" | "deu" | "ger" | "german" => "ger",
        "es" | "spa" | "spanish" => "spa",
        "ru" | "rus" | "russian" => "rus",
        _ => "",
    }
}
