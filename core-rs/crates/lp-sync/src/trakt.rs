//! Trakt 设备码登录、令牌刷新与放送表（对齐 core/sync/trakt.go & sync.go）。

use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::calendar::{CalendarEntry, date_str_days_ago, now_ms};

const OBF_PASSPHRASE: &[u8] = b"LinPlayer::oauth::keystream::v1";

const TRAKT_ID_CIPHER: &[u8] = &[
    94, 64, 7, 107, 88, 45, 161, 24, 109, 207, 251, 44, 74, 86, 128, 57, 28, 25, 181, 219, 228,
    246, 2, 118, 33, 9, 178, 128, 140, 203, 179, 119, 12, 30, 3, 103, 92, 36, 250, 79, 111, 206,
    250, 40, 27, 0, 140, 56, 26, 76, 182, 143, 229, 240, 82, 115, 44, 95, 184, 208, 142, 157, 230,
    39,
];

const BANGUMI_ID_CIPHER: &[u8] = &[
    8, 31, 88, 107, 89, 35, 247, 29, 50, 150, 245, 40, 76, 85, 220, 59, 28, 72, 179, 139,
];

fn reveal(cipher: &[u8]) -> String {
    let key = Sha256::digest(OBF_PASSPHRASE);
    let bytes: Vec<u8> = cipher
        .iter()
        .enumerate()
        .map(|(i, &b)| b ^ key[i % key.len()])
        .collect();
    String::from_utf8(bytes).unwrap_or_default()
}

pub fn trakt_client_id() -> String {
    reveal(TRAKT_ID_CIPHER)
}

pub fn bangumi_app_id() -> String {
    reveal(BANGUMI_ID_CIPHER)
}

pub fn trakt_api_base() -> String {
    std::env::var("LP_TRAKT_API")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "https://api.trakt.tv".into())
}

pub fn proxy_base() -> String {
    option_env!("LP_SYNC_PROXY_BASE")
        .unwrap_or("")
        .trim()
        .trim_end_matches('/')
        .to_string()
}

pub fn proxy_key() -> String {
    option_env!("LP_SYNC_PROXY_KEY")
        .unwrap_or("")
        .trim()
        .to_string()
}

pub fn use_proxy() -> bool {
    !proxy_base().is_empty()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    #[serde(default)]
    pub service: String,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at: Option<i64>,
    pub username: Option<String>,
    pub user_id: Option<String>,
}

impl Account {
    pub fn is_expired(&self, now_millis: i64) -> bool {
        self.expires_at
            .map(|exp| now_millis > exp - 60_000)
            .unwrap_or(false)
    }
}

pub fn load_account(service: &str) -> Option<Account> {
    let c = lp_config::current();
    let raw = match service {
        "trakt" => c.sync_trakt,
        "bangumi" => c.sync_bangumi,
        _ => None,
    }?;
    let mut a: Account = serde_json::from_value(raw).ok()?;
    if a.access_token.is_empty() {
        return None;
    }
    a.service = service.to_string();
    Some(a)
}

pub fn save_account(service: &str, acc: Option<&Account>) -> Result<(), String> {
    let val = match acc {
        Some(a) => Some(serde_json::to_value(a).map_err(|e| e.to_string())?),
        None => None,
    };
    lp_config::update(|c| match service {
        "trakt" => c.sync_trakt = val,
        "bangumi" => c.sync_bangumi = val,
        _ => {}
    })
    .map_err(|e| e.to_string())
}

pub fn post_proxy(path: &str, body: Option<&Value>) -> Result<(u16, Vec<u8>), String> {
    if !use_proxy() {
        return Err("这个构建没有配同步服务(需要在构建环境里提供 LP_SYNC_PROXY_BASE)".into());
    }
    let url = format!("{}{path}", proxy_base());
    let payload = match body {
        Some(v) => serde_json::to_vec(v).map_err(|e| e.to_string())?,
        None => Vec::new(),
    };
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let pk = proxy_key();
    if !pk.is_empty() {
        if let Ok(v) = HeaderValue::from_str(&pk) {
            headers.insert(HeaderName::from_static("x-linplayer-key"), v);
        }
    }
    let client = lp_httpx::client_for_url(lp_httpx::Lane::Api, &url);
    lp_httpx::runtime().block_on(async {
        let resp = client
            .post(&url)
            .headers(headers)
            .body(payload)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        let bytes = resp.bytes().await.unwrap_or_default();
        let capped = if bytes.len() > (4 << 20) {
            bytes[..(4 << 20)].to_vec()
        } else {
            bytes.to_vec()
        };
        Ok((status, capped))
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct TraktDeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_url: String,
    pub interval: i64,
    pub expires_in: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TraktPollResult {
    pub state: String,
    pub account: Option<Account>,
}

pub fn jstr(m: &Map<String, Value>, k: &str) -> String {
    m.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn jint(m: &Map<String, Value>, k: &str, def: i64) -> i64 {
    m.get(k)
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .unwrap_or(def)
}

pub fn trakt_request_device_code() -> Result<TraktDeviceCode, String> {
    let (code, b) = post_proxy("/trakt/device", None)?;
    if !(200..300).contains(&code) {
        return Err(format!("Trakt 申请设备码失败: HTTP {code}"));
    }
    let j: Map<String, Value> =
        serde_json::from_slice(&b).map_err(|_| "Trakt 返回的不是 JSON".to_string())?;
    Ok(TraktDeviceCode {
        device_code: jstr(&j, "device_code"),
        user_code: jstr(&j, "user_code"),
        verification_url: jstr(&j, "verification_url"),
        interval: jint(&j, "interval", 5),
        expires_in: jint(&j, "expires_in", 600),
    })
}

pub fn trakt_poll_once(device_code: &str) -> TraktPollResult {
    let none = |s: &str| TraktPollResult {
        state: s.to_string(),
        account: None,
    };
    let Ok((code, b)) = post_proxy("/trakt/token", Some(&json!({"device_code": device_code})))
    else {
        return none("error");
    };
    match code {
        200 => match serde_json::from_slice::<Map<String, Value>>(&b) {
            Ok(tok) => TraktPollResult {
                state: "authorized".into(),
                account: Some(trakt_account_from_token(&tok, None)),
            },
            Err(_) => none("error"),
        },
        400 => none("pending"),
        429 => none("slowDown"),
        404 | 410 | 409 => none("expired"),
        418 => none("denied"),
        _ => none("error"),
    }
}

pub fn trakt_refresh(a: &Account) -> Option<Account> {
    let rt = a.refresh_token.as_deref().filter(|s| !s.is_empty())?;
    let (code, b) = post_proxy("/trakt/refresh", Some(&json!({"refresh_token": rt}))).ok()?;
    if !(200..300).contains(&code) {
        return None;
    }
    let tok: Map<String, Value> = serde_json::from_slice(&b).ok()?;
    Some(trakt_account_from_token(&tok, Some(a)))
}

pub fn trakt_ensure_valid(a: &Account) -> Option<Account> {
    if !a.is_expired(now_ms()) {
        return Some(a.clone());
    }
    let fresh = trakt_refresh(a)?;
    let _ = save_account("trakt", Some(&fresh));
    Some(fresh)
}

fn trakt_me(access: &str) -> String {
    if access.is_empty() {
        return String::new();
    }
    let auth = format!("Bearer {access}");
    let cid = trakt_client_id();
    let url = format!("{}/users/me", trakt_api_base());
    let Ok((b, code)) = lp_httpx::get_json_blocking(
        lp_httpx::Lane::Api,
        &url,
        &[
            ("Authorization", auth.as_str()),
            ("trakt-api-version", "2"),
            ("trakt-api-key", cid.as_str()),
        ],
    ) else {
        return String::new();
    };
    if code != 200 {
        return String::new();
    }
    serde_json::from_slice::<Map<String, Value>>(&b)
        .ok()
        .map(|j| jstr(&j, "username"))
        .unwrap_or_default()
}

fn trakt_account_from_token(tok: &Map<String, Value>, fallback: Option<&Account>) -> Account {
    let mut access = jstr(tok, "access_token");
    if access.is_empty() {
        if let Some(fb) = fallback {
            access = fb.access_token.clone();
        }
    }
    let refresh_token = {
        let rt = jstr(tok, "refresh_token");
        if !rt.is_empty() {
            Some(rt)
        } else {
            fallback.and_then(|fb| fb.refresh_token.clone())
        }
    };
    let created = tok.get("created_at").and_then(Value::as_f64);
    let expires_in = tok.get("expires_in").and_then(Value::as_f64);
    let expires_at = match (created, expires_in) {
        (Some(c), Some(e)) => Some(((c + e) as i64) * 1000),
        (None, Some(e)) => Some(now_ms() + (e as i64) * 1000),
        _ => fallback.and_then(|fb| fb.expires_at),
    };
    let u = trakt_me(&access);
    let username = if !u.is_empty() {
        Some(u)
    } else {
        fallback.and_then(|fb| fb.username.clone())
    };
    Account {
        service: "trakt".into(),
        access_token: access,
        refresh_token,
        expires_at,
        username,
        user_id: None,
    }
}

pub fn trakt_calendar(
    a: &Account,
    start_offset_days: i64,
    days: i64,
    only_mine: bool,
) -> Vec<CalendarEntry> {
    let mut out = Vec::new();
    let Some(valid) = trakt_ensure_valid(a) else {
        return out;
    };
    const ALL_CAP: usize = 200;
    let scope = if only_mine { "my" } else { "all" };
    let url = format!(
        "{}/calendars/{scope}/shows/{}/{days}",
        trakt_api_base(),
        date_str_days_ago(start_offset_days)
    );
    let auth = format!("Bearer {}", valid.access_token);
    let cid = trakt_client_id();
    let Ok((b, code)) = lp_httpx::get_json_blocking(
        lp_httpx::Lane::Api,
        &url,
        &[
            ("Authorization", auth.as_str()),
            ("trakt-api-version", "2"),
            ("trakt-api-key", cid.as_str()),
        ],
    ) else {
        return out;
    };
    if !(200..300).contains(&code) {
        return out;
    }
    let Ok(list) = serde_json::from_slice::<Vec<Map<String, Value>>>(&b) else {
        return out;
    };
    for raw in list {
        if !only_mine && out.len() >= ALL_CAP {
            break;
        }
        let Some(show) = raw.get("show").and_then(Value::as_object) else {
            continue;
        };
        let title = {
            let t = jstr(show, "title");
            if t.is_empty() { "未知剧集".into() } else { t }
        };
        let tmdb_id = show
            .get("ids")
            .and_then(Value::as_object)
            .and_then(|ids| ids.get("tmdb"))
            .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)));
        let air_date = {
            let ad = jstr(&raw, "first_aired");
            if ad.is_empty() { None } else { Some(ad) }
        };
        let mut season = None;
        let mut episode = None;
        let mut subtitle = None;
        if let Some(ep) = raw.get("episode").and_then(Value::as_object) {
            let mut parts = Vec::new();
            let s_opt = ep
                .get("season")
                .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)));
            let n_opt = ep
                .get("number")
                .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)));
            if let (Some(s), Some(n)) = (s_opt, n_opt) {
                parts.push(format!("S{s:02}E{n:02}"));
                season = Some(s as i32);
                episode = Some(n as i32);
            }
            let et = jstr(ep, "title");
            if !et.is_empty() {
                parts.push(et);
            }
            if !parts.is_empty() {
                subtitle = Some(parts.join(" · "));
            }
        }
        out.push(CalendarEntry {
            title,
            subtitle,
            air_date,
            weekday: None,
            broadcast_at: None,
            image_url: None,
            tmdb_id,
            rating: None,
            summary: None,
            bangumi_id: None,
            source: "trakt".into(),
            season,
            episode,
        });
    }
    out
}
