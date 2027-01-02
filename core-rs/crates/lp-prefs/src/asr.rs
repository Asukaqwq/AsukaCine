//! 本地 AI 听译（ASR）设置、硬件探测与模型管理命令（对齐 core/prefs/asr.go）。
//!
//! 下载执行器通过 `register_asr_download_hooks` 由 Phase 4 `lp-transcribe` 注入，避免循环依赖。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use serde::Serialize;
use serde_json::{Value, json};

use lp_bus::{BusError, CmdCtx, E_INTERNAL, E_INVALID, E_UNSUPPORTED, E_UPSTREAM};
use lp_config::Prefs;

pub type ProgressCb<'a> = &'a mut dyn FnMut(&str, i64, i64);

pub trait AsrDownloader: Send + Sync {
    fn download_engine(&self, ctx: &CmdCtx, mode: &str, on_progress: ProgressCb<'_>) -> Result<(), String>;
    fn download_ffmpeg(&self, ctx: &CmdCtx, on_progress: ProgressCb<'_>) -> Result<(), String>;
    fn download_model(&self, ctx: &CmdCtx, model: &str, mirror_base: &str, on_progress: ProgressCb<'_>) -> Result<(), String>;
}

static ASR_DOWNLOADER: OnceLock<RwLock<Option<Arc<dyn AsrDownloader>>>> = OnceLock::new();
static ASR_DL_MU: OnceLock<Mutex<()>> = OnceLock::new();

pub fn register_asr_downloader(dl: Arc<dyn AsrDownloader>) {
    let cell = ASR_DOWNLOADER.get_or_init(|| RwLock::new(None));
    if let Ok(mut g) = cell.write() {
        *g = Some(dl);
    }
}

fn downloader() -> Option<Arc<dyn AsrDownloader>> {
    ASR_DOWNLOADER.get()?.read().ok()?.clone()
}

struct ModelSpec {
    key: &'static str,
    display_name: &'static str,
    description: &'static str,
    engine: &'static str,
    file_name: &'static str,
    approx_size: i64,
    size_label: &'static str,
}

const MB: i64 = 1024 * 1024;

const MODELS: &[ModelSpec] = &[
    ModelSpec {
        key: "sensevoice-small",
        display_name: "SenseVoice-Small（日韩极速）",
        description: "日 / 韩 / 英 / 中 / 粤；非自回归架构，纯 CPU 即可极速跑通，低占用首选",
        engine: "sherpa-onnx",
        file_name: "sense-voice-small-int8",
        approx_size: 230 * MB,
        size_label: "约 230 MB",
    },
    ModelSpec {
        key: "kotoba-whisper",
        display_name: "Kotoba-Whisper v2.2（日语专项）",
        description: "日剧 / 动画专项；基于 ReazonSpeech 蒸馏，显著降低日语复读幻觉",
        engine: "whisper.cpp",
        file_name: "kotoba-whisper-v2.2-ggml-q5_0.bin",
        approx_size: 513 * MB,
        size_label: "约 513 MB",
    },
    ModelSpec {
        key: "whisper-turbo",
        display_name: "Whisper-large-v3-turbo（通用多语种）",
        description: "英文 / 欧美剧 / 广泛 99 语种；兼顾速度与复杂口音、长难句高精度",
        engine: "whisper.cpp",
        file_name: "ggml-large-v3-turbo-q5_0.bin",
        approx_size: 574 * MB,
        size_label: "约 574 MB",
    },
];

fn lookup_model(key: &str) -> Result<&'static ModelSpec, String> {
    MODELS
        .iter()
        .find(|m| m.key == key)
        .ok_or_else(|| format!("未知的 ASR 模型: {key}"))
}

fn models_dir() -> PathBuf {
    lp_paths::root().join("models")
}

fn exe_name(stem: &str) -> String {
    if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.to_string()
    }
}

fn is_file(p: &Path) -> bool {
    fs::metadata(p).map(|m| m.is_file()).unwrap_or(false)
}

fn downloaded_size(m: &ModelSpec) -> i64 {
    if m.key == "sensevoice-small" {
        let dir = models_dir().join(m.file_name);
        let Ok(s1) = fs::metadata(dir.join("model.int8.onnx")) else {
            return 0;
        };
        let Ok(s2) = fs::metadata(dir.join("tokens.txt")) else {
            return 0;
        };
        return (s1.len() + s2.len()) as i64;
    }
    fs::metadata(models_dir().join(m.file_name))
        .map(|s| s.len() as i64)
        .unwrap_or(0)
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

pub fn list_model_infos() -> Vec<ModelInfo> {
    MODELS
        .iter()
        .map(|m| {
            let sz = downloaded_size(m);
            ModelInfo {
                key: m.key.into(),
                display_name: m.display_name.into(),
                description: m.description.into(),
                engine: m.engine.into(),
                file_name: m.file_name.into(),
                approx_size: m.approx_size,
                size_label: m.size_label.into(),
                downloaded: sz > MB,
                downloaded_size: sz,
            }
        })
        .collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct EngineStatusInfo {
    pub ffmpeg_ready: bool,
    pub whisper_cpu_ready: bool,
    pub whisper_gpu_ready: bool,
    pub sherpa_cpu_ready: bool,
    pub sherpa_gpu_ready: bool,
    pub cpu_ready: bool,
    pub gpu_ready: bool,
}

fn resolve_ffmpeg_exists() -> bool {
    let name = exe_name("ffmpeg");
    if is_file(&lp_paths::root().join("bin").join(&name)) {
        return true;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            for c in [d.join(&name), d.join("ffmpeg").join(&name), d.join("bin").join(&name)] {
                if is_file(&c) {
                    return true;
                }
            }
        }
    }
    if let Ok(path_env) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_env) {
            if is_file(&dir.join(&name)) {
                return true;
            }
        }
    }
    false
}

pub fn current_engine_status() -> EngineStatusInfo {
    let cpu_dir = lp_paths::root().join("bin").join("asr").join("cpu");
    let gpu_dir = lp_paths::root().join("bin").join("asr").join("gpu");
    let w_exe = exe_name("whisper-cli");
    let s_exe = exe_name("sherpa-onnx-offline");
    let whisper_cpu = is_file(&cpu_dir.join(&w_exe));
    let whisper_gpu = is_file(&gpu_dir.join(&w_exe));
    let sherpa_cpu = is_file(&cpu_dir.join(&s_exe));
    let sherpa_gpu = is_file(&gpu_dir.join(&s_exe));
    EngineStatusInfo {
        ffmpeg_ready: resolve_ffmpeg_exists(),
        whisper_cpu_ready: whisper_cpu,
        whisper_gpu_ready: whisper_gpu,
        sherpa_cpu_ready: sherpa_cpu,
        sherpa_gpu_ready: sherpa_gpu,
        cpu_ready: whisper_cpu || sherpa_cpu,
        gpu_ready: whisper_gpu || sherpa_gpu,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct HardwareInfo {
    pub has_vulkan: bool,
    pub has_cuda: bool,
    pub gpu_render_active: bool,
    pub recommended_mode: String,
    pub reason: String,
}

pub fn probe_hardware(gpu_render_active: bool) -> HardwareInfo {
    #[cfg(windows)]
    let (has_vulkan, has_cuda) = {
        let root = std::env::var("SystemRoot")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| r"C:\Windows".into());
        let sys32 = PathBuf::from(root).join("System32");
        (
            is_file(&sys32.join("vulkan-1.dll")),
            is_file(&sys32.join("nvcuda.dll")),
        )
    };
    #[cfg(not(windows))]
    let (has_vulkan, has_cuda) = (false, false);
    let (recommended_mode, reason) = if !has_vulkan && !has_cuda {
        (
            "cpu",
            "未检测到 Vulkan/CUDA GPU 加速环境，推荐仅下载 CPU 引擎（零显存占用）",
        )
    } else if gpu_render_active {
        (
            "cpu",
            "检测到当前已开启超分或补帧，推荐优先使用 CPU 引擎以避免与画面渲染抢占显存，也可选择「CPU + GPU 全下」按需切换",
        )
    } else if has_cuda {
        (
            "both",
            "检测到本机支持 NVIDIA CUDA / Vulkan，可选择 GPU 引擎加速听写，或「CPU + GPU 全下」以便开启补帧/超分时一键切回 CPU",
        )
    } else {
        (
            "both",
            "检测到本机支持 Vulkan GPU，可选择 GPU 引擎或「CPU + GPU 全下」按需切换",
        )
    };
    HardwareInfo {
        has_vulkan,
        has_cuda,
        gpu_render_active,
        recommended_mode: recommended_mode.into(),
        reason: reason.into(),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct LegacyModelInfo {
    pub name: String,
    pub path: String,
    pub size: i64,
}

fn is_legacy_whisper_file(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    if !low.ends_with(".bin") || low.contains("turbo") || low.contains("kotoba") {
        return false;
    }
    ["ggml-tiny", "ggml-base", "ggml-medium", "ggml-large"]
        .iter()
        .any(|p| low.starts_with(p))
}

pub fn legacy_model_files() -> Vec<LegacyModelInfo> {
    let Ok(rd) = fs::read_dir(models_dir()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_legacy_whisper_file(&name) {
            continue;
        }
        out.push(LegacyModelInfo {
            name,
            path: entry.path().to_string_lossy().into_owned(),
            size: meta.len() as i64,
        });
    }
    out
}

#[derive(Serialize)]
pub struct AsrSettings {
    pub enabled: bool,
    pub default_model: String,
    pub backend: String,
    pub language: String,
    pub auto_translate: bool,
    pub mirror_base: String,
    pub models: Vec<ModelInfo>,
    pub engine: EngineStatusInfo,
    pub hardware: HardwareInfo,
    pub legacy_models: Vec<LegacyModelInfo>,
}

fn asr_settings_snapshot(p: &Prefs) -> AsrSettings {
    let c = p.asr_of();
    AsrSettings {
        enabled: c.enabled,
        default_model: c.default_model,
        backend: c.backend,
        language: c.language,
        auto_translate: c.auto_translate,
        mirror_base: c.mirror_base,
        models: list_model_infos(),
        engine: current_engine_status(),
        hardware: probe_hardware(p.gpu_render_active()),
        legacy_models: legacy_model_files(),
    }
}

fn delete_model(m: &ModelSpec) -> Result<(), String> {
    if m.key == "sensevoice-small" {
        let dir = models_dir().join(m.file_name);
        if dir.exists() {
            fs::remove_dir_all(&dir).map_err(|e| format!("删除模型目录失败: {e}"))?;
        }
        return Ok(());
    }
    let f = models_dir().join(m.file_name);
    if f.exists() {
        fs::remove_file(&f).map_err(|e| format!("删除模型失败: {e}"))?;
    }
    Ok(())
}

pub(crate) fn register_asr_commands() {
    lp_bus::register("prefs.getAsr", |_ctx, _seq, _a| {
        let p = lp_config::current().prefs_of();
        Ok(serde_json::to_value(asr_settings_snapshot(&p)).unwrap())
    });

    lp_bus::register("prefs.setAsr", |_ctx, _seq, a| {
        let saved = lp_config::try_update_prefs(false, |_, p| {
            let mut cur = p.asr_of();

            if let Some(v) = a.get("enabled").and_then(Value::as_bool) {
                cur.enabled = v;
            }
            if let Some(v) = a.get("default_model").and_then(Value::as_str) {
                let m = lookup_model(v.trim()).map_err(|e| BusError::new(E_INVALID, e))?;
                cur.default_model = m.key.to_string();
            }
            if let Some(v) = a.get("backend").and_then(Value::as_str) {
                let b = v.trim().to_ascii_lowercase();
                if b != "auto" && b != "cpu" && b != "gpu" {
                    return Err(BusError::new(E_INVALID, "推理后端仅支持 auto / cpu / gpu"));
                }
                cur.backend = b;
            }
            if let Some(v) = a.get("language").and_then(Value::as_str) {
                let l = v.trim().to_ascii_lowercase();
                match l.as_str() {
                    "auto" | "ja" | "ko" | "en" | "zh" => cur.language = l,
                    _ => {
                        return Err(BusError::new(
                            E_INVALID,
                            "源语种仅支持 auto / ja / ko / en / zh",
                        ));
                    }
                }
            }
            if let Some(v) = a.get("auto_translate").and_then(Value::as_bool) {
                cur.auto_translate = v;
            }
            if let Some(v) = a.get("mirror_base").and_then(Value::as_str) {
                cur.mirror_base = v.trim().trim_end_matches('/').to_string();
            }

            let clamped = cur.clamped();
            p.asr = Some(clamped);
            Ok(p.clone())
        })
        .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))??;
        Ok(serde_json::to_value(asr_settings_snapshot(&saved)).unwrap())
    });

    lp_bus::register("prefs.probeAsrHardware", |_ctx, _seq, _a| {
        let p = lp_config::current().prefs_of();
        Ok(json!({
            "hardware": probe_hardware(p.gpu_render_active()),
            "engine": current_engine_status(),
        }))
    });

    lp_bus::register("prefs.downloadAsrEngine", |ctx, _seq, a| {
        let mode = a
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if mode != "cpu" && mode != "gpu" && mode != "both" && mode != "ffmpeg" {
            return Err(BusError::new(
                E_INVALID,
                "mode 仅支持 cpu / gpu / both / ffmpeg",
            ));
        }
        let Some(dl) = downloader() else {
            return Err(BusError::new(E_UNSUPPORTED, "ASR 下载引擎尚未注册"));
        };
        let mu = ASR_DL_MU.get_or_init(|| Mutex::new(()));
        let Ok(_g) = mu.try_lock() else {
            return Err(BusError::new(E_INVALID, "已有 ASR 下载任务正在进行，请稍候"));
        };
        let mut last_pct: i64 = -1;
        let mode_copy = mode.clone();
        let mut emit_progress = |stage: &str, done: i64, total: i64| {
            let pct = if total > 0 { done * 100 / total } else { 0 };
            if pct != last_pct {
                last_pct = pct;
                lp_bus::emit(
                    "prefs.asrDownloadProgress",
                    &json!({
                        "kind": "engine",
                        "target": mode_copy,
                        "stage": stage,
                        "done": done,
                        "total": total,
                        "percent": pct,
                    }),
                    "",
                );
            }
        };
        let res = if mode == "ffmpeg" {
            dl.download_ffmpeg(ctx, &mut emit_progress)
        } else {
            dl.download_engine(ctx, &mode, &mut emit_progress)
        };
        res.map_err(|e| BusError::new(E_UPSTREAM, e))?;
        let p = lp_config::current().prefs_of();
        Ok(serde_json::to_value(asr_settings_snapshot(&p)).unwrap())
    });

    lp_bus::register("prefs.downloadAsrModel", |ctx, _seq, a| {
        let key = a.get("model").and_then(Value::as_str).unwrap_or("").trim();
        let spec = lookup_model(key).map_err(|e| BusError::new(E_INVALID, e))?;
        let mirror = a
            .get("mirror_base")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| lp_config::current().prefs_of().asr_of().mirror_base);
        let Some(dl) = downloader() else {
            return Err(BusError::new(E_UNSUPPORTED, "ASR 下载引擎尚未注册"));
        };
        let mu = ASR_DL_MU.get_or_init(|| Mutex::new(()));
        let Ok(_g) = mu.try_lock() else {
            return Err(BusError::new(E_INVALID, "已有 ASR 下载任务正在进行，请稍候"));
        };
        let mut last_pct: i64 = -1;
        let mut emit_progress = |stage: &str, done: i64, total: i64| {
            let pct = if total > 0 { done * 100 / total } else { 0 };
            if pct != last_pct {
                last_pct = pct;
                let st = if stage.is_empty() {
                    format!("正在下载 {}", spec.display_name)
                } else {
                    stage.to_string()
                };
                lp_bus::emit(
                    "prefs.asrDownloadProgress",
                    &json!({
                        "kind": "model",
                        "target": spec.key,
                        "stage": st,
                        "done": done,
                        "total": total,
                        "percent": pct,
                    }),
                    "",
                );
            }
        };
        dl.download_model(ctx, spec.key, &mirror, &mut emit_progress)
            .map_err(|e| BusError::new(E_UPSTREAM, e))?;
        let p = lp_config::current().prefs_of();
        Ok(serde_json::to_value(asr_settings_snapshot(&p)).unwrap())
    });

    lp_bus::register("prefs.deleteAsrModel", |_ctx, _seq, a| {
        let key = a.get("model").and_then(Value::as_str).unwrap_or("").trim();
        let spec = lookup_model(key).map_err(|e| BusError::new(E_INVALID, e))?;
        delete_model(spec).map_err(|e| BusError::new(E_INTERNAL, e))?;
        let p = lp_config::current().prefs_of();
        Ok(serde_json::to_value(asr_settings_snapshot(&p)).unwrap())
    });

    lp_bus::register("prefs.purgeLegacyWhisperModels", |_ctx, _seq, _a| {
        let files = legacy_model_files();
        let mut removed = 0usize;
        let mut freed = 0i64;
        for f in files {
            if let Err(e) = fs::remove_file(&f.path) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    return Err(BusError::new(
                        E_INTERNAL,
                        format!("删除旧模型 {} 失败: {e}", f.name),
                    ));
                }
            }
            removed += 1;
            freed += f.size;
        }
        let p = lp_config::current().prefs_of();
        Ok(json!({
            "removed": removed,
            "freed_bytes": freed,
            "settings": asr_settings_snapshot(&p),
        }))
    });
}
