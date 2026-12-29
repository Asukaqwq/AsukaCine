//! AI 字幕翻译本地双层缓存与原子落盘（对齐 core/translate/cache.go）。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::normalize_target_lang;
use crate::style::flatten_single_line;
use crate::subtitle::{Cue, Document};

/// 返回 AI 翻译本地缓存目录（userdata/cache/subs/ai）。
pub fn cache_dir() -> PathBuf {
    lp_paths::cache_dir().join("subs").join("ai")
}

/// 译文缓存键：sha256(规范化原文哈希 + 目标语言 + 术语表)[:24]。
/// 故意不绑定样式与排布，以便秒切样式时零重译、零 Token 消耗。
pub fn cache_key(doc: Option<&Document>, target_lang: &str, glossary: &str) -> String {
    let mut h = Sha256::new();
    if let Some(d) = doc {
        h.update(d.content_hash().as_bytes());
    }
    h.update(format!("|lang={}", normalize_target_lang(target_lang)).as_bytes());
    h.update(format!("|glossary={}", glossary.trim()).as_bytes());
    hex::encode(h.finalize())[..24].to_string()
}

pub fn render_cache_key(
    doc: Option<&Document>,
    target_lang: &str,
    style_preset: i32,
    layout_order: &str,
    bilingual_mode: &str,
    glossary: &str,
    apply_preset: bool,
) -> String {
    let mut h = Sha256::new();
    if let Some(d) = doc {
        h.update(d.content_hash().as_bytes());
    }
    h.update(
        format!(
            "|lang={}|style={}|layout={}|bi={}|preset={}|glossary={}",
            normalize_target_lang(target_lang),
            style_preset,
            layout_order,
            bilingual_mode,
            apply_preset,
            glossary.trim()
        )
        .as_bytes(),
    );
    hex::encode(h.finalize())[..24].to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedTranslations {
    pub target_lang: String,
    pub total_cues: usize,
    pub complete: bool,
    pub translations: HashMap<i32, String>,
}

pub fn load_cached_translations(dir: &Path, key: &str) -> Option<CachedTranslations> {
    let base = if dir.as_os_str().is_empty() {
        cache_dir()
    } else {
        dir.to_path_buf()
    };
    let p = base.join(format!("{key}.trans.json"));
    let b = fs::read(p).ok()?;
    let rec: CachedTranslations = serde_json::from_slice(&b).ok()?;
    if rec.translations.is_empty() {
        return None;
    }
    Some(rec)
}

pub fn save_cached_translations(
    dir: &Path,
    key: &str,
    rec: &CachedTranslations,
) -> Result<(), String> {
    let base = if dir.as_os_str().is_empty() {
        cache_dir()
    } else {
        dir.to_path_buf()
    };
    fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    let b = serde_json::to_vec(rec).map_err(|e| e.to_string())?;
    write_file_atomic(&base.join(format!("{key}.trans.json")), &b)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaCueEntry {
    pub s: f64,
    pub e: f64,
    pub t: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub p: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tr: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MediaCueCache {
    #[serde(default)]
    pub target_lang: String,
    #[serde(default)]
    pub entries: HashMap<String, MediaCueEntry>,
}

pub fn media_cache_key(media_id: &str, src_lang: &str, target_lang: &str, glossary: &str) -> String {
    let mut h = Sha256::new();
    h.update(
        format!(
            "media={}|src={}|lang={}|glossary={}",
            media_id.trim(),
            src_lang.trim().to_ascii_lowercase(),
            normalize_target_lang(target_lang),
            glossary.trim()
        )
        .as_bytes(),
    );
    hex::encode(h.finalize())[..24].to_string()
}

pub fn cue_signature(c: &Cue) -> String {
    format!("{:.1}|{:.1}|{}", c.start_sec, c.end_sec, flatten_single_line(&c.text))
}

pub fn load_media_cue_cache(dir: &Path, key: &str) -> MediaCueCache {
    let base = if dir.as_os_str().is_empty() {
        cache_dir()
    } else {
        dir.to_path_buf()
    };
    let p = base.join(format!("{key}.cuecache.json"));
    let Ok(b) = fs::read(p) else {
        return MediaCueCache::default();
    };
    serde_json::from_slice(&b).unwrap_or_default()
}

pub fn save_media_cue_cache(dir: &Path, key: &str, rec: &MediaCueCache) -> Result<(), String> {
    if rec.entries.is_empty() {
        return Ok(());
    }
    let base = if dir.as_os_str().is_empty() {
        cache_dir()
    } else {
        dir.to_path_buf()
    };
    fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    let b = serde_json::to_vec(rec).map_err(|e| e.to_string())?;
    write_file_atomic(&base.join(format!("{key}.cuecache.json")), &b)
}

/// 写临时文件后原子替换，确保 mpv sub-reload 永不读到半截 ASS 文件。
pub fn write_file_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    fs::write(&tmp, data).map_err(|e| e.to_string())?;
    if fs::rename(&tmp, path).is_err() {
        // Windows 上目标文件被占用时兜底覆盖写
        if let Err(e2) = fs::write(path, data) {
            let _ = fs::remove_file(&tmp);
            return Err(e2.to_string());
        }
        let _ = fs::remove_file(&tmp);
    }
    Ok(())
}
