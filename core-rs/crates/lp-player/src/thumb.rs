//! 进度条本地缓存缩略图（独立 vo=null mpv 实例，严禁触发任何上游网络请求，对齐 core/player/thumb.go）。

use std::fs;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::json;

use crate::engine::prop_f;
use crate::mpv_api::{EV_NONE, EV_PLAYBACK_RESTART, MpvHandle, api};
use crate::warm::local_source;

const THUMB_WIDTH: i32 = 140;
const SEEK_SLACK: f64 = 30.0;

#[derive(Default)]
struct Thumber {
    h: Option<MpvHandle>,
    src: String,
}

static THUMBS: OnceLock<Mutex<Thumber>> = OnceLock::new();

fn thumbs() -> &'static Mutex<Thumber> {
    THUMBS.get_or_init(|| Mutex::new(Thumber::default()))
}

pub fn close_thumbs() {
    let mut g = thumbs().lock().unwrap_or_else(|e| e.into_inner());
    if let (Some(h), Ok(mpv)) = (g.h.take(), api()) {
        mpv.terminate_destroy(h);
    }
    g.src.clear();
}

impl Thumber {
    fn ensure(&mut self, src: &str) -> Result<(), String> {
        let mpv = api()?;
        if self.h.is_none() {
            let h = mpv.create().ok_or_else(|| "mpv_create 失败".to_string())?;
            let vf_scale = format!("scale={THUMB_WIDTH}:-2");
            for (k, v) in [
                ("vo", "null"),
                ("audio", "no"),
                ("sid", "no"),
                ("hwdec", "no"),
                ("pause", "yes"),
                ("keep-open", "always"),
                ("terminal", "no"),
                ("config", "no"),
                ("load-scripts", "no"),
                ("osc", "no"),
                ("ytdl", "no"),
                ("sub-auto", "no"),
                ("audio-file-auto", "no"),
                ("vd-lavc-fast", "yes"),
                ("vd-lavc-skiploopfilter", "all"),
                ("vd-lavc-threads", "2"),
                ("vf", vf_scale.as_str()),
                ("screenshot-format", "jpg"),
                ("screenshot-jpeg-quality", "80"),
                ("cache", "no"),
            ] {
                let _ = mpv.set_option_string(h, k, v);
            }
            let r = mpv.initialize(h);
            if r < 0 {
                mpv.terminate_destroy(h);
                return Err(format!("mpv_initialize 失败: {r}"));
            }
            self.h = Some(h);
        }
        if self.src == src {
            return Ok(());
        }
        self.src.clear();
        self.cmd(&["loadfile", src, "replace"])?;
        if !self.wait(EV_PLAYBACK_RESTART, Duration::from_secs(10)) {
            return Err("打不开(这一段多半没在本地缓存里)".into());
        }
        self.src = src.to_string();
        Ok(())
    }

    fn cmd(&self, args: &[&str]) -> Result<(), String> {
        let h = self.h.ok_or_else(|| "thumb mpv 未就绪".to_string())?;
        let mpv = api()?;
        let r = mpv.command(h, args);
        if r < 0 {
            Err(format!("mpv {} 失败: {r}", args.first().copied().unwrap_or("")))
        } else {
            Ok(())
        }
    }

    fn drain(&self) {
        let (Some(h), Ok(mpv)) = (self.h, api()) else {
            return;
        };
        for _ in 0..256 {
            match mpv.wait_event(h, 0.0) {
                Some((EV_NONE, _)) | None => return,
                _ => {}
            }
        }
    }

    fn wait(&self, want: i32, d: Duration) -> bool {
        let (Some(h), Ok(mpv)) = (self.h, api()) else {
            return false;
        };
        let deadline = Instant::now() + d;
        while Instant::now() < deadline {
            if let Some((id, _)) = mpv.wait_event(h, 0.05) {
                if id == want {
                    return true;
                }
            }
        }
        false
    }

    fn prop_f(&self, name: &str) -> f64 {
        let (Some(h), Ok(mpv)) = (self.h, api()) else {
            return -1.0;
        };
        mpv.get_property_string(h, name)
            .and_then(|s| s.trim().parse::<f64>().ok())
            .unwrap_or(-1.0)
    }

    fn grab(&self, pos: f64) -> Result<Vec<u8>, String> {
        self.drain();
        let ps = format!("{pos:.3}");
        self.cmd(&["seek", &ps, "absolute+keyframes"])?;
        if !self.wait(EV_PLAYBACK_RESTART, Duration::from_secs(3)) {
            return Err(format!("跳到 {pos:.1}s 没跳到(那一段不在缓存里)"));
        }
        let at = self.prop_f("time-pos");
        if at < pos - SEEK_SLACK || at > pos + SEEK_SLACK {
            return Err(format!("要 {pos:.1}s 却停在 {at:.1}s(那一段不在缓存里)"));
        }
        let dir = lp_paths::temp_dir();
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let f = dir.join("thumb.jpg");
        let _ = fs::remove_file(&f);
        let fs_s = f.to_string_lossy().to_string();
        self.cmd(&["screenshot-to-file", &fs_s, "video"])?;
        fs::read(&f).map_err(|e| format!("截图没落地: {e}"))
    }
}

fn in_cache(pos: f64, spans: &[[f64; 2]]) -> bool {
    let d = prop_f("duration");
    if d <= 0.0 {
        return false;
    }
    let f = pos / d;
    spans.iter().any(|sp| f >= sp[0] && f < sp[1])
}

pub fn register_thumb_commands() {
    lp_bus::register("player.thumbnail", |_ctx, _seq, a| {
        let pos = a
            .get("position")
            .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|n| n as f64)))
            .unwrap_or(0.0)
            .max(0.0);
        let (src, spans, _) = local_source();
        if src.is_empty() {
            return Ok(json!({"available": false, "why": "这条流没有本地缓存"}));
        }
        if !in_cache(pos, &spans) {
            return Ok(json!({"available": false, "why": "这个位置还没缓存到本地"}));
        }
        let mut g = thumbs().lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = g.ensure(&src) {
            return Ok(json!({"available": false, "why": e}));
        }
        match g.grab(pos) {
            Ok(bytes) => Ok(json!({
                "available": true,
                "jpeg": STANDARD.encode(&bytes),
                "position": pos,
            })),
            Err(e) => {
                g.src.clear();
                Ok(json!({"available": false, "why": e}))
            }
        }
    });
}
