//! 弹幕双层缓存：32 集内存 LRU + 磁盘 JSON（对齐 core/danmaku/cache.go）。

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use crate::types::Comment;

const MEM_CAP: usize = 32;

struct CacheState {
    order: Vec<String>,
    data: HashMap<String, Vec<Comment>>,
}

static MEM: OnceLock<Mutex<CacheState>> = OnceLock::new();

fn mem() -> &'static Mutex<CacheState> {
    MEM.get_or_init(|| {
        Mutex::new(CacheState {
            order: Vec::new(),
            data: HashMap::new(),
        })
    })
}

fn cache_dir() -> PathBuf {
    lp_paths::cache_dir().join("danmaku")
}

fn cache_key(source_id: &str, episode_id: &str) -> String {
    format!("{source_id}__{episode_id}")
}

pub fn safe_key(s: &str) -> String {
    const BAD: &str = r#"\/:*?"<>|"#;
    let mut out = String::with_capacity(s.len().min(120));
    let mut n = 0;
    for r in s.chars() {
        if n >= 120 {
            break;
        }
        if (r as u32) < 0x20 || BAD.contains(r) {
            out.push('_');
        } else {
            out.push(r);
        }
        n += 1;
    }
    if out.is_empty() { "x".into() } else { out }
}

fn cache_path(source_id: &str, episode_id: &str) -> PathBuf {
    cache_dir().join(format!("{}.json", safe_key(&cache_key(source_id, episode_id))))
}

fn touch(st: &mut CacheState, k: &str) {
    if let Some(pos) = st.order.iter().position(|v| v == k) {
        st.order.remove(pos);
    }
    st.order.push(k.to_string());
}

fn evict(st: &mut CacheState) {
    while st.order.len() > MEM_CAP {
        let oldest = st.order.remove(0);
        st.data.remove(&oldest);
    }
}

pub fn cache_get(source_id: &str, episode_id: &str) -> Option<Vec<Comment>> {
    let k = cache_key(source_id, episode_id);
    {
        let mut g = mem().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = g.data.get(&k).cloned() {
            touch(&mut g, &k);
            return Some(v);
        }
    }
    let raw = fs::read(cache_path(source_id, episode_id)).ok()?;
    let out: Vec<Comment> = serde_json::from_slice(&raw).ok()?;
    let mut g = mem().lock().unwrap_or_else(|e| e.into_inner());
    g.data.insert(k.clone(), out.clone());
    touch(&mut g, &k);
    evict(&mut g);
    Some(out)
}

pub fn cache_put(source_id: &str, episode_id: &str, items: &[Comment]) {
    if items.is_empty() {
        return;
    }
    let k = cache_key(source_id, episode_id);
    {
        let mut g = mem().lock().unwrap_or_else(|e| e.into_inner());
        g.data.insert(k.clone(), items.to_vec());
        touch(&mut g, &k);
        evict(&mut g);
    }
    let dir = cache_dir();
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    if let Ok(b) = serde_json::to_vec(items) {
        let _ = fs::write(cache_path(source_id, episode_id), b);
    }
}

pub fn cache_clear() -> usize {
    {
        let mut g = mem().lock().unwrap_or_else(|e| e.into_inner());
        g.data.clear();
        g.order.clear();
    }
    let Ok(rd) = fs::read_dir(cache_dir()) else {
        return 0;
    };
    let mut n = 0;
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_file() && fs::remove_file(&p).is_ok() {
            n += 1;
        }
    }
    n
}

pub fn cache_disk_size() -> i64 {
    let Ok(rd) = fs::read_dir(cache_dir()) else {
        return 0;
    };
    rd.flatten()
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len() as i64)
        .sum()
}
