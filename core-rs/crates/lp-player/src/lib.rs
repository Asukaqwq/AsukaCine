//! libmpv 播放引擎、渲染通道、超分/补帧/片头片尾/字幕/弹幕排版/缩略图模块（对齐 core/player）。

pub mod danmaku;
pub mod engine;
pub mod interp_cmds;
pub mod load;
pub mod mpv_api;
pub mod playback;
pub mod prefs_cmds;
pub mod subfont;
pub mod subtitle;
pub mod thumb;
pub mod transport;
pub mod warm;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde_json::{Value, json};

use lp_bus::{BusError, E_INVALID, E_UNSUPPORTED};

pub use engine::{
    close, command, gl_init, gl_render, gl_swapped, gl_uninit, gl_wants_redraw, prop, prop_f,
    set_prop, set_surface,
};
pub use load::get_play_url;
pub use playback::{current, register_cancel_hook};
pub use prefs_cmds::{save_prefs, session_from};
pub use subtitle::{
    ExtractedSubtitle, MpvSubTrack, extract_audio_from_cached_mkv_span,
    extract_subtitle_by_track_id, extract_subtitle_by_track_id_with_opts,
    find_first_non_ai_sub_track_id, find_sub_track_by_file, hide_cmd_window,
    is_ai_translated_track, is_bitmap_codec, lookup_sub_track, mount_or_reload_ai_sub_track,
    register_ffmpeg_resolver, resolve_ffmpeg_bin, select_cached_time_window,
};
pub use transport::register_download_path_resolver;
pub use warm::{cached_kind, cached_spans, local_source};

pub fn register_commands() {
    lp_source::register_play_executor(Arc::new(playback::PlayerSourceExecutor));

    danmaku::register_danmaku_commands();
    prefs_cmds::register_prefs_commands();
    interp_cmds::register_interp_commands();
    transport::register_transport();
    warm::register_warm_commands();
    thumb::register_thumb_commands();
    subtitle::register_subtitle_commands();

    lp_bus::register("debug.mpvProp", |_ctx, _seq, a| {
        let name = a.get("name").and_then(Value::as_str).unwrap_or_default();
        if name.is_empty() {
            return Err(BusError::new(E_INVALID, "缺少 name"));
        }
        let v = prop(name);
        if v.is_empty() {
            return Err(BusError::with_detail(E_UNSUPPORTED, "属性不可用", name));
        }
        Ok(json!({"name": name, "value": v}))
    });

    lp_bus::register("debug.glCounters", |_ctx, _seq, _a| {
        Ok(json!({
            "renderCalls": engine::RENDER_CALLS.load(Ordering::Relaxed),
            "swapCalls": engine::SWAP_CALLS.load(Ordering::Relaxed),
        }))
    });
}

#[cfg(test)]
mod tests {
    use crate::danmaku::{DanmakuItem, DmStyle, layout, merge_same};
    use crate::engine::base_options;
    use crate::load::load_args;
    use crate::subtitle::sanitize_mpv_conf;
    use crate::transport::{Track, choose_tracks};
    use lp_config::Prefs;

    #[test]
    fn base_options_keep_cve_guard_and_preroll_and_sanitize_mpv_conf() {
        let opts = base_options("auto-safe", "/tmp/sc", "/tmp/conf");
        assert!(opts.iter().any(|(k, v)| k == "vd" && v == "-magicyuv"));
        assert!(opts.iter().any(|(k, v)| k == "demuxer-mkv-subtitle-preroll" && v == "yes"));
        assert!(opts.iter().any(|(k, v)| k == "demuxer-mkv-subtitle-preroll-secs" && v == "8"));
        assert!(opts.iter().any(|(k, v)| k == "ytdl" && v == "no"));

        let (clean, dropped) = sanitize_mpv_conf("vo=gpu\nscale=ewa_lanczos\ninclude=foo.conf\n");
        assert_eq!(dropped.len(), 2);
        assert!(clean.contains("# [LinPlayer 忽略] vo=gpu"));
        assert!(clean.contains("scale=ewa_lanczos"));

        assert_eq!(
            load_args("http://127.0.0.1/a.mkv", 120.5, false),
            vec!["loadfile", "http://127.0.0.1/a.mkv", "replace", "-1", "start=120.500"]
        );
        assert_eq!(
            load_args("http://127.0.0.1/a.mkv", 120.5, true),
            vec!["loadfile", "http://127.0.0.1/a.mkv", "replace", "start=120.500"]
        );
    }

    #[test]
    fn track_selection_and_danmaku_layout_match_contract() {
        let tracks = vec![
            Track {
                id: "1".into(),
                kind: "sub".into(),
                title: "English".into(),
                lang: "eng".into(),
                default: false,
                selected: false,
                external: false,
                ff_index: 2,
                codec: "subrip".into(),
            },
            Track {
                id: "2".into(),
                kind: "sub".into(),
                title: "简体中文".into(),
                lang: "chi".into(),
                default: false,
                selected: false,
                external: true,
                ff_index: -1,
                codec: "ass".into(),
            },
        ];
        let mut p = Prefs::default();
        p.sub_regex = "简体".into();
        let (sid, _) = choose_tracks(&tracks, &p);
        assert_eq!(sid, "2");

        p.sub_enabled = false;
        let (sid_off, _) = choose_tracks(&tracks, &p);
        assert_eq!(sid_off, "no");

        let raw = vec![
            DanmakuItem { time: 1.0, mode: 1, color: 0xFFFFFF, text: "草".into(), count: 1, lane: 0, w: 0.0 },
            DanmakuItem { time: 2.0, mode: 1, color: 0xFFFFFF, text: "草".into(), count: 1, lane: 0, w: 0.0 },
        ];
        let merged = merge_same(&raw, 10.0);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].count, 2);
        let laid = layout(&merged, DmStyle {
            area: 0.5,
            scale: 1.0,
            opacity: 1.0,
            speed: 1.0,
            top_lines: 4,
            bottom_lines: 4,
            merge: true,
            bold: false,
        });
        assert_eq!(laid.len(), 1);
        assert_eq!(laid[0].text, "草 ×2");
    }
}
