//! 媒体版本、流规格、杜比视界/HDR 判别与首页 Hero 随机推荐（对齐 core/emby/mediainfo.go）。

use std::time::Duration;

use reqwest::Method;
use serde::{Deserialize, Serialize};

use crate::client::{EmbyClient, filter_blocked, url_enc};
use crate::httperr::EmbyError;
use crate::lists::SERVER_PAGE_CAP;
use crate::media::pick_index;
use crate::types::{
    Item, ItemsResponse, RawMediaSource, RawMediaStream, Session, from_raw, non_empty,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamInfo {
    pub index: i64,
    pub type_: String,
    pub codec: String,
    pub profile: Option<String>,
    pub title: Option<String>,
    pub display_title: Option<String>,
    pub language: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub bitrate: Option<i64>,
    pub channels: Option<i64>,
    pub channel_layout: Option<String>,
    pub frame_rate: Option<f64>,
    pub video_range: Option<String>,
    pub video_range_type: Option<String>,
    pub is_default: bool,
    pub is_external: bool,
    pub delivery_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaVersion {
    pub id: String,
    pub name: String,
    pub container: Option<String>,
    pub size_bytes: Option<i64>,
    pub bitrate: Option<i64>,
    pub runtime_secs: f64,
    pub streams: Vec<StreamInfo>,
    pub preferred: bool,
}

fn not_unknown(opt: Option<String>) -> Option<String> {
    opt.filter(|s| !s.is_empty() && s != "Unknown")
}

pub fn is_dolby_vision(s: &StreamInfo) -> bool {
    if s.type_ != "Video" {
        return false;
    }
    if let Some(ref rt) = s.video_range_type {
        let low = rt.to_ascii_lowercase();
        if low.contains("dovi") || low.contains("dolby") {
            return true;
        }
    }
    let c = s.codec.to_ascii_lowercase();
    if c.contains("dvhe") || c.contains("dvh1") || c.contains("dav1") {
        return true;
    }
    s.profile
        .as_deref()
        .map(|p| p.to_ascii_lowercase().contains("dolby vision"))
        .unwrap_or(false)
}

pub(crate) fn range_label(s: &RawMediaStream) -> Option<String> {
    let rt = s
        .video_range_type
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let dv = is_dolby_vision(&StreamInfo {
        index: 0,
        type_: "Video".into(),
        codec: s.codec.clone().unwrap_or_default(),
        profile: s.profile.clone(),
        title: None,
        display_title: None,
        language: None,
        width: None,
        height: None,
        bitrate: None,
        channels: None,
        channel_layout: None,
        frame_rate: None,
        video_range: None,
        video_range_type: s.video_range_type.clone(),
        is_default: false,
        is_external: false,
        delivery_url: None,
    });
    let label = if dv {
        "DV"
    } else if rt.contains("hdr10plus") {
        "HDR10+"
    } else if rt.contains("hdr10") {
        "HDR10"
    } else if rt.contains("hlg") {
        "HLG"
    } else if s
        .video_range
        .as_deref()
        .map(|v| v.eq_ignore_ascii_case("HDR"))
        .unwrap_or(false)
    {
        "HDR"
    } else {
        ""
    };
    if label.is_empty() {
        None
    } else {
        Some(label.to_string())
    }
}

pub(crate) fn source_match_text(m: &RawMediaSource) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(ref v) = m.name {
        if !v.is_empty() {
            parts.push(v.clone());
        }
    }
    if let Some(ref v) = m.container {
        if !v.is_empty() {
            parts.push(v.clone());
        }
    }
    for st in &m.media_streams {
        if st.type_.as_deref() != Some("Video") {
            continue;
        }
        for opt in [
            &st.display_title,
            &st.codec,
            &st.profile,
            &st.video_range,
            &st.video_range_type,
        ] {
            if let Some(v) = opt {
                if !v.is_empty() {
                    parts.push(v.clone());
                }
            }
        }
        if let Some(h) = st.height {
            parts.push(format!("{h} {h}p"));
            if h >= 4320 {
                parts.push("8K".into());
            } else if h >= 2160 {
                parts.push("4K".into());
            }
        }
    }
    parts.join(" ")
}

fn version_from(m: RawMediaSource) -> MediaVersion {
    let mut streams = Vec::new();
    for s in m.media_streams {
        let typ = s.type_.unwrap_or_default();
        if !matches!(typ.as_str(), "Video" | "Audio" | "Subtitle") {
            continue;
        }
        streams.push(StreamInfo {
            index: s.index.unwrap_or(0),
            type_: typ,
            codec: s.codec.unwrap_or_default(),
            profile: non_empty(s.profile),
            title: non_empty(s.title),
            display_title: non_empty(s.display_title),
            language: non_empty(s.language),
            width: s.width,
            height: s.height,
            bitrate: s.bitrate,
            channels: s.channels,
            channel_layout: non_empty(s.channel_layout),
            frame_rate: s.frame_rate,
            video_range: not_unknown(s.video_range),
            video_range_type: not_unknown(s.video_range_type),
            is_default: s.is_default.unwrap_or(false),
            is_external: s.is_external.unwrap_or(false),
            delivery_url: non_empty(s.delivery_url),
        });
    }
    MediaVersion {
        id: m.id.unwrap_or_default(),
        name: m.name.unwrap_or_default(),
        container: non_empty(m.container),
        size_bytes: m.size,
        bitrate: m.bitrate,
        runtime_secs: m.run_time_ticks.unwrap_or(0) as f64 / 1e7,
        streams,
        preferred: false,
    }
}

impl EmbyClient {
    pub fn media_versions(
        &self,
        s: &Session,
        item_id: &str,
        version_regex: &str,
    ) -> Result<Vec<MediaVersion>, EmbyError> {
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
            Some(b"{}".to_vec()),
            Duration::from_secs(20),
        )?;
        if !(200..300).contains(&status) {
            return Err(EmbyError::status_err(status, "取媒体信息"));
        }
        #[derive(Deserialize)]
        struct Wrap {
            #[serde(rename = "MediaSources", default, deserialize_with = "lp_config::de_null_default")]
            media_sources: Vec<RawMediaSource>,
        }
        let w: Wrap =
            serde_json::from_slice(&b).map_err(|e| EmbyError::Parse(format!("解析失败: {e}")))?;
        let texts: Vec<String> = w.media_sources.iter().map(source_match_text).collect();
        let mut out: Vec<MediaVersion> = w.media_sources.into_iter().map(version_from).collect();
        if let Some(i) = pick_index(&texts, version_regex) {
            out[i].preferred = true;
        }
        Ok(out)
    }

    pub fn random_picks(&self, s: &Session, limit: usize) -> Result<Vec<Item>, EmbyError> {
        let limit = if limit == 0 { 8 } else { limit };
        let want = (limit * 12).min(SERVER_PAGE_CAP);
        let u = format!(
            "{}/Users/{}/Items?Recursive=true&IncludeItemTypes=Movie,Series&SortBy=Random&Limit={want}&ImageTypes=Backdrop&Fields=Genres,ProductionYear,CommunityRating,Overview,ProviderIds",
            s.server,
            url_enc(&s.user_id)
        );
        let b = self.get_bytes(s, &u)?;
        let resp: ItemsResponse =
            serde_json::from_slice(&b).map_err(|e| EmbyError::Parse(format!("解析失败: {e}")))?;

        let mut with_logo = Vec::with_capacity(limit);
        let mut fallback = Vec::with_capacity(limit);
        for r in resp.items {
            let has_bd = !r.backdrop_image_tags.is_empty();
            let has_logo = r.image_tags.contains_key("Logo");
            let it = from_raw(r);
            if !has_bd {
                continue;
            }
            if fallback.len() < limit {
                fallback.push(it.clone());
            }
            if has_logo {
                with_logo.push(it);
                if with_logo.len() >= limit {
                    break;
                }
            }
        }
        let picked = filter_blocked(with_logo);
        if !picked.is_empty() {
            return Ok(picked);
        }
        Ok(filter_blocked(fallback))
    }
}
