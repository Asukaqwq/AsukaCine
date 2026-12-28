use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use linplayer_core::LinPlayerCommands;
use serde_json::{Value, json};
use slint::{Image, Model, ModelRc, SharedString, VecModel};

use crate::core::images::{self, Priority, Scope};
use crate::core::metacache;
use crate::win_chrome;
use crate::{
    AggregateOverviewCard, BrowseHistoryItem, CalendarDayTabData, CalendarEntryData,
    CalendarTimelineGroup, MediaItemData, RankingCategoryData,
};

use super::player::{PlayerController, SourceSiblingSpec};
use super::{
    AppCtx, browse, build_prefilled_model, home, json_array_to_media_items,
    patch_model_poster_scoped, servers, split_prefilled_posters, str_field, to_slint_model,
};

const FAV_LIST_FRESH: Duration = Duration::from_secs(120);

#[derive(Clone)]
pub struct CalendarDto {
    pub key: String,
    pub title: String,
    pub subtitle: String,
    pub weekday: i32, // 0=周一..6=周日 (已按本地时区归一化)
    pub air_time: String,
    pub sort_minutes: i32, // 0..1439 为已知时刻，9999 为未知
    pub air_date: String,
    pub source: String,
    pub rating: String,
    pub rating_num: f64,
    pub in_library: bool,
    pub library_item_id: String,
    pub poster_url: String,
}

impl CalendarDto {
    fn into_slint(&self) -> CalendarEntryData {
        let mut poster = Image::default();
        let mut has_poster = false;
        if !self.poster_url.is_empty() {
            if let Some(cached) = images::try_cached(&self.poster_url, 260) {
                poster = cached.to_slint();
                has_poster = true;
            }
        }
        CalendarEntryData {
            key: SharedString::from(self.key.as_str()),
            title: SharedString::from(self.title.as_str()),
            subtitle: SharedString::from(self.subtitle.as_str()),
            weekday: self.weekday,
            air_time: SharedString::from(self.air_time.as_str()),
            air_date: SharedString::from(self.air_date.as_str()),
            source: SharedString::from(self.source.as_str()),
            rating: SharedString::from(self.rating.as_str()),
            in_library: self.in_library,
            library_item_id: SharedString::from(self.library_item_id.as_str()),
            poster,
            has_poster,
        }
    }
}

const WEEK_LABELS: [&str; 7] = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];

/// 解析 ISO8601 UTC 时刻（如 `"2026-07-06T14:30:00.000Z"`）并换算为本地 `(weekday_shift, HH:MM, sort_minutes)`。
fn parse_utc_iso_to_local_time(iso: &str, tz_offset_mins: i32) -> Option<(i32, String, i32)> {
    let (_, time_part) = iso.split_once('T')?;
    let hh: i32 = time_part.get(0..2)?.parse().ok()?;
    let mm: i32 = time_part.get(3..5)?.parse().ok()?;
    if !(0..=23).contains(&hh) || !(0..=59).contains(&mm) {
        return None;
    }
    let total = hh * 60 + mm + tz_offset_mins;
    let day_shift = total.div_euclid(1440);
    let local_mins = total.rem_euclid(1440);
    let lh = local_mins / 60;
    let lm = local_mins % 60;
    Some((day_shift, format!("{lh:02}:{lm:02}"), local_mins))
}

fn build_week_day_tabs(
    entries: &[CalendarDto],
    only_in_library: bool,
) -> (Vec<CalendarDayTabData>, i32, i32) {
    let (y, m, d, today_wd, _) = win_chrome::local_calendar_clock();
    let today_days = win_chrome::civil_to_days(y as i64, m as i64, d as i64);
    let monday_days = today_days - (today_wd as i64);

    let mut counts = [0i32; 7];
    let mut total = 0i32;
    for e in entries {
        if only_in_library && !e.in_library {
            continue;
        }
        let wd = e.weekday.clamp(0, 6) as usize;
        counts[wd] += 1;
        total += 1;
    }

    let mut tabs = Vec::with_capacity(7);
    for wd in 0..7 {
        let (_, dm, dd) = win_chrome::days_to_civil(monday_days + wd as i64);
        tabs.push(CalendarDayTabData {
            weekday: wd as i32,
            week_label: SharedString::from(WEEK_LABELS[wd]),
            date_label: SharedString::from(format!("{dm:02}-{dd:02}")),
            is_today: wd as i32 == today_wd,
            count: counts[wd],
        });
    }
    (tabs, today_wd, total)
}

fn rebuild_calendar_view(ctx: &AppCtx, selected_day: i32, only_in_library: bool) {
    let entries = ctx
        .calendar_cache
        .read()
        .map(|g| g.clone())
        .unwrap_or_default();
    let (day_tabs, today_wd, total_count) = build_week_day_tabs(&entries, only_in_library);

    // 组结构：(time_label, sub_label, is_today, has_exact_time, Vec<CalendarDto>)
    let mut raw_groups: Vec<(String, String, bool, bool, Vec<CalendarDto>)> = Vec::new();

    if selected_day == -1 {
        // 「全部一周」视图：从今天开始按一周 7 天顺序排列，便于先看今天与明天
        for offset in 0..7 {
            let wd = (today_wd + offset) % 7;
            let mut day_items: Vec<CalendarDto> = entries
                .iter()
                .filter(|e| e.weekday == wd && (!only_in_library || e.in_library))
                .cloned()
                .collect();
            if day_items.is_empty() {
                continue;
            }
            day_items.sort_by(|a, b| {
                a.sort_minutes
                    .cmp(&b.sort_minutes)
                    .then_with(|| {
                        b.rating_num
                            .partial_cmp(&a.rating_num)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .then_with(|| a.title.cmp(&b.title))
            });
            let tab = &day_tabs[wd as usize];
            let label = if tab.is_today {
                "今天".to_string()
            } else {
                tab.week_label.to_string()
            };
            let sub = format!("{} · {} 部", tab.date_label, day_items.len());
            raw_groups.push((label, sub, tab.is_today, true, day_items));
        }
    } else {
        // 单日时间轴视图（仿 Bilibili 新番时间表）：按本地精确放送时刻 HH:MM 纵向分组
        let wd = selected_day.clamp(0, 6);
        let mut day_items: Vec<CalendarDto> = entries
            .iter()
            .filter(|e| e.weekday == wd && (!only_in_library || e.in_library))
            .cloned()
            .collect();
        day_items.sort_by(|a, b| {
            a.sort_minutes
                .cmp(&b.sort_minutes)
                .then_with(|| {
                    b.rating_num
                        .partial_cmp(&a.rating_num)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| a.title.cmp(&b.title))
        });

        let is_today = wd == today_wd;
        let mut cur_key: Option<String> = None;
        for item in day_items {
            let slot_key = if item.air_time.is_empty() {
                "全天放送".to_string()
            } else {
                item.air_time.clone()
            };
            let has_exact = !item.air_time.is_empty();
            if cur_key.as_deref() == Some(slot_key.as_str()) {
                if let Some(last) = raw_groups.last_mut() {
                    last.4.push(item);
                }
            } else {
                cur_key = Some(slot_key.clone());
                raw_groups.push((slot_key, String::new(), is_today && has_exact, has_exact, vec![item]));
            }
        }
        for grp in &mut raw_groups {
            let n = grp.4.len();
            grp.1 = if grp.3 {
                format!("{n} 部更新")
            } else {
                format!("{n} 部 · 时刻待定")
            };
        }
    }

    // 收集需要异步加载的海报（优先按当前可见组顺序）
    let mut pending_posters: Vec<(usize, usize, String)> = Vec::new();
    for (g_idx, (_, _, _, _, items)) in raw_groups.iter().enumerate() {
        for (i_idx, item) in items.iter().enumerate() {
            if !item.poster_url.is_empty() && images::try_cached(&item.poster_url, 260).is_none() {
                pending_posters.push((g_idx, i_idx, item.poster_url.clone()));
            }
        }
    }

    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            let slint_groups: Vec<CalendarTimelineGroup> = raw_groups
                .into_iter()
                .map(|(tl, sl, is_t, exact, items)| {
                    let rows: Vec<CalendarEntryData> = items.iter().map(CalendarDto::into_slint).collect();
                    CalendarTimelineGroup {
                        time_label: SharedString::from(tl),
                        sub_label: SharedString::from(sl),
                        is_today: is_t,
                        has_exact_time: exact,
                        items: ModelRc::from(Rc::new(VecModel::from(rows))),
                    }
                })
                .collect();
            ui.set_calendar_days(ModelRc::from(Rc::new(VecModel::from(day_tabs))));
            ui.set_calendar_timeline_groups(ModelRc::from(Rc::new(VecModel::from(slint_groups))));
            ui.set_calendar_selected_day(selected_day);
            ui.set_calendar_total_count(total_count);
            ui.set_calendar_only_in_library(only_in_library);
        }
    });

    if !pending_posters.is_empty() {
        let urls: Vec<(usize, String)> = pending_posters
            .iter()
            .enumerate()
            .map(|(k, (_, _, u))| (k, u.clone()))
            .collect();
        let coord_map: Vec<(usize, usize)> = pending_posters
            .into_iter()
            .map(|(g, i, _)| (g, i))
            .collect();
        let ui_w = ctx.ui.clone();
        images::batch_load_for_indices_scoped(
            &ctx.core,
            Scope::Favorites,
            Priority::Primary,
            urls,
            260,
            move |k, dec| {
                let Some(&(g_idx, i_idx)) = coord_map.get(k) else {
                    return;
                };
                let ui_w = ui_w.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_w.upgrade() {
                        let groups = ui.get_calendar_timeline_groups();
                        if let Some(grp) = groups.row_data(g_idx) {
                            if let Some(vm) =
                                grp.items.as_any().downcast_ref::<VecModel<CalendarEntryData>>()
                            {
                                if let Some(mut row) = vm.row_data(i_idx) {
                                    row.poster = dec.to_slint();
                                    row.has_poster = true;
                                    vm.set_row_data(i_idx, row);
                                }
                            }
                        }
                    }
                });
            },
        );
    }
}

pub fn select_calendar_day(ctx: &AppCtx, day: i32) {
    if let Ok(mut init) = ctx.calendar_day_initialized.write() {
        *init = true;
    }
    let only_lib = ctx
        .ui
        .upgrade()
        .map(|u| {
            u.set_calendar_scroll_y(0.0);
            u.get_calendar_only_in_library()
        })
        .unwrap_or(false);
    let cal_gen = images::begin_scope(Scope::Favorites);
    rebuild_calendar_view(ctx, day, only_lib);
    match_calendar_day_async(ctx, day, cal_gen);
}

pub fn toggle_calendar_only_in_library(ctx: &AppCtx, only_lib: bool) {
    let day = ctx
        .ui
        .upgrade()
        .map(|u| u.get_calendar_selected_day())
        .unwrap_or(0);
    let cal_gen = images::begin_scope(Scope::Favorites);
    rebuild_calendar_view(ctx, day, only_lib);
    if only_lib {
        match_calendar_week_async(ctx, day, cal_gen);
    } else {
        match_calendar_day_async(ctx, day, cal_gen);
    }
}

pub fn change_favorites_sort(ctx: &AppCtx, sort: String) {
    if let Some(ui) = ctx.ui.upgrade() {
        ui.set_favorites_sort(sort.clone().into());
    } else {
        let ui_weak = ctx.ui.clone();
        let s_ui = sort.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_favorites_sort(s_ui.into());
            }
        });
    }
    load_favorites_with_sort(ctx, sort);
}

pub fn load_favorites(ctx: &AppCtx) {
    let sort = ctx
        .ui
        .upgrade()
        .map(|u| u.get_favorites_sort().to_string())
        .unwrap_or_else(|| "默认".into());
    load_favorites_with_sort(ctx, sort);
}

fn load_favorites_with_sort(ctx: &AppCtx, sort: String) {
    let Some(sess) = ctx.current_session() else {
        return;
    };

    let fav_gen = images::begin_scope(Scope::Favorites);
    let fav_key = format!("{}|fav:{sort}", sess.cache_scope());
    let has_cached = metacache::has_hint(&fav_key);
    let ctx = ctx.clone();
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            if !has_cached {
                ui.set_favorites_loading(true);
            }
            ui.set_favorites_error("".into());
        }
    });

    std::thread::spawn(move || {
        let render_fav = |c: &AppCtx, s: &crate::core::Session, v: &Value| {
            let (items, urls) = json_array_to_media_items(v, &s.server, false);
            let (prefilled, missing) = split_prefilled_posters(items, urls, 330);
            let ui_weak = c.ui.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_weak.upgrade() {
                    ui.set_favorites_items(build_prefilled_model(prefilled));
                    ui.set_favorites_loading(false);
                }
            });
            if !missing.is_empty() {
                patch_model_poster_scoped(
                    c.ui.clone(),
                    Scope::Favorites,
                    Priority::Primary,
                    missing,
                    &c.core,
                    330,
                    |ui| ui.get_favorites_items(),
                );
            }
        };

        if let Some(hit) = metacache::get(&fav_key, FAV_LIST_FRESH) {
            if images::current_generation(Scope::Favorites) != fav_gen {
                return;
            }
            render_fav(&ctx, &sess, &hit.value);
            if !hit.is_fresh {
                let c_bg = ctx.clone();
                let s_bg = sess.clone();
                let fk = fav_key.clone();
                let sort_bg = sort.clone();
                let old_v = hit.value;
                metacache::schedule_bg_refresh(fk.clone(), Duration::from_millis(500), move || {
                    if let Ok(fresh) = c_bg
                        .core
                        .emby_list_favorites(s_bg.to_args_with(json!({ "sort": sort_bg })))
                    {
                        metacache::put(&fk, fresh.clone());
                        if fresh != old_v
                            && images::current_generation(Scope::Favorites) == fav_gen
                        {
                            let (items, urls) =
                                json_array_to_media_items(&fresh, &s_bg.server, false);
                            let (prefilled, missing) = split_prefilled_posters(items, urls, 330);
                            let ui_weak = c_bg.ui.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(ui) = ui_weak.upgrade() {
                                    ui.set_favorites_items(build_prefilled_model(prefilled));
                                }
                            });
                            if !missing.is_empty() {
                                patch_model_poster_scoped(
                                    c_bg.ui.clone(),
                                    Scope::Favorites,
                                    Priority::Primary,
                                    missing,
                                    &c_bg.core,
                                    330,
                                    |ui| ui.get_favorites_items(),
                                );
                            }
                        }
                    }
                });
            }
            return;
        }

        match ctx
            .core
            .emby_list_favorites(sess.to_args_with(json!({ "sort": sort })))
        {
            Ok(v) => {
                metacache::put(&fav_key, v.clone());
                if images::current_generation(Scope::Favorites) != fav_gen {
                    return;
                }
                render_fav(&ctx, &sess, &v);
            }
            Err(e) => {
                let msg = e.advice();
                let ui_weak = ctx.ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_favorites_error(msg.into());
                        ui.set_favorites_loading(false);
                    }
                });
            }
        }
    });
}

/// 排行榜: 先拉取 emby.rankingCategories 可用分类, 再按 category_id 调 emby.rankingFetch。
/// 失败原样显示, 不吞成空表(UI_PC.md §7.13)。
pub fn load_rankings(ctx: &AppCtx, force_refresh: bool) {
    images::begin_scope(Scope::Favorites);
    let ctx = ctx.clone();
    let cur_cat = ctx
        .ui
        .upgrade()
        .map(|u| u.get_ranking_active_cat().to_string())
        .unwrap_or_default();

    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_favorites_loading(true);
            ui.set_ranking_error("".into());
        }
    });

    std::thread::spawn(move || {
        let mut cats: Vec<(String, String, String, String)> = Vec::new();
        let is_uhd = ctx
            .current_session()
            .map(|s| s.is_uhd())
            .unwrap_or(false);
        if is_uhd {
            cats.push((
                "uhd_hot_all".into(),
                "UHD 30 日热播".into(),
                "UHD".into(),
                "uhd".into(),
            ));
            cats.push((
                "uhd_hot_movie".into(),
                "UHD 热门电影".into(),
                "UHD".into(),
                "uhd".into(),
            ));
            cats.push((
                "uhd_hot_tv".into(),
                "UHD 热门剧集".into(),
                "UHD".into(),
                "uhd".into(),
            ));
        }
        if let Ok(val) = ctx.core.emby_ranking_categories(json!({})) {
            if let Some(arr) = val.as_array() {
                for c in arr {
                    let id = str_field(c, "id");
                    let name = {
                        let lbl = str_field(c, "label");
                        if !lbl.is_empty() {
                            lbl
                        } else {
                            str_field(c, "name")
                        }
                    };
                    let group = str_field(c, "group");
                    let source = str_field(c, "source");
                    if !id.is_empty() {
                        cats.push((
                            id,
                            if name.is_empty() { "榜单".into() } else { name },
                            group,
                            source,
                        ));
                    }
                }
            }
        }

        let target_cat = if !cur_cat.is_empty() && cats.iter().any(|(id, _, _, _)| id == &cur_cat) {
            cur_cat
        } else if is_uhd {
            "uhd_hot_all".to_string()
        } else {
            // 优先默认展示 TMDB 电影本周趋势，其次任意首榜
            cats.iter()
                .find(|(id, _, _, _)| id == "movie_trending_week")
                .or_else(|| cats.first())
                .map(|(id, _, _, _)| id.clone())
                .unwrap_or_default()
        };

        let cat_rows: Vec<RankingCategoryData> = cats
            .iter()
            .map(|(id, name, group, source)| RankingCategoryData {
                id: SharedString::from(id.as_str()),
                name: SharedString::from(name.as_str()),
                group: SharedString::from(group.as_str()),
                source: SharedString::from(source.as_str()),
            })
            .collect();
        let target_ui = target_cat.clone();
        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_ranking_categories(ModelRc::from(Rc::new(VecModel::from(cat_rows))));
                ui.set_ranking_active_cat(target_ui.into());
            }
        });

        if target_cat.is_empty() {
            let ui_weak = ctx.ui.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_weak.upgrade() {
                    ui.set_ranking_error("当前构建未配置排行榜上游凭据，暂无可用分类".into());
                    ui.set_favorites_loading(false);
                }
            });
            return;
        }

        fetch_ranking_category(&ctx, target_cat, force_refresh);
    });
}

pub fn select_ranking_category(ctx: &AppCtx, category_id: String, force_refresh: bool) {
    images::begin_scope(Scope::Favorites);
    let ui_weak = ctx.ui.clone();
    let cid_ui = category_id.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_ranking_active_cat(cid_ui.into());
            ui.set_favorites_loading(true);
            ui.set_ranking_error("".into());
        }
    });
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        fetch_ranking_category(&ctx, category_id, force_refresh);
    });
}

fn fetch_ranking_category(ctx: &AppCtx, category_id: String, force_refresh: bool) {
    if category_id.starts_with("uhd_hot_") {
        let media_type = match category_id.as_str() {
            "uhd_hot_movie" => "movie",
            "uhd_hot_tv" => "tv",
            _ => "",
        };
        let mut args = json!({ "limit": 50 });
        if !media_type.is_empty() {
            args["type"] = json!(media_type);
        }
        match ctx.core.uhd_hot(args) {
            Ok(v) => {
                let server = ctx
                    .current_session()
                    .map(|s| s.server)
                    .unwrap_or_default();
                let (items, urls) = json_array_to_media_items(&v, &server, false);
                let (prefilled, missing) = split_prefilled_posters(items, urls, 330);
                let ui_weak = ctx.ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_rankings_items(build_prefilled_model(prefilled));
                        ui.set_favorites_loading(false);
                    }
                });
                if !missing.is_empty() {
                    patch_model_poster_scoped(
                        ctx.ui.clone(),
                        Scope::Favorites,
                        Priority::Primary,
                        missing,
                        &ctx.core,
                        330,
                        |ui| ui.get_rankings_items(),
                    );
                }
            }
            Err(e) => {
                let msg = e.advice();
                let ui_weak = ctx.ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_rankings_items(to_slint_model(Vec::new()));
                        ui.set_ranking_error(msg.into());
                        ui.set_favorites_loading(false);
                    }
                });
            }
        }
        return;
    }

    match ctx.core.emby_ranking_fetch(json!({
        "category_id": category_id,
        "force_refresh": force_refresh,
    })) {
        Ok(v) => {
            let mut items = Vec::new();
            let mut urls = Vec::new();
            if let Some(arr) = v.as_array() {
                for (idx, it) in arr.iter().enumerate() {
                    let title = {
                        let t = str_field(it, "title");
                        if t.is_empty() { str_field(it, "name") } else { t }
                    };
                    let orig = {
                        let s = str_field(it, "subtitle");
                        if !s.is_empty() {
                            s
                        } else {
                            str_field(it, "original_title")
                        }
                    };
                    let year = it
                        .get("year")
                        .and_then(Value::as_i64)
                        .map(|y| y.to_string())
                        .unwrap_or_default();
                    let rating = it
                        .get("rating")
                        .or_else(|| it.get("score"))
                        .and_then(Value::as_f64)
                        .filter(|r| *r > 0.0)
                        .map(|r| format!("{r:.1}"))
                        .unwrap_or_default();
                    let poster = {
                        let img = str_field(it, "image_url");
                        if !img.is_empty() {
                            img
                        } else {
                            let p = str_field(it, "poster_url");
                            if p.is_empty() { str_field(it, "poster") } else { p }
                        }
                    };
                    if !poster.is_empty() {
                        urls.push((idx, poster));
                    }
                    // 榜单条目的 id 设为 "rank:<title>" 以便点击直接在本服搜索定位影片
                    items.push(super::MediaCardDto {
                        id: format!("rank:{title}"),
                        title,
                        subtitle: if !orig.is_empty() { orig } else { year.clone() },
                        year,
                        rating,
                        ..Default::default()
                    });
                }
            }
            let (prefilled, missing) = split_prefilled_posters(items, urls, 330);
            let ui_weak = ctx.ui.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_weak.upgrade() {
                    ui.set_rankings_items(build_prefilled_model(prefilled));
                    ui.set_favorites_loading(false);
                }
            });
            if !missing.is_empty() {
                patch_model_poster_scoped(
                    ctx.ui.clone(),
                    Scope::Favorites,
                    Priority::Primary,
                    missing,
                    &ctx.core,
                    330,
                    |ui| ui.get_rankings_items(),
                );
            }
        }
        Err(e) => {
            let msg = e.advice();
            let ui_weak = ctx.ui.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_weak.upgrade() {
                    ui.set_rankings_items(to_slint_model(Vec::new()));
                    ui.set_ranking_error(msg.into());
                    ui.set_favorites_loading(false);
                }
            });
        }
    }
}

/// 清空追剧日历内存匹配状态（切服时调用，不立即拉取）。
pub fn reset_calendar_cache() {
    if let Ok(mut st) = CALENDAR_LOAD_STATE.lock() {
        st.loaded_key.clear();
        st.loaded_at = None;
        st.matched_days.clear();
        st.meta_by_key.clear();
    }
}

/// 强制刷新追剧日历（清除缓存重拉）。
pub fn refresh_calendar(ctx: &AppCtx) {
    reset_calendar_cache();
    load_calendar(ctx);
}

#[derive(Default)]
struct CalendarLoadState {
    loaded_key: String,
    loaded_at: Option<std::time::Instant>,
    matched_days: std::collections::HashSet<i32>,
    meta_by_key: std::collections::HashMap<String, (Option<i64>, Option<i64>, Option<i64>)>,
}

static CALENDAR_LOAD_STATE: std::sync::LazyLock<std::sync::Mutex<CalendarLoadState>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(CalendarLoadState::default()));

fn match_single_day_blocking(ctx: &AppCtx, day: i32, cal_gen: u64) -> bool {
    if images::current_generation(Scope::Favorites) != cal_gen {
        return false;
    }
    let day_entries: Vec<(String, String, Option<i64>, Option<i64>, Option<i64>)> = {
        let Ok(mut st) = CALENDAR_LOAD_STATE.lock() else {
            return false;
        };
        if st.matched_days.contains(&day) {
            return false;
        }
        let cache = ctx
            .calendar_cache
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let filtered: Vec<_> = cache
            .iter()
            .filter(|e| e.weekday == day && !e.in_library)
            .map(|e| {
                let (tmdb, s, ep) = st
                    .meta_by_key
                    .get(&e.key)
                    .copied()
                    .unwrap_or((None, None, None));
                (e.key.clone(), e.title.clone(), tmdb, s, ep)
            })
            .collect();
        if filtered.is_empty() {
            st.matched_days.insert(day);
            return false;
        }
        st.matched_days.insert(day);
        filtered
    };

    let req: Vec<Value> = day_entries
        .iter()
        .map(|(key, title, tmdb, s, e)| {
            let mut obj = json!({
                "key": key,
                "title": title,
            });
            if let Some(t) = tmdb {
                obj["tmdb_id"] = json!(t);
            }
            if let Some(sn) = s {
                obj["season"] = json!(sn);
            }
            if let Some(en) = e {
                obj["episode"] = json!(en);
            }
            obj
        })
        .collect();
    let Ok(hits) = ctx.core.sync_calendar_library(json!({ "entries": req })) else {
        // 失败（例如 429）时撤销该天的已匹配标记，等下次切回再试
        if let Ok(mut st) = CALENDAR_LOAD_STATE.lock() {
            st.matched_days.remove(&day);
        }
        return false;
    };
    if images::current_generation(Scope::Favorites) != cal_gen {
        return false;
    }
    let mut matched_any = false;
    if let Some(map) = hits.as_object() {
        if let Ok(mut cache) = ctx.calendar_cache.write() {
            for dto in cache.iter_mut() {
                if let Some(hit) = map.get(&dto.key) {
                    let item_id = str_field(hit, "item_id");
                    if !item_id.is_empty() && !dto.in_library {
                        dto.in_library = true;
                        dto.library_item_id = item_id;
                        matched_any = true;
                    }
                }
            }
        }
    }
    if matched_any {
        // 在主线程读取最新的选中星期与筛选开关，防止后台线程 upgrade() 失败误重置 only_in_library
        let c_ui = ctx.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(u) = c_ui.ui.upgrade() {
                let cur_sel = u.get_calendar_selected_day();
                let cur_only_lib = u.get_calendar_only_in_library();
                rebuild_calendar_view(&c_ui, cur_sel, cur_only_lib);
            }
        });
    }
    true
}

/// 仅对当前选中的那一天（~15-25部）按需核对 Emby 入库状态，避免整周 150+ 部一次性轰炸搜索接口触发 429。
fn match_calendar_day_async(ctx: &AppCtx, day: i32, cal_gen: u64) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _ = match_single_day_blocking(&ctx, day, cal_gen);
    });
}

/// 开启「仅看本服已入库」时，优先核对当前选中星期，再以温和节流顺次补齐其余 6 天入库计数，避免顶部整周标签误显 0 部。
fn match_calendar_week_async(ctx: &AppCtx, primary_day: i32, cal_gen: u64) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let mut order = Vec::with_capacity(7);
        order.push(primary_day.clamp(0, 6));
        for d in 0..7 {
            if d != primary_day {
                order.push(d);
            }
        }
        for (idx, d) in order.into_iter().enumerate() {
            if images::current_generation(Scope::Favorites) != cal_gen {
                break;
            }
            let did_net = match_single_day_blocking(&ctx, d, cal_gen);
            if did_net && idx + 1 < 7 {
                std::thread::sleep(std::time::Duration::from_millis(320));
            }
        }
    });
}

/// 追剧日历（新番时间表）: Bangumi + Trakt 并发拉取 + 按当前选中星期懒核对本服入库状态，带缓存避免切回重复轰炸。
pub fn load_calendar(ctx: &AppCtx) {
    let only_mine = ctx
        .ui
        .upgrade()
        .map(|u| u.get_calendar_only_mine())
        .unwrap_or(false);
    load_calendar_with_mine(ctx, only_mine);
}

fn load_calendar_with_mine(ctx: &AppCtx, only_mine: bool) {
    let (only_in_lib, cur_day) = ctx
        .ui
        .upgrade()
        .map(|u| (u.get_calendar_only_in_library(), u.get_calendar_selected_day()))
        .unwrap_or((false, 0));
    let (_, _, _, today_wd, tz_offset_mins) = win_chrome::local_calendar_clock();
    let target_day = {
        let mut init = ctx.calendar_day_initialized.write().unwrap();
        if !*init {
            *init = true;
            today_wd
        } else {
            cur_day
        }
    };

    let srv_key = ctx
        .session
        .read()
        .ok()
        .and_then(|s| s.as_ref().map(|x| x.server.clone()))
        .unwrap_or_default();
    let load_key = format!("{srv_key}|{only_mine}");
    // 10 分钟内同服同过滤切回日历页直接复用缓存，不重发 Bangumi/Trakt 与 Emby Search 风暴
    let cache_fresh = CALENDAR_LOAD_STATE
        .lock()
        .ok()
        .map(|st| {
            st.loaded_key == load_key
                && st
                    .loaded_at
                    .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(600))
        })
        .unwrap_or(false)
        && ctx
            .calendar_cache
            .read()
            .map(|c| !c.is_empty())
            .unwrap_or(false);
    if cache_fresh {
        let cal_gen = images::begin_scope(Scope::Favorites);
        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_favorites_loading(false);
                ui.set_calendar_selected_day(target_day);
            }
        });
        rebuild_calendar_view(ctx, target_day, only_in_lib);
        if only_in_lib {
            match_calendar_week_async(ctx, target_day, cal_gen);
        } else {
            match_calendar_day_async(ctx, target_day, cal_gen);
        }
        return;
    }

    let cal_gen = images::begin_scope(Scope::Favorites);
    let ctx = ctx.clone();
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_favorites_loading(true);
            ui.set_calendar_error("".into());
            ui.set_calendar_selected_day(target_day);
        }
    });

    std::thread::spawn(move || {
        // UHD 原生模式：直接拉取 UHD 7 日放送日历（/api/v1/stream/library/calendar/days & items）
        if ctx.current_session().map(|s| s.is_uhd()).unwrap_or(false) {
            let mut dtos: Vec<CalendarDto> = Vec::new();
            let mut err_msg = String::new();
            for wd in 1..=7 {
                match ctx.core.uhd_calendar_items(json!({ "weekday": wd })) {
                    Ok(v) => {
                        if let Some(arr) = v.as_array() {
                            for it in arr {
                                let id = str_field(it, "id");
                                let title = str_field(it, "title");
                                if id.is_empty() || title.is_empty() {
                                    continue;
                                }
                                let air_date = it
                                    .get("schedule")
                                    .and_then(|s| s.get("air_date"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                let estimated = it
                                    .get("schedule")
                                    .and_then(|s| s.get("estimated"))
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                let rating_raw =
                                    it.get("rating").and_then(Value::as_i64).unwrap_or(0);
                                let rating_num = (rating_raw as f64) / 10.0;
                                let rating = if rating_raw > 0 {
                                    format!("{rating_num:.1}")
                                } else {
                                    String::new()
                                };
                                let subtitle = if estimated {
                                    format!("{air_date} · 预计更新")
                                } else if !air_date.is_empty() {
                                    format!("{air_date} · 放送")
                                } else {
                                    "连载中".to_string()
                                };
                                let poster_url = str_field(it, "poster_url");
                                dtos.push(CalendarDto {
                                    key: format!("uhd:{wd}:{id}"),
                                    title,
                                    subtitle,
                                    weekday: wd - 1, // 1=周一 -> 0=周一
                                    air_time: String::new(),
                                    sort_minutes: 9999,
                                    air_date,
                                    source: if estimated {
                                        "UHD 预计".to_string()
                                    } else {
                                        "UHD 日历".to_string()
                                    },
                                    rating,
                                    rating_num,
                                    in_library: true,
                                    library_item_id: id,
                                    poster_url,
                                });
                            }
                        }
                    }
                    Err(e) => {
                        if err_msg.is_empty() {
                            err_msg = e.advice();
                        }
                    }
                }
            }
            if let Ok(mut cache) = ctx.calendar_cache.write() {
                *cache = dtos;
            }
            if let Ok(mut st) = CALENDAR_LOAD_STATE.lock() {
                st.loaded_key = load_key;
                st.loaded_at = Some(std::time::Instant::now());
                st.matched_days.clear();
                for d in 0..7 {
                    st.matched_days.insert(d);
                }
            }
            let ui_weak = ctx.ui.clone();
            let err_ui = err_msg;
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_weak.upgrade() {
                    ui.set_calendar_error(err_ui.into());
                    ui.set_favorites_loading(false);
                }
            });
            rebuild_calendar_view(&ctx, target_day, only_in_lib);
            return;
        }

        let mut entries: Vec<(CalendarDto, Option<i64>, Option<i64>, Option<i64>)> = Vec::new();
        let mut err_msgs = Vec::new();

        match ctx
            .core
            .sync_bangumi_calendar(json!({ "only_mine": only_mine }))
        {
            Ok(v) => collect_calendar_entries(&v, "bangumi", tz_offset_mins, &mut entries),
            Err(e) => {
                if e.code != "E_AUTH" || only_mine {
                    err_msgs.push(format!("Bangumi: {}", e.advice()));
                }
            }
        }

        if let Ok(v) = ctx
            .core
            .sync_trakt_calendar(json!({ "only_mine": only_mine }))
        {
            collect_calendar_entries(&v, "trakt", tz_offset_mins, &mut entries);
        }

        if images::current_generation(Scope::Favorites) != cal_gen {
            return;
        }

        // 先立刻渲染时间表与封面（~300ms 首屏可见），再仅对当前选中的那一天按需核对本服入库状态
        let initial_dtos: Vec<CalendarDto> = entries.iter().map(|(d, _, _, _)| d.clone()).collect();
        if let Ok(mut cache) = ctx.calendar_cache.write() {
            *cache = initial_dtos;
        }
        if let Ok(mut st) = CALENDAR_LOAD_STATE.lock() {
            st.loaded_key = load_key;
            st.loaded_at = Some(std::time::Instant::now());
            st.matched_days.clear();
            st.meta_by_key.clear();
            for (dto, tmdb, s, e) in &entries {
                st.meta_by_key.insert(dto.key.clone(), (*tmdb, *s, *e));
            }
        }
        let err_str = err_msgs.join(" · ");
        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_calendar_error(err_str.into());
                ui.set_favorites_loading(false);
            }
        });
        rebuild_calendar_view(&ctx, target_day, only_in_lib);

        if !entries.is_empty() {
            if only_in_lib {
                match_calendar_week_async(&ctx, target_day, cal_gen);
            } else {
                match_calendar_day_async(&ctx, target_day, cal_gen);
            }
        }
    });
}

fn collect_calendar_entries(
    v: &Value,
    source: &str,
    tz_offset_mins: i32,
    out: &mut Vec<(CalendarDto, Option<i64>, Option<i64>, Option<i64>)>,
) {
    let Some(arr) = v.as_array() else {
        return;
    };
    for (idx, it) in arr.iter().enumerate() {
        let title = {
            let cn = str_field(it, "title_cn");
            if !cn.is_empty() {
                cn
            } else {
                let t = str_field(it, "title");
                if !t.is_empty() { t } else { str_field(it, "name") }
            }
        };
        if title.is_empty() {
            continue;
        }
        let key = {
            let k = str_field(it, "key");
            if !k.is_empty() { k } else { format!("{source}:{idx}:{title}") }
        };
        let raw_sub = str_field(it, "subtitle");
        let ep_title = str_field(it, "episode_title");
        let season = it.get("season").and_then(Value::as_i64);
        let episode = it.get("episode").and_then(Value::as_i64);
        let subtitle = match (season, episode) {
            (Some(s), Some(e)) if !ep_title.is_empty() => format!("S{s}E{e} · {ep_title}"),
            (Some(s), Some(e)) if !raw_sub.is_empty() => format!("S{s}E{e} · {raw_sub}"),
            (Some(s), Some(e)) => format!("S{s}E{e}"),
            (None, Some(e)) => format!("第 {e} 集"),
            _ => {
                if !ep_title.is_empty() {
                    ep_title
                } else if !raw_sub.is_empty() {
                    raw_sub
                } else {
                    str_field(it, "original_title")
                }
            }
        };
        let air_date = str_field(it, "air_date");
        let broadcast_at = str_field(it, "broadcast_at");
        let weekday_raw = it.get("weekday").and_then(Value::as_i64).unwrap_or(1);
        // 统一归一化到 0=周一..6=周日
        let mut weekday = if (1..=7).contains(&weekday_raw) {
            (weekday_raw - 1) as i32
        } else {
            (weekday_raw.rem_euclid(7)) as i32
        };

        // 优先用 broadcast_at（Bangumi）或 air_date（Trakt）换算本地 HH:MM 与跨日星期修正
        let time_src = if !broadcast_at.is_empty() {
            broadcast_at.as_str()
        } else {
            air_date.as_str()
        };
        let (air_time, sort_minutes) = if let Some((shift, hhmm, mins)) =
            parse_utc_iso_to_local_time(time_src, tz_offset_mins)
        {
            if !air_date.is_empty() && broadcast_at.is_empty() {
                // Trakt air_date 含精确日期，按本地日期算星期
                if let Some((y, m, d)) = parse_iso_date_prefix(&air_date) {
                    let days = win_chrome::civil_to_days(y, m, d) + shift as i64;
                    // 1970-01-01 为周四 (wd_mon0 = 3)
                    weekday = (days + 3).rem_euclid(7) as i32;
                }
            }
            (hhmm, mins)
        } else {
            (String::new(), 9999)
        };

        let rating_num = it
            .get("rating")
            .or_else(|| it.get("score"))
            .and_then(Value::as_f64)
            .filter(|r| *r > 0.0)
            .unwrap_or(0.0);
        let rating = if rating_num > 0.0 {
            format!("{rating_num:.1}")
        } else {
            String::new()
        };
        // ★ 核心层 CalendarEntry 返回字段名为 `image_url`，兼容旧字段 `poster_url` / `poster`
        let poster_url = {
            let img = str_field(it, "image_url");
            if !img.is_empty() {
                img
            } else {
                let p = str_field(it, "poster_url");
                if p.is_empty() { str_field(it, "poster") } else { p }
            }
        };
        let entry_source = {
            let s = str_field(it, "source");
            if s.is_empty() { source.to_string() } else { s }
        };
        let tmdb = it.get("tmdb_id").and_then(Value::as_i64);
        out.push((
            CalendarDto {
                key,
                title,
                subtitle,
                weekday,
                air_time,
                sort_minutes,
                air_date,
                source: entry_source,
                rating,
                rating_num,
                in_library: false,
                library_item_id: String::new(),
                poster_url,
            },
            tmdb,
            season,
            episode,
        ));
    }
}

fn parse_iso_date_prefix(s: &str) -> Option<(i64, i64, i64)> {
    let date_part = s.split(['T', ' ']).next()?;
    let mut parts = date_part.split('-');
    let y: i64 = parts.next()?.parse().ok()?;
    let m: i64 = parts.next()?.parse().ok()?;
    let d: i64 = parts.next()?.parse().ok()?;
    if (1..=12).contains(&m) && (1..=31).contains(&d) {
        Some((y, m, d))
    } else {
        None
    }
}

pub fn toggle_calendar_only_mine(ctx: &AppCtx, only_mine: bool) {
    if let Some(ui) = ctx.ui.upgrade() {
        ui.set_calendar_only_mine(only_mine);
    } else {
        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_calendar_only_mine(only_mine);
            }
        });
    }
    load_calendar_with_mine(ctx, only_mine);
}

#[derive(Clone)]
struct AggSourceHistoryRecord {
    server_id: String,
    file_id: String,
    name: String,
    dir_path: String,
    pos_secs: f64,
    dur_secs: f64,
    finished: bool,
    raw: Value,
}

static AGG_SOURCE_CACHE: OnceLock<RwLock<Vec<AggSourceHistoryRecord>>> = OnceLock::new();

fn agg_source_cache() -> &'static RwLock<Vec<AggSourceHistoryRecord>> {
    AGG_SOURCE_CACHE.get_or_init(|| RwLock::new(Vec::new()))
}

fn format_hms_agg(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    let h = s / 3600;
    let m = (s % 3600) / 60;
    let sec = s % 60;
    if h > 0 {
        format!("{h}:{m:02}:{sec:02}")
    } else {
        format!("{m:02}:{sec:02}")
    }
}

fn build_source_history_slint(items: &[AggSourceHistoryRecord]) -> ModelRc<BrowseHistoryItem> {
    let rows: Vec<BrowseHistoryItem> = items
        .iter()
        .map(|h| {
            let progress = if h.finished {
                1.0f32
            } else if h.dur_secs > 0.0 && h.pos_secs > 0.0 {
                (h.pos_secs / h.dur_secs).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            let progress_text = if h.finished {
                "已看完".to_string()
            } else if h.pos_secs > 5.0 && h.dur_secs > 0.0 {
                format!("{} / {}", format_hms_agg(h.pos_secs), format_hms_agg(h.dur_secs))
            } else if h.pos_secs > 5.0 {
                format!("上次看到 {}", format_hms_agg(h.pos_secs))
            } else {
                "刚刚播放".to_string()
            };
            BrowseHistoryItem {
                server_id: SharedString::from(h.server_id.as_str()),
                file_id: SharedString::from(h.file_id.as_str()),
                name: SharedString::from(h.name.as_str()),
                dir_path: SharedString::from(h.dir_path.as_str()),
                progress_text: SharedString::from(progress_text),
                progress,
                finished: h.finished,
            }
        })
        .collect();
    ModelRc::from(Rc::new(VecModel::from(rows)))
}

/// 跨服聚合视界(UI_PC.md §7.18): 汇总多台 Emby 服务器统计与继续观看 + 夸克/本机网盘继续观看。
pub fn load_aggregate(ctx: &AppCtx) {
    images::begin_scope(Scope::Favorites);
    let ctx = ctx.clone();
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_favorites_loading(true);
            ui.set_aggregate_select_server_id("".into());
            ui.set_aggregate_batch_busy(false);
        }
    });

    std::thread::spawn(move || {
        let mut all_source_hist: Vec<AggSourceHistoryRecord> = Vec::new();
        let mut src_by_server: HashMap<String, Vec<AggSourceHistoryRecord>> = HashMap::new();
        if let Ok(sv) = ctx
            .core
            .call("source.historyList", json!({ "include_finished": false, "limit": 60 }))
        {
            if let Some(arr) = sv.as_array() {
                for it in arr {
                    let sid = str_field(it, "server_id");
                    let fid = str_field(it, "file_id");
                    if sid.is_empty() || fid.is_empty() {
                        continue;
                    }
                    let name = {
                        let n = str_field(it, "name");
                        if n.is_empty() { fid.clone() } else { n }
                    };
                    let rec = AggSourceHistoryRecord {
                        server_id: sid.clone(),
                        file_id: fid,
                        name,
                        dir_path: str_field(it, "dir_path"),
                        pos_secs: it.get("pos_secs").and_then(Value::as_f64).unwrap_or(0.0),
                        dur_secs: it.get("dur_secs").and_then(Value::as_f64).unwrap_or(0.0),
                        finished: it.get("finished").and_then(Value::as_bool).unwrap_or(false),
                        raw: it.get("raw").cloned().unwrap_or(Value::Null),
                    };
                    all_source_hist.push(rec.clone());
                    src_by_server.entry(sid).or_default().push(rec);
                }
            }
        }
        if let Ok(mut g) = agg_source_cache().write() {
            *g = all_source_hist;
        }

        let mut cards = Vec::new();
        let mut all_urls: Vec<(usize, Vec<(usize, String)>)> = Vec::new();
        if let Ok(v) = ctx.core.emby_aggregate_overview(json!({})) {
            if let Some(arr) = v.as_array() {
                for ov in arr {
                    let server_id = str_field(ov, "server_id");
                    let server_url = {
                        let u = str_field(ov, "server_url");
                        if u.is_empty() { server_id.clone() } else { u }
                    };
                    let server_name = str_field(ov, "server_name");
                    let is_file_browse = ov
                        .get("is_file_browse")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let source_kind = str_field(ov, "source_kind");
                    let active = ov.get("active").and_then(Value::as_bool).unwrap_or(false);
                    let error_text = ov
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();

                    if is_file_browse {
                        let hist = src_by_server.remove(&server_id).unwrap_or_default();
                        let kind_label = if source_kind.eq_ignore_ascii_case("quark") {
                            "夸克网盘"
                        } else {
                            "本机文件夹"
                        };
                        let counts_text = if hist.is_empty() {
                            kind_label.to_string()
                        } else {
                            format!("{kind_label} · {} 条继续观看", hist.len())
                        };
                        cards.push((
                            server_id,
                            server_name,
                            true,
                            active,
                            counts_text,
                            error_text,
                            Vec::new(),
                            hist,
                        ));
                    } else {
                        let counts = ov.get("counts");
                        let counts_text = resolve_aggregate_counts_text(
                            &server_id,
                            counts,
                            !error_text.is_empty(),
                        );
                        let resume_val = ov.get("resume").cloned().unwrap_or(Value::Null);
                        let (resume_items, urls) =
                            json_array_to_media_items(&resume_val, &server_url, true);
                        let (prefilled, missing) = split_prefilled_posters(resume_items, urls, 320);
                        let c_idx = cards.len();
                        if !missing.is_empty() {
                            all_urls.push((c_idx, missing));
                        }
                        cards.push((
                            server_id,
                            server_name,
                            false,
                            active,
                            counts_text,
                            error_text,
                            prefilled,
                            Vec::new(),
                        ));
                    }
                }
            }
        }

        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let rows: Vec<AggregateOverviewCard> = cards
                    .into_iter()
                    .map(|(sid, sname, is_file_browse, active, counts, err, prefilled, hist)| {
                        let resume_sel = vec![false; prefilled.len()];
                        let src_sel = vec![false; hist.len()];
                        AggregateOverviewCard {
                            server_id: SharedString::from(sid),
                            server_name: SharedString::from(sname),
                            is_file_browse,
                            active,
                            counts_text: SharedString::from(counts),
                            error_text: SharedString::from(err),
                            resume_items: build_prefilled_model(prefilled),
                            resume_selected: ModelRc::from(Rc::new(VecModel::from(resume_sel))),
                            source_history: build_source_history_slint(&hist),
                            source_selected: ModelRc::from(Rc::new(VecModel::from(src_sel))),
                            selected_count: 0,
                        }
                    })
                    .collect();
                ui.set_aggregate_cards(ModelRc::from(Rc::new(VecModel::from(rows))));
                ui.set_favorites_loading(false);
            }
        });

        for (c_idx, urls) in all_urls {
            let prio = if c_idx == 0 {
                Priority::Primary
            } else {
                Priority::Normal
            };
            let ui_w = ctx.ui.clone();
            images::batch_load_for_indices_scoped(
                &ctx.core,
                Scope::Favorites,
                prio,
                urls,
                320,
                move |i_idx, dec| {
                    let ui_w = ui_w.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = ui_w.upgrade() {
                            let model = ui.get_aggregate_cards();
                            if let Some(card) = model.row_data(c_idx) {
                                if let Some(vm) = card
                                    .resume_items
                                    .as_any()
                                    .downcast_ref::<VecModel<MediaItemData>>()
                                {
                                    if let Some(mut row) = vm.row_data(i_idx) {
                                        row.poster = dec.to_slint();
                                        row.has_poster = true;
                                        vm.set_row_data(i_idx, row);
                                    }
                                }
                            }
                        }
                    });
                },
            );
        }
    });
}

pub fn open_aggregate_resume_item(ctx: &AppCtx, server_id: String, item_id: String) {
    let cur = ctx.current_session().map(|s| s.server).unwrap_or_default();
    if cur == server_id || server_id.is_empty() {
        super::detail::open(ctx, item_id, "aggregate");
        return;
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        match servers::switch_active_server_sync(&ctx, &server_id) {
            Ok(()) => super::detail::open(&ctx, item_id, "aggregate"),
            Err(err) => ctx.toast(&format!("切换服务器失败：{err}"), true),
        }
    });
}

pub fn play_aggregate_resume_item(
    ctx: &AppCtx,
    pc: &Arc<PlayerController>,
    server_id: String,
    item_id: String,
) {
    let cur = ctx.current_session().map(|s| s.server).unwrap_or_default();
    if cur == server_id || server_id.is_empty() {
        pc.play_item(ctx, item_id);
        return;
    }
    let ctx = ctx.clone();
    let pc = Arc::clone(pc);
    std::thread::spawn(move || match servers::switch_active_server_sync(&ctx, &server_id) {
        Ok(()) => pc.play_item(&ctx, item_id),
        Err(err) => ctx.toast(&format!("切换服务器失败：{err}"), true),
    });
}

pub fn play_aggregate_source_history(
    ctx: &AppCtx,
    pc: &Arc<PlayerController>,
    server_id: String,
    file_id: String,
) {
    let rec = agg_source_cache().read().ok().and_then(|g| {
        g.iter()
            .find(|x| x.server_id == server_id && x.file_id == file_id)
            .cloned()
    });
    let Some(item) = rec else {
        ctx.toast("记录已失效，请刷新聚合页", true);
        return;
    };
    let resume_pos = if item.finished { 0.0 } else { item.pos_secs };
    ctx.save_local_progress(&format!("quark:{}", item.file_id), resume_pos);
    let quality_id = browse::preferred_quality_id_for_ctx(ctx);
    let sib = SourceSiblingSpec {
        id: item.file_id.clone(),
        name: item.name.clone(),
        size_text: String::new(),
        raw: item.raw.clone(),
    };
    pc.play_source_entry_with_dir(
        ctx,
        item.server_id,
        item.file_id,
        item.name,
        item.raw,
        item.dir_path,
        quality_id,
        vec![sib],
    );
}

pub fn toggle_aggregate_select(ctx: &AppCtx, server_id: String, item_id: String) {
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        let Some(ui) = ui_weak.upgrade() else {
            return;
        };
        let cards_model = ui.get_aggregate_cards();
        let Some(cards_vm) = cards_model
            .as_any()
            .downcast_ref::<VecModel<AggregateOverviewCard>>()
        else {
            return;
        };
        for c_idx in 0..cards_vm.row_count() {
            let Some(mut card) = cards_vm.row_data(c_idx) else {
                continue;
            };
            if card.server_id.as_str() != server_id {
                continue;
            }
            if card.is_file_browse {
                if let Some(sel_vm) = card.source_selected.as_any().downcast_ref::<VecModel<bool>>() {
                    let mut count = 0;
                    for i in 0..card.source_history.row_count() {
                        let cur = sel_vm.row_data(i).unwrap_or(false);
                        let next = if card
                            .source_history
                            .row_data(i)
                            .is_some_and(|x| x.file_id.as_str() == item_id)
                        {
                            !cur
                        } else {
                            cur
                        };
                        if next != cur {
                            sel_vm.set_row_data(i, next);
                        }
                        if next {
                            count += 1;
                        }
                    }
                    card.selected_count = count;
                    cards_vm.set_row_data(c_idx, card);
                }
            } else if let Some(sel_vm) = card.resume_selected.as_any().downcast_ref::<VecModel<bool>>() {
                let mut count = 0;
                for i in 0..card.resume_items.row_count() {
                    let cur = sel_vm.row_data(i).unwrap_or(false);
                    let next = if card
                        .resume_items
                        .row_data(i)
                        .is_some_and(|x| x.id.as_str() == item_id)
                    {
                        !cur
                    } else {
                        cur
                    };
                    if next != cur {
                        sel_vm.set_row_data(i, next);
                    }
                    if next {
                        count += 1;
                    }
                }
                card.selected_count = count;
                cards_vm.set_row_data(c_idx, card);
            }
            break;
        }
    });
}

pub fn enter_aggregate_select_with(ctx: &AppCtx, server_id: String, item_id: String) {
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        let Some(ui) = ui_weak.upgrade() else {
            return;
        };
        ui.set_aggregate_select_server_id(SharedString::from(server_id.as_str()));
        let cards_model = ui.get_aggregate_cards();
        let Some(cards_vm) = cards_model
            .as_any()
            .downcast_ref::<VecModel<AggregateOverviewCard>>()
        else {
            return;
        };
        for c_idx in 0..cards_vm.row_count() {
            let Some(mut card) = cards_vm.row_data(c_idx) else {
                continue;
            };
            let is_target_srv = card.server_id.as_str() == server_id;
            if card.is_file_browse {
                if let Some(sel_vm) = card.source_selected.as_any().downcast_ref::<VecModel<bool>>() {
                    let mut count = 0;
                    for i in 0..sel_vm.row_count() {
                        let pick = is_target_srv
                            && card
                                .source_history
                                .row_data(i)
                                .is_some_and(|x| x.file_id.as_str() == item_id);
                        sel_vm.set_row_data(i, pick);
                        if pick {
                            count += 1;
                        }
                    }
                    card.selected_count = count;
                    cards_vm.set_row_data(c_idx, card);
                }
            } else if let Some(sel_vm) = card.resume_selected.as_any().downcast_ref::<VecModel<bool>>() {
                let mut count = 0;
                for i in 0..sel_vm.row_count() {
                    let pick = is_target_srv
                        && card
                            .resume_items
                            .row_data(i)
                            .is_some_and(|x| x.id.as_str() == item_id);
                    sel_vm.set_row_data(i, pick);
                    if pick {
                        count += 1;
                    }
                }
                card.selected_count = count;
                cards_vm.set_row_data(c_idx, card);
            }
        }
    });
}

pub fn select_all_aggregate(ctx: &AppCtx, server_id: String, select_all: bool) {
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        let Some(ui) = ui_weak.upgrade() else {
            return;
        };
        let cards_model = ui.get_aggregate_cards();
        let Some(cards_vm) = cards_model
            .as_any()
            .downcast_ref::<VecModel<AggregateOverviewCard>>()
        else {
            return;
        };
        for c_idx in 0..cards_vm.row_count() {
            let Some(mut card) = cards_vm.row_data(c_idx) else {
                continue;
            };
            if card.server_id.as_str() != server_id {
                continue;
            }
            if card.is_file_browse {
                if let Some(sel_vm) = card.source_selected.as_any().downcast_ref::<VecModel<bool>>() {
                    for i in 0..sel_vm.row_count() {
                        sel_vm.set_row_data(i, select_all);
                    }
                    card.selected_count = if select_all { sel_vm.row_count() as i32 } else { 0 };
                    cards_vm.set_row_data(c_idx, card);
                }
            } else if let Some(sel_vm) = card.resume_selected.as_any().downcast_ref::<VecModel<bool>>() {
                for i in 0..sel_vm.row_count() {
                    sel_vm.set_row_data(i, select_all);
                }
                card.selected_count = if select_all { sel_vm.row_count() as i32 } else { 0 };
                cards_vm.set_row_data(c_idx, card);
            }
            break;
        }
    });
}

fn remove_aggregate_items_in_place(
    ctx: &AppCtx,
    server_id: String,
    is_file_browse: bool,
    removed_ids: HashSet<String>,
    exit_select_mode: bool,
) {
    if is_file_browse {
        if let Ok(mut g) = agg_source_cache().write() {
            g.retain(|x| !(x.server_id == server_id && removed_ids.contains(&x.file_id)));
        }
    }
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        let Some(ui) = ui_weak.upgrade() else {
            return;
        };
        if exit_select_mode {
            ui.set_aggregate_select_server_id("".into());
            ui.set_aggregate_batch_busy(false);
        }
        let cards_model = ui.get_aggregate_cards();
        let Some(cards_vm) = cards_model
            .as_any()
            .downcast_ref::<VecModel<AggregateOverviewCard>>()
        else {
            return;
        };
        for c_idx in 0..cards_vm.row_count() {
            let Some(mut card) = cards_vm.row_data(c_idx) else {
                continue;
            };
            if card.server_id.as_str() != server_id {
                continue;
            }
            if is_file_browse {
                let mut kept = Vec::new();
                for i in 0..card.source_history.row_count() {
                    if let Some(row) = card.source_history.row_data(i) {
                        if !removed_ids.contains(row.file_id.as_str()) {
                            kept.push(row);
                        }
                    }
                }
                let sel = vec![false; kept.len()];
                card.counts_text = SharedString::from(if kept.is_empty() {
                    "夸克网盘".to_string()
                } else {
                    format!("夸克网盘 · {} 条继续观看", kept.len())
                });
                card.source_history = ModelRc::from(Rc::new(VecModel::from(kept)));
                card.source_selected = ModelRc::from(Rc::new(VecModel::from(sel)));
                card.selected_count = 0;
                cards_vm.set_row_data(c_idx, card);
            } else {
                let mut kept = Vec::new();
                for i in 0..card.resume_items.row_count() {
                    if let Some(row) = card.resume_items.row_data(i) {
                        if !removed_ids.contains(row.id.as_str()) {
                            kept.push(row);
                        }
                    }
                }
                let sel = vec![false; kept.len()];
                card.resume_items = ModelRc::from(Rc::new(VecModel::from(kept)));
                card.resume_selected = ModelRc::from(Rc::new(VecModel::from(sel)));
                card.selected_count = 0;
                cards_vm.set_row_data(c_idx, card);
            }
            break;
        }
    });
}

fn sync_active_views_after_agg_remove(ctx: &AppCtx, server_id: &str, is_file_browse: bool) {
    if is_file_browse {
        browse::refresh_after_playback(ctx);
    } else if ctx
        .current_session()
        .is_some_and(|s| s.server == server_id)
    {
        home::refresh_resume_only(ctx);
    }
}

pub fn run_aggregate_batch_action(ctx: &AppCtx, server_id: String, action: String) {
    let Some(ui) = ctx.ui.upgrade() else {
        return;
    };
    if ui.get_aggregate_batch_busy() {
        return;
    }
    let cards_model = ui.get_aggregate_cards();
    let mut is_file_browse = false;
    let mut picked_ids: Vec<String> = Vec::new();
    for c_idx in 0..cards_model.row_count() {
        let Some(card) = cards_model.row_data(c_idx) else {
            continue;
        };
        if card.server_id.as_str() != server_id {
            continue;
        }
        is_file_browse = card.is_file_browse;
        if is_file_browse {
            for i in 0..card.source_history.row_count() {
                if card.source_selected.row_data(i).unwrap_or(false) {
                    if let Some(row) = card.source_history.row_data(i) {
                        picked_ids.push(row.file_id.to_string());
                    }
                }
            }
        } else {
            for i in 0..card.resume_items.row_count() {
                if card.resume_selected.row_data(i).unwrap_or(false) {
                    if let Some(row) = card.resume_items.row_data(i) {
                        picked_ids.push(row.id.to_string());
                    }
                }
            }
        }
        break;
    }
    if picked_ids.is_empty() {
        return;
    }

    ui.set_aggregate_batch_busy(true);
    let ctx_bg = ctx.clone();
    let mark_played = action == "mark_played";
    std::thread::spawn(move || {
        let mut ok_ids: HashSet<String> = HashSet::new();
        let mut fail_count = 0usize;
        for id in &picked_ids {
            let res = if is_file_browse {
                if mark_played {
                    ctx_bg.core.call(
                        "source.historySave",
                        json!({ "server_id": server_id, "file_id": id, "finished": true }),
                    )
                } else {
                    ctx_bg.core.call(
                        "source.historyDelete",
                        json!({ "server_id": server_id, "file_id": id }),
                    )
                }
            } else if mark_played {
                ctx_bg.core.call(
                    "emby.setPlayed",
                    json!({ "server_id": server_id, "item_id": id, "played": true }),
                )
            } else {
                ctx_bg.core.call(
                    "emby.hideResume",
                    json!({ "server_id": server_id, "item_id": id, "hide": true }),
                )
            };
            if res.is_ok() {
                ok_ids.insert(id.clone());
                if is_file_browse {
                    ctx_bg.save_local_progress(&format!("quark:{id}"), 0.0);
                }
            } else {
                fail_count += 1;
            }
        }

        let ok_count = ok_ids.len();
        remove_aggregate_items_in_place(&ctx_bg, server_id.clone(), is_file_browse, ok_ids, true);
        if ok_count > 0 {
            sync_active_views_after_agg_remove(&ctx_bg, &server_id, is_file_browse);
        }
        let kind_word = if is_file_browse { "网盘记录" } else { "继续观看记录" };
        let verb = if mark_played {
            "标记已播放"
        } else if is_file_browse {
            "删除"
        } else {
            "移除"
        };
        if ok_count == 0 {
            ctx_bg.toast("批量操作失败，请稍后重试", true);
        } else if fail_count == 0 {
            ctx_bg.toast(format!("已{verb} {ok_count} 条{kind_word}"), false);
        } else {
            ctx_bg.toast(
                format!("已{verb} {ok_count} 条{kind_word}，{fail_count} 条失败"),
                true,
            );
        }
    });
}

pub fn run_aggregate_single_action(
    ctx: &AppCtx,
    server_id: String,
    item_id: String,
    is_file_browse: bool,
    action: &str,
) {
    let ctx_bg = ctx.clone();
    let act = action.to_string();
    std::thread::spawn(move || {
        let res = if is_file_browse {
            match act.as_str() {
                "mark_played" => ctx_bg.core.call(
                    "source.historySave",
                    json!({ "server_id": server_id, "file_id": item_id, "finished": true }),
                ),
                _ => ctx_bg.core.call(
                    "source.historyDelete",
                    json!({ "server_id": server_id, "file_id": item_id }),
                ),
            }
        } else {
            match act.as_str() {
                "mark_played" => ctx_bg.core.call(
                    "emby.setPlayed",
                    json!({ "server_id": server_id, "item_id": item_id, "played": true }),
                ),
                "fav" => ctx_bg.core.call(
                    "emby.setFavorite",
                    json!({ "server_id": server_id, "item_id": item_id, "fav": true }),
                ),
                _ => ctx_bg.core.call(
                    "emby.hideResume",
                    json!({ "server_id": server_id, "item_id": item_id, "hide": true }),
                ),
            }
        };
        match res {
            Ok(_) => {
                if act == "fav" {
                    ctx_bg.invalidate_favorites_cache();
                    ctx_bg.toast("已添加到收藏", false);
                    return;
                }
                if is_file_browse {
                    ctx_bg.save_local_progress(&format!("quark:{item_id}"), 0.0);
                }
                let mut set = HashSet::new();
                set.insert(item_id);
                remove_aggregate_items_in_place(&ctx_bg, server_id.clone(), is_file_browse, set, false);
                sync_active_views_after_agg_remove(&ctx_bg, &server_id, is_file_browse);
                let msg = match (is_file_browse, act.as_str()) {
                    (true, "mark_played") => "已标记为已播放",
                    (true, _) => "已删除该网盘观看记录",
                    (false, "mark_played") => "已标记为已播放",
                    (false, _) => "已从继续观看中移除",
                };
                ctx_bg.toast(msg, false);
            }
            Err(e) => ctx_bg.toast(e.advice(), true),
        }
    });
}

fn resolve_aggregate_counts_text(
    server_id: &str,
    counts: Option<&Value>,
    has_error: bool,
) -> String {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, String>>,
    > = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    if !has_error {
        if let Some(c) = counts {
            let movies = c.get("movie").and_then(Value::as_u64).unwrap_or(0);
            let series = c.get("series").and_then(Value::as_u64).unwrap_or(0);
            let eps = c.get("episode").and_then(Value::as_u64).unwrap_or(0);
            let text = format!("{movies} 部电影 · {series} 部剧集 · {eps} 集");
            if let Ok(mut guard) = cache.lock() {
                guard.insert(server_id.to_string(), text.clone());
            }
            return text;
        }
    }
    if let Ok(guard) = cache.lock() {
        if let Some(prev) = guard.get(server_id) {
            return format!("{prev}（更新失败）");
        }
    }
    "统计暂不可用（更新失败）".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_utc_broadcast_iso_to_local_hhmm_with_rollover() {
        // UTC 14:30 + UTC+8(480m) => 当日 22:30 (shift=0)
        assert_eq!(
            parse_utc_iso_to_local_time("2026-07-06T14:30:00.000Z", 480),
            Some((0, "22:30".into(), 22 * 60 + 30))
        );
        // UTC 16:30 + UTC+8(480m) => 次日 00:30 (shift=+1)
        assert_eq!(
            parse_utc_iso_to_local_time("2026-07-06T16:30:00.000Z", 480),
            Some((1, "00:30".into(), 30))
        );
    }

    #[test]
    fn calendar_parser_reads_core_image_url_and_broadcast_at() {
        let payload = json!([
            {
                "title": "葬送的芙莉莲",
                "subtitle": "葬送のフリーレン",
                "weekday": 5,
                "broadcast_at": "2026-07-03T14:00:00.000Z",
                "image_url": "https://example.com/pic/cover/l/demo.jpg",
                "rating": 9.1,
                "source": "bangumi"
            }
        ]);
        let mut out = Vec::new();
        collect_calendar_entries(&payload, "bangumi", 480, &mut out);
        assert_eq!(out.len(), 1);
        let dto = &out[0].0;
        assert_eq!(dto.title, "葬送的芙莉莲");
        assert_eq!(dto.subtitle, "葬送のフリーレン");
        assert_eq!(dto.weekday, 4); // 5=周五 -> 0-based 4
        assert_eq!(dto.air_time, "22:00");
        assert_eq!(dto.poster_url, "https://example.com/pic/cover/l/demo.jpg");
        assert_eq!(dto.rating, "9.1");
    }

    #[test]
    fn aggregate_counts_preserves_last_success_on_error_and_never_zeros() {
        let sid = "test-srv-429";
        let ok_counts = json!({ "movie": 120, "series": 35, "episode": 420 });
        assert_eq!(
            resolve_aggregate_counts_text(sid, Some(&ok_counts), false),
            "120 部电影 · 35 部剧集 · 420 集"
        );
        // 发生 429 或其他错误时，保留上次成功值并标注更新失败，绝不写 0
        assert_eq!(
            resolve_aggregate_counts_text(sid, None, true),
            "120 部电影 · 35 部剧集 · 420 集（更新失败）"
        );
        // 首次即失败（无缓存）时也不显示 0 部电影 · 0 部剧集 · 0 集
        assert_eq!(
            resolve_aggregate_counts_text("test-srv-empty", None, true),
            "统计暂不可用（更新失败）"
        );
    }
}
