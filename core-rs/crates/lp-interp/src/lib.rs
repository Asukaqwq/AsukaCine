//! 补帧引擎后端（Windows VapourSynth/DirectML/TensorRT/Frayxel + Android OpenCL 光流 + 原生 GPU 平滑，对齐 core/interp）。

pub mod runtime;

#[cfg(windows)]
mod windows_impl;
#[cfg(target_os = "android")]
mod android_impl;

use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

pub const NATIVE_SMOOTH_ID: &str = "mpv_smooth";
pub const MIN_TARGET_FPS: i32 = 30;
pub const MAX_TARGET_FPS: i32 = 360;
pub const MAX_SOURCE_FPS: f64 = 32.0;

#[cfg(target_os = "android")]
pub const IS_ANDROID: bool = true;
#[cfg(not(target_os = "android"))]
pub const IS_ANDROID: bool = false;

#[cfg(any(windows, target_os = "android"))]
pub const SUPPORTED: bool = true;
#[cfg(not(any(windows, target_os = "android")))]
pub const SUPPORTED: bool = false;

#[cfg(windows)]
pub const NEEDS_RUNTIME: bool = true;
#[cfg(not(windows))]
pub const NEEDS_RUNTIME: bool = false;

#[cfg(windows)]
pub const SUPPORTS_TARGET_FPS: bool = true;
#[cfg(not(windows))]
pub const SUPPORTS_TARGET_FPS: bool = false;

#[derive(Debug, Clone, Serialize)]
pub struct Level {
    pub id: String,
    pub name: String,
    pub group: String,
    pub multi: i32,
}

#[derive(Debug, Clone, Default)]
pub struct Spec {
    pub algo: String,
    pub multi: i32,
    pub target_fps: i32,
    pub height: i32,
    pub backend: String,
}

impl Spec {
    pub fn label(&self) -> String {
        if self.target_fps > 0 {
            format!("目标 {} 帧", self.target_fps)
        } else {
            multi_name(self.multi)
        }
    }

    pub fn expected_fps(&self, src_fps: f64) -> f64 {
        if self.target_fps > 0 {
            self.target_fps as f64
        } else {
            src_fps * self.multi as f64
        }
    }

    pub fn user_data(&self, gpu: i32) -> String {
        let mut be = if self.backend.is_empty() {
            "dml"
        } else {
            self.backend.as_str()
        };
        let mut h = self.height;
        if matches!(self.algo.as_str(), "fxfg" | "fxfgb" | "fxfgp") {
            be = "d3d11";
        } else if be == "trt" {
            h = 1080;
        }
        if self.target_fps > 0 {
            format!("algo={};tfps={};gpu={gpu};h={h};be={be}", self.algo, self.target_fps)
        } else {
            format!("algo={};x={};gpu={gpu};h={h};be={be}", self.algo, self.multi)
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Nvidia {
    pub name: String,
    pub compute_cap: String,
    pub driver: f64,
}

pub fn normalize_eco_mode(s: &str) -> &'static str {
    match s.trim().to_ascii_lowercase().as_str() {
        "ultra" => "ultra",
        "quality" => "quality",
        _ => "balanced",
    }
}

pub fn eco_mode_level(s: &str) -> i32 {
    match normalize_eco_mode(s) {
        "quality" => 0,
        "ultra" => 2,
        _ => 1,
    }
}

pub fn multi_name(multi: i32) -> String {
    format!("补 {} 倍", multi - 1)
}

pub fn fps_note(multi: i32, src_fps: f64) -> String {
    if src_fps <= 0.0 || multi < 2 {
        return String::new();
    }
    format!("{:.0}→{:.0} 帧", src_fps, src_fps * multi as f64)
}

struct AlgoDef {
    id: &'static str,
    name: &'static str,
    h2: i32,
    h3: i32,
    h4: i32,
}

#[cfg(windows)]
const ALGOS: &[AlgoDef] = &[
    AlgoDef { id: "drba", name: "DRBA · 动画", h2: 1080, h3: 1080, h4: 900 },
    AlgoDef { id: "rife", name: "RIFE · 通用", h2: 1080, h3: 900, h4: 720 },
    AlgoDef { id: "fxfg", name: "Frayxel · 标准", h2: 1080, h3: 1080, h4: 1080 },
    AlgoDef { id: "fxfgb", name: "Frayxel · 平衡", h2: 1080, h3: 1080, h4: 1080 },
    AlgoDef { id: "fxfgp", name: "Frayxel · 性能", h2: 1080, h3: 1080, h4: 1080 },
];

#[cfg(target_os = "android")]
const ALGOS: &[AlgoDef] = &[AlgoDef { id: "ocl", name: "OpenCL 光流", h2: 0, h3: 0, h4: 0 }];

#[cfg(not(any(windows, target_os = "android")))]
const ALGOS: &[AlgoDef] = &[];

fn algo_available(id: &str) -> bool {
    #[cfg(windows)]
    {
        if matches!(id, "fxfg" | "fxfgb" | "fxfgp") {
            return windows_impl::frayxel_installed();
        }
        true
    }
    #[cfg(not(windows))]
    {
        let _ = id;
        true
    }
}

pub fn levels() -> Vec<Level> {
    let mut out = vec![
        Level {
            id: "off".into(),
            name: "关闭".into(),
            group: String::new(),
            multi: 0,
        },
        Level {
            id: NATIVE_SMOOTH_ID.into(),
            name: "原生平滑补帧".into(),
            group: "GPU 时域插帧（免下载）".into(),
            multi: 1,
        },
    ];
    for a in ALGOS {
        if !algo_available(a.id) {
            continue;
        }
        for m in [2, 3, 4] {
            out.push(Level {
                id: format!("{}_{m}", a.id),
                name: multi_name(m),
                group: a.name.into(),
                multi: m,
            });
        }
    }
    out
}

pub fn spec_of(id: &str) -> Result<Spec, String> {
    if id == NATIVE_SMOOTH_ID {
        return Ok(Spec {
            algo: "mpv".into(),
            multi: 1,
            ..Default::default()
        });
    }
    let Some((name, rest)) = id.split_once('_') else {
        return Err(format!("未知的补帧档位:{id}"));
    };
    if SUPPORTS_TARGET_FPS && rest.starts_with("fps") {
        if matches!(name, "fxfg" | "fxfgb" | "fxfgp") {
            return Err("Frayxel 仅支持 2/3/4 倍整数补帧，请选择上方固定倍率档".into());
        }
        let fps: i32 = rest
            .trim_start_matches("fps")
            .parse()
            .map_err(|_| format!("目标帧率需在 {MIN_TARGET_FPS}-{MAX_TARGET_FPS} 之间:{id}"))?;
        if !(MIN_TARGET_FPS..=MAX_TARGET_FPS).contains(&fps) {
            return Err(format!(
                "目标帧率需在 {MIN_TARGET_FPS}-{MAX_TARGET_FPS} 之间:{id}"
            ));
        }
        for a in ALGOS {
            if a.id == name {
                let h = if fps <= 55 {
                    a.h2
                } else if fps <= 80 {
                    a.h3
                } else {
                    a.h4
                };
                return Ok(Spec {
                    algo: name.into(),
                    target_fps: fps,
                    height: h,
                    ..Default::default()
                });
            }
        }
        return Err(format!("未知的补帧算法:{id}"));
    }
    if let Ok(m) = rest.parse::<i32>() {
        for a in ALGOS {
            if a.id == name {
                let h = match m {
                    2 => a.h2,
                    3 => a.h3,
                    4 => a.h4,
                    _ => continue,
                };
                return Ok(Spec {
                    algo: name.into(),
                    multi: m,
                    height: h,
                    ..Default::default()
                });
            }
        }
    }
    Err(format!("未知的补帧档位:{id}"))
}

pub fn why_not(spec: &Spec, src_fps: f64, display_hz: f64) -> String {
    if spec.algo == "mpv" {
        return String::new();
    }
    if src_fps > MAX_SOURCE_FPS {
        return format!("片源已经是 {src_fps:.0} 帧,不需要补帧");
    }
    if spec.target_fps > 0 {
        if src_fps > 0.0 && (spec.target_fps as f64) <= src_fps + 0.5 {
            return format!(
                "目标帧率 {} 帧不高于片源帧率 {src_fps:.0} 帧",
                spec.target_fps
            );
        }
        if display_hz > 0.0 && (spec.target_fps as f64) > display_hz + 1.0 {
            return format!(
                "目标帧率 {} 帧超过了屏幕刷新率 {display_hz:.0}Hz,多出来的帧显示不出来",
                spec.target_fps
            );
        }
        return String::new();
    }
    if src_fps > 0.0 && display_hz > 0.0 && src_fps * (spec.multi as f64) > display_hz + 1.0 {
        return format!(
            "补到 {:.0} 帧超过了屏幕刷新率 {display_hz:.0}Hz,多出来的帧显示不出来",
            src_fps * (spec.multi as f64)
        );
    }
    String::new()
}

pub fn quote_mpv(v: &str) -> String {
    format!("%{}%{v}", v.len())
}

static REPORTED_HZ: AtomicU64 = AtomicU64::new(0);

pub fn set_display_hz(hz: f64) {
    if hz > 0.0 {
        REPORTED_HZ.store(hz.to_bits(), Ordering::Relaxed);
    }
}

pub(crate) fn reported_hz() -> f64 {
    f64::from_bits(REPORTED_HZ.load(Ordering::Relaxed))
}

pub fn set_eco_mode(mode: &str) {
    #[cfg(target_os = "android")]
    android_impl::set_eco_mode(mode);
    #[cfg(not(target_os = "android"))]
    {
        let _ = mode;
    }
}

pub fn device() -> Result<(String, i32), String> {
    #[cfg(windows)]
    {
        windows_impl::device()
    }
    #[cfg(target_os = "android")]
    {
        android_impl::device()
    }
    #[cfg(not(any(windows, target_os = "android")))]
    {
        Err("这个平台还没有补帧".into())
    }
}

pub fn preload() -> Result<(), String> {
    #[cfg(windows)]
    {
        windows_impl::preload()
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

pub fn display_hz() -> f64 {
    #[cfg(windows)]
    {
        windows_impl::display_hz()
    }
    #[cfg(not(windows))]
    {
        reported_hz()
    }
}

pub fn filter_string(script_path: &str, spec: &Spec, gpu: i32) -> String {
    #[cfg(windows)]
    {
        format!(
            "@lpinterp:vapoursynth=file={}:user-data={}",
            quote_mpv(script_path),
            quote_mpv(&spec.user_data(gpu))
        )
    }
    #[cfg(target_os = "android")]
    {
        let _ = (script_path, gpu);
        format!("@lpinterp:lpinterp=multi={}", spec.multi)
    }
    #[cfg(not(any(windows, target_os = "android")))]
    {
        let _ = (script_path, spec, gpu);
        String::new()
    }
}

pub fn script_path() -> Result<String, String> {
    #[cfg(windows)]
    {
        windows_impl::script_path()
    }
    #[cfg(not(windows))]
    {
        Ok(String::new())
    }
}

pub const TRT_HEIGHTS: &[i32] = &[1080, 720];

pub fn nvidia_gpu() -> Nvidia {
    #[cfg(windows)]
    {
        windows_impl::nvidia_gpu()
    }
    #[cfg(not(windows))]
    {
        Nvidia::default()
    }
}

pub fn trt_offer(nv: &Nvidia) -> (String, i64, String) {
    #[cfg(windows)]
    {
        windows_impl::trt_offer(nv)
    }
    #[cfg(not(windows))]
    {
        let _ = nv;
        (String::new(), 0, String::new())
    }
}

pub fn trt_installed() -> bool {
    #[cfg(windows)]
    {
        windows_impl::trt_installed()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

pub fn trt_ready() -> bool {
    #[cfg(windows)]
    {
        windows_impl::trt_ready()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

pub fn engine_count(algo: &str) -> usize {
    #[cfg(windows)]
    {
        windows_impl::engine_count(algo)
    }
    #[cfg(not(windows))]
    {
        let _ = algo;
        0
    }
}

pub fn engines_built() -> bool {
    #[cfg(windows)]
    {
        windows_impl::engines_built()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

pub fn mark_engines_ready() -> Result<(), String> {
    #[cfg(windows)]
    {
        windows_impl::mark_engines_ready()
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

pub fn install_trt<P, S>(on_progress: P, on_stage: S) -> Result<(), String>
where
    P: Fn(i64, i64) + Send + Sync + 'static,
    S: Fn(&str),
{
    #[cfg(windows)]
    {
        windows_impl::install_trt(on_progress, on_stage)
    }
    #[cfg(not(windows))]
    {
        let _ = (on_progress, on_stage);
        Err("此平台不支持 TensorRT 补帧加速".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_and_why_not_follow_platform_rules() {
        let smooth = spec_of(NATIVE_SMOOTH_ID).unwrap();
        assert_eq!(smooth.algo, "mpv");
        assert!(why_not(&smooth, 60.0, 60.0).is_empty());
        assert_eq!(normalize_eco_mode("ULTRA"), "ultra");
        assert_eq!(eco_mode_level("quality"), 0);
        assert_eq!(eco_mode_level("balanced"), 1);
        assert_eq!(eco_mode_level("ultra"), 2);
        #[cfg(windows)]
        {
            let drba = spec_of("drba_2").unwrap();
            assert_eq!(drba.multi, 2);
            assert!(why_not(&drba, 24.0, 60.0).is_empty());
            assert!(!why_not(&drba, 60.0, 60.0).is_empty());
            let custom = spec_of("rife_fps120").unwrap();
            assert_eq!(custom.target_fps, 120);
            assert!(spec_of("fxfg_fps120").is_err());
        }
    }
}
