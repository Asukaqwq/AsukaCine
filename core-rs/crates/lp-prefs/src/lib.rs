//! 偏好与设置页命令集（全部 37 条 prefs.* 命令，对齐 core/prefs）。

pub mod ai_translate;
pub mod asr;
pub mod cf;
pub mod iconlibrary;
pub mod proxy;
pub mod speedtest;
pub mod transfer;

use std::collections::HashSet;

use serde::Serialize;
use serde_json::{Map, Value, json};
use url::Url;

use lp_bus::{Args, BusError, E_INTERNAL, E_INVALID};
use lp_config::prefs::{PREFETCH_CACHE_MAX, PREFETCH_CACHE_MIN, PRELOAD_HEAD_MB_MAX};
use lp_config::{clamp_search_history, norm_line_url};

pub use cf::shutdown_cf_proxies;

#[derive(Serialize)]
pub struct SearchHistory {
    pub items: Vec<String>,
}

#[derive(Serialize)]
pub struct PrefetchLineItem {
    pub server: String,
    pub server_name: String,
    pub line_name: String,
    pub line_url: String,
    pub display_name: String,
    pub enabled: bool,
    pub active: bool,
}

#[derive(Serialize)]
pub struct PrefetchSettings {
    pub servers: Vec<String>,
    pub lines: Vec<String>,
    pub all_lines: Vec<PrefetchLineItem>,
    pub threads: i32,
    pub cache_bytes: i64,
}

#[derive(Serialize)]
pub struct UpdateSettings {
    pub channel: String,
    pub auto_check: bool,
    pub proxy: String,
    pub proxies: &'static [&'static str],
    pub current_version: String,
    pub can_self_update: bool,
}

fn sub_obj<'a>(a: &'a Args, key: &str) -> &'a Map<String, Value> {
    a.get(key).and_then(Value::as_object).unwrap_or(a)
}

fn str_opt(a: &Map<String, Value>, k: &str) -> Option<String> {
    a.get(k)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn str_list(a: &Map<String, Value>, k: &str) -> Vec<String> {
    a.get(k)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn int_arg(a: &Map<String, Value>, k: &str, def: i64) -> i64 {
    a.get(k)
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .unwrap_or(def)
}

fn is_valid_library_sort(v: &str) -> bool {
    matches!(
        v,
        "" | "DateCreated"
            | "DateLastContentAdded"
            | "SortName"
            | "SortNameAsc"
            | "SortNameDesc"
            | "PremiereDate"
            | "CommunityRating"
            | "ProductionYear"
    )
}

pub fn register_commands(version: &str) {
    cf::register_cf_commands();
    iconlibrary::register_icon_library_commands();
    transfer::register_transfer_commands();
    speedtest::register_speedtest_commands();
    proxy::register_proxy_commands();
    ai_translate::register_ai_translate_commands();
    asr::register_asr_commands();

    lp_bus::register("prefs.getPrefs", |_ctx, _seq, _a| {
        Ok(serde_json::to_value(lp_config::current_prefs().as_ref()).unwrap())
    });

    lp_bus::register("prefs.setPrefs", |_ctx, _seq, a| {
        let mut actor_src_update: Option<String> = None;
        let mut api_keys_update: Option<(String, String)> = None;
        let mut dandan_update: Option<(String, String)> = None;
        let saved = lp_config::try_update_prefs(true, |_, p| {
            if a.contains_key("audio_lang") {
                p.audio_lang = str_opt(&a, "audio_lang");
            }
            if a.contains_key("sub_lang") {
                p.sub_lang = str_opt(&a, "sub_lang");
            }
            if let Some(v) = a.get("ui_font").and_then(Value::as_str) {
                p.ui_font = v.trim().to_string();
            }
            if let Some(v) = a.get("sub_enabled").and_then(Value::as_bool) {
                p.sub_enabled = v;
            }
            if let Some(v) = a.get("danmaku_enabled").and_then(Value::as_bool) {
                p.danmaku_enabled = v;
            }
            if let Some(v) = a.get("window_w").and_then(Value::as_f64) {
                if v == 0.0 || v >= 200.0 {
                    p.window_w = v as i32;
                }
            }
            if let Some(v) = a.get("window_h").and_then(Value::as_f64) {
                if v == 0.0 || v >= 200.0 {
                    p.window_h = v as i32;
                }
            }
            if let Some(v) = a.get("window_x").and_then(Value::as_f64) {
                if v > -30000.0 && v < 30000.0 {
                    p.window_x = Some(v as i32);
                }
            }
            if let Some(v) = a.get("window_y").and_then(Value::as_f64) {
                if v > -30000.0 && v < 30000.0 {
                    p.window_y = Some(v as i32);
                }
            }
            if let Some(v) = a.get("window_max").and_then(Value::as_bool) {
                p.window_max = v;
            }
            if let Some(v) = a.get("player_volume").and_then(Value::as_f64) {
                if (0.0..=130.0).contains(&v) {
                    p.player_volume = Some(v);
                }
            }
            if let Some(v) = a.get("library_view").and_then(Value::as_str) {
                if v != "grid" && v != "list" {
                    return Err(BusError::new(E_INVALID, format!("未知的视图版式: {v}")));
                }
                p.library_view = v.to_string();
            }
            if let Some(v) = a.get("library_sort").and_then(Value::as_str) {
                if !is_valid_library_sort(v) {
                    return Err(BusError::new(E_INVALID, format!("未知的媒体库排序: {v}")));
                }
                p.library_sort = v.to_string();
            }
            if let Some(m) = a.get("library_sort_by_view").and_then(Value::as_object) {
                for (k, raw) in m {
                    let k = k.trim();
                    if k.is_empty() {
                        continue;
                    }
                    let sv = raw.as_str().unwrap_or("");
                    if sv.is_empty() {
                        p.library_sort_by_view.remove(k);
                        continue;
                    }
                    if !is_valid_library_sort(sv) {
                        return Err(BusError::new(E_INVALID, format!("未知的媒体库排序: {sv}")));
                    }
                    p.library_sort_by_view.insert(k.to_string(), sv.to_string());
                }
            }
            if a.contains_key("search_history") {
                p.search_history = clamp_search_history(&str_list(&a, "search_history"));
            }
            if let Some(m) = a.get("episode_desc").and_then(Value::as_object) {
                p.episode_desc.clear();
                for (k, v) in m {
                    if v.as_bool().unwrap_or(false) {
                        p.episode_desc.insert(k.clone(), true);
                    }
                }
            }
            if let Some(v) = a.get("dev_mode").and_then(Value::as_bool) {
                p.dev_mode = v;
            }
            if let Some(v) = a.get("calendar_notify").and_then(Value::as_bool) {
                p.calendar_notify = v;
            }
            if let Some(v) = a.get("actor_avatar_source").and_then(Value::as_str) {
                let trimmed = v.trim();
                for item in lp_net::actor_avatar::parse_actor_sources(trimmed) {
                    let low = item.to_ascii_lowercase();
                    if low.starts_with("http://") || low.starts_with("https://") {
                        let ok = Url::parse(&item)
                            .ok()
                            .and_then(|u| u.host_str().map(|h| !h.is_empty()))
                            .unwrap_or(false);
                        if !ok {
                            return Err(BusError::new(
                                E_INVALID,
                                format!("演员头像源地址格式无效: {item}"),
                            ));
                        }
                    }
                }
                p.actor_avatar_source = trimmed.to_string();
                actor_src_update = Some(trimmed.to_string());
            }
            let mut api_keys_updated = false;
            if let Some(v) = a.get("tmdb_api_key").and_then(Value::as_str) {
                p.tmdb_api_key = v.trim().to_string();
                api_keys_updated = true;
            }
            if let Some(v) = a.get("mdblist_api_key").and_then(Value::as_str) {
                p.mdblist_api_key = v.trim().to_string();
                api_keys_updated = true;
            }
            if api_keys_updated {
                api_keys_update = Some((p.tmdb_api_key.clone(), p.mdblist_api_key.clone()));
            }
            let mut dandan_updated = false;
            if let Some(v) = a.get("dandanplay_app_id").and_then(Value::as_str) {
                p.dandanplay_app_id = v.trim().to_string();
                dandan_updated = true;
            }
            if let Some(v) = a.get("dandanplay_app_secret").and_then(Value::as_str) {
                p.dandanplay_app_secret = v.trim().to_string();
                dandan_updated = true;
            }
            if dandan_updated {
                dandan_update = Some((
                    p.dandanplay_app_id.clone(),
                    p.dandanplay_app_secret.clone(),
                ));
            }
            if let Some(v) = a.get("api_scope_mode").and_then(Value::as_str) {
                let mode = v.trim().to_ascii_lowercase();
                p.api_scope_mode = if mode == "selected" {
                    "selected".into()
                } else {
                    "all".into()
                };
            }
            if a.contains_key("api_allowed_servers") {
                let mut seen = HashSet::new();
                let mut out = Vec::new();
                for item in str_list(&a, "api_allowed_servers") {
                    let norm = norm_line_url(&item);
                    if !norm.is_empty() && seen.insert(norm.clone()) {
                        out.push(norm);
                    }
                }
                p.api_allowed_servers = out;
            }
            Ok(p.clone().clamped())
        })
        .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))??;
        if let Some(src) = actor_src_update {
            lp_net::actor_avatar::set_actor_avatar_source_default(&src);
        }
        if let Some((tmdb, mdblist)) = api_keys_update {
            lp_secrets::set_runtime_api_keys(&tmdb, &mdblist);
        }
        if let Some((app_id, app_secret)) = dandan_update {
            lp_secrets::set_runtime_dandan_creds(&app_id, &app_secret);
        }
        Ok(serde_json::to_value(saved).unwrap())
    });

    lp_bus::register("prefs.pushSearch", |_ctx, _seq, a| {
        let q = a
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if q.is_empty() {
            let p = lp_config::current().prefs_of();
            return Ok(serde_json::to_value(SearchHistory {
                items: p.search_history,
            })
            .unwrap());
        }
        let items = lp_config::update_prefs(false, |p| {
            let mut kept = vec![q.clone()];
            for old in &p.search_history {
                if old != &q {
                    kept.push(old.clone());
                }
            }
            p.search_history = clamp_search_history(&kept);
            p.search_history.clone()
        })
        .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))?;
        Ok(serde_json::to_value(SearchHistory { items }).unwrap())
    });

    lp_bus::register("prefs.getPrefetchSettings", |_ctx, _seq, _a| {
        let c = lp_config::current();
        let p = c.prefs_of();
        let active_acc = c.active_account();
        let active_srv = active_acc.map(|a| a.server.as_str()).unwrap_or("");
        let active_line_norm = active_acc
            .map(|a| norm_line_url(&a.direct_line_url()))
            .unwrap_or_default();
        let mut all_lines = Vec::new();
        for acc in &c.accounts {
            if acc.is_file_browse() {
                continue;
            }
            let sname = acc.display_name();
            if acc.lines.is_empty() {
                let u = norm_line_url(&acc.server);
                all_lines.push(PrefetchLineItem {
                    server: acc.server.clone(),
                    server_name: sname.clone(),
                    line_name: "主线路".into(),
                    line_url: u.clone(),
                    display_name: format!("{sname}：主线路"),
                    enabled: p.prefetch_enabled_for_line(&acc.server, &u),
                    active: active_srv == acc.server && u == active_line_norm,
                });
                continue;
            }
            for (idx, ln) in acc.lines.iter().enumerate() {
                let u = norm_line_url(&ln.url);
                if u.is_empty() {
                    continue;
                }
                let lname = if ln.name.trim().is_empty() {
                    format!("线路 {}", idx + 1)
                } else {
                    ln.name.trim().to_string()
                };
                all_lines.push(PrefetchLineItem {
                    server: acc.server.clone(),
                    server_name: sname.clone(),
                    line_name: lname.clone(),
                    line_url: u.clone(),
                    display_name: format!("{sname}：{lname}"),
                    enabled: p.prefetch_enabled_for_line(&acc.server, &u),
                    active: active_srv == acc.server && u == active_line_norm,
                });
            }
        }
        Ok(serde_json::to_value(PrefetchSettings {
            servers: p.prefetch_servers,
            lines: p.prefetch_lines,
            all_lines,
            threads: p.prefetch_threads,
            cache_bytes: p.prefetch_cache_bytes,
        })
        .unwrap())
    });

    lp_bus::register("prefs.setPrefetchSettings", |_ctx, _seq, a| {
        let s = sub_obj(&a, "settings");
        let saved = lp_config::try_update_prefs(false, |c, p| {
            let threads = int_arg(s, "threads", p.prefetch_threads as i64) as i32;
            if !(2..=4).contains(&threads) {
                return Err(BusError::new(
                    E_INVALID,
                    format!("预取线程数只支持 2~4,实得 {threads}"),
                ));
            }
            let cache = int_arg(s, "cache_bytes", p.prefetch_cache_bytes);
            if !(PREFETCH_CACHE_MIN..=PREFETCH_CACHE_MAX).contains(&cache) {
                return Err(BusError::new(
                    E_INVALID,
                    format!(
                        "缓存上限只支持 64MB~4GB(落盘环形缓存,决定磁盘占用),实得 {cache} 字节"
                    ),
                ));
            }

            let mut known = HashSet::new();
            let mut known_lines = HashSet::new();
            for acc in &c.accounts {
                known.insert(acc.server.clone());
                known_lines.insert(norm_line_url(&acc.server));
                for ln in &acc.lines {
                    let u = norm_line_url(&ln.url);
                    if !u.is_empty() {
                        known_lines.insert(u);
                    }
                }
            }
            let has_servers = s.contains_key("servers");
            if has_servers {
                p.prefetch_servers = str_list(s, "servers")
                    .into_iter()
                    .filter(|srv| known.contains(srv))
                    .collect();
            }
            if s.contains_key("lines") {
                let mut seen = HashSet::new();
                let mut kept = Vec::new();
                for l in str_list(s, "lines") {
                    let norm = norm_line_url(&l);
                    if known_lines.contains(&norm) && seen.insert(norm.clone()) {
                        kept.push(norm);
                    }
                }
                p.prefetch_lines = kept;
                if !has_servers {
                    p.prefetch_servers.clear();
                }
            }
            p.prefetch_threads = threads;
            p.prefetch_cache_bytes = cache;
            Ok(p.clone().clamped())
        })
        .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))??;
        Ok(serde_json::to_value(saved).unwrap())
    });

    lp_bus::register("prefs.getHomeSettings", |_ctx, _seq, _a| {
        let c = lp_config::current();
        let p = c.prefs_of();
        let srv = c
            .active_account()
            .map(|a| a.server.clone())
            .unwrap_or_default();
        let mut servers = Vec::new();
        for acc in &c.accounts {
            if acc.is_file_browse() {
                continue;
            }
            servers.push(json!({
                "server": acc.server,
                "name": acc.display_name(),
                "enabled": p.collections_enabled_for(&acc.server),
                "active": acc.server == srv,
            }));
        }
        Ok(json!({
            "server": srv,
            "collections_enabled": srv.is_empty() || p.collections_enabled_for(&srv),
            "servers": servers,
        }))
    });

    lp_bus::register("prefs.setHomeSettings", |_ctx, _seq, a| {
        let st = sub_obj(&a, "settings");
        let Some(on) = st.get("collections_enabled").and_then(Value::as_bool) else {
            return Err(BusError::new(E_INVALID, "缺少 collections_enabled"));
        };
        let saved = lp_config::try_update_prefs(false, |c, p| {
            let Some(active) = c.active_account() else {
                return Err(BusError::new(
                    E_INVALID,
                    "还没有登录的服务器,这个开关没有作用对象",
                ));
            };
            let target = st
                .get("server")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| active.server.clone());
            let known: HashSet<&str> = c.accounts.iter().map(|x| x.server.as_str()).collect();
            if !known.contains(target.as_str()) {
                return Err(BusError::new(
                    E_INVALID,
                    format!("没有这台服务器: {target}"),
                ));
            }
            let mut kept: Vec<String> = p
                .hide_collection_servers
                .iter()
                .filter(|srv| known.contains(srv.as_str()) && srv.as_str() != target.as_str())
                .cloned()
                .collect();
            if !on {
                kept.push(target);
            }
            p.hide_collection_servers = kept;
            Ok(p.clone().clamped())
        })
        .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))??;
        Ok(serde_json::to_value(saved).unwrap())
    });

    lp_bus::register("prefs.getPreloadSettings", |_ctx, _seq, _a| {
        let p = lp_config::current().prefs_of();
        Ok(json!({ "enabled": p.preload_enabled, "head_mb": p.preload_head_mb }))
    });

    lp_bus::register("prefs.setPreloadSettings", |_ctx, _seq, a| {
        let s = sub_obj(&a, "settings");
        let saved = lp_config::try_update_prefs(false, |_, p| {
            let head = int_arg(s, "head_mb", p.preload_head_mb);
            if !(0..=PRELOAD_HEAD_MB_MAX).contains(&head) {
                return Err(BusError::new(
                    E_INVALID,
                    format!(
                        "预热头部量只支持 0~{PRELOAD_HEAD_MB_MAX} MB(再大就不是预热是下载了),实得 {head}"
                    ),
                ));
            }
            if let Some(v) = s.get("enabled").and_then(Value::as_bool) {
                p.preload_enabled = v;
            }
            p.preload_head_mb = head;
            Ok(p.clone().clamped())
        })
        .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))??;
        Ok(serde_json::to_value(saved).unwrap())
    });

    lp_bus::register("prefs.getWritebackSettings", |_ctx, _seq, _a| {
        let p = lp_config::current().prefs_of();
        Ok(json!({
            "enabled": p.cross_server_writeback,
            "range": p.cross_server_writeback_range,
            "include_progress": p.cross_server_writeback_progress,
        }))
    });

    lp_bus::register("prefs.setWritebackSettings", |_ctx, _seq, a| {
        let s = sub_obj(&a, "settings");
        let saved = lp_config::try_update_prefs(false, |_, p| {
            if let Some(r) = s.get("range").and_then(Value::as_str) {
                match r {
                    "all" | "first" | "latest" => p.cross_server_writeback_range = r.to_string(),
                    _ => return Err(BusError::new(E_INVALID, format!("未知的回传范围: {r}"))),
                }
            }
            if let Some(v) = s.get("enabled").and_then(Value::as_bool) {
                p.cross_server_writeback = v;
            }
            if let Some(v) = s.get("include_progress").and_then(Value::as_bool) {
                p.cross_server_writeback_progress = v;
            }
            Ok(p.clone().clamped())
        })
        .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))??;
        Ok(serde_json::to_value(saved).unwrap())
    });

    let ver = version.to_string();
    lp_bus::register("prefs.getUpdateSettings", move |_ctx, _seq, _a| {
        let p = lp_config::current().prefs_of();
        Ok(serde_json::to_value(UpdateSettings {
            channel: p.update_channel,
            auto_check: p.update_auto_check_optin,
            proxy: p.update_proxy,
            proxies: lp_system::update::GITHUB_PROXIES,
            current_version: ver.clone(),
            can_self_update: lp_system::update::can_self_update(),
        })
        .unwrap())
    });

    lp_bus::register("prefs.setUpdateSettings", |_ctx, _seq, a| {
        let saved = lp_config::try_update_prefs(false, |_, p| {
            if let Some(ch) = a.get("channel").and_then(Value::as_str) {
                if ch != "stable" && ch != "prerelease" {
                    return Err(BusError::new(E_INVALID, format!("未知的更新渠道: {ch}")));
                }
                p.update_channel = ch.to_string();
            }
            if let Some(v) = a.get("auto_check").and_then(Value::as_bool) {
                p.update_auto_check_optin = v;
            }
            if let Some(v) = a.get("proxy").and_then(Value::as_str) {
                p.update_proxy = v.trim().trim_end_matches('/').to_string();
            }
            Ok(p.clone().clamped())
        })
        .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))??;
        Ok(serde_json::to_value(saved).unwrap())
    });

    lp_bus::register("prefs.setDetailBlur", |_ctx, _seq, a| {
        let v = int_arg(&a, "value", -1);
        if !(0..=100).contains(&v) {
            return Err(BusError::new(
                E_INVALID,
                format!("模糊强度只支持 0~100,实得 {v}"),
            ));
        }
        let saved = lp_config::update_prefs(false, |p| {
            p.detail_blur = v as i32;
            p.clone().clamped()
        })
        .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))?;
        Ok(serde_json::to_value(saved).unwrap())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai_mask_and_asr_hardware_probe_work() {
        assert_eq!(ai_translate::mask_api_key("sk-1234567890abcdef"), "sk-1****cdef");
        assert_eq!(ai_translate::mask_api_key("short"), "****");
        let hw = asr::probe_hardware(true);
        assert!(matches!(hw.recommended_mode.as_str(), "cpu" | "gpu" | "both"));
        assert_eq!(asr::list_model_infos().len(), 3);
    }
}
