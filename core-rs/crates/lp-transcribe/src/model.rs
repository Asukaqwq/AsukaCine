//! 本地开源 AI 听译（ASR）模型目录、下载与旧模型清理（对齐 core/transcribe/model.go）。

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use bzip2_rs::DecoderReader;
use serde::Serialize;

use lp_bus::CmdCtx;
use lp_httpx::Lane;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineKind {
    WhisperCpp,
    SherpaOnnx,
}

impl EngineKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EngineKind::WhisperCpp => "whisper.cpp",
            EngineKind::SherpaOnnx => "sherpa-onnx",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Model {
    SenseVoiceSmall,
    KotobaWhisper,
    WhisperTurbo,
}

const ALL_MODELS: [Model; 3] = [
    Model::SenseVoiceSmall,
    Model::KotobaWhisper,
    Model::WhisperTurbo,
];

const SENSE_VOICE_OFFICIAL_URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17.tar.bz2";
const KOTOBA_WHISPER_OFFICIAL_URL: &str =
    "https://huggingface.co/0x3/kotoba-whisper-v2.2-ggml/resolve/main/kotoba-whisper-v2.2-ggml-q5_0.bin";
const WHISPER_TURBO_OFFICIAL_URL: &str =
    "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin";

impl Model {
    pub fn all() -> &'static [Model] {
        &ALL_MODELS
    }

    pub fn from_key(key: &str) -> Result<Model, String> {
        match key.trim() {
            "sensevoice-small" => Ok(Model::SenseVoiceSmall),
            "kotoba-whisper" => Ok(Model::KotobaWhisper),
            "whisper-turbo" => Ok(Model::WhisperTurbo),
            other => Err(format!("未知的 ASR 模型: {other}")),
        }
    }

    pub fn normalize_key(key: &str) -> Model {
        Self::from_key(&key.trim().to_ascii_lowercase()).unwrap_or(Model::WhisperTurbo)
    }

    pub fn key(self) -> &'static str {
        match self {
            Model::SenseVoiceSmall => "sensevoice-small",
            Model::KotobaWhisper => "kotoba-whisper",
            Model::WhisperTurbo => "whisper-turbo",
        }
    }

    pub fn engine(self) -> EngineKind {
        match self {
            Model::SenseVoiceSmall => EngineKind::SherpaOnnx,
            Model::KotobaWhisper | Model::WhisperTurbo => EngineKind::WhisperCpp,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Model::SenseVoiceSmall => "SenseVoice-Small（日韩极速）",
            Model::KotobaWhisper => "Kotoba-Whisper v2.2（日语专项）",
            Model::WhisperTurbo => "Whisper-large-v3-turbo（通用多语种）",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Model::SenseVoiceSmall => {
                "日 / 韩 / 英 / 中 / 粤；非自回归架构，纯 CPU 即可极速跑通，低占用首选"
            }
            Model::KotobaWhisper => {
                "日剧 / 动画专项；基于 ReazonSpeech 蒸馏，显著降低日语复读幻觉"
            }
            Model::WhisperTurbo => {
                "英文 / 欧美剧 / 广泛 99 语种；兼顾速度与复杂口音、长难句高精度"
            }
        }
    }

    pub fn file_name(self) -> &'static str {
        match self {
            Model::SenseVoiceSmall => "sense-voice-small-int8",
            Model::KotobaWhisper => "kotoba-whisper-v2.2-ggml-q5_0.bin",
            Model::WhisperTurbo => "ggml-large-v3-turbo-q5_0.bin",
        }
    }

    pub fn approx_size(self) -> i64 {
        const MB: i64 = 1024 * 1024;
        match self {
            Model::SenseVoiceSmall => 230 * MB,
            Model::KotobaWhisper => 513 * MB,
            Model::WhisperTurbo => 574 * MB,
        }
    }

    pub fn size_label(self) -> String {
        const MB: i64 = 1024 * 1024;
        let n = self.approx_size();
        if n >= 1000 * MB {
            format!("约 {:.2} GB", n as f64 / (1000 * MB) as f64)
        } else {
            format!("约 {} MB", n / MB)
        }
    }

    pub fn download_url(self, mirror_base: &str) -> String {
        let official = match self {
            Model::SenseVoiceSmall => SENSE_VOICE_OFFICIAL_URL,
            Model::KotobaWhisper => KOTOBA_WHISPER_OFFICIAL_URL,
            Model::WhisperTurbo => WHISPER_TURBO_OFFICIAL_URL,
        };
        let mb = mirror_base.trim().trim_end_matches('/');
        if mb.is_empty() {
            return official.to_string();
        }
        if let Some(rest) = official.strip_prefix("https://huggingface.co") {
            if mb.matches('/').count() == 2 {
                return format!("{mb}{rest}");
            }
            return format!("{mb}/{}", self.file_name());
        }
        if let Some(rest) = official.strip_prefix("https://github.com") {
            if mb.contains("github") {
                return format!("{mb}{rest}");
            }
        }
        official.to_string()
    }
}

pub fn models_dir() -> PathBuf {
    lp_paths::root().join("models")
}

pub fn model_file(m: Model) -> PathBuf {
    if m == Model::SenseVoiceSmall {
        models_dir().join(m.file_name()).join("model.int8.onnx")
    } else {
        models_dir().join(m.file_name())
    }
}

pub fn model_tokens_file(m: Model) -> Option<PathBuf> {
    if m == Model::SenseVoiceSmall {
        Some(models_dir().join(m.file_name()).join("tokens.txt"))
    } else {
        None
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelInfo {
    pub key: String,
    pub display_name: String,
    pub description: String,
    pub engine: String,
    pub file_name: String,
    pub approx_size: i64,
    pub size_label: String,
    pub downloaded: bool,
    pub downloaded_size: i64,
}

pub fn downloaded_size(m: Model) -> i64 {
    if m == Model::SenseVoiceSmall {
        let Ok(s1) = fs::metadata(model_file(m)) else {
            return 0;
        };
        let Some(tok) = model_tokens_file(m) else {
            return 0;
        };
        let Ok(s2) = fs::metadata(tok) else {
            return 0;
        };
        return (s1.len() + s2.len()) as i64;
    }
    fs::metadata(model_file(m))
        .map(|s| s.len() as i64)
        .unwrap_or(0)
}

pub fn downloaded(m: Model) -> bool {
    downloaded_size(m) > 1024 * 1024
}

pub fn download_model(
    ctx: &CmdCtx,
    m: Model,
    mirror_base: &str,
    on_progress: &mut dyn FnMut(i64, i64),
) -> Result<PathBuf, String> {
    let u = m.download_url(mirror_base);
    if !u.to_ascii_lowercase().starts_with("https://") {
        return Err(format!("模型下载地址必须为 https: {u}"));
    }
    let dir = models_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("建模型目录失败: {e}"))?;

    if m == Model::SenseVoiceSmall {
        return download_sense_voice(ctx, &u, &dir, on_progress);
    }

    let target = model_file(m);
    let tmp = PathBuf::from(format!("{}.part", target.display()));
    if let Err(e) = download_to(ctx, &u, &tmp, on_progress) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    let _ = fs::remove_file(&target);
    fs::rename(&tmp, &target).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("改名失败: {e}")
    })?;
    Ok(target)
}

fn download_sense_voice(
    ctx: &CmdCtx,
    u: &str,
    models_dir: &Path,
    on_progress: &mut dyn FnMut(i64, i64),
) -> Result<PathBuf, String> {
    let archive_tmp = models_dir.join("sense-voice-small-int8.tar.bz2.part");
    if let Err(e) = download_to(ctx, u, &archive_tmp, on_progress) {
        let _ = fs::remove_file(&archive_tmp);
        return Err(e);
    }

    let stage_dir = models_dir.join(format!("{}.part", Model::SenseVoiceSmall.file_name()));
    let _ = fs::remove_dir_all(&stage_dir);
    fs::create_dir_all(&stage_dir).map_err(|e| format!("建临时解压目录失败: {e}"))?;

    let ex_res = extract_sense_voice_tar_bz2(&archive_tmp, &stage_dir);
    let _ = fs::remove_file(&archive_tmp);
    if let Err(e) = ex_res {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err(e);
    }

    let final_dir = models_dir.join(Model::SenseVoiceSmall.file_name());
    let _ = fs::remove_dir_all(&final_dir);
    fs::rename(&stage_dir, &final_dir).map_err(|e| {
        let _ = fs::remove_dir_all(&stage_dir);
        format!("落盘 SenseVoice 模型失败: {e}")
    })?;
    Ok(model_file(Model::SenseVoiceSmall))
}

fn extract_sense_voice_tar_bz2(archive_path: &Path, dst_dir: &Path) -> Result<(), String> {
    let f = File::open(archive_path).map_err(|e| format!("打开模型归档失败: {e}"))?;
    let mut ar = tar::Archive::new(DecoderReader::new(f));
    let mut got_model = false;
    let mut got_tokens = false;

    let entries = ar
        .entries()
        .map_err(|e| format!("解压 SenseVoice 模型失败: {e}"))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| format!("解压 SenseVoice 模型失败: {e}"))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry
            .path()
            .map_err(|e| format!("解压 SenseVoice 路径失败: {e}"))?;
        let base = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        if base != "model.int8.onnx" && base != "tokens.txt" {
            continue;
        }
        let out_path = dst_dir.join(&base);
        let mut out = File::create(&out_path).map_err(|e| format!("写入 {base} 失败: {e}"))?;
        io::copy(&mut entry, &mut out).map_err(|e| format!("写入 {base} 失败: {e}"))?;
        if base == "model.int8.onnx" {
            got_model = true;
        } else if base == "tokens.txt" {
            got_tokens = true;
        }
    }
    if !got_model || !got_tokens {
        return Err(format!(
            "SenseVoice 归档缺少必要文件（model.int8.onnx={got_model}, tokens.txt={got_tokens}）"
        ));
    }
    Ok(())
}

/// 流式下载到文件（带进度与 Content-Length 校验）。
pub(crate) fn download_to(
    ctx: &CmdCtx,
    url: &str,
    out_path: &Path,
    on_progress: &mut dyn FnMut(i64, i64),
) -> Result<(), String> {
    let client = lp_httpx::client_for_url(Lane::Api, url);
    let url_owned = url.to_string();
    let out_owned = out_path.to_path_buf();
    let ctx_c = ctx.clone();

    // 在 Tokio 运行时上按 chunk 拉流并回调进度（同步桥接）
    lp_httpx::runtime().block_on(async move {
        let mut resp = client
            .get(&url_owned)
            .send()
            .await
            .map_err(|e| format!("下载请求失败: {e}"))?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(format!("下载失败: HTTP {status}"));
        }
        let total = resp.content_length().unwrap_or(0) as i64;
        let mut f = File::create(&out_owned).map_err(|e| format!("建文件失败: {e}"))?;
        let mut got = 0i64;
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("下载中断: {e}"))?
        {
            if ctx_c.is_cancelled() {
                return Err("下载已取消".into());
            }
            f.write_all(&chunk).map_err(|e| format!("写入失败: {e}"))?;
            got += chunk.len() as i64;
            on_progress(got, total);
        }
        if total > 0 && got != total {
            return Err(format!(
                "下载不完整: 收到 {got} 字节，应当是 {total} —— 网络中途断了，请重试"
            ));
        }
        Ok(())
    })
}

pub(crate) fn copy_stream_atomic<R: Read>(mut reader: R, out_path: &Path) -> Result<(), String> {
    let tmp = PathBuf::from(format!("{}.part", out_path.display()));
    let mut dst = File::create(&tmp).map_err(|e| e.to_string())?;
    if let Err(e) = io::copy(&mut reader, &mut dst) {
        let _ = fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    drop(dst);
    let _ = fs::remove_file(out_path);
    fs::rename(&tmp, out_path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })
}
