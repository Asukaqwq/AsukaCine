//! Bangumi 授权/个人令牌登录/简介/当季放送表 + bangumi-data 时刻 + Bilibili 时间表合并（对齐 core/sync/bangumi.go & bilibili.go）。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::calendar::{CalendarEntry, format_rfc3339_utc, norm_title, now_ms};
use crate::trakt::{Account, bangumi_app_id, jstr, post_proxy, save_account};

pub const BANGUMI_OAUTH_OFFICIAL: &str = "https://bgm.tv";
pub const BANGUMI_IMG_MIRROR: &str = "https://bgmimg.anibt.net";
const BANGUMI_DATA_URL: &str = "https://unpkg.com/bangumi-data@0.3/dist/data.json";
const BILIBILI_TIMELINE_API: &str = "https://api.bilibili.com/pgc/web/timeline";
const BROADCAST_TTL: Duration = Duration::from_secs(7 * 24 * 3600);

pub fn bangumi_api_official() -> String {
    std::env::var("LP_BANGUMI_API")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "https://api.bgm.tv".into())
}

pub fn bangumi_redirect_uri() -> String {
    option_env!("LP_BANGUMI_REDIRECT_URI")
        .unwrap_or("")
        .trim()
        .to_string()
}

pub fn allow_bilibili_image_origins() {
    let hdr = vec![("Referer".to_string(), "https://www.bilibili.com/".to_string())];
    for origin in [
        "https://i0.hdslb.com",
        "https://i1.hdslb.com",
        "https://i2.hdslb.com",
    ] {
        lp_account::allow_image_origin(origin, hdr.clone());
    }
}

fn query_escape(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

pub fn bangumi_authorize_url(redirect_uri: &str) -> String {
    let redir = if redirect_uri.is_empty() {
        bangumi_redirect_uri()
    } else {
        redirect_uri.to_string()
    };
    format!(
        "{BANGUMI_OAUTH_OFFICIAL}/oauth/authorize?client_id={}&response_type=code&redirect_uri={}",
        query_escape(&bangumi_app_id()),
        query_escape(&redir)
    )
}

pub fn bangumi_exchange_code(code: &str, redirect_uri: &str) -> Result<Account, String> {
    let redir = if redirect_uri.is_empty() {
        bangumi_redirect_uri()
    } else {
        redirect_uri.to_string()
    };
    let (st, b) = post_proxy(
        "/bangumi/token",
        Some(&json!({"code": code.trim(), "redirect_uri": redir})),
    )?;
    if !(200..300).contains(&st) {
        return Err(format!("Bangumi 令牌交换失败: HTTP {st}"));
    }
    let tok: Map<String, Value> =
        serde_json::from_slice(&b).map_err(|_| "Bangumi 返回的不是 JSON".to_string())?;
    Ok(bangumi_account_from_token(&tok, None))
}

pub fn bangumi_login_with_token(token: &str) -> Result<Account, String> {
    let token = token.trim();
    if token.is_empty() {
        return Err("请填写 Access Token".into());
    }
    let (name, uid) = bangumi_profile(token);
    if name.is_empty() && uid.is_empty() {
        return Err("Access Token 无效或已过期(Bangumi 没有返回用户信息)".into());
    }
    Ok(Account {
        service: "bangumi".into(),
        access_token: token.to_string(),
        refresh_token: None,
        expires_at: None,
        username: if name.is_empty() { None } else { Some(name) },
        user_id: if uid.is_empty() { None } else { Some(uid) },
    })
}

pub fn bangumi_refresh(a: &Account) -> Option<Account> {
    let rt = a.refresh_token.as_deref().filter(|s| !s.is_empty())?;
    let (st, b) = post_proxy(
        "/bangumi/refresh",
        Some(&json!({"refresh_token": rt, "redirect_uri": bangumi_redirect_uri()})),
    )
    .ok()?;
    if !(200..300).contains(&st) {
        return None;
    }
    let tok: Map<String, Value> = serde_json::from_slice(&b).ok()?;
    Some(bangumi_account_from_token(&tok, Some(a)))
}

pub fn bangumi_ensure_valid(a: &Account) -> Option<Account> {
    if !a.is_expired(now_ms()) {
        return Some(a.clone());
    }
    let fresh = bangumi_refresh(a)?;
    let _ = save_account("bangumi", Some(&fresh));
    Some(fresh)
}

fn bangumi_profile(access: &str) -> (String, String) {
    if access.is_empty() {
        return (String::new(), String::new());
    }
    let auth = format!("Bearer {access}");
    let url = format!("{}/v0/me", bangumi_api_official());
    let Ok((b, code)) =
        lp_httpx::get_json_blocking(lp_httpx::Lane::Api, &url, &[("Authorization", auth.as_str())])
    else {
        return (String::new(), String::new());
    };
    if code != 200 {
        return (String::new(), String::new());
    }
    let Ok(j) = serde_json::from_slice::<Map<String, Value>>(&b) else {
        return (String::new(), String::new());
    };
    let mut name = jstr(&j, "nickname");
    if name.is_empty() {
        name = jstr(&j, "username");
    }
    let uid = j
        .get("id")
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .map(|n| n.to_string())
        .unwrap_or_default();
    (name, uid)
}

fn bangumi_account_from_token(tok: &Map<String, Value>, fallback: Option<&Account>) -> Account {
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
    let expires_at = tok
        .get("expires_in")
        .and_then(Value::as_f64)
        .map(|v| now_ms() + (v as i64) * 1000)
        .or_else(|| fallback.and_then(|fb| fb.expires_at));
    let (name, uid) = bangumi_profile(&access);
    let (username, user_id) = if !name.is_empty() || !uid.is_empty() {
        (
            if name.is_empty() { None } else { Some(name) },
            if uid.is_empty() { None } else { Some(uid) },
        )
    } else {
        (
            fallback.and_then(|fb| fb.username.clone()),
            fallback.and_then(|fb| fb.user_id.clone()),
        )
    };
    Account {
        service: "bangumi".into(),
        access_token: access,
        refresh_token,
        expires_at,
        username,
        user_id,
    }
}

pub fn bangumi_summary(subject_id: i64) -> Result<Option<String>, String> {
    let url = format!("{}/v0/subjects/{subject_id}", bangumi_api_official());
    let (b, code) = lp_httpx::get_json_blocking(lp_httpx::Lane::Api, &url, &[])?;
    if code != 200 {
        return Err(format!("Bangumi 返回 HTTP {code}"));
    }
    let j: Map<String, Value> =
        serde_json::from_slice(&b).map_err(|_| "Bangumi 返回的不是 JSON".to_string())?;
    let s = jstr(&j, "summary").trim().to_string();
    if s.is_empty() { Ok(None) } else { Ok(Some(s)) }
}

pub fn mirror_image(u: &str) -> Option<String> {
    let t = u.trim();
    if t.is_empty() {
        return None;
    }
    let mut full = if t.starts_with("//") {
        format!("https:{t}")
    } else {
        t.to_string()
    };
    for from in [
        "https://lain.bgm.tv",
        "http://lain.bgm.tv",
        "https://api.bgm.tv",
        "http://api.bgm.tv",
    ] {
        full = full.replace(from, BANGUMI_IMG_MIRROR);
    }
    Some(full)
}

fn broadcast_cache_path() -> PathBuf {
    lp_paths::cache_dir().join("bangumi_broadcast.json")
}

fn broadcast_start(b: &str) -> Option<String> {
    let mut parts = b.split('/');
    if parts.next()? != "R" {
        return None;
    }
    let s = parts.next()?.trim();
    if s.is_empty() { None } else { Some(s.to_string()) }
}

fn broadcast_index() -> &'static HashMap<String, String> {
    static IDX: OnceLock<HashMap<String, String>> = OnceLock::new();
    IDX.get_or_init(|| {
        let path = broadcast_cache_path();
        if let Ok(meta) = fs::metadata(&path) {
            if let Ok(modified) = meta.modified() {
                if SystemTime::now()
                    .duration_since(modified)
                    .map(|d| d <= BROADCAST_TTL)
                    .unwrap_or(false)
                {
                    if let Ok(raw) = fs::read(&path) {
                        if let Ok(m) = serde_json::from_slice::<HashMap<String, String>>(&raw) {
                            return m;
                        }
                    }
                }
            }
        }
        let mut map = HashMap::new();
        if let Ok((b, 200)) = lp_httpx::get_json_blocking(lp_httpx::Lane::Api, BANGUMI_DATA_URL, &[])
        {
            #[derive(Deserialize)]
            struct Doc {
                #[serde(default)]
                items: Vec<DocItem>,
            }
            #[derive(Deserialize)]
            struct DocItem {
                #[serde(default)]
                broadcast: String,
                #[serde(default)]
                sites: Vec<DocSite>,
            }
            #[derive(Deserialize)]
            struct DocSite {
                #[serde(default)]
                site: String,
                #[serde(default)]
                id: String,
            }
            if let Ok(doc) = serde_json::from_slice::<Doc>(&b) {
                for it in doc.items {
                    let Some(start) = broadcast_start(&it.broadcast) else {
                        continue;
                    };
                    for s in it.sites {
                        if s.site == "bangumi" && !s.id.is_empty() {
                            map.insert(s.id, start.clone());
                        }
                    }
                }
            }
        }
        if !map.is_empty() {
            if let Some(p) = path.parent() {
                let _ = fs::create_dir_all(p);
            }
            if let Ok(out) = serde_json::to_vec(&map) {
                let _ = fs::write(&path, out);
            }
        }
        map
    })
}

#[derive(Deserialize)]
struct BiliTimelineResp {
    #[serde(default)]
    code: i32,
    #[serde(default)]
    result: Vec<BiliDay>,
}

#[derive(Deserialize)]
struct BiliDay {
    #[serde(default)]
    day_of_week: i32,
    #[serde(default)]
    is_today: i32,
    #[serde(default)]
    episodes: Vec<BiliEpisode>,
}

#[derive(Deserialize)]
struct BiliEpisode {
    #[serde(default)]
    title: String,
    #[serde(default)]
    pub_index: String,
    #[serde(default)]
    pub_ts: i64,
    #[serde(default)]
    cover: String,
    #[serde(default)]
    delay: i32,
    #[serde(default)]
    delay_index: String,
}

fn parse_bilibili_timeline(body: &[u8], kind_label: &str) -> Vec<CalendarEntry> {
    let Ok(resp) = serde_json::from_slice::<BiliTimelineResp>(body) else {
        return Vec::new();
    };
    if resp.code != 0 {
        return Vec::new();
    }
    let n = resp.result.len();
    let today_idx = resp.result.iter().position(|d| d.is_today == 1);
    let mut order = Vec::with_capacity(n);
    if let Some(ti) = today_idx {
        order.push(ti);
        for delta in 1..n {
            if ti + delta < n {
                order.push(ti + delta);
            }
            if ti >= delta {
                order.push(ti - delta);
            }
        }
    } else {
        order.extend(0..n);
    }

    let mut seen_wd = HashSet::new();
    let mut out = Vec::new();
    for idx in order {
        let day = &resp.result[idx];
        if !(1..=7).contains(&day.day_of_week) || !seen_wd.insert(day.day_of_week) {
            continue;
        }
        let wd = day.day_of_week;
        for ep in &day.episodes {
            let title = ep.title.trim();
            if title.is_empty() {
                continue;
            }
            let mut sub_parts = Vec::new();
            if ep.delay == 1 && !ep.delay_index.trim().is_empty() {
                sub_parts.push(format!("停更 · {}", ep.delay_index.trim()));
            } else if !ep.pub_index.trim().is_empty() {
                sub_parts.push(format!("更新至 {}", ep.pub_index.trim()));
            }
            if !kind_label.is_empty() {
                sub_parts.push(kind_label.to_string());
            }
            let image_url = {
                let cov = ep.cover.trim();
                if cov.is_empty() {
                    None
                } else if let Some(rest) = cov.strip_prefix("http://") {
                    Some(format!("https://{rest}"))
                } else if cov.starts_with("//") {
                    Some(format!("https:{cov}"))
                } else {
                    Some(cov.to_string())
                }
            };
            out.push(CalendarEntry {
                title: title.to_string(),
                subtitle: if sub_parts.is_empty() {
                    None
                } else {
                    Some(sub_parts.join(" · "))
                },
                air_date: None,
                weekday: Some(wd),
                broadcast_at: if ep.pub_ts > 0 {
                    Some(format_rfc3339_utc(ep.pub_ts))
                } else {
                    None
                },
                image_url,
                tmdb_id: None,
                rating: None,
                summary: None,
                bangumi_id: None,
                source: "bilibili".into(),
                season: None,
                episode: None,
            });
        }
    }
    out
}

pub fn bilibili_calendar() -> Vec<CalendarEntry> {
    let mut merged = Vec::new();
    let mut seen = HashSet::new();
    for (t, label) in [(1, "番剧"), (4, "国创")] {
        let u = format!("{BILIBILI_TIMELINE_API}?types={t}&before=6&after=6");
        let Ok((b, 200)) = lp_httpx::get_json_blocking(
            lp_httpx::Lane::Api,
            &u,
            &[("Referer", "https://www.bilibili.com/anime/timeline/")],
        ) else {
            continue;
        };
        for e in parse_bilibili_timeline(&b, label) {
            let wd = e.weekday.unwrap_or(0);
            let k = format!("{wd}:{}", norm_title(&e.title));
            if seen.insert(k) {
                merged.push(e);
            }
        }
    }
    merged
}

pub fn bangumi_calendar(a: Option<&Account>, only_mine: bool) -> Vec<CalendarEntry> {
    let mut out = Vec::new();
    let api_base = bangumi_api_official();

    let mut watching = HashSet::new();
    if only_mine {
        let Some(acc) = a.and_then(bangumi_ensure_valid) else {
            return out;
        };
        let u = format!("{api_base}/v0/users/-/collections?subject_type=2&type=3&limit=50");
        let auth = format!("Bearer {}", acc.access_token);
        if let Ok((b, 200)) =
            lp_httpx::get_json_blocking(lp_httpx::Lane::Api, &u, &[("Authorization", auth.as_str())])
        {
            #[derive(Deserialize)]
            struct Coll {
                #[serde(default)]
                data: Vec<CollItem>,
            }
            #[derive(Deserialize)]
            struct CollItem {
                #[serde(default)]
                subject_id: i64,
            }
            if let Ok(c) = serde_json::from_slice::<Coll>(&b) {
                for it in c.data {
                    watching.insert(it.subject_id);
                }
            }
        }
        if watching.is_empty() {
            return out;
        }
    }

    let cal_url = format!("{api_base}/calendar");
    if let Ok((b, 200)) = lp_httpx::get_json_blocking(lp_httpx::Lane::Api, &cal_url, &[]) {
        #[derive(Deserialize)]
        struct Group {
            weekday: Option<WeekdayObj>,
            #[serde(default)]
            items: Vec<Map<String, Value>>,
        }
        #[derive(Deserialize)]
        struct WeekdayObj {
            id: Option<i32>,
        }
        if let Ok(groups) = serde_json::from_slice::<Vec<Group>>(&b) {
            let bcast = broadcast_index();
            for g in groups {
                let wd = g.weekday.and_then(|w| w.id);
                for item in g.items {
                    let Some(id) = item
                        .get("id")
                        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
                    else {
                        continue;
                    };
                    if only_mine && !watching.contains(&id) {
                        continue;
                    }
                    let name_cn = jstr(&item, "name_cn").trim().to_string();
                    let name_orig = jstr(&item, "name").trim().to_string();
                    let title = if !name_cn.is_empty() {
                        name_cn.clone()
                    } else if !name_orig.is_empty() {
                        name_orig.clone()
                    } else {
                        "未知番剧".into()
                    };
                    let subtitle = if !name_cn.is_empty() && !name_orig.is_empty() && name_orig != name_cn {
                        Some(name_orig)
                    } else {
                        None
                    };
                    let image_url = item.get("images").and_then(Value::as_object).and_then(|imgs| {
                        ["large", "common", "medium"].iter().find_map(|k| {
                            imgs.get(*k)
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .and_then(mirror_image)
                        })
                    });
                    let rating = item
                        .get("rating")
                        .and_then(Value::as_object)
                        .and_then(|r| r.get("score"))
                        .and_then(Value::as_f64)
                        .filter(|&s| s > 0.0);
                    out.push(CalendarEntry {
                        title,
                        subtitle,
                        air_date: None,
                        weekday: wd,
                        broadcast_at: bcast.get(&id.to_string()).cloned(),
                        image_url,
                        tmdb_id: None,
                        rating,
                        summary: None,
                        bangumi_id: Some(id),
                        source: "bangumi".into(),
                        season: None,
                        episode: None,
                    });
                }
            }
        }
    }

    let is_test_stub =
        api_base.starts_with("http://127.0.0.1") || api_base.starts_with("http://localhost");
    if !only_mine && !is_test_stub {
        let bili = bilibili_calendar();
        if !bili.is_empty() {
            let mut by_title: HashMap<String, usize> = out
                .iter()
                .enumerate()
                .map(|(i, e)| (norm_title(&e.title), i))
                .collect();
            for be in bili {
                let k = norm_title(&be.title);
                if let Some(&idx) = by_title.get(&k) {
                    if out[idx].broadcast_at.is_none() && be.broadcast_at.is_some() {
                        out[idx].broadcast_at = be.broadcast_at;
                    }
                    if be.subtitle.as_deref().map(|s| !s.is_empty()).unwrap_or(false) {
                        out[idx].subtitle = be.subtitle;
                    }
                    if out[idx].image_url.is_none() && be.image_url.is_some() {
                        out[idx].image_url = be.image_url;
                    }
                } else {
                    by_title.insert(k, out.len());
                    out.push(be);
                }
            }
        }
    }
    out
}
