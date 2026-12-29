//! 普通长字幕智能断句与时间轴按字重比例拆分（对齐 core/translate/segment.go）。

use crate::style::{flatten_single_line, is_cjk_or_punct};
use crate::subtitle::{Cue, Document, is_han, is_hangul, is_kana};

const SPLIT_MIN_PART_SEC: f64 = 0.90;
const SPLIT_SHORT_CUE_MAX_SEC: f64 = 2.20;
const SPLIT_SHORT_TEXT_EQUIV: f64 = 46.0;
const SPLIT_LONG_SINGLE_EQUIV: f64 = 58.0;

pub fn split_long_cues(doc: &mut Document) {
    if doc.cues.is_empty() || doc.has_complex_ass {
        return;
    }
    let mut out = Vec::with_capacity(doc.cues.len());
    let mut changed = false;
    for c in &doc.cues {
        let parts = split_cue_if_needed(c);
        if parts.len() > 1 {
            changed = true;
        }
        out.extend(parts);
    }
    if !changed {
        return;
    }
    for (i, c) in out.iter_mut().enumerate() {
        c.index = (i + 1) as i32;
    }
    doc.cues = out;
}

fn split_cue_if_needed(c: &Cue) -> Vec<Cue> {
    if c.skip_translate || !c.prefix_tags.is_empty() {
        return vec![c.clone()];
    }
    if c.end_sec - c.start_sec <= SPLIT_SHORT_CUE_MAX_SEC {
        return vec![c.clone()];
    }
    let raw_lines = split_clean_lines(&c.text);
    if raw_lines.is_empty() {
        return vec![c.clone()];
    }
    if raw_lines.len() >= 2 {
        let mut turns = merge_broken_lines(&raw_lines);
        let merged = flatten_single_line(&turns.join("\n"));
        let merged_eq = text_equiv_len(&merged);
        if turns.len() >= 2 {
            if merged_eq <= SPLIT_SHORT_TEXT_EQUIV {
                return vec![c.clone()];
            }
            while turns.len() > 3 {
                turns = merge_shortest_pair(turns);
            }
            if let Some(cues) = distribute_cue_by_parts(c, &turns) {
                return cues;
            }
            if turns.len() == 3 {
                let two = merge_shortest_pair(turns);
                if let Some(cues) = distribute_cue_by_parts(c, &two) {
                    return cues;
                }
            }
            return vec![c.clone()];
        }
        if merged_eq > SPLIT_LONG_SINGLE_EQUIV {
            if let Some(parts) = split_long_sentence(&merged) {
                if let Some(cues) = distribute_cue_by_parts(c, &parts) {
                    return cues;
                }
            }
        }
        return vec![c.clone()];
    }
    let single = flatten_single_line(&raw_lines[0]);
    if text_equiv_len(&single) > SPLIT_LONG_SINGLE_EQUIV {
        if let Some(parts) = split_long_sentence(&single) {
            if let Some(cues) = distribute_cue_by_parts(c, &parts) {
                return cues;
            }
        }
    }
    vec![c.clone()]
}

fn split_clean_lines(s: &str) -> Vec<String> {
    s.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace("\\N", "\n")
        .replace("\\n", "\n")
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn ends_with_terminal_punct(s: &str) -> bool {
    matches!(
        s.trim().chars().last(),
        Some('.' | '!' | '?' | ';' | '。' | '！' | '？' | '；' | '…')
    )
}

fn should_merge_with_prev_line(prev: &str, cur: &str) -> bool {
    if ends_with_terminal_punct(prev) {
        return false;
    }
    if cur.starts_with('-') || cur.starts_with('—') {
        let rest = cur.trim_start_matches(['-', '—']).trim();
        return rest.chars().next().map(char::is_lowercase).unwrap_or(false);
    }
    true
}

fn join_two_parts(a: &str, b: &str) -> String {
    if a.is_empty() {
        return b.to_string();
    }
    if b.is_empty() {
        return a.to_string();
    }
    let prev_cjk = a.chars().last().map(is_cjk_or_punct).unwrap_or(false);
    let cur_cjk = b.chars().next().map(is_cjk_or_punct).unwrap_or(false);
    if prev_cjk && cur_cjk {
        format!("{a}{b}")
    } else {
        format!("{a} {b}")
    }
}

fn merge_broken_lines(lines: &[String]) -> Vec<String> {
    if lines.len() <= 1 {
        return lines.to_vec();
    }
    let mut out = vec![lines[0].clone()];
    for cur in &lines[1..] {
        let prev = out.last().unwrap().clone();
        if should_merge_with_prev_line(&prev, cur) {
            let clean_cur = cur.trim_start_matches(['-', '—']).trim();
            *out.last_mut().unwrap() = join_two_parts(&prev, clean_cur);
        } else {
            out.push(cur.clone());
        }
    }
    out
}

fn merge_shortest_pair(mut parts: Vec<String>) -> Vec<String> {
    if parts.len() <= 1 {
        return parts;
    }
    let mut best_idx = 0;
    let mut best_score = text_equiv_len(&parts[0]) + text_equiv_len(&parts[1]);
    for i in 1..(parts.len() - 1) {
        let sc = text_equiv_len(&parts[i]) + text_equiv_len(&parts[i + 1]);
        if sc < best_score {
            best_score = sc;
            best_idx = i;
        }
    }
    let merged = join_two_parts(&parts[best_idx], &parts[best_idx + 1]);
    parts.splice(best_idx..=(best_idx + 1), [merged]);
    parts
}

fn distribute_cue_by_parts(orig: &Cue, parts: &[String]) -> Option<Vec<Cue>> {
    if parts.len() < 2 {
        return None;
    }
    let dur = orig.end_sec - orig.start_sec;
    let weights: Vec<f64> = parts
        .iter()
        .map(|p| text_equiv_len(p).max(1.0))
        .collect();
    let total_w: f64 = weights.iter().sum();
    if total_w <= 0.0 {
        return None;
    }
    if weights.iter().any(|&w| dur * (w / total_w) < SPLIT_MIN_PART_SEC) {
        return None;
    }
    let mut out = Vec::with_capacity(parts.len());
    let mut cur = orig.start_sec;
    for (i, p) in parts.iter().enumerate() {
        let end = if i + 1 < parts.len() {
            cur + dur * (weights[i] / total_w)
        } else {
            orig.end_sec
        };
        let mut c = orig.clone();
        c.start_sec = cur;
        c.end_sec = end;
        c.text = p.trim().to_string();
        c.raw_text = c.text.clone();
        out.push(c);
        cur = end;
    }
    Some(out)
}

fn split_long_sentence(s: &str) -> Option<Vec<String>> {
    let s = s.trim();
    if text_equiv_len(s) <= SPLIT_LONG_SINGLE_EQUIV {
        return None;
    }
    let cut = find_best_split_index(s)?;
    let left = s[..cut].trim().to_string();
    let right = s[cut..].trim().to_string();
    if text_equiv_len(&left) < 14.0 || text_equiv_len(&right) < 14.0 {
        return None;
    }
    if text_equiv_len(&right) > SPLIT_LONG_SINGLE_EQUIV * 1.3 {
        if let Some(c2) = find_best_split_index(&right) {
            let r1 = right[..c2].trim().to_string();
            let r2 = right[c2..].trim().to_string();
            if text_equiv_len(&r1) >= 14.0 && text_equiv_len(&r2) >= 14.0 {
                return Some(vec![left, r1, r2]);
            }
        }
    }
    Some(vec![left, right])
}

fn find_best_split_index(s: &str) -> Option<usize> {
    let total = text_equiv_len(s);
    let target = total * 0.5;
    let mut best: Option<(usize, i32, f64)> = None;
    let mut cur_eq = 0.0;
    for (i, r) in s.char_indices() {
        cur_eq += rune_equiv_width(r);
        if cur_eq < total * 0.28 || cur_eq > total * 0.72 {
            continue;
        }
        let tier = match r {
            '.' | '!' | '?' | ';' | '。' | '！' | '？' | '；' | '…' => 1,
            ',' | '，' | '、' | ':' | '：' | '—' => 2,
            _ => 0,
        };
        if tier > 0 {
            let dist = (cur_eq - target).abs();
            let cut_idx = i + r.len_utf8();
            if best.map(|(_, bt, bd)| tier < bt || (tier == bt && dist < bd)).unwrap_or(true) {
                best = Some((cut_idx, tier, dist));
            }
        }
    }
    if let Some((idx, tier, _)) = best {
        if tier <= 2 {
            return Some(idx);
        }
    }

    let lower = s.to_ascii_lowercase();
    for kw in [
        " and ", " but ", " because ", " so ", " when ", " while ", " which ", " that ", " though ",
    ] {
        let mut offset = 0;
        while let Some(pos) = lower[offset..].find(kw) {
            let abs_idx = offset + pos;
            if s.is_char_boundary(abs_idx) {
                let left_eq = text_equiv_len(&s[..abs_idx]);
                if left_eq >= total * 0.30 && left_eq <= total * 0.70 {
                    let dist = (left_eq - target).abs();
                    if best.map(|(_, bt, bd)| 3 < bt || (bt == 3 && dist < bd)).unwrap_or(true) {
                        best = Some((abs_idx, 3, dist));
                    }
                }
            }
            offset = abs_idx + kw.len();
        }
    }
    best.map(|(idx, _, _)| idx)
}

fn rune_equiv_width(r: char) -> f64 {
    if is_han(r) || is_kana(r) || is_hangul(r) || is_cjk_or_punct(r) {
        2.0
    } else {
        1.0
    }
}

fn text_equiv_len(s: &str) -> f64 {
    s.chars().map(rune_equiv_width).sum()
}
