//! 章节与片头/片尾跳过区间识别（对齐 core/emby/chapters.go）。

use serde::{Deserialize, Serialize};

use crate::client::{EmbyClient, url_enc};
use crate::types::{Session, non_empty};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Chapter {
    pub index: usize,
    pub start_secs: f64,
    pub name: String,
    pub image_url: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub marker_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Range {
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChapterInfo {
    pub chapters: Vec<Chapter>,
    pub intro: Option<Range>,
    pub outro: Option<Range>,
}

fn name_hits(name: &str, whole_words: &[&str], substrings: &[&str]) -> bool {
    let lower = name.to_lowercase();
    for tok in lower.split(|c: char| !c.is_alphanumeric()) {
        if !tok.is_empty() && whole_words.contains(&tok) {
            return true;
        }
    }
    substrings.iter().any(|w| lower.contains(w))
}

fn is_intro_name(name: &str) -> bool {
    name_hits(
        name,
        &["op", "intro", "avant"],
        &["opening", "片头", "オープニング", "主题曲"],
    )
}

fn is_outro_name(name: &str) -> bool {
    name_hits(
        name,
        &["ed", "outro", "credits"],
        &["ending", "片尾", "エンディング", "end credit", "next episode", "预告"],
    )
}

pub fn intro_range(chapters: &[Chapter], runtime_secs: f64) -> Option<Range> {
    for (i, c) in chapters.iter().enumerate() {
        if c.marker_type.eq_ignore_ascii_case("IntroStart") {
            let start = c.start_secs;
            let mut end = 0.0;
            for j in (i + 1)..chapters.len() {
                if chapters[j].marker_type.eq_ignore_ascii_case("IntroEnd") {
                    end = chapters[j].start_secs;
                    break;
                }
            }
            if end == 0.0 {
                end = if i + 1 < chapters.len() {
                    chapters[i + 1].start_secs
                } else {
                    runtime_secs
                };
            }
            if end > start + 1.0 && end - start <= 300.0 {
                return Some(Range { start, end });
            }
            break;
        }
    }
    let limit = if runtime_secs <= 0.0 {
        1e18
    } else {
        runtime_secs * 0.4
    };
    let idx = chapters
        .iter()
        .position(|c| c.start_secs < limit && is_intro_name(&c.name))?;
    let start = chapters[idx].start_secs;
    let end = if idx + 1 < chapters.len() {
        chapters[idx + 1].start_secs
    } else {
        runtime_secs
    };
    if end <= start + 1.0 || end - start > 300.0 {
        return None;
    }
    Some(Range { start, end })
}

pub fn outro_range(chapters: &[Chapter], runtime_secs: f64) -> Option<Range> {
    if runtime_secs <= 0.0 {
        return None;
    }
    for (i, c) in chapters.iter().enumerate() {
        if c.marker_type.eq_ignore_ascii_case("CreditsStart") {
            let start = c.start_secs;
            let landing = if i + 1 < chapters.len()
                && chapters[i + 1].start_secs > start + 1.0
                && chapters[i + 1].start_secs < runtime_secs - 5.0
            {
                chapters[i + 1].start_secs
            } else {
                runtime_secs
            };
            if landing > start + 1.0 {
                return Some(Range { start, end: landing });
            }
            break;
        }
    }
    let floor = runtime_secs * 0.75;
    let idx = chapters
        .iter()
        .position(|c| c.start_secs >= floor && is_outro_name(&c.name))?;
    if idx + 1 >= chapters.len() {
        return None;
    }
    let start = chapters[idx].start_secs;
    let landing = chapters[idx + 1].start_secs;
    if landing <= start + 1.0 || landing >= runtime_secs - 5.0 {
        return None;
    }
    Some(Range { start, end: landing })
}

impl EmbyClient {
    pub fn chapters(&self, s: &Session, item_id: &str, thumb_width: i32) -> Vec<Chapter> {
        let u = format!(
            "{}/Users/{}/Items/{}?Fields=Chapters",
            s.server,
            url_enc(&s.user_id),
            url_enc(item_id)
        );
        let Ok(b) = self.get_bytes(s, &u) else {
            return Vec::new();
        };
        #[derive(Deserialize)]
        struct Holder {
            #[serde(rename = "Chapters", default, deserialize_with = "lp_config::de_null_default")]
            chapters: Vec<RawCh>,
        }
        #[derive(Deserialize)]
        struct RawCh {
            #[serde(rename = "StartPositionTicks", default)]
            start: Option<i64>,
            #[serde(rename = "Name", default)]
            name: Option<String>,
            #[serde(rename = "ImageTag", default)]
            image_tag: Option<String>,
            #[serde(rename = "MarkerType", default)]
            marker_type: Option<String>,
        }
        let Ok(holder) = serde_json::from_slice::<Holder>(&b) else {
            return Vec::new();
        };
        holder
            .chapters
            .into_iter()
            .enumerate()
            .map(|(i, ch)| {
                let image_url = non_empty(ch.image_tag).map(|tag| {
                    format!(
                        "{}/Items/{}/Images/Chapter/{i}?tag={}&maxWidth={thumb_width}&api_key={}",
                        s.server,
                        url_enc(item_id),
                        url_enc(&tag),
                        url_enc(&s.token)
                    )
                });
                Chapter {
                    index: i,
                    start_secs: ch.start.unwrap_or(0) as f64 / 1e7,
                    name: ch.name.unwrap_or_default(),
                    image_url,
                    marker_type: ch.marker_type.unwrap_or_default().trim().to_string(),
                }
            })
            .collect()
    }

    pub fn chapter_info_of(
        &self,
        s: &Session,
        item_id: &str,
        runtime_secs: f64,
        thumb_width: i32,
    ) -> ChapterInfo {
        let chs = self.chapters(s, item_id, thumb_width);
        let intro = intro_range(&chs, runtime_secs);
        let outro = outro_range(&chs, runtime_secs);
        ChapterInfo {
            chapters: chs,
            intro,
            outro,
        }
    }
}
