//! Emby 媒体服务器客户端与全部 35 条 emby.* 核心命令（对齐 core/emby）。

pub mod chapters;
pub mod client;
pub mod detail;
pub mod filters;
pub mod httperr;
pub mod lists;
pub mod mdblist_ratings;
pub mod media;
pub mod mediainfo;
pub mod playback;
pub mod ratelimit;
pub mod search;
pub mod tmdb_episodes;
pub mod types;
pub mod zspace;

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use serde_json::{Value, json};

use lp_bus::{Args, BusError, E_AUTH, E_INTERNAL, E_INVALID, E_NETWORK, E_NOTFOUND, E_UNSUPPORTED};
use lp_config::Account;

pub use chapters::{Chapter, ChapterInfo, Range, intro_range, outro_range};
pub use client::{EmbyClient, LoginResult, ServerInfo, init_shared, provider_of, shared};
pub use detail::{ItemDetail, Person, SeasonInfo};
pub use httperr::EmbyError;
pub use lists::{CollectionItems, ItemQuery, SERVER_PAGE_CAP, filter_blocked_libraries};
pub use mdblist_ratings::{ExternalRating, fetch_external_ratings};
pub use mediainfo::{MediaVersion, StreamInfo, is_dolby_vision};
pub use playback::{EmbeddedSub, ExternalSub, PlaybackTarget};
pub use search::PersonDetail;
pub use tmdb_episodes::resolve_tmdb_season_episode;
pub use types::{Counts, Item, Named, Page, Session};

type PlayedHookFn = Arc<dyn Fn(&Session, &str, bool) + Send + Sync>;

static ON_PLAYED_CHANGED: OnceLock<RwLock<Option<PlayedHookFn>>> = OnceLock::new();

/// 注册手动标已看/未看后的本地观看记录同步回调（由 lp-history 在启动时注入，打破循环依赖）。
pub fn set_on_played_changed<F>(f: F)
where
    F: Fn(&Session, &str, bool) + Send + Sync + 'static,
{
    let cell = ON_PLAYED_CHANGED.get_or_init(|| RwLock::new(None));
    if let Ok(mut g) = cell.write() {
        *g = Some(Arc::new(f));
    }
}

fn notify_played_changed(s: &Session, item_id: &str, played: bool) {
    if let Some(cell) = ON_PLAYED_CHANGED.get() {
        if let Ok(g) = cell.read() {
            if let Some(ref f) = *g {
                f(s, item_id, played);
            }
        }
    }
}

fn str_arg(a: &Args, k: &str) -> String {
    a.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn int_arg(a: &Args, k: &str, def: usize) -> usize {
    a.get(k)
        .and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f.max(0.0) as u64)))
        .map(|n| n as usize)
        .unwrap_or(def)
}

fn str_list(a: &Args, k: &str) -> Vec<String> {
    a.get(k)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn cert_hint(msg: &str) -> Option<&'static str> {
    let low = msg.to_ascii_lowercase();
    if low.contains("unknown issuer")
        || low.contains("self signed")
        || low.contains("unknown authority")
        || low.contains("certificate verify failed")
    {
        return Some(
            "这台服务器用的是自签名证书。要连它,请在「服务器」页面勾上「允许这台服务器的自签名证书」",
        );
    }
    if low.contains("not valid for name") || low.contains("hostname") && low.contains("cert") {
        return Some(
            "证书上的域名和你填的地址对不上(证书签给的是别的域名)。要么改用证书上的那个域名,要么在「服务器」页面勾上「允许这台服务器的自签名证书」",
        );
    }
    if low.contains("expired") && low.contains("cert") {
        return Some(
            "服务器的证书不被信任(常见原因是证书过期)。确认服务器证书没问题;自建服务器可以在「服务器」页面勾上「允许这台服务器的自签名证书」",
        );
    }
    None
}

pub fn classify_error(err: EmbyError) -> BusError {
    let raw = err.to_string();
    if let Some(hint) = cert_hint(&raw) {
        return BusError::with_detail(E_NETWORK, hint, raw);
    }
    match err.status_code() {
        401 | 403 => BusError::new(E_AUTH, raw),
        404 => BusError::new(E_NOTFOUND, raw),
        code if code != 0 => BusError::new(E_INTERNAL, raw).retryable(),
        _ => BusError::new(E_NETWORK, raw).retryable(),
    }
}

fn session_from(a: &Args) -> Result<Session, BusError> {
    let id = str_arg(a, "server_id");
    if !id.is_empty() {
        let c = lp_config::current();
        let Some((srv, tok, uid, dev)) = c.session_of(&id) else {
            return Err(BusError::new(E_NOTFOUND, format!("没有这个服务器:{id}")));
        };
        let kind = c
            .resolve(&id)
            .map(|a| a.source_kind())
            .unwrap_or_else(|| "emby".into());
        return Ok(Session {
            server: srv,
            token: tok,
            user_id: uid,
            device_id: dev,
            source_kind: kind,
        });
    }
    let server = str_arg(a, "server");
    let user_id = str_arg(a, "user_id");
    if server.is_empty() || user_id.is_empty() {
        return Err(BusError::new(E_INVALID, "缺少 server 或 user_id"));
    }
    let mut source_kind = str_arg(a, "source_kind");
    if source_kind.is_empty() {
        source_kind = lp_config::current()
            .resolve(&server)
            .map(|acc| acc.source_kind())
            .unwrap_or_else(|| "emby".into());
    }
    Ok(Session {
        server,
        token: str_arg(a, "token"),
        user_id,
        device_id: str_arg(a, "device_id"),
        source_kind,
    })
}

fn register_session_cmd<F>(name: &str, f: F)
where
    F: Fn(&Session, Args) -> Result<Value, BusError> + Send + Sync + 'static,
{
    lp_bus::register(name, move |_ctx, _seq, args| {
        let s = session_from(&args)?;
        f(&s, args)
    });
}

pub fn register_commands(version: &str) {
    let c = init_shared(version);

    let c0 = c.clone();
    register_session_cmd("emby.views", move |s, a| {
        let v = c0.views(s).map_err(classify_error)?;
        let inc = a
            .get("include_blocked")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(serde_json::to_value(filter_blocked_libraries(v, inc)).unwrap())
    });

    let c0 = c.clone();
    register_session_cmd("emby.listLatest", move |s, a| {
        let v = c0
            .latest(s, &str_arg(&a, "parent_id"), int_arg(&a, "limit", 16))
            .map_err(classify_error)?;
        Ok(serde_json::to_value(v).unwrap())
    });

    let c0 = c.clone();
    register_session_cmd("emby.listResume", move |s, a| {
        let v = c0
            .resume(s, int_arg(&a, "limit", 12))
            .map_err(classify_error)?;
        Ok(serde_json::to_value(v).unwrap())
    });

    let c0 = c.clone();
    register_session_cmd("emby.listNextUp", move |s, a| {
        let v = c0
            .next_up(s, int_arg(&a, "limit", 12))
            .map_err(classify_error)?;
        Ok(serde_json::to_value(v).unwrap())
    });

    let c0 = c.clone();
    register_session_cmd("emby.listFavorites", move |s, a| {
        let mut v = c0.favorites(s).map_err(classify_error)?;
        let by = str_arg(&a, "sort_by");
        if !by.is_empty() {
            lists::sort_favorites_by(&mut v, &by, &str_arg(&a, "sort_order"));
        } else {
            lists::sort_favorites(&mut v, &str_arg(&a, "sort"));
        }
        Ok(serde_json::to_value(v).unwrap())
    });

    let c0 = c.clone();
    register_session_cmd("emby.listCollections", move |s, _a| {
        let v = c0.collections(s).map_err(classify_error)?;
        Ok(serde_json::to_value(v).unwrap())
    });

    let c0 = c.clone();
    register_session_cmd("emby.collectionItems", move |s, a| {
        let id = str_arg(&a, "item_id");
        if id.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 item_id"));
        }
        let v = c0.collection(s, &id).map_err(classify_error)?;
        Ok(serde_json::to_value(v).unwrap())
    });

    let c0 = c.clone();
    register_session_cmd("emby.listItemsPage", move |s, a| {
        let q: ItemQuery = a
            .get("query")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let v = c0
            .items(s, &str_arg(&a, "parent_id"), &q)
            .map_err(classify_error)?;
        Ok(serde_json::to_value(v).unwrap())
    });

    let c0 = c.clone();
    register_session_cmd("emby.itemDetail", move |s, a| {
        let id = str_arg(&a, "item_id");
        if id.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 item_id"));
        }
        let wc = a
            .get("with_children")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let v = c0.detail(s, &id, wc).map_err(classify_error)?;
        Ok(serde_json::to_value(v).unwrap())
    });

    let c0 = c.clone();
    register_session_cmd("emby.providers", move |s, a| {
        let id = str_arg(&a, "item_id");
        if id.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 item_id"));
        }
        let mut out = c0.series_providers(s, &id);
        if out.is_empty() {
            let sid = str_arg(&a, "series_id");
            if !sid.is_empty() {
                out = c0.series_providers(s, &sid);
            }
        }
        let mut low = HashMap::new();
        for (k, v) in out {
            let t = v.trim();
            if !t.is_empty() {
                low.insert(k.to_ascii_lowercase(), t.to_string());
            }
        }
        Ok(serde_json::to_value(low).unwrap())
    });

    let c0 = c.clone();
    register_session_cmd("emby.seriesSeasons", move |s, a| {
        let v = c0
            .seasons(s, &str_arg(&a, "series_id"))
            .map_err(classify_error)?;
        Ok(serde_json::to_value(v).unwrap())
    });

    let c0 = c.clone();
    register_session_cmd("emby.seasonEpisodes", move |s, a| {
        let v = c0
            .season_episodes(
                s,
                &str_arg(&a, "parent_id"),
                int_arg(&a, "start_index", 0),
                int_arg(&a, "limit", 30),
            )
            .map_err(classify_error)?;
        Ok(serde_json::to_value(v).unwrap())
    });

    let c0 = c.clone();
    register_session_cmd("emby.listItems", move |s, a| {
        let p = c0
            .items(s, &str_arg(&a, "parent_id"), &ItemQuery::default())
            .map_err(classify_error)?;
        Ok(serde_json::to_value(p.items).unwrap())
    });

    let c0 = c.clone();
    register_session_cmd("emby.listRandom", move |s, a| {
        let v = c0
            .random_picks(s, int_arg(&a, "limit", 8))
            .map_err(classify_error)?;
        Ok(serde_json::to_value(v).unwrap())
    });

    lp_bus::register("emby.ratings", |_ctx, _seq, a| {
        let mut hint = str_arg(&a, "server_id");
        if hint.is_empty() {
            hint = str_arg(&a, "server");
        }
        if !lp_config::current().api_enabled_for(&hint) {
            return Ok(json!({ "ratings": [] }));
        }
        let mut mt = str_arg(&a, "media_type");
        if mt.is_empty() {
            mt = str_arg(&a, "type_");
        }
        let mut tmdb_id = str_arg(&a, "tmdb_id");
        if tmdb_id.is_empty() {
            if let Some(n) = a.get("tmdb_id").and_then(Value::as_i64) {
                if n > 0 {
                    tmdb_id = n.to_string();
                }
            }
        }
        let imdb_id = str_arg(&a, "imdb_id");
        let ratings = fetch_external_ratings(&mt, &tmdb_id, &imdb_id);
        Ok(json!({ "ratings": ratings }))
    });

    let c0 = c.clone();
    register_session_cmd("emby.getFilters", move |s, a| {
        let v = c0
            .filters_of(s, &str_arg(&a, "parent_id"))
            .map_err(classify_error)?;
        Ok(serde_json::to_value(v).unwrap())
    });

    let c0 = c.clone();
    register_session_cmd("emby.itemMedia", move |s, a| {
        let v = c0
            .media_versions(s, &str_arg(&a, "item_id"), &str_arg(&a, "version_regex"))
            .map_err(classify_error)?;
        Ok(serde_json::to_value(v).unwrap())
    });

    let c0 = c.clone();
    register_session_cmd("emby.search", move |s, a| {
        let types = str_list(&a, "types");
        let v = c0
            .search(
                s,
                &str_arg(&a, "query"),
                &types,
                int_arg(&a, "limit", 50),
                &str_arg(&a, "parent_id"),
            )
            .map_err(classify_error)?;
        Ok(serde_json::to_value(v).unwrap())
    });

    let c0 = c.clone();
    register_session_cmd("emby.similarItems", move |s, a| {
        let v = c0
            .similar(s, &str_arg(&a, "item_id"), int_arg(&a, "limit", 12))
            .map_err(classify_error)?;
        Ok(serde_json::to_value(v).unwrap())
    });

    let c0 = c.clone();
    register_session_cmd("emby.personDetail", move |s, a| {
        let v = c0
            .person(s, &str_arg(&a, "person_id"))
            .map_err(classify_error)?;
        Ok(serde_json::to_value(v).unwrap())
    });

    let c0 = c.clone();
    register_session_cmd("emby.personItems", move |s, a| {
        let v = c0
            .person_items(s, &str_arg(&a, "person_id"), int_arg(&a, "limit", 60))
            .map_err(classify_error)?;
        Ok(serde_json::to_value(v).unwrap())
    });

    let c0 = c.clone();
    register_session_cmd("emby.setFavorite", move |s, a| {
        let id = str_arg(&a, "item_id");
        let fav = a.get("fav").and_then(Value::as_bool).unwrap_or(false);
        c0.set_favorite(s, &id, fav).map_err(classify_error)?;
        Ok(json!({ "item_id": id, "fav": fav }))
    });

    let c0 = c.clone();
    register_session_cmd("emby.setPlayed", move |s, a| {
        let id = str_arg(&a, "item_id");
        let played = a.get("played").and_then(Value::as_bool).unwrap_or(false);
        c0.set_played(s, &id, played).map_err(classify_error)?;
        notify_played_changed(s, &id, played);
        Ok(json!({ "item_id": id, "played": played }))
    });

    let c0 = c.clone();
    register_session_cmd("emby.hideResume", move |s, a| {
        let id = str_arg(&a, "item_id");
        let hide = a.get("hide").and_then(Value::as_bool).unwrap_or(true);
        c0.hide_resume(s, &id, hide).map_err(classify_error)?;
        Ok(json!({ "item_id": id, "hide": hide }))
    });

    let c0 = c.clone();
    register_session_cmd("emby.isAdmin", move |s, _a| {
        Ok(Value::Bool(c0.is_admin(s).map_err(classify_error)?))
    });

    let c0 = c.clone();
    register_session_cmd("emby.permissions", move |s, _a| {
        c0.permissions(s).map_err(classify_error)
    });

    let c0 = c.clone();
    register_session_cmd("emby.refreshItem", move |s, a| {
        let full = a.get("full").and_then(Value::as_bool).unwrap_or(false);
        c0.refresh_item(s, &str_arg(&a, "item_id"), full)
            .map_err(classify_error)?;
        Ok(Value::Null)
    });

    let c0 = c.clone();
    register_session_cmd("emby.scanLibraries", move |s, _a| {
        c0.scan_all_libraries(s).map_err(classify_error)?;
        Ok(Value::Null)
    });

    let c0 = c.clone();
    lp_bus::register("emby.login", move |_ctx, _seq, a| {
        let server = str_arg(&a, "server");
        let user = str_arg(&a, "username");
        if server.is_empty() || user.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 server 或 username"));
        }
        let dev = str_arg(&a, "device_id");
        if dev.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 device_id"));
        }
        let pass = str_arg(&a, "password");
        let (_, res) = c0
            .login(&server, &user, &pass, &dev)
            .map_err(classify_error)?;
        let is_new = lp_config::current().find(&res.server).is_none();
        let mut acc = Account {
            server: res.server.clone(),
            token: res.token.clone(),
            user_id: res.user_id.clone(),
            user_name: res.user_name.clone(),
            ..Account::default()
        };
        if is_new {
            if let Ok(info) = c0.probe_server(&res.server, Duration::from_secs(5)) {
                acc.name = info.name;
            }
            let icon = lp_account::serverbatch::build_icon_url(
                &res.server,
                &res.user_id,
                res.primary_image_tag.as_deref().unwrap_or(""),
            );
            acc.icon_url = Some(icon);
        }
        if !pass.is_empty() {
            acc.password = Some(pass);
        }
        lp_config::update(|cfg| cfg.upsert(acc))
            .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))?;
        lp_account::sync_image_allowlist();
        Ok(serde_json::to_value(res).unwrap())
    });

    lp_bus::register("emby.currentSession", |_ctx, _seq, _a| {
        let cfg = lp_config::current();
        let Some(a) = cfg.active_account() else {
            return Ok(Value::Null);
        };
        if a.is_file_browse() {
            return Ok(Value::Null);
        }
        Ok(json!({
            "server": a.active_line_url(),
            "account_server": a.server,
            "token": a.token,
            "user_id": a.user_id,
            "user_name": a.user_name,
            "source_kind": a.source_kind(),
            "primary_image_tag": Value::Null,
        }))
    });

    let c0 = c.clone();
    lp_bus::register("emby.relogin", move |_ctx, _seq, a| {
        let id = str_arg(&a, "server_id");
        let user = str_arg(&a, "username");
        let pw = str_arg(&a, "password");
        let (direct, device_id) = {
            let cfg = lp_config::current();
            let Some(direct) = cfg.find(&id).map(|acc| acc.direct_line_url()) else {
                return Err(BusError::new(E_NOTFOUND, format!("找不到该服务器: {id}")));
            };
            (direct, cfg.device_id)
        };
        let (_, res) = c0
            .login(&direct, &user, &pw, &device_id)
            .map_err(|e| BusError::new(E_AUTH, e.to_string()))?;
        lp_config::update(|cfg| {
            if let Some(acc) = cfg.find_mut(&id) {
                acc.token = res.token.clone();
                acc.user_id = res.user_id.clone();
                acc.user_name = res.user_name.clone();
                if !pw.is_empty() {
                    acc.password = Some(pw);
                }
            }
        })
        .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))?;
        lp_account::sync_image_allowlist();
        Ok(json!({ "server_id": id, "user_name": res.user_name }))
    });

    let c0 = c.clone();
    register_session_cmd("emby.logout", move |s, _a| {
        let ok = c0.logout(s).is_ok();
        lp_net::localserve::revoke_default(&s.server);
        Ok(json!({ "server_ok": ok }))
    });

    let c0 = c.clone();
    lp_bus::register("emby.counts", move |_ctx, _seq, a| {
        let s = session_from(&a)?;
        match c0.counts_of(&s) {
            Ok(cnt) => Ok(serde_json::to_value(cnt).unwrap()),
            Err(e) => Err(BusError::with_detail(
                E_UNSUPPORTED,
                "这台服务器没有 /Items/Counts",
                e.to_string(),
            )),
        }
    });

    lp_bus::register("emby.blockedList", |_ctx, _seq, _a| {
        Ok(serde_json::to_value(lp_blocklist::list()).unwrap())
    });

    lp_bus::register("emby.setBlocked", |_ctx, _seq, a| {
        let id = str_arg(&a, "id");
        if id.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 id"));
        }
        let on = a.get("blocked").and_then(Value::as_bool).unwrap_or(false);
        lp_blocklist::set(&id, &str_arg(&a, "name"), on);
        Ok(json!({ "id": id, "blocked": on }))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_ascii_auth_header_and_null_emby_fields_work() {
        let enc = lp_httpx::encode_header_param("PC的PC\"test\n", "PC");
        assert!(reqwest::header::HeaderValue::from_str(&enc).is_ok());
        assert!(!enc.contains('"'));
        let c = EmbyClient::new("1.1.7");
        let hdr = c.auth_header("dev-1");
        assert!(reqwest::header::HeaderValue::from_str(&hdr).is_ok());

        let raw = r#"{"Items":[{"Id":"1","Name":"Test","Studios":null,"ImageTags":null,"BackdropImageTags":null,"MediaSources":[{"Id":"ms1","MediaStreams":null}]}]}"#;
        let parsed: types::ItemsResponse = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.items.len(), 1);
        assert!(parsed.items[0].studios.is_empty());
        assert!(parsed.items[0].media_sources[0].media_streams.is_empty());
    }

    #[test]
    fn chapters_and_mdblist_parsing_match_go_rules() {
        let chs = vec![
            Chapter {
                index: 0,
                start_secs: 0.0,
                name: "OP".into(),
                image_url: None,
                marker_type: String::new(),
            },
            Chapter {
                index: 1,
                start_secs: 90.0,
                name: "Part A".into(),
                image_url: None,
                marker_type: String::new(),
            },
            Chapter {
                index: 2,
                start_secs: 1200.0,
                name: "ED".into(),
                image_url: None,
                marker_type: String::new(),
            },
            Chapter {
                index: 3,
                start_secs: 1300.0,
                name: "Preview".into(),
                image_url: None,
                marker_type: String::new(),
            },
        ];
        let intro = intro_range(&chs, 1400.0).unwrap();
        assert_eq!(intro.start, 0.0);
        assert_eq!(intro.end, 90.0);
        let outro = outro_range(&chs, 1400.0).unwrap();
        assert_eq!(outro.start, 1200.0);
        assert_eq!(outro.end, 1300.0);

        // Opera must not match OP
        let opera = vec![Chapter {
            index: 0,
            start_secs: 0.0,
            name: "Opera Scene".into(),
            image_url: None,
            marker_type: String::new(),
        }];
        assert!(intro_range(&opera, 1400.0).is_none());

        let mdb = br#"{"ratings":[{"source":"imdb","value":8.4},{"source":"tomatoes","value":93},{"source":"trakt","value":82}]}"#;
        let parsed = mdblist_ratings::parse_mdblist_ratings(mdb);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].text, "8.4");
        assert_eq!(parsed[1].text, "8.2");
        assert_eq!(parsed[2].text, "93%");
    }
}
