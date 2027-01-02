//! watch_history.json 原子读写与跨服续播决策（对齐 core/history/store.go）。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::match_logic::{
    Candidate, Confidence, Fingerprint, Record, WriteSource, build_record_id,
    fingerprint_of_candidate, match_record_to_candidate, max_position_ticks, normalize_puk,
};

const PROGRESS_WRITE_INTERVAL_SECS: i64 = 10;

fn de_null_records<'de, D>(d: D) -> Result<Vec<Record>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<Vec<Record>>::deserialize(d)?.unwrap_or_default())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Document {
    #[serde(default = "d_schema")]
    pub schema_version: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default, deserialize_with = "de_null_records")]
    pub records: Vec<Record>,
}

fn d_schema() -> i64 {
    1
}

impl Default for Document {
    fn default() -> Self {
        Self {
            schema_version: 1,
            updated_at: 0,
            records: Vec::new(),
        }
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub struct Store {
    path: PathBuf,
    write_mu: Mutex<()>,
    last_write: Mutex<HashMap<String, i64>>,
    /// 按文件 (mtime, len) 自动失效的内存文档缓存，消除播放期与起播期高频全量 JSON 读盘。
    cache: RwLock<Option<(Option<(SystemTime, u64)>, Document)>>,
}

pub struct CaptureOpts {
    pub scope_key: String,
    pub candidate: Candidate,
    pub series_tmdb_id: Option<String>,
    pub position_ticks: i64,
    pub source: WriteSource,
    pub watched_threshold_percent: i64,
    pub increment_play_count: bool,
    pub force_played: Option<bool>,
    pub force: bool,
    pub source_ref: Option<Value>,
}

fn is_poisoned_canonical_key(ck: &str) -> bool {
    ck == "movie:tmdb:0"
        || ck.starts_with("series:tmdb:0:")
        || ck.starts_with("episode:tmdb:0:")
}

fn find_existing<'a>(records: &'a [Record], fp: &Fingerprint, item_id: &str) -> Option<&'a Record> {
    if !fp.canonical_key.is_empty() && !is_poisoned_canonical_key(&fp.canonical_key) {
        if let Some(r) = records.iter().find(|r| r.canonical_key == fp.canonical_key) {
            return Some(r);
        }
    }
    if let Some(r) = records
        .iter()
        .find(|r| r.last_emby_item_id.as_deref() == Some(item_id))
    {
        return Some(r);
    }
    let want_puk = fp.normalized_puk.as_deref()?;
    records
        .iter()
        .find(|r| normalize_puk(r.presentation_unique_key.as_deref()).as_deref() == Some(want_puk))
}

fn find_existing_refs<'a>(
    records: &[&'a Record],
    fp: &Fingerprint,
    item_id: &str,
) -> Option<&'a Record> {
    if !fp.canonical_key.is_empty() && !is_poisoned_canonical_key(&fp.canonical_key) {
        if let Some(&r) = records.iter().find(|r| r.canonical_key == fp.canonical_key) {
            return Some(r);
        }
    }
    if let Some(&r) = records
        .iter()
        .find(|r| r.last_emby_item_id.as_deref() == Some(item_id))
    {
        return Some(r);
    }
    let want_puk = fp.normalized_puk.as_deref()?;
    records
        .iter()
        .find(|r| normalize_puk(r.presentation_unique_key.as_deref()).as_deref() == Some(want_puk))
        .copied()
}

fn cross_server_ticks_in(
    records: &[Record],
    candidate: &Candidate,
    series_tmdb_id: Option<&str>,
    current_scope: &str,
) -> Option<i64> {
    let mut best = None;
    for rec in records {
        if rec.scope_key == current_scope || rec.played || rec.last_position_ticks <= 0 {
            continue;
        }
        if !match_record_to_candidate(rec, candidate, series_tmdb_id, true)
            .confidence
            .is_trusted()
        {
            continue;
        }
        let rt = candidate.run_time_ticks.or(rec.run_time_ticks);
        best = max_position_ticks(best, normalize_ticks(Some(rec.last_position_ticks), rt));
    }
    best
}

fn normalize_ticks(pos: Option<i64>, runtime: Option<i64>) -> Option<i64> {
    let mut v = pos?;
    if v <= 0 {
        return None;
    }
    if let Some(rt) = runtime {
        if rt > 0 && v > rt {
            v = rt;
        }
    }
    Some(v)
}

fn is_played(pos_ticks: i64, runtime_ticks: Option<i64>, threshold_pct: i64) -> bool {
    let Some(rt) = runtime_ticks else { return false };
    if rt <= 0 || threshold_pct <= 0 {
        return false;
    }
    (pos_ticks as f64) / (rt as f64) >= (threshold_pct as f64) / 100.0
}

impl Store {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            write_mu: Mutex::new(()),
            last_write: Mutex::new(HashMap::new()),
            cache: RwLock::new(None),
        }
    }

    pub fn default_store() -> Self {
        Self::new(lp_paths::history_file())
    }

    fn disk_stamp(&self) -> Option<(SystemTime, u64)> {
        let m = fs::metadata(&self.path).ok()?;
        Some((m.modified().ok()?, m.len()))
    }

    pub fn load_document_strict(&self) -> Result<Document, String> {
        let stamp = self.disk_stamp();
        if let Some((cached_stamp, ref doc)) =
            *self.cache.read().unwrap_or_else(|e| e.into_inner())
        {
            if cached_stamp == stamp {
                return Ok(doc.clone());
            }
        }
        let b = match fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let doc = Document::default();
                *self.cache.write().unwrap_or_else(|e| e.into_inner()) = Some((None, doc.clone()));
                return Ok(doc);
            }
            Err(e) => return Err(format!("读取观看历史失败: {e}")),
        };
        if b.is_empty() {
            let doc = Document::default();
            *self.cache.write().unwrap_or_else(|e| e.into_inner()) = Some((stamp, doc.clone()));
            return Ok(doc);
        }
        let doc = serde_json::from_slice::<Document>(&b).map_err(|e| {
            let bak = self.path.with_extension("json.corrupt");
            if !bak.exists() {
                let _ = fs::copy(&self.path, &bak);
            }
            format!("解析观看历史失败(已拒绝覆盖，备份至 {}): {e}", bak.display())
        })?;
        *self.cache.write().unwrap_or_else(|e| e.into_inner()) = Some((stamp, doc.clone()));
        Ok(doc)
    }

    pub fn load_document(&self) -> Document {
        self.load_document_strict().unwrap_or_default()
    }

    pub fn load_scope(&self, scope_key: &str) -> Vec<Record> {
        let mut out: Vec<Record> = self
            .load_document()
            .records
            .into_iter()
            .filter(|r| r.scope_key == scope_key)
            .collect();
        out.sort_by(|a, b| b.last_played_at.cmp(&a.last_played_at));
        out
    }

    pub fn load_all(&self) -> Vec<Record> {
        let mut out = self.load_document().records;
        out.sort_by(|a, b| b.last_played_at.cmp(&a.last_played_at));
        out
    }

    pub fn save_record(&self, rec: Record, replace_ids: &[String]) -> Result<(), String> {
        let _g = self.write_mu.lock().unwrap_or_else(|e| e.into_inner());
        let mut drop: HashSet<&str> = HashSet::new();
        drop.insert(&rec.record_id);
        for id in replace_ids {
            drop.insert(id.as_str());
        }
        let mut kept: Vec<Record> = self
            .load_document_strict()?
            .records
            .into_iter()
            .filter(|e| !drop.contains(e.record_id.as_str()))
            .collect();
        kept.push(rec);
        kept.sort_by(|a, b| b.last_played_at.cmp(&a.last_played_at));
        self.write_document(kept)
    }

    /// 批量原子保存多条观看记录（单次读盘 + 单次写盘 fsync，供恢复扫描批量收口）。
    pub fn save_records_batch(&self, recs: Vec<Record>) -> Result<(), String> {
        if recs.is_empty() {
            return Ok(());
        }
        let _g = self.write_mu.lock().unwrap_or_else(|e| e.into_inner());
        let mut drop: HashSet<String> = HashSet::with_capacity(recs.len());
        for r in &recs {
            drop.insert(r.record_id.clone());
        }
        let mut kept: Vec<Record> = self
            .load_document_strict()?
            .records
            .into_iter()
            .filter(|e| !drop.contains(&e.record_id))
            .collect();
        kept.extend(recs);
        kept.sort_by(|a, b| b.last_played_at.cmp(&a.last_played_at));
        self.write_document(kept)
    }

    pub fn delete_record(&self, record_id: &str) -> Result<(), String> {
        let _g = self.write_mu.lock().unwrap_or_else(|e| e.into_inner());
        self.last_write
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(record_id);
        let kept: Vec<Record> = self
            .load_document_strict()?
            .records
            .into_iter()
            .filter(|e| e.record_id != record_id)
            .collect();
        self.write_document(kept)
    }

    pub fn clear_all(&self) -> Result<(), String> {
        let _g = self.write_mu.lock().unwrap_or_else(|e| e.into_inner());
        self.last_write
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.write_document(Vec::new())
    }

    fn write_document(&self, records: Vec<Record>) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let doc = Document {
            schema_version: 1,
            updated_at: now_ms(),
            records,
        };
        let mut b = serde_json::to_vec_pretty(&doc).map_err(|e| e.to_string())?;
        b.push(b'\n');
        let tmp = self
            .path
            .with_extension(format!("json.tmp.{}.{}", std::process::id(), now_ms()));
        {
            use std::io::Write;
            let mut f = fs::File::create(&tmp).map_err(|e| e.to_string())?;
            f.write_all(&b).map_err(|e| e.to_string())?;
            let _ = f.sync_all();
        }
        fs::rename(&tmp, &self.path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            e.to_string()
        })?;
        let stamp = self.disk_stamp();
        *self.cache.write().unwrap_or_else(|e| e.into_inner()) = Some((stamp, doc));
        Ok(())
    }

    pub fn resolve_resume_ticks(
        &self,
        scope_key: &str,
        candidate: &Candidate,
        series_tmdb_id: Option<&str>,
        remote_ticks: Option<i64>,
        remote_played: bool,
        cross_server: bool,
    ) -> Option<i64> {
        if remote_played {
            return None;
        }
        let norm_remote = normalize_ticks(remote_ticks, candidate.run_time_ticks);
        let fp = fingerprint_of_candidate(candidate, series_tmdb_id)?;
        let all = self.load_document().records;
        let scoped: Vec<&Record> = all.iter().filter(|r| r.scope_key == scope_key).collect();
        let existing = find_existing_refs(&scoped, &fp, &candidate.id);
        if existing.map(|e| e.played).unwrap_or(false) {
            return norm_remote;
        }
        let mut best = norm_remote;
        if let Some(ex) = existing {
            let rt = candidate.run_time_ticks.or(ex.run_time_ticks);
            best = max_position_ticks(best, normalize_ticks(Some(ex.last_position_ticks), rt));
        }
        if cross_server {
            best = max_position_ticks(
                best,
                cross_server_ticks_in(&all, candidate, series_tmdb_id, scope_key),
            );
        }
        best
    }

    fn should_persist(&self, record_id: &str) -> bool {
        let g = self.last_write.lock().unwrap_or_else(|e| e.into_inner());
        match g.get(record_id) {
            None => true,
            Some(&at) => (now_ms() - at) / 1000 >= PROGRESS_WRITE_INTERVAL_SECS,
        }
    }

    pub fn capture(&self, o: CaptureOpts) -> Option<Record> {
        let fp = fingerprint_of_candidate(&o.candidate, o.series_tmdb_id.as_deref())?;
        let record_id = build_record_id(&o.scope_key, fp.media_kind, &fp.canonical_key);

        // 节流前置：在写盘间隔窗口内优先从内存缓存返回，避免播放期每几秒全量读盘反序列化
        if !o.force && !o.increment_play_count && !self.should_persist(&record_id) {
            let cached = self
                .cache
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .and_then(|(_, doc)| doc.records.iter().find(|r| r.record_id == record_id).cloned());
            if let Some(ex) = cached {
                return Some(ex);
            }
        }

        let records = self.load_scope(&o.scope_key);
        let existing = find_existing(&records, &fp, &o.candidate.id).cloned();

        if !o.force && existing.is_some() && !o.increment_play_count && !self.should_persist(&record_id) {
            return existing;
        }

        let now = now_ms();
        let hi = o.candidate.run_time_ticks.unwrap_or(o.position_ticks).max(0);
        let pos = o.position_ticks.clamp(0, hi);
        let played = o.force_played.unwrap_or_else(|| {
            is_played(pos, o.candidate.run_time_ticks, o.watched_threshold_percent)
        });

        let mut play_count = existing.as_ref().map(|e| e.play_count).unwrap_or(0);
        if o.increment_play_count || existing.is_none() {
            play_count += 1;
        }
        let first_at = existing
            .as_ref()
            .map(|e| e.effective_first_played_at())
            .unwrap_or(now);

        let rec = Record {
            record_id: record_id.clone(),
            scope_key: o.scope_key,
            media_kind: fp.media_kind,
            canonical_key: fp.canonical_key,
            tmdb_id: fp.tmdb_id,
            series_tmdb_id: fp.series_tmdb_id,
            title: o.candidate.name,
            series_title: o.candidate.series_name,
            season_number: o.candidate.season_no,
            episode_number: o.candidate.episode_no,
            year: o.candidate.year,
            last_position_ticks: pos,
            run_time_ticks: o.candidate.run_time_ticks,
            played,
            play_count,
            last_played_at: now,
            first_played_at: Some(first_at),
            last_emby_item_id: Some(o.candidate.id),
            match_confidence: existing
                .as_ref()
                .map(|e| e.match_confidence)
                .unwrap_or(Confidence::None),
            restored_at: existing.as_ref().and_then(|e| e.restored_at),
            last_write_source: o.source,
            presentation_unique_key: o.candidate.presentation_unique_key,
            media_path: o.candidate.path,
            source_ref: o
                .source_ref
                .or_else(|| existing.as_ref().and_then(|e| e.source_ref.clone())),
        };

        let mut replaced = Vec::new();
        if let Some(ref ex) = existing {
            if ex.record_id != rec.record_id {
                replaced.push(ex.record_id.clone());
            }
        }
        if self.save_record(rec.clone(), &replaced).is_err() {
            return None;
        }
        {
            let mut lw = self.last_write.lock().unwrap_or_else(|e| e.into_inner());
            lw.insert(record_id, now);
            for old in &replaced {
                lw.remove(old);
            }
        }
        Some(rec)
    }

    pub fn record_writeback_result(
        &self,
        mut target: Record,
        played: bool,
        position_ticks: i64,
    ) -> Result<(), String> {
        let was_played = target.played;
        target.played = played || was_played;
        if position_ticks > target.last_position_ticks && !was_played {
            target.last_position_ticks = position_ticks;
        }
        self.save_record(target, &[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupt_history_refuses_overwrite_and_creates_backup() {
        let dir = std::env::temp_dir().join(format!("lp_hist_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("watch_history.json");
        fs::write(&path, b"{ broken json").unwrap();

        let store = Store::new(path.clone());
        assert!(store.load_document_strict().is_err());
        assert!(store.delete_record("r1").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{ broken json");
        assert!(path.with_extension("json.corrupt").exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
