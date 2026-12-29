//! 本地脱敏诊断报告格式化（对齐 core/system/report.go；不向外部上传）。

use std::sync::OnceLock;

use regex::Regex;

use lp_bus::{BusError, E_INVALID, E_UNSUPPORTED};

const MAX_LOG_BYTES: usize = 256 << 10;

fn secret_param_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)\b(api_key|apikey|x-emby-token|x-mediabrowser-token|token|access_token|refresh_token|pw|password|passwd|sign|authorization)(["']?\s*[=:]\s*["']?)(?:bearer\s+)?[^&\s"'<>,;]+"#)
            .unwrap()
    })
}

fn url_host_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)\b(https?|wss?)://[^/\s"'<>]+"#).unwrap())
}

pub fn scrub(input: &str, home: &str, data_root: &str) -> String {
    if input.is_empty() {
        return String::new();
    }
    let mut s = input.to_string();
    for (pat, repl) in [(data_root, "<data>"), (home, "~")] {
        if pat.len() >= 4 {
            if let Ok(re) = Regex::new(&format!("(?i){}", regex::escape(pat))) {
                s = re.replace_all(&s, repl).into_owned();
            }
        }
    }
    s = secret_param_re()
        .replace_all(&s, "${1}${2}<redacted>")
        .into_owned();
    url_host_re()
        .replace_all(&s, |caps: &regex::Captures| {
            let m = &caps[0];
            if let Some(i) = m.find("://") {
                let host = &m[i + 3..];
                if host.starts_with("127.0.0.1") || host.starts_with("localhost") {
                    return m.to_string();
                }
                return format!("{}<host>", &m[..i + 3]);
            }
            m.to_string()
        })
        .into_owned()
}

pub fn register_report_commands() {
    lp_bus::register("system.sendReport", |_ctx, _seq, args| {
        let dry = args.get("dry").and_then(|v| v.as_bool()).unwrap_or(false);
        if !dry {
            return Err(BusError::new(E_UNSUPPORTED, "自用版已禁用远程报告上传"));
        }
        let kind = match args.get("kind").and_then(|v| v.as_str()) {
            Some("crash") => "crash",
            _ => "feedback",
        };
        let text = args.get("text").and_then(|v| v.as_str()).unwrap_or("");
        let crash = args.get("crash").and_then(|v| v.as_str()).unwrap_or("");
        let mut log = args
            .get("log")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if text.trim().is_empty() && crash.trim().is_empty() && log.trim().is_empty() {
            return Err(BusError::new(E_INVALID, "报告是空的"));
        }
        if log.len() > MAX_LOG_BYTES {
            let mut start = log.len() - MAX_LOG_BYTES;
            while !log.is_char_boundary(start) && start < log.len() {
                start += 1;
            }
            log = format!("…(前面截掉了)\n{}", &log[start..]);
        }
        let home = std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .unwrap_or_default();
        let root = lp_paths::root().to_string_lossy().to_string();
        let ver = crate::version();
        let platform = format!(
            "{}/{} panic={}",
            crate::platform_os(),
            crate::platform_arch(),
            lp_bus::panic_count()
        );
        let formatted = format!(
            "AsukaCine {kind} · {ver} · {platform}\n\n{}\n\n== 崩溃 ==\n{}\n\n== 日志 ==\n{}",
            scrub(text, &home, &root),
            scrub(crash, &home, &root),
            scrub(&log, &home, &root),
        );
        Ok(serde_json::Value::String(formatted))
    });
}
