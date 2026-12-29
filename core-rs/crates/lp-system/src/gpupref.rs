//! 混合显卡独显偏好写入（Windows HKCU UserGpuPreferences，对齐 core/system/gpupref_windows.go）。

pub const GPU_PREF_KEY: &str = r"Software\Microsoft\DirectX\UserGpuPreferences";
const GPU_PREF_HIGH_PERF: &str = "GpuPreference=2;";

pub fn decide_gpu_pref(cur: &str, exists: bool) -> Option<&'static str> {
    if exists && cur.contains("GpuPreference=") {
        None
    } else {
        Some(GPU_PREF_HIGH_PERF)
    }
}

#[cfg(windows)]
pub fn pin_high_performance_gpu() {
    let Ok(exe) = std::env::current_exe() else {
        lp_bus::logf("warn", "拿不到自身路径,跳过独显钉死");
        return;
    };
    let exe_str = exe.to_string_lossy().to_string();
    match apply_gpu_pref(GPU_PREF_KEY, &exe_str) {
        Ok(true) => lp_bus::logf(
            "info",
            "已把本程序钉到高性能显卡 —— 下次启动生效(偏好是进程启动时读的)",
        ),
        Ok(false) => lp_bus::logf("info", "显卡偏好已有设置,尊重现状不覆盖"),
        Err(e) => lp_bus::logf("warn", &format!("独显钉死失败(混合显卡机器上可能仍跑核显): {e}")),
    }
}

#[cfg(not(windows))]
pub fn pin_high_performance_gpu() {}

#[cfg(windows)]
fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn apply_gpu_pref(subkey: &str, value_name: &str) -> Result<bool, String> {
    use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ, RegCloseKey, RegCreateKeyExW,
        RegQueryValueExW, RegSetValueExW,
    };

    let sub_w = to_wide_null(subkey);
    let mut hkey: HKEY = std::ptr::null_mut();
    let r = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            sub_w.as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_READ | KEY_WRITE,
            std::ptr::null(),
            &mut hkey,
            std::ptr::null_mut(),
        )
    };
    if r != 0 {
        return Err(format!("RegCreateKeyExW({subkey}) 返回 {r}"));
    }

    struct KeyGuard(HKEY);
    impl Drop for KeyGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
    let _guard = KeyGuard(hkey);

    let name_w = to_wide_null(value_name);
    let mut buf = vec![0u16; 512];
    let mut sz = (buf.len() * 2) as u32;
    let mut typ: u32 = 0;
    let qr = unsafe {
        RegQueryValueExW(
            hkey,
            name_w.as_ptr(),
            std::ptr::null_mut(),
            &mut typ,
            buf.as_mut_ptr().cast(),
            &mut sz,
        )
    };
    let (cur, exists) = if qr == ERROR_FILE_NOT_FOUND {
        (String::new(), false)
    } else if qr != 0 {
        return Err(format!("RegQueryValueExW 返回 {qr}"));
    } else {
        let len_u16 = (sz as usize / 2).min(buf.len());
        let nul = buf[..len_u16]
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(len_u16);
        (String::from_utf16_lossy(&buf[..nul]), true)
    };

    let Some(want) = decide_gpu_pref(&cur, exists) else {
        return Ok(false);
    };
    let val_w = to_wide_null(want);
    let sr = unsafe {
        RegSetValueExW(
            hkey,
            name_w.as_ptr(),
            0,
            REG_SZ,
            val_w.as_ptr().cast(),
            (val_w.len() * 2) as u32,
        )
    };
    if sr != 0 {
        return Err(format!("RegSetValueExW 返回 {sr}"));
    }
    Ok(true)
}
