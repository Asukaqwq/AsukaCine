//! 插件/扩展数据源在账号表中的元信息与聚合开关（对齐 core/config/psource.go）。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::AppConfig;
use crate::account::Account;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSource {
    #[serde(default)]
    pub plugin: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub config: Value,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub server_type: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group_name: String,
    #[serde(default)]
    pub aggregate_default: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub unavailable: String,
    #[serde(default)]
    pub disable_prefetch: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host_override: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    #[serde(default)]
    pub last_failed: bool,
}

impl Account {
    pub fn is_plugin_source(&self) -> bool {
        self.source_kind().starts_with("plugin:")
    }

    pub fn plugin_source(&self) -> Option<PluginSource> {
        if !self.is_plugin_source() {
            return None;
        }
        let raw = self.rest_value("psource")?;
        serde_json::from_value::<PluginSource>(raw.clone()).ok()
    }

    pub fn set_plugin_source(&mut self, ps: &PluginSource) {
        if let Ok(v) = serde_json::to_value(ps) {
            self.set_rest_value("psource", v);
        }
    }

    /// 是否允许聚合（聚合搜索、聚合视界、换源）。
    pub fn allow_aggregate(&self) -> bool {
        if let Some(v) = self.rest_value("aggregate").and_then(Value::as_bool) {
            return v;
        }
        if !self.is_file_browse() {
            return true;
        }
        if let Some(ps) = self.plugin_source() {
            return ps.aggregate_default;
        }
        false
    }

    pub fn set_allow_aggregate(&mut self, v: bool) {
        self.set_rest_value("aggregate", Value::Bool(v));
    }
}

impl AppConfig {
    pub fn upsert_plugin_source(&mut self, key: &str, name: &str, mut ps: PluginSource) {
        for a in &mut self.accounts {
            if a.server == key {
                if let Some(old) = a.plugin_source() {
                    ps.host_override = old.host_override;
                    ps.last_failed = old.last_failed;
                }
                a.set_plugin_source(&ps);
                return;
            }
        }
        let mut a = Account {
            server: key.to_string(),
            name: name.to_string(),
            ..Account::default()
        };
        a.set_rest_value("source_kind", Value::String(key.to_string()));
        a.set_plugin_source(&ps);
        self.accounts.push(a);
        if self.active.is_none() {
            self.active = Some(self.accounts.len() - 1);
        }
    }

    pub fn plugin_sources(&self, plugin_id: &str) -> Vec<Account> {
        self.accounts
            .iter()
            .filter(|a| {
                a.plugin_source()
                    .map(|ps| plugin_id.is_empty() || ps.plugin == plugin_id)
                    .unwrap_or(false)
            })
            .cloned()
            .collect()
    }
}
