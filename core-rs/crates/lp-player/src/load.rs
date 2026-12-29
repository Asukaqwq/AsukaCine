//! 起播唯一入口：无条件重置 http-header-fields / user-agent，并自动适配 mpv 0.36/0.38+ loadfile 语法（对齐 core/player/load.go）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::engine::{MPV_PLAYING, command, prop, reset_cadence, set_prop, wake_status};
use crate::transport::reset_audio_effects;

static LOADFILE_LEGACY: AtomicBool = AtomicBool::new(false);
static PLAY_URL: OnceLock<Mutex<String>> = OnceLock::new();

pub(crate) fn set_play_url(u: &str) {
    *PLAY_URL
        .get_or_init(|| Mutex::new(String::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = u.to_string();
}

pub(crate) fn get_play_url() -> String {
    PLAY_URL
        .get_or_init(|| Mutex::new(String::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

pub fn join_headers(headers: &HashMap<String, String>) -> String {
    if headers.is_empty() {
        return String::new();
    }
    let mut keys: Vec<&String> = headers.keys().collect();
    keys.sort();
    keys.into_iter()
        .map(|k| format!("{k}: {}", headers[k]))
        .collect::<Vec<_>>()
        .join(",")
}

pub fn load_args(url: &str, start_sec: f64, legacy: bool) -> Vec<String> {
    let mut args = vec!["loadfile".to_string(), url.to_string(), "replace".to_string()];
    if start_sec > 1.0 {
        if !legacy {
            args.push("-1".to_string());
        }
        args.push(format!("start={start_sec:.3}"));
    }
    args
}

pub fn load_with(
    url: &str,
    start_sec: f64,
    headers: &HashMap<String, String>,
    ua: &str,
) -> Result<(), String> {
    set_prop("http-header-fields", &join_headers(headers));
    let ua_eff = if ua.is_empty() {
        lp_httpx::ua()
    } else {
        ua.to_string()
    };
    set_prop("user-agent", &ua_eff);

    let legacy = LOADFILE_LEGACY.load(Ordering::Relaxed);
    let args1 = load_args(url, start_sec, legacy);
    let refs1: Vec<&str> = args1.iter().map(String::as_str).collect();
    let mut res = command(&refs1);
    if res.is_err() && start_sec > 1.0 {
        let args2 = load_args(url, start_sec, !legacy);
        let refs2: Vec<&str> = args2.iter().map(String::as_str).collect();
        if command(&refs2).is_ok() {
            LOADFILE_LEGACY.store(!legacy, Ordering::Relaxed);
            let sname = if !legacy { "旧(无 index)" } else { "新(带 index)" };
            lp_bus::logf(
                "info",
                &format!("loadfile 换用{sname}语法(这份 libmpv:{})", prop("mpv-version")),
            );
            res = Ok(());
        }
    }
    res.map_err(|e| format!("loadfile 失败: {e}"))?;

    set_play_url(url);
    MPV_PLAYING.store(true, Ordering::Release);
    wake_status();
    let pf = lp_config::reload_if_disk_exists().prefs_of();
    if let Some(v) = pf.player_volume {
        if (0.0..=130.0).contains(&v) {
            set_prop("volume", &format!("{v}"));
        }
    }
    set_prop("pause", "no");
    reset_cadence();
    reset_audio_effects();
    crate::thumb::close_thumbs();
    Ok(())
}
