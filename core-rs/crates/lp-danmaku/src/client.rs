//! 弹幕源 HTTP 请求层：签名、时钟偏差自动校准、鉴权推导与五个端点（对齐 core/danmaku/client.go & sign.go）。

use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::types::{Anime, AuthType, Comment, Episode, MatchItem, MatchResult, SourceConfig};

pub const OFFICIAL_BASE: &str = "https://api.dandanplay.net";

static CLOCK_OFFSET_SEC: AtomicI64 = AtomicI64::new(0);

pub fn signature(app_id: &str, path: &str, ts: i64, secret: &str) -> String {
    let mut h = Sha256::new();
    h.update(format!("{app_id}{ts}{path}{secret}").as_bytes());
    STANDARD.encode(h.finalize())
}

fn now_unix_sec() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn calibrate_clock_from_header(date_header: &str) -> bool {
    let trimmed = date_header.trim();
    if trimmed.is_empty() {
        return false;
    }
    let Ok(srv) = httpdate::parse_http_date(trimmed) else {
        return false;
    };
    let srv_sec = srv
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let diff = srv_sec - now_unix_sec();
    let prev = CLOCK_OFFSET_SEC.load(Ordering::Relaxed);
    if (-30..=30).contains(&diff) {
        if prev != 0 {
            CLOCK_OFFSET_SEC.store(0, Ordering::Relaxed);
            return true;
        }
        return false;
    }
    let delta = diff - prev;
    if !(-15..=15).contains(&delta) {
        CLOCK_OFFSET_SEC.store(diff, Ordering::Relaxed);
        return true;
    }
    false
}

pub fn derive_auth(api_url: &str) -> (String, AuthType, String) {
    let raw = api_url.trim();
    let (path_part, query) = match raw.find('?') {
        Some(i) => (&raw[..i], &raw[i + 1..]),
        None => (raw, ""),
    };
    let clean_path = path_part.trim_end_matches('/').to_string();
    for kv in query.split('&') {
        let Some((k, v)) = kv.split_once('=') else {
            continue;
        };
        let kl = k.trim().to_ascii_lowercase();
        let vt = v.trim();
        if matches!(kl.as_str(), "token" | "api_key" | "apikey") && !vt.is_empty() {
            return (clean_path, AuthType::QueryToken, vt.to_string());
        }
    }
    (clean_path, AuthType::None, String::new())
}

fn path_escape(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

fn build_query(pairs: &[(String, String)]) -> String {
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        ser.append_pair(k, v);
    }
    ser.finish()
}

fn api_error(v: &Map<String, Value>) -> Result<(), String> {
    let code = v
        .get("errorCode")
        .and_then(|x| x.as_i64().or_else(|| x.as_f64().map(|f| f as i64)))
        .unwrap_or(0);
    if code == 0 {
        return Ok(());
    }
    let msg = v
        .get("errorMessage")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if msg.is_empty() {
        Err(format!("弹幕接口错误 {code}"))
    } else {
        Err(format!("{msg}(错误码 {code})"))
    }
}

pub fn jstr(m: &Map<String, Value>, k: &str) -> String {
    m.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

pub fn id_str(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n
            .as_i64()
            .map(|x| x.to_string())
            .or_else(|| n.as_f64().map(|f| (f as i64).to_string()))
            .unwrap_or_default(),
        _ => String::new(),
    }
}

pub fn parse_comment(d: &Map<String, Value>, source: &str) -> Comment {
    let p_raw = jstr(d, "p");
    let p: Vec<&str> = p_raw.split(',').collect();
    let get = |i: usize| p.get(i).copied().unwrap_or("");
    let time = get(0).parse::<f64>().unwrap_or(0.0);
    let mode = get(1).parse::<i32>().unwrap_or(1);
    let color = get(2).parse::<i32>().unwrap_or(16_777_215);
    let user_id = {
        let u = get(3);
        if u.is_empty() { None } else { Some(u.to_string()) }
    };
    let cid = {
        let s = id_str(d.get("cid"));
        if s.is_empty() { None } else { Some(s) }
    };
    Comment {
        time,
        text: jstr(d, "m"),
        mode,
        color,
        source: source.to_string(),
        cid,
        user_id,
        count: 1,
    }
}

fn parse_comments(raw: Option<&Value>, source: &str) -> Vec<Comment> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(Value::as_object)
        .map(|m| parse_comment(m, source))
        .collect()
}

fn parse_anime(a: &Map<String, Value>) -> Anime {
    let opt_str = |k: &str| {
        let s = jstr(a, k);
        if s.is_empty() { None } else { Some(s) }
    };
    let opt_i64 = |k: &str| {
        a.get(k)
            .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
    };
    let episodes = a
        .get("episodes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_object)
                .map(|m| {
                    let ep_no = jstr(m, "episodeNumber");
                    Episode {
                        episode_id: id_str(m.get("episodeId")),
                        episode_title: jstr(m, "episodeTitle"),
                        episode_number: if ep_no.is_empty() { None } else { Some(ep_no) },
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    Anime {
        anime_id: id_str(a.get("animeId")),
        anime_title: jstr(a, "animeTitle"),
        type_: opt_str("type"),
        type_description: opt_str("typeDescription"),
        image_url: opt_str("imageUrl"),
        year: opt_i64("year"),
        episode_count: opt_i64("episodeCount"),
        episodes,
    }
}

fn animes_of(v: &Map<String, Value>) -> Vec<Anime> {
    for key in ["animes", "bangumiList"] {
        if let Some(arr) = v.get(key).and_then(Value::as_array) {
            let out: Vec<Anime> = arr
                .iter()
                .filter_map(Value::as_object)
                .map(parse_anime)
                .collect();
            if !out.is_empty() {
                return out;
            }
        }
    }
    Vec::new()
}

impl SourceConfig {
    pub fn base_url(&self) -> String {
        if self.official {
            return format!("{OFFICIAL_BASE}/api/v2");
        }
        let u = self.api_url.trim().trim_end_matches('/');
        if u.ends_with("/api/v2") {
            u.to_string()
        } else if let Some(prefix) = u.strip_suffix("/api/v1") {
            format!("{prefix}/api/v2")
        } else {
            format!("{u}/api/v2")
        }
    }

    fn uses_signature(&self) -> bool {
        self.official || self.auth_type == AuthType::Signature
    }

    fn auth_parts(&self, endpoint: &str) -> (HeaderMap, Vec<(String, String)>) {
        let mut headers = HeaderMap::new();
        let mut query = Vec::new();
        let sign_path = format!("/api/v2{endpoint}");
        if self.uses_signature() {
            let app_id = self.app_id.trim();
            let secret = lp_secrets::first_secret(&self.app_secret);
            if !app_id.is_empty() && !secret.is_empty() {
                let ts = now_unix_sec() + CLOCK_OFFSET_SEC.load(Ordering::Relaxed);
                let sig = signature(app_id, &sign_path, ts, &secret);
                if let Ok(v) = HeaderValue::from_str(app_id) {
                    headers.insert(HeaderName::from_static("x-appid"), v);
                }
                if let Ok(v) = HeaderValue::from_str(&ts.to_string()) {
                    headers.insert(HeaderName::from_static("x-timestamp"), v);
                }
                if let Ok(v) = HeaderValue::from_str(&sig) {
                    headers.insert(HeaderName::from_static("x-signature"), v);
                }
            }
            return (headers, query);
        }
        let tok = self.token.trim();
        match self.auth_type {
            AuthType::HeaderToken if !tok.is_empty() => {
                if let Ok(v) = HeaderValue::from_str(&format!("Bearer {tok}")) {
                    headers.insert(HeaderName::from_static("authorization"), v);
                }
                if let Ok(v) = HeaderValue::from_str(tok) {
                    headers.insert(HeaderName::from_static("x-token"), v.clone());
                    headers.insert(HeaderName::from_static("x-api-key"), v);
                }
            }
            AuthType::QueryToken if !tok.is_empty() => {
                query.push(("token".into(), tok.to_string()));
            }
            _ => {}
        }
        (headers, query)
    }

    fn get_json(
        &self,
        endpoint: &str,
        extra: &[(&str, &str)],
    ) -> Result<Map<String, Value>, String> {
        for attempt in 0..2 {
            let (mut headers, mut query) = self.auth_parts(endpoint);
            headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
            for &(k, v) in extra {
                query.push((k.to_string(), v.to_string()));
            }
            let mut url = format!("{}{endpoint}", self.base_url());
            if !query.is_empty() {
                url.push('?');
                url.push_str(&build_query(&query));
            }
            let client = lp_httpx::client_for_url(lp_httpx::Lane::Api, &url);
            let res = lp_httpx::runtime().block_on(async {
                let resp = client
                    .get(&url)
                    .headers(headers)
                    .send()
                    .await
                    .map_err(|e| format!("弹幕请求失败: {e}"))?;
                let status = resp.status().as_u16();
                let date_hdr = resp
                    .headers()
                    .get("date")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                let body = resp
                    .bytes()
                    .await
                    .map_err(|e| format!("弹幕读取失败: {e}"))?;
                Ok::<_, String>((status, date_hdr, body))
            })?;
            let (status, date_hdr, body) = res;
            let calibrated = calibrate_clock_from_header(&date_hdr);
            if status == 401 || status == 403 {
                if attempt == 0 && self.uses_signature() && calibrated {
                    continue;
                }
                return Err(format!("弹幕鉴权失败: HTTP {status}"));
            }
            if !(200..300).contains(&status) {
                return Err(format!("弹幕请求失败: HTTP {status}"));
            }
            let obj: Map<String, Value> = serde_json::from_slice(&body)
                .map_err(|_| "弹幕解析失败:返回的不是 JSON".to_string())?;
            if let Err(err) = api_error(&obj) {
                if attempt == 0 && self.uses_signature() && calibrated {
                    continue;
                }
                return Err(err);
            }
            return Ok(obj);
        }
        Err("弹幕请求失败: 重试耗尽".into())
    }

    pub fn search_anime(&self, keyword: &str) -> Result<Vec<Anime>, String> {
        let v = self.get_json("/search/anime", &[("keyword", keyword), ("v2", "true")])?;
        Ok(animes_of(&v))
    }

    pub fn bangumi_episodes(&self, anime_id: &str) -> Result<Vec<Episode>, String> {
        let ep = format!("/bangumi/{}", path_escape(anime_id));
        let v = self.get_json(&ep, &[])?;
        if let Some(b) = v.get("bangumi").and_then(Value::as_object) {
            return Ok(parse_anime(b).episodes);
        }
        Ok(Vec::new())
    }

    pub fn search_episodes(&self, anime: &str, episode: &str) -> Result<Vec<Anime>, String> {
        let mut q = vec![("anime", anime)];
        if !episode.is_empty() {
            q.push(("episode", episode));
        }
        let v = self.get_json("/search/episodes", &q)?;
        Ok(animes_of(&v))
    }

    pub fn get_comments(&self, episode_id: &str, ch_convert: i32) -> Result<Vec<Comment>, String> {
        let ep = format!("/comment/{}", path_escape(episode_id));
        let ch_str = ch_convert.to_string();
        let mut q = vec![("withRelated", "true")];
        if ch_convert != 0 {
            q.push(("chConvert", ch_str.as_str()));
        }
        let v = self.get_json(&ep, &q)?;
        Ok(parse_comments(v.get("comments"), &self.id))
    }

    pub fn match_file(
        &self,
        file_name: &str,
        file_hash: &str,
        file_size: i64,
        duration_secs: f64,
    ) -> Result<MatchResult, String> {
        let mut body = Map::new();
        body.insert("fileName".into(), json!(file_name));
        body.insert("matchMode".into(), json!("hashAndFileName"));
        if !file_hash.is_empty() {
            body.insert("fileHash".into(), json!(file_hash));
        }
        if file_size > 0 {
            body.insert("fileSize".into(), json!(file_size));
        }
        if duration_secs > 0.0 {
            body.insert("videoDuration".into(), json!(duration_secs as i64));
        }
        let raw = serde_json::to_vec(&body).map_err(|e| e.to_string())?;

        let mut parsed: Option<Map<String, Value>> = None;
        for attempt in 0..2 {
            let (mut headers, query) = self.auth_parts("/match");
            headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
            let mut url = format!("{}/match", self.base_url());
            if !query.is_empty() {
                url.push('?');
                url.push_str(&build_query(&query));
            }
            let client = lp_httpx::client_for_url(lp_httpx::Lane::Api, &url);
            let raw_clone = raw.clone();
            let (status, date_hdr, bytes) = lp_httpx::runtime().block_on(async {
                let resp = client
                    .post(&url)
                    .headers(headers)
                    .body(raw_clone)
                    .send()
                    .await
                    .map_err(|e| format!("弹幕请求失败: {e}"))?;
                let status = resp.status().as_u16();
                let date_hdr = resp
                    .headers()
                    .get("date")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                let b = resp
                    .bytes()
                    .await
                    .map_err(|e| format!("弹幕读取失败: {e}"))?;
                Ok::<_, String>((status, date_hdr, b))
            })?;
            let calibrated = calibrate_clock_from_header(&date_hdr);
            if status == 401 || status == 403 {
                if attempt == 0 && self.uses_signature() && calibrated {
                    continue;
                }
                return Err(format!("弹幕鉴权失败: HTTP {status}"));
            }
            let obj: Map<String, Value> = serde_json::from_slice(&bytes)
                .map_err(|_| "弹幕解析失败:返回的不是 JSON".to_string())?;
            if let Err(err) = api_error(&obj) {
                if attempt == 0 && self.uses_signature() && calibrated {
                    continue;
                }
                return Err(err);
            }
            parsed = Some(obj);
            break;
        }
        let v = parsed.ok_or_else(|| "弹幕请求失败: 重试耗尽".to_string())?;
        let is_matched = v.get("isMatched").and_then(Value::as_bool).unwrap_or(false);
        let mut matches = Vec::new();
        if let Some(arr) = v.get("matches").and_then(Value::as_array) {
            for item in arr {
                let Some(m) = item.as_object() else { continue };
                let t = jstr(m, "type");
                let td = jstr(m, "typeDescription");
                let shift = m
                    .get("shift")
                    .and_then(|x| x.as_i64().or_else(|| x.as_f64().map(|f| f as i64)));
                matches.push(MatchItem {
                    episode_id: id_str(m.get("episodeId")),
                    anime_id: id_str(m.get("animeId")),
                    anime_title: jstr(m, "animeTitle"),
                    episode_title: jstr(m, "episodeTitle"),
                    type_: if t.is_empty() { None } else { Some(t) },
                    type_description: if td.is_empty() { None } else { Some(td) },
                    shift,
                    source_id: self.id.clone(),
                    source_name: self.name.clone(),
                });
            }
        }
        Ok(MatchResult {
            is_matched,
            matches,
        })
    }
}
