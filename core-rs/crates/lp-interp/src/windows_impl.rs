//! Windows 补帧后端（DXGI 独显枚举 + VapourSynth 预加载 + Frayxel + TensorRT 加速包，对齐 core/interp/vs_windows.go & trt_windows.go）。

use std::ffi::{OsStr, c_void};
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

use crate::{Nvidia, reported_hz, runtime};

const SCRIPT_VPY: &[u8] = include_bytes!("../files/interp.vpy");
const MIN_DEDICATED_MB: i32 = 2048;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn frayxel_installed() -> bool {
    let p = runtime::dir().join("vs-plugins");
    p.join("vsfrayxel.dll").is_file() && p.join("frayxel_gpu.dll").is_file()
}

pub fn script_path() -> Result<String, String> {
    let p = runtime::dir().join("linplayer-interp.vpy");
    fs::write(&p, SCRIPT_VPY).map_err(|e| format!("写补帧脚本失败: {e}"))?;
    Ok(p.to_string_lossy().to_string())
}

#[derive(Debug, Clone)]
struct Adapter {
    index: i32,
    name: String,
    mb: i32,
}

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[repr(C)]
struct DxgiAdapterDesc1 {
    description: [u16; 128],
    vendor_id: u32,
    device_id: u32,
    sub_sys_id: u32,
    revision: u32,
    dedicated_video_memory: usize,
    dedicated_system_memory: usize,
    shared_system_memory: usize,
    luid_low: u32,
    luid_high: i32,
    flags: u32,
}

#[repr(C)]
struct ComObj {
    vtbl: *const *const c_void,
}

unsafe extern "system" {
    fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
    fn LoadLibraryExW(lp_lib_file_name: *const u16, h_file: *mut c_void, dw_flags: u32) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *const c_void;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn EnumDisplaySettingsW(lpsz_device_name: *const u16, i_mode_num: u32, lp_dev_mode: *mut u8) -> i32;
}

fn wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn enum_adapters() -> Result<Vec<Adapter>, String> {
    unsafe {
        let dll = wide_null(OsStr::new("dxgi.dll"));
        let h = LoadLibraryW(dll.as_ptr());
        if h.is_null() {
            return Err("没有 DXGI".into());
        }
        let proc = GetProcAddress(h, b"CreateDXGIFactory1\0".as_ptr());
        if proc.is_null() {
            return Err("找不到 CreateDXGIFactory1".into());
        }
        type CreateFactory1Fn = unsafe extern "system" fn(*const Guid, *mut *mut ComObj) -> i32;
        let create_factory: CreateFactory1Fn = std::mem::transmute(proc);
        let iid = Guid {
            data1: 0x770a_ae78,
            data2: 0xf26f,
            data3: 0x4dba,
            data4: [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
        };
        let mut factory: *mut ComObj = std::ptr::null_mut();
        let hr = create_factory(&iid, &mut factory);
        if hr < 0 || factory.is_null() {
            return Err(format!("CreateDXGIFactory1 失败: 0x{:x}", hr as u32));
        }

        type ReleaseFn = unsafe extern "system" fn(*mut ComObj) -> u32;
        type EnumAdapters1Fn = unsafe extern "system" fn(*mut ComObj, u32, *mut *mut ComObj) -> i32;
        type GetDesc1Fn = unsafe extern "system" fn(*mut ComObj, *mut DxgiAdapterDesc1) -> i32;

        let f_vtbl = (*factory).vtbl;
        let f_release: ReleaseFn = std::mem::transmute(*f_vtbl.add(2));
        let f_enum: EnumAdapters1Fn = std::mem::transmute(*f_vtbl.add(12));

        let mut out = Vec::new();
        let mut i: u32 = 0;
        loop {
            let mut ad: *mut ComObj = std::ptr::null_mut();
            let hr = f_enum(factory, i, &mut ad);
            if hr as u32 == 0x887A_0002 {
                break;
            }
            if hr < 0 {
                f_release(factory);
                return Err(format!("EnumAdapters1 失败: 0x{:x}", hr as u32));
            }
            let a_vtbl = (*ad).vtbl;
            let a_release: ReleaseFn = std::mem::transmute(*a_vtbl.add(2));
            let a_desc: GetDesc1Fn = std::mem::transmute(*a_vtbl.add(10));
            let mut desc: DxgiAdapterDesc1 = std::mem::zeroed();
            let hr2 = a_desc(ad, &mut desc);
            a_release(ad);
            if hr2 >= 0 && (desc.flags & 2) == 0 {
                let end = desc
                    .description
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(desc.description.len());
                let name = String::from_utf16_lossy(&desc.description[..end]);
                out.push(Adapter {
                    index: i as i32,
                    name,
                    mb: (desc.dedicated_video_memory >> 20) as i32,
                });
            }
            i += 1;
        }
        f_release(factory);
        Ok(out)
    }
}

pub fn device() -> Result<(String, i32), String> {
    let all = enum_adapters()?;
    let best = all.into_iter().max_by_key(|a| a.mb);
    match best {
        Some(a) if a.mb >= MIN_DEDICATED_MB => Ok((a.name, a.index)),
        _ => Err(format!(
            "没有找到独立显卡(补帧需要至少 {MIN_DEDICATED_MB}MB 专用显存的 DX12 显卡)"
        )),
    }
}

fn set_env_all_crts(key: &str, val: &str) {
    unsafe {
        if val.is_empty() {
            std::env::remove_var(key);
        } else {
            std::env::set_var(key, val);
        }
        let kp = wide_null(OsStr::new(key));
        let vp = wide_null(OsStr::new(val));
        for crt in ["ucrtbase.dll", "msvcrt.dll"] {
            let dll = wide_null(OsStr::new(crt));
            let h = LoadLibraryW(dll.as_ptr());
            if h.is_null() {
                continue;
            }
            let p = GetProcAddress(h, b"_wputenv_s\0".as_ptr());
            if !p.is_null() {
                type WputenvFn = unsafe extern "C" fn(*const u16, *const u16) -> i32;
                let f: WputenvFn = std::mem::transmute(p);
                let _ = f(kp.as_ptr(), vp.as_ptr());
            }
        }
    }
}

static PRELOAD: OnceLock<Result<(), String>> = OnceLock::new();

pub fn preload() -> Result<(), String> {
    PRELOAD
        .get_or_init(|| {
            let d = runtime::dir();
            let vsscript = d.join("VSScript.dll");
            set_env_all_crts("VSSCRIPT_PATH", &vsscript.to_string_lossy());
            set_env_all_crts("PYTHONHOME", &d.to_string_lossy());
            set_env_all_crts("PYTHONPATH", "");

            const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x8;
            unsafe {
                for rel in [
                    PathBuf::from("python314.dll"),
                    PathBuf::from("Lib").join("site-packages").join("vapoursynth.dll"),
                ] {
                    let wp = wide_null(d.join(rel).as_os_str());
                    let _ = LoadLibraryExW(wp.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH);
                }
                let wp = wide_null(vsscript.as_os_str());
                let h = LoadLibraryExW(wp.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH);
                if h.is_null() {
                    return Err("加载补帧组件失败: 无法加载 VSScript.dll".into());
                }
            }
            Ok(())
        })
        .clone()
}

pub fn display_hz() -> f64 {
    let r = reported_hz();
    if r > 0.0 {
        return r;
    }
    let mut dm = [0u8; 220];
    let dm_len = dm.len() as u16;
    dm[68..70].copy_from_slice(&dm_len.to_ne_bytes());
    const ENUM_CURRENT_SETTINGS: u32 = 0xFFFF_FFFF;
    let ok = unsafe { EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, dm.as_mut_ptr()) };
    if ok == 0 {
        return 0.0;
    }
    let hz = u32::from_ne_bytes([dm[184], dm[185], dm[186], dm[187]]);
    if hz <= 1 { 0.0 } else { hz as f64 }
}

// ---------------------------------------------------------------- TensorRT

const VSNV_TAG: &str = "20260510";
const TRT_PACK: &str = "2";
const MIN_TRT_DRIVER: f64 = 580.0;
const MIN_ENGINE_BYTES: u64 = 1 << 20;

const VSNV_VOLUMES: &[(&str, &str, i64)] = &[
    (
        "mpv-lazy-20260510-vsNV.7z.001",
        "f877973fae54d7cc05451d0369340f5a4ef6c82a2f633c66b786a337d3e6ddda",
        1_610_612_736,
    ),
    (
        "mpv-lazy-20260510-vsNV.7z.002",
        "1c7303d76f3767f16122c5ea16894add08b6c044ab15d2ccefba6155b8782007",
        1_295_256_359,
    ),
];

const TRT_MEMBERS: &[&str] = &[
    "vs-plugins/vstrt.dll",
    "vs-plugins/vsmlrt-cuda",
    "vs-plugins/models/rife_v2",
    "vs-plugins/models/drba",
];

const TRT_ARCHS: &[(&str, &str)] = &[
    ("7.5", "sm75"),
    ("8.0", "sm80"),
    ("8.6", "sm86"),
    ("8.7", "sm86"),
    ("8.9", "sm89"),
    ("9.0", "sm90"),
    ("10.0", "sm100"),
    ("12.0", "sm120"),
];

static NV_INFO: OnceLock<Nvidia> = OnceLock::new();

pub fn nvidia_gpu() -> Nvidia {
    NV_INFO
        .get_or_init(|| {
            let Ok(out) = Command::new("nvidia-smi")
                .args([
                    "--query-gpu=name,compute_cap,driver_version",
                    "--format=csv,noheader",
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
            else {
                return Nvidia::default();
            };
            if !out.status.success() {
                return Nvidia::default();
            }
            let txt = String::from_utf8_lossy(&out.stdout);
            let line = txt.trim().lines().next().unwrap_or("").trim();
            let parts: Vec<&str> = line.split(',').collect();
            if parts.len() < 3 {
                return Nvidia::default();
            }
            Nvidia {
                name: parts[0].trim().to_string(),
                compute_cap: parts[1].trim().to_string(),
                driver: parts[2].trim().parse().unwrap_or(0.0),
            }
        })
        .clone()
}

pub fn trt_offer(nv: &Nvidia) -> (String, i64, String) {
    if nv.name.is_empty() {
        return (String::new(), 0, String::new());
    }
    let Some((_, arch)) = TRT_ARCHS.iter().find(|(cc, _)| *cc == nv.compute_cap) else {
        return (
            String::new(),
            0,
            format!("{}(架构 {})不支持 N 卡加速,继续用通用版", nv.name, nv.compute_cap),
        );
    };
    if nv.driver > 0.0 && nv.driver < MIN_TRT_DRIVER {
        return (
            String::new(),
            0,
            format!(
                "显卡驱动 {:.2} 太旧,N 卡加速要 {:.0} 以上",
                nv.driver, MIN_TRT_DRIVER
            ),
        );
    }
    let total: i64 = VSNV_VOLUMES.iter().map(|v| v.2).sum();
    (arch.to_string(), total, String::new())
}

fn trt_mark() -> PathBuf {
    runtime::dir().join(format!(".trt-ready-{TRT_PACK}"))
}

fn engines_mark() -> PathBuf {
    runtime::dir().join(format!(".trt-engines-{TRT_PACK}"))
}

pub fn trt_installed() -> bool {
    trt_mark().is_file()
}

pub fn engine_count(algo: &str) -> usize {
    let sub = match algo {
        "drba" => "drba",
        "rife" => "rife_v2",
        _ => return 0,
    };
    let dir = runtime::dir().join("vs-plugins").join("models").join(sub);
    let Ok(rd) = fs::read_dir(dir) else { return 0 };
    rd.flatten()
        .filter(|e| {
            let p = e.path();
            p.extension().and_then(|s| s.to_str()) == Some("engine")
                && e.metadata().map(|m| m.len() >= MIN_ENGINE_BYTES).unwrap_or(false)
        })
        .count()
}

pub fn engines_built() -> bool {
    engine_count("drba") >= crate::TRT_HEIGHTS.len()
        && engine_count("rife") >= crate::TRT_HEIGHTS.len()
}

pub fn mark_engines_ready() -> Result<(), String> {
    fs::write(engines_mark(), b"1").map_err(|e| e.to_string())
}

pub fn trt_ready() -> bool {
    if !trt_mark().is_file() || !engines_built() {
        return false;
    }
    if !engines_mark().is_file() {
        let _ = mark_engines_ready();
    }
    true
}

pub fn install_trt<P, S>(on_progress: P, on_stage: S) -> Result<(), String>
where
    P: Fn(i64, i64) + Send + Sync + 'static,
    S: Fn(&str),
{
    let nv = nvidia_gpu();
    let (arch, size, why) = trt_offer(&nv);
    if arch.is_empty() {
        return Err(if why.is_empty() {
            "没有检测到 N 卡".into()
        } else {
            why
        });
    }
    let progress = Arc::new(on_progress);
    let mut base: i64 = 0;
    if !runtime::installed() {
        base = runtime::RUNTIME_SIZE;
        let p_cb = Arc::clone(&progress);
        let total_all = base + size;
        runtime::install(move |d, _| p_cb(d, total_all))?;
    }
    let pkg = lp_paths::interp_dir().join("vsNV.7z");
    fs::create_dir_all(lp_paths::interp_dir()).map_err(|e| e.to_string())?;
    let mut off: i64 = 0;
    for &(name, sha, vol_size) in VSNV_VOLUMES {
        let u = format!("https://github.com/hooke007/mpv_PlayKit/releases/download/{VSNV_TAG}/{name}");
        let start = base + off;
        let already = fs::metadata(&pkg)
            .map(|m| m.len() as i64 >= off + vol_size)
            .unwrap_or(false)
            && runtime::sha256_range(&pkg, off, vol_size)
                .map(|s| s.eq_ignore_ascii_case(sha))
                .unwrap_or(false);
        if !already {
            let p_cb = Arc::clone(&progress);
            let total_all = base + size;
            runtime::download_ranged(
                &u,
                &pkg,
                off,
                vol_size,
                Arc::new(move |d| p_cb(start + d, total_all)),
            )?;
            let sum = runtime::sha256_range(&pkg, off, vol_size)?;
            if !sum.eq_ignore_ascii_case(sha) {
                return Err(format!(
                    "N 卡加速包校验失败({name} sha256 {sum}),可能下载被篡改或中断,请重试"
                ));
            }
        }
        off += vol_size;
    }
    on_stage("extract");
    extract_7z(&pkg, &arch, &runtime::dir())?;
    let _ = fs::remove_file(&pkg);
    for sub in ["rife_v2", "drba"] {
        let d = runtime::dir().join("vs-plugins").join("models").join(sub);
        if let Ok(rd) = fs::read_dir(d) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().contains(".engine") {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
    }
    let _ = fs::remove_file(runtime::dir().join(".trt-ready"));
    let _ = fs::remove_file(runtime::dir().join(".trt-engines"));
    let _ = fs::remove_file(engines_mark());
    fs::write(trt_mark(), nv.compute_cap).map_err(|e| e.to_string())
}

fn extract_7z(pkg: &Path, arch: &str, dst: &Path) -> Result<(), String> {
    let tmp = lp_paths::interp_dir().join("vsNV-extract");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(|e| format!("建解压目录失败: {e}"))?;

    let mut args = vec![
        "-xf".to_string(),
        pkg.to_string_lossy().to_string(),
        "-C".to_string(),
        tmp.to_string_lossy().to_string(),
    ];
    let mut seen = vec![arch.to_string()];
    args.push("--exclude".into());
    args.push("mpv-lazy/vs-plugins/vsmlrt-cuda/nvinfer_builder_resource_ptx_10.dll".into());
    for &(_, a) in TRT_ARCHS {
        if !seen.iter().any(|x| x == a) {
            seen.push(a.to_string());
            args.push("--exclude".into());
            args.push(format!(
                "mpv-lazy/vs-plugins/vsmlrt-cuda/nvinfer_builder_resource_{a}_10.dll"
            ));
        }
    }
    for &m in TRT_MEMBERS {
        args.push(format!("mpv-lazy/{m}"));
    }

    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let tar = PathBuf::from(sys_root).join("System32").join("tar.exe");
    let out = Command::new(&tar)
        .args(&args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("解压 N 卡加速包失败(系统 tar): {e}"))?;
    if !out.status.success() {
        let _ = fs::remove_dir_all(&tmp);
        let msg = String::from_utf8_lossy(&out.stderr);
        return Err(format!("解压 N 卡加速包失败(系统 tar): {}", msg.trim()));
    }

    let root = tmp.join("mpv-lazy");
    for &m in TRT_MEMBERS {
        if !root.join(m).exists() {
            let _ = fs::remove_dir_all(&tmp);
            return Err(format!("包里缺 {m}(上游换了布局?)"));
        }
    }
    let res = move_tree(&root, dst);
    let _ = fs::remove_dir_all(&tmp);
    res
}

fn move_tree(src: &Path, dst: &Path) -> Result<(), String> {
    let rd = fs::read_dir(src).map_err(|e| e.to_string())?;
    for ent in rd.flatten() {
        let sp = ent.path();
        let dp = dst.join(ent.file_name());
        if sp.is_dir() {
            fs::create_dir_all(&dp).map_err(|e| e.to_string())?;
            move_tree(&sp, &dp)?;
        } else {
            if let Some(p) = dp.parent() {
                fs::create_dir_all(p).map_err(|e| e.to_string())?;
            }
            let _ = fs::remove_file(&dp);
            if fs::rename(&sp, &dp).is_err() {
                fs::copy(&sp, &dp).map_err(|e| e.to_string())?;
                let _ = fs::remove_file(&sp);
            }
        }
    }
    Ok(())
}
