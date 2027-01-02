//! 封面/剧照两层缓存（L1 内存 LRU + L2 磁盘 SHA-256 持久化，对齐 core/imgcache）。

use std::collections::{HashMap, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

/// 磁盘层总容量上限（4 GB）。
pub const MAX_BYTES: i64 = 4 * 1024 * 1024 * 1024;
/// 内存层默认上限（128 MB；启动时由 ffi 按平台下调）。
pub const MEM_MAX_BYTES: i64 = 128 * 1024 * 1024;
/// 磁盘缓存 TTL（365 天）。
pub const TTL: Duration = Duration::from_secs(365 * 24 * 3600);
const MAX_ONE: i64 = 32 * 1024 * 1024;
const SWEEP_EVERY: i64 = 64 * 1024 * 1024;
const TOUCH_AFTER: Duration = Duration::from_secs(24 * 3600);

static ADDED_SINCE_SWEEP: AtomicI64 = AtomicI64::new(0);
static SWEEP_RUNNING: AtomicBool = AtomicBool::new(false);
static MEM_MAX_LIMIT: AtomicI64 = AtomicI64::new(MEM_MAX_BYTES);

struct MemEntry {
    bytes: Arc<[u8]>,
    used: u64,
}

#[derive(Default)]
struct MemState {
    map: HashMap<String, MemEntry>,
    /// 惰性 LRU 访问队列：(key, tick)，淘汰时跳过已过期 tick，均摊 O(1) 且免全表排序。
    order: VecDeque<(String, u64)>,
    total: i64,
    tick: u64,
}

static MEM: OnceLock<Mutex<MemState>> = OnceLock::new();

fn mem_lock() -> &'static Mutex<MemState> {
    MEM.get_or_init(|| Mutex::new(MemState::default()))
}

pub fn set_mem_limit(bytes: i64) {
    if bytes > 0 {
        MEM_MAX_LIMIT.store(bytes, Ordering::Relaxed);
    }
}

pub fn dir() -> PathBuf {
    lp_paths::image_cache()
}

/// 缓存键 → 定长 SHA-256 十六进制文件名（与 Go `core/imgcache` 100% 互通，升级零重下）。
pub fn file_of(key: &str) -> PathBuf {
    let digest = Sha256::digest(key.as_bytes());
    dir().join(hex::encode(digest))
}

pub fn mem_get(key: &str) -> Option<Arc<[u8]>> {
    let mut g = mem_lock().lock().unwrap_or_else(|e| e.into_inner());
    g.tick = g.tick.wrapping_add(1);
    let tick = g.tick;
    let out = {
        let e = g.map.get_mut(key)?;
        e.used = tick;
        Arc::clone(&e.bytes)
    };
    g.order.push_back((key.to_string(), tick));
    compact_order_if_bloated(&mut g);
    Some(out)
}

fn compact_order_if_bloated(g: &mut MemState) {
    let cap = g.map.len().saturating_mul(4).max(64);
    if g.order.len() > cap {
        let map = &g.map;
        g.order
            .retain(|(k, t)| map.get(k).is_some_and(|e| e.used == *t));
    }
}

pub fn mem_put(key: &str, bytes: Arc<[u8]>) {
    let limit = MEM_MAX_LIMIT.load(Ordering::Relaxed);
    let len = bytes.len() as i64;
    if len == 0 || len > limit / 8 {
        return;
    }
    let mut g = mem_lock().lock().unwrap_or_else(|e| e.into_inner());
    g.tick = g.tick.wrapping_add(1);
    let tick = g.tick;
    if let Some(old) = g.map.remove(key) {
        g.total -= old.bytes.len() as i64;
    }
    g.total += len;
    let k_owned = key.to_string();
    g.map.insert(k_owned.clone(), MemEntry { bytes, used: tick });
    g.order.push_back((k_owned, tick));
    compact_order_if_bloated(&mut g);
    if g.total <= limit {
        return;
    }
    let target = limit / 10 * 9;
    while g.total > target {
        let Some((k, t)) = g.order.pop_front() else {
            break;
        };
        if g.map.get(&k).is_some_and(|e| e.used == t) {
            if let Some(e) = g.map.remove(&k) {
                g.total -= e.bytes.len() as i64;
            }
        }
    }
}

pub fn mem_bytes() -> i64 {
    mem_lock().lock().unwrap_or_else(|e| e.into_inner()).total
}

pub fn mem_clear() {
    let mut g = mem_lock().lock().unwrap_or_else(|e| e.into_inner());
    g.map.clear();
    g.order.clear();
    g.total = 0;
}

pub fn mem_remove(key: &str) {
    let mut g = mem_lock().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(old) = g.map.remove(key) {
        g.total -= old.bytes.len() as i64;
    }
}

pub fn remove_disk(key: &str) {
    let _ = fs::remove_file(file_of(key));
}

pub fn get_2l(key: &str) -> Option<Arc<[u8]>> {
    if let Some(b) = mem_get(key) {
        return Some(b);
    }
    let b = get_disk(key)?;
    mem_put(key, Arc::clone(&b));
    Some(b)
}

pub fn put_2l(key: &str, bytes: Arc<[u8]>) {
    mem_put(key, Arc::clone(&bytes));
    put_disk(key, &bytes);
}

pub fn remove_2l(key: &str) {
    {
        let mut g = mem_lock().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = g.map.remove(key) {
            g.total -= old.bytes.len() as i64;
        }
    }
    let _ = fs::remove_file(file_of(key));
}

pub fn get_disk(key: &str) -> Option<Arc<[u8]>> {
    let p = file_of(key);
    let meta = fs::metadata(&p).ok()?;
    let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    let age = SystemTime::now().duration_since(modified).unwrap_or_default();
    if age > TTL {
        let _ = fs::remove_file(&p);
        return None;
    }
    let b = fs::read(&p).ok()?;
    if b.is_empty() {
        let _ = fs::remove_file(&p);
        return None;
    }
    if age > TOUCH_AFTER {
        if let Ok(f) = OpenOptions::new().write(true).open(&p) {
            let _ = f.set_modified(SystemTime::now());
        }
    }
    Some(Arc::from(b))
}

pub fn put_disk(key: &str, bytes: &[u8]) {
    let len = bytes.len() as i64;
    if len == 0 || len > MAX_ONE {
        return;
    }
    let d = dir();
    if fs::create_dir_all(&d).is_err() {
        return;
    }
    let p = file_of(key);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = p.with_file_name(format!(
        "{}.tmp-{}-{nanos}",
        p.file_name().and_then(|s| s.to_str()).unwrap_or("img"),
        std::process::id()
    ));
    let ok = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp)
        .and_then(|mut f| f.write_all(bytes))
        .and_then(|_| fs::rename(&tmp, &p))
        .is_ok();
    if !ok {
        let _ = fs::remove_file(&tmp);
        return;
    }
    if ADDED_SINCE_SWEEP.fetch_add(len, Ordering::Relaxed) + len >= SWEEP_EVERY {
        ADDED_SINCE_SWEEP.store(0, Ordering::Relaxed);
        if SWEEP_RUNNING
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            let _ = std::thread::Builder::new()
                .name("lp-imgcache-sweep".into())
                .spawn(|| {
                    sweep();
                    SWEEP_RUNNING.store(false, Ordering::Release);
                });
        }
    }
}

pub fn sweep() {
    let Ok(ents) = fs::read_dir(dir()) else {
        return;
    };
    let now = SystemTime::now();
    let mut files: Vec<(SystemTime, i64, PathBuf)> = Vec::new();
    let mut total: i64 = 0;
    for ent in ents.flatten() {
        let path = ent.path();
        let Ok(meta) = ent.metadata() else { continue };
        if meta.is_dir() {
            continue;
        }
        let mt = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let age = now.duration_since(mt).unwrap_or_default();
        let name = ent.file_name();
        if name.to_string_lossy().contains(".tmp") {
            if age > Duration::from_secs(300) {
                let _ = fs::remove_file(&path);
            }
            continue;
        }
        if age > TTL {
            let _ = fs::remove_file(&path);
            continue;
        }
        let sz = meta.len() as i64;
        total += sz;
        files.push((mt, sz, path));
    }
    if total <= MAX_BYTES {
        return;
    }
    files.sort_by_key(|&(mt, _, _)| mt);
    let target = MAX_BYTES / 10 * 9;
    for (_, sz, path) in files {
        if total <= target {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total -= sz;
        }
    }
}

pub fn size_bytes() -> i64 {
    let Ok(ents) = fs::read_dir(dir()) else {
        return 0;
    };
    let mut total = 0i64;
    for ent in ents.flatten() {
        if let Ok(meta) = ent.metadata() {
            if !meta.is_dir() {
                total += meta.len() as i64;
            }
        }
    }
    total
}

pub fn clear() {
    if let Ok(ents) = fs::read_dir(dir()) {
        for ent in ents.flatten() {
            let _ = fs::remove_file(ent.path());
        }
    }
    ADDED_SINCE_SWEEP.store(0, Ordering::Relaxed);
    mem_clear();
}

/// 按魔数嗅探 MIME，绝不轻信上游 Content-Type。
pub fn sniff(b: &[u8]) -> &'static str {
    if b.len() >= 3 && b[0] == 0xFF && b[1] == 0xD8 && b[2] == 0xFF {
        "image/jpeg"
    } else if b.len() >= 4 && &b[..4] == b"\x89PNG" {
        "image/png"
    } else if b.len() >= 4 && &b[..4] == b"GIF8" {
        "image/gif"
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        "image/webp"
    } else {
        "application/octet-stream"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_MU: Mutex<()> = Mutex::new(());

    #[test]
    fn imgcache_2l_roundtrip_and_sniff_magic() {
        let _g = TEST_MU.lock().unwrap();
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("lp_imgcache_test_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        lp_paths::set_root(&dir);
        clear();

        let jpg: Arc<[u8]> = Arc::from([0xFFu8, 0xD8, 0xFF, 0xE0, 0x00, 0x10]);
        assert_eq!(sniff(&jpg), "image/jpeg");
        put_2l("https://emby.test/poster", Arc::clone(&jpg));
        assert_eq!(mem_bytes(), jpg.len() as i64);
        assert_eq!(get_2l("https://emby.test/poster").unwrap().as_ref(), jpg.as_ref());

        // 清内存后回落 L2 磁盘命中
        mem_clear();
        assert_eq!(mem_bytes(), 0);
        assert_eq!(get_2l("https://emby.test/poster").unwrap().as_ref(), jpg.as_ref());
        assert!(mem_bytes() > 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mem_lru_evicts_oldest_respecting_get_refresh() {
        let _g = TEST_MU.lock().unwrap();
        let prev = MEM_MAX_LIMIT.load(Ordering::Relaxed);
        set_mem_limit(100);
        mem_clear();

        // 每条 10 字节（<= limit/8 = 12），插 10 条恰好满 100 字节
        for i in 0..10 {
            mem_put(&format!("k{i}"), Arc::from([i as u8; 10]));
        }
        // 访问 k0 刷新其活跃度，再插入 k10 触发淘汰应先淘汰 k1 而不是 k0
        assert!(mem_get("k0").is_some());
        mem_put("k10", Arc::from([10u8; 10]));
        assert!(mem_bytes() <= 100);
        assert!(mem_get("k0").is_some());
        assert!(mem_get("k1").is_none());

        mem_clear();
        set_mem_limit(prev);
    }
}
