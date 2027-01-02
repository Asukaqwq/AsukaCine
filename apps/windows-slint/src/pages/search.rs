use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use linplayer_core::LinPlayerCommands;
use serde_json::{Value, json};
use slint::{Model, ModelRc, SharedString, VecModel};

use crate::core::images::{self, Priority, Scope};
use crate::{AggregateSearchGroup, MediaItemData};

use super::{
    AppCtx, build_prefilled_model, json_array_to_media_items, patch_model_poster_scoped, servers,
    split_prefilled_posters, str_field, to_slint_model,
};

static QUICK_SEQ: AtomicU64 = AtomicU64::new(0);

/// 加载搜索历史(最多 8 条, prefs.getPrefs.search_history)。
pub fn load_history(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let history: Vec<SharedString> = ctx
            .core
            .prefs_get_prefs(json!({}))
            .ok()
            .and_then(|v| {
                v.get("search_history").and_then(Value::as_array).map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .take(8)
                        .map(SharedString::from)
                        .collect()
                })
            })
            .unwrap_or_default();
        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_search_history(ModelRc::from(Rc::new(VecModel::from(history))));
            }
        });
    });
}

/// 仅在用户点击打开搜索结果时记录搜索词(UI_PC.md §7.4)。
pub fn record_history(ctx: &AppCtx, query: String) {
    let q = query.trim().to_string();
    if q.is_empty() {
        return;
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        if let Ok(res) = ctx.core.prefs_push_search(json!({ "query": q })) {
            let items: Vec<SharedString> = res
                .get("items")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .take(8)
                        .map(SharedString::from)
                        .collect()
                })
                .unwrap_or_default();
            let ui_weak = ctx.ui.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_weak.upgrade() {
                    ui.set_search_history(ModelRc::from(Rc::new(VecModel::from(items))));
                }
            });
        }
    });
}

pub fn clear_history(ctx: &AppCtx) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _ = ctx.core.prefs_set_prefs(json!({ "search_history": [] }));
        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_search_history(ModelRc::from(Rc::new(VecModel::<SharedString>::default())));
            }
        });
    });
}

/// 进入库内搜索模式(互斥: 有范围时隐藏跨服聚合开关, UI_PC.md §7.4)。
pub fn open_library_search(ctx: &AppCtx, parent_id: String, parent_name: String) {
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_search_person_mode(false);
            ui.set_search_scope_id(parent_id.into());
            ui.set_search_scope_name(parent_name.into());
            ui.set_search_aggregate(false);
            ui.set_search_header_title("库内搜索".into());
            ui.set_search_submitted_query("".into());
            ui.set_search_results(to_slint_model(Vec::new()));
            ui.set_search_agg_groups(ModelRc::from(Rc::new(
                VecModel::<AggregateSearchGroup>::default(),
            )));
        }
    });
    load_history(ctx);
    ctx.navigate("search");
}

pub fn clear_scope(ctx: &AppCtx) {
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_search_scope_id("".into());
            ui.set_search_scope_name("".into());
            ui.set_search_header_title("搜索".into());
        }
    });
}

/// Ctrl+K 快捷搜索浮层防抖 250ms 实时查询。
pub fn quick_search(ctx: &AppCtx, query: String) {
    let q = query.trim().to_string();
    let ticket = QUICK_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    if q.is_empty() {
        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_quick_search_results(to_slint_model(Vec::new()));
            }
        });
        return;
    }
    let Some(sess) = ctx.current_session() else {
        return;
    };
    let ctx = ctx.clone();
    let _ = slint::invoke_from_event_loop(move || {
        slint::Timer::single_shot(std::time::Duration::from_millis(250), move || {
            if QUICK_SEQ.load(Ordering::SeqCst) != ticket {
                return;
            }
            let ctx = ctx.clone();
            let sess = sess.clone();
            let q = q.clone();
            std::thread::spawn(move || {
                if QUICK_SEQ.load(Ordering::SeqCst) != ticket {
                    return;
                }
                let args = sess.to_args_with(json!({
                    "query": q,
                    "types": ["Movie", "Series"],
                    "limit": 8,
                }));
                let (items, urls) = ctx
                    .core
                    .emby_search(args)
                    .map(|v| json_array_to_media_items(&v, &sess.server, false))
                    .unwrap_or_default();
                if QUICK_SEQ.load(Ordering::SeqCst) != ticket {
                    return;
                }
                let (prefilled, missing) = split_prefilled_posters(items, urls, 160);
                let ui_weak = ctx.ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_quick_search_results(build_prefilled_model(prefilled));
                    }
                });
                if !missing.is_empty() {
                    let ui_weak = ctx.ui.clone();
                    let pending: std::sync::Arc<
                        std::sync::Mutex<(Vec<(usize, images::DecodedImage)>, bool)>,
                    > = std::sync::Arc::new(std::sync::Mutex::new((Vec::new(), false)));
                    images::batch_load_for_indices_scoped(
                        &ctx.core,
                        Scope::Global,
                        Priority::Hero,
                        missing,
                        160,
                        move |idx, decoded| {
                            if QUICK_SEQ.load(Ordering::SeqCst) != ticket {
                                return;
                            }
                            let need_schedule = {
                                let Ok(mut g) = pending.lock() else {
                                    return;
                                };
                                g.0.push((idx, decoded));
                                if !g.1 {
                                    g.1 = true;
                                    true
                                } else {
                                    false
                                }
                            };
                            if !need_schedule {
                                return;
                            }
                            let ui_weak = ui_weak.clone();
                            let pending_flush = std::sync::Arc::clone(&pending);
                            let _ = slint::invoke_from_event_loop(move || {
                                let batch = {
                                    let Ok(mut g) = pending_flush.lock() else {
                                        return;
                                    };
                                    g.1 = false;
                                    std::mem::take(&mut g.0)
                                };
                                if batch.is_empty() || QUICK_SEQ.load(Ordering::SeqCst) != ticket {
                                    return;
                                }
                                let Some(ui) = ui_weak.upgrade() else {
                                    return;
                                };
                                let model = ui.get_quick_search_results();
                                let Some(vec_model) =
                                    model.as_any().downcast_ref::<VecModel<MediaItemData>>()
                                else {
                                    return;
                                };
                                for (row_idx, dec) in batch {
                                    if let Some(mut row) = vec_model.row_data(row_idx) {
                                        row.poster = dec.to_slint();
                                        row.has_poster = true;
                                        vec_model.set_row_data(row_idx, row);
                                    }
                                }
                            });
                        },
                    );
                }
            });
        });
    });
}

/// 执行搜索(支持: 显式 types + 包括集 + 库内范围 + 跨服聚合分组 + 单台失败明示)。
pub fn run(ctx: &AppCtx, query: String, filter_type: String) {
    let q = query.trim().to_string();
    if q.is_empty() {
        return;
    }
    let Some(sess) = ctx.current_session() else {
        ctx.toast("请先连接 Emby 服务器", true);
        return;
    };

    let (include_eps, aggregate, scope_id) = ctx
        .ui
        .upgrade()
        .map(|u| {
            (
                u.get_search_include_episodes(),
                u.get_search_aggregate(),
                u.get_search_scope_id().to_string(),
            )
        })
        .unwrap_or((false, false, String::new()));

    let use_aggregate = aggregate && scope_id.is_empty();
    let search_gen = images::begin_scope(Scope::Search);
    let ctx = ctx.clone();
    let ui_weak = ctx.ui.clone();
    let ft_ui = filter_type.clone();
    let q_ui = q.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_search_person_mode(false);
            ui.set_search_filter_type(ft_ui.into());
            ui.set_search_submitted_query(q_ui.into());
            ui.set_search_loading(true);
            ui.set_search_error("".into());
        }
    });

    std::thread::spawn(move || {
        if use_aggregate {
            match ctx.core.emby_aggregate_search(json!({
                "query": q,
                "include_episodes": include_eps,
            })) {
                Ok(val) => {
                    if images::current_generation(Scope::Search) != search_gen {
                        return;
                    }
                    let mut groups = Vec::new();
                    let mut all_urls: Vec<(usize, Vec<(usize, String)>)> = Vec::new();
                    if let Some(arr) = val.as_array() {
                        for (g_idx, grp) in arr.iter().enumerate() {
                            let server_id = str_field(grp, "server_id");
                            let server_name = str_field(grp, "server_name");
                            let err_text = grp
                                .get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let raw_items = grp.get("items").cloned().unwrap_or(Value::Null);
                            let filtered_raw = if filter_type == "Movie" || filter_type == "Series" {
                                if let Some(list) = raw_items.as_array() {
                                    let kept: Vec<Value> = list
                                        .iter()
                                        .filter(|it| {
                                            let ty = str_field(it, "type_");
                                            let ty = if ty.is_empty() {
                                                str_field(it, "type")
                                            } else {
                                                ty
                                            };
                                            ty.eq_ignore_ascii_case(&filter_type)
                                        })
                                        .cloned()
                                        .collect();
                                    Value::Array(kept)
                                } else {
                                    raw_items
                                }
                            } else {
                                raw_items
                            };
                            let (items, urls) =
                                json_array_to_media_items(&filtered_raw, &server_id, false);
                            if !items.is_empty() || !err_text.is_empty() {
                                let (prefilled, missing) = split_prefilled_posters(items, urls, 320);
                                let idx_out = groups.len();
                                if !missing.is_empty() {
                                    all_urls.push((idx_out, missing));
                                }
                                groups.push((server_id, server_name, err_text, prefilled));
                            }
                            let _ = g_idx;
                        }
                    }
                    let ui_weak = ctx.ui.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = ui_weak.upgrade() {
                            let slint_groups: Vec<AggregateSearchGroup> = groups
                                .into_iter()
                                .map(|(sid, sname, err, prefilled)| AggregateSearchGroup {
                                    server_id: SharedString::from(sid),
                                    server_name: SharedString::from(sname),
                                    error_text: SharedString::from(err),
                                    items: build_prefilled_model(prefilled),
                                })
                                .collect();
                            ui.set_search_agg_groups(ModelRc::from(Rc::new(VecModel::from(
                                slint_groups,
                            ))));
                            ui.set_search_results(to_slint_model(Vec::new()));
                            ui.set_search_loading(false);
                        }
                    });
                    if images::current_generation(Scope::Search) != search_gen {
                        return;
                    }
                    for (g_idx, urls) in all_urls {
                        let prio = if g_idx == 0 {
                            Priority::Primary
                        } else {
                            Priority::Normal
                        };
                        let ui_w = ctx.ui.clone();
                        images::batch_load_for_indices_scoped(
                            &ctx.core,
                            Scope::Search,
                            prio,
                            urls,
                            320,
                            move |i_idx, dec| {
                            let ui_w = ui_w.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(ui) = ui_w.upgrade() {
                                    let g_model = ui.get_search_agg_groups();
                                    if let Some(grp) = g_model.row_data(g_idx) {
                                        if let Some(vm) =
                                            grp.items.as_any().downcast_ref::<VecModel<MediaItemData>>()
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
                        });
                    }
                }
                Err(e) => {
                    let msg = e.advice();
                    let ui_weak = ctx.ui.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = ui_weak.upgrade() {
                            ui.set_search_error(msg.into());
                            ui.set_search_loading(false);
                        }
                    });
                }
            }
            return;
        }

        // 单服 / 库内搜索: 显式传 types(UI_PC.md §7.4: 不传默认包含分集)
        let types: Vec<&str> = match filter_type.as_str() {
            "Movie" => vec!["Movie"],
            "Series" => vec!["Series"],
            _ => {
                if include_eps {
                    vec!["Movie", "Series", "Episode"]
                } else {
                    vec!["Movie", "Series"]
                }
            }
        };
        let mut payload = json!({
            "query": q,
            "types": types,
            "limit": 60,
        });
        if !scope_id.is_empty() {
            payload["parent_id"] = json!(scope_id);
        }

        match ctx.core.emby_search(sess.to_args_with(payload)) {
            Ok(v) => {
                if images::current_generation(Scope::Search) != search_gen {
                    return;
                }
                let (items, urls) = json_array_to_media_items(&v, &sess.server, false);
                let (prefilled, missing) = split_prefilled_posters(items, urls, 330);
                let ui_weak = ctx.ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_search_agg_groups(ModelRc::from(Rc::new(
                            VecModel::<AggregateSearchGroup>::default(),
                        )));
                        ui.set_search_results(build_prefilled_model(prefilled));
                        ui.set_search_loading(false);
                    }
                });
                if !missing.is_empty() {
                    patch_model_poster_scoped(
                        ctx.ui.clone(),
                        Scope::Search,
                        Priority::Primary,
                        missing,
                        &ctx.core,
                        330,
                        |ui| ui.get_search_results(),
                    );
                }
            }
            Err(e) => {
                let msg = e.advice();
                let ui_weak = ctx.ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_search_error(msg.into());
                        ui.set_search_loading(false);
                    }
                });
            }
        }
    });
}

/// 打开跨服聚合搜索里的条目: 若属于非当前服务器, 先同步切服刷新会话再进详情，杜绝新 ID 配旧 token 竞态。
pub fn open_aggregate_item(ctx: &AppCtx, server_id: String, item_id: String) {
    let cur_srv = ctx
        .current_session()
        .map(|s| s.server)
        .unwrap_or_default();
    if cur_srv == server_id || server_id.is_empty() {
        super::detail::open(ctx, item_id, "search");
        return;
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        match servers::switch_active_server_sync(&ctx, &server_id) {
            Ok(()) => super::detail::open(&ctx, item_id, "search"),
            Err(err) => ctx.toast(&format!("无法切换到目标服务器：{err}"), true),
        }
    });
}

/// 独立人物详情页(UI_PC.md §7.16): emby.personDetail 与 emby.personItems 并发拉取。
pub fn open_person_works(ctx: &AppCtx, person_id: String, person_name: String) {
    let Some(sess) = ctx.current_session() else {
        return;
    };
    let prev_detail = ctx
        .ui
        .upgrade()
        .map(|u| u.get_detail_item_id().to_string())
        .filter(|id| !id.is_empty());
    if let Some(pid) = prev_detail {
        ctx.push_nav(&format!("detail:{pid}"));
    } else {
        ctx.push_nav("detail");
    }
    let ctx = ctx.clone();
    let pname_ui = person_name.clone();
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_search_person_mode(true);
            ui.set_person_name(pname_ui.into());
            ui.set_person_meta("".into());
            ui.set_person_bio("".into());
            ui.set_person_has_photo(false);
            ui.set_search_results(to_slint_model(Vec::new()));
            ui.set_search_loading(true);
        }
    });
    images::begin_scope(Scope::Search);
    ctx.navigate_push("search");

    // 1) 人物头像
    {
        let photo_url = images::emby_image_url(&sess.server, &person_id, "Primary");
        let ui_w_img = ctx.ui.clone();
        images::load_with_priority(
            &ctx.core,
            Scope::Search,
            Priority::Hero,
            photo_url,
            320,
            move |dec| {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_w_img.upgrade() {
                        ui.set_person_photo(dec.to_slint());
                        ui.set_person_has_photo(true);
                    }
                });
            },
        );
    }

    // 2) 并发拉取人物详情(简介/出生地/生日)
    {
        let c = ctx.clone();
        let s = sess.clone();
        let pid = person_id.clone();
        std::thread::spawn(move || {
            if let Ok(d) = c
                .core
                .emby_person_detail(s.to_args_with(json!({ "person_id": pid })))
            {
                let name = {
                    let n = str_field(&d, "name");
                    if n.is_empty() { person_name } else { n }
                };
                let bio = str_field(&d, "overview");
                let birth = str_field(&d, "premiere_date");
                let birth_short = birth.split('T').next().unwrap_or("").to_string();
                let places = d
                    .get("production_locations")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(" · ")
                    })
                    .unwrap_or_default();
                let mut meta_parts = Vec::new();
                if !birth_short.is_empty() {
                    meta_parts.push(format!("生于 {birth_short}"));
                }
                if !places.is_empty() {
                    meta_parts.push(places);
                }
                let meta = meta_parts.join("  ·  ");
                let direct_img = str_field(&d, "image_url");
                if !direct_img.is_empty() {
                    let ui_w_img = c.ui.clone();
                    images::load_with_priority(
                        &c.core,
                        Scope::Search,
                        Priority::Hero,
                        direct_img,
                        320,
                        move |dec| {
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(ui) = ui_w_img.upgrade() {
                                    ui.set_person_photo(dec.to_slint());
                                    ui.set_person_has_photo(true);
                                }
                            });
                        },
                    );
                }
                let ui_w = c.ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_w.upgrade() {
                        ui.set_person_name(name.into());
                        ui.set_person_meta(meta.into());
                        ui.set_person_bio(bio.into());
                    }
                });
            }
        });
    }

    // 3) 并发拉取参演作品
    std::thread::spawn(move || {
        let (items, urls) = ctx
            .core
            .emby_person_items(sess.to_args_with(json!({
                "person_id": person_id,
                "limit": 80,
            })))
            .map(|v| json_array_to_media_items(&v, &sess.server, false))
            .unwrap_or_default();

        let (prefilled, missing) = split_prefilled_posters(items, urls, 330);
        let ui_weak = ctx.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_search_results(build_prefilled_model(prefilled));
                ui.set_search_loading(false);
            }
        });

        if !missing.is_empty() {
            patch_model_poster_scoped(
                ctx.ui.clone(),
                Scope::Search,
                Priority::Primary,
                missing,
                &ctx.core,
                330,
                |ui| ui.get_search_results(),
            );
        }
    });
}

pub fn clear_person_mode(ctx: &AppCtx) {
    let ui_weak = ctx.ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_search_person_mode(false);
            ui.set_search_header_title("搜索".into());
            ui.set_search_results(to_slint_model(Vec::new()));
        }
    });
    // 从详情页点击演职员进入人物页时压入了 "detail"，返回时必须弹栈回到原详情页，而不是停留在搜索页
    ctx.go_back();
}
