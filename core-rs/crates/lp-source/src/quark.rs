//! 夸克网盘后端：PC 协议目录浏览、全盘搜索、原画直链 + 云端转码双通道、Set-Cookie 令牌轮换与同目录字幕自动挂载（对齐 core/source/quark/quark.go）。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use reqwest::Method;
use reqwest::header::SET_COOKIE;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::types::{
    Entry, PlayQuality, ResolvedPlay, Server, SourceError, Subtitle, is_video_file_name,
    sort_entries_natural,
};

pub const DEFAULT_API_BASE: &str = "https://drive-pc.quark.cn/1/clouddrive";
pub const DEFAULT_PAN_BASE: &str = "https://pan.quark.cn";
pub const DEFAULT_UOP_BASE: &str = "https://uop.quark.cn";
pub const DEFAULT_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) quark-cloud-drive/2.5.20 Chrome/100.0.4896.160 Electron/18.3.5.4-b478491100 Safari/537.36 Channel/pckk_other_ch";
pub const DEFAULT_REFERER: &str = "https://pan.quark.cn/";
pub const DEFAULT_ORIGIN: &str = "https://pan.quark.cn";

const QUALITY_ORIGINAL: &str = "original";
const QUALITY_TRANSCODE_AUTO: &str = "transcode";
const TRANSCODE_PREFIX: &str = "transcode:";
const MAX_DIR_PAGES: usize = 5;
const DIR_PAGE_SIZE: usize = 100;
const DIR_CACHE_TTL: Duration = Duration::from_secs(90);
const MAX_DIR_CACHE_ENTRIES: usize = 64;
const MAX_SUB_FILE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone)]
struct DirCacheItem {
    entries: Vec<Entry>,
    at: Instant,
}

#[derive(Default)]
struct QuarkState {
    cookies: HashMap<String, String>,
    cookie_seed: HashMap<String, String>,
    rotated: HashMap<String, HashMap<String, String>>,
    dir_cache: HashMap<String, DirCacheItem>,
}

pub struct QuarkBackend {
    pub api_base: String,
    pub pan_base: String,
    pub uop_base: String,
    state: Mutex<QuarkState>,
}

impl Default for QuarkBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl QuarkBackend {
    pub fn new() -> Self {
        Self {
            api_base: DEFAULT_API_BASE.into(),
            pan_base: DEFAULT_PAN_BASE.into(),
            uop_base: DEFAULT_UOP_BASE.into(),
            state: Mutex::new(QuarkState::default()),
        }
    }

    pub fn take_rotated_credentials(&self, server_id: &str) -> Option<HashMap<String, String>> {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        g.rotated.remove(server_id).filter(|m| !m.is_empty())
    }

    fn cookie_of(&self, s: &Server) -> String {
        let mut input = s
            .extra
            .get("cookie")
            .map(|c| normalize_cookie(c))
            .unwrap_or_default();
        if input.is_empty() {
            if let Some(ref tok) = s.token {
                input = normalize_cookie(tok);
            }
        }
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = g.cookies.get(&s.id).cloned() {
            if !cached.is_empty()
                && (input.is_empty()
                    || g.cookie_seed.get(&s.id).map(String::as_str) == Some(input.as_str())
                    || input == cached)
            {
                return cached;
            }
        }
        if !input.is_empty() && !s.id.is_empty() {
            g.cookies.insert(s.id.clone(), input.clone());
            g.cookie_seed.insert(s.id.clone(), input.clone());
            g.rotated.remove(&s.id);
        }
        input
    }

    fn update_cookie_from_headers(
        &self,
        server_id: &str,
        base_cookie: &str,
        set_cookies: &[String],
    ) -> String {
        if set_cookies.is_empty() {
            return base_cookie.to_string();
        }
        if server_id.is_empty() {
            let (merged, changed) = merge_cookie_headers(base_cookie, set_cookies);
            return if changed && !merged.is_empty() {
                merged
            } else {
                base_cookie.to_string()
            };
        }
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let cur = match g.cookies.get(server_id) {
            Some(v) if !v.is_empty() => v.clone(),
            _ => {
                if !base_cookie.is_empty() && !g.cookie_seed.contains_key(server_id) {
                    g.cookie_seed
                        .insert(server_id.to_string(), base_cookie.to_string());
                }
                base_cookie.to_string()
            }
        };
        let (merged, changed) = merge_cookie_headers(&cur, set_cookies);
        if !changed || merged.is_empty() {
            return cur;
        }
        g.cookies.insert(server_id.to_string(), merged.clone());
        let mut rot = HashMap::new();
        rot.insert("cookie".into(), merged.clone());
        g.rotated.insert(server_id.to_string(), rot);
        merged
    }

    pub fn fetch_account_info(&self, raw_cookie: &str) -> Result<(String, String), SourceError> {
        let mut ck = normalize_cookie(raw_cookie);
        if ck.is_empty() {
            return Err(SourceError::auth("请填写夸克网盘 Cookie"));
        }
        let pan_url = format!("{}/account/info?fr=pc&platform=pc", self.pan_base);
        let cfg_url = format!("{}/config?pr=ucpro&fr=pc&uc_param_str=", self.api_base);
        lp_httpx::runtime().block_on(async move {
            let client = lp_httpx::client_for_url(lp_httpx::Lane::Api, &pan_url);
            let resp = apply_quark_headers(client.get(&pan_url), &ck)
                .timeout(Duration::from_secs(15))
                .send()
                .await
                .map_err(|e| SourceError::msg(format!("连接夸克网盘失败: {e}")))?;
            let status = resp.status().as_u16();
            let scs = extract_set_cookies(resp.headers());
            let (m, ch) = merge_cookie_headers(&ck, &scs);
            if ch {
                ck = m;
            }
            let body = resp.bytes().await.unwrap_or_default();
            if status == 401 || status == 403 {
                return Err(SourceError::auth("夸克 Cookie 无效或已过期"));
            }
            let nickname = serde_json::from_slice::<Value>(&body)
                .ok()
                .and_then(|v| v["data"]["nickname"].as_str().map(|s| s.trim().to_string()))
                .unwrap_or_default();

            let cfg_client = lp_httpx::client_for_url(lp_httpx::Lane::Api, &cfg_url);
            if let Ok(r2) = apply_quark_headers(cfg_client.get(&cfg_url), &ck)
                .timeout(Duration::from_secs(10))
                .send()
                .await
            {
                let sc2 = extract_set_cookies(r2.headers());
                let (m2, ch2) = merge_cookie_headers(&ck, &sc2);
                if ch2 {
                    ck = m2;
                }
            }
            Ok((nickname, ck))
        })
    }

    async fn do_json_async(
        &self,
        server_id: &str,
        ck: &str,
        method: Method,
        url: &str,
        payload: Option<&Value>,
        timeout: Duration,
    ) -> Result<(Value, String), SourceError> {
        let client = lp_httpx::client_for_url(lp_httpx::Lane::Api, url);
        let mut req = apply_quark_headers(client.request(method, url), ck).timeout(timeout);
        if let Some(p) = payload {
            req = req
                .header("Content-Type", "application/json;charset=UTF-8")
                .json(p);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| SourceError::msg(format!("请求夸克网盘失败: {e}")))?;
        let status = resp.status().as_u16();
        let scs = extract_set_cookies(resp.headers());
        let new_ck = self.update_cookie_from_headers(server_id, ck, &scs);
        let body = resp
            .bytes()
            .await
            .map_err(|e| SourceError::msg(format!("读取夸克响应失败: {e}")))?;
        if status == 401 || status == 403 {
            return Err(SourceError::auth(format!(
                "夸克登录状态已失效（HTTP {status}），请重新扫码或更新 Cookie"
            )));
        }
        let parsed: Value = serde_json::from_slice(&body).map_err(|e| {
            if status >= 400 {
                SourceError::msg(format!("夸克接口返回 HTTP {status}"))
            } else {
                SourceError::msg(format!("解析夸克响应失败: {e}"))
            }
        })?;
        Ok((parsed, new_ck))
    }

    pub fn list_dir(&self, s: &Server, dir_id: &str) -> Result<Vec<Entry>, SourceError> {
        let mut ck = self.cookie_of(s);
        if ck.is_empty() {
            return Err(SourceError::auth("夸克网盘缺少 Cookie，请重新登录"));
        }
        let pdir = if dir_id.trim().is_empty() {
            "0"
        } else {
            dir_id.trim()
        };

        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for page in 1..=MAX_DIR_PAGES {
            let mut ser = url::form_urlencoded::Serializer::new(String::new());
            ser.append_pair("pr", "ucpro")
                .append_pair("fr", "pc")
                .append_pair("uc_param_str", "")
                .append_pair("pdir_fid", pdir)
                .append_pair("_page", &page.to_string())
                .append_pair("_size", &DIR_PAGE_SIZE.to_string())
                .append_pair("_fetch_total", "1")
                .append_pair("_fetch_sub_dirs", "0")
                .append_pair("_sort", "file_type:asc,file_name:asc");
            let u = format!("{}/file/sort?{}", self.api_base, ser.finish());
            let (j, new_ck) = lp_httpx::runtime().block_on(self.do_json_async(
                &s.id,
                &ck,
                Method::GET,
                &u,
                None,
                Duration::from_secs(20),
            ))?;
            ck = new_ck;
            check_api_status(&j)?;
            let list = j["data"]["list"].as_array().cloned().unwrap_or_default();
            let got = list.len();
            for item_val in list {
                let Ok(item) = serde_json::from_value::<QuarkFileItem>(item_val) else {
                    continue;
                };
                if item.fid.is_empty() || !seen.insert(item.fid.clone()) {
                    continue;
                }
                out.push(item.to_entry(pdir));
            }
            let total = j["metadata"]["_total"].as_u64().unwrap_or(0) as usize;
            if got < DIR_PAGE_SIZE || (total > 0 && out.len() >= total) {
                break;
            }
        }
        sort_entries_natural(&mut out);

        let now = Instant::now();
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        g.dir_cache.retain(|_, v| now.duration_since(v.at) <= DIR_CACHE_TTL);
        let key = format!("{}|{pdir}", s.id);
        if !g.dir_cache.contains_key(&key) && g.dir_cache.len() >= MAX_DIR_CACHE_ENTRIES {
            if let Some(oldest) = g
                .dir_cache
                .iter()
                .min_by_key(|(_, v)| v.at)
                .map(|(k, _)| k.clone())
            {
                g.dir_cache.remove(&oldest);
            }
        }
        g.dir_cache.insert(
            key,
            DirCacheItem {
                entries: out.clone(),
                at: now,
            },
        );
        Ok(out)
    }

    pub fn search(&self, s: &Server, query: &str) -> Result<Vec<Entry>, SourceError> {
        let ck = self.cookie_of(s);
        if ck.is_empty() {
            return Err(SourceError::auth("夸克网盘缺少 Cookie，请重新登录"));
        }
        let kw = query.trim();
        if kw.is_empty() {
            return Ok(Vec::new());
        }
        let mut ser = url::form_urlencoded::Serializer::new(String::new());
        ser.append_pair("pr", "ucpro")
            .append_pair("fr", "pc")
            .append_pair("uc_param_str", "")
            .append_pair("q", kw)
            .append_pair("_page", "1")
            .append_pair("_size", "100")
            .append_pair("_fetch_total", "1")
            .append_pair("_sort", "file_type:asc,updated_at:desc")
            .append_pair("_is_hl", "0");
        let u = format!("{}/file/search?{}", self.api_base, ser.finish());
        let (j, _) = lp_httpx::runtime().block_on(self.do_json_async(
            &s.id,
            &ck,
            Method::GET,
            &u,
            None,
            Duration::from_secs(20),
        ))?;
        check_api_status(&j)?;
        let mut out = Vec::new();
        if let Some(list) = j["data"]["list"].as_array() {
            for item_val in list {
                if let Ok(item) = serde_json::from_value::<QuarkFileItem>(item_val.clone()) {
                    if !item.fid.is_empty() {
                        let p = item.pdir_fid.clone();
                        out.push(item.to_entry(&p));
                    }
                }
            }
        }
        sort_entries_natural(&mut out);
        Ok(out)
    }

    async fn fetch_download_urls(
        &self,
        server_id: &str,
        ck: &str,
        fids: &[String],
    ) -> Result<(HashMap<String, String>, String), SourceError> {
        if fids.is_empty() {
            return Ok((HashMap::new(), ck.to_string()));
        }
        let payload = json!({ "fids": fids });
        let u = format!("{}/file/download?pr=ucpro&fr=pc&uc_param_str=", self.api_base);
        let (j, new_ck) = self
            .do_json_async(
                server_id,
                ck,
                Method::POST,
                &u,
                Some(&payload),
                Duration::from_secs(15),
            )
            .await?;
        check_api_status(&j)?;
        let mut out = HashMap::new();
        if let Some(arr) = j["data"].as_array() {
            for d in arr {
                let fid = d["fid"].as_str().unwrap_or("");
                let dl = d["download_url"].as_str().unwrap_or("").trim();
                if !fid.is_empty() && !dl.is_empty() {
                    out.insert(fid.to_string(), dl.to_string());
                }
            }
        }
        Ok((out, new_ck))
    }

    async fn fetch_transcode_streams(
        &self,
        server_id: &str,
        mut ck: String,
        fid: &str,
        retries: usize,
        timeout: Duration,
    ) -> Result<(Vec<TranscodeStream>, String), SourceError> {
        let payload = json!({
            "fid": fid,
            "resolutions": "normal,low,high,super,2k,4k",
            "supports": "fmp4,m3u8",
        });
        let u = format!("{}/file/v2/play?pr=ucpro&fr=pc&uc_param_str=", self.api_base);
        for attempt in 0..=retries {
            let (j, new_ck) = self
                .do_json_async(server_id, &ck, Method::POST, &u, Some(&payload), timeout)
                .await?;
            ck = new_ck;
            if j["code"].as_i64() == Some(21002) && attempt < retries {
                tokio::time::sleep(Duration::from_secs(3)).await;
                continue;
            }
            check_api_status(&j)?;
            let mut out = Vec::new();
            let mut seen = HashSet::new();
            if let Some(arr) = j["data"]["video_list"].as_array() {
                for v in arr {
                    let url_s = v["video_info"]["url"].as_str().unwrap_or("").trim();
                    let res = v["resolution"].as_str().unwrap_or("").trim().to_ascii_lowercase();
                    if url_s.is_empty() || res.is_empty() || !seen.insert(res.clone()) {
                        continue;
                    }
                    let w = v["video_info"]["width"].as_i64().unwrap_or(0);
                    let h = v["video_info"]["height"].as_i64().unwrap_or(0);
                    let (label, rank) = resolution_meta(&res, w, h);
                    out.push(TranscodeStream {
                        resolution: res,
                        label,
                        rank,
                        url: url_s.to_string(),
                    });
                }
            }
            out.sort_by(|a, b| b.rank.cmp(&a.rank));
            return Ok((out, ck));
        }
        Err(SourceError::msg("云端转码尚未就绪，请稍后重试"))
    }

    pub fn resolve_play(
        &self,
        s: &Server,
        e: &Entry,
        quality_id: &str,
    ) -> Result<ResolvedPlay, SourceError> {
        let fid = e.id.trim();
        if fid.is_empty() {
            return Err(SourceError::msg("缺少夸克文件 ID"));
        }
        let ck = self.cookie_of(s);
        if ck.is_empty() {
            return Err(SourceError::auth("夸克网盘缺少 Cookie，请重新登录"));
        }
        let want = quality_id.trim().to_ascii_lowercase();
        let want_transcode =
            want == QUALITY_TRANSCODE_AUTO || want.starts_with(TRANSCODE_PREFIX);

        let (dl_res, tr_res) = lp_httpx::runtime().block_on(async {
            let fids = vec![fid.to_string()];
            let dl_fut = self.fetch_download_urls(&s.id, &ck, &fids);
            let tr_timeout = if want_transcode {
                Duration::from_secs(15)
            } else {
                Duration::from_secs(5)
            };
            let tr_retries = if want_transcode { 2 } else { 0 };
            let tr_fut = self.fetch_transcode_streams(&s.id, ck.clone(), fid, tr_retries, tr_timeout);
            tokio::join!(dl_fut, tr_fut)
        });

        let (dl_url, dl_err) = match dl_res {
            Ok((map, _)) => match map.get(fid) {
                Some(u) if !u.is_empty() => (u.clone(), None),
                _ => (String::new(), Some(SourceError::msg("夸克未返回下载直链"))),
            },
            Err(e) => (String::new(), Some(e)),
        };
        let (tr_streams, tr_err) = match tr_res {
            Ok((list, _)) => (list, None),
            Err(e) => (Vec::new(), Some(e)),
        };

        let mut latest_ck = self.cookie_of(s);
        if latest_ck.is_empty() {
            latest_ck = ck;
        }

        let mut qualities = Vec::with_capacity(tr_streams.len() + 1);
        if !dl_url.is_empty() {
            qualities.push(PlayQuality {
                id: QUALITY_ORIGINAL.into(),
                label: "原画直链 (多线程预取)".into(),
                rank: 1000,
            });
        }
        for ts in &tr_streams {
            qualities.push(PlayQuality {
                id: format!("{TRANSCODE_PREFIX}{}", ts.resolution),
                label: ts.label.clone(),
                rank: ts.rank,
            });
        }
        qualities.sort_by(|a, b| b.rank.cmp(&a.rank));

        let pick_tr = |want_res: &str| -> Option<&TranscodeStream> {
            if !want_res.is_empty() {
                if let Some(hit) = tr_streams.iter().find(|t| t.resolution == want_res) {
                    return Some(hit);
                }
            }
            tr_streams.first()
        };

        let (chosen_url, chosen_id) = if want_transcode {
            let target = if want == QUALITY_TRANSCODE_AUTO {
                ""
            } else {
                want.strip_prefix(TRANSCODE_PREFIX).unwrap_or("")
            };
            if let Some(ts) = pick_tr(target) {
                (ts.url.clone(), format!("{TRANSCODE_PREFIX}{}", ts.resolution))
            } else if !dl_url.is_empty() {
                (dl_url, QUALITY_ORIGINAL.into())
            } else {
                (String::new(), String::new())
            }
        } else if !dl_url.is_empty() {
            (dl_url, QUALITY_ORIGINAL.into())
        } else if let Some(ts) = pick_tr("") {
            (ts.url.clone(), format!("{TRANSCODE_PREFIX}{}", ts.resolution))
        } else {
            (String::new(), String::new())
        };

        if chosen_url.is_empty() {
            if let Some(ref e) = dl_err {
                if e.is_auth {
                    return Err(e.clone());
                }
            }
            if let Some(ref e) = tr_err {
                if e.is_auth {
                    return Err(e.clone());
                }
            }
            if want_transcode {
                if let Some(e) = tr_err {
                    return Err(e);
                }
            }
            if let Some(e) = dl_err {
                return Err(e);
            }
            if let Some(e) = tr_err {
                return Err(e);
            }
            return Err(SourceError::msg("无法获取该夸克视频的播放地址"));
        }

        let mut headers = HashMap::new();
        headers.insert("Cookie".into(), latest_ck.clone());
        headers.insert("Referer".into(), DEFAULT_REFERER.into());
        headers.insert("Origin".into(), DEFAULT_ORIGIN.into());

        let subtitles = self.resolve_sibling_subtitles(&s.id, &latest_ck, e);

        Ok(ResolvedPlay {
            url: chosen_url,
            title: e.name.clone(),
            http_headers: headers,
            user_agent_override: Some(DEFAULT_UA.into()),
            subtitles,
            qualities,
            selected_quality_id: Some(chosen_id),
        })
    }

    fn resolve_sibling_subtitles(&self, server_id: &str, ck: &str, e: &Entry) -> Vec<Subtitle> {
        let Some(pdir) = e
            .raw
            .as_ref()
            .and_then(|v| v["pdir_fid"].as_str())
            .filter(|s| !s.is_empty())
        else {
            return Vec::new();
        };
        let key = format!("{server_id}|{pdir}");
        let entries = {
            let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
            match g.dir_cache.get(&key) {
                Some(ci) if ci.at.elapsed() <= DIR_CACHE_TTL => ci.entries.clone(),
                Some(_) => {
                    g.dir_cache.remove(&key);
                    return Vec::new();
                }
                None => return Vec::new(),
            }
        };
        let video_stem = Path::new(&e.name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        if video_stem.is_empty() {
            return Vec::new();
        }
        let matched: Vec<Entry> = entries
            .into_iter()
            .filter(|item| {
                if item.is_dir || item.id == e.id {
                    return false;
                }
                let ext = Path::new(&item.name)
                    .extension()
                    .and_then(|x| x.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if !matches!(ext.as_str(), "srt" | "ass" | "ssa" | "vtt") {
                    return false;
                }
                if item.size.unwrap_or(0) as usize > MAX_SUB_FILE_BYTES {
                    return false;
                }
                let stem = Path::new(&item.name)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_lowercase();
                stem == video_stem
                    || stem.starts_with(&format!("{video_stem}."))
                    || stem.starts_with(&format!("{video_stem}_"))
                    || stem.starts_with(&format!("{video_stem}-"))
            })
            .collect();
        if matched.is_empty() {
            return Vec::new();
        }
        let fids: Vec<String> = matched.iter().map(|m| m.id.clone()).collect();
        let Ok((url_map, latest_ck)) =
            lp_httpx::runtime().block_on(self.fetch_download_urls(server_id, ck, &fids))
        else {
            return Vec::new();
        };
        let cache_dir = lp_paths::cache_dir().join("quark-subs");
        let _ = fs::create_dir_all(&cache_dir);

        let mut out = Vec::new();
        for m in matched {
            let Some(dl) = url_map.get(&m.id) else {
                continue;
            };
            let ext = Path::new(&m.name)
                .extension()
                .and_then(|x| x.to_str())
                .map(|x| format!(".{}", x.to_ascii_lowercase()))
                .unwrap_or_default();
            let mut h = Sha256::new();
            h.update(format!("{}|{}", m.id, m.name).as_bytes());
            let hash = hex::encode(&h.finalize()[..8]);
            let local_path = cache_dir.join(format!("{hash}{ext}"));
            if !local_path.is_file() {
                if download_small_file(dl, &latest_ck, &local_path).is_err() {
                    continue;
                }
            }
            out.push(Subtitle {
                url: local_path.to_string_lossy().into_owned(),
                title: Some(m.name),
                language: None,
                http_headers: HashMap::new(),
            });
        }
        out
    }
}

struct TranscodeStream {
    resolution: String,
    label: String,
    rank: i32,
    url: String,
}

fn resolution_meta(res: &str, w: i64, h: i64) -> (String, i32) {
    let dim = if w > 0 && h > 0 {
        format!(" {}p", w.min(h))
    } else {
        String::new()
    };
    match res {
        "4k" => ("云端 4K (转码流)".into(), 400),
        "2k" => ("云端 2K (转码流)".into(), 300),
        "super" => ("云端超清 1080P".into(), 200),
        "high" => ("云端高清 720P".into(), 100),
        "normal" => ("云端流畅 480P".into(), 50),
        "low" => ("云端省流 360P".into(), 20),
        _ => (format!("云端转码 ({}{dim})", res.to_uppercase()), 40),
    }
}

#[derive(Deserialize)]
struct QuarkFileItem {
    #[serde(default)]
    fid: String,
    #[serde(default)]
    pdir_fid: String,
    #[serde(default)]
    file_name: String,
    #[serde(default)]
    dir: bool,
    #[serde(default)]
    file: bool,
    #[serde(default)]
    size: i64,
    #[serde(default)]
    format_type: String,
    #[serde(default)]
    preview_url: String,
    #[serde(default)]
    thumbnail: String,
    #[serde(rename = "l_updated_at", default)]
    updated_at: i64,
}

impl QuarkFileItem {
    fn to_entry(self, pdir: &str) -> Entry {
        let is_dir = self.dir || (!self.file && self.format_type.is_empty());
        let is_video = !is_dir
            && (is_video_file_name(&self.file_name)
                || self.format_type.to_ascii_lowercase().starts_with("video/"));
        let size = if !is_dir && self.size > 0 {
            Some(self.size)
        } else {
            None
        };
        let thumb_url = if !self.preview_url.trim().is_empty() {
            Some(self.preview_url.trim().to_string())
        } else if !self.thumbnail.trim().is_empty() {
            Some(self.thumbnail.trim().to_string())
        } else {
            None
        };
        let parent = if self.pdir_fid.is_empty() {
            pdir.to_string()
        } else {
            self.pdir_fid
        };
        let raw = json!({
            "fid": self.fid,
            "pdir_fid": parent,
            "file_name": self.file_name,
            "size": self.size,
            "format_type": self.format_type,
            "updated_at": self.updated_at,
        });
        Entry {
            id: self.fid,
            name: self.file_name,
            is_dir,
            is_video,
            size,
            thumb_url,
            raw: Some(raw),
        }
    }
}

fn check_api_status(j: &Value) -> Result<(), SourceError> {
    let status = j["status"].as_i64().unwrap_or(0);
    let code = j["code"].as_i64().unwrap_or(0);
    if (status == 0 || status == 200) && code == 0 {
        return Ok(());
    }
    let msg = j["message"].as_str().unwrap_or("").trim();
    if status == 401 || matches!(code, 31001 | 41008 | 10002) {
        let m = if msg.is_empty() {
            "登录已失效，请重新扫码或更新 Cookie"
        } else {
            msg
        };
        return Err(SourceError::auth(format!("夸克认证失败: {m}")));
    }
    if code == 23018 {
        return Err(SourceError::msg("夸克直链触发单文件大小限制 (code=23018)"));
    }
    let m = if msg.is_empty() {
        format!("status={status} code={code}")
    } else {
        msg.to_string()
    };
    Err(SourceError::msg(format!("夸克网盘返回错误: {m}")))
}

fn download_small_file(raw_url: &str, ck: &str, dst: &Path) -> Result<(), String> {
    let u = raw_url.to_string();
    let cookie = ck.to_string();
    let data = lp_httpx::runtime().block_on(async move {
        let client = lp_httpx::client_for_url(lp_httpx::Lane::Api, &u);
        let resp = apply_quark_headers(client.get(&u), &cookie)
            .timeout(Duration::from_secs(6))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("status {}", resp.status().as_u16()));
        }
        let b = resp.bytes().await.map_err(|e| e.to_string())?;
        if b.is_empty() || b.len() > MAX_SUB_FILE_BYTES {
            return Err("empty or too large".into());
        }
        Ok(b.to_vec())
    })?;
    let tmp = dst.with_extension("tmp");
    fs::write(&tmp, &data).map_err(|e| e.to_string())?;
    fs::rename(&tmp, dst).map_err(|e| e.to_string())
}

pub(crate) fn apply_quark_headers(
    mut req: reqwest::RequestBuilder,
    cookie: &str,
) -> reqwest::RequestBuilder {
    req = req
        .header("User-Agent", DEFAULT_UA)
        .header("Referer", DEFAULT_REFERER)
        .header("Origin", DEFAULT_ORIGIN)
        .header("Accept", "application/json, text/plain, */*");
    if !cookie.is_empty() {
        req = req.header("Cookie", cookie);
    }
    req
}

pub(crate) fn extract_set_cookies(headers: &reqwest::header::HeaderMap) -> Vec<String> {
    headers
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok().map(ToString::to_string))
        .collect()
}

pub fn normalize_cookie(raw: &str) -> String {
    let mut s = raw.trim().replace('\r', "").replace('\n', "; ");
    if s.get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("cookie:"))
    {
        s = s[7..].trim().to_string();
    }
    let pairs = parse_cookie_pairs(&s);
    format_cookie_pairs(&pairs)
}

fn parse_cookie_pairs(raw: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut idx: HashMap<String, usize> = HashMap::new();
    for part in raw.split(';') {
        let p = part.trim();
        let Some((k, v)) = p.split_once('=') else {
            continue;
        };
        let k = k.trim();
        let v = v.trim();
        if k.is_empty() {
            continue;
        }
        if let Some(&pos) = idx.get(k) {
            out[pos].1 = v.to_string();
        } else {
            idx.insert(k.to_string(), out.len());
            out.push((k.to_string(), v.to_string()));
        }
    }
    out
}

fn format_cookie_pairs(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .filter(|(k, _)| !k.is_empty())
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

pub(crate) fn merge_cookie_headers(old_header: &str, set_cookies: &[String]) -> (String, bool) {
    if set_cookies.is_empty() {
        return (old_header.to_string(), false);
    }
    let mut pairs = parse_cookie_pairs(old_header);
    let mut idx: HashMap<String, usize> = pairs
        .iter()
        .enumerate()
        .map(|(i, (k, _))| (k.clone(), i))
        .collect();
    let mut changed = false;
    for raw in set_cookies {
        let first = raw.split(';').next().unwrap_or("").trim();
        let Some((k, v)) = first.split_once('=') else {
            continue;
        };
        let name = k.trim();
        let val = v.trim();
        if name.is_empty() || val.is_empty() {
            continue;
        }
        if let Some(&pos) = idx.get(name) {
            if pairs[pos].1 != val {
                pairs[pos].1 = val.to_string();
                changed = true;
            }
        } else {
            idx.insert(name.to_string(), pairs.len());
            pairs.push((name.to_string(), val.to_string()));
            changed = true;
        }
    }
    if !changed {
        (old_header.to_string(), false)
    } else {
        (format_cookie_pairs(&pairs), true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_cookie_handles_non_ascii_without_panic() {
        assert_eq!(normalize_cookie("中文前缀=值; a=1"), "中文前缀=值; a=1");
        assert_eq!(normalize_cookie("Cookie: k=v"), "k=v");
    }
}
