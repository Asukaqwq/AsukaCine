//! SRT / WebVTT / ASS 字幕解析、语种启发式检测与内容哈希（对齐 core/translate/subtitle.go）。

use std::collections::HashMap;
use std::sync::OnceLock;

use regex::Regex;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Default)]
pub struct Cue {
    pub index: i32,
    pub start_sec: f64,
    pub end_sec: f64,
    pub text: String,
    pub raw_text: String,
    pub prefix_tags: String,
    pub layer: i32,
    pub style: String,
    pub name: String,
    pub margin_l: i32,
    pub margin_r: i32,
    pub margin_v: i32,
    pub effect: String,
    pub skip_translate: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Document {
    pub format: String,
    pub raw_header: String,
    pub style_count: usize,
    pub has_complex_ass: bool,
    pub events_format: Vec<String>,
    pub cues: Vec<Cue>,
    pub chinese_ratio: f64,
    pub detected_src_lang: String,
}

fn re_srt_time() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(\d{1,2}):(\d{2}):(\d{2})[,.](\d{1,3})\s*-->\s*(\d{1,2}):(\d{2}):(\d{2})[,.](\d{1,3})").unwrap()
    })
}

fn re_vtt_short_time() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(\d{1,2}):(\d{2})[.,](\d{1,3})\s*-->\s*(\d{1,2}):(\d{2})[.,](\d{1,3})").unwrap()
    })
}

fn re_html_tag() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<[^>]+>").unwrap())
}

fn re_ass_override() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\{[^}]*\}").unwrap())
}

fn re_ass_drawing() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\\p[1-9]").unwrap())
}

fn re_ass_complex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\\(pos|move|org|clip|iclip|fad|fade|t\(|frz|frx|fry|fscx|fscy|k\d|kf\d|ko\d|be\d|blur)").unwrap()
    })
}

fn re_ass_keep_pos() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\\(an[1-9]|a\d+|pos\([^)]*\)|move\([^)]*\))").unwrap())
}

pub fn parse_subtitle(raw: &str, format_hint: &str) -> Result<Document, String> {
    let clean = raw
        .trim_start_matches('\u{FEFF}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let kind = detect_format(&clean, format_hint);
    let mut doc = match kind {
        "ass" => parse_ass(&clean),
        "vtt" => parse_vtt(&clean),
        _ => parse_srt(&clean),
    };
    if doc.cues.is_empty() {
        return Err("未解析到任何有效字幕条目".into());
    }
    analyze_document(&mut doc);
    Ok(doc)
}

fn detect_format(text: &str, hint: &str) -> &'static str {
    let mut h = hint.trim().to_ascii_lowercase();
    if h == "ssa" {
        h = "ass".into();
    }
    let head: String = text.chars().take(512).collect();
    if head.contains("[Script Info]") || text.contains("\n[Events]") {
        return "ass";
    }
    if head.trim_start().starts_with("WEBVTT") {
        return "vtt";
    }
    match h.as_str() {
        "ass" => "ass",
        "vtt" => "vtt",
        _ => "srt",
    }
}

fn parse_srt(text: &str) -> Document {
    let mut doc = Document {
        format: "srt".into(),
        ..Default::default()
    };
    let mut idx = 0i32;
    for blk in text.split("\n\n") {
        let lines: Vec<&str> = blk.trim().split('\n').collect();
        if lines.len() < 2 {
            continue;
        }
        let Some((ti, s, e)) = lines
            .iter()
            .enumerate()
            .find_map(|(i, ln)| parse_arrow_time(ln).map(|(s, e)| (i, s, e)))
        else {
            continue;
        };
        if ti + 1 >= lines.len() {
            continue;
        }
        let raw_body = lines[ti + 1..].join("\n");
        let prefix = extract_keep_pos_tags(&raw_body);
        let plain = clean_plain_text(&raw_body);
        if plain.is_empty() {
            continue;
        }
        idx += 1;
        doc.cues.push(Cue {
            index: idx,
            start_sec: s,
            end_sec: e,
            skip_translate: should_skip_text(&plain),
            text: plain,
            raw_text: raw_body,
            prefix_tags: prefix,
            ..Default::default()
        });
    }
    doc
}

fn parse_vtt(text: &str) -> Document {
    let mut doc = Document {
        format: "vtt".into(),
        ..Default::default()
    };
    let mut idx = 0i32;
    for blk in text.split("\n\n") {
        let trimmed = blk.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("WEBVTT")
            || trimmed.starts_with("NOTE")
            || trimmed.starts_with("STYLE")
        {
            continue;
        }
        let lines: Vec<&str> = trimmed.split('\n').collect();
        let Some((ti, s, e)) = lines
            .iter()
            .enumerate()
            .find_map(|(i, ln)| parse_arrow_time(ln).map(|(s, e)| (i, s, e)))
        else {
            continue;
        };
        if ti + 1 >= lines.len() {
            continue;
        }
        let raw_body = lines[ti + 1..].join("\n");
        let plain = clean_plain_text(&raw_body);
        if plain.is_empty() {
            continue;
        }
        idx += 1;
        doc.cues.push(Cue {
            index: idx,
            start_sec: s,
            end_sec: e,
            skip_translate: should_skip_text(&plain),
            text: plain,
            raw_text: raw_body,
            ..Default::default()
        });
    }
    doc
}

fn parse_ass(text: &str) -> Document {
    let mut doc = Document {
        format: "ass".into(),
        ..Default::default()
    };
    let mut header_buf = String::new();
    let mut section = String::new();
    let mut in_events = false;
    let mut field_index: HashMap<String, usize> = [
        ("layer", 0),
        ("start", 1),
        ("end", 2),
        ("style", 3),
        ("name", 4),
        ("marginl", 5),
        ("marginr", 6),
        ("marginv", 7),
        ("effect", 8),
        ("text", 9),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let mut text_col = 9usize;
    let mut complex_count = 0usize;
    let mut idx = 0i32;

    for ln in text.split('\n') {
        let trim = ln.trim();
        if trim.starts_with('[') && trim.ends_with(']') {
            section = trim.to_ascii_lowercase();
            if section == "[events]" {
                in_events = true;
            } else {
                in_events = false;
                header_buf.push_str(ln);
                header_buf.push('\n');
            }
            continue;
        }
        if !in_events {
            header_buf.push_str(ln);
            header_buf.push('\n');
            if (section == "[v4+ styles]" || section == "[v4 styles]") && trim.starts_with("Style:")
            {
                doc.style_count += 1;
            }
            continue;
        }
        if let Some(rest) = trim.strip_prefix("Format:") {
            doc.events_format.clear();
            field_index.clear();
            for (i, f) in rest.split(',').enumerate() {
                let ft = f.trim();
                let k = ft.to_ascii_lowercase();
                doc.events_format.push(ft.to_string());
                if k == "text" {
                    text_col = i;
                }
                field_index.insert(k, i);
            }
            continue;
        }
        let Some(payload) = trim.strip_prefix("Dialogue:").map(str::trim) else {
            continue;
        };
        let parts: Vec<&str> = payload.splitn(text_col + 1, ',').collect();
        if parts.len() <= text_col {
            continue;
        }
        let get_field = |name: &str| -> &str {
            field_index
                .get(name)
                .and_then(|&i| parts.get(i))
                .map(|s| s.trim())
                .unwrap_or("")
        };
        let (Some(start_sec), Some(end_sec)) =
            (parse_ass_time(get_field("start")), parse_ass_time(get_field("end")))
        else {
            continue;
        };
        let raw_text = parts[text_col].to_string();
        let is_drawing = re_ass_drawing().is_match(&raw_text);
        if is_drawing || re_ass_complex().is_match(&raw_text) {
            complex_count += 1;
        }
        let prefix = extract_keep_pos_tags(&raw_text);
        let plain = clean_ass_text(&raw_text);
        idx += 1;
        doc.cues.push(Cue {
            index: idx,
            start_sec,
            end_sec,
            skip_translate: is_drawing || plain.is_empty() || should_skip_text(&plain),
            text: plain,
            raw_text,
            prefix_tags: prefix,
            layer: get_field("layer").parse().unwrap_or(0),
            style: get_field("style").to_string(),
            name: get_field("name").to_string(),
            margin_l: get_field("marginl").parse().unwrap_or(0),
            margin_r: get_field("marginr").parse().unwrap_or(0),
            margin_v: get_field("marginv").parse().unwrap_or(0),
            effect: get_field("effect").to_string(),
        });
    }

    doc.raw_header = header_buf.trim_end_matches('\n').to_string();
    if doc.style_count > 1 || complex_count >= 3 {
        doc.has_complex_ass = true;
    }
    doc
}

fn parse_arrow_time(line: &str) -> Option<(f64, f64)> {
    if let Some(m) = re_srt_time().captures(line) {
        let s = hms_ms_to_sec(&m[1], &m[2], &m[3], &m[4]);
        let e = hms_ms_to_sec(&m[5], &m[6], &m[7], &m[8]);
        return Some((s, e));
    }
    if let Some(m) = re_vtt_short_time().captures(line) {
        let s = hms_ms_to_sec("0", &m[1], &m[2], &m[3]);
        let e = hms_ms_to_sec("0", &m[4], &m[5], &m[6]);
        return Some((s, e));
    }
    None
}

fn hms_ms_to_sec(h: &str, m: &str, s: &str, ms: &str) -> f64 {
    let hh: i32 = h.parse().unwrap_or(0);
    let mm: i32 = m.parse().unwrap_or(0);
    let ss: i32 = s.parse().unwrap_or(0);
    let mut ms_s = ms.to_string();
    while ms_s.len() < 3 {
        ms_s.push('0');
    }
    let mss: i32 = ms_s[..3].parse().unwrap_or(0);
    (hh * 3600 + mm * 60 + ss) as f64 + (mss as f64) / 1000.0
}

fn parse_ass_time(s: &str) -> Option<f64> {
    let parts: Vec<&str> = s.trim().split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let h: i32 = parts[0].parse().ok()?;
    let m: i32 = parts[1].parse().ok()?;
    let (sec_str, cs_str) = match parts[2].split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (parts[2], None),
    };
    let sec: i32 = sec_str.parse().ok()?;
    let cs: i32 = if let Some(raw) = cs_str {
        let mut s = raw.to_string();
        if s.len() == 1 {
            s.push('0');
        }
        s[..s.len().min(2)].parse().unwrap_or(0)
    } else {
        0
    };
    Some((h * 3600 + m * 60 + sec) as f64 + (cs as f64) / 100.0)
}

fn extract_keep_pos_tags(raw: &str) -> String {
    let mut kept = Vec::new();
    for m in re_ass_override().find_iter(raw).take(2) {
        for tag in re_ass_keep_pos().find_iter(m.as_str()) {
            kept.push(tag.as_str().to_string());
        }
    }
    if kept.is_empty() {
        String::new()
    } else {
        format!("{{{}}}", kept.join(""))
    }
}

fn clean_plain_text(raw: &str) -> String {
    let s = re_html_tag().replace_all(raw, "");
    let s = re_ass_override().replace_all(&s, "");
    let s = s.replace("\\N", "\n").replace("\\n", "\n").replace("\\h", " ");
    s.split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn clean_ass_text(raw: &str) -> String {
    let s = re_ass_override().replace_all(raw, "");
    let s = s.replace("\\N", "\n").replace("\\n", "\n").replace("\\h", " ");
    s.split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn should_skip_text(s: &str) -> bool {
    !s.chars().any(char::is_alphabetic)
}

pub fn is_kana(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x309F | 0x30A0..=0x30FF)
}

pub fn is_hangul(c: char) -> bool {
    matches!(c as u32, 0xAC00..=0xD7AF | 0x1100..=0x11FF | 0x3130..=0x318F)
}

pub fn is_han(c: char) -> bool {
    matches!(c as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x20000..=0x2A6DF)
}

fn analyze_document(doc: &mut Document) {
    let (mut total, mut han, mut kana, mut hangul, mut latin) = (0usize, 0, 0, 0, 0);
    for c in &doc.cues {
        if c.skip_translate {
            continue;
        }
        for r in c.text.chars() {
            if !r.is_alphabetic() {
                continue;
            }
            total += 1;
            if is_kana(r) {
                kana += 1;
            } else if is_hangul(r) {
                hangul += 1;
            } else if is_han(r) {
                han += 1;
            } else if r.is_ascii_alphabetic() {
                latin += 1;
            }
        }
    }
    if total == 0 {
        return;
    }
    if kana > total / 20 {
        doc.detected_src_lang = "jpn".into();
        doc.chinese_ratio = 0.0;
        return;
    }
    if hangul > total / 10 {
        doc.detected_src_lang = "kor".into();
        doc.chinese_ratio = 0.0;
        return;
    }
    doc.chinese_ratio = han as f64 / total as f64;
    if doc.chinese_ratio >= 0.15 {
        doc.detected_src_lang = "chs".into();
    } else if latin > total / 3 {
        doc.detected_src_lang = "eng".into();
    }
}

pub fn is_chinese_track_lang(lang: &str) -> bool {
    matches!(
        lang.trim().to_ascii_lowercase().as_str(),
        "chi" | "zho" | "zh" | "chs" | "cht" | "zh-cn" | "zh-tw" | "zh-hk" | "zh-hans" | "zh-hant" | "sc" | "tc" | "cn"
    )
}

pub fn should_apply_preset_style(doc: &Document, track_lang: &str, force_style: bool) -> bool {
    if force_style || doc.format != "ass" {
        return true;
    }
    if doc.has_complex_ass {
        return false;
    }
    !is_chinese_track_lang(track_lang) && doc.chinese_ratio < 0.15
}

impl Document {
    pub fn content_hash(&self) -> String {
        let mut h = Sha256::new();
        for c in &self.cues {
            h.update(format!("{:.2}|{:.2}|{}\n", c.start_sec, c.end_sec, c.text).as_bytes());
        }
        hex::encode(h.finalize())
    }
}
