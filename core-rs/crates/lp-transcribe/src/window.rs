//! 禁用 VAD 的固定时间窗口切片、绝对时间锚定与重叠区去重合并算法（对齐 core/transcribe/window.go & transcribe.go）。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use lp_bus::CmdCtx;
use lp_player::hide_cmd_window;

use crate::deps::{Backend, deps_error_for, resolve_deps_for};
use crate::model::{EngineKind, Model, downloaded, model_file, model_tokens_file};

pub const DEFAULT_WINDOW_STRIDE_SEC: f64 = 30.0;
pub const DEFAULT_WINDOW_OVERLAP_SEC: f64 = 1.5;
pub const MAX_CUE_DURATION_SEC: f64 = 12.0;
pub const SENSE_VOICE_MAX_CUE_SEC: f64 = 6.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct SliceOptions {
    pub url: String,
    pub headers: HashMap<String, String>,
    pub start_sec: f64,
    pub duration_sec: f64,
    pub lang: String,
    pub model: Model,
    pub backend: Backend,
    pub gpu_render_active: bool,
    pub engine_bin: String,
    pub ffmpeg: String,
    pub pre_extracted_wav: String,
}

pub fn build_window(anchor_pos: f64, idx: usize, stride: f64, overlap: f64) -> (f64, f64) {
    let stride = if stride <= 0.0 {
        DEFAULT_WINDOW_STRIDE_SEC
    } else {
        stride
    };
    let overlap = overlap.max(0.0);
    let anchor = anchor_pos.max(0.0);
    if idx == 0 {
        return (anchor, anchor + stride);
    }
    let t_start = (anchor + (idx as f64) * stride - overlap).max(0.0);
    let t_end = t_start + stride + overlap;
    (t_start, t_end)
}

fn header_block(headers: &HashMap<String, String>) -> Result<String, String> {
    let mut b = String::new();
    for (k, v) in headers {
        if k.contains(['\r', '\n', ':']) || v.contains(['\r', '\n']) {
            return Err(format!("请求头 {k:?} 含非法字符"));
        }
        b.push_str(k);
        b.push_str(": ");
        b.push_str(v);
        b.push_str("\r\n");
    }
    Ok(b)
}

fn tail_str(s: &str) -> String {
    let s = s.trim();
    if s.len() <= 400 {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= 400 {
        return s.to_string();
    }
    let tail: String = chars[chars.len() - 400..].iter().collect();
    format!("...{tail}")
}

pub fn extract_audio_slice(
    ctx: &CmdCtx,
    ffmpeg: &str,
    url: &str,
    headers: &HashMap<String, String>,
    start_sec: f64,
    dur_sec: f64,
    out_wav: &Path,
) -> Result<(), String> {
    if ctx.is_cancelled() {
        return Err("已取消".into());
    }
    let mut args = vec!["-y".to_string(), "-loglevel".into(), "error".into()];
    if !headers.is_empty() && url.to_ascii_lowercase().starts_with("http") {
        let blk = header_block(headers)?;
        args.push("-headers".into());
        args.push(blk);
    }
    if start_sec > 0.0 {
        args.push("-ss".into());
        args.push(format!("{start_sec:.3}"));
    }
    if dur_sec > 0.0 {
        args.push("-t".into());
        args.push(format!("{dur_sec:.3}"));
    }
    args.extend([
        "-i".into(),
        url.to_string(),
        "-vn".into(),
        "-ar".into(),
        "16000".into(),
        "-ac".into(),
        "1".into(),
        "-f".into(),
        "wav".into(),
        out_wav.to_string_lossy().to_string(),
    ]);

    let mut cmd = Command::new(ffmpeg);
    cmd.args(&args);
    hide_cmd_window(&mut cmd);
    let out = cmd.output().map_err(|e| format!("ffmpeg 启动失败: {e}"))?;
    if !out.status.success() {
        let err_s = String::from_utf8_lossy(&out.stderr);
        return Err(format!("ffmpeg 抽取音频切片失败: {}", tail_str(&err_s)));
    }
    let sz = fs::metadata(out_wav).map(|m| m.len()).unwrap_or(0);
    if sz < 1024 {
        return Err("音频切片为空（当前区间无可用音频）".into());
    }
    Ok(())
}

struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn make_temp_slice_dir(prefix: &str) -> Result<TempDirGuard, String> {
    let root = lp_paths::temp_dir().join("transcribe");
    fs::create_dir_all(&root).map_err(|e| format!("建临时目录失败: {e}"))?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = root.join(format!("{prefix}-{nanos}-{}", std::process::id()));
    fs::create_dir_all(&dir).map_err(|e| format!("建临时目录失败: {e}"))?;
    Ok(TempDirGuard(dir))
}

pub fn transcribe_slice(ctx: &CmdCtx, opt: &SliceOptions) -> Result<(Vec<Cue>, Backend), String> {
    if opt.url.trim().is_empty() {
        return Err("缺少媒体地址".into());
    }
    if !downloaded(opt.model) {
        return Err(format!(
            "模型 {} 尚未下载（{}）",
            opt.model.display_name(),
            opt.model.size_label()
        ));
    }
    let deps = resolve_deps_for(
        opt.model.engine(),
        opt.backend,
        opt.gpu_render_active,
        &opt.engine_bin,
        &opt.ffmpeg,
    );
    deps_error_for(opt.model.engine(), opt.backend, &deps)?;

    let guard = make_temp_slice_dir("slice")?;
    let stem = guard.0.join("seg");
    let wav = if !opt.pre_extracted_wav.trim().is_empty() {
        PathBuf::from(opt.pre_extracted_wav.trim())
    } else {
        let p = guard.0.join("seg.wav");
        extract_audio_slice(
            ctx,
            &deps.ffmpeg,
            &opt.url,
            &opt.headers,
            opt.start_sec,
            opt.duration_sec,
            &p,
        )?;
        p
    };

    let rel_cues = if opt.model.engine() == EngineKind::SherpaOnnx {
        let tokens = model_tokens_file(opt.model).unwrap_or_default();
        run_sense_voice(
            ctx,
            &deps.sherpa,
            &model_file(opt.model),
            &tokens,
            &opt.lang,
            &wav,
        )?
    } else {
        run_whisper(
            ctx,
            &deps.whisper,
            &model_file(opt.model),
            &opt.lang,
            &wav,
            &stem,
        )?;
        let srt_path = guard.0.join("seg.srt");
        let raw = fs::read_to_string(&srt_path)
            .map_err(|e| format!("whisper 未产出字幕文件: {e}"))?;
        parse_srt_cues(&raw)
    };

    let anchored = anchor_cues(&rel_cues, opt.start_sec, opt.duration_sec);
    Ok((anchored, deps.resolved_backend))
}

fn run_whisper(
    ctx: &CmdCtx,
    bin: &str,
    model: &Path,
    lang: &str,
    wav: &Path,
    stem: &Path,
) -> Result<(), String> {
    if ctx.is_cancelled() {
        return Err("已取消".into());
    }
    let l = {
        let t = lang.trim();
        if t.is_empty() { "auto" } else { t }
    };
    let max_len = match l.to_ascii_lowercase().as_str() {
        "ja" | "ko" | "zh" | "yue" => "60",
        _ => "52",
    };
    let mut cmd = Command::new(bin);
    cmd.args([
        "-m",
        &model.to_string_lossy(),
        "-f",
        &wav.to_string_lossy(),
        "-l",
        l,
        "-ml",
        max_len,
        "-sow",
        "-osrt",
        "-of",
        &stem.to_string_lossy(),
        "-pp",
    ]);
    if let Some(dir) = Path::new(bin).parent().filter(|p| !p.as_os_str().is_empty()) {
        cmd.current_dir(dir);
    }
    hide_cmd_window(&mut cmd);
    let out = cmd.output().map_err(|e| format!("whisper 启动失败: {e}"))?;
    if !out.status.success() {
        let err_s = String::from_utf8_lossy(&out.stderr);
        return Err(format!("whisper 转写失败: {}", tail_str(&err_s)));
    }
    Ok(())
}

fn run_sense_voice(
    ctx: &CmdCtx,
    bin: &str,
    model_path: &Path,
    tokens_path: &Path,
    lang: &str,
    wav: &Path,
) -> Result<Vec<Cue>, String> {
    if ctx.is_cancelled() {
        return Err("已取消".into());
    }
    let l = match lang.trim().to_ascii_lowercase().as_str() {
        "ja" => "ja",
        "ko" => "ko",
        "en" => "en",
        "zh" => "zh",
        "yue" => "yue",
        _ => "auto",
    };
    let mut cmd = Command::new(bin);
    cmd.args([
        &format!("--sense-voice-model={}", model_path.display()),
        &format!("--tokens={}", tokens_path.display()),
        &format!("--sense-voice-language={l}"),
        "--sense-voice-use-itn=true",
        "--num-threads=4",
        &wav.to_string_lossy(),
    ]);
    if let Some(dir) = Path::new(bin).parent().filter(|p| !p.as_os_str().is_empty()) {
        cmd.current_dir(dir);
    }
    hide_cmd_window(&mut cmd);
    let out = cmd.output().map_err(|e| format!("sherpa-onnx 启动失败: {e}"))?;
    let mut combined = out.stdout;
    combined.extend_from_slice(&out.stderr);
    if !out.status.success() {
        let s = String::from_utf8_lossy(&combined);
        return Err(format!("sherpa-onnx 听写失败: {}", tail_str(&s)));
    }
    Ok(parse_sense_voice_output(&combined))
}

pub fn anchor_cues(rel: &[Cue], window_start: f64, window_dur: f64) -> Vec<Cue> {
    let mut out = Vec::with_capacity(rel.len());
    for c in rel {
        let txt = normalize_cue_text(&c.text);
        if txt.is_empty() {
            continue;
        }
        let s = c.start.max(0.0);
        if window_dur > 0.0 && s >= window_dur {
            continue;
        }
        let mut e = if c.end <= s { s + 1.2 } else { c.end };
        if e - s > MAX_CUE_DURATION_SEC {
            e = s + MAX_CUE_DURATION_SEC;
        }
        if window_dur > 0.0 && e > window_dur + 0.5 {
            e = window_dur;
        }
        out.push(Cue {
            start: window_start + s,
            end: window_start + e,
            text: txt,
        });
    }
    out
}

pub fn merge_window_cues(
    existing: &[Cue],
    incoming: &[Cue],
    overlap_start: f64,
    overlap_end: f64,
) -> Vec<Cue> {
    if incoming.is_empty() {
        return existing.to_vec();
    }
    let mut res = existing.to_vec();
    for inc_ref in incoming {
        let txt = normalize_cue_text(&inc_ref.text);
        if txt.is_empty() {
            continue;
        }
        let inc = Cue {
            start: inc_ref.start,
            end: inc_ref.end,
            text: txt,
        };
        let mut matched_idx = None;
        for i in (0..res.len()).rev() {
            let ex = &res[i];
            if ex.end < overlap_start - 2.0 && inc.start > overlap_end + 2.0 {
                break;
            }
            if is_overlap_duplicate(ex, &inc) {
                matched_idx = Some(i);
                break;
            }
        }
        if let Some(mi) = matched_idx {
            let ex = &res[mi];
            let best_text = if inc.text.chars().count() > ex.text.chars().count() {
                inc.text
            } else {
                ex.text.clone()
            };
            let s = ex.start.min(inc.start);
            let mut e = ex.end.max(inc.end);
            if e - s > MAX_CUE_DURATION_SEC {
                e = s + MAX_CUE_DURATION_SEC;
            }
            res[mi] = Cue {
                start: s,
                end: e,
                text: best_text,
            };
        } else {
            res.push(inc);
        }
    }

    res.sort_by(|a, b| {
        a.start
            .total_cmp(&b.start)
            .then_with(|| a.end.total_cmp(&b.end))
    });
    for i in 1..res.len() {
        if res[i - 1].end > res[i].start {
            res[i - 1].end = res[i].start;
        }
    }
    res
}

fn is_overlap_duplicate(a: &Cue, b: &Cue) -> bool {
    let center_a = (a.start + a.end) / 2.0;
    let center_b = (b.start + b.end) / 2.0;
    if (center_a - center_b).abs() > 1.2 {
        let inter = a.end.min(b.end) - a.start.max(b.start);
        if inter <= 0.15 {
            return false;
        }
    }
    let na = norm_for_sim(&a.text);
    let nb = norm_for_sim(&b.text);
    if na.is_empty() || nb.is_empty() {
        return false;
    }
    if na == nb {
        return true;
    }
    let ra: Vec<char> = na.chars().collect();
    let rb: Vec<char> = nb.chars().collect();
    let min_len = ra.len().min(rb.len());
    if min_len >= 3 && (na.contains(&nb) || nb.contains(&na)) {
        return true;
    }
    normalized_similarity(&ra, &rb) >= 0.6
}

fn norm_for_sim(s: &str) -> String {
    s.trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

fn normalized_similarity(a: &[char], b: &[char]) -> f64 {
    let max_len = a.len().max(b.len());
    if max_len == 0 {
        return 1.0;
    }
    1.0 - (levenshtein(a, b) as f64) / (max_len as f64)
}

fn levenshtein(a: &[char], b: &[char]) -> usize {
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0usize; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1)
                .min(curr[j] + 1)
                .min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

pub fn normalize_cue_text(s: &str) -> String {
    s.replace("\r\n", " ")
        .replace(['\n', '\r'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn parse_srt_cues(raw: &str) -> Vec<Cue> {
    let clean = raw
        .trim_start_matches('\u{FEFF}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut out = Vec::new();
    for blk in clean.split("\n\n") {
        let lines: Vec<&str> = blk.trim().split('\n').collect();
        if lines.len() < 2 {
            continue;
        }
        let Some(ts_idx) = lines.iter().position(|ln| ln.contains("-->")) else {
            continue;
        };
        if ts_idx + 1 >= lines.len() {
            continue;
        }
        let Some((lhs, rhs)) = lines[ts_idx].split_once("-->") else {
            continue;
        };
        let (Some(s), Some(e)) = (parse_srt_time(lhs), parse_srt_time(rhs)) else {
            continue;
        };
        let txt = normalize_cue_text(&lines[ts_idx + 1..].join(" "));
        if !txt.is_empty() {
            out.push(Cue {
                start: s,
                end: e,
                text: txt,
            });
        }
    }
    out
}

fn parse_srt_time(s: &str) -> Option<f64> {
    let mut s = s.trim();
    if let Some((head, _)) = s.split_once(' ') {
        s = head;
    }
    let norm = s.replace(',', ".");
    let parts: Vec<&str> = norm.split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let h: f64 = parts[0].parse().ok()?;
    let m: f64 = parts[1].parse().ok()?;
    let sec: f64 = parts[2].parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + sec)
}

#[derive(Deserialize)]
struct SherpaJsonResult {
    #[serde(default)]
    text: String,
    #[serde(default)]
    tokens: Vec<String>,
    #[serde(default)]
    timestamps: Vec<f64>,
}

pub fn parse_sense_voice_output(raw: &[u8]) -> Vec<Cue> {
    let mut parsed: Option<SherpaJsonResult> = None;
    for ln in raw.split(|&b| b == b'\n').rev() {
        let trimmed = ln
            .iter()
            .copied()
            .skip_while(|b| b.is_ascii_whitespace())
            .collect::<Vec<u8>>();
        if trimmed.first() != Some(&b'{') {
            continue;
        }
        if let Ok(r) = serde_json::from_slice::<SherpaJsonResult>(&trimmed) {
            if !r.text.trim().is_empty() || !r.tokens.is_empty() {
                parsed = Some(r);
                break;
            }
        }
    }
    let Some(parsed) = parsed else {
        return Vec::new();
    };

    if !parsed.tokens.is_empty() && parsed.tokens.len() == parsed.timestamps.len() {
        let mut cues = Vec::new();
        let mut cur_text = String::new();
        let mut cur_start = -1.0f64;
        let mut last_ts = 0.0f64;

        let flush = |cues: &mut Vec<Cue>, cur_text: &mut String, cur_start: &mut f64, end_ts: f64| {
            let t = normalize_cue_text(cur_text);
            if !t.is_empty() && *cur_start >= 0.0 {
                let end = if end_ts <= *cur_start {
                    *cur_start + 0.8
                } else {
                    end_ts
                };
                cues.push(Cue {
                    start: *cur_start,
                    end,
                    text: t,
                });
            }
            cur_text.clear();
            *cur_start = -1.0;
        };

        for (i, tok) in parsed.tokens.iter().enumerate() {
            let ts = parsed.timestamps[i];
            if cur_start < 0.0 {
                cur_start = ts;
            } else if ts - last_ts >= 0.45 && (last_ts - cur_start) >= 0.8 && !cur_text.is_empty() {
                flush(&mut cues, &mut cur_text, &mut cur_start, last_ts + 0.25);
                cur_start = ts;
            }
            cur_text.push_str(tok);
            last_ts = ts;
            let trimmed = tok.trim();
            let is_sentence_end = trimmed.ends_with(['。', '！', '？', '.', '!', '?']);
            let is_clause_break = trimmed.ends_with(['，', ',', '、', '；', ';']);
            let next_end = if i + 1 < parsed.timestamps.len() && parsed.timestamps[i + 1] > ts {
                parsed.timestamps[i + 1]
            } else {
                ts + 0.35
            };
            let eq_len = token_equiv_len(&cur_text);
            let elapsed = ts - cur_start;
            let is_word_bound = i + 1 >= parsed.tokens.len()
                || parsed.tokens[i + 1].starts_with(' ')
                || eq_len >= 58;
            if is_sentence_end
                || elapsed >= SENSE_VOICE_MAX_CUE_SEC
                || (is_clause_break && eq_len >= 40 && elapsed >= 0.9)
                || (eq_len >= 52 && elapsed >= 0.9 && is_word_bound)
            {
                flush(&mut cues, &mut cur_text, &mut cur_start, next_end);
            }
        }
        flush(&mut cues, &mut cur_text, &mut cur_start, last_ts + 0.5);
        if !cues.is_empty() {
            return cues;
        }
    }

    let txt = normalize_cue_text(&parsed.text);
    if txt.is_empty() {
        return Vec::new();
    }
    vec![Cue {
        start: 0.0,
        end: SENSE_VOICE_MAX_CUE_SEC,
        text: txt,
    }]
}

pub fn format_cues_srt(cues: &[Cue]) -> String {
    let mut b = String::new();
    let mut idx = 1usize;
    for c in cues {
        let txt = normalize_cue_text(&c.text);
        if txt.is_empty() {
            continue;
        }
        b.push_str(&format!(
            "{idx}\n{} --> {}\n{txt}\n\n",
            format_srt_clock(c.start),
            format_srt_clock(c.end)
        ));
        idx += 1;
    }
    b
}

fn format_srt_clock(sec: f64) -> String {
    let mut ms = (sec.max(0.0) * 1000.0).round() as i64;
    let h = ms / 3_600_000;
    ms %= 3_600_000;
    let m = ms / 60_000;
    ms %= 60_000;
    let s = ms / 1_000;
    ms %= 1_000;
    format!("{h:02}:{m:02}:{s:02},{ms:03}")
}

fn token_equiv_len(s: &str) -> usize {
    s.trim()
        .chars()
        .map(|r| {
            if lp_translate::subtitle::is_han(r)
                || lp_translate::subtitle::is_kana(r)
                || lp_translate::subtitle::is_hangul(r)
            {
                2
            } else {
                1
            }
        })
        .sum()
}
