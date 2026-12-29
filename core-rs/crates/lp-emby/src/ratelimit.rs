//! 单 origin 主动并发限流 + 70ms 节拍 + 全局共享 429 冷却（对齐 core/emby/ratelimit.go）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::sync::Semaphore;

use crate::httperr::EmbyError;

const MAX_ORIGIN_CONCURRENCY: usize = 3;
const DEFAULT_ORIGIN_PACE: Duration = Duration::from_millis(70);

struct OriginGate {
    sem: Arc<Semaphore>,
    next: Mutex<Instant>,
}

static GATES: OnceLock<Mutex<HashMap<String, Arc<OriginGate>>>> = OnceLock::new();

fn gate_for(server: &str) -> Arc<OriginGate> {
    let origin = lp_httpx::cooldown::origin_of(server);
    let key = if origin.is_empty() {
        server.to_string()
    } else {
        origin
    };
    let mut g = GATES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    g.entry(key)
        .or_insert_with(|| {
            Arc::new(OriginGate {
                sem: Arc::new(Semaphore::new(MAX_ORIGIN_CONCURRENCY)),
                next: Mutex::new(Instant::now()),
            })
        })
        .clone()
}

pub fn record_rate_limit(server: &str, retry_after: &str) -> Duration {
    lp_httpx::cooldown::record_cooldown(server, retry_after, Duration::from_secs(15))
}

pub fn rate_limit_remaining(server: &str) -> Duration {
    lp_httpx::cooldown::cooldown_remaining(server)
}

pub fn is_rate_limited(server: &str) -> bool {
    rate_limit_remaining(server) > Duration::ZERO
}

pub fn cooldown_err(rem: Duration) -> EmbyError {
    let secs = rem.as_secs_f64().ceil().max(1.0) as i64;
    EmbyError::status_msg(
        429,
        "请求",
        format!("服务器请求过于频繁（HTTP 429 限流），已暂停后台请求，请 {secs} 秒后重试"),
    )
}

pub fn rate_limit_err(server: &str, retry_after: &str) -> EmbyError {
    cooldown_err(record_rate_limit(server, retry_after))
}

pub async fn acquire_gate(server: &str) -> Result<tokio::sync::OwnedSemaphorePermit, EmbyError> {
    let rem = rate_limit_remaining(server);
    if rem > Duration::ZERO {
        return Err(cooldown_err(rem));
    }
    let gate = gate_for(server);
    let permit = gate
        .sem
        .clone()
        .acquire_owned()
        .await
        .map_err(|e| EmbyError::Network(e.to_string()))?;

    let rem = rate_limit_remaining(server);
    if rem > Duration::ZERO {
        drop(permit);
        return Err(cooldown_err(rem));
    }

    let wait = {
        let mut next = gate.next.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if now < *next {
            let w = *next - now;
            *next += DEFAULT_ORIGIN_PACE;
            w
        } else {
            *next = now + DEFAULT_ORIGIN_PACE;
            Duration::ZERO
        }
    };
    if wait > Duration::ZERO {
        tokio::time::sleep(wait).await;
        let rem = rate_limit_remaining(server);
        if rem > Duration::ZERO {
            drop(permit);
            return Err(cooldown_err(rem));
        }
    }
    Ok(permit)
}
