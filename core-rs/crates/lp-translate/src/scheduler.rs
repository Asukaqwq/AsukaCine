//! 按播放位置优先 + 实时 Seek 动态重排 + 并发推进的翻译调度器（对齐 core/translate/scheduler.go）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use lp_bus::CmdCtx;

use crate::client::{BatchItem, BatchRequest, Client, ContextLine, TranslateError};
use crate::config::Config;
use crate::subtitle::{Cue, Document};

#[derive(Debug, Clone, Copy)]
pub struct BatchConfig {
    pub max_items_per_batch: usize,
    pub max_chars_per_batch: usize,
    pub context_lines: usize,
}

impl Default for BatchConfig {
    fn default() -> Self {
        Self {
            max_items_per_batch: 20,
            max_chars_per_batch: 1800,
            context_lines: 4,
        }
    }
}

impl BatchConfig {
    fn normalized(self) -> Self {
        Self {
            max_items_per_batch: if self.max_items_per_batch == 0 {
                20
            } else {
                self.max_items_per_batch
            },
            max_chars_per_batch: if self.max_chars_per_batch == 0 {
                1800
            } else {
                self.max_chars_per_batch
            },
            context_lines: if self.context_lines == 0 {
                4
            } else {
                self.context_lines
            },
        }
    }
}

pub type PosFn = Arc<dyn Fn() -> f64 + Send + Sync>;
pub type BatchDoneFn = Arc<dyn Fn(HashMap<i32, String>, usize, usize, bool) + Send + Sync>;

pub struct ScheduleOptions {
    pub doc: Document,
    pub config: Config,
    pub media_title: String,
    pub start_pos_sec: f64,
    pub get_pos_sec: Option<PosFn>,
    pub max_end_sec: f64,
    pub initial_trans: HashMap<i32, String>,
    pub batch: BatchConfig,
    pub client: Client,
    pub on_batch_done: Option<BatchDoneFn>,
}

pub struct ScheduleResult {
    pub translations: HashMap<i32, String>,
    pub translated: usize,
    pub total: usize,
    pub complete: bool,
}

#[derive(Clone)]
struct CueBatch {
    cues: Vec<Cue>,
    start_sec: f64,
    end_sec: f64,
}

pub fn run_schedule(
    ctx: &CmdCtx,
    opt: ScheduleOptions,
) -> Result<ScheduleResult, TranslateError> {
    if opt.doc.cues.is_empty() {
        return Err(TranslateError::Other("字幕文档为空".into()));
    }
    let cfg = opt.config.normalized();
    cfg.validate().map_err(TranslateError::Other)?;
    let bc = opt.batch.normalized();

    let mut trans_init: HashMap<i32, String> = HashMap::with_capacity(opt.initial_trans.len());
    for (k, v) in opt.initial_trans {
        if !v.is_empty() {
            trans_init.insert(k, v);
        }
    }

    let mut total_translatable = 0usize;
    let mut pending: Vec<Cue> = Vec::new();
    for c in &opt.doc.cues {
        if c.skip_translate || c.text.is_empty() {
            continue;
        }
        if opt.max_end_sec > 0.0 && c.start_sec > opt.max_end_sec {
            continue;
        }
        total_translatable += 1;
        if trans_init.get(&c.index).map(String::is_empty).unwrap_or(true) {
            pending.push(c.clone());
        }
    }

    let already_done = total_translatable.saturating_sub(pending.len());
    if pending.is_empty() {
        if let Some(ref cb) = opt.on_batch_done {
            cb(trans_init.clone(), total_translatable, total_translatable, true);
        }
        return Ok(ScheduleResult {
            translations: trans_init,
            translated: total_translatable,
            total: total_translatable,
            complete: opt.max_end_sec <= 0.0,
        });
    }

    let batches = split_into_batches(&pending, bc);
    let ordered = prioritize_batches(batches, opt.start_pos_sec);

    let mut cue_pos: HashMap<i32, usize> = HashMap::with_capacity(opt.doc.cues.len());
    for (i, c) in opt.doc.cues.iter().enumerate() {
        cue_pos.insert(c.index, i);
    }

    struct Shared {
        trans: HashMap<i32, String>,
        done_count: usize,
        first_triggered: bool,
    }

    let shared = Arc::new(Mutex::new(Shared {
        trans: trans_init,
        done_count: already_done,
        first_triggered: false,
    }));
    let all_cues = Arc::new(opt.doc.cues);
    let cue_pos = Arc::new(cue_pos);
    let client = Arc::new(opt.client);
    let media_title = Arc::new(opt.media_title);
    let on_batch_done = opt.on_batch_done;

    let run_one = {
        let shared = Arc::clone(&shared);
        let all_cues = Arc::clone(&all_cues);
        let cue_pos = Arc::clone(&cue_pos);
        let client = Arc::clone(&client);
        let media_title = Arc::clone(&media_title);
        let on_batch_done = on_batch_done.clone();
        let cfg = cfg.clone();

        move |local_ctx: &CmdCtx, b: &CueBatch| -> Result<(), TranslateError> {
            if local_ctx.is_cancelled() {
                return Err(TranslateError::Canceled);
            }
            let start_idx = cue_pos.get(&b.cues[0].index).copied().unwrap_or(0);
            let ctx_lines = {
                let g = shared.lock().unwrap_or_else(|e| e.into_inner());
                collect_context(&all_cues, start_idx, &g.trans, bc.context_lines)
            };
            let items: Vec<BatchItem> = b
                .cues
                .iter()
                .map(|c| BatchItem {
                    id: c.index,
                    t: c.text.clone(),
                })
                .collect();
            let got = client.translate_batch(
                local_ctx,
                &cfg,
                &BatchRequest {
                    media_title: (*media_title).clone(),
                    target_lang: cfg.target_lang.clone(),
                    glossary: cfg.glossary.clone(),
                    context: ctx_lines,
                    items,
                },
            )?;
            let cb_payload = {
                let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
                for (id, text) in got {
                    if g.trans.get(&id).map(String::is_empty).unwrap_or(true) {
                        g.done_count += 1;
                    }
                    g.trans.insert(id, text);
                }
                if on_batch_done.is_some() {
                    let first = !g.first_triggered;
                    g.first_triggered = true;
                    Some((g.trans.clone(), g.done_count, first))
                } else {
                    None
                }
            };
            if let (Some(cb), Some((snap, d, first))) = (&on_batch_done, cb_payload) {
                cb(snap, d, total_translatable, first);
            }
            Ok(())
        }
    };

    // 先同步跑第 1 批（当前播放位置所在片），确保首屏最快出字
    if let Err(err) = run_one(ctx, &ordered[0]) {
        return Err(err);
    }

    let rest = ordered[1..].to_vec();
    if !rest.is_empty() {
        let run_ctx = CmdCtx::new();
        let queue = Arc::new(Mutex::new(rest));
        let first_err: Arc<Mutex<Option<TranslateError>>> = Arc::new(Mutex::new(None));
        let workers = (cfg.concurrency as usize).max(1).min(queue.lock().unwrap().len());

        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let parent_ctx = ctx.clone();
            let run_ctx = run_ctx.clone();
            let queue = Arc::clone(&queue);
            let first_err = Arc::clone(&first_err);
            let get_pos = opt.get_pos_sec.clone();
            let start_pos = opt.start_pos_sec;
            let run_one_w = run_one.clone();

            handles.push(std::thread::spawn(move || {
                loop {
                    if parent_ctx.is_cancelled() || run_ctx.is_cancelled() {
                        run_ctx.cancel();
                        return;
                    }
                    let pos = get_pos
                        .as_ref()
                        .map(|f| f())
                        .filter(|&p| p >= 0.0)
                        .unwrap_or(start_pos);
                    let batch = {
                        let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
                        if q.is_empty() {
                            return;
                        }
                        let mut pick = 0usize;
                        if pos > 0.0 && q.len() > 1 {
                            let mut best_idx: Option<usize> = None;
                            for (i, b) in q.iter().enumerate() {
                                if b.end_sec >= pos - 2.0 {
                                    if best_idx
                                        .map(|bi| b.start_sec < q[bi].start_sec)
                                        .unwrap_or(true)
                                    {
                                        best_idx = Some(i);
                                    }
                                }
                            }
                            if best_idx.is_none() {
                                let mut best_dist = f64::MAX;
                                for (i, b) in q.iter().enumerate() {
                                    let d = (pos - b.end_sec).abs();
                                    if d < best_dist {
                                        best_dist = d;
                                        best_idx = Some(i);
                                    }
                                }
                            }
                            if let Some(bi) = best_idx {
                                pick = bi;
                            }
                        }
                        q.remove(pick)
                    };

                    // 桥接 parent_ctx 与 run_ctx
                    let merged_ctx = if parent_ctx.is_cancelled() {
                        run_ctx.cancel();
                        return;
                    } else {
                        parent_ctx.clone()
                    };
                    if let Err(err) = run_one_w(&merged_ctx, &batch) {
                        let mut eg = first_err.lock().unwrap_or_else(|e| e.into_inner());
                        if eg.is_none() {
                            *eg = Some(err);
                            run_ctx.cancel();
                        }
                        return;
                    }
                }
            }));
        }
        for h in handles {
            let _ = h.join();
        }
        if let Some(err) = first_err.lock().unwrap_or_else(|e| e.into_inner()).take() {
            if ctx.is_cancelled() {
                return Err(TranslateError::Canceled);
            }
            return Err(err);
        }
    }

    let g = shared.lock().unwrap_or_else(|e| e.into_inner());
    let complete = opt.max_end_sec <= 0.0 && g.done_count >= total_translatable;
    Ok(ScheduleResult {
        translations: g.trans.clone(),
        translated: g.done_count,
        total: total_translatable,
        complete,
    })
}

fn split_into_batches(cues: &[Cue], bc: BatchConfig) -> Vec<CueBatch> {
    let mut out = Vec::new();
    let mut cur: Vec<Cue> = Vec::new();
    let mut cur_chars = 0usize;
    let flush = |out: &mut Vec<CueBatch>, cur: &mut Vec<Cue>, cur_chars: &mut usize| {
        if cur.is_empty() {
            return;
        }
        let start_sec = cur[0].start_sec;
        let end_sec = cur[cur.len() - 1].end_sec;
        out.push(CueBatch {
            cues: std::mem::take(cur),
            start_sec,
            end_sec,
        });
        *cur_chars = 0;
    };
    for c in cues {
        let clen = c.text.chars().count();
        if !cur.is_empty()
            && (cur.len() >= bc.max_items_per_batch || cur_chars + clen > bc.max_chars_per_batch)
        {
            flush(&mut out, &mut cur, &mut cur_chars);
        }
        cur.push(c.clone());
        cur_chars += clen;
    }
    flush(&mut out, &mut cur, &mut cur_chars);
    out
}

fn prioritize_batches(batches: Vec<CueBatch>, start_pos_sec: f64) -> Vec<CueBatch> {
    if batches.len() <= 1 || start_pos_sec <= 0.0 {
        return batches;
    }
    let mut pivot = 0usize;
    for (i, b) in batches.iter().enumerate() {
        pivot = i;
        if b.end_sec >= start_pos_sec {
            break;
        }
    }
    let mut out = Vec::with_capacity(batches.len());
    out.extend_from_slice(&batches[pivot..]);
    out.extend_from_slice(&batches[..pivot]);
    out
}

fn collect_context(
    all: &[Cue],
    start_idx: usize,
    trans: &HashMap<i32, String>,
    max_lines: usize,
) -> Vec<ContextLine> {
    if start_idx == 0 || max_lines == 0 {
        return Vec::new();
    }
    let mut rev = Vec::new();
    for i in (0..start_idx).rev() {
        if rev.len() >= max_lines {
            break;
        }
        let c = &all[i];
        if c.skip_translate || c.text.is_empty() {
            continue;
        }
        rev.push(ContextLine {
            o: c.text.clone(),
            t: trans.get(&c.index).cloned().unwrap_or_default(),
        });
    }
    rev.reverse();
    rev
}
