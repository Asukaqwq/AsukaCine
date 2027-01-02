//! 应用内更新检查、下载与就地安全覆盖（对齐 core/system/update.go & update_install.go）。

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use regex::Regex;
use serde::{Deserialize, Serialize};

use lp_bus::{BusError, E_INTERNAL, E_INVALID, E_NETWORK, E_NOTFOUND};

const REPO: &str = "Asukaqwq/AsukaCine";

pub const GITHUB_PROXIES: &[&str] = &[
    "https://gh-proxy.com",
    "https://ghproxy.net",
    "https://github.akams.cn",
];

fn github_api_base() -> String {
    std::env::var("LP_UPDATE_API")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "https://api.github.com".to_string())
}

#[derive(Default)]
struct ParsedVer {
    major: i64,
    minor: i64,
    patch: i64,
    build: i64,
    is_pre: bool,
}

fn parse_version(raw: &str) -> ParsedVer {
    static RE_CORE: OnceLock<Regex> = OnceLock::new();
    static RE_BUILD: OnceLock<Regex> = OnceLock::new();
    static RE_PRE: OnceLock<Regex> = OnceLock::new();

    let re_core = RE_CORE.get_or_init(|| Regex::new(r"(\d+)\.(\d+)\.(\d+)").unwrap());
    let re_build = RE_BUILD.get_or_init(|| Regex::new(r"(?i)-build(\d+)").unwrap());
    let re_pre = RE_PRE.get_or_init(|| Regex::new(r"(?i)-pre\b").unwrap());

    let mut p = ParsedVer::default();
    if let Some(c) = re_core.captures(raw) {
        p.major = c[1].parse().unwrap_or(0);
        p.minor = c[2].parse().unwrap_or(0);
        p.patch = c[3].parse().unwrap_or(0);
    }
    if let Some(c) = re_build.captures(raw) {
        p.build = c[1].parse().unwrap_or(0);
    }
    p.is_pre = re_pre.is_match(raw) || raw.to_ascii_lowercase().ends_with("-pre");
    p
}

/// a 比 b 新返回 1，旧返回 -1，相等返回 0。
pub fn compare_versions(a: &str, b: &str) -> i32 {
    let pa = parse_version(a);
    let pb = parse_version(b);
    let diffs = [
        pa.major - pb.major,
        pa.minor - pb.minor,
        pa.patch - pb.patch,
        pa.build - pb.build,
        (pb.is_pre as i64) - (pa.is_pre as i64),
    ];
    for d in diffs {
        if d > 0 {
            return 1;
        }
        if d < 0 {
            return -1;
        }
    }
    0
}

pub fn display_version(raw: &str) -> String {
    let s = raw.trim();
    s.strip_prefix('v')
        .or_else(|| s.strip_prefix('V'))
        .unwrap_or(s)
        .to_string()
}

#[derive(Debug, Clone, Deserialize)]
struct ReleaseAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: i64,
}

#[derive(Debug, Clone, Deserialize)]
struct GithubRelease {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateInfo {
    pub tag: String,
    pub version: String,
    pub name: String,
    pub notes: String,
    pub html_url: String,
    pub prerelease: bool,
    pub asset_name: String,
    pub asset_url: String,
    pub asset_size: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckResult {
    pub has_update: bool,
    pub current: String,
    pub update: Option<UpdateInfo>,
    pub can_self_update: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateProgress {
    pub phase: String,
    pub tag: String,
    pub asset_name: String,
    pub file: String,
    pub error: String,
    pub downloaded: i64,
    pub total: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct InstallResult {
    pub action: String,
    pub file: String,
}

fn asset_keyword_sets_for(os: &str, arch: &str, is_tv: bool) -> Vec<Vec<&'static str>> {
    match os {
        "windows" => vec![vec!["windows", "native", ".zip"], vec!["windows", ".zip"]],
        "android" => {
            let abi = match arch {
                "arm64" => "arm64",
                "arm" => "armeabi",
                "amd64" => "x86_64",
                _ => "arm64",
            };
            if is_tv || arch == "arm" {
                vec![vec![".apk", "-tv-", abi], vec![".apk", "tv", abi]]
            } else {
                vec![vec![".apk", abi]]
            }
        }
        _ => vec![vec!["linux"]],
    }
}

fn pick_asset_for(assets: &[ReleaseAsset], os: &str, arch: &str, is_tv: bool) -> Option<usize> {
    let sets = asset_keyword_sets_for(os, arch, is_tv);
    let reject_tv = os == "android" && !is_tv && arch != "arm";
    for kws in &sets {
        for (i, a) in assets.iter().enumerate() {
            let low = a.name.to_ascii_lowercase();
            if reject_tv && (low.contains("-tv-") || low.contains("_tv_")) {
                continue;
            }
            if kws.iter().all(|k| low.contains(k)) {
                return Some(i);
            }
        }
    }
    None
}

pub fn prettify_notes(body: &str) -> String {
    static RE_LINK: OnceLock<Regex> = OnceLock::new();
    static RE_HEAD: OnceLock<Regex> = OnceLock::new();
    static RE_BULLET: OnceLock<Regex> = OnceLock::new();
    let re_link = RE_LINK.get_or_init(|| Regex::new(r"\[([^\]]*)\]\([^)]*\)").unwrap());
    let re_head = RE_HEAD.get_or_init(|| Regex::new(r"(?m)^#{1,6}\s*").unwrap());
    let re_bullet = RE_BULLET.get_or_init(|| Regex::new(r"(?m)^\s*[-*+]\s+").unwrap());

    let s = re_link.replace_all(body, "$1");
    let s = re_head.replace_all(&s, "");
    let s = re_bullet.replace_all(&s, "• ");
    s.replace("**", "")
        .replace("__", "")
        .replace('`', "")
        .trim()
        .to_string()
}

fn proxied(raw: &str) -> String {
    let is_gh = raw.starts_with("https://api.github.com/")
        || raw.starts_with("https://github.com/")
        || raw.starts_with("https://objects.githubusercontent.com/");
    if !is_gh {
        return raw.to_string();
    }
    let base = lp_config::current()
        .prefs_of()
        .update_proxy
        .trim()
        .trim_end_matches('/')
        .to_string();
    if base.is_empty() || raw.starts_with(&base) {
        raw.to_string()
    } else {
        format!("{base}/{raw}")
    }
}

struct ApiCacheEntry {
    etag: String,
    body: Vec<u8>,
    fetched_at: Instant,
}

static API_CACHE: OnceLock<Mutex<HashMap<String, ApiCacheEntry>>> = OnceLock::new();
const API_CACHE_FRESH: Duration = Duration::from_secs(45);

fn api_cache() -> &'static Mutex<HashMap<String, ApiCacheEntry>> {
    API_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn has_custom_api_override() -> bool {
    std::env::var("LP_UPDATE_API")
        .ok()
        .is_some_and(|s| !s.trim().is_empty())
}

fn is_rate_limited(status: u16, body: &[u8]) -> bool {
    if status == 429 {
        return true;
    }
    if status != 403 {
        return false;
    }
    let low = String::from_utf8_lossy(body).to_ascii_lowercase();
    low.contains("rate limit") || low.contains("secondary rate")
}

fn looks_like_json(body: &[u8]) -> bool {
    body.iter()
        .copied()
        .find(|b| !b.is_ascii_whitespace())
        .is_some_and(|b| b == b'{' || b == b'[')
}

fn fetch_raw_blocking(
    url: &str,
    accept: &str,
    if_none_match: Option<&str>,
    timeout_secs: u64,
) -> Result<(u16, Option<String>, Vec<u8>), String> {
    let client = lp_httpx::client_for_url(lp_httpx::Lane::Api, url);
    let url_owned = url.to_string();
    let accept_owned = accept.to_string();
    let inm_owned = if_none_match.map(ToString::to_string);
    lp_httpx::runtime().block_on(async move {
        let mut req = client
            .get(&url_owned)
            .timeout(Duration::from_secs(timeout_secs))
            .header("Accept", accept_owned);
        if let Some(etag) = inm_owned.filter(|s| !s.is_empty()) {
            req = req.header("If-None-Match", etag);
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        let etag = resp
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);
        let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
        Ok((status, etag, bytes.to_vec()))
    })
}

fn fetch_github_api_json(api_url: &str) -> Result<Vec<u8>, String> {
    let cached_entry = {
        let g = api_cache().lock().unwrap_or_else(|e| e.into_inner());
        g.get(api_url).map(|e| (e.etag.clone(), e.body.clone(), e.fetched_at))
    };
    if let Some((_, ref body, fetched_at)) = cached_entry {
        if fetched_at.elapsed() < API_CACHE_FRESH {
            return Ok(body.clone());
        }
    }

    let primary = proxied(api_url);
    let mut candidates: Vec<String> = vec![primary.clone()];
    if !has_custom_api_override() {
        if primary != api_url {
            candidates.push(api_url.to_string());
        }
        for &proxy in GITHUB_PROXIES {
            let u = format!("{}/{api_url}", proxy.trim_end_matches('/'));
            if !candidates.contains(&u) {
                candidates.push(u);
            }
        }
    }

    let mut saw_rate_limit = false;
    let mut last_err = String::new();
    for (idx, cand) in candidates.iter().enumerate() {
        let inm = if idx == 0 {
            cached_entry.as_ref().map(|(e, _, _)| e.as_str())
        } else {
            None
        };
        let timeout_secs = if idx == 0 { 12 } else { 8 };
        match fetch_raw_blocking(cand, "application/vnd.github+json", inm, timeout_secs) {
            Ok((304, _, _)) => {
                if let Some((etag, body, _)) = cached_entry.clone() {
                    let mut g = api_cache().lock().unwrap_or_else(|e| e.into_inner());
                    g.insert(
                        api_url.to_string(),
                        ApiCacheEntry {
                            etag,
                            body: body.clone(),
                            fetched_at: Instant::now(),
                        },
                    );
                    return Ok(body);
                }
            }
            Ok((status, etag, body)) if (200..300).contains(&status) => {
                if !looks_like_json(&body) {
                    last_err = format!("镜像返回了非 JSON 内容(HTTP {status})");
                    continue;
                }
                let mut g = api_cache().lock().unwrap_or_else(|e| e.into_inner());
                g.insert(
                    api_url.to_string(),
                    ApiCacheEntry {
                        etag: etag.unwrap_or_default(),
                        body: body.clone(),
                        fetched_at: Instant::now(),
                    },
                );
                return Ok(body);
            }
            Ok((status, _, body)) => {
                if is_rate_limited(status, &body) {
                    saw_rate_limit = true;
                    last_err = format!("GitHub 接口触发匿名限流(HTTP {status})");
                } else {
                    last_err = format!("GitHub 返回 {status}");
                }
            }
            Err(e) => {
                last_err = e;
            }
        }
    }

    if saw_rate_limit {
        Err("检查更新失败: GitHub 接口触发匿名限流（60次/小时），请在设置中切换 GitHub 加速代理或稍后重试".into())
    } else {
        Err(format!("检查更新失败: {last_err}"))
    }
}

fn parse_web_latest_release(body: &[u8]) -> Option<GithubRelease> {
    #[derive(Deserialize)]
    struct WebLatest {
        #[serde(default)]
        tag_name: String,
    }
    let w: WebLatest = serde_json::from_slice(body).ok()?;
    let tag = w.tag_name.trim().to_string();
    if tag.is_empty() {
        return None;
    }
    let dl_base = format!("https://github.com/{REPO}/releases/download/{tag}");
    let win_name = format!("AsukaCine-Windows-Native-{tag}.zip");
    let mob_name = format!("AsukaCine-Android-arm64-v8a-{tag}.apk");
    let tv_name = format!("AsukaCine-TV-arm64-v8a-{tag}.apk");
    Some(GithubRelease {
        tag_name: tag.clone(),
        name: format!("AsukaCine {tag}"),
        body: String::new(),
        html_url: format!("https://github.com/{REPO}/releases/tag/{tag}"),
        draft: false,
        prerelease: false,
        assets: vec![
            ReleaseAsset {
                browser_download_url: format!("{dl_base}/{mob_name}"),
                name: mob_name,
                size: 0,
            },
            ReleaseAsset {
                browser_download_url: format!("{dl_base}/{tv_name}"),
                name: tv_name,
                size: 0,
            },
            ReleaseAsset {
                browser_download_url: format!("{dl_base}/{win_name}"),
                name: win_name,
                size: 0,
            },
        ],
    })
}

fn fetch_latest_via_web() -> Option<GithubRelease> {
    let raw = format!("https://github.com/{REPO}/releases/latest");
    let mut cands = vec![proxied(&raw)];
    if cands[0] != raw {
        cands.push(raw);
    }
    for u in cands {
        if let Ok((status, _, body)) = fetch_raw_blocking(&u, "application/json", None, 10) {
            if (200..300).contains(&status) {
                if let Some(rel) = parse_web_latest_release(&body) {
                    return Some(rel);
                }
            }
        }
    }
    None
}

pub fn check_update(channel: &str, current_tag: &str) -> Result<Option<UpdateInfo>, String> {
    check_update_for(channel, current_tag, false)
}

pub fn check_update_for(
    channel: &str,
    current_tag: &str,
    is_tv: bool,
) -> Result<Option<UpdateInfo>, String> {
    let base = format!("{}/repos/{REPO}", github_api_base());
    let rel: GithubRelease = if channel == "prerelease" {
        let body = fetch_github_api_json(&format!("{base}/releases?per_page=10"))?;
        let list: Vec<GithubRelease> =
            serde_json::from_slice(&body).map_err(|e| format!("解析发布信息失败: {e}"))?;
        let mut best: Option<GithubRelease> = None;
        for r in list {
            if r.draft {
                continue;
            }
            if best
                .as_ref()
                .map(|b| compare_versions(&r.tag_name, &b.tag_name) > 0)
                .unwrap_or(true)
            {
                best = Some(r);
            }
        }
        match best {
            Some(r) => r,
            None => return Ok(None),
        }
    } else {
        match fetch_github_api_json(&format!("{base}/releases/latest")) {
            Ok(body) => {
                serde_json::from_slice(&body).map_err(|e| format!("解析发布信息失败: {e}"))?
            }
            Err(api_err) => {
                if !has_custom_api_override() {
                    if let Some(web_rel) = fetch_latest_via_web() {
                        web_rel
                    } else {
                        return Err(api_err);
                    }
                } else {
                    return Err(api_err);
                }
            }
        }
    };

    if rel.tag_name.is_empty() {
        return Err("发布信息里没有 tag_name".to_string());
    }
    if compare_versions(&rel.tag_name, current_tag) <= 0 {
        return Ok(None);
    }

    let (asset_name, asset_url, asset_size) =
        match pick_asset_for(&rel.assets, crate::platform_os(), crate::platform_arch(), is_tv) {
            Some(idx) => {
                let a = &rel.assets[idx];
                (a.name.clone(), a.browser_download_url.clone(), a.size)
            }
            None => (String::new(), String::new(), 0),
        };

    Ok(Some(UpdateInfo {
        version: display_version(&rel.tag_name),
        name: if rel.name.is_empty() {
            rel.tag_name.clone()
        } else {
            rel.name
        },
        tag: rel.tag_name,
        notes: prettify_notes(&rel.body),
        html_url: rel.html_url,
        prerelease: rel.prerelease,
        asset_name,
        asset_url,
        asset_size,
    }))
}

pub fn can_self_update() -> bool {
    if cfg!(target_os = "android") {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(dir) = exe.parent() else {
        return false;
    };
    let probe = dir.join(".lp-write-probe");
    match OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn update_dir() -> PathBuf {
    lp_paths::cache_dir().join("update")
}

struct UpdInner {
    phase: String,
    tag: String,
    asset_name: String,
    file: String,
    error: String,
    downloaded: i64,
    total: i64,
    cancel: Option<Arc<AtomicBool>>,
}

static UPD_STATE: OnceLock<Mutex<UpdInner>> = OnceLock::new();

fn upd_state() -> &'static Mutex<UpdInner> {
    UPD_STATE.get_or_init(|| {
        Mutex::new(UpdInner {
            phase: "idle".to_string(),
            tag: String::new(),
            asset_name: String::new(),
            file: String::new(),
            error: String::new(),
            downloaded: 0,
            total: 0,
            cancel: None,
        })
    })
}

fn snap_progress() -> UpdateProgress {
    let g = upd_state().lock().unwrap_or_else(|e| e.into_inner());
    UpdateProgress {
        phase: g.phase.clone(),
        tag: g.tag.clone(),
        asset_name: g.asset_name.clone(),
        file: g.file.clone(),
        error: g.error.clone(),
        downloaded: g.downloaded,
        total: g.total,
    }
}

fn start_download(info: UpdateInfo) {
    let cancel_flag = Arc::new(AtomicBool::new(false));
    {
        let mut g = upd_state().lock().unwrap_or_else(|e| e.into_inner());
        if g.phase == "downloading" {
            return;
        }
        g.phase = "downloading".into();
        g.tag = info.tag.clone();
        g.asset_name = info.asset_name.clone();
        g.file.clear();
        g.error.clear();
        g.downloaded = 0;
        g.total = info.asset_size;
        g.cancel = Some(Arc::clone(&cancel_flag));
    }

    lp_httpx::runtime().spawn(async move {
        let res = fetch_asset_async(&info, &cancel_flag).await;
        let mut g = upd_state().lock().unwrap_or_else(|e| e.into_inner());
        g.cancel = None;
        if cancel_flag.load(Ordering::Acquire) {
            return;
        }
        match res {
            Ok(path) => {
                g.phase = "ready".into();
                g.file = path.to_string_lossy().to_string();
                if info.asset_size > 0 {
                    g.downloaded = info.asset_size;
                }
            }
            Err(e) => {
                g.phase = "failed".into();
                g.error = e;
            }
        }
    });
}

async fn fetch_asset_async(info: &UpdateInfo, cancel: &AtomicBool) -> Result<PathBuf, String> {
    if info.asset_url.is_empty() {
        return Err("这个版本没有适合本平台的安装包".into());
    }
    let dir = update_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let base_name = Path::new(&info.asset_name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("update.bin");
    let dst = dir.join(base_name);
    if let Ok(meta) = fs::metadata(&dst) {
        if info.asset_size > 0 && meta.len() as i64 == info.asset_size {
            if let Ok(mut g) = upd_state().lock() {
                g.downloaded = info.asset_size;
            }
            return Ok(dst);
        }
    }

    let url = proxied(&info.asset_url);
    let client = lp_httpx::client_for_url(lp_httpx::Lane::Api, &url);
    let mut resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("下载更新失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("下载更新失败: 服务器返回 {}", resp.status().as_u16()));
    }

    let part = dst.with_extension("part");
    let mut f = File::create(&part).map_err(|e| e.to_string())?;
    let mut got: i64 = 0;
    while let Some(chunk) = resp.chunk().await.map_err(|e| format!("下载更新失败: {e}"))? {
        if cancel.load(Ordering::Acquire) {
            drop(f);
            let _ = fs::remove_file(&part);
            return Err("已取消".into());
        }
        f.write_all(&chunk).map_err(|e| e.to_string())?;
        got += chunk.len() as i64;
        if let Ok(mut g) = upd_state().lock() {
            g.downloaded = got;
        }
    }
    f.flush().map_err(|e| e.to_string())?;
    drop(f);

    if info.asset_size > 0 && got != info.asset_size {
        let _ = fs::remove_file(&part);
        return Err(format!("下载不完整({got}/{} 字节),没装", info.asset_size));
    }
    let _ = fs::remove_file(&dst);
    fs::rename(&part, &dst).map_err(|e| e.to_string())?;
    Ok(dst)
}

fn stage_zip(zip_path: &Path, dest_dir: &Path, want_exe: &str) -> Result<PathBuf, String> {
    let f = File::open(zip_path).map_err(|e| format!("更新包打不开: {e}"))?;
    let mut archive = zip::ZipArchive::new(f).map_err(|e| format!("更新包损坏: {e}"))?;
    fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let raw_name = entry.name().to_string();
        let rel = Path::new(&raw_name);
        // Zip-slip 防护
        if rel.is_absolute()
            || rel
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::Prefix(_)))
        {
            return Err(format!("更新包里有越界路径: {raw_name}"));
        }
        let dst = dest_dir.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&dst).map_err(|e| e.to_string())?;
        } else {
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut out = File::create(&dst).map_err(|e| e.to_string())?;
            std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
        }
    }

    let root = payload_root(dest_dir)?;
    if !root.join(want_exe).is_file() {
        return Err(format!("更新包里没有 {want_exe},不敢往安装目录覆盖"));
    }
    Ok(root)
}

fn payload_root(dir: &Path) -> Result<PathBuf, String> {
    let mut cur = dir.to_path_buf();
    for _ in 0..4 {
        let ents: Vec<_> = fs::read_dir(&cur)
            .map_err(|e| e.to_string())?
            .flatten()
            .collect();
        if ents.len() == 1 && ents[0].path().is_dir() {
            cur = ents[0].path();
        } else {
            break;
        }
    }
    Ok(cur)
}

#[cfg(windows)]
fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

#[cfg(not(windows))]
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

fn spawn_apply_script(staged: &Path, dir: &Path, exe: &Path, log: &Path) -> Result<(), String> {
    let pid = std::process::id();
    let udir = update_dir();
    fs::create_dir_all(&udir).map_err(|e| e.to_string())?;

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let body = [
            "$ErrorActionPreference = 'Continue'".to_string(),
            format!("Start-Transcript -Path {} -Force | Out-Null", ps_quote(&log.to_string_lossy())),
            format!("Wait-Process -Id {pid} -Timeout 120 -ErrorAction SilentlyContinue"),
            "Start-Sleep -Milliseconds 800".to_string(),
            format!(
                "& robocopy {} {} /E /R:2 /W:1 /NFL /NDL /NJH /NJS | Out-Null",
                ps_quote(&staged.to_string_lossy()),
                ps_quote(&dir.to_string_lossy())
            ),
            "if ($LASTEXITCODE -ge 8) { Write-Output \"robocopy failed: $LASTEXITCODE\" }".to_string(),
            format!(
                "Remove-Item -LiteralPath {} -Recurse -Force -ErrorAction SilentlyContinue",
                ps_quote(&staged.to_string_lossy())
            ),
            format!(
                "Start-Process -FilePath {} -WorkingDirectory {}",
                ps_quote(&exe.to_string_lossy()),
                ps_quote(&dir.to_string_lossy())
            ),
            "Stop-Transcript | Out-Null".to_string(),
        ]
        .join("\r\n")
            + "\r\n";

        let script = udir.join("apply-update.ps1");
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(body.as_bytes());
        fs::write(&script, bytes).map_err(|e| e.to_string())?;

        std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-WindowStyle",
                "Hidden",
                "-File",
            ])
            .arg(&script)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("覆盖脚本起不来: {e}"))?;
        Ok(())
    }

    #[cfg(not(windows))]
    {
        let body = [
            "#!/bin/sh".to_string(),
            format!("exec >>{} 2>&1", sh_quote(&log.to_string_lossy())),
            format!("while kill -0 {pid} 2>/dev/null; do sleep 1; done"),
            "sleep 1".to_string(),
            format!(
                "cp -a {} {}",
                sh_quote(&format!("{}/.", staged.to_string_lossy())),
                sh_quote(&format!("{}/", dir.to_string_lossy()))
            ),
            format!("rm -rf {}", sh_quote(&staged.to_string_lossy())),
            format!(
                "cd {} && {} &",
                sh_quote(&dir.to_string_lossy()),
                sh_quote(&exe.to_string_lossy())
            ),
        ]
        .join("\n")
            + "\n";
        let script = udir.join("apply-update.sh");
        fs::write(&script, body).map_err(|e| e.to_string())?;
        std::process::Command::new("sh")
            .arg(&script)
            .spawn()
            .map_err(|e| format!("覆盖脚本起不来: {e}"))?;
        Ok(())
    }
}

pub fn register_update_commands() {
    lp_bus::register("system.checkUpdate", |_ctx, _seq, args| {
        let ch = lp_config::current().prefs_of().update_channel;
        let is_tv = args.get("tv").and_then(|v| v.as_bool()).unwrap_or(false);
        let info = check_update_for(&ch, &crate::version(), is_tv)
            .map_err(|e| BusError::new(E_NETWORK, e))?;
        serde_json::to_value(CheckResult {
            has_update: info.is_some(),
            current: crate::version(),
            update: info,
            can_self_update: can_self_update(),
        })
        .map_err(|e| BusError::new(E_INTERNAL, e.to_string()))
    });

    lp_bus::register("system.downloadUpdate", |_ctx, _seq, args| {
        let ch = lp_config::current().prefs_of().update_channel;
        let is_tv = args.get("tv").and_then(|v| v.as_bool()).unwrap_or(false);
        let info = check_update_for(&ch, &crate::version(), is_tv)
            .map_err(|e| BusError::new(E_NETWORK, e))?
            .ok_or_else(|| BusError::new(E_INVALID, "已经是最新版本了"))?;
        if info.asset_url.is_empty() {
            return Err(BusError::new(
                E_NOTFOUND,
                "这个版本没有适合本平台的安装包,去发布页手动下吧",
            ));
        }
        start_download(info);
        serde_json::to_value(snap_progress())
            .map_err(|e| BusError::new(E_INTERNAL, e.to_string()))
    });

    lp_bus::register("system.updateProgress", |_ctx, _seq, _args| {
        serde_json::to_value(snap_progress())
            .map_err(|e| BusError::new(E_INTERNAL, e.to_string()))
    });

    lp_bus::register("system.cancelUpdate", |_ctx, _seq, _args| {
        {
            let mut g = upd_state().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(c) = g.cancel.take() {
                c.store(true, Ordering::Release);
            }
            g.phase = "idle".into();
            g.error.clear();
        }
        serde_json::to_value(snap_progress())
            .map_err(|e| BusError::new(E_INTERNAL, e.to_string()))
    });

    lp_bus::register("system.installUpdate", |_ctx, _seq, _args| {
        let (phase, file) = {
            let g = upd_state().lock().unwrap_or_else(|e| e.into_inner());
            (g.phase.clone(), g.file.clone())
        };
        if phase != "ready" || file.is_empty() {
            return Err(BusError::new(E_INVALID, "安装包还没下好"));
        }
        if cfg!(target_os = "android") {
            return serde_json::to_value(InstallResult {
                action: "apk".into(),
                file,
            })
            .map_err(|e| BusError::new(E_INTERNAL, e.to_string()));
        }
        if !can_self_update() {
            return Err(BusError::new(
                E_INTERNAL,
                "程序所在的文件夹写不进去,没法自动覆盖。把整个文件夹挪到个人目录下再试。",
            ));
        }
        let exe = std::env::current_exe()
            .map_err(|e| BusError::new(E_INTERNAL, format!("找不到程序位置: {e}")))?;
        let dir = exe
            .parent()
            .ok_or_else(|| BusError::new(E_INTERNAL, "无法解析安装目录"))?;
        let want_exe = exe
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("AsukaCine.exe");
        let staged = update_dir().join("staged");
        let _ = fs::remove_dir_all(&staged);
        let root = stage_zip(Path::new(&file), &staged, want_exe).map_err(|e| {
            let _ = fs::remove_dir_all(&staged);
            BusError::new(E_INTERNAL, e)
        })?;
        let _ = fs::create_dir_all(lp_paths::logs_dir());
        let log = lp_paths::logs_dir().join("update.log");
        spawn_apply_script(&root, dir, &exe, &log)
            .map_err(|e| BusError::new(E_INTERNAL, e))?;
        lp_bus::logf("info", &format!("更新就位,等本进程退出后覆盖: {}", root.display()));
        serde_json::to_value(InstallResult {
            action: "restart".into(),
            file: String::new(),
        })
        .map_err(|e| BusError::new(E_INTERNAL, e.to_string()))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_asset(name: &str) -> ReleaseAsset {
        ReleaseAsset {
            name: name.into(),
            browser_download_url: format!("https://example.test/{name}"),
            size: 100,
        }
    }

    #[test]
    fn pick_asset_distinguishes_mobile_and_tv_arm64_regardless_of_order() {
        // 故意把 TV APK 放在 Mobile APK 前面，验证手机端仍不会误选 TV 包
        let assets = vec![
            mk_asset("AsukaCine-TV-arm64-v8a-v2.2.1.apk"),
            mk_asset("AsukaCine-Android-arm64-v8a-v2.2.1.apk"),
            mk_asset("AsukaCine-Windows-Native-v2.2.1.zip"),
        ];
        assert_eq!(pick_asset_for(&assets, "android", "arm64", false), Some(1));
        assert_eq!(pick_asset_for(&assets, "android", "arm64", true), Some(0));
        assert_eq!(pick_asset_for(&assets, "windows", "amd64", false), Some(2));
    }

    #[test]
    fn rate_limit_and_web_latest_fallback_parse_cleanly() {
        assert!(is_rate_limited(403, br#"{"message":"API rate limit exceeded for 1.2.3.4"}"#));
        assert!(is_rate_limited(429, b""));
        assert!(!is_rate_limited(403, br#"{"message":"Forbidden"}"#));

        let rel = parse_web_latest_release(br#"{"id":507334949,"tag_name":"v2.2.2"}"#).unwrap();
        assert_eq!(rel.tag_name, "v2.2.2");
        assert_eq!(
            rel.html_url,
            "https://github.com/Asukaqwq/AsukaCine/releases/tag/v2.2.2"
        );
        assert!(pick_asset_for(&rel.assets, "android", "arm64", false).is_some());
        assert!(pick_asset_for(&rel.assets, "android", "arm64", true).is_some());
        assert!(pick_asset_for(&rel.assets, "windows", "amd64", false).is_some());
    }
}
