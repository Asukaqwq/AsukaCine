//! 媒体屏蔽名单（对齐 core/blocklist/blocklist.go）。

use std::fs;
use std::sync::{OnceLock, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub trait BlockItem {
    fn block_id(&self) -> &str;
    fn block_name(&self) -> &str;
    fn block_series_id(&self) -> &str;
    fn block_series_name(&self) -> &str;
    fn has_series_name(&self) -> bool {
        !self.block_series_name().is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Entry {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub at: i64,
}

static LIST: OnceLock<RwLock<Vec<Entry>>> = OnceLock::new();

fn lock() -> &'static RwLock<Vec<Entry>> {
    LIST.get_or_init(|| RwLock::new(Vec::new()))
}

pub fn list() -> Vec<Entry> {
    lock().read().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn replace(entries: Vec<Entry>) {
    *lock().write().unwrap_or_else(|e| e.into_inner()) = entries;
}

pub fn load() {
    let p = lp_paths::blocklist_file();
    let Ok(bytes) = fs::read(&p) else {
        return;
    };
    if let Ok(v) = serde_json::from_slice::<Option<Vec<Entry>>>(&bytes) {
        replace(v.unwrap_or_default());
    }
}

fn save_atomic(entries: &[Entry]) {
    let Ok(bytes) = serde_json::to_vec(entries) else {
        return;
    };
    let p = lp_paths::blocklist_file();
    if let Some(parent) = p.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = p.with_extension("json.tmp");
    if fs::write(&tmp, &bytes).is_err() {
        return;
    }
    if fs::rename(&tmp, &p).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

/// 加入或移除屏蔽项并原子落盘。
pub fn set(id: &str, name: &str, blocked: bool) {
    let snap = {
        let mut g = lock().write().unwrap_or_else(|e| e.into_inner());
        let mut changed = false;
        if let Some(pos) = g.iter().position(|e| e.id == id) {
            if !blocked {
                g.remove(pos);
            } else {
                g[pos].name = name.to_string();
            }
            changed = true;
        } else if blocked {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            g.push(Entry {
                id: id.to_string(),
                name: name.to_string(),
                at: now,
            });
            changed = true;
        }
        if changed { Some(g.clone()) } else { None }
    };
    if let Some(s) = snap {
        save_atomic(&s);
    }
}

fn name_hit(blocked_name: &str, candidate: &str) -> bool {
    !blocked_name.is_empty()
        && !candidate.is_empty()
        && blocked_name.eq_ignore_ascii_case(candidate)
}

/// 匹配极影视 `class_<uuid>` 媒体库下形如 `collection_xxx_<uuid>` 的条目（零堆分配）。
pub fn matches_blocked_library(blocked_id: &str, item_id: &str) -> bool {
    if item_id.is_empty() {
        return false;
    }
    let Some(uuid) = blocked_id.strip_prefix("class_") else {
        return false;
    };
    if uuid.is_empty() {
        return false;
    }
    item_id
        .strip_suffix(uuid)
        .is_some_and(|prefix| prefix.ends_with('_'))
}

pub fn is_blocked(it: &impl BlockItem) -> bool {
    let l = lock().read().unwrap_or_else(|e| e.into_inner());
    if l.is_empty() {
        return false;
    }
    let id = it.block_id();
    let series = it.block_series_id();
    for b in l.iter() {
        if b.id == id
            || matches_blocked_library(&b.id, id)
            || (!series.is_empty() && b.id == series)
            || name_hit(&b.name, it.block_series_name())
            || (!it.has_series_name() && name_hit(&b.name, it.block_name()))
        {
            return true;
        }
    }
    false
}

pub fn is_blocked_id(id: &str) -> bool {
    if id.is_empty() {
        return false;
    }
    lock()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|b| b.id == id)
}

pub fn is_blocked_title(title: &str, series_title: &str) -> bool {
    lock()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|b| name_hit(&b.name, series_title) || name_hit(&b.name, title))
}

pub fn is_blocked_history(item_id: &str, title: &str, series_title: &str) -> bool {
    let l = lock().read().unwrap_or_else(|e| e.into_inner());
    if l.is_empty() {
        return false;
    }
    for b in l.iter() {
        if (!item_id.is_empty() && b.id == item_id)
            || matches_blocked_library(&b.id, item_id)
            || name_hit(&b.name, series_title)
            || (series_title.is_empty() && name_hit(&b.name, title))
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static TEST_MU: Mutex<()> = Mutex::new(());

    #[test]
    fn blocklist_persists_and_matches_zspace_library_suffix() {
        let _g = TEST_MU.lock().unwrap();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("lp_bl_test_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        lp_paths::set_root(&dir);
        replace(Vec::new());

        set("class_abc123", "隐藏库", true);
        assert!(is_blocked_id("class_abc123"));
        assert!(is_blocked_history("collection_99_abc123", "Movie", ""));
        assert!(!is_blocked_history("collection_99_other", "Movie", ""));

        replace(Vec::new());
        load();
        assert_eq!(list().len(), 1);
        set("class_abc123", "隐藏库", false);
        assert!(list().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
