//! Emby HTTP 客户端核心：认证、限流执行、收藏/已看/管理员动作与外部 ID 缓存。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::httperr::EmbyError;
use crate::ratelimit::{acquire_gate, rate_limit_err};
use crate::types::{Counts, Item, ItemsResponse, Page, RawItem, Session, from_raw};

pub const CLIENT_NAME: &str = "LinPlayer";
pub const HISTORY_FIELDS: &str = "ProviderIds,PresentationUniqueKey,Path,SeriesId";
pub const CARD_FIELDS: &str = "PrimaryImageAspectRatio,Genres,ProductionYear,CommunityRating";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
    pub id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LoginResult {
    pub server: String,
    pub token: String,
    pub user_id: String,
    pub user_name: String,
    pub primary_image_tag: Option<String>,
}

fn device_name() -> String {
    for k in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(v) = std::env::var(k) {
            if !v.trim().is_empty() {
                return lp_httpx::encode_header_param(&v, "PC");
            }
        }
    }
    "PC".to_string()
}

pub fn norm_server(server: &str) -> Result<String, EmbyError> {
    lp_account::emby_lite::norm_server(server).map_err(EmbyError::Other)
}

pub fn url_enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

pub fn provider_of(ids: &HashMap<String, String>, name: &str) -> String {
    for (k, v) in ids {
        if k.eq_ignore_ascii_case(name) {
            return v.trim().to_string();
        }
    }
    String::new()
}

pub fn is_anime_genres(genres: &[String]) -> bool {
    genres.iter().any(|g| {
        matches!(
            g.trim().to_ascii_lowercase().as_str(),
            "animation" | "anime" | "动画" | "動畫" | "动漫" | "動漫" | "番剧"
        )
    })
}

pub(crate) fn has_anime_provider(ids: &HashMap<String, String>) -> bool {
    !provider_of(ids, "MyAnimeList").is_empty()
        || !provider_of(ids, "Mal").is_empty()
        || !provider_of(ids, "Bangumi").is_empty()
        || !provider_of(ids, "Bgm").is_empty()
        || !provider_of(ids, "AniList").is_empty()
}

pub(crate) struct ProvCache {
    pub prov: HashMap<String, HashMap<String, String>>,
    pub anime: HashMap<String, bool>,
}

pub(crate) static PROV_CACHE: OnceLock<Mutex<ProvCache>> = OnceLock::new();

pub(crate) fn prov_cache() -> &'static Mutex<ProvCache> {
    PROV_CACHE.get_or_init(|| {
        Mutex::new(ProvCache {
            prov: HashMap::new(),
            anime: HashMap::new(),
        })
    })
}

#[derive(Clone)]
pub struct EmbyClient {
    pub version: String,
}

static SHARED: OnceLock<EmbyClient> = OnceLock::new();

pub fn init_shared(version: &str) -> EmbyClient {
    SHARED
        .get_or_init(|| EmbyClient::new(version))
        .clone()
}

pub fn shared() -> EmbyClient {
    SHARED
        .get()
        .cloned()
        .unwrap_or_else(|| EmbyClient::new("dev"))
}

impl EmbyClient {
    pub fn new(version: impl Into<String>) -> Self {
        Self {
            version: version.into(),
        }
    }

    pub fn ua(&self) -> String {
        format!("{CLIENT_NAME}/{}", self.version)
    }

    pub fn auth_header(&self, device_id: &str) -> String {
        let dev = device_name();
        let did = lp_httpx::encode_header_param(device_id, "linplayer");
        let ver = lp_httpx::encode_header_param(&self.version, "0.0.0");
        format!(
            r#"MediaBrowser Client="{CLIENT_NAME}", Device="{dev}", DeviceId="{did}", Version="{ver}""#
        )
    }

    pub fn auth_header_with_token(&self, device_id: &str, token: &str) -> String {
        let base = self.auth_header(device_id);
        let tok = lp_httpx::encode_header_param(token, "");
        if tok.is_empty() {
            base
        } else {
            format!(r#"{base}, Token="{tok}""#)
        }
    }

    pub(crate) fn send_request(
        &self,
        method: Method,
        url: &str,
        server: &str,
        token: Option<&str>,
        auth: Option<&str>,
        json_body: Option<Vec<u8>>,
        timeout: Duration,
    ) -> Result<(u16, Vec<u8>), EmbyError> {
        let client = lp_httpx::client_for_url(lp_httpx::Lane::Emby, url);
        let ua = self.ua();
        let url_s = url.to_string();
        let srv_s = if server.is_empty() {
            url_s.clone()
        } else {
            server.to_string()
        };
        let tok_s = token.map(ToString::to_string);
        let auth_s = auth.map(ToString::to_string);

        lp_httpx::runtime().block_on(async move {
            let _permit = acquire_gate(&srv_s).await?;
            let needs_empty_len = matches!(method, Method::POST | Method::PUT);
            let mut req = client.request(method, &url_s).timeout(timeout).header("User-Agent", ua);
            if let Some(t) = tok_s {
                if !t.is_empty() {
                    req = req.header("X-Emby-Token", t);
                }
            }
            if let Some(a) = auth_s {
                req = req.header("X-Emby-Authorization", a);
            }
            if let Some(b) = json_body {
                req = req.header("Content-Type", "application/json").body(b);
            } else if needs_empty_len {
                req = req.header("Content-Length", "0");
            }
            let resp = req
                .send()
                .await
                .map_err(|e| EmbyError::Network(format!("网络错误: {e}")))?;
            let status = resp.status().as_u16();
            if status == 429 {
                let ra = resp
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                let _ = resp.bytes().await;
                return Err(rate_limit_err(&srv_s, &ra));
            }
            lp_httpx::cooldown::reset_cooldown_streak(&srv_s);
            let bytes = resp
                .bytes()
                .await
                .map_err(|e| EmbyError::Network(format!("网络错误: {e}")))?
                .to_vec();
            Ok((status, bytes))
        })
    }

    pub(crate) fn get_bytes(&self, s: &Session, url: &str) -> Result<Vec<u8>, EmbyError> {
        let (status, bytes) = self.send_request(
            Method::GET,
            url,
            &s.server,
            Some(&s.token),
            None,
            None,
            Duration::from_secs(30),
        )?;
        if !(200..300).contains(&status) {
            return Err(EmbyError::status_err(status, "取数据"));
        }
        Ok(bytes)
    }

    pub(crate) fn fetch_page(&self, s: &Session, url: &str) -> Result<Page, EmbyError> {
        let b = self.get_bytes(s, url)?;
        let data: ItemsResponse =
            serde_json::from_slice(&b).map_err(|e| EmbyError::Parse(format!("解析失败: {e}")))?;
        let items: Vec<Item> = data.items.into_iter().map(from_raw).collect();
        let total = data.total_record_count.unwrap_or(items.len() as i64);
        Ok(Page { items, total })
    }

    pub(crate) fn fetch_items(&self, s: &Session, url: &str) -> Result<Vec<Item>, EmbyError> {
        let p = self.fetch_page(s, url)?;
        Ok(filter_blocked(p.items))
    }

    pub fn probe_server(&self, server: &str, timeout: Duration) -> Result<ServerInfo, EmbyError> {
        let base = norm_server(server)?;
        let url = format!("{base}/System/Info/Public");
        let auth = self.auth_header("linplayer-probe");
        let (status, b) = self.send_request(
            Method::GET,
            &url,
            &base,
            None,
            Some(&auth),
            None,
            timeout,
        )?;
        if !(200..300).contains(&status) {
            return Err(EmbyError::status_err(status, "请求"));
        }
        let j: Value =
            serde_json::from_slice(&b).map_err(|e| EmbyError::Parse(format!("解析失败: {e}")))?;
        Ok(ServerInfo {
            name: j["ServerName"].as_str().unwrap_or_default().to_string(),
            version: j["Version"].as_str().unwrap_or_default().to_string(),
            id: j["Id"].as_str().unwrap_or_default().to_string(),
        })
    }

    pub fn login(
        &self,
        server: &str,
        username: &str,
        password: &str,
        device_id: &str,
    ) -> Result<(Session, LoginResult), EmbyError> {
        let base = norm_server(server)?;
        let url = format!("{base}/Users/AuthenticateByName");
        let auth = self.auth_header(device_id);
        let body = serde_json::to_vec(&json!({ "Username": username, "Pw": password }))
            .map_err(|e| EmbyError::Other(e.to_string()))?;
        let (status, b) = self.send_request(
            Method::POST,
            &url,
            &base,
            None,
            Some(&auth),
            Some(body),
            Duration::from_secs(20),
        )?;
        if !(200..300).contains(&status) {
            return Err(EmbyError::status_err(status, "登录"));
        }
        #[derive(Deserialize)]
        struct AuthResp {
            #[serde(rename = "AccessToken", default, deserialize_with = "lp_config::de_null_default")]
            access_token: String,
            #[serde(rename = "User", default, deserialize_with = "lp_config::de_null_default")]
            user: AuthUser,
        }
        #[derive(Deserialize, Default)]
        struct AuthUser {
            #[serde(rename = "Id", default, deserialize_with = "lp_config::de_null_default")]
            id: String,
            #[serde(rename = "Name", default, deserialize_with = "lp_config::de_null_default")]
            name: String,
            #[serde(rename = "PrimaryImageTag", default)]
            primary_image_tag: Option<String>,
        }
        let r: AuthResp =
            serde_json::from_slice(&b).map_err(|e| EmbyError::Parse(format!("解析失败: {e}")))?;
        let sess = Session {
            server: base.clone(),
            token: r.access_token.clone(),
            user_id: r.user.id.clone(),
            device_id: device_id.to_string(),
            source_kind: "emby".into(),
        };
        let lr = LoginResult {
            server: base,
            token: r.access_token,
            user_id: r.user.id,
            user_name: r.user.name,
            primary_image_tag: r.user.primary_image_tag,
        };
        Ok((sess, lr))
    }

    pub fn logout(&self, s: &Session) -> Result<(), EmbyError> {
        let url = format!("{}/Sessions/Logout", s.server);
        let auth = self.auth_header(&s.device_id);
        let (status, _) = self.send_request(
            Method::POST,
            &url,
            &s.server,
            Some(&s.token),
            Some(&auth),
            None,
            Duration::from_secs(10),
        )?;
        if !(200..300).contains(&status) {
            return Err(EmbyError::status_err(status, "登出"));
        }
        Ok(())
    }

    fn toggle(&self, s: &Session, url: &str, on: bool) -> Result<(), EmbyError> {
        let method = if on { Method::POST } else { Method::DELETE };
        let auth = self.auth_header_with_token(&s.device_id, &s.token);
        let (status, body) = self.send_request(
            method,
            url,
            &s.server,
            Some(&s.token),
            Some(&auth),
            None,
            Duration::from_secs(15),
        )?;
        if !(200..300).contains(&status) {
            if let Some(detail) = summarize_error_body(&body) {
                lp_bus::logf(
                    "warn",
                    &format!("emby toggle HTTP {status} ({url}): {detail}"),
                );
                return Err(EmbyError::status_msg(
                    status,
                    "请求",
                    format!("请求失败:服务器返回 HTTP {status}（{detail}）"),
                ));
            }
            return Err(EmbyError::status_err(status, "请求"));
        }
        Ok(())
    }

    pub fn set_favorite(&self, s: &Session, item_id: &str, fav: bool) -> Result<(), EmbyError> {
        let u = format!(
            "{}/Users/{}/FavoriteItems/{}",
            s.server,
            url_enc(&s.user_id),
            url_enc(item_id)
        );
        self.toggle(s, &u, fav)
    }

    pub fn set_played(&self, s: &Session, item_id: &str, played: bool) -> Result<(), EmbyError> {
        let u = format!(
            "{}/Users/{}/PlayedItems/{}",
            s.server,
            url_enc(&s.user_id),
            url_enc(item_id)
        );
        let res = self.toggle(s, &u, played);
        if res.is_ok() {
            crate::zspace::invalidate_resume(s);
        }
        res
    }

    pub fn hide_resume(&self, s: &Session, item_id: &str, hide: bool) -> Result<(), EmbyError> {
        let u = format!(
            "{}/Users/{}/Items/{}/HideFromResume?Hide={hide}",
            s.server,
            url_enc(&s.user_id),
            url_enc(item_id)
        );
        let res = self.post_plain(s, &u);
        if res.is_ok() {
            crate::zspace::invalidate_resume(s);
        }
        res
    }

    pub fn is_admin(&self, s: &Session) -> Result<bool, EmbyError> {
        let u = format!("{}/Users/{}", s.server, url_enc(&s.user_id));
        let b = self.get_bytes(s, &u)?;
        let j: Value =
            serde_json::from_slice(&b).map_err(|e| EmbyError::Parse(format!("解析失败: {e}")))?;
        Ok(j["Policy"]["IsAdministrator"].as_bool().unwrap_or(false))
    }

    pub fn permissions(&self, s: &Session) -> Result<Value, EmbyError> {
        let u = format!("{}/Users/{}", s.server, url_enc(&s.user_id));
        let b = self.get_bytes(s, &u)?;
        let j: Value =
            serde_json::from_slice(&b).map_err(|e| EmbyError::Parse(format!("解析失败: {e}")))?;
        Ok(json!({
            "is_admin": j["Policy"]["IsAdministrator"].as_bool().unwrap_or(false),
            "can_download": j["Policy"]["EnableContentDownloading"].as_bool().unwrap_or(false),
        }))
    }

    pub fn refresh_item(&self, s: &Session, item_id: &str, full: bool) -> Result<(), EmbyError> {
        let mode = if full { "FullRefresh" } else { "Default" };
        let u = format!(
            "{}/Items/{}/Refresh?Recursive=true&MetadataRefreshMode={mode}&ImageRefreshMode={mode}&ReplaceAllMetadata={full}&ReplaceAllImages=false",
            s.server,
            url_enc(item_id)
        );
        let res = self.post_admin(s, &u);
        crate::zspace::invalidate_all_for_server(&s.server);
        res
    }

    pub fn scan_all_libraries(&self, s: &Session) -> Result<(), EmbyError> {
        let u = format!("{}/Library/Refresh", s.server);
        let res = self.post_admin(s, &u);
        crate::zspace::invalidate_all_for_server(&s.server);
        res
    }

    fn post_admin(&self, s: &Session, url: &str) -> Result<(), EmbyError> {
        match self.post_plain(s, url) {
            Err(EmbyError::Forbidden(_)) => {
                Err(EmbyError::Forbidden("服务器拒绝:当前账号没有管理员权限".into()))
            }
            other => other,
        }
    }

    fn post_plain(&self, s: &Session, url: &str) -> Result<(), EmbyError> {
        let client = lp_httpx::client_for_url(lp_httpx::Lane::Emby, url);
        let ua = self.ua();
        let auth = self.auth_header_with_token(&s.device_id, &s.token);
        let u = url.to_string();
        let srv = s.server.clone();
        let tok = s.token.clone();
        lp_httpx::runtime().block_on(async move {
            let _permit = acquire_gate(&srv).await?;
            let resp = client
                .post(&u)
                .timeout(Duration::from_secs(20))
                .header("X-Emby-Token", tok)
                .header("X-Emby-Authorization", auth)
                .header("Content-Length", "0")
                .header("User-Agent", ua)
                .send()
                .await
                .map_err(|e| EmbyError::Network(format!("网络错误: {e}")))?;
            let status = resp.status().as_u16();
            if status == 429 {
                let ra = resp
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                let _ = resp.bytes().await;
                return Err(rate_limit_err(&srv, &ra));
            }
            lp_httpx::cooldown::reset_cooldown_streak(&srv);
            let body = resp.bytes().await.unwrap_or_default();
            if status == 403 {
                return Err(EmbyError::Forbidden("服务器拒绝了这次操作(HTTP 403)".into()));
            }
            if !(200..300).contains(&status) {
                if let Some(detail) = summarize_error_body(&body) {
                    lp_bus::logf("warn", &format!("emby post HTTP {status} ({u}): {detail}"));
                    return Err(EmbyError::status_msg(
                        status,
                        "请求",
                        format!("请求失败:服务器返回 HTTP {status}（{detail}）"),
                    ));
                }
                return Err(EmbyError::status_err(status, "请求"));
            }
            Ok(())
        })
    }

    pub fn counts_of(&self, s: &Session) -> Result<Counts, EmbyError> {
        let u = format!("{}/Items/Counts?UserId={}", s.server, url_enc(&s.user_id));
        let b = self.get_bytes(s, &u)?;
        let j: Value =
            serde_json::from_slice(&b).map_err(|e| EmbyError::Parse(format!("解析失败: {e}")))?;
        let n = |k: &str| j[k].as_u64().unwrap_or(0);
        let mut counts = Counts {
            movie: n("MovieCount"),
            series: n("SeriesCount"),
            episode: n("EpisodeCount"),
            boxset: n("BoxSetCount"),
        };
        crate::zspace::enrich_counts(self, s, &mut counts);
        Ok(counts)
    }

    pub fn item_for_history(&self, s: &Session, item_id: &str) -> Result<Item, EmbyError> {
        let u = format!(
            "{}/Users/{}/Items/{}?Fields=Genres,ProductionYear,CommunityRating,{HISTORY_FIELDS}",
            s.server,
            url_enc(&s.user_id),
            url_enc(item_id)
        );
        let b = self.get_bytes(s, &u)?;
        let raw: RawItem =
            serde_json::from_slice(&b).map_err(|e| EmbyError::Parse(format!("解析失败: {e}")))?;
        Ok(from_raw(raw))
    }

    pub fn series_providers(&self, s: &Session, series_id: &str) -> HashMap<String, String> {
        if series_id.is_empty() {
            return HashMap::new();
        }
        let key = format!("{}|{series_id}", s.server);
        {
            let g = prov_cache().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(v) = g.prov.get(&key) {
                return v.clone();
            }
        }
        let Ok(it) = self.item_for_history(s, series_id) else {
            return HashMap::new();
        };
        let found = it.provider_ids;
        let is_anime = is_anime_genres(&it.genres) || has_anime_provider(&found);
        let mut g = prov_cache().lock().unwrap_or_else(|e| e.into_inner());
        if g.prov.len() >= 2048 {
            let drop_keys: Vec<String> = g.prov.keys().take(512).cloned().collect();
            for k in drop_keys {
                g.prov.remove(&k);
                g.anime.remove(&k);
            }
        }
        g.prov.insert(key.clone(), found.clone());
        g.anime.insert(key, is_anime);
        found
    }

    pub fn series_is_anime(&self, s: &Session, series_id: &str) -> bool {
        if series_id.is_empty() {
            return false;
        }
        let key = format!("{}|{series_id}", s.server);
        if let Some(&v) = prov_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .anime
            .get(&key)
        {
            return v;
        }
        let ids = self.series_providers(s, series_id);
        if let Some(&v) = prov_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .anime
            .get(&key)
        {
            return v;
        }
        has_anime_provider(&ids)
    }

    pub fn series_tmdb_id(&self, s: &Session, series_id: &str) -> Option<String> {
        let t = provider_of(&self.series_providers(s, series_id), "Tmdb");
        if t.is_empty() { None } else { Some(t) }
    }
}

pub(crate) fn filter_blocked(items: Vec<Item>) -> Vec<Item> {
    if lp_blocklist::list().is_empty() {
        return items;
    }
    items
        .into_iter()
        .filter(|it| !lp_blocklist::is_blocked(it))
        .collect()
}

/// 从服务端非 2xx 响应体中提取精简纯文本错误摘要（避免大段 HTML 撑爆 Toast，且按字符安全截断）。
pub(crate) fn summarize_error_body(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    let text = String::from_utf8_lossy(bytes);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let extracted: String = if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        let from_field = ["Message", "message", "error", "detail", "Error", "Detail"]
            .iter()
            .find_map(|k| {
                v.get(*k).and_then(|val| {
                    val.as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .or_else(|| {
                            val.get("message")
                                .or_else(|| val.get("Message"))
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToString::to_string)
                        })
                })
            });
        from_field.unwrap_or_else(|| trimmed.to_string())
    } else if trimmed.contains('<') && trimmed.contains('>') {
        let low = trimmed.to_ascii_lowercase();
        if let (Some(a), Some(b)) = (low.find("<title>"), low.find("</title>")) {
            let start = a + "<title>".len();
            if b > start {
                trimmed[start..b].trim().to_string()
            } else {
                String::new()
            }
        } else {
            // 剥离简单标签
            let mut out = String::new();
            let mut in_tag = false;
            for ch in trimmed.chars() {
                match ch {
                    '<' => in_tag = true,
                    '>' => {
                        in_tag = false;
                        out.push(' ');
                    }
                    _ if !in_tag => out.push(ch),
                    _ => {}
                }
            }
            out
        }
    } else {
        trimmed.to_string()
    };

    let collapsed = extracted.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let truncated: String = collapsed.chars().take(120).collect();
    if collapsed.chars().count() > 120 {
        Some(format!("{truncated}…"))
    } else {
        Some(truncated)
    }
}

#[cfg(test)]
mod client_tests {
    use super::*;

    #[test]
    fn auth_header_with_token_appends_encoded_token() {
        let c = EmbyClient::new("2.2.1");
        let hdr = c.auth_header_with_token("dev-1", "tok_abc");
        assert!(hdr.contains(r#"Client="LinPlayer""#));
        assert!(hdr.contains(r#"DeviceId="dev-1""#));
        assert!(hdr.contains(r#"Token="tok_abc""#));
        let no_tok = c.auth_header_with_token("dev-1", "");
        assert!(!no_tok.contains("Token="));
    }

    #[test]
    fn summarize_error_body_handles_json_html_and_unicode() {
        let j = br#"{"Message":"Object reference not set to an instance of an object."}"#;
        assert_eq!(
            summarize_error_body(j).as_deref(),
            Some("Object reference not set to an instance of an object.")
        );
        let html = b"<html><head><title>500 Internal Server Error</title></head><body>oops</body></html>";
        assert_eq!(
            summarize_error_body(html).as_deref(),
            Some("500 Internal Server Error")
        );
        let long_cn = "错误详情".repeat(50);
        let s = summarize_error_body(long_cn.as_bytes()).unwrap();
        assert!(s.ends_with('…'));
        assert_eq!(s.chars().count(), 121);
    }
}
