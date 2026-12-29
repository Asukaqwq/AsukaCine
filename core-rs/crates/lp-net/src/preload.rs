//! 详情页预热（头 32MB 走本地代理落盘 + 尾 2MB 直连热 MKV cues，对齐 core/net/preload）。

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;

pub const DEFAULT_HEAD_BYTES: i64 = 32 * 1024 * 1024;
pub const DEFAULT_TAIL_BYTES: i64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, Default, Serialize)]
pub struct PreloadStats {
    pub head_bytes: i64,
    pub tail_bytes: i64,
    pub canceled: bool,
}

struct Job {
    cancel: Arc<AtomicBool>,
    got: Arc<AtomicI64>,
    item: String,
}

pub struct Preloader {
    cur: Mutex<Job>,
}

impl Preloader {
    pub fn new() -> Self {
        Self {
            cur: Mutex::new(Job {
                cancel: Arc::new(AtomicBool::new(false)),
                got: Arc::new(AtomicI64::new(0)),
                item: String::new(),
            }),
        }
    }

    pub fn cancel(&self) {
        if let Ok(g) = self.cur.lock() {
            g.cancel.store(true, Ordering::Release);
        }
    }

    pub fn current(&self) -> String {
        self.cur
            .lock()
            .map(|g| g.item.clone())
            .unwrap_or_default()
    }

    pub fn bytes(&self) -> i64 {
        self.cur
            .lock()
            .map(|g| g.got.load(Ordering::Relaxed))
            .unwrap_or(0)
    }

    fn begin(&self, item: &str) -> (Arc<AtomicBool>, Arc<AtomicI64>) {
        let mut g = self.cur.lock().unwrap_or_else(|e| e.into_inner());
        g.cancel.store(true, Ordering::Release);
        let cancel = Arc::new(AtomicBool::new(false));
        let got = Arc::new(AtomicI64::new(0));
        *g = Job {
            cancel: Arc::clone(&cancel),
            got: Arc::clone(&got),
            item: item.to_string(),
        };
        (cancel, got)
    }

    pub fn warm(
        &self,
        item_id: &str,
        head_url: &str,
        head: i64,
        tail_url: &str,
        tail: i64,
    ) -> PreloadStats {
        let (cancel, got) = self.begin(item_id);
        let head_u = head_url.to_string();
        let tail_u = tail_url.to_string();
        lp_httpx::runtime().block_on(async move {
            let mut st = PreloadStats::default();
            if head > 0 && !head_u.is_empty() {
                st.head_bytes =
                    pull(&head_u, &format!("bytes=0-{}", head - 1), head, &cancel, &got).await;
            }
            if tail > 0 && !tail_u.is_empty() && !cancel.load(Ordering::Acquire) {
                st.tail_bytes = pull(&tail_u, &format!("bytes=-{tail}"), tail, &cancel, &got).await;
            }
            st.canceled = cancel.load(Ordering::Acquire);
            st
        })
    }
}

impl Default for Preloader {
    fn default() -> Self {
        Self::new()
    }
}

async fn pull(
    url: &str,
    range: &str,
    limit: i64,
    cancel: &AtomicBool,
    got: &AtomicI64,
) -> i64 {
    let client = lp_httpx::client_for_url(lp_httpx::Lane::Preload, url);
    let Ok(mut resp) = client.get(url).header("Range", range).send().await else {
        return 0;
    };
    if !resp.status().is_success() {
        return 0;
    }
    let mut n = 0i64;
    while n < limit {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        match resp.chunk().await {
            Ok(Some(c)) => {
                let len = c.len() as i64;
                n += len;
                got.fetch_add(len, Ordering::Relaxed);
            }
            _ => break,
        }
    }
    n
}
