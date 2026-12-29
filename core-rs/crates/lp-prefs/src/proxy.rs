//! 代理配置读写命令（保存即刻生效，对齐 core/prefs/proxycmds.go）。

use serde_json::Value;

use lp_bus::{BusError, E_INTERNAL, E_INVALID};
use lp_config::ProxyConfig;

pub(crate) fn register_proxy_commands() {
    lp_bus::register("prefs.getProxy", |_ctx, _seq, _a| {
        Ok(serde_json::to_value(lp_config::current().proxy_conf()).unwrap())
    });

    lp_bus::register("prefs.setProxy", |_ctx, _seq, a| {
        let Some(raw) = a.get("config") else {
            return Err(BusError::new(E_INVALID, "缺少 config"));
        };
        let p = ProxyConfig::from_raw(Some(raw));
        if !p.kind.is_empty() && p.kind != "none" && !p.enabled() {
            return Err(BusError::new(E_INVALID, "启用代理必须同时给出 host 和 port"));
        }
        let mut c = lp_config::current();
        c.set_proxy_conf(p.clone());
        c.save()
            .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))?;
        lp_httpx::set_proxy(&p.proxy_url());
        Ok(Value::Null)
    });
}
