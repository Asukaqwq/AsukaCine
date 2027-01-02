use std::cell::Cell;
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{BLACK_BRUSH, ClientToScreen, GetStockObject, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_OWNDC, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow,
    RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos,
    ShowWindow, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_NOPARENTNOTIFY,
    WS_VISIBLE,
};
use windows::core::w;

use crate::core::CoreClient;

const SURFACE_KIND_HWND: i32 = 2;

static CLASS_REG: OnceLock<()> = OnceLock::new();

unsafe extern "system" fn video_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn ensure_class() {
    CLASS_REG.get_or_init(|| unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_OWNDC | CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(video_wnd_proc),
            hInstance: hinstance.into(),
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            lpszClassName: w!("LinPlayerNativeVideoHost"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
    });
}

/// 原生 Win32 视频宿主子窗(视频通道 A,SPEC §7.2):
/// 把子 HWND 交给核心层 `lp_set_surface(2, hwnd, w, h)`,
/// 让 mpv 直接使用 `vo=gpu-next` + `gpu-api=d3d11` + `hwdec=d3d11va` 零拷贝渲染。
pub struct VideoSurfaceHost {
    parent: isize,
    video_hwnd: isize,
    bound: bool,
    binding: bool,
    last_bounds: Cell<(i32, i32, i32, i32)>,
    /// 序列化后台 `bind_surface` 与 `detach`（锁顺序永远先 op_mu 再 host，防止 HWND Use-After-Destroy 与 AB-BA 死锁）。
    op_mu: Arc<Mutex<()>>,
}

impl VideoSurfaceHost {
    pub fn new() -> Self {
        Self {
            parent: 0,
            video_hwnd: 0,
            bound: false,
            binding: false,
            last_bounds: Cell::new((0, 0, 0, 0)),
            op_mu: Arc::new(Mutex::new(())),
        }
    }

    pub fn op_lock(&self) -> Arc<Mutex<()>> {
        Arc::clone(&self.op_mu)
    }

    /// 持 `op_mu` 屏障安全绑定表面：绑定前再次核验 HWND 未被 detach 销毁，防止把已销毁 HWND 传给 libmpv。
    pub fn bind_surface_guarded(
        op_mu: &Mutex<()>,
        host_arc: &Mutex<Self>,
        core: &CoreClient,
        video_hwnd: isize,
        w: i32,
        h: i32,
    ) -> bool {
        if video_hwnd == 0 {
            return false;
        }
        let _op = op_mu.lock().unwrap_or_else(|e| e.into_inner());
        let still_alive = host_arc
            .lock()
            .map(|host| host.video_hwnd == video_hwnd && video_hwnd != 0)
            .unwrap_or(false);
        if !still_alive {
            return false;
        }
        let ok = Self::bind_surface(core, video_hwnd, w, h);
        if let Ok(mut host) = host_arc.lock() {
            host.mark_bound(core, video_hwnd, ok);
        }
        ok
    }

    /// 持 `op_mu` 屏障安全解绑并销毁子窗口：若后台正在 `set_surface(2, ...)` 则等其返回后再解绑并 DestroyWindow。
    pub fn detach_guarded(op_mu: &Mutex<()>, host_arc: &Mutex<Self>, core: &CoreClient) {
        let _op = op_mu.lock().unwrap_or_else(|e| e.into_inner());
        let (need_unbind, hwnd_raw) = {
            let mut host = host_arc.lock().unwrap_or_else(|e| e.into_inner());
            host.hide();
            let need = host.bound || host.binding;
            let raw = host.video_hwnd;
            host.bound = false;
            host.binding = false;
            host.video_hwnd = 0;
            host.parent = 0;
            host.last_bounds.set((0, 0, 0, 0));
            (need, raw)
        };
        if need_unbind {
            core.set_surface(0, 0, 0, 0);
        }
        if hwnd_raw != 0 {
            unsafe {
                let _ = DestroyWindow(HWND(hwnd_raw as *mut std::ffi::c_void));
            }
        }
    }

    /// 在 UI 线程快速创建并定位 Win32 视频子窗（<1ms），不阻塞于 mpv D3D11 初始化；
    /// 返回 `(video_hwnd, already_bound)`，调用方可在后台线程执行 `bind_surface` 后回写 `mark_bound`。
    pub fn ensure_window(&mut self, parent_hwnd: isize, w: i32, h: i32) -> (isize, bool) {
        if parent_hwnd == 0 {
            return (0, false);
        }
        let parent = HWND(parent_hwnd as *mut std::ffi::c_void);
        if self.video_hwnd == 0 {
            ensure_class();
            let hinstance = unsafe { GetModuleHandleW(None).unwrap_or_default() };
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_NOPARENTNOTIFY,
                    w!("LinPlayerNativeVideoHost"),
                    w!(""),
                    WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
                    0,
                    0,
                    w.max(1),
                    h.max(1),
                    parent,
                    None,
                    hinstance,
                    None,
                )
            };
            if let Ok(hwnd) = hwnd {
                self.parent = parent_hwnd;
                self.video_hwnd = hwnd.0 as isize;
            }
        }

        if self.video_hwnd != 0 {
            let hwnd = HWND(self.video_hwnd as *mut std::ffi::c_void);
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    0,
                    0,
                    w.max(1),
                    h.max(1),
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
        if self.video_hwnd != 0 && !self.bound {
            self.binding = true;
        }
        (self.video_hwnd, self.bound)
    }

    pub fn bind_surface(core: &CoreClient, video_hwnd: isize, w: i32, h: i32) -> bool {
        if video_hwnd == 0 {
            return false;
        }
        core.set_surface(SURFACE_KIND_HWND, video_hwnd, w.max(1), h.max(1)) == 0
    }

    /// 校验句柄是否仍是当前活跃子窗：若绑定期间窗口已被 detach，立刻解绑并拒绝把 bound 标为 true。
    pub fn mark_bound(&mut self, core: &CoreClient, hwnd: isize, ok: bool) {
        self.binding = false;
        if self.video_hwnd != hwnd || hwnd == 0 {
            if ok {
                core.set_surface(0, 0, 0, 0);
            }
            self.bound = false;
            return;
        }
        self.bound = ok;
    }

    #[allow(dead_code)]
    pub fn attach(&mut self, parent_hwnd: isize, core: &CoreClient, w: i32, h: i32) {
        let (vh, already) = self.ensure_window(parent_hwnd, w, h);
        if vh != 0 && !already {
            self.bound = Self::bind_surface(core, vh, w, h);
        }
    }

    pub fn video_hwnd(&self) -> isize {
        self.video_hwnd
    }

    pub fn parent_hwnd(&self) -> isize {
        self.parent
    }

    pub fn sync_bounds(&self, x: i32, y: i32, w: i32, h: i32) {
        if self.video_hwnd != 0 {
            let next = (x, y, w.max(1), h.max(1));
            if self.last_bounds.get() == next {
                return;
            }
            let hwnd = HWND(self.video_hwnd as *mut std::ffi::c_void);
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    next.0,
                    next.1,
                    next.2,
                    next.3,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            self.last_bounds.set(next);
        }
    }

    /// 把父窗口客户区矩形换算成屏幕坐标,供独立透明 OSD/弹幕覆盖窗对齐。
    pub fn screen_rect(&self, client_rect: RECT) -> Option<RECT> {
        if self.parent == 0 {
            return None;
        }
        let parent = HWND(self.parent as *mut std::ffi::c_void);
        let mut tl = POINT {
            x: client_rect.left,
            y: client_rect.top,
        };
        let mut br = POINT {
            x: client_rect.right,
            y: client_rect.bottom,
        };
        unsafe {
            if !ClientToScreen(parent, &mut tl).as_bool()
                || !ClientToScreen(parent, &mut br).as_bool()
            {
                return None;
            }
        }
        Some(RECT {
            left: tl.x,
            top: tl.y,
            right: br.x,
            bottom: br.y,
        })
    }

    pub fn hide(&self) {
        if self.video_hwnd != 0 {
            unsafe {
                let _ = ShowWindow(HWND(self.video_hwnd as *mut std::ffi::c_void), SW_HIDE);
            }
        }
    }
}

impl Drop for VideoSurfaceHost {
    fn drop(&mut self) {
        if self.video_hwnd != 0 {
            let hwnd = HWND(self.video_hwnd as *mut std::ffi::c_void);
            self.video_hwnd = 0;
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}
