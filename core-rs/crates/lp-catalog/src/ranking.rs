//! 排行榜三源：弹弹Play / TMDB / Bangumi + 6h 磁盘缓存（2 条 emby.ranking* 命令，对齐 core/ranking）。

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use lp_bus::{BusError, E_INVALID, E_UPSTREAM};

pub const BANGUMI_API_OFFICIAL: &str = "https://api.bgm.tv";
pub const BANGUMI_IMG_MIRROR: &str = "https://bgmimg.anibt.net";

const CACHE_TTL_SECS: u64 = 6 * 3600;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Dandan,
    Tmdb,
    Bangumi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    Anime,
    Movie,
    Tv,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub source: Source,
    pub id: String,
    pub title: String,
    pub rank: usize,
    pub image_url: Option<String>,
    pub rating: Option<f64>,
    pub subtitle: Option<String>,
    pub is_favorited: bool,
    pub media_type: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Category {
    pub id: &'static str,
    pub group: Group,
    pub source: Source,
    pub label: &'static str,
    pub dandan_path: Option<&'static str>,
    pub tmdb_path: Option<&'static str>,
    #[serde(skip)]
    pub bangumi_season: bool,
}

pub const CATEGORIES: &[Category] = &[
    Category { id: "anime_hot_week", group: Group::Anime, source: Source::Dandan, label: "本周热门", dandan_path: Some("all/hot/week"), tmdb_path: None, bangumi_season: false },
    Category { id: "anime_hot_month", group: Group::Anime, source: Source::Dandan, label: "本月热门", dandan_path: Some("all/hot/month"), tmdb_path: None, bangumi_season: false },
    Category { id: "anime_rising_week", group: Group::Anime, source: Source::Dandan, label: "本周飙升", dandan_path: Some("all/rising/week"), tmdb_path: None, bangumi_season: false },
    Category { id: "anime_new_current", group: Group::Anime, source: Source::Dandan, label: "当季新番", dandan_path: Some("new-anime/hot/current-season"), tmdb_path: None, bangumi_season: false },
    Category { id: "anime_new_previous", group: Group::Anime, source: Source::Dandan, label: "上季新番", dandan_path: Some("new-anime/hot/previous-season"), tmdb_path: None, bangumi_season: false },
    Category { id: "movie_trending_week", group: Group::Movie, source: Source::Tmdb, label: "本周趋势", dandan_path: None, tmdb_path: Some("/trending/movie/week"), bangumi_season: false },
    Category { id: "movie_popular", group: Group::Movie, source: Source::Tmdb, label: "流行", dandan_path: None, tmdb_path: Some("/movie/popular"), bangumi_season: false },
    Category { id: "movie_top_rated", group: Group::Movie, source: Source::Tmdb, label: "高分", dandan_path: None, tmdb_path: Some("/movie/top_rated"), bangumi_season: false },
    Category { id: "movie_now_playing", group: Group::Movie, source: Source::Tmdb, label: "正在上映", dandan_path: None, tmdb_path: Some("/movie/now_playing"), bangumi_season: false },
    Category { id: "tv_trending_week", group: Group::Tv, source: Source::Tmdb, label: "本周趋势", dandan_path: None, tmdb_path: Some("/trending/tv/week"), bangumi_season: false },
    Category { id: "tv_popular", group: Group::Tv, source: Source::Tmdb, label: "流行", dandan_path: None, tmdb_path: Some("/tv/popular"), bangumi_season: false },
    Category { id: "tv_top_rated", group: Group::Tv, source: Source::Tmdb, label: "高分", dandan_path: None, tmdb_path: Some("/tv/top_rated"), bangumi_season: false },
    Category { id: "tv_on_the_air", group: Group::Tv, source: Source::Tmdb, label: "正在播出", dandan_path: None, tmdb_path: Some("/tv/on_the_air"), bangumi_season: false },
    Category { id: "bangumi_rank", group: Group::Anime, source: Source::Bangumi, label: "Bangumi 排名", dandan_path: None, tmdb_path: None, bangumi_season: false },
    Category { id: "bangumi_season", group: Group::Anime, source: Source::Bangumi, label: "Bangumi 本季", dandan_path: None, tmdb_path: None, bangumi_season: true },
];

pub fn dandan_signature(app_id: &str, path: &str, ts: i64, secret: &str) -> String {
    let mut h = Sha256::new();
    h.update(format!("{app_id}{ts}{path}{secret}").as_bytes());
    STANDARD.encode(h.finalize())
}

pub fn mirror_bangumi_image(u: &str) -> Option<String> {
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

fn dandan_base() -> String {
    std::env::var("LP_RANKING_BASE_DANDAN")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "https://api.dandanplay.net".into())
}

fn tmdb_base() -> String {
    std::env::var("LP_RANKING_BASE_TMDB")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "https://api.themoviedb.org/3".into())
}

fn tmdb_img_base() -> String {
    std::env::var("LP_RANKING_BASE_TMDBIMG")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "https://image.tmdb.org/t/p/w342".into())
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn current_year_month() -> (i64, i64) {
    let days = now_unix().div_euclid(86400);
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 } as i64;
    let yr = if mo <= 2 { y + 1 } else { y };
    (yr, (mo - 1) / 3 * 3 + 1)
}

pub fn available_categories() -> Vec<Category> {
    let anime_ok = lp_secrets::dandan_configured();
    let video_ok = lp_secrets::tmdb_configured();
    CATEGORIES
        .iter()
        .filter(|c| {
            (c.source == Source::Dandan && anime_ok)
                || (c.source == Source::Tmdb && video_ok)
                || c.source == Source::Bangumi
        })
        .cloned()
        .collect()
}

fn val_to_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

#[derive(Serialize, Deserialize)]
struct Cached {
    at: u64,
    entries: Vec<Entry>,
}

fn cache_path(id: &str) -> PathBuf {
    lp_paths::cache_dir().join("ranking").join(format!("{id}.json"))
}

fn cache_get(id: &str) -> Option<Vec<Entry>> {
    let raw = fs::read(cache_path(id)).ok()?;
    let c: Cached = serde_json::from_slice(&raw).ok()?;
    let now = now_unix().max(0) as u64;
    if now.saturating_sub(c.at) > CACHE_TTL_SECS {
        return None;
    }
    Some(c.entries)
}

fn cache_put(id: &str, entries: &[Entry]) {
    let p = cache_path(id);
    if let Some(parent) = p.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let c = Cached {
        at: now_unix().max(0) as u64,
        entries: entries.to_vec(),
    };
    if let Ok(b) = serde_json::to_vec(&c) {
        let _ = fs::write(p, b);
    }
}

fn fetch_dandan(cat: &Category, app_id: &str, secret: &str) -> Result<Vec<Entry>, String> {
    let sub = cat
        .dandan_path
        .ok_or_else(|| format!("分类 {} 没有弹弹Play 路径", cat.id))?;
    let path = format!("/api/v2/trending/{sub}");
    let ts = now_unix();
    let sig = dandan_signature(app_id, &path, ts, secret);
    let url = format!("{}{path}?filterAdultContent=true&limit=50", dandan_base());
    let ts_s = ts.to_string();
    let (body, status) = lp_httpx::get_json_blocking(
        lp_httpx::Lane::Api,
        &url,
        &[
            ("X-AppId", app_id),
            ("X-Timestamp", &ts_s),
            ("X-Signature", &sig),
        ],
    )
    .map_err(|e| format!("请求弹弹Play 失败: {e}"))?;

    let j: Value = serde_json::from_slice(&body)
        .map_err(|e| format!("弹弹Play 返回不是 JSON(HTTP {status}): {e}"))?;
    if !j["success"].as_bool().unwrap_or(false) {
        let msg = j["errorMessage"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("(无错误信息)");
        let code = j["errorCode"].as_i64().unwrap_or(0);
        return Err(format!(
            "弹弹Play 拒绝请求(HTTP {status} / errorCode {code}): {msg}"
        ));
    }
    let Some(list) = j["bangumiList"].as_array() else {
        return Err(format!("弹弹Play 响应缺少 bangumiList 字段(HTTP {status})"));
    };
    let mut out = Vec::with_capacity(list.len());
    let mut rank = 0usize;
    for m in list {
        let title = m["animeTitle"].as_str().unwrap_or("").trim().to_string();
        if title.is_empty() {
            continue;
        }
        rank += 1;
        out.push(Entry {
            source: Source::Dandan,
            id: val_to_str(&m["animeId"]),
            title,
            rank,
            image_url: m["imageUrl"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            rating: m["rating"].as_f64(),
            subtitle: m["typeDescription"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            is_favorited: m["isFavorited"].as_bool().unwrap_or(false),
            media_type: None,
        });
    }
    Ok(out)
}

fn fetch_tmdb(cat: &Category, key: &str) -> Result<Vec<Entry>, String> {
    let sub = cat
        .tmdb_path
        .ok_or_else(|| format!("分类 {} 没有 TMDB 路径", cat.id))?;
    let media_type = if sub.contains("/tv") { "tv" } else { "movie" };
    let mut url = format!("{}{sub}?language=zh-CN&page=1", tmdb_base());
    let bearer_val;
    let hdrs: Vec<(&str, &str)> = if key.contains('.') {
        bearer_val = format!("Bearer {key}");
        vec![("Authorization", bearer_val.as_str())]
    } else {
        url.push_str(&format!("&api_key={key}"));
        Vec::new()
    };
    let (body, status) = lp_httpx::get_json_blocking(lp_httpx::Lane::Api, &url, &hdrs)
        .map_err(|e| format!("请求 TMDB 失败: {e}"))?;
    let j: Value = serde_json::from_slice(&body)
        .map_err(|e| format!("TMDB 返回不是 JSON(HTTP {status}): {e}"))?;
    let Some(results) = j["results"].as_array() else {
        let msg = j["status_message"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("响应缺少 results 字段");
        return Err(format!("TMDB 拒绝请求(HTTP {status}): {msg}"));
    };
    let img_base = tmdb_img_base();
    let mut out = Vec::with_capacity(results.len());
    let mut rank = 0usize;
    for m in results {
        let mut title = m["title"].as_str().unwrap_or("").trim().to_string();
        if title.is_empty() {
            title = m["name"].as_str().unwrap_or("").trim().to_string();
        }
        if title.is_empty() {
            continue;
        }
        rank += 1;
        let img = m["poster_path"]
            .as_str()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(|p| format!("{img_base}{p}"));
        let date = m["release_date"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| m["first_air_date"].as_str())
            .unwrap_or("");
        let year: String = date.chars().take(4).collect();
        let subtitle = if year.chars().count() >= 4 {
            Some(year)
        } else {
            None
        };
        out.push(Entry {
            source: Source::Tmdb,
            id: val_to_str(&m["id"]),
            title,
            rank,
            image_url: img,
            rating: m["vote_average"].as_f64(),
            subtitle,
            is_favorited: false,
            media_type: Some(media_type.to_string()),
        });
    }
    Ok(out)
}

fn fetch_bangumi(cat: &Category) -> Result<Vec<Entry>, String> {
    let mut url = format!("{BANGUMI_API_OFFICIAL}/v0/subjects?type=2&sort=rank&limit=30");
    if cat.bangumi_season {
        let (y, m) = current_year_month();
        url.push_str(&format!("&year={y}&month={m}"));
    }
    let (body, status) = lp_httpx::get_json_blocking(lp_httpx::Lane::Api, &url, &[])
        .map_err(|e| format!("Bangumi 连不上: {e}"))?;
    if status != 200 {
        return Err(format!("Bangumi 返回 {status}"));
    }
    let j: Value = serde_json::from_slice(&body)
        .map_err(|e| format!("Bangumi 返回的不是预期的 JSON: {e}"))?;
    let arr = j["data"].as_array().cloned().unwrap_or_default();
    let mut out = Vec::with_capacity(arr.len());
    for (i, s) in arr.iter().enumerate() {
        let title = s["name_cn"]
            .as_str()
            .filter(|v| !v.is_empty())
            .or_else(|| s["name"].as_str())
            .unwrap_or("")
            .to_string();
        let score = s["rating"]["score"].as_f64().filter(|&v| v > 0.0);
        let img_raw = s["images"]["common"]
            .as_str()
            .filter(|v| !v.is_empty())
            .or_else(|| s["images"]["large"].as_str())
            .unwrap_or("");
        let date = s["date"].as_str().unwrap_or("");
        let eps = s["eps"].as_i64().unwrap_or(0);
        let subtitle = if !date.is_empty() {
            if eps > 0 {
                Some(format!("{date} · {eps} 话"))
            } else {
                Some(date.to_string())
            }
        } else {
            None
        };
        out.push(Entry {
            source: Source::Bangumi,
            id: val_to_str(&s["id"]),
            title,
            rank: i + 1,
            image_url: mirror_bangumi_image(img_raw),
            rating: score,
            subtitle,
            is_favorited: false,
            media_type: None,
        });
    }
    Ok(out)
}

pub fn fetch_ranking(category_id: &str, force_refresh: bool) -> Result<Vec<Entry>, String> {
    let cat = CATEGORIES
        .iter()
        .find(|c| c.id == category_id)
        .ok_or_else(|| format!("未知榜单分类: {category_id}"))?;
    if !force_refresh {
        if let Some(cached) = cache_get(category_id) {
            return Ok(cached);
        }
    }
    let list = match cat.source {
        Source::Bangumi => fetch_bangumi(cat)?,
        Source::Dandan => {
            let Some((id, secret)) = lp_secrets::dandan_creds() else {
                return Err("此构建未注入弹弹Play 凭据(DANDANPLAY_APP_ID/APP_SECRET)".into());
            };
            fetch_dandan(cat, &id, &secret)?
        }
        Source::Tmdb => {
            let key = lp_secrets::tmdb_key();
            if key.is_empty() {
                return Err("此构建未注入 TMDB 密钥(TMDB_API_KEY)".into());
            }
            fetch_tmdb(cat, &key)?
        }
    };
    if !list.is_empty() {
        cache_put(category_id, &list);
    }
    Ok(list)
}

pub fn register_ranking_commands() {
    let mut origins = vec![
        "https://image.tmdb.org".to_string(),
        "https://img.dandanplay.net".to_string(),
        "https://image.dandanplay.net".to_string(),
        BANGUMI_IMG_MIRROR.to_string(),
    ];
    for envk in [
        "LP_RANKING_BASE_DANDAN",
        "LP_RANKING_BASE_TMDB",
        "LP_RANKING_BASE_TMDBIMG",
    ] {
        if let Ok(v) = std::env::var(envk) {
            if !v.is_empty() {
                origins.push(v);
            }
        }
    }
    for o in origins {
        lp_account::allow_image_origin(&o, Vec::new());
    }

    lp_bus::register("emby.rankingCategories", |_ctx, _seq, _a| {
        Ok(serde_json::to_value(available_categories()).unwrap())
    });

    lp_bus::register("emby.rankingFetch", |_ctx, _seq, a| {
        let id = a.get("category_id").and_then(Value::as_str).unwrap_or("");
        if id.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 category_id"));
        }
        let force = a
            .get("force_refresh")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let list = fetch_ranking(id, force)
            .map_err(|e| BusError::new(E_UPSTREAM, e).retryable())?;
        Ok(serde_json::to_value(list).unwrap())
    });
}
