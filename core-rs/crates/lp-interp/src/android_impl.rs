//! Android OpenCL 光流补帧设备探测与功耗环境变量注入（对齐 core/interp/ocl_android.go）。

use std::ffi::{CString, c_char, c_int, c_void};
use std::sync::OnceLock;

use crate::eco_mode_level;

const RTLD_NOW_LOCAL: c_int = 2; // RTLD_NOW = 2, RTLD_LOCAL = 0

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn setenv(name: *const c_char, value: *const c_char, overwrite: c_int) -> c_int;
}

pub fn set_eco_mode(mode: &str) {
    let val = eco_mode_level(mode).to_string();
    if let (Ok(k), Ok(v)) = (CString::new("LPI_ECO"), CString::new(val.as_str())) {
        unsafe {
            setenv(k.as_ptr(), v.as_ptr(), 1);
            std::env::set_var("LPI_ECO", &val);
        }
    }
}

static PROBE: OnceLock<Result<String, String>> = OnceLock::new();

pub fn device() -> Result<(String, i32), String> {
    let res = PROBE.get_or_init(probe_opencl);
    match res {
        Ok(name) => Ok((name.clone(), 0)),
        Err(e) => Err(e.clone()),
    }
}

fn probe_opencl() -> Result<String, String> {
    const NAMES: &[&[u8]] = &[
        b"libOpenCL.so\0",
        b"libOpenCL.so.1\0",
        b"libOpenCL-pixel.so\0",
        b"libGLES_mali.so\0",
        b"libmali.so\0",
    ];
    type GetPlatformsFn = unsafe extern "C" fn(u32, *mut *mut c_void, *mut u32) -> i32;
    type GetDevicesFn = unsafe extern "C" fn(*mut c_void, u64, u32, *mut *mut c_void, *mut u32) -> i32;
    type GetInfoFn = unsafe extern "C" fn(*mut c_void, u32, usize, *mut c_void, *mut usize) -> i32;

    unsafe {
        let mut h: *mut c_void = std::ptr::null_mut();
        for name in NAMES {
            h = dlopen(name.as_ptr().cast(), RTLD_NOW_LOCAL);
            if !h.is_null() {
                break;
            }
        }
        if h.is_null() {
            return Err("这台手机没有对应用开放 OpenCL,补帧用不了".into());
        }
        let gp = dlsym(h, b"clGetPlatformIDs\0".as_ptr().cast());
        let gd = dlsym(h, b"clGetDeviceIDs\0".as_ptr().cast());
        let gi = dlsym(h, b"clGetDeviceInfo\0".as_ptr().cast());
        if gp.is_null() || gd.is_null() || gi.is_null() {
            return Err("这台手机的 OpenCL 库缺少必要的函数,补帧用不了".into());
        }
        let get_platforms: GetPlatformsFn = std::mem::transmute(gp);
        let get_devices: GetDevicesFn = std::mem::transmute(gd);
        let get_info: GetInfoFn = std::mem::transmute(gi);

        let mut plats = [std::ptr::null_mut::<c_void>(); 8];
        let mut np: u32 = 0;
        if get_platforms(8, plats.as_mut_ptr(), &mut np) != 0 {
            return Err("这台手机的 OpenCL 里没有 GPU,补帧用不了".into());
        }
        let mut best_mem: u64 = 0;
        let mut found = false;
        let mut name_buf = [0u8; 128];
        for &plat in plats.iter().take((np as usize).min(8)) {
            let mut devs = [std::ptr::null_mut::<c_void>(); 8];
            let mut nd: u32 = 0;
            if get_devices(plat, 1 << 2, 8, devs.as_mut_ptr(), &mut nd) != 0 {
                continue;
            }
            for &dev in devs.iter().take((nd as usize).min(8)) {
                let mut mem: u64 = 0;
                get_info(dev, 0x101F, std::mem::size_of::<u64>(), (&mut mem as *mut u64).cast(), std::ptr::null_mut());
                if !found || mem > best_mem {
                    found = true;
                    best_mem = mem;
                    name_buf.fill(0);
                    get_info(
                        dev,
                        0x102B,
                        name_buf.len() - 1,
                        name_buf.as_mut_ptr().cast(),
                        std::ptr::null_mut(),
                    );
                }
            }
        }
        if !found {
            return Err("这台手机的 OpenCL 里没有 GPU,补帧用不了".into());
        }
        let end = name_buf.iter().position(|&b| b == 0).unwrap_or(name_buf.len());
        Ok(String::from_utf8_lossy(&name_buf[..end]).to_string())
    }
}
