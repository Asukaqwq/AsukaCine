//! 弹幕源管理、三路并行智能匹配、自动加载、过滤去重与全部 17 条 danmaku.* 命令（对齐 core/danmaku）。

pub mod bgm;
pub mod cache;
pub mod client;
pub mod filter;
pub mod local;
pub mod relay;
pub mod score;
pub mod types;

use std::collections::HashSet;
use std::fs;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use lp_bus::{Args, BusError, E_INTERNAL, E_INVALID, E_NOTFOUND, E_UNSUPPORTED, E_UPSTREAM};

use bgm::{bgm_subject_id, bgm_titles, with_bgm_titles};
use cache::{cache_clear, cache_disk_size, cache_get, cache_put};
use client::{OFFICIAL_BASE, derive_auth};
use filter::{FilterOptions, apply_filter_and_dedup, import_dandanplay_blocklist_xml};
use local::parse_local;
use relay::{last_match, relay_load, relay_remember, set_last_match};
use score::{MIN_AUTO_SCORE, allow_official_for, core_name, digits_re, season_term, title_score};
use types::{
    Anime, AuthType, Blocklist, BlocklistImported, Comment, Episode, MatchCandidate, MatchInput,
    SourceConfig, SourceGroup, load_blocklist, load_sources, save_blocklist, save_sources,
};

pub const OFFICIAL_SOURCE_ID: &str = "official";
pub const SEARCH_GROUP_CAP: usize = 8;
const SEARCH_MIN_INTERVAL: Duration = Duration::from_secs(5);

static GATE_MU: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();

pub fn official_source() -> (SourceConfig, bool) {
    let (id, secret, ok) = match lp_secrets::dandan_creds() {
        Some((i, s)) => (i, s, true),
        None => (String::new(), String::new(), false),
    };
    (
        SourceConfig {
            id: OFFICIAL_SOURCE_ID.into(),
            name: "弹弹play(官方)".into(),
            api_url: OFFICIAL_BASE.into(),
            official: true,
            auth_type: AuthType::None,
            token: String::new(),
            app_id: id,
            app_secret: secret,
        },
        ok,
    )
}

fn is_official_dandan_url(url: &str) -> bool {
    let u = url.trim().to_ascii_lowercase();
    let host_part = u
        .strip_prefix("https://")
        .or_else(|| u.strip_prefix("http://"))
        .unwrap_or(&u);
    let host = host_part
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("");
    host == "api.dandanplay.net"
}

fn all_sources(allow_official: bool) -> Vec<SourceConfig> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |s: SourceConfig| {
        if !s.id.is_empty() && !seen.insert(s.id.clone()) {
            return;
        }
        out.push(s);
    };
    let mut official_added = false;
    if allow_official {
        let (o, ok) = official_source();
        if ok {
            official_added = true;
            add(o);
        }
    }
    for mut s in load_sources() {
        if !s.official && is_official_dandan_url(&s.api_url) && s.app_id.trim().is_empty() {
            // 若官方源已在候选表中，跳过重复的无签名 api.dandanplay.net 条目；
            // 若用户显式把 api.dandanplay.net 加进自定义源且已配置官方凭据，则复用签名凭据。
            if official_added {
                continue;
            }
            if let Some((id, sec)) = lp_secrets::dandan_creds() {
                s.auth_type = AuthType::Signature;
                s.app_id = id;
                s.app_secret = sec;
            }
        }
        add(s);
    }
    out
}

fn has_official(cfgs: &[SourceConfig]) -> bool {
    cfgs.iter().any(|c| c.official)
}

fn search_gate() -> Result<(), String> {
    let mu = GATE_MU.get_or_init(|| Mutex::new(None));
    let mut g = mu.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if let Some(prev) = *g {
        let elapsed = now.saturating_duration_since(prev);
        if elapsed < SEARCH_MIN_INTERVAL {
            let left = (SEARCH_MIN_INTERVAL - elapsed).as_secs_f64().ceil() as i64;
            return Err(format!(
                "搜得太快了,请 {left} 秒后再试(官方弹幕接口有调用配额)"
            ));
        }
    }
    *g = Some(now);
    Ok(())
}

pub(crate) fn merge_unique(a: &[String], b: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for s in a.iter().chain(b.iter()) {
        if !s.is_empty() && seen.insert(s.clone()) {
            out.push(s.clone());
        }
    }
    out
}

fn episode_matches(ep: &Episode, ep_num: Option<i64>) -> bool {
    let (Some(want), Some(raw)) = (ep_num, ep.episode_number.as_deref()) else {
        return false;
    };
    let raw = raw.trim();
    if raw.is_empty() {
        return false;
    }
    if let Ok(n) = raw.parse::<i64>() {
        return n == want;
    }
    if let Some(d) = digits_re().find(raw) {
        if let Ok(n) = d.as_str().parse::<i64>() {
            return n == want;
        }
    }
    false
}

fn pick_episode<'a>(eps: &'a [Episode], ep_num: Option<i64>) -> Option<&'a Episode> {
    if eps.is_empty() {
        return None;
    }
    if let Some(n) = ep_num {
        if let Some(ep) = eps.iter().find(|e| episode_matches(e, Some(n))) {
            return Some(ep);
        }
        if n >= 1 && (n as usize) <= eps.len() {
            return Some(&eps[(n - 1) as usize]);
        }
    }
    eps.first()
}

fn match_by_file(cfg: &SourceConfig, input: &MatchInput) -> Result<Vec<MatchCandidate>, String> {
    if input.file_name.trim().is_empty() {
        return Ok(Vec::new());
    }
    let r = cfg.match_file(
        &input.file_name,
        input.file_hash.as_deref().unwrap_or(""),
        input.file_size.unwrap_or(0),
        input.duration_secs.unwrap_or(0.0),
    )?;
    let confident = r.is_matched && r.matches.len() == 1;
    Ok(r.matches
        .into_iter()
        .map(|m| {
            let score = if confident {
                1.6
            } else {
                title_score(input, &m.anime_title) + season_term(input, &m.anime_title) + 0.2
            };
            MatchCandidate {
                source_id: cfg.id.clone(),
                source_name: cfg.name.clone(),
                anime_id: m.anime_id,
                anime_title: m.anime_title,
                episode_id: m.episode_id,
                episode_title: m.episode_title,
                score,
            }
        })
        .collect())
}

fn candidates_from(cfg: &SourceConfig, input: &MatchInput, animes: &[Anime]) -> Vec<MatchCandidate> {
    let mut out = Vec::new();
    for a in animes {
        let base = title_score(input, &a.anime_title) + season_term(input, &a.anime_title);
        let Some(ep) = pick_episode(&a.episodes, input.episode_no) else {
            continue;
        };
        let mut sc = base;
        if episode_matches(ep, input.episode_no) {
            sc += 0.3;
        }
        out.push(MatchCandidate {
            source_id: cfg.id.clone(),
            source_name: cfg.name.clone(),
            anime_id: a.anime_id.clone(),
            anime_title: a.anime_title.clone(),
            episode_id: ep.episode_id.clone(),
            episode_title: ep.episode_title.clone(),
            score: sc,
        });
    }
    out
}

fn match_one(cfg: &SourceConfig, input: &MatchInput) -> Result<Vec<MatchCandidate>, String> {
    let (mut out, mut errs) = (Vec::new(), Vec::new());
    std::thread::scope(|s| {
        let h1 = s.spawn(|| match_by_file(cfg, input));
        let h2 = s.spawn(|| {
            let ep_str = input
                .episode_no
                .map(|n| n.to_string())
                .unwrap_or_default();
            let animes = cfg.search_episodes(&input.title, &ep_str)?;
            Ok::<_, String>(candidates_from(cfg, input, &animes))
        });
        let h3 = s.spawn(|| {
            let mut animes = cfg.search_anime(&core_name(&input.title))?;
            animes.sort_by(|a, b| {
                title_score(input, &b.anime_title)
                    .total_cmp(&title_score(input, &a.anime_title))
            });
            animes.truncate(4);
            for a in &mut animes {
                if a.episodes.is_empty() {
                    if let Ok(eps) = cfg.bangumi_episodes(&a.anime_id) {
                        a.episodes = eps;
                    }
                }
            }
            Ok::<_, String>(candidates_from(cfg, input, &animes))
        });

        for r in [h1.join(), h2.join(), h3.join()] {
            match r {
                Ok(Ok(c)) => out.extend(c),
                Ok(Err(e)) => errs.push(e),
                Err(_) => errs.push("匹配子任务异常".into()),
            }
        }
    });

    if out.is_empty() && !errs.is_empty() {
        let mut seen = HashSet::new();
        let uniq: Vec<String> = errs
            .into_iter()
            .filter(|e| seen.insert(e.clone()))
            .collect();
        return Err(uniq.join(";"));
    }
    Ok(out)
}

pub fn match_all(cfgs: &[SourceConfig], input: &MatchInput) -> Result<Vec<MatchCandidate>, String> {
    if input.title.trim().is_empty() {
        return Ok(Vec::new());
    }
    let results: Vec<(String, Result<Vec<MatchCandidate>, String>)> = std::thread::scope(|s| {
        let handles: Vec<_> = cfgs
            .iter()
            .map(|cfg| s.spawn(move || (cfg.name.clone(), match_one(cfg, input))))
            .collect();
        handles
            .into_iter()
            .filter_map(|h| h.join().ok())
            .collect()
    });
    let mut all = Vec::new();
    let mut errs = Vec::new();
    for (name, res) in results {
        match res {
            Ok(c) => all.extend(c),
            Err(e) => errs.push(format!("{name}: {e}")),
        }
    }
    if all.is_empty() && !errs.is_empty() {
        return Err(errs.join(";"));
    }
    all.sort_by(|a, b| b.score.total_cmp(&a.score));
    Ok(all)
}

fn search_all_grouped(cfgs: &[SourceConfig], keyword: &str) -> Vec<SourceGroup> {
    std::thread::scope(|s| {
        let handles: Vec<_> = cfgs
            .iter()
            .map(|cfg| {
                s.spawn(move || match cfg.search_anime(keyword) {
                    Ok(mut animes) => {
                        animes.truncate(SEARCH_GROUP_CAP);
                        SourceGroup {
                            source_id: cfg.id.clone(),
                            source_name: cfg.name.clone(),
                            animes,
                            error: None,
                        }
                    }
                    Err(e) => SourceGroup {
                        source_id: cfg.id.clone(),
                        source_name: cfg.name.clone(),
                        animes: Vec::new(),
                        error: Some(e),
                    },
                })
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|h| h.join().ok())
            .collect()
    })
}

pub(crate) fn get_comments_cached(
    cfg: &SourceConfig,
    episode_id: &str,
    ch_convert: i32,
) -> Result<Vec<Comment>, String> {
    if let Some(c) = cache_get(&cfg.id, episode_id) {
        return Ok(c);
    }
    let items = cfg.get_comments(episode_id, ch_convert)?;
    cache_put(&cfg.id, episode_id, &items);
    Ok(items)
}

fn find_source(id: &str) -> Option<SourceConfig> {
    all_sources(true).into_iter().find(|c| c.id == id)
}

fn str_arg(a: &Args, k: &str) -> String {
    a.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn str_list(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn ch_convert_of(a: &Args) -> i32 {
    a.get("ch_convert")
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .unwrap_or(0) as i32
}

fn match_input_of(a: &Args) -> Result<MatchInput, BusError> {
    let raw = a
        .get("input")
        .ok_or_else(|| BusError::new(E_INVALID, "缺少 input"))?;
    let input: MatchInput = serde_json::from_value(raw.clone())
        .map_err(|_| BusError::new(E_INVALID, "input 形状不对"))?;
    if input.title.trim().is_empty() {
        return Err(BusError::new(E_INVALID, "input.title 不能为空"));
    }
    Ok(input)
}

fn filter_options_of(a: &Args) -> FilterOptions {
    let mut opts = a
        .get("options")
        .and_then(|v| serde_json::from_value::<FilterOptions>(v.clone()).ok())
        .unwrap_or_default();
    if opts.dedup_window <= 0.0 {
        opts.dedup_window = 10.0;
    }
    let (words, users) = load_blocklist();
    opts.blockwords = merge_unique(&opts.blockwords, &words);
    opts.user_blocklist = merge_unique(&opts.user_blocklist, &users);
    opts
}

fn upstream(e: String) -> BusError {
    BusError::new(E_UPSTREAM, e).retryable()
}

pub fn register_commands() {
    lp_bus::register("danmaku.getDanmakuConfig", |_ctx, _seq, _a| {
        Ok(serde_json::to_value(load_sources()).unwrap())
    });

    lp_bus::register("danmaku.setDanmakuConfig", |_ctx, _seq, a| {
        let raw = a
            .get("sources")
            .ok_or_else(|| BusError::new(E_INVALID, "缺少 sources"))?;
        let mut list: Vec<SourceConfig> = serde_json::from_value(raw.clone())
            .map_err(|_| BusError::new(E_INVALID, "sources 不是源列表"))?;
        for s in &mut list {
            if s.official {
                continue;
            }
            let (u, auth, tok) = derive_auth(&s.api_url);
            s.api_url = u;
            if s.auth_type == AuthType::None {
                s.auth_type = auth;
                if !tok.is_empty() {
                    s.token = tok;
                }
            }
        }
        save_sources(&list).map_err(|e| BusError::new(E_INTERNAL, e))?;
        Ok(Value::Null)
    });

    lp_bus::register("danmaku.getOfficialDanmaku", |_ctx, _seq, _a| {
        let (o, ok) = official_source();
        Ok(json!({
            "enabled": ok,
            "name": o.name,
            "reason": if ok { "" } else { "未配置弹弹play 官方凭据，可在设置中填写 AppId 与 AppSecret" }
        }))
    });

    lp_bus::register("danmaku.minAutoScore", |_ctx, _seq, _a| {
        Ok(json!(MIN_AUTO_SCORE))
    });

    lp_bus::register("danmaku.search", |_ctx, _seq, a| {
        let mut kw = str_arg(&a, "keyword").trim().to_string();
        if kw.is_empty() {
            return Err(BusError::new(E_INVALID, "请输入搜索词"));
        }
        let bgm_id = bgm_subject_id(&kw);
        if bgm_id > 0 {
            let names = bgm_titles(bgm_id);
            if names.is_empty() {
                return Err(BusError::new(
                    E_UPSTREAM,
                    format!("查不到 Bangumi 条目 {bgm_id} 的名字,直接输片名试试"),
                ));
            }
            kw = names[0].clone();
        }
        let cfgs = all_sources(true);
        if cfgs.is_empty() {
            return Err(BusError::new(
                E_UNSUPPORTED,
                "还没有可用的弹幕源(去设置里添加一个)",
            ));
        }
        if has_official(&cfgs) {
            if let Err(e) = search_gate() {
                return Err(BusError::new(E_INVALID, e));
            }
        }
        Ok(serde_json::to_value(search_all_grouped(&cfgs, &kw)).unwrap())
    });

    lp_bus::register("danmaku.episodes", |_ctx, _seq, a| {
        let cfg = find_source(&str_arg(&a, "source_id"))
            .ok_or_else(|| BusError::new(E_NOTFOUND, "没有这个弹幕源"))?;
        let eps = cfg
            .bangumi_episodes(&str_arg(&a, "anime_id"))
            .map_err(upstream)?;
        Ok(serde_json::to_value(eps).unwrap())
    });

    lp_bus::register("danmaku.match", |_ctx, _seq, a| {
        let input = match_input_of(&a)?;
        let cfgs = all_sources(allow_official_for(&input.genres));
        if cfgs.is_empty() {
            return Err(BusError::new(E_UNSUPPORTED, "还没有可用的弹幕源"));
        }
        let enriched = with_bgm_titles(&input);
        let out = match_all(&cfgs, &enriched).map_err(upstream)?;
        Ok(serde_json::to_value(out).unwrap())
    });

    lp_bus::register("danmaku.autoLoad", |_ctx, _seq, a| {
        let input = match_input_of(&a)?;
        set_last_match(None);
        let cfgs = all_sources(allow_official_for(&input.genres));
        if cfgs.is_empty() {
            return Ok(Value::Null);
        }
        let ch = ch_convert_of(&a);
        let opts = filter_options_of(&a);
        if let Some((items, c)) = relay_load(&cfgs, &input, ch) {
            set_last_match(Some(c));
            return Ok(serde_json::to_value(apply_filter_and_dedup(items, &opts)).unwrap());
        }
        let enriched = with_bgm_titles(&input);
        let cands = match_all(&cfgs, &enriched).map_err(upstream)?;
        let Some(best) = cands.into_iter().next().filter(|c| c.score >= MIN_AUTO_SCORE) else {
            return Ok(Value::Null);
        };
        let Some(cfg) = cfgs.iter().find(|c| c.id == best.source_id) else {
            return Ok(Value::Null);
        };
        let items = get_comments_cached(cfg, &best.episode_id, ch).map_err(upstream)?;
        if !items.is_empty() {
            relay_remember(&input, &best);
            set_last_match(Some(best));
        }
        Ok(serde_json::to_value(apply_filter_and_dedup(items, &opts)).unwrap())
    });

    lp_bus::register("danmaku.lastMatch", |_ctx, _seq, _a| {
        Ok(serde_json::to_value(last_match()).unwrap())
    });

    lp_bus::register("danmaku.load", |_ctx, _seq, a| {
        let ep_id = str_arg(&a, "episode_id");
        if ep_id.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 episode_id"));
        }
        let cfg = find_source(&str_arg(&a, "source_id"))
            .ok_or_else(|| BusError::new(E_NOTFOUND, "没有这个弹幕源"))?;
        let items = get_comments_cached(&cfg, &ep_id, ch_convert_of(&a)).map_err(upstream)?;
        Ok(serde_json::to_value(items).unwrap())
    });

    lp_bus::register("danmaku.loadLocal", |_ctx, _seq, a| {
        let p = str_arg(&a, "path");
        if p.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 path"));
        }
        let raw = fs::read_to_string(&p)
            .map_err(|e| BusError::new(E_NOTFOUND, format!("读不了这个文件: {e}")))?;
        let items = parse_local(&raw).map_err(|e| BusError::new(E_INVALID, e))?;
        Ok(serde_json::to_value(items).unwrap())
    });

    lp_bus::register("danmaku.filter", |_ctx, _seq, a| {
        let items: Vec<Comment> = a
            .get("comments")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let opts = filter_options_of(&a);
        Ok(serde_json::to_value(apply_filter_and_dedup(items, &opts)).unwrap())
    });

    lp_bus::register("danmaku.importBlocklist", |_ctx, _seq, a| {
        let r = import_dandanplay_blocklist_xml(&str_arg(&a, "xml"));
        let (words, users) = load_blocklist();
        let words = merge_unique(&words, &r.text_words);
        let users = merge_unique(&users, &r.user_ids);
        save_blocklist(words.clone(), users.clone())
            .map_err(|e| BusError::new(E_INTERNAL, format!("屏蔽表保存失败: {e}")))?;
        Ok(serde_json::to_value(BlocklistImported {
            text_words: r.text_words,
            user_ids: r.user_ids,
            skipped_count: r.skipped_count,
            total_words: words.len(),
            total_users: users.len(),
        })
        .unwrap())
    });

    lp_bus::register("danmaku.getBlockwords", |_ctx, _seq, _a| {
        let (words, users) = load_blocklist();
        Ok(serde_json::to_value(Blocklist { words, users }).unwrap())
    });

    lp_bus::register("danmaku.setBlockwords", |_ctx, _seq, a| {
        let (mut words, mut users) = load_blocklist();
        if let Some(v) = a.get("words") {
            words = str_list(v);
        }
        if let Some(v) = a.get("users") {
            users = str_list(v);
        }
        save_blocklist(words.clone(), users.clone())
            .map_err(|e| BusError::new(E_INTERNAL, format!("屏蔽表保存失败: {e}")))?;
        Ok(serde_json::to_value(Blocklist { words, users }).unwrap())
    });

    lp_bus::register("danmaku.cacheClear", |_ctx, _seq, _a| {
        Ok(json!(cache_clear()))
    });

    lp_bus::register("danmaku.cacheSize", |_ctx, _seq, _a| {
        Ok(json!(cache_disk_size()))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn danmaku_scoring_and_parsing_match_contract() {
        assert!(score::similarity("葬送的芙莉莲", "葬送之芙莉莲") > 0.8);
        assert!(score::similarity("フリーレン", "ふりーれん") == 1.0);
        assert_eq!(score::season_of("孤独摇滚 第二季"), Some(2));
        assert_eq!(score::season_of("Frieren Season 2"), Some(2));
        assert_eq!(bgm::bgm_subject_id("https://bgm.tv/subject/253/"), 253);
        assert_eq!(bgm::bgm_subject_id("253"), 0);
        assert_eq!(relay::next_episode_id("100010001", 1), Some("100010002".into()));

        let xml = r#"<i><d p="12.5,1,25,16777215,0,0,u1,1">测试&amp;弹幕</d></i>"#;
        let parsed = local::parse_local(xml).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].text, "测试&弹幕");
        assert_eq!(parsed[0].user_id.as_deref(), Some("u1"));

        let imp = filter::import_dandanplay_blocklist_xml(
            r#"<items><item enabled="true">t=剧透</item><item enabled="false">t=跳过</item><item enabled="true">x=uid=u1</item></items>"#,
        );
        assert_eq!(imp.text_words, vec!["剧透"]);
        assert_eq!(imp.user_ids, vec!["u1"]);
        assert_eq!(imp.skipped_count, 1);

        assert!(is_official_dandan_url("https://api.dandanplay.net"));
        assert!(is_official_dandan_url("https://api.dandanplay.net/api/v2/"));
        assert!(is_official_dandan_url("http://API.DANDANPLAY.NET:443/api/v2"));
        assert!(!is_official_dandan_url("https://danmu.example.com/api/v2"));
    }
}
