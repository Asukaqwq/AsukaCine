//! 搜索、相似推荐与演职员详情/参演作品（对齐 core/emby/search.go）。

use serde::Serialize;
use serde_json::Value;

use crate::client::{CARD_FIELDS, EmbyClient, HISTORY_FIELDS, url_enc};
use crate::detail::actor_fallback_image_url;
use crate::httperr::EmbyError;
use crate::lists::clamp_limit;
use crate::types::{Item, Session};

#[derive(Debug, Clone, Serialize)]
pub struct PersonDetail {
    pub id: String,
    pub name: String,
    pub overview: String,
    pub has_primary: bool,
    pub birthday: Option<String>,
    pub death_day: Option<String>,
    pub birth_place: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub image_url: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub favorite: bool,
}

fn is_false(v: &bool) -> bool {
    !*v
}

pub(crate) fn search_url(
    s: &Session,
    query: &str,
    types: &[String],
    limit: usize,
    parent_id: &str,
) -> String {
    let t = if types.is_empty() {
        "Movie,Series,Episode".to_string()
    } else {
        types
            .iter()
            .map(|x| url_enc(x))
            .collect::<Vec<_>>()
            .join(",")
    };
    let parent = if parent_id.trim().is_empty() {
        String::new()
    } else {
        format!("&ParentId={}", url_enc(parent_id.trim()))
    };
    let limit = clamp_limit(limit, 50);
    format!(
        "{}/Users/{}/Items?SearchTerm={}&IncludeItemTypes={t}&Recursive=true{parent}&Fields={CARD_FIELDS},{HISTORY_FIELDS}&Limit={limit}",
        s.server,
        url_enc(&s.user_id),
        url_enc(query)
    )
}

impl EmbyClient {
    pub fn search(
        &self,
        s: &Session,
        query: &str,
        types: &[String],
        limit: usize,
        parent_id: &str,
    ) -> Result<Vec<Item>, EmbyError> {
        let u = search_url(s, query, types, limit, parent_id);
        let mut items = self.fetch_items(s, &u)?;
        if !types.is_empty() {
            items.retain(|it| types.iter().any(|t| t == &it.type_));
        }
        crate::zspace::enrich_series_items(self, s, &mut items);
        Ok(items)
    }

    pub fn similar(&self, s: &Session, item_id: &str, limit: usize) -> Result<Vec<Item>, EmbyError> {
        let limit = clamp_limit(limit, 12);
        let u = format!(
            "{}/Items/{}/Similar?UserId={}&Limit={limit}&Fields={CARD_FIELDS},{HISTORY_FIELDS}",
            s.server,
            url_enc(item_id),
            url_enc(&s.user_id)
        );
        let mut items = self.fetch_items(s, &u).unwrap_or_default();
        if items.is_empty() {
            items = crate::zspace::fallback_similar(self, s, item_id, limit);
        } else {
            crate::zspace::enrich_series_items(self, s, &mut items);
        }
        Ok(items)
    }

    pub fn person(&self, s: &Session, person_id: &str) -> Result<PersonDetail, EmbyError> {
        let u = format!(
            "{}/Users/{}/Items/{}?Fields=Overview,PremiereDate,EndDate,ProductionLocations",
            s.server,
            url_enc(&s.user_id),
            url_enc(person_id)
        );
        let b = self.get_bytes(s, &u)?;
        let j: Value =
            serde_json::from_slice(&b).map_err(|e| EmbyError::Parse(format!("解析失败: {e}")))?;
        let id = j["Id"]
            .as_str()
            .filter(|v| !v.is_empty())
            .unwrap_or(person_id)
            .to_string();
        let birth_place = j["ProductionLocations"]
            .as_array()
            .and_then(|arr| arr.first())
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .map(ToString::to_string);
        let primary_tag = j["ImageTags"]["Primary"].as_str().unwrap_or("");
        let name = j["Name"].as_str().unwrap_or_default().to_string();
        let img_url = actor_fallback_image_url(&s.server, &id, &name, primary_tag);
        let has_img = !primary_tag.is_empty() || !img_url.is_empty();
        Ok(PersonDetail {
            id,
            name,
            overview: j["Overview"].as_str().unwrap_or_default().to_string(),
            has_primary: has_img,
            birthday: j["PremiereDate"].as_str().map(ToString::to_string),
            death_day: j["EndDate"].as_str().map(ToString::to_string),
            birth_place,
            image_url: img_url,
            favorite: false,
        })
    }

    pub fn person_items(
        &self,
        s: &Session,
        person_id: &str,
        limit: usize,
    ) -> Result<Vec<Item>, EmbyError> {
        let limit = clamp_limit(limit, 60);
        let u = format!(
            "{}/Users/{}/Items?PersonIds={}&Recursive=true&IncludeItemTypes=Movie,Series&SortBy=PremiereDate&SortOrder=Descending&Limit={limit}&Fields={CARD_FIELDS}",
            s.server,
            url_enc(&s.user_id),
            url_enc(person_id)
        );
        let mut items = self.fetch_items(s, &u)?;
        crate::zspace::enrich_series_items(self, s, &mut items);
        Ok(items)
    }
}
