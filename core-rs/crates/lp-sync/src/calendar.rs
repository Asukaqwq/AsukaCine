//! 追剧日历归一化条目与零依赖日期/RFC3339 算术（对齐 core/sync/calendar.go）。

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalendarEntry {
    pub title: String,
    pub subtitle: Option<String>,
    pub air_date: Option<String>,
    pub weekday: Option<i32>,
    pub broadcast_at: Option<String>,
    pub image_url: Option<String>,
    pub tmdb_id: Option<i64>,
    pub rating: Option<f64>,
    pub summary: Option<String>,
    pub bangumi_id: Option<i64>,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode: Option<i32>,
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn now_secs() -> i64 {
    now_ms() / 1000
}

/// Howard Hinnant `civil_from_days`: epoch 天数 -> (年, 月 1..=12, 日 1..=31)。
pub fn civil_from_days(mut z: i64) -> (i64, u32, u32) {
    z += 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    (y, m as u32, d as u32)
}

/// `days_from_civil`: (年, 月, 日) -> epoch 天数。
pub fn days_from_civil(mut y: i64, m: i64, d: i64) -> i64 {
    if m <= 2 {
        y -= 1;
    }
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mm = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mm + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// epoch 天数 -> ISO 星期 (1=周一 .. 7=周日)。1970-01-01 为周四 (4)。
pub fn weekday_from_days(days: i64) -> i32 {
    ((days + 3).rem_euclid(7) + 1) as i32
}

pub fn parse_date_to_days(s: &str) -> Option<i64> {
    let date_part = s.split(['T', ' ']).next().unwrap_or(s);
    let mut seg = date_part.splitn(3, '-');
    let y = seg.next()?.trim().parse::<i64>().ok()?;
    let m = seg.next()?.trim().parse::<i64>().ok()?;
    let d = seg.next()?.trim().parse::<i64>().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some(days_from_civil(y, m, d))
}

pub fn date_str_days_ago(offset_days: i64) -> String {
    let days = now_secs().div_euclid(86_400) - offset_days;
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn format_rfc3339_utc(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400);
    let rem = unix_secs.rem_euclid(86_400);
    let (y, mo, d) = civil_from_days(days);
    let h = rem / 3600;
    let mi = (rem % 3600) / 60;
    let s = rem % 60;
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

/// 解析常见 RFC3339 串（如 `2026-07-06T14:30:00.000Z` 或 `+08:00`）-> UTC epoch 秒。
pub fn parse_rfc3339_unix(s: &str) -> Option<i64> {
    let s = s.trim();
    let (date_part, time_part) = s.split_once('T').or_else(|| s.split_once('t'))?;
    let days = parse_date_to_days(date_part)?;
    let (hms_frac, tz_offset_secs) = if let Some(rest) = time_part.strip_suffix('Z').or_else(|| time_part.strip_suffix('z')) {
        (rest, 0i64)
    } else if let Some(pos) = time_part.rfind(['+', '-']) {
        let sign = if time_part.as_bytes()[pos] == b'-' { -1 } else { 1 };
        let tz = &time_part[pos + 1..];
        let (th, tm) = tz.split_once(':')?;
        let oh = th.parse::<i64>().ok()?;
        let om = tm.parse::<i64>().ok()?;
        (&time_part[..pos], sign * (oh * 3600 + om * 60))
    } else {
        (time_part, 0)
    };
    let hms = hms_frac.split('.').next().unwrap_or(hms_frac);
    let mut parts = hms.split(':');
    let h = parts.next()?.parse::<i64>().ok()?;
    let m = parts.next()?.parse::<i64>().ok()?;
    let sec = parts.next()?.parse::<i64>().ok()?;
    Some(days * 86_400 + h * 3600 + m * 60 + sec - tz_offset_secs)
}

pub fn norm_title(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}
