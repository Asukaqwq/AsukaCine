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
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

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

/// 兼容旧 Go `encoding/json`：将显式 `null`（如 `"lines": null`、`"accounts": null`）按类型默认值反序列化。
pub fn de_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// 兼容旧 Go `encoding/json`：`bool` 默认为 `true` 的字段遇到显式 `null` 时回落 `true`。
pub fn de_null_true<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or(true))
}

/// 递归移除 JSON Object 中的 `null` 字段，使 Go 写出的 nil slice/map（如 `"shortcuts": null`、`"icon_sources_extra": null`）
/// 能命中各字段精确的 `#[serde(default = "...")]` 默认值，避免整块 `prefs` 回落成空默认配置。
pub fn strip_null_fields(v: &mut Value) {
    match v {
        Value::Object(map) => {
            map.retain(|_, val| !val.is_null());
            for val in map.values_mut() {
                strip_null_fields(val);
            }
        }
        Value::Array(arr) => {
            for item in arr.iter_mut() {
                strip_null_fields(item);
            }
        }
        _ => {}
    }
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
    #[serde(default, deserialize_with = "de_null_default")]
    pub device_id: String,
    #[serde(default)]
    pub active: Option<usize>,
    #[serde(default, deserialize_with = "de_null_default")]
    pub theme: String,
    #[serde(default, deserialize_with = "de_null_default", skip_serializing_if = "String::is_empty")]
    pub last_exe_path: String,
    #[serde(default = "d_true", deserialize_with = "de_null_true")]
    pub companion_enabled: bool,
    #[serde(default, deserialize_with = "de_null_default")]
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

/// 不可变配置快照：预解析 `Prefs`，让高频只读路径通过 `Arc::clone` 零 JSON 反序列化读取。
pub struct ConfigSnapshot {
    pub cfg: AppConfig,
    pub prefs: Arc<Prefs>,
}

impl ConfigSnapshot {
    fn from_cfg(cfg: AppConfig) -> Arc<Self> {
        let prefs = Arc::new(cfg.prefs_of());
        Arc::new(Self { cfg, prefs })
    }
}

static CURRENT: OnceLock<RwLock<Option<Arc<ConfigSnapshot>>>> = OnceLock::new();
static SAVE_MU: OnceLock<Mutex<()>> = OnceLock::new();
/// 记录上次加载失败的 `config.json` 路径：匹配时硬拒一切写盘操作，严禁以空配置覆盖用户原文件。
static CORRUPT_PATH: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();

fn corrupt_lock() -> &'static RwLock<Option<PathBuf>> {
    CORRUPT_PATH.get_or_init(|| RwLock::new(None))
}

fn mark_corrupt(path: Option<PathBuf>) {
    *corrupt_lock().write().unwrap_or_else(|e| e.into_inner()) = path;
}

fn is_corrupt_path(path: &std::path::Path) -> bool {
    corrupt_lock()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_deref()
        == Some(path)
}

fn current_lock() -> &'static RwLock<Option<Arc<ConfigSnapshot>>> {
    CURRENT.get_or_init(|| RwLock::new(None))
}

fn save_lock() -> &'static Mutex<()> {
    SAVE_MU.get_or_init(|| Mutex::new(()))
}

fn default_snapshot() -> Arc<ConfigSnapshot> {
    static DEF: OnceLock<Arc<ConfigSnapshot>> = OnceLock::new();
    Arc::clone(DEF.get_or_init(|| ConfigSnapshot::from_cfg(AppConfig::default())))
}

pub fn ready() -> bool {
    current_lock()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .is_some()
}

/// 零解析返回当前不可变配置快照（含已预解析的 `Arc<Prefs>`）。
pub fn current_snapshot() -> Arc<ConfigSnapshot> {
    current_lock()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_else(default_snapshot)
}

/// 零解析返回当前偏好只读视图（O(1) `Arc::clone`，避免每次克隆整份配置与 80+ 字段 JSON 反序列化）。
pub fn current_prefs() -> Arc<Prefs> {
    Arc::clone(&current_snapshot().prefs)
}

pub fn current() -> AppConfig {
    current_snapshot().cfg.clone()
}

/// 从磁盘加载 `config.json`；文件损坏返回 `Err(ConfigError::Corrupt)` 且锁死写盘，绝不覆盖磁盘原文件。
pub fn load() -> Result<AppConfig, ConfigError> {
    let p = lp_paths::config_file();
    let bytes = match fs::read(&p) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            mark_corrupt(None);
            let cfg = AppConfig::default();
            *current_lock().write().unwrap_or_else(|e| e.into_inner()) =
                Some(ConfigSnapshot::from_cfg(cfg.clone()));
            return Ok(cfg);
        }
        Err(e) => {
            mark_corrupt(Some(p.clone()));
            *current_lock().write().unwrap_or_else(|e| e.into_inner()) = None;
            return Err(ConfigError::Io(format!("{}: {e}", p.display())));
        }
    };

    let cfg: AppConfig = match serde_json::from_slice(&bytes) {
        Ok(c) => c,
        Err(e) => {
            mark_corrupt(Some(p.clone()));
            *current_lock().write().unwrap_or_else(|e| e.into_inner()) = None;
            let bak = p.with_file_name("config.json.corrupt.bak");
            if !bak.exists() {
                let _ = fs::write(&bak, &bytes);
            }
            return Err(ConfigError::Corrupt(format!("{}: {e}", p.display())));
        }
    };
    mark_corrupt(None);
    *current_lock().write().unwrap_or_else(|e| e.into_inner()) =
        Some(ConfigSnapshot::from_cfg(cfg.clone()));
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
    match try_update::<_, R, std::convert::Infallible>(false, |c| Ok(f(c)))? {
        Ok(r) => Ok(r),
        Err(never) => match never {},
    }
}

/// 原子条件修改并保存配置：闭包返回 `Err(E)` 时放弃写盘，绝不覆盖并发更新。
/// `reload_disk` 为真时先在写锁内刷新磁盘配置（供跨进程同步路径使用）。
pub fn try_update<F, R, E>(reload_disk: bool, f: F) -> Result<Result<R, E>, ConfigError>
where
    F: FnOnce(&mut AppConfig) -> Result<R, E>,
{
    let _g = save_lock().lock().unwrap_or_else(|e| e.into_inner());
    if reload_disk && lp_paths::config_file().is_file() {
        let _ = load();
    }
    ensure_writable_locked()?;
    let mut cfg = current();
    let ret = match f(&mut cfg) {
        Ok(r) => r,
        Err(e) => return Ok(Err(e)),
    };
    write_atomic_locked(&cfg)?;
    *current_lock().write().unwrap_or_else(|e| e.into_inner()) =
        Some(ConfigSnapshot::from_cfg(cfg));
    Ok(Ok(ret))
}

/// 在写锁内原子修改并保存 `Prefs`：闭包返回 `Err(E)` 时不落盘。
pub fn try_update_prefs<F, R, E>(reload_disk: bool, f: F) -> Result<Result<R, E>, ConfigError>
where
    F: FnOnce(&AppConfig, &mut Prefs) -> Result<R, E>,
{
    let _g = save_lock().lock().unwrap_or_else(|e| e.into_inner());
    if reload_disk && lp_paths::config_file().is_file() {
        let _ = load();
    }
    ensure_writable_locked()?;
    let snap = current_snapshot();
    let mut cfg = snap.cfg.clone();
    let mut prefs = (*snap.prefs).clone();
    let ret = match f(&cfg, &mut prefs) {
        Ok(r) => r,
        Err(e) => return Ok(Err(e)),
    };
    let clamped = prefs.clamped();
    cfg.set_prefs(clamped.clone())?;
    write_atomic_locked(&cfg)?;
    *current_lock().write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(ConfigSnapshot {
        cfg,
        prefs: Arc::new(clamped),
    }));
    Ok(Ok(ret))
}

/// 在写锁内原子修改并保存 `Prefs`（无业务校验失败分支）。
pub fn update_prefs<F, R>(reload_disk: bool, f: F) -> Result<R, ConfigError>
where
    F: FnOnce(&mut Prefs) -> R,
{
    match try_update_prefs::<_, R, std::convert::Infallible>(reload_disk, |_, p| Ok(f(p)))? {
        Ok(r) => Ok(r),
        Err(never) => match never {},
    }
}

impl AppConfig {
    #[deprecated(note = "use lp_config::update / try_update / update_prefs to avoid lost updates")]
    pub fn save(&self) -> Result<(), ConfigError> {
        let _g = save_lock().lock().unwrap_or_else(|e| e.into_inner());
        ensure_writable_locked()?;
        write_atomic_locked(self)?;
        *current_lock().write().unwrap_or_else(|e| e.into_inner()) =
            Some(ConfigSnapshot::from_cfg(self.clone()));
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

fn ensure_writable_locked() -> Result<(), ConfigError> {
    let p = lp_paths::config_file();
    if is_corrupt_path(&p) {
        return Err(ConfigError::Corrupt(
            "上次加载 config.json 失败，拒绝写盘以免覆盖原配置".into(),
        ));
    }
    if !ready()
        && fs::metadata(&p)
            .map(|m| m.is_file() && m.len() > 0)
            .unwrap_or(false)
    {
        return Err(ConfigError::Corrupt(
            "config.json 尚未成功加载，拒绝以空配置覆盖磁盘文件".into(),
        ));
    }
    Ok(())
}

fn write_atomic_locked(cfg: &AppConfig) -> Result<(), ConfigError> {
    let p = lp_paths::config_file();
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| ConfigError::Io(e.to_string()))?;
    }
    // 覆盖前保留一份最近有效备份 config.json.bak（仅当原文件含账号且可正常解析时更新）
    if let Ok(existing) = fs::read(&p) {
        if let Ok(prev) = serde_json::from_slice::<AppConfig>(&existing) {
            if !prev.accounts.is_empty() {
                let _ = fs::write(p.with_file_name("config.json.bak"), &existing);
            }
        }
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
        // 加载失败后，任何 update/save 都必须被硬拒，绝不覆盖磁盘原文件
        assert!(matches!(
            update(|c| c.theme = "dark".into()),
            Err(ConfigError::Corrupt(_))
        ));
        #[allow(deprecated)]
        let save_res = AppConfig::default().save();
        assert!(matches!(save_res, Err(ConfigError::Corrupt(_))));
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

        #[allow(deprecated)]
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

    #[test]
    fn go_legacy_config_with_null_slices_and_maps_loads_cleanly() {
        let _g = CFG_TEST_MU.lock().unwrap();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("lp_cfg_go_nulls_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        lp_paths::set_root(&dir);
        let raw = r#"{
            "device_id": "dev-go",
            "active": 0,
            "accounts": [
                {
                    "server": "http://192.168.1.10:8096",
                    "token": "tok-abc",
                    "user_id": "u1",
                    "user_name": "me",
                    "name": "Home",
                    "remark": null,
                    "lines": null,
                    "active_line": 0,
                    "allow_insecure_tls": false
                }
            ],
            "prefs": {
                "sub_lang": null,
                "screenshot_dir": null,
                "shortcuts": null,
                "icon_sources_extra": null,
                "tmdb_api_key": "k-123",
                "detail_blur": 55,
                "sub_enabled": true
            }
        }"#;
        fs::write(lp_paths::config_file(), raw).unwrap();

        let cfg = load().unwrap();
        assert_eq!(cfg.accounts.len(), 1);
        assert_eq!(cfg.accounts[0].name, "Home");
        assert!(cfg.accounts[0].lines.is_empty());
        let p = cfg.prefs_of();
        assert_eq!(p.tmdb_api_key, "k-123");
        assert_eq!(p.detail_blur, 55);
        assert!(p.sub_enabled);
        assert!(p.shortcuts.is_empty());
        assert!(p.icon_sources_extra.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_atomic_updates_never_lose_disjoint_fields() {
        let _g = CFG_TEST_MU.lock().unwrap();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("lp_cfg_race_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        lp_paths::set_root(&dir);

        update(|c| {
            c.accounts.push(Account {
                server: "https://s.example".into(),
                token: "t0".into(),
                user_id: "u1".into(),
                user_name: "alice".into(),
                ..Account::default()
            });
        })
        .unwrap();

        let t1 = std::thread::spawn(|| {
            for i in 1..=60 {
                update_prefs(false, |p| {
                    p.player_volume = Some(i as f64);
                })
                .unwrap();
            }
        });
        let t2 = std::thread::spawn(|| {
            for i in 1..=60 {
                let tok = format!("tok-{i}");
                update(|c| {
                    if let Some(a) = c.find_mut("https://s.example") {
                        a.token = tok;
                    }
                })
                .unwrap();
            }
        });
        t1.join().unwrap();
        t2.join().unwrap();

        let reloaded = load().unwrap();
        assert_eq!(reloaded.prefs_of().player_volume, Some(60.0));
        assert_eq!(reloaded.find("https://s.example").unwrap().token, "tok-60");
        // 验证 current_prefs 共享同一 Arc 预解析实例且更新后刷新
        let p1 = current_prefs();
        let p2 = current_prefs();
        assert!(Arc::ptr_eq(&p1, &p2));
        assert_eq!(p1.player_volume, Some(60.0));
        let _ = fs::remove_dir_all(&dir);
    }
}
