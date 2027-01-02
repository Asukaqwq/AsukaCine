//! 取流（严禁转码流）、Range 路径实测、外挂/内封字幕解析与播放上报三件套（对齐 core/emby/playback.go & report.go）。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::client::{EmbyClient, url_enc};
use crate::httperr::EmbyError;
use crate::media::pick_index;
use crate::mediainfo::source_match_text;
use crate::types::{RawMediaSource, Session, non_empty};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalSub {
    pub url: String,
    pub title: String,
    pub lang: Option<String>,
    pub is_default: bool,
}

#[derive(Debug, Clone)]
pub struct EmbeddedSub {
    pub index: i64,
    pub codec: String,
    pub title: String,
    pub lang: Option<String>,
    pub delivery_url: String,
    pub is_text: bool,
    pub is_bitmap: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlaybackTarget {
    pub url: String,
    pub item_id: String,
    pub media_source_id: String,
    pub play_session_id: String,
    pub play_method: String,
    pub is_dolby_vision: bool,
    #[serde(skip)]
    pub is_hdr: bool,
    #[serde(skip)]
    pub source_name: String,
    pub external_subs: Vec<ExternalSub>,
    #[serde(skip)]
    pub embedded_subs: Vec<EmbeddedSub>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub headers: HashMap<String, String>,
}

fn device_profile_json() -> Vec<u8> {
    serde_json::to_vec(&json!({
        "DeviceProfile": {
            "MaxStreamingBitrate": 120000000,
            "MaxStaticBitrate": 100000000,
            "DirectPlayProfiles": [{"Type": "Video"}, {"Type": "Audio"}],
            "TranscodingProfiles": [],
            "ContainerProfiles": [],
            "CodecProfiles": [],
            "SubtitleProfiles": [
                {"Format": "srt", "Method": "External"},
                {"Format": "subrip", "Method": "External"},
                {"Format": "ass", "Method": "External"},
                {"Format": "ssa", "Method": "External"},
                {"Format": "vtt", "Method": "External"},
                {"Format": "webvtt", "Method": "External"},
                {"Format": "sub", "Method": "External"},
                {"Format": "idx", "Method": "External"},
                {"Format": "smi", "Method": "External"},
                {"Format": "pgssub", "Method": "Embed"},
                {"Format": "pgs", "Method": "Embed"},
                {"Format": "hdmv_pgs_subtitle", "Method": "Embed"},
                {"Format": "dvdsub", "Method": "Embed"},
                {"Format": "dvbsub", "Method": "Embed"},
                {"Format": "vobsub", "Method": "Embed"},
            ]
        }
    }))
    .unwrap()
}

fn has_dolby_vision(ms: &RawMediaSource) -> bool {
    for st in &ms.media_streams {
        if st.type_.as_deref() != Some("Video") {
            continue;
        }
        let rt = st.video_range_type.as_deref().unwrap_or("").to_ascii_lowercase();
        let codec = st.codec.as_deref().unwrap_or("").to_ascii_lowercase();
        let profile = st.profile.as_deref().unwrap_or("").to_ascii_lowercase();
        if rt.contains("dovi")
            || rt.contains("dolby")
            || codec.contains("dvhe")
            || codec.contains("dvh1")
            || codec.contains("dav1")
            || profile.contains("dolby vision")
        {
            return true;
        }
    }
    false
}

fn has_hdr(ms: &RawMediaSource) -> bool {
    if has_dolby_vision(ms) {
        return true;
    }
    for st in &ms.media_streams {
        if st.type_.as_deref() != Some("Video") {
            continue;
        }
        let vr = st.video_range.as_deref().unwrap_or("").to_ascii_lowercase();
        let rt = st.video_range_type.as_deref().unwrap_or("").to_ascii_lowercase();
        let ct = st.color_transfer.as_deref().unwrap_or("").to_ascii_lowercase();
        if vr == "hdr"
            || rt.contains("hdr")
            || rt.contains("hlg")
            || rt.contains("pq")
            || rt.contains("dovi")
            || rt.contains("dolby")
            || ct.contains("smpte2084")
            || ct.contains("arib-std-b67")
            || ct.contains("hlg")
            || ct.contains("pq")
        {
            return true;
        }
    }
    false
}

fn is_bitmap_sub_codec(codec: &str) -> bool {
    let c = codec.trim().to_ascii_lowercase();
    matches!(
        c.as_str(),
        "pgs" | "pgssub" | "hdmv_pgs_subtitle" | "dvdsub" | "dvd_subtitle" | "dvbsub" | "dvb_subtitle" | "vobsub" | "xsub"
    ) || c.contains("pgs")
        || c.contains("dvdsub")
        || c.contains("vobsub")
}

fn subtitle_path(item_id: &str, ms_id: &str, index: i64, ext: &str, token: &str) -> String {
    format!("/Videos/{item_id}/{ms_id}/Subtitles/{index}/0/Stream.{ext}?api_key={token}")
}

fn abs_url(s: &Session, path: &str) -> String {
    let mut u = if path.starts_with("http") {
        path.to_string()
    } else {
        format!("{}{path}", s.server)
    };
    if !u.contains("api_key=") {
        u.push(if u.contains('?') { '&' } else { '?' });
        u.push_str("api_key=");
        u.push_str(&s.token);
    }
    crate::zspace::normalize_media_url(&u)
}

fn external_subs(s: &Session, ms: &RawMediaSource, item_id: &str, ms_id: &str) -> Vec<ExternalSub> {
    let mut out = Vec::new();
    for st in &ms.media_streams {
        if st.type_.as_deref() != Some("Subtitle") || !st.is_external.unwrap_or(false) {
            continue;
        }
        let Some(index) = st.index else { continue };
        let codec = st
            .codec
            .as_deref()
            .unwrap_or("srt")
            .to_ascii_lowercase();
        let codec = if codec.is_empty() { "srt" } else { codec.as_str() };
        if matches!(codec, "pgssub" | "pgs" | "dvdsub" | "dvbsub") {
            continue;
        }
        let ext = match codec {
            "subrip" => "srt",
            "webvtt" => "vtt",
            other => other,
        };
        let u = match non_empty(st.delivery_url.clone()) {
            Some(d) => abs_url(s, &d),
            None => format!("{}{}", s.server, subtitle_path(item_id, ms_id, index, ext, &s.token)),
        };
        let title = non_empty(st.display_title.clone())
            .or_else(|| non_empty(st.language.clone()))
            .unwrap_or_else(|| format!("外挂字幕 {index}"));
        out.push(ExternalSub {
            url: u,
            title,
            lang: non_empty(st.language.clone()),
            is_default: st.is_default.unwrap_or(false),
        });
    }
    out
}

fn embedded_subs(s: &Session, ms: &RawMediaSource, item_id: &str, ms_id: &str) -> Vec<EmbeddedSub> {
    let mut out = Vec::new();
    for st in &ms.media_streams {
        if st.type_.as_deref() != Some("Subtitle") || st.is_external.unwrap_or(false) {
            continue;
        }
        let Some(index) = st.index else { continue };
        let codec = st
            .codec
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let is_bitmap = is_bitmap_sub_codec(&codec);
        let is_text = !is_bitmap;
        let ext = match codec.as_str() {
            "ass" | "ssa" => "ass",
            "webvtt" | "vtt" => "vtt",
            _ => "srt",
        };
        let delivery_url = if is_text {
            match non_empty(st.delivery_url.clone()) {
                Some(d) => abs_url(s, &d),
                None => format!("{}{}", s.server, subtitle_path(item_id, ms_id, index, ext, &s.token)),
            }
        } else {
            String::new()
        };
        let title = non_empty(st.title.clone())
            .or_else(|| non_empty(st.display_title.clone()))
            .or_else(|| non_empty(st.language.clone()))
            .unwrap_or_else(|| format!("内封字幕 {index}"));
        out.push(EmbeddedSub {
            index,
            codec,
            title,
            lang: non_empty(st.language.clone()),
            delivery_url,
            is_text,
            is_bitmap,
        });
    }
    out
}

static RANGE_PREFIX: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn range_cache() -> &'static Mutex<HashMap<String, String>> {
    RANGE_PREFIX.get_or_init(|| Mutex::new(HashMap::new()))
}

fn emby_prefixed(path: &str) -> Option<String> {
    if path.starts_with("http") || path.starts_with("/emby/") || path == "/emby" {
        return None;
    }
    if path.starts_with('/') {
        Some(format!("/emby{path}"))
    } else {
        Some(format!("/emby/{path}"))
    }
}

fn secs_to_ticks(secs: f64) -> i64 {
    (secs.max(0.0) * 1e7) as i64
}

impl EmbyClient {
    fn supports_range(&self, u: &str) -> bool {
        let client = lp_httpx::client_for_url(lp_httpx::Lane::Emby, u);
        let url_s = u.to_string();
        let ua = self.ua();
        lp_httpx::runtime().block_on(async move {
            client
                .get(&url_s)
                .timeout(Duration::from_secs(6))
                .header("Range", "bytes=0-0")
                .header("User-Agent", ua)
                .send()
                .await
                .map(|r| r.status().as_u16() == 206)
                .unwrap_or(false)
        })
    }

    fn seekable_path(&self, s: &Session, path: &str) -> String {
        let Some(alt) = emby_prefixed(path) else {
            return path.to_string();
        };
        if let Some(p) = range_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&s.server)
            .cloned()
        {
            return if p.is_empty() {
                path.to_string()
            } else {
                format!("{p}{path}")
            };
        }
        let plain_ok = self.supports_range(&abs_url(s, path));
        let emby_ok = !plain_ok && self.supports_range(&abs_url(s, &alt));
        let pre = if plain_ok || !emby_ok { "" } else { "/emby" };
        range_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(s.server.clone(), pre.to_string());
        if pre.is_empty() {
            path.to_string()
        } else {
            alt
        }
    }

    pub fn resolve_stream(
        &self,
        s: &Session,
        item_id: &str,
        media_source_id: &str,
        version_regex: &str,
    ) -> Result<PlaybackTarget, EmbyError> {
        let u = format!(
            "{}/Items/{}/PlaybackInfo?UserId={}",
            s.server,
            url_enc(item_id),
            url_enc(&s.user_id)
        );
        let auth = self.auth_header(&s.device_id);
        let (status, b) = self.send_request(
            Method::POST,
            &u,
            &s.server,
            Some(&s.token),
            Some(&auth),
            Some(device_profile_json()),
            Duration::from_secs(20),
        )?;
        if !(200..300).contains(&status) {
            return Err(EmbyError::status_err(status, "取播放流"));
        }
        #[derive(Deserialize)]
        struct PlayInfo {
            #[serde(rename = "MediaSources", default, deserialize_with = "lp_config::de_null_default")]
            media_sources: Vec<RawMediaSource>,
            #[serde(rename = "PlaySessionId", default)]
            play_session_id: Option<String>,
        }
        let info: PlayInfo = serde_json::from_slice(&b)
            .map_err(|e| EmbyError::Parse(format!("PlaybackInfo 解析失败: {e}")))?;

        let psid = info
            .play_session_id
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| format!("{}-{item_id}", s.device_id));

        let ms = if !media_source_id.is_empty() {
            info.media_sources
                .into_iter()
                .find(|m| m.id.as_deref() == Some(media_source_id))
                .ok_or_else(|| {
                    EmbyError::Other(format!(
                        "该条目没有版本 {media_source_id}(服务器可能已改动媒体源)"
                    ))
                })?
        } else {
            if info.media_sources.is_empty() {
                return Err(EmbyError::Other("该条目无可播放源".into()));
            }
            let texts: Vec<String> = info.media_sources.iter().map(source_match_text).collect();
            let idx = pick_index(&texts, version_regex).unwrap_or(0);
            info.media_sources.into_iter().nth(idx).unwrap()
        };

        let ms_id = ms.id.clone().unwrap_or_default();
        let url = if let Some(dsu) = non_empty(ms.direct_stream_url.clone()) {
            abs_url(s, &self.seekable_path(s, &dsu))
        } else {
            let ext = ms
                .container
                .as_deref()
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .map(|c| format!(".{c}"))
                .unwrap_or_default();
            crate::zspace::normalize_media_url(&format!(
                "{}/Videos/{}/stream{ext}?static=true&mediaSourceId={}&api_key={}",
                s.server,
                url_enc(item_id),
                url_enc(&ms_id),
                url_enc(&s.token)
            ))
        };

        Ok(PlaybackTarget {
            url,
            item_id: item_id.to_string(),
            media_source_id: ms_id.clone(),
            play_session_id: psid,
            play_method: "DirectStream".into(),
            is_dolby_vision: has_dolby_vision(&ms),
            is_hdr: has_hdr(&ms),
            source_name: ms.name.clone().unwrap_or_default(),
            external_subs: external_subs(s, &ms, item_id, &ms_id),
            embedded_subs: embedded_subs(s, &ms, item_id, &ms_id),
            headers: HashMap::new(),
        })
    }

    fn post_report(&self, s: &Session, endpoint: &str, body: serde_json::Value) -> Result<(), EmbyError> {
        let u = format!("{}/Sessions/Playing{endpoint}", s.server);
        let auth = self.auth_header(&s.device_id);
        let raw = serde_json::to_vec(&body).map_err(|e| EmbyError::Other(e.to_string()))?;
        let (status, _) = self.send_request(
            Method::POST,
            &u,
            &s.server,
            Some(&s.token),
            Some(&auth),
            Some(raw),
            Duration::from_secs(12),
        )?;
        if !(200..300).contains(&status) {
            return Err(EmbyError::status_err(status, "上报"));
        }
        Ok(())
    }

    pub fn report_start(&self, s: &Session, t: &PlaybackTarget, pos_secs: f64) -> Result<(), EmbyError> {
        self.post_report(
            s,
            "",
            json!({
                "ItemId": t.item_id,
                "MediaSourceId": t.media_source_id,
                "PlaySessionId": t.play_session_id,
                "PlayMethod": t.play_method,
                "PositionTicks": secs_to_ticks(pos_secs),
                "CanSeek": true,
                "IsPaused": false,
            }),
        )
    }

    pub fn report_progress(
        &self,
        s: &Session,
        t: &PlaybackTarget,
        pos_secs: f64,
        paused: bool,
    ) -> Result<(), EmbyError> {
        self.post_report(
            s,
            "/Progress",
            json!({
                "ItemId": t.item_id,
                "MediaSourceId": t.media_source_id,
                "PlaySessionId": t.play_session_id,
                "PlayMethod": t.play_method,
                "PositionTicks": secs_to_ticks(pos_secs),
                "IsPaused": paused,
                "EventName": "timeupdate",
            }),
        )
    }

    pub fn report_stopped(&self, s: &Session, t: &PlaybackTarget, pos_secs: f64) -> Result<(), EmbyError> {
        let res = self.post_report(
            s,
            "/Stopped",
            json!({
                "ItemId": t.item_id,
                "MediaSourceId": t.media_source_id,
                "PlaySessionId": t.play_session_id,
                "PositionTicks": secs_to_ticks(pos_secs),
            }),
        );
        crate::zspace::invalidate_resume(s);
        res
    }
}
