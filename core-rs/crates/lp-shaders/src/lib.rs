//! 画面增强 Anime4K 着色器链与显存安全门控（对齐 core/shaders）。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

pub const WHEN_RATIO: f64 = 1.2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Medium,
    High,
}

impl Tier {
    pub fn as_str(self) -> &'static str {
        match self {
            Tier::High => "high",
            Tier::Medium => "medium",
        }
    }
}

#[cfg(target_os = "android")]
pub const PLATFORM_TIER: Tier = Tier::Medium;

#[cfg(not(target_os = "android"))]
pub const PLATFORM_TIER: Tier = Tier::High;

pub fn current_tier() -> Tier {
    PLATFORM_TIER
}

pub fn parse_tier(raw: &str) -> Tier {
    if PLATFORM_TIER == Tier::Medium {
        return Tier::Medium;
    }
    match raw.trim().to_ascii_lowercase().as_str() {
        "medium" | "low" | "light" => Tier::Medium,
        _ => Tier::High,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Level {
    pub id: &'static str,
    pub name: &'static str,
    pub group: &'static str,
}

pub fn levels() -> Vec<Level> {
    vec![
        Level { id: "off", name: "关闭", group: "" },
        Level { id: "ak_a", name: "Mode A · 清晰还原", group: "Anime4K" },
        Level { id: "ak_b", name: "Mode B · 柔化去噪", group: "Anime4K" },
        Level { id: "ak_c", name: "Mode C · 强力降噪", group: "Anime4K" },
        Level { id: "ak_aa", name: "Mode A+A · 深度还原", group: "Anime4K" },
        Level { id: "ak_bb", name: "Mode B+B · 深度柔化", group: "Anime4K" },
        Level { id: "ak_ca", name: "Mode C+A · 极致修复", group: "Anime4K" },
    ]
}

const EMBEDDED: &[(&str, &[u8])] = &[
    ("Anime4K_AutoDownscalePre_x2.glsl", include_bytes!("../shaders/Anime4K_AutoDownscalePre_x2.glsl")),
    ("Anime4K_AutoDownscalePre_x4.glsl", include_bytes!("../shaders/Anime4K_AutoDownscalePre_x4.glsl")),
    ("Anime4K_Clamp_Highlights.glsl", include_bytes!("../shaders/Anime4K_Clamp_Highlights.glsl")),
    ("Anime4K_Restore_CNN_M.glsl", include_bytes!("../shaders/Anime4K_Restore_CNN_M.glsl")),
    ("Anime4K_Restore_CNN_S.glsl", include_bytes!("../shaders/Anime4K_Restore_CNN_S.glsl")),
    ("Anime4K_Restore_CNN_Soft_M.glsl", include_bytes!("../shaders/Anime4K_Restore_CNN_Soft_M.glsl")),
    ("Anime4K_Restore_CNN_Soft_S.glsl", include_bytes!("../shaders/Anime4K_Restore_CNN_Soft_S.glsl")),
    ("Anime4K_Restore_CNN_Soft_VL.glsl", include_bytes!("../shaders/Anime4K_Restore_CNN_Soft_VL.glsl")),
    ("Anime4K_Restore_CNN_VL.glsl", include_bytes!("../shaders/Anime4K_Restore_CNN_VL.glsl")),
    ("Anime4K_Upscale_CNN_x2_M.glsl", include_bytes!("../shaders/Anime4K_Upscale_CNN_x2_M.glsl")),
    ("Anime4K_Upscale_CNN_x2_S.glsl", include_bytes!("../shaders/Anime4K_Upscale_CNN_x2_S.glsl")),
    ("Anime4K_Upscale_CNN_x2_VL.glsl", include_bytes!("../shaders/Anime4K_Upscale_CNN_x2_VL.glsl")),
    ("Anime4K_Upscale_Denoise_CNN_x2_M.glsl", include_bytes!("../shaders/Anime4K_Upscale_Denoise_CNN_x2_M.glsl")),
    ("Anime4K_Upscale_Denoise_CNN_x2_VL.glsl", include_bytes!("../shaders/Anime4K_Upscale_Denoise_CNN_x2_VL.glsl")),
];

fn is_helper(name: &str) -> bool {
    matches!(
        name,
        "Anime4K_Clamp_Highlights.glsl"
            | "Anime4K_AutoDownscalePre_x2.glsl"
            | "Anime4K_AutoDownscalePre_x4.glsl"
    )
}

fn body_of(name: &str) -> &'static str {
    EMBEDDED
        .iter()
        .find(|(n, _)| *n == name)
        .and_then(|(_, b)| std::str::from_utf8(b).ok())
        .unwrap_or("")
}

pub fn preset_of_tier(level: &str, tier: Tier) -> Option<Vec<String>> {
    let (big, small) = match tier {
        Tier::High => ("VL", "M"),
        Tier::Medium => ("M", "S"),
    };
    let clamp = "Anime4K_Clamp_Highlights.glsl".to_string();
    let down2 = "Anime4K_AutoDownscalePre_x2.glsl".to_string();
    let down4 = "Anime4K_AutoDownscalePre_x4.glsl".to_string();
    let restore = |sz: &str| format!("Anime4K_Restore_CNN_{sz}.glsl");
    let restore_soft = |sz: &str| format!("Anime4K_Restore_CNN_Soft_{sz}.glsl");
    let upscale = |sz: &str| format!("Anime4K_Upscale_CNN_x2_{sz}.glsl");
    let up_denoise = |sz: &str| format!("Anime4K_Upscale_Denoise_CNN_x2_{sz}.glsl");

    let files = match level {
        "ak_a" => vec![clamp, restore(big), upscale(big), down2, down4, upscale(small)],
        "ak_b" => vec![clamp, restore_soft(big), upscale(big), down2, down4, upscale(small)],
        "ak_c" => vec![clamp, up_denoise(big), down2, down4, upscale(small)],
        "ak_aa" => vec![clamp, restore(big), upscale(big), restore(small), down2, down4, upscale(small)],
        "ak_bb" => vec![clamp, restore_soft(big), upscale(big), down2, restore_soft(small), down4, upscale(small)],
        "ak_ca" => vec![clamp, up_denoise(big), down2, down4, restore(small), upscale(small)],
        _ => return None,
    };
    Some(files)
}

pub fn preset_of(level: &str) -> Option<Vec<String>> {
    preset_of_tier(level, PLATFORM_TIER)
}

pub fn opts(_level: &str) -> &'static str {
    ""
}

fn is_upscale_gated(name: &str) -> bool {
    body_of(name)
        .lines()
        .any(|l| l.starts_with("//!WHEN") && l.contains("OUTPUT."))
}

pub fn works_at_any_size(level: &str) -> bool {
    let Some(files) = preset_of(level) else {
        return false;
    };
    files.iter().any(|f| !is_helper(f) && !is_upscale_gated(f))
}

pub fn will_run(level: &str, vw: f64, vh: f64, ow: f64, oh: f64) -> Option<bool> {
    preset_of(level)?;
    if works_at_any_size(level) {
        return Some(true);
    }
    if vw <= 0.0 || vh <= 0.0 || ow <= 0.0 || oh <= 0.0 {
        return None;
    }
    Some(ow / vw > WHEN_RATIO && oh / vh > WHEN_RATIO)
}

pub fn uses_compute(file: &str) -> bool {
    body_of(file)
        .lines()
        .any(|l| l.trim_start().starts_with("//!COMPUTE"))
}

/// 改写放大 pass 的 //!WHEN 门槛，兼顾「任意窗口大小可用」与「数学上封死 8K/16K 叠乘爆显存」。
fn safe_unrestricted_gate(name: &str, body: &[u8]) -> Vec<u8> {
    if is_helper(name) || !name.starts_with("Anime4K_Upscale_") {
        return body.to_vec();
    }
    let is_mode_c_denoise = name.starts_with("Anime4K_Upscale_Denoise_CNN_x2_");
    let text = String::from_utf8_lossy(body);
    let mut changed = false;
    let mut lines: Vec<String> = text.split('\n').map(ToString::to_string).collect();
    for line in &mut lines {
        let trimmed = line.trim();
        if !trimmed.starts_with("//!WHEN")
            || !trimmed.contains("OUTPUT.")
            || !trimmed.contains('>')
        {
            continue;
        }
        if is_mode_c_denoise {
            *line = "//!WHEN MAIN.w 2048 < MAIN.h 1200 < *".to_string();
        } else {
            *line = format!("{trimmed} MAIN.w 2048 < MAIN.h 1200 < * *");
        }
        changed = true;
    }
    if !changed {
        body.to_vec()
    } else {
        lines.join("\n").into_bytes()
    }
}

pub fn ensure_files_unrestricted(dir: &Path) -> Result<HashMap<String, PathBuf>, String> {
    let udir = dir.join("safe-v2");
    fs::create_dir_all(&udir).map_err(|e| format!("建 shader 目录失败: {e}"))?;
    let _ = fs::remove_dir_all(dir.join("unrestricted"));

    let mut out = HashMap::with_capacity(EMBEDDED.len());
    for &(name, raw) in EMBEDDED {
        let body = safe_unrestricted_gate(name, raw);
        let p = udir.join(name);
        let need_write = match fs::metadata(&p) {
            Ok(st) => st.len() != body.len() as u64,
            Err(_) => true,
        };
        if need_write {
            fs::write(&p, &body).map_err(|e| format!("写 {name} 失败: {e}"))?;
        }
        out.insert(name.to_string(), p);
    }
    Ok(out)
}

pub fn paths_unrestricted_tier(
    dir: &Path,
    level: &str,
    tier: Tier,
) -> Result<Vec<String>, String> {
    let Some(files) = preset_of_tier(level, tier) else {
        return Ok(Vec::new());
    };
    let map = ensure_files_unrestricted(dir)?;
    let mut out = Vec::with_capacity(files.len());
    for n in files {
        let Some(p) = map.get(&n) else {
            return Err(format!("缺少 shader: {n}"));
        };
        out.push(p.to_string_lossy().to_string());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_presets_resolve_and_never_use_compute_and_safe_gate_blocks_4k() {
        for tier in [Tier::Medium, Tier::High] {
            for lv in ["ak_a", "ak_b", "ak_c", "ak_aa", "ak_bb", "ak_ca"] {
                let files = preset_of_tier(lv, tier).unwrap();
                assert!(!files.is_empty());
                for f in &files {
                    assert!(!body_of(f).is_empty(), "missing embedded shader {f}");
                    assert!(!uses_compute(f), "shader {f} must not use //!COMPUTE");
                }
            }
        }
        let raw_c = EMBEDDED
            .iter()
            .find(|(n, _)| *n == "Anime4K_Upscale_Denoise_CNN_x2_VL.glsl")
            .unwrap()
            .1;
        let gated = String::from_utf8(safe_unrestricted_gate(
            "Anime4K_Upscale_Denoise_CNN_x2_VL.glsl",
            raw_c,
        ))
        .unwrap();
        assert!(gated.contains("MAIN.w 2048 < MAIN.h 1200 < *"));
    }
}
