//! 配置搬迁（扫码出码/导入）与备份/还原命令（对齐 core/prefs/transfercmds.go）。

use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{Value, json};

use lp_bus::{BusError, E_INTERNAL, E_INVALID};

#[derive(Serialize)]
pub struct BackupExported {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub content: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    pub bytes: usize,
    pub filename: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accounts: Option<usize>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub warning: String,
}

#[derive(Serialize)]
pub struct BackupImported {
    pub imported: usize,
    pub total: usize,
    pub settings_restored: bool,
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 纯 Rust UTC 时间戳格式化 `YYYYMMDD-HHMMSS`（避免引入额外日期库）。
fn format_ymd_hms(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86400);
    let rem = unix_secs.rem_euclid(86400);
    let h = rem / 3600;
    let m = (rem % 3600) / 60;
    let s = rem % 60;
    // Howard Hinnant civil_from_days
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let yr = if mo <= 2 { y + 1 } else { y };
    format!("{yr:04}{mo:02}{d:02}-{h:02}{m:02}{s:02}")
}

fn backup_bytes(content: &str, path: &str) -> Result<Vec<u8>, BusError> {
    if !content.trim().is_empty() {
        return Ok(content.as_bytes().to_vec());
    }
    if path.trim().is_empty() {
        return Err(BusError::new(E_INVALID, "要么给 content,要么给 path"));
    }
    fs::read(path).map_err(|e| BusError::new(E_INVALID, format!("读不出这个文件: {e}")))
}

fn bool_arg(a: &lp_bus::Args, k: &str, def: bool) -> bool {
    a.get(k).and_then(Value::as_bool).unwrap_or(def)
}

fn str_arg(a: &lp_bus::Args, k: &str) -> String {
    a.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn apply_restored_runtime(c: &lp_config::AppConfig) {
    // 还原/搬迁导入后立刻重建图片通道白名单、线路别名、自签名白名单、演员头像源、外部 API Key 与代理，
    // 避免新导入的服务器图片全打 404（并毒化客户端 5 分钟负缓存）。
    lp_account::sync_image_allowlist();
    let p = c.prefs_of();
    lp_net::actor_avatar::set_actor_avatar_source_default(&p.actor_avatar_source);
    lp_secrets::set_runtime_api_keys(&p.tmdb_api_key, &p.mdblist_api_key);
    lp_secrets::set_runtime_dandan_creds(&p.dandanplay_app_id, &p.dandanplay_app_secret);
    lp_httpx::set_proxy(&c.proxy_conf().proxy_url());
    lp_bus::emit("data.invalidate", &json!({ "scope": "all" }), "");
}

pub(crate) fn register_transfer_commands() {
    lp_bus::register("prefs.configExportQr", |_ctx, _seq, _a| {
        let c = lp_config::current();
        let payload = lp_config::encode_transfer(&c.accounts, now_unix());
        Ok(json!({
            "payload": payload,
            "count": c.accounts.len(),
            "warning": "这张码里包含你所有服务器的登录凭据,别公开分享。",
        }))
    });

    lp_bus::register("prefs.configImportQr", |_ctx, _seq, a| {
        let payload = str_arg(&a, "payload");
        let incoming = lp_config::decode_transfer(&payload)
            .map_err(|e| BusError::new(E_INVALID, e))?;
        let n = incoming.len();
        let total = lp_config::update(|c| {
            let existing = std::mem::take(&mut c.accounts);
            c.accounts = lp_config::merge_accounts(existing, incoming);
            if c.active.is_none() && !c.accounts.is_empty() {
                c.active = Some(0);
            }
            c.accounts.len()
        })
        .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))?;
        apply_restored_runtime(&lp_config::current());
        Ok(json!({ "imported": n, "total": total }))
    });

    lp_bus::register("prefs.backupExport", |_ctx, _seq, a| {
        let with_accounts = bool_arg(&a, "accounts", true);
        let with_settings = bool_arg(&a, "settings", true);
        if !with_accounts && !with_settings {
            return Err(BusError::new(
                E_INVALID,
                "两样都不导出的话,导出来的是一个空文件",
            ));
        }
        let c = lp_config::current();
        let ts = now_unix();
        let b = lp_config::encode_backup(&c, ts, with_accounts, with_settings)
            .map_err(|e| BusError::new(E_INTERNAL, format!("备份编码失败: {e}")))?;
        let mut out = BackupExported {
            content: String::from_utf8_lossy(&b).into_owned(),
            path: String::new(),
            bytes: b.len(),
            filename: format!("LinPlayer-备份-{}.lpbak", format_ymd_hms(ts)),
            accounts: None,
            warning: String::new(),
        };
        if with_accounts {
            out.accounts = Some(c.accounts.len());
            out.warning = "这份备份里包含你所有服务器的登录凭据,别公开分享。".into();
        }
        let dst = str_arg(&a, "path");
        if !dst.trim().is_empty() {
            if let Some(parent) = Path::new(&dst).parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|e| {
                        BusError::new(E_INVALID, format!("这个目录建不出来: {e}"))
                    })?;
                }
            }
            fs::write(&dst, &b)
                .map_err(|e| BusError::new(E_INVALID, format!("写不进去: {e}")))?;
            out.path = dst;
            out.content.clear();
        }
        Ok(serde_json::to_value(out).unwrap())
    });

    lp_bus::register("prefs.backupPreview", |_ctx, _seq, a| {
        let raw = backup_bytes(&str_arg(&a, "content"), &str_arg(&a, "path"))?;
        let container = lp_config::decode_backup(&raw)
            .map_err(|e| BusError::new(E_INVALID, e))?;
        Ok(serde_json::to_value(lp_config::preview_backup(&container)).unwrap())
    });

    lp_bus::register("prefs.backupImport", |_ctx, _seq, a| {
        let raw = backup_bytes(&str_arg(&a, "content"), &str_arg(&a, "path"))?;
        let container = lp_config::decode_backup(&raw)
            .map_err(|e| BusError::new(E_INVALID, e))?;
        let with_accounts = bool_arg(&a, "accounts", true);
        let with_settings = bool_arg(&a, "settings", true);
        let (n, restored, total) = lp_config::update(|c| {
            let (n, restored) =
                lp_config::apply_backup(c, &container, with_accounts, with_settings);
            (n, restored, c.accounts.len())
        })
        .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))?;
        apply_restored_runtime(&lp_config::current());
        Ok(serde_json::to_value(BackupImported {
            imported: n,
            total,
            settings_restored: restored,
        })
        .unwrap())
    });
}
