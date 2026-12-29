//! 应用持久化配置（对齐 core/config）。
//!
//! 硬规则：
//! 1. 仅配置文件不存在时返回空默认配置；
//! 2. 配置文件存在但解析失败时返回 `ConfigError::Corrupt`，绝不回退空配置覆盖用户账号；
//! 3. 写入采用同目录临时文件 + `sync_all` + 原子替换，绝不就地截断。

pub mod account;
pub mod backup;
pub mod prefs;
pub mod proxy;
pub mod psource;
pub mod transfer;

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::{Mutex, OnceLock, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub use account::{Account, RemoteLine, ServerLine, norm_line_url, register_cf_resolver};
pub use backup::{BackupPreview, apply_backup, decode_backup, encode_backup, preview_backup};
pub use prefs::{AITranslatePrefs, ASRPrefs, Prefs, SkipRange, clamp_search_history};
pub use proxy::ProxyConfig;
pub use psource::PluginSource;
pub use transfer::{decode_transfer, encode_transfer, merge_accounts};

fn d_true() -> bool {
    true
}

#[derive(Debug, Clone)]
pub enum ConfigError {
    Io(String),
    Corrupt(String),
    IndexOob,
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(s) => write!(f, "配置 IO 错误: {s}"),
            Self::Corrupt(s) => write!(f, "配置文件存在但解析失败: {s}"),
            Self::IndexOob => write!(f, "排序下标越界"),
        }
    }
}

impl std::error::Error for ConfigError {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub active: Option<usize>,
    #[serde(default)]
    pub theme: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_exe_path: String,
    #[serde(default = "d_true")]
    pub companion_enabled: bool,
    #[serde(default)]
    pub accounts: Vec<Account>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefs: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub danmaku_sources: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_trakt: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_bangumi: Option<Value>,
    /// 未知顶层字段原样保留，防止不同版本之间互相抹键。
    #[serde(flatten)]
    pub unknown: Map<String, Value>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            device_id: String::new(),
            active: None,
            theme: String::new(),
            last_exe_path: String::new(),
            companion_enabled: true,
            accounts: Vec::new(),
            prefs: None,
            danmaku_sources: None,
            proxy: None,
            sync_trakt: None,
            sync_bangumi: None,
            unknown: Map::new(),
        }
    }
}

static CURRENT: OnceLock<RwLock<Option<AppConfig>>> = OnceLock::new();
static SAVE_MU: OnceLock<Mutex<()>> = OnceLock::new();

fn current_lock() -> &'static RwLock<Option<AppConfig>> {
    CURRENT.get_or_init(|| RwLock::new(None))
}

fn save_lock() -> &'static Mutex<()> {
    SAVE_MU.get_or_init(|| Mutex::new(()))
}

pub fn ready() -> bool {
    current_lock()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .is_some()
}

pub fn current() -> AppConfig {
    current_lock()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_default()
}

/// 从磁盘加载 `config.json`；文件损坏返回 `Err(ConfigError::Corrupt)` 且不覆盖内存/磁盘。
pub fn load() -> Result<AppConfig, ConfigError> {
    let p = lp_paths::config_file();
    let bytes = match fs::read(&p) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let cfg = AppConfig::default();
            *current_lock().write().unwrap_or_else(|e| e.into_inner()) = Some(cfg.clone());
            return Ok(cfg);
        }
        Err(e) => return Err(ConfigError::Io(format!("{}: {e}", p.display()))),
    };

    let cfg: AppConfig = serde_json::from_slice(&bytes)
        .map_err(|e| ConfigError::Corrupt(format!("{}: {e}", p.display())))?;
    *current_lock().write().unwrap_or_else(|e| e.into_inner()) = Some(cfg.clone());
    Ok(cfg)
}

/// 跨进程同步：读写 prefs 前若磁盘存在则刷新最新配置。
pub fn reload_if_disk_exists() -> AppConfig {
    let p = lp_paths::config_file();
    if p.is_file() {
        if let Ok(cfg) = load() {
            return cfg;
        }
    }
    current()
}

/// 原子修改并保存当前配置（读最新快照 → 执行闭包 → 写盘并更新全局缓存）。
pub fn update<F, R>(f: F) -> Result<R, ConfigError>
where
    F: FnOnce(&mut AppConfig) -> R,
{
    let _g = save_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut cfg = current();
    let ret = f(&mut cfg);
    write_atomic_locked(&cfg)?;
    *current_lock().write().unwrap_or_else(|e| e.into_inner()) = Some(cfg);
    Ok(ret)
}

impl AppConfig {
    pub fn save(&self) -> Result<(), ConfigError> {
        let _g = save_lock().lock().unwrap_or_else(|e| e.into_inner());
        write_atomic_locked(self)?;
        *current_lock().write().unwrap_or_else(|e| e.into_inner()) = Some(self.clone());
        Ok(())
    }

    pub fn prefs_of(&self) -> Prefs {
        Prefs::from_raw(self.prefs.as_ref())
    }

    pub fn set_prefs(&mut self, p: Prefs) -> Result<(), ConfigError> {
        let val = serde_json::to_value(p.clamped())
            .map_err(|e| ConfigError::Io(e.to_string()))?;
        self.prefs = Some(val);
        Ok(())
    }

    pub fn proxy_conf(&self) -> ProxyConfig {
        ProxyConfig::from_raw(self.proxy.as_ref())
    }

    pub fn set_proxy_conf(&mut self, p: ProxyConfig) {
        if let Ok(v) = serde_json::to_value(p) {
            self.proxy = Some(v);
        }
    }

    pub fn active_account(&self) -> Option<&Account> {
        let idx = self.active?;
        self.accounts.get(idx)
    }

    pub fn find(&self, server_id: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.server == server_id)
    }

    pub fn find_mut(&mut self, server_id: &str) -> Option<&mut Account> {
        self.accounts.iter_mut().find(|a| a.server == server_id)
    }

    /// 按主键或备用线路地址查找账号；空串返回活跃账号。
    pub fn resolve(&self, server_id: &str) -> Option<&Account> {
        if server_id.is_empty() {
            return self.active_account();
        }
        if let Some(a) = self.find(server_id) {
            return Some(a);
        }
        self.accounts
            .iter()
            .find(|a| a.lines.iter().any(|l| l.url == server_id))
    }

    pub fn session_of(&self, server_id: &str) -> Option<(String, String, String, String)> {
        let acc = self.resolve(server_id)?;
        if acc.is_file_browse() {
            return None;
        }
        Some((
            acc.active_line_url(),
            acc.token.clone(),
            acc.user_id.clone(),
            self.device_id.clone(),
        ))
    }

    pub fn canonical_server(&self, server_id: &str) -> String {
        let raw = norm_line_url(server_id);
        if raw.is_empty() {
            return self
                .active_account()
                .map(|a| a.server.clone())
                .unwrap_or_default();
        }
        if let Some(a) = self.resolve(&raw) {
            return a.server.clone();
        }
        for a in &self.accounts {
            if norm_line_url(&a.active_line_url()) == raw {
                return a.server.clone();
            }
        }
        raw
    }

    pub fn api_enabled_for(&self, server_id: &str) -> bool {
        let p = self.prefs_of();
        if p.api_scope_mode != "selected" {
            return true;
        }
        p.api_enabled_for_server(&self.canonical_server(server_id))
    }

    pub fn upsert(&mut self, mut acc: Account) {
        if let Some((idx, old)) = self
            .accounts
            .iter()
            .enumerate()
            .find(|(_, a)| a.server == acc.server)
        {
            let old = old.clone();
            if acc.name.is_empty() {
                acc.name = old.name;
            }
            if acc.remark.is_none() {
                acc.remark = old.remark;
            }
            if acc.icon_url.is_none() {
                acc.icon_url = old.icon_url;
            }
            if acc.lines.is_empty() {
                acc.lines = old.lines;
            }
            acc.active_line = old.active_line;
            acc.allow_insecure_tls = old.allow_insecure_tls;
            if acc.rest.is_empty() {
                acc.rest = old.rest;
            }
            self.accounts[idx] = acc;
            self.active = Some(idx);
            return;
        }
        self.accounts.push(acc);
        self.active = Some(self.accounts.len() - 1);
    }

    pub fn reorder(&mut self, from: usize, to: usize) -> Result<(), ConfigError> {
        let n = self.accounts.len();
        if from >= n || to >= n {
            return Err(ConfigError::IndexOob);
        }
        let active_server = self.active_account().map(|a| a.server.clone());
        let item = self.accounts.remove(from);
        self.accounts.insert(to, item);
        if let Some(srv) = active_server {
            if let Some(pos) = self.accounts.iter().position(|a| a.server == srv) {
                self.active = Some(pos);
            }
        }
        Ok(())
    }

    pub fn remove(&mut self, server_id: &str) -> bool {
        let Some(idx) = self.accounts.iter().position(|a| a.server == server_id) else {
            return false;
        };
        let was_active = self.active == Some(idx);
        let active_server = self.active_account().map(|a| a.server.clone());
        self.accounts.remove(idx);

        let mut p = self.prefs_of();
        if !p.prefetch_servers.is_empty() {
            p.prefetch_servers.retain(|s| s != server_id);
            let _ = self.set_prefs(p);
        }

        if self.accounts.is_empty() {
            self.active = None;
        } else if was_active {
            self.active = Some(0);
        } else if let Some(srv) = active_server {
            self.active = self
                .accounts
                .iter()
                .position(|a| a.server == srv)
                .or(Some(0));
        }
        true
    }

    pub fn insecure_hosts(&self) -> Vec<String> {
        let mut out = Vec::new();
        for a in &self.accounts {
            if !a.allow_insecure_tls {
                continue;
            }
            out.push(a.server.clone());
            for l in &a.lines {
                out.push(l.url.clone());
            }
        }
        out
    }
}

fn write_atomic_locked(cfg: &AppConfig) -> Result<(), ConfigError> {
    let p = lp_paths::config_file();
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| ConfigError::Io(e.to_string()))?;
    }
    let out = serde_json::to_vec_pretty(cfg).map_err(|e| ConfigError::Io(e.to_string()))?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = p.with_file_name(format!(".config-{}-{nanos}.tmp", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp)?;
        f.write_all(&out)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(ConfigError::Io(e.to_string()));
    }
    if let Err(e) = replace_file_atomic(&tmp, &p) {
        let _ = fs::remove_file(&tmp);
        return Err(ConfigError::Io(e.to_string()));
    }
    Ok(())
}

fn replace_file_atomic(tmp: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        // std::fs::rename 在 Windows 上使用 MoveFileExW(MOVEFILE_REPLACE_EXISTING)
        fs::rename(tmp, dst)
    }
    #[cfg(not(windows))]
    {
        fs::rename(tmp, dst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static CFG_TEST_MU: Mutex<()> = Mutex::new(());

    #[test]
    fn corrupt_config_returns_err_and_never_wipes_file() {
        let _g = CFG_TEST_MU.lock().unwrap();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("lp_cfg_corrupt_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        lp_paths::set_root(&dir);
        fs::write(lp_paths::config_file(), b"{broken json").unwrap();

        let err = load().unwrap_err();
        assert!(matches!(err, ConfigError::Corrupt(_)));
        assert_eq!(fs::read_to_string(lp_paths::config_file()).unwrap(), "{broken json");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn roundtrip_preserves_unknown_keys_and_prefs_defaults() {
        let _g = CFG_TEST_MU.lock().unwrap();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("lp_cfg_rt_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        lp_paths::set_root(&dir);

        let raw = r#"{
            "device_id": "dev-1",
            "future_top_key": {"keep": 123},
            "accounts": [
                {"server": "https://emby.example", "token": "t", "user_id": "u", "source_kind": "quark", "source": {"cookie": "abc"}}
            ],
            "prefs": {"default_speed": 99.0, "future_pref": true}
        }"#;
        fs::write(lp_paths::config_file(), raw).unwrap();

        let cfg = load().unwrap();
        assert!(ready());
        assert_eq!(cfg.unknown.get("future_top_key").unwrap()["keep"], 123);
        assert_eq!(cfg.accounts[0].source_kind(), "quark");
        let prefs = cfg.prefs_of();
        assert_eq!(prefs.default_speed, 1.0); // 越界钳回默认
        assert!(prefs.sub_enabled); // 非零默认值生效
        assert_eq!(prefs.prefetch_cache_bytes, 128 * 1024 * 1024);
        assert_eq!(prefs.rest.get("future_pref"), Some(&Value::Bool(true)));

        cfg.save().unwrap();
        let reloaded = load().unwrap();
        assert_eq!(reloaded.unknown.get("future_top_key").unwrap()["keep"], 123);
        assert_eq!(reloaded.accounts[0].rest_value("source").unwrap()["cookie"], "abc");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn proxy_url_encodes_credentials_and_upgrades_socks4() {
        let p = ProxyConfig {
            kind: "socks4".into(),
            host: "127.0.0.1".into(),
            port: 1080,
            username: "u@name".into(),
            password: "p:w".into(),
            proxy_media: true,
        };
        assert_eq!(p.proxy_url(), "socks4a://u%40name:p%3Aw@127.0.0.1:1080");
    }

    #[test]
    fn transfer_qr_and_backup_roundtrip_preserve_accounts_and_drop_dead_paths() {
        let mut a = Account {
            server: "https://emby.example.com".into(),
            token: "tok-123".into(),
            user_id: "u1".into(),
            user_name: "alice".into(),
            name: "测试服".into(),
            ..Account::default()
        };
        a.set_rest_value("source_kind", Value::String("emby".into()));
        let qr = encode_transfer(&[a.clone()], 1700000000);
        assert!(qr.starts_with("LPSYNC1:"));
        let decoded = decode_transfer(&qr).unwrap();
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].server, "https://emby.example.com");
        assert_eq!(decoded[0].token, "tok-123");
        assert_eq!(decoded[0].name, "测试服");

        let mut cfg = AppConfig::default();
        cfg.accounts.push(a);
        cfg.theme = "dark".into();
        let mut p = Prefs::default();
        p.ui_font = "/nonexistent/path/font.ttf".into();
        p.detail_blur = 65;
        cfg.set_prefs(p).unwrap();

        let bak = encode_backup(&cfg, 1700000001, true, true).unwrap();
        let container = decode_backup(&bak).unwrap();
        let prev = preview_backup(&container);
        assert_eq!(prev.accounts, 1);
        assert!(prev.has_settings);

        let mut dst = AppConfig::default();
        let (n, restored) = apply_backup(&mut dst, &container, true, true);
        assert_eq!(n, 1);
        assert!(restored);
        assert_eq!(dst.theme, "dark");
        assert_eq!(dst.prefs_of().detail_blur, 65);
        assert_eq!(dst.prefs_of().ui_font, "");
    }
}
