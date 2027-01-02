//! Android ExoPlayer 特效字幕 libass 桥（复用 libmpv.so 已导出的 ass_* 符号，对齐 core/ffi/libass_android.go）。

use std::ffi::{CStr, c_char, c_double, c_int, c_longlong, c_uchar, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;

use jni_sys::{
    JNI_ABORT, JNIEnv, jboolean, jbyteArray, jclass, jdouble, jint, jlong, jobject, jstring,
};

#[repr(C)]
struct AssLibrary {
    _private: [u8; 0],
}
#[repr(C)]
struct AssRenderer {
    _private: [u8; 0],
}
#[repr(C)]
struct AssTrack {
    _private: [u8; 0],
}

#[repr(C)]
struct AssImage {
    w: c_int,
    h: c_int,
    stride: c_int,
    bitmap: *const c_uchar,
    color: u32,
    dst_x: c_int,
    dst_y: c_int,
    next: *mut AssImage,
    kind: c_int,
}

#[repr(C)]
#[derive(Default)]
struct AndroidBitmapInfo {
    width: u32,
    height: u32,
    stride: u32,
    format: i32,
    flags: u32,
}

const ANDROID_BITMAP_RESULT_SUCCESS: c_int = 0;
const ANDROID_BITMAP_FORMAT_RGBA_8888: i32 = 1;
const LPA_FONTPROVIDER_NONE: c_int = 0;
const LPA_VER_MIN: c_int = 0x0100_0000;
const LPA_VER_MAX: c_int = 0x01FF_FFFF;

unsafe extern "C" {
    fn ass_library_version() -> c_int;
    fn ass_library_init() -> *mut AssLibrary;
    fn ass_set_fonts_dir(lib: *mut AssLibrary, dir: *const c_char);
    fn ass_set_extract_fonts(lib: *mut AssLibrary, extract: c_int);
    fn ass_add_font(
        lib: *mut AssLibrary,
        name: *const c_char,
        data: *const c_char,
        data_size: c_int,
    );
    fn ass_clear_fonts(lib: *mut AssLibrary);
    fn ass_renderer_init(lib: *mut AssLibrary) -> *mut AssRenderer;
    fn ass_renderer_done(rend: *mut AssRenderer);
    fn ass_set_frame_size(rend: *mut AssRenderer, w: c_int, h: c_int);
    fn ass_set_storage_size(rend: *mut AssRenderer, w: c_int, h: c_int);
    fn ass_set_pixel_aspect(rend: *mut AssRenderer, par: c_double);
    fn ass_set_fonts(
        rend: *mut AssRenderer,
        default_font: *const c_char,
        default_family: *const c_char,
        dfp: c_int,
        config: *const c_char,
        update: c_int,
    );
    fn ass_new_track(lib: *mut AssLibrary) -> *mut AssTrack;
    fn ass_read_memory(
        lib: *mut AssLibrary,
        buf: *mut c_char,
        bufsize: usize,
        codepage: *const c_char,
    ) -> *mut AssTrack;
    fn ass_free_track(track: *mut AssTrack);
    fn ass_process_codec_private(track: *mut AssTrack, data: *const c_char, size: c_int);
    fn ass_process_chunk(
        track: *mut AssTrack,
        data: *const c_char,
        size: c_int,
        timecode: c_longlong,
        duration: c_longlong,
    );
    fn ass_render_frame(
        rend: *mut AssRenderer,
        track: *mut AssTrack,
        now: c_longlong,
        detect_change: *mut c_int,
    ) -> *mut AssImage;
    fn ass_set_font_scale(rend: *mut AssRenderer, font_scale: c_double);
    fn ass_set_line_position(rend: *mut AssRenderer, line_position: c_double);

    fn AndroidBitmap_getInfo(
        env: *mut JNIEnv,
        jbitmap: jobject,
        info: *mut AndroidBitmapInfo,
    ) -> c_int;
    fn AndroidBitmap_lockPixels(
        env: *mut JNIEnv,
        jbitmap: jobject,
        addr_ptr: *mut *mut c_void,
    ) -> c_int;
    fn AndroidBitmap_unlockPixels(env: *mut JNIEnv, jbitmap: jobject) -> c_int;
}

struct AssState {
    lib: *mut AssLibrary,
    rend: *mut AssRenderer,
    track: *mut AssTrack,
    painted: bool,
    dirty_x0: i32,
    dirty_y0: i32,
    dirty_x1: i32,
    dirty_y1: i32,
    font_scale: f64,
    line_pos: f64,
}

unsafe impl Send for AssState {}

impl AssState {
    const fn new() -> Self {
        Self {
            lib: std::ptr::null_mut(),
            rend: std::ptr::null_mut(),
            track: std::ptr::null_mut(),
            painted: false,
            dirty_x0: 0,
            dirty_y0: 0,
            dirty_x1: 0,
            dirty_y1: 0,
            font_scale: 1.0,
            line_pos: 0.0,
        }
    }

    fn dirty_reset(&mut self) {
        self.dirty_x0 = 0;
        self.dirty_y0 = 0;
        self.dirty_x1 = 0;
        self.dirty_y1 = 0;
    }

    fn dirty_add(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) {
        if self.dirty_x1 <= self.dirty_x0 || self.dirty_y1 <= self.dirty_y0 {
            self.dirty_x0 = x0;
            self.dirty_y0 = y0;
            self.dirty_x1 = x1;
            self.dirty_y1 = y1;
            return;
        }
        self.dirty_x0 = self.dirty_x0.min(x0);
        self.dirty_y0 = self.dirty_y0.min(y0);
        self.dirty_x1 = self.dirty_x1.max(x1);
        self.dirty_y1 = self.dirty_y1.max(y1);
    }

    unsafe fn apply_style(&mut self) {
        if self.rend.is_null() {
            return;
        }
        unsafe {
            ass_set_font_scale(self.rend, self.font_scale);
            ass_set_line_position(self.rend, self.line_pos);
        }
        self.painted = false;
        self.dirty_reset();
    }

    unsafe fn free_session(&mut self) {
        unsafe {
            if !self.track.is_null() {
                ass_free_track(self.track);
                self.track = std::ptr::null_mut();
            }
            if !self.rend.is_null() {
                ass_renderer_done(self.rend);
                self.rend = std::ptr::null_mut();
            }
        }
        self.painted = false;
        self.dirty_reset();
    }

    unsafe fn init_renderer(&mut self, fonts_dir: *const c_char) -> i32 {
        unsafe {
            if self.lib.is_null() {
                let ver = ass_library_version();
                if !(LPA_VER_MIN..=LPA_VER_MAX).contains(&ver) {
                    return -2;
                }
                self.lib = ass_library_init();
                if self.lib.is_null() {
                    return -1;
                }
                ass_set_extract_fonts(self.lib, 1);
            }
            if !fonts_dir.is_null() && *fonts_dir != 0 {
                ass_set_fonts_dir(self.lib, fonts_dir);
            }
            if self.rend.is_null() {
                self.rend = ass_renderer_init(self.lib);
                if self.rend.is_null() {
                    return -1;
                }
                let sans = c"sans-serif".as_ptr();
                ass_set_fonts(
                    self.rend,
                    std::ptr::null(),
                    sans,
                    LPA_FONTPROVIDER_NONE,
                    std::ptr::null(),
                    1,
                );
                ass_set_pixel_aspect(self.rend, 1.0);
                self.apply_style();
            }
            0
        }
    }
}

static ASS: Mutex<AssState> = Mutex::new(AssState::new());

unsafe fn blend_image(
    st: &mut AssState,
    dst: *mut u8,
    dst_stride: usize,
    dst_w: i32,
    dst_h: i32,
    img: &AssImage,
) {
    let opacity = 255 - (img.color & 0xFF);
    let r = (img.color >> 24) & 0xFF;
    let g = (img.color >> 16) & 0xFF;
    let b = (img.color >> 8) & 0xFF;
    if opacity == 0 || img.w <= 0 || img.h <= 0 || img.bitmap.is_null() {
        return;
    }

    let mut x0 = img.dst_x;
    let mut y0 = img.dst_y;
    let mut w = img.w;
    let mut h = img.h;
    let mut src_off_x: usize = 0;
    let mut src_off_y: usize = 0;

    if x0 < 0 {
        src_off_x = (-x0) as usize;
        w += x0;
        x0 = 0;
    }
    if y0 < 0 {
        src_off_y = (-y0) as usize;
        h += y0;
        y0 = 0;
    }
    if x0 + w > dst_w {
        w = dst_w - x0;
    }
    if y0 + h > dst_h {
        h = dst_h - y0;
    }
    if w <= 0 || h <= 0 || img.stride <= 0 {
        return;
    }

    st.dirty_add(x0, y0, x0 + w, y0 + h);
    let src_stride = img.stride as usize;
    unsafe {
        for y in 0..(h as usize) {
            let src_row = img.bitmap.add((src_off_y + y) * src_stride + src_off_x);
            let dst_row = dst.add((y0 as usize + y) * dst_stride + (x0 as usize) * 4);
            for x in 0..(w as usize) {
                // 精确整除 255：对任意 0 <= v <= 65025，((v + 1 + (v >> 8)) >> 8) 严格等价于 v / 255
                let k_num = (*src_row.add(x) as u32) * opacity;
                let k = (k_num + 1 + (k_num >> 8)) >> 8;
                if k == 0 {
                    continue;
                }
                let px = dst_row.add(x * 4);
                let inv = 255 - k;
                let r_num = k * r + inv * (*px as u32);
                let g_num = k * g + inv * (*px.add(1) as u32);
                let b_num = k * b + inv * (*px.add(2) as u32);
                let a_num = k * 255 + inv * (*px.add(3) as u32);
                *px = ((r_num + 1 + (r_num >> 8)) >> 8) as u8;
                *px.add(1) = ((g_num + 1 + (g_num >> 8)) >> 8) as u8;
                *px.add(2) = ((b_num + 1 + (b_num >> 8)) >> 8) as u8;
                *px.add(3) = ((a_num + 1 + (a_num >> 8)) >> 8) as u8;
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_xyz_linplayer_app_core_Native_assVersion(
    _env: *mut JNIEnv,
    _cls: jclass,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| unsafe { ass_library_version() as jint })).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_xyz_linplayer_app_core_Native_assOpen(
    env: *mut JNIEnv,
    _cls: jclass,
    header: jbyteArray,
    fonts_dir: jstring,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| unsafe {
        let fns = &(**env).v1_6;
        let fd_ptr = if !fonts_dir.is_null() {
            (fns.GetStringUTFChars)(env, fonts_dir, std::ptr::null_mut())
        } else {
            std::ptr::null()
        };

        let rc = {
            let mut st = ASS.lock().unwrap_or_else(|e| e.into_inner());
            st.free_session();
            let mut rc = st.init_renderer(fd_ptr);
            if rc == 0 {
                st.track = ass_new_track(st.lib);
                if st.track.is_null() {
                    rc = -1;
                } else if !header.is_null() {
                    let n = (fns.GetArrayLength)(env, header);
                    let p = (fns.GetByteArrayElements)(env, header, std::ptr::null_mut());
                    if !p.is_null() && n > 0 {
                        ass_process_codec_private(st.track, p.cast(), n);
                    }
                    if !p.is_null() {
                        (fns.ReleaseByteArrayElements)(env, header, p, JNI_ABORT);
                    }
                }
            }
            rc
        };

        if !fd_ptr.is_null() {
            (fns.ReleaseStringUTFChars)(env, fonts_dir, fd_ptr);
        }
        rc as jint
    }))
    .unwrap_or(-1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_xyz_linplayer_app_core_Native_assOpenFile(
    env: *mut JNIEnv,
    _cls: jclass,
    file: jbyteArray,
    fonts_dir: jstring,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| unsafe {
        if file.is_null() {
            return -1;
        }
        let fns = &(**env).v1_6;
        let fd_ptr = if !fonts_dir.is_null() {
            (fns.GetStringUTFChars)(env, fonts_dir, std::ptr::null_mut())
        } else {
            std::ptr::null()
        };

        let rc = {
            let mut st = ASS.lock().unwrap_or_else(|e| e.into_inner());
            st.free_session();
            let mut rc = st.init_renderer(fd_ptr);
            if rc == 0 {
                let n = (fns.GetArrayLength)(env, file);
                let p = (fns.GetByteArrayElements)(env, file, std::ptr::null_mut());
                if !p.is_null() && n > 0 {
                    st.track = ass_read_memory(st.lib, p.cast(), n as usize, std::ptr::null());
                }
                if !p.is_null() {
                    (fns.ReleaseByteArrayElements)(env, file, p, JNI_ABORT);
                }
                if st.track.is_null() {
                    rc = -1;
                }
            }
            rc
        };

        if !fd_ptr.is_null() {
            (fns.ReleaseStringUTFChars)(env, fonts_dir, fd_ptr);
        }
        rc as jint
    }))
    .unwrap_or(-1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_xyz_linplayer_app_core_Native_assChunk(
    env: *mut JNIEnv,
    _cls: jclass,
    body: jbyteArray,
    start_ms: jlong,
    dur_ms: jlong,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        if body.is_null() {
            return;
        }
        let fns = &(**env).v1_6;
        let n = (fns.GetArrayLength)(env, body);
        let p = (fns.GetByteArrayElements)(env, body, std::ptr::null_mut());
        if !p.is_null() && n > 0 {
            let st = ASS.lock().unwrap_or_else(|e| e.into_inner());
            if !st.track.is_null() {
                ass_process_chunk(
                    st.track,
                    p.cast(),
                    n,
                    start_ms as c_longlong,
                    dur_ms as c_longlong,
                );
            }
        }
        if !p.is_null() {
            (fns.ReleaseByteArrayElements)(env, body, p, JNI_ABORT);
        }
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_xyz_linplayer_app_core_Native_assSetSize(
    _env: *mut JNIEnv,
    _cls: jclass,
    frame_w: jint,
    frame_h: jint,
    video_w: jint,
    video_h: jint,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        let mut st = ASS.lock().unwrap_or_else(|e| e.into_inner());
        if !st.rend.is_null() {
            ass_set_frame_size(st.rend, frame_w, frame_h);
            ass_set_storage_size(st.rend, video_w, video_h);
            st.painted = false;
            st.dirty_reset();
        }
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_xyz_linplayer_app_core_Native_assSetStyle(
    _env: *mut JNIEnv,
    _cls: jclass,
    scale: jdouble,
    position: jint,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        let mut st = ASS.lock().unwrap_or_else(|e| e.into_inner());
        st.font_scale = if scale > 0.0 { scale } else { 1.0 };
        st.line_pos = (100.0 - position as f64).clamp(0.0, 100.0);
        st.apply_style();
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_xyz_linplayer_app_core_Native_assChanged(
    _env: *mut JNIEnv,
    _cls: jclass,
    pos_ms: jlong,
) -> jboolean {
    catch_unwind(AssertUnwindSafe(|| unsafe {
        let st = ASS.lock().unwrap_or_else(|e| e.into_inner());
        if st.rend.is_null() || st.track.is_null() {
            return false;
        }
        let mut changed: c_int = 0;
        ass_render_frame(st.rend, st.track, pos_ms as c_longlong, &mut changed);
        changed != 0
    }))
    .unwrap_or(false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_xyz_linplayer_app_core_Native_assRender(
    env: *mut JNIEnv,
    _cls: jclass,
    bitmap: jobject,
    pos_ms: jlong,
    force: jboolean,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| unsafe {
        if bitmap.is_null() {
            return -1;
        }
        let mut info = AndroidBitmapInfo::default();
        if AndroidBitmap_getInfo(env, bitmap, &mut info) != ANDROID_BITMAP_RESULT_SUCCESS {
            return -1;
        }
        if info.format != ANDROID_BITMAP_FORMAT_RGBA_8888 {
            return -1;
        }

        let mut st = ASS.lock().unwrap_or_else(|e| e.into_inner());
        if st.rend.is_null() || st.track.is_null() {
            return -1;
        }
        let mut changed: c_int = 0;
        let img = ass_render_frame(st.rend, st.track, pos_ms as c_longlong, &mut changed);
        if changed == 0 && !force && st.painted {
            return 0;
        }
        if img.is_null() && !st.painted && !force {
            return 0;
        }

        let mut pixels: *mut c_void = std::ptr::null_mut();
        if AndroidBitmap_lockPixels(env, bitmap, &mut pixels) != ANDROID_BITMAP_RESULT_SUCCESS
            || pixels.is_null()
        {
            return -1;
        }
        let dst = pixels.cast::<u8>();
        let stride = info.stride as usize;
        let height = info.height as usize;

        if force || st.dirty_x1 <= st.dirty_x0 {
            std::ptr::write_bytes(dst, 0, stride * height);
        } else {
            let y0 = st.dirty_y0.max(0) as usize;
            let y1 = (st.dirty_y1.max(0) as usize).min(height);
            let x0 = st.dirty_x0.max(0) as usize;
            let x1 = (st.dirty_x1.max(0) as usize).min(info.width as usize);
            if x1 > x0 {
                let row_bytes = (x1 - x0) * 4;
                for y in y0..y1 {
                    std::ptr::write_bytes(dst.add(y * stride + x0 * 4), 0, row_bytes);
                }
            }
        }
        st.dirty_reset();

        let mut n = 0usize;
        let mut cur = img;
        while !cur.is_null() {
            blend_image(
                &mut st,
                dst,
                stride,
                info.width as i32,
                info.height as i32,
                &*cur,
            );
            cur = (*cur).next;
            n += 1;
        }
        let _ = AndroidBitmap_unlockPixels(env, bitmap);
        st.painted = n > 0;
        1
    }))
    .unwrap_or(-1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_xyz_linplayer_app_core_Native_assClose(
    _env: *mut JNIEnv,
    _cls: jclass,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        let mut st = ASS.lock().unwrap_or_else(|e| e.into_inner());
        st.free_session();
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_xyz_linplayer_app_core_Native_assAddFont(
    env: *mut JNIEnv,
    _cls: jclass,
    name: jstring,
    data: jbyteArray,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| unsafe {
        if name.is_null() || data.is_null() {
            return -1;
        }
        let fns = &(**env).v1_6;
        let nm = (fns.GetStringUTFChars)(env, name, std::ptr::null_mut());
        let n = (fns.GetArrayLength)(env, data);
        let p = (fns.GetByteArrayElements)(env, data, std::ptr::null_mut());

        let rc = if !nm.is_null() && !p.is_null() && n > 0 {
            let mut st = ASS.lock().unwrap_or_else(|e| e.into_inner());
            if st.lib.is_null() {
                st.lib = ass_library_init();
                if !st.lib.is_null() {
                    ass_set_extract_fonts(st.lib, 1);
                }
            }
            if !st.lib.is_null() {
                let _ = CStr::from_ptr(nm);
                ass_add_font(st.lib, nm, p.cast(), n);
                0
            } else {
                -1
            }
        } else {
            -1
        };

        if !p.is_null() {
            (fns.ReleaseByteArrayElements)(env, data, p, JNI_ABORT);
        }
        if !nm.is_null() {
            (fns.ReleaseStringUTFChars)(env, name, nm);
        }
        rc
    }))
    .unwrap_or(-1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_xyz_linplayer_app_core_Native_assFlushFonts(
    _env: *mut JNIEnv,
    _cls: jclass,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        let st = ASS.lock().unwrap_or_else(|e| e.into_inner());
        if !st.rend.is_null() {
            let sans = c"sans-serif".as_ptr();
            ass_set_fonts(
                st.rend,
                std::ptr::null(),
                sans,
                LPA_FONTPROVIDER_NONE,
                std::ptr::null(),
                1,
            );
        }
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_xyz_linplayer_app_core_Native_assClearFonts(
    _env: *mut JNIEnv,
    _cls: jclass,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        let st = ASS.lock().unwrap_or_else(|e| e.into_inner());
        if !st.lib.is_null() {
            ass_clear_fonts(st.lib);
        }
    }));
}
