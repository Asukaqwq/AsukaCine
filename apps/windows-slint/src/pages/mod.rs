pub mod browse;
pub mod detail;
pub mod downloads;
pub mod favorites;
pub mod home;
pub mod library;
pub mod player;
pub mod search;
pub mod servers;
pub mod settings;

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicI32, AtomicU64};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use linplayer_core::LinPlayerCommands;
use serde_json::{Value, json};
use slint::{Image, Model, ModelRc, SharedString, VecModel};

use crate::core::{CoreClient, Session, images, metacache};
use crate::shortcuts::ShortcutRegistry;
use crate::{
    ContextMenuAction, ExternalRatingData, MainWindow, MediaItemData, PlayerOverlayWindow,
};

#[derive(Clone, Default)]
pub struct ContextTarget {
    #[allow(dead_code)]
    pub kind: String, // "media" | "resume" | "library" | "agg_resume" | "agg_source"
    pub server_id: String,
    pub id: String,
    pub title: String,
    #[allow(dead_code)]
    pub blocked: bool,
}

#[derive(Clone)]
pub struct AppCtx {
    pub core: CoreClient,
    pub session: Arc<RwLock<Option<Session>>>,
    pub ui: slint::Weak<MainWindow>,
    pub overlay_ui: slint::Weak<PlayerOverlayWindow>,
    pub nav_stack: Arc<RwLock<Vec<String>>>,
    pub selected_media_source_id: Arc<RwLock<String>>,
    pub selected_tracks_for_item: Arc<RwLock<String>>,
    pub selected_audio_index: Arc<RwLock<Option<String>>>,
    pub selected_sub_index: Arc<RwLock<Option<String>>>,
    pub local_progress: Arc<RwLock<HashMap<String, f64>>>,
    pub data_dir: std::path::PathBuf,
    pub detail_item_type: Arc<RwLock<String>>,
    pub detail_media_sources: Arc<RwLock<Vec<Value>>>,
    pub detail_file_name: Arc<RwLock<String>>,
    pub detail_season_episodes: Arc<RwLock<Vec<detail::DetailEpisodeMeta>>>,
    pub detail_all_episodes: Arc<RwLock<Vec<(detail::EpisodeDto, Option<String>)>>>,
    pub detail_ep_slice_gen: Arc<AtomicU64>,
    pub detail_ep_page_idx: Arc<AtomicI32>,
    pub hero_slides: Arc<RwLock<Vec<home::HeroSlideDto>>>,
    pub hero_index: Arc<RwLock<usize>>,
    pub home_loaded_server: Arc<RwLock<String>>,
    pub calendar_cache: Arc<RwLock<Vec<favorites::CalendarDto>>>,
    pub calendar_day_initialized: Arc<RwLock<bool>>,
    pub shortcuts: Arc<RwLock<ShortcutRegistry>>,
    pub library_sort_default: Arc<RwLock<String>>,
    pub library_sort_by_view: Arc<RwLock<HashMap<String, String>>>,
    pub is_admin: Arc<RwLock<bool>>,
    pub can_download: Arc<RwLock<bool>>,
    pub context_target: Arc<RwLock<ContextTarget>>,
    pub main_visible: Arc<std::sync::atomic::AtomicBool>,
    pub app_version: String,
}

static ACTIVE_DETAIL_SEASON: std::sync::OnceLock<std::sync::Mutex<String>> =
    std::sync::OnceLock::new();

pub fn set_active_detail_season(season_id: &str) {
    if let Ok(mut g) = ACTIVE_DETAIL_SEASON
        .get_or_init(|| std::sync::Mutex::new(String::new()))
        .lock()
    {
        *g = season_id.to_string();
    }
}

pub fn active_detail_season() -> String {
    ACTIVE_DETAIL_SEASON
        .get()
        .and_then(|m| m.lock().ok())
        .map(|g| g.clone())
        .unwrap_or_default()
}

static ACTIVE_ROUTE_KIND: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static APP_SHUTTING_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static TOAST_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn mark_app_shutting_down() {
    APP_SHUTTING_DOWN.store(true, std::sync::atomic::Ordering::Release);
}

pub fn is_app_shutting_down() -> bool {
    APP_SHUTTING_DOWN.load(std::sync::atomic::Ordering::Acquire)
}

fn clear_media_model_posters(model: &ModelRc<MediaItemData>) {
    if let Some(vm) = model.as_any().downcast_ref::<VecModel<MediaItemData>>() {
        for i in 0..vm.row_count() {
            if let Some(mut row) = vm.row_data(i) {
                if row.has_poster {
                    row.poster = Image::default();
                    row.has_poster = false;
                    vm.set_row_data(i, row);
                }
            }
        }
    }
}

/// 释放非当前活跃页面的 VecModel 已解码海报纹理（保留元数据、poster_url 与首页 0ms 秒切缓存；下次切入或退播恢复时由 `restore_route_posters` 从 L1/L2 秒重建）。
pub fn release_inactive_page_posters(ui: &MainWindow, keep_route: &str) {
    if keep_route != "library" {
        clear_media_model_posters(&ui.get_library_items());
    }
    if keep_route != "favorites" {
        clear_media_model_posters(&ui.get_favorites_items());
    }
    if keep_route != "discover" {
        clear_media_model_posters(&ui.get_rankings_items());
    }
    if keep_route != "search" {
        clear_media_model_posters(&ui.get_search_results());
    }
    if keep_route != "detail" {
        clear_media_model_posters(&ui.get_detail_similar());
        clear_media_model_posters(&ui.get_detail_collection_movies());
        clear_media_model_posters(&ui.get_detail_collection_series());
    }
    clear_media_model_posters(&ui.get_quick_search_results());
}

fn restore_media_model_posters<F>(
    ctx: &AppCtx,
    ui: &MainWindow,
    scope: images::Scope,
    priority: images::Priority,
    max_height: u32,
    get_model: F,
) where
    F: Fn(&MainWindow) -> ModelRc<MediaItemData> + Send + Sync + 'static,
{
    let model = get_model(ui);
    let Some(vm) = model.as_any().downcast_ref::<VecModel<MediaItemData>>() else {
        return;
    };
    let mut missing: Vec<(usize, String)> = Vec::new();
    for i in 0..vm.row_count() {
        let Some(mut row) = vm.row_data(i) else {
            continue;
        };
        if row.has_poster || row.poster_url.is_empty() {
            continue;
        }
        let url = row.poster_url.to_string();
        match images::try_cached_best(&url, max_height) {
            Some(images::CachedMatch::Exact(dec)) => {
                row.poster = dec.to_slint();
                row.has_poster = true;
                vm.set_row_data(i, row);
            }
            Some(images::CachedMatch::Preview(dec)) => {
                row.poster = dec.to_slint();
                row.has_poster = true;
                vm.set_row_data(i, row);
                missing.push((i, url));
            }
            None => {
                missing.push((i, url));
            }
        }
    }
    if !missing.is_empty() {
        patch_model_poster_scoped(
            ctx.ui.clone(),
            scope,
            priority,
            missing,
            &ctx.core,
            max_height,
            get_model,
        );
    }
}

/// 恢复目标路由下被 `release_inactive_page_posters` 回收的海报纹理：
/// 命中 L1 内存解码缓存的卡片 0ms 同步回填（零闪烁），未命中项立即按原作用域入队从 L2 磁盘/网络合批补齐。
pub fn restore_route_posters(ctx: &AppCtx, ui: &MainWindow, route: &str) {
    match route {
        "library" => {
            if !ui.get_library_active_view().is_empty() && ui.get_library_local_dir().is_empty() {
                restore_media_model_posters(
                    ctx,
                    ui,
                    images::Scope::Library,
                    images::Priority::Primary,
                    450,
                    |u| u.get_library_items(),
                );
            }
        }
        "favorites" => {
            restore_media_model_posters(
                ctx,
                ui,
                images::Scope::Favorites,
                images::Priority::Primary,
                330,
                |u| u.get_favorites_items(),
            );
        }
        "discover" => {
            restore_media_model_posters(
                ctx,
                ui,
                images::Scope::Favorites,
                images::Priority::Primary,
                330,
                |u| u.get_rankings_items(),
            );
        }
        "search" => {
            restore_media_model_posters(
                ctx,
                ui,
                images::Scope::Search,
                images::Priority::Primary,
                330,
                |u| u.get_search_results(),
            );
        }
        "detail" => {
            restore_media_model_posters(
                ctx,
                ui,
                images::Scope::Detail,
                images::Priority::Normal,
                330,
                |u| u.get_detail_collection_movies(),
            );
            restore_media_model_posters(
                ctx,
                ui,
                images::Scope::Detail,
                images::Priority::Low,
                330,
                |u| u.get_detail_collection_series(),
            );
            restore_media_model_posters(
                ctx,
                ui,
                images::Scope::Detail,
                images::Priority::Low,
                330,
                |u| u.get_detail_similar(),
            );
        }
        _ => {}
    }
}

pub fn set_active_route_kind(route: &str) {
    let k = match route {
        "home" => 1,
        "downloads" => 2,
        _ => 0,
    };
    ACTIVE_ROUTE_KIND.store(k, std::sync::atomic::Ordering::Relaxed);
}

pub fn is_home_route() -> bool {
    ACTIVE_ROUTE_KIND.load(std::sync::atomic::Ordering::Relaxed) == 1
}

pub fn is_downloads_route() -> bool {
    ACTIVE_ROUTE_KIND.load(std::sync::atomic::Ordering::Relaxed) == 2
}

impl AppCtx {
    pub fn current_session(&self) -> Option<Session> {
        self.session.read().ok().and_then(|g| g.clone())
    }

    pub fn set_session(&self, s: Option<Session>) {
        let has = s.is_some();
        let is_file_browse = s.as_ref().map(|x| x.is_file_browse()).unwrap_or(false);
        let name = s
            .as_ref()
            .map(|x| x.server_name.clone())
            .unwrap_or_default();
        let prev_scope = self
            .session
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(Session::cache_scope));
        let next_scope = s.as_ref().map(Session::cache_scope);
        if let Some(ref sess) = s {
            // 登记当前线路 → 账号主 origin 别名，切线时 100% 复用内存中已解码封面
            images::set_origin_alias(&sess.server, sess.canonical_server());
        }
        if let Ok(mut g) = self.session.write() {
            *g = s.clone();
        }
        // 仅在切换不同账号/退出登录时重置首页已加载标记；同账号切线继续复用持久化与内存缓存
        if prev_scope != next_scope {
            self.clear_caches();
        }
        let ui_weak = self.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_has_server(has);
                ui.set_is_file_browse(is_file_browse);
                ui.set_server_name(name.into());
            }
        });

        // 异步探测当前用户权限(emby.permissions: is_admin / can_download)；文件浏览型源跳过 Emby 探测
        if let Some(sess) = s {
            if !sess.is_file_browse() {
                let c = self.clone();
                std::thread::spawn(move || {
                    if let Ok(perm) = c.core.emby_permissions(sess.to_args()) {
                        let admin = perm.get("is_admin").and_then(Value::as_bool).unwrap_or(false);
                        let dl = perm.get("can_download").and_then(Value::as_bool).unwrap_or(true);
                        if let Ok(mut g) = c.is_admin.write() {
                            *g = admin;
                        }
                        if let Ok(mut g) = c.can_download.write() {
                            *g = dl;
                        }
                    }
                });
            }
        }
    }

    pub fn clear_caches(&self) {
        images::clear_neg_cache();
        clear_external_ratings_cache();
        if let Ok(mut g) = self.home_loaded_server.write() {
            g.clear();
        }
        if let Ok(mut g) = self.nav_stack.write() {
            g.clear();
        }
        if let Ok(mut g) = self.calendar_cache.write() {
            g.clear();
        }
        if let Ok(mut g) = self.detail_all_episodes.write() {
            g.clear();
        }
        if let Ok(mut g) = self.detail_media_sources.write() {
            g.clear();
        }
        if let Ok(mut g) = self.detail_file_name.write() {
            g.clear();
        }
        if let Ok(mut g) = self.detail_season_episodes.write() {
            g.clear();
        }
        set_active_detail_season("");
        favorites::reset_calendar_cache();
        let ui_weak = self.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_library_active_view("".into());
                ui.set_library_active_name("".into());
                ui.set_library_views(ModelRc::from(Rc::new(
                    VecModel::<crate::LibraryViewData>::default(),
                )));
                ui.set_library_items(to_slint_model(Vec::new()));
                ui.set_favorites_items(to_slint_model(Vec::new()));
                ui.set_search_results(to_slint_model(Vec::new()));
                ui.set_search_agg_groups(ModelRc::from(Rc::new(
                    VecModel::<crate::AggregateSearchGroup>::default(),
                )));
                ui.set_search_submitted_query("".into());
                ui.set_search_scope_id("".into());
                ui.set_search_scope_name("".into());
                ui.set_search_person_mode(false);
                ui.set_detail_item_id("".into());
            }
        });
    }

    /// 精准失效单个条目的详情/剧集缓存（含当前选中季的分集缓存及首页继续观看），不波及整库其他缓存。
    pub fn invalidate_detail_cache(&self, _server: &str, item_id: &str) {
        if let Some(sess) = self.current_session() {
            let scope = sess.cache_scope();
            metacache::invalidate(&format!("{scope}|detail_v4:{item_id}"));
            metacache::invalidate(&format!("{scope}|seasons:{item_id}"));
            metacache::invalidate(&format!("{scope}|eps_v3:{item_id}"));
            let active_season = active_detail_season();
            if !active_season.is_empty() && active_season != item_id {
                metacache::invalidate(&format!("{scope}|eps_v3:{active_season}"));
            }
            metacache::invalidate(&format!("{scope}|home:resume"));
            metacache::invalidate(&format!("{scope}|home:nextup"));
        }
    }

    /// 精准失效当前账号的首页视图、书架与媒体库首屏缓存（用于屏蔽库/改馆/手动刷新等结构变更）。
    pub fn invalidate_home_views_cache(&self) {
        if let Some(sess) = self.current_session() {
            let scope = sess.cache_scope();
            metacache::invalidate(&format!("{scope}|home:views"));
            metacache::invalidate(&format!("{scope}|home:counts"));
            metacache::invalidate(&format!("{scope}|home:hero_v2"));
            let p_shelf = format!("{scope}|home:shelf:");
            let p_lib0 = format!("{scope}|lib:page0:");
            let p_libf = format!("{scope}|lib:filters:");
            metacache::invalidate_prefixes(&[&p_shelf, &p_lib0, &p_libf]);
        }
    }

    pub fn invalidate_favorites_cache(&self) {
        if let Some(sess) = self.current_session() {
            metacache::invalidate_prefix(&format!("{}|fav:", sess.cache_scope()));
        }
    }

    pub fn load_library_sort_prefs(&self, prefs: &Value) {
        if let Some(s) = prefs.get("library_sort").and_then(Value::as_str) {
            if !s.is_empty() {
                if let Ok(mut g) = self.library_sort_default.write() {
                    *g = s.to_string();
                }
            }
        }
        if let Some(obj) = prefs.get("library_sort_by_view").and_then(Value::as_object) {
            if let Ok(mut g) = self.library_sort_by_view.write() {
                g.clear();
                for (k, v) in obj {
                    if let Some(sv) = v.as_str() {
                        if !sv.is_empty() {
                            g.insert(k.clone(), sv.to_string());
                        }
                    }
                }
            }
        }
    }

    pub fn sort_for_view(&self, view_id: &str) -> String {
        if !view_id.is_empty() {
            if let Ok(g) = self.library_sort_by_view.read() {
                if let Some(s) = g.get(view_id) {
                    if !s.is_empty() {
                        return s.clone();
                    }
                }
            }
        }
        self.library_sort_default
            .read()
            .ok()
            .filter(|s| !s.is_empty())
            .map(|s| s.clone())
            .unwrap_or_else(|| "DateCreated".into())
    }

    pub fn remember_sort_for_view(&self, view_id: &str, sort: &str) {
        if sort.is_empty() {
            return;
        }
        if let Ok(mut g) = self.library_sort_default.write() {
            *g = sort.to_string();
        }
        let by_view_snapshot = if !view_id.is_empty() {
            if let Ok(mut g) = self.library_sort_by_view.write() {
                g.insert(view_id.to_string(), sort.to_string());
                Some(g.clone())
            } else {
                None
            }
        } else {
            None
        };
        let core = self.core.clone();
        let sort_owned = sort.to_string();
        std::thread::spawn(move || {
            let mut payload = json!({ "library_sort": sort_owned });
            if let Some(map) = by_view_snapshot {
                payload["library_sort_by_view"] = json!(map);
            }
            let _ = core.prefs_set_prefs(payload);
        });
    }

    pub fn load_local_progress_from_disk(&self) {
        let p = self.data_dir.join("local_progress.json");
        if let Ok(raw) = std::fs::read_to_string(&p) {
            if let Ok(map) = serde_json::from_str::<HashMap<String, f64>>(&raw) {
                if let Ok(mut g) = self.local_progress.write() {
                    *g = map;
                }
            }
        }
    }

    pub fn get_local_progress(&self, path: &str) -> f64 {
        self.local_progress
            .read()
            .ok()
            .and_then(|g| g.get(path).copied())
            .unwrap_or(0.0)
    }

    pub fn save_local_progress(&self, path: &str, secs: f64) {
        if path.is_empty() {
            return;
        }
        let snapshot = {
            let Ok(mut g) = self.local_progress.write() else {
                return;
            };
            if secs <= 5.0 {
                g.remove(path);
            } else {
                g.insert(path.to_string(), secs);
            }
            g.clone()
        };
        let p = self.data_dir.join("local_progress.json");
        if let Ok(s) = serde_json::to_string(&snapshot) {
            let _ = std::fs::write(p, s);
        }
    }

    pub fn reset_local_progress(&self, path: &str) {
        self.save_local_progress(path, 0.0);
    }

    pub fn toast(&self, msg: impl Into<String>, is_error: bool) {
        let msg = msg.into();
        let ticket = TOAST_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let wait_ms = if is_error { 4600 } else { 2800 };
        let ui_weak = self.ui.clone();
        let ov_weak = self.overlay_ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_toast_message(msg.clone().into());
            }
            if let Some(ov) = ov_weak.upgrade() {
                ov.set_toast_is_error(is_error);
                ov.set_toast_message(msg.into());
            }
            let ui_clear = ui_weak.clone();
            let ov_clear = ov_weak.clone();
            slint::Timer::single_shot(Duration::from_millis(wait_ms), move || {
                if TOAST_SEQ.load(std::sync::atomic::Ordering::SeqCst) != ticket {
                    return;
                }
                if let Some(ui) = ui_clear.upgrade() {
                    ui.set_toast_message("".into());
                }
                if let Some(ov) = ov_clear.upgrade() {
                    ov.set_toast_message("".into());
                }
            });
        });
    }

    /// 带方向性页面过渡动画的路由切换：dir=1 推入打开，dir=-1 返回弹出，dir=0 同级轻浮切换。
    pub fn navigate_dir(&self, route: &str, dir: i32, force_anim: bool) {
        set_active_route_kind(route);
        images::set_active_route(route);
        let route = route.to_string();
        let ctx_restore = self.clone();
        let ui_weak = self.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let route_changed = ui.get_current_route().as_str() != route;
                if route_changed || force_anim {
                    ui.set_nav_anim_dir(dir);
                    ui.set_nav_anim_flip(!ui.get_nav_anim_flip());
                }
                if route_changed {
                    ui.set_current_route(route.clone().into());
                    // 切页后主动归位主 FocusScope，防止卸载旧页面输入框导致快捷键失焦
                    ui.invoke_focus_root();
                    restore_route_posters(&ctx_restore, &ui, &route);
                }
            }
        });
    }

    pub fn navigate(&self, route: &str) {
        self.navigate_dir(route, 0, false);
    }

    pub fn navigate_push(&self, route: &str) {
        self.navigate_dir(route, 1, true);
    }

    pub fn navigate_pop(&self, route: &str) {
        self.navigate_dir(route, -1, true);
    }

    pub fn push_nav(&self, from_route: &str) {
        if let Ok(mut stack) = self.nav_stack.write() {
            if stack.last().map(String::as_str) != Some(from_route) {
                stack.push(from_route.to_string());
            }
        }
    }

    pub fn go_back(&self) {
        let prev = self
            .nav_stack
            .write()
            .ok()
            .and_then(|mut s| s.pop())
            .unwrap_or_else(|| "home".to_string());
        if let Some(prev_item_id) = prev.strip_prefix("detail:") {
            if !prev_item_id.is_empty() {
                detail::open_from_history(self, prev_item_id.to_string());
                return;
            }
        }
        self.navigate_pop(&prev);
    }

    /// 唤起全局统一右键菜单(UI_PC.md §5.3: 条目卡与库卡分开两套菜单; 屏蔽所有人可用, 管理员项按权限追加)。
    pub fn open_context_menu(
        &self,
        kind: &str,
        id: String,
        title: String,
        x: f32,
        y: f32,
        blocked: bool,
    ) {
        let admin = self.is_admin.read().map(|g| *g).unwrap_or(false);
        let can_dl = self.can_download.read().map(|g| *g).unwrap_or(true);
        if let Ok(mut t) = self.context_target.write() {
            *t = ContextTarget {
                kind: kind.to_string(),
                server_id: String::new(),
                id,
                title: title.clone(),
                blocked,
            };
        }

        let mut acts: Vec<ContextMenuAction> = Vec::new();
        let push = |acts: &mut Vec<ContextMenuAction>, id: &str, label: &str, danger: bool, sep: bool| {
            acts.push(ContextMenuAction {
                id: SharedString::from(id),
                label: SharedString::from(label),
                danger,
                separator_before: sep,
            });
        };

        if kind == "library" {
            push(&mut acts, "lib.open", "打开此媒体库", false, false);
            if blocked {
                push(&mut acts, "lib.unblock", "取消隐藏此媒体库", false, true);
            } else {
                push(&mut acts, "lib.block", "隐藏此媒体库", true, true);
            }
            if admin {
                push(&mut acts, "lib.scan", "扫描媒体库 (管理员)", false, true);
            }
        } else {
            push(&mut acts, "item.play", "立即播放", false, false);
            push(&mut acts, "item.detail", "查看详情", false, false);
            push(&mut acts, "item.fav", "收藏 / 取消收藏", false, true);
            push(&mut acts, "item.played", "标记为已看", false, false);
            push(&mut acts, "item.unplayed", "标记为未看", false, false);
            if can_dl {
                push(&mut acts, "item.download", "加入离线下载", false, true);
            }
            if kind == "resume" {
                push(&mut acts, "item.hide_resume", "从继续观看移除", false, true);
            }
            if admin {
                push(&mut acts, "item.refresh", "刷新元数据 (管理员)", false, true);
            }
            push(&mut acts, "item.block", "屏蔽此条目", true, true);
        }

        let ui_weak = self.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_ctx_menu_title(title.into());
                ui.set_ctx_menu_x(x);
                ui.set_ctx_menu_y(y);
                ui.set_ctx_menu_actions(ModelRc::from(Rc::new(VecModel::from(acts))));
                ui.set_ctx_menu_open(true);
            }
        });
    }

    /// 唤起跨服聚合页条目右键菜单（携带目标 server_id，支持非当前活跃服与夸克网盘记录）。
    pub fn open_agg_context_menu(
        &self,
        server_id: String,
        id: String,
        title: String,
        is_file_browse: bool,
        x: f32,
        y: f32,
    ) {
        if let Ok(mut t) = self.context_target.write() {
            *t = ContextTarget {
                kind: if is_file_browse {
                    "agg_source".to_string()
                } else {
                    "agg_resume".to_string()
                },
                server_id,
                id,
                title: title.clone(),
                blocked: false,
            };
        }

        let mut acts: Vec<ContextMenuAction> = Vec::new();
        let push = |acts: &mut Vec<ContextMenuAction>, id: &str, label: &str, danger: bool, sep: bool| {
            acts.push(ContextMenuAction {
                id: SharedString::from(id),
                label: SharedString::from(label),
                danger,
                separator_before: sep,
            });
        };

        if is_file_browse {
            push(&mut acts, "agg_src.play", "继续播放", false, false);
            push(&mut acts, "agg_src.select", "多选批量删除", false, true);
            push(&mut acts, "agg_src.played", "标记为已播放", false, false);
            push(&mut acts, "agg_src.delete", "删除此播放记录", true, true);
        } else {
            push(&mut acts, "agg.play", "继续播放", false, false);
            push(&mut acts, "agg.detail", "查看详情", false, false);
            push(&mut acts, "agg.fav", "添加到收藏", false, true);
            push(&mut acts, "agg.select", "多选批量移除", false, true);
            push(&mut acts, "agg.played", "标记为已播放", false, false);
            push(&mut acts, "agg.hide_resume", "从继续观看移除", true, true);
        }

        let ui_weak = self.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_ctx_menu_title(title.into());
                ui.set_ctx_menu_x(x);
                ui.set_ctx_menu_y(y);
                ui.set_ctx_menu_actions(ModelRc::from(Rc::new(VecModel::from(acts))));
                ui.set_ctx_menu_open(true);
            }
        });
    }

    pub fn close_context_menu(&self) {
        let ui_weak = self.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_ctx_menu_open(false);
            }
        });
    }

    pub fn run_context_action(
        &self,
        action_id: &str,
        pc: &Arc<player::PlayerController>,
    ) {
        self.close_context_menu();
        let target = self
            .context_target
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        if target.id.is_empty() {
            return;
        }

        match action_id {
            "agg.play" => {
                favorites::play_aggregate_resume_item(self, pc, target.server_id, target.id);
                return;
            }
            "agg.detail" => {
                favorites::open_aggregate_resume_item(self, target.server_id, target.id);
                return;
            }
            "agg.select" | "agg_src.select" => {
                favorites::enter_aggregate_select_with(self, target.server_id, target.id);
                return;
            }
            "agg.fav" => {
                favorites::run_aggregate_single_action(self, target.server_id, target.id, false, "fav");
                return;
            }
            "agg.played" => {
                favorites::run_aggregate_single_action(self, target.server_id, target.id, false, "mark_played");
                return;
            }
            "agg.hide_resume" => {
                favorites::run_aggregate_single_action(self, target.server_id, target.id, false, "remove");
                return;
            }
            "agg_src.play" => {
                favorites::play_aggregate_source_history(self, pc, target.server_id, target.id);
                return;
            }
            "agg_src.played" => {
                favorites::run_aggregate_single_action(self, target.server_id, target.id, true, "mark_played");
                return;
            }
            "agg_src.delete" => {
                favorites::run_aggregate_single_action(self, target.server_id, target.id, true, "remove");
                return;
            }
            _ => {}
        }

        let Some(sess) = self.current_session() else {
            return;
        };

        match action_id {
            "lib.open" => {
                self.navigate_push("library");
                library::open_view(self, target.id, "DateCreated".into());
            }
            "lib.block" | "lib.unblock" => {
                let block = action_id == "lib.block";
                library::set_library_hidden(self, target.id, target.title, block);
            }
            "lib.scan" => {
                let c = self.clone();
                std::thread::spawn(move || match c.core.emby_scan_libraries(sess.to_args()) {
                    Ok(_) => c.toast("已触发服务器媒体库扫描", false),
                    Err(e) => c.toast(e.advice(), true),
                });
            }
            "item.play" => pc.play_item(self, target.id),
            "item.detail" => {
                let from = self
                    .ui
                    .upgrade()
                    .map(|u| u.get_current_route().to_string())
                    .unwrap_or_else(|| "home".into());
                detail::open(self, target.id, &from);
            }
            "item.fav" => {
                let c = self.clone();
                std::thread::spawn(move || {
                    let cur = c
                        .core
                        .emby_item_detail(sess.to_args_with(json!({
                            "item_id": target.id,
                            "with_children": false,
                        })))
                        .ok()
                        .and_then(|d| d.get("is_favorite").and_then(Value::as_bool))
                        .unwrap_or(false);
                    match c.core.emby_set_favorite(sess.to_args_with(json!({
                        "item_id": target.id,
                        "fav": !cur,
                    }))) {
                        Ok(_) => {
                            c.invalidate_detail_cache(&sess.server, &target.id);
                            c.invalidate_favorites_cache();
                            c.toast(if !cur { "已加入收藏" } else { "已取消收藏" }, false);
                            let c_sync = c.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                let route = c_sync
                                    .ui
                                    .upgrade()
                                    .map(|u| u.get_current_route().to_string())
                                    .unwrap_or_default();
                                if route == "favorites" {
                                    favorites::load_favorites(&c_sync);
                                } else if route == "detail" {
                                    detail::refresh_current_if_open(&c_sync);
                                }
                            });
                        }
                        Err(e) => c.toast(e.advice(), true),
                    }
                });
            }
            "item.played" | "item.unplayed" => {
                let played = action_id == "item.played";
                let c = self.clone();
                std::thread::spawn(move || match c.core.emby_set_played(sess.to_args_with(json!({
                    "item_id": target.id,
                    "played": played,
                }))) {
                    Ok(_) => {
                        c.invalidate_detail_cache(&sess.server, &target.id);
                        c.toast(if played { "已标记为已看" } else { "已标记为未看" }, false);
                        home::refresh_resume_only(&c);
                        let c_sync = c.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            let route = c_sync
                                .ui
                                .upgrade()
                                .map(|u| u.get_current_route().to_string())
                                .unwrap_or_default();
                            if route == "detail" {
                                detail::refresh_current_if_open(&c_sync);
                            } else if route == "favorites" {
                                favorites::load_favorites(&c_sync);
                            }
                        });
                    }
                    Err(e) => c.toast(e.advice(), true),
                });
            }
            "item.hide_resume" => {
                let c = self.clone();
                std::thread::spawn(move || match c.core.emby_hide_resume(sess.to_args_with(json!({
                    "item_id": target.id,
                    "hide": true,
                }))) {
                    Ok(_) => {
                        c.invalidate_detail_cache(&sess.server, &target.id);
                        c.toast("已从继续观看中移除", false);
                        home::refresh_resume_only(&c);
                    }
                    Err(e) => c.toast(e.advice(), true),
                });
            }
            "item.download" => {
                let c = self.clone();
                let poster_url = images::emby_image_url(&sess.server, &target.id, "Primary");
                std::thread::spawn(move || {
                    let detail_opt = c
                        .core
                        .emby_item_detail(sess.to_args_with(json!({
                            "item_id": target.id,
                            "with_children": false,
                        })))
                        .ok();
                    let raw_type = detail_opt
                        .as_ref()
                        .map(|d| str_field(d, "type_"))
                        .unwrap_or_default();
                    if matches!(raw_type.as_str(), "Series" | "Season" | "BoxSet") {
                        c.toast("剧集/合集已跳转到详情页，请在详情页批量勾选下载", false);
                        let c_nav = c.clone();
                        let tid = target.id.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            let from = c_nav
                                .ui
                                .upgrade()
                                .map(|u| u.get_current_route().to_string())
                                .unwrap_or_else(|| "home".into());
                            detail::open(&c_nav, tid, &from);
                        });
                        return;
                    }
                    let eff_type = if raw_type == "Episode" { "Episode" } else { "Movie" };
                    let mut payload = json!({
                        "item_id": target.id,
                        "type_": eff_type,
                        "title": target.title,
                        "container": "mkv",
                        "poster_url": poster_url,
                    });
                    if let Some(ref d) = detail_opt {
                        let sid = str_field(d, "series_id");
                        let sname = str_field(d, "series_name");
                        if !sid.is_empty() {
                            payload["series_id"] = json!(sid);
                            payload["poster_url"] =
                                json!(images::emby_image_url(&sess.server, &sid, "Primary"));
                        }
                        if !sname.is_empty() {
                            payload["series_name"] = json!(sname);
                        }
                        if let Some(sn) = d.get("season_number").and_then(Value::as_i64) {
                            payload["season_number"] = json!(sn);
                        }
                        if let Some(en) = d.get("episode_number").and_then(Value::as_i64) {
                            payload["episode_number"] = json!(en);
                        }
                    }
                    match c.core.download_enqueue(payload) {
                        Ok(_) => c.toast("已加入离线下载队列", false),
                        Err(e) => c.toast(e.advice(), true),
                    }
                });
            }
            "item.refresh" => {
                let c = self.clone();
                std::thread::spawn(move || match c.core.emby_refresh_item(sess.to_args_with(json!({
                    "item_id": target.id,
                    "full": true,
                }))) {
                    Ok(_) => c.toast("已提交元数据刷新任务", false),
                    Err(e) => c.toast(e.advice(), true),
                });
            }
            "item.block" => {
                let c = self.clone();
                std::thread::spawn(move || match c.core.emby_set_blocked(json!({
                    "id": target.id,
                    "name": target.title,
                    "blocked": true,
                })) {
                    Ok(_) => {
                        c.invalidate_home_views_cache();
                        c.invalidate_detail_cache(&sess.server, &target.id);
                        c.toast("已屏蔽该条目，可在「设置 → 已屏蔽的内容」解除", false);
                        home::load_force(&c);
                    }
                    Err(e) => c.toast(e.advice(), true),
                });
            }
            _ => {}
        }
    }
}

/// 线程安全的卡片传输结构(`slint::Image` 不可跨线程发送,只能在 UI 线程转换)。
#[derive(Clone, Default)]
pub struct MediaCardDto {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub year: String,
    pub rating: String,
    pub bitrate: String,
    pub badge: String,
    pub remaining: String,
    pub progress: f32,
    pub played: bool,
    pub unplayed_count: i32,
    pub poster_url: String,
}

impl MediaCardDto {
    pub fn into_slint(self) -> MediaItemData {
        MediaItemData {
            id: SharedString::from(self.id),
            title: SharedString::from(self.title),
            subtitle: SharedString::from(self.subtitle),
            year: SharedString::from(self.year),
            rating: SharedString::from(self.rating),
            bitrate: SharedString::from(self.bitrate),
            badge: SharedString::from(self.badge),
            remaining: SharedString::from(self.remaining),
            progress: self.progress,
            played: self.played,
            unplayed_count: self.unplayed_count,
            poster_url: SharedString::from(self.poster_url),
            poster: Image::default(),
            has_poster: false,
        }
    }
}

pub fn str_field(v: &Value, k: &str) -> String {
    v.get(k)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// 读取可能是字符串或整数的 ID 字段（例如 `tmdb_id`）。
pub fn id_field(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

pub fn fmt_clock(secs: f64) -> String {
    let total = secs.max(0.0) as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

#[derive(Clone, Debug)]
pub struct ExternalRatingDto {
    pub source: String,
    pub text: String,
}

fn ratings_mem_cache() -> &'static RwLock<HashMap<String, Vec<ExternalRatingDto>>> {
    static CACHE: OnceLock<RwLock<HashMap<String, Vec<ExternalRatingDto>>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

pub fn clear_external_ratings_cache() {
    if let Ok(mut g) = ratings_mem_cache().write() {
        g.clear();
    }
}

fn ratings_cache_key(server: &str, media_type: &str, tmdb_id: &str, imdb_id: &str) -> String {
    let tid = tmdb_id.trim();
    let iid = imdb_id.trim();
    if tid.is_empty() && iid.is_empty() {
        String::new()
    } else {
        format!("{}|{media_type}|{tid}|{iid}", server.trim().trim_end_matches('/'))
    }
}

pub fn try_cached_external_ratings(
    server: &str,
    media_type: &str,
    tmdb_id: &str,
    imdb_id: &str,
) -> Option<Vec<ExternalRatingDto>> {
    let key = ratings_cache_key(server, media_type, tmdb_id, imdb_id);
    if key.is_empty() {
        return Some(Vec::new());
    }
    ratings_mem_cache().read().ok()?.get(&key).cloned()
}

fn parse_external_ratings_value(v: &Value) -> Vec<ExternalRatingDto> {
    let arr = v
        .get("ratings")
        .and_then(Value::as_array)
        .or_else(|| v.as_array());
    arr.map(|items| {
        items
            .iter()
            .filter_map(|it| {
                let source = str_field(it, "source");
                let text = str_field(it, "text");
                if source.is_empty() || text.is_empty() {
                    None
                } else {
                    Some(ExternalRatingDto { source, text })
                }
            })
            .collect::<Vec<_>>()
    })
    .unwrap_or_default()
}

pub fn fetch_external_ratings_cached(
    core: &CoreClient,
    server: &str,
    media_type: &str,
    tmdb_id: &str,
    imdb_id: &str,
) -> Vec<ExternalRatingDto> {
    let key = ratings_cache_key(server, media_type, tmdb_id, imdb_id);
    if key.is_empty() {
        return Vec::new();
    }
    if let Ok(g) = ratings_mem_cache().read() {
        if let Some(hit) = g.get(&key) {
            return hit.clone();
        }
    }
    let mut args = serde_json::Map::new();
    let srv = server.trim();
    if !srv.is_empty() {
        args.insert("server".into(), json!(srv));
    }
    args.insert("media_type".into(), json!(media_type));
    if !tmdb_id.trim().is_empty() {
        args.insert("tmdb_id".into(), json!(tmdb_id.trim()));
    }
    if !imdb_id.trim().is_empty() {
        args.insert("imdb_id".into(), json!(imdb_id.trim()));
    }
    let list = core
        .call("emby.ratings", Value::Object(args))
        .ok()
        .map(|v| parse_external_ratings_value(&v))
        .unwrap_or_default();
    if let Ok(mut g) = ratings_mem_cache().write() {
        if g.len() > 256 {
            g.clear();
        }
        g.insert(key, list.clone());
    }
    list
}

pub fn to_slint_ratings(list: &[ExternalRatingDto]) -> ModelRc<ExternalRatingData> {
    let rows: Vec<ExternalRatingData> = list
        .iter()
        .map(|r| ExternalRatingData {
            source: SharedString::from(r.source.as_str()),
            text: SharedString::from(r.text.as_str()),
        })
        .collect();
    ModelRc::from(Rc::new(VecModel::from(rows)))
}

pub fn media_item_from_json(v: &Value, server: &str, landscape: bool) -> (MediaCardDto, String) {
    let id = str_field(v, "id");
    let raw_name = {
        let n = str_field(v, "name");
        if n.is_empty() {
            str_field(v, "title")
        } else {
            n
        }
    };
    let series = str_field(v, "series_name");
    let year = v
        .get("year")
        .and_then(Value::as_i64)
        .map(|y| y.to_string())
        .unwrap_or_default();
    let season_no = v.get("season_no").and_then(Value::as_i64);
    let ep_no = v.get("episode_no").and_then(Value::as_i64);
    let badge = match (season_no, ep_no) {
        (Some(s), Some(e)) => format!("S{s}E{e}"),
        (None, Some(e)) => format!("E{e}"),
        _ => String::new(),
    };

    let (title, subtitle) = if !series.is_empty() && !badge.is_empty() {
        (format!("{series} · {badge}"), raw_name)
    } else if !series.is_empty() {
        (series, raw_name)
    } else {
        (raw_name, year.clone())
    };

    let item_type = str_field(v, "type_");
    let rating = v
        .get("rating")
        .and_then(Value::as_f64)
        .filter(|r| *r > 0.0)
        .map(|r| format!("{r:.1}"))
        .unwrap_or_default();
    let bitrate = v
        .get("bitrate")
        .and_then(Value::as_i64)
        .filter(|b| *b > 0)
        .map(|b| {
            if b >= 1_000_000 {
                format!("{:.1} Mbps", b as f64 / 1_000_000.0)
            } else {
                format!("{} kbps", (b / 1_000).max(1))
            }
        })
        .unwrap_or_default();

    let played = v.get("played").and_then(Value::as_bool).unwrap_or(false);
    let unplayed_count = v
        .get("unplayed_item_count")
        .and_then(Value::as_i64)
        .unwrap_or(0) as i32;

    let runtime = v.get("runtime_secs").and_then(Value::as_f64).unwrap_or(0.0);
    let resume = v.get("resume_secs").and_then(Value::as_f64).unwrap_or(0.0);
    let progress = if runtime > 0.0 && resume > 0.0 {
        (resume / runtime).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let remaining = if runtime > 0.0 && resume > 5.0 {
        if landscape {
            format!("{} / {}", fmt_clock(resume), fmt_clock(runtime))
        } else if runtime > resume {
            let left_min = ((runtime - resume) / 60.0).ceil() as i64;
            if left_min > 0 {
                format!("剩 {left_min} 分钟")
            } else {
                String::new()
            }
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    let direct_poster = str_field(v, "poster_url");
    let series_id = str_field(v, "series_id");
    let has_primary = v
        .get("has_primary")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let img_url = if !direct_poster.is_empty() {
        direct_poster
    } else if landscape && item_type == "Episode" && !series_id.is_empty() {
        images::emby_image_url(server, &series_id, "Backdrop")
    } else if landscape && item_type != "Episode" {
        images::emby_image_url(server, &id, "Backdrop")
    } else if has_primary && !server.is_empty() && !id.is_empty() {
        images::emby_image_url(server, &id, "Primary")
    } else {
        String::new()
    };

    let dto = MediaCardDto {
        id,
        title,
        subtitle,
        year,
        rating,
        bitrate,
        badge,
        remaining,
        progress,
        played,
        unplayed_count,
        poster_url: img_url.clone(),
    };
    (dto, img_url)
}

pub fn json_array_to_media_items(
    v: &Value,
    server: &str,
    landscape: bool,
) -> (Vec<MediaCardDto>, Vec<(usize, String)>) {
    let arr = v
        .as_array()
        .or_else(|| v.get("items").and_then(Value::as_array));
    let Some(list) = arr else {
        return (Vec::new(), Vec::new());
    };
    let mut items = Vec::with_capacity(list.len());
    let mut urls = Vec::with_capacity(list.len());
    for (idx, raw) in list.iter().enumerate() {
        let (dto, url) = media_item_from_json(raw, server, landscape);
        items.push(dto);
        if !url.is_empty() {
            urls.push((idx, url));
        }
    }
    (items, urls)
}

/// 分页拉满某季/某剧的全部剧集(解决超过 40/100 集的长番/长综艺被截断的问题)。
pub fn fetch_all_season_episodes(ctx: &AppCtx, sess: &Session, parent_id: &str) -> Vec<Value> {
    const PAGE_SIZE: usize = 80;
    const MAX_EPS: usize = 2000;
    let mut all: Vec<Value> = Vec::new();
    let mut start: usize = 0;

    while all.len() < MAX_EPS {
        let Ok(v) = ctx.core.emby_season_episodes(sess.to_args_with(json!({
            "parent_id": parent_id,
            "start_index": start,
            "limit": PAGE_SIZE,
        }))) else {
            break;
        };
        let total = v.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
        let items = v
            .as_array()
            .or_else(|| v.get("items").and_then(Value::as_array));
        let Some(arr) = items else {
            break;
        };
        if arr.is_empty() {
            break;
        }
        let fetched = arr.len();
        all.extend(arr.iter().cloned());
        start += fetched;
        if (total > 0 && all.len() >= total) || fetched < PAGE_SIZE {
            break;
        }
    }
    all
}

pub fn to_slint_model(dtos: Vec<MediaCardDto>) -> ModelRc<MediaItemData> {
    let items: Vec<MediaItemData> = dtos.into_iter().map(MediaCardDto::into_slint).collect();
    ModelRc::from(Rc::new(VecModel::from(items)))
}

/// 在后台线程中按 URL 预查内存已解码缓存（支持精确/高档位直接复用，以及低档位零闪烁预览）：
/// 返回 `(可直接首帧渲染的行数据, 仍需入队拉取/升级清晰度的 URL 列表)`。
pub fn split_prefilled_posters(
    items: Vec<MediaCardDto>,
    urls: Vec<(usize, String)>,
    max_height: u32,
) -> (Vec<(MediaCardDto, Option<images::DecodedImage>)>, Vec<(usize, String)>) {
    let url_map: HashMap<usize, String> = urls.into_iter().collect();
    let mut rows = Vec::with_capacity(items.len());
    let mut missing = Vec::new();
    for (idx, mut dto) in items.into_iter().enumerate() {
        let cached = if let Some(u) = url_map.get(&idx) {
            if dto.poster_url.is_empty() {
                dto.poster_url = u.clone();
            }
            match images::try_cached_best(u, max_height) {
                Some(images::CachedMatch::Exact(dec)) => Some(dec),
                Some(images::CachedMatch::Preview(dec)) => {
                    // 先用已有小图零闪烁上屏，再后台升级目标分辨率
                    missing.push((idx, u.clone()));
                    Some(dec)
                }
                None => {
                    missing.push((idx, u.clone()));
                    None
                }
            }
        } else {
            None
        };
        rows.push((dto, cached));
    }
    (rows, missing)
}

/// 在 UI 主线程将预填数据直接装配为 `ModelRc<MediaItemData>`（命中缓存的卡片首帧即有图，零闪烁）。
pub fn build_prefilled_model(
    rows: Vec<(MediaCardDto, Option<images::DecodedImage>)>,
) -> ModelRc<MediaItemData> {
    let slint_rows: Vec<MediaItemData> = rows
        .into_iter()
        .map(|(dto, dec)| {
            let mut row = dto.into_slint();
            if let Some(d) = dec {
                row.poster = d.to_slint();
                row.has_poster = true;
            }
            row
        })
        .collect();
    ModelRc::from(Rc::new(VecModel::from(slint_rows)))
}

pub fn patch_model_poster_scoped<F>(
    ui_weak: slint::Weak<MainWindow>,
    scope: images::Scope,
    priority: images::Priority,
    urls: Vec<(usize, String)>,
    core: &CoreClient,
    max_height: u32,
    get_model: F,
) where
    F: Fn(&MainWindow) -> ModelRc<MediaItemData> + Send + Sync + 'static,
{
    let getter = Arc::new(get_model);
    let expected_gen = images::current_generation(scope);
    // 同帧合批队列：快通道并发命中磁盘缓存时，把同帧到达的多张封面合并在一次 UI 事件循环回调里批量写入 VecModel，
    // 避免滚屏翻页瞬间连续唤醒 48 次事件循环打断 180Hz 帧节奏；慢速单张回源仍保持 0ms 零延迟上屏。
    let pending: Arc<std::sync::Mutex<(Vec<(usize, images::DecodedImage)>, bool)>> =
        Arc::new(std::sync::Mutex::new((Vec::new(), false)));
    images::batch_load_for_indices_scoped(
        core,
        scope,
        priority,
        urls,
        max_height,
        move |idx, decoded| {
            let need_schedule = {
                let Ok(mut guard) = pending.lock() else {
                    return;
                };
                guard.0.push((idx, decoded));
                if !guard.1 {
                    guard.1 = true;
                    true
                } else {
                    false
                }
            };
            if !need_schedule {
                return;
            }
            let ui_weak = ui_weak.clone();
            let getter = Arc::clone(&getter);
            let pending_flush = Arc::clone(&pending);
            let _ = slint::invoke_from_event_loop(move || {
                let batch = {
                    let Ok(mut guard) = pending_flush.lock() else {
                        return;
                    };
                    guard.1 = false;
                    std::mem::take(&mut guard.0)
                };
                if batch.is_empty() || images::current_generation(scope) != expected_gen {
                    return;
                }
                let Some(ui) = ui_weak.upgrade() else {
                    return;
                };
                let model = getter(&ui);
                let Some(vec_model) = model.as_any().downcast_ref::<VecModel<MediaItemData>>()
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

#[allow(dead_code)]
pub fn patch_model_poster<F>(
    ui_weak: slint::Weak<MainWindow>,
    urls: Vec<(usize, String)>,
    core: &CoreClient,
    max_height: u32,
    get_model: F,
) where
    F: Fn(&MainWindow) -> ModelRc<MediaItemData> + Send + Sync + 'static,
{
    patch_model_poster_scoped(
        ui_weak,
        images::Scope::Global,
        images::Priority::Primary,
        urls,
        core,
        max_height,
        get_model,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mdblist_ratings_object_and_array() {
        let obj = json!({
            "ratings": [
                {"source": "imdb", "label": "IMDb", "value": 8.3, "text": "8.3"},
                {"source": "tomatoes", "label": "烂番茄", "value": 87, "text": "87%"}
            ]
        });
        let parsed = parse_external_ratings_value(&obj);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].source, "imdb");
        assert_eq!(parsed[0].text, "8.3");
        assert_eq!(parsed[1].source, "tomatoes");
        assert_eq!(parsed[1].text, "87%");

        let bare = json!([
            {"source": "trakt", "text": "8.0"}
        ]);
        let parsed2 = parse_external_ratings_value(&bare);
        assert_eq!(parsed2.len(), 1);
        assert_eq!(parsed2[0].source, "trakt");
    }

    #[test]
    fn clear_media_model_posters_preserves_poster_url_for_restore() {
        let url = "https://example.test/emby/Items/42/Images/Primary".to_string();
        let dto = MediaCardDto {
            id: "42".into(),
            title: "Test Movie".into(),
            ..Default::default()
        };
        let (prefilled, _) = split_prefilled_posters(vec![dto], vec![(0, url.clone())], 450);
        let model = build_prefilled_model(prefilled);
        let vm = model
            .as_any()
            .downcast_ref::<VecModel<MediaItemData>>()
            .expect("VecModel");
        let mut row = vm.row_data(0).unwrap();
        assert_eq!(row.poster_url.as_str(), url);
        row.has_poster = true;
        vm.set_row_data(0, row);

        clear_media_model_posters(&model);

        let cleared = vm.row_data(0).unwrap();
        assert!(!cleared.has_poster);
        assert_eq!(cleared.poster_url.as_str(), url);
    }
}
