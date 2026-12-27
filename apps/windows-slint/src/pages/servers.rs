use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use linplayer_core::LinPlayerCommands;
use serde_json::{Value, json};
use slint::{Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};

use crate::core::Session;
use crate::{BatchPreviewItem, ServerItemData, ServerLineItem, win_chrome};

use super::{AppCtx, browse, home, str_field};

static QUARK_QR_GEN: AtomicU64 = AtomicU64::new(0);

/// 根据服务器名称、备注、地址与类型识别品牌，用于展示对应影视服务器图标。
pub fn detect_server_brand(
    name: &str,
    remark: &str,
    url: &str,
    source_kind: &str,
    plugin_server_type: &str,
) -> &'static str {
    let kind = source_kind.trim().to_ascii_lowercase();
    if kind == "uhd" {
        return "uhd";
    }
    if kind == "quark" {
        return "quark";
    }
    let hay = format!(
        "{} {} {} {}",
        name.to_lowercase(),
        remark.to_lowercase(),
        url.to_lowercase(),
        plugin_server_type.to_lowercase()
    );
    if hay.contains("夸克") || hay.contains("quark") {
        return "quark";
    }
    if hay.contains("极空间")
        || hay.contains("极影视")
        || hay.contains("zspace")
        || hay.contains("zconnect")
        || hay.contains("zos.")
        || hay.contains("zvideo")
    {
        return "zspace";
    }
    if hay.contains("jellyfin") {
        return "jellyfin";
    }
    if hay.contains("plex") {
        return "plex";
    }
    if hay.contains("飞牛") || hay.contains("fnos") || hay.contains("trim") {
        return "fnos";
    }
    if kind == "emby" || hay.contains("emby") {
        return "emby";
    }
    "generic"
}

fn is_local_custom_icon(icon_url: &str) -> bool {
    let s = icon_url.trim();
    !s.is_empty() && !s.starts_with("http://") && !s.starts_with("https://")
}

#[derive(Clone)]
struct AccountMeta {
    server: String,
    name: String,
    username: String,
    remark: String,
    source_kind: String,
    brand: String,
    icon_url: String,
    lines: Vec<(String, String)>, // (name, url)
    active_line: usize,
    allow_insecure_tls: bool,
    active: bool,
}

fn parse_accounts(list: &Value) -> Vec<AccountMeta> {
    let mut out = Vec::new();
    let Some(arr) = list.as_array() else {
        return out;
    };
    for item in arr {
        let server = str_field(item, "server");
        let name = {
            let n = str_field(item, "name");
            if n.is_empty() { server.clone() } else { n }
        };
        let username = str_field(item, "user_name");
        let remark = str_field(item, "remark");
        let icon_url = str_field(item, "icon_url");
        let source_kind = {
            let k = str_field(item, "source_kind");
            if k.is_empty() { "emby".into() } else { k }
        };
        let plugin_server_type = item
            .get("plugin")
            .map(|p| str_field(p, "server_type"))
            .unwrap_or_default();
        let brand = detect_server_brand(
            &name,
            &remark,
            &server,
            &source_kind,
            &plugin_server_type,
        )
        .to_string();
        let active_line = item.get("active_line").and_then(Value::as_u64).unwrap_or(0) as usize;
        let allow_insecure_tls = item
            .get("allow_insecure_tls")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let active = item.get("active").and_then(Value::as_bool).unwrap_or(false);

        let mut lines = Vec::new();
        if let Some(larr) = item.get("lines").and_then(Value::as_array) {
            for (idx, l) in larr.iter().enumerate() {
                let u = str_field(l, "url");
                if u.is_empty() {
                    continue;
                }
                let ln = {
                    let n = str_field(l, "name");
                    if n.is_empty() {
                        format!("线路 {}", idx + 1)
                    } else {
                        n
                    }
                };
                lines.push((ln, u));
            }
        }
        out.push(AccountMeta {
            server,
            name,
            username,
            remark,
            source_kind,
            brand,
            icon_url,
            lines,
            active_line,
            allow_insecure_tls,
            active,
        });
    }
    out
}

pub fn refresh_accounts(ctx: &AppCtx) {
    refresh_accounts_inner(ctx, true);
}

pub fn refresh_accounts_silent(ctx: &AppCtx) {
    refresh_accounts_inner(ctx, false);
}

/// 同步切换当前服务器并立刻刷新 `ctx.session`，供跨服搜索/聚合继续观看在 `detail::open` 前调用，杜绝新 item_id 配旧 token 竞态。
pub fn switch_active_server_sync(ctx: &AppCtx, server_id: &str) -> Result<(), String> {
    ctx.core
        .account_set_active_server(json!({ "server_id": server_id }))
        .map_err(|e| e.advice().to_string())?;
    let accounts = ctx
        .core
        .account_list_accounts(json!({}))
        .map(|v| parse_accounts(&v))
        .unwrap_or_default();
    let mut active_name = String::new();
    let mut active_kind = "emby".to_string();
    for a in &accounts {
        if a.active {
            active_name = a.name.clone();
            active_kind = a.source_kind.clone();
        }
    }
    let mut active_session: Option<Session> = ctx
        .core
        .emby_current_session(json!({}))
        .ok()
        .and_then(|cur| Session::from_account_json(&cur));
    if let Some(ref mut s) = active_session {
        if !active_name.is_empty() {
            s.server_name = active_name;
        }
        if !active_kind.is_empty() {
            s.source_kind = active_kind;
        }
    }
    if active_session.is_none() {
        return Err("切换服务器后未能获取有效会话".into());
    }
    ctx.set_session(active_session);
    refresh_accounts_silent(ctx);
    Ok(())
}

fn refresh_accounts_inner(ctx: &AppCtx, allow_auto_nav: bool) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let accounts = ctx
            .core
            .account_list_accounts(json!({}))
            .map(|v| parse_accounts(&v))
            .unwrap_or_default();

        let mut active_acc: Option<AccountMeta> = None;
        let mut active_name = String::new();
        let mut active_kind = "emby".to_string();
        let mut active_brand = "emby".to_string();
        for a in &accounts {
            if a.active {
                active_acc = Some(a.clone());
                active_name = a.name.clone();
                active_kind = a.source_kind.clone();
                active_brand = a.brand.clone();
            }
        }
        let accounts_for_ui = accounts.clone();
        let custom_icon_targets: Vec<(String, String, bool)> = accounts
            .iter()
            .filter(|a| is_local_custom_icon(&a.icon_url))
            .map(|a| (a.server.clone(), a.icon_url.clone(), a.active))
            .collect();

        let is_active_file_browse = active_kind != "emby" && active_kind != "uhd";
        let mut active_session: Option<Session> = if is_active_file_browse {
            active_acc.as_ref().map(|a| Session {
                server: a.server.clone(),
                account_server: a.server.clone(),
                token: String::new(),
                user_id: a.username.clone(),
                device_id: "linplayer-desktop".to_string(),
                server_name: a.name.clone(),
                source_kind: a.source_kind.clone(),
            })
        } else {
            ctx.core
                .emby_current_session(json!({}))
                .ok()
                .and_then(|cur| Session::from_account_json(&cur))
        };
        if let Some(ref mut s) = active_session {
            if !active_name.is_empty() {
                s.server_name = active_name;
            }
            if !active_kind.is_empty() {
                s.source_kind = active_kind;
            }
        }

        let has_active = active_session.is_some();
        let active_is_fb = active_session
            .as_ref()
            .map(|s| s.is_file_browse())
            .unwrap_or(false);
        ctx.set_session(active_session);

        let auto_gate = allow_auto_nav && std::env::var("LP_START_ROUTE").is_err();
        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let rows: Vec<ServerItemData> = accounts_for_ui
                    .into_iter()
                    .map(|a| ServerItemData {
                        id: SharedString::from(a.server.as_str()),
                        name: SharedString::from(a.name.as_str()),
                        url: SharedString::from(a.server.as_str()),
                        username: SharedString::from(a.username.as_str()),
                        remark: SharedString::from(a.remark.as_str()),
                        source_kind: SharedString::from(a.source_kind.as_str()),
                        brand: SharedString::from(a.brand.as_str()),
                        line_count: a.lines.len().max(1) as i32,
                        allow_insecure_tls: a.allow_insecure_tls,
                        status: SharedString::from("unknown"),
                        status_tip: SharedString::from("尚未探测连通性"),
                        active: a.active,
                        icon: Image::default(),
                        has_icon: false,
                    })
                    .collect();
                ui.set_servers_list(ModelRc::from(Rc::new(VecModel::from(rows))));
                ui.set_server_brand(SharedString::from(active_brand.as_str()));
                ui.set_server_has_icon(false);
                if !has_active && auto_gate {
                    super::set_active_route_kind("servers");
                    ui.set_current_route("servers".into());
                } else if has_active && active_is_fb && auto_gate {
                    super::set_active_route_kind("browse");
                    ui.set_current_route("browse".into());
                }
            }
        });

        if !custom_icon_targets.is_empty() {
            load_custom_server_icons(&ctx, custom_icon_targets);
        }

        if has_active && auto_gate {
            if active_is_fb {
                browse::load_root(&ctx);
            } else {
                home::load(&ctx);
            }
        }

        // 异步探测各台服务器连通性(区分 up / down / unknown, UI_PC.md §7.5)
        if !accounts.is_empty() {
            probe_all_accounts(&ctx);
        }
    });
}

pub fn probe_all_accounts(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let Ok(val) = ctx.core.account_probe_accounts(json!({})) else {
            return;
        };
        let mut status_map: HashMap<String, (String, String)> = HashMap::new();
        if let Some(arr) = val.as_array() {
            for p in arr {
                let srv = str_field(p, "server");
                if srv.is_empty() {
                    continue;
                }
                let ok = p.get("ok").and_then(Value::as_bool).unwrap_or(false);
                let ms = p.get("ms").and_then(Value::as_i64);
                let err = str_field(p, "error");
                if ok {
                    let tip = match ms {
                        Some(m) => format!("连通正常 · {m} ms"),
                        None => "连通正常".to_string(),
                    };
                    status_map.insert(srv, ("up".into(), tip));
                } else {
                    let tip = if err.is_empty() {
                        "探测不通，请检查网络或切换线路".to_string()
                    } else {
                        format!("探测不通：{err}")
                    };
                    status_map.insert(srv, ("down".into(), tip));
                }
            }
        }
        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let model = ui.get_servers_list();
            if let Some(vm) = model.as_any().downcast_ref::<VecModel<ServerItemData>>() {
                for i in 0..vm.row_count() {
                    if let Some(mut row) = vm.row_data(i) {
                        if let Some((st, tip)) = status_map.get(row.id.as_str()) {
                            row.status = SharedString::from(st.as_str());
                            row.status_tip = SharedString::from(tip.as_str());
                            vm.set_row_data(i, row);
                        }
                    }
                }
            }
        });
    });
}

pub fn add_uhd_server(ctx: &AppCtx, name: String, url: String, user: String, pass: String) {
    let ctx = ctx.clone();
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_servers_busy(true);
            ui.set_servers_status("正在登录 UHD 并拉取播放线路...".into());
        }
    });

    std::thread::spawn(move || {
        let server = url.trim().trim_end_matches('/').to_string();
        let res = ctx.core.uhd_login(json!({
            "server": server,
            "username": user.trim(),
            "password": pass,
            "name": name.trim(),
        }));

        let ui_weak = ctx.ui.clone();
        match res {
            Ok(data) => {
                let lc = data.get("line_count").and_then(Value::as_i64).unwrap_or(0);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_servers_busy(false);
                        ui.set_servers_status("".into());
                    }
                });
                let tip = if lc > 0 {
                    format!("UHD 登录成功，已自动同步 {lc} 条播放线路")
                } else {
                    "UHD 登录成功，正在载入媒体库".to_string()
                };
                ctx.toast(tip, false);
                refresh_accounts(&ctx);
                ctx.navigate("home");
            }
            Err(e) => {
                let msg = e.advice();
                let msg2 = msg.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_servers_busy(false);
                        ui.set_servers_status(msg.into());
                    }
                });
                ctx.toast(msg2, true);
            }
        }
    });
}

pub fn add_uhd_code(ctx: &AppCtx, name: String, url: String, code: String) {
    let ctx = ctx.clone();
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_servers_busy(true);
            ui.set_servers_status("正在使用 8 位登录码换取 UHD 会话...".into());
        }
    });

    std::thread::spawn(move || {
        let server = url.trim().trim_end_matches('/').to_string();
        let res = ctx.core.uhd_login_code(json!({
            "server": server,
            "code": code.trim(),
            "name": name.trim(),
        }));

        let ui_weak = ctx.ui.clone();
        match res {
            Ok(data) => {
                let lc = data.get("line_count").and_then(Value::as_i64).unwrap_or(0);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_servers_busy(false);
                        ui.set_servers_status("".into());
                    }
                });
                let tip = if lc > 0 {
                    format!("UHD 登录成功，已自动同步 {lc} 条播放线路")
                } else {
                    "UHD 登录成功，正在载入媒体库".to_string()
                };
                ctx.toast(tip, false);
                refresh_accounts(&ctx);
                ctx.navigate("home");
            }
            Err(e) => {
                let msg = e.advice();
                let msg2 = msg.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_servers_busy(false);
                        ui.set_servers_status(msg.into());
                    }
                });
                ctx.toast(msg2, true);
            }
        }
    });
}

pub fn open_uhd_authorize(ctx: &AppCtx, url: String) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let server = url.trim().trim_end_matches('/').to_string();
        match ctx.core.uhd_build_authorize_url(json!({
            "server": server,
            "callback": "uhdnow://linplayer/auth",
            "client": "LinPlayer",
        })) {
            Ok(v) => {
                let auth_url = str_field(&v, "url");
                if !auth_url.is_empty() {
                    win_chrome::open_external(&auth_url);
                    ctx.toast("已打开浏览器授权页，完成后请将 8 位登录码粘贴到输入框", false);
                }
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

pub fn add_server(ctx: &AppCtx, name: String, url: String, user: String, pass: String) {
    let ctx = ctx.clone();
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_servers_busy(true);
            ui.set_servers_status("正在登录 Emby 服务器...".into());
        }
    });

    std::thread::spawn(move || {
        let server = url.trim().trim_end_matches('/').to_string();
        let res = ctx.core.emby_login(json!({
            "server": server,
            "username": user.trim(),
            "password": pass,
            "device_id": "linplayer-desktop",
            "name": name.trim(),
        }));

        let ui_weak = ctx.ui.clone();
        match res {
            Ok(_) => {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_servers_busy(false);
                        ui.set_servers_status("".into());
                    }
                });
                ctx.toast("登录成功，正在载入媒体库", false);
                refresh_accounts(&ctx);
                ctx.navigate("home");
            }
            Err(e) => {
                let msg = e.advice();
                let msg2 = msg.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_servers_busy(false);
                        ui.set_servers_status(msg2.into());
                    }
                });
                ctx.toast(msg, true);
            }
        }
    });
}

pub fn select_server(ctx: &AppCtx, server_id: String) {
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx
        .core
        .account_set_active_server(json!({ "server_id": server_id }))
    {
        Ok(_) => {
            let accounts = ctx
                .core
                .account_list_accounts(json!({}))
                .map(|v| parse_accounts(&v))
                .unwrap_or_default();
            let is_fb = accounts
                .iter()
                .find(|a| a.active)
                .map(|a| a.source_kind != "emby" && a.source_kind != "uhd")
                .unwrap_or(false);
            refresh_accounts(&ctx);
            if is_fb {
                ctx.navigate("browse");
            } else {
                ctx.navigate("home");
            }
        }
        Err(e) => ctx.toast(e.advice(), true),
    });
}

fn decode_base64_standard(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if clean.is_empty() || clean.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    for chunk in clean.chunks_exact(4) {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Some(out)
}

pub fn cancel_quark_qr(ctx: &AppCtx) {
    QUARK_QR_GEN.fetch_add(1, Ordering::SeqCst);
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_quark_qr_loading(false);
            if ui.get_quark_qr_state().as_str() == "waiting"
                || ui.get_quark_qr_state().as_str() == "scanned"
            {
                ui.set_quark_qr_state("".into());
                ui.set_quark_qr_status("已停止轮询，需要时可重新生成二维码".into());
            }
        }
    });
}

pub fn start_quark_qr(ctx: &AppCtx, name: String) {
    let qr_gen = QUARK_QR_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_quark_qr_loading(true);
            ui.set_quark_qr_state("".into());
            ui.set_quark_qr_status("正在向夸克认证中心获取登录二维码...".into());
        }
    });

    let ctx_bg = ctx.clone();
    std::thread::spawn(move || {
        let res = ctx_bg.core.call("source.quarkQrStart", json!({}));
        if QUARK_QR_GEN.load(Ordering::SeqCst) != qr_gen {
            return;
        }
        let val = match res {
            Ok(v) => v,
            Err(e) => {
                let msg = e.advice();
                let ui_w = ctx_bg.ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_w.upgrade() {
                        ui.set_quark_qr_loading(false);
                        ui.set_quark_qr_state("error".into());
                        ui.set_quark_qr_status(msg.into());
                    }
                });
                return;
            }
        };

        let token = str_field(&val, "token");
        let req_id = str_field(&val, "request_id");
        let png_b64 = str_field(&val, "qr_png_base64");
        let decoded = decode_base64_standard(&png_b64)
            .and_then(|raw| image::load_from_memory(&raw).ok())
            .map(|img| {
                let rgba = img.to_rgba8();
                (rgba.width(), rgba.height(), rgba.into_raw())
            });

        let Some((w, h, raw_rgba)) = decoded else {
            let ui_w = ctx_bg.ui.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_w.upgrade() {
                    ui.set_quark_qr_loading(false);
                    ui.set_quark_qr_state("error".into());
                    ui.set_quark_qr_status("二维码图片解码失败，请点击重试".into());
                }
            });
            return;
        };

        let ui_w = ctx_bg.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_w.upgrade() {
                let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&raw_rgba, w, h);
                ui.set_quark_qr_image(Image::from_rgba8(buf));
                ui.set_quark_qr_has_image(true);
                ui.set_quark_qr_loading(false);
                ui.set_quark_qr_state("waiting".into());
                ui.set_quark_qr_status("请使用手机「夸克 App」扫码并确认登录".into());
            }
        });

        // 每 2 秒轮询一次扫码状态，最多 90 次（3 分钟）
        for _ in 0..90 {
            for _ in 0..20 {
                if QUARK_QR_GEN.load(Ordering::SeqCst) != qr_gen {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            if QUARK_QR_GEN.load(Ordering::SeqCst) != qr_gen {
                return;
            }
            match ctx_bg.core.call(
                "source.quarkQrPoll",
                json!({
                    "token": token,
                    "request_id": req_id,
                    "name": name,
                }),
            ) {
                Ok(v) => {
                    if QUARK_QR_GEN.load(Ordering::SeqCst) != qr_gen {
                        return;
                    }
                    let st = str_field(&v, "state");
                    let msg = str_field(&v, "message");
                    match st.as_str() {
                        "confirmed" => {
                            let nick = str_field(&v, "nickname");
                            let tip = if nick.is_empty() {
                                "夸克网盘扫码登录成功".to_string()
                            } else {
                                format!("夸克网盘已挂载（{nick}）")
                            };
                            let ui_ok = ctx_bg.ui.clone();
                            let tip_ui = tip.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(ui) = ui_ok.upgrade() {
                                    ui.set_quark_qr_state("confirmed".into());
                                    ui.set_quark_qr_status(tip_ui.into());
                                }
                            });
                            ctx_bg.toast(tip, false);
                            refresh_accounts(&ctx_bg);
                            ctx_bg.navigate("browse");
                            return;
                        }
                        "expired" => {
                            let ui_exp = ctx_bg.ui.clone();
                            let m = if msg.is_empty() {
                                "二维码已过期，请点击刷新".to_string()
                            } else {
                                msg
                            };
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(ui) = ui_exp.upgrade() {
                                    ui.set_quark_qr_state("expired".into());
                                    ui.set_quark_qr_status(m.into());
                                }
                            });
                            return;
                        }
                        "scanned" => {
                            let ui_sc = ctx_bg.ui.clone();
                            let m = if msg.is_empty() {
                                "已扫码，请在手机夸克 App 点击确认登录".to_string()
                            } else {
                                msg
                            };
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(ui) = ui_sc.upgrade() {
                                    ui.set_quark_qr_state("scanned".into());
                                    ui.set_quark_qr_status(m.into());
                                }
                            });
                        }
                        _ => {}
                    }
                }
                Err(e) => {
                    if QUARK_QR_GEN.load(Ordering::SeqCst) != qr_gen {
                        return;
                    }
                    let msg = e.advice();
                    let ui_err = ctx_bg.ui.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = ui_err.upgrade() {
                            ui.set_quark_qr_state("error".into());
                            ui.set_quark_qr_status(msg.into());
                        }
                    });
                    return;
                }
            }
        }
        if QUARK_QR_GEN.load(Ordering::SeqCst) == qr_gen {
            let ui_to = ctx_bg.ui.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_to.upgrade() {
                    ui.set_quark_qr_state("expired".into());
                    ui.set_quark_qr_status("二维码已超时，请点击刷新".into());
                }
            });
        }
    });
}

pub fn add_quark_cookie(ctx: &AppCtx, name: String, cookie: String) {
    cancel_quark_qr(ctx);
    let ck = cookie.trim().to_string();
    if ck.is_empty() {
        ctx.toast("请粘贴夸克 Cookie", true);
        return;
    }
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_servers_busy(true);
            ui.set_servers_status("正在验证夸克网盘 Cookie...".into());
        }
    });
    let ctx_bg = ctx.clone();
    std::thread::spawn(move || {
        let res = ctx_bg.core.source_login(json!({
            "kind": "quark",
            "base_url": "",
            "username": "",
            "password": "",
            "cookie": ck,
            "name": name.trim(),
        }));
        match res {
            Ok(v) => {
                let nick = str_field(&v, "username");
                let tip = if nick.is_empty() || nick.eq_ignore_ascii_case("quark") {
                    "已挂载夸克网盘".to_string()
                } else {
                    format!("已挂载夸克网盘（{nick}）")
                };
                let ui_ok = ctx_bg.ui.clone();
                let tip_ui = tip.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_ok.upgrade() {
                        ui.set_servers_busy(false);
                        ui.set_servers_status(tip_ui.into());
                    }
                });
                ctx_bg.toast(tip, false);
                refresh_accounts(&ctx_bg);
                ctx_bg.navigate("browse");
            }
            Err(e) => {
                let msg = e.advice();
                let ui_err = ctx_bg.ui.clone();
                let msg2 = msg.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_err.upgrade() {
                        ui.set_servers_busy(false);
                        ui.set_servers_status(msg2.into());
                    }
                });
                ctx_bg.toast(msg, true);
            }
        }
    });
}

pub fn remove_server(ctx: &AppCtx, server_id: String) {
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx
        .core
        .account_remove_account(json!({ "server_id": server_id }))
    {
        Ok(_) => {
            ctx.toast("已移除服务器", false);
            refresh_accounts(&ctx);
        }
        Err(e) => ctx.toast(e.advice(), true),
    });
}

/// 排序服务器(上移/下移, 对应 UI_PC.md §7.5 的 account.reorderAccounts)。
pub fn move_server(ctx: &AppCtx, from_idx: i32, delta: i32) {
    let to_idx = from_idx + delta;
    if from_idx < 0 || to_idx < 0 {
        return;
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx.core.account_reorder_accounts(json!({
        "from": from_idx,
        "to": to_idx,
    })) {
        Ok(_) => refresh_accounts_silent(&ctx),
        Err(e) => ctx.toast(e.advice(), true),
    });
}

/// 编辑服务器弹窗保存(UI_PC.md §7.5: 名称 / 账号 / 密码 / 备注 / TLS; 改账密必须走 emby.relogin 换新 token)。
pub fn save_edit_server(
    ctx: &AppCtx,
    server_id: String,
    name: String,
    username: String,
    password: String,
    remark: String,
    allow_insecure_tls: bool,
) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        // 先更新备注/名称/TLS
        let upd = ctx.core.account_update_account(json!({
            "server_id": server_id,
            "name": name.trim(),
            "remark": remark.trim(),
            "allow_insecure_tls": allow_insecure_tls,
        }));
        if let Err(e) = upd {
            ctx.toast(e.advice(), true);
            return;
        }
        // 如果填了新密码, 走 emby.relogin 真登一次换新 token!
        if !password.is_empty() {
            if let Err(e) = ctx.core.emby_relogin(json!({
                "server_id": server_id,
                "username": username.trim(),
                "password": password,
            })) {
                ctx.toast(format!("重新登录失败：{}", e.advice()), true);
                return;
            }
            ctx.toast("已重新登录并更新服务器信息", false);
        } else {
            ctx.toast("服务器信息已保存", false);
        }
        refresh_accounts_silent(&ctx);
    });
}

pub fn pick_server_icon(ctx: &AppCtx, server_id: String) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let Some(file) = win_chrome::pick_file("选择服务器图标", "图片文件", "*.png;*.jpg;*.jpeg;*.webp;*.ico") else {
            return;
        };
        match ctx.core.account_set_account_icon_file(json!({
            "server_id": server_id,
            "file_path": file,
        })) {
            Ok(_) => {
                ctx.toast("服务器图标已更新", false);
                refresh_accounts_silent(&ctx);
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

pub fn clear_server_icon(ctx: &AppCtx, server_id: String) {
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx
        .core
        .account_clear_account_icon(json!({ "server_id": server_id }))
    {
        Ok(_) => {
            ctx.toast("已清除自定义图标", false);
            refresh_accounts_silent(&ctx);
        }
        Err(e) => ctx.toast(e.advice(), true),
    });
}

/// 打开某台服务器的线路管理弹窗(UI_PC.md §7.5: 先出表零等待, 空表回落主线, 不展示线路地址)。
pub fn open_lines_modal(ctx: &AppCtx, server_id: String) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let accounts = ctx
            .core
            .account_list_accounts(json!({}))
            .map(|v| parse_accounts(&v))
            .unwrap_or_default();
        let Some(acc) = accounts.into_iter().find(|a| a.server == server_id) else {
            ctx.toast("找不到该服务器", true);
            return;
        };
        let mut items = Vec::new();
        if acc.lines.is_empty() {
            items.push(ServerLineItem {
                index: 0,
                name: SharedString::from("主线路"),
                url: SharedString::from(acc.server.as_str()),
                latency_text: SharedString::from("未测速"),
                latency_tier: SharedString::from("pending"),
                active: true,
            });
        } else {
            for (idx, (lname, lurl)) in acc.lines.iter().enumerate() {
                items.push(ServerLineItem {
                    index: idx as i32,
                    name: SharedString::from(lname.as_str()),
                    url: SharedString::from(lurl.as_str()),
                    latency_text: SharedString::from("未测速"),
                    latency_tier: SharedString::from("pending"),
                    active: idx == acc.active_line,
                });
            }
        }
        let sname = acc.name;
        let sid = acc.server;
        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_lines_modal_server_id(sid.into());
                ui.set_lines_modal_server_name(sname.into());
                ui.set_lines_modal_items(ModelRc::from(Rc::new(VecModel::from(items))));
                ui.set_lines_modal_open(true);
            }
        });
    });
}

/// 逐条并发测速(UI_PC.md §7.5 & §8.2: 零等待先出表, 逐条更新延迟, 三态: 测速中 / — / ms)。
pub fn probe_server_lines(ctx: &AppCtx, server_id: String) {
    let count = ctx
        .ui
        .upgrade()
        .map(|u| u.get_lines_modal_items().row_count())
        .unwrap_or(0);
    if count == 0 {
        return;
    }
    // 全部先标「测速中...」
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            let model = ui.get_lines_modal_items();
            if let Some(vm) = model.as_any().downcast_ref::<VecModel<ServerLineItem>>() {
                for i in 0..vm.row_count() {
                    if let Some(mut r) = vm.row_data(i) {
                        r.latency_text = SharedString::from("测速中...");
                        r.latency_tier = SharedString::from("pending");
                        vm.set_row_data(i, r);
                    }
                }
            }
        }
    });

    for idx in 0..count {
        let c = ctx.clone();
        let sid = server_id.clone();
        std::thread::spawn(move || {
            let res = c.core.account_probe_line(json!({
                "server_id": sid,
                "index": idx,
            }));
            let (text, tier) = match res {
                Ok(v) => match v.get("ms").and_then(Value::as_i64) {
                    Some(ms) => {
                        let tier = if ms < 150 {
                            "good"
                        } else if ms < 400 {
                            "mid"
                        } else {
                            "slow"
                        };
                        (format!("{ms} ms"), tier.to_string())
                    }
                    None => ("—".to_string(), "dead".to_string()),
                },
                Err(_) => ("—".to_string(), "dead".to_string()),
            };
            let ui_w = c.ui.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_w.upgrade() {
                    let model = ui.get_lines_modal_items();
                    if let Some(vm) = model.as_any().downcast_ref::<VecModel<ServerLineItem>>() {
                        if let Some(mut row) = vm.row_data(idx) {
                            row.latency_text = SharedString::from(text);
                            row.latency_tier = SharedString::from(tier);
                            vm.set_row_data(idx, row);
                        }
                    }
                }
            });
        });
    }
}

/// 同步线路(UI_PC.md §7.5: 服主未部署同步服务是常态, 不当严重报错)。
pub fn sync_server_lines(ctx: &AppCtx, server_id: String) {
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx
        .core
        .account_sync_lines(json!({ "server_id": server_id }))
    {
        Ok(_) => {
            ctx.toast("已同步服务器线路", false);
            open_lines_modal(&ctx, server_id);
        }
        Err(e) => {
            ctx.toast(format!("未同步到新线路：{}", e.advice()), false);
        }
    });
}

pub fn set_active_line(ctx: &AppCtx, server_id: String, index: i32) {
    let ctx = ctx.clone();
    std::thread::spawn(move || match ctx.core.account_set_active_line(json!({
        "server_id": server_id,
        "index": index,
    })) {
        Ok(_) => {
            ctx.toast("已切换生效线路", false);
            open_lines_modal(&ctx, server_id);
            refresh_accounts_silent(&ctx);
        }
        Err(e) => ctx.toast(e.advice(), true),
    });
}

pub fn add_server_line(ctx: &AppCtx, server_id: String, name: String, url: String) {
    let u = url.trim().trim_end_matches('/').to_string();
    if u.is_empty() {
        ctx.toast("请输入线路地址", true);
        return;
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let accounts = ctx
            .core
            .account_list_accounts(json!({}))
            .map(|v| parse_accounts(&v))
            .unwrap_or_default();
        let Some(acc) = accounts.into_iter().find(|a| a.server == server_id) else {
            return;
        };
        let mut lines: Vec<Value> = if acc.lines.is_empty() {
            vec![json!({ "name": "主线路", "url": acc.server })]
        } else {
            acc.lines
                .into_iter()
                .map(|(n, l)| json!({ "name": n, "url": l }))
                .collect()
        };
        let label = if name.trim().is_empty() {
            format!("线路 {}", lines.len() + 1)
        } else {
            name.trim().to_string()
        };
        lines.push(json!({ "name": label, "url": u }));
        match ctx.core.account_set_lines(json!({
            "server_id": server_id,
            "lines": lines,
        })) {
            Ok(_) => {
                ctx.toast("已添加线路", false);
                open_lines_modal(&ctx, server_id);
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

pub fn remove_server_line(ctx: &AppCtx, server_id: String, index: i32) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let accounts = ctx
            .core
            .account_list_accounts(json!({}))
            .map(|v| parse_accounts(&v))
            .unwrap_or_default();
        let Some(acc) = accounts.into_iter().find(|a| a.server == server_id) else {
            return;
        };
        let mut lines = acc.lines;
        let idx = index as usize;
        if idx >= lines.len() {
            return;
        }
        lines.remove(idx);
        let payload: Vec<Value> = lines
            .into_iter()
            .map(|(n, l)| json!({ "name": n, "url": l }))
            .collect();
        match ctx.core.account_set_lines(json!({
            "server_id": server_id,
            "lines": payload,
        })) {
            Ok(_) => {
                ctx.toast("已删除线路", false);
                open_lines_modal(&ctx, server_id);
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

/// 批量解析服务器文本(account.batchParse)。
pub fn parse_batch_text(ctx: &AppCtx, text: String) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let rows: Vec<BatchPreviewItem> = ctx
            .core
            .account_batch_parse(json!({ "text": text }))
            .ok()
            .and_then(|v| {
                v.as_array().map(|arr| {
                    arr.iter()
                        .map(|b| {
                            let name = str_field(b, "name");
                            let url = str_field(b, "server");
                            let username = str_field(b, "username");
                            let lcnt = b
                                .get("lines")
                                .and_then(Value::as_array)
                                .map(|l| l.len())
                                .unwrap_or(1) as i32;
                            BatchPreviewItem {
                                name: SharedString::from(if name.is_empty() {
                                    url.as_str()
                                } else {
                                    name.as_str()
                                }),
                                url: SharedString::from(url),
                                username: SharedString::from(username),
                                line_count: lcnt,
                            }
                        })
                        .collect()
                })
            })
            .unwrap_or_default();
        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_batch_preview_items(ModelRc::from(Rc::new(VecModel::from(rows))));
            }
        });
    });
}

pub fn commit_batch_add(ctx: &AppCtx, text: String, fallback_user: String, fallback_pass: String) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let Ok(blocks) = ctx.core.account_batch_parse(json!({ "text": text })) else {
            ctx.toast("无法解析批量文本", true);
            return;
        };
        let mut payload = json!({ "blocks": blocks });
        if !fallback_user.trim().is_empty() {
            payload["fallback_username"] = json!(fallback_user.trim());
        }
        if !fallback_pass.is_empty() {
            payload["fallback_password"] = json!(fallback_pass);
        }
        match ctx.core.account_batch_add_servers(payload) {
            Ok(res) => {
                let total = res.as_array().map(|a| a.len()).unwrap_or(0);
                let ok_cnt = res
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter(|r| r.get("ok").and_then(Value::as_bool).unwrap_or(false))
                            .count()
                    })
                    .unwrap_or(0);
                ctx.toast(format!("批量添加完成：成功 {ok_cnt} / {total} 台"), false);
                let ui_weak = ctx.ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_batch_modal_open(false);
                    }
                });
                refresh_accounts(&ctx);
            }
            Err(e) => ctx.toast(e.advice(), true),
        }
    });
}

pub fn test_connection(ctx: &AppCtx, url: String) {
    let ctx = ctx.clone();
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_servers_status("正在检测服务器连通性...".into());
        }
    });
    std::thread::spawn(move || {
        let server = url.trim().trim_end_matches('/').to_string();
        let ui_weak = ctx.ui.clone();
        match ctx.core.account_test_connection(json!({ "server": server })) {
            Ok(info) => {
                let name = str_field(&info, "name");
                let ver = str_field(&info, "version");
                let msg = format!("连接正常 · {name} {ver}");
                let msg2 = msg.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_servers_status(msg2.into());
                    }
                });
                ctx.toast(msg, false);
            }
            Err(e) => {
                let msg = e.advice();
                let msg2 = msg.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_servers_status(msg2.into());
                    }
                });
                ctx.toast(msg, true);
            }
        }
    });
}

/// 仅为用户手动上传了本地图标的服务器异步解码并贴入模型与顶栏；其余服务器直接零耗时展示矢量品牌图标。
fn load_custom_server_icons(ctx: &AppCtx, targets: Vec<(String, String, bool)>) {
    let ui_weak = ctx.ui.clone();
    std::thread::spawn(move || {
        let mut decoded: Vec<(String, u32, u32, Vec<u8>, bool)> = Vec::new();
        for (server_id, path, is_active) in targets {
            if !Path::new(&path).is_file() {
                continue;
            }
            let Ok(img) = image::open(&path) else {
                continue;
            };
            let resized = if img.width() > 96 || img.height() > 96 {
                img.thumbnail(96, 96)
            } else {
                img
            };
            let rgba = resized.to_rgba8();
            let (w, h) = rgba.dimensions();
            if w > 0 && h > 0 {
                decoded.push((server_id, w, h, rgba.into_raw(), is_active));
            }
        }
        if decoded.is_empty() {
            return;
        }
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let model = ui.get_servers_list();
            for (server_id, w, h, raw, is_active) in decoded {
                let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&raw, w, h);
                let slint_img = Image::from_rgba8(buf);
                if is_active {
                    ui.set_server_icon(slint_img.clone());
                    ui.set_server_has_icon(true);
                }
                if let Some(vm) = model.as_any().downcast_ref::<VecModel<ServerItemData>>() {
                    for i in 0..vm.row_count() {
                        if let Some(mut row) = vm.row_data(i) {
                            if row.id.as_str() == server_id {
                                row.icon = slint_img.clone();
                                row.has_icon = true;
                                vm.set_row_data(i, row);
                                break;
                            }
                        }
                    }
                }
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::detect_server_brand;

    #[test]
    fn detects_server_brands_accurately() {
        assert_eq!(
            detect_server_brand("极影视", "", "http://192.168.1.10:5055", "emby", ""),
            "zspace"
        );
        assert_eq!(
            detect_server_brand("家里NAS", "极空间主力", "https://demo.zconnect.cn", "emby", ""),
            "zspace"
        );
        assert_eq!(
            detect_server_brand("paul_电报服", "", "https://paul.example.com", "emby", ""),
            "emby"
        );
        assert_eq!(
            detect_server_brand("Media", "", "https://jf.example.com", "emby", "jellyfin"),
            "jellyfin"
        );
        assert_eq!(
            detect_server_brand("Plex Home", "", "https://plex.example.com", "emby", ""),
            "plex"
        );
        assert_eq!(
            detect_server_brand("飞牛影视", "", "http://192.168.1.8:8005", "emby", ""),
            "fnos"
        );
        assert_eq!(
            detect_server_brand("任意服", "", "https://uhd.example.com", "uhd", ""),
            "uhd"
        );
        assert_eq!(
            detect_server_brand("夸克网盘", "", "Quark", "quark", ""),
            "quark"
        );
    }
}
