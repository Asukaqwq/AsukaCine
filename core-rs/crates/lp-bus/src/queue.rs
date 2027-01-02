//! 分级背压事件队列（对齐 core/bus/queue.go 与 SPEC §5.2 / §5.11）。

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

pub const QUEUE_CAP: usize = 1024;

static START_MONO: OnceLock<Instant> = OnceLock::new();

/// 进程内单调毫秒时钟（非墙钟，对齐 SPEC §5.2）。
pub fn mono_millis() -> i64 {
    START_MONO
        .get_or_init(Instant::now)
        .elapsed()
        .as_millis() as i64
}

#[derive(Debug, Clone, Serialize)]
pub struct ErrObj {
    pub code: String,
    pub msg: String,
    pub retryable: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Event {
    pub t: &'static str,
    pub seq: i64,
    pub ts: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Box<serde_json::value::RawValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub err: Option<ErrObj>,
    #[serde(skip_serializing_if = "is_zero_u64")]
    pub dropped: u64,
    #[serde(skip)]
    pub merge_key: Option<String>,
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EvClass {
    NeverDrop,
    Merge,
    Droppable,
}

fn class_of(ev: &Event) -> EvClass {
    if ev.t != "event" {
        return EvClass::NeverDrop;
    }
    match ev.name.as_deref() {
        Some("log") => EvClass::Droppable,
        Some("player.status" | "prefetch.stats" | "download.progress") => EvClass::Merge,
        _ => EvClass::NeverDrop,
    }
}

struct QueueInner {
    buf: VecDeque<Event>,
    closed: bool,
    dropped_logs: u64,
    last_pop: Instant,
    stalled: bool,
}

pub struct EventQueue {
    inner: Mutex<QueueInner>,
    not_empty: Condvar,
    not_full: Condvar,
    stall_wake: Condvar,
}

impl EventQueue {
    pub fn new() -> Arc<Self> {
        let q = Arc::new(Self {
            inner: Mutex::new(QueueInner {
                buf: VecDeque::with_capacity(64),
                closed: false,
                dropped_logs: 0,
                last_pop: Instant::now(),
                stalled: false,
            }),
            not_empty: Condvar::new(),
            not_full: Condvar::new(),
            stall_wake: Condvar::new(),
        });
        let q_watch = Arc::clone(&q);
        let _ = std::thread::Builder::new()
            .name("lp-bus-stall".into())
            .spawn(move || q_watch.watch_stall());
        q
    }

    pub fn push(&self, mut ev: Event) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.closed {
            return;
        }
        ev.ts = mono_millis();

        match class_of(&ev) {
            EvClass::Merge => {
                if let Some(ref key) = ev.merge_key {
                    if !key.is_empty() {
                        for old in g.buf.iter_mut() {
                            if old.merge_key.as_deref() == Some(key.as_str()) {
                                *old = ev;
                                return;
                            }
                        }
                    }
                }
                // 队列已满且未命中旧 key 时严守 QUEUE_CAP 有界内存契约，拒绝无界膨胀
                if g.buf.len() >= QUEUE_CAP {
                    return;
                }
            }
            EvClass::Droppable => {
                if g.buf.len() >= QUEUE_CAP {
                    g.dropped_logs += 1;
                    return;
                }
                if g.dropped_logs > 0 {
                    ev.dropped = g.dropped_logs;
                    g.dropped_logs = 0;
                }
            }
            EvClass::NeverDrop => {
                while g.buf.len() >= QUEUE_CAP && !g.closed {
                    g = self.not_full.wait(g).unwrap_or_else(|e| e.into_inner());
                }
                if g.closed {
                    return;
                }
            }
        }

        let was_empty = g.buf.is_empty();
        g.buf.push_back(ev);
        self.not_empty.notify_one();
        if was_empty {
            self.stall_wake.notify_one();
        }
    }

    pub fn pop(&self, timeout_ms: i32) -> Option<Event> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.buf.is_empty() && !g.closed {
            if timeout_ms == 0 {
                return None;
            }
            if timeout_ms > 0 {
                let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
                while g.buf.is_empty() && !g.closed {
                    let now = Instant::now();
                    if now >= deadline {
                        break;
                    }
                    let (ng, _) = self
                        .not_empty
                        .wait_timeout(g, deadline - now)
                        .unwrap_or_else(|e| e.into_inner());
                    g = ng;
                }
            } else {
                while g.buf.is_empty() && !g.closed {
                    g = self.not_empty.wait(g).unwrap_or_else(|e| e.into_inner());
                }
            }
        }

        let ev = g.buf.pop_front()?;
        g.last_pop = Instant::now();
        g.stalled = false;
        self.not_full.notify_one();
        Some(ev)
    }

    pub fn close(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.closed {
            return;
        }
        g.closed = true;
        g.buf.push_back(Event {
            t: "eof",
            seq: 0,
            ts: mono_millis(),
            name: None,
            ok: None,
            data: None,
            err: None,
            dropped: 0,
            merge_key: None,
        });
        self.not_empty.notify_all();
        self.not_full.notify_all();
        self.stall_wake.notify_all();
    }

    pub fn stats(&self) -> Value {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        serde_json::json!({
            "len": g.buf.len(),
            "cap": QUEUE_CAP,
            "droppedLogs": g.dropped_logs,
            "stalled": g.stalled,
            "sinceLastPop": g.last_pop.elapsed().as_millis() as i64,
        })
    }

    fn watch_stall(&self) {
        let stall_after = Duration::from_secs(5);
        let tick = Duration::from_secs(1);
        loop {
            {
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                while g.buf.is_empty() && !g.closed {
                    g = self.stall_wake.wait(g).unwrap_or_else(|e| e.into_inner());
                }
                if g.closed {
                    return;
                }
            }
            loop {
                std::thread::sleep(tick);
                let warn_len = {
                    let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if g.closed {
                        return;
                    }
                    if g.buf.is_empty() {
                        break;
                    }
                    if g.last_pop.elapsed() > stall_after && !g.stalled {
                        g.stalled = true;
                        Some(g.buf.len())
                    } else {
                        None
                    }
                };
                if let Some(n) = warn_len {
                    crate::logf(
                        "warn",
                        &format!(
                            "事件队列停滞:{n} 条积压,已 {}s 没有被取过 —— UI 的事件线程被堵住了",
                            stall_after.as_secs()
                        ),
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_events_with_distinct_keys_respect_queue_cap() {
        let q = EventQueue::new();
        for i in 0..(QUEUE_CAP + 200) {
            q.push(Event {
                t: "event",
                seq: 0,
                ts: 0,
                name: Some("download.progress".into()),
                ok: None,
                data: None,
                err: None,
                dropped: 0,
                merge_key: Some(format!("dl-{i}")),
            });
        }
        let len = q.stats()["len"].as_u64().unwrap() as usize;
        assert!(len <= QUEUE_CAP, "queue length {len} exceeded cap {QUEUE_CAP}");
        q.close();
    }
}
