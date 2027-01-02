//! AI 字幕实时翻译编排与 6 条 player.*Translate* 命令（对齐 core/player/translate.go）。

pub mod cache;
pub mod client;
pub mod config;
pub mod scheduler;
pub mod segment;
pub mod style;
pub mod subtitle;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

use lp_bus::{BusError, CmdCtx, E_INTERNAL, E_INVALID, E_NOTFOUND};

use cache::{
    CachedTranslations, MediaCueCache, MediaCueEntry, cache_dir, cache_key, cue_signature,
    load_cached_translations, load_media_cue_cache, media_cache_key, save_cached_translations,
    save_media_cue_cache, write_file_atomic,
};
use client::Client;
use config::{Config, LAYOUT_TRANS_BOTTOM, LAYOUT_TRANS_TOP, MODE_BILINGUAL, MODE_TARGET_ONLY};
use scheduler::{BatchConfig, ScheduleOptions, run_schedule};
use segment::split_long_cues;
use style::{
    CustomStyle, RenderOptions, emby_subtitle_filename, lookup_style, render_ass, render_srt,
};
use subtitle::{Cue, Document, parse_subtitle, should_apply_preset_style};

#[derive(Debug, Clone, Serialize)]
pub struct TranslateStatus {
    pub state: String,
    pub done: usize,
    pub total: usize,
    pub percent: f64,
    pub message: String,
    pub source: String,
    pub partial: bool,
    pub cached_end_sec: f64,
    pub track_id: i32,
    pub sub_id: i32,
    pub output_path: String,
    pub suggested_name: String,
    pub style_preset: i32,
    pub layout_order: String,
    pub bilingual_mode: String,
    pub force_style: bool,
    pub applied_preset: bool,
    pub can_export: bool,
}

impl Default for TranslateStatus {
    fn default() -> Self {
        Self {
            state: "idle".into(),
            done: 0,
            total: 0,
            percent: 0.0,
            message: String::new(),
            source: String::new(),
            partial: false,
            cached_end_sec: 0.0,
            track_id: 0,
            sub_id: 0,
            output_path: String::new(),
            suggested_name: String::new(),
            style_preset: 1,
            layout_order: LAYOUT_TRANS_TOP.into(),
            bilingual_mode: MODE_BILINGUAL.into(),
            force_style: false,
            applied_preset: false,
            can_export: false,
        }
    }
}

struct TranslateSession {
    epoch: u64,
    cancel: Option<CmdCtx>,
    status: TranslateStatus,
    doc: Option<Document>,
    trans: HashMap<i32, String>,
    track_lang: String,
    media_name: String,
    out_path: String,
    source_track_id: i32,
    sub_id: i32,
}

impl Default for TranslateSession {
    fn default() -> Self {
        Self {
            epoch: 0,
            cancel: None,
            status: TranslateStatus::default(),
            doc: None,
            trans: HashMap::new(),
            track_lang: String::new(),
            media_name: String::new(),
            out_path: String::new(),
            source_track_id: 0,
            sub_id: 0,
        }
    }
}

static AI_TRANS: OnceLock<Mutex<TranslateSession>> = OnceLock::new();

fn session() -> &'static Mutex<TranslateSession> {
    AI_TRANS.get_or_init(|| Mutex::new(TranslateSession::default()))
}

fn snapshot() -> TranslateStatus {
    session()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .status
        .clone()
}

fn emit_status() {
    let st = snapshot();
    lp_bus::emit("player.translateProgress", &st, "");
}

pub fn current_sub_id() -> i32 {
    session()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .sub_id
}

/// 取消进行中的 AI 翻译任务，并返回当前已挂载的 AI 字幕轨 ID（供 ASR 复用原地重载）。
pub fn cancel_for_asr_takeover() -> i32 {
    let (cancel, prev_sub) = {
        let mut g = session().lock().unwrap_or_else(|e| e.into_inner());
        g.epoch = g.epoch.wrapping_add(1);
        let c = g.cancel.take();
        (c, g.sub_id)
    };
    if let Some(c) = cancel {
        c.cancel();
    }
    prev_sub
}

/// 供 `lp-transcribe` 在听译产出一帧后同步状态，使 4 套样式热切换与 Emby 导出直接生效。
#[allow(clippy::too_many_arguments)]
pub fn sync_from_asr(
    doc: Document,
    trans: HashMap<i32, String>,
    track_lang: String,
    media_name: String,
    out_path: String,
    suggested_name: String,
    sub_id: i32,
    style_preset: i32,
    layout_order: String,
    bilingual_mode: String,
) {
    let mut g = session().lock().unwrap_or_else(|e| e.into_inner());
    g.doc = Some(doc);
    g.trans = trans;
    g.track_lang = track_lang;
    g.media_name = media_name;
    g.out_path = out_path.clone();
    g.sub_id = sub_id;
    g.status.output_path = out_path;
    g.status.suggested_name = suggested_name;
    g.status.sub_id = sub_id;
    g.status.style_preset = style_preset;
    g.status.layout_order = layout_order;
    g.status.bilingual_mode = bilingual_mode;
    g.status.applied_preset = true;
    g.status.can_export = true;
}

/// 切集或停播时取消进行中的 AI 翻译任务，避免把上一集字幕挂到下一集。
pub fn cancel_active_translation() {
    let cancel = {
        let mut g = session().lock().unwrap_or_else(|e| e.into_inner());
        g.epoch = g.epoch.wrapping_add(1);
        let c = g.cancel.take();
        g.doc = None;
        g.trans.clear();
        g.out_path.clear();
        g.source_track_id = 0;
        g.sub_id = 0;
        g.status = TranslateStatus::default();
        c
    };
    if let Some(c) = cancel {
        c.cancel();
    }
}

pub fn format_clock_sec(sec: f64) -> String {
    let total = sec.max(0.0) as i64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

pub fn resolve_media_base_name(explicit_title: &str) -> String {
    if let Some(t) = lp_player::current() {
        let name = t.source_name.trim();
        if !name.is_empty() {
            return name.to_string();
        }
    }
    if !explicit_title.trim().is_empty() {
        return explicit_title.trim().to_string();
    }
    let p = lp_player::get_play_url();
    if !p.is_empty() && !p.contains("://") {
        if let Some(name) = Path::new(&p).file_name().and_then(|s| s.to_str()) {
            if !name.is_empty() {
                return name.to_string();
            }
        }
    }
    let mt = lp_player::prop("media-title");
    if !mt.trim().is_empty() {
        return mt.trim().to_string();
    }
    "subtitle".into()
}

pub fn register_commands() {
    lp_player::register_cancel_hook(Arc::new(cancel_active_translation));

    lp_bus::register("player.translateSubtitle", |_ctx, _seq, a| {
        let p = lp_config::current().prefs_of().ai_translate_of();
        let mut cfg = Config::from_prefs(&p);
        if let Some(v) = a
            .get("style_preset")
            .and_then(|x| x.as_i64().or_else(|| x.as_f64().map(|f| f as i64)))
        {
            if (1..=4).contains(&v) {
                cfg.style_preset = v as i32;
            }
        }
        if let Some(v) = a.get("layout_order").and_then(Value::as_str) {
            if v == LAYOUT_TRANS_BOTTOM || v == LAYOUT_TRANS_TOP {
                cfg.layout_order = v.to_string();
            }
        }
        if let Some(v) = a.get("bilingual_mode").and_then(Value::as_str) {
            if v == MODE_BILINGUAL || v == MODE_TARGET_ONLY {
                cfg.bilingual_mode = v.to_string();
            }
        }
        if let Some(v) = a.get("force_style").and_then(Value::as_bool) {
            cfg.force_style = v;
        }
        if let Some(v) = a.get("target_lang").and_then(Value::as_str) {
            if !v.trim().is_empty() {
                cfg.target_lang = v.trim().to_string();
            }
        }
        cfg = cfg.normalized();
        if let Err(e) = cfg.validate() {
            return Err(BusError::new(E_INVALID, e));
        }

        let mut track_id = a
            .get("track_id")
            .and_then(|x| x.as_i64().or_else(|| x.as_f64().map(|f| f as i64)))
            .map(|v| v as i32)
            .unwrap_or(-1);
        let media_title = a
            .get("media_title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let start_pos = lp_player::prop_f("time-pos").max(0.0);

        let (prev_source_id, prev_sub_id) = {
            let g = session().lock().unwrap_or_else(|e| e.into_inner());
            (g.source_track_id, g.sub_id)
        };

        if track_id <= 0 {
            if let Ok(cur_sid) = lp_player::prop("sid").trim().parse::<i32>() {
                if cur_sid > 0 {
                    track_id = cur_sid;
                }
            }
        }
        let ai_dir = cache_dir();
        if track_id > 0 {
            if let Some(tr) = lp_player::lookup_sub_track(track_id) {
                if lp_player::is_ai_translated_track(&tr, prev_sub_id, &ai_dir) {
                    if prev_source_id > 0 {
                        track_id = prev_source_id;
                    } else if let Some(fb) =
                        Some(lp_player::find_first_non_ai_sub_track_id(prev_sub_id, &ai_dir))
                            .filter(|&id| id > 0)
                    {
                        track_id = fb;
                    } else {
                        return Err(BusError::new(
                            E_INVALID,
                            "当前选中的是 AI 翻译字幕轨，请先切回原始外语字幕轨后再翻译",
                        ));
                    }
                }
            }
        } else {
            if prev_source_id > 0 {
                if let Some(tr) = lp_player::lookup_sub_track(prev_source_id) {
                    if !lp_player::is_ai_translated_track(&tr, prev_sub_id, &ai_dir)
                        && !lp_player::is_bitmap_codec(&tr.codec)
                    {
                        track_id = prev_source_id;
                    }
                }
            }
            if track_id <= 0 {
                let fb = lp_player::find_first_non_ai_sub_track_id(prev_sub_id, &ai_dir);
                if fb > 0 {
                    track_id = fb;
                }
            }
        }

        let task_ctx = CmdCtx::new();
        let (old_cancel, my_gen) = {
            let mut g = session().lock().unwrap_or_else(|e| e.into_inner());
            let old = g.cancel.replace(task_ctx.clone());
            g.epoch = g.epoch.wrapping_add(1);
            let epoch = g.epoch;
            g.doc = None;
            g.trans.clear();
            g.out_path.clear();
            g.status = TranslateStatus {
                state: "extracting".into(),
                message: "正在提取字幕轨…".into(),
                track_id,
                sub_id: prev_sub_id,
                style_preset: cfg.style_preset,
                layout_order: cfg.layout_order.clone(),
                bilingual_mode: cfg.bilingual_mode.clone(),
                force_style: cfg.force_style,
                ..Default::default()
            };
            (old, epoch)
        };
        if let Some(c) = old_cancel {
            c.cancel();
        }
        emit_status();

        let _ = std::thread::Builder::new()
            .name("lp-ai-translate".into())
            .spawn(move || {
                run_translation_job(task_ctx, my_gen, track_id, media_title, start_pos, cfg);
            });
        Ok(serde_json::to_value(snapshot()).unwrap())
    });

    lp_bus::register("player.cancelTranslate", |_ctx, _seq, _a| {
        let (cancel, st) = {
            let mut g = session().lock().unwrap_or_else(|e| e.into_inner());
            let c = g.cancel.take();
            if g.status.state == "extracting" || g.status.state == "translating" {
                g.status.state = "canceled".into();
                g.status.message = "已取消 AI 翻译".into();
            }
            (c, g.status.clone())
        };
        if let Some(c) = cancel {
            c.cancel();
        }
        emit_status();
        Ok(serde_json::to_value(st).unwrap())
    });

    lp_bus::register("player.translateStatus", |_ctx, _seq, _a| {
        Ok(serde_json::to_value(snapshot()).unwrap())
    });

    lp_bus::register("player.restyleTranslatedSub", |_ctx, _seq, a| {
        let ai = lp_config::update_prefs(false, |p| {
            let mut ai = p.ai_translate_of();

            if let Some(v) = a
                .get("style_preset")
                .and_then(|x| x.as_i64().or_else(|| x.as_f64().map(|f| f as i64)))
            {
                if (1..=4).contains(&v) {
                    ai.style_preset = v as i32;
                }
            }
            if let Some(v) = a.get("layout_order").and_then(Value::as_str) {
                if v == LAYOUT_TRANS_BOTTOM || v == LAYOUT_TRANS_TOP {
                    ai.layout_order = v.to_string();
                }
            }
            if let Some(v) = a.get("bilingual_mode").and_then(Value::as_str) {
                if v == MODE_BILINGUAL || v == MODE_TARGET_ONLY {
                    ai.bilingual_mode = v.to_string();
                }
            }
            if let Some(v) = a.get("force_style").and_then(Value::as_bool) {
                ai.force_style = v;
            }
            ai = ai.clamped();
            p.ai_translate = Some(ai.clone());
            ai
        })
        .unwrap_or_else(|_| lp_config::current().prefs_of().ai_translate_of());

        let (doc_opt, trans, track_lang, media_name, mut out_path, mut sub_id) = {
            let mut g = session().lock().unwrap_or_else(|e| e.into_inner());
            g.status.style_preset = ai.style_preset;
            g.status.layout_order = ai.layout_order.clone();
            g.status.bilingual_mode = ai.bilingual_mode.clone();
            g.status.force_style = ai.force_style;
            (
                g.doc.clone(),
                g.trans.clone(),
                g.track_lang.clone(),
                g.media_name.clone(),
                g.out_path.clone(),
                g.sub_id,
            )
        };

        let Some(doc) = doc_opt.filter(|_| !trans.is_empty()) else {
            let st = snapshot();
            emit_status();
            return Ok(serde_json::to_value(st).unwrap());
        };

        let apply_preset = should_apply_preset_style(&doc, &track_lang, ai.force_style);
        let cs = CustomStyle::from_prefs(&ai);
        let ass_text = render_ass(
            &doc,
            &trans,
            &RenderOptions {
                style_preset: ai.style_preset,
                layout_order: &ai.layout_order,
                bilingual_mode: &ai.bilingual_mode,
                apply_preset,
                title: &media_name,
                custom_style: Some(&cs),
            },
        );
        if out_path.is_empty() {
            let src_lang = first_non_empty(&track_lang, &doc.detected_src_lang);
            let suggested = emby_subtitle_filename(
                &media_name,
                &ai.target_lang,
                src_lang,
                ai.bilingual_mode != MODE_TARGET_ONLY,
                "ass",
            );
            out_path = cache_dir().join(suggested).to_string_lossy().to_string();
        }
        write_file_atomic(Path::new(&out_path), ass_text.as_bytes())
            .map_err(|e| BusError::new(E_INTERNAL, format!("重新写入样式字幕失败: {e}")))?;

        let preset_name = lookup_style(ai.style_preset).name;
        sub_id = lp_player::mount_or_reload_ai_sub_track(&out_path, preset_name, sub_id);

        let st = {
            let mut g = session().lock().unwrap_or_else(|e| e.into_inner());
            g.out_path = out_path.clone();
            g.sub_id = sub_id;
            g.status.output_path = out_path;
            g.status.sub_id = sub_id;
            g.status.applied_preset = apply_preset;
            g.status.message = format!("已切换为「{preset_name}」");
            g.status.clone()
        };
        emit_status();
        Ok(serde_json::to_value(st).unwrap())
    });

    lp_bus::register("player.exportTranslatedSub", |_ctx, _seq, a| {
        let mut format = a
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("ass")
            .trim()
            .to_ascii_lowercase();
        if format != "srt" {
            format = "ass".into();
        }
        let dst_arg = a
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();

        let (doc_opt, trans, st, track_lang, media_name) = {
            let g = session().lock().unwrap_or_else(|e| e.into_inner());
            (
                g.doc.clone(),
                g.trans.clone(),
                g.status.clone(),
                g.track_lang.clone(),
                g.media_name.clone(),
            )
        };
        let Some(doc) = doc_opt.filter(|_| !trans.is_empty()) else {
            return Err(BusError::new(
                E_NOTFOUND,
                "当前没有可导出的 AI 翻译字幕，请先完成翻译",
            ));
        };

        let ai = lp_config::current().prefs_of().ai_translate_of();
        let bilingual = st.bilingual_mode != MODE_TARGET_ONLY;
        let src_lang = first_non_empty(&track_lang, &doc.detected_src_lang);
        let suggested =
            emby_subtitle_filename(&media_name, &ai.target_lang, src_lang, bilingual, &format);

        let dst_path = if dst_arg.is_empty() {
            default_export_dir().join(&suggested)
        } else {
            let p = PathBuf::from(&dst_arg);
            if p.is_dir() {
                p.join(&suggested)
            } else {
                p
            }
        };

        let content = if format == "srt" {
            render_srt(&doc, &trans, bilingual, &st.layout_order)
        } else {
            let apply_preset = should_apply_preset_style(&doc, &track_lang, st.force_style);
            let cs = CustomStyle::from_prefs(&ai);
            render_ass(
                &doc,
                &trans,
                &RenderOptions {
                    style_preset: st.style_preset,
                    layout_order: &st.layout_order,
                    bilingual_mode: &st.bilingual_mode,
                    apply_preset,
                    title: &media_name,
                    custom_style: Some(&cs),
                },
            )
        };
        write_file_atomic(&dst_path, content.as_bytes())
            .map_err(|e| BusError::new(E_INTERNAL, format!("导出字幕失败: {e}")))?;

        let filename = dst_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&suggested)
            .to_string();
        Ok(json!({
            "path": dst_path.to_string_lossy(),
            "filename": filename,
            "format": format,
            "size": content.len(),
        }))
    });

    lp_bus::register("player.openTranslatedSubFolder", |_ctx, _seq, a| {
        let mut target_path = a
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if target_path.is_empty() {
            target_path = session()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .out_path
                .clone();
        }
        if target_path.is_empty() {
            let dir = cache_dir();
            let _ = fs::create_dir_all(&dir);
            target_path = dir.to_string_lossy().to_string();
        }
        reveal_in_explorer(&target_path)
            .map_err(|e| BusError::new(E_INTERNAL, format!("打开文件夹失败: {e}")))?;
        Ok(json!({"opened": target_path}))
    });
}

fn run_translation_job(
    ctx: CmdCtx,
    my_gen: u64,
    track_id: i32,
    media_title: String,
    start_pos: f64,
    cfg: Config,
) {
    let is_stale = || -> bool {
        session()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .epoch
            != my_gen
    };
    let fail_job = |msg: String| {
        if is_stale() {
            return;
        }
        {
            let mut g = session().lock().unwrap_or_else(|e| e.into_inner());
            g.status.state = "error".into();
            g.status.message = msg;
            g.cancel = None;
        }
        emit_status();
    };

    let init_hint = if start_pos > 20.0 {
        start_pos - 15.0
    } else {
        0.0
    };
    let mut ext = match lp_player::extract_subtitle_by_track_id_with_opts(track_id, false, init_hint)
    {
        Ok(e) => e,
        Err(e) => {
            if ctx.is_cancelled() {
                return;
            }
            fail_job(e.msg);
            return;
        }
    };
    if is_stale() || ctx.is_cancelled() {
        return;
    }

    let mut doc = match parse_subtitle(&ext.text, &ext.format) {
        Ok(d) => d,
        Err(e) => {
            fail_job(format!("解析字幕失败: {e}"));
            return;
        }
    };

    let media_name = resolve_media_base_name(&media_title);
    let apply_preset = should_apply_preset_style(&doc, &ext.track_lang, cfg.force_style);
    if apply_preset {
        split_long_cues(&mut doc);
    }
    let bilingual = cfg.bilingual_mode != MODE_TARGET_ONLY;
    let src_lang = first_non_empty(&ext.track_lang, &doc.detected_src_lang).to_string();
    let suggested_name =
        emby_subtitle_filename(&media_name, &cfg.target_lang, &src_lang, bilingual, "ass");

    let cdir = cache_dir();
    let _ = fs::create_dir_all(&cdir);
    let out_path = cdir.join(&suggested_name).to_string_lossy().to_string();
    let ckey = cache_key(Some(&doc), &cfg.target_lang, &cfg.glossary);
    let mkey = media_cache_key(&media_name, &src_lang, &cfg.target_lang, &cfg.glossary);
    let media_cache = Arc::new(Mutex::new(load_media_cue_cache(&cdir, &mkey)));

    let mut initial_trans: HashMap<i32, String> = HashMap::new();
    let mut cache_hit_complete = false;
    if let Some(cached) = load_cached_translations(&cdir, &ckey) {
        for (k, v) in cached.translations {
            if !v.is_empty() {
                initial_trans.insert(k, v);
            }
        }
        cache_hit_complete = cached.complete;
    }
    {
        let mc = media_cache.lock().unwrap_or_else(|e| e.into_inner());
        if ext.partial && !doc.has_complex_ass && !mc.entries.is_empty() {
            hydrate_doc_from_media_cache(&mut doc, &mut initial_trans, &mc);
        } else {
            hydrate_trans_from_media_cache(&doc, &mut initial_trans, &mc);
        }
    }

    let flush_media_cache = {
        let media_cache = Arc::clone(&media_cache);
        let cdir = cdir.clone();
        let mkey = mkey.clone();
        let target_lang = cfg.target_lang.clone();
        Arc::new(move |cur_doc: &Document, snap: &HashMap<i32, String>| {
            if cur_doc.has_complex_ass {
                return;
            }
            let mut mc = media_cache.lock().unwrap_or_else(|e| e.into_inner());
            mc.target_lang = target_lang.clone();
            let mut updated = false;
            for c in &cur_doc.cues {
                if c.skip_translate || c.text.trim().is_empty() {
                    continue;
                }
                let sig = cue_signature(c);
                let tr = snap
                    .get(&c.index)
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                let need_put = match mc.entries.get(&sig) {
                    None => true,
                    Some(prev) => !tr.is_empty() && prev.tr != tr,
                };
                if need_put {
                    mc.entries.insert(
                        sig,
                        MediaCueEntry {
                            s: c.start_sec,
                            e: c.end_sec,
                            t: c.text.clone(),
                            p: c.prefix_tags.clone(),
                            tr,
                        },
                    );
                    updated = true;
                }
            }
            if updated {
                let _ = save_media_cue_cache(&cdir, &mkey, &mc);
            }
        })
    };

    let total_cues = count_translatable_cues(&doc);
    {
        let mut g = session().lock().unwrap_or_else(|e| e.into_inner());
        if g.epoch != my_gen {
            return;
        }
        g.doc = Some(doc.clone());
        g.source_track_id = ext.track_id;
        g.track_lang = ext.track_lang.clone();
        g.media_name = media_name.clone();
        g.out_path = out_path.clone();
        g.status.state = "translating".into();
        g.status.source = ext.source.clone();
        g.status.partial = ext.partial;
        g.status.cached_end_sec = ext.cached_end_sec;
        g.status.track_id = ext.track_id;
        g.status.total = total_cues;
        g.status.output_path = out_path.clone();
        g.status.suggested_name = suggested_name.clone();
        g.status.applied_preset = apply_preset;
        g.status.message = "字幕提取完成，正在翻译当前播放段…".into();
    }
    emit_status();

    // 串行化并发翻译批次对 .ass 文件的写盘与 mpv 重载，并按单调进度做 1.5s 节流（首批与终批立即生效），防乱序覆写与磁盘/sub-reload 抖动
    let write_gate = Arc::new(Mutex::new((0usize, Option::<Instant>::None)));
    let mount_or_reload = {
        let track_lang = ext.track_lang.clone();
        let media_name = media_name.clone();
        let out_path = out_path.clone();
        let write_gate = Arc::clone(&write_gate);
        Arc::new(
            move |cur_doc: &Document,
                  snap: &HashMap<i32, String>,
                  done: usize,
                  total: usize,
                  partial: bool,
                  cached_end: f64| {
                let _write_guard = write_gate.lock().unwrap_or_else(|e| e.into_inner());
                let (style_preset, layout_order, bilingual_mode, force_style, mut cur_sub_id) = {
                    let g = session().lock().unwrap_or_else(|e| e.into_inner());
                    if g.epoch != my_gen {
                        return;
                    }
                    // 忽略并发早批迟到的旧进度快照，禁止回退覆盖更新结果
                    if done < g.status.done && done < total {
                        return;
                    }
                    (
                        g.status.style_preset,
                        g.status.layout_order.clone(),
                        g.status.bilingual_mode.clone(),
                        g.status.force_style,
                        g.sub_id,
                    )
                };

                let cur_apply_preset = should_apply_preset_style(cur_doc, &track_lang, force_style);
                let live_ai = lp_config::current_prefs().ai_translate_of();
                let cs = CustomStyle::from_prefs(&live_ai);
                let ass_text = render_ass(
                    cur_doc,
                    snap,
                    &RenderOptions {
                        style_preset,
                        layout_order: &layout_order,
                        bilingual_mode: &bilingual_mode,
                        apply_preset: cur_apply_preset,
                        title: &media_name,
                        custom_style: Some(&cs),
                    },
                );
                if let Err(e) = write_file_atomic(Path::new(&out_path), ass_text.as_bytes()) {
                    lp_bus::logf("warn", &format!("写 AI 翻译字幕缓存失败: {e}"));
                    return;
                }
                cur_sub_id = lp_player::mount_or_reload_ai_sub_track(
                    &out_path,
                    lookup_style(style_preset).name,
                    cur_sub_id,
                );

                let pct = if total > 0 {
                    ((done as f64) * 100.0 / (total as f64)).min(100.0)
                } else {
                    0.0
                };
                {
                    let mut g = session().lock().unwrap_or_else(|e| e.into_inner());
                    if g.epoch != my_gen {
                        return;
                    }
                    g.doc = Some(cur_doc.clone());
                    g.trans = snap.clone();
                    g.sub_id = cur_sub_id;
                    g.status.sub_id = cur_sub_id;
                    g.status.done = done;
                    g.status.total = total;
                    g.status.percent = pct;
                    g.status.partial = partial;
                    g.status.cached_end_sec = cached_end;
                    g.status.applied_preset = cur_apply_preset;
                    g.status.can_export = !snap.is_empty();
                    if done < total {
                        g.status.message = if partial {
                            format!(
                                "翻译中（已缓冲至 {}）：{done} / {total} 句",
                                format_clock_sec(cached_end)
                            )
                        } else {
                            format!("翻译中：{done} / {total} 句（已挂载实时预览）")
                        };
                    }
                }
                emit_status();
            },
        )
    };

    if cache_hit_complete && !initial_trans.is_empty() {
        mount_or_reload(
            &doc,
            &initial_trans,
            total_cues,
            total_cues,
            false,
            ext.cached_end_sec,
        );
        {
            let mut g = session().lock().unwrap_or_else(|e| e.into_inner());
            if g.epoch == my_gen {
                g.status.state = "done".into();
                g.status.percent = 100.0;
                g.status.message = format!("已命中本地缓存（共 {total_cues} 句，秒开）");
                g.status.can_export = true;
                g.cancel = None;
            }
        }
        emit_status();
        return;
    }

    let get_live_pos: scheduler::PosFn = Arc::new(|| lp_player::prop_f("time-pos").max(0.0));
    let mut res = {
        let doc_cb = doc.clone();
        let mount_cb = Arc::clone(&mount_or_reload);
        let flush_cb = Arc::clone(&flush_media_cache);
        let partial0 = ext.partial;
        let cached_end0 = ext.cached_end_sec;
        let throttle_st = Arc::new(Mutex::new((0usize, Option::<Instant>::None)));
        match run_schedule(
            &ctx,
            ScheduleOptions {
                doc: doc.clone(),
                config: cfg.clone(),
                media_title: media_name.clone(),
                start_pos_sec: start_pos,
                get_pos_sec: Some(Arc::clone(&get_live_pos)),
                max_end_sec: 0.0,
                initial_trans,
                batch: BatchConfig::default(),
                client: Client::new(),
                on_batch_done: Some(Arc::new(move |snap, done, total, first| {
                    let should_flush = {
                        let mut g = throttle_st.lock().unwrap_or_else(|e| e.into_inner());
                        if done < g.0 && done < total {
                            false
                        } else if first
                            || done >= total
                            || g.1.map(|t| t.elapsed() >= Duration::from_millis(1500)).unwrap_or(true)
                        {
                            g.0 = g.0.max(done);
                            g.1 = Some(Instant::now());
                            true
                        } else {
                            false
                        }
                    };
                    if should_flush {
                        mount_cb(&doc_cb, &snap, done, total, partial0, cached_end0);
                        flush_cb(&doc_cb, &snap);
                    }
                })),
            },
        ) {
            Ok(r) => r,
            Err(e) => {
                if e.is_canceled() || ctx.is_cancelled() {
                    return;
                }
                fail_job(format!("AI 翻译失败: {e}"));
                return;
            }
        }
    };
    if is_stale() {
        return;
    }

    let mut all_trans = res.translations.clone();
    flush_media_cache(&doc, &all_trans);
    mount_or_reload(
        &doc,
        &all_trans,
        res.translated,
        res.total,
        ext.partial,
        ext.cached_end_sec,
    );

    if ext.partial && ext.source == "cached_ffmpeg" {
        let mut covered: Vec<(f64, f64)> = Vec::new();
        if ext.cached_end_sec > ext.cached_start_sec {
            covered = merge_time_interval(covered, ext.cached_start_sec, ext.cached_end_sec);
        }
        let mut last_emit_done = usize::MAX;
        let mut last_emit_end = -1.0f64;
        let mut last_emit_state = String::new();

        loop {
            let mut cur_end = max_covered_end(&covered, ext.cached_end_sec);
            let done_now = all_trans.len();
            let should_emit = last_emit_state != "translating"
                || done_now != last_emit_done
                || (cur_end - last_emit_end).abs() >= 1.0;
            if should_emit {
                last_emit_state = "translating".into();
                last_emit_done = done_now;
                last_emit_end = cur_end;
                let tot = count_translatable_cues(&doc);
                {
                    let mut g = session().lock().unwrap_or_else(|e| e.into_inner());
                    if g.epoch == my_gen {
                        g.status.state = "translating".into();
                        g.status.done = done_now;
                        g.status.total = tot;
                        g.status.partial = true;
                        g.status.cached_end_sec = cur_end;
                        g.status.message = format!(
                            "已翻译 {done_now} 句（覆盖至 {}），随播放/缓冲自动续译中…",
                            format_clock_sec(cur_end)
                        );
                    }
                }
                emit_status();
            }

            if !sleep_poll(&ctx, Duration::from_secs(2)) || is_stale() {
                return;
            }

            let (_src, spans, kind) = lp_player::local_source();
            if kind != "proxy" || spans.is_empty() {
                continue;
            }
            let dur = lp_player::prop_f("duration");
            let cur_pos = get_live_pos();
            let Some((t_start, t_end)) = lp_player::select_cached_time_window(&spans, dur, cur_pos)
            else {
                continue;
            };

            let iv_opt = find_time_interval(&covered, cur_pos);
            let (need_extract, resume_hint) = match iv_opt {
                None => (
                    true,
                    if cur_pos > t_start + 20.0 {
                        cur_pos - 15.0
                    } else {
                        0.0
                    },
                ),
                Some((_, iv_end))
                    if t_end > iv_end + 5.0 || (cur_pos > iv_end - 12.0 && t_end > iv_end + 1.0) =>
                {
                    (
                        true,
                        if iv_end > t_start + 20.0 {
                            iv_end - 15.0
                        } else {
                            0.0
                        },
                    )
                }
                _ => (false, 0.0),
            };

            if !need_extract {
                if dur > 0.0
                    && covered.len() == 1
                    && covered[0].0 <= 5.0
                    && covered[0].1 >= dur - 5.0
                    && !has_untranslated_cues(&doc, &all_trans)
                {
                    ext.partial = false;
                    break;
                }
                if has_untranslated_near(&doc, &all_trans, cur_pos) {
                    let doc_cb = doc.clone();
                    let mount_cb = Arc::clone(&mount_or_reload);
                    let flush_cb = Arc::clone(&flush_media_cache);
                    if let Ok(r2) = run_schedule(
                        &ctx,
                        ScheduleOptions {
                            doc: doc.clone(),
                            config: cfg.clone(),
                            media_title: media_name.clone(),
                            start_pos_sec: cur_pos,
                            get_pos_sec: Some(Arc::clone(&get_live_pos)),
                            max_end_sec: 0.0,
                            initial_trans: all_trans.clone(),
                            batch: BatchConfig::default(),
                            client: Client::new(),
                            on_batch_done: Some(Arc::new(move |snap, done, total, _first| {
                                mount_cb(&doc_cb, &snap, done, total, true, cur_end);
                                flush_cb(&doc_cb, &snap);
                            })),
                        },
                    ) {
                        all_trans = r2.translations.clone();
                        res = r2;
                        flush_media_cache(&doc, &all_trans);
                        mount_or_reload(&doc, &all_trans, res.translated, res.total, true, cur_end);
                    }
                }
                continue;
            }

            let new_ext = match lp_player::extract_subtitle_by_track_id_with_opts(
                ext.track_id,
                true,
                resume_hint,
            ) {
                Ok(e) => e,
                Err(_) => {
                    if ctx.is_cancelled() {
                        return;
                    }
                    continue;
                }
            };
            if new_ext.cached_end_sec > new_ext.cached_start_sec {
                covered = merge_time_interval(covered, new_ext.cached_start_sec, new_ext.cached_end_sec);
            }
            cur_end = max_covered_end(&covered, cur_end);

            let Ok(mut new_doc) = parse_subtitle(&new_ext.text, &new_ext.format) else {
                continue;
            };
            if apply_preset {
                split_long_cues(&mut new_doc);
            }
            let added = merge_extracted_cues(&mut doc, &mut all_trans, &new_doc);
            if added > 0 {
                let mc = media_cache.lock().unwrap_or_else(|e| e.into_inner());
                hydrate_trans_from_media_cache(&doc, &mut all_trans, &mc);
            }

            if added > 0 || has_untranslated_near(&doc, &all_trans, cur_pos) {
                let doc_cb = doc.clone();
                let mount_cb = Arc::clone(&mount_or_reload);
                let flush_cb = Arc::clone(&flush_media_cache);
                let new_partial = new_ext.partial;
                match run_schedule(
                    &ctx,
                    ScheduleOptions {
                        doc: doc.clone(),
                        config: cfg.clone(),
                        media_title: media_name.clone(),
                        start_pos_sec: cur_pos,
                        get_pos_sec: Some(Arc::clone(&get_live_pos)),
                        max_end_sec: 0.0,
                        initial_trans: all_trans.clone(),
                        batch: BatchConfig::default(),
                        client: Client::new(),
                        on_batch_done: Some(Arc::new(move |snap, done, total, _first| {
                            mount_cb(&doc_cb, &snap, done, total, new_partial, cur_end);
                            flush_cb(&doc_cb, &snap);
                        })),
                    },
                ) {
                    Ok(r2) => {
                        all_trans = r2.translations.clone();
                        res = r2;
                        flush_media_cache(&doc, &all_trans);
                        mount_or_reload(
                            &doc,
                            &all_trans,
                            res.translated,
                            res.total,
                            new_ext.partial,
                            cur_end,
                        );
                    }
                    Err(e) => {
                        if e.is_canceled() || ctx.is_cancelled() {
                            return;
                        }
                        lp_bus::logf("warn", &format!("缓存增量续译本批失败，稍后重试: {e}"));
                        continue;
                    }
                }
            }

            if !new_ext.partial
                && dur > 0.0
                && covered.len() == 1
                && covered[0].0 <= 5.0
                && covered[0].1 >= dur - 5.0
            {
                ext.partial = false;
                break;
            }
        }
    }

    if res.complete && !ext.partial {
        let final_key = cache_key(Some(&doc), &cfg.target_lang, &cfg.glossary);
        let _ = save_cached_translations(
            &cdir,
            &final_key,
            &CachedTranslations {
                target_lang: cfg.target_lang.clone(),
                total_cues: res.total,
                complete: true,
                translations: all_trans.clone(),
            },
        );
    }

    let msg = format!("AI 翻译完成（共 {} 句）", res.translated);
    {
        let mut g = session().lock().unwrap_or_else(|e| e.into_inner());
        if g.epoch == my_gen {
            g.doc = Some(doc);
            g.trans = all_trans.clone();
            g.status.state = "done".into();
            g.status.done = res.translated;
            g.status.total = res.total;
            g.status.percent = 100.0;
            g.status.partial = false;
            g.status.message = msg;
            g.status.can_export = !all_trans.is_empty();
            g.cancel = None;
        }
    }
    emit_status();
}

fn sleep_poll(ctx: &CmdCtx, d: Duration) -> bool {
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

fn first_non_empty<'a>(a: &'a str, b: &'a str) -> &'a str {
    if !a.trim().is_empty() { a } else { b }
}

fn merge_extracted_cues(
    base: &mut Document,
    base_trans: &mut HashMap<i32, String>,
    incoming: &Document,
) -> usize {
    if incoming.cues.is_empty() {
        return 0;
    }
    let mut existing: Vec<(Cue, String)> = base
        .cues
        .iter()
        .map(|c| (c.clone(), base_trans.get(&c.index).cloned().unwrap_or_default()))
        .collect();

    let mut added = 0usize;
    for nc in &incoming.cues {
        let nt = nc.text.trim();
        if nt.is_empty() {
            continue;
        }
        let dup = existing.iter().any(|(ex, _)| {
            (ex.start_sec - nc.start_sec).abs() <= 0.15
                && (ex.end_sec - nc.end_sec).abs() <= 0.25
                && ex.text.trim() == nt
        });
        if !dup {
            existing.push((nc.clone(), String::new()));
            added += 1;
        }
    }
    if added == 0 {
        return 0;
    }

    existing.sort_by(|a, b| {
        a.0.start_sec
            .total_cmp(&b.0.start_sec)
            .then_with(|| a.0.end_sec.total_cmp(&b.0.end_sec))
    });

    base_trans.clear();
    base.cues = existing
        .into_iter()
        .enumerate()
        .map(|(i, (mut cue, tr))| {
            cue.index = (i + 1) as i32;
            if !tr.is_empty() {
                base_trans.insert(cue.index, tr);
            }
            cue
        })
        .collect();
    added
}

fn merge_time_interval(mut list: Vec<(f64, f64)>, s: f64, e: f64) -> Vec<(f64, f64)> {
    if e <= s {
        return list;
    }
    list.push((s, e));
    list.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(list.len());
    for iv in list {
        if let Some(last) = merged.last_mut() {
            if iv.0 <= last.1 + 2.0 {
                if iv.1 > last.1 {
                    last.1 = iv.1;
                }
                continue;
            }
        }
        merged.push(iv);
    }
    merged
}

fn find_time_interval(list: &[(f64, f64)], pos: f64) -> Option<(f64, f64)> {
    list.iter()
        .copied()
        .find(|&(s, e)| pos >= s - 2.0 && pos <= e + 2.0)
}

fn max_covered_end(list: &[(f64, f64)], fallback: f64) -> f64 {
    list.iter().map(|&(_, e)| e).fold(fallback, f64::max)
}

fn hydrate_trans_from_media_cache(
    doc: &Document,
    trans: &mut HashMap<i32, String>,
    cache: &MediaCueCache,
) {
    if cache.entries.is_empty() {
        return;
    }
    for c in &doc.cues {
        if c.skip_translate
            || c.text.trim().is_empty()
            || trans.get(&c.index).map(|s| !s.is_empty()).unwrap_or(false)
        {
            continue;
        }
        if let Some(e) = cache.entries.get(&cue_signature(c)) {
            if !e.tr.trim().is_empty() {
                trans.insert(c.index, e.tr.clone());
            }
        }
    }
}

fn hydrate_doc_from_media_cache(
    doc: &mut Document,
    trans: &mut HashMap<i32, String>,
    cache: &MediaCueCache,
) {
    if cache.entries.is_empty() {
        return;
    }
    hydrate_trans_from_media_cache(doc, trans, cache);
    let mut cached_doc = Document {
        format: doc.format.clone(),
        detected_src_lang: doc.detected_src_lang.clone(),
        ..Default::default()
    };
    for e in cache.entries.values() {
        if e.t.trim().is_empty() || e.tr.trim().is_empty() {
            continue;
        }
        cached_doc.cues.push(Cue {
            start_sec: e.s,
            end_sec: e.e,
            text: e.t.clone(),
            raw_text: e.t.clone(),
            prefix_tags: e.p.clone(),
            ..Default::default()
        });
    }
    if cached_doc.cues.is_empty() {
        return;
    }
    merge_extracted_cues(doc, trans, &cached_doc);
    hydrate_trans_from_media_cache(doc, trans, cache);
}

fn has_untranslated_cues(doc: &Document, trans: &HashMap<i32, String>) -> bool {
    doc.cues.iter().any(|c| {
        !c.skip_translate
            && !c.text.trim().is_empty()
            && trans.get(&c.index).map(String::is_empty).unwrap_or(true)
    })
}

fn has_untranslated_near(doc: &Document, trans: &HashMap<i32, String>, pos: f64) -> bool {
    doc.cues.iter().any(|c| {
        !c.skip_translate
            && !c.text.trim().is_empty()
            && trans.get(&c.index).map(String::is_empty).unwrap_or(true)
            && c.end_sec >= pos - 5.0
            && c.start_sec <= pos + 90.0
    })
}

fn count_translatable_cues(doc: &Document) -> usize {
    doc.cues
        .iter()
        .filter(|c| !c.skip_translate && !c.text.trim().is_empty())
        .count()
}

fn default_export_dir() -> PathBuf {
    #[cfg(windows)]
    let home = std::env::var("USERPROFILE").ok();
    #[cfg(not(windows))]
    let home = std::env::var("HOME").ok();
    if let Some(h) = home.filter(|s| !s.is_empty()) {
        let dl = PathBuf::from(&h).join("Downloads");
        if dl.is_dir() {
            return dl;
        }
        return PathBuf::from(h);
    }
    cache_dir()
}

fn reveal_in_explorer(p: &str) -> Result<(), String> {
    let clean = PathBuf::from(p);
    let is_file = fs::metadata(&clean).map(|m| m.is_file()).unwrap_or(false);
    #[cfg(windows)]
    {
        if is_file {
            Command::new("explorer.exe")
                .arg(format!("/select,{}", clean.display()))
                .spawn()
                .map_err(|e| e.to_string())?;
        } else {
            Command::new("explorer.exe")
                .arg(&clean)
                .spawn()
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        if is_file {
            Command::new("open")
                .args(["-R", &clean.to_string_lossy()])
                .spawn()
                .map_err(|e| e.to_string())?;
        } else {
            Command::new("open")
                .arg(&clean)
                .spawn()
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        let dir = if is_file {
            clean.parent().unwrap_or(&clean).to_path_buf()
        } else {
            clean
        };
        Command::new("xdg-open")
            .arg(&dir)
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{BatchItem, parse_batch_reply};

    #[test]
    fn parse_srt_render_ass_and_emby_naming() {
        let raw = "1\n00:00:01,000 --> 00:00:04,500\nHello world!\n\n2\n00:00:05,000 --> 00:00:08,000\nHow are you?\n";
        let doc = parse_subtitle(raw, "srt").unwrap();
        assert_eq!(doc.cues.len(), 2);
        assert_eq!(doc.detected_src_lang, "eng");

        let mut trans = HashMap::new();
        trans.insert(1, "你好世界！".to_string());
        trans.insert(2, "你好吗？".to_string());

        let ass = render_ass(
            &doc,
            &trans,
            &RenderOptions {
                style_preset: 1,
                layout_order: LAYOUT_TRANS_TOP,
                bilingual_mode: MODE_BILINGUAL,
                apply_preset: true,
                title: "TestShow",
                custom_style: None,
            },
        );
        assert!(ass.contains("[V4+ Styles]"));
        assert!(ass.contains("你好世界！"));
        assert_eq!(
            emby_subtitle_filename("Show.S01E01.mkv", "zh-CN", "eng", true, "ass"),
            "Show.S01E01.chs_eng.ass"
        );
    }

    #[test]
    fn parse_batch_reply_accepts_fenced_and_object_wrappers() {
        let items = vec![
            BatchItem { id: 1, t: "Hi".into() },
            BatchItem { id: 2, t: "Bye".into() },
        ];
        let fenced = "```json\n[{\"id\":1,\"t\":\"嗨\"},{\"id\":2,\"t\":\"再见\"}]\n```";
        let got = parse_batch_reply(fenced, &items).unwrap();
        assert_eq!(got[&1], "嗨");
        assert_eq!(got[&2], "再见");
    }
}
