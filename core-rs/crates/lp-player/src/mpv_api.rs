//! 统一 libmpv FFI 适配层：
//! - Android：直接链接已由 lp-ffi/build.rs 声明的 `libmpv.so`；
//! - Windows：按需动态加载 `libmpv-2.dll`（exe 同级 → third_party/libmpv → 系统搜索路径），
//!   既与 IAT 调用等价，又避免 `cargo test` 在无 DLL 目录报 STATUS_DLL_NOT_FOUND。

use std::ffi::{CStr, CString, c_char, c_double, c_int, c_longlong, c_uint, c_void};
use std::sync::OnceLock;

pub const MPV_RENDER_PARAM_INVALID: c_int = 0;
pub const MPV_RENDER_PARAM_API_TYPE: c_int = 1;
pub const MPV_RENDER_PARAM_OPENGL_INIT_PARAMS: c_int = 2;
pub const MPV_RENDER_PARAM_OPENGL_FBO: c_int = 3;
pub const MPV_RENDER_PARAM_FLIP_Y: c_int = 4;
pub const MPV_RENDER_PARAM_ADVANCED_CONTROL: c_int = 10;
pub const MPV_RENDER_PARAM_NEXT_FRAME_INFO: c_int = 11;
pub const MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME: c_int = 12;

pub const MPV_RENDER_FRAME_INFO_REDRAW: u64 = 2;

pub const EV_NONE: c_int = 0;
pub const EV_LOG_MESSAGE: c_int = 2;
pub const EV_START_FILE: c_int = 6;
pub const EV_END_FILE: c_int = 7;
pub const EV_FILE_LOADED: c_int = 8;
pub const EV_PLAYBACK_RESTART: c_int = 21;

#[repr(C)]
pub struct MpvRenderParam {
    pub r#type: c_int,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct MpvOpenGLInitParams {
    pub get_proc_address: Option<unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void>,
    pub get_proc_address_ctx: *mut c_void,
    pub extra_exts: *const c_char,
}

#[repr(C)]
pub struct MpvOpenGLFbo {
    pub fbo: c_int,
    pub w: c_int,
    pub h: c_int,
    pub internal_format: c_int,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct MpvRenderFrameInfo {
    pub flags: u64,
    pub target_time: i64,
}

#[repr(C)]
pub struct MpvEvent {
    pub event_id: c_int,
    pub error: c_int,
    pub reply_userdata: u64,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct MpvEventLogMessage {
    pub prefix: *const c_char,
    pub level: *const c_char,
    pub text: *const c_char,
    pub log_level: c_int,
}

#[derive(Clone, Copy)]
pub struct MpvHandle(pub *mut c_void);
unsafe impl Send for MpvHandle {}
unsafe impl Sync for MpvHandle {}

#[derive(Clone, Copy)]
pub struct RenderCtxHandle(pub *mut c_void);
unsafe impl Send for RenderCtxHandle {}
unsafe impl Sync for RenderCtxHandle {}

pub struct MpvApi {
    mpv_create: unsafe extern "C" fn() -> *mut c_void,
    mpv_initialize: unsafe extern "C" fn(*mut c_void) -> c_int,
    mpv_set_option_string: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
    mpv_set_property_string:
        unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
    mpv_get_property_string: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_char,
    mpv_command: unsafe extern "C" fn(*mut c_void, *const *const c_char) -> c_int,
    mpv_request_log_messages: unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int,
    mpv_free: unsafe extern "C" fn(*mut c_void),
    mpv_wakeup: unsafe extern "C" fn(*mut c_void),
    mpv_wait_event: unsafe extern "C" fn(*mut c_void, c_double) -> *mut MpvEvent,
    mpv_terminate_destroy: unsafe extern "C" fn(*mut c_void),
    mpv_get_time_ns: Option<unsafe extern "C" fn(*mut c_void) -> c_longlong>,
    mpv_get_time_us: Option<unsafe extern "C" fn(*mut c_void) -> c_longlong>,
    mpv_render_context_create:
        unsafe extern "C" fn(*mut *mut c_void, *mut c_void, *mut MpvRenderParam) -> c_int,
    mpv_render_context_render: unsafe extern "C" fn(*mut c_void, *mut MpvRenderParam) -> c_int,
    mpv_render_context_get_info: unsafe extern "C" fn(*mut c_void, MpvRenderParam) -> c_int,
    mpv_render_context_update: unsafe extern "C" fn(*mut c_void) -> u64,
    mpv_render_context_report_swap: unsafe extern "C" fn(*mut c_void),
    mpv_render_context_free: unsafe extern "C" fn(*mut c_void),
}

unsafe impl Send for MpvApi {}
unsafe impl Sync for MpvApi {}

#[cfg(target_os = "android")]
unsafe extern "C" {
    fn mpv_create() -> *mut c_void;
    fn mpv_initialize(ctx: *mut c_void) -> c_int;
    fn mpv_set_option_string(ctx: *mut c_void, name: *const c_char, data: *const c_char) -> c_int;
    fn mpv_set_property_string(
        ctx: *mut c_void,
        name: *const c_char,
        data: *const c_char,
    ) -> c_int;
    fn mpv_get_property_string(ctx: *mut c_void, name: *const c_char) -> *mut c_char;
    fn mpv_command(ctx: *mut c_void, args: *const *const c_char) -> c_int;
    fn mpv_request_log_messages(ctx: *mut c_void, min_level: *const c_char) -> c_int;
    fn mpv_free(data: *mut c_void);
    fn mpv_wakeup(ctx: *mut c_void);
    fn mpv_wait_event(ctx: *mut c_void, timeout: c_double) -> *mut MpvEvent;
    fn mpv_terminate_destroy(ctx: *mut c_void);
    fn mpv_get_time_us(ctx: *mut c_void) -> c_longlong;
    fn mpv_render_context_create(
        res: *mut *mut c_void,
        mpv: *mut c_void,
        params: *mut MpvRenderParam,
    ) -> c_int;
    fn mpv_render_context_render(ctx: *mut c_void, params: *mut MpvRenderParam) -> c_int;
    fn mpv_render_context_get_info(ctx: *mut c_void, param: MpvRenderParam) -> c_int;
    fn mpv_render_context_update(ctx: *mut c_void) -> u64;
    fn mpv_render_context_report_swap(ctx: *mut c_void);
    fn mpv_render_context_free(ctx: *mut c_void);
}

#[cfg(windows)]
unsafe extern "system" {
    fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *const c_void;
}

#[cfg(not(any(windows, target_os = "android")))]
unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

static API: OnceLock<Result<MpvApi, String>> = OnceLock::new();

pub fn api() -> Result<&'static MpvApi, String> {
    match API.get_or_init(load_api) {
        Ok(a) => Ok(a),
        Err(e) => Err(e.clone()),
    }
}

#[cfg(target_os = "android")]
fn load_api() -> Result<MpvApi, String> {
    Ok(MpvApi {
        mpv_create,
        mpv_initialize,
        mpv_set_option_string,
        mpv_set_property_string,
        mpv_get_property_string,
        mpv_command,
        mpv_request_log_messages,
        mpv_free,
        mpv_wakeup,
        mpv_wait_event,
        mpv_terminate_destroy,
        mpv_get_time_ns: None,
        mpv_get_time_us: Some(mpv_get_time_us),
        mpv_render_context_create,
        mpv_render_context_render,
        mpv_render_context_get_info,
        mpv_render_context_update,
        mpv_render_context_report_swap,
        mpv_render_context_free,
    })
}

#[cfg(windows)]
fn load_api() -> Result<MpvApi, String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("libmpv-2.dll"));
            candidates.push(dir.join("mpv-2.dll"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("third_party").join("libmpv").join("libmpv-2.dll"));
        if let Some(p) = cwd.parent() {
            candidates.push(p.join("third_party").join("libmpv").join("libmpv-2.dll"));
        }
    }
    candidates.push(PathBuf::from("libmpv-2.dll"));
    candidates.push(PathBuf::from("mpv-2.dll"));

    let mut module: *mut c_void = std::ptr::null_mut();
    for cand in &candidates {
        let wp = wide(cand.as_os_str());
        let h = unsafe { LoadLibraryW(wp.as_ptr()) };
        if !h.is_null() {
            module = h;
            break;
        }
    }
    if module.is_null() {
        return Err("未能加载 libmpv-2.dll，请确认该文件与程序位于同一目录".into());
    }

    macro_rules! sym {
        ($name:literal) => {{
            let p = unsafe { GetProcAddress(module, concat!($name, "\0").as_ptr()) };
            if p.is_null() {
                return Err(format!("libmpv-2.dll 缺少导出符号: {}", $name));
            }
            unsafe { std::mem::transmute(p) }
        }};
    }
    macro_rules! opt_sym {
        ($name:literal) => {{
            let p = unsafe { GetProcAddress(module, concat!($name, "\0").as_ptr()) };
            if p.is_null() {
                None
            } else {
                Some(unsafe { std::mem::transmute(p) })
            }
        }};
    }

    Ok(MpvApi {
        mpv_create: sym!("mpv_create"),
        mpv_initialize: sym!("mpv_initialize"),
        mpv_set_option_string: sym!("mpv_set_option_string"),
        mpv_set_property_string: sym!("mpv_set_property_string"),
        mpv_get_property_string: sym!("mpv_get_property_string"),
        mpv_command: sym!("mpv_command"),
        mpv_request_log_messages: sym!("mpv_request_log_messages"),
        mpv_free: sym!("mpv_free"),
        mpv_wakeup: sym!("mpv_wakeup"),
        mpv_wait_event: sym!("mpv_wait_event"),
        mpv_terminate_destroy: sym!("mpv_terminate_destroy"),
        mpv_get_time_ns: opt_sym!("mpv_get_time_ns"),
        mpv_get_time_us: opt_sym!("mpv_get_time_us"),
        mpv_render_context_create: sym!("mpv_render_context_create"),
        mpv_render_context_render: sym!("mpv_render_context_render"),
        mpv_render_context_get_info: sym!("mpv_render_context_get_info"),
        mpv_render_context_update: sym!("mpv_render_context_update"),
        mpv_render_context_report_swap: sym!("mpv_render_context_report_swap"),
        mpv_render_context_free: sym!("mpv_render_context_free"),
    })
}

#[cfg(not(any(windows, target_os = "android")))]
fn load_api() -> Result<MpvApi, String> {
    let mut module: *mut c_void = std::ptr::null_mut();
    for name in [b"libmpv.so.2\0".as_slice(), b"libmpv.so.1\0", b"libmpv.so\0"] {
        let h = unsafe { dlopen(name.as_ptr().cast(), 2) };
        if !h.is_null() {
            module = h;
            break;
        }
    }
    if module.is_null() {
        return Err("未能加载 libmpv.so".into());
    }
    macro_rules! sym {
        ($name:literal) => {{
            let p = unsafe { dlsym(module, concat!($name, "\0").as_ptr().cast()) };
            if p.is_null() {
                return Err(format!("libmpv.so 缺少导出符号: {}", $name));
            }
            unsafe { std::mem::transmute(p) }
        }};
    }
    macro_rules! opt_sym {
        ($name:literal) => {{
            let p = unsafe { dlsym(module, concat!($name, "\0").as_ptr().cast()) };
            if p.is_null() {
                None
            } else {
                Some(unsafe { std::mem::transmute(p) })
            }
        }};
    }
    Ok(MpvApi {
        mpv_create: sym!("mpv_create"),
        mpv_initialize: sym!("mpv_initialize"),
        mpv_set_option_string: sym!("mpv_set_option_string"),
        mpv_set_property_string: sym!("mpv_set_property_string"),
        mpv_get_property_string: sym!("mpv_get_property_string"),
        mpv_command: sym!("mpv_command"),
        mpv_request_log_messages: sym!("mpv_request_log_messages"),
        mpv_free: sym!("mpv_free"),
        mpv_wakeup: sym!("mpv_wakeup"),
        mpv_wait_event: sym!("mpv_wait_event"),
        mpv_terminate_destroy: sym!("mpv_terminate_destroy"),
        mpv_get_time_ns: opt_sym!("mpv_get_time_ns"),
        mpv_get_time_us: opt_sym!("mpv_get_time_us"),
        mpv_render_context_create: sym!("mpv_render_context_create"),
        mpv_render_context_render: sym!("mpv_render_context_render"),
        mpv_render_context_get_info: sym!("mpv_render_context_get_info"),
        mpv_render_context_update: sym!("mpv_render_context_update"),
        mpv_render_context_report_swap: sym!("mpv_render_context_report_swap"),
        mpv_render_context_free: sym!("mpv_render_context_free"),
    })
}

impl MpvApi {
    pub fn create(&self) -> Option<MpvHandle> {
        let p = unsafe { (self.mpv_create)() };
        if p.is_null() {
            None
        } else {
            Some(MpvHandle(p))
        }
    }

    pub fn initialize(&self, h: MpvHandle) -> c_int {
        unsafe { (self.mpv_initialize)(h.0) }
    }

    pub fn set_option_string(&self, h: MpvHandle, key: &str, val: &str) -> c_int {
        let (Ok(ck), Ok(cv)) = (CString::new(key), CString::new(val)) else {
            return -4;
        };
        unsafe { (self.mpv_set_option_string)(h.0, ck.as_ptr(), cv.as_ptr()) }
    }

    pub fn set_property_string(&self, h: MpvHandle, key: &str, val: &str) -> c_int {
        let (Ok(ck), Ok(cv)) = (CString::new(key), CString::new(val)) else {
            return -4;
        };
        unsafe { (self.mpv_set_property_string)(h.0, ck.as_ptr(), cv.as_ptr()) }
    }

    pub fn get_property_string(&self, h: MpvHandle, key: &str) -> Option<String> {
        let ck = CString::new(key).ok()?;
        let p = unsafe { (self.mpv_get_property_string)(h.0, ck.as_ptr()) };
        if p.is_null() {
            return None;
        }
        let s = unsafe { CStr::from_ptr(p).to_string_lossy().into_owned() };
        unsafe { (self.mpv_free)(p.cast()) };
        Some(s)
    }

    pub fn command(&self, h: MpvHandle, args: &[&str]) -> c_int {
        let mut cstrs = Vec::with_capacity(args.len());
        for &a in args {
            let Ok(cs) = CString::new(a) else {
                return -4;
            };
            cstrs.push(cs);
        }
        let mut ptrs: Vec<*const c_char> = cstrs.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        unsafe { (self.mpv_command)(h.0, ptrs.as_ptr()) }
    }

    pub fn request_log_messages(&self, h: MpvHandle, min_level: &str) -> c_int {
        let Ok(c) = CString::new(min_level) else {
            return -4;
        };
        unsafe { (self.mpv_request_log_messages)(h.0, c.as_ptr()) }
    }

    pub fn wakeup(&self, h: MpvHandle) {
        unsafe { (self.mpv_wakeup)(h.0) };
    }

    pub fn wait_event(&self, h: MpvHandle, timeout: f64) -> Option<(c_int, Option<(String, String)>)> {
        let ev = unsafe { (self.mpv_wait_event)(h.0, timeout) };
        if ev.is_null() {
            return None;
        }
        let id = unsafe { (*ev).event_id };
        if id == EV_LOG_MESSAGE {
            let d = unsafe { (*ev).data as *const MpvEventLogMessage };
            if !d.is_null() {
                let pfx = unsafe {
                    if (*d).prefix.is_null() {
                        String::new()
                    } else {
                        CStr::from_ptr((*d).prefix).to_string_lossy().into_owned()
                    }
                };
                let txt = unsafe {
                    if (*d).text.is_null() {
                        String::new()
                    } else {
                        CStr::from_ptr((*d).text).to_string_lossy().into_owned()
                    }
                };
                return Some((id, Some((pfx, txt))));
            }
        }
        Some((id, None))
    }

    pub fn terminate_destroy(&self, h: MpvHandle) {
        unsafe { (self.mpv_terminate_destroy)(h.0) };
    }

    pub fn get_time_ns(&self, h: MpvHandle) -> i64 {
        if let Some(f) = self.mpv_get_time_ns {
            unsafe { f(h.0) as i64 }
        } else if let Some(f) = self.mpv_get_time_us {
            unsafe { (f(h.0) as i64) * 1000 }
        } else {
            0
        }
    }

    pub fn rc_create(
        &self,
        mpv: MpvHandle,
        gpa: *mut c_void,
        gpa_ctx: *mut c_void,
    ) -> Result<RenderCtxHandle, c_int> {
        let gpa_fn = if gpa.is_null() {
            None
        } else {
            Some(unsafe {
                std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
                >(gpa)
            })
        };
        let mut gl = MpvOpenGLInitParams {
            get_proc_address: gpa_fn,
            get_proc_address_ctx: gpa_ctx,
            extra_exts: std::ptr::null(),
        };
        let mut adv: c_int = 1;
        let api_type = b"opengl\0";
        let mut params = [
            MpvRenderParam {
                r#type: MPV_RENDER_PARAM_API_TYPE,
                data: api_type.as_ptr() as *mut c_void,
            },
            MpvRenderParam {
                r#type: MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                data: (&mut gl as *mut MpvOpenGLInitParams).cast(),
            },
            MpvRenderParam {
                r#type: MPV_RENDER_PARAM_ADVANCED_CONTROL,
                data: (&mut adv as *mut c_int).cast(),
            },
            MpvRenderParam {
                r#type: MPV_RENDER_PARAM_INVALID,
                data: std::ptr::null_mut(),
            },
        ];
        let mut out: *mut c_void = std::ptr::null_mut();
        let rc = unsafe { (self.mpv_render_context_create)(&mut out, mpv.0, params.as_mut_ptr()) };
        if rc < 0 || out.is_null() {
            Err(rc)
        } else {
            Ok(RenderCtxHandle(out))
        }
    }

    pub fn rc_update(&self, rc: RenderCtxHandle) -> u64 {
        unsafe { (self.mpv_render_context_update)(rc.0) }
    }

    pub fn rc_next_frame(&self, rc: RenderCtxHandle) -> Option<MpvRenderFrameInfo> {
        let mut fi = MpvRenderFrameInfo::default();
        let p = MpvRenderParam {
            r#type: MPV_RENDER_PARAM_NEXT_FRAME_INFO,
            data: (&mut fi as *mut MpvRenderFrameInfo).cast(),
        };
        let r = unsafe { (self.mpv_render_context_get_info)(rc.0, p) };
        if r < 0 { None } else { Some(fi) }
    }

    pub fn rc_render(
        &self,
        rc: RenderCtxHandle,
        fbo: c_uint,
        w: c_int,
        h: c_int,
        flip: c_int,
        block: c_int,
    ) -> c_int {
        let mut f = MpvOpenGLFbo {
            fbo: fbo as c_int,
            w,
            h,
            internal_format: 0,
        };
        let mut fy = flip;
        let mut bl = block;
        let mut params = [
            MpvRenderParam {
                r#type: MPV_RENDER_PARAM_OPENGL_FBO,
                data: (&mut f as *mut MpvOpenGLFbo).cast(),
            },
            MpvRenderParam {
                r#type: MPV_RENDER_PARAM_FLIP_Y,
                data: (&mut fy as *mut c_int).cast(),
            },
            MpvRenderParam {
                r#type: MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                data: (&mut bl as *mut c_int).cast(),
            },
            MpvRenderParam {
                r#type: MPV_RENDER_PARAM_INVALID,
                data: std::ptr::null_mut(),
            },
        ];
        unsafe { (self.mpv_render_context_render)(rc.0, params.as_mut_ptr()) }
    }

    pub fn rc_report_swap(&self, rc: RenderCtxHandle) {
        unsafe { (self.mpv_render_context_report_swap)(rc.0) };
    }

    pub fn rc_free(&self, rc: RenderCtxHandle) {
        unsafe { (self.mpv_render_context_free)(rc.0) };
    }
}

pub fn gl_strings(gpa: *mut c_void, gpa_ctx: *mut c_void) -> Option<(String, String, String)> {
    if gpa.is_null() {
        return None;
    }
    unsafe {
        type GpaFn = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void;
        type GetStringFn = unsafe extern "C" fn(u32) -> *const c_char;
        let get_proc: GpaFn = std::mem::transmute(gpa);
        let p = get_proc(gpa_ctx, b"glGetString\0".as_ptr().cast());
        if p.is_null() {
            return None;
        }
        let gs: GetStringFn = std::mem::transmute(p);
        let read = |code: u32| -> String {
            let s = gs(code);
            if s.is_null() {
                String::new()
            } else {
                CStr::from_ptr(s).to_string_lossy().into_owned()
            }
        };
        Some((read(0x1F02), read(0x1F01), read(0x8B8C)))
    }
}
