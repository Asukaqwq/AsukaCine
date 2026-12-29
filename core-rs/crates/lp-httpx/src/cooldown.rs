//! 跨通路共享的 Origin 429 冷却退避表（对齐 core/httpx/cooldown.go）。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use url::Url;

struct CooldownState {
    until: HashMap<String, Instant>,
    streak: HashMap<String, u32>,
}

static STATE: OnceLock<Mutex<CooldownState>> = OnceLock::new();

fn state() -> &'static Mutex<CooldownState> {
    STATE.get_or_init(|| {
        Mutex::new(CooldownState {
            until: HashMap::new(),
            streak: HashMap::new(),
        })
    })
}

pub fn origin_of(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    if let Ok(u) = Url::parse(s) {
        if let Some(host) = u.host_str() {
            let scheme = u.scheme().to_ascii_lowercase();
            let host = host.to_ascii_lowercase();
            return match u.port() {
                Some(p) => format!("{scheme}://{host}:{p}"),
                None => format!("{scheme}://{host}"),
            };
        }
    }
    s.trim_end_matches('/').to_ascii_lowercase()
}

fn clamp_cooldown(d: Duration) -> Duration {
    d.clamp(Duration::from_secs(5), Duration::from_secs(120))
}

pub fn parse_retry_after(header: &str, default_wait: Duration) -> Duration {
    let def = if default_wait.is_zero() {
        Duration::from_secs(15)
    } else {
        default_wait
    };
    let h = header.trim();
    if h.is_empty() {
        return def;
    }
    if let Ok(secs) = h.parse::<u64>() {
        if secs > 0 {
            return clamp_cooldown(Duration::from_secs(secs));
        }
    }
    if let Ok(target) = httpdate::parse_http_date(h) {
        if let Ok(rem) = target.duration_since(SystemTime::now()) {
            return clamp_cooldown(rem);
        }
    }
    def
}

pub fn record_cooldown(raw_url: &str, retry_after_header: &str, default_wait: Duration) -> Duration {
    let def = if default_wait.is_zero() {
        Duration::from_secs(15)
    } else {
        default_wait
    };
    let origin = origin_of(raw_url);
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    let streak = if !origin.is_empty() {
        let next = g.streak.get(&origin).copied().unwrap_or(0).saturating_add(1).min(6);
        g.streak.insert(origin.clone(), next);
        next
    } else {
        1
    };

    let wait = if !retry_after_header.trim().is_empty() {
        parse_retry_after(retry_after_header, def)
    } else {
        let shift = streak.saturating_sub(1);
        let exp = def.checked_mul(1u32 << shift).unwrap_or(Duration::from_secs(60)).min(Duration::from_secs(60));
        let half_ms = (exp.as_millis() / 2) as u64;
        let w = if half_ms > 0 {
            Duration::from_millis(half_ms + fastrand::u64(0..=half_ms))
        } else {
            exp
        };
        w.max(Duration::from_secs(5))
    };

    if !origin.is_empty() {
        let until = Instant::now() + wait;
        let replace = g.until.get(&origin).map(|prev| until > *prev).unwrap_or(true);
        if replace {
            g.until.insert(origin, until);
        }
    }
    wait
}

pub fn reset_cooldown_streak(raw_url: &str) {
    let origin = origin_of(raw_url);
    if origin.is_empty() {
        return;
    }
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.streak.remove(&origin);
}

pub fn cooldown_remaining(raw_url: &str) -> Duration {
    let origin = origin_of(raw_url);
    if origin.is_empty() {
        return Duration::ZERO;
    }
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(&until) = g.until.get(&origin) else {
        return Duration::ZERO;
    };
    let now = Instant::now();
    if until <= now {
        g.until.remove(&origin);
        Duration::ZERO
    } else {
        until - now
    }
}

pub fn clear_cooldown(raw_url: &str) {
    let origin = origin_of(raw_url);
    if origin.is_empty() {
        return;
    }
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.until.remove(&origin);
    g.streak.remove(&origin);
}
