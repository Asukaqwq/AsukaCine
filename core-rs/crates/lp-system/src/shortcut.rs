//! 桌面快捷方式创建、体检与失效修复（Windows COM IShellLinkW，对齐 core/system/shortcut.go）。

use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;

use serde::Serialize;

use lp_bus::{BusError, E_INTERNAL};
#[cfg(not(windows))]
use lp_bus::E_UNSUPPORTED;

#[derive(Debug, Clone, Serialize)]
pub struct ShortcutStatus {
    pub supported: bool,
    pub path: String,
    pub exists: bool,
    pub target: String,
    pub ok: bool,
    pub exe: String,
}

pub fn shortcut_file_name(exe: &Path) -> String {
    let stem = exe
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim();
    if stem.is_empty() {
        "AsukaCine.lnk".to_string()
    } else {
        format!("{stem}.lnk")
    }
}

pub fn should_repair(target: &str, exe_name: &str, target_exists: bool) -> bool {
    if target.is_empty() || target_exists {
        return false;
    }
    Path::new(target)
        .file_name()
        .and_then(|s| s.to_str())
        .map(|base| base.eq_ignore_ascii_case(exe_name))
        .unwrap_or(false)
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::c_void;
    use windows_sys::Win32::Storage::FileSystem::GetLongPathNameW;
    use windows_sys::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, CoUninitialize,
    };
    use windows_sys::Win32::UI::Shell::SHGetKnownFolderPath;
    use windows_sys::core::GUID;

    const CLSID_SHELL_LINK: GUID = GUID::from_u128(0x00021401_0000_0000_C000_000000000046);
    const IID_SHELL_LINK_W: GUID = GUID::from_u128(0x000214F9_0000_0000_C000_000000000046);
    const IID_PERSIST_FILE: GUID = GUID::from_u128(0x0000010B_0000_0000_C000_000000000046);
    const FOLDER_DESKTOP: GUID = GUID::from_u128(0xB4BFCC3A_DB2C_424C_B029_7FE99A87C641);
    const FOLDER_PROGRAMS: GUID = GUID::from_u128(0xA77F5D77_2E2B_44C3_A6A2_ABA601054A51);

    #[repr(C)]
    struct ComObj {
        vtbl: *const [*const c_void; 32],
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn com_release(obj: *mut ComObj) {
        if !obj.is_null() {
            let f: unsafe extern "system" fn(*mut c_void) -> u32 =
                unsafe { std::mem::transmute((*(*obj).vtbl)[2]) };
            unsafe {
                f(obj.cast());
            }
        }
    }

    fn with_com<R, F: FnOnce() -> Result<R, String>>(f: F) -> Result<R, String> {
        let hr = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        let need_uninit = hr == 0 || hr == 1;
        if !need_uninit && hr != -2147417850_i32 {
            // RPC_E_CHANGED_MODE = 0x80010106
            return Err(format!("CoInitializeEx 失败: 0x{:08X}", hr as u32));
        }
        let res = f();
        if need_uninit {
            unsafe {
                CoUninitialize();
            }
        }
        res
    }

    unsafe fn open_link() -> Result<(*mut ComObj, *mut ComObj), String> {
        let mut sl: *mut c_void = std::ptr::null_mut();
        let hr = unsafe {
            CoCreateInstance(
                &CLSID_SHELL_LINK,
                std::ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_SHELL_LINK_W,
                &mut sl,
            )
        };
        if hr < 0 || sl.is_null() {
            return Err(format!("CoCreateInstance 失败: 0x{:08X}", hr as u32));
        }
        let sl = sl.cast::<ComObj>();
        let mut pf: *mut c_void = std::ptr::null_mut();
        let qi: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32 =
            unsafe { std::mem::transmute((*(*sl).vtbl)[0]) };
        let hr2 = unsafe { qi(sl.cast(), &IID_PERSIST_FILE, &mut pf) };
        if hr2 < 0 || pf.is_null() {
            unsafe {
                com_release(sl);
            }
            return Err(format!("QueryInterface(IPersistFile) 失败: 0x{:08X}", hr2 as u32));
        }
        Ok((sl, pf.cast::<ComObj>()))
    }

    pub fn write_lnk(lnk: &Path, exe: &Path) -> Result<(), String> {
        with_com(|| unsafe {
            let (sl, pf) = open_link()?;
            let res = (|| -> Result<(), String> {
                let set_str = |slot: usize, val: &str, what: &str| -> Result<(), String> {
                    let w = to_wide(val);
                    let f: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 =
                        std::mem::transmute((*(*sl).vtbl)[slot]);
                    let hr = f(sl.cast(), w.as_ptr());
                    if hr < 0 {
                        Err(format!("{what} 失败: 0x{:08X}", hr as u32))
                    } else {
                        Ok(())
                    }
                };
                let exe_s = exe.to_string_lossy();
                let dir_s = exe
                    .parent()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default();
                set_str(20, &exe_s, "SetPath")?;
                set_str(9, &dir_s, "SetWorkingDirectory")?;
                set_str(7, "AsukaCine", "SetDescription")?;

                let icon_w = to_wide(&exe_s);
                let set_icon: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32 =
                    std::mem::transmute((*(*sl).vtbl)[17]);
                let hr_i = set_icon(sl.cast(), icon_w.as_ptr(), 0);
                if hr_i < 0 {
                    return Err(format!("SetIconLocation 失败: 0x{:08X}", hr_i as u32));
                }

                let dst_w = to_wide(&lnk.to_string_lossy());
                let save: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32 =
                    std::mem::transmute((*(*pf).vtbl)[6]);
                let hr_s = save(pf.cast(), dst_w.as_ptr(), 1);
                if hr_s < 0 {
                    return Err(format!("IPersistFile.Save 失败: 0x{:08X}", hr_s as u32));
                }
                Ok(())
            })();
            com_release(pf);
            com_release(sl);
            res
        })
    }

    pub fn lnk_target(lnk: &Path) -> String {
        with_com(|| unsafe {
            let (sl, pf) = open_link()?;
            let out = (|| -> Result<String, String> {
                let src_w = to_wide(&lnk.to_string_lossy());
                let load: unsafe extern "system" fn(*mut c_void, *const u16, u32) -> i32 =
                    std::mem::transmute((*(*pf).vtbl)[5]);
                let hr = load(pf.cast(), src_w.as_ptr(), 0);
                if hr < 0 {
                    return Err(format!("Load 失败: 0x{:08X}", hr as u32));
                }
                let mut buf = vec![0u16; 32768];
                let get_path: unsafe extern "system" fn(
                    *mut c_void,
                    *mut u16,
                    i32,
                    *mut c_void,
                    u32,
                ) -> i32 = std::mem::transmute((*(*sl).vtbl)[3]);
                let hr2 = get_path(
                    sl.cast(),
                    buf.as_mut_ptr(),
                    buf.len() as i32,
                    std::ptr::null_mut(),
                    0,
                );
                if hr2 < 0 {
                    return Err(format!("GetPath 失败: 0x{:08X}", hr2 as u32));
                }
                let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                Ok(String::from_utf16_lossy(&buf[..nul]))
            })();
            com_release(pf);
            com_release(sl);
            out
        })
        .unwrap_or_default()
    }

    fn known_folder(id: &GUID) -> Option<PathBuf> {
        let mut ptr: *mut u16 = std::ptr::null_mut();
        let hr = unsafe { SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut ptr) };
        if hr < 0 || ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        unsafe {
            while *ptr.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
            CoTaskMemFree(ptr.cast());
            Some(PathBuf::from(s))
        }
    }

    pub fn desktop_dir() -> PathBuf {
        if let Some(p) = known_folder(&FOLDER_DESKTOP) {
            return p;
        }
        std::env::var_os("USERPROFILE")
            .map(|h| PathBuf::from(h).join("Desktop"))
            .unwrap_or_else(|| PathBuf::from("Desktop"))
    }

    pub fn programs_dir() -> Option<PathBuf> {
        known_folder(&FOLDER_PROGRAMS)
    }

    pub fn long_path(p: &str) -> String {
        let w = to_wide(p);
        let mut buf = vec![0u16; 32768];
        let n = unsafe { GetLongPathNameW(w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
        if n == 0 || (n as usize) > buf.len() {
            p.to_string()
        } else {
            String::from_utf16_lossy(&buf[..n as usize])
        }
    }
}

pub fn shortcut_status() -> ShortcutStatus {
    let exe = std::env::current_exe().unwrap_or_default();
    let exe_str = exe.to_string_lossy().to_string();
    #[cfg(not(windows))]
    {
        ShortcutStatus {
            supported: false,
            path: String::new(),
            exists: false,
            target: String::new(),
            ok: false,
            exe: exe_str,
        }
    }
    #[cfg(windows)]
    {
        let p = win::desktop_dir().join(shortcut_file_name(&exe));
        let mut st = ShortcutStatus {
            supported: true,
            path: p.to_string_lossy().to_string(),
            exists: false,
            target: String::new(),
            ok: false,
            exe: exe_str.clone(),
        };
        if !p.exists() {
            return st;
        }
        st.exists = true;
        st.target = win::lnk_target(&p);
        if st.target.is_empty() || !Path::new(&st.target).exists() {
            return st;
        }
        st.ok = win::long_path(&st.target).eq_ignore_ascii_case(&win::long_path(&exe_str));
        st
    }
}

#[cfg(windows)]
fn repair_broken(exe: &Path) -> usize {
    let Some(name) = exe.file_name().and_then(|s| s.to_str()) else {
        return 0;
    };
    let mut dirs = vec![win::desktop_dir()];
    if let Some(p) = win::programs_dir() {
        dirs.push(p);
    }
    let mut n = 0usize;
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for ent in entries.flatten() {
            let p = ent.path();
            if p.is_dir() {
                continue;
            }
            let is_lnk = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("lnk"))
                .unwrap_or(false);
            if !is_lnk {
                continue;
            }
            let target = win::lnk_target(&p);
            let exists = !target.is_empty() && Path::new(&target).exists();
            if !should_repair(&target, name, exists) {
                continue;
            }
            if win::write_lnk(&p, exe).is_ok() {
                lp_bus::logf(
                    "info",
                    &format!("快捷方式修回来了:{} (原指向 {target})", p.display()),
                );
                n += 1;
            }
        }
    }
    n
}

pub fn repair_shortcuts_if_moved() {
    #[cfg(windows)]
    {
        if !lp_config::ready() {
            return;
        }
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let exe_str = exe.to_string_lossy().to_string();
        let cur = lp_config::current();
        if cur.last_exe_path.eq_ignore_ascii_case(&exe_str) {
            return;
        }
        let first = cur.last_exe_path.is_empty();
        if let Err(e) = lp_config::update(|c| c.last_exe_path = exe_str.clone()) {
            lp_bus::logf("warn", &format!("记不下 exe 位置: {e}"));
        }
        if first {
            return;
        }
        let n = repair_broken(&exe);
        if n > 0 {
            lp_bus::logf(
                "info",
                &format!("程序换了位置({exe_str}),顺手修好了 {n} 个快捷方式"),
            );
        }
    }
}

pub fn register_shortcut_commands() {
    lp_bus::register("system.shortcutStatus", |_ctx, _seq, _args| {
        serde_json::to_value(shortcut_status())
            .map_err(|e| BusError::new(E_INTERNAL, e.to_string()))
    });

    lp_bus::register("system.makeShortcut", |_ctx, _seq, _args| {
        #[cfg(not(windows))]
        {
            Err(BusError::new(E_UNSUPPORTED, "只有 Windows 有桌面快捷方式"))
        }
        #[cfg(windows)]
        {
            let exe = std::env::current_exe()
                .map_err(|e| BusError::new(E_INTERNAL, format!("找不到程序位置: {e}")))?;
            let p = win::desktop_dir().join(shortcut_file_name(&exe));
            win::write_lnk(&p, &exe)
                .map_err(|e| BusError::new(E_INTERNAL, format!("写不出快捷方式: {e}")))?;
            repair_broken(&exe);
            serde_json::to_value(shortcut_status())
                .map_err(|e| BusError::new(E_INTERNAL, e.to_string()))
        }
    });
}
