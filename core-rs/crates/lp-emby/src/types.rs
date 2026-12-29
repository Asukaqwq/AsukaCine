//! Emby 核心会话与条目数据模型（对齐 core/emby/emby.go）。

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::mediainfo::range_label;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Session {
    pub server: String,
    pub token: String,
    pub user_id: String,
    pub device_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source_kind: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Named {
    pub name: String,
    pub id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub type_: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub overview: String,
    pub is_folder: bool,
    pub has_primary: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub primary_tag: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_backdrop: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_type: Option<String>,
    pub runtime_secs: f64,
    pub resume_secs: f64,

    pub series_name: Option<String>,
    pub episode_no: Option<i64>,
    pub season_no: Option<i64>,

    pub video_height: Option<i64>,
    pub bitrate: Option<i64>,
    pub size_bytes: Option<i64>,
    pub video_range: Option<String>,

    pub played: bool,
    pub unplayed_item_count: i64,

    pub genres: Vec<String>,
    pub year: Option<i64>,
    pub rating: Option<f64>,

    pub provider_ids: HashMap<String, String>,
    pub presentation_unique_key: Option<String>,
    pub path: Option<String>,
    pub series_id: Option<String>,

    pub date_updated: Option<String>,
    pub sort_name: Option<String>,

    pub tags: Vec<String>,
    pub studios: Vec<Named>,

    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub poster_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub backdrop_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub logo_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmdb_id: Option<i64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub imdb_id: String,
}

fn is_false(v: &bool) -> bool {
    !*v
}

impl lp_blocklist::BlockItem for Item {
    fn block_id(&self) -> &str {
        &self.id
    }
    fn block_name(&self) -> &str {
        &self.name
    }
    fn block_series_id(&self) -> &str {
        self.series_id.as_deref().unwrap_or("")
    }
    fn block_series_name(&self) -> &str {
        self.series_name.as_deref().unwrap_or("")
    }
    fn has_series_name(&self) -> bool {
        self.series_name.is_some()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Page {
    pub items: Vec<Item>,
    pub total: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Counts {
    pub movie: u64,
    pub series: u64,
    pub episode: u64,
    pub boxset: u64,
}

// -------- Emby 线上反序列化结构 --------

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct RawItem {
    #[serde(rename = "Id", default, deserialize_with = "lp_config::de_null_default")]
    pub id: String,
    #[serde(rename = "Name", default)]
    pub name: Option<String>,
    #[serde(rename = "Type", default)]
    pub type_: Option<String>,
    #[serde(rename = "Overview", default)]
    pub overview: Option<String>,
    #[serde(rename = "IsFolder", default)]
    pub is_folder: Option<bool>,
    #[serde(rename = "CollectionType", default)]
    pub collection_type: Option<String>,
    #[serde(rename = "ImageTags", default, deserialize_with = "lp_config::de_null_default")]
    pub image_tags: HashMap<String, Value>,
    #[serde(rename = "BackdropImageTags", default, deserialize_with = "lp_config::de_null_default")]
    pub backdrop_image_tags: Vec<String>,
    #[serde(rename = "RunTimeTicks", default)]
    pub run_time_ticks: Option<i64>,
    #[serde(rename = "UserData", default)]
    pub user_data: Option<RawUserData>,
    #[serde(rename = "SeriesName", default)]
    pub series_name: Option<String>,
    #[serde(rename = "IndexNumber", default)]
    pub index_number: Option<i64>,
    #[serde(rename = "ParentIndexNumber", default)]
    pub parent_index_number: Option<i64>,
    #[serde(rename = "Bitrate", default)]
    pub bitrate: Option<i64>,
    #[serde(rename = "MediaSources", default, deserialize_with = "lp_config::de_null_default")]
    pub media_sources: Vec<RawMediaSource>,
    #[serde(rename = "Genres", default)]
    pub genres: Option<Vec<String>>,
    #[serde(rename = "ProductionYear", default)]
    pub production_year: Option<i64>,
    #[serde(rename = "CommunityRating", default)]
    pub community_rating: Option<f64>,
    #[serde(rename = "ProviderIds", default)]
    pub provider_ids: Option<HashMap<String, String>>,
    #[serde(rename = "PresentationUniqueKey", default)]
    pub presentation_unique_key: Option<String>,
    #[serde(rename = "Path", default)]
    pub path: Option<String>,
    #[serde(rename = "SeriesId", default)]
    pub series_id: Option<String>,
    #[serde(rename = "DateCreated", default)]
    pub date_created: Option<String>,
    #[serde(rename = "DateLastMediaAdded", default)]
    pub date_last_media_added: Option<String>,
    #[serde(rename = "SortName", default)]
    pub sort_name: Option<String>,
    #[serde(rename = "Tags", default)]
    pub tags: Option<Vec<String>>,
    #[serde(rename = "Studios", default, deserialize_with = "lp_config::de_null_default")]
    pub studios: Vec<RawNamed>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct RawNamed {
    #[serde(rename = "Name", default, deserialize_with = "lp_config::de_null_default")]
    pub name: String,
    #[serde(rename = "Id", default)]
    pub id: Value,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct RawUserData {
    #[serde(rename = "PlaybackPositionTicks", default)]
    pub playback_position_ticks: Option<i64>,
    #[serde(rename = "Played", default)]
    pub played: Option<bool>,
    #[serde(rename = "UnplayedItemCount", default)]
    pub unplayed_item_count: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct RawMediaSource {
    #[serde(rename = "Id", default)]
    pub id: Option<String>,
    #[serde(rename = "Name", default)]
    pub name: Option<String>,
    #[serde(rename = "Container", default)]
    pub container: Option<String>,
    #[serde(rename = "Size", default)]
    pub size: Option<i64>,
    #[serde(rename = "Bitrate", default)]
    pub bitrate: Option<i64>,
    #[serde(rename = "RunTimeTicks", default)]
    pub run_time_ticks: Option<i64>,
    #[serde(rename = "DirectStreamUrl", default)]
    pub direct_stream_url: Option<String>,
    #[serde(rename = "MediaStreams", default, deserialize_with = "lp_config::de_null_default")]
    pub media_streams: Vec<RawMediaStream>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct RawMediaStream {
    #[serde(rename = "Type", default)]
    pub type_: Option<String>,
    #[serde(rename = "Codec", default)]
    pub codec: Option<String>,
    #[serde(rename = "Profile", default)]
    pub profile: Option<String>,
    #[serde(rename = "Title", default)]
    pub title: Option<String>,
    #[serde(rename = "DisplayTitle", default)]
    pub display_title: Option<String>,
    #[serde(rename = "Language", default)]
    pub language: Option<String>,
    #[serde(rename = "Width", default)]
    pub width: Option<i64>,
    #[serde(rename = "Height", default)]
    pub height: Option<i64>,
    #[serde(rename = "BitRate", default)]
    pub bitrate: Option<i64>,
    #[serde(rename = "Channels", default)]
    pub channels: Option<i64>,
    #[serde(rename = "ChannelLayout", default)]
    pub channel_layout: Option<String>,
    #[serde(rename = "AverageFrameRate", default)]
    pub frame_rate: Option<f64>,
    #[serde(rename = "VideoRange", default)]
    pub video_range: Option<String>,
    #[serde(rename = "VideoRangeType", default)]
    pub video_range_type: Option<String>,
    #[serde(rename = "ColorTransfer", default)]
    pub color_transfer: Option<String>,
    #[serde(rename = "IsDefault", default)]
    pub is_default: Option<bool>,
    #[serde(rename = "Index", default)]
    pub index: Option<i64>,
    #[serde(rename = "IsExternal", default)]
    pub is_external: Option<bool>,
    #[serde(rename = "DeliveryUrl", default)]
    pub delivery_url: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct ItemsResponse {
    #[serde(rename = "Items", default, deserialize_with = "lp_config::de_null_default")]
    pub items: Vec<RawItem>,
    #[serde(rename = "TotalRecordCount", default)]
    pub total_record_count: Option<i64>,
}

pub(crate) fn non_empty(opt: Option<String>) -> Option<String> {
    opt.filter(|s| !s.is_empty())
}

pub(crate) fn any_id(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

pub(crate) fn from_raw(r: RawItem) -> Item {
    let has_primary = r.image_tags.contains_key("Primary");
    let has_backdrop = !r.backdrop_image_tags.is_empty();
    let primary_tag = r
        .image_tags
        .get("Primary")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let collection_type = non_empty(r.collection_type);
    let is_folder = r.is_folder.unwrap_or(false) || collection_type.is_some();

    let mut video_height = None;
    let mut bitrate = None;
    let mut size_bytes = None;
    let mut video_range = None;
    if let Some(ms) = r.media_sources.first() {
        bitrate = ms.bitrate;
        size_bytes = ms.size;
        for st in &ms.media_streams {
            if st.type_.as_deref() == Some("Video") {
                video_height = st.height;
                video_range = range_label(st);
                break;
            }
        }
    }
    if bitrate.is_none() {
        bitrate = r.bitrate;
    }

    let (resume_ticks, played, unplayed) = match r.user_data {
        Some(ud) => (
            ud.playback_position_ticks.unwrap_or(0),
            ud.played.unwrap_or(false),
            ud.unplayed_item_count.unwrap_or(0),
        ),
        None => (0, false, 0),
    };

    // 忠实保留 Rust 黄金语义：Some("") 短路不回落 DateCreated
    let date_updated = r
        .date_last_media_added
        .or(r.date_created)
        .filter(|s| !s.is_empty());

    let studios = r
        .studios
        .into_iter()
        .filter(|s| !s.name.is_empty())
        .map(|s| Named {
            name: s.name,
            id: any_id(&s.id),
        })
        .collect();

    let provider_ids = r.provider_ids.unwrap_or_default();
    let tmdb_id = provider_ids
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("tmdb"))
        .and_then(|(_, v)| v.trim().parse::<i64>().ok())
        .filter(|&n| n > 0);
    let imdb_id = provider_ids
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("imdb"))
        .map(|(_, v)| v.trim().to_string())
        .unwrap_or_default();

    Item {
        id: r.id,
        name: r.name.unwrap_or_default(),
        type_: r.type_.unwrap_or_default(),
        overview: r.overview.unwrap_or_default().trim().to_string(),
        is_folder,
        has_primary,
        primary_tag,
        has_backdrop,
        collection_type,
        runtime_secs: r.run_time_ticks.unwrap_or(0) as f64 / 1e7,
        resume_secs: resume_ticks as f64 / 1e7,
        series_name: non_empty(r.series_name),
        episode_no: r.index_number,
        season_no: r.parent_index_number,
        video_height,
        bitrate,
        size_bytes,
        video_range,
        played,
        unplayed_item_count: unplayed,
        genres: r.genres.unwrap_or_default(),
        year: r.production_year,
        rating: r.community_rating,
        provider_ids,
        presentation_unique_key: non_empty(r.presentation_unique_key),
        path: non_empty(r.path),
        series_id: non_empty(r.series_id),
        date_updated,
        sort_name: non_empty(r.sort_name),
        tags: r.tags.unwrap_or_default(),
        studios,
        poster_url: String::new(),
        backdrop_url: String::new(),
        logo_url: String::new(),
        tmdb_id,
        imdb_id,
    }
}
