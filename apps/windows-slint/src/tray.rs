//! Windows 原生系统托盘（Shell_NotifyIconW + 原生右键菜单）。
//!
//! 职责：
//! - 驻留右下角托盘，复用 EXE 嵌入式图标（资源 ID = 1）；
//! - 左键单击/双击托盘图标恢复主窗口；
//! - 右键菜单提供「打开 LinPlayer」与「退出」；
//! - 监听 `TaskbarCreated` 消息，Explorer 重启后自动重建图标；
//! - 退出时通过 `Drop` 同步清理托盘图标，避免残留幽灵图标。

#[cfg(target_os = "windows")]
mod imp {
    use std::ffi::c_void;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::thread::{self, JoinHandle};

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, POINT,
        WPARAM,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        ASFW_ANY, AllowSetForegroundWindow, AppendMenuW, CreatePopupMenu, CreateWindowExW,
        DefWindowProcW, DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowW, GetCursorPos,
        GetMessageW, GetWindowLongPtrW, HICON, IDI_APPLICATION, LoadIconW, MF_SEPARATOR, MF_STRING,
        MSG, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW,
        SetForegroundWindow, SetMenuDefaultItem, SetWindowLongPtrW, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
        TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP,
        WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP,
        WNDCLASSW,
    };
    use windows::core::PCWSTR;

    const WM_TRAY_ICON: u32 = WM_APP + 101;
    const WM_SHOW_MAIN: u32 = WM_APP + 102;
    const TRAY_UID: u32 = 1;
    const CMD_OPEN: usize = 1001;
    const CMD_QUIT: usize = 1002;
    const TRAY_CLASS_NAME: &str = "AsukaCineTrayWindowClass";
    const TRAY_WINDOW_NAME: &str = "AsukaCineTray";
    const SINGLE_INSTANCE_MUTEX: &str = "Local\\AsukaCine_SingleInstance_Main";

    pub struct SingleInstanceGuard {
        handle: HANDLE,
    }

    impl Drop for SingleInstanceGuard {
        fn drop(&mut self) {
            if !self.handle.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.handle);
                }
            }
        }
    }

    /// 获取主进程单实例互斥锁；若已有实例运行，则向其托盘隐藏窗口发送唤醒消息并返回 `None`。
    pub fn acquire_single_instance() -> Option<SingleInstanceGuard> {
        unsafe {
            let mutex_name = wide(SINGLE_INSTANCE_MUTEX);
            let Ok(handle) = CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr())) else {
                // 极罕见权限异常时放行启动，避免阻断用户打开程序
                return Some(SingleInstanceGuard {
                    handle: HANDLE::default(),
                });
            };
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(handle);
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                let cls = wide(TRAY_CLASS_NAME);
                let win = wide(TRAY_WINDOW_NAME);
                // 若首个实例仍在初始化托盘窗口（约数十毫秒内），短暂重试避免快速双击唤醒落空
                for attempt in 0..10 {
                    if let Ok(hwnd) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR(win.as_ptr())) {
                        if !hwnd.is_invalid() {
                            let _ = PostMessageW(hwnd, WM_SHOW_MAIN, WPARAM(0), LPARAM(0));
                            break;
                        }
                    }
                    if attempt < 9 {
                        thread::sleep(std::time::Duration::from_millis(25));
                    }
                }
                return None;
            }
            Some(SingleInstanceGuard { handle })
        }
    }

    struct TrayCallbacks {
        on_show: Box<dyn Fn() + Send + Sync>,
        on_quit: Box<dyn Fn() + Send + Sync>,
        taskbar_created_msg: u32,
        hicon: HICON,
    }

    pub struct TrayGuard {
        hwnd: Arc<AtomicIsize>,
        closing: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl Drop for TrayGuard {
        fn drop(&mut self) {
            // Dekker SeqCst 屏障：先置 closing 再读 hwnd，避免 lp-tray 建窗前析构导致漏发 WM_CLOSE 永久死锁
            self.closing.store(true, Ordering::SeqCst);
            let raw = self.hwnd.swap(0, Ordering::SeqCst);
            if raw != 0 {
                unsafe {
                    let _ = PostMessageW(HWND(raw as *mut c_void), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            if let Some(h) = self.thread.take() {
                let _ = h.join();
            }
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn add_tray_icon(hwnd: HWND, hicon: HICON) {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_UID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: hicon,
            ..Default::default()
        };
        let tip: Vec<u16> = "AsukaCine".encode_utf16().collect();
        let n = tip.len().min(nid.szTip.len().saturating_sub(1));
        nid.szTip[..n].copy_from_slice(&tip[..n]);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        }
    }

    unsafe fn remove_tray_icon(hwnd: HWND) {
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_UID,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }

    unsafe fn show_context_menu(hwnd: HWND) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let open_txt = wide("打开 AsukaCine");
            let quit_txt = wide("退出");
            let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN, PCWSTR(open_txt.as_ptr()));
            let _ = SetMenuDefaultItem(menu, CMD_OPEN as u32, 0);
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, CMD_QUIT, PCWSTR(quit_txt.as_ptr()));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
                pt.x,
                pt.y,
                0,
                hwnd,
                None,
            );
            // MSDN 规范：TrackPopupMenu 后补发 WM_NULL，防止点击外部区域时菜单偶发不消失
            let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
        }
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe {
            let ptr = GetWindowLongPtrW(hwnd, windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA)
                as *mut TrayCallbacks;

            if !ptr.is_null() {
                let cb = &*ptr;
                if cb.taskbar_created_msg != 0 && msg == cb.taskbar_created_msg {
                    add_tray_icon(hwnd, cb.hicon);
                    return LRESULT(0);
                }
            }

            match msg {
                WM_TRAY_ICON => {
                    let ev = (lparam.0 & 0xFFFF) as u32;
                    match ev {
                        WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                            if !ptr.is_null() {
                                ((*ptr).on_show)();
                            }
                        }
                        WM_RBUTTONUP => {
                            show_context_menu(hwnd);
                        }
                        _ => {}
                    }
                    LRESULT(0)
                }
                WM_SHOW_MAIN => {
                    if !ptr.is_null() {
                        ((*ptr).on_show)();
                    }
                    LRESULT(0)
                }
                WM_COMMAND => {
                    let cmd = wparam.0 & 0xFFFF;
                    if !ptr.is_null() {
                        match cmd {
                            CMD_OPEN => ((*ptr).on_show)(),
                            CMD_QUIT => ((*ptr).on_quit)(),
                            _ => {}
                        }
                    }
                    LRESULT(0)
                }
                WM_CLOSE => {
                    remove_tray_icon(hwnd);
                    let _ = DestroyWindow(hwnd);
                    LRESULT(0)
                }
                WM_DESTROY => {
                    remove_tray_icon(hwnd);
                    if !ptr.is_null() {
                        SetWindowLongPtrW(
                            hwnd,
                            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                            0,
                        );
                        drop(Box::from_raw(ptr));
                    }
                    PostQuitMessage(0);
                    LRESULT(0)
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
    }

    pub fn start<S, Q>(on_show: S, on_quit: Q) -> TrayGuard
    where
        S: Fn() + Send + Sync + 'static,
        Q: Fn() + Send + Sync + 'static,
    {
        let hwnd_slot = Arc::new(AtomicIsize::new(0));
        let hwnd_for_thread = Arc::clone(&hwnd_slot);
        let closing_slot = Arc::new(AtomicBool::new(false));
        let closing_for_thread = Arc::clone(&closing_slot);

        let handle = thread::Builder::new()
            .name("lp-tray".into())
            .spawn(move || unsafe {
                let Ok(hinst) = GetModuleHandleW(None) else {
                    return;
                };
                let cls_name = wide(TRAY_CLASS_NAME);
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(tray_wnd_proc),
                    hInstance: hinst.into(),
                    lpszClassName: PCWSTR(cls_name.as_ptr()),
                    ..Default::default()
                };
                RegisterClassW(&wc);

                let win_name = wide(TRAY_WINDOW_NAME);
                let Ok(hwnd) = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    PCWSTR(cls_name.as_ptr()),
                    PCWSTR(win_name.as_ptr()),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    hinst,
                    None,
                ) else {
                    return;
                };

                let hicon = LoadIconW(hinst, PCWSTR(1 as *const u16))
                    .or_else(|_| LoadIconW(None, IDI_APPLICATION))
                    .unwrap_or_default();

                let tb_msg_name = wide("TaskbarCreated");
                let taskbar_created_msg = RegisterWindowMessageW(PCWSTR(tb_msg_name.as_ptr()));

                let cb = Box::new(TrayCallbacks {
                    on_show: Box::new(on_show),
                    on_quit: Box::new(on_quit),
                    taskbar_created_msg,
                    hicon,
                });
                SetWindowLongPtrW(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                    Box::into_raw(cb) as isize,
                );
                hwnd_for_thread.store(hwnd.0 as isize, Ordering::SeqCst);
                if closing_for_thread.load(Ordering::SeqCst) {
                    hwnd_for_thread.store(0, Ordering::SeqCst);
                    let _ = DestroyWindow(hwnd);
                    return;
                }

                add_tray_icon(hwnd, hicon);

                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                hwnd_for_thread.store(0, Ordering::SeqCst);
            })
            .ok();

        TrayGuard {
            hwnd: hwnd_slot,
            closing: closing_slot,
            thread: handle,
        }
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn tray_guard_immediate_drop_never_deadlocks() {
        let t0 = Instant::now();
        for _ in 0..20 {
            let g = start(|| {}, || {});
            drop(g);
        }
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "TrayGuard drop deadlocked or stalled"
        );
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    pub struct TrayGuard;
    pub struct SingleInstanceGuard;
    pub fn acquire_single_instance() -> Option<SingleInstanceGuard> {
        Some(SingleInstanceGuard)
    }
    pub fn start<S, Q>(_on_show: S, _on_quit: Q) -> TrayGuard
    where
        S: Fn() + Send + Sync + 'static,
        Q: Fn() + Send + Sync + 'static,
    {
        TrayGuard
    }
}

pub use imp::{acquire_single_instance, start};
