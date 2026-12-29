//! 本地开源 AI 边看边听译（ASR）调度与 3 条 player.*Asr* 命令（对齐 core/player/asr.go）。

pub mod deps;
pub mod model;
pub mod window;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use lp_bus::{BusError, CmdCtx, E_INVALID, E_NOTFOUND};
use lp_prefs::asr::{AsrDownloader, ProgressCb, register_asr_downloader};
use lp_translate::cache::{cache_dir, write_file_atomic};
use lp_translate::client::{BatchItem, BatchRequest, Client};
use lp_translate::config::{
    Config as TranslateConfig, LAYOUT_TRANS_BOTTOM, LAYOUT_TRANS_TOP, MODE_BILINGUAL,
    MODE_TARGET_ONLY,
};
use lp_translate::style::{CustomStyle, RenderOptions, emby_subtitle_filename, render_ass};
use lp_translate::subtitle::{Cue as TrCue, Document as TrDocument};
use lp_translate::{
    cancel_for_asr_takeover, current_sub_id, format_clock_sec, resolve_media_base_name,
    sync_from_asr,
};

use deps::{Backend, download_engine, download_ffmpeg, resolve_deps_for, resolve_ffmpeg};
use model::{Model, download_model, downloaded};
use window::{
    Cue, DEFAULT_WINDOW_OVERLAP_SEC, DEFAULT_WINDOW_STRIDE_SEC, SliceOptions, build_window,
    format_cues_srt, merge_window_cues, transcribe_slice,
};

struct AsrDownloaderImpl;

impl AsrDownloader for AsrDownloaderImpl {
    fn download_engine(
        &self,
        ctx: &CmdCtx,
        mode: &str,
        on_progress: ProgressCb<'_>,
    ) -> Result<(), String> {
        download_engine(ctx, mode, on_progress)
    }

    fn download_ffmpeg(&self, ctx: &CmdCtx, on_progress: ProgressCb<'_>) -> Result<(), String> {
        download_ffmpeg(ctx, &mut |done, total| {
            on_progress("正在下载 ffmpeg", done, total);
        })
        .map(|_| ())
    }

    fn download_model(
        &self,
        ctx: &CmdCtx,
        model_key: &str,
        mirror_base: &str,
        on_progress: ProgressCb<'_>,
    ) -> Result<(), String> {
        let m = Model::from_key(model_key)?;
        let stage = format!("正在下载 {}", m.display_name());
        download_model(ctx, m, mirror_base, &mut |done, total| {
            on_progress(&stage, done, total);
        })
        .map(|_| ())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AsrStatus {
    pub state: String,
    pub model: String,
    pub backend: String,
    pub resolved_backend: String,
    pub language: String,
    pub auto_translate: bool,
    pub heard_until_sec: f64,
    pub heard_cues: usize,
    pub translated_cues: usize,
    pub message: String,
    pub raw_srt_path: String,
    pub output_path: String,
    pub sub_id: i32,
    pub can_export: bool,
    pub has_text_subs: bool,
}

impl Default for AsrStatus {
    fn default() -> Self {
        Self {
            state: "idle".into(),
            model: String::new(),
            backend: String::new(),
            resolved_backend: String::new(),
            language: String::new(),
            auto_translate: false,
            heard_until_sec: 0.0,
            heard_cues: 0,
            translated_cues: 0,
            message: String::new(),
            raw_srt_path: String::new(),
            output_path: String::new(),
            sub_id: 0,
            can_export: false,
            has_text_subs: false,
        }
    }
}

struct AsrSession {
    epoch: u64,
    cancel: Option<CmdCtx>,
    status: AsrStatus,
}

impl Default for AsrSession {
    fn default() -> Self {
        Self {
            epoch: 0,
            cancel: None,
            status: AsrStatus::default(),
        }
    }
}

static AI_ASR: OnceLock<Mutex<AsrSession>> = OnceLock::new();

fn session() -> &'static Mutex<AsrSession> {
    AI_ASR.get_or_init(|| Mutex::new(AsrSession::default()))
}

pub fn cancel_active_asr() {
    let cancel = {
        let mut g = session().lock().unwrap_or_else(|e| e.into_inner());
        g.epoch = g.epoch.wrapping_add(1);
        let c = g.cancel.take();
        g.status = AsrStatus::default();
        c
    };
    if let Some(c) = cancel {
        c.cancel();
    }
}

fn snapshot() -> AsrStatus {
    let mut st = session()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .status
        .clone();
    st.has_text_subs =
        lp_player::find_first_non_ai_sub_track_id(current_sub_id(), &cache_dir()) > 0;
    st
}

fn emit_status() {
    let st = snapshot();
    lp_bus::emit("player.asrProgress", &st, "");
}

pub fn register_commands() {
    register_asr_downloader(Arc::new(AsrDownloaderImpl));
    lp_player::register_ffmpeg_resolver(Arc::new(|| {
        let p = resolve_ffmpeg("");
        if p.is_empty() { None } else { Some(p) }
    }));
    lp_player::register_cancel_hook(Arc::new(cancel_active_asr));

    lp_bus::register("player.asrTranslate", |_ctx, _seq, a| {
        let p = lp_config::current().prefs_of();
        let mut asr_cfg = p.asr_of();
        let tr_prefs = p.ai_translate_of();

        if let Some(v) = a.get("model").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            let m = Model::from_key(v).map_err(|e| BusError::new(E_INVALID, e))?;
            asr_cfg.default_model = m.key().to_string();
        }
        if let Some(v) = a.get("backend").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            asr_cfg.backend = Backend::normalize(v).as_str().to_string();
        }
        if let Some(v) = a.get("language").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            asr_cfg.language = v.to_ascii_lowercase();
        }
        if let Some(v) = a.get("auto_translate").and_then(Value::as_bool) {
            asr_cfg.auto_translate = v;
        }

        let model = Model::from_key(&asr_cfg.default_model)
            .map_err(|e| BusError::new(E_INVALID, e))?;
        if !downloaded(model) {
            return Err(BusError::new(
                E_NOTFOUND,
                format!(
                    "听写模型「{}」尚未下载，请先在设置 → AI 字幕与听译 中下载",
                    model.display_name()
                ),
            ));
        }

        let backend = Backend::normalize(&asr_cfg.backend);
        let gpu_active = p.gpu_render_active();
        let deps = resolve_deps_for(model.engine(), backend, gpu_active, "", "");
        if !deps.ready {
            if deps.ffmpeg.is_empty() {
                return Err(BusError::new(E_NOTFOUND, "找不到 ffmpeg，请先安装 ffmpeg"));
            }
            if backend == Backend::Gpu {
                return Err(BusError::new(
                    E_NOTFOUND,
                    "已强制 GPU 后端，但尚未下载 GPU 版听译引擎；请在设置 → AI 字幕与听译 下载 GPU 引擎或切换为 CPU",
                ));
            }
            return Err(BusError::new(
                E_NOTFOUND,
                "尚未下载本地听译引擎，请先在设置 → AI 字幕与听译 下载 CPU 或 GPU 引擎",
            ));
        }

        let (src, _, _kind) = lp_player::local_source();
        if src.is_empty() {
            return Err(BusError::new(
                E_NOTFOUND,
                "当前没有可用的本地文件或预取缓存源，请先开启本地缓存再启动 AI 听译",
            ));
        }

        let mut tr_cfg = TranslateConfig::from_prefs(&tr_prefs);
        tr_cfg.force_style = true;
        if let Some(v) = a
            .get("style_preset")
            .and_then(|x| x.as_i64().or_else(|| x.as_f64().map(|f| f as i64)))
        {
            if (1..=4).contains(&v) {
                tr_cfg.style_preset = v as i32;
            }
        }
        if let Some(v) = a.get("layout_order").and_then(Value::as_str) {
            if v == LAYOUT_TRANS_BOTTOM || v == LAYOUT_TRANS_TOP {
                tr_cfg.layout_order = v.to_string();
            }
        }
        if let Some(v) = a.get("bilingual_mode").and_then(Value::as_str) {
            if v == MODE_BILINGUAL || v == MODE_TARGET_ONLY {
                tr_cfg.bilingual_mode = v.to_string();
            }
        }

        let do_translate = asr_cfg.auto_translate
            && (!tr_cfg.api_key.trim().is_empty() || tr_cfg.provider == "ollama");

        let start_pos = lp_player::prop_f("time-pos").max(0.0);
        let media_title = resolve_media_base_name(
            a.get("media_title").and_then(Value::as_str).unwrap_or(""),
        );

        let prev_sub_id = cancel_for_asr_takeover();
        let task_ctx = CmdCtx::new();
        let (old_cancel, my_gen) = {
            let mut g = session().lock().unwrap_or_else(|e| e.into_inner());
            let old = g.cancel.replace(task_ctx.clone());
            g.epoch = g.epoch.wrapping_add(1);
            let epoch = g.epoch;
            g.status = AsrStatus {
                state: "listening".into(),
                model: model.key().into(),
                backend: backend.as_str().into(),
                resolved_backend: deps.resolved_backend.as_str().into(),
                language: asr_cfg.language.clone(),
                auto_translate: do_translate,
                sub_id: prev_sub_id,
                message: format!(
                    "正在使用 {}（{}）从 {} 开始听写…",
                    model.display_name(),
                    deps.resolved_backend.as_str().to_ascii_uppercase(),
                    format_clock_sec(start_pos)
                ),
                ..Default::default()
            };
            (old, epoch)
        };
        if let Some(c) = old_cancel {
            c.cancel();
        }
        emit_status();

        let lang = asr_cfg.language;
        let _ = std::thread::Builder::new()
            .name("lp-ai-asr".into())
            .spawn(move || {
                run_asr_job(
                    task_ctx,
                    my_gen,
                    model,
                    backend,
                    gpu_active,
                    lang,
                    do_translate,
                    tr_cfg,
                    media_title,
                    start_pos,
                    prev_sub_id,
                );
            });
        Ok(serde_json::to_value(snapshot()).unwrap())
    });

    lp_bus::register("player.cancelAsrTranslate", |_ctx, _seq, _a| {
        let (cancel, st) = {
            let mut g = session().lock().unwrap_or_else(|e| e.into_inner());
            let c = g.cancel.take();
            if g.status.state == "listening" || g.status.state == "waiting_cache" {
                g.status.state = "canceled".into();
                g.status.message = "已停止本地 AI 听译".into();
            }
            (c, g.status.clone())
        };
        if let Some(c) = cancel {
            c.cancel();
        }
        emit_status();
        Ok(serde_json::to_value(st).unwrap())
    });

    lp_bus::register("player.asrTranslateStatus", |_ctx, _seq, _a| {
        Ok(serde_json::to_value(snapshot()).unwrap())
    });
}

fn asr_cache_path(media_title: &str, model: Model, lang: &str) -> PathBuf {
    let dir = lp_paths::cache_dir().join("subs").join("asr");
    let _ = fs::create_dir_all(&dir);
    let mut h = Sha256::new();
    h.update(format!("{media_title}|{}|{lang}", model.key()).as_bytes());
    let key = &hex::encode(h.finalize())[..16];
    dir.join(format!("{key}_{}_{lang}.json", model.key()))
}

fn load_asr_cue_cache(path: &Path) -> Vec<Cue> {
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_asr_cue_cache(path: &Path, cues: &[Cue]) {
    if let Ok(b) = serde_json::to_vec(cues) {
        let _ = fs::write(path, b);
    }
}

fn binary_search_span_for_time(
    spans: &[[f64; 2]],
    dur: f64,
    t_start: f64,
    t_end: f64,
) -> Option<(f64, f64)> {
    if spans.is_empty() || dur <= 0.0 {
        return None;
    }
    for sp in spans {
        let s = sp[0] * dur;
        let e = sp[1] * dur;
        if (t_start >= s - 2.0 && t_start <= e + 2.0) || (t_end > s && t_start < e) {
            return Some((sp[0], sp[1]));
        }
    }
    None
}

fn sleep_asr(ctx: &CmdCtx, d: Duration) -> bool {
    let deadline = std::time::Instant::now() + d;
    while std::time::Instant::now() < deadline {
        if ctx.is_cancelled() {
            return false;
        }
        let rem = deadline.saturating_duration_since(std::time::Instant::now());
        std::thread::sleep(rem.min(Duration::from_millis(100)));
    }
    !ctx.is_cancelled()
}

#[allow(clippy::too_many_arguments)]
fn run_asr_job(
    ctx: CmdCtx,
    epoch: u64,
    model: Model,
    backend: Backend,
    gpu_active: bool,
    lang: String,
    do_translate: bool,
    tr_cfg: TranslateConfig,
    media_title: String,
    start_pos: f64,
    prev_sub_id: i32,
) {
    let is_current = || -> bool {
        session()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .epoch
            == epoch
    };
    let update_status = |f: &dyn Fn(&mut AsrStatus)| {
        {
            let mut g = session().lock().unwrap_or_else(|e| e.into_inner());
            if g.epoch != epoch {
                return;
            }
            f(&mut g.status);
        }
        emit_status();
    };

    let cache_file = asr_cache_path(&media_title, model, &lang);
    let mut cues = load_asr_cue_cache(&cache_file);
    let mut trans_map: HashMap<String, String> = HashMap::new();
    let tr_client = Client::new();
    let mut sub_id = prev_sub_id;

    let src_lang = if lang.is_empty() || lang == "auto" {
        "und"
    } else {
        lang.as_str()
    };
    let ext_lang = src_lang.to_string();
    let bilingual = do_translate && tr_cfg.bilingual_mode != MODE_TARGET_ONLY;
    let out_name = if do_translate {
        emby_subtitle_filename(&media_title, &tr_cfg.target_lang, &ext_lang, bilingual, "ass")
    } else {
        emby_subtitle_filename(&media_title, &ext_lang, &ext_lang, false, "ass")
    };
    let cdir = cache_dir();
    let _ = fs::create_dir_all(&cdir);
    let out_path = cdir.join(&out_name).to_string_lossy().to_string();
    let raw_srt_path = cdir
        .join(emby_subtitle_filename(
            &media_title,
            &ext_lang,
            &ext_lang,
            false,
            "srt",
        ))
        .to_string_lossy()
        .to_string();

    let render_and_mount = |all_cues: &[Cue], tmap: &HashMap<String, String>, sub_id: &mut i32| {
        if all_cues.is_empty() || !is_current() {
            return;
        }
        let _ = write_file_atomic(Path::new(&raw_srt_path), format_cues_srt(all_cues).as_bytes());
        let detected_src = match lang.trim().to_ascii_lowercase().as_str() {
            "ja" | "jpn" => "jpn",
            "ko" | "kor" => "kor",
            "zh" | "chs" | "cht" => "chs",
            "en" | "eng" => "eng",
            _ => src_lang,
        };
        let mut doc = TrDocument {
            format: "srt".into(),
            detected_src_lang: detected_src.into(),
            cues: Vec::with_capacity(all_cues.len()),
            ..Default::default()
        };
        let mut idx_trans: HashMap<i32, String> = HashMap::with_capacity(all_cues.len());
        for (i, c) in all_cues.iter().enumerate() {
            let idx = i as i32;
            doc.cues.push(TrCue {
                index: idx,
                start_sec: c.start,
                end_sec: c.end,
                text: c.text.clone(),
                ..Default::default()
            });
            let key = format!("{:.2}|{:.2}|{}", c.start, c.end, c.text);
            if let Some(t) = tmap.get(&key).filter(|s| !s.trim().is_empty()) {
                idx_trans.insert(idx, t.clone());
            }
        }

        let live_prefs = lp_config::current().prefs_of().ai_translate_of();
        let style_preset = live_prefs.style_preset;
        let layout_order = live_prefs.layout_order.clone();
        let mut bilingual_mode = live_prefs.bilingual_mode.clone();
        if !do_translate {
            bilingual_mode = MODE_TARGET_ONLY.into();
            for (i, c) in all_cues.iter().enumerate() {
                idx_trans.insert(i as i32, c.text.clone());
            }
        }

        let cs = CustomStyle::from_prefs(&live_prefs);
        let rendered = render_ass(
            &doc,
            &idx_trans,
            &RenderOptions {
                style_preset,
                layout_order: &layout_order,
                bilingual_mode: &bilingual_mode,
                apply_preset: true,
                title: &media_title,
                custom_style: Some(&cs),
            },
        );
        if let Err(e) = write_file_atomic(Path::new(&out_path), rendered.as_bytes()) {
            lp_bus::logf("warn", &format!("ASR 字幕落盘失败: {e}"));
            return;
        }
        let label = if do_translate {
            format!("AI 听译 · {}", model.display_name())
        } else {
            format!("AI 听写原文 · {}", model.display_name())
        };
        let new_id = lp_player::mount_or_reload_ai_sub_track(&out_path, &label, *sub_id);
        if new_id > 0 {
            *sub_id = new_id;
        }

        sync_from_asr(
            doc,
            idx_trans,
            ext_lang.clone(),
            media_title.clone(),
            out_path.clone(),
            out_name.clone(),
            *sub_id,
            style_preset,
            layout_order,
            bilingual_mode,
        );
    };

    let mut anchor = (start_pos / DEFAULT_WINDOW_STRIDE_SEC).floor() * DEFAULT_WINDOW_STRIDE_SEC;
    let mut win_idx = 0usize;

    loop {
        if ctx.is_cancelled() || !is_current() {
            return;
        }
        let cur_pos = lp_player::prop_f("time-pos").max(0.0);
        let (mut win_start, mut win_end) = build_window(
            anchor,
            win_idx,
            DEFAULT_WINDOW_STRIDE_SEC,
            DEFAULT_WINDOW_OVERLAP_SEC,
        );
        if win_idx > 0 && (cur_pos - win_start).abs() > 45.0 {
            anchor = (cur_pos / DEFAULT_WINDOW_STRIDE_SEC).floor() * DEFAULT_WINDOW_STRIDE_SEC;
            win_idx = 0;
            (win_start, win_end) = build_window(
                anchor,
                win_idx,
                DEFAULT_WINDOW_STRIDE_SEC,
                DEFAULT_WINDOW_OVERLAP_SEC,
            );
            lp_bus::logf(
                "info",
                &format!("AI 听译检测到进度跳转至 {cur_pos:.1}s，从 {win_start:.1}s 重排窗口"),
            );
        }

        let dur = lp_player::prop_f("duration");
        if dur > 0.0 && win_start >= dur - 0.5 {
            let hc = cues.len();
            let tc = trans_map.len();
            let sid = sub_id;
            update_status(&|s| {
                s.state = "done".into();
                s.heard_until_sec = dur;
                s.heard_cues = hc;
                s.translated_cues = tc;
                s.output_path = out_path.clone();
                s.raw_srt_path = raw_srt_path.clone();
                s.sub_id = sid;
                s.can_export = hc > 0;
                s.message = format!("AI 听译完成：共听写 {hc} 句，已翻译 {tc} 句");
            });
            return;
        }
        if dur > 0.0 && win_end > dur {
            win_end = dur;
        }

        let (src, spans, kind) = lp_player::local_source();
        if src.is_empty() {
            update_status(&|s| {
                s.state = "error".into();
                s.message = "媒体源已断开，AI 听译已停止".into();
            });
            return;
        }

        if kind == "proxy" {
            let ok_win = lp_player::select_cached_time_window(&spans, dur, win_start);
            let Some((c_start, c_end)) = ok_win.filter(|&(cs, ce)| ce >= win_start + 3.0 && cs <= win_start + 2.0) else {
                let hc = cues.len();
                let tc = trans_map.len();
                update_status(&|s| {
                    s.state = "waiting_cache".into();
                    s.heard_cues = hc;
                    s.translated_cues = tc;
                    s.message = format!(
                        "等待本地缓存推进至 {}（已听写 {hc} 句 · 零额外流量）",
                        format_clock_sec(win_start)
                    );
                });
                if !sleep_asr(&ctx, Duration::from_secs(2)) {
                    return;
                }
                continue;
            };
            let _ = c_start;
            if win_end > c_end {
                win_end = c_end;
            }
        }

        let slice_dur = win_end - win_start;
        if slice_dur < 1.5 {
            if !sleep_asr(&ctx, Duration::from_secs(2)) {
                return;
            }
            continue;
        }

        {
            let hc = cues.len();
            let tc = trans_map.len();
            update_status(&|s| {
                s.state = "listening".into();
                s.heard_cues = hc;
                s.translated_cues = tc;
                s.message = format!(
                    "正在听写 {}~{}（已听写 {hc} 句 · 已翻译 {tc} 句）",
                    format_clock_sec(win_start),
                    format_clock_sec(win_end)
                );
            });
        }

        let mut pre_wav = String::new();
        if kind == "proxy" && win_start > 5.0 && dur > 0.0 {
            if let Some((r0, r1)) = binary_search_span_for_time(&spans, dur, win_start, win_end) {
                let ff = resolve_ffmpeg("");
                if !ff.is_empty() {
                    let nanos = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos();
                    let tmp_path = lp_paths::temp_dir().join(format!("asr-slice-{nanos}.wav"));
                    let hint = ((win_start - 10.0) / dur).max(r0);
                    let tmp_s = tmp_path.to_string_lossy().to_string();
                    if lp_player::extract_audio_from_cached_mkv_span(
                        &ff, &src, r0, r1, hint, win_start, slice_dur, &tmp_s,
                    )
                    .is_ok()
                    {
                        pre_wav = tmp_s;
                    } else {
                        let _ = fs::remove_file(&tmp_path);
                    }
                }
            }
        }

        let slice_res = transcribe_slice(
            &ctx,
            &SliceOptions {
                url: src.clone(),
                headers: HashMap::new(),
                start_sec: win_start,
                duration_sec: slice_dur,
                lang: lang.clone(),
                model,
                backend,
                gpu_render_active: gpu_active,
                engine_bin: String::new(),
                ffmpeg: String::new(),
                pre_extracted_wav: pre_wav.clone(),
            },
        );
        if !pre_wav.is_empty() {
            let _ = fs::remove_file(&pre_wav);
        }

        let (new_cues, resolved) = match slice_res {
            Ok(v) => v,
            Err(e) => {
                if ctx.is_cancelled() || !is_current() {
                    return;
                }
                if kind == "proxy" {
                    lp_bus::logf(
                        "warn",
                        &format!("AI 听译缓存切片 {win_start:.1}s~{win_end:.1}s 暂未就绪，等待重试: {e}"),
                    );
                    if !sleep_asr(&ctx, Duration::from_secs(2)) {
                        return;
                    }
                    continue;
                }
                update_status(&|s| {
                    s.state = "error".into();
                    s.message = format!("本地听写失败: {e}");
                });
                return;
            }
        };

        let overlap_start = win_start;
        let overlap_end = win_start + DEFAULT_WINDOW_OVERLAP_SEC;
        cues = merge_window_cues(&cues, &new_cues, overlap_start, overlap_end);
        save_asr_cue_cache(&cache_file, &cues);

        if do_translate && !cues.is_empty() {
            let mut pending_items = Vec::new();
            let mut pending_keys = Vec::new();
            for (i, c) in cues.iter().enumerate() {
                let key = format!("{:.2}|{:.2}|{}", c.start, c.end, c.text);
                if trans_map.contains_key(&key) {
                    continue;
                }
                pending_items.push(BatchItem {
                    id: i as i32,
                    t: c.text.clone(),
                });
                pending_keys.push(key);
            }
            if !pending_items.is_empty() {
                match tr_client.translate_batch(
                    &ctx,
                    &tr_cfg,
                    &BatchRequest {
                        media_title: media_title.clone(),
                        target_lang: tr_cfg.target_lang.clone(),
                        glossary: tr_cfg.glossary.clone(),
                        context: Vec::new(),
                        items: pending_items.clone(),
                    },
                ) {
                    Ok(res) => {
                        for (i, item) in pending_items.iter().enumerate() {
                            if let Some(txt) = res.get(&item.id).filter(|s| !s.trim().is_empty()) {
                                trans_map.insert(pending_keys[i].clone(), txt.clone());
                            }
                        }
                    }
                    Err(e) => {
                        lp_bus::logf(
                            "warn",
                            &format!("ASR 增量翻译失败（已保留原文上屏）: {e}"),
                        );
                    }
                }
            }
        }

        render_and_mount(&cues, &trans_map, &mut sub_id);

        {
            let hc = cues.len();
            let tc = trans_map.len();
            let sid = sub_id;
            let rb = resolved.as_str().to_string();
            update_status(&|s| {
                s.state = "listening".into();
                s.resolved_backend = rb.clone();
                s.heard_until_sec = win_end;
                s.heard_cues = hc;
                s.translated_cues = tc;
                s.output_path = out_path.clone();
                s.raw_srt_path = raw_srt_path.clone();
                s.sub_id = sid;
                s.can_export = hc > 0;
                s.message = if do_translate {
                    format!(
                        "已听写至 {} · 已翻译 {tc} 句（{}）",
                        format_clock_sec(win_end),
                        rb.to_ascii_uppercase()
                    )
                } else {
                    format!(
                        "已听写至 {} · 共 {hc} 句原文（{}）",
                        format_clock_sec(win_end),
                        rb.to_ascii_uppercase()
                    )
                };
            });
        }

        if kind == "proxy" && slice_dur < DEFAULT_WINDOW_STRIDE_SEC - 1.0 {
            anchor = win_end;
            win_idx = 0;
        } else {
            win_idx += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::window::*;

    #[test]
    fn fixed_window_overlap_dedup_and_sensevoice_parsing() {
        assert_eq!(build_window(0.0, 0, 30.0, 1.5), (0.0, 30.0));
        assert_eq!(build_window(0.0, 1, 30.0, 1.5), (28.5, 60.0));

        let ex = vec![Cue {
            start: 28.6,
            end: 30.0,
            text: "hello wor".into(),
        }];
        let inc = vec![Cue {
            start: 28.5,
            end: 30.4,
            text: "hello world!".into(),
        }];
        let merged = merge_window_cues(&ex, &inc, 28.5, 30.0);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].text, "hello world!");

        let raw = r#"log line
{"text":"你好世界。测试一下","tokens":["你","好","世","界","。","测","试"],"timestamps":[0.1,0.2,0.3,0.4,0.5,1.2,1.3]}"#
            .as_bytes();
        let cues = parse_sense_voice_output(raw);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "你好世界。");
        assert_eq!(cues[1].text, "测试");
    }
}
