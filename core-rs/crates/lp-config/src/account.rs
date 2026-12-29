//! 服务器账号与多线路模型（对齐 core/config/account.go）。

use std::sync::{Arc, OnceLock, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

type CfResolverFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

static CF_RESOLVER: OnceLock<RwLock<Option<CfResolverFn>>> = OnceLock::new();

/// 注册 CF 优选本地反代地址解析回调（由网络层在启动时注入，避免配置层反向依赖网络层）。
pub fn register_cf_resolver<F>(f: F)
where
    F: Fn(&str) -> Option<String> + Send + Sync + 'static,
{
    let cell = CF_RESOLVER.get_or_init(|| RwLock::new(None));
    if let Ok(mut g) = cell.write() {
        *g = Some(Arc::new(f));
    }
}

fn resolve_cf_local(direct: &str) -> Option<String> {
    let cell = CF_RESOLVER.get()?;
    let g = cell.read().ok()?;
    let f = g.as_ref()?;
    let local = f(direct)?;
    if local.is_empty() { None } else { Some(local) }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServerLine {
    #[serde(default, deserialize_with = "crate::de_null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "crate::de_null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "crate::de_null_default")]
    pub url: String,
    #[serde(default)]
    pub remark: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Account {
    #[serde(default, deserialize_with = "crate::de_null_default")]
    pub server: String,
    #[serde(default, deserialize_with = "crate::de_null_default")]
    pub token: String,
    #[serde(default, deserialize_with = "crate::de_null_default")]
    pub user_id: String,
    #[serde(default, deserialize_with = "crate::de_null_default")]
    pub user_name: String,
    #[serde(default, deserialize_with = "crate::de_null_default")]
    pub name: String,
    #[serde(default)]
    pub remark: Option<String>,
    #[serde(default)]
    pub icon_url: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default, deserialize_with = "crate::de_null_default")]
    pub lines: Vec<ServerLine>,
    #[serde(default, deserialize_with = "crate::de_null_default")]
    pub active_line: usize,
    #[serde(default, deserialize_with = "crate::de_null_default")]
    pub allow_insecure_tls: bool,
    /// 未强类型化的字段（如 `source_kind` / `source`）原样透传，保存时不丢。
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

#[derive(Debug, Clone)]
pub struct RemoteLine {
    pub name: String,
    pub url: String,
}

pub fn norm_line_url(u: &str) -> String {
    u.trim().trim_end_matches('/').to_string()
}

impl Account {
    pub fn source_kind(&self) -> String {
        match self.rest.get("source_kind").and_then(Value::as_str) {
            Some(s) if !s.trim().is_empty() => s.trim().to_string(),
            _ => "emby".to_string(),
        }
    }

    pub fn is_file_browse(&self) -> bool {
        self.source_kind() != "emby"
    }

    pub fn rest_value(&self, key: &str) -> Option<&Value> {
        self.rest.get(key)
    }

    pub fn set_rest_value(&mut self, key: impl Into<String>, v: Value) {
        self.rest.insert(key.into(), v);
    }

    pub fn active_line_id(&self) -> String {
        if self.lines.is_empty() {
            return String::new();
        }
        let idx = self.active_line.min(self.lines.len() - 1);
        self.lines[idx].id.clone()
    }

    pub fn direct_line_url(&self) -> String {
        if self.lines.is_empty() {
            return self.server.clone();
        }
        let idx = self.active_line.min(self.lines.len() - 1);
        self.lines[idx].url.clone()
    }

    /// 当前生效线路地址（唯一 CF 优选反代出口）。
    pub fn active_line_url(&self) -> String {
        let direct = self.direct_line_url();
        resolve_cf_local(&direct).unwrap_or(direct)
    }

    pub fn display_name(&self) -> String {
        if !self.name.trim().is_empty() {
            return self.name.clone();
        }
        if let Some((_, after)) = self.server.split_once("://") {
            let host = after.split('/').next().unwrap_or("");
            if !host.is_empty() {
                return host.to_string();
            }
        }
        self.server.clone()
    }

    /// 只增不删合并服务端下发线路，并按 URL 找回当前生效线路下标。
    pub fn merge_lines(&mut self, remote: &[RemoteLine]) -> usize {
        let active_url = norm_line_url(&self.direct_line_url());
        if self.lines.is_empty() {
            self.lines.push(ServerLine {
                id: "origin".to_string(),
                name: "主线".to_string(),
                url: self.server.clone(),
                remark: None,
            });
        }
        let mut added = 0usize;
        for d in remote {
            let u = norm_line_url(&d.url);
            if u.is_empty() || self.lines.iter().any(|l| norm_line_url(&l.url) == u) {
                continue;
            }
            let name = if d.name.trim().is_empty() {
                u.clone()
            } else {
                d.name.trim().to_string()
            };
            self.lines.push(ServerLine {
                id: u,
                name,
                url: d.url.trim().to_string(),
                remark: Some("服务器下发".to_string()),
            });
            added += 1;
        }
        self.active_line = self.lines.len().saturating_sub(1);
        for (i, l) in self.lines.iter().enumerate() {
            if norm_line_url(&l.url) == active_url {
                self.active_line = i;
                break;
            }
        }
        added
    }
}
