//! 文件浏览型数据源命令层（全部 13 条 source.* 命令，对齐 core/sourcecmd）。

pub mod history;
pub mod local;
pub mod quark;
pub mod quark_qr;
pub mod types;

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};

use serde::Serialize;
use serde_json::{Map, Value, json};

use lp_bus::{Args, BusError, E_AUTH, E_INTERNAL, E_INVALID, E_UNSUPPORTED, E_UPSTREAM};
use lp_config::Account;
use lp_emby::ExternalSub;
use lp_net::prefetch::ResignWithHeadersFn;

use quark::{QuarkBackend, normalize_cookie};
use types::{Entry, KIND_LOCAL, KIND_QUARK, Server, SourceError, legacy_debug_label};

/// Phase 3 `lp-player` 注入的源播放执行钩子，打破 crate 依赖环。
pub trait SourcePlayExecutor: Send + Sync {
    #[allow(clippy::too_many_arguments)]
    fn play_source_with_proxy(
        &self,
        url: &str,
        title: &str,
        resume_secs: f64,
        headers: HashMap<String, String>,
        ua: &str,
        subs: Vec<ExternalSub>,
        resign: Option<ResignWithHeadersFn>,
    ) -> Result<Map<String, Value>, BusError>;
}

static PLAY_HOOK: OnceLock<RwLock<Option<Arc<dyn SourcePlayExecutor>>>> = OnceLock::new();
static QUARK: OnceLock<Arc<QuarkBackend>> = OnceLock::new();

pub fn register_play_executor(exec: Arc<dyn SourcePlayExecutor>) {
    let cell = PLAY_HOOK.get_or_init(|| RwLock::new(None));
    if let Ok(mut g) = cell.write() {
        *g = Some(exec);
    }
}

fn play_executor() -> Option<Arc<dyn SourcePlayExecutor>> {
    PLAY_HOOK.get()?.read().ok()?.clone()
}

fn quark() -> Arc<QuarkBackend> {
    QUARK.get_or_init(|| Arc::new(QuarkBackend::new())).clone()
}

#[derive(Serialize)]
struct FormField {
    key: &'static str,
    label: &'static str,
    #[serde(rename = "type")]
    kind: &'static str,
    placeholder: &'static str,
    required: bool,
    #[serde(skip_serializing_if = "is_false")]
    multiline: bool,
}

#[derive(Serialize)]
struct SourceForm {
    kind: &'static str,
    label: &'static str,
    hint: &'static str,
    can_test: bool,
    fields: Vec<FormField>,
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Serialize)]
struct CurrentSource {
    server_id: String,
    server_name: String,
    user_name: String,
    source_kind: String,
    is_file_browse: bool,
    active: bool,
}

fn str_arg(a: &Args, k: &str) -> String {
    a.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn num_arg(a: &Args, k: &str) -> f64 {
    a.get(k)
        .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|n| n as f64)))
        .unwrap_or(0.0)
}

fn classify_err(e: SourceError) -> BusError {
    if e.is_auth {
        BusError::new(E_AUTH, e.message)
    } else if e.unsupported {
        BusError::new(E_UNSUPPORTED, e.message)
    } else {
        BusError::new(E_UPSTREAM, e.message).retryable()
    }
}

fn source_server_of(acc: &Account) -> Option<Server> {
    let raw = acc.rest_value("source")?;
    let mut s: Server = serde_json::from_value(raw.clone()).ok()?;
    if s.id.is_empty() {
        s.id = acc.server.clone();
    }
    Some(s)
}

fn source_for(server_id: &str) -> Result<(String, Server), BusError> {
    let c = lp_config::current();
    let acc = if server_id.trim().is_empty() {
        c.active_account()
            .filter(|a| a.is_file_browse())
            .cloned()
            .ok_or_else(|| BusError::new(E_AUTH, "当前没有已登录的文件源"))?
    } else {
        c.find(server_id.trim())
            .filter(|a| a.is_file_browse())
            .cloned()
            .ok_or_else(|| BusError::new(E_AUTH, format!("找不到指定的文件源: {server_id}")))?
    };
    let kind = acc.source_kind();
    let srv = source_server_of(&acc)
        .ok_or_else(|| BusError::new(E_AUTH, "这个源的连接信息不完整,请重新登录一次"))?;
    Ok((kind, srv))
}

fn persist_rotated_quark(srv: &mut Server) {
    let Some(updates) = quark().take_rotated_credentials(&srv.id) else {
        return;
    };
    for (k, v) in updates {
        if k == "cookie" && !v.is_empty() {
            srv.token = Some(v.clone());
        }
        srv.extra.insert(k, v);
    }
    if let Ok(val) = serde_json::to_value(&*srv) {
        let srv_id = srv.id.clone();
        if let Err(e) = lp_config::try_update(false, |c| {
            let Some(acc) = c.find_mut(&srv_id) else {
                return Err(());
            };
            acc.set_rest_value("source", val);
            Ok(())
        }) {
            lp_bus::logf("warn", &format!("轮换凭据落盘失败(重启后可能要重新授权): {e}"));
        }
    }
}

fn do_login(a: &Args) -> Result<Value, BusError> {
    let kind = str_arg(a, "kind");
    if kind.is_empty() {
        return Err(BusError::new(E_INVALID, "缺少 kind"));
    }
    if kind != KIND_LOCAL && kind != KIND_QUARK {
        return Err(BusError::new(
            E_UNSUPPORTED,
            format!("这个版本还不支持 {kind} 这种源"),
        ));
    }
    let base_url = str_arg(a, "base_url").trim().to_string();
    let mut username = str_arg(a, "username");
    let password = str_arg(a, "password");
    let mut cookie = str_arg(a, "cookie");
    let mut display_name = str_arg(a, "name").trim().to_string();

    let id = if base_url.is_empty() {
        legacy_debug_label(&kind)
    } else {
        base_url.clone()
    };

    if kind == KIND_QUARK {
        cookie = normalize_cookie(&cookie);
        if cookie.is_empty() {
            return Err(BusError::new(E_AUTH, "请填写夸克网盘 Cookie"));
        }
        if let Ok((nick, merged)) = quark().fetch_account_info(&cookie) {
            if !merged.is_empty() {
                cookie = merged;
            }
            if username.is_empty() && !nick.is_empty() {
                username = nick;
            }
        }
        if display_name.is_empty() {
            display_name = "夸克网盘".into();
        }
    }

    let mut srv = Server {
        id: id.clone(),
        base_url,
        username: if username.is_empty() {
            None
        } else {
            Some(username.clone())
        },
        password: if password.is_empty() {
            None
        } else {
            Some(password)
        },
        token: if cookie.is_empty() {
            None
        } else {
            Some(cookie.clone())
        },
        extra: HashMap::new(),
    };
    if !cookie.is_empty() {
        srv.extra.insert("cookie".into(), cookie);
    }
    if let Some(ex) = a.get("extra").and_then(Value::as_object) {
        for (k, v) in ex {
            if let Some(s) = v.as_str() {
                srv.extra.insert(k.clone(), s.to_string());
            }
        }
    }

    // 校验根目录可列
    let check_res = if kind == KIND_LOCAL {
        local::list_dir(&srv, "")
    } else {
        quark().list_dir(&srv, "")
    };
    check_res.map_err(classify_err)?;

    let mut acc = Account {
        server: srv.id.clone(),
        user_name: if username.is_empty() {
            legacy_debug_label(&kind)
        } else {
            username
        },
        name: display_name,
        ..Account::default()
    };
    acc.set_rest_value("source_kind", Value::String(kind.clone()));
    if let Ok(sv) = serde_json::to_value(&srv) {
        acc.set_rest_value("source", sv);
    }
    let disp = acc.display_name();
    let uname = acc.user_name.clone();
    lp_config::update(|c| c.upsert(acc))
        .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))?;
    if kind == KIND_QUARK {
        persist_rotated_quark(&mut srv);
    }
    Ok(json!({
        "server_id": srv.id,
        "server_name": disp,
        "username": uname,
        "source_kind": kind,
    }))
}

pub fn register_commands() {
    history::register_history_commands();

    lp_bus::register("source.formSchema", |_ctx, _seq, _a| {
        let forms = vec![
            SourceForm {
                kind: "emby",
                label: "Emby",
                can_test: true,
                hint: "填服务器地址和账号即可。先点「测试连接」可以确认地址对不对。",
                fields: vec![
                    FormField {
                        key: "server",
                        label: "服务器地址",
                        kind: "url",
                        placeholder: "https://你的服务器地址",
                        required: true,
                        multiline: false,
                    },
                    FormField {
                        key: "username",
                        label: "用户名",
                        kind: "text",
                        placeholder: "",
                        required: true,
                        multiline: false,
                    },
                    FormField {
                        key: "password",
                        label: "密码",
                        kind: "password",
                        placeholder: "",
                        required: false,
                        multiline: false,
                    },
                ],
            },
            SourceForm {
                kind: "quark",
                label: "夸克网盘",
                can_test: false,
                hint: "支持夸克 App 扫码或粘贴浏览器 Cookie 直连挂载，原画多线程预取与云端转码流一键切换。",
                fields: vec![
                    FormField {
                        key: "cookie",
                        label: "Cookie",
                        kind: "text",
                        placeholder: "粘贴 pan.quark.cn 完整 Cookie（或使用上方扫码登录）",
                        required: true,
                        multiline: true,
                    },
                    FormField {
                        key: "name",
                        label: "显示名称（可选）",
                        kind: "text",
                        placeholder: "默认：夸克网盘",
                        required: false,
                        multiline: false,
                    },
                ],
            },
            SourceForm {
                kind: "local",
                label: "本机文件夹",
                can_test: false,
                hint: "选一个本机目录当作源。没有地址也没有账号密码。",
                fields: vec![FormField {
                    key: "path",
                    label: "本机目录",
                    kind: "dir",
                    placeholder: "",
                    required: true,
                    multiline: false,
                }],
            },
        ];
        Ok(serde_json::to_value(forms).unwrap())
    });

    lp_bus::register("source.currentSource", |_ctx, _seq, _a| {
        let c = lp_config::current();
        let Some(acc) = c.active_account() else {
            return Ok(Value::Null);
        };
        if !acc.is_file_browse() {
            return Ok(Value::Null);
        }
        Ok(serde_json::to_value(CurrentSource {
            server_id: acc.server.clone(),
            server_name: acc.display_name(),
            user_name: acc.user_name.clone(),
            source_kind: acc.source_kind(),
            is_file_browse: true,
            active: true,
        })
        .unwrap())
    });

    lp_bus::register("source.login", |_ctx, _seq, a| do_login(&a));

    lp_bus::register("source.listDir", |_ctx, _seq, a| {
        let (kind, mut srv) = source_for(&str_arg(&a, "server_id"))?;
        let dir_id = str_arg(&a, "dir_id");
        let res = match kind.as_str() {
            KIND_LOCAL => local::list_dir(&srv, &dir_id),
            KIND_QUARK => {
                let r = quark().list_dir(&srv, &dir_id);
                persist_rotated_quark(&mut srv);
                r
            }
            _ => {
                return Err(BusError::new(
                    E_UNSUPPORTED,
                    format!("这个版本还不支持 {kind} 这种源"),
                ));
            }
        };
        let list = res.map_err(classify_err)?;
        Ok(serde_json::to_value(list).unwrap())
    });

    lp_bus::register("source.search", |_ctx, _seq, a| {
        let (kind, mut srv) = source_for(&str_arg(&a, "server_id"))?;
        let query = str_arg(&a, "query");
        match kind.as_str() {
            KIND_QUARK => {
                let r = quark().search(&srv, &query);
                persist_rotated_quark(&mut srv);
                let list = r.map_err(classify_err)?;
                Ok(serde_json::to_value(list).unwrap())
            }
            KIND_LOCAL => Err(classify_err(SourceError::unsupported())),
            _ => Err(BusError::new(
                E_UNSUPPORTED,
                format!("这个版本还不支持 {kind} 这种源"),
            )),
        }
    });

    lp_bus::register("source.play", |_ctx, _seq, a| {
        let (kind, mut srv) = source_for(&str_arg(&a, "server_id"))?;
        let entry_id = str_arg(&a, "entry_id");
        if entry_id.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 entry_id"));
        }
        let entry = Entry {
            id: entry_id,
            name: str_arg(&a, "entry_name"),
            is_dir: false,
            is_video: true,
            size: None,
            thumb_url: None,
            raw: a.get("raw").filter(|v| !v.is_null()).cloned(),
        };
        let quality_id = str_arg(&a, "quality_id");
        let resolved = match kind.as_str() {
            KIND_LOCAL => local::resolve_play(&srv, &entry),
            KIND_QUARK => {
                let r = quark().resolve_play(&srv, &entry, &quality_id);
                persist_rotated_quark(&mut srv);
                r
            }
            _ => {
                return Err(BusError::new(
                    E_UNSUPPORTED,
                    format!("这个版本还不支持 {kind} 这种源"),
                ));
            }
        }
        .map_err(classify_err)?;

        let Some(exec) = play_executor() else {
            return Err(BusError::new(E_UNSUPPORTED, "播放引擎尚未注册"));
        };
        let ua = resolved.user_agent_override.clone().unwrap_or_default();
        let subs: Vec<ExternalSub> = resolved
            .subtitles
            .iter()
            .map(|s| ExternalSub {
                url: s.url.clone(),
                title: s
                    .title
                    .as_deref()
                    .filter(|t| !t.is_empty())
                    .unwrap_or("字幕")
                    .to_string(),
                lang: s.language.clone(),
                is_default: false,
            })
            .collect();

        let resign: Option<ResignWithHeadersFn> = if kind == KIND_QUARK {
            let q = resolved
                .selected_quality_id
                .clone()
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| quality_id.clone());
            let entry_snap = entry.clone();
            let srv_snap = srv.clone();
            Some(Arc::new(move || {
                let mut s_mut = srv_snap.clone();
                match quark().resolve_play(&s_mut, &entry_snap, &q) {
                    Ok(rp) => {
                        persist_rotated_quark(&mut s_mut);
                        (rp.url, rp.http_headers)
                    }
                    Err(_) => (String::new(), HashMap::new()),
                }
            }))
        } else {
            None
        };

        let mut res = exec.play_source_with_proxy(
            &resolved.url,
            &entry.name,
            num_arg(&a, "resume_secs"),
            resolved.http_headers,
            &ua,
            subs,
            resign,
        )?;
        res.insert(
            "qualities".into(),
            serde_json::to_value(resolved.qualities).unwrap(),
        );
        res.insert(
            "selected_quality_id".into(),
            Value::String(resolved.selected_quality_id.unwrap_or_default()),
        );
        res.insert("resolved_title".into(), Value::String(resolved.title));
        Ok(Value::Object(res))
    });

    lp_bus::register("source.watchdog", |_ctx, _seq, _a| Ok(Value::Bool(false)));

    lp_bus::register("source.quarkQrStart", |_ctx, _seq, _a| {
        let sess = quark().qr_start().map_err(classify_err)?;
        Ok(serde_json::to_value(sess).unwrap())
    });

    lp_bus::register("source.quarkQrPoll", |_ctx, _seq, a| {
        let res = quark()
            .qr_poll(&str_arg(&a, "token"), &str_arg(&a, "request_id"))
            .map_err(classify_err)?;
        if res.state != "confirmed" {
            return Ok(json!({
                "state": res.state,
                "message": res.message,
            }));
        }
        let mut login_args = Map::new();
        login_args.insert("kind".into(), Value::String(KIND_QUARK.into()));
        login_args.insert("base_url".into(), Value::String(String::new()));
        login_args.insert("username".into(), Value::String(res.nickname.clone()));
        login_args.insert("password".into(), Value::String(String::new()));
        login_args.insert("cookie".into(), Value::String(res.cookie));
        login_args.insert("name".into(), Value::String(str_arg(&a, "name")));
        let saved = do_login(&login_args)?;
        let mut out = Map::new();
        out.insert("state".into(), Value::String("confirmed".into()));
        out.insert("message".into(), Value::String(res.message));
        out.insert("nickname".into(), Value::String(res.nickname));
        if let Some(m) = saved.as_object() {
            for (k, v) in m {
                out.insert(k.clone(), v.clone());
            }
        }
        Ok(Value::Object(out))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_sort_cookie_merge_and_qr_png_work() {
        let mut list = vec![
            Entry { id: "1".into(), name: "EP10.mkv".into(), is_dir: false, is_video: true, size: None, thumb_url: None, raw: None },
            Entry { id: "2".into(), name: "EP2.mkv".into(), is_dir: false, is_video: true, size: None, thumb_url: None, raw: None },
            Entry { id: "3".into(), name: "Season 1".into(), is_dir: true, is_video: false, size: None, thumb_url: None, raw: None },
        ];
        types::sort_entries_natural(&mut list);
        assert_eq!(list[0].name, "Season 1");
        assert_eq!(list[1].name, "EP2.mkv");
        assert_eq!(list[2].name, "EP10.mkv");

        let norm = quark::normalize_cookie("Cookie: a=1;\n b=2");
        assert_eq!(norm, "a=1; b=2");
        let (merged, changed) = quark::merge_cookie_headers(&norm, &["__puus=xyz; Path=/; HttpOnly".into()]);
        assert!(changed);
        assert_eq!(merged, "a=1; b=2; __puus=xyz");

        let b64 = quark_qr::render_qr_png_base64("https://su.quark.cn/test", 256).unwrap();
        assert!(b64.starts_with("iVBORw0KGgo")); // PNG magic base64
    }
}
