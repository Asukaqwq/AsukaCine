//! 唯一数据路径出口（对齐 core/paths 与 SPEC §10.1）。
//!
//! 任何核心模块不得自行调用系统用户目录或系统 TEMP 决定数据落点；
//! 桌面端默认落在 exe 同级 `userdata/`，移动端由宿主经 `lp_init` 传入 `dataDir`。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

static ROOT: OnceLock<RwLock<PathBuf>> = OnceLock::new();

fn root_lock() -> &'static RwLock<PathBuf> {
    ROOT.get_or_init(|| RwLock::new(PathBuf::new()))
}

/// 由 `lp_init` 设置数据根目录；空字符串忽略。
pub fn set_root(dir: impl AsRef<Path>) {
    let p = dir.as_ref();
    if p.as_os_str().is_empty() {
        return;
    }
    if let Ok(mut g) = root_lock().write() {
        *g = p.to_path_buf();
    }
}

/// 返回数据根目录；未设置时回落到当前可执行文件同级 `userdata/`。
pub fn root() -> PathBuf {
    if let Ok(g) = root_lock().read() {
        if !g.as_os_str().is_empty() {
            return g.clone();
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join("userdata");
        }
    }
    PathBuf::from("userdata")
}

fn sub(parts: &[&str]) -> PathBuf {
    let mut p = root();
    for seg in parts {
        p.push(seg);
    }
    p
}

pub fn config_file() -> PathBuf {
    sub(&["config.json"])
}
pub fn history_file() -> PathBuf {
    sub(&["history.json"])
}
pub fn blocklist_file() -> PathBuf {
    sub(&["blocklist.json"])
}
pub fn logs_dir() -> PathBuf {
    sub(&["logs"])
}
pub fn cache_dir() -> PathBuf {
    sub(&["cache"])
}
pub fn image_cache() -> PathBuf {
    sub(&["cache", "img"])
}
pub fn meta_cache() -> PathBuf {
    sub(&["cache", "meta"])
}
pub fn prefetch_cache() -> PathBuf {
    sub(&["cache", "prefetch"])
}
pub fn shaders_dir() -> PathBuf {
    sub(&["shaders"])
}
pub fn shader_cache_dir() -> PathBuf {
    sub(&["cache", "shader-bin"])
}
pub fn shader_source_dir() -> PathBuf {
    sub(&["cache", "shaders"])
}
pub fn interp_dir() -> PathBuf {
    sub(&["components", "interp"])
}
pub fn temp_dir() -> PathBuf {
    sub(&["temp"])
}
pub fn downloads_dir() -> PathBuf {
    sub(&["downloads"])
}

/// 建好数据根下的标准目录树。
pub fn ensure_dirs() -> io::Result<()> {
    for d in [
        logs_dir(),
        image_cache(),
        meta_cache(),
        prefetch_cache(),
        shaders_dir(),
        shader_cache_dir(),
        shader_source_dir(),
    ] {
        fs::create_dir_all(d)?;
    }
    Ok(())
}

/// 统计 `cache/` 目录总占用字节数（不计 `downloads/` / `config.json` / `history.json`）。
pub fn cache_size() -> io::Result<i64> {
    let dir = cache_dir();
    if !dir.exists() {
        return Ok(0);
    }
    Ok(dir_size_recursive(&dir))
}

fn dir_size_recursive(dir: &Path) -> i64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut total: i64 = 0;
    for ent in entries.flatten() {
        let path = ent.path();
        if let Ok(meta) = ent.metadata() {
            if meta.is_dir() {
                total = total.saturating_add(dir_size_recursive(&path));
            } else {
                total = total.saturating_add(meta.len() as i64);
            }
        }
    }
    total
}

/// 清空 `cache/` 目录并重建标准子目录（绝不触碰配置、观看记录和下载目录）。
pub fn clear_cache() -> io::Result<()> {
    let dir = cache_dir();
    if dir.exists() {
        for ent in fs::read_dir(&dir)? {
            let ent = ent?;
            let path = ent.path();
            if path.is_dir() {
                fs::remove_dir_all(&path)?;
            } else {
                fs::remove_file(&path)?;
            }
        }
    }
    ensure_dirs()
}

/// 绿色包换目录升级时，在当前 `userdata/` 尚无 `config.json` 的前提下，
/// 从同级安装目录（`<install_dir>/../*/userdata/`）接管最新一份 `config.json` 与 `history.json`。
pub fn adopt_previous_install() -> Option<(PathBuf, usize)> {
    let cur_root = root();
    if cur_root.join("config.json").exists() {
        return None;
    }
    let src = find_previous_root(&cur_root)?;
    let mut copied = 0usize;
    for rel in ["config.json", "history.json"] {
        let from = src.join(rel);
        let to = cur_root.join(rel);
        if from.is_file() {
            if let Some(parent) = to.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if fs::copy(&from, &to).is_ok() {
                copied += 1;
            }
        }
    }
    if copied > 0 {
        Some((src, copied))
    } else {
        None
    }
}

fn find_previous_root(cur_root: &Path) -> Option<PathBuf> {
    let install_dir = cur_root.parent()?;
    let parent = install_dir.parent()?;
    if parent == install_dir {
        return None;
    }
    let cur_norm = normalize_cmp(install_dir);
    let mut cands: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for ent in fs::read_dir(parent).ok()?.flatten() {
        let p = ent.path();
        if !p.is_dir() || normalize_cmp(&p) == cur_norm {
            continue;
        }
        let ud = p.join("userdata");
        let cfg = ud.join("config.json");
        if let Ok(meta) = fs::metadata(&cfg) {
            if meta.is_file() && meta.len() > 0 {
                let mt = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
                cands.push((mt, ud));
            }
        }
    }
    cands.sort_by(|a, b| b.0.cmp(&a.0));
    cands.into_iter().next().map(|(_, p)| p)
}

fn normalize_cmp(p: &Path) -> String {
    let s = p.to_string_lossy().to_string();
    #[cfg(windows)]
    {
        s.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static TEST_MU: Mutex<()> = Mutex::new(());

    fn temp_test_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("lp_paths_test_{tag}_{nanos}"));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn ensure_size_and_clear_cache_preserve_user_assets() {
        let _g = TEST_MU.lock().unwrap();
        let base = temp_test_dir("cache");
        set_root(&base);
        ensure_dirs().unwrap();
        fs::write(config_file(), b"{\"device_id\":\"d1\"}").unwrap();
        fs::write(downloads_dir().join("movie.mkv"), b"1234567890")
            .or_else(|_| {
                fs::create_dir_all(downloads_dir()).unwrap();
                fs::write(downloads_dir().join("movie.mkv"), b"1234567890")
            })
            .unwrap();
        fs::write(image_cache().join("a.bin"), vec![1u8; 4096]).unwrap();

        assert_eq!(cache_size().unwrap(), 4096);
        clear_cache().unwrap();
        assert_eq!(cache_size().unwrap(), 0);
        assert!(image_cache().is_dir());
        assert!(config_file().is_file());
        assert!(downloads_dir().join("movie.mkv").is_file());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn adopt_previous_install_copies_newest_without_overwriting() {
        let _g = TEST_MU.lock().unwrap();
        let parent = temp_test_dir("adopt");
        let old_ud = parent.join("AsukaCine-old").join("userdata");
        let new_ud = parent.join("AsukaCine-new").join("userdata");
        fs::create_dir_all(&old_ud).unwrap();
        fs::create_dir_all(&new_ud).unwrap();
        fs::write(old_ud.join("config.json"), b"{\"device_id\":\"old\"}").unwrap();
        fs::write(old_ud.join("history.json"), b"[]").unwrap();

        set_root(&new_ud);
        let adopted = adopt_previous_install().expect("should adopt");
        assert_eq!(adopted.1, 2);
        assert_eq!(
            fs::read_to_string(new_ud.join("config.json")).unwrap(),
            "{\"device_id\":\"old\"}"
        );
        // 再次调用不覆盖
        assert!(adopt_previous_install().is_none());
        let _ = fs::remove_dir_all(&parent);
    }
}
