//! 跨服聚合搜索、跨服选版本与聚合视界（3 条 emby.aggregate* 命令，对齐 core/aggregate）。

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use serde_json::Value;

use lp_bus::{BusError, E_INVALID, E_NETWORK, E_NOTFOUND};
use lp_config::{Account, AppConfig};
use lp_emby::{Counts, EmbyClient, Item, MediaVersion, SERVER_PAGE_CAP, Session, provider_of};
use lp_history::{
    Candidate, Confidence, MatchResult, MediaKind, candidate_from_item, match_candidates,
};

#[derive(Debug, Clone, Serialize)]
pub struct ServerGroup {
    pub server_id: String,
    pub server_name: String,
    pub items: Vec<Item>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SourceOverview {
    pub server_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub server_url: String,
    pub server_name: String,
    pub source_kind: String,
    pub is_file_browse: bool,
    pub active: bool,
    pub counts: Counts,
    pub resume: Vec<Item>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct VersionGroup {
    pub server_id: String,
    pub server_name: String,
    pub item_id: String,
    pub current: bool,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<Confidence>,
    pub versions: Vec<MediaVersion>,
}

fn session_of(c: &AppConfig, acc: &Account) -> Session {
    Session {
        server: acc.active_line_url(),
        token: acc.token.clone(),
        user_id: acc.user_id.clone(),
        device_id: c.device_id.clone(),
        source_kind: acc.source_kind(),
    }
}

fn search_all(client: &EmbyClient, c: &AppConfig, query: &str, include_episodes: bool) -> Vec<ServerGroup> {
    let mut types = vec!["Movie".to_string(), "Series".to_string()];
    if include_episodes {
        types.push("Episode".to_string());
    }

    let targets: Vec<(Account, Session)> = c
        .accounts
        .iter()
        .filter(|acc| !acc.is_file_browse() && acc.allow_aggregate())
        .map(|acc| (acc.clone(), session_of(c, acc)))
        .collect();

    // Step 1: parallel search per server
    let mut handles = Vec::with_capacity(targets.len());
    for (acc, sess) in targets {
        let cl = client.clone();
        let q = query.to_string();
        let ts = types.clone();
        handles.push(std::thread::spawn(move || {
            let res = cl.search(&sess, &q, &ts, 0, "");
            (acc, sess, res)
        }));
    }

    let mut stage1: Vec<(Account, Session, Result<Vec<Item>, String>)> = Vec::new();
    for h in handles {
        if let Ok((acc, sess, res)) = h.join() {
            stage1.push((acc, sess, res.map_err(|e| e.to_string())));
        }
    }

    // Collect TMDB IDs across hits
    let mut want: HashSet<(String, String)> = HashSet::new();
    for (_, _, res) in &stage1 {
        if let Ok(items) = res {
            for it in items {
                let t = provider_of(&it.provider_ids, "Tmdb");
                if !t.is_empty() && it.type_ != "Episode" {
                    want.insert((it.type_.clone(), t));
                }
            }
        }
    }

    // Step 2: parallel ByTmdb supplement per healthy server
    let mut handles2 = Vec::with_capacity(stage1.len());
    for (acc, sess, res) in stage1 {
        let cl = client.clone();
        let w = want.clone();
        handles2.push(std::thread::spawn(move || match res {
            Err(e) => (acc, Err(e)),
            Ok(mut items) => {
                let mut have = HashSet::new();
                let mut seen_ids = HashSet::new();
                for it in &items {
                    seen_ids.insert(it.id.clone());
                    have.insert((it.type_.clone(), provider_of(&it.provider_ids, "Tmdb")));
                }
                let mut missing: HashMap<String, Vec<String>> = HashMap::new();
                for (typ, tid) in w {
                    if !have.contains(&(typ.clone(), tid.clone())) {
                        missing.entry(typ).or_default().push(tid);
                    }
                }
                for (typ, ids) in missing {
                    if let Ok(extra) = cl.by_tmdb(&sess, &typ, &ids) {
                        for it in extra {
                            if seen_ids.insert(it.id.clone()) {
                                items.push(it);
                            }
                        }
                    }
                }
                (acc, Ok(items))
            }
        }));
    }

    let mut out = Vec::new();
    for h in handles2 {
        let Ok((acc, res)) = h.join() else { continue };
        let server_name = acc.display_name();
        match res {
            Err(e) => out.push(ServerGroup {
                server_id: acc.server,
                server_name,
                items: Vec::new(),
                error: Some(e),
            }),
            Ok(items) if !items.is_empty() => out.push(ServerGroup {
                server_id: acc.server,
                server_name,
                items,
                error: None,
            }),
            Ok(_) => {}
        }
    }
    out
}

fn by_tmdb_opt(client: &EmbyClient, s: &Session, typ: &str, tmdb: Option<&str>) -> Vec<Item> {
    let Some(t) = tmdb.filter(|v| !v.is_empty()) else {
        return Vec::new();
    };
    client
        .by_tmdb(s, typ, &[t.to_string()])
        .unwrap_or_default()
}

fn search_full(client: &EmbyClient, s: &Session, query: &str, types: &[String]) -> Vec<Item> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    client.search(s, query, types, 10, "").unwrap_or_default()
}

fn episode_at(client: &EmbyClient, s: &Session, series_id: &str, season: i64, episode: i64) -> Option<Item> {
    let mut parent = series_id.to_string();
    if let Ok(seasons) = client.seasons(s, series_id) {
        for sn in seasons {
            if sn.index_no == Some(season) {
                parent = sn.id;
                break;
            }
        }
    }
    let mut start = 0usize;
    while start < 5000 {
        let Ok(page) = client.season_episodes(s, &parent, start, SERVER_PAGE_CAP) else {
            return None;
        };
        if page.items.is_empty() {
            return None;
        }
        for e in &page.items {
            if e.season_no == Some(season) && e.episode_no == Some(episode) {
                return Some(e.clone());
            }
        }
        let next = start + page.items.len();
        if page.total > 0 && (next as i64) >= page.total {
            return None;
        }
        start = next;
    }
    None
}

fn pick_same(
    client: &EmbyClient,
    s: &Session,
    self_cand: &Candidate,
    self_tmdb: Option<&str>,
    items: &[Item],
) -> Option<(Candidate, MatchResult)> {
    if items.is_empty() {
        return None;
    }
    let mut pool = Vec::new();
    for it in items.iter().take(10) {
        if let Ok(full) = client.item_for_history(s, &it.id) {
            pool.push(candidate_from_item(&full));
        }
    }
    if pool.is_empty() {
        return None;
    }
    let unique = pool.len() == 1;
    let mut hit = Vec::new();
    let mut res = Vec::new();
    for (i, p) in pool.iter().enumerate() {
        let ot = p
            .series_id
            .as_deref()
            .filter(|v| !v.is_empty())
            .and_then(|sid| client.series_tmdb_id(s, sid));
        let m = match_candidates(self_cand, p, self_tmdb, ot.as_deref(), unique);
        if m.confidence != Confidence::None {
            hit.push(i);
            res.push(m);
        }
    }
    let strong: Vec<usize> = res
        .iter()
        .enumerate()
        .filter(|(_, m)| m.confidence == Confidence::Strong)
        .map(|(i, _)| i)
        .collect();
    if strong.len() == 1 {
        let i = strong[0];
        return Some((pool[hit[i]].clone(), res[i].clone()));
    }
    if strong.len() > 1 || hit.len() != 1 {
        return None;
    }
    let idx = hit[0];
    let ot = pool[idx]
        .series_id
        .as_deref()
        .filter(|v| !v.is_empty())
        .and_then(|sid| client.series_tmdb_id(s, sid));
    let m = match_candidates(self_cand, &pool[idx], self_tmdb, ot.as_deref(), true);
    if !m.confidence.is_trusted() {
        return None;
    }
    Some((pool[idx].clone(), m))
}

fn find_same(
    client: &EmbyClient,
    s: &Session,
    self_cand: &Candidate,
    self_tmdb: Option<&str>,
) -> Option<(Candidate, MatchResult)> {
    let kind = MediaKind::from_item_type(&self_cand.type_)?;
    if kind == MediaKind::Episode {
        let name = self_cand.series_name.as_deref().unwrap_or("");
        let (Some(sn), Some(en)) = (self_cand.season_no, self_cand.episode_no) else {
            return None;
        };
        if name.is_empty() {
            return None;
        }
        let mut series = by_tmdb_opt(client, s, "Series", self_tmdb);
        if series.is_empty() {
            series = search_full(client, s, name, &["Series".into()]);
        }
        let mut pool = Vec::new();
        for sr in series {
            if let Some(ep) = episode_at(client, s, &sr.id, sn, en) {
                pool.push(ep);
                if pool.len() >= 3 {
                    break;
                }
            }
        }
        return pick_same(client, s, self_cand, self_tmdb, &pool);
    }

    let same = by_tmdb_opt(client, s, "Movie", self_cand.tmdb_id.as_deref());
    if same.len() == 1 {
        if let Ok(full) = client.item_for_history(s, &same[0].id) {
            return Some((
                candidate_from_item(&full),
                MatchResult {
                    confidence: Confidence::Strong,
                    reason: "TMDB 一致".into(),
                },
            ));
        }
    }
    if same.len() > 1 {
        return pick_same(client, s, self_cand, self_tmdb, &same);
    }
    let searched = search_full(client, s, &self_cand.name, &["Movie".into()]);
    pick_same(client, s, self_cand, self_tmdb, &searched)
}

pub fn register_aggregate_commands(version: &str) {
    let client = EmbyClient::new(version);

    let cl = client.clone();
    lp_bus::register("emby.aggregateSearch", move |_ctx, _seq, a| {
        let query = a.get("query").and_then(Value::as_str).unwrap_or("");
        let c = lp_config::current();
        if query.trim().is_empty() || c.accounts.is_empty() {
            return Ok(Value::Array(Vec::new()));
        }
        let inc = a
            .get("include_episodes")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(serde_json::to_value(search_all(&cl, &c, query, inc)).unwrap())
    });

    let cl = client.clone();
    lp_bus::register("emby.aggregateVersions", move |_ctx, _seq, a| {
        let item_id = a.get("item_id").and_then(Value::as_str).unwrap_or("");
        if item_id.trim().is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 item_id"));
        }
        let server_id = a.get("server_id").and_then(Value::as_str).unwrap_or("");
        let regex = a
            .get("version_regex")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        let c = lp_config::current();
        let Some(base) = c.resolve(server_id).cloned() else {
            return Err(BusError::new(
                E_NOTFOUND,
                format!("没有这个 Emby 服务器:{server_id}"),
            ));
        };
        if base.is_file_browse() {
            return Err(BusError::new(
                E_NOTFOUND,
                format!("没有这个 Emby 服务器:{server_id}"),
            ));
        }
        let bs = session_of(&c, &base);
        let it = cl
            .item_for_history(&bs, item_id)
            .map_err(|e| BusError::new(E_NETWORK, e.to_string()).retryable())?;
        let self_cand = candidate_from_item(&it);
        let self_tmdb = it
            .series_id
            .as_deref()
            .filter(|v| !v.is_empty())
            .and_then(|sid| cl.series_tmdb_id(&bs, sid));

        let mut handles = Vec::new();
        for (idx, acc) in c.accounts.iter().cloned().enumerate() {
            if acc.is_file_browse() || (acc.server != base.server && !acc.allow_aggregate()) {
                continue;
            }
            let cl2 = cl.clone();
            let s = session_of(&c, &acc);
            let is_cur = acc.server == base.server;
            let sc = self_cand.clone();
            let st = self_tmdb.clone();
            let rx = regex.clone();
            handles.push(std::thread::spawn(move || {
                let (id, reason, conf) = if is_cur {
                    (sc.id.clone(), String::new(), None)
                } else {
                    let Some((cand, m)) = find_same(&cl2, &s, &sc, st.as_deref()) else {
                        return (idx, None);
                    };
                    (cand.id, m.reason, Some(m.confidence))
                };
                let Ok(vers) = cl2.media_versions(&s, &id, &rx) else {
                    return (idx, None);
                };
                if vers.is_empty() {
                    return (idx, None);
                }
                (
                    idx,
                    Some(VersionGroup {
                        server_id: acc.server.clone(),
                        server_name: acc.display_name(),
                        item_id: id,
                        current: is_cur,
                        reason,
                        confidence: conf,
                        versions: vers,
                    }),
                )
            }));
        }

        let mut pairs = Vec::new();
        for h in handles {
            if let Ok((idx, Some(g))) = h.join() {
                pairs.push((idx, g));
            }
        }
        pairs.sort_by_key(|(idx, _)| *idx);
        let mut out = Vec::with_capacity(pairs.len());
        for (_, g) in pairs.iter().filter(|(_, g)| g.current) {
            out.push(g.clone());
        }
        for (_, g) in pairs.into_iter().filter(|(_, g)| !g.current) {
            out.push(g);
        }
        Ok(serde_json::to_value(out).unwrap())
    });

    lp_bus::register("emby.aggregateOverview", move |_ctx, _seq, _a| {
        let c = lp_config::current();
        let active_server = c
            .active_account()
            .map(|a| a.server.clone())
            .unwrap_or_default();

        // 使用共享 Tokio blocking 线程池有界并发替代 3N 嵌套 OS 线程风暴
        let mut pairs = lp_httpx::runtime().block_on(async {
            let mut tasks = Vec::with_capacity(c.accounts.len());
            for (idx, acc) in c.accounts.iter().cloned().enumerate() {
                let cl = client.clone();
                let is_active = acc.server == active_server;
                let sess = session_of(&c, &acc);
                tasks.push(tokio::spawn(async move {
                    let mut ov = SourceOverview {
                        server_id: acc.server.clone(),
                        server_url: acc.active_line_url(),
                        server_name: acc.display_name(),
                        source_kind: acc.source_kind(),
                        is_file_browse: acc.is_file_browse(),
                        active: is_active,
                        counts: Counts::default(),
                        resume: Vec::new(),
                        error: None,
                    };
                    if acc.is_file_browse() || !acc.allow_aggregate() {
                        return (idx, ov);
                    }
                    let cl_c = cl.clone();
                    let s_c = sess.clone();
                    let hc = tokio::task::spawn_blocking(move || cl_c.counts_of(&s_c).ok());
                    let hr = tokio::task::spawn_blocking(move || cl.resume(&sess, 12));
                    let (rc, rr) = tokio::join!(hc, hr);
                    if let Ok(Some(cnt)) = rc {
                        ov.counts = cnt;
                    }
                    if let Ok(res) = rr {
                        match res {
                            Ok(items) => ov.resume = items,
                            Err(e) => ov.error = Some(e.to_string()),
                        }
                    }
                    (idx, ov)
                }));
            }
            let mut out = Vec::with_capacity(tasks.len());
            for t in tasks {
                if let Ok(p) = t.await {
                    out.push(p);
                }
            }
            out
        });
        pairs.sort_by_key(|(idx, _)| *idx);
        let out: Vec<SourceOverview> = pairs.into_iter().map(|(_, o)| o).collect();
        Ok(serde_json::to_value(out).unwrap())
    });
}
