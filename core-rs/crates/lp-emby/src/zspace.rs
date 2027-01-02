//! 极空间「极影视」Emby 兼容端口（8021）原生适配层。
//!
//! 仅在自动探测到极影视 ID 特征（`class_<uuid>` / `collection_<hex>_<uuid>` / `video_<hex>_<hex>_<uuid>`）
//! 时按服务器维度激活，完全不干扰标准 Emby / Jellyfin 服务器。
//!
//! 涵盖能力：
//! 1. 剧集季数/总集数补全与 15 分钟缓存；
//! 2. 基于 `/Users/{uid}/Items/Resume` 锚点的顺序追剧剩余未看集数计算与父级/单集假绿勾清理（支持播完 0 秒主动失效）；
//! 3. 虚拟「合集」视图（`virtual_boxsets`）、各库内原地保序折叠合集、合集子项按上映时间自然排序；
//! 4. `/Items/Counts` 缺省总集数补全与 `/Items/{id}/Similar` 同库（防跨库泄漏）相似推荐兜底；
//! 5. 播放流 `/stream.` 孤点与 `/Items/.../Subtitles/` 路径规范化。

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::client::{CARD_FIELDS, EmbyClient, filter_blocked, url_enc};
use crate::detail::SeasonInfo;
use crate::lists::{ItemQuery, SERVER_PAGE_CAP};
use crate::types::{Counts, Item, Page, RawItem, Session, from_raw};

pub const VIRTUAL_BOXSETS_ID: &str = "virtual_boxsets";

const SERIES_TTL: Duration = Duration::from_secs(15 * 60);
const SERIES_MISS_TTL: Duration = Duration::from_secs(60);
const RESUME_TTL: Duration = Duration::from_secs(12);
const RESUME_MISS_TTL: Duration = Duration::from_secs(5);
const BOXSETS_TTL: Duration = Duration::from_secs(15 * 60);
const BOXSETS_MISS_TTL: Duration = Duration::from_secs(60);
const COUNTS_TTL: Duration = Duration::from_secs(15 * 60);
const FOLDED_PAGE_TTL: Duration = Duration::from_secs(30);

static FOLDED_LIBRARY_CACHE: OnceLock<Mutex<HashMap<String, (Instant, Vec<Item>)>>> =
    OnceLock::new();

fn folded_library_cache() -> &'static Mutex<HashMap<String, (Instant, Vec<Item>)>> {
    FOLDED_LIBRARY_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

const BATCH_CONCURRENCY: usize = 4;
const LIST_BUDGET: Duration = Duration::from_millis(4500);
const MAX_COLD_SERIES_FETCH: usize = 48;
const MAX_COLLAPSE_FETCH: usize = 500;

// ---------------------------------------------------------------- 检测与特征

static ZSPACE_SERVERS: OnceLock<RwLock<HashSet<String>>> = OnceLock::new();

fn server_set() -> &'static RwLock<HashSet<String>> {
    ZSPACE_SERVERS.get_or_init(|| RwLock::new(HashSet::new()))
}

fn is_uuid_like(s: &str) -> bool {
    // 8-4-4-4-12 十六进制 UUID
    let bytes = s.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (i, &b) in bytes.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

pub fn is_zspace_class_id(id: &str) -> bool {
    id.strip_prefix("class_").is_some_and(is_uuid_like)
}

pub fn is_zspace_item_id(id: &str) -> bool {
    if id == VIRTUAL_BOXSETS_ID || is_zspace_class_id(id) {
        return true;
    }
    for prefix in ["collection_", "video_", "season_"] {
        if let Some(rest) = id.strip_prefix(prefix) {
            if let Some((_, tail)) = rest.rsplit_once('_') {
                if is_uuid_like(tail) {
                    return true;
                }
            }
        }
    }
    false
}

/// 从 `collection_<hex>_<uuid>` 或 `video_<hex>_<hex>_<uuid>` 提取所属媒体库 ID `class_<uuid>`。
pub fn library_id_from_item_id(item_id: &str) -> Option<String> {
    if is_zspace_class_id(item_id) {
        return Some(item_id.to_string());
    }
    for prefix in ["collection_", "video_", "season_"] {
        if let Some(rest) = item_id.strip_prefix(prefix) {
            if let Some((_, tail)) = rest.rsplit_once('_') {
                if is_uuid_like(tail) {
                    return Some(format!("class_{tail}"));
                }
            }
        }
    }
    None
}

pub fn mark_server(server: &str) {
    if server.is_empty() {
        return;
    }
    if let Ok(mut g) = server_set().write() {
        g.insert(server.to_string());
    }
}

pub fn is_zspace(s: &Session) -> bool {
    server_set()
        .read()
        .map(|g| g.contains(&s.server))
        .unwrap_or(false)
}

pub fn mark_if_zspace_id(s: &Session, id: &str) -> bool {
    if is_zspace_item_id(id) {
        mark_server(&s.server);
        true
    } else {
        is_zspace(s)
    }
}

pub fn mark_if_zspace_views(s: &Session, views: &[Item]) -> bool {
    if views.iter().any(|v| is_zspace_class_id(&v.id)) {
        mark_server(&s.server);
        true
    } else {
        is_zspace(s)
    }
}

// ---------------------------------------------------------------- 播放 URL 规范化

/// 兼容极影视原生 8021 的路径怪癖（等价原 nginx.conf 两条路径 rewrite）：
/// 1. `/Videos/<id>/stream.`（尾随孤点）→ `/Videos/<id>/stream`
/// 2. `/Items/<item>/<ms>/Subtitles/...` → `/Videos/<item>/<ms>/Subtitles/...`
pub fn normalize_media_url(url: &str) -> String {
    let (base, query) = match url.split_once('?') {
        Some((b, q)) => (b, Some(q)),
        None => (url, None),
    };
    let mut fixed = base.to_string();
    if fixed.ends_with("/stream.") && fixed.contains("/Videos/") {
        fixed.pop();
    }
    if let Some(pos) = fixed.find("/Items/") {
        let tail = &fixed[pos + "/Items/".len()..];
        let segs: Vec<&str> = tail.split('/').collect();
        if segs.len() >= 4 && segs[2] == "Subtitles" {
            fixed = format!("{}/Videos/{tail}", &fixed[..pos]);
        }
    }
    match query {
        Some(q) => format!("{fixed}?{q}"),
        None => fixed,
    }
}

// ---------------------------------------------------------------- 缓存定义

#[derive(Debug, Clone)]
pub(crate) struct SeriesCounts {
    pub seasons_count: i64,
    pub total_episodes: i64,
    pub seasons: Vec<(i64, i64)>, // (season_no, episode_count) 已按 season_no 升序
    pub miss: bool,
    pub exp: Instant,
}

#[derive(Debug, Clone)]
pub(crate) struct ResumeAnchor {
    pub season_no: i64,
    pub episode_no: i64,
    pub played_pct: f64,
    pub last_played: String,
}

#[derive(Debug, Clone)]
struct ResumeCacheEntry {
    map: HashMap<String, ResumeAnchor>,
    exp: Instant,
}

#[derive(Debug, Clone)]
pub(crate) struct BoxSetCacheEntry {
    pub boxsets: Vec<Item>,
    pub by_id: HashMap<String, Item>,
    pub counts: HashMap<String, i64>,
    pub child_to_boxset: HashMap<String, HashMap<String, String>>,
    pub exp: Instant,
}

#[derive(Debug, Clone)]
struct CountsCacheEntry {
    counts: Counts,
    exp: Instant,
}

static SERIES_CACHE: OnceLock<Mutex<HashMap<String, SeriesCounts>>> = OnceLock::new();
static RESUME_CACHE: OnceLock<Mutex<HashMap<String, ResumeCacheEntry>>> = OnceLock::new();
static BOXSETS_CACHE: OnceLock<Mutex<HashMap<String, BoxSetCacheEntry>>> = OnceLock::new();
static COUNTS_CACHE: OnceLock<Mutex<HashMap<String, CountsCacheEntry>>> = OnceLock::new();
static VIEWS_CACHE: OnceLock<Mutex<HashMap<String, (Vec<String>, Instant)>>> = OnceLock::new();

fn series_cache() -> &'static Mutex<HashMap<String, SeriesCounts>> {
    SERIES_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn resume_cache() -> &'static Mutex<HashMap<String, ResumeCacheEntry>> {
    RESUME_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn boxsets_cache() -> &'static Mutex<HashMap<String, BoxSetCacheEntry>> {
    BOXSETS_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn counts_cache() -> &'static Mutex<HashMap<String, CountsCacheEntry>> {
    COUNTS_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn views_cache() -> &'static Mutex<HashMap<String, (Vec<String>, Instant)>> {
    VIEWS_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn user_key(s: &Session) -> String {
    format!("{}|{}", s.server, s.user_id)
}

fn series_key(s: &Session, series_id: &str) -> String {
    format!("{}|{}|{series_id}", s.server, s.user_id)
}

/// 播放停止、标记已看或移出继续观看后立即失效该用户的 Resume 锚点缓存，保证 0 秒刷新。
pub fn invalidate_resume(s: &Session) {
    let k = user_key(s);
    if let Ok(mut g) = resume_cache().lock() {
        g.remove(&k);
    }
}

pub fn invalidate_all_for_server(server: &str) {
    let prefix = format!("{server}|");
    if let Ok(mut g) = series_cache().lock() {
        g.retain(|k, _| !k.starts_with(&prefix));
    }
    if let Ok(mut g) = resume_cache().lock() {
        g.retain(|k, _| !k.starts_with(&prefix));
    }
    if let Ok(mut g) = boxsets_cache().lock() {
        g.retain(|k, _| !k.starts_with(&prefix));
    }
    if let Ok(mut g) = counts_cache().lock() {
        g.retain(|k, _| !k.starts_with(&prefix));
    }
    if let Ok(mut g) = views_cache().lock() {
        g.retain(|k, _| !k.starts_with(&prefix));
    }
    if let Ok(mut g) = folded_library_cache().lock() {
        g.retain(|k, _| !k.starts_with(&prefix));
    }
}

// ---------------------------------------------------------------- 纯算法核心

/// 计算顺序追剧下的剩余未看集数。
///
/// - 命中 `ResumeAnchor` 时：单季或多季按 `(season_no, episode_no, played_pct >= 90)` 精确扣减；
/// - 未命中锚点时：返回总集数（不因极影视整剧广播 `Played=true` 归零）。
pub(crate) fn compute_series_unplayed(
    counts: &SeriesCounts,
    anchor: Option<&ResumeAnchor>,
) -> (i64, Option<bool>) {
    let total = counts.total_episodes.max(0);
    if total == 0 {
        return (0, None);
    }
    let Some(a) = anchor else {
        return (total, None);
    };
    if a.episode_no <= 0 {
        return (total, None);
    }
    let watched = if counts.seasons.len() <= 1 {
        if a.episode_no > total {
            return (total, None);
        }
        if a.played_pct >= 90.0 {
            a.episode_no
        } else {
            a.episode_no - 1
        }
    } else {
        let mut prior = 0i64;
        let mut cur_season_len = 0i64;
        for &(sn, cnt) in &counts.seasons {
            if sn < a.season_no {
                prior += cnt;
            } else if sn == a.season_no {
                cur_season_len = cnt;
            }
        }
        if cur_season_len <= 0 || a.episode_no > cur_season_len {
            return (total, None);
        }
        prior + if a.played_pct >= 90.0 {
            a.episode_no
        } else {
            a.episode_no - 1
        }
    };
    let unplayed = (total - watched).max(0);
    (unplayed, Some(unplayed == 0))
}

/// 计算单季剩余未看集数。
pub(crate) fn compute_season_unplayed(
    season_no: i64,
    season_eps: i64,
    anchor: Option<&ResumeAnchor>,
) -> i64 {
    let total = season_eps.max(0);
    if total == 0 {
        return 0;
    }
    let Some(a) = anchor else {
        return total;
    };
    if a.episode_no <= 0 {
        return total;
    }
    if season_no < a.season_no {
        0
    } else if season_no > a.season_no {
        total
    } else if a.episode_no > total {
        total
    } else {
        let watched = if a.played_pct >= 90.0 {
            a.episode_no
        } else {
            a.episode_no - 1
        };
        (total - watched).max(0)
    }
}

/// 按锚点修正单集列表的 `played` 字段，清除极影视整剧广播造成的未看集假绿勾。
pub(crate) fn apply_episodes_anchor(episodes: &mut [Item], anchor: &ResumeAnchor) {
    if anchor.episode_no <= 0 {
        return;
    }
    for ep in episodes.iter_mut() {
        let sn = ep.season_no.filter(|&n| n > 0).unwrap_or(1);
        let en = match ep.episode_no.filter(|&n| n > 0) {
            Some(n) => n,
            None => continue,
        };
        ep.played = match (sn, en).cmp(&(anchor.season_no, anchor.episode_no)) {
            Ordering::Less => true,
            Ordering::Equal => anchor.played_pct >= 90.0,
            Ordering::Greater => false,
        };
    }
}

/// 自然排序比较（支持数字段按数值比大小，如 "第 2 季" < "第 10 季"）。
pub(crate) fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ia = a.chars().peekable();
    let mut ib = b.chars().peekable();
    loop {
        match (ia.peek(), ib.peek()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(&ca), Some(&cb)) if ca.is_ascii_digit() && cb.is_ascii_digit() => {
                let mut na = 0u64;
                while let Some(&c) = ia.peek() {
                    if c.is_ascii_digit() {
                        na = na.saturating_mul(10).saturating_add((c as u8 - b'0') as u64);
                        ia.next();
                    } else {
                        break;
                    }
                }
                let mut nb = 0u64;
                while let Some(&c) = ib.peek() {
                    if c.is_ascii_digit() {
                        nb = nb.saturating_mul(10).saturating_add((c as u8 - b'0') as u64);
                        ib.next();
                    } else {
                        break;
                    }
                }
                let ord = na.cmp(&nb);
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(_), Some(_)) => {
                let ca = ia.next().unwrap();
                let cb = ib.next().unwrap();
                let ord = ca.to_lowercase().cmp(cb.to_lowercase());
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

/// 合集子项按上映年份升序 + 自然名升序排列（如《蝙蝠侠》2005 → 2008 → 2012，《神探夏洛克》第1→4季）。
pub(crate) fn sort_boxset_children(items: &mut [Item]) {
    items.sort_by(|a, b| {
        let ya = a.year.filter(|&y| y > 0).unwrap_or(9999);
        let yb = b.year.filter(|&y| y > 0).unwrap_or(9999);
        ya.cmp(&yb).then_with(|| {
            let na = if !a.name.is_empty() {
                a.name.as_str()
            } else {
                a.sort_name.as_deref().unwrap_or("")
            };
            let nb = if !b.name.is_empty() {
                b.name.as_str()
            } else {
                b.sort_name.as_deref().unwrap_or("")
            };
            natural_cmp(na, nb)
        })
    });
}

fn sort_boxsets_list(items: &mut [Item], sort_by: Option<&str>, sort_order: Option<&str>) {
    let field = sort_by
        .and_then(|s| s.split(',').next())
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|| "sortname".into());
    let desc = sort_order
        .map(|s| s.eq_ignore_ascii_case("descending"))
        .unwrap_or_else(|| matches!(field.as_str(), "datecreated" | "datelastcontentadded"));

    items.sort_by(|a, b| {
        let mut ord = match field.as_str() {
            "datecreated" | "datelastcontentadded" => a
                .date_updated
                .as_deref()
                .unwrap_or("")
                .cmp(b.date_updated.as_deref().unwrap_or("")),
            "premieredate" | "productionyear" => a
                .year
                .filter(|&y| y > 0)
                .unwrap_or(9999)
                .cmp(&b.year.filter(|&y| y > 0).unwrap_or(9999)),
            _ => Ordering::Equal,
        };
        if ord == Ordering::Equal {
            let ka = a
                .sort_name
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&a.name);
            let kb = b
                .sort_name
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&b.name);
            ord = natural_cmp(ka, kb);
        }
        if desc { ord.reverse() } else { ord }
    });
}

/// 原地保序折叠：首次命中某合集子项时替换为对应的 `BoxSet` 卡片，后续同合集子项去重跳过。
pub(crate) fn collapse_items_in_place(
    items: Vec<Item>,
    child_map: &HashMap<String, String>,
    by_id: &HashMap<String, Item>,
) -> Vec<Item> {
    if child_map.is_empty() {
        return items;
    }
    let mut emitted_boxsets: HashSet<String> = HashSet::new();
    let mut out = Vec::with_capacity(items.len());
    for it in items {
        if it.type_ == "BoxSet" {
            if emitted_boxsets.insert(it.id.clone()) {
                let mut bs = it;
                bs.unplayed_item_count = 0;
                out.push(bs);
            }
            continue;
        }
        if let Some(bs_id) = child_map.get(&it.id) {
            if emitted_boxsets.insert(bs_id.clone()) {
                if let Some(bs) = by_id.get(bs_id) {
                    out.push(bs.clone());
                } else {
                    out.push(it);
                }
            }
            continue;
        }
        out.push(it);
    }
    out
}

// ---------------------------------------------------------------- 网络数据获取

fn fetch_resume_map(client: &EmbyClient, s: &Session) -> HashMap<String, ResumeAnchor> {
    let key = user_key(s);
    if let Ok(g) = resume_cache().lock() {
        if let Some(e) = g.get(&key) {
            if Instant::now() < e.exp {
                return e.map.clone();
            }
        }
    }
    let u = format!(
        "{}/Users/{}/Items/Resume?Limit=50&MediaTypes=Video&Recursive=true",
        s.server,
        url_enc(&s.user_id)
    );
    let mut map: HashMap<String, ResumeAnchor> = HashMap::new();
    let ok = match client.get_bytes(s, &u) {
        Ok(b) => {
            if let Ok(j) = serde_json::from_slice::<Value>(&b) {
                if let Some(arr) = j["Items"].as_array() {
                    for it in arr {
                        if it["Type"].as_str() != Some("Episode") {
                            continue;
                        }
                        let Some(sid) = it["SeriesId"].as_str().filter(|v| !v.is_empty()) else {
                            continue;
                        };
                        let ep = it["IndexNumber"].as_i64().unwrap_or(0);
                        if ep <= 0 {
                            continue;
                        }
                        let season = it["ParentIndexNumber"]
                            .as_i64()
                            .filter(|&n| n > 0)
                            .unwrap_or(1);
                        let ud = &it["UserData"];
                        let mut pct = ud["PlayedPercentage"].as_f64().unwrap_or(-1.0);
                        if pct < 0.0 {
                            let pos = ud["PlaybackPositionTicks"].as_f64().unwrap_or(0.0);
                            let rt = it["RunTimeTicks"].as_f64().unwrap_or(0.0);
                            pct = if rt > 0.0 { pos * 100.0 / rt } else { 0.0 };
                        }
                        let last = ud["LastPlayedDate"]
                            .as_str()
                            .unwrap_or_default()
                            .to_string();
                        let replace = match map.get(sid) {
                            None => true,
                            Some(prev) => {
                                if !last.is_empty() {
                                    prev.last_played.is_empty() || last > prev.last_played
                                } else {
                                    prev.last_played.is_empty()
                                        && (season, ep) > (prev.season_no, prev.episode_no)
                                }
                            }
                        };
                        if replace {
                            map.insert(
                                sid.to_string(),
                                ResumeAnchor {
                                    season_no: season,
                                    episode_no: ep,
                                    played_pct: pct,
                                    last_played: last,
                                },
                            );
                        }
                    }
                }
                true
            } else {
                false
            }
        }
        Err(_) => false,
    };
    let ttl = if ok { RESUME_TTL } else { RESUME_MISS_TTL };
    if let Ok(mut g) = resume_cache().lock() {
        g.insert(
            key,
            ResumeCacheEntry {
                map: map.clone(),
                exp: Instant::now() + ttl,
            },
        );
    }
    map
}

fn summarize_seasons_json(items: &[Value]) -> SeriesCounts {
    let mut total = 0i64;
    let mut seasons = Vec::with_capacity(items.len());
    for (idx, it) in items.iter().enumerate() {
        let typ = it["Type"].as_str().unwrap_or("");
        if !typ.is_empty() && typ != "Season" {
            continue;
        }
        let c = it["ChildCount"].as_i64().unwrap_or(0);
        if c > 0 {
            total += c;
            let sn = it["IndexNumber"]
                .as_i64()
                .filter(|&n| n > 0)
                .unwrap_or((idx + 1) as i64);
            seasons.push((sn, c));
        }
    }
    seasons.sort_by_key(|&(sn, _)| sn);
    SeriesCounts {
        seasons_count: seasons.len() as i64,
        total_episodes: total,
        seasons,
        miss: total == 0,
        exp: Instant::now() + if total > 0 { SERIES_TTL } else { SERIES_MISS_TTL },
    }
}

fn get_cached_series_counts(s: &Session, series_id: &str) -> Option<SeriesCounts> {
    let k = series_key(s, series_id);
    series_cache()
        .lock()
        .ok()
        .and_then(|g| g.get(&k).cloned())
        .filter(|e| Instant::now() < e.exp)
}

fn put_series_counts(s: &Session, series_id: &str, entry: SeriesCounts) {
    let k = series_key(s, series_id);
    if let Ok(mut g) = series_cache().lock() {
        if g.len() > 2048 {
            let now = Instant::now();
            g.retain(|_, v| now < v.exp);
        }
        g.insert(k, entry);
    }
}

fn fetch_series_counts_one(client: &EmbyClient, s: &Session, series_id: &str) -> SeriesCounts {
    if let Some(hit) = get_cached_series_counts(s, series_id) {
        return hit;
    }
    let u = format!(
        "{}/Shows/{}/Seasons?UserId={}&Fields=ChildCount",
        s.server,
        url_enc(series_id),
        url_enc(&s.user_id)
    );
    let entry = match client.get_bytes(s, &u) {
        Ok(b) => serde_json::from_slice::<Value>(&b)
            .ok()
            .and_then(|j| j["Items"].as_array().map(|arr| summarize_seasons_json(arr)))
            .unwrap_or(SeriesCounts {
                seasons_count: 0,
                total_episodes: 0,
                seasons: Vec::new(),
                miss: true,
                exp: Instant::now() + SERIES_MISS_TTL,
            }),
        Err(_) => SeriesCounts {
            seasons_count: 0,
            total_episodes: 0,
            seasons: Vec::new(),
            miss: true,
            exp: Instant::now() + SERIES_MISS_TTL,
        },
    };
    put_series_counts(s, series_id, entry.clone());
    entry
}

fn fetch_real_view_ids(client: &EmbyClient, s: &Session) -> Vec<String> {
    let key = user_key(s);
    if let Ok(g) = views_cache().lock() {
        if let Some((ids, exp)) = g.get(&key) {
            if Instant::now() < *exp {
                return ids.clone();
            }
        }
    }
    let u = format!("{}/Users/{}/Views", s.server, url_enc(&s.user_id));
    let ids: Vec<String> = client
        .fetch_page(s, &u)
        .map(|p| {
            p.items
                .into_iter()
                .filter(|v| is_zspace_class_id(&v.id))
                .map(|v| v.id)
                .collect()
        })
        .unwrap_or_default();
    if !ids.is_empty() {
        if let Ok(mut g) = views_cache().lock() {
            g.insert(key, (ids.clone(), Instant::now() + BOXSETS_TTL));
        }
    }
    ids
}

fn record_real_view_ids(s: &Session, views: &[Item]) {
    let ids: Vec<String> = views
        .iter()
        .filter(|v| is_zspace_class_id(&v.id))
        .map(|v| v.id.clone())
        .collect();
    if !ids.is_empty() {
        if let Ok(mut g) = views_cache().lock() {
            g.insert(user_key(s), (ids, Instant::now() + BOXSETS_TTL));
        }
    }
}

fn fetch_boxsets_cache(client: &EmbyClient, s: &Session) -> BoxSetCacheEntry {
    let key = user_key(s);
    if let Ok(g) = boxsets_cache().lock() {
        if let Some(e) = g.get(&key) {
            if Instant::now() < e.exp {
                return e.clone();
            }
        }
    }

    let view_ids = fetch_real_view_ids(client, s);
    let mut boxsets: Vec<Item> = Vec::new();
    let mut by_id: HashMap<String, Item> = HashMap::new();
    let mut counts: HashMap<String, i64> = HashMap::new();
    let mut child_to_boxset: HashMap<String, HashMap<String, String>> = HashMap::new();

    // 1. 分批并发（4 路）查询每个真实库的 BoxSet 列表
    let mut found_pairs: Vec<(String, Item)> = Vec::new();
    for chunk in view_ids.chunks(BATCH_CONCURRENCY) {
        let mut handles = Vec::with_capacity(chunk.len());
        for vid in chunk {
            let c = client.clone();
            let sess = s.clone();
            let vid_s = vid.clone();
            handles.push(std::thread::spawn(move || {
                let u = format!(
                    "{}/Users/{}/Items?ParentId={}&IncludeItemTypes=BoxSet&Limit=100&Fields={CARD_FIELDS}",
                    sess.server,
                    url_enc(&sess.user_id),
                    url_enc(&vid_s)
                );
                let items = c
                    .fetch_page(&sess, &u)
                    .map(|p| {
                        p.items
                            .into_iter()
                            .filter(|it| it.type_ == "BoxSet")
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                (vid_s, items)
            }));
        }
        for h in handles {
            if let Ok((vid_s, items)) = h.join() {
                for mut bs in items {
                    bs.unplayed_item_count = 0;
                    if !by_id.contains_key(&bs.id) {
                        by_id.insert(bs.id.clone(), bs.clone());
                        boxsets.push(bs.clone());
                    }
                    found_pairs.push((vid_s.clone(), bs));
                }
            }
        }
    }

    // 2. 分批并发（4 路）拉取每个 BoxSet 的子项 ID 与真实子项数量
    for chunk in found_pairs.chunks(BATCH_CONCURRENCY) {
        let mut handles = Vec::with_capacity(chunk.len());
        for (vid, bs) in chunk {
            let c = client.clone();
            let sess = s.clone();
            let vid_s = vid.clone();
            let bs_id = bs.id.clone();
            handles.push(std::thread::spawn(move || {
                let u = format!(
                    "{}/Users/{}/Items?ParentId={}&Limit=100",
                    sess.server,
                    url_enc(&sess.user_id),
                    url_enc(&bs_id)
                );
                let child_ids: Vec<String> = c
                    .fetch_page(&sess, &u)
                    .map(|p| p.items.into_iter().map(|it| it.id).collect())
                    .unwrap_or_default();
                (vid_s, bs_id, child_ids)
            }));
        }
        for h in handles {
            if let Ok((vid_s, bs_id, child_ids)) = h.join() {
                if !child_ids.is_empty() {
                    counts.insert(bs_id.clone(), child_ids.len() as i64);
                    let map = child_to_boxset.entry(vid_s).or_default();
                    for cid in child_ids {
                        map.insert(cid, bs_id.clone());
                    }
                }
            }
        }
    }

    sort_boxsets_list(&mut boxsets, Some("SortName"), Some("Ascending"));
    let ttl = if view_ids.is_empty() {
        BOXSETS_MISS_TTL
    } else {
        BOXSETS_TTL
    };
    let entry = BoxSetCacheEntry {
        boxsets,
        by_id,
        counts,
        child_to_boxset,
        exp: Instant::now() + ttl,
    };
    if let Ok(mut g) = boxsets_cache().lock() {
        g.insert(key, entry.clone());
    }
    entry
}

// ---------------------------------------------------------------- 对外集成入口

/// `views()` 出口：探测极影视特征，并在存在合集时幂等追加虚拟「合集」视图。
pub fn augment_views(client: &EmbyClient, s: &Session, views: &mut Vec<Item>) {
    if !mark_if_zspace_views(s, views) {
        return;
    }
    record_real_view_ids(s, views);
    let already_has = views.iter().any(|v| {
        v.id == VIRTUAL_BOXSETS_ID || v.collection_type.as_deref() == Some("boxsets")
    });
    if already_has {
        return;
    }
    let cache = fetch_boxsets_cache(client, s);
    if cache.boxsets.is_empty() {
        return;
    }
    views.push(Item {
        id: VIRTUAL_BOXSETS_ID.to_string(),
        name: "合集".to_string(),
        type_: "CollectionFolder".to_string(),
        is_folder: true,
        has_primary: false,
        collection_type: Some("boxsets".to_string()),
        ..Default::default()
    });
}

/// 批量为极影视列表中的 `Series` 补全剩余未看集数（含 Resume 锚点扣减）与已看状态。
pub fn enrich_series_items(client: &EmbyClient, s: &Session, items: &mut [Item]) {
    if items.is_empty() {
        return;
    }
    let any_zspace_id = items.iter().any(|it| is_zspace_item_id(&it.id));
    if any_zspace_id {
        mark_server(&s.server);
    }
    if !is_zspace(s) {
        return;
    }

    let mut need_series_ids: Vec<String> = Vec::new();
    let mut has_any_series = false;
    for it in items.iter() {
        if it.type_ == "Series" && is_zspace_item_id(&it.id) {
            has_any_series = true;
            if get_cached_series_counts(s, &it.id).is_none()
                && !need_series_ids.contains(&it.id)
            {
                need_series_ids.push(it.id.clone());
            }
        }
    }
    if !has_any_series {
        return;
    }

    let resume_map = fetch_resume_map(client, s);

    // 预算内并发拉取未缓存的剧集季数/总集数
    if !need_series_ids.is_empty() {
        let deadline = Instant::now() + LIST_BUDGET;
        let cap = need_series_ids.len().min(MAX_COLD_SERIES_FETCH);
        for chunk in need_series_ids[..cap].chunks(BATCH_CONCURRENCY) {
            if Instant::now() > deadline {
                break;
            }
            let mut handles = Vec::with_capacity(chunk.len());
            for sid in chunk {
                let c = client.clone();
                let sess = s.clone();
                let sid_s = sid.clone();
                handles.push(std::thread::spawn(move || {
                    let _ = fetch_series_counts_one(&c, &sess, &sid_s);
                }));
            }
            for h in handles {
                let _ = h.join();
            }
        }
    }

    for it in items.iter_mut() {
        if it.type_ == "BoxSet" {
            it.unplayed_item_count = 0;
            continue;
        }
        if it.type_ != "Series" || !is_zspace_item_id(&it.id) {
            continue;
        }
        let anchor = resume_map.get(&it.id);
        if let Some(counts) = get_cached_series_counts(s, &it.id) {
            if !counts.miss && counts.total_episodes > 0 {
                let (unplayed, played_override) = compute_series_unplayed(&counts, anchor);
                it.unplayed_item_count = unplayed;
                if let Some(p) = played_override {
                    it.played = p;
                }
            }
        }
    }
}

/// 虚拟「合集」库（`virtual_boxsets`）的 `Latest` 列表（供首页媒体库 4 合 1 拼图与书架使用）。
pub fn latest_virtual_boxsets(client: &EmbyClient, s: &Session, limit: usize) -> Vec<Item> {
    let mut list = fetch_boxsets_cache(client, s).boxsets;
    list.truncate(limit.max(1));
    filter_blocked(list)
}

/// 虚拟「合集」库或全局 `collections()` 列表查询。
pub fn list_virtual_boxsets(client: &EmbyClient, s: &Session, q: Option<&ItemQuery>) -> Page {
    let mut list = filter_blocked(fetch_boxsets_cache(client, s).boxsets);
    if let Some(query) = q {
        sort_boxsets_list(&mut list, query.sort_by.as_deref(), query.sort_order.as_deref());
        if query.needs_local_filter() {
            list.retain(|it| query.matches(it));
        }
        let total = list.len() as i64;
        let start = query.start_index.unwrap_or(0).min(list.len());
        let limit = query.limit.unwrap_or(SERVER_PAGE_CAP).max(1);
        let end = (start + limit).min(list.len());
        return Page {
            items: list[start..end].to_vec(),
            total,
        };
    }
    let total = list.len() as i64;
    Page { items: list, total }
}

/// 首页各真实库 `Latest` 列表：有合集的库原地折叠并补齐剧集角标。
pub fn postprocess_latest(
    client: &EmbyClient,
    s: &Session,
    parent_id: &str,
    items: &mut Vec<Item>,
    limit: usize,
) {
    if !mark_if_zspace_id(s, parent_id) {
        return;
    }
    if is_zspace_class_id(parent_id) {
        let cache = fetch_boxsets_cache(client, s);
        if let Some(child_map) = cache.child_to_boxset.get(parent_id) {
            if !child_map.is_empty() {
                let taken = std::mem::take(items);
                *items = collapse_items_in_place(taken, child_map, &cache.by_id);
                items.truncate(limit.max(1));
            }
        }
    }
    enrich_series_items(client, s, items);
}

/// 媒体库网格 `items()` 出口：有合集的真实库在无定向筛选时原地折叠（防跨页重复）并补齐剧集角标。
pub fn postprocess_library_page(
    client: &EmbyClient,
    s: &Session,
    parent_id: &str,
    q: &ItemQuery,
    raw_base_url: &str,
    page: &mut Page,
) {
    if !mark_if_zspace_id(s, parent_id) && !page.items.iter().any(|it| is_zspace_item_id(&it.id)) {
        return;
    }
    if is_zspace_class_id(parent_id) && !q.needs_local_filter() && q.studio_ids.is_empty() {
        let cache = fetch_boxsets_cache(client, s);
        if let Some(child_map) = cache.child_to_boxset.get(parent_id) {
            if !child_map.is_empty() {
                let start = q.start_index.unwrap_or(0);
                let limit = q.limit.unwrap_or(SERVER_PAGE_CAP).max(1);
                let need_full = (start > 0 || (page.items.len() as i64) < page.total)
                    && page.total > 0
                    && (page.total as usize) <= MAX_COLLAPSE_FETCH;

                let folded_key = format!(
                    "{}|{}|{}|{}",
                    user_key(s),
                    parent_id,
                    q.sort_by.as_deref().unwrap_or(""),
                    q.sort_order.as_deref().unwrap_or("")
                );
                let cached_folded = if need_full {
                    folded_library_cache()
                        .lock()
                        .ok()
                        .and_then(|g| {
                            g.get(&folded_key)
                                .filter(|(at, _)| at.elapsed() < FOLDED_PAGE_TTL)
                                .map(|(_, v)| v.clone())
                        })
                } else {
                    None
                };

                let mut folded = if let Some(hit) = cached_folded {
                    hit
                } else {
                    let full_items = if need_full {
                        // 整库拉取折叠防跨页重复，并缓存 30s 避免连续翻页重复拉全库
                        let full_url = format!("{raw_base_url}&Limit={MAX_COLLAPSE_FETCH}");
                        client
                            .fetch_page(s, &full_url)
                            .map(|p| filter_blocked(p.items))
                            .unwrap_or_else(|_| std::mem::take(&mut page.items))
                    } else {
                        std::mem::take(&mut page.items)
                    };
                    let f = collapse_items_in_place(full_items, child_map, &cache.by_id);
                    if need_full {
                        if let Ok(mut g) = folded_library_cache().lock() {
                            if g.len() >= 32 {
                                g.clear();
                            }
                            g.insert(folded_key, (Instant::now(), f.clone()));
                        }
                    }
                    f
                };
                let new_total = folded.len() as i64;
                if need_full {
                    let s_idx = start.min(folded.len());
                    let e_idx = (s_idx + limit).min(folded.len());
                    folded = folded[s_idx..e_idx].to_vec();
                }
                page.items = folded;
                page.total = new_total;
            }
        }
    }
    enrich_series_items(client, s, &mut page.items);
}

/// 合集详情子项清单：按上映年份 + 自然名升序排列，并对子剧集补全集数角标。
pub fn postprocess_collection_items(
    client: &EmbyClient,
    s: &Session,
    boxset_id: &str,
    items: &mut [Item],
) {
    if !mark_if_zspace_id(s, boxset_id) {
        return;
    }
    sort_boxset_children(items);
    enrich_series_items(client, s, items);
}

/// 剧集/合集详情页修正：
/// - `Series`：补齐季数 `child_count`、按 Resume 锚点修正追剧中误标的 `played`；
/// - `BoxSet`：修正极影视虚标的 `child_count = 1` 为真实子项数。
pub fn patch_item_detail(
    client: &EmbyClient,
    s: &Session,
    item_id: &str,
    item_type: &str,
    child_count: &mut Option<i64>,
    played: &mut bool,
) {
    if !mark_if_zspace_id(s, item_id) {
        return;
    }
    match item_type {
        "Series" => {
            let counts = fetch_series_counts_one(client, s, item_id);
            if !counts.miss && counts.seasons_count > 0 {
                *child_count = Some(counts.seasons_count);
                let resume_map = fetch_resume_map(client, s);
                if let Some(anchor) = resume_map.get(item_id) {
                    let (_, played_override) = compute_series_unplayed(&counts, Some(anchor));
                    if let Some(p) = played_override {
                        *played = p;
                    }
                }
            }
        }
        "BoxSet" => {
            let cache = fetch_boxsets_cache(client, s);
            if let Some(&real_cnt) = cache.counts.get(item_id) {
                if real_cnt > 0 {
                    *child_count = Some(real_cnt);
                }
            }
        }
        _ => {}
    }
}

/// 季列表出口：顺手预热 `SeriesCounts` 缓存并按 Resume 锚点补齐每季 `unplayed`。
pub fn patch_seasons(
    client: &EmbyClient,
    s: &Session,
    series_id: &str,
    seasons: &mut [SeasonInfo],
) {
    if !mark_if_zspace_id(s, series_id) || seasons.is_empty() {
        return;
    }
    // 预热 SeriesCounts 缓存
    let mut total = 0i64;
    let mut pairs = Vec::with_capacity(seasons.len());
    for (idx, se) in seasons.iter().enumerate() {
        if se.child_count > 0 {
            total += se.child_count;
            let sn = se.index_no.filter(|&n| n > 0).unwrap_or((idx + 1) as i64);
            pairs.push((sn, se.child_count));
        }
    }
    pairs.sort_by_key(|&(sn, _)| sn);
    if total > 0 {
        put_series_counts(
            s,
            series_id,
            SeriesCounts {
                seasons_count: pairs.len() as i64,
                total_episodes: total,
                seasons: pairs,
                miss: false,
                exp: Instant::now() + SERIES_TTL,
            },
        );
    }

    let resume_map = fetch_resume_map(client, s);
    let anchor = resume_map.get(series_id);
    for (idx, se) in seasons.iter_mut().enumerate() {
        if se.child_count <= 0 {
            continue;
        }
        let sn = se.index_no.filter(|&n| n > 0).unwrap_or((idx + 1) as i64);
        if anchor.is_some() || se.unplayed <= 0 {
            se.unplayed = compute_season_unplayed(sn, se.child_count, anchor);
        }
    }
}

/// 单集列表出口：仅对极影视且命中 Resume 锚点的在追剧集，按顺序追剧清理未看集假绿勾。
pub fn patch_episodes_played(
    client: &EmbyClient,
    s: &Session,
    series_id: &str,
    episodes: &mut [Item],
) {
    if episodes.is_empty() {
        return;
    }
    if !mark_if_zspace_id(s, series_id) && !episodes.iter().any(|e| is_zspace_item_id(&e.id)) {
        return;
    }
    let resume_map = fetch_resume_map(client, s);
    let Some(anchor) = resume_map.get(series_id) else {
        return;
    };
    apply_episodes_anchor(episodes, anchor);
}

/// `/Items/Counts` 兜底：补齐极影视缺失的 `EpisodeCount` 与真实的 `MovieCount` / `SeriesCount`。
pub fn enrich_counts(client: &EmbyClient, s: &Session, counts: &mut Counts) {
    if !is_zspace(s) {
        return;
    }
    if counts.episode > 0 {
        return;
    }
    let key = user_key(s);
    if let Ok(g) = counts_cache().lock() {
        if let Some(e) = g.get(&key) {
            if Instant::now() < e.exp {
                *counts = e.counts.clone();
                return;
            }
        }
    }

    let query_total = |typ: &str| -> Option<u64> {
        let u = format!(
            "{}/Users/{}/Items?Recursive=true&IncludeItemTypes={typ}&Limit=0",
            s.server,
            url_enc(&s.user_id)
        );
        let b = client.get_bytes(s, &u).ok()?;
        let j: Value = serde_json::from_slice(&b).ok()?;
        j["TotalRecordCount"].as_u64()
    };
    if let Some(m) = query_total("Movie") {
        if m > counts.movie {
            counts.movie = m;
        }
    }
    if let Some(sr) = query_total("Series") {
        if sr > counts.series {
            counts.series = sr;
        }
    }
    // 汇总剧集总集数（先读缓存，再在预算内补拉）
    let u_series = format!(
        "{}/Users/{}/Items?Recursive=true&IncludeItemTypes=Series&Limit=200",
        s.server,
        url_enc(&s.user_id)
    );
    if let Ok(page) = client.fetch_page(s, &u_series) {
        let mut items = page.items;
        enrich_series_items(client, s, &mut items);
        let mut ep_sum = 0u64;
        for it in &items {
            if let Some(c) = get_cached_series_counts(s, &it.id) {
                if !c.miss && c.total_episodes > 0 {
                    ep_sum += c.total_episodes as u64;
                }
            }
        }
        if ep_sum > 0 {
            counts.episode = ep_sum;
        }
    }
    let bs_len = fetch_boxsets_cache(client, s).boxsets.len() as u64;
    if bs_len > 0 {
        counts.boxset = bs_len;
    }
    if let Ok(mut g) = counts_cache().lock() {
        g.insert(
            key,
            CountsCacheEntry {
                counts: counts.clone(),
                exp: Instant::now() + COUNTS_TTL,
            },
        );
    }
}

/// `/Items/{id}/Similar` 兜底：严格限定同库 `class_<uuid>` 防混入其他敏感库，按共享类型排序。
pub fn fallback_similar(
    client: &EmbyClient,
    s: &Session,
    item_id: &str,
    limit: usize,
) -> Vec<Item> {
    if !mark_if_zspace_id(s, item_id) {
        return Vec::new();
    }
    let Some(lib_id) = library_id_from_item_id(item_id) else {
        return Vec::new();
    };
    // 先取目标条目的 Genres
    let detail_u = format!(
        "{}/Users/{}/Items/{}?Fields=Genres",
        s.server,
        url_enc(&s.user_id),
        url_enc(item_id)
    );
    let target_genres: HashSet<String> = client
        .get_bytes(s, &detail_u)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|j| {
            j["Genres"].as_array().map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|g| g.to_ascii_lowercase())
                    .collect()
            })
        })
        .unwrap_or_default();

    let lib_u = format!(
        "{}/Users/{}/Items?ParentId={}&Recursive=true&IncludeItemTypes=Movie,Series&Limit=80&Fields={CARD_FIELDS}",
        s.server,
        url_enc(&s.user_id),
        url_enc(&lib_id)
    );
    let Ok(page) = client.fetch_page(s, &lib_u) else {
        return Vec::new();
    };
    let mut candidates: Vec<(usize, Item)> = filter_blocked(page.items)
        .into_iter()
        .filter(|it| it.id != item_id && it.type_ != "BoxSet")
        .map(|it| {
            let shared = it
                .genres
                .iter()
                .filter(|g| target_genres.contains(&g.to_ascii_lowercase()))
                .count();
            (shared, it)
        })
        .collect();

    // 共享类型数降序 + 评分降序（优先推荐真正同类型高分佳作）
    candidates.sort_by(|(sa, a), (sb, b)| {
        sb.cmp(sa).then_with(|| {
            b.rating
                .unwrap_or(0.0)
                .partial_cmp(&a.rating.unwrap_or(0.0))
                .unwrap_or(Ordering::Equal)
        })
    });
    let mut out: Vec<Item> = candidates
        .into_iter()
        .take(limit.max(1))
        .map(|(_, it)| it)
        .collect();
    enrich_series_items(client, s, &mut out);
    out
}

/// 极影视 `/Genres` 404 兜底：从该库前 100 条物品的 `Genres` 字段去重提取类型列表。
pub fn fallback_genres(client: &EmbyClient, s: &Session, parent_id: &str) -> Vec<String> {
    if !mark_if_zspace_id(s, parent_id) || !is_zspace_class_id(parent_id) {
        return Vec::new();
    }
    let u = format!(
        "{}/Users/{}/Items?ParentId={}&Recursive=true&IncludeItemTypes=Movie,Series&Limit=100&Fields=Genres",
        s.server,
        url_enc(&s.user_id),
        url_enc(parent_id)
    );
    let Ok(b) = client.get_bytes(s, &u) else {
        return Vec::new();
    };
    let Ok(j) = serde_json::from_slice::<Value>(&b) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    if let Some(arr) = j["Items"].as_array() {
        for it in arr {
            if let Some(gs) = it["Genres"].as_array() {
                for g in gs.iter().filter_map(Value::as_str) {
                    let t = g.trim();
                    if !t.is_empty() && seen.insert(t.to_string()) {
                        out.push(t.to_string());
                    }
                }
            }
        }
    }
    out.sort();
    out
}

/// 解析 `/Users/{uid}/Items/Latest` 顶层数组（便于复用于测试/回退）。
#[allow(dead_code)]
pub(crate) fn parse_latest_raw(bytes: &[u8]) -> Result<Vec<Item>, serde_json::Error> {
    let raws: Vec<RawItem> = serde_json::from_slice(bytes)?;
    Ok(raws.into_iter().map(from_raw).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_item(id: &str, name: &str, typ: &str, year: Option<i64>) -> Item {
        Item {
            id: id.to_string(),
            name: name.to_string(),
            type_: typ.to_string(),
            year,
            ..Default::default()
        }
    }

    #[test]
    fn zspace_id_detection_and_library_extraction() {
        let lib = "class_2f4ed1c1-6102-4730-8139-25a645675926";
        let col = "collection_8a8b77b2f827e58_11cb27a4-4977-4297-929a-8576393c1bd9";
        let vid = "video_7001ef5a546b012_8a8b77b2f827e58_11cb27a4-4977-4297-929a-8576393c1bd9";

        assert!(is_zspace_class_id(lib));
        assert!(is_zspace_item_id(col));
        assert!(is_zspace_item_id(vid));
        assert!(is_zspace_item_id(VIRTUAL_BOXSETS_ID));
        assert!(!is_zspace_item_id("123456"));
        assert!(!is_zspace_item_id("abc_not_uuid"));

        assert_eq!(
            library_id_from_item_id(col).as_deref(),
            Some("class_11cb27a4-4977-4297-929a-8576393c1bd9")
        );
        assert_eq!(
            library_id_from_item_id(vid).as_deref(),
            Some("class_11cb27a4-4977-4297-929a-8576393c1bd9")
        );
    }

    #[test]
    fn compute_unplayed_single_and_multi_season_with_resume_anchor() {
        // 龙珠GT：单季 64 集，正看到 S1E48 的 7.44% -> 剩余 17 集，Played=false
        let gt = SeriesCounts {
            seasons_count: 1,
            total_episodes: 64,
            seasons: vec![(1, 64)],
            miss: false,
            exp: Instant::now() + SERIES_TTL,
        };
        let a_mid = ResumeAnchor {
            season_no: 1,
            episode_no: 48,
            played_pct: 7.44,
            last_played: String::new(),
        };
        assert_eq!(compute_series_unplayed(&gt, Some(&a_mid)), (17, Some(false)));

        // E64 看到 95% -> 剩余 0 集，Played=true
        let a_end = ResumeAnchor {
            season_no: 1,
            episode_no: 64,
            played_pct: 95.0,
            last_played: String::new(),
        };
        assert_eq!(compute_series_unplayed(&gt, Some(&a_end)), (0, Some(true)));

        // 无锚点（龙珠超）-> 返回总集数且不覆写 Played
        assert_eq!(compute_series_unplayed(&gt, None), (64, None));

        // 多季（S1=10, S2=12，正看到 S2E3 20%）-> 已看 10+2=12，剩余 10
        let multi = SeriesCounts {
            seasons_count: 2,
            total_episodes: 22,
            seasons: vec![(1, 10), (2, 12)],
            miss: false,
            exp: Instant::now() + SERIES_TTL,
        };
        let a_s2 = ResumeAnchor {
            season_no: 2,
            episode_no: 3,
            played_pct: 20.0,
            last_played: String::new(),
        };
        assert_eq!(compute_series_unplayed(&multi, Some(&a_s2)), (10, Some(false)));
        assert_eq!(compute_season_unplayed(1, 10, Some(&a_s2)), 0);
        assert_eq!(compute_season_unplayed(2, 12, Some(&a_s2)), 10);
    }

    #[test]
    fn patch_episodes_clears_false_played_after_anchor() {
        let mut eps: Vec<Item> = (1..=64)
            .map(|n| Item {
                id: format!("ep_{n}"),
                type_: "Episode".into(),
                season_no: Some(1),
                episode_no: Some(n),
                played: true, // 模拟极影视整剧广播假绿勾
                ..Default::default()
            })
            .collect();
        let anchor = ResumeAnchor {
            season_no: 1,
            episode_no: 48,
            played_pct: 7.44,
            last_played: String::new(),
        };
        apply_episodes_anchor(&mut eps, &anchor);
        assert!(eps[0].played); // E1
        assert!(eps[46].played); // E47
        assert!(!eps[47].played); // E48
        assert!(!eps[48].played); // E49
        assert!(!eps[63].played); // E64
    }

    #[test]
    fn collapse_preserves_order_and_deduplicates_boxset_children() {
        let bs = mk_item("bs_batman", "蝙蝠侠（系列）", "BoxSet", None);
        let mut by_id = HashMap::new();
        by_id.insert(bs.id.clone(), bs);
        let mut child_map = HashMap::new();
        for cid in ["m1", "m2", "m3"] {
            child_map.insert(cid.to_string(), "bs_batman".to_string());
        }
        let items = vec![
            mk_item("m2", "黑暗骑士崛起", "Movie", Some(2012)),
            mk_item("m0", "独立电影A", "Movie", Some(2026)),
            mk_item("m1", "侠影之谜", "Movie", Some(2005)),
            mk_item("m3", "黑暗骑士", "Movie", Some(2008)),
            mk_item("m4", "独立电影B", "Movie", Some(2025)),
        ];
        let out = collapse_items_in_place(items, &child_map, &by_id);
        let ids: Vec<&str> = out.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, vec!["bs_batman", "m0", "m4"]);
    }

    #[test]
    fn sort_boxset_children_chronologically_and_naturally() {
        let mut batman = vec![
            mk_item("b2", "黑暗骑士", "Movie", Some(2008)),
            mk_item("b3", "黑暗骑士崛起", "Movie", Some(2012)),
            mk_item("b1", "侠影之谜", "Movie", Some(2005)),
        ];
        sort_boxset_children(&mut batman);
        let years: Vec<Option<i64>> = batman.iter().map(|i| i.year).collect();
        assert_eq!(years, vec![Some(2005), Some(2008), Some(2012)]);

        let mut seasons = vec![
            mk_item("s10", "剧集 第 10 季", "Series", Some(2020)),
            mk_item("s2", "剧集 第 2 季", "Series", Some(2020)),
            mk_item("s1", "剧集 第 1 季", "Series", Some(2020)),
        ];
        sort_boxset_children(&mut seasons);
        let ids: Vec<&str> = seasons.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, vec!["s1", "s2", "s10"]);
    }

    #[test]
    fn normalize_media_url_fixes_trailing_dot_and_subtitle_path() {
        assert_eq!(
            normalize_media_url("http://192.168.31.61:8021/Videos/v1/stream.?static=true&api_key=k"),
            "http://192.168.31.61:8021/Videos/v1/stream?static=true&api_key=k"
        );
        assert_eq!(
            normalize_media_url("http://192.168.31.61:8021/Videos/v1/stream.mkv?static=true"),
            "http://192.168.31.61:8021/Videos/v1/stream.mkv?static=true"
        );
        assert_eq!(
            normalize_media_url(
                "http://192.168.31.61:8021/Items/v1/ms1/Subtitles/3/0/Stream.srt?api_key=k"
            ),
            "http://192.168.31.61:8021/Videos/v1/ms1/Subtitles/3/0/Stream.srt?api_key=k"
        );
    }

    #[test]
    #[ignore = "requires ZSPACE_TEST_SERVER / ZSPACE_TEST_UID / ZSPACE_TEST_TOKEN env vars"]
    fn live_zspace_8021_e2e() {
        let server = std::env::var("ZSPACE_TEST_SERVER").expect("ZSPACE_TEST_SERVER");
        let user_id = std::env::var("ZSPACE_TEST_UID").expect("ZSPACE_TEST_UID");
        let token = std::env::var("ZSPACE_TEST_TOKEN").expect("ZSPACE_TEST_TOKEN");
        let s = Session {
            server,
            token,
            user_id,
            device_id: "asukacine-e2e".into(),
            source_kind: "emby".into(),
        };
        let c = EmbyClient::new("2.1.0");

        // 1. Views 自动注入虚拟「合集」库
        let views = c.views(&s).expect("views");
        println!("[1] Views count={}", views.len());
        assert!(views.iter().any(|v| v.id == VIRTUAL_BOXSETS_ID && v.name == "合集"));

        // 2. 虚拟合集 Latest & 列表
        let latest_bs = c.latest(&s, VIRTUAL_BOXSETS_ID, 20).expect("latest virtual_boxsets");
        let page_bs = c.items(&s, VIRTUAL_BOXSETS_ID, &ItemQuery::default()).expect("items virtual_boxsets");
        println!("[2] BoxSets latest={}, page.total={}", latest_bs.len(), page_bs.total);
        assert!(latest_bs.len() >= 10);
        assert_eq!(page_bs.total as usize, latest_bs.len());
        assert!(page_bs.items.iter().all(|b| b.type_ == "BoxSet" && b.unplayed_item_count == 0));

        // 3. 外语电影库内折叠（蝙蝠侠三部折叠为 1 张 BoxSet 卡）
        if let Some(foreign_lib) = views.iter().find(|v| v.name == "外语电影") {
            let p = c.items(&s, &foreign_lib.id, &ItemQuery::default()).expect("foreign movies");
            let batman_cards: Vec<&Item> = p.items.iter().filter(|i| i.name.contains("蝙蝠侠")).collect();
            println!("[3] 外语电影 folded total={}, items={}, batman_cards={:?}",
                p.total, p.items.len(), batman_cards.iter().map(|i| (&i.name, &i.type_)).collect::<Vec<_>>());
            assert_eq!(batman_cards.len(), 1);
            assert_eq!(batman_cards[0].type_, "BoxSet");

            // 4. 点进蝙蝠侠合集详情：子项按 2005 -> 2008 -> 2012 排好序且 child_count == 3
            let bs_id = &batman_cards[0].id;
            let bs_det = c.detail(&s, bs_id, false).expect("boxset detail");
            let col = c.collection(&s, bs_id).expect("boxset items");
            let years: Vec<Option<i64>> = col.movies.iter().map(|m| m.year).collect();
            println!("[4] Batman BoxSet child_count={:?}, years={:?}", bs_det.child_count, years);
            assert_eq!(bs_det.child_count, Some(3));
            assert_eq!(years, vec![Some(2005), Some(2008), Some(2012)]);

            // 5. /Genres 404 兜底生效
            let f = c.filters_of(&s, &foreign_lib.id).expect("filters");
            println!("[5] 外语电影 fallback genres count={} sample={:?}", f.genres.len(), &f.genres[..f.genres.len().min(6)]);
            assert!(!f.genres.is_empty());
        }

        // 6. 日番库剧集：龙珠GT 剩余集数 & 龙珠超总集数 & 单集假绿勾清理
        if let Some(anime_lib) = views.iter().find(|v| v.name == "日番") {
            let p = c.items(&s, &anime_lib.id, &ItemQuery::default()).expect("anime");
            if let Some(gt) = p.items.iter().find(|i| i.name == "龙珠GT") {
                println!("[6a] 龙珠GT list: played={}, unplayed={}", gt.played, gt.unplayed_item_count);
                let det = c.detail(&s, &gt.id, false).expect("gt detail");
                println!("[6b] 龙珠GT detail: child_count={:?}, played={}", det.child_count, det.played);
                let seasons = c.seasons(&s, &gt.id).expect("gt seasons");
                println!("[6c] 龙珠GT seasons: {:?}", seasons.iter().map(|se| (&se.name, se.child_count, se.unplayed)).collect::<Vec<_>>());
                let eps = c.season_episodes(&s, &gt.id, 0, 100).expect("gt episodes");
                let played_cnt = eps.items.iter().filter(|e| e.played).count();
                let unplayed_cnt = eps.items.iter().filter(|e| !e.played).count();
                println!("[6d] 龙珠GT episodes: total={}, played={}, unplayed={}", eps.items.len(), played_cnt, unplayed_cnt);
                assert!(gt.unplayed_item_count > 0);
                assert!(unplayed_cnt > 0, "未看集不应再全带假绿勾");
            }
            if let Some(dbs) = p.items.iter().find(|i| i.name == "龙珠超") {
                println!("[6e] 龙珠超 list: played={}, unplayed={}", dbs.played, dbs.unplayed_item_count);
                assert_eq!(dbs.unplayed_item_count, 131);
                let sim = c.similar(&s, &dbs.id, 6).expect("dbs similar");
                println!("[7] 龙珠超 similar count={}, names={:?}",
                    sim.len(), sim.iter().map(|i| (&i.name, i.unplayed_item_count)).collect::<Vec<_>>());
                assert!(!sim.is_empty());
            }
        }

        // 8. Counts 统计补全
        let cnt = c.counts_of(&s).expect("counts");
        println!("[8] Counts: movie={}, series={}, episode={}, boxset={}",
            cnt.movie, cnt.series, cnt.episode, cnt.boxset);
        assert!(cnt.episode > 0);
        assert!(cnt.boxset >= 10);
    }
}
