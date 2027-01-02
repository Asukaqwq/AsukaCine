//! 弹幕语料管理、合并去重、1920x1080 统一分轨排版与热力图计算（对齐 danmaku.go / danmaku_feed.go / danmakustyle.go）。

use std::sync::{Mutex, OnceLock, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use lp_bus::{Args, BusError, E_INTERNAL, E_INVALID};
use lp_config::Prefs;

const DANMAKU_RES_X: f64 = 1920.0;
const DANMAKU_RES_Y: f64 = 1080.0;
const LANE_HEIGHT: f64 = 54.0;
const ROLL_SECONDS: f64 = 8.0;
const FIX_SECONDS: f64 = 5.0;

#[derive(Debug, Clone, Default)]
pub struct DanmakuItem {
    pub time: f64,
    pub mode: i32,
    pub color: u32,
    pub text: String,
    pub count: i32,
    pub lane: i32,
    pub w: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct DmStyle {
    pub area: f64,
    pub scale: f64,
    pub opacity: f64,
    pub speed: f64,
    pub top_lines: i32,
    pub bottom_lines: i32,
    pub merge: bool,
    pub bold: bool,
}

impl DmStyle {
    fn from_prefs(p: &Prefs) -> Self {
        Self {
            area: p.danmaku_area,
            scale: p.danmaku_scale,
            opacity: p.danmaku_opacity,
            speed: p.danmaku_speed,
            top_lines: p.danmaku_top_lines,
            bottom_lines: p.danmaku_bottom_lines,
            merge: p.danmaku_merge,
            bold: p.danmaku_bold,
        }
    }
}

struct StyleStore {
    style: DmStyle,
    raw: Vec<DanmakuItem>,
}

static STY: OnceLock<RwLock<StyleStore>> = OnceLock::new();
static DM_ITEMS: OnceLock<Mutex<Vec<DanmakuItem>>> = OnceLock::new();

fn sty_lock() -> &'static RwLock<StyleStore> {
    STY.get_or_init(|| {
        RwLock::new(StyleStore {
            style: DmStyle::from_prefs(&Prefs::default()),
            raw: Vec::new(),
        })
    })
}

fn items_lock() -> &'static Mutex<Vec<DanmakuItem>> {
    DM_ITEMS.get_or_init(|| Mutex::new(Vec::new()))
}

pub fn clear_danmaku() {
    sty_lock()
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .raw
        .clear();
    items_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

pub fn load_danmaku_style() {
    let p = lp_config::current_prefs();
    sty_lock()
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .style = DmStyle::from_prefs(&p);
    relayout();
}

fn ensure_sorted_by_time(items: &mut [DanmakuItem]) {
    if items.windows(2).any(|w| w[0].time > w[1].time) {
        items.sort_by(|a, b| a.time.total_cmp(&b.time));
    }
}

fn relayout() {
    let (style, src) = {
        let g = sty_lock().read().unwrap_or_else(|e| e.into_inner());
        (g.style, g.raw.clone())
    };
    let merged = if style.merge {
        merge_same_owned(src, 10.0)
    } else {
        src
    };
    let laid = layout_owned(merged, style);
    *items_lock().lock().unwrap_or_else(|e| e.into_inner()) = laid;
}

pub fn merge_same(input: &[DanmakuItem], window: f64) -> Vec<DanmakuItem> {
    merge_same_owned(input.to_vec(), window)
}

fn merge_same_owned(mut sorted: Vec<DanmakuItem>, window: f64) -> Vec<DanmakuItem> {
    ensure_sorted_by_time(&mut sorted);
    let n_total = sorted.len();
    let mut used = vec![false; n_total];
    let mut out = Vec::with_capacity(n_total);
    for i in 0..n_total {
        if used[i] {
            continue;
        }
        let mut n = 1;
        for j in (i + 1)..n_total {
            if used[j] {
                continue;
            }
            if sorted[j].time - sorted[i].time > window {
                break;
            }
            if sorted[j].text == sorted[i].text && sorted[j].mode == sorted[i].mode {
                n += 1;
                used[j] = true;
            }
        }
        let mut c = std::mem::take(&mut sorted[i]);
        c.count = n;
        out.push(c);
    }
    out
}

fn text_width(text: &str, scale: f64) -> f64 {
    let w: f64 = text
        .chars()
        .map(|ch| if (ch as u32) < 0x2E80 { 13.0 } else { 26.0 })
        .sum();
    w * scale
}

fn pick_lane(free: &[f64], now: f64) -> Option<usize> {
    free.iter().position(|&f| now >= f)
}

pub fn layout(input: &[DanmakuItem], s: DmStyle) -> Vec<DanmakuItem> {
    layout_owned(input.to_vec(), s)
}

fn layout_owned(mut items: Vec<DanmakuItem>, s: DmStyle) -> Vec<DanmakuItem> {
    ensure_sorted_by_time(&mut items);

    let lane_h = LANE_HEIGHT * s.scale.max(0.1);
    let roll = ROLL_SECONDS / s.speed.max(0.1);
    let roll_lanes = ((DANMAKU_RES_Y * s.area / lane_h) as usize).max(1);
    let mut roll_free = vec![f64::NEG_INFINITY; roll_lanes];
    let mut top_free = vec![f64::NEG_INFINITY; s.top_lines.max(0) as usize];
    let mut bot_free = vec![f64::NEG_INFINITY; s.bottom_lines.max(0) as usize];

    let mut out = Vec::with_capacity(items.len());
    for mut d in items {
        if d.count > 1 {
            d.text = format!("{} ×{}", d.text, d.count);
        }
        d.w = text_width(&d.text, s.scale);
        let lane = match d.mode {
            1 => {
                if let Some(l) = pick_lane(&roll_free, d.time) {
                    roll_free[l] = d.time + d.w / (DANMAKU_RES_X + d.w) * roll;
                    Some(l)
                } else {
                    None
                }
            }
            5 => {
                if let Some(l) = pick_lane(&top_free, d.time) {
                    top_free[l] = d.time + FIX_SECONDS;
                    Some(l)
                } else {
                    None
                }
            }
            4 => {
                if let Some(l) = pick_lane(&bot_free, d.time) {
                    bot_free[l] = d.time + FIX_SECONDS;
                    Some(l)
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(l) = lane {
            d.lane = l as i32;
            out.push(d);
        }
    }
    out
}

pub fn danmaku_heatmap(buckets: usize, mut duration: f64) -> Vec<f64> {
    let buckets = if buckets == 0 { 120 } else { buckets };
    let src = sty_lock()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .raw
        .clone();
    let mut out = vec![0.0; buckets];
    if src.is_empty() {
        return out;
    }
    if duration <= 0.0 {
        for d in &src {
            if d.time > duration {
                duration = d.time;
            }
        }
    }
    if duration <= 0.0 {
        return out;
    }
    let mut peak = 0.0f64;
    for d in &src {
        let i = ((d.time / duration) * buckets as f64) as isize;
        if i >= 0 && (i as usize) < buckets {
            out[i as usize] += 1.0;
            if out[i as usize] > peak {
                peak = out[i as usize];
            }
        }
    }
    if peak > 0.0 {
        for v in &mut out {
            *v /= peak;
        }
    }
    out
}

#[derive(Deserialize)]
struct FeedComment {
    #[serde(default)]
    time: f64,
    #[serde(default)]
    text: String,
    #[serde(default)]
    mode: i32,
    #[serde(default)]
    color: i64,
}

#[derive(Serialize)]
struct DanmakuLayoutItem {
    t: f64,
    m: i32,
    l: i32,
    w: f64,
    c: u32,
    u: String,
}

#[derive(Serialize)]
struct DanmakuStyleReply {
    area: f64,
    scale: f64,
    opacity: f64,
    speed: f64,
    top_lines: i32,
    bottom_lines: i32,
    merge: bool,
    bold: bool,
    heatmap: bool,
    enabled: bool,
}

fn style_reply(p: &Prefs) -> DanmakuStyleReply {
    DanmakuStyleReply {
        area: p.danmaku_area,
        scale: p.danmaku_scale,
        opacity: p.danmaku_opacity,
        speed: p.danmaku_speed,
        top_lines: p.danmaku_top_lines,
        bottom_lines: p.danmaku_bottom_lines,
        merge: p.danmaku_merge,
        bold: p.danmaku_bold,
        heatmap: p.danmaku_heatmap,
        enabled: p.danmaku_enabled,
    }
}

fn num_arg(a: &Args, k: &str) -> Option<f64> {
    a.get(k)
        .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|n| n as f64)))
}

pub fn register_danmaku_commands() {
    lp_bus::register("player.danmakuSet", |_ctx, _seq, a| {
        let Some(raw) = a.get("items") else {
            return Err(BusError::new(E_INVALID, "缺少 items"));
        };
        let list: Vec<FeedComment> = serde_json::from_value(raw.clone())
            .map_err(|_| BusError::new(E_INVALID, "items 不是弹幕列表"))?;
        let mut items = Vec::with_capacity(list.len());
        for c in list {
            if c.text.is_empty() {
                continue;
            }
            let mode = if c.mode == 4 || c.mode == 5 { c.mode } else { 1 };
            items.push(DanmakuItem {
                time: c.time,
                mode,
                color: (c.color as u32) & 0x00FF_FFFF,
                text: c.text,
                count: 1,
                lane: 0,
                w: 0.0,
            });
        }
        items.sort_by(|a, b| a.time.total_cmp(&b.time));
        let n = items.len();
        sty_lock()
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .raw = items;
        relayout();
        lp_bus::logf("info", &format!("弹幕语料已更新:{n} 条"));
        Ok(json!({"count": n}))
    });

    lp_bus::register("player.setDanmakuEnabled", |_ctx, _seq, a| {
        let Some(on) = a.get("enabled").and_then(Value::as_bool) else {
            return Err(BusError::new(E_INVALID, "缺少 enabled"));
        };
        lp_config::update_prefs(false, |p| {
            p.danmaku_enabled = on;
        })
        .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))?;
        Ok(json!({"enabled": on}))
    });

    lp_bus::register("player.getDanmakuStyle", |_ctx, _seq, _a| {
        Ok(serde_json::to_value(style_reply(&lp_config::current().prefs_of()))
            .unwrap_or(Value::Null))
    });

    lp_bus::register("player.setDanmakuStyle", |_ctx, _seq, a| {
        let (clamped, need_relayout) = lp_config::update_prefs(false, |p| {
            let mut need_relayout = false;
            if let Some(v) = num_arg(&a, "area") {
                if v != p.danmaku_area {
                    p.danmaku_area = v;
                    need_relayout = true;
                }
            }
            if let Some(v) = num_arg(&a, "scale") {
                if v != p.danmaku_scale {
                    p.danmaku_scale = v;
                    need_relayout = true;
                }
            }
            if let Some(v) = num_arg(&a, "opacity") {
                p.danmaku_opacity = v;
            }
            if let Some(v) = num_arg(&a, "speed") {
                if v != p.danmaku_speed {
                    p.danmaku_speed = v;
                    need_relayout = true;
                }
            }
            if let Some(v) = num_arg(&a, "top_lines") {
                if v as i32 != p.danmaku_top_lines {
                    p.danmaku_top_lines = v as i32;
                    need_relayout = true;
                }
            }
            if let Some(v) = num_arg(&a, "bottom_lines") {
                if v as i32 != p.danmaku_bottom_lines {
                    p.danmaku_bottom_lines = v as i32;
                    need_relayout = true;
                }
            }
            if let Some(v) = a.get("merge").and_then(Value::as_bool) {
                if v != p.danmaku_merge {
                    p.danmaku_merge = v;
                    need_relayout = true;
                }
            }
            if let Some(v) = a.get("bold").and_then(Value::as_bool) {
                p.danmaku_bold = v;
            }
            if let Some(v) = a.get("heatmap").and_then(Value::as_bool) {
                p.danmaku_heatmap = v;
            }
            (p.clone().clamped(), need_relayout)
        })
        .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))?;
        if need_relayout {
            load_danmaku_style();
        } else {
            sty_lock()
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .style = DmStyle::from_prefs(&clamped);
        }
        Ok(serde_json::to_value(style_reply(&clamped)).unwrap_or(Value::Null))
    });

    lp_bus::register("player.danmakuLayout", |_ctx, _seq, _a| {
        let s = sty_lock().read().unwrap_or_else(|e| e.into_inner()).style;
        let items = items_lock().lock().unwrap_or_else(|e| e.into_inner()).clone();
        let out: Vec<DanmakuLayoutItem> = items
            .into_iter()
            .map(|d| DanmakuLayoutItem {
                t: d.time,
                m: d.mode,
                l: d.lane,
                w: d.w,
                c: d.color,
                u: d.text,
            })
            .collect();
        Ok(json!({
            "res_x": DANMAKU_RES_X,
            "res_y": DANMAKU_RES_Y,
            "lane_height": LANE_HEIGHT * s.scale,
            "roll_seconds": ROLL_SECONDS / s.speed.max(0.1),
            "fix_seconds": FIX_SECONDS,
            "font_size": 40.0 * s.scale,
            "opacity": s.opacity,
            "bold": s.bold,
            "items": out,
        }))
    });

    lp_bus::register("player.danmakuHeatmap", |_ctx, _seq, a| {
        let buckets = num_arg(&a, "buckets")
            .filter(|&v| v > 0.0)
            .map(|v| v as usize)
            .unwrap_or(120);
        let dur = num_arg(&a, "duration").unwrap_or(0.0);
        Ok(json!(danmaku_heatmap(buckets, dur)))
    });
}
