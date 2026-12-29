//! Trakt / Bangumi / Bilibili 追剧日历与同步代发命令（全部 17 条命令，对齐 core/sync）。

pub mod bangumi;
pub mod calendar;
pub mod library;
pub mod trakt;

use std::sync::Arc;

use serde_json::{Value, json};

use lp_bus::{Args, BusError, E_AUTH, E_INTERNAL, E_INVALID, E_UPSTREAM};
use lp_emby::EmbyClient;

use bangumi::{
    allow_bilibili_image_origins, bangumi_authorize_url, bangumi_calendar, bangumi_exchange_code,
    bangumi_login_with_token, bangumi_summary,
};
use library::{AfdianVerifyResult, LibQuery, calendar_due, calendar_library, proxy_request};
use trakt::{
    load_account, save_account, trakt_calendar, trakt_poll_once, trakt_request_device_code,
};

fn str_arg(a: &Args, k: &str) -> String {
    a.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn i64_arg(a: &Args, k: &str) -> i64 {
    a.get(k)
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .unwrap_or(0)
}

fn bool_arg(a: &Args, k: &str) -> bool {
    a.get(k).and_then(Value::as_bool).unwrap_or(false)
}

fn upstream(e: String) -> BusError {
    BusError::new(E_UPSTREAM, e).retryable()
}

pub fn register_commands(version: &str) {
    allow_bilibili_image_origins();
    let emby = Arc::new(EmbyClient::new(version));

    // ---- Trakt ----
    lp_bus::register("sync.traktAccount", |_ctx, _seq, _a| {
        Ok(serde_json::to_value(load_account("trakt")).unwrap())
    });

    lp_bus::register("sync.traktDeviceCode", |_ctx, _seq, _a| {
        let c = trakt_request_device_code().map_err(upstream)?;
        Ok(serde_json::to_value(c).unwrap())
    });

    lp_bus::register("sync.traktPoll", |_ctx, _seq, a| {
        let r = trakt_poll_once(&str_arg(&a, "device_code"));
        if r.state == "authorized" {
            if let Some(ref acc) = r.account {
                save_account("trakt", Some(acc))
                    .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))?;
            }
        }
        Ok(serde_json::to_value(r).unwrap())
    });

    lp_bus::register("sync.traktLogout", |_ctx, _seq, _a| {
        save_account("trakt", None).map_err(|e| BusError::new(E_INTERNAL, e))?;
        Ok(Value::Null)
    });

    lp_bus::register("sync.traktCalendar", |_ctx, _seq, a| {
        let Some(acc) = load_account("trakt") else {
            return Err(BusError::new(E_AUTH, "还没有连接 Trakt"));
        };
        let entries = trakt_calendar(&acc, 7, 21, bool_arg(&a, "only_mine"));
        Ok(serde_json::to_value(entries).unwrap())
    });

    // ---- Bangumi ----
    lp_bus::register("sync.bangumiAccount", |_ctx, _seq, _a| {
        Ok(serde_json::to_value(load_account("bangumi")).unwrap())
    });

    lp_bus::register("sync.bangumiAuthorizeUrl", |_ctx, _seq, a| {
        Ok(json!(bangumi_authorize_url(&str_arg(&a, "redirect_uri"))))
    });

    lp_bus::register("sync.bangumiExchange", |_ctx, _seq, a| {
        let acc = bangumi_exchange_code(&str_arg(&a, "code"), &str_arg(&a, "redirect_uri"))
            .map_err(upstream)?;
        save_account("bangumi", Some(&acc))
            .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))?;
        Ok(serde_json::to_value(acc).unwrap())
    });

    lp_bus::register("sync.bangumiLoginToken", |_ctx, _seq, a| {
        let acc = bangumi_login_with_token(&str_arg(&a, "token"))
            .map_err(|e| BusError::new(E_AUTH, e))?;
        save_account("bangumi", Some(&acc))
            .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))?;
        Ok(serde_json::to_value(acc).unwrap())
    });

    lp_bus::register("sync.bangumiLogout", |_ctx, _seq, _a| {
        save_account("bangumi", None).map_err(|e| BusError::new(E_INTERNAL, e))?;
        Ok(Value::Null)
    });

    lp_bus::register("sync.bangumiSummary", |_ctx, _seq, a| {
        let s = bangumi_summary(i64_arg(&a, "subject_id")).map_err(upstream)?;
        Ok(serde_json::to_value(s).unwrap())
    });

    lp_bus::register("sync.bangumiCalendar", |_ctx, _seq, a| {
        let only_mine = bool_arg(&a, "only_mine");
        let acc = if only_mine {
            let Some(acc) = load_account("bangumi") else {
                return Err(BusError::new(E_AUTH, "「只看我追的」需要先连接 Bangumi"));
            };
            Some(acc)
        } else {
            None
        };
        Ok(serde_json::to_value(bangumi_calendar(acc.as_ref(), only_mine)).unwrap())
    });

    // ---- 追剧日历媒体库核对 & 开播提醒 ----
    let emby_c = Arc::clone(&emby);
    lp_bus::register("sync.calendarLibrary", move |_ctx, _seq, a| {
        let raw = a.get("entries").cloned().unwrap_or(Value::Null);
        let qs: Vec<LibQuery> = serde_json::from_value(raw)
            .map_err(|_| BusError::new(E_INVALID, "entries 格式不对"))?;
        Ok(serde_json::to_value(calendar_library(&emby_c, &qs)).unwrap())
    });

    lp_bus::register("sync.calendarDue", |_ctx, _seq, _a| {
        if !lp_config::current().prefs_of().calendar_notify {
            return Ok(json!([]));
        }
        Ok(serde_json::to_value(calendar_due()).unwrap())
    });

    // ---- Trakt / Bangumi 代发请求 ----
    for svc in ["trakt", "bangumi"] {
        let cmd_name = format!("sync.{svc}Request");
        lp_bus::register(&cmd_name, move |_ctx, _seq, a| {
            let method = str_arg(&a, "method");
            let path = str_arg(&a, "path");
            proxy_request(svc, &method, &path, a.get("body"))
        });
    }

    // ---- 自用版解锁兼容桩 ----
    lp_bus::register("system.afdianVerify", |_ctx, _seq, _a| {
        Ok(serde_json::to_value(AfdianVerifyResult {
            valid: true,
            plan_title: String::new(),
            amount: String::new(),
            reason: String::new(),
        })
        .unwrap())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oauth_ids_and_calendar_date_math_match() {
        assert!(!trakt::trakt_client_id().is_empty());
        assert!(!trakt::bangumi_app_id().is_empty());
        let d = calendar::days_from_civil(2026, 7, 6);
        assert_eq!(calendar::civil_from_days(d), (2026, 7, 6));
        assert_eq!(calendar::weekday_from_days(d), 1); // 2026-07-06 is Monday
        let ts = calendar::parse_rfc3339_unix("2026-07-06T14:30:00.000Z").unwrap();
        assert_eq!(calendar::format_rfc3339_utc(ts), "2026-07-06T14:30:00Z");
    }
}
