//! 标题相似度、季号判定、主名剥离与官方动漫源准入判定（对齐 core/danmaku/score.go）。

use std::sync::OnceLock;

use regex::Regex;

use crate::types::MatchInput;

pub const MIN_AUTO_SCORE: f64 = 0.5;
const MAX_TITLE_CHARS: usize = 128;

pub fn digits_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\d+").unwrap())
}

fn season_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)第\s*[一二三四五六七八九十两0-9]+\s*[季期部]|season\s*[0-9]+|[0-9]+(?:st|nd|rd|th)\s+season").unwrap()
    })
}

fn subtitle_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\s*[-–—]\s*[^-–—]*[-–—]\s*$|\s*[～~][^～~]*[～~]\s*$|\s*[（(\[][^）)\]]*[）)\]]\s*|\s*[:：].*$").unwrap()
    })
}

fn fold(c: char) -> Option<char> {
    let u = c as u32;
    match u {
        0x20 | 0x09 | 0x0A | 0x0D | 0x3000 => None,
        0x21..=0x2F | 0x3A..=0x40 | 0x5B..=0x60 | 0x7B..=0x7E => None,
        0x3001..=0x303F | 0x30FB => None,
        0xFF01..=0xFF5E => char::from_u32(u - 0xFEE0).and_then(fold),
        0x30A1..=0x30F6 => char::from_u32(u - 0x60),
        _ => c.to_lowercase().next(),
    }
}

pub fn norm_chars(s: &str) -> Vec<char> {
    let stripped = season_re().replace_all(s, "");
    let mut out = Vec::with_capacity(stripped.len().min(MAX_TITLE_CHARS));
    for c in stripped.chars() {
        if let Some(f) = fold(c) {
            out.push(f);
            if out.len() >= MAX_TITLE_CHARS {
                break;
            }
        }
    }
    out
}

fn levenshtein(a: &[char], b: &[char]) -> usize {
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let sub = prev[j] + usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(sub);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

fn contains_seq(big: &[char], small: &[char]) -> bool {
    if small.is_empty() || small.len() > big.len() {
        return false;
    }
    big.windows(small.len()).any(|w| w == small)
}

pub fn similarity(query: &str, title: &str) -> f64 {
    let q = norm_chars(query);
    let t = norm_chars(title);
    if q.is_empty() || t.is_empty() {
        return 0.0;
    }
    if q == t {
        return 1.0;
    }
    let maxl = q.len().max(t.len());
    let mut ratio = 1.0 - (levenshtein(&q, &t) as f64) / (maxl as f64);
    let (short, long) = if t.len() < q.len() {
        (&t, &q)
    } else {
        (&q, &t)
    };
    if contains_seq(long, short) {
        let floor = 0.6 + 0.4 * (short.len() as f64 / long.len() as f64);
        if floor > ratio {
            ratio = floor;
        }
    }
    ratio.clamp(0.0, 1.0)
}

fn cjk_digit(c: char) -> Option<i64> {
    match c {
        '零' => Some(0),
        '一' => Some(1),
        '两' | '二' => Some(2),
        '三' => Some(3),
        '四' => Some(4),
        '五' => Some(5),
        '六' => Some(6),
        '七' => Some(7),
        '八' => Some(8),
        '九' => Some(9),
        _ => None,
    }
}

fn cjk_number(s: &str) -> Option<i64> {
    let chars: Vec<char> = s
        .chars()
        .filter(|&c| cjk_digit(c).is_some() || c == '十')
        .collect();
    if chars.is_empty() {
        return None;
    }
    if let Some(ten) = chars.iter().position(|&c| c == '十') {
        let tens = if ten > 0 {
            cjk_digit(chars[ten - 1]).unwrap_or(1)
        } else {
            1
        };
        let ones = if ten + 1 < chars.len() {
            cjk_digit(chars[ten + 1]).unwrap_or(0)
        } else {
            0
        };
        Some(tens * 10 + ones)
    } else {
        cjk_digit(chars[0])
    }
}

pub fn season_of(title: &str) -> Option<i64> {
    let m = season_re().find(title)?.as_str();
    if let Some(d) = digits_re().find(m) {
        if let Ok(n) = d.as_str().parse::<i64>() {
            return Some(n);
        }
    }
    cjk_number(m)
}

pub fn season_term(input: &MatchInput, candidate_title: &str) -> f64 {
    let want = match season_of(&input.title).or(input.season_no) {
        Some(v) => v,
        None => return 0.0,
    };
    let got = season_of(candidate_title).unwrap_or(1);
    if want == got { 0.15 } else { -0.35 }
}

pub fn core_name(title: &str) -> String {
    let no_season = season_re().replace_all(title, " ");
    subtitle_re()
        .replace_all(no_season.trim(), "")
        .trim()
        .to_string()
}

pub fn title_score(input: &MatchInput, candidate: &str) -> f64 {
    let mut best = 0.0f64;
    for q in std::iter::once(input.title.as_str()).chain(input.alt_titles.iter().map(String::as_str))
    {
        if q.trim().is_empty() {
            continue;
        }
        let s = similarity(q, candidate);
        if s > best {
            best = s;
        }
    }
    best
}

pub fn is_anime(genres_and_tags: &[String]) -> bool {
    const KW: &[&str] = &[
        "动画", "动漫", "動畫", "動漫", "番剧", "番劇", "二次元", "卡通", "anime", "アニメ",
        "animation",
    ];
    genres_and_tags.iter().any(|g| {
        let low = g.to_lowercase();
        KW.iter().any(|k| low.contains(k))
    })
}

pub fn allow_official_for(genres_and_tags: &[String]) -> bool {
    genres_and_tags.is_empty() || is_anime(genres_and_tags)
}
