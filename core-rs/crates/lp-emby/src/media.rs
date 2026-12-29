//! 选轨 / 选版本正则偏好匹配（对齐 core/media/media.go）。

use regex::Regex;

pub fn compile_preference(pattern: &str) -> Option<Regex> {
    let p = pattern.trim();
    if p.is_empty() {
        return None;
    }
    Regex::new(&format!("(?i){p}")).ok()
}

pub fn validate_track_regex(pattern: &str) -> Result<(), String> {
    let p = pattern.trim();
    if p.is_empty() {
        return Ok(());
    }
    Regex::new(&format!("(?i){p}"))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub fn pick_index(texts: &[String], pattern: &str) -> Option<usize> {
    let re = compile_preference(pattern)?;
    texts.iter().position(|t| re.is_match(t))
}
