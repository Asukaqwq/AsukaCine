//! 外部 ASR 推理引擎定位、CPU/GPU 隔离目录与自动下载（对齐 core/transcribe/deps.go）。

use std::collections::HashMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

use bzip2_rs::DecoderReader;
use serde::Deserialize;

use lp_bus::CmdCtx;
use lp_httpx::Lane;
use lp_player::hide_cmd_window;

use crate::model::{EngineKind, copy_stream_atomic, download_to};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Auto,
    Cpu,
    Gpu,
}

impl Backend {
    pub fn normalize(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "cpu" => Backend::Cpu,
            "gpu" => Backend::Gpu,
            _ => Backend::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Backend::Auto => "auto",
            Backend::Cpu => "cpu",
            Backend::Gpu => "gpu",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Deps {
    pub whisper: String,
    pub sherpa: String,
    pub ffmpeg: String,
    pub resolved_backend: Backend,
    pub ready: bool,
}

pub fn bin_dir() -> PathBuf {
    lp_paths::root().join("bin")
}

pub fn asr_bin_root() -> PathBuf {
    bin_dir().join("asr")
}

pub fn asr_cpu_dir() -> PathBuf {
    asr_bin_root().join("cpu")
}

pub fn asr_gpu_dir() -> PathBuf {
    asr_bin_root().join("gpu")
}

fn exe_name(stem: &str) -> String {
    if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.to_string()
    }
}

fn engine_exe_name(engine: EngineKind) -> String {
    match engine {
        EngineKind::SherpaOnnx => exe_name("sherpa-onnx-offline"),
        EngineKind::WhisperCpp => exe_name("whisper-cli"),
    }
}

fn is_file(p: &Path) -> bool {
    fs::metadata(p).map(|m| m.is_file()).unwrap_or(false)
}

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn runs_ok(exe: &str) -> bool {
    static MEMO: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    let mu = MEMO.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(&v) = mu.lock().unwrap_or_else(|e| e.into_inner()).get(exe) {
        return v;
    }
    let mut cmd = Command::new(exe);
    cmd.arg("-version");
    hide_cmd_window(&mut cmd);
    let ok = cmd.status().map(|s| s.success()).unwrap_or(false);
    mu.lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(exe.to_string(), ok);
    ok
}

fn common_ffmpeg_locations() -> &'static [&'static str] {
    #[cfg(windows)]
    {
        &[
            r"C:\ffmpeg\bin\ffmpeg.exe",
            r"C:\Program Files\ffmpeg\bin\ffmpeg.exe",
        ]
    }
    #[cfg(target_os = "macos")]
    {
        &["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"]
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        &["/usr/bin/ffmpeg", "/usr/local/bin/ffmpeg", "/snap/bin/ffmpeg"]
    }
}

pub fn resolve_ffmpeg(configured: &str) -> String {
    let name = exe_name("ffmpeg");
    if !configured.is_empty() {
        return if is_file(Path::new(configured)) {
            configured.to_string()
        } else {
            String::new()
        };
    }
    let cached = bin_dir().join(&name);
    if is_file(&cached) {
        return cached.to_string_lossy().to_string();
    }
    let d = exe_dir();
    for c in [
        d.join(&name),
        d.join("ffmpeg").join(&name),
        d.join("bin").join(&name),
    ] {
        if is_file(&c) {
            return c.to_string_lossy().to_string();
        }
    }
    if runs_ok(&name) {
        return name;
    }
    for c in common_ffmpeg_locations() {
        if is_file(Path::new(c)) {
            return (*c).to_string();
        }
    }
    String::new()
}

fn resolve_in_dir(dir: &Path, engine: EngineKind) -> String {
    let p = dir.join(engine_exe_name(engine));
    if is_file(&p) {
        p.to_string_lossy().to_string()
    } else {
        String::new()
    }
}

fn resolve_legacy_or_system_engine(engine: EngineKind) -> String {
    let name = engine_exe_name(engine);
    let cached = bin_dir().join(&name);
    if is_file(&cached) {
        return cached.to_string_lossy().to_string();
    }
    let d = exe_dir();
    for c in [
        d.join(&name),
        d.join("whisper").join(&name),
        d.join("asr").join(&name),
        d.join("bin").join(&name),
        d.join("..").join("Resources").join("whisper").join(&name),
    ] {
        if is_file(&c) {
            return c.to_string_lossy().to_string();
        }
    }
    if runs_ok(&name) {
        return name;
    }
    if engine == EngineKind::WhisperCpp {
        for alt in ["main", "whisper"] {
            let c = d.join(exe_name(alt));
            if is_file(&c) {
                return c.to_string_lossy().to_string();
            }
        }
    }
    String::new()
}

pub fn resolve_engine(
    engine: EngineKind,
    backend: Backend,
    gpu_render_active: bool,
    configured: &str,
) -> (String, Backend) {
    if !configured.is_empty() {
        if is_file(Path::new(configured)) {
            let b = if backend == Backend::Auto {
                Backend::Cpu
            } else {
                backend
            };
            return (configured.to_string(), b);
        }
        return (String::new(), backend);
    }

    match backend {
        Backend::Gpu => {
            let p = resolve_in_dir(&asr_gpu_dir(), engine);
            if !p.is_empty() {
                return (p, Backend::Gpu);
            }
            if engine == EngineKind::SherpaOnnx {
                let p = resolve_in_dir(&asr_cpu_dir(), engine);
                if !p.is_empty() {
                    return (p, Backend::Cpu);
                }
                let p = resolve_legacy_or_system_engine(engine);
                if !p.is_empty() {
                    return (p, Backend::Cpu);
                }
            }
            (String::new(), Backend::Gpu)
        }
        Backend::Cpu => {
            let p = resolve_in_dir(&asr_cpu_dir(), engine);
            if !p.is_empty() {
                return (p, Backend::Cpu);
            }
            let p = resolve_legacy_or_system_engine(engine);
            if !p.is_empty() {
                return (p, Backend::Cpu);
            }
            (String::new(), Backend::Cpu)
        }
        Backend::Auto => {
            if !gpu_render_active {
                let p = resolve_in_dir(&asr_gpu_dir(), engine);
                if !p.is_empty() {
                    return (p, Backend::Gpu);
                }
            }
            let p = resolve_in_dir(&asr_cpu_dir(), engine);
            if !p.is_empty() {
                return (p, Backend::Cpu);
            }
            let p = resolve_in_dir(&asr_gpu_dir(), engine);
            if !p.is_empty() {
                return (p, Backend::Gpu);
            }
            let p = resolve_legacy_or_system_engine(engine);
            if !p.is_empty() {
                return (p, Backend::Cpu);
            }
            (String::new(), Backend::Cpu)
        }
    }
}

pub fn resolve_deps_for(
    engine: EngineKind,
    backend: Backend,
    gpu_render_active: bool,
    configured_bin: &str,
    configured_ffmpeg: &str,
) -> Deps {
    let (bin, resolved) = resolve_engine(engine, backend, gpu_render_active, configured_bin);
    let ff = resolve_ffmpeg(configured_ffmpeg);
    let mut d = Deps {
        whisper: String::new(),
        sherpa: String::new(),
        ffmpeg: ff,
        resolved_backend: resolved,
        ready: false,
    };
    if engine == EngineKind::SherpaOnnx {
        d.sherpa = bin;
        d.ready = !d.sherpa.is_empty() && !d.ffmpeg.is_empty();
    } else {
        d.whisper = bin;
        d.ready = !d.whisper.is_empty() && !d.ffmpeg.is_empty();
    }
    d
}

pub fn deps_error_for(engine: EngineKind, backend: Backend, d: &Deps) -> Result<(), String> {
    let want_bin = if engine == EngineKind::SherpaOnnx {
        "sherpa-onnx-offline"
    } else {
        "whisper-cli"
    };
    let has_bin = if engine == EngineKind::SherpaOnnx {
        !d.sherpa.is_empty()
    } else {
        !d.whisper.is_empty()
    };
    if !has_bin && d.ffmpeg.is_empty() {
        return Err(format!(
            "缺少 {want_bin} 和 ffmpeg，请先在「AI 字幕与听译」设置页下载听译引擎并安装 ffmpeg"
        ));
    }
    if !has_bin {
        if backend == Backend::Gpu {
            return Err(format!(
                "当前已强制 GPU 后端，但尚未下载 GPU 版 {want_bin}；请在「AI 字幕与听译」设置页下载 GPU 引擎或切换为 CPU 后端"
            ));
        }
        return Err(format!(
            "找不到 {want_bin}，请在「AI 字幕与听译」设置页下载 CPU/GPU 听译引擎"
        ));
    }
    if d.ffmpeg.is_empty() {
        return Err("找不到 ffmpeg，请先安装 ffmpeg 并放进应用目录或 PATH".into());
    }
    Ok(())
}

#[derive(Deserialize)]
struct GhRelease {
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    #[serde(default)]
    name: String,
    #[serde(default)]
    browser_download_url: String,
}

fn fetch_recent_github_releases(repo: &str, limit: usize) -> Result<Vec<GhRelease>, String> {
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page={limit}");
    let client = lp_httpx::client_for_url(Lane::Api, &url);
    lp_httpx::runtime().block_on(async move {
        let resp = client
            .get(&url)
            .header("Accept", "application/vnd.github+json")
            .header("User-Agent", "LinPlayer-ASR/2.0")
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(format!("GitHub API HTTP {status}"));
        }
        resp.json::<Vec<GhRelease>>()
            .await
            .map_err(|e| e.to_string())
    })
}

pub fn download_engine(
    ctx: &CmdCtx,
    mode: &str,
    on_progress: &mut dyn FnMut(&str, i64, i64),
) -> Result<(), String> {
    if !cfg!(windows) {
        return Err(format!(
            "当前仅支持 Windows 应用内自动下载 ASR 引擎，其他平台请自行编译并放入 {}",
            asr_bin_root().display()
        ));
    }
    match mode.trim().to_ascii_lowercase().as_str() {
        "cpu" => download_cpu_engines(ctx, on_progress),
        "gpu" => download_gpu_engines(ctx, on_progress),
        "both" => {
            download_cpu_engines(ctx, on_progress)?;
            download_gpu_engines(ctx, on_progress)
        }
        other => Err(format!("不支持的引擎下载模式: {other}（仅支持 cpu / gpu / both）")),
    }
}

fn download_cpu_engines(
    ctx: &CmdCtx,
    on_progress: &mut dyn FnMut(&str, i64, i64),
) -> Result<(), String> {
    let dst = asr_cpu_dir();
    fs::create_dir_all(&dst).map_err(|e| format!("创建 CPU 引擎目录失败: {e}"))?;

    let w_url = resolve_whisper_asset_url(false)
        .map_err(|e| format!("获取 whisper.cpp CPU 版下载地址失败: {e}"))?;
    let w_zip = dst.join("whisper-cpu.zip.part");
    if let Err(e) = download_to(ctx, &w_url, &w_zip, &mut |done, total| {
        on_progress("正在下载 whisper.cpp（CPU）", done, total);
    }) {
        let _ = fs::remove_file(&w_zip);
        return Err(e);
    }
    let ex = extract_binaries_from_zip(&w_zip, &dst, &["whisper-cli.exe"]);
    let _ = fs::remove_file(&w_zip);
    ex.map_err(|e| format!("解压 whisper.cpp CPU 版失败: {e}"))?;

    let s_url = resolve_sherpa_asset_url(false)
        .map_err(|e| format!("whisper.cpp（CPU）已就绪，但获取 sherpa-onnx（CPU）失败: {e}"))?;
    let s_arc = dst.join("sherpa-cpu.tar.bz2.part");
    if let Err(e) = download_to(ctx, &s_url, &s_arc, &mut |done, total| {
        on_progress("正在下载 sherpa-onnx（CPU）", done, total);
    }) {
        let _ = fs::remove_file(&s_arc);
        return Err(e);
    }
    let ex2 = extract_binaries_from_tar_bz2(&s_arc, &dst, &["sherpa-onnx-offline.exe"]);
    let _ = fs::remove_file(&s_arc);
    ex2.map_err(|e| format!("解压 sherpa-onnx CPU 版失败: {e}"))
}

fn download_gpu_engines(
    ctx: &CmdCtx,
    on_progress: &mut dyn FnMut(&str, i64, i64),
) -> Result<(), String> {
    let dst = asr_gpu_dir();
    fs::create_dir_all(&dst).map_err(|e| format!("创建 GPU 引擎目录失败: {e}"))?;

    let w_url = resolve_whisper_asset_url(true)
        .map_err(|e| format!("获取 whisper.cpp GPU 版下载地址失败: {e}"))?;
    let w_zip = dst.join("whisper-gpu.zip.part");
    if let Err(e) = download_to(ctx, &w_url, &w_zip, &mut |done, total| {
        on_progress("正在下载 whisper.cpp（GPU）", done, total);
    }) {
        let _ = fs::remove_file(&w_zip);
        return Err(e);
    }
    let ex = extract_binaries_from_zip(&w_zip, &dst, &["whisper-cli.exe"]);
    let _ = fs::remove_file(&w_zip);
    ex.map_err(|e| format!("解压 whisper.cpp GPU 版失败: {e}"))?;

    if resolve_in_dir(&asr_cpu_dir(), EngineKind::SherpaOnnx).is_empty() {
        let cpu_dir = asr_cpu_dir();
        if fs::create_dir_all(&cpu_dir).is_ok() {
            if let Ok(s_url) = resolve_sherpa_asset_url(false) {
                let s_arc = cpu_dir.join("sherpa-cpu.tar.bz2.part");
                if download_to(ctx, &s_url, &s_arc, &mut |done, total| {
                    on_progress("正在补齐 SenseVoice 引擎（sherpa-onnx）", done, total);
                })
                .is_ok()
                {
                    let _ = extract_binaries_from_tar_bz2(
                        &s_arc,
                        &cpu_dir,
                        &["sherpa-onnx-offline.exe"],
                    );
                }
                let _ = fs::remove_file(&s_arc);
            }
        }
    }
    Ok(())
}

fn resolve_whisper_asset_url(gpu: bool) -> Result<String, String> {
    let rels = fetch_recent_github_releases("ggml-org/whisper.cpp", 12)?;
    for rel in rels {
        if rel.assets.is_empty() {
            continue;
        }
        if !gpu {
            for a in &rel.assets {
                if a.name.eq_ignore_ascii_case("whisper-bin-x64.zip") {
                    return Ok(a.browser_download_url.clone());
                }
            }
            for a in &rel.assets {
                let l = a.name.to_ascii_lowercase();
                if l.ends_with(".zip")
                    && l.contains("x64")
                    && !l.contains("cuda")
                    && !l.contains("cublas")
                    && !l.contains("vulkan")
                    && !l.contains("blas")
                {
                    return Ok(a.browser_download_url.clone());
                }
            }
            continue;
        }
        let mut cuda12 = String::new();
        let mut cuda_any = String::new();
        for a in &rel.assets {
            let l = a.name.to_ascii_lowercase();
            if !l.ends_with(".zip") || !l.contains("x64") {
                continue;
            }
            if l.contains("vulkan") {
                return Ok(a.browser_download_url.clone());
            }
            if l.contains("cublas-12") || l.contains("cuda-12") {
                cuda12 = a.browser_download_url.clone();
            } else if l.contains("cublas") || l.contains("cuda") {
                cuda_any = a.browser_download_url.clone();
            }
        }
        if !cuda12.is_empty() {
            return Ok(cuda12);
        }
        if !cuda_any.is_empty() {
            return Ok(cuda_any);
        }
    }
    if gpu {
        Err("未在 whisper.cpp 最近发行版中找到 Windows x64 GPU 构建".into())
    } else {
        Err("未在 whisper.cpp 最近发行版中找到 Windows x64 CPU 构建".into())
    }
}

fn resolve_sherpa_asset_url(gpu: bool) -> Result<String, String> {
    let rels = fetch_recent_github_releases("k2-fsa/sherpa-onnx", 5)?;
    for rel in rels {
        if rel.assets.is_empty() {
            continue;
        }
        let mut best_score = -1i32;
        let mut best_url = String::new();
        for a in &rel.assets {
            let l = a.name.to_ascii_lowercase();
            if !l.ends_with(".tar.bz2") || !l.contains("win-x64") {
                continue;
            }
            if l.contains("-lib.")
                || l.contains("debug")
                || l.contains("jni")
                || l.contains("relwithdebinfo")
            {
                continue;
            }
            let is_gpu = l.contains("cuda") || l.contains("directml");
            if gpu != is_gpu {
                continue;
            }
            let mut score = 0i32;
            if l.contains("shared") {
                score += 100;
            }
            if l.contains("release") {
                score += 50;
            }
            if l.contains("-mt-") {
                score += 20;
            }
            if l.contains("no-tts") {
                score += 10;
            }
            if score > best_score {
                best_score = score;
                best_url = a.browser_download_url.clone();
            }
        }
        if !best_url.is_empty() {
            return Ok(best_url);
        }
    }
    Err("未在 sherpa-onnx 最近发行版中找到 Windows x64 可执行构建".into())
}

fn extract_binaries_from_zip(
    zip_path: &Path,
    dst_dir: &Path,
    required_exes: &[&str],
) -> Result<(), String> {
    let f = File::open(zip_path).map_err(|e| e.to_string())?;
    let mut zr = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
    let mut need: HashMap<String, bool> = required_exes
        .iter()
        .map(|s| (s.to_ascii_lowercase(), false))
        .collect();

    for i in 0..zr.len() {
        let mut entry = zr.by_index(i).map_err(|e| e.to_string())?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().replace('\\', "/");
        let base = name.rsplit('/').next().unwrap_or(&name);
        let lower = base.to_ascii_lowercase();
        if !lower.ends_with(".dll") && !lower.ends_with(".exe") {
            continue;
        }
        let out_path = dst_dir.join(base);
        copy_stream_atomic(&mut entry, &out_path)?;
        set_executable(&out_path);
        if let Some(flag) = need.get_mut(&lower) {
            *flag = true;
        }
    }
    for (name, ok) in need {
        if !ok {
            return Err(format!("归档内未找到 {name}"));
        }
    }
    Ok(())
}

fn extract_binaries_from_tar_bz2(
    archive_path: &Path,
    dst_dir: &Path,
    required_exes: &[&str],
) -> Result<(), String> {
    let f = File::open(archive_path).map_err(|e| e.to_string())?;
    let mut ar = tar::Archive::new(DecoderReader::new(f));
    let mut need: HashMap<String, bool> = required_exes
        .iter()
        .map(|s| (s.to_ascii_lowercase(), false))
        .collect();

    for entry in ar.entries().map_err(|e| e.to_string())? {
        let mut entry = entry.map_err(|e| e.to_string())?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path().map_err(|e| e.to_string())?;
        let base = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let lower = base.to_ascii_lowercase();
        let is_req = need.contains_key(&lower);
        if !is_req && !lower.ends_with(".dll") {
            continue;
        }
        let out_path = dst_dir.join(&base);
        copy_stream_atomic(&mut entry, &out_path)?;
        set_executable(&out_path);
        if let Some(flag) = need.get_mut(&lower) {
            *flag = true;
        }
    }
    for (name, ok) in need {
        if !ok {
            return Err(format!("归档内未找到 {name}"));
        }
    }
    Ok(())
}

const FFMPEG_WIN_URL: &str = "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip";
const FFMPEG_MAC_URL: &str = "https://evermeet.cx/ffmpeg/getrelease/ffmpeg/zip";

pub fn download_ffmpeg(
    ctx: &CmdCtx,
    on_progress: &mut dyn FnMut(i64, i64),
) -> Result<PathBuf, String> {
    let u = if cfg!(windows) {
        FFMPEG_WIN_URL
    } else if cfg!(target_os = "macos") {
        FFMPEG_MAC_URL
    } else {
        return Err(
            "Linux 上请用发行版包管理器安装 ffmpeg（如 apt install ffmpeg），放进 PATH".into(),
        );
    };
    let dir = bin_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("建 bin 目录失败: {e}"))?;
    let tmp = dir.join("ffmpeg_dl.zip");
    if let Err(e) = download_to(ctx, u, &tmp, on_progress) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    let out = dir.join(exe_name("ffmpeg"));
    let res = extract_ffmpeg_from_zip(&tmp, &out);
    let _ = fs::remove_file(&tmp);
    res?;
    set_executable(&out);
    Ok(out)
}

fn extract_ffmpeg_from_zip(zip_path: &Path, out: &Path) -> Result<(), String> {
    let f = File::open(zip_path).map_err(|e| format!("解包失败: {e}"))?;
    let mut zr = zip::ZipArchive::new(f).map_err(|e| format!("解包失败: {e}"))?;
    let want = exe_name("ffmpeg");
    for i in 0..zr.len() {
        let mut entry = zr.by_index(i).map_err(|e| format!("解包失败: {e}"))?;
        let name = entry.name().replace('\\', "/");
        let base = name.rsplit('/').next().unwrap_or(&name);
        if base != want {
            continue;
        }
        return copy_stream_atomic(&mut entry, out).map_err(|e| format!("写 ffmpeg 失败: {e}"));
    }
    Err(format!("包内未找到 {want}"))
}

fn set_executable(p: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(p, fs::Permissions::from_mode(0o755));
    }
    #[cfg(not(unix))]
    {
        let _ = p;
    }
}
