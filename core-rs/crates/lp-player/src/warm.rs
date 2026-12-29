//! 详情页预热、共享本地预取代理与 HLS 转发代理复用（对齐 core/player/warm.go）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};

use lp_bus::{BusError, E_INVALID};
use lp_config::Prefs;
use lp_net::hlsproxy::{self, HlsHandle};
use lp_net::prefetch::{self, PrefetchHandle, ResignWithHeadersFn};
use lp_net::preload::{DEFAULT_TAIL_BYTES, Preloader};

use crate::load::get_play_url;
use crate::prefs_cmds::session_from;

enum ProxyHolder {
    Prefetch(Arc<PrefetchHandle>),
    Hls(Arc<HlsHandle>),
}

impl ProxyHolder {
    fn close(&self) {
        match self {
            ProxyHolder::Prefetch(h) => h.close(),
            ProxyHolder::Hls(h) => h.close(),
        }
    }
}

struct ProxyState {
    seq_gen: u64,
    shared_prefetch: Option<Arc<PrefetchHandle>>,
    shared_hls: Option<Arc<HlsHandle>>,
}

static PRELOADER: OnceLock<Preloader> = OnceLock::new();
static WARM_MU: OnceLock<Mutex<()>> = OnceLock::new();
static WARM_CANCEL: OnceLock<Mutex<Option<Arc<AtomicBool>>>> = OnceLock::new();
static PROXY_STATE: OnceLock<Mutex<ProxyState>> = OnceLock::new();

pub(crate) fn preloader() -> &'static Preloader {
    PRELOADER.get_or_init(Preloader::new)
}

fn proxy_state() -> &'static Mutex<ProxyState> {
    PROXY_STATE.get_or_init(|| {
        Mutex::new(ProxyState {
            seq_gen: 0,
            shared_prefetch: None,
            shared_hls: None,
        })
    })
}

pub fn cancel_warm_task() {
    let prev = WARM_CANCEL
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(flag) = prev {
        flag.store(true, Ordering::Release);
    }
    preloader().cancel();
}

pub fn current_proxy() -> Option<Arc<PrefetchHandle>> {
    proxy_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .shared_prefetch
        .clone()
}

pub fn proxy_for(upstream_url: &str, p: &Prefs, read_ahead: bool) -> Option<Arc<PrefetchHandle>> {
    let seq_gen = {
        let g = proxy_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref h) = g.shared_prefetch {
            if h.upstream() == upstream_url {
                return Some(Arc::clone(h));
            }
        }
        g.seq_gen
    };

    let res = if read_ahead {
        prefetch::start(
            upstream_url,
            p.prefetch_threads.max(2) as usize,
            p.prefetch_cache_bytes,
            None,
        )
    } else {
        prefetch::start_passthrough(upstream_url, p.prefetch_cache_bytes, None)
    };
    let h = match res {
        Ok(h) => Arc::new(h),
        Err(e) => {
            lp_bus::logf("warn", &format!("本地代理起不来,回退直连: {e}"));
            return None;
        }
    };

    let mut to_close: Vec<ProxyHolder> = Vec::new();
    {
        let mut g = proxy_state().lock().unwrap_or_else(|e| e.into_inner());
        if g.seq_gen != seq_gen {
            if let Some(ref cur) = g.shared_prefetch {
                if cur.upstream() == upstream_url {
                    let winner = Arc::clone(cur);
                    drop(g);
                    h.close();
                    return Some(winner);
                }
            }
            if g.shared_prefetch.is_none() && g.shared_hls.is_none() {
                drop(g);
                h.close();
                return None;
            }
        }
        if let Some(old_hls) = g.shared_hls.take() {
            to_close.push(ProxyHolder::Hls(old_hls));
        }
        if let Some(old_pf) = g.shared_prefetch.take() {
            to_close.push(ProxyHolder::Prefetch(old_pf));
        }
        g.shared_prefetch = Some(Arc::clone(&h));
        g.seq_gen += 1;
    }
    for old in to_close {
        old.close();
    }
    Some(h)
}

pub fn start_source_prefetch(
    upstream_url: &str,
    p: &Prefs,
    ua: &str,
    headers: HashMap<String, String>,
    on_invalid: Option<ResignWithHeadersFn>,
) -> Option<Arc<PrefetchHandle>> {
    let threads = p.prefetch_threads.clamp(3, 4) as usize;
    match prefetch::start_with_headers(
        upstream_url,
        threads,
        p.prefetch_cache_bytes,
        ua,
        headers,
        on_invalid,
    ) {
        Ok(h) => Some(Arc::new(h)),
        Err(e) => {
            lp_bus::logf("warn", &format!("网盘多线程代理起不来,回退直连: {e}"));
            None
        }
    }
}

pub fn start_hls_proxy(
    upstream_url: &str,
    ua: &str,
    headers: HashMap<String, String>,
) -> Option<Arc<HlsHandle>> {
    match hlsproxy::start(upstream_url, ua, headers) {
        Ok(h) => Some(Arc::new(h)),
        Err(e) => {
            lp_bus::logf("warn", &format!("本地 HLS 代理起不来,回退直连: {e}"));
            None
        }
    }
}

pub fn swap_proxies(
    next_prefetch: Option<Arc<PrefetchHandle>>,
    next_hls: Option<Arc<HlsHandle>>,
) {
    let mut olds: Vec<ProxyHolder> = Vec::new();
    {
        let mut g = proxy_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = g.shared_prefetch.take() {
            let same = next_prefetch
                .as_ref()
                .map(|n| Arc::ptr_eq(&old, n))
                .unwrap_or(false);
            if !same {
                olds.push(ProxyHolder::Prefetch(old));
            }
        }
        if let Some(old) = g.shared_hls.take() {
            let same = next_hls
                .as_ref()
                .map(|n| Arc::ptr_eq(&old, n))
                .unwrap_or(false);
            if !same {
                olds.push(ProxyHolder::Hls(old));
            }
        }
        g.shared_prefetch = next_prefetch;
        g.shared_hls = next_hls;
        g.seq_gen += 1;
    }
    if !olds.is_empty() {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            for old in olds {
                old.close();
            }
        });
    }
}

pub fn close_shared_proxy() {
    let mut to_close: Vec<ProxyHolder> = Vec::new();
    {
        let mut g = proxy_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pf) = g.shared_prefetch.take() {
            to_close.push(ProxyHolder::Prefetch(pf));
        }
        if let Some(hls) = g.shared_hls.take() {
            to_close.push(ProxyHolder::Hls(hls));
        }
        g.seq_gen += 1;
    }
    for old in to_close {
        old.close();
    }
}

pub fn local_source() -> (String, Vec<[f64; 2]>, &'static str) {
    let p = get_play_url();
    if p.is_empty() {
        return (String::new(), Vec::new(), "none");
    }
    if let Some(h) = current_proxy() {
        if p == h.url {
            return (h.cached_url.clone(), h.cached_spans(), "proxy");
        }
    }
    if !p.contains("://") {
        return (p, vec![[0.0, 1.0]], "file");
    }
    (String::new(), Vec::new(), "none")
}

pub fn cached_spans() -> Vec<[f64; 2]> {
    local_source().1
}

pub fn cached_kind() -> &'static str {
    local_source().2
}

pub fn register_warm_commands() {
    lp_bus::register("prefs.preloadItem", |_ctx, _seq, a| {
        let item_id = a
            .get("item_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if item_id.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 item_id"));
        }
        let p = lp_config::current().prefs_of();
        if !p.preload_enabled {
            return Ok(json!({"skipped": "预加载已关闭"}));
        }
        let s = session_from(&a)?;
        if lp_emby::ratelimit::is_rate_limited(&s.server) {
            cancel_warm_task();
            return Ok(json!({"skipped": "服务器限流冷却中"}));
        }
        let ms_id = a
            .get("media_source_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();

        cancel_warm_task();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        *WARM_CANCEL
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&cancel_flag));

        let item_ret = item_id.clone();
        std::thread::spawn(move || {
            let _g = WARM_MU
                .get_or_init(|| Mutex::new(()))
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if cancel_flag.load(Ordering::Acquire) {
                return;
            }
            let target = match lp_emby::shared().resolve_stream(&s, &item_id, &ms_id, &p.version_regex)
            {
                Ok(t) => t,
                Err(e) => {
                    lp_bus::logf("info", &format!("预热取流失败(不影响详情页): {e}"));
                    return;
                }
            };
            if cancel_flag.load(Ordering::Acquire) {
                return;
            }
            let mut head_url = target.url.clone();
            if target.play_method == "DirectStream" {
                if let Some(h) = proxy_for(&target.url, &p, true) {
                    head_url = h.url.clone();
                }
            }
            let st = preloader().warm(
                &item_id,
                &head_url,
                p.preload_head_mb << 20,
                &target.url,
                DEFAULT_TAIL_BYTES,
            );
            lp_bus::logf(
                "info",
                &format!(
                    "预热完成 item={} 头 {} KB 尾 {} KB 取消={}",
                    item_id,
                    st.head_bytes >> 10,
                    st.tail_bytes >> 10,
                    st.canceled
                ),
            );
            lp_bus::emit(
                "preload.done",
                &json!({
                    "item_id": item_id,
                    "head_bytes": st.head_bytes,
                    "tail_bytes": st.tail_bytes,
                    "canceled": st.canceled,
                }),
                "",
            );
        });
        Ok(json!({"started": item_ret}))
    });

    lp_bus::register("prefs.preloadCancel", |_ctx, _seq, _a| {
        cancel_warm_task();
        Ok(json!({"canceled": true}))
    });
}
