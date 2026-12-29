use anyhow::Result;

/// 进程内直连纯 Rust 核心层（`lpcore` rlib），零 DLL、零 `CString` 编解码与跨边界内存释放开销。
///
/// 本壳走通道 A（Windows HWND `--wid` 原生播放），仅绑定控制通道 + `set_surface`。
#[derive(Default)]
pub struct LpCoreLib;

impl LpCoreLib {
    pub fn load() -> Result<Self> {
        Ok(Self)
    }

    pub fn abi_version(&self) -> i32 {
        lpcore::abi_version()
    }

    pub fn init(&self, config_json: &str) -> Result<i32> {
        Ok(lpcore::init_in_process(config_json))
    }

    pub fn call(&self, seq: i64, cmd: &str, args_json: &str) -> Result<i32> {
        Ok(lpcore::call_in_process(seq, cmd, args_json))
    }

    #[allow(dead_code)]
    pub fn cancel(&self, seq: i64) {
        lpcore::cancel_in_process(seq);
    }

    pub fn next_event(&self, timeout_ms: i32) -> Option<String> {
        lpcore::next_event_in_process(timeout_ms)
    }

    pub fn shutdown(&self) {
        lpcore::shutdown_in_process();
    }

    pub fn set_surface(&self, kind: i32, handle: i64, w: i32, h: i32) -> i32 {
        lpcore::set_surface_in_process(kind, handle, w, h)
    }
}
