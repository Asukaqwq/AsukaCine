//! Rust 核心层 C ABI 导出层（对齐 core/ffi/main.go 与 SPEC §5.1）。
//!
//! 本 crate 同时产出 `cdylib`（`lpcore.dll` / `liblpcore.so`）与 `rlib`（供 Windows 进程内直连）。

#[cfg(target_os = "android")]
mod android_ass;
#[cfg(target_os = "android")]
mod android_jni;

use std::ffi::{CStr, CString, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Once;
use std::sync::atomic::{AtomicI64, Ordering};

use serde::Deserialize;

pub const LP_ABI: i32 = 1;
const DEFAULT_VERSION: &str = env!("LP_VERSION");

const E_OK: i32 = 0;
const E_NOT_INIT: i32 = -1;
const E_SHUTDOWN: i32 = -2;
const E_BAD_ARG: i32 = -3;
const E_INTERNAL: i32 = -99;

static INIT_ONCE: Once = Once::new();
static CSTR_ALLOC: AtomicI64 = AtomicI64::new(0);
static CSTR_FREE: AtomicI64 = AtomicI64::new(0);

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct HostConfig {
    #[serde(default)]
    data_dir: String,
    #[serde(default)]
    platform: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    player_only: bool,
}

unsafe fn copy_cstr(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

fn register_all_commands() {
    lp_system::register_commands();
    // Phase 1–4 模块命令将依次在此注册，与 core/commands/register.go 保持唯一真值入口。
}

fn init_core(cfg_json: &str) {
    let host_cfg: HostConfig = serde_json::from_str(cfg_json).unwrap_or_default();

    // 1. 数据根必须第一个定下来（严禁排在 config::load 之后）。
    if !host_cfg.data_dir.is_empty() {
        lp_paths::set_root(&host_cfg.data_dir);
    }

    let ver = if host_cfg.version.trim().is_empty() {
        DEFAULT_VERSION.to_string()
    } else {
        host_cfg.version.trim().to_string()
    };
    lp_system::set_version(&ver);
    lp_httpx::set_version(&ver);

    // 2. 启动事件队列与快慢工作池。
    lp_bus::init();

    // 3. 尽量早钉独显偏好。
    lp_system::gpupref::pin_high_performance_gpu();

    // 4. 注册全部命令。
    register_all_commands();

    if let Err(e) = lp_paths::ensure_dirs() {
        lp_bus::logf("error", &format!("建数据目录失败: {e}"));
    }

    if host_cfg.player_only {
        if let Err(e) = lp_config::load() {
            lp_bus::logf("error", &format!("配置加载失败(不会退回空配置): {e}"));
        }
        let cfg = lp_config::current();
        lp_httpx::tlspolicy::set_insecure_hosts(&cfg.insecure_hosts());
        let proxy = cfg.proxy_conf().proxy_url();
        if !proxy.is_empty() {
            lp_httpx::set_proxy(&proxy);
            lp_bus::logf("info", "已启用出网代理(回环地址不走代理)");
        }
        lp_bus::logf(
            "info",
            &format!(
                "Rust 核心层已启动(播放窗极速模式) ABI={LP_ABI} 平台={} 数据根={} 命令={} 条",
                host_cfg.platform,
                lp_paths::root().display(),
                lp_bus::commands().len()
            ),
        );
        return;
    }

    // 5. 绿色包同级升级接管必须排在 config::load 之前。
    if !host_cfg.platform.eq_ignore_ascii_case("android") {
        if let Some((from, n)) = lp_paths::adopt_previous_install() {
            lp_bus::logf(
                "info",
                &format!("新装目录为空,已从上一份安装接管 {n} 项数据: {}", from.display()),
            );
        }
    }

    if let Err(e) = lp_config::load() {
        lp_bus::logf("error", &format!("配置加载失败(不会退回空配置): {e}"));
    }

    let cfg = lp_config::current();
    lp_httpx::tlspolicy::set_insecure_hosts(&cfg.insecure_hosts());
    let boot_prefs = cfg.prefs_of();
    lp_secrets::set_runtime_api_keys(&boot_prefs.tmdb_api_key, &boot_prefs.mdblist_api_key);
    lp_secrets::set_runtime_dandan_creds(
        &boot_prefs.dandanplay_app_id,
        &boot_prefs.dandanplay_app_secret,
    );

    let proxy = cfg.proxy_conf().proxy_url();
    if !proxy.is_empty() {
        lp_httpx::set_proxy(&proxy);
        lp_bus::logf("info", "已启用出网代理(回环地址不走代理)");
    }

    // 6. 快捷方式体检排在 config::load 之后异步执行。
    let _ = std::thread::Builder::new()
        .name("lp-shortcut-repair".into())
        .spawn(lp_system::shortcut::repair_shortcuts_if_moved);

    lp_bus::logf(
        "info",
        &format!(
            "Rust 核心层已启动 ABI={LP_ABI} 平台={} 数据根={} 命令={} 条",
            host_cfg.platform,
            lp_paths::root().display(),
            lp_bus::commands().len()
        ),
    );
}

// ---------------------------------------------------------- 第 1 组: 控制通道

#[unsafe(no_mangle)]
pub extern "C" fn lp_abi_version() -> i32 {
    LP_ABI
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lp_init(config_json: *const c_char) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let cfg = unsafe { copy_cstr(config_json) };
        INIT_ONCE.call_once(|| init_core(&cfg));
        E_OK
    }))
    .unwrap_or(E_INTERNAL)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lp_call(seq: i64, cmd: *const c_char, args_json: *const c_char) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if !lp_bus::started() {
            return E_NOT_INIT;
        }
        if lp_bus::shutting_down() {
            return E_SHUTDOWN;
        }
        let cmd_s = unsafe { copy_cstr(cmd) };
        let args_s = unsafe { copy_cstr(args_json) };
        match lp_bus::call(seq, cmd_s, args_s) {
            Ok(()) => E_OK,
            Err(_) => E_BAD_ARG,
        }
    }))
    .unwrap_or(E_INTERNAL)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lp_cancel(seq: i64) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        lp_bus::cancel(seq);
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lp_next_event(timeout_ms: i32) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(json) = lp_bus::next_event(timeout_ms) else {
            return std::ptr::null_mut();
        };
        let sanitized = if json.contains('\0') {
            json.replace('\0', "")
        } else {
            json
        };
        match CString::new(sanitized) {
            Ok(cs) => {
                CSTR_ALLOC.fetch_add(1, Ordering::Relaxed);
                cs.into_raw()
            }
            Err(_) => std::ptr::null_mut(),
        }
    }))
    .unwrap_or(std::ptr::null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lp_free(p: *mut c_char) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !p.is_null() {
            CSTR_FREE.fetch_add(1, Ordering::Relaxed);
            unsafe {
                drop(CString::from_raw(p));
            }
        }
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lp_shutdown() {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        lp_bus::shutdown();
    }));
}

// ---------------------------------------------------------- 第 2/3 组: 视频通道（Phase 3 接 lp-player）

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lp_set_surface(_kind: i32, _handle: i64, _width: i32, _height: i32) -> i32 {
    E_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lp_gl_init(_get_proc_address: *mut c_void, _ctx: *mut c_void) -> i32 {
    E_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lp_gl_wants_redraw() -> i32 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lp_gl_render(_fbo: u32, _width: i32, _height: i32, _flip_y: i32) -> i32 {
    E_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lp_gl_swapped() {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lp_gl_uninit() {}

// ---------------------------------------------------------- 内存所有权自检

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lp_debug_cstr_counters(alloc: *mut i64, freed: *mut i64) {
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        if !alloc.is_null() {
            *alloc = CSTR_ALLOC.load(Ordering::Relaxed);
        }
        if !freed.is_null() {
            *freed = CSTR_FREE.load(Ordering::Relaxed);
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::collections::HashMap;

    #[test]
    fn c_abi_end_to_end_ping_capabilities_and_zero_cstr_leak() {
        assert_eq!(lp_abi_version(), 1);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("lp_ffi_e2e_{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();

        let cfg = serde_json::json!({
            "dataDir": dir.to_string_lossy(),
            "platform": "windows",
            "version": "1.1.7-rust-test",
            "playerOnly": true,
        });
        let c_cfg = CString::new(cfg.to_string()).unwrap();
        assert_eq!(unsafe { lp_init(c_cfg.as_ptr()) }, E_OK);

        let c_ping = CString::new("system.ping").unwrap();
        let c_cap = CString::new("system.capabilities").unwrap();
        let c_paths = CString::new("system.dataPaths").unwrap();
        let c_empty = CString::new("{}").unwrap();

        assert_eq!(unsafe { lp_call(101, c_ping.as_ptr(), c_empty.as_ptr()) }, E_OK);
        assert_eq!(unsafe { lp_call(102, c_cap.as_ptr(), c_empty.as_ptr()) }, E_OK);
        assert_eq!(unsafe { lp_call(103, c_paths.as_ptr(), c_empty.as_ptr()) }, E_OK);

        let mut results: HashMap<i64, Value> = HashMap::new();
        for _ in 0..32 {
            let p = unsafe { lp_next_event(1000) };
            if p.is_null() {
                break;
            }
            let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
            unsafe { lp_free(p) };
            let v: Value = serde_json::from_str(&s).unwrap();
            if v["t"] == "result" {
                results.insert(v["seq"].as_i64().unwrap(), v);
                if results.len() == 3 {
                    break;
                }
            }
        }

        assert_eq!(results[&101]["ok"], Value::Bool(true));
        assert_eq!(results[&101]["data"]["pong"], Value::Bool(true));
        assert_eq!(results[&102]["ok"], Value::Bool(true));
        assert_eq!(results[&102]["data"]["coreRuntime"], Value::String("rust".into()));
        assert_eq!(results[&103]["ok"], Value::Bool(true));
        assert!(results[&103]["data"]["config"].as_str().unwrap().contains("config.json"));

        let mut alloc = 0i64;
        let mut freed = 0i64;
        unsafe { lp_debug_cstr_counters(&mut alloc, &mut freed) };
        assert!(alloc >= 3);
        assert_eq!(alloc, freed);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
