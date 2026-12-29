use aes::Aes256;
use aes::cipher::{BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
use base64::{Engine as _, engine::general_purpose::STANDARD};

const OBF_KEY: &[u8; 32] = b"LinPlayer-tmdb-ranking-key-v1!!!";

fn seal(plain: &str) -> String {
    let trimmed = plain.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let iv = &OBF_KEY[..16];
    let enc = cbc::Encryptor::<Aes256>::new(OBF_KEY.into(), iv.into())
        .encrypt_padded_vec_mut::<Pkcs7>(trimmed.as_bytes());
    STANDARD.encode(enc)
}

fn env_var(name: &str) -> String {
    println!("cargo:rerun-if-env-changed={name}");
    std::env::var(name).unwrap_or_default().trim().to_string()
}

fn main() {
    println!("cargo:rerun-if-env-changed=LP_PUBLIC_BUILD");
    let public_build = std::env::var("LP_PUBLIC_BUILD").unwrap_or_default() == "1";

    let (dandan_id, dandan_sec_enc, tmdb_enc, mdblist_enc) = if public_build {
        (String::new(), String::new(), String::new(), String::new())
    } else {
        (
            env_var("DANDANPLAY_APP_ID"),
            seal(&env_var("DANDANPLAY_APP_SECRET")),
            seal(&env_var("TMDB_API_KEY")),
            seal(&env_var("MDBLIST_API_KEY")),
        )
    };

    println!("cargo:rustc-env=LP_SEALED_DANDAN_APP_ID={dandan_id}");
    println!("cargo:rustc-env=LP_SEALED_DANDAN_SECRET_ENC={dandan_sec_enc}");
    println!("cargo:rustc-env=LP_SEALED_TMDB_KEY_ENC={tmdb_enc}");
    println!("cargo:rustc-env=LP_SEALED_MDBLIST_KEY_ENC={mdblist_enc}");
}
