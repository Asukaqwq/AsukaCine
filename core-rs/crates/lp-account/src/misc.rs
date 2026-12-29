//! 跨服续播开关与多账号并发探活（对齐 core/account/misc.go）。

use serde::Serialize;
use serde_json::Value;

use lp_bus::{BusError, E_INTERNAL, E_INVALID};

use crate::probe::probe_one_async;

#[derive(Debug, Clone, Serialize)]
pub struct ProbeResult {
    pub server: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub ms: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

pub(crate) fn register_misc_commands() {
    lp_bus::register("account.getCrossServerResume", |_ctx, _seq, _a| {
        Ok(Value::Bool(
            lp_config::current().prefs_of().cross_server_resume,
        ))
    });

    lp_bus::register("account.setCrossServerResume", |_ctx, _seq, a| {
        let Some(enabled) = a.get("enabled").and_then(Value::as_bool) else {
            return Err(BusError::new(E_INVALID, "缺少 enabled"));
        };
        let mut c = lp_config::current();
        let mut p = c.prefs_of();
        p.cross_server_resume = enabled;
        c.set_prefs(p)
            .map_err(|e| BusError::new(E_INTERNAL, format!("偏好写回失败: {e}")))?;
        c.save()
            .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))?;
        Ok(Value::Null)
    });

    lp_bus::register("account.probeAccounts", |_ctx, _seq, _a| {
        let c = lp_config::current();
        let accounts = c.accounts;
        let res = lp_httpx::runtime().block_on(async move {
            let mut handles = Vec::with_capacity(accounts.len());
            for (idx, acc) in accounts.into_iter().enumerate() {
                handles.push(tokio::spawn(async move {
                    if acc.is_file_browse() {
                        return (
                            idx,
                            ProbeResult {
                                server: acc.server,
                                ok: true,
                                ms: 0,
                                error: String::new(),
                            },
                        );
                    }
                    let line_url = acc.active_line_url();
                    match probe_one_async(line_url).await {
                        Some(ms) => (
                            idx,
                            ProbeResult {
                                server: acc.server,
                                ok: true,
                                ms,
                                error: String::new(),
                            },
                        ),
                        None => (
                            idx,
                            ProbeResult {
                                server: acc.server,
                                ok: false,
                                ms: 0,
                                error: "连不上(或返回了非 2xx)".into(),
                            },
                        ),
                    }
                }));
            }
            let mut pairs = Vec::with_capacity(handles.len());
            for h in handles {
                if let Ok(p) = h.await {
                    pairs.push(p);
                }
            }
            pairs.sort_by_key(|(idx, _)| *idx);
            pairs.into_iter().map(|(_, r)| r).collect::<Vec<_>>()
        });
        Ok(serde_json::to_value(res).unwrap())
    });
}
