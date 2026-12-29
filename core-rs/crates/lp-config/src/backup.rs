//! 备份与还原（对齐 core/config/backup.go，复用 CommonConfig 容器 + linplayer_settings 扩展段）。

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::AppConfig;
use crate::transfer::{
    TRANSFER_PREFIX, accounts_from_container, build_container, decode_transfer, merge_accounts,
};

pub const BACKUP_SETTINGS_KEY: &str = "linplayer_settings";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct BackupSettings {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    theme: String,
    #[serde(default)]
    companion_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prefs: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    danmaku_sources: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    proxy: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sync_trakt: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sync_bangumi: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupPreview {
    pub from: String,
    pub export_time: i64,
    pub accounts: usize,
    pub has_settings: bool,
}

pub fn encode_backup(
    c: &AppConfig,
    export_time_unix: i64,
    with_accounts: bool,
    with_settings: bool,
) -> Result<Vec<u8>, String> {
    let accounts = if with_accounts {
        &c.accounts[..]
    } else {
        &[]
    };
    let mut container = build_container(accounts, export_time_unix);
    if with_settings {
        let st = BackupSettings {
            theme: c.theme.clone(),
            companion_enabled: c.companion_enabled,
            prefs: c.prefs.clone(),
            danmaku_sources: c.danmaku_sources.clone(),
            proxy: c.proxy.clone(),
            sync_trakt: c.sync_trakt.clone(),
            sync_bangumi: c.sync_bangumi.clone(),
        };
        let v = serde_json::to_value(st).map_err(|e| e.to_string())?;
        container.insert(BACKUP_SETTINGS_KEY.into(), v);
    }
    serde_json::to_vec_pretty(&Value::Object(container)).map_err(|e| e.to_string())
}

pub fn decode_backup(raw: &[u8]) -> Result<Map<String, Value>, String> {
    if let Ok(s) = std::str::from_utf8(raw) {
        let trimmed = s.trim();
        if trimmed.starts_with(TRANSFER_PREFIX) {
            let accounts = decode_transfer(trimmed)?;
            return Ok(build_container(&accounts, 0));
        }
    }
    let container: Map<String, Value> =
        serde_json::from_slice(raw).map_err(|_| "这不是一份备份文件(JSON 都解不开)".to_string())?;
    if !container.contains_key("configs") && !container.contains_key(BACKUP_SETTINGS_KEY) {
        return Err("这不是一份备份文件(既没有 configs 也没有设置段)".into());
    }
    Ok(container)
}

pub fn preview_backup(container: &Map<String, Value>) -> BackupPreview {
    let from = container
        .get("from")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let export_time = container
        .get("export_time")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let accounts = accounts_from_container(container).len();
    let has_settings = container.contains_key(BACKUP_SETTINGS_KEY);
    BackupPreview {
        from,
        export_time,
        accounts,
        has_settings,
    }
}

pub fn apply_backup(
    c: &mut AppConfig,
    container: &Map<String, Value>,
    with_accounts: bool,
    with_settings: bool,
) -> (usize, bool) {
    let mut n = 0usize;
    if with_accounts {
        let incoming = accounts_from_container(container);
        n = incoming.len();
        let existing = std::mem::take(&mut c.accounts);
        c.accounts = merge_accounts(existing, incoming);
        if c.active.is_none() && !c.accounts.is_empty() {
            c.active = Some(0);
        }
    }
    if !with_settings {
        return (n, false);
    }
    let Some(raw) = container.get(BACKUP_SETTINGS_KEY) else {
        return (n, false);
    };
    let Ok(st) = serde_json::from_value::<BackupSettings>(raw.clone()) else {
        return (n, false);
    };
    if !st.theme.is_empty() {
        c.theme = st.theme;
    }
    c.companion_enabled = st.companion_enabled;
    if let Some(v) = st.danmaku_sources {
        c.danmaku_sources = Some(v);
    }
    if let Some(v) = st.proxy {
        c.proxy = Some(v);
    }
    if let Some(v) = st.sync_trakt {
        c.sync_trakt = Some(v);
    }
    if let Some(v) = st.sync_bangumi {
        c.sync_bangumi = Some(v);
    }
    if let Some(p) = st.prefs {
        c.prefs = Some(drop_dead_paths(p));
    }
    (n, true)
}

const MACHINE_LOCAL_PATH_KEYS: [&str; 3] = ["ui_font", "screenshot_dir", "external_player"];

fn drop_dead_paths(mut prefs: Value) -> Value {
    let Some(map) = prefs.as_object_mut() else {
        return prefs;
    };
    for k in MACHINE_LOCAL_PATH_KEYS {
        let dead = map
            .get(k)
            .and_then(Value::as_str)
            .map(|p| {
                let t = p.trim();
                !t.is_empty() && !Path::new(t).exists()
            })
            .unwrap_or(false);
        if dead {
            map.remove(k);
        }
    }
    prefs
}
