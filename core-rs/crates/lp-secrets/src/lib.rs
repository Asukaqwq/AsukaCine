//! 编译期可选凭据解密与运行期用户自定义 API 凭据管理（对齐 core/secrets）。
//!
//! 公开构建（`LP_PUBLIC_BUILD=1`）默认不内置任何密钥；用户可在设置中自行填写。

use std::sync::{Arc, OnceLock, RwLock};

use aes::Aes256;
use aes::cipher::{BlockDecryptMut, KeyIvInit};
use base64::{Engine as _, engine::general_purpose::STANDARD};

const OBF_KEY: &[u8; 32] = b"LinPlayer-tmdb-ranking-key-v1!!!";

const BUILD_DANDAN_APP_ID: &str = env!("LP_SEALED_DANDAN_APP_ID");
const BUILD_DANDAN_SECRET_ENC: &str = env!("LP_SEALED_DANDAN_SECRET_ENC");
const BUILD_TMDB_KEY_ENC: &str = env!("LP_SEALED_TMDB_KEY_ENC");
const BUILD_MDBLIST_KEY_ENC: &str = env!("LP_SEALED_MDBLIST_KEY_ENC");

type HookFn = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct RuntimeCreds {
    tmdb_key: String,
    mdblist_key: String,
    dandan_app_id: String,
    dandan_app_secret: String,
    hooks: Vec<HookFn>,
}

static STATE: OnceLock<RwLock<RuntimeCreds>> = OnceLock::new();

fn state() -> &'static RwLock<RuntimeCreds> {
    STATE.get_or_init(|| RwLock::new(RuntimeCreds::default()))
}

/// 解密 base64(AES-256-CBC/PKCS7, IV = OBF_KEY[0..16])，任何异常均静默回空串。
pub fn decrypt(enc: &str) -> String {
    let trimmed = enc.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Ok(mut ct) = STANDARD.decode(trimmed) else {
        return String::new();
    };
    if ct.is_empty() || ct.len() % 16 != 0 {
        return String::new();
    }
    let iv = &OBF_KEY[..16];
    let mut dec = cbc::Decryptor::<Aes256>::new(OBF_KEY.into(), iv.into());
    dec.decrypt_blocks_mut(unsafe {
        std::slice::from_raw_parts_mut(ct.as_mut_ptr().cast(), ct.len() / 16)
    });
    let Some(pt) = unpad_pkcs7(&ct) else {
        return String::new();
    };
    std::str::from_utf8(pt)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn unpad_pkcs7(b: &[u8]) -> Option<&[u8]> {
    let &n = b.last()?;
    let n = n as usize;
    if n == 0 || n > 16 || n > b.len() {
        return None;
    }
    let pad = &b[b.len() - n..];
    if pad.iter().all(|&c| c as usize == n) {
        Some(&b[..b.len() - n])
    } else {
        None
    }
}

/// 多串换行轮换密钥取第一条非空项。
pub fn first_secret(raw: &str) -> String {
    for line in raw.lines() {
        let s = line.trim();
        if !s.is_empty() {
            return s.to_string();
        }
    }
    String::new()
}

pub fn register_api_keys_changed_hook<F>(f: F)
where
    F: Fn() + Send + Sync + 'static,
{
    let mut g = state().write().unwrap_or_else(|e| e.into_inner());
    g.hooks.push(Arc::new(f));
}

pub fn set_runtime_api_keys(tmdb_key: &str, mdblist_key: &str) {
    let t = tmdb_key.trim().to_string();
    let m = mdblist_key.trim().to_string();
    let hooks = {
        let mut g = state().write().unwrap_or_else(|e| e.into_inner());
        let changed = g.tmdb_key != t || g.mdblist_key != m;
        g.tmdb_key = t;
        g.mdblist_key = m;
        if changed {
            g.hooks.clone()
        } else {
            Vec::new()
        }
    };
    for h in hooks {
        h();
    }
}

pub fn set_runtime_dandan_creds(app_id: &str, app_secret: &str) {
    let id = app_id.trim().to_string();
    let sec = app_secret.trim().to_string();
    let hooks = {
        let mut g = state().write().unwrap_or_else(|e| e.into_inner());
        let changed = g.dandan_app_id != id || g.dandan_app_secret != sec;
        g.dandan_app_id = id;
        g.dandan_app_secret = sec;
        if changed {
            g.hooks.clone()
        } else {
            Vec::new()
        }
    };
    for h in hooks {
        h();
    }
}

pub fn dandan_app_id() -> String {
    let uid = state()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .dandan_app_id
        .clone();
    if !uid.is_empty() {
        return uid;
    }
    BUILD_DANDAN_APP_ID.trim().to_string()
}

pub fn dandan_app_secret() -> String {
    let usec = state()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .dandan_app_secret
        .clone();
    if !usec.is_empty() {
        return first_secret(&usec);
    }
    first_secret(&decrypt(BUILD_DANDAN_SECRET_ENC))
}

/// 凭据齐备则返回 `Some((app_id, secret))`；若用户只填了其中一项，绝不与编译期另一半混拼。
pub fn dandan_creds() -> Option<(String, String)> {
    let (uid, usec) = {
        let g = state().read().unwrap_or_else(|e| e.into_inner());
        (g.dandan_app_id.clone(), g.dandan_app_secret.clone())
    };
    if !uid.is_empty() || !usec.is_empty() {
        let sec = first_secret(&usec);
        if uid.is_empty() || sec.is_empty() {
            return None;
        }
        return Some((uid, sec));
    }
    let id = BUILD_DANDAN_APP_ID.trim().to_string();
    let sec = first_secret(&decrypt(BUILD_DANDAN_SECRET_ENC));
    if id.is_empty() || sec.is_empty() {
        None
    } else {
        Some((id, sec))
    }
}

pub fn dandan_configured() -> bool {
    dandan_creds().is_some()
}

pub fn tmdb_key() -> String {
    let u = state()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .tmdb_key
        .clone();
    if !u.is_empty() {
        return u;
    }
    decrypt(BUILD_TMDB_KEY_ENC)
}

pub fn tmdb_configured() -> bool {
    !tmdb_key().is_empty()
}

pub fn mdblist_key() -> String {
    let u = state()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .mdblist_key
        .clone();
    if !u.is_empty() {
        return u;
    }
    decrypt(BUILD_MDBLIST_KEY_ENC)
}

pub fn mdblist_configured() -> bool {
    !mdblist_key().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::{BlockEncryptMut, block_padding::Pkcs7};

    #[test]
    fn roundtrip_aes_cbc_pkcs7_and_reject_corrupt_padding() {
        let enc = cbc::Encryptor::<Aes256>::new(OBF_KEY.into(), (&OBF_KEY[..16]).into())
            .encrypt_padded_vec_mut::<Pkcs7>(b"secret-line-1\nsecret-line-2");
        let b64 = STANDARD.encode(enc);
        let plain = decrypt(&b64);
        assert_eq!(plain, "secret-line-1\nsecret-line-2");
        assert_eq!(first_secret(&plain), "secret-line-1");
        assert_eq!(decrypt("not-valid-base64!!!"), "");
    }

    #[test]
    fn partial_runtime_dandan_creds_never_mix_with_build_creds() {
        set_runtime_dandan_creds("only-id", "");
        assert!(dandan_creds().is_none());
        set_runtime_dandan_creds("my-id", "s1\ns2");
        assert_eq!(
            dandan_creds(),
            Some(("my-id".to_string(), "s1".to_string()))
        );
        set_runtime_dandan_creds("", "");
    }
}
