//! 落盘前超大图预缩放（对齐 core/net/localserve/resize.go）。

use std::io::Cursor;
use std::sync::OnceLock;

use image::imageops::FilterType;
use image::{ImageFormat, ImageReader};
use tokio::sync::Semaphore;

pub const HEAL_SIZE_THRESHOLD: usize = 512 * 1024;
const DEFAULT_MAX_WIDTH: u32 = 2560;
const DEFAULT_RAW_MAX_H: u32 = 1920;

fn resize_sem() -> &'static Semaphore {
    static SEM: OnceLock<Semaphore> = OnceLock::new();
    SEM.get_or_init(|| Semaphore::new(2))
}

/// 限并发（最多 2 路）缩放超大 JPEG/PNG，防止瞬时 4K~7K 原图解码内存尖峰。
pub async fn downscale_limited(bytes: Vec<u8>, want_h: u32) -> Vec<u8> {
    let Ok(_permit) = resize_sem().acquire().await else {
        return bytes;
    };
    tokio::task::spawn_blocking(move || downscale_oversized(&bytes, want_h).unwrap_or(bytes))
        .await
        .unwrap_or_default()
}

/// 对超出目标分辨率 120% 容差的 JPEG/PNG 进行高质量缩小；若无需缩放或压缩未变小则返回 None。
pub fn downscale_oversized(b: &[u8], want_h: u32) -> Option<Vec<u8>> {
    if b.is_empty() {
        return None;
    }
    let reader = ImageReader::new(Cursor::new(b)).with_guessed_format().ok()?;
    let fmt = reader.format()?;
    if fmt != ImageFormat::Jpeg && fmt != ImageFormat::Png {
        return None;
    }
    let (w, h) = reader.into_dimensions().ok()?;
    if w == 0 || h == 0 {
        return None;
    }

    let cap_h = if want_h > 0 {
        (want_h * 2).clamp(600, 1440)
    } else {
        DEFAULT_RAW_MAX_H
    };
    let cap_w = DEFAULT_MAX_WIDTH;

    if h <= cap_h * 12 / 10 && w <= cap_w * 12 / 10 {
        return None;
    }

    let scale = (cap_h as f64 / h as f64).min(cap_w as f64 / w as f64);
    if scale >= 1.0 {
        return None;
    }
    let dst_w = ((w as f64 * scale).round() as u32).max(1);
    let dst_h = ((h as f64 * scale).round() as u32).max(1);

    let img = image::load_from_memory_with_format(b, fmt).ok()?;
    let resized = img.resize_exact(dst_w, dst_h, FilterType::Triangle);

    let mut out = Vec::with_capacity(b.len() / 4);
    match fmt {
        ImageFormat::Jpeg => {
            let rgb = resized.to_rgb8();
            let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88);
            enc.encode(
                rgb.as_raw(),
                rgb.width(),
                rgb.height(),
                image::ExtendedColorType::Rgb8,
            )
            .ok()?;
        }
        ImageFormat::Png => {
            resized
                .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
                .ok()?;
        }
        _ => return None,
    }
    if out.is_empty() || out.len() >= b.len() {
        None
    } else {
        Some(out)
    }
}
