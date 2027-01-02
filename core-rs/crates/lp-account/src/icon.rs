//! 服务器图标下载、本地缓存与上传（对齐 core/account/icon.go）。

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Serialize;

use lp_bus::{BusError, CmdCtx, E_INVALID, E_NOTFOUND};

const MAX_ICON_BYTES: usize = 4 << 20;
const ICON_TOTAL_TIMEOUT: Duration = Duration::from_secs(6);
const ICON_SINGLE_TIMEOUT: Duration = Duration::from_millis(2500);
const ICON_FAIL_TTL: Duration = Duration::from_secs(5 * 60);
const ICON_FAIL_MAX: usize = 128;

#[derive(Serialize)]
pub struct IconData {
    pub data_uri: String,
}

static ICON_FAIL: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();

fn fail_map() -> &'static Mutex<HashMap<String, Instant>> {
    ICON_FAIL.get_or_init(|| Mutex::new(HashMap::new()))
}

fn icon_failed_recently(server_id: &str) -> bool {
    let mut g = fail_map().lock().unwrap_or_else(|e| e.into_inner());
    let Some(&t) = g.get(server_id) else {
        return false;
    };
    if t.elapsed() >= ICON_FAIL_TTL {
        g.remove(server_id);
        return false;
    }
    true
}

fn mark_icon_failed(server_id: &str) {
    if server_id.is_empty() {
        return;
    }
    let mut g = fail_map().lock().unwrap_or_else(|e| e.into_inner());
    if g.len() >= ICON_FAIL_MAX {
        let keys: Vec<String> = g.keys().take(ICON_FAIL_MAX / 4).cloned().collect();
        for k in keys {
            g.remove(&k);
        }
    }
    g.insert(server_id.to_string(), Instant::now());
}

fn clear_icon_failed(server_id: &str) {
    fail_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(server_id);
}

fn icon_dir() -> PathBuf {
    lp_paths::cache_dir().join("icons")
}

fn icon_key(server_id: &str) -> String {
    server_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn icon_path(server_id: &str) -> PathBuf {
    icon_dir().join(icon_key(server_id))
}

pub fn sniff_image(b: &[u8]) -> Option<&'static str> {
    if b.len() >= 4 && b[0] == 0x89 && &b[1..4] == b"PNG" {
        return Some("image/png");
    }
    if b.len() >= 3 && b[0] == 0xFF && b[1] == 0xD8 && b[2] == 0xFF {
        return Some("image/jpeg");
    }
    if b.len() >= 4 && &b[..4] == b"GIF8" {
        return Some("image/gif");
    }
    if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if b.len() >= 4 && b[0] == 0 && b[1] == 0 && b[2] == 1 && b[3] == 0 {
        return Some("image/x-icon");
    }
    if b.len() >= 8 && b[0] == b'B' && b[1] == b'M' {
        return Some("image/bmp");
    }
    let head = &b[..b.len().min(256)];
    let h = String::from_utf8_lossy(head);
    let t = h.trim();
    if t.starts_with("<svg") || (t.starts_with("<?xml") && t.contains("<svg")) {
        return Some("image/svg+xml");
    }
    None
}

fn decodable(mime: &str) -> bool {
    mime != "image/svg+xml"
}

fn to_data_uri(b: &[u8]) -> String {
    let mime = sniff_image(b).unwrap_or("image/png");
    format!("data:{mime};base64,{}", STANDARD.encode(b))
}

pub fn official_icon_urls(server: &str) -> Vec<String> {
    let b = server.trim().trim_end_matches('/');
    if b.is_empty() {
        return Vec::new();
    }
    let lower = b.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Vec::new();
    }
    vec![
        format!("{b}/web/touchicon.png"),
        format!("{b}/web/touchicon144.png"),
        format!("{b}/web/apple-touch-icon.png"),
        format!("{b}/apple-touch-icon.png"),
        format!("{b}/web/favicon.ico"),
        format!("{b}/favicon.ico"),
    ]
}

pub fn icon_get_any(ctx: &CmdCtx, server_id: &str, urls: &[String]) -> Result<String, String> {
    if let Ok(b) = fs::read(icon_path(server_id)) {
        if !b.is_empty() {
            clear_icon_failed(server_id);
            return Ok(to_data_uri(&b));
        }
    }
    if icon_failed_recently(server_id) {
        return Err("服务器图标近期探测失败，暂不重试".into());
    }
    let start = Instant::now();
    let mut last_err: Option<String> = None;
    for u in urls {
        if u.trim().is_empty() {
            continue;
        }
        if ctx.is_cancelled() || start.elapsed() >= ICON_TOTAL_TIMEOUT {
            last_err = Some("超时或已取消".into());
            break;
        }
        match icon_get(server_id, u) {
            Ok(uri) => {
                clear_icon_failed(server_id);
                lp_bus::logf("info", &format!("服务器图标取到了:{u}"));
                return Ok(uri);
            }
            Err(e) => {
                lp_bus::logf("warn", &format!("服务器图标候选失败 {u}: {e}"));
                last_err = Some(e);
            }
        }
    }
    match last_err {
        Some(e) => {
            mark_icon_failed(server_id);
            Err(e)
        }
        None => Err("该服务器没有图标地址".into()),
    }
}

pub fn icon_get(server_id: &str, raw_url: &str) -> Result<String, String> {
    let p = icon_path(server_id);
    if let Ok(b) = fs::read(&p) {
        if !b.is_empty() {
            return Ok(to_data_uri(&b));
        }
    }
    let url = raw_url.trim();
    if url.is_empty() {
        return Err("该服务器没有图标地址".into());
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return icon_set_from_file(server_id, url);
    }

    let client = lp_httpx::client_for_url(lp_httpx::Lane::Api, url);
    let u = url.to_string();
    let bytes = lp_httpx::runtime().block_on(async move {
        let mut resp = client
            .get(&u)
            .timeout(ICON_SINGLE_TIMEOUT)
            .send()
            .await
            .map_err(|e| format!("下载图标失败: {e}"))?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(format!("下载图标失败: HTTP {status}"));
        }
        if let Some(cl) = resp.content_length() {
            if cl as usize > MAX_ICON_BYTES {
                return Err(format!("图标过大({cl} 字节)"));
            }
        }
        let mut out = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("读图标失败: {e}"))?
        {
            if out.len() + chunk.len() > MAX_ICON_BYTES {
                return Err(format!("图标过大(超过 {MAX_ICON_BYTES} 字节)"));
            }
            out.extend_from_slice(&chunk);
        }
        Ok::<Vec<u8>, String>(out)
    })?;

    if bytes.is_empty() {
        return Err("图标是空文件".into());
    }
    let Some(mime) = sniff_image(&bytes) else {
        return Err(format!(
            "这个地址回的不是图片(多半是反代把 404 变成了首页 HTML): {url}"
        ));
    };
    if !decodable(mime) {
        return Err(format!("图标是 {mime},客户端解不开"));
    }
    fs::create_dir_all(icon_dir()).map_err(|e| format!("建图标缓存目录失败: {e}"))?;
    fs::write(&p, &bytes).map_err(|e| format!("写图标缓存失败: {e}"))?;
    Ok(to_data_uri(&bytes))
}

pub fn icon_set_from_file(server_id: &str, file_path: &str) -> Result<String, String> {
    let st = fs::metadata(file_path).map_err(|e| format!("读不到该文件: {e}"))?;
    if st.len() as usize > MAX_ICON_BYTES {
        return Err(format!("图片过大({} 字节),上限 4MB", st.len()));
    }
    let b = fs::read(file_path).map_err(|e| format!("读图片失败: {e}"))?;
    if b.is_empty() {
        return Err("图片是空文件".into());
    }
    let Some(mime) = sniff_image(&b) else {
        return Err("这不是一张图片".into());
    };
    if !decodable(mime) {
        return Err("暂不支持 SVG 图标,换一张 PNG / JPG".into());
    }
    fs::create_dir_all(icon_dir()).map_err(|e| format!("建图标缓存目录失败: {e}"))?;
    fs::write(icon_path(server_id), &b).map_err(|e| format!("写图标缓存失败: {e}"))?;
    clear_icon_failed(server_id);
    Ok(to_data_uri(&b))
}

pub fn icon_clear(server_id: &str) {
    clear_icon_failed(server_id);
    let _ = fs::remove_file(icon_path(server_id));
}

/// 修改服务器地址（主键变化）时迁移本地已缓存/自定义图标文件，避免换域名后图标丢失。
pub fn icon_rename(old_server_id: &str, new_server_id: &str) {
    clear_icon_failed(old_server_id);
    clear_icon_failed(new_server_id);
    let src = icon_path(old_server_id);
    let dst = icon_path(new_server_id);
    if src == dst || !src.is_file() {
        return;
    }
    let _ = fs::create_dir_all(icon_dir());
    if fs::rename(&src, &dst).is_err() && fs::copy(&src, &dst).is_ok() {
        let _ = fs::remove_file(&src);
    }
}

pub(crate) fn register_icon_commands() {
    lp_bus::register("account.icon", |ctx, _seq, a| {
        let id = crate::str_arg(&a, "server_id");
        if id.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 server_id"));
        }
        let mut cands = Vec::new();
        let cfg = lp_config::current();
        if let Some(acc) = cfg.find(&id) {
            if let Some(ref u) = acc.icon_url {
                cands.push(u.clone());
            }
        }
        cands.extend(official_icon_urls(&id));
        let uri = icon_get_any(ctx, &id, &cands).map_err(|e| BusError::new(E_NOTFOUND, e))?;
        Ok(serde_json::to_value(IconData { data_uri: uri }).unwrap())
    });

    lp_bus::register("account.setAccountIconFile", |_ctx, _seq, a| {
        let id = crate::str_arg(&a, "server_id");
        let path = crate::str_arg(&a, "file_path");
        if id.is_empty() || path.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 server_id 或 file_path"));
        }
        let uri = icon_set_from_file(&id, &path).map_err(|e| BusError::new(E_INVALID, e))?;
        crate::update_and_sync(|c| {
            let Some(acc) = c.find(&id).cloned() else {
                return Err(BusError::new(E_NOTFOUND, format!("找不到该服务器: {id}")));
            };
            let mut a2 = acc;
            a2.icon_url = Some(path);
            c.upsert(a2);
            Ok(())
        })?;
        Ok(serde_json::to_value(IconData { data_uri: uri }).unwrap())
    });

    lp_bus::register("account.clearAccountIcon", |_ctx, _seq, a| {
        let id = crate::str_arg(&a, "server_id");
        if id.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 server_id"));
        }
        icon_clear(&id);
        Ok(serde_json::json!({ "cleared": true }))
    });
}
