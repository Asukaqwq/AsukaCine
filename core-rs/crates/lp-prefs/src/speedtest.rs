//! CF 优选三阶段测速命令（对齐 core/prefs/speedtestcmd.go）。

use serde_json::{Value, json};

use lp_net::cf::{self, SpeedOptions};

pub(crate) fn register_speedtest_commands() {
    lp_bus::register("prefs.cfSpeedTest", |_ctx, _seq, a| {
        let mut opts = SpeedOptions::default();
        if let Some(v) = a.get("validate_host").and_then(Value::as_str) {
            opts.validate_host = v.to_string();
        }
        if let Some(v) = a.get("test_url").and_then(Value::as_str) {
            if !v.is_empty() {
                opts.test_url = v.to_string();
            }
        }
        if let Some(v) = a.get("ip_mode").and_then(Value::as_str) {
            if !v.is_empty() {
                opts.ip_mode = v.to_string();
            }
        }
        let results = cf::speed_test(opts);
        Ok(json!({ "results": results, "configured": true }))
    });
}
