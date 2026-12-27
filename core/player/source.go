package player

// 源播放(网盘 / 局域网 / 资源站)的起播入口。
//
// 和 Emby 那条路的区别只有三点,别的一律共用:
//
//	① 地址和逐流头由源后端解析出来,不走 Emby 的 PlaybackInfo
//	② **没有 MediaStreams**,判不出杜比视界 → 按用户设的默认解码方式走
//	③ 上报走源自己的 ReportProgress(有服务端观看记录的源才有),不是 Emby 三件套

import (
	"context"
	"strings"
	"time"

	"linplayer/core/bus"
	"linplayer/core/config"
	"linplayer/core/emby"
	"linplayer/core/history"
	"linplayer/core/net/hlsproxy"
	"linplayer/core/net/prefetch"
)

func isDirectHTTPMediaURL(raw string) bool {
	u := strings.ToLower(strings.TrimSpace(raw))
	if !strings.HasPrefix(u, "http://") && !strings.HasPrefix(u, "https://") {
		return false
	}
	pathPart := u
	if i := strings.IndexAny(pathPart, "?#"); i >= 0 {
		pathPart = pathPart[:i]
	}
	if strings.HasSuffix(pathPart, ".m3u8") || strings.HasSuffix(pathPart, ".mpd") {
		return false
	}
	return true
}

func isM3U8URL(raw string) bool {
	u := strings.ToLower(strings.TrimSpace(raw))
	if !strings.HasPrefix(u, "http://") && !strings.HasPrefix(u, "https://") {
		return false
	}
	pathPart := u
	if i := strings.IndexAny(pathPart, "?#"); i >= 0 {
		pathPart = pathPart[:i]
	}
	return strings.HasSuffix(pathPart, ".m3u8")
}

func isHLSURL(raw string) bool {
	u := strings.ToLower(strings.TrimSpace(raw))
	pathPart := u
	if i := strings.IndexAny(pathPart, "?#"); i >= 0 {
		pathPart = pathPart[:i]
	}
	return strings.HasSuffix(pathPart, ".m3u8") || strings.HasSuffix(pathPart, ".mpd")
}

// PlaySourceWithProxy 起播源地址：
//   - HTTP(S) .m3u8（如夸克云端转码流）：走本地 HLS 转发代理（复用 Go 系统 CA、tlspolicy 与逐流头，
//     彻底避免 Android libmpv 直连 HTTPS 报 TLS 证书错误）；
//   - HTTP(S) 非 HLS 直链（如夸克原画直链）：走本地多线程 Range 预取代理（含短链失效重签）；
//   - 代理启动失败时自动无缝回退直连，且新流交接成功后再平滑回收旧代理，避免切流瞬间断包。
func PlaySourceWithProxy(ctx context.Context, url, title string, resumeSecs float64,
	headers map[string]string, ua string, subs []emby.ExternalSub,
	onInvalid prefetch.ResignWithHeadersFn) (map[string]any, error) {
	if r := ensureMpv(); r != 0 {
		return nil, bus.NewErr(bus.EInternal, mpvDownMsg)
	}
	if !waitRenderCtx(5 * time.Second) {
		return nil, bus.NewErr(bus.EInternal,
			"视频通道未就绪:UI 还没调 lp_gl_init。起播必须排在它之后(SPEC §7.2 约束 6)")
	}

	prefs := config.Current().PrefsOf()
	setShaderScope("")
	applyPlaybackDefaults(prefs, false, false)

	playTarget := url
	playHeaders := headers
	playUA := ua
	streamMode := "direct"
	var (
		nextPrefetch *prefetch.Handle
		nextHLS      *hlsproxy.Handle
	)
	if isM3U8URL(url) {
		streamMode = "hls"
		if h := startHLSProxy(url, ua, headers); h != nil {
			nextHLS = h
			playTarget = h.URL
			playHeaders = nil
			playUA = ""
		}
	} else if isHLSURL(url) {
		streamMode = "hls"
	} else if isDirectHTTPMediaURL(url) {
		if h := startSourcePrefetch(ctx, url, prefs, ua, headers, onInvalid); h != nil {
			nextPrefetch = h
			playTarget = h.URL
			playHeaders = nil
			playUA = ""
			streamMode = "proxy"
		}
	}

	currentMu.Lock()
	current = nil
	pendingSubs = nil
	currentCtx = nil
	for _, s := range subs {
		pendingSubs = append(pendingSubs, s)
	}
	currentMu.Unlock()

	bus.Logf("info", "SOURCE PLAY %s mode=%s resume=%.1f headers=%d subs=%d", title, streamMode, resumeSecs, len(playHeaders), len(subs))

	if err := loadWith(playTarget, resumeSecs, playHeaders, playUA); err != nil {
		if nextPrefetch != nil {
			nextPrefetch.Close()
		}
		if nextHLS != nil {
			nextHLS.Close()
		}
		return nil, bus.NewErr(bus.EInternal, "%v", err)
	}
	swapProxies(nextPrefetch, nextHLS)

	return map[string]any{
		"resume_secs":   resumeSecs,
		"external_subs": len(subs),
		"stream_mode":   streamMode,
	}, nil
}

// PlaySource 起播一条已经解析好的源地址。
//
//	url        可播地址(本地源给的是**裸路径**,不是 file://)
//	title      片名,只用于日志与 OSD
//	resumeSecs 续播位置
//	headers    逐流请求头(WebDAV 的 Basic、网盘的 Cookie…)
//	ua         整条流的 UA 覆盖,空 = 默认口径
//	subs       外挂字幕(URL 自鉴权的源,如 ani-rss 的 ?s=token)
//
// ★ 返回实际起播的续播位置,和 Emby 那条对齐。
func PlaySource(url, title string, resumeSecs float64,
	headers map[string]string, ua string, subs []emby.ExternalSub) (map[string]any, error) {
	return PlaySourceRecorded(url, title, resumeSecs, headers, ua, subs, nil)
}

// SourceHistory 数据源播放进观看记录要的上下文(D20):scope = `开放键:`,候选条目由统一结构折出。
type SourceHistory struct {
	Scope     string
	Candidate history.Candidate
	Ref       []byte // 条目快照 + 线路 + 集,见 history.Record.SourceRef
}

// PlaySourceRecorded 同 PlaySource,另带观看记录上下文(nil = 不记录,网盘/本机源就是这样)。
func PlaySourceRecorded(url, title string, resumeSecs float64,
	headers map[string]string, ua string, subs []emby.ExternalSub, rec *SourceHistory) (map[string]any, error) {

	if r := ensureMpv(); r != 0 {
		return nil, bus.NewErr(bus.EInternal, mpvDownMsg)
	}
	if !waitRenderCtx(5 * time.Second) {
		return nil, bus.NewErr(bus.EInternal,
			"视频通道未就绪:UI 还没调 lp_gl_init。起播必须排在它之后(SPEC §7.2 约束 6)")
	}

	prefs := config.Current().PrefsOf()
	// ★ 源播放没有 Emby 的 MediaStreams,**判不出 DV** → 按用户设的默认解码方式走。
	//   硬塞一个 isDolbyVision=true 会让所有网盘片都跑软解,白白卡顿。
	setShaderScope("") // 源没有「剧」这个概念,档位按全局记
	applyPlaybackDefaults(prefs, false, false)

	/* ★★ 换片时 pending 字幕和当前目标**必须在 loadfile 之前复位**。
	   排在后面的话,上一片的外挂字幕会挂到这一片上,而且旧的 current 还会被
	   状态轮询拍回来 —— 表现是「第二个片子露出上一片的信息」。 */
	currentMu.Lock()
	current = nil
	pendingSubs = nil
	currentCtx = nil // 源播放不是 Emby,清掉观看记录上下文,别把网盘进度记到上一部 Emby 片上
	if rec != nil {
		currentCtx = &historyContext{scope: rec.Scope, candidate: rec.Candidate, sourceRef: rec.Ref}
	}
	for _, s := range subs {
		pendingSubs = append(pendingSubs, s)
	}
	currentMu.Unlock()

	playTarget := url
	playHeaders := headers
	playUA := ua
	var nextHLS *hlsproxy.Handle
	if isM3U8URL(url) {
		if h := startHLSProxy(url, ua, headers); h != nil {
			nextHLS = h
			playTarget = h.URL
			playHeaders = nil
			playUA = ""
		}
	}

	bus.Logf("info", "SOURCE PLAY %s resume=%.1f headers=%d subs=%d", title, resumeSecs, len(playHeaders), len(subs))

	if err := loadWith(playTarget, resumeSecs, playHeaders, playUA); err != nil {
		if nextHLS != nil {
			nextHLS.Close()
		}
		return nil, bus.NewErr(bus.EInternal, "%v", err)
	}
	swapProxies(nil, nextHLS)

	return map[string]any{
		"resume_secs":   resumeSecs,
		"external_subs": len(subs),
	}, nil
}
