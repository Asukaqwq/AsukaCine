package player

import (
	"testing"

	"linplayer/core/config"

	"linplayer/core/emby"
)

// track-list 解析。
//
// ★ 解不动时返回**空表不是 nil** —— 调用方拿到 null 直接遍历会抛错,
// 在透明窗口下就是一片黑且不报错。
func TestParseTracks(t *testing.T) {
	for _, bad := range []string{"", "   ", "不是 JSON", "{}"} {
		got := parseTracks(bad)
		if got == nil {
			t.Fatalf("%q 应返回空表而不是 nil", bad)
		}
		if len(got) != 0 {
			t.Fatalf("%q 不该解出轨道: %+v", bad, got)
		}
	}

	raw := `[
		{"id":1,"type":"video","selected":true},
		{"id":2,"type":"audio","lang":"jpn","title":"日语","default":true,"selected":true},
		{"id":3,"type":"sub","lang":"chi","external":true,"codec":"ass"},
		{"id":4,"type":"其它没见过的类型"}
	]`
	got := parseTracks(raw)
	if len(got) != 3 {
		t.Fatalf("不认识的轨道类型要丢掉,实得 %d 条: %+v", len(got), got)
	}
	if got[1].Kind != "audio" || got[1].Lang != "jpn" || got[1].Title != "日语" ||
		!got[1].Default || !got[1].Selected {
		t.Fatalf("音轨字段不对: %+v", got[1])
	}
	if got[2].Codec != "ass" {
		t.Fatalf("字幕格式没透出来: %+v —— 字幕列表第二行就是它", got[2])
	}
	if got[2].Kind != "sub" || !got[2].External {
		t.Fatalf("外挂字幕轨没标出来: %+v —— UI 分不出内封和外挂", got[2])
	}
	// id 要是字符串:切轨时直接喂 mpv 的 aid/sid,而那两个属性认 "no" 这种非数字值
	if got[0].ID != "1" {
		t.Fatalf("轨道 id 该是字符串: %q", got[0].ID)
	}
}

// ★★ 外挂字幕**必须等 FILE_LOADED 才挂**。
//
// loadfile 只是排队就返回,紧跟着调 sub-add 必定拿到 -12(MPV_ERROR_COMMAND),
// 而当年那句 `let _ =` 把它吞了 —— 表现就是「外挂字幕挂了等于没挂」。
//
// 这条测试只钉**排队与取用**这一半(挂载本身要真 mpv):
// 记进 pendingSubs 之后,onFileLoaded 必须把它们取走且只取一次。
func TestPendingSubs等FileLoaded才取走(t *testing.T) {
	currentMu.Lock()
	pendingSubs = []emby.ExternalSub{{URL: "http://h/a.ass", Title: "简体"}, {URL: "http://h/b.srt", Title: "英文"}}
	currentMu.Unlock()

	onFileLoaded() // mpv 没起来,sub-add 会失败并记日志 —— 这里只看队列有没有被取走

	currentMu.Lock()
	left := pendingSubs
	currentMu.Unlock()
	if len(left) != 0 {
		t.Fatalf("FILE_LOADED 之后待挂队列该清空,实得 %d 条", len(left))
	}

	// 再来一次不该重复挂(换片时上一片的字幕不能跟过来)
	onFileLoaded()
	currentMu.Lock()
	left = pendingSubs
	currentMu.Unlock()
	if len(left) != 0 {
		t.Fatalf("重复的 FILE_LOADED 不该凭空冒出待挂字幕: %+v", left)
	}
}

// 杜比视界 + 「自动软解」开着时,hwdec 要被压成 no。
//
// ★ 判据用 VideoRangeType 不是 VideoRange —— 只看 HDR 会把 HDR10 一起误判成 DV,
// 白白掉进软解、白白卡顿。那部分在 emby.hasDolbyVision 里测,这里只测「压不压」。
func TestApplyPlaybackDefaults(t *testing.T) {
	// 这条不碰 mpv(没起来时 setProp 是空操作),只验它不 panic 且分支走对。
	// 真正的「hwdec 有没有生效」要回读 mpv 的 hwdec-current,那是真机自检的事。
	defer func() {
		if r := recover(); r != nil {
			t.Fatalf("不该 panic: %v", r)
		}
	}()
	p := config.DefaultPrefs()
	applyPlaybackDefaults(p, false, false)
	applyPlaybackDefaults(p, true, true)
	p.DolbyAutoSW = false
	applyPlaybackDefaults(p, true, true)
}

func TestBuildAudioFilterAndReset(t *testing.T) {
	if got := buildAudioFilter(false, false); got != "" {
		t.Fatalf("both off should be empty, got %q", got)
	}
	if got := buildAudioFilter(true, false); got != audioFilterLoudnorm {
		t.Fatalf("loudnorm only mismatch: %q", got)
	}
	if got := buildAudioFilter(false, true); got != audioFilterVoice {
		t.Fatalf("voice boost only mismatch: %q", got)
	}
	both := buildAudioFilter(true, true)
	if both != audioFilterVoice+","+audioFilterLoudnorm {
		t.Fatalf("voice boost must precede loudnorm for peak limiting, got %q", both)
	}
	resetAudioEffects()
	if audioLoudnessNorm || audioVoiceBoost {
		t.Fatalf("resetAudioEffects should clear both flags")
	}
}

func TestSleepTimerModesAndCancel(t *testing.T) {
	if !validSleepMode("off") || !validSleepMode("15") || !validSleepMode("30") || !validSleepMode("60") || !validSleepMode("episode") {
		t.Fatalf("expected all standard sleep modes valid")
	}
	if validSleepMode("99") {
		t.Fatalf("unexpected valid mode 99")
	}
	m, rem := setSleepTimerMode("15")
	if m != "15" || rem <= 890 || rem > 900 {
		t.Fatalf("expected ~900s for 15m mode, got mode=%q rem=%d", m, rem)
	}
	m, rem = setSleepTimerMode("episode")
	if m != "episode" || rem != 0 {
		t.Fatalf("expected episode mode with 0 rem, got mode=%q rem=%d", m, rem)
	}
	cancelSleepTimer()
	sleepMu.Lock()
	gotMode, gotRem := sleepSnapshotLocked(sleepDeadline)
	sleepMu.Unlock()
	if gotMode != "off" || gotRem != 0 {
		t.Fatalf("expected off after cancel, got mode=%q rem=%d", gotMode, gotRem)
	}
}

func TestEffectiveHwdec(t *testing.T) {
	base := config.DefaultPrefs()
	cases := []struct {
		name      string
		isAndroid bool
		hwdec     string
		dolbySW   bool
		dv        bool
		hdr       bool
		want      string
	}{
		{"android_zero_copy_sdr", true, "mediacodec,mediacodec-copy", true, false, false, "mediacodec,mediacodec-copy"},
		{"android_zero_copy_hdr_fallback", true, "mediacodec,mediacodec-copy", true, false, true, "mediacodec-copy"},
		{"android_zero_copy_dv_sw", true, "mediacodec,mediacodec-copy", true, true, true, "no"},
		{"android_zero_copy_dv_nosw_fallback", true, "mediacodec,mediacodec-copy", false, true, false, "mediacodec-copy"},
		{"android_compat_sdr", true, "mediacodec-copy", true, false, false, "mediacodec-copy"},
		{"android_autosafe_hdr", true, "auto-safe", true, false, true, "auto-safe"},
		{"android_off", true, "no", true, false, false, "no"},
		{"desktop_ignores_android_hwdec", false, "mediacodec,mediacodec-copy", true, false, false, "auto-safe"},
		{"desktop_dv_sw", false, "auto-safe", true, true, true, "no"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			p := base
			p.Hwdec = tc.hwdec
			p.DolbyAutoSW = tc.dolbySW
			got, _ := effectiveHwdec(tc.isAndroid, p, tc.dv, tc.hdr)
			if got != tc.want {
				t.Fatalf("got %q, want %q", got, tc.want)
			}
		})
	}
}

func TestSeekMode(t *testing.T) {
	cases := []struct {
		name     string
		args     map[string]any
		fastSeek bool
		want     string
	}{
		{"fastSeek_on_default", map[string]any{}, true, "absolute+keyframes"},
		{"fastSeek_off_default", map[string]any{}, false, "absolute+exact"},
		{"explicit_exact_true_overrides_fastSeek", map[string]any{"exact": true}, true, "absolute+exact"},
		{"explicit_exact_false_overrides_exact", map[string]any{"exact": false}, false, "absolute+keyframes"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			if got := seekMode(tc.args, tc.fastSeek); got != tc.want {
				t.Fatalf("seekMode(%v, %v) = %q, want %q", tc.args, tc.fastSeek, got, tc.want)
			}
		})
	}
}
