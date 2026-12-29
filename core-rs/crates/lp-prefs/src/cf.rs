//! CF 线路优选反代生命周期管理与持久化恢复（对齐 core/prefs/cf.go）。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use serde_json::{Value, json};

use lp_bus::{BusError, E_INVALID, E_NETWORK};
use lp_config::{Account, norm_line_url};
use lp_net::cf::{self, CfHandle};

static CF_PROXIES: OnceLock<Mutex<HashMap<String, CfHandle>>> = OnceLock::new();

fn proxies_lock() -> &'static Mutex<HashMap<String, CfHandle>> {
    CF_PROXIES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn line_belongs_to(acc: &Account, line_url: &str) -> bool {
    let want = norm_line_url(line_url);
    acc.lines.iter().any(|l| norm_line_url(&l.url) == want)
}

fn bind_proxy(line_url: &str, ip: &str, allow_insecure: bool) -> Result<CfHandle, String> {
    let (scheme, host, port) = cf::split_upstream(line_url);
    let h = cf::start_proxy(&scheme, &host, port, ip, allow_insecure)?;
    cf::bind(line_url, &cf::local_base(line_url, h.port));
    Ok(h)
}

fn unbind_proxy_locked(map: &mut HashMap<String, CfHandle>, line_url: &str) -> bool {
    cf::unbind(line_url);
    if let Some(h) = map.remove(line_url) {
        h.close();
        true
    } else {
        false
    }
}

fn persist_cf_pin(line: &str, ip: &str) {
    let mut c = lp_config::current();
    let mut p = c.prefs_of();
    if ip.is_empty() {
        p.cf_pinned_lines.remove(line);
    } else {
        p.cf_pinned_lines.insert(line.to_string(), ip.to_string());
    }
    if c.set_prefs(p).is_ok() {
        let _ = c.save();
    }
}

pub fn restore_saved_cf_proxies() {
    let c = lp_config::current();
    let p = c.prefs_of();
    if p.cf_pinned_lines.is_empty() {
        return;
    }
    let mut g = proxies_lock().lock().unwrap_or_else(|e| e.into_inner());
    for (raw_line, ip) in &p.cf_pinned_lines {
        let line = norm_line_url(raw_line);
        if line.is_empty() || ip.is_empty() || g.contains_key(&line) {
            continue;
        }
        let allow_insecure = c
            .accounts
            .iter()
            .find(|acc| norm_line_url(&acc.server) == line || line_belongs_to(acc, &line))
            .map(|a| a.allow_insecure_tls)
            .unwrap_or(false);
        if let Ok(h) = bind_proxy(&line, ip, allow_insecure) {
            let port = h.port;
            g.insert(line.clone(), h);
            lp_bus::logf(
                "info",
                &format!("自动恢复线路优选 {line} -> 127.0.0.1:{port}(钉 {ip})"),
            );
        }
    }
}

pub fn shutdown_cf_proxies() {
    let mut g = proxies_lock().lock().unwrap_or_else(|e| e.into_inner());
    let keys: Vec<String> = g.keys().cloned().collect();
    for k in keys {
        unbind_proxy_locked(&mut g, &k);
    }
}

pub(crate) fn register_cf_commands() {
    restore_saved_cf_proxies();

    lp_bus::register("prefs.cfProxyEnable", |_ctx, _seq, a| {
        let raw_line = a.get("line_url").and_then(Value::as_str).unwrap_or("");
        let line = norm_line_url(raw_line);
        let ip = a.get("ip").and_then(Value::as_str).unwrap_or("");
        if line.is_empty() || ip.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 line_url 或 ip"));
        }
        let mut g = proxies_lock().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(h) = g.get(&line) {
            h.update_ip(ip);
            let pinned = h.pinned_ip();
            persist_cf_pin(&line, &pinned);
            return Ok(json!({
                "line_url": line,
                "ip": pinned,
                "local": cf::local_url_for(&line).unwrap_or_default(),
            }));
        }
        let c = lp_config::current();
        let allow_insecure = c
            .accounts
            .iter()
            .find(|acc| norm_line_url(&acc.server) == line || line_belongs_to(acc, &line))
            .map(|a| a.allow_insecure_tls)
            .unwrap_or(false);
        let h = bind_proxy(&line, ip, allow_insecure)
            .map_err(|e| BusError::new(E_NETWORK, e))?;
        let port = h.port;
        g.insert(line.clone(), h);
        drop(g);
        persist_cf_pin(&line, ip);
        lp_account::sync_image_allowlist();
        lp_bus::logf(
            "info",
            &format!("线路优选已开 {line} -> 127.0.0.1:{port}(钉 {ip})"),
        );
        Ok(json!({
            "line_url": line,
            "ip": ip,
            "local": cf::local_url_for(&line).unwrap_or_default(),
        }))
    });

    lp_bus::register("prefs.cfProxyDisable", |_ctx, _seq, a| {
        let raw_line = a.get("line_url").and_then(Value::as_str).unwrap_or("");
        let line = norm_line_url(raw_line);
        if line.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 line_url"));
        }
        let mut g = proxies_lock().lock().unwrap_or_else(|e| e.into_inner());
        let had = unbind_proxy_locked(&mut g, &line);
        drop(g);
        persist_cf_pin(&line, "");
        lp_account::sync_image_allowlist();
        Ok(json!({ "line_url": line, "was_active": had }))
    });

    lp_bus::register("prefs.cfProxyStatus", |_ctx, _seq, _a| {
        let g = proxies_lock().lock().unwrap_or_else(|e| e.into_inner());
        let out: Vec<Value> = g
            .iter()
            .map(|(line, h)| {
                json!({
                    "line_url": line,
                    "ip": h.pinned_ip(),
                    "port": h.port,
                    "local": cf::local_url_for(line).unwrap_or_default(),
                })
            })
            .collect();
        Ok(Value::Array(out))
    });
}
