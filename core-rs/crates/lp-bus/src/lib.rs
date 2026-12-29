//! 命令注册表、快慢双 worker 池、事件旁路与 panic 边界（对齐 core/bus）。

pub mod queue;

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};

use serde::Serialize;
use serde_json::{Map, Value, value::RawValue};

pub use queue::{ErrObj, Event, QUEUE_CAP, mono_millis};
use queue::EventQueue;

pub const E_AUTH: &str = "E_AUTH";
pub const E_NETWORK: &str = "E_NETWORK";
pub const E_UPSTREAM: &str = "E_UPSTREAM";
pub const E_UNSUPPORTED: &str = "E_UNSUPPORTED";
pub const E_NOTFOUND: &str = "E_NOTFOUND";
pub const E_PERMISSION: &str = "E_PERMISSION";
pub const E_INVALID: &str = "E_INVALID";
pub const E_SHUTDOWN: &str = "E_SHUTDOWN";
pub const E_INTERNAL: &str = "E_INTERNAL";

pub const WORKER_COUNT: usize = 12;
pub const FAST_WORKER_COUNT: usize = 4;

#[derive(Debug, Clone)]
pub struct BusError {
    pub code: &'static str,
    pub msg: String,
    pub detail: String,
    pub retryable: bool,
}

impl BusError {
    pub fn new(code: &'static str, msg: impl Into<String>) -> Self {
        Self {
            code,
            msg: msg.into(),
            detail: String::new(),
            retryable: false,
        }
    }

    pub fn with_detail(code: &'static str, msg: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            code,
            msg: msg.into(),
            detail: detail.into(),
            retryable: false,
        }
    }

    pub fn retryable(mut self) -> Self {
        self.retryable = true;
        self
    }
}

impl std::fmt::Display for BusError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.msg)
    }
}

impl std::error::Error for BusError {}

/// 命令执行上下文（支持 `lp_cancel(seq)` 协作式取消）。
#[derive(Clone)]
pub struct CmdCtx {
    cancelled: Arc<AtomicBool>,
}

impl CmdCtx {
    pub fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

impl Default for CmdCtx {
    fn default() -> Self {
        Self::new()
    }
}

pub type Args = Map<String, Value>;
pub type CmdResult = Result<Value, BusError>;
pub type Handler = Arc<dyn Fn(&CmdCtx, i64, Args) -> CmdResult + Send + Sync>;
type TapFn = Arc<dyn Fn(&str, &str) + Send + Sync>;

struct Job {
    seq: i64,
    cmd: String,
    args: String,
    ctx: CmdCtx,
}

struct BoundedChannel<T> {
    cap: usize,
    queue: Mutex<std::collections::VecDeque<T>>,
    not_empty: Condvar,
    closed: AtomicBool,
}

impl<T> BoundedChannel<T> {
    fn new(cap: usize) -> Arc<Self> {
        Arc::new(Self {
            cap,
            queue: Mutex::new(std::collections::VecDeque::with_capacity(32)),
            not_empty: Condvar::new(),
            closed: AtomicBool::new(false),
        })
    }

    fn try_send(&self, item: T) -> Result<(), T> {
        let mut g = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        if self.closed.load(Ordering::Acquire) || g.len() >= self.cap {
            return Err(item);
        }
        g.push_back(item);
        self.not_empty.notify_one();
        Ok(())
    }

    fn recv(&self) -> Option<T> {
        let mut g = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(item) = g.pop_front() {
                return Some(item);
            }
            if self.closed.load(Ordering::Acquire) {
                return None;
            }
            g = self.not_empty.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.not_empty.notify_all();
    }
}

struct BusState {
    registry: RwLock<HashMap<String, Handler>>,
    inflight: Mutex<HashMap<i64, CmdCtx>>,
    taps: Mutex<Vec<TapFn>>,
    queue: RwLock<Option<Arc<EventQueue>>>,
    slow_jobs: RwLock<Option<Arc<BoundedChannel<Job>>>>,
    fast_jobs: RwLock<Option<Arc<BoundedChannel<Job>>>>,
    started: AtomicBool,
    shutting_down: AtomicBool,
    panic_count: AtomicI64,
}

static STATE: OnceLock<BusState> = OnceLock::new();

fn state() -> &'static BusState {
    STATE.get_or_init(|| BusState {
        registry: RwLock::new(HashMap::new()),
        inflight: Mutex::new(HashMap::new()),
        taps: Mutex::new(Vec::new()),
        queue: RwLock::new(None),
        slow_jobs: RwLock::new(None),
        fast_jobs: RwLock::new(None),
        started: AtomicBool::new(false),
        shutting_down: AtomicBool::new(false),
        panic_count: AtomicI64::new(0),
    })
}

fn is_fast_command(cmd: &str) -> bool {
    matches!(
        cmd,
        "account.listAccounts"
            | "account.setActiveServer"
            | "account.removeAccount"
            | "account.reorderAccounts"
            | "account.updateAccount"
            | "account.setActiveLine"
            | "account.setLines"
            | "account.getCrossServerResume"
            | "account.setCrossServerResume"
            | "emby.currentSession"
            | "emby.blockedList"
            | "emby.setBlocked"
            | "player.setPause"
            | "player.setVolume"
            | "player.setSpeed"
            | "player.seek"
            | "player.setAudioEffects"
            | "player.setSleepTimer"
            | "player.opts"
            | "player.setDisplayHz"
            | "system.ping"
            | "system.capabilities"
            | "system.dataPaths"
            | "system.exportDiagnostics"
            | "prefs.getPrefs"
            | "prefs.setPrefs"
            | "prefs.getUpdateSettings"
    )
}

/// 注册命令；重复注册立即 panic（防编码期静默覆盖）。
pub fn register<F>(name: &str, f: F)
where
    F: Fn(&CmdCtx, i64, Args) -> CmdResult + Send + Sync + 'static,
{
    let mut reg = state().registry.write().unwrap_or_else(|e| e.into_inner());
    if reg.contains_key(name) {
        panic!("命令重复注册: {name}");
    }
    reg.insert(name.to_string(), Arc::new(f));
}

pub fn commands() -> Vec<String> {
    let reg = state().registry.read().unwrap_or_else(|e| e.into_inner());
    let mut out: Vec<String> = reg.keys().cloned().collect();
    out.sort();
    out
}

fn lookup(name: &str) -> Option<Handler> {
    state()
        .registry
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(name)
        .cloned()
}

pub fn started() -> bool {
    state().started.load(Ordering::Acquire)
}

pub fn shutting_down() -> bool {
    state().shutting_down.load(Ordering::Acquire)
}

pub fn panic_count() -> i64 {
    state().panic_count.load(Ordering::Relaxed)
}

/// 初始化事件队列与快慢双 worker 池（幂等）。
pub fn init() {
    let st = state();
    if st
        .started
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let q = EventQueue::new();
    let slow = BoundedChannel::<Job>::new(256);
    let fast = BoundedChannel::<Job>::new(128);
    *st.queue.write().unwrap_or_else(|e| e.into_inner()) = Some(q);
    *st.slow_jobs.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&slow));
    *st.fast_jobs.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&fast));

    for i in 0..WORKER_COUNT {
        let ch = Arc::clone(&slow);
        let _ = std::thread::Builder::new()
            .name(format!("lp-worker-{i}"))
            .spawn(move || {
                while let Some(job) = ch.recv() {
                    run_guarded(job);
                }
            });
    }
    for i in 0..FAST_WORKER_COUNT {
        let ch = Arc::clone(&fast);
        let _ = std::thread::Builder::new()
            .name(format!("lp-fast-{i}"))
            .spawn(move || {
                while let Some(job) = ch.recv() {
                    run_guarded(job);
                }
            });
    }
}

/// 受理一条命令（立即返回，不阻塞）。
pub fn call(seq: i64, cmd: String, args_json: String) -> Result<(), BusError> {
    if !started() {
        return Err(BusError::new(E_INVALID, "核心层还没 init"));
    }
    if shutting_down() {
        return Err(BusError::new(E_SHUTDOWN, "核心层已关停"));
    }
    if seq == 0 {
        return Err(BusError::new(E_INVALID, "seq 不能为 0"));
    }
    let ctx = CmdCtx::new();
    {
        let mut g = state().inflight.lock().unwrap_or_else(|e| e.into_inner());
        g.insert(seq, ctx.clone());
    }
    let ch = if is_fast_command(&cmd) {
        state().fast_jobs.read().unwrap_or_else(|e| e.into_inner()).clone()
    } else {
        state().slow_jobs.read().unwrap_or_else(|e| e.into_inner()).clone()
    };
    let Some(ch) = ch else {
        let mut g = state().inflight.lock().unwrap_or_else(|e| e.into_inner());
        g.remove(&seq);
        return Err(BusError::new(E_SHUTDOWN, "命令池不可用"));
    };
    let cmd_name = cmd.clone();
    if ch
        .try_send(Job {
            seq,
            cmd,
            args: args_json,
            ctx,
        })
        .is_err()
    {
        let mut g = state().inflight.lock().unwrap_or_else(|e| e.into_inner());
        g.remove(&seq);
        return Err(BusError::new(
            E_INTERNAL,
            format!("命令队列已满: {cmd_name}"),
        ));
    }
    Ok(())
}

/// 进程内同步调用已注册命令（不进事件队列）。
pub fn invoke(ctx: &CmdCtx, cmd: &str, args: Args) -> CmdResult {
    let Some(h) = lookup(cmd) else {
        return Err(BusError::new(E_NOTFOUND, format!("没有这条命令: {cmd}")));
    };
    match catch_unwind(AssertUnwindSafe(|| h(ctx, 0, args))) {
        Ok(res) => res,
        Err(payload) => {
            state().panic_count.fetch_add(1, Ordering::Relaxed);
            Err(BusError::new(
                E_INTERNAL,
                format!("命令 {cmd} 内部错误: {}", panic_message(&payload)),
            ))
        }
    }
}

pub fn cancel(seq: i64) {
    let ctx = state()
        .inflight
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&seq)
        .cloned();
    if let Some(c) = ctx {
        c.cancel();
    }
}

pub fn next_event(timeout_ms: i32) -> Option<String> {
    let q = state().queue.read().unwrap_or_else(|e| e.into_inner()).clone()?;
    let ev = q.pop(timeout_ms)?;
    serde_json::to_string(&ev).ok()
}

pub fn shutdown() {
    let st = state();
    if st
        .shutting_down
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    {
        let g = st.inflight.lock().unwrap_or_else(|e| e.into_inner());
        for ctx in g.values() {
            ctx.cancel();
        }
    }
    if let Some(ch) = st.slow_jobs.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        ch.close();
    }
    if let Some(ch) = st.fast_jobs.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        ch.close();
    }
    if let Some(q) = st.queue.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        q.close();
    }
}

pub fn queue_stats() -> Value {
    match state().queue.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        Some(q) => q.stats(),
        None => serde_json::json!({}),
    }
}

pub fn tap<F>(f: F)
where
    F: Fn(&str, &str) + Send + Sync + 'static,
{
    state()
        .taps
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Arc::new(f));
}

pub fn logf(level: &str, msg: &str) {
    let Some(q) = state().queue.read().unwrap_or_else(|e| e.into_inner()).clone() else {
        return;
    };
    let payload = serde_json::json!({ "level": level, "msg": msg });
    if let Ok(raw) = serde_json::value::to_raw_value(&payload) {
        q.push(Event {
            t: "event",
            seq: 0,
            ts: 0,
            name: Some("log".into()),
            ok: None,
            data: Some(raw),
            err: None,
            dropped: 0,
            merge_key: None,
        });
    }
}

pub fn emit<T: Serialize>(name: &str, data: &T, merge_key: &str) {
    let raw = match serde_json::value::to_raw_value(data) {
        Ok(r) => r,
        Err(e) => {
            logf("error", &format!("事件 {name} 序列化失败: {e}"));
            return;
        }
    };
    // 旁路在队列之前通知（无宿主单测场景仍可监听）
    let taps = state()
        .taps
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    for f in &taps {
        f(name, raw.get());
    }
    let Some(q) = state().queue.read().unwrap_or_else(|e| e.into_inner()).clone() else {
        return;
    };
    q.push(Event {
        t: "event",
        seq: 0,
        ts: 0,
        name: Some(name.to_string()),
        ok: None,
        data: Some(raw),
        err: None,
        dropped: 0,
        merge_key: if merge_key.is_empty() {
            None
        } else {
            Some(merge_key.to_string())
        },
    });
}

pub fn partial<T: Serialize>(seq: i64, data: &T) {
    let Some(q) = state().queue.read().unwrap_or_else(|e| e.into_inner()).clone() else {
        return;
    };
    if let Ok(raw) = serde_json::value::to_raw_value(data) {
        q.push(Event {
            t: "partial",
            seq,
            ts: 0,
            name: None,
            ok: None,
            data: Some(raw),
            err: None,
            dropped: 0,
            merge_key: None,
        });
    }
}

fn push_ok(seq: i64, val: Value) {
    let Some(q) = state().queue.read().unwrap_or_else(|e| e.into_inner()).clone() else {
        return;
    };
    let raw = match serde_json::value::to_raw_value(&val) {
        Ok(r) => r,
        Err(e) => {
            push_fail(seq, BusError::with_detail(E_INTERNAL, "结果序列化失败", e.to_string()));
            return;
        }
    };
    q.push(Event {
        t: "result",
        seq,
        ts: 0,
        name: None,
        ok: Some(true),
        data: Some(raw),
        err: None,
        dropped: 0,
        merge_key: None,
    });
}

fn push_fail(seq: i64, e: BusError) {
    let Some(q) = state().queue.read().unwrap_or_else(|e| e.into_inner()).clone() else {
        return;
    };
    q.push(Event {
        t: "result",
        seq,
        ts: 0,
        name: None,
        ok: Some(false),
        data: None,
        err: Some(ErrObj {
            code: e.code.to_string(),
            msg: e.msg,
            retryable: e.retryable,
            detail: e.detail,
        }),
        dropped: 0,
        merge_key: None,
    });
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_string()
    }
}

fn run_guarded(job: Job) {
    let seq = job.seq;
    let cmd = job.cmd.clone();
    let res = catch_unwind(AssertUnwindSafe(move || {
        let Some(h) = lookup(&job.cmd) else {
            return Err(BusError::with_detail(E_INVALID, "未注册的命令", job.cmd));
        };
        let args: Args = if job.args.trim().is_empty() {
            Args::new()
        } else {
            match serde_json::from_str::<Value>(&job.args) {
                Ok(Value::Object(map)) => map,
                Ok(Value::Null) => Args::new(),
                Ok(_) => {
                    return Err(BusError::new(E_INVALID, "参数必须是 JSON 对象"));
                }
                Err(e) => {
                    return Err(BusError::with_detail(
                        E_INVALID,
                        "参数不是合法 JSON",
                        e.to_string(),
                    ));
                }
            }
        };
        h(&job.ctx, job.seq, args)
    }));

    {
        let mut g = state().inflight.lock().unwrap_or_else(|e| e.into_inner());
        g.remove(&seq);
    }

    match res {
        Ok(Ok(val)) => {
            let out = if val.is_null() {
                Value::Object(Map::new())
            } else {
                val
            };
            push_ok(seq, out);
        }
        Ok(Err(e)) => push_fail(seq, e),
        Err(payload) => {
            let cnt = state().panic_count.fetch_add(1, Ordering::Relaxed) + 1;
            let msg = panic_message(&payload);
            logf("error", &format!("命令 {cmd} 发生 panic: {msg}"));
            push_fail(seq, BusError::with_detail(E_INTERNAL, "核心层内部错误", msg));
            logf("warn", &format!("累计 panic 次数 = {cnt}"));
        }
    }
}

/// 辅助：序列化 RawValue 便于单测校验。
pub fn raw_value_from<T: Serialize>(v: &T) -> Option<Box<RawValue>> {
    serde_json::value::to_raw_value(v).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_merges_status_and_drops_logs_when_full() {
        let q = EventQueue::new();
        q.push(Event {
            t: "event",
            seq: 0,
            ts: 0,
            name: Some("player.status".into()),
            ok: None,
            data: raw_value_from(&serde_json::json!({"pos": 1})),
            err: None,
            dropped: 0,
            merge_key: Some("player.status".into()),
        });
        q.push(Event {
            t: "event",
            seq: 0,
            ts: 0,
            name: Some("player.status".into()),
            ok: None,
            data: raw_value_from(&serde_json::json!({"pos": 2})),
            err: None,
            dropped: 0,
            merge_key: Some("player.status".into()),
        });
        let first = q.pop(100).unwrap();
        assert!(first.data.unwrap().get().contains("\"pos\":2"));
        assert!(q.pop(0).is_none());
        q.close();
        let eof = q.pop(100).unwrap();
        assert_eq!(eof.t, "eof");
    }

    #[test]
    fn bus_dispatch_recovers_panic_and_returns_error_envelope() {
        init();
        register("test.ok", |_ctx, _seq, args| {
            Ok(serde_json::json!({"echo": args.get("x")}))
        });
        register("test.boom", |_ctx, _seq, _args| {
            panic!("intentional test panic");
        });

        call(1, "test.ok".into(), r#"{"x":42}"#.into()).unwrap();
        call(2, "test.boom".into(), "{}".into()).unwrap();
        call(3, "test.missing".into(), "{}".into()).unwrap();

        let mut got: HashMap<i64, Value> = HashMap::new();
        for _ in 0..16 {
            let Some(raw) = next_event(500) else { break };
            let v: Value = serde_json::from_str(&raw).unwrap();
            if v["t"] == "result" {
                let seq = v["seq"].as_i64().unwrap();
                got.insert(seq, v);
                if got.len() == 3 {
                    break;
                }
            }
        }
        assert_eq!(got[&1]["ok"], Value::Bool(true));
        assert_eq!(got[&1]["data"]["echo"], serde_json::json!(42));
        assert_eq!(got[&2]["ok"], Value::Bool(false));
        assert_eq!(got[&2]["err"]["code"], Value::String(E_INTERNAL.into()));
        assert_eq!(got[&3]["ok"], Value::Bool(false));
        assert_eq!(got[&3]["err"]["code"], Value::String(E_INVALID.into()));
    }
}
