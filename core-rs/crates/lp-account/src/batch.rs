//! 批量分享文本导入与深链编排（对齐 core/account/batch.go）。

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

use lp_bus::{BusError, E_INVALID};
use lp_config::{Account, ServerLine};

use crate::emby_lite::EmbyLiteClient;
use crate::serverbatch::{Block, build_icon_url, normalize_url, parse_deep_link, parse_share_text};

static STARTUP_TAKEN: AtomicBool = AtomicBool::new(false);

fn server_lines(b: &Block) -> Vec<ServerLine> {
    b.lines
        .iter()
        .map(|l| {
            let u = normalize_url(&l.url);
            ServerLine {
                id: u.trim_end_matches('/').to_string(),
                name: l.name.clone(),
                url: u,
                remark: None,
            }
        })
        .collect()
}

/// 将分享块中的弹幕线路去重追加到 `config.danmaku_sources`。
fn merge_danmaku_lines(c: &mut lp_config::AppConfig, b: &Block) {
    if b.danmaku_lines.is_empty() {
        return;
    }
    let mut list: Vec<Value> = c
        .danmaku_sources
        .as_ref()
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut changed = false;
    for l in &b.danmaku_lines {
        let api = normalize_url(&l.url);
        let id = api.trim_end_matches('/').to_string();
        let dup = list
            .iter()
            .any(|x| x.get("id").and_then(Value::as_str) == Some(id.as_str()));
        if dup {
            continue;
        }
        list.push(json!({
            "id": id,
            "name": l.name,
            "api_url": api,
            "official": false,
            "auth_type": "none",
        }));
        changed = true;
    }
    if changed {
        c.danmaku_sources = Some(Value::Array(list));
    }
}

pub(crate) fn register_batch_commands(client: EmbyLiteClient) {
    lp_bus::register("account.batchParse", |_ctx, _seq, a| {
        let text = crate::str_arg(&a, "text");
        Ok(serde_json::to_value(parse_share_text(&text)).unwrap())
    });

    lp_bus::register("account.parseDeepLink", |_ctx, _seq, a| {
        let u = crate::str_arg(&a, "url");
        Ok(serde_json::to_value(parse_deep_link(&u)).unwrap())
    });

    lp_bus::register("account.startupDeepLink", |_ctx, _seq, _a| {
        if STARTUP_TAKEN.swap(true, Ordering::AcqRel) {
            return Ok(Value::Null);
        }
        for arg in std::env::args().skip(1) {
            if arg.starts_with("linplayer://") {
                return Ok(Value::String(arg));
            }
        }
        Ok(Value::Null)
    });

    lp_bus::register("account.batchAddServers", move |_ctx, _seq, a| {
        let raw_blocks = a.get("blocks").cloned().unwrap_or(Value::Null);
        let blocks: Vec<Block> = serde_json::from_value(raw_blocks)
            .map_err(|e| BusError::new(E_INVALID, format!("blocks 不合法: {e}")))?;
        let fb_user = crate::str_arg(&a, "fallback_username").trim().to_string();
        let fb_pass = crate::str_arg(&a, "fallback_password");
        let fb_name = crate::str_arg(&a, "fallback_name").trim().to_string();
        let device_id = lp_config::current().device_id;

        let mut out = Vec::new();
        for b in &blocks {
            let lines = server_lines(b);
            if lines.is_empty() {
                continue;
            }
            let display = lines[0].name.clone();
            let mut username = b
                .username
                .as_deref()
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            if username.is_empty() {
                username = fb_user.clone();
            }
            if username.is_empty() {
                out.push(json!({
                    "server_id": Value::Null,
                    "name": display,
                    "error": "缺用户名",
                }));
                continue;
            }
            let password = b.password.clone().unwrap_or_else(|| fb_pass.clone());

            let mut added = String::new();
            let mut last_err = String::new();
            for (idx, line) in lines.iter().enumerate() {
                match client.login(&line.url, &username, &password, &device_id) {
                    Ok((_, res)) => {
                        let probed = client.probe_name(&line.url);
                        let name = if !probed.is_empty() {
                            probed
                        } else {
                            fb_name.clone()
                        };
                        let icon = build_icon_url(
                            &line.url,
                            &res.user_id,
                            res.primary_image_tag.as_deref().unwrap_or(""),
                        );
                        let acc = Account {
                            server: res.server.clone(),
                            token: res.token,
                            user_id: res.user_id,
                            user_name: res.user_name,
                            name,
                            icon_url: Some(icon),
                            password: if password.is_empty() {
                                None
                            } else {
                                Some(password.clone())
                            },
                            lines: lines.clone(),
                            active_line: idx,
                            ..Account::default()
                        };
                        crate::update_and_sync(|c| {
                            c.upsert(acc);
                            merge_danmaku_lines(c, b);
                            Ok(())
                        })?;
                        added = res.server;
                        break;
                    }
                    Err(e) => {
                        last_err = e.to_string();
                    }
                }
            }
            if !added.is_empty() {
                out.push(json!({
                    "server_id": added,
                    "name": display,
                    "error": Value::Null,
                }));
            } else {
                if last_err.is_empty() {
                    last_err = "所有线路均无法连接".into();
                }
                out.push(json!({
                    "server_id": Value::Null,
                    "name": display,
                    "error": last_err,
                }));
            }
        }
        Ok(Value::Array(out))
    });
}
