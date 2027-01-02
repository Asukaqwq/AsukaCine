//! 服务器账号管理命令集（全部 21 条 account.* 命令，对齐 core/account）。

pub mod batch;
pub mod emby_lite;
pub mod icon;
pub mod misc;
pub mod probe;
pub mod serverbatch;

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use serde::Serialize;
use serde_json::{Value, json};

use lp_bus::{
    Args, BusError, E_AUTH, E_INTERNAL, E_INVALID, E_NETWORK, E_NOTFOUND, E_UPSTREAM,
};
use lp_config::{Account, AppConfig, RemoteLine, ServerLine, norm_line_url};

use emby_lite::{EmbyErr, EmbyLiteClient, Session};

#[derive(Debug, Clone, Serialize)]
pub struct Info {
    pub server: String,
    pub user_id: String,
    pub user_name: String,
    pub name: String,
    pub remark: String,
    pub icon_url: String,
    pub source_kind: String,
    pub line_url: String,
    pub lines: Vec<ServerLine>,
    pub active_line: usize,
    pub allow_insecure_tls: bool,
    pub active: bool,
    pub aggregate: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginInfo>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PluginInfo {
    pub plugin_id: String,
    pub source_id: String,
    pub group: String,
    pub group_name: String,
    pub server_type: String,
    pub unavailable: String,
    pub last_failed: bool,
    pub host_override: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct TestResult {
    pub name: String,
    pub version: String,
    pub id: String,
    pub user_name: String,
    pub logged_in: bool,
}

fn info_of(a: &Account, active: bool) -> Info {
    let mut info = Info {
        server: a.server.clone(),
        user_id: a.user_id.clone(),
        user_name: a.user_name.clone(),
        name: a.display_name(),
        remark: a.remark.clone().unwrap_or_default(),
        icon_url: a.icon_url.clone().unwrap_or_default(),
        source_kind: a.source_kind(),
        line_url: a.active_line_url(),
        lines: a.lines.clone(),
        active_line: a.active_line,
        allow_insecure_tls: a.allow_insecure_tls,
        active,
        aggregate: a.allow_aggregate(),
        plugin: None,
    };
    if let Some(ps) = a.plugin_source() {
        if info.icon_url.is_empty() {
            info.icon_url = ps.icon.clone();
        }
        info.plugin = Some(PluginInfo {
            plugin_id: ps.plugin,
            source_id: ps.id,
            group: ps.group,
            group_name: ps.group_name,
            server_type: ps.server_type,
            unavailable: ps.unavailable,
            last_failed: ps.last_failed,
            host_override: ps.host_override,
        });
    }
    info
}

pub fn list_of(c: &AppConfig) -> Vec<Info> {
    let active_srv = c.active_account().map(|a| a.server.as_str());
    c.accounts
        .iter()
        .map(|a| info_of(a, active_srv == Some(a.server.as_str())))
        .collect()
}

static EXTRA_ORIGINS: OnceLock<Mutex<HashMap<String, Vec<(String, String)>>>> = OnceLock::new();

fn extra_lock() -> &'static Mutex<HashMap<String, Vec<(String, String)>>> {
    EXTRA_ORIGINS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 登记数据源条目出现的图片 origin，并在账号表重建白名单时保留。
pub fn allow_image_origin(origin: &str, headers: Vec<(String, String)>) {
    extra_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(origin.to_string(), headers.clone());
    lp_net::localserve::allow_default(origin, headers);
}

fn sync_image_allowlist_for(c: &AppConfig) {
    let Some(s) = lp_net::localserve::default() else {
        return;
    };
    let extra = extra_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let mut entries = Vec::with_capacity(extra.len() + c.accounts.len() * 2);
    for (o, h) in extra {
        entries.push((o, h));
    }
    let mut aliases = HashMap::new();
    for a in &c.accounts {
        let mut hdrs = Vec::new();
        if !a.token.is_empty() {
            hdrs.push(("X-Emby-Token".to_string(), a.token.clone()));
        }
        entries.push((a.server.clone(), hdrs.clone()));
        if let Some(cf_local) = lp_net::cf::local_url_for(&a.server) {
            entries.push((cf_local.clone(), hdrs.clone()));
            aliases.insert(cf_local, a.server.clone());
        }
        let active = a.active_line_url();
        if !active.is_empty() && active != a.server {
            entries.push((active.clone(), hdrs.clone()));
            aliases.insert(active, a.server.clone());
        }
        for l in &a.lines {
            entries.push((l.url.clone(), hdrs.clone()));
            aliases.insert(l.url.clone(), a.server.clone());
            if let Some(cf_local) = lp_net::cf::local_url_for(&l.url) {
                entries.push((cf_local.clone(), hdrs.clone()));
                aliases.insert(cf_local, a.server.clone());
            }
        }
    }
    s.replace_allowlist(entries);
    s.set_origin_aliases(&aliases);
}

/// 冷启动配置加载完成后调用：同步图片白名单与自签名 TLS 主机白名单。
pub fn sync_image_allowlist() {
    let c = lp_config::current();
    sync_image_allowlist_for(&c);
    lp_httpx::tlspolicy::set_insecure_hosts(&c.insecure_hosts());
}

pub(crate) fn update_and_sync<F, R>(f: F) -> Result<R, BusError>
where
    F: FnOnce(&mut AppConfig) -> Result<R, BusError>,
{
    let out = lp_config::try_update(false, f)
        .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))??;
    sync_image_allowlist();
    Ok(out)
}

fn login_err(err: &EmbyErr, what: &str) -> BusError {
    let detail = err.to_string();
    match err.status() {
        401 | 403 => BusError::with_detail(
            E_AUTH,
            "账号或密码不对,请重新输入账号密码。",
            detail,
        ),
        404 => BusError::with_detail(
            E_NOTFOUND,
            "这个地址上没有 Emby 接口,检查一下服务器地址(常见是少了 /emby 或端口写错)。",
            detail,
        ),
        code if code >= 500 => BusError::with_detail(
            E_INTERNAL,
            format!("服务器自己出错了(HTTP {code}),过一会儿再试。"),
            detail,
        )
        .retryable(),
        code if code != 0 => BusError::with_detail(
            E_UPSTREAM,
            format!("服务器拒绝了这次{what}(HTTP {code})。"),
            detail,
        ),
        _ => BusError::with_detail(
            E_NETWORK,
            format!("连不上这台服务器:{detail}"),
            detail,
        )
        .retryable(),
    }
}

fn parse_lines(v: Option<&Value>) -> Result<Vec<ServerLine>, BusError> {
    let Some(arr) = v.and_then(Value::as_array) else {
        return Err(BusError::new(E_INVALID, "lines 不是数组"));
    };
    let mut out = Vec::with_capacity(arr.len());
    for it in arr {
        let Some(m) = it.as_object() else {
            continue;
        };
        let raw_url = m.get("url").and_then(Value::as_str).unwrap_or("");
        let norm = norm_line_url(raw_url);
        if norm.is_empty() {
            continue;
        }
        let mut id = m
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if id.is_empty() {
            id = norm;
        }
        let name = m
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let remark = m.get("remark").and_then(Value::as_str).map(ToString::to_string);
        out.push(ServerLine {
            id,
            name,
            url: raw_url.to_string(),
            remark,
        });
    }
    Ok(out)
}

pub(crate) fn str_arg(a: &Args, k: &str) -> String {
    a.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

pub(crate) fn int_arg(a: &Args, k: &str, def: i64) -> i64 {
    a.get(k)
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .unwrap_or(def)
}

fn rename_account_server(c: &mut AppConfig, pos: usize, new_srv: &str) -> Result<bool, BusError> {
    let old_id = c.accounts[pos].server.clone();
    if new_srv == old_id {
        return Ok(false);
    }
    if c.accounts[pos].is_file_browse() || c.accounts[pos].plugin_source().is_some() {
        return Err(BusError::new(
            E_INVALID,
            "当前数据源类型不支持直接修改服务器地址",
        ));
    }
    let old_norm = norm_line_url(&old_id);
    let new_norm = norm_line_url(new_srv);
    if c.accounts
        .iter()
        .enumerate()
        .any(|(i, x)| i != pos && norm_line_url(&x.server) == new_norm)
    {
        return Err(BusError::new(E_INVALID, "这个地址已经存在另一个服务器账号"));
    }
    {
        let acc = &mut c.accounts[pos];
        acc.server = new_srv.to_string();
        if !acc.lines.is_empty() {
            if let Some(lidx) = acc
                .lines
                .iter()
                .position(|l| norm_line_url(&l.url) == old_norm)
            {
                acc.lines[lidx].url = new_srv.to_string();
                if acc.lines[lidx].id == old_norm || acc.lines[lidx].id.is_empty() {
                    acc.lines[lidx].id = new_norm.clone();
                }
                acc.active_line = lidx;
            } else if let Some(lidx) = acc
                .lines
                .iter()
                .position(|l| norm_line_url(&l.url) == new_norm)
            {
                acc.active_line = lidx;
            } else {
                acc.lines.insert(
                    0,
                    ServerLine {
                        id: new_norm,
                        name: "主线路".into(),
                        url: new_srv.to_string(),
                        remark: None,
                    },
                );
                acc.active_line = 0;
            }
        }
    }
    let mut p = c.prefs_of();
    let mut prefs_dirty = false;
    if !p.prefetch_servers.is_empty() {
        for s in &mut p.prefetch_servers {
            if norm_line_url(s) == old_norm {
                *s = new_srv.to_string();
                prefs_dirty = true;
            }
        }
    }
    if !p.api_allowed_servers.is_empty() {
        for s in &mut p.api_allowed_servers {
            if norm_line_url(s) == old_norm {
                *s = new_srv.to_string();
                prefs_dirty = true;
            }
        }
    }
    if prefs_dirty {
        let _ = c.set_prefs(p);
    }
    Ok(true)
}

pub fn register_commands(version: &str) {
    let client = EmbyLiteClient::new(version);
    misc::register_misc_commands();
    batch::register_batch_commands(client.clone());
    icon::register_icon_commands();
    probe::register_probe_commands();

    lp_bus::register("account.listAccounts", |_ctx, _seq, _a| {
        Ok(serde_json::to_value(list_of(&lp_config::current())).unwrap())
    });

    lp_bus::register("account.setActiveServer", |_ctx, _seq, a| {
        let id = str_arg(&a, "server_id");
        let list = update_and_sync(|c| {
            let Some(pos) = c.accounts.iter().position(|x| x.server == id) else {
                return Err(BusError::new(E_NOTFOUND, format!("没有这个服务器: {id}")));
            };
            c.active = Some(pos);
            Ok(list_of(c))
        })?;
        Ok(serde_json::to_value(list).unwrap())
    });

    lp_bus::register("account.removeAccount", |_ctx, _seq, a| {
        let id = str_arg(&a, "server_id");
        let list = update_and_sync(|c| {
            if !c.remove(&id) {
                return Err(BusError::new(E_NOTFOUND, format!("没有这个服务器: {id}")));
            }
            Ok(list_of(c))
        })?;
        Ok(serde_json::to_value(list).unwrap())
    });

    lp_bus::register("account.reorderAccounts", |_ctx, _seq, a| {
        let from = int_arg(&a, "from", -1);
        let to = int_arg(&a, "to", -1);
        if from < 0 || to < 0 {
            return Err(BusError::new(E_INVALID, "排序下标越界"));
        }
        let list = update_and_sync(|c| {
            c.reorder(from as usize, to as usize)
                .map_err(|e| BusError::new(E_INVALID, e.to_string()))?;
            Ok(list_of(c))
        })?;
        Ok(serde_json::to_value(list).unwrap())
    });

    lp_bus::register("account.updateAccount", |_ctx, _seq, a| {
        let id = str_arg(&a, "server_id");
        let raw_server = a
            .get("server")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let next_server = match raw_server {
            Some(raw) => Some(
                emby_lite::norm_server(raw)
                    .map_err(|e| BusError::new(E_INVALID, format!("服务器地址格式不对: {e}")))?,
            ),
            None => None,
        };
        let mut renamed: Option<(String, String)> = None;
        let list = update_and_sync(|c| {
            let Some(pos) = c.accounts.iter().position(|x| x.server == id) else {
                return Err(BusError::new(E_NOTFOUND, format!("没有这个服务器: {id}")));
            };
            if let Some(ref new_srv) = next_server {
                if rename_account_server(c, pos, new_srv)? {
                    renamed = Some((id.clone(), new_srv.clone()));
                }
            }
            let acc = &mut c.accounts[pos];
            if let Some(v) = a.get("name").and_then(Value::as_str) {
                acc.name = v.to_string();
            }
            if let Some(v) = a.get("remark").and_then(Value::as_str) {
                acc.remark = Some(v.to_string());
            }
            if let Some(v) = a.get("icon_url").and_then(Value::as_str) {
                acc.icon_url = Some(v.to_string());
            }
            if let Some(v) = a.get("password").and_then(Value::as_str) {
                acc.password = Some(v.to_string());
            }
            if let Some(v) = a.get("allow_insecure_tls").and_then(Value::as_bool) {
                acc.allow_insecure_tls = v;
            }
            Ok(list_of(c))
        })?;
        if let Some((old_id, new_id)) = renamed {
            icon::icon_rename(&old_id, &new_id);
        }
        Ok(serde_json::to_value(list).unwrap())
    });

    lp_bus::register("account.setActiveLine", |_ctx, _seq, a| {
        let id = str_arg(&a, "server_id");
        let idx = int_arg(&a, "index", -1);
        let list = update_and_sync(|c| {
            let Some(acc) = c.find_mut(&id) else {
                return Err(BusError::new(E_NOTFOUND, "没有这个服务器"));
            };
            if idx < 0 || (idx as usize) >= acc.lines.len() {
                return Err(BusError::new(
                    E_INVALID,
                    format!("线路下标越界: {idx}(共 {} 条)", acc.lines.len()),
                ));
            }
            acc.active_line = idx as usize;
            Ok(list_of(c))
        })?;
        Ok(serde_json::to_value(list).unwrap())
    });

    lp_bus::register("account.setLines", |_ctx, _seq, a| {
        let id = str_arg(&a, "server_id");
        let lines = parse_lines(a.get("lines"))?;
        let list = update_and_sync(|c| {
            let Some(acc) = c.find_mut(&id) else {
                return Err(BusError::new(E_NOTFOUND, "没有这个服务器"));
            };
            let before = norm_line_url(&acc.direct_line_url());
            acc.lines = lines;
            acc.active_line = acc
                .lines
                .iter()
                .position(|l| norm_line_url(&l.url) == before)
                .unwrap_or(0);
            Ok(list_of(c))
        })?;
        Ok(serde_json::to_value(list).unwrap())
    });

    let c_sync = client.clone();
    lp_bus::register("account.syncLines", move |_ctx, _seq, a| {
        let id = str_arg(&a, "server_id");
        let sess = {
            let c = lp_config::current();
            let Some(acc) = c.find(&id) else {
                return Err(BusError::new(E_NOTFOUND, "没有这个服务器"));
            };
            Session {
                server: acc.server.clone(),
                token: acc.token.clone(),
                user_id: acc.user_id.clone(),
                device_id: c.device_id.clone(),
            }
        };
        let remote = c_sync
            .ext_domains(&sess)
            .map_err(|e| BusError::new(E_AUTH, e))?;
        let rl: Vec<RemoteLine> = remote
            .into_iter()
            .map(|d| RemoteLine {
                name: d.name,
                url: d.url,
            })
            .collect();
        let (added, accounts) = update_and_sync(|c| {
            let added = c.find_mut(&id).map(|a| a.merge_lines(&rl)).unwrap_or(0);
            Ok((added, list_of(c)))
        })?;
        Ok(json!({ "added": added, "accounts": accounts }))
    });

    lp_bus::register("account.testConnection", move |_ctx, _seq, a| {
        let server = str_arg(&a, "server");
        if server.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 server"));
        }
        let probe_res = client.probe_server(&server);
        let user = str_arg(&a, "username");
        if user.is_empty() {
            let info = probe_res.map_err(|e| login_err(&e, "探测服务器"))?;
            return Ok(serde_json::to_value(TestResult {
                name: info.name,
                version: info.version,
                id: info.id,
                ..TestResult::default()
            })
            .unwrap());
        }
        let dev_id = {
            let d = str_arg(&a, "device_id");
            if d.is_empty() {
                lp_config::current().device_id
            } else {
                d
            }
        };
        let pass = str_arg(&a, "password");
        let (sess, lr) = match client.login(&server, &user, &pass, &dev_id) {
            Ok(v) => v,
            Err(err) => {
                if let Err(pe) = probe_res {
                    return Err(login_err(&err, &format!("登录(公开信息端点也不通:{pe})")));
                }
                return Err(login_err(&err, "登录"));
            }
        };
        client.logout(&sess);
        let mut out = TestResult {
            user_name: lr.user_name,
            logged_in: true,
            ..TestResult::default()
        };
        if let Ok(info) = probe_res {
            out.name = info.name;
            out.version = info.version;
            out.id = info.id;
        }
        Ok(serde_json::to_value(out).unwrap())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_text_and_deep_link_parse_parity() {
        let sample = r#"
▎创建用户成功🎉
· 用户名称 | 示例用户
· 用户密码 | Ab3xKp9Q
· 安全密码 | 1234(仅发送一次)
主线路(可尝试直连)
https://line1.example.com:443
海外备用(国际优化 CDN)
https://cdn.example.net:443
弹幕 API
https://danmu.example.org/api-danmu
"#;
        let blocks = serverbatch::parse_share_text(sample);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].username.as_deref(), Some("示例用户"));
        assert_eq!(blocks[0].password.as_deref(), Some("Ab3xKp9Q"));
        assert_eq!(blocks[0].lines.len(), 2);
        assert_eq!(blocks[0].lines[0].name, "主线路");
        assert_eq!(blocks[0].danmaku_lines.len(), 1);

        let dl = serverbatch::parse_deep_link(
            "linplayer://Add-Server?name=MySrv&user=a&user=b&pwd=p%20w&line=https://a.example",
        )
        .unwrap();
        assert_eq!(dl.name.as_deref(), Some("MySrv"));
        assert_eq!(dl.block.username.as_deref(), Some("b"));
        assert_eq!(dl.block.password.as_deref(), Some("p w"));
        assert_eq!(dl.block.lines.len(), 1);
    }

    #[test]
    fn norm_server_recovers_missing_slashes_and_sniff_rejects_html() {
        assert_eq!(
            emby_lite::norm_server("http://https:/emby.example/").unwrap(),
            "https://emby.example"
        );
        assert!(icon::sniff_image(b"<html><body>404</body></html>").is_none());
        assert_eq!(
            icon::sniff_image(b"\x89PNG\r\n\x1a\n"),
            Some("image/png")
        );
    }

    #[test]
    fn rename_server_address_updates_lines_and_prefs() {
        let mut cfg = AppConfig::default();
        cfg.accounts.push(Account {
            server: "https://old.example.com".into(),
            token: "tok".into(),
            user_id: "u1".into(),
            user_name: "alice".into(),
            name: "MyEmby".into(),
            lines: vec![
                ServerLine {
                    id: "https://old.example.com".into(),
                    name: "主线路".into(),
                    url: "https://old.example.com".into(),
                    remark: None,
                },
                ServerLine {
                    id: "https://backup.example.com".into(),
                    name: "备用".into(),
                    url: "https://backup.example.com".into(),
                    remark: None,
                },
            ],
            active_line: 0,
            ..Account::default()
        });
        cfg.active = Some(0);
        let mut p = cfg.prefs_of();
        p.api_allowed_servers = vec!["https://old.example.com".into()];
        p.prefetch_servers = vec!["https://old.example.com".into()];
        cfg.set_prefs(p).unwrap();

        let new_srv = emby_lite::norm_server("https://new.example.com/").unwrap();
        assert!(rename_account_server(&mut cfg, 0, &new_srv).unwrap());

        assert_eq!(cfg.accounts[0].server, "https://new.example.com");
        assert_eq!(cfg.accounts[0].active_line_url(), "https://new.example.com");
        assert_eq!(cfg.accounts[0].lines.len(), 2);
        assert_eq!(cfg.prefs_of().api_allowed_servers, vec!["https://new.example.com"]);
        assert_eq!(cfg.prefs_of().prefetch_servers, vec!["https://new.example.com"]);

        // 重复地址必须拒绝
        cfg.accounts.push(Account {
            server: "https://other.example.com".into(),
            ..Account::default()
        });
        assert!(rename_account_server(&mut cfg, 1, "https://new.example.com").is_err());
    }
}
