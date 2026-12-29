//! Android JNI 桥（对齐 core/ffi/jni_android.go 与 Native.kt）。

use std::ffi::{CStr, CString, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;

use jni_sys::{JNI_VERSION_1_6, JNIEnv, JavaVM, jchar, jclass, jint, jlong, jobject, jsize, jstring};

use crate::{
    lp_abi_version, lp_call, lp_cancel, lp_free, lp_init, lp_next_event, lp_set_surface,
    lp_shutdown,
};

unsafe extern "C" {
    fn av_jni_set_java_vm(vm: *mut c_void, log_ctx: *mut c_void) -> i32;
}

struct SendGlobalRef(*mut c_void);
unsafe impl Send for SendGlobalRef {}

static SURFACE_REF: Mutex<Option<SendGlobalRef>> = Mutex::new(None);

unsafe fn jstring_to_cstring(env: *mut JNIEnv, js: jstring) -> Option<CString> {
    if env.is_null() || js.is_null() {
        return Some(CString::default());
    }
    unsafe {
        let fns = &(**env).v1_6;
        let len = (fns.GetStringLength)(env, js);
        if len <= 0 {
            return Some(CString::default());
        }
        let ptr: *const jchar = (fns.GetStringChars)(env, js, std::ptr::null_mut());
        if ptr.is_null() {
            return None;
        }
        let slice = std::slice::from_raw_parts(ptr, len as usize);
        let text = String::from_utf16_lossy(slice);
        (fns.ReleaseStringChars)(env, js, ptr);
        // 剔除嵌入 NUL，避免 CString::new 失败
        let clean = if text.as_bytes().contains(&0) {
            text.replace('\0', "")
        } else {
            text
        };
        CString::new(clean).ok()
    }
}

unsafe fn cstr_to_jstring(env: *mut JNIEnv, p: *const c_char) -> jstring {
    unsafe {
        let text = CStr::from_ptr(p).to_string_lossy();
        let u16s: Vec<u16> = text.encode_utf16().collect();
        let fns = &(**env).v1_6;
        (fns.NewString)(env, u16s.as_ptr(), u16s.len() as jsize)
    }
}

unsafe fn drop_surface_locked(env: *mut JNIEnv, slot: &mut Option<SendGlobalRef>) {
    if let Some(prev) = slot.take() {
        unsafe {
            // 先阻塞通知 mpv 停止绘制，再释放 JNI GlobalRef，防止 use-after-free。
            lp_set_surface(0, 0, 0, 0);
            ((**env).v1_6.DeleteGlobalRef)(env, prev.0 as jobject);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn JNI_OnLoad(vm: *mut JavaVM, _reserved: *mut c_void) -> jint {
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        av_jni_set_java_vm(vm.cast(), std::ptr::null_mut());
    }));
    JNI_VERSION_1_6
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_xyz_linplayer_app_core_Native_abiVersion(
    _env: *mut JNIEnv,
    _cls: jclass,
) -> jint {
    lp_abi_version() as jint
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_xyz_linplayer_app_core_Native_init(
    env: *mut JNIEnv,
    _cls: jclass,
    cfg: jstring,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| unsafe {
        let Some(c) = jstring_to_cstring(env, cfg) else {
            return -3;
        };
        lp_init(c.as_ptr()) as jint
    }))
    .unwrap_or(-99)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_xyz_linplayer_app_core_Native_call(
    env: *mut JNIEnv,
    _cls: jclass,
    seq: jlong,
    cmd: jstring,
    args: jstring,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| unsafe {
        let Some(c_cmd) = jstring_to_cstring(env, cmd) else {
            return -3;
        };
        let Some(c_args) = jstring_to_cstring(env, args) else {
            return -3;
        };
        lp_call(seq as i64, c_cmd.as_ptr(), c_args.as_ptr()) as jint
    }))
    .unwrap_or(-99)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_xyz_linplayer_app_core_Native_cancel(
    _env: *mut JNIEnv,
    _cls: jclass,
    seq: jlong,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        lp_cancel(seq as i64);
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_xyz_linplayer_app_core_Native_nextEvent(
    env: *mut JNIEnv,
    _cls: jclass,
    timeout_ms: jint,
) -> jstring {
    catch_unwind(AssertUnwindSafe(|| unsafe {
        let p: *mut c_char = lp_next_event(timeout_ms as i32);
        if p.is_null() {
            return std::ptr::null_mut();
        }
        let s = cstr_to_jstring(env, p);
        lp_free(p);
        s
    }))
    .unwrap_or(std::ptr::null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_xyz_linplayer_app_core_Native_shutdown(
    _env: *mut JNIEnv,
    _cls: jclass,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        lp_shutdown();
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_xyz_linplayer_app_core_Native_setSurface(
    env: *mut JNIEnv,
    _cls: jclass,
    surface: jobject,
    w: jint,
    h: jint,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| unsafe {
        let fns = &(**env).v1_6;
        let mut slot = SURFACE_REF.lock().unwrap_or_else(|e| e.into_inner());
        if surface.is_null() {
            drop_surface_locked(env, &mut slot);
            return 0;
        }
        if let Some(ref cur) = *slot {
            if (fns.IsSameObject)(env, cur.0 as jobject, surface) {
                return lp_set_surface(1, cur.0 as usize as i64, w as i32, h as i32) as jint;
            }
        }
        drop_surface_locked(env, &mut slot);
        let gref = (fns.NewGlobalRef)(env, surface);
        if gref.is_null() {
            return -1;
        }
        let ptr = gref as *mut c_void;
        *slot = Some(SendGlobalRef(ptr));
        lp_set_surface(1, ptr as usize as i64, w as i32, h as i32) as jint
    }))
    .unwrap_or(-99)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_xyz_linplayer_app_core_Native_switchSurface(
    env: *mut JNIEnv,
    _cls: jclass,
    surface: jobject,
    w: jint,
    h: jint,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| unsafe {
        let fns = &(**env).v1_6;
        let mut slot = SURFACE_REF.lock().unwrap_or_else(|e| e.into_inner());
        if surface.is_null() {
            drop_surface_locked(env, &mut slot);
            return 0;
        }
        if let Some(ref cur) = *slot {
            if (fns.IsSameObject)(env, cur.0 as jobject, surface) {
                return lp_set_surface(1, cur.0 as usize as i64, w as i32, h as i32) as jint;
            }
        }
        let next = (fns.NewGlobalRef)(env, surface);
        if next.is_null() {
            return -1;
        }
        let rc = lp_set_surface(3, next as usize as i64, w as i32, h as i32);
        if rc == 0 {
            if let Some(prev) = slot.replace(SendGlobalRef(next as *mut c_void)) {
                (fns.DeleteGlobalRef)(env, prev.0 as jobject);
            }
        } else {
            (fns.DeleteGlobalRef)(env, next);
        }
        rc as jint
    }))
    .unwrap_or(-99)
}
