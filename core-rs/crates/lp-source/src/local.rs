//! 本机文件夹源（带根目录沙箱 confine 校验，对齐 core/source/local/local.go）。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::types::{Entry, ResolvedPlay, Server, SourceError, is_video_file_name, sort_entries};

fn confine(root: &str, target: &str) -> Result<PathBuf, SourceError> {
    let root_real = fs::canonicalize(root.trim())
        .map_err(|e| SourceError::msg(format!("文件夹打不开({root}): {e}")))?;
    let target_real = fs::canonicalize(target)
        .map_err(|e| SourceError::msg(format!("路径打不开({target}): {e}")))?;
    if !target_real.starts_with(&root_real) {
        return Err(SourceError::msg("这个路径不在你选的文件夹里"));
    }
    Ok(target_real)
}

pub fn list_dir(s: &Server, dir_id: &str) -> Result<Vec<Entry>, SourceError> {
    let root = s.base_url.trim();
    if root.is_empty() {
        return Err(SourceError::msg("这个本地源没有记住文件夹路径"));
    }
    let want = if dir_id.is_empty() { root } else { dir_id };
    let dir = confine(root, want)?;
    let rd = fs::read_dir(&dir).map_err(|e| SourceError::msg(format!("读不了这个文件夹: {e}")))?;
    let mut out = Vec::new();
    for de in rd.flatten() {
        let name = de.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let full = de.path();
        let Ok(meta) = fs::metadata(&full) else {
            continue;
        };
        let is_dir = meta.is_dir();
        let size = if !is_dir && meta.len() > 0 {
            Some(meta.len() as i64)
        } else {
            None
        };
        out.push(Entry {
            id: full.to_string_lossy().into_owned(),
            name: name.clone(),
            is_dir,
            is_video: !is_dir && is_video_file_name(&name),
            size,
            thumb_url: None,
            raw: None,
        });
    }
    sort_entries(&mut out);
    Ok(out)
}

pub fn resolve_play(s: &Server, e: &Entry) -> Result<ResolvedPlay, SourceError> {
    let path = confine(&s.base_url, &e.id)?;
    let meta = fs::metadata(&path)
        .map_err(|_| SourceError::msg(format!("文件已不存在:{}", path.display())))?;
    if meta.is_dir() {
        return Err(SourceError::msg(format!("文件已不存在:{}", path.display())));
    }
    let _ = Path::new(&path);
    Ok(ResolvedPlay::simple(
        path.to_string_lossy().into_owned(),
        e.name.clone(),
        HashMap::new(),
    ))
}
