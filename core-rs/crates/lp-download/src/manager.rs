//! 多线程（分段）下载管理器与重试/断点续传引擎（对齐 core/download/download.go & retry.go）。

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::header::RANGE;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

const MAX_SEGMENT_RETRIES: u32 = 10;
const MAX_SEGMENT_ROUNDS: u32 = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Queued,
    Downloading,
    Paused,
    Completed,
    Failed,
    Canceled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Segment {
    pub start: i64,
    pub end: i64,
    #[serde(default)]
    pub downloaded: i64,
}

impl Segment {
    pub fn length(&self) -> i64 {
        self.end - self.start + 1
    }
}

fn de_null_vec<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<T>>::deserialize(d)?.unwrap_or_default())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub item_id: String,
    pub media_source_id: Option<String>,
    #[serde(rename = "type")]
    pub type_: String,
    pub title: String,
    pub series_id: Option<String>,
    pub series_name: Option<String>,
    pub season_number: Option<i64>,
    pub episode_number: Option<i64>,
    pub poster_url: Option<String>,
    pub container: String,
    pub url: String,
    pub file_path: String,
    #[serde(default)]
    pub total_bytes: i64,
    pub status: Status,
    pub error: Option<String>,
    #[serde(default)]
    pub added_at: i64,
    #[serde(default)]
    pub supports_range: bool,
    #[serde(default, deserialize_with = "de_null_vec")]
    pub segments: Vec<Segment>,
    #[serde(default)]
    pub received_bytes: i64,
    #[serde(default)]
    pub progress: f64,
}

impl Item {
    pub fn recompute(&mut self) {
        let got: i64 = self.segments.iter().map(|s| s.downloaded).sum();
        self.received_bytes = got;
        if self.total_bytes > 0 {
            self.progress = (got as f64 / self.total_bytes as f64).clamp(0.0, 1.0);
        } else {
            self.progress = 0.0;
        }
    }

    pub fn part_path(&self, index: usize) -> String {
        format!("{}.part{index}", self.file_path)
    }
}

#[derive(Serialize, Deserialize)]
struct IndexFile {
    #[serde(default)]
    threads: i32,
    #[serde(default, deserialize_with = "de_null_vec")]
    items: Vec<Item>,
}

fn decode_index(raw: &[u8]) -> (Vec<Item>, i32) {
    if let Ok(f) = serde_json::from_slice::<IndexFile>(raw) {
        return (f.items, f.threads);
    }
    if let Ok(list) = serde_json::from_slice::<Vec<Item>>(raw) {
        return (list, 0);
    }
    (Vec::new(), 0)
}

pub fn safe_name(name: &str) -> String {
    const BAD: &str = r#"\/:*?"<>|"#;
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if BAD.contains(c) {
            out.push('_');
        } else {
            out.push(c);
        }
    }
    let trimmed = out.trim();
    let s: String = trimmed.chars().take(60).collect();
    if s.is_empty() { "video".into() } else { s }
}

fn file_base(it: &Item) -> String {
    let Some(ref sn) = it.series_name else {
        return it.title.clone();
    };
    if sn.is_empty() {
        return it.title.clone();
    }
    let mut name = sn.clone();
    if let (Some(s), Some(e)) = (it.season_number, it.episode_number) {
        name.push_str(&format!(" S{s:02}E{e:02}"));
    }
    if !it.title.is_empty() {
        name.push(' ');
        name.push_str(&it.title);
    }
    name
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn base36_id() -> String {
    let mut n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(1)
        ^ (fastrand::u32(..) as u64);
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut buf = Vec::new();
    while n > 0 {
        buf.push(DIGITS[(n % 36) as usize] as char);
        n /= 36;
    }
    if buf.is_empty() {
        "0".into()
    } else {
        buf.into_iter().rev().collect()
    }
}

fn retry_backoff(fails: u32) -> Duration {
    let shift = fails.min(5);
    Duration::from_secs((1u64 << shift).min(30))
}

struct SegErr {
    msg: String,
    permanent: bool,
}

impl SegErr {
    fn perm(msg: impl Into<String>) -> Self {
        Self {
            msg: msg.into(),
            permanent: true,
        }
    }

    fn retry(msg: impl Into<String>) -> Self {
        Self {
            msg: msg.into(),
            permanent: false,
        }
    }
}

fn status_err(code: u16) -> SegErr {
    if code == 401 || code == 403 {
        return SegErr::perm("无下载权限");
    }
    let msg = format!("服务器错误({code})");
    if (400..500).contains(&code) && code != 408 && code != 429 {
        SegErr::perm(msg)
    } else {
        SegErr::retry(msg)
    }
}

fn sync_segments_from_disk(it: &mut Item) {
    for i in 0..it.segments.len() {
        let part = it.part_path(i);
        let Ok(meta) = fs::metadata(&part) else {
            continue;
        };
        let mut l = meta.len() as i64;
        let seg_end = it.segments[i].end;
        let seg_len = it.segments[i].length();
        if seg_end >= 0 && l > seg_len {
            if let Ok(f) = OpenOptions::new().write(true).open(&part) {
                let _ = f.set_len(seg_len as u64);
            }
            l = seg_len;
        }
        it.segments[i].downloaded = if seg_end >= 0 {
            l.clamp(0, seg_len)
        } else {
            l
        };
    }
}

fn build_segments(it: &mut Item, threads: i32) {
    let total = it.total_bytes;
    if total <= 0 || !it.supports_range {
        it.segments = vec![Segment {
            start: 0,
            end: -1,
            downloaded: 0,
        }];
        return;
    }
    let n = if total >= 2 * 1024 * 1024 {
        threads.clamp(1, 4) as i64
    } else {
        1
    };
    let chunk = (total + n - 1) / n;
    let mut segs = Vec::with_capacity(n as usize);
    for i in 0..n {
        let start = i * chunk;
        if start >= total {
            break;
        }
        let mut end = start + chunk - 1;
        if i == n - 1 || end > total - 1 {
            end = total - 1;
        }
        segs.push(Segment {
            start,
            end,
            downloaded: 0,
        });
    }
    it.segments = segs;
    it.recompute();
}

fn assemble(it: &Item) -> Result<(), String> {
    let _ = fs::remove_file(&it.file_path);
    let mut out = fs::File::create(&it.file_path).map_err(|e| e.to_string())?;
    for i in 0..it.segments.len() {
        let part = it.part_path(i);
        if let Ok(mut f) = fs::File::open(&part) {
            io::copy(&mut f, &mut out).map_err(|e| e.to_string())?;
        }
    }
    out.flush().map_err(|e| e.to_string())?;
    drop(out);
    for i in 0..it.segments.len() {
        let _ = fs::remove_file(it.part_path(i));
    }
    Ok(())
}

fn delete_files(it: &Item) {
    let _ = fs::remove_file(&it.file_path);
    for i in 0..it.segments.len() {
        let _ = fs::remove_file(it.part_path(i));
    }
}

struct State {
    items: HashMap<String, Item>,
    dir: PathBuf,
    index_path: PathBuf,
    active_id: String,
    cancel_tx: Option<watch::Sender<bool>>,
    pending_removal: HashSet<String>,
    threads: i32,
    closed: bool,
    running_tasks: usize,
}

pub struct Manager {
    st: Mutex<State>,
    idle_cv: Condvar,
}

impl Manager {
    pub fn new(dir: PathBuf) -> Result<Arc<Self>, String> {
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let index_path = dir.join("index.json");
        let mut items_map = HashMap::new();
        let mut threads = 2;
        if let Ok(raw) = fs::read(&index_path) {
            let (list, t) = decode_index(&raw);
            if t > 0 {
                threads = t.clamp(1, 4);
            }
            for mut it in list {
                if it.status == Status::Downloading {
                    it.status = Status::Paused;
                }
                sync_segments_from_disk(&mut it);
                it.recompute();
                items_map.insert(it.id.clone(), it);
            }
        }
        let mgr = Arc::new(Self {
            st: Mutex::new(State {
                items: items_map,
                dir,
                index_path,
                active_id: String::new(),
                cancel_tx: None,
                pending_removal: HashSet::new(),
                threads,
                closed: false,
                running_tasks: 0,
            }),
            idle_cv: Condvar::new(),
        });
        mgr.process_queue();
        Ok(mgr)
    }

    pub fn set_threads(&self, n: i32) {
        {
            let mut g = self.st.lock().unwrap_or_else(|e| e.into_inner());
            g.threads = n.clamp(1, 4);
        }
        self.persist();
    }

    pub fn threads(&self) -> i32 {
        self.st.lock().unwrap_or_else(|e| e.into_inner()).threads
    }

    pub fn list(&self) -> Vec<Item> {
        let g = self.st.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<Item> = g.items.values().cloned().collect();
        out.sort_by(|a, b| b.added_at.cmp(&a.added_at));
        out
    }

    pub fn completed_path(&self, id_or_item_id: &str) -> Option<String> {
        let g = self.st.lock().unwrap_or_else(|e| e.into_inner());
        for it in g.items.values() {
            if (it.item_id == id_or_item_id || it.id == id_or_item_id)
                && it.status == Status::Completed
                && Path::new(&it.file_path).is_file()
            {
                return Some(it.file_path.clone());
            }
        }
        None
    }

    pub fn enqueue(self: &Arc<Self>, mut it: Item) -> String {
        let id = {
            let mut g = self.st.lock().unwrap_or_else(|e| e.into_inner());
            if it.id.is_empty() {
                it.id = base36_id();
            }
            it.added_at = now_millis();
            it.status = Status::Queued;
            if it.container.is_empty() {
                it.container = "mkv".into();
            }
            it.file_path = g
                .dir
                .join(format!("{}.{}", safe_name(&file_base(&it)), it.container))
                .to_string_lossy()
                .to_string();
            let id = it.id.clone();
            g.items.insert(id.clone(), it);
            id
        };
        self.persist();
        self.process_queue();
        id
    }

    pub fn pause(&self, id: &str) {
        {
            let mut g = self.st.lock().unwrap_or_else(|e| e.into_inner());
            let Some(it) = g.items.get_mut(id) else {
                return;
            };
            it.status = Status::Paused;
            if g.active_id == id {
                if let Some(ref tx) = g.cancel_tx {
                    let _ = tx.send(true);
                }
            }
        }
        self.persist();
    }

    pub fn resume(self: &Arc<Self>, id: &str) {
        {
            let mut g = self.st.lock().unwrap_or_else(|e| e.into_inner());
            let Some(it) = g.items.get_mut(id) else {
                return;
            };
            if it.status == Status::Paused || it.status == Status::Failed {
                it.status = Status::Queued;
                it.error = None;
            }
        }
        self.persist();
        self.process_queue();
    }

    pub fn remove(&self, id: &str) {
        let removed_item = {
            let mut g = self.st.lock().unwrap_or_else(|e| e.into_inner());
            let is_active = g.active_id == id;
            let Some(it) = g.items.get_mut(id) else {
                return;
            };
            if is_active {
                it.status = Status::Canceled;
                g.pending_removal.insert(id.to_string());
                if let Some(ref tx) = g.cancel_tx {
                    let _ = tx.send(true);
                }
                return;
            }
            g.items.remove(id)
        };
        if let Some(it) = removed_item {
            delete_files(&it);
            self.persist();
        }
    }

    pub fn clear_completed(&self) -> usize {
        let removed = {
            let mut g = self.st.lock().unwrap_or_else(|e| e.into_inner());
            let before = g.items.len();
            g.items.retain(|_, it| it.status != Status::Completed);
            before - g.items.len()
        };
        if removed > 0 {
            self.persist();
        }
        removed
    }

    pub fn close(&self) {
        let mut g = self.st.lock().unwrap_or_else(|e| e.into_inner());
        if g.closed {
            return;
        }
        g.closed = true;
        if let Some(ref tx) = g.cancel_tx {
            let _ = tx.send(true);
        }
        while g.running_tasks > 0 {
            g = self.idle_cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
        drop(g);
        self.persist();
    }

    fn persist(&self) {
        let (path, bytes) = {
            let g = self.st.lock().unwrap_or_else(|e| e.into_inner());
            let list: Vec<Item> = g.items.values().cloned().collect();
            let b = serde_json::to_vec(&IndexFile {
                threads: g.threads,
                items: list,
            });
            (g.index_path.clone(), b)
        };
        if let Ok(b) = bytes {
            let tmp = path.with_extension("json.tmp");
            if fs::write(&tmp, &b).is_ok() {
                if fs::rename(&tmp, &path).is_err() {
                    let _ = fs::write(&path, &b);
                    let _ = fs::remove_file(&tmp);
                }
            }
        }
    }

    fn snapshot(&self, id: &str) -> Option<Item> {
        self.st
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .items
            .get(id)
            .cloned()
    }

    fn update_downloaded(&self, id: &str, index: usize, v: i64) {
        let mut g = self.st.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(it) = g.items.get_mut(id) {
            if let Some(seg) = it.segments.get_mut(index) {
                seg.downloaded = v;
                it.recompute();
            }
        }
    }

    fn process_queue(self: &Arc<Self>) {
        let next_job = {
            let mut g = self.st.lock().unwrap_or_else(|e| e.into_inner());
            if g.closed || !g.active_id.is_empty() {
                return;
            }
            let next_id = g
                .items
                .values()
                .filter(|it| it.status == Status::Queued)
                .min_by_key(|it| it.added_at)
                .map(|it| it.id.clone());
            let Some(id) = next_id else {
                return;
            };
            let (tx, rx) = watch::channel(false);
            g.active_id = id.clone();
            g.cancel_tx = Some(tx);
            if let Some(it) = g.items.get_mut(&id) {
                it.status = Status::Downloading;
                it.error = None;
            }
            g.running_tasks += 1;
            (id, rx)
        };

        let mgr = Arc::clone(self);
        let (id, cancel_rx) = next_job;
        lp_httpx::runtime().spawn(async move {
            mgr.run_one(id, cancel_rx).await;
        });
    }

    async fn run_one(self: Arc<Self>, id: String, cancel_rx: watch::Receiver<bool>) {
        let res = self.download_item(&id, cancel_rx).await;

        let removed_snapshot = {
            let mut g = self.st.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(it) = g.items.get_mut(&id) {
                match res {
                    Ok(()) => {
                        if it.total_bytes <= 0 {
                            it.total_bytes = it.segments.iter().map(|s| s.downloaded).sum();
                        }
                        it.status = Status::Completed;
                        it.recompute();
                    }
                    Err(msg) => {
                        if it.status == Status::Downloading {
                            it.status = Status::Failed;
                            it.error = Some(msg);
                        }
                    }
                }
            }
            g.active_id.clear();
            g.cancel_tx = None;
            let removing = g.pending_removal.remove(&id);
            let snap = if removing { g.items.remove(&id) } else { None };
            g.running_tasks = g.running_tasks.saturating_sub(1);
            if g.running_tasks == 0 {
                self.idle_cv.notify_all();
            }
            snap
        };

        if let Some(it) = removed_snapshot {
            delete_files(&it);
        }
        self.persist();
        self.process_queue();
    }

    async fn download_item(
        self: &Arc<Self>,
        id: &str,
        cancel_rx: watch::Receiver<bool>,
    ) -> Result<(), String> {
        let it = self.snapshot(id).ok_or_else(|| "任务不存在".to_string())?;
        if it.total_bytes <= 0 && it.segments.is_empty() {
            let (total, supports) = probe_url(&it.url, cancel_rx.clone()).await;
            let mut g = self.st.lock().unwrap_or_else(|e| e.into_inner());
            let threads = g.threads;
            if let Some(cur) = g.items.get_mut(id) {
                if total > 0 {
                    cur.total_bytes = total;
                }
                cur.supports_range = supports;
                build_segments(cur, threads);
            }
        } else {
            {
                let mut g = self.st.lock().unwrap_or_else(|e| e.into_inner());
                let threads = g.threads;
                if let Some(cur) = g.items.get_mut(id) {
                    if cur.segments.is_empty() {
                        build_segments(cur, threads);
                    }
                }
            }
            if let Some(mut cur) = self.snapshot(id) {
                sync_segments_from_disk(&mut cur);
                let mut g = self.st.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(dst) = g.items.get_mut(id) {
                    dst.segments = cur.segments;
                    dst.recompute();
                }
            }
        }

        let it = self.snapshot(id).ok_or_else(|| "任务不存在".to_string())?;
        let n = it.segments.len();
        if n == 0 {
            return Err("分不出可下载的区间".into());
        }

        let (seg_tx, seg_rx) = watch::channel(false);
        let first_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let mut handles = Vec::with_capacity(n);

        for idx in 0..n {
            let mgr = Arc::clone(self);
            let id_c = id.to_string();
            let crx = cancel_rx.clone();
            let srx = seg_rx.clone();
            let stx = seg_tx.clone();
            let ferr = Arc::clone(&first_err);
            let sflag = Arc::clone(&stop_flag);
            handles.push(tokio::spawn(async move {
                if let Err(e) = mgr.run_segment(&id_c, idx, crx, srx).await {
                    let mut g = ferr.lock().unwrap_or_else(|e| e.into_inner());
                    if g.is_none() {
                        *g = Some(e);
                    }
                    if !sflag.swap(true, Ordering::AcqRel) {
                        let _ = stx.send(true);
                    }
                }
            }));
        }

        for h in handles {
            let _ = h.await;
        }

        if let Some(err) = first_err.lock().unwrap_or_else(|e| e.into_inner()).take() {
            return Err(err);
        }

        let it = self.snapshot(id).ok_or_else(|| "任务不存在".to_string())?;
        tokio::task::spawn_blocking(move || assemble(&it))
            .await
            .map_err(|e| e.to_string())?
    }

    async fn run_segment(
        self: &Arc<Self>,
        id: &str,
        index: usize,
        mut cancel_rx: watch::Receiver<bool>,
        mut seg_rx: watch::Receiver<bool>,
    ) -> Result<(), String> {
        let it = self.snapshot(id).ok_or_else(|| "任务不存在".to_string())?;
        let seg = it
            .segments
            .get(index)
            .cloned()
            .ok_or_else(|| "分段越界".to_string())?;
        let part = it.part_path(index);

        let mut fails = 0u32;
        let mut rounds = 0u32;
        loop {
            let mut existing = fs::metadata(&part).map(|m| m.len() as i64).unwrap_or(0);
            if seg.end >= 0 && existing > seg.length() {
                existing = seg.length();
            }
            self.update_downloaded(id, index, existing);
            if seg.end >= 0 && existing >= seg.length() {
                return Ok(());
            }

            let (wrote, err_opt) = self
                .fetch_segment(
                    id,
                    index,
                    &it,
                    &seg,
                    &part,
                    existing,
                    cancel_rx.clone(),
                    seg_rx.clone(),
                )
                .await;
            let Some(err) = err_opt else {
                return Ok(());
            };
            if err.permanent {
                return Err(err.msg);
            }

            rounds += 1;
            if wrote > 0 {
                fails = 0;
            } else {
                fails += 1;
            }
            if fails >= MAX_SEGMENT_RETRIES || rounds >= MAX_SEGMENT_ROUNDS {
                return Err(err.msg);
            }

            if !it.supports_range {
                if Path::new(&part).exists() {
                    if let Ok(f) = OpenOptions::new().write(true).open(&part) {
                        if let Err(te) = f.set_len(0) {
                            return Err(te.to_string());
                        }
                    }
                }
                self.update_downloaded(id, index, 0);
            }

            tokio::select! {
                _ = wait_true(&mut cancel_rx) => return Err("已暂停".into()),
                _ = wait_true(&mut seg_rx) => return Err("已取消".into()),
                _ = tokio::time::sleep(retry_backoff(fails)) => {}
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn fetch_segment(
        self: &Arc<Self>,
        id: &str,
        index: usize,
        it: &Item,
        seg: &Segment,
        part: &str,
        existing: i64,
        mut cancel_rx: watch::Receiver<bool>,
        mut seg_rx: watch::Receiver<bool>,
    ) -> (i64, Option<SegErr>) {
        if *cancel_rx.borrow() {
            return (0, Some(SegErr::perm("已暂停")));
        }
        if *seg_rx.borrow() {
            return (0, Some(SegErr::perm("已取消")));
        }
        let client = lp_httpx::client_for_url(lp_httpx::Lane::Emby, &it.url);
        let mut req = client.get(&it.url);
        let mut range_sent = false;
        let range_nonzero = it.supports_range && (seg.start + existing > 0);
        if it.supports_range {
            if seg.end >= 0 {
                req = req.header(RANGE, format!("bytes={}-{}", seg.start + existing, seg.end));
                range_sent = true;
            } else if existing > 0 {
                req = req.header(RANGE, format!("bytes={existing}-"));
                range_sent = true;
            }
        }

        let resp = tokio::select! {
            _ = wait_true(&mut cancel_rx) => return (0, Some(SegErr::perm("已暂停"))),
            _ = wait_true(&mut seg_rx) => return (0, Some(SegErr::perm("已取消"))),
            r = req.send() => match r {
                Ok(resp) => resp,
                Err(e) => {
                    if e.is_timeout() {
                        return (0, Some(SegErr::retry("连接超时")));
                    }
                    return (0, Some(SegErr::retry("下载出错")));
                }
            }
        };

        let status = resp.status().as_u16();
        if status >= 400 {
            return (0, Some(status_err(status)));
        }
        if (range_nonzero || (range_sent && seg.end >= 0 && seg.start > 0)) && status != 206 {
            return (
                0,
                Some(SegErr::retry(format!(
                    "上游忽略 Range 请求(HTTP {status})，拒绝拼接防损坏"
                ))),
            );
        }

        let mut file = match OpenOptions::new().create(true).append(true).open(part) {
            Ok(f) => f,
            Err(e) => return (0, Some(SegErr::perm(e.to_string()))),
        };

        let mut resp = resp;
        let mut downloaded = existing;
        let mut wrote = 0i64;
        loop {
            if seg.end >= 0 && downloaded >= seg.length() {
                return (wrote, None);
            }
            let chunk_res = tokio::select! {
                _ = wait_true(&mut cancel_rx) => return (wrote, Some(SegErr::perm("已暂停"))),
                _ = wait_true(&mut seg_rx) => return (wrote, Some(SegErr::perm("已取消"))),
                c = resp.chunk() => c,
            };
            match chunk_res {
                Ok(Some(chunk)) => {
                    if !chunk.is_empty() {
                        let slice: &[u8] = if seg.end >= 0 {
                            let remain = (seg.length() - downloaded).max(0) as usize;
                            if remain == 0 {
                                return (wrote, None);
                            }
                            &chunk[..chunk.len().min(remain)]
                        } else {
                            &chunk
                        };
                        if let Err(e) = file.write_all(slice) {
                            return (wrote, Some(SegErr::perm(e.to_string())));
                        }
                        let n = slice.len() as i64;
                        downloaded += n;
                        wrote += n;
                        self.update_downloaded(id, index, downloaded);
                        if seg.end >= 0 && downloaded >= seg.length() {
                            return (wrote, None);
                        }
                    }
                }
                Ok(None) => {
                    if seg.end >= 0 && downloaded < seg.length() {
                        return (
                            wrote,
                            Some(SegErr::retry(format!(
                                "上游提前断流(还差 {} 字节)",
                                seg.length() - downloaded
                            ))),
                        );
                    }
                    return (wrote, None);
                }
                Err(e) => {
                    if e.is_timeout() {
                        return (wrote, Some(SegErr::retry("连接超时")));
                    }
                    return (wrote, Some(SegErr::retry("下载出错")));
                }
            }
        }
    }
}

async fn wait_true(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            return;
        }
    }
}

async fn probe_url(url: &str, mut cancel_rx: watch::Receiver<bool>) -> (i64, bool) {
    let client = lp_httpx::client_for_url(lp_httpx::Lane::Emby, url);
    let req = client.get(url).header(RANGE, "bytes=0-0");
    let resp = tokio::select! {
        _ = wait_true(&mut cancel_rx) => return (0, false),
        r = req.send() => match r {
            Ok(resp) => resp,
            Err(_) => return (0, false),
        }
    };
    if resp.status().as_u16() == 206 {
        if let Some(cr) = resp
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok())
        {
            if let Some((_, tail)) = cr.rsplit_once('/') {
                if let Ok(n) = tail.trim().parse::<i64>() {
                    return (n, true);
                }
            }
        }
    }
    let total = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    let supports = resp
        .headers()
        .get("accept-ranges")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_ascii_lowercase().contains("bytes"))
        .unwrap_or(false);
    (total, supports)
}
