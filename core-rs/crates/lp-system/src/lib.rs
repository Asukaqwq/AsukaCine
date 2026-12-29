//! 系统命令集合（全部 22 条 system.* + LP_DEBUG_CMDS 调试命令，对齐 core/system）。

pub mod gpupref;
pub mod report;
pub mod shortcut;
pub mod update;

use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use serde::Serialize;
use serde_json::json;

use lp_bus::{BusError, E_INTERNAL, E_SHUTDOWN, E_UNSUPPORTED};

static VERSION: OnceLock<RwLock<String>> = OnceLock::new();
static TRIM_HOOKS: OnceLock<RwLock<Vec<Arc<dyn Fn() + Send + Sync>>>> = OnceLock::new();

fn version_lock() -> &'static RwLock<String> {
    VERSION.get_or_init(|| RwLock::new("dev".to_string()))
}

pub fn set_version(v: &str) {
    let s = v.trim();
    if !s.is_empty() {
        *version_lock().write().unwrap_or_else(|e| e.into_inner()) = s.to_string();
    }
}

pub fn version() -> String {
    version_lock()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// 注册内存释放钩子（如 imgcache L1 清空），供 `system.clearCache` 与 `system.trimMemory` 调用。
pub fn register_trim_memory_hook<F>(f: F)
where
    F: Fn() + Send + Sync + 'static,
{
    TRIM_HOOKS
        .get_or_init(|| RwLock::new(Vec::new()))
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .push(Arc::new(f));
}

fn run_trim_hooks() {
    if let Some(cell) = TRIM_HOOKS.get() {
        let hooks = cell.read().unwrap_or_else(|e| e.into_inner()).clone();
        for h in hooks {
            h();
        }
    }
}

/// 对齐 Go runtime.GOOS 命名口径。
pub fn platform_os() -> &'static str {
    if cfg!(target_os = "android") {
        "android"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "ios") {
        "ios"
    } else {
        "linux"
    }
}

/// 对齐 Go runtime.GOARCH 命名口径。
pub fn platform_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "arm" => "arm",
        "x86" => "386",
        other => other,
    }
}

pub fn video_channel() -> &'static str {
    match platform_os() {
        "android" | "darwin" | "ios" => "surface",
        _ => "gl",
    }
}

pub fn capabilities() -> serde_json::Value {
    json!({
        "version": version(),
        "platform": platform_os(),
        "arch": platform_arch(),
        "videoChan": video_channel(),
        "coreRuntime": "rust",
    })
}

#[derive(Serialize)]
struct DataPaths {
    root: String,
    config: String,
    history: String,
    cache: String,
    logs: String,
    downloads: String,
    exe_dir: String,
    kind: &'static str,
}

#[derive(Serialize)]
struct CacheSize {
    bytes: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    freed_bytes: i64,
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

fn open_path(p: &std::path::Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    let res = std::process::Command::new("explorer").arg(p).spawn();
    #[cfg(target_os = "macos")]
    let res = std::process::Command::new("open").arg(p).spawn();
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let res = std::process::Command::new("xdg-open").arg(p).spawn();
    res.map(|_| ()).map_err(|e| e.to_string())
}

pub fn register_commands() {
    report::register_report_commands();
    update::register_update_commands();
    shortcut::register_shortcut_commands();

    lp_bus::register("system.afdianSponsorUrl", |_ctx, _seq, _args| {
        Ok(serde_json::Value::String(String::new()))
    });

    lp_bus::register("system.openDataDir", |_ctx, _seq, args| {
        let sub = args.get("sub").and_then(|v| v.as_str()).unwrap_or("");
        let p = match sub {
            "logs" => lp_paths::logs_dir(),
            "downloads" => lp_paths::downloads_dir(),
            "cache" => lp_paths::cache_dir(),
            _ => lp_paths::root(),
        };
        open_path(&p).map_err(|e| BusError::new(E_INTERNAL, format!("打开目录失败: {e}")))?;
        Ok(json!({}))
    });

    lp_bus::register("system.ping", |_ctx, _seq, _args| {
        Ok(json!({ "pong": true, "ts": lp_bus::mono_millis() }))
    });

    lp_bus::register("system.capabilities", |_ctx, _seq, _args| Ok(capabilities()));

    lp_bus::register("system.exportDiagnostics", |_ctx, _seq, _args| {
        Ok(json!({
            "version": version(),
            "platform": platform_os(),
            "arch": platform_arch(),
            "coreRuntime": "rust",
            "uptimeMs": lp_bus::mono_millis(),
            "dataRoot": lp_paths::root().to_string_lossy(),
            "queue": lp_bus::queue_stats(),
            "panicCount": lp_bus::panic_count(),
            "commands": lp_bus::commands().len(),
            "goHeapMB": 0.0,
        }))
    });

    lp_bus::register("system.cacheSize", |_ctx, _seq, _args| {
        let n = lp_paths::cache_size()
            .map_err(|e| BusError::new(E_INTERNAL, format!("统计缓存失败: {e}")))?;
        serde_json::to_value(CacheSize {
            bytes: n,
            freed_bytes: 0,
        })
        .map_err(|e| BusError::new(E_INTERNAL, e.to_string()))
    });

    lp_bus::register("system.clearCache", |_ctx, _seq, _args| {
        let before = lp_paths::cache_size().unwrap_or(0);
        lp_paths::clear_cache()
            .map_err(|e| BusError::new(E_INTERNAL, format!("清理缓存失败: {e}")))?;
        run_trim_hooks();
        let after = lp_paths::cache_size().unwrap_or(0);
        serde_json::to_value(CacheSize {
            bytes: after,
            freed_bytes: (before - after).max(0),
        })
        .map_err(|e| BusError::new(E_INTERNAL, e.to_string()))
    });

    lp_bus::register("system.trimMemory", |_ctx, _seq, _args| {
        run_trim_hooks();
        Ok(json!({ "goHeapMB": 0.0, "coreRuntime": "rust" }))
    });

    lp_bus::register("system.dataPaths", |_ctx, _seq, _args| {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_string_lossy().to_string()))
            .unwrap_or_default();
        serde_json::to_value(DataPaths {
            root: lp_paths::root().to_string_lossy().to_string(),
            config: lp_paths::config_file().to_string_lossy().to_string(),
            history: lp_paths::history_file().to_string_lossy().to_string(),
            cache: lp_paths::cache_dir().to_string_lossy().to_string(),
            logs: lp_paths::logs_dir().to_string_lossy().to_string(),
            downloads: lp_paths::downloads_dir().to_string_lossy().to_string(),
            exe_dir,
            kind: "unknown",
        })
        .map_err(|e| BusError::new(E_INTERNAL, e.to_string()))
    });

    for name in [
        "system.pickFile",
        "system.pickDirectory",
        "system.pickLocalFolder",
    ] {
        lp_bus::register(name, move |_ctx, _seq, _args| {
            Err(BusError::new(
                E_UNSUPPORTED,
                format!("{name} 由宿主实现:核心层是个库,弹不了系统对话框。宿主拿到路径后用参数传进来"),
            ))
        });
    }

    if std::env::var("LP_DEBUG_CMDS").unwrap_or_default() == "1" {
        lp_bus::register("debug.panic", |_ctx, _seq, _args| {
            panic!("故意的显式 panic:验证 SPEC §5.10 的 recover 边界");
        });
        lp_bus::register("debug.echo", |_ctx, _seq, args| Ok(json!({ "args": args })));
        lp_bus::register("debug.slow", |ctx, seq, args| {
            let n = args
                .get("steps")
                .and_then(|v| v.as_i64())
                .unwrap_or(5)
                .clamp(1, 100);
            for i in 1..=n {
                if ctx.is_cancelled() {
                    return Err(BusError::new(E_SHUTDOWN, "已取消"));
                }
                std::thread::sleep(Duration::from_millis(80));
                if ctx.is_cancelled() {
                    return Err(BusError::new(E_SHUTDOWN, "已取消"));
                }
                lp_bus::partial(seq, &json!({ "step": i, "of": n }));
            }
            Ok(json!({ "done": n }))
        });
        lp_bus::register("debug.unsupported", |_ctx, _seq, _args| {
            Err(BusError::new(E_UNSUPPORTED, "该源不支持这个能力"))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compare_versions_handles_build_and_pre_promotion() {
        assert_eq!(update::compare_versions("v1.2.0-build91", "v1.2.0-build88"), 1);
        assert_eq!(update::compare_versions("v1.1.8", "v1.1.8-pre"), 1);
        assert_eq!(update::compare_versions("v1.1.7", "v1.1.7"), 0);
        assert_eq!(update::compare_versions("v1.1.6", "v1.1.7"), -1);
    }

    #[test]
    fn scrub_redacts_secrets_and_external_hosts_but_keeps_loopback() {
        let s = "err at https://emby.secret.io/Users?api_key=abc123 local http://127.0.0.1:5000/img";
        let out = report::scrub(s, r"C:\Users\alice", r"D:\AsukaCine\userdata");
        assert!(out.contains("https://<host>"));
        assert!(out.contains("api_key=<redacted>"));
        assert!(out.contains("http://127.0.0.1:5000/img"));
        assert!(!out.contains("abc123"));
        assert!(!out.contains("emby.secret.io"));
    }
}
