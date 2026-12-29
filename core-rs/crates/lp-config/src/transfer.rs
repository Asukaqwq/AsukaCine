//! 设备间扫码搬配置（对齐 core/config/transfer.go，与 Richasy/Rodel CommonConfig 容器逐字节兼容）。

use std::collections::HashSet;
use std::io::{Read, Write};

use aes::Aes256;
use aes::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde_json::{Map, Value, json};

use crate::account::{Account, ServerLine};

pub const TRANSFER_PREFIX: &str = "LPSYNC1:";
pub const TRANSFER_CLIENT: &str = "LinPlayer";
pub const TRANSFER_VERSION: &str = "1.0";

/// 与 Go / Dart / 历史 Rust 版逐字节一致的内置默认密钥（32B）。
pub const BUILTIN_KEY: [u8; 32] = [
    0x4c, 0x69, 0x6e, 0x50, 0x6c, 0x61, 0x79, 0x65, // "LinPlaye"
    0x72, 0x2d, 0x63, 0x6f, 0x6d, 0x6d, 0x6f, 0x6e, // "r-common"
    0x2d, 0x63, 0x6f, 0x6e, 0x66, 0x69, 0x67, 0x2d, // "-config-"
    0x6b, 0x65, 0x79, 0x2d, 0x76, 0x31, 0x21, 0x00, // "key-v1!\0"
];

fn pkcs7_pad(data: &[u8]) -> Vec<u8> {
    let n = 16 - (data.len() % 16);
    let mut out = Vec::with_capacity(data.len() + n);
    out.extend_from_slice(data);
    out.resize(data.len() + n, n as u8);
    out
}

fn pkcs7_unpad(data: &[u8]) -> Option<&[u8]> {
    if data.is_empty() || data.len() % 16 != 0 {
        return None;
    }
    let n = *data.last()? as usize;
    if n == 0 || n > 16 || n > data.len() {
        return None;
    }
    let pad = &data[data.len() - n..];
    if pad.iter().all(|&c| c as usize == n) {
        Some(&data[..data.len() - n])
    } else {
        None
    }
}

fn encrypt_config(plain: &str, key: &[u8; 32]) -> String {
    let mut buf = pkcs7_pad(plain.as_bytes());
    let iv = &key[..16];
    let mut enc = cbc::Encryptor::<Aes256>::new(key.into(), iv.into());
    enc.encrypt_blocks_mut(unsafe {
        std::slice::from_raw_parts_mut(buf.as_mut_ptr().cast(), buf.len() / 16)
    });
    STANDARD.encode(&buf)
}

fn decrypt_config(s: &str, key: &[u8; 32]) -> Option<String> {
    let mut ct = STANDARD.decode(s.trim()).ok()?;
    if ct.is_empty() || ct.len() % 16 != 0 {
        return None;
    }
    let iv = &key[..16];
    let mut dec = cbc::Decryptor::<Aes256>::new(key.into(), iv.into());
    dec.decrypt_blocks_mut(unsafe {
        std::slice::from_raw_parts_mut(ct.as_mut_ptr().cast(), ct.len() / 16)
    });
    let pt = pkcs7_unpad(&ct)?;
    String::from_utf8(pt.to_vec()).ok()
}

fn account_to_common(a: &Account) -> Value {
    json!({
        "type": "emby",
        "id": a.server,
        "name": a.user_name,
        "url": a.server,
        "username": a.user_name,
        "user_id": a.user_id,
        "access_token": a.token,
        "linplayer": {
            "name": a.name,
            "remark": a.remark,
            "icon_url": a.icon_url,
            "password": a.password,
            "lines": a.lines,
            "active_line": a.active_line,
            "allow_insecure_tls": a.allow_insecure_tls,
            "source_kind": a.source_kind(),
            "source": a.rest_value("source"),
        }
    })
}

fn common_to_account(j: &Map<String, Value>) -> Option<Account> {
    let server = j
        .get("url")
        .and_then(Value::as_str)?
        .trim()
        .trim_end_matches('/')
        .to_string();
    if server.is_empty() {
        return None;
    }
    let get_str = |m: &Map<String, Value>, k: &str| -> String {
        m.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let get_opt = |m: &Map<String, Value>, k: &str| -> Option<String> {
        m.get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };
    let mut a = Account {
        server,
        token: get_str(j, "access_token"),
        user_id: get_str(j, "user_id"),
        user_name: get_str(j, "username"),
        ..Account::default()
    };
    if a.user_name.is_empty() {
        a.user_name = get_str(j, "name");
    }
    if let Some(ext) = j.get("linplayer").and_then(Value::as_object) {
        a.name = get_str(ext, "name");
        a.remark = get_opt(ext, "remark");
        a.icon_url = get_opt(ext, "icon_url");
        a.password = get_opt(ext, "password");
        if let Some(v) = ext.get("active_line").and_then(Value::as_u64) {
            a.active_line = v as usize;
        }
        a.allow_insecure_tls = ext
            .get("allow_insecure_tls")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if let Some(lines_val) = ext.get("lines") {
            if let Ok(lines) = serde_json::from_value::<Vec<ServerLine>>(lines_val.clone()) {
                a.lines = lines;
            }
        }
        let sk = get_str(ext, "source_kind");
        if !sk.is_empty() && sk != "emby" {
            a.set_rest_value("source_kind", Value::String(sk));
        }
        if let Some(src) = ext.get("source") {
            if !src.is_null() {
                a.set_rest_value("source", src.clone());
            }
        }
    }
    Some(a)
}

/// 组装 CommonConfig 容器（二维码与备份文件共用）。
pub fn build_container(accounts: &[Account], export_time_unix: i64) -> Map<String, Value> {
    let mut configs = Vec::with_capacity(accounts.len());
    for a in accounts {
        if let Ok(plain) = serde_json::to_string(&account_to_common(a)) {
            configs.push(Value::String(encrypt_config(&plain, &BUILTIN_KEY)));
        }
    }
    let mut m = Map::new();
    m.insert("from".into(), Value::String(TRANSFER_CLIENT.into()));
    m.insert("version".into(), Value::String(TRANSFER_VERSION.into()));
    m.insert("export_time".into(), Value::from(export_time_unix));
    m.insert("configs".into(), Value::Array(configs));
    m.insert("_key".into(), Value::String(STANDARD.encode(BUILTIN_KEY)));
    m
}

pub fn encode_transfer(accounts: &[Account], export_time_unix: i64) -> String {
    let container = Value::Object(build_container(accounts, export_time_unix));
    let Ok(raw) = serde_json::to_vec(&container) else {
        return String::new();
    };
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    if enc.write_all(&raw).is_err() {
        return String::new();
    }
    let Ok(gz) = enc.finish() else {
        return String::new();
    };
    format!("{TRANSFER_PREFIX}{}", URL_SAFE.encode(gz))
}

pub fn decode_transfer(raw: &str) -> Result<Vec<Account>, String> {
    let s = raw.trim();
    let Some(body) = s.strip_prefix(TRANSFER_PREFIX) else {
        return Err("不是 LinPlayer 配置二维码".into());
    };
    let gzb = URL_SAFE
        .decode(body)
        .map_err(|_| "载荷 base64 解码失败".to_string())?;
    let mut zr = GzDecoder::new(&gzb[..]);
    let mut jsonb = Vec::new();
    zr.read_to_end(&mut jsonb)
        .map_err(|_| "载荷解压失败".to_string())?;
    let container: Map<String, Value> =
        serde_json::from_slice(&jsonb).map_err(|_| "载荷 JSON 非法".to_string())?;
    Ok(accounts_from_container(&container))
}

pub fn accounts_from_container(container: &Map<String, Value>) -> Vec<Account> {
    let mut key = BUILTIN_KEY;
    if let Some(ks) = container.get("_key").and_then(Value::as_str) {
        if let Ok(kb) = STANDARD.decode(ks) {
            if kb.len() == 32 {
                key.copy_from_slice(&kb);
            }
        }
    }
    let Some(arr) = container.get("configs").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(cs) = item.as_str() else {
            continue;
        };
        let Some(plain) = decrypt_config(cs, &key) else {
            continue;
        };
        let Ok(j) = serde_json::from_str::<Map<String, Value>>(&plain) else {
            continue;
        };
        if let Some(a) = common_to_account(&j) {
            out.push(a);
        }
    }
    out
}

/// 按 server 合并：导入项覆盖同 server 旧项，其余保留，新项追加。
pub fn merge_accounts(existing: Vec<Account>, incoming: Vec<Account>) -> Vec<Account> {
    let ids: HashSet<&str> = incoming.iter().map(|a| a.server.as_str()).collect();
    let mut out: Vec<Account> = existing
        .into_iter()
        .filter(|a| !ids.contains(a.server.as_str()))
        .collect();
    out.extend(incoming);
    out
}
