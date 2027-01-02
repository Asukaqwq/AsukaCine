use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

const MEM_MAX_ENTRIES: usize = 512;
const DISK_MAX_BYTES: u64 = 128 * 1024 * 1024;
const DISK_SWEEP_EVERY_BYTES: u64 = 8 * 1024 * 1024;
const DEFAULT_MAX_STALE: Duration = Duration::from_secs(180 * 24 * 3600);
/// 后台慢拉更新任务间的默认间隔，避免静默刷新瞬间打满服务器连接或触发风控。
const BG_MIN_INTERVAL: Duration = Duration::from_millis(240);
/// 后台 SWR 工作线程数：保持间隔节流的同时避免单个慢请求队头阻塞整条刷新队列。
const BG_WORKERS: usize = 2;
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
pub struct CacheHit {
    pub value: Value,
    pub is_fresh: bool,
}

#[derive(Clone)]
struct MemRecord {
    value: Value,
    updated_ms: u64,
    tick: u64,
    force_stale: bool,
}

#[derive(Serialize, Deserialize)]
struct DiskRecord {
    k: String,
    ts: u64,
    v: Value,
}

struct BgJob {
    key: String,
    ready_at: Instant,
    run: Box<dyn FnOnce() + Send>,
}

struct MetaStore {
    dir: PathBuf,
    mem: HashMap<String, MemRecord>,
    /// 进程内已知磁盘键索引（key -> ts），避免反复全目录反序列化 JSON 扫描。
    known_disk_keys: HashMap<String, u64>,
    /// 首次失效扫描前可能存在上次运行遗留的未索引磁盘文件；扫完一次后置 false。
    unindexed_disk_files: bool,
    tick: u64,
    written_since_sweep: u64,
    bg_inflight: HashSet<String>,
    bg_queue: VecDeque<BgJob>,
    bg_next_at: Instant,
    shutdown: bool,
}

pub struct MetaCache {
    state: Mutex<MetaStore>,
    cv: Condvar,
    bg_interval: Duration,
}

static GLOBAL_META: OnceLock<Arc<MetaCache>> = OnceLock::new();

pub fn init(data_dir: &Path) {
    let dir = data_dir.join("cache").join("meta");
    let _ = fs::create_dir_all(&dir);
    let _ = GLOBAL_META.get_or_init(|| MetaCache::new(dir, BG_MIN_INTERVAL));
}

fn global() -> Option<&'static Arc<MetaCache>> {
    GLOBAL_META.get()
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 128-bit 双 FNV-1a 哈希，零外部依赖生成稳定定长文件名，且磁盘文件内附原始 key 二次校验防碰撞。
fn hash_key(key: &str) -> String {
    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0x84222325cbf29ce4;
    for &b in key.as_bytes() {
        h1 ^= b as u64;
        h1 = h1.wrapping_mul(0x100000001b3);
        h2 = h2.wrapping_mul(0x100000001b3);
        h2 ^= (b ^ 0x5a) as u64;
    }
    format!("{h1:016x}{h2:016x}")
}

fn file_for(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("{}.json", hash_key(key)))
}

impl MetaCache {
    fn new(dir: PathBuf, bg_interval: Duration) -> Arc<Self> {
        let _ = fs::create_dir_all(&dir);
        let cache = Arc::new(Self {
            state: Mutex::new(MetaStore {
                dir,
                mem: HashMap::new(),
                known_disk_keys: HashMap::new(),
                unindexed_disk_files: true,
                tick: 0,
                written_since_sweep: 0,
                bg_inflight: HashSet::new(),
                bg_queue: VecDeque::new(),
                bg_next_at: Instant::now(),
                shutdown: false,
            }),
            cv: Condvar::new(),
            bg_interval,
        });
        for i in 0..BG_WORKERS {
            let worker = Arc::clone(&cache);
            let _ = std::thread::Builder::new()
                .name(format!("lp-meta-bg-{i}"))
                .spawn(move || worker.bg_loop());
        }
        cache
    }

    #[cfg(test)]
    fn shutdown(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.shutdown = true;
            self.cv.notify_all();
        }
    }

    fn bg_loop(&self) {
        loop {
            let job = {
                let mut st = self.state.lock().unwrap();
                loop {
                    if st.shutdown {
                        return;
                    }
                    let now = Instant::now();
                    // 优先找到最早到点（ready_at <= now）的任务
                    if let Some(pos) = st.bg_queue.iter().position(|j| j.ready_at <= now) {
                        if now < st.bg_next_at {
                            let wait = st.bg_next_at - now;
                            let (g, _) = self.cv.wait_timeout(st, wait).unwrap();
                            st = g;
                            continue;
                        }
                        st.bg_next_at = now + self.bg_interval;
                        break st.bg_queue.remove(pos).unwrap();
                    }
                    // 没有已到点任务：若有延迟任务则等到最早 ready_at，否则休眠等待
                    if let Some(min_ready) = st.bg_queue.iter().map(|j| j.ready_at).min() {
                        let wait = min_ready.saturating_duration_since(now);
                        let (g, _) = self.cv.wait_timeout(st, wait).unwrap();
                        st = g;
                    } else {
                        st = self.cv.wait(st).unwrap();
                    }
                }
            };

            let key = job.key;
            (job.run)();

            if let Ok(mut st) = self.state.lock() {
                st.bg_inflight.remove(&key);
            }
        }
    }

    fn insert_mem_locked(st: &mut MetaStore, key: String, value: Value, updated_ms: u64) {
        if st.mem.len() >= MEM_MAX_ENTRIES && !st.mem.contains_key(&key) {
            if let Some(oldest) = st
                .mem
                .iter()
                .min_by_key(|(_, rec)| rec.tick)
                .map(|(k, _)| k.clone())
            {
                st.mem.remove(&oldest);
            }
        }
        st.tick += 1;
        let tick = st.tick;
        st.mem.insert(
            key,
            MemRecord {
                value,
                updated_ms,
                tick,
                force_stale: false,
            },
        );
    }

    /// 轻量级存在性探测（优先查 L1 内存与已知键索引，未索引时才回退磁盘 stat，绝不反序列化整份 JSON）。
    pub fn has_hint(&self, key: &str, max_stale: Duration) -> bool {
        let now_ms = now_unix_ms();
        let (dir, unindexed) = {
            let st = self.state.lock().unwrap();
            if let Some(rec) = st.mem.get(key) {
                let age = Duration::from_millis(now_ms.saturating_sub(rec.updated_ms));
                return age <= max_stale;
            }
            if let Some(&ts) = st.known_disk_keys.get(key) {
                let age = Duration::from_millis(now_ms.saturating_sub(ts));
                return age <= max_stale;
            }
            (st.dir.clone(), st.unindexed_disk_files)
        };
        if !unindexed {
            return false;
        }
        file_for(&dir, key).is_file()
    }

    pub fn get(&self, key: &str, fresh_ttl: Duration, max_stale: Duration) -> Option<CacheHit> {
        let now_ms = now_unix_ms();
        let dir = {
            let mut st = self.state.lock().unwrap();
            if let Some(rec) = st.mem.get(key) {
                let age_ms = now_ms.saturating_sub(rec.updated_ms);
                let age = Duration::from_millis(age_ms);
                if age <= max_stale {
                    let value = rec.value.clone();
                    let force_stale = rec.force_stale;
                    st.tick += 1;
                    let tick = st.tick;
                    if let Some(r) = st.mem.get_mut(key) {
                        r.tick = tick;
                    }
                    return Some(CacheHit {
                        value,
                        is_fresh: !force_stale && age <= fresh_ttl,
                    });
                } else {
                    st.mem.remove(key);
                }
            }
            st.dir.clone()
        };

        // L2 磁盘层回查
        let path = file_for(&dir, key);
        let raw = fs::read_to_string(&path).ok()?;
        let rec: DiskRecord = match serde_json::from_str(&raw) {
            Ok(r) => r,
            Err(_) => {
                let _ = fs::remove_file(&path);
                return None;
            }
        };
        if rec.k != key {
            return None;
        }
        let age_ms = now_ms.saturating_sub(rec.ts);
        let age = Duration::from_millis(age_ms);
        if age > max_stale {
            let _ = fs::remove_file(&path);
            return None;
        }
        if let Ok(mut st) = self.state.lock() {
            Self::insert_mem_locked(&mut st, key.to_string(), rec.v.clone(), rec.ts);
            st.known_disk_keys.insert(key.to_string(), rec.ts);
        }
        Some(CacheHit {
            value: rec.v,
            is_fresh: age <= fresh_ttl,
        })
    }

    pub fn put(&self, key: &str, value: Value) {
        let now_ms = now_unix_ms();
        let dir = {
            let mut st = self.state.lock().unwrap();
            Self::insert_mem_locked(&mut st, key.to_string(), value.clone(), now_ms);
            st.dir.clone()
        };

        let _ = fs::create_dir_all(&dir);
        let path = file_for(&dir, key);
        let rec = DiskRecord {
            k: key.to_string(),
            ts: now_ms,
            v: value,
        };
        let Ok(bytes) = serde_json::to_vec(&rec) else {
            return;
        };
        let tmp_seq = TMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
        let tmp = path.with_extension(format!(
            "tmp.{}.{}.{}",
            std::process::id(),
            now_ms,
            tmp_seq
        ));
        if fs::write(&tmp, &bytes).is_ok() {
            if fs::rename(&tmp, &path).is_err() {
                // Windows 上目标文件已存在时 rename 可能失败，兜底覆盖写
                let _ = fs::remove_file(&path);
                if fs::rename(&tmp, &path).is_err() {
                    let _ = fs::remove_file(&tmp);
                    return;
                }
            }
            let should_sweep = {
                let mut st = self.state.lock().unwrap();
                st.known_disk_keys.insert(key.to_string(), now_ms);
                st.written_since_sweep = st.written_since_sweep.saturating_add(bytes.len() as u64);
                if st.written_since_sweep >= DISK_SWEEP_EVERY_BYTES {
                    st.written_since_sweep = 0;
                    true
                } else {
                    false
                }
            };
            if should_sweep {
                let sweep_dir = dir;
                std::thread::spawn(move || sweep_disk(&sweep_dir));
            }
        }
    }

    /// 仅标记缓存为陈旧（保留内存与磁盘数据供 0ms 秒显，下次读取走 SWR 后台静默校对）。
    pub fn mark_stale(&self, key: &str) {
        let dir = {
            let mut st = self.state.lock().unwrap();
            if let Some(rec) = st.mem.get_mut(key) {
                rec.force_stale = true;
                return;
            }
            st.dir.clone()
        };
        let path = file_for(&dir, key);
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(rec) = serde_json::from_str::<DiskRecord>(&raw) {
                if rec.k == key {
                    if let Ok(mut st) = self.state.lock() {
                        Self::insert_mem_locked(&mut st, key.to_string(), rec.v, rec.ts);
                        if let Some(m) = st.mem.get_mut(key) {
                            m.force_stale = true;
                        }
                    }
                }
            }
        }
    }

    /// 0ms 原地乐观更新单集详情与整季分集缓存里的播放进度/已看状态（同时落盘，不删整季缓存）。
    /// 若未显式传 `season_id`，尝试从已缓存的 `detail_v4:{item_id}` 自动补全，并返回解析到的 `season_id`。
    pub fn patch_playback_progress(
        &self,
        scope: &str,
        item_id: &str,
        season_id: Option<&str>,
        pos_secs: f64,
        dur_secs: f64,
        force_played: bool,
    ) -> Option<String> {
        if scope.is_empty() || item_id.is_empty() {
            return season_id.map(|s| s.to_string());
        }
        let played = force_played || (dur_secs > 0.0 && pos_secs >= dur_secs * 0.90);
        let effective_pos = if played { 0.0 } else { pos_secs.max(0.0) };

        let patch_obj = |obj: &mut serde_json::Map<String, Value>| {
            obj.insert("resume_secs".to_string(), serde_json::json!(effective_pos));
            if dur_secs > 0.0 && !obj.contains_key("runtime_secs") {
                obj.insert("runtime_secs".to_string(), serde_json::json!(dur_secs));
            }
            if played {
                obj.insert("played".to_string(), Value::Bool(true));
            }
        };

        let mut resolved_season = season_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());

        let detail_key = format!("{scope}|detail_v4:{item_id}");
        if let Some(hit) = self.get(&detail_key, Duration::MAX, DEFAULT_MAX_STALE) {
            if let Value::Object(mut obj) = hit.value {
                if resolved_season.is_none() {
                    resolved_season = obj
                        .get("season_id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string());
                }
                patch_obj(&mut obj);
                self.put(&detail_key, Value::Object(obj));
            }
        }

        if let Some(ref sid) = resolved_season {
            let eps_key = format!("{scope}|eps_v3:{sid}");
            if let Some(hit) = self.get(&eps_key, Duration::MAX, DEFAULT_MAX_STALE) {
                if let Value::Array(mut arr) = hit.value {
                    let mut changed = false;
                    for el in &mut arr {
                        if let Value::Object(obj) = el {
                            if obj.get("id").and_then(Value::as_str) == Some(item_id) {
                                patch_obj(obj);
                                changed = true;
                            }
                        }
                    }
                    if changed {
                        self.put(&eps_key, Value::Array(arr));
                    }
                }
            }
        }
        resolved_season
    }

    pub fn invalidate(&self, key: &str) {
        let dir = {
            let mut st = self.state.lock().unwrap();
            st.mem.remove(key);
            st.known_disk_keys.remove(key);
            st.dir.clone()
        };
        let _ = fs::remove_file(file_for(&dir, key));
    }

    pub fn invalidate_prefix(self: &Arc<Self>, prefix: &str) {
        self.invalidate_prefixes(&[prefix]);
    }

    pub fn invalidate_prefixes(self: &Arc<Self>, prefixes: &[&str]) {
        if prefixes.is_empty() {
            return;
        }
        let prefixes_owned: Vec<String> = prefixes.iter().map(|s| (*s).to_string()).collect();
        let cutoff_ms = now_unix_ms();
        let (dir, removed, need_full_scan) = {
            let mut st = self.state.lock().unwrap();
            let mut removed_set: HashSet<String> = HashSet::new();
            for k in st.mem.keys() {
                if prefixes_owned.iter().any(|p| k.starts_with(p)) {
                    removed_set.insert(k.clone());
                }
            }
            for (k, &ts) in &st.known_disk_keys {
                if ts <= cutoff_ms && prefixes_owned.iter().any(|p| k.starts_with(p)) {
                    removed_set.insert(k.clone());
                }
            }
            let removed: Vec<String> = removed_set.into_iter().collect();
            for k in &removed {
                st.mem.remove(k);
                st.known_disk_keys.remove(k);
            }
            (st.dir.clone(), removed, st.unindexed_disk_files)
        };
        let mc = Arc::clone(self);
        // 已知键直接按路径校验时间戳删除；仅在尚未建立磁盘键索引时做一次全目录扫描并回填索引。
        std::thread::spawn(move || {
            for k in removed {
                let p = file_for(&dir, &k);
                if let Ok(raw) = fs::read_to_string(&p) {
                    if let Ok(rec) = serde_json::from_str::<DiskRecord>(&raw) {
                        if rec.ts <= cutoff_ms {
                            let _ = fs::remove_file(&p);
                        }
                    }
                }
            }
            if !need_full_scan {
                return;
            }
            let mut discovered: Vec<(String, u64)> = Vec::new();
            if let Ok(rd) = fs::read_dir(&dir) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if p.extension().and_then(|s| s.to_str()) != Some("json") {
                        continue;
                    }
                    if let Ok(raw) = fs::read_to_string(&p) {
                        if let Ok(rec) = serde_json::from_str::<DiskRecord>(&raw) {
                            if rec.ts <= cutoff_ms
                                && prefixes_owned.iter().any(|pref| rec.k.starts_with(pref))
                            {
                                let _ = fs::remove_file(&p);
                            } else {
                                discovered.push((rec.k, rec.ts));
                            }
                        }
                    }
                }
            }
            if let Ok(mut st) = mc.state.lock() {
                for (k, ts) in discovered {
                    st.known_disk_keys
                        .entry(k)
                        .and_modify(|cur| *cur = (*cur).max(ts))
                        .or_insert(ts);
                }
                st.unindexed_disk_files = false;
            }
        });
    }

    pub fn clear_all(&self) {
        let dir = {
            let mut st = self.state.lock().unwrap();
            st.mem.clear();
            st.known_disk_keys.clear();
            st.unindexed_disk_files = false;
            st.written_since_sweep = 0;
            st.dir.clone()
        };
        if let Ok(rd) = fs::read_dir(&dir) {
            for ent in rd.flatten() {
                let _ = fs::remove_file(ent.path());
            }
        }
    }

    /// 安排一个后台慢拉更新任务：同 key 自动去重，按固定节流节奏错峰执行，绝不阻塞主交互。
    pub fn schedule_bg_refresh<F>(&self, key: String, initial_delay: Duration, task: F)
    where
        F: FnOnce() + Send + 'static,
    {
        let mut st = self.state.lock().unwrap();
        if !st.bg_inflight.insert(key.clone()) {
            return;
        }
        st.bg_queue.push_back(BgJob {
            key,
            ready_at: Instant::now() + initial_delay,
            run: Box::new(task),
        });
        self.cv.notify_one();
    }
}

fn sweep_disk(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    let mut total: u64 = 0;
    let now = SystemTime::now();
    for ent in rd.flatten() {
        let p = ent.path();
        let Ok(meta) = ent.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let mt = meta.modified().unwrap_or(UNIX_EPOCH);
        if now.duration_since(mt).unwrap_or_default() > DEFAULT_MAX_STALE {
            let _ = fs::remove_file(&p);
            continue;
        }
        total = total.saturating_add(meta.len());
        entries.push((mt, meta.len(), p));
    }
    if total <= DISK_MAX_BYTES {
        return;
    }
    entries.sort_by_key(|(mt, _, _)| *mt);
    let target = DISK_MAX_BYTES * 9 / 10;
    for (_, sz, p) in entries {
        if total <= target {
            break;
        }
        if fs::remove_file(&p).is_ok() {
            total = total.saturating_sub(sz);
        }
    }
}

pub fn has_hint(key: &str) -> bool {
    global()
        .map(|c| c.has_hint(key, DEFAULT_MAX_STALE))
        .unwrap_or(false)
}

pub fn get(key: &str, fresh_ttl: Duration) -> Option<CacheHit> {
    get_with_stale(key, fresh_ttl, DEFAULT_MAX_STALE)
}

pub fn get_with_stale(key: &str, fresh_ttl: Duration, max_stale: Duration) -> Option<CacheHit> {
    global()?.get(key, fresh_ttl, max_stale)
}

pub fn put(key: &str, value: Value) {
    if let Some(c) = global() {
        c.put(key, value);
    }
}

pub fn mark_stale(key: &str) {
    if let Some(c) = global() {
        c.mark_stale(key);
    }
}

pub fn patch_playback_progress(
    scope: &str,
    item_id: &str,
    season_id: Option<&str>,
    pos_secs: f64,
    dur_secs: f64,
    force_played: bool,
) -> Option<String> {
    global()
        .and_then(|c| {
            c.patch_playback_progress(scope, item_id, season_id, pos_secs, dur_secs, force_played)
        })
        .or_else(|| {
            season_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
        })
}

pub fn invalidate(key: &str) {
    if let Some(c) = global() {
        c.invalidate(key);
    }
}

pub fn invalidate_prefix(prefix: &str) {
    if let Some(c) = global() {
        c.invalidate_prefix(prefix);
    }
}

pub fn invalidate_prefixes(prefixes: &[&str]) {
    if let Some(c) = global() {
        c.invalidate_prefixes(prefixes);
    }
}

pub fn clear_all() {
    if let Some(c) = global() {
        c.clear_all();
    }
}

pub fn schedule_bg_refresh<F>(key: impl Into<String>, initial_delay: Duration, task: F)
where
    F: FnOnce() + Send + 'static,
{
    if let Some(c) = global() {
        c.schedule_bg_refresh(key.into(), initial_delay, task);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "lp_metacache_{tag}_{}_{}",
            std::process::id(),
            now_unix_ms()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn persists_to_disk_and_distinguishes_fresh_vs_stale() {
        let dir = temp_dir("persist");
        let mc = MetaCache::new(dir.clone(), Duration::from_millis(10));
        mc.put("acct|home:views", json!([{"id": "1", "name": "电影"}]));

        // L1 命中且新鲜
        let hit = mc
            .get("acct|home:views", Duration::from_secs(60), Duration::from_secs(3600))
            .unwrap();
        assert!(hit.is_fresh);
        assert_eq!(hit.value[0]["name"], "电影");

        // 清空 L1 模拟重启，应从 L2 磁盘层恢复
        mc.state.lock().unwrap().mem.clear();
        let hit2 = mc
            .get("acct|home:views", Duration::from_secs(0), Duration::from_secs(3600))
            .unwrap();
        assert_eq!(hit2.value[0]["id"], "1");

        // 精准失效
        mc.invalidate("acct|home:views");
        assert!(
            mc.get("acct|home:views", Duration::from_secs(60), Duration::from_secs(3600))
                .is_none()
        );
        mc.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn deduplicates_and_paces_background_refresh() {
        let dir = temp_dir("bg");
        let mc = MetaCache::new(dir.clone(), Duration::from_millis(60));
        let ran = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::channel();

        // 同一 key 连续投递 3 次，应只执行 1 次
        for _ in 0..3 {
            let r = Arc::clone(&ran);
            let tx_c = tx.clone();
            mc.schedule_bg_refresh("k1".into(), Duration::from_millis(10), move || {
                r.fetch_add(1, Ordering::SeqCst);
                let _ = tx_c.send("k1");
            });
        }
        {
            let r = Arc::clone(&ran);
            let tx_c = tx.clone();
            mc.schedule_bg_refresh("k2".into(), Duration::from_millis(10), move || {
                r.fetch_add(1, Ordering::SeqCst);
                let _ = tx_c.send("k2");
            });
        }

        let start = Instant::now();
        let first = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let second = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let elapsed = start.elapsed();

        assert_eq!((first, second), ("k1", "k2"));
        assert_eq!(ran.load(Ordering::SeqCst), 2);
        assert!(
            elapsed >= Duration::from_millis(50),
            "background refreshes must be gently paced, got {elapsed:?}"
        );
        mc.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn patches_playback_progress_in_place_and_marks_stale_without_deleting() {
        let dir = temp_dir("patch_progress");
        let mc = MetaCache::new(dir.clone(), Duration::from_millis(10));
        mc.put(
            "acct|detail_v4:ep1",
            json!({"id": "ep1", "season_id": "s1", "runtime_secs": 1500.0, "resume_secs": 60.0, "played": false}),
        );
        mc.put(
            "acct|eps_v3:s1",
            json!([
                {"id": "ep1", "runtime_secs": 1500.0, "resume_secs": 60.0, "played": false},
                {"id": "ep2", "runtime_secs": 1500.0, "resume_secs": 0.0, "played": false}
            ]),
        );

        let sid = mc.patch_playback_progress("acct", "ep1", None, 420.0, 1500.0, false);
        assert_eq!(sid.as_deref(), Some("s1"));
        let d = mc.get("acct|detail_v4:ep1", Duration::from_secs(60), DEFAULT_MAX_STALE).unwrap();
        assert_eq!(d.value["resume_secs"], 420.0);
        assert_eq!(d.value["played"], false);

        let eps = mc.get("acct|eps_v3:s1", Duration::from_secs(60), DEFAULT_MAX_STALE).unwrap();
        assert_eq!(eps.value[0]["resume_secs"], 420.0);
        assert_eq!(eps.value[1]["resume_secs"], 0.0);

        // 播完标记已看并清零断点，且 mark_stale 保留缓存不删除
        let _ = mc.patch_playback_progress("acct", "ep1", Some("s1"), 1500.0, 1500.0, true);
        mc.mark_stale("acct|eps_v3:s1");
        let eps2 = mc.get("acct|eps_v3:s1", Duration::from_secs(600), DEFAULT_MAX_STALE).unwrap();
        assert!(!eps2.is_fresh);
        assert_eq!(eps2.value[0]["played"], true);
        assert_eq!(eps2.value[0]["resume_secs"], 0.0);
        assert_eq!(eps2.value.as_array().unwrap().len(), 2);

        mc.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalidate_prefixes_preserves_newer_writes() {
        let dir = temp_dir("inv_cutoff");
        let mc = MetaCache::new(dir.clone(), Duration::from_millis(10));
        mc.put("acct|home:shelf:old", json!(["old"]));
        std::thread::sleep(Duration::from_millis(5));

        mc.invalidate_prefixes(&["acct|home:shelf:", "acct|lib:page0:"]);
        std::thread::sleep(Duration::from_millis(5));
        mc.put("acct|home:shelf:fresh", json!(["fresh"]));
        std::thread::sleep(Duration::from_millis(80));

        // 后台扫描结束后，新写入的磁盘记录必须完好保留，旧记录已删除
        assert!(file_for(&dir, "acct|home:shelf:fresh").exists());
        assert!(!file_for(&dir, "acct|home:shelf:old").exists());
        // 初次扫描完成后索引已建立，后续前缀失效直接命中内存索引
        assert!(!mc.state.lock().unwrap().unindexed_disk_files);

        mc.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_puts_never_collide_on_tmp_filename() {
        let dir = temp_dir("concurrent_put");
        let mc = MetaCache::new(dir.clone(), Duration::from_millis(10));
        let mut handles = Vec::new();
        for t in 0..4 {
            let c = Arc::clone(&mc);
            handles.push(std::thread::spawn(move || {
                for i in 0..50 {
                    c.put(&format!("acct|item:{t}:{i}"), json!({"t": t, "i": i}));
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        for t in 0..4 {
            for i in 0..50 {
                let hit = mc
                    .get(&format!("acct|item:{t}:{i}"), Duration::from_secs(60), DEFAULT_MAX_STALE)
                    .expect("entry must persist cleanly without tmp rename collision");
                assert_eq!(hit.value["i"], i);
            }
        }
        mc.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}
