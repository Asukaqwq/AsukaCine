use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use image::GenericImageView;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

use super::CoreClient;

const RUNGS: &[u32] = &[120, 180, 240, 330, 450, 600, 800, 1080, 1440, 1920];
/// 当前显示器 DPI 缩放倍率 × 100（默认 125%，窗口就绪后由 main.rs 写入真实 scale_factor）。
static DISPLAY_SCALE_X100: AtomicU32 = AtomicU32::new(125);

pub fn set_display_scale(scale: f32) {
    if scale.is_finite() && scale >= 0.75 && scale <= 4.0 {
        DISPLAY_SCALE_X100.store((scale * 100.0).round() as u32, AtomicOrdering::Relaxed);
    }
}

fn display_scale() -> f32 {
    (DISPLAY_SCALE_X100.load(AtomicOrdering::Relaxed) as f32 / 100.0).clamp(1.0, 3.0)
}
const CACHE_MAX: usize = 480;
/// 内存已解码 RGBA 纹理总字节上限（112 MB），配合核心层 32 MB L1 缓冲与切后台释放控峰值内存。
const CACHE_MAX_BYTES: usize = 112 * 1024 * 1024;
/// 单张原始图片 HTTP 响应体硬上限（32 MiB），防止上游异常巨图或畸形 chunk 头触发 OOM/abort。
const MAX_IMAGE_BODY_BYTES: usize = 32 * 1024 * 1024;
const IMAGE_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const NEG_CACHE_TTL: Duration = Duration::from_secs(300);

/// 固定并发工作线程数：既保证前面先加载完再加载后面、快速铺满首屏封面，又避免无上限爆发触发服务端风控。
const WORKER_COUNT: usize = 8;
/// 本地 L1/L2 缓存快通道并发数：只读本地 127.0.0.1 缓存（cache_only=1），零节流并行解码秒出图，不与回源队列互相阻塞。
const CACHE_PROBE_WORKERS: usize = 6;
/// 单次未命中缓存回源的最小起始错峰间隔（命中缓存 0 延迟），防止 8 个 worker 同毫秒齐射。
const DEFAULT_MIN_MISS_INTERVAL: Duration = Duration::from_millis(20);
/// 连续大批量未命中回源时，每批轻微停顿一下避免吃风控（遇 429 另有自动冷却窗口兜底）。
const DEFAULT_BATCH_SIZE: usize = 24;
const DEFAULT_BATCH_PAUSE: Duration = Duration::from_millis(80);

/// 内存解码缓存查询结果：区分「可直接复用无需请求」与「先用小图零闪烁预览，后台静默升级高清」。
#[derive(Clone)]
pub enum CachedMatch {
    Exact(DecodedImage),
    Preview(DecodedImage),
}

impl CachedMatch {
    pub fn into_image(self) -> DecodedImage {
        match self {
            Self::Exact(img) | Self::Preview(img) => img,
        }
    }

    pub fn is_exact(&self) -> bool {
        matches!(self, Self::Exact(_))
    }
}

/// 图片加载优先级：数值越小越先加载；同优先级严格按入队序号先进先出（从前到后）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Priority {
    Hero = 0,
    Primary = 1,
    Normal = 2,
    Low = 3,
}

/// 页面作用域：用于切换页面时暂停非当前页的排队请求，以及重刷页面时取消上一批陈旧队列。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    Home,
    Library,
    Detail,
    Favorites,
    Search,
    Global,
}

impl Scope {
    pub fn from_route(route: &str) -> Option<Self> {
        match route {
            "home" => Some(Self::Home),
            "library" => Some(Self::Library),
            "detail" => Some(Self::Detail),
            "discover" | "favorites" | "calendar" | "aggregate" => Some(Self::Favorites),
            "search" => Some(Self::Search),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CoverToneColors {
    pub dark_top: slint::Color,
    pub dark_mid: slint::Color,
    pub light_top: slint::Color,
    pub light_mid: slint::Color,
}

impl Default for CoverToneColors {
    fn default() -> Self {
        Self {
            dark_top: slint::Color::from_rgb_u8(20, 20, 24),
            dark_mid: slint::Color::from_rgb_u8(15, 15, 18),
            light_top: slint::Color::from_rgb_u8(240, 240, 244),
            light_mid: slint::Color::from_rgb_u8(245, 245, 247),
        }
    }
}

#[derive(Clone)]
pub struct DecodedImage {
    buf: SharedPixelBuffer<Rgba8Pixel>,
}

impl DecodedImage {
    pub fn byte_len(&self) -> usize {
        (self.buf.width() as usize)
            .saturating_mul(self.buf.height() as usize)
            .saturating_mul(4)
    }

    pub fn to_slint(&self) -> Image {
        Image::from_rgba8(self.buf.clone())
    }

    /// 提取封面主色调并返回适配深/浅双主题的沉浸背景色组。
    /// 采用 12 色相桶圆周加权算法（与 Android Tone.kt 一致），避免红蓝/橙青等多彩海报在 RGB 空间平均成浑浊灰，
    /// 再将主色明度/饱和度收敛至影院沉浸区间并与中性炭黑 / 宣纸画廊底色融色。
    pub fn dominant_tone_colors(&self) -> CoverToneColors {
        let w = self.buf.width() as usize;
        let h = self.buf.height() as usize;
        let fallback = CoverToneColors::default();
        if w == 0 || h == 0 {
            return fallback;
        }

        let step_x = (w / 32).max(1);
        let step_y = (h / 24).max(1);
        let pixels = self.buf.as_slice();

        const BINS: usize = 12;
        let mut bw = [0.0_f64; BINS];
        let mut sin_h = [0.0_f64; BINS];
        let mut cos_h = [0.0_f64; BINS];
        let mut sum_s = [0.0_f64; BINS];
        let mut sum_v = [0.0_f64; BINS];
        let mut used = 0usize;
        let mut total = 0usize;

        let mut y = 0usize;
        while y < h {
            let row_off = y * w;
            let mut x = 0usize;
            while x < w {
                total += 1;
                let p = pixels[row_off + x];
                let rf = p.r as f64 / 255.0;
                let gf = p.g as f64 / 255.0;
                let bf = p.b as f64 / 255.0;
                let mx = rf.max(gf).max(bf);
                let mn = rf.min(gf).min(bf);
                let d = mx - mn;
                let sat = if mx <= 1e-6 { 0.0 } else { d / mx };
                let val = mx;

                if val >= 0.12 && sat >= 0.18 && d >= 1e-6 {
                    let hue = if (mx - rf).abs() < 1e-9 {
                        (60.0 * ((gf - bf) / d) + 360.0) % 360.0
                    } else if (mx - gf).abs() < 1e-9 {
                        60.0 * ((bf - rf) / d) + 120.0
                    } else {
                        60.0 * ((rf - gf) / d) + 240.0
                    };
                    let bin = ((hue / 360.0) * (BINS as f64))
                        .floor()
                        .clamp(0.0, (BINS - 1) as f64) as usize;
                    let weight = sat * val;
                    let rad = hue * (std::f64::consts::PI / 180.0);
                    bw[bin] += weight;
                    sin_h[bin] += rad.sin() * weight;
                    cos_h[bin] += rad.cos() * weight;
                    sum_s[bin] += sat * weight;
                    sum_v[bin] += val * weight;
                    used += 1;
                }
                x += step_x;
            }
            y += step_y;
        }

        if used < (total / 20).max(1) {
            return fallback;
        }

        let mut best = 0usize;
        for i in 1..BINS {
            if bw[i] > bw[best] {
                best = i;
            }
        }
        if bw[best] <= 1e-6 {
            return fallback;
        }

        let hue = (sin_h[best].atan2(cos_h[best]) * (180.0 / std::f64::consts::PI) + 360.0) % 360.0;
        let sat = (sum_s[best] / bw[best]).clamp(0.42, 0.80);
        let val = (sum_v[best] / bw[best]).clamp(0.36, 0.56);

        let c = val * sat;
        let hp = hue / 60.0;
        let x_val = c * (1.0 - (hp % 2.0 - 1.0).abs());
        let (r1, g1, b1) = match hp.floor() as i32 {
            0 => (c, x_val, 0.0),
            1 => (x_val, c, 0.0),
            2 => (0.0, c, x_val),
            3 => (0.0, x_val, c),
            4 => (x_val, 0.0, c),
            _ => (c, 0.0, x_val),
        };
        let m = val - c;
        let rf = (r1 + m).clamp(0.0, 1.0);
        let gf = (g1 + m).clamp(0.0, 1.0);
        let bf = (b1 + m).clamp(0.0, 1.0);

        let lerp_u8 = |base: f64, tone: f64, t: f64| -> u8 {
            ((base + (tone - base) * t) * 255.0).round().clamp(0.0, 255.0) as u8
        };
        // Infuse 深邃影院暗阶 / 宣纸画廊浅阶：克制保留海报色相、避免内容区过亮与边栏割裂
        let (br, bg, bb) = (15.0 / 255.0, 15.0 / 255.0, 18.0 / 255.0);
        let (lr, lg, lb) = (245.0 / 255.0, 245.0 / 255.0, 247.0 / 255.0);
        CoverToneColors {
            dark_top: slint::Color::from_rgb_u8(
                lerp_u8(br, rf, 0.40),
                lerp_u8(bg, gf, 0.40),
                lerp_u8(bb, bf, 0.40),
            ),
            dark_mid: slint::Color::from_rgb_u8(
                lerp_u8(br, rf, 0.22),
                lerp_u8(bg, gf, 0.22),
                lerp_u8(bb, bf, 0.22),
            ),
            light_top: slint::Color::from_rgb_u8(
                lerp_u8(lr, rf, 0.24),
                lerp_u8(lg, gf, 0.24),
                lerp_u8(lb, bf, 0.24),
            ),
            light_mid: slint::Color::from_rgb_u8(
                lerp_u8(lr, rf, 0.11),
                lerp_u8(lg, gf, 0.11),
                lerp_u8(lb, bf, 0.11),
            ),
        }
    }
}

#[derive(Clone)]
struct SchedulerConfig {
    worker_count: usize,
    cache_probe_workers: usize,
    min_miss_interval: Duration,
    batch_size: usize,
    batch_pause: Duration,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            worker_count: WORKER_COUNT,
            cache_probe_workers: CACHE_PROBE_WORKERS,
            min_miss_interval: DEFAULT_MIN_MISS_INTERVAL,
            batch_size: DEFAULT_BATCH_SIZE,
            batch_pause: DEFAULT_BATCH_PAUSE,
        }
    }
}

struct Listener {
    scope: Scope,
    generation: u64,
    callback: Box<dyn FnOnce(Option<DecodedImage>) + Send>,
}

#[derive(Clone)]
struct QueueItem {
    priority: Priority,
    seq: u64,
    scope: Scope,
    generation: u64,
    base_url: String,
    token: String,
    upstream_url: String,
    canon_url: String,
    rung: u32,
    cache_key: String,
    retries: u8,
}

impl PartialEq for QueueItem {
    fn eq(&self, other: &Self) -> bool {
        self.priority == other.priority && self.seq == other.seq
    }
}

impl Eq for QueueItem {}

impl PartialOrd for QueueItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// `BinaryHeap` 是最大堆，反向比较以实现最小 `(priority, seq)` 优先出队：
/// 1. 高优先级先出队；
/// 2. 同优先级严格按 `seq` 从小到大（前面的卡片一定比后面的先发请求）。
impl Ord for QueueItem {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .priority
            .cmp(&self.priority)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

struct SchedulerState {
    entries: HashMap<String, (DecodedImage, u64)>,
    lru_queue: VecDeque<(String, u64)>,
    mem_bytes: usize,
    neg_cache: HashMap<String, Instant>,
    /// 多线路归一名映射：线路 origin → 账号主 origin（切线后内存已解码封面 100% 复用）
    origin_aliases: HashMap<String, String>,
    inflight: HashMap<String, Vec<Listener>>,
    in_progress: HashSet<String>,
    /// 快通道：先探测本地磁盘/内存缓存（cache_only=1），零节流秒出图
    cache_queue: BinaryHeap<QueueItem>,
    cache_paused: Vec<QueueItem>,
    /// 慢通道：仅处理真正未命中缓存的回源下载，受单源间隔与批停顿保护
    queue: BinaryHeap<QueueItem>,
    paused: Vec<QueueItem>,
    active_scope: Option<Scope>,
    scope_gens: HashMap<Scope, u64>,
    tick: u64,
    seq: u64,
    miss_in_batch: usize,
    next_miss_at: Instant,
    cooldown_until: Option<Instant>,
    shutdown: bool,
}

fn split_origin(url: &str) -> Option<(String, &str)> {
    let scheme_end = url.find("://")?;
    let after_scheme = &url[scheme_end + 3..];
    let host_end = after_scheme.find(['/', '?', '#']).unwrap_or(after_scheme.len());
    if host_end == 0 {
        return None;
    }
    let origin = url[..scheme_end + 3 + host_end].to_ascii_lowercase();
    let rest = &after_scheme[host_end..];
    Some((origin, rest))
}

fn canonicalize_url(aliases: &HashMap<String, String>, url: &str) -> String {
    if aliases.is_empty() {
        return url.to_string();
    }
    if let Some((origin, rest)) = split_origin(url) {
        if let Some(canon) = aliases.get(&origin) {
            return format!("{canon}{rest}");
        }
    }
    url.to_string()
}

fn max_reusable_rung(want: u32) -> u32 {
    if want <= 450 {
        800
    } else if want <= 800 {
        1440
    } else {
        1920
    }
}

struct ImageScheduler {
    state: Mutex<SchedulerState>,
    cv: Condvar,
    cfg: SchedulerConfig,
}

impl ImageScheduler {
    fn new(cfg: SchedulerConfig) -> Arc<Self> {
        let now = Instant::now();
        let sched = Arc::new(Self {
            state: Mutex::new(SchedulerState {
                entries: HashMap::new(),
                lru_queue: VecDeque::new(),
                mem_bytes: 0,
                neg_cache: HashMap::new(),
                origin_aliases: HashMap::new(),
                inflight: HashMap::new(),
                in_progress: HashSet::new(),
                cache_queue: BinaryHeap::new(),
                cache_paused: Vec::new(),
                queue: BinaryHeap::new(),
                paused: Vec::new(),
                active_scope: Some(Scope::Home),
                scope_gens: HashMap::new(),
                tick: 0,
                seq: 0,
                miss_in_batch: 0,
                next_miss_at: now,
                cooldown_until: None,
                shutdown: false,
            }),
            cv: Condvar::new(),
            cfg,
        });

        for i in 0..sched.cfg.cache_probe_workers {
            let s = Arc::clone(&sched);
            let _ = std::thread::Builder::new()
                .name(format!("lp-img-cache-{i}"))
                .spawn(move || s.cache_worker_loop());
        }
        for i in 0..sched.cfg.worker_count.max(1) {
            let s = Arc::clone(&sched);
            let _ = std::thread::Builder::new()
                .name(format!("lp-img-{i}"))
                .spawn(move || s.worker_loop());
        }
        sched
    }

    fn set_origin_alias(&self, active_url: &str, canonical_url: &str) {
        let Some((from, _)) = split_origin(active_url) else {
            return;
        };
        let Some((to, _)) = split_origin(canonical_url) else {
            return;
        };
        if from == to {
            return;
        }
        if let Ok(mut st) = self.state.lock() {
            st.origin_aliases.insert(from, to);
        }
    }

    fn clear_memory_cache(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.entries.clear();
            st.lru_queue.clear();
            st.mem_bytes = 0;
            st.neg_cache.clear();
        }
    }

    fn clear_neg_cache(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.neg_cache.clear();
        }
    }

    fn touch_lru_locked(st: &mut SchedulerState, key: &str, tick: u64) {
        st.lru_queue.push_back((key.to_string(), tick));
        if st.lru_queue.len() > st.entries.len().saturating_mul(4).max(256) {
            let entries = &st.entries;
            st.lru_queue
                .retain(|(k, t)| entries.get(k).is_some_and(|(_, cur)| *cur == *t));
        }
    }

    fn evict_one_lru_locked(st: &mut SchedulerState) -> bool {
        while let Some((k, t)) = st.lru_queue.pop_front() {
            let is_live = st.entries.get(&k).is_some_and(|(_, cur)| *cur == t);
            if is_live {
                if let Some((evicted, _)) = st.entries.remove(&k) {
                    st.mem_bytes = st.mem_bytes.saturating_sub(evicted.byte_len());
                    return true;
                }
            }
        }
        // 兜底：若惰性队列耗尽仍有条目则回退线性扫描一次
        if let Some(oldest_key) = st
            .entries
            .iter()
            .min_by_key(|(_, (_, t))| *t)
            .map(|(k, _)| k.clone())
        {
            if let Some((evicted, _)) = st.entries.remove(&oldest_key) {
                st.mem_bytes = st.mem_bytes.saturating_sub(evicted.byte_len());
                return true;
            }
        }
        false
    }

    fn trim_memory_cache(&self, max_bytes: usize) {
        if let Ok(mut st) = self.state.lock() {
            while st.mem_bytes > max_bytes && !st.entries.is_empty() {
                if !Self::evict_one_lru_locked(&mut st) {
                    break;
                }
            }
        }
    }

    fn insert_entry_locked(st: &mut SchedulerState, key: String, img: DecodedImage) {
        let new_bytes = img.byte_len();
        if let Some((old, _)) = st.entries.remove(&key) {
            st.mem_bytes = st.mem_bytes.saturating_sub(old.byte_len());
        }
        while (st.entries.len() >= CACHE_MAX || st.mem_bytes.saturating_add(new_bytes) > CACHE_MAX_BYTES)
            && !st.entries.is_empty()
        {
            if !Self::evict_one_lru_locked(st) {
                break;
            }
        }
        st.tick += 1;
        let tick = st.tick;
        st.mem_bytes = st.mem_bytes.saturating_add(new_bytes);
        Self::touch_lru_locked(st, &key, tick);
        st.entries.insert(key, (img, tick));
    }

    fn lookup_best_locked(
        st: &mut SchedulerState,
        upstream_url: &str,
        rung: u32,
    ) -> Option<CachedMatch> {
        let canon = canonicalize_url(&st.origin_aliases, upstream_url);
        let raw_key = format!("{canon}#raw");
        if st.entries.contains_key(&raw_key) {
            st.tick += 1;
            let tick = st.tick;
            let img = st.entries.get_mut(&raw_key).map(|e| {
                e.1 = tick;
                e.0.clone()
            });
            if let Some(img) = img {
                Self::touch_lru_locked(st, &raw_key, tick);
                return Some(CachedMatch::Exact(img));
            }
        }
        let exact_key = format!("{canon}#h={rung}");
        if st.entries.contains_key(&exact_key) {
            st.tick += 1;
            let tick = st.tick;
            let img = st.entries.get_mut(&exact_key).map(|e| {
                e.1 = tick;
                e.0.clone()
            });
            if let Some(img) = img {
                Self::touch_lru_locked(st, &exact_key, tick);
                return Some(CachedMatch::Exact(img));
            }
        }
        // 向下复用更高清晰度档位（例如详情页加载过 600px，回到首页/媒体库 330px 零开销直接复用）
        let cap = max_reusable_rung(rung);
        for &r in RUNGS {
            if r <= rung || r > cap {
                continue;
            }
            let hi_key = format!("{canon}#h={r}");
            if st.entries.contains_key(&hi_key) {
                st.tick += 1;
                let tick = st.tick;
                let img = st.entries.get_mut(&hi_key).map(|e| {
                    e.1 = tick;
                    e.0.clone()
                });
                if let Some(img) = img {
                    Self::touch_lru_locked(st, &hi_key, tick);
                    return Some(CachedMatch::Exact(img));
                }
            }
        }
        // 找最接近目标清晰度的已有低档位图，供详情页/大图场景先零闪烁展示预览，后台静默升级高清
        for &r in RUNGS.iter().rev() {
            if r >= rung {
                continue;
            }
            let lo_key = format!("{canon}#h={r}");
            if st.entries.contains_key(&lo_key) {
                st.tick += 1;
                let tick = st.tick;
                let img = st.entries.get_mut(&lo_key).map(|e| {
                    e.1 = tick;
                    e.0.clone()
                });
                if let Some(img) = img {
                    Self::touch_lru_locked(st, &lo_key, tick);
                    return Some(CachedMatch::Preview(img));
                }
            }
        }
        None
    }

    #[cfg(test)]
    fn shutdown(&self) {
        let mut st = self.state.lock().unwrap();
        st.shutdown = true;
        self.cv.notify_all();
    }

    fn current_gen_locked(st: &SchedulerState, scope: Scope) -> u64 {
        st.scope_gens.get(&scope).copied().unwrap_or(0)
    }

    fn rebind_item_to_live_listener_locked(st: &mut SchedulerState, item: &mut QueueItem) -> bool {
        let mut chosen: Option<(Scope, u64)> = None;
        let remove_empty = {
            let scope_gens = &st.scope_gens;
            let active = st.active_scope;
            let Some(ls) = st.inflight.get_mut(&item.cache_key) else {
                return false;
            };
            ls.retain(|l| {
                l.scope == Scope::Global
                    || scope_gens.get(&l.scope).copied().unwrap_or(0) == l.generation
            });
            for l in ls.iter() {
                let runnable = l.scope == Scope::Global || active == Some(l.scope);
                if runnable {
                    chosen = Some((l.scope, l.generation));
                    break;
                }
                if chosen.is_none() {
                    chosen = Some((l.scope, l.generation));
                }
            }
            ls.is_empty()
        };
        if remove_empty {
            st.inflight.remove(&item.cache_key);
            return false;
        }
        if let Some((scope, generation)) = chosen {
            item.scope = scope;
            item.generation = generation;
            return true;
        }
        false
    }

    fn is_scope_runnable_locked(st: &SchedulerState, scope: Scope) -> bool {
        scope == Scope::Global || st.active_scope == Some(scope)
    }

    fn is_gen_valid_locked(st: &SchedulerState, scope: Scope, generation: u64) -> bool {
        scope == Scope::Global || Self::current_gen_locked(st, scope) == generation
    }

    fn set_active_scope(&self, scope: Option<Scope>) {
        let mut st = self.state.lock().unwrap();
        if st.active_scope == scope {
            return;
        }
        st.active_scope = scope;
        // 把先前暂停的快慢两路队列项重新检视：属于当前活跃页面的放回优先队列，保持原始 (priority, seq) 顺序
        let old_cache_paused = std::mem::take(&mut st.cache_paused);
        for item in old_cache_paused {
            if !Self::is_gen_valid_locked(&st, item.scope, item.generation) {
                continue;
            }
            if Self::is_scope_runnable_locked(&st, item.scope) {
                st.cache_queue.push(item);
            } else {
                st.cache_paused.push(item);
            }
        }
        let old_paused = std::mem::take(&mut st.paused);
        for item in old_paused {
            if !Self::is_gen_valid_locked(&st, item.scope, item.generation) {
                continue;
            }
            if Self::is_scope_runnable_locked(&st, item.scope) {
                st.queue.push(item);
            } else {
                st.paused.push(item);
            }
        }
        self.cv.notify_all();
    }

    fn begin_scope(&self, scope: Scope) -> u64 {
        if scope == Scope::Global {
            return 0;
        }
        let mut st = self.state.lock().unwrap();
        let next = st.scope_gens.get(&scope).copied().unwrap_or(0).wrapping_add(1);
        st.scope_gens.insert(scope, next);

        // 清理该作用域上一代的排队项与监听者，避免切库/重刷后还在浪费旧请求
        let kept_cache: Vec<QueueItem> = st
            .cache_queue
            .drain()
            .filter(|it| it.scope != scope || it.generation == next)
            .collect();
        st.cache_queue = BinaryHeap::from(kept_cache);
        st.cache_paused
            .retain(|it| it.scope != scope || it.generation == next);

        let kept: Vec<QueueItem> = st
            .queue
            .drain()
            .filter(|it| it.scope != scope || it.generation == next)
            .collect();
        st.queue = BinaryHeap::from(kept);
        st.paused
            .retain(|it| it.scope != scope || it.generation == next);
        st.inflight.retain(|_, listeners| {
            listeners.retain(|l| l.scope != scope || l.generation == next);
            !listeners.is_empty()
        });
        next
    }

    fn current_generation(&self, scope: Scope) -> u64 {
        let st = self.state.lock().unwrap();
        Self::current_gen_locked(&st, scope)
    }

    fn try_cached_best(&self, upstream_url: &str, max_height: u32) -> Option<CachedMatch> {
        if upstream_url.is_empty() {
            return None;
        }
        let rung = ladder(max_height);
        let mut st = self.state.lock().unwrap();
        Self::lookup_best_locked(&mut st, upstream_url, rung)
    }

    fn try_cached(&self, upstream_url: &str, max_height: u32) -> Option<DecodedImage> {
        match self.try_cached_best(upstream_url, max_height) {
            Some(CachedMatch::Exact(img)) => Some(img),
            _ => None,
        }
    }

    fn enqueue<F>(
        &self,
        base_url: String,
        token: String,
        scope: Scope,
        priority: Priority,
        upstream_url: String,
        max_height: u32,
        on_result: F,
    ) where
        F: FnOnce(Option<DecodedImage>) + Send + 'static,
    {
        if upstream_url.is_empty() || base_url.is_empty() || token.is_empty() {
            on_result(None);
            return;
        }
        let rung = ladder(max_height);

        let mut st = self.state.lock().unwrap();

        // 1. 内存缓存命中（含同 URL 原始图复用、切线复用、更高清晰度向下复用）：零延迟直接回调
        if let Some(CachedMatch::Exact(hit)) = Self::lookup_best_locked(&mut st, &upstream_url, rung) {
            drop(st);
            on_result(Some(hit));
            return;
        }

        let canon_url = canonicalize_url(&st.origin_aliases, &upstream_url);
        let cache_key = format!("{canon_url}#h={rung}");

        // 2. 404 负缓存命中：不重复骚扰服务端
        if let Some(&exp) = st.neg_cache.get(&cache_key) {
            if Instant::now() < exp {
                drop(st);
                on_result(None);
                return;
            }
            st.neg_cache.remove(&cache_key);
        }

        let generation = Self::current_gen_locked(&st, scope);
        let already_in_progress = st.in_progress.contains(&cache_key);
        let listener = Listener {
            scope,
            generation,
            callback: Box::new(on_result),
        };
        let listeners = st.inflight.entry(cache_key.clone()).or_default();
        let had_queued = !listeners.is_empty();
        listeners.push(listener);

        // 若已在工作线程网络下载中，只需挂到监听列表，完成后一起广播，绝不重复发请求、也绝不丢回调
        if already_in_progress {
            return;
        }

        // 若尚未在下载中：首次入队或本次处于活跃作用域且更高优先级，则入队（重复项出队时 O(1) 跳过）
        if !had_queued || Self::is_scope_runnable_locked(&st, scope) {
            st.seq += 1;
            let seq = st.seq;
            let item = QueueItem {
                priority,
                seq,
                scope,
                generation,
                base_url,
                token,
                upstream_url,
                canon_url,
                rung,
                cache_key,
                retries: 0,
            };
            let use_cache_lane = self.cfg.cache_probe_workers > 0;
            if Self::is_scope_runnable_locked(&st, scope) {
                if use_cache_lane {
                    st.cache_queue.push(item);
                } else {
                    st.queue.push(item);
                }
                self.cv.notify_all();
            } else if use_cache_lane {
                st.cache_paused.push(item);
            } else {
                st.paused.push(item);
            }
        }
    }

    fn cache_worker_loop(&self) {
        let mut conn = KeepAliveConn::default();
        loop {
            let mut item = match self.pop_next_cache_probe() {
                Some(it) => it,
                None => return,
            };

            let outcome = fetch_once_conn(
                &mut conn,
                &item.base_url,
                &item.token,
                &item.upstream_url,
                item.rung,
                true,
                false,
            );

            match outcome {
                FetchOutcome::Ok { img, is_raw, .. } => {
                    let listeners = {
                        let mut st = self.state.lock().unwrap();
                        st.in_progress.remove(&item.cache_key);
                        // raw 图只按 canon_url#raw 存一份（lookup_best_locked 最先查 #raw），避免重复计费缩水缓存
                        let store_key = if is_raw {
                            format!("{}#raw", item.canon_url)
                        } else {
                            item.cache_key.clone()
                        };
                        Self::insert_entry_locked(&mut st, store_key, img.clone());
                        st.inflight.remove(&item.cache_key).unwrap_or_default()
                    };
                    for l in listeners {
                        (l.callback)(Some(img.clone()));
                    }
                }
                FetchOutcome::NotFound => {
                    let listeners = {
                        let mut st = self.state.lock().unwrap();
                        st.in_progress.remove(&item.cache_key);
                        st.neg_cache
                            .insert(item.cache_key.clone(), Instant::now() + NEG_CACHE_TTL);
                        st.inflight.remove(&item.cache_key).unwrap_or_default()
                    };
                    for l in listeners {
                        (l.callback)(None);
                    }
                }
                FetchOutcome::CacheMiss | FetchOutcome::Failed | FetchOutcome::RateLimited(_) => {
                    // 本地磁盘未命中：转交慢速回源通道按节奏在后台平稳拉取；若原 generation 已过期则自动改绑到同键活 listener
                    let mut st = self.state.lock().unwrap();
                    st.in_progress.remove(&item.cache_key);
                    if Self::rebind_item_to_live_listener_locked(&mut st, &mut item) {
                        if Self::is_scope_runnable_locked(&st, item.scope) {
                            st.queue.push(item);
                        } else {
                            st.paused.push(item);
                        }
                        self.cv.notify_all();
                    }
                }
            }
        }
    }

    fn pop_next_cache_probe(&self) -> Option<QueueItem> {
        let mut st = self.state.lock().unwrap();
        loop {
            if st.shutdown {
                return None;
            }
            while let Some(mut it) = st.cache_queue.pop() {
                if !Self::is_gen_valid_locked(&st, it.scope, it.generation)
                    && !Self::rebind_item_to_live_listener_locked(&mut st, &mut it)
                {
                    continue;
                }
                if !Self::is_scope_runnable_locked(&st, it.scope) {
                    st.cache_paused.push(it);
                    continue;
                }
                if st.in_progress.contains(&it.cache_key)
                    || st.entries.contains_key(&it.cache_key)
                    || !st.inflight.contains_key(&it.cache_key)
                {
                    continue;
                }
                st.in_progress.insert(it.cache_key.clone());
                return Some(it);
            }
            st = self.cv.wait(st).unwrap();
        }
    }

    fn worker_loop(&self) {
        let mut conn = KeepAliveConn::default();
        loop {
            let item = match self.pop_next_runnable() {
                Some(it) => it,
                None => return,
            };

            let outcome = fetch_with_retry(
                &mut conn,
                &item.base_url,
                &item.token,
                &item.upstream_url,
                item.rung,
            );

            match outcome {
                FetchOutcome::Ok { img, cache_hit, is_raw } => {
                    let listeners = {
                        let mut st = self.state.lock().unwrap();
                        st.in_progress.remove(&item.cache_key);
                        if !cache_hit {
                            self.record_network_miss_locked(&mut st);
                        }
                        let store_key = if is_raw {
                            format!("{}#raw", item.canon_url)
                        } else {
                            item.cache_key.clone()
                        };
                        Self::insert_entry_locked(&mut st, store_key, img.clone());
                        st.inflight.remove(&item.cache_key).unwrap_or_default()
                    };
                    for l in listeners {
                        (l.callback)(Some(img.clone()));
                    }
                }
                FetchOutcome::NotFound => {
                    let listeners = {
                        let mut st = self.state.lock().unwrap();
                        st.in_progress.remove(&item.cache_key);
                        st.neg_cache
                            .insert(item.cache_key.clone(), Instant::now() + NEG_CACHE_TTL);
                        st.inflight.remove(&item.cache_key).unwrap_or_default()
                    };
                    for l in listeners {
                        (l.callback)(None);
                    }
                }
                FetchOutcome::RateLimited(wait) => {
                    let mut st = self.state.lock().unwrap();
                    st.in_progress.remove(&item.cache_key);
                    let until = Instant::now() + wait;
                    if st.cooldown_until.map_or(true, |prev| until > prev) {
                        st.cooldown_until = Some(until);
                    }
                    let mut retry_item = item;
                    if retry_item.retries == 0
                        && Self::rebind_item_to_live_listener_locked(&mut st, &mut retry_item)
                    {
                        retry_item.retries = 1;
                        if Self::is_scope_runnable_locked(&st, retry_item.scope) {
                            st.queue.push(retry_item);
                        } else {
                            st.paused.push(retry_item);
                        }
                        self.cv.notify_all();
                    } else {
                        let listeners = st.inflight.remove(&retry_item.cache_key).unwrap_or_default();
                        drop(st);
                        for l in listeners {
                            (l.callback)(None);
                        }
                    }
                }
                FetchOutcome::CacheMiss | FetchOutcome::Failed => {
                    let listeners = {
                        let mut st = self.state.lock().unwrap();
                        st.in_progress.remove(&item.cache_key);
                        self.record_network_miss_locked(&mut st);
                        st.inflight.remove(&item.cache_key).unwrap_or_default()
                    };
                    for l in listeners {
                        (l.callback)(None);
                    }
                }
            }
        }
    }

    fn record_network_miss_locked(&self, st: &mut SchedulerState) {
        // 单张起始错峰间隔已在 pop_next_runnable 出发时预占，这里不再重复叠加 min_miss_interval，
        // 仅在连续未命中达到整批上限时追加一次轻量 batch_pause，既保持高并发吞吐又防瞬时打爆上游。
        if self.cfg.batch_size == 0 || self.cfg.batch_pause.is_zero() {
            return;
        }
        st.miss_in_batch += 1;
        if st.miss_in_batch >= self.cfg.batch_size {
            st.miss_in_batch = 0;
            let next = Instant::now() + self.cfg.batch_pause;
            if next > st.next_miss_at {
                st.next_miss_at = next;
            }
        }
    }

    fn pop_next_runnable(&self) -> Option<QueueItem> {
        let mut st = self.state.lock().unwrap();
        loop {
            if st.shutdown {
                return None;
            }

            // 1. 若触发 429 冷却期，全员休眠到冷却结束
            if let Some(until) = st.cooldown_until {
                let now = Instant::now();
                if now < until {
                    let (guard, _) = self.cv.wait_timeout(st, until - now).unwrap();
                    st = guard;
                    continue;
                }
                st.cooldown_until = None;
            }

            // 2. 尝试从优先队列取出最靠前、且属于当前活跃页的有效项
            let mut candidate: Option<QueueItem> = None;
            while let Some(mut it) = st.queue.pop() {
                if !Self::is_gen_valid_locked(&st, it.scope, it.generation)
                    && !Self::rebind_item_to_live_listener_locked(&mut st, &mut it)
                {
                    continue;
                }
                if !Self::is_scope_runnable_locked(&st, it.scope) {
                    st.paused.push(it);
                    continue;
                }
                if st.in_progress.contains(&it.cache_key)
                    || st.entries.contains_key(&it.cache_key)
                    || !st.inflight.contains_key(&it.cache_key)
                {
                    continue;
                }
                candidate = Some(it);
                break;
            }

            let Some(item) = candidate else {
                st = self.cv.wait(st).unwrap();
                continue;
            };

            // 3. 若处于未命中回源后的分批节流窗口内，则先放回队列等待到点再发（确保更高优先级的后来项仍可插队）
            let now = Instant::now();
            if now < st.next_miss_at {
                let wait = st.next_miss_at - now;
                st.queue.push(item);
                let (guard, _) = self.cv.wait_timeout(st, wait).unwrap();
                st = guard;
                continue;
            }

            // 预占节流间隔槽位，避免 3 个 worker 在同一毫秒把一批请求同时打出去
            if !self.cfg.min_miss_interval.is_zero() {
                st.next_miss_at = now + self.cfg.min_miss_interval;
            }
            st.in_progress.insert(item.cache_key.clone());
            return Some(item);
        }
    }
}

static SCHEDULER: OnceLock<Arc<ImageScheduler>> = OnceLock::new();

fn scheduler() -> &'static Arc<ImageScheduler> {
    SCHEDULER.get_or_init(|| ImageScheduler::new(SchedulerConfig::default()))
}

pub fn ladder(h: u32) -> u32 {
    if h == 0 {
        return 0;
    }
    for &r in RUNGS {
        if h <= r {
            return r;
        }
    }
    *RUNGS.last().unwrap()
}

/// 拼 Emby 上游图片地址(`kind`: `Primary` / `Backdrop` / `Logo`)。
pub fn emby_image_url(server: &str, item_id: &str, kind: &str) -> String {
    emby_image_url_with_tag(server, item_id, kind, "")
}

/// 拼 Emby 上游图片地址，附带服务端返回的 `ImageTag`（媒体库封面变化时自动穿透 30 天本地缓存）。
pub fn emby_image_url_with_tag(server: &str, item_id: &str, kind: &str, tag: &str) -> String {
    if server.is_empty() || item_id.is_empty() {
        return String::new();
    }
    let base = format!(
        "{}/Items/{item_id}/Images/{kind}?quality=90",
        server.trim_end_matches('/')
    );
    let t = tag.trim();
    if t.is_empty() {
        base
    } else {
        format!("{base}&tag={}", pct_encode(t))
    }
}

/// 强制穿透本地缓存重新拉取指定图片列表（用于手动刷新首页媒体库封面），并回写内存与核心层 L1/L2 缓存。
pub fn batch_refresh_for_indices_scoped<F>(
    core: &CoreClient,
    scope: Scope,
    urls: Vec<(usize, String)>,
    max_height: u32,
    on_each: F,
) where
    F: Fn(usize, DecodedImage) + Send + Sync + 'static,
{
    if urls.is_empty() {
        return;
    }
    let base = core.local_base_url();
    let token = core.local_token();
    if base.is_empty() || token.is_empty() {
        return;
    }
    let rung = ladder(max_height);
    let scope_gen = current_generation(scope);
    let cb = Arc::new(on_each);
    std::thread::spawn(move || {
        let mut conn = KeepAliveConn::default();
        for (idx, upstream_url) in urls {
            if current_generation(scope) != scope_gen {
                break;
            }
            if upstream_url.is_empty() {
                continue;
            }
            if let FetchOutcome::Ok { img, is_raw, .. } =
                fetch_once_conn(&mut conn, &base, &token, &upstream_url, rung, false, true)
            {
                {
                    let mut st = scheduler().state.lock().unwrap();
                    let canon = canonicalize_url(&st.origin_aliases, &upstream_url);
                    let raw_key = format!("{canon}#raw");
                    if let Some((old, _)) = st.entries.remove(&raw_key) {
                        st.mem_bytes = st.mem_bytes.saturating_sub(old.byte_len());
                    }
                    st.neg_cache.remove(&raw_key);
                    for &r in RUNGS {
                        let rk = format!("{canon}#h={r}");
                        if let Some((old, _)) = st.entries.remove(&rk) {
                            st.mem_bytes = st.mem_bytes.saturating_sub(old.byte_len());
                        }
                        st.neg_cache.remove(&rk);
                    }
                    let key = if is_raw {
                        raw_key
                    } else {
                        format!("{canon}#h={rung}")
                    };
                    ImageScheduler::insert_entry_locked(&mut st, key, img.clone());
                }
                if current_generation(scope) == scope_gen {
                    cb(idx, img);
                }
            }
        }
    });
}

/// 切换当前可见路由，暂停非活跃页的排队图片并恢复目标页剩余排队图片。
pub fn set_active_route(route: &str) {
    scheduler().set_active_scope(Scope::from_route(route));
}

/// 开启某个页面作用域的新一代加载，立刻丢弃该作用域上一代尚未开始的排队图片。
pub fn begin_scope(scope: Scope) -> u64 {
    scheduler().begin_scope(scope)
}

/// 查询某作用域当前代次，用于长任务（如首页分批书架）判断页面是否已被重刷。
pub fn current_generation(scope: Scope) -> u64 {
    scheduler().current_generation(scope)
}

/// 登记当前会话的线路 origin → 账号主 origin 别名，切线时 100% 复用内存中已解码封面。
pub fn set_origin_alias(active_server: &str, canonical_server: &str) {
    scheduler().set_origin_alias(active_server, canonical_server);
}

/// 清空前端进程内解码图片与负缓存（在设置页点击「清除缓存」时与核心层磁盘缓存同步清空）。
pub fn clear_memory_cache() {
    scheduler().clear_memory_cache();
}

/// 仅清空 404/失败负缓存（切服、导入备份或手动刷新页面时调用，保留有效已解码图片零闪烁）。
pub fn clear_neg_cache() {
    scheduler().clear_neg_cache();
}

/// 隐藏到托盘或看片期间按 LRU 裁剪前端已解码 RGBA 缓存（磁盘 L2 仍在，恢复时秒重建）。
pub fn trim_memory_cache(max_bytes: usize) {
    scheduler().trim_memory_cache(max_bytes);
}

/// 查内存缓存（支持精确/高档位复用，以及低档位零闪烁预览）。
pub fn try_cached_best(upstream_url: &str, max_height: u32) -> Option<CachedMatch> {
    scheduler().try_cached_best(upstream_url, max_height)
}

#[allow(dead_code)]
pub fn try_cached(upstream_url: &str, max_height: u32) -> Option<DecodedImage> {
    scheduler().try_cached(upstream_url, max_height)
}

/// 异步从本地 HTTP 数据通道 `/img` 拉取并解码图片（默认 Global + Hero 优先级）。
#[allow(dead_code)]
pub fn load_async<F>(core: &CoreClient, upstream_url: String, max_height: u32, on_done: F)
where
    F: FnOnce(DecodedImage) + Send + 'static,
{
    load_with_priority(core, Scope::Global, Priority::Hero, upstream_url, max_height, on_done);
}

/// 指定作用域与优先级异步加载单张图片。
pub fn load_with_priority<F>(
    core: &CoreClient,
    scope: Scope,
    priority: Priority,
    upstream_url: String,
    max_height: u32,
    on_done: F,
) where
    F: FnOnce(DecodedImage) + Send + 'static,
{
    if upstream_url.is_empty() {
        return;
    }
    scheduler().enqueue(
        core.local_base_url(),
        core.local_token(),
        scope,
        priority,
        upstream_url,
        max_height,
        move |res| {
            if let Some(img) = res {
                on_done(img);
            }
        },
    );
}

/// 主图失败/404 时才按需回落到备选图（如 Hero Backdrop -> Primary），避免盲目定时重复拉取。
#[allow(clippy::too_many_arguments)]
pub fn load_with_fallback<F>(
    core: &CoreClient,
    scope: Scope,
    priority: Priority,
    primary_url: String,
    primary_height: u32,
    fallback_url: String,
    fallback_height: u32,
    on_done: F,
) where
    F: FnOnce(DecodedImage) + Send + 'static,
{
    if primary_url.is_empty() {
        load_with_priority(core, scope, priority, fallback_url, fallback_height, on_done);
        return;
    }
    let core_c = core.clone();
    scheduler().enqueue(
        core.local_base_url(),
        core.local_token(),
        scope,
        priority,
        primary_url,
        primary_height,
        move |res| match res {
            Some(img) => on_done(img),
            None if !fallback_url.is_empty() => {
                load_with_priority(&core_c, scope, priority, fallback_url, fallback_height, on_done);
            }
            None => {}
        },
    );
}

/// 按严格从前到后的顺序、分批限速为一组卡片索引触发异步图片加载。
/// 靠前的卡片自动享有更高优先级，确保先看到的前排图先加载出来，后面的按批次依次补齐。
pub fn batch_load_for_indices_scoped<F>(
    core: &CoreClient,
    scope: Scope,
    base_priority: Priority,
    urls: Vec<(usize, String)>,
    max_height: u32,
    on_each: F,
) where
    F: Fn(usize, DecodedImage) + Send + Sync + 'static,
{
    let cb = Arc::new(on_each);
    let base_url = core.local_base_url();
    let token = core.local_token();
    if base_url.is_empty() || token.is_empty() {
        return;
    }

    for (pos, (idx, url)) in urls.into_iter().enumerate() {
        if url.is_empty() {
            continue;
        }
        // 首屏前 16 张保持基准优先级，中段降一级，长列表尾部再降一级，且同级严格按 pos 先后出队
        let prio = match (base_priority, pos) {
            (Priority::Primary, 0..=15) => Priority::Primary,
            (Priority::Primary, 16..=47) => Priority::Normal,
            (Priority::Primary, _) => Priority::Low,
            (Priority::Normal, 0..=23) => Priority::Normal,
            (Priority::Normal, _) => Priority::Low,
            (p, _) => p,
        };
        let cb_c = Arc::clone(&cb);
        scheduler().enqueue(
            base_url.clone(),
            token.clone(),
            scope,
            prio,
            url,
            max_height,
            move |res| {
                if let Some(img) = res {
                    cb_c(idx, img);
                }
            },
        );
    }
}

/// 兼容旧签名：默认按 Global + Primary 分批顺序加载。
#[allow(dead_code)]
pub fn batch_load_for_indices<F>(
    core: &CoreClient,
    urls: Vec<(usize, String)>,
    max_height: u32,
    on_each: F,
) where
    F: Fn(usize, DecodedImage) + Send + Sync + 'static,
{
    batch_load_for_indices_scoped(core, Scope::Global, Priority::Primary, urls, max_height, on_each);
}

enum FetchOutcome {
    Ok {
        img: DecodedImage,
        cache_hit: bool,
        is_raw: bool,
    },
    CacheMiss,
    NotFound,
    RateLimited(Duration),
    Failed,
}

#[derive(Default)]
struct KeepAliveConn {
    host_port: String,
    reader: Option<BufReader<TcpStream>>,
}

impl KeepAliveConn {
    fn drop_conn(&mut self) {
        self.reader = None;
    }

    fn ensure<'a>(
        &'a mut self,
        host_port: &str,
        read_timeout: Duration,
    ) -> Option<&'a mut BufReader<TcpStream>> {
        if self.host_port != host_port {
            self.reader = None;
            self.host_port.clear();
            self.host_port.push_str(host_port);
        }
        if self.reader.is_none() {
            let addr = host_port.to_socket_addrs().ok()?.next()?;
            let stream = TcpStream::connect_timeout(&addr, IMAGE_CONNECT_TIMEOUT).ok()?;
            let _ = stream.set_nodelay(true);
            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
            self.reader = Some(BufReader::with_capacity(64 * 1024, stream));
        }
        if let Some(ref mut r) = self.reader {
            let _ = r.get_ref().set_read_timeout(Some(read_timeout));
        }
        self.reader.as_mut()
    }
}

fn fetch_with_retry(
    conn: &mut KeepAliveConn,
    base: &str,
    token: &str,
    upstream_url: &str,
    rung: u32,
) -> FetchOutcome {
    if base.is_empty() || token.is_empty() {
        return FetchOutcome::Failed;
    }
    for attempt in 0..2 {
        match fetch_once_conn(conn, base, token, upstream_url, rung, false, false) {
            FetchOutcome::Ok { img, cache_hit, is_raw } => {
                return FetchOutcome::Ok { img, cache_hit, is_raw };
            }
            FetchOutcome::CacheMiss => return FetchOutcome::CacheMiss,
            FetchOutcome::NotFound => return FetchOutcome::NotFound,
            FetchOutcome::RateLimited(wait) => return FetchOutcome::RateLimited(wait),
            FetchOutcome::Failed if attempt == 0 => {
                conn.drop_conn();
                std::thread::sleep(Duration::from_millis(400));
            }
            FetchOutcome::Failed => return FetchOutcome::Failed,
        }
    }
    FetchOutcome::Failed
}

fn read_chunked_stream(reader: &mut BufReader<TcpStream>) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let size_str = line.trim().split(';').next()?.trim();
        let size = usize::from_str_radix(size_str, 16).ok()?;
        if size == 0 {
            // 读取尾部 CRLF（以及可能存在的 trailer 行）直至空行
            loop {
                line.clear();
                let n = reader.read_line(&mut line).ok()?;
                if n == 0 || line == "\r\n" || line == "\n" {
                    break;
                }
            }
            return Some(out);
        }
        let start = out.len();
        let next_len = start.checked_add(size)?;
        if next_len > MAX_IMAGE_BODY_BYTES {
            return None;
        }
        out.resize(next_len, 0);
        reader.read_exact(&mut out[start..]).ok()?;
        let mut crlf = [0u8; 2];
        reader.read_exact(&mut crlf).ok()?;
    }
}

fn fetch_once_conn(
    conn: &mut KeepAliveConn,
    base_url: &str,
    token: &str,
    upstream_url: &str,
    rung: u32,
    cache_only: bool,
    force_refresh: bool,
) -> FetchOutcome {
    let host_port = base_url
        .strip_prefix("http://")
        .unwrap_or(base_url)
        .split('/')
        .next()
        .unwrap_or("");
    if host_port.is_empty() {
        return FetchOutcome::Failed;
    }

    let path = if cache_only {
        format!("/img?src={}&h={rung}&cache_only=1", pct_encode(upstream_url))
    } else if force_refresh {
        format!("/img?src={}&h={rung}&refresh=1", pct_encode(upstream_url))
    } else {
        format!("/img?src={}&h={rung}", pct_encode(upstream_url))
    };
    let read_timeout = if cache_only {
        Duration::from_secs(3)
    } else {
        Duration::from_secs(20)
    };
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host_port}\r\nX-LP-Token: {token}\r\nConnection: keep-alive\r\n\r\n"
    );

    // 复用长连接时若对端因空闲已关闭，自动重连重试一次（对外完全透明）
    let mut status_line = String::new();
    for conn_try in 0..2 {
        let was_reused = conn.reader.is_some();
        let Some(reader) = conn.ensure(host_port, read_timeout) else {
            return FetchOutcome::Failed;
        };
        if reader.get_mut().write_all(req.as_bytes()).is_err() {
            conn.drop_conn();
            if was_reused && conn_try == 0 {
                continue;
            }
            return FetchOutcome::Failed;
        }
        status_line.clear();
        match reader.read_line(&mut status_line) {
            Ok(n) if n > 0 => break,
            _ => {
                conn.drop_conn();
                if was_reused && conn_try == 0 {
                    continue;
                }
                return FetchOutcome::Failed;
            }
        }
    }

    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    let mut is_chunked = false;
    let mut cache_hit = false;
    let mut is_raw = false;
    let mut conn_close = false;
    let mut content_length: Option<usize> = None;
    let mut retry_after_secs: Option<u64> = None;
    let mut hdr_line = String::new();

    {
        let Some(reader) = conn.reader.as_mut() else {
            return FetchOutcome::Failed;
        };
        loop {
            hdr_line.clear();
            match reader.read_line(&mut hdr_line) {
                Ok(0) => {
                    conn.drop_conn();
                    return FetchOutcome::Failed;
                }
                Ok(_) => {
                    let trimmed = hdr_line.trim_end_matches(&['\r', '\n'][..]);
                    if trimmed.is_empty() {
                        break;
                    }
                    let lower = trimmed.to_ascii_lowercase();
                    if lower.starts_with("transfer-encoding:") && lower.contains("chunked") {
                        is_chunked = true;
                    } else if lower.starts_with("content-length:") {
                        if let Some((_, val)) = trimmed.split_once(':') {
                            if let Ok(n) = val.trim().parse::<usize>() {
                                content_length = Some(n);
                            }
                        }
                    } else if lower.starts_with("connection:") && lower.contains("close") {
                        conn_close = true;
                    } else if lower.starts_with("x-lp-cache:") && lower.contains("hit") {
                        cache_hit = true;
                    } else if lower.starts_with("x-lp-raw:") && lower.contains('1') {
                        is_raw = true;
                    } else if lower.starts_with("retry-after:") {
                        if let Some((_, val)) = trimmed.split_once(':') {
                            if let Ok(secs) = val.trim().parse::<u64>() {
                                retry_after_secs = Some(secs);
                            }
                        }
                    }
                }
                Err(_) => {
                    conn.drop_conn();
                    return FetchOutcome::Failed;
                }
            }
        }
    }

    // 读尽响应体以保证长连接流同步（204/304 无消息体）
    let body_res: Option<Vec<u8>> = if status == 204 || status == 304 {
        Some(Vec::new())
    } else if is_chunked {
        conn.reader.as_mut().and_then(read_chunked_stream)
    } else if let Some(len) = content_length {
        if len > MAX_IMAGE_BODY_BYTES {
            conn_close = true;
            None
        } else if let Some(reader) = conn.reader.as_mut() {
            let mut buf = vec![0u8; len];
            if reader.read_exact(&mut buf).is_ok() {
                Some(buf)
            } else {
                None
            }
        } else {
            None
        }
    } else {
        conn_close = true;
        if let Some(reader) = conn.reader.as_mut() {
            let mut buf = Vec::new();
            let cap = (MAX_IMAGE_BODY_BYTES + 1) as u64;
            if reader.take(cap).read_to_end(&mut buf).is_ok() && buf.len() <= MAX_IMAGE_BODY_BYTES {
                Some(buf)
            } else {
                None
            }
        } else {
            None
        }
    };

    if conn_close || body_res.is_none() {
        conn.drop_conn();
    }
    let Some(bytes) = body_res else {
        return FetchOutcome::Failed;
    };

    if status == 204 {
        return FetchOutcome::CacheMiss;
    }
    if status == 404 || status == 400 || status == 410 {
        return FetchOutcome::NotFound;
    }
    if status == 429 {
        let secs = retry_after_secs.unwrap_or(10).clamp(5, 60);
        return FetchOutcome::RateLimited(Duration::from_secs(secs));
    }
    if status != 200 {
        return FetchOutcome::Failed;
    }

    // 限制同时解码/缩放并发度为 4，防止 14 个工作线程并发硬解+CatmullRom 缩放造成 CPU 尖峰
    let _decode_guard = acquire_decode_slot();
    let Ok(mut dyn_img) = image::load_from_memory(&bytes) else {
        return FetchOutcome::Failed;
    };
    let (orig_w, orig_h) = dyn_img.dimensions();
    // 按当前显示器真实 DPI 缩放倍率计算物理目标高度（使显示尺寸与纹理像素保持 1.15×~1.45× 黄金区间）：
    // 既避免 125%~200% 高分屏下把 600×905 海报硬压到 330px 再放大发糊，又避免 4K 原图无 Mipmap 缩小起锯齿。
    let target_h = ((rung as f32) * display_scale()).round().clamp(240.0, 1600.0) as u32;
    let mut downscaled = false;
    if orig_h > target_h.saturating_mul(115) / 100 && orig_w > 0 && orig_h > 0 {
        downscaled = true;
        if orig_h > target_h.saturating_mul(4) {
            let mid_h = target_h.saturating_mul(2);
            let mid_w = ((orig_w as f64) * (mid_h as f64) / (orig_h as f64))
                .round()
                .max(1.0) as u32;
            dyn_img = dyn_img.resize_exact(mid_w, mid_h, image::imageops::FilterType::Triangle);
        }
        let (cur_w, cur_h) = dyn_img.dimensions();
        let new_w = ((cur_w as f64) * (target_h as f64) / (cur_h as f64))
            .round()
            .max(1.0) as u32;
        dyn_img = dyn_img.resize_exact(new_w, target_h, image::imageops::FilterType::CatmullRom);
    }
    let (w, h) = dyn_img.dimensions();
    let rgba = dyn_img.into_rgba8();
    let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(rgba.as_raw(), w, h);
    FetchOutcome::Ok {
        img: DecodedImage { buf },
        cache_hit,
        // 已被按小档位缩小的图不能再以 #raw 入库，否则后续头图/详情高分请求会命中糊图
        is_raw: is_raw && !downscaled,
    }
}

struct DecodeSlotGuard(&'static (Mutex<usize>, Condvar));

impl Drop for DecodeSlotGuard {
    fn drop(&mut self) {
        let (lock, cv) = self.0;
        let mut active = lock.lock().unwrap();
        *active = active.saturating_sub(1);
        cv.notify_one();
    }
}

fn acquire_decode_slot() -> DecodeSlotGuard {
    static SEM: OnceLock<(Mutex<usize>, Condvar)> = OnceLock::new();
    let sem = SEM.get_or_init(|| (Mutex::new(0), Condvar::new()));
    let (lock, cv) = sem;
    let mut active = lock.lock().unwrap();
    while *active >= 4 {
        active = cv.wait(active).unwrap();
    }
    *active += 1;
    DecodeSlotGuard(sem)
}

fn pct_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
    use std::sync::mpsc;

    fn tiny_png() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 255, 255, 255]));
        let mut cursor = std::io::Cursor::new(Vec::new());
        img.write_to(&mut cursor, image::ImageFormat::Png).unwrap();
        cursor.into_inner()
    }

    fn spawn_mock_img_server<F>(handler: F) -> (String, Arc<AtomicUsize>)
    where
        F: Fn(&str) -> (u16, &'static str, Vec<u8>) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let max_ret = Arc::clone(&max_active);
        let handler = Arc::new(handler);

        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let h = Arc::clone(&handler);
                let act = Arc::clone(&active);
                let max_a = Arc::clone(&max_active);
                std::thread::spawn(move || {
                    let cur = act.fetch_add(1, AtomicOrdering::SeqCst) + 1;
                    max_a.fetch_max(cur, AtomicOrdering::SeqCst);

                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut req_line = String::new();
                    let _ = reader.read_line(&mut req_line);
                    let path = req_line.split_whitespace().nth(1).unwrap_or("").to_string();
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        if line == "\r\n" || line == "\n" {
                            break;
                        }
                        line.clear();
                    }

                    let (status, extra_hdr, body) = h(&path);
                    let mut s = stream;
                    let resp = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\n{extra_hdr}Connection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes());
                    let _ = s.write_all(&body);
                    let _ = s.flush();

                    act.fetch_sub(1, AtomicOrdering::SeqCst);
                });
            }
        });
        (format!("http://{addr}"), max_ret)
    }

    #[test]
    fn loads_in_strict_priority_and_front_to_back_order_with_concurrency_cap() {
        let png = tiny_png();
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_c = Arc::clone(&seen);
        // 用同步闸门卡住首个占槽任务，确保 6 个不同优先级的测试任务全部进入队列后再放行，
        // 消除慢速 CI 机器上 worker 线程抢跑导致的非确定性排序抖动。
        let (blocker_started_tx, blocker_started_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let blocker_started_tx = Arc::new(Mutex::new(Some(blocker_started_tx)));

        let (base_url, max_concurrent) = spawn_mock_img_server(move |path| {
            let tag = path.to_string();
            seen_c.lock().unwrap().push(tag.clone());
            if tag.contains("blocker") {
                if let Some(tx) = blocker_started_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                let _ = release_rx.lock().unwrap().recv_timeout(Duration::from_secs(5));
            } else {
                std::thread::sleep(Duration::from_millis(15));
            }
            (200, "X-LP-Cache: miss\r\n", png.clone())
        });

        let sched = ImageScheduler::new(SchedulerConfig {
            worker_count: 1, // 单 worker 严测严格先后顺序
            cache_probe_workers: 0,
            min_miss_interval: Duration::from_millis(5),
            batch_size: 4,
            batch_pause: Duration::from_millis(10),
        });
        sched.set_active_scope(Some(Scope::Home));

        let (tx, rx) = mpsc::channel();
        {
            let tx_c = tx.clone();
            sched.enqueue(
                base_url.clone(),
                "tok".into(),
                Scope::Home,
                Priority::Low,
                "http://img.test/blocker".into(),
                330,
                move |res| {
                    let _ = tx_c.send(("blocker", res.is_some()));
                },
            );
        }
        // 等单 worker 确实已经领走 blocker 并停在闸门前，此时后续入队项必定同时在队列里竞争优先级
        blocker_started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("blocker worker should start");

        // 故意先入队低优先级尾项，再入队高优先级与前排项
        for name in ["low-0", "low-1"] {
            let tx_c = tx.clone();
            sched.enqueue(
                base_url.clone(),
                "tok".into(),
                Scope::Home,
                Priority::Low,
                format!("http://img.test/{name}"),
                330,
                move |res| {
                    let _ = tx_c.send((name, res.is_some()));
                },
            );
        }
        for name in ["pri-0", "pri-1", "pri-2"] {
            let tx_c = tx.clone();
            sched.enqueue(
                base_url.clone(),
                "tok".into(),
                Scope::Home,
                Priority::Primary,
                format!("http://img.test/{name}"),
                330,
                move |res| {
                    let _ = tx_c.send((name, res.is_some()));
                },
            );
        }
        {
            let tx_c = tx.clone();
            sched.enqueue(
                base_url.clone(),
                "tok".into(),
                Scope::Home,
                Priority::Hero,
                "http://img.test/hero-0".into(),
                1080,
                move |res| {
                    let _ = tx_c.send(("hero-0", res.is_some()));
                },
            );
        }

        // 全部 6 项入队完毕，放行 blocker
        let _ = release_tx.send(());

        let mut done = Vec::new();
        for _ in 0..7 {
            let (name, ok) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(ok, "image {name} should load");
            done.push(name);
        }
        sched.shutdown();

        assert!(max_concurrent.load(AtomicOrdering::SeqCst) <= 1);
        // 首个是 blocker，其余 6 项必须严格按 Hero -> Primary(0,1,2) -> Low(0,1) 顺序完成
        assert_eq!(
            done,
            vec!["blocker", "hero-0", "pri-0", "pri-1", "pri-2", "low-0", "low-1"]
        );
    }

    #[test]
    fn coalesces_duplicate_inflight_callbacks_without_dropping_second_caller() {
        let png = tiny_png();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&hits);
        let (base_url, _) = spawn_mock_img_server(move |_| {
            hits_c.fetch_add(1, AtomicOrdering::SeqCst);
            std::thread::sleep(Duration::from_millis(40));
            (200, "X-LP-Cache: miss\r\n", png.clone())
        });

        let sched = ImageScheduler::new(SchedulerConfig {
            worker_count: 2,
            cache_probe_workers: 0,
            min_miss_interval: Duration::from_millis(0),
            batch_size: 8,
            batch_pause: Duration::from_millis(0),
        });
        sched.set_active_scope(Some(Scope::Home));

        let (tx, rx) = mpsc::channel();
        for caller in ["home_libraries", "library_views"] {
            let tx_c = tx.clone();
            sched.enqueue(
                base_url.clone(),
                "tok".into(),
                Scope::Home,
                Priority::Primary,
                "http://img.test/shared-cover".into(),
                360,
                move |res| {
                    let _ = tx_c.send((caller, res.is_some()));
                },
            );
        }

        let r1 = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let r2 = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        sched.shutdown();

        assert!(r1.1 && r2.1, "both callers must receive decoded image: {r1:?}, {r2:?}");
        assert_eq!(
            hits.load(AtomicOrdering::SeqCst),
            1,
            "duplicate inflight URL must only issue 1 HTTP fetch"
        );
    }

    #[test]
    fn caches_404_negatively_without_retrying() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&hits);
        let (base_url, _) = spawn_mock_img_server(move |_| {
            hits_c.fetch_add(1, AtomicOrdering::SeqCst);
            (404, "", Vec::new())
        });

        let sched = ImageScheduler::new(SchedulerConfig {
            worker_count: 2,
            cache_probe_workers: 0,
            min_miss_interval: Duration::from_millis(0),
            batch_size: 8,
            batch_pause: Duration::from_millis(0),
        });
        sched.set_active_scope(Some(Scope::Home));

        let (tx, rx) = mpsc::channel();
        sched.enqueue(
            base_url.clone(),
            "tok".into(),
            Scope::Home,
            Priority::Hero,
            "http://img.test/no-logo".into(),
            220,
            move |res| {
                let _ = tx.send(res.is_some());
            },
        );
        assert!(!rx.recv_timeout(Duration::from_secs(3)).unwrap());

        // 第二次请求同一 404 地址应命中负缓存，不再发 HTTP
        let (tx2, rx2) = mpsc::channel();
        sched.enqueue(
            base_url,
            "tok".into(),
            Scope::Home,
            Priority::Hero,
            "http://img.test/no-logo".into(),
            220,
            move |res| {
                let _ = tx2.send(res.is_some());
            },
        );
        assert!(!rx2.recv_timeout(Duration::from_secs(1)).unwrap());
        sched.shutdown();

        assert_eq!(hits.load(AtomicOrdering::SeqCst), 1, "404 must not be retried or refetched");
    }

    #[test]
    fn begin_scope_cancels_stale_queued_items() {
        let png = tiny_png();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&hits);
        let (base_url, _) = spawn_mock_img_server(move |_| {
            hits_c.fetch_add(1, AtomicOrdering::SeqCst);
            std::thread::sleep(Duration::from_millis(20));
            (200, "X-LP-Cache: miss\r\n", png.clone())
        });

        let sched = ImageScheduler::new(SchedulerConfig {
            worker_count: 1,
            cache_probe_workers: 0,
            min_miss_interval: Duration::from_millis(10),
            batch_size: 8,
            batch_pause: Duration::from_millis(0),
        });
        // 先让 Library 处于非活跃，入队 10 个陈旧任务，然后 begin_scope 刷新并切换活跃
        sched.set_active_scope(Some(Scope::Home));
        for i in 0..10 {
            sched.enqueue(
                base_url.clone(),
                "tok".into(),
                Scope::Library,
                Priority::Primary,
                format!("http://img.test/stale-{i}"),
                330,
                |_| {},
            );
        }
        sched.begin_scope(Scope::Library);
        let (tx, rx) = mpsc::channel();
        sched.enqueue(
            base_url,
            "tok".into(),
            Scope::Library,
            Priority::Primary,
            "http://img.test/fresh-0".into(),
            330,
            move |res| {
                let _ = tx.send(res.is_some());
            },
        );
        sched.set_active_scope(Some(Scope::Library));

        assert!(rx.recv_timeout(Duration::from_secs(3)).unwrap());
        std::thread::sleep(Duration::from_millis(60));
        sched.shutdown();

        assert_eq!(
            hits.load(AtomicOrdering::SeqCst),
            1,
            "stale queued tasks from previous generation must never be fetched"
        );
    }

    #[test]
    fn paces_uncached_batches_and_caps_concurrency() {
        let png = tiny_png();
        let (base_url, max_concurrent) = spawn_mock_img_server(move |_| {
            std::thread::sleep(Duration::from_millis(15));
            (200, "X-LP-Cache: miss\r\n", png.clone())
        });

        let sched = ImageScheduler::new(SchedulerConfig {
            worker_count: 2,
            cache_probe_workers: 0,
            min_miss_interval: Duration::from_millis(20),
            batch_size: 4,
            batch_pause: Duration::from_millis(80),
        });
        sched.set_active_scope(Some(Scope::Library));

        let start = Instant::now();
        let (tx, rx) = mpsc::channel();
        for i in 0..6 {
            let tx_c = tx.clone();
            sched.enqueue(
                base_url.clone(),
                "tok".into(),
                Scope::Library,
                Priority::Primary,
                format!("http://img.test/batch-{i}"),
                330,
                move |res| {
                    let _ = tx_c.send((i, res.is_some()));
                },
            );
        }

        let mut received = Vec::new();
        for _ in 0..6 {
            let (i, ok) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(ok);
            received.push(i);
        }
        let elapsed = start.elapsed();
        sched.shutdown();

        assert!(
            max_concurrent.load(AtomicOrdering::SeqCst) <= 2,
            "concurrency must stay capped at worker_count=2"
        );
        // 6 张未缓存图至少跨越 1 次批间停顿(80ms) + 5 个起始间隔(>= 100ms)
        assert!(
            elapsed >= Duration::from_millis(140),
            "uncached batch must be paced to avoid burst rate-limiting, got {elapsed:?}"
        );
        // 第一批的前两项一定早于最后两项完成
        let pos0 = received.iter().position(|&x| x == 0).unwrap();
        let pos5 = received.iter().position(|&x| x == 5).unwrap();
        assert!(pos0 < pos5, "front item 0 must complete before tail item 5, got {received:?}");
    }

    #[test]
    fn dominant_tone_extracts_saturated_cinema_tint() {
        let make_solid = |r: u8, g: u8, b: u8| -> DecodedImage {
            let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(64, 36);
            for p in buf.make_mut_slice() {
                *p = Rgba8Pixel { r, g, b, a: 255 };
            }
            DecodedImage { buf }
        };
        let red = make_solid(180, 40, 48).dominant_tone_colors();
        assert!(red.dark_top.red() > red.dark_top.blue() + 15);
        assert!(red.dark_top.red() >= red.dark_mid.red());
        assert!(red.light_top.red() > 210 && red.light_top.red() > red.light_top.blue());

        let blue = make_solid(36, 96, 178).dominant_tone_colors();
        assert!(blue.dark_top.blue() > blue.dark_top.red() + 15);
        assert!(blue.light_top.blue() > blue.light_top.red());

        // 互补色海报（60% 暖橙 + 40% 钴蓝）应通过 12 色相桶保留主暖橙而非平均成浑灰
        let mut split_buf = SharedPixelBuffer::<Rgba8Pixel>::new(64, 36);
        for (i, p) in split_buf.make_mut_slice().iter_mut().enumerate() {
            let x = i % 64;
            *p = if x < 39 {
                Rgba8Pixel { r: 235, g: 115, b: 20, a: 255 }
            } else {
                Rgba8Pixel { r: 30, g: 95, b: 200, a: 255 }
            };
        }
        let split = DecodedImage { buf: split_buf }.dominant_tone_colors();
        assert!(split.dark_top.red() > split.dark_top.blue() + 25);
    }

    #[test]
    fn fast_cache_lane_bypasses_slow_upstream_pacing() {
        let png = tiny_png();
        let (base_url, _) = spawn_mock_img_server(move |path| {
            if path.contains("cached-") && path.contains("cache_only=1") {
                return (200, "X-LP-Cache: hit\r\n", png.clone());
            }
            if path.contains("cache_only=1") {
                return (204, "", Vec::new());
            }
            // 未缓存回源刻意延迟 160ms
            std::thread::sleep(Duration::from_millis(160));
            (200, "X-LP-Cache: miss\r\n", png.clone())
        });

        let sched = ImageScheduler::new(SchedulerConfig {
            worker_count: 1,
            cache_probe_workers: 2,
            min_miss_interval: Duration::from_millis(120),
            batch_size: 4,
            batch_pause: Duration::from_millis(120),
        });
        sched.set_active_scope(Some(Scope::Home));

        let (tx, rx) = mpsc::channel();
        // 先入队 1 张慢回源图，再入队 3 张命中本地磁盘缓存的图
        {
            let tx_c = tx.clone();
            sched.enqueue(
                base_url.clone(),
                "tok".into(),
                Scope::Home,
                Priority::Primary,
                "http://img.test/slow-miss".into(),
                330,
                move |res| {
                    let _ = tx_c.send(("slow-miss", res.is_some()));
                },
            );
        }
        for name in ["cached-0", "cached-1", "cached-2"] {
            let tx_c = tx.clone();
            sched.enqueue(
                base_url.clone(),
                "tok".into(),
                Scope::Home,
                Priority::Normal,
                format!("http://img.test/{name}"),
                330,
                move |res| {
                    let _ = tx_c.send((name, res.is_some()));
                },
            );
        }

        let mut order = Vec::new();
        for _ in 0..4 {
            let (name, ok) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(ok);
            order.push(name);
        }
        sched.shutdown();

        let slow_pos = order.iter().position(|&n| n == "slow-miss").unwrap();
        assert!(
            slow_pos > 0,
            "cached covers must finish via fast lane before slow upstream miss, got {order:?}"
        );
    }

    #[test]
    fn reuses_memory_cache_across_lines_and_rungs() {
        let png = tiny_png();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&hits);
        let (base_url, _) = spawn_mock_img_server(move |path| {
            if path.contains("cache_only=1") {
                return (204, "", Vec::new());
            }
            hits_c.fetch_add(1, AtomicOrdering::SeqCst);
            (200, "X-LP-Cache: miss\r\n", png.clone())
        });

        let sched = ImageScheduler::new(SchedulerConfig {
            worker_count: 1,
            cache_probe_workers: 0,
            min_miss_interval: Duration::from_millis(0),
            batch_size: 8,
            batch_pause: Duration::from_millis(0),
        });
        sched.set_active_scope(Some(Scope::Home));
        sched.set_origin_alias("https://line2.example.com", "https://main.example.com");

        // 1. 先加载主线 600px 海报
        let (tx, rx) = mpsc::channel();
        sched.enqueue(
            base_url.clone(),
            "tok".into(),
            Scope::Home,
            Priority::Primary,
            "https://main.example.com/Items/10/Images/Primary?quality=90".into(),
            600,
            move |res| {
                let _ = tx.send(res.is_some());
            },
        );
        assert!(rx.recv_timeout(Duration::from_secs(3)).unwrap());
        assert_eq!(hits.load(AtomicOrdering::SeqCst), 1);

        // 2. 切到备用线路请求 330px：直接精确命中高档位内存缓存，0 请求
        let m = sched.try_cached_best(
            "https://line2.example.com/Items/10/Images/Primary?quality=90",
            330,
        );
        assert!(m.is_some_and(|x| x.is_exact()));

        // 3. 请求 1080px：先拿到 600px Preview，供详情页零闪烁先展示
        let m_hi = sched.try_cached_best(
            "https://line2.example.com/Items/10/Images/Primary?quality=90",
            1080,
        );
        assert!(matches!(m_hi, Some(CachedMatch::Preview(_))));
        sched.shutdown();
    }

    #[test]
    fn rebinds_coalesced_listener_after_scope_refresh() {
        let png = tiny_png();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let entered_tx = Arc::new(Mutex::new(Some(entered_tx)));
        let (base_url, _) = spawn_mock_img_server(move |path| {
            if path.contains("cache_only=1") {
                if let Some(tx) = entered_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                let _ = release_rx.lock().unwrap().recv_timeout(Duration::from_secs(3));
                return (204, "", Vec::new());
            }
            (200, "X-LP-Cache: miss\r\n", png.clone())
        });

        let sched = ImageScheduler::new(SchedulerConfig {
            worker_count: 1,
            cache_probe_workers: 1,
            min_miss_interval: Duration::from_millis(0),
            batch_size: 8,
            batch_pause: Duration::from_millis(0),
        });
        sched.set_active_scope(Some(Scope::Home));
        let url = "https://main.example.com/Items/99/Images/Primary?quality=90".to_string();

        sched.enqueue(
            base_url.clone(),
            "tok".into(),
            Scope::Home,
            Priority::Primary,
            url.clone(),
            330,
            |_| {},
        );
        entered_rx.recv_timeout(Duration::from_secs(3)).unwrap();

        // 在快道 probe 途中刷新 Scope::Home（代次 +1）并合并挂入新 listener
        sched.begin_scope(Scope::Home);
        let (tx2, rx2) = mpsc::channel();
        sched.enqueue(
            base_url,
            "tok".into(),
            Scope::Home,
            Priority::Primary,
            url,
            330,
            move |res| {
                let _ = tx2.send(res.is_some());
            },
        );
        let _ = release_tx.send(());

        assert!(
            rx2.recv_timeout(Duration::from_secs(3)).unwrap(),
            "coalesced listener from new generation must receive fetched image"
        );
        assert!(sched.state.lock().unwrap().inflight.is_empty());
        sched.shutdown();
    }

    #[test]
    fn oversized_image_content_length_and_chunk_are_rejected_without_oom() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = std::thread::spawn(move || {
            for idx in 0..2 {
                let Ok((mut s, _)) = listener.accept() else {
                    break;
                };
                let mut req = [0u8; 512];
                let _ = s.read(&mut req);
                let resp = if idx == 0 {
                    // 声称 64 MiB Content-Length：客户端必须立刻拒绝，不能分配 64 MiB
                    "HTTP/1.1 200 OK\r\nContent-Length: 67108864\r\nConnection: close\r\n\r\n"
                } else {
                    // 畸形超大 chunk 尺寸 64 MiB
                    "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n4000000\r\n"
                };
                let _ = s.write_all(resp.as_bytes());
            }
        });

        let mut conn = KeepAliveConn::default();
        let base = format!("http://{addr}");
        assert!(matches!(
            fetch_once_conn(&mut conn, &base, "tok", "https://ex/a.jpg", 330, false, false),
            FetchOutcome::Failed
        ));
        assert!(matches!(
            fetch_once_conn(&mut conn, &base, "tok", "https://ex/b.jpg", 330, false, false),
            FetchOutcome::Failed
        ));
        srv.join().unwrap();
    }

    #[test]
    fn lru_trim_and_eviction_respects_recent_access() {
        let sched = ImageScheduler::new(SchedulerConfig {
            worker_count: 1,
            cache_probe_workers: 1,
            ..Default::default()
        });
        let mk = |n: usize| DecodedImage {
            buf: SharedPixelBuffer::new(n as u32, 1),
        };
        {
            let mut st = sched.state.lock().unwrap();
            ImageScheduler::insert_entry_locked(&mut st, "https://ex/a#h=330".into(), mk(10));
            ImageScheduler::insert_entry_locked(&mut st, "https://ex/b#h=330".into(), mk(10));
            ImageScheduler::insert_entry_locked(&mut st, "https://ex/c#h=330".into(), mk(10));
            // 访问 a 使其成为最近使用
            assert!(ImageScheduler::lookup_best_locked(&mut st, "https://ex/a", 330).is_some());
        }
        // 裁剪到 80 字节（保留 2 张），最久未使用的 b 应被先驱逐，a 和 c 保留
        sched.trim_memory_cache(80);
        {
            let st = sched.state.lock().unwrap();
            assert!(st.entries.contains_key("https://ex/a#h=330"));
            assert!(!st.entries.contains_key("https://ex/b#h=330"));
            assert!(st.entries.contains_key("https://ex/c#h=330"));
        }
        sched.shutdown();
    }
}
