//! 电视端「手机扫码遥控」局域网 HTTP 服务与全部 4 条 companion.* 命令（对齐 core/companion）。

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::{Method, Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde_json::{Map, Value, json};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use lp_bus::{Args, BusError, CmdCtx, E_INTERNAL, E_INVALID};

const PAGE_HTML: &[u8] = include_bytes!("page.html");
const CONNECTED_WINDOW: Duration = Duration::from_secs(15);
const FALLBACK_DEVICE_ID: &str = "linplayer-companion";
const MAX_BODY_BYTES: usize = 256 << 10;

pub const ALLOWED_COMMANDS: &[&str] = &[
    "account.batchAddServers",
    "account.batchParse",
    "account.listAccounts",
    "account.removeAccount",
    "account.setActiveServer",
    "danmaku.getBlockwords",
    "danmaku.setBlockwords",
    "emby.aggregateSearch",
    "emby.login",
    "player.seek",
    "player.setPause",
    "player.stopPlayback",
    "prefs.getPrefs",
    "prefs.getProxy",
    "prefs.setPrefs",
    "prefs.setProxy",
    "system.cacheSize",
    "system.clearCache",
];

fn is_allowed(name: &str) -> bool {
    ALLOWED_COMMANDS.binary_search(&name).is_ok()
}

fn changes_accounts(name: &str) -> bool {
    matches!(
        name,
        "emby.login"
            | "account.removeAccount"
            | "account.setActiveServer"
            | "account.batchAddServers"
    )
}

fn is_valid_key(k: &str) -> bool {
    matches!(
        k,
        "up" | "down" | "left" | "right" | "ok" | "back" | "home" | "menu" | "playpause"
    )
}

struct State {
    shutdown_tx: Option<oneshot::Sender<()>>,
    running: bool,
    token: String,
    port: u16,
    url: String,
    err: String,
    ip_err: String,
    title: String,
    connected: bool,
    last_seen: Option<Instant>,
    idle_gen: u64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            shutdown_tx: None,
            running: false,
            token: String::new(),
            port: 0,
            url: String::new(),
            err: String::new(),
            ip_err: String::new(),
            title: String::new(),
            connected: false,
            last_seen: None,
            idle_gen: 0,
        }
    }
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

fn state() -> &'static Mutex<State> {
    STATE.get_or_init(|| Mutex::new(State::default()))
}

fn status_locked(st: &State) -> Value {
    json!({
        "enabled": lp_config::current().companion_enabled,
        "running": st.running,
        "url": st.url,
        "port": st.port,
        "error": st.err,
        "ip_error": st.ip_err,
        "connected": st.connected,
    })
}

pub fn status() -> Value {
    let g = state().lock().unwrap_or_else(|e| e.into_inner());
    status_locked(&g)
}

fn random_token() -> String {
    let mut b = [0u8; 6];
    for byte in &mut b {
        *byte = fastrand::u8(..);
    }
    hex::encode(b)
}

fn detect_lan_ip() -> Result<Ipv4Addr, String> {
    for dst in ["223.5.5.5:53", "8.8.8.8:53"] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(dst).is_ok() {
                if let Ok(SocketAddr::V4(v4)) = sock.local_addr() {
                    let ip = *v4.ip();
                    if !ip.is_loopback() && !ip.is_unspecified() {
                        return Ok(ip);
                    }
                }
            }
        }
    }
    Err("探测不到局域网地址:没有路由可走,也没有私网 IPv4 网卡".into())
}

pub fn start() {
    let emit_val = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        if st.running || !lp_config::current().companion_enabled {
            return;
        }
        let bind_res = lp_httpx::runtime().block_on(async {
            TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)).await
        });
        let ln = match bind_res {
            Ok(l) => l,
            Err(e) => {
                st.err = e.to_string();
                let s = status_locked(&st);
                drop(st);
                lp_bus::emit("companion.status", &s, "");
                return;
            }
        };
        let port = ln.local_addr().map(|a| a.port()).unwrap_or(0);
        let tok = random_token();
        let (tx, mut rx) = oneshot::channel::<()>();
        st.shutdown_tx = Some(tx);
        st.running = true;
        st.token = tok.clone();
        st.port = port;
        st.err.clear();
        st.url.clear();
        st.ip_err.clear();
        match detect_lan_ip() {
            Ok(ip) => {
                st.url = format!("http://{ip}:{port}/c/{tok}");
            }
            Err(e) => {
                st.ip_err = e;
            }
        }
        let s = status_locked(&st);
        lp_httpx::runtime().spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut rx => break,
                    acc = ln.accept() => {
                        let Ok((stream, _)) = acc else { continue };
                        let tok_c = tok.clone();
                        tokio::spawn(async move {
                            let io = TokioIo::new(stream);
                            let svc = service_fn(move |req| handle_http(req, tok_c.clone()));
                            let _ = hyper::server::conn::http1::Builder::new()
                                .header_read_timeout(Duration::from_secs(10))
                                .serve_connection(io, svc)
                                .await;
                        });
                    }
                }
            }
        });
        s
    };
    lp_bus::emit("companion.status", &emit_val, "");
}

pub fn stop() {
    let emit_val = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        if !st.running {
            return;
        }
        if let Some(tx) = st.shutdown_tx.take() {
            let _ = tx.send(());
        }
        st.running = false;
        st.token.clear();
        st.url.clear();
        st.ip_err.clear();
        st.port = 0;
        st.connected = false;
        st.idle_gen = st.idle_gen.wrapping_add(1);
        status_locked(&st)
    };
    lp_bus::emit("companion.status", &emit_val, "");
}

fn touch() {
    let (flipped, status_val, my_gen) = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let flipped = !st.connected;
        st.connected = true;
        st.last_seen = Some(Instant::now());
        st.idle_gen = st.idle_gen.wrapping_add(1);
        let my_gen = st.idle_gen;
        (flipped, status_locked(&st), my_gen)
    };
    if flipped {
        lp_bus::emit("companion.status", &status_val, "");
    }
    lp_httpx::runtime().spawn(async move {
        tokio::time::sleep(CONNECTED_WINDOW).await;
        let emit_val = {
            let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
            if !st.connected || st.idle_gen != my_gen {
                return;
            }
            if st
                .last_seen
                .map(|t| t.elapsed() < CONNECTED_WINDOW)
                .unwrap_or(false)
            {
                return;
            }
            st.connected = false;
            status_locked(&st)
        };
        lp_bus::emit("companion.status", &emit_val, "");
    });
}

fn json_resp(code: StatusCode, val: Value) -> Response<Full<Bytes>> {
    let body = serde_json::to_vec(&val).unwrap_or_else(|_| b"{}".to_vec());
    Response::builder()
        .status(code)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Full::new(Bytes::from(body)))
        .unwrap()
}

fn empty_resp(code: StatusCode) -> Response<Full<Bytes>> {
    Response::builder()
        .status(code)
        .body(Full::new(Bytes::new()))
        .unwrap()
}

fn merge_session(ctx: &CmdCtx, args: &mut Map<String, Value>) {
    if let Ok(Value::Object(m)) = lp_bus::invoke(ctx, "emby.currentSession", Map::new()) {
        for k in ["server", "token", "user_id"] {
            if !args.contains_key(k) {
                if let Some(v) = m.get(k) {
                    args.insert(k.to_string(), v.clone());
                }
            }
        }
    }
    if !args.contains_key("device_id") {
        let dev = lp_config::current().device_id;
        let dev = if dev.is_empty() {
            FALLBACK_DEVICE_ID.to_string()
        } else {
            dev
        };
        args.insert("device_id".into(), json!(dev));
    }
}

async fn handle_http(
    req: Request<Incoming>,
    tok: String,
) -> Result<Response<Full<Bytes>>, std::convert::Infallible> {
    let path = req.uri().path().to_string();
    let method = req.method().clone();
    let base = format!("/c/{tok}");
    if path == base || path == format!("{base}/") {
        if method != Method::GET && method != Method::HEAD {
            return Ok(empty_resp(StatusCode::METHOD_NOT_ALLOWED));
        }
        return Ok(Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .header(header::CACHE_CONTROL, "no-store")
            .body(Full::new(Bytes::from_static(PAGE_HTML)))
            .unwrap());
    }
    let api_prefix = format!("{base}/api/");
    let Some(name) = path.strip_prefix(&api_prefix).filter(|s| !s.is_empty()) else {
        return Ok(empty_resp(StatusCode::NOT_FOUND));
    };
    if method != Method::POST {
        return Ok(empty_resp(StatusCode::METHOD_NOT_ALLOWED));
    }
    touch();
    let name_owned = name.to_string();
    let collected = Limited::new(req.into_body(), MAX_BODY_BYTES).collect().await;
    let body_bytes = match collected {
        Ok(b) => b.to_bytes(),
        Err(_) => {
            return Ok(json_resp(
                StatusCode::BAD_REQUEST,
                json!({"error": "请求体超过限制或读取失败"}),
            ));
        }
    };
    let mut args: Args = if body_bytes.is_empty() {
        Map::new()
    } else {
        match serde_json::from_slice::<Value>(&body_bytes) {
            Ok(Value::Object(m)) => m,
            Ok(Value::Null) => Map::new(),
            _ => {
                return Ok(json_resp(
                    StatusCode::BAD_REQUEST,
                    json!({"error": "请求体不是合法 JSON"}),
                ));
            }
        }
    };

    let resp = tokio::task::spawn_blocking(move || serve_api(&name_owned, &mut args))
        .await
        .unwrap_or_else(|_| json_resp(StatusCode::INTERNAL_SERVER_ERROR, json!({"error": "内部错误"})));
    Ok(resp)
}

fn serve_api(name: &str, args: &mut Args) -> Response<Full<Bytes>> {
    let ctx = CmdCtx::new();
    match name {
        "key" => {
            let k = args.get("key").and_then(Value::as_str).unwrap_or("");
            if !is_valid_key(k) {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    json!({"error": format!("不认识的按键: {k}")}),
                );
            }
            lp_bus::emit("companion.key", &json!({"key": k}), "");
            return json_resp(StatusCode::OK, json!({"data": true}));
        }
        "open" => {
            let id = args.get("item_id").and_then(Value::as_str).unwrap_or("");
            if id.is_empty() {
                return json_resp(StatusCode::BAD_REQUEST, json!({"error": "缺少 item_id"}));
            }
            let typ = args.get("type").and_then(Value::as_str).unwrap_or("");
            let sid = args.get("server_id").and_then(Value::as_str).unwrap_or("");
            lp_bus::emit(
                "companion.open",
                &json!({"item_id": id, "type": typ, "server_id": sid}),
                "",
            );
            return json_resp(StatusCode::OK, json!({"data": true}));
        }
        "state" => {
            let ps = lp_bus::invoke(&ctx, "player.status", Map::new()).ok();
            let title = state()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .title
                .clone();
            return json_resp(
                StatusCode::OK,
                json!({"data": {"title": title, "player": ps}}),
            );
        }
        _ => {}
    }
    if !is_allowed(name) {
        return json_resp(
            StatusCode::FORBIDDEN,
            json!({"error": format!("手机遥控不开放这条命令: {name}")}),
        );
    }
    if name.starts_with("emby.") || name.starts_with("player.") {
        merge_session(&ctx, args);
    }
    match lp_bus::invoke(&ctx, name, args.clone()) {
        Ok(out) => {
            if changes_accounts(name) {
                lp_bus::emit("account.status", &json!({}), "");
            }
            json_resp(StatusCode::OK, json!({"data": out}))
        }
        Err(err) => json_resp(StatusCode::OK, json!({"error": err.msg})),
    }
}

pub fn register_commands() {
    lp_bus::register("companion.start", |_ctx, _seq, _a| {
        start();
        Ok(status())
    });

    lp_bus::register("companion.status", |_ctx, _seq, _a| Ok(status()));

    lp_bus::register("companion.setEnabled", |_ctx, _seq, a| {
        let Some(on) = a.get("enabled").and_then(Value::as_bool) else {
            return Err(BusError::new(E_INVALID, "缺少 enabled"));
        };
        lp_config::update(|c| {
            c.companion_enabled = on;
        })
        .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))?;
        stop();
        if on {
            start();
        }
        Ok(status())
    });

    lp_bus::register("companion.setNowPlaying", |_ctx, _seq, a| {
        let t = a
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        state().lock().unwrap_or_else(|e| e.into_inner()).title = t.clone();
        Ok(json!({"title": t}))
    });
}
