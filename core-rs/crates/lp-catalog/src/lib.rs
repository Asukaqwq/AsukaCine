//! 聚合视界与排行榜服务模块（对齐 core/aggregate + core/ranking）。

pub mod aggregate;
pub mod ranking;

pub fn register_commands(version: &str) {
    aggregate::register_aggregate_commands(version);
    ranking::register_ranking_commands();
}

#[cfg(test)]
mod tests {
    use super::ranking::*;

    #[test]
    fn bangumi_mirror_and_dandan_sig_match_contract() {
        assert_eq!(
            mirror_bangumi_image("//lain.bgm.tv/pic/cover/c/ab/cd.jpg").as_deref(),
            Some("https://bgmimg.anibt.net/pic/cover/c/ab/cd.jpg")
        );
        let sig = dandan_signature("id1", "/api/v2/trending/all/hot/week", 1700000000, "sec");
        assert!(!sig.is_empty());
        assert!(available_categories().iter().any(|c| c.id == "bangumi_rank"));
    }
}
