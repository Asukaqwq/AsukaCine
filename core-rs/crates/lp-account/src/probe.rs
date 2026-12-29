//! 线路并发测速（对齐 core/account/probe.go）。

use std::time::{Duration, Instant};

use serde::Serialize;

use lp_bus::{BusError, E_INVALID, E_NOTFOUND};

const PROBE_TIMEOUT: Duration = Duration::from_secs(6);

#[derive(Debug, Clone, Serialize)]
pub struct LineProbe {
    pub index: usize,
    pub url: String,
    pub ms: Option<i64>,
}

fn line_urls(c: &lp_config::AppConfig, server_id: &str) -> Result<Vec<String>, BusError> {
    let Some(a) = c.find(server_id) else {
        return Err(BusError::new(
            E_NOTFOUND,
            format!("找不到该服务器: {server_id}"),
        ));
    };
    if a.lines.is_empty() {
        return Ok(vec![a.server.clone()]);
    }
    Ok(a.lines.iter().map(|l| l.url.clone()).collect())
}

pub async fn probe_one_async(url: String) -> Option<i64> {
    let target = format!("{}/System/Info/Public", url.trim_end_matches('/'));
    let client = lp_httpx::client_for_url(lp_httpx::Lane::Emby, &url);
    let t0 = Instant::now();
    let resp = client
        .get(&target)
        .timeout(PROBE_TIMEOUT)
        .header("User-Agent", lp_httpx::ua())
        .send()
        .await
        .ok()?;
    let code = resp.status().as_u16();
    if !(200..300).contains(&code) {
        return None;
    }
    Some(t0.elapsed().as_millis() as i64)
}

pub fn probe_one(url: &str) -> Option<i64> {
    lp_httpx::runtime().block_on(probe_one_async(url.to_string()))
}

pub fn probe_all(urls: Vec<String>) -> Vec<LineProbe> {
    lp_httpx::runtime().block_on(async move {
        let mut handles = Vec::with_capacity(urls.len());
        for (i, u) in urls.into_iter().enumerate() {
            handles.push(tokio::spawn(async move {
                let ms = probe_one_async(u.clone()).await;
                LineProbe {
                    index: i,
                    url: u,
                    ms,
                }
            }));
        }
        let mut out = Vec::with_capacity(handles.len());
        for h in handles {
            if let Ok(r) = h.await {
                out.push(r);
            }
        }
        out.sort_by_key(|p| p.index);
        out
    })
}

pub(crate) fn register_probe_commands() {
    lp_bus::register("account.probeLines", |_ctx, _seq, a| {
        let c = lp_config::current();
        let srv_id = crate::str_arg(&a, "server_id");
        let urls = line_urls(&c, &srv_id)?;
        Ok(serde_json::to_value(probe_all(urls)).unwrap())
    });

    lp_bus::register("account.probeLine", |_ctx, _seq, a| {
        let c = lp_config::current();
        let srv_id = crate::str_arg(&a, "server_id");
        let urls = line_urls(&c, &srv_id)?;
        let idx = crate::int_arg(&a, "index", -1);
        if idx < 0 || (idx as usize) >= urls.len() {
            return Err(BusError::new(
                E_INVALID,
                format!("线路下标越界: {idx}(共 {} 条)", urls.len()),
            ));
        }
        let i = idx as usize;
        let ms = probe_one(&urls[i]);
        Ok(serde_json::to_value(LineProbe {
            index: i,
            url: urls[i].clone(),
            ms,
        })
        .unwrap())
    });
}
