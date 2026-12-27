// Package quark 实现夸克网盘文件浏览与双流播放（原画直链 + 云端转码 HLS）后端。
//
// 核心能力：
//   - PC 协议列目录（分页 + 自然排序 + 同目录缓存）与全盘搜索；
//   - 原画直链（file/download，配合本地多线程预取代理）与云端转码流（file/v2/play）双通道，
//     单次 ResolvePlay 返回全部分辨率/清晰度候选，支持播放中热切换；
//   - 当原画直链触发 23018 大文件限制或 400/403 拦截时自动回退至最高可用转码流；
//   - 捕获 Set-Cookie 中的动态令牌（如 __puus）并通过 CredentialRotator 持久化回配置；
//   - 自动匹配同目录同名外挂字幕（.srt/.ass/.ssa/.vtt）并缓存至本地供 mpv 加载。
package quark

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"time"

	"linplayer/core/paths"
	"linplayer/core/source"
)

const (
	defaultAPIBase = "https://drive-pc.quark.cn/1/clouddrive"
	defaultPanBase = "https://pan.quark.cn"
	defaultUOPBase = "https://uop.quark.cn"

	// DefaultUA 对齐夸克 PC 桌面端 User-Agent，降低直链接口 23018/风控拦截概率。
	DefaultUA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) quark-cloud-drive/2.5.20 Chrome/100.0.4896.160 Electron/18.3.5.4-b478491100 Safari/537.36 Channel/pckk_other_ch"

	defaultReferer = "https://pan.quark.cn/"
	defaultOrigin  = "https://pan.quark.cn"

	QualityOriginal      = "original"
	QualityTranscodeAuto = "transcode"
	transcodePrefix      = "transcode:"

	maxDirPages      = 5
	dirPageSize      = 100
	dirCacheTTL      = 90 * time.Second
	maxSubFileBytes  = 4 * 1024 * 1024
)

var subtitleExtensions = map[string]bool{
	"srt": true, "ass": true, "ssa": true, "vtt": true,
}

type dirCacheItem struct {
	entries []source.Entry
	at      time.Time
}

const maxDirCacheEntries = 64

// Backend 夸克网盘后端实现。
type Backend struct {
	apiBase string
	panBase string
	uopBase string

	mu         sync.Mutex
	cookies    map[string]string            // serverID -> 最新合并 Cookie
	cookieSeed map[string]string            // serverID -> 来源凭据基线（重新登录换新 Cookie 时自动失效旧缓存）
	rotated    map[string]map[string]string // serverID -> 待落盘凭据
	dirCache   map[string]dirCacheItem      // serverID|pdir -> 目录缓存
}

// New 创建生产环境夸克网盘后端。
func New() *Backend {
	return newWithBases(defaultAPIBase, defaultPanBase, defaultUOPBase)
}

func newWithBases(apiBase, panBase, uopBase string) *Backend {
	return &Backend{
		apiBase:    strings.TrimRight(apiBase, "/"),
		panBase:    strings.TrimRight(panBase, "/"),
		uopBase:    strings.TrimRight(uopBase, "/"),
		cookies:    map[string]string{},
		cookieSeed: map[string]string{},
		rotated:    map[string]map[string]string{},
		dirCache:   map[string]dirCacheItem{},
	}
}

// Kind 源类型标识。
func (*Backend) Kind() source.Kind { return source.KindQuark }

// TakeRotatedCredentials 返回并清空该服务器待落盘的轮换凭据（实现 source.CredentialRotator）。
func (b *Backend) TakeRotatedCredentials(serverID string) map[string]string {
	b.mu.Lock()
	defer b.mu.Unlock()
	u := b.rotated[serverID]
	if len(u) == 0 {
		return nil
	}
	delete(b.rotated, serverID)
	return u
}

// NormalizeCookie 清洗用户粘贴的 Cookie 文本（去首尾空白、换行与可选 "Cookie:" 前缀）。
func NormalizeCookie(raw string) string {
	s := strings.TrimSpace(raw)
	s = strings.ReplaceAll(s, "\r", "")
	s = strings.ReplaceAll(s, "\n", "; ")
	if len(s) >= 7 && strings.EqualFold(s[:7], "cookie:") {
		s = strings.TrimSpace(s[7:])
	}
	pairs := parseCookiePairs(s)
	return formatCookiePairs(pairs)
}

func (b *Backend) cookieOf(s *source.Server) string {
	if s == nil {
		return ""
	}
	var inputCK string
	if s.Extra != nil {
		inputCK = NormalizeCookie(s.Extra["cookie"])
	}
	if inputCK == "" && s.Token != nil {
		inputCK = NormalizeCookie(*s.Token)
	}
	b.mu.Lock()
	defer b.mu.Unlock()
	cached := b.cookies[s.ID]
	if cached != "" && (inputCK == "" || inputCK == b.cookieSeed[s.ID] || inputCK == cached) {
		return cached
	}
	if inputCK != "" && s.ID != "" {
		b.cookies[s.ID] = inputCK
		b.cookieSeed[s.ID] = inputCK
		delete(b.rotated, s.ID)
	}
	return inputCK
}

func (b *Backend) updateCookieFromResponse(serverID, baseCookie string, setCookies []*http.Cookie) string {
	if len(setCookies) == 0 {
		return baseCookie
	}
	if serverID == "" {
		merged, changed := mergeCookieHeader(baseCookie, setCookies)
		if !changed || merged == "" {
			return baseCookie
		}
		return merged
	}
	b.mu.Lock()
	defer b.mu.Unlock()
	cur := b.cookies[serverID]
	if cur == "" {
		cur = baseCookie
		if b.cookieSeed[serverID] == "" && baseCookie != "" {
			b.cookieSeed[serverID] = baseCookie
		}
	}
	merged, changed := mergeCookieHeader(cur, setCookies)
	if !changed || merged == "" {
		return cur
	}
	b.cookies[serverID] = merged
	b.rotated[serverID] = map[string]string{"cookie": merged}
	return merged
}

// FetchAccountInfo 校验 Cookie、顺手拉取 __puus 动态令牌，并返回昵称与合并后的完整 Cookie。
func (b *Backend) FetchAccountInfo(ctx context.Context, c *http.Client, rawCookie string) (nickname, mergedCookie string, err error) {
	ck := NormalizeCookie(rawCookie)
	if ck == "" {
		return "", "", source.Auth("请填写夸克网盘 Cookie")
	}
	// 1. 拉取账户昵称与基础 Cookie
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, b.panBase+"/account/info?fr=pc&platform=pc", nil)
	if err != nil {
		return "", ck, source.Msg("构造账号请求失败: %v", err)
	}
	applyQuarkHeaders(req, ck)
	resp, err := c.Do(req)
	if err != nil {
		return "", ck, source.Msg("连接夸克网盘失败: %v", err)
	}
	body, _ := io.ReadAll(io.LimitReader(resp.Body, 1<<20))
	resp.Body.Close()
	if m, ch := mergeCookieHeader(ck, resp.Cookies()); ch {
		ck = m
	}
	if resp.StatusCode == http.StatusUnauthorized || resp.StatusCode == http.StatusForbidden {
		return "", ck, source.Auth("夸克 Cookie 无效或已过期")
	}
	var infoResp struct {
		Success bool `json:"success"`
		Code    any  `json:"code"`
		Data    struct {
			Nickname string `json:"nickname"`
		} `json:"data"`
	}
	if json.Unmarshal(body, &infoResp) == nil && strings.TrimSpace(infoResp.Data.Nickname) != "" {
		nickname = strings.TrimSpace(infoResp.Data.Nickname)
	}

	// 2. 触发一次 drive-pc config 请求，补齐/刷新 __puus
	cfgReq, err := http.NewRequestWithContext(ctx, http.MethodGet, b.apiBase+"/config?pr=ucpro&fr=pc&uc_param_str=", nil)
	if err == nil {
		applyQuarkHeaders(cfgReq, ck)
		if cfgResp, derr := c.Do(cfgReq); derr == nil {
			_, _ = io.Copy(io.Discard, io.LimitReader(cfgResp.Body, 256*1024))
			cfgResp.Body.Close()
			if m, ch := mergeCookieHeader(ck, cfgResp.Cookies()); ch {
				ck = m
			}
		}
	}
	return nickname, ck, nil
}

// ListDir 列出夸克网盘指定目录（dirID 为空时列根目录 "0"）。
func (b *Backend) ListDir(ctx context.Context, c *http.Client, s *source.Server, dirID string) ([]source.Entry, error) {
	ck := b.cookieOf(s)
	if ck == "" {
		return nil, source.Auth("夸克网盘缺少 Cookie，请重新登录")
	}
	pdir := strings.TrimSpace(dirID)
	if pdir == "" {
		pdir = "0"
	}

	var out []source.Entry
	seen := map[string]bool{}
	for page := 1; page <= maxDirPages; page++ {
		q := url.Values{}
		q.Set("pr", "ucpro")
		q.Set("fr", "pc")
		q.Set("uc_param_str", "")
		q.Set("pdir_fid", pdir)
		q.Set("_page", fmt.Sprintf("%d", page))
		q.Set("_size", fmt.Sprintf("%d", dirPageSize))
		q.Set("_fetch_total", "1")
		q.Set("_fetch_sub_dirs", "0")
		q.Set("_sort", "file_type:asc,file_name:asc")

		var resp quarkListResp
		newCK, err := b.doJSON(ctx, c, s.ID, ck, http.MethodGet, b.apiBase+"/file/sort?"+q.Encode(), nil, &resp)
		ck = newCK
		if err != nil {
			return nil, err
		}
		if err := checkAPIStatus(resp.Status, resp.Code, resp.Message); err != nil {
			return nil, err
		}
		for _, item := range resp.Data.List {
			if item.Fid == "" || seen[item.Fid] {
				continue
			}
			seen[item.Fid] = true
			out = append(out, item.toEntry(pdir))
		}
		if len(resp.Data.List) < dirPageSize {
			break
		}
		if resp.Metadata.Total > 0 && len(out) >= resp.Metadata.Total {
			break
		}
	}

	source.SortEntriesNatural(out)

	now := time.Now()
	b.mu.Lock()
	for k, v := range b.dirCache {
		if now.Sub(v.at) > dirCacheTTL {
			delete(b.dirCache, k)
		}
	}
	key := s.ID + "|" + pdir
	if _, exists := b.dirCache[key]; !exists && len(b.dirCache) >= maxDirCacheEntries {
		var oldestKey string
		var oldestAt time.Time
		for k, v := range b.dirCache {
			if oldestKey == "" || v.at.Before(oldestAt) {
				oldestKey, oldestAt = k, v.at
			}
		}
		if oldestKey != "" {
			delete(b.dirCache, oldestKey)
		}
	}
	b.dirCache[key] = dirCacheItem{entries: append([]source.Entry(nil), out...), at: now}
	b.mu.Unlock()

	return out, nil
}

// Search 网盘内关键字搜索（实现 source.Searcher）。
func (b *Backend) Search(ctx context.Context, c *http.Client, s *source.Server, query string) ([]source.Entry, error) {
	ck := b.cookieOf(s)
	if ck == "" {
		return nil, source.Auth("夸克网盘缺少 Cookie，请重新登录")
	}
	kw := strings.TrimSpace(query)
	if kw == "" {
		return []source.Entry{}, nil
	}
	q := url.Values{}
	q.Set("pr", "ucpro")
	q.Set("fr", "pc")
	q.Set("uc_param_str", "")
	q.Set("q", kw)
	q.Set("_page", "1")
	q.Set("_size", "100")
	q.Set("_fetch_total", "1")
	q.Set("_sort", "file_type:asc,updated_at:desc")
	q.Set("_is_hl", "0")

	var resp quarkListResp
	if _, err := b.doJSON(ctx, c, s.ID, ck, http.MethodGet, b.apiBase+"/file/search?"+q.Encode(), nil, &resp); err != nil {
		return nil, err
	}
	if err := checkAPIStatus(resp.Status, resp.Code, resp.Message); err != nil {
		return nil, err
	}
	out := make([]source.Entry, 0, len(resp.Data.List))
	for _, item := range resp.Data.List {
		if item.Fid == "" {
			continue
		}
		out = append(out, item.toEntry(item.PdirFid))
	}
	source.SortEntriesNatural(out)
	return out, nil
}

// ResolvePlay 解析夸克视频的可播地址，返回原画直链与全部云端转码档位候选。
//
// qualityID 支持：
//   - "" 或 "original"：优先原画直链（失败或遇 23018 时自动回落最高可用转码流）；
//   - "transcode"：自动选择最高可用云端转码流；
//   - "transcode:<res>"（如 "transcode:4k" / "transcode:super"）：指定云端转码清晰度。
func (b *Backend) ResolvePlay(ctx context.Context, c *http.Client, s *source.Server, e *source.Entry, qualityID string) (*source.ResolvedPlay, error) {
	if e == nil || strings.TrimSpace(e.ID) == "" {
		return nil, source.Msg("缺少夸克文件 ID")
	}
	ck := b.cookieOf(s)
	if ck == "" {
		return nil, source.Auth("夸克网盘缺少 Cookie，请重新登录")
	}
	fid := strings.TrimSpace(e.ID)
	want := strings.TrimSpace(strings.ToLower(qualityID))
	wantTranscode := want == QualityTranscodeAuto || strings.HasPrefix(want, transcodePrefix)

	// 并发拉取直链与转码列表，单次起播即可完整展示所有可切换清晰度且不增加串联延迟。
	var (
		dlURL     string
		dlCK      string
		dlErr     error
		trStreams []transcodeStream
		trCK      string
		trErr     error
		wg        sync.WaitGroup
	)

	wg.Add(1)
	go func() {
		defer wg.Done()
		dlURL, dlCK, dlErr = b.fetchDownloadURL(ctx, c, s.ID, ck, fid)
	}()

	wg.Add(1)
	go func() {
		defer wg.Done()
		// 当主目标为原画直链时，转码查询给 5 秒预算避免拖慢首帧；
		// 显式要求转码流时给足 15 秒并允许遇到 21002（转码中）时短等待重试。
		trCtx := ctx
		var cancel context.CancelFunc
		retries := 0
		if wantTranscode {
			trCtx, cancel = context.WithTimeout(ctx, 15*time.Second)
			retries = 2
		} else {
			trCtx, cancel = context.WithTimeout(ctx, 5*time.Second)
		}
		defer cancel()
		trStreams, trCK, trErr = b.fetchTranscodeStreams(trCtx, c, s.ID, ck, fid, retries)
	}()

	wg.Wait()

	// 读取并发响应原子合并后的最新 Cookie（避免 dlCK 与 trCK 互相覆盖）
	latestCK := b.cookieOf(s)
	if latestCK == "" {
		if trCK != "" {
			latestCK = trCK
		} else if dlCK != "" {
			latestCK = dlCK
		} else {
			latestCK = ck
		}
	}

	// 汇总所有可用清晰度选项（高优先级在前）
	qualities := make([]source.PlayQuality, 0, len(trStreams)+1)
	if dlURL != "" {
		qualities = append(qualities, source.PlayQuality{
			ID:    QualityOriginal,
			Label: "原画直链 (多线程预取)",
			Rank:  1000,
		})
	}
	for _, ts := range trStreams {
		qualities = append(qualities, source.PlayQuality{
			ID:    transcodePrefix + ts.Resolution,
			Label: ts.Label,
			Rank:  ts.Rank,
		})
	}
	sort.SliceStable(qualities, func(i, j int) bool {
		return qualities[i].Rank > qualities[j].Rank
	})

	var (
		chosenURL string
		chosenID  string
	)
	if wantTranscode {
		targetRes := strings.TrimPrefix(want, transcodePrefix)
		if want == QualityTranscodeAuto {
			targetRes = ""
		}
		if ts, ok := pickTranscode(trStreams, targetRes); ok {
			chosenURL = ts.URL
			chosenID = transcodePrefix + ts.Resolution
		} else if dlURL != "" {
			chosenURL = dlURL
			chosenID = QualityOriginal
		}
	} else {
		if dlURL != "" {
			chosenURL = dlURL
			chosenID = QualityOriginal
		} else if ts, ok := pickTranscode(trStreams, ""); ok {
			chosenURL = ts.URL
			chosenID = transcodePrefix + ts.Resolution
		}
	}

	if chosenURL == "" {
		if dlErr != nil && source.IsAuthErr(dlErr) {
			return nil, dlErr
		}
		if trErr != nil && source.IsAuthErr(trErr) {
			return nil, trErr
		}
		if wantTranscode && trErr != nil {
			return nil, trErr
		}
		if dlErr != nil {
			return nil, dlErr
		}
		if trErr != nil {
			return nil, trErr
		}
		return nil, source.Msg("无法获取该夸克视频的播放地址")
	}

	ua := DefaultUA
	headers := map[string]string{
		"Cookie":  latestCK,
		"Referer": defaultReferer,
		"Origin":  defaultOrigin,
	}

	subs := b.resolveSiblingSubtitles(ctx, c, s.ID, latestCK, e)

	return &source.ResolvedPlay{
		URL:               chosenURL,
		Title:             e.Name,
		HTTPHeaders:       headers,
		UserAgentOverride: &ua,
		Subtitles:         subs,
		Qualities:         qualities,
		SelectedQualityID: &chosenID,
	}, nil
}

func (b *Backend) fetchDownloadURL(ctx context.Context, c *http.Client, serverID, ck, fid string) (string, string, error) {
	urls, newCK, err := b.fetchDownloadURLs(ctx, c, serverID, ck, []string{fid})
	if err != nil {
		return "", newCK, err
	}
	u := strings.TrimSpace(urls[fid])
	if u == "" {
		return "", newCK, source.Msg("夸克未返回下载直链")
	}
	return u, newCK, nil
}

func (b *Backend) fetchDownloadURLs(ctx context.Context, c *http.Client, serverID, ck string, fids []string) (map[string]string, string, error) {
	if len(fids) == 0 {
		return map[string]string{}, ck, nil
	}
	payload := map[string]any{"fids": fids}
	var resp struct {
		Status  int    `json:"status"`
		Code    int    `json:"code"`
		Message string `json:"message"`
		Data    []struct {
			Fid         string `json:"fid"`
			DownloadURL string `json:"download_url"`
		} `json:"data"`
	}
	newCK, err := b.doJSON(ctx, c, serverID, ck, http.MethodPost, b.apiBase+"/file/download?pr=ucpro&fr=pc&uc_param_str=", payload, &resp)
	if err != nil {
		return nil, newCK, err
	}
	if err := checkAPIStatus(resp.Status, resp.Code, resp.Message); err != nil {
		return nil, newCK, err
	}
	out := make(map[string]string, len(resp.Data))
	for _, d := range resp.Data {
		if d.Fid != "" && strings.TrimSpace(d.DownloadURL) != "" {
			out[d.Fid] = strings.TrimSpace(d.DownloadURL)
		}
	}
	return out, newCK, nil
}

type transcodeStream struct {
	Resolution string
	Label      string
	Rank       int
	URL        string
}

func (b *Backend) fetchTranscodeStreams(ctx context.Context, c *http.Client, serverID, ck, fid string, transcodeRetries int) ([]transcodeStream, string, error) {
	payload := map[string]any{
		"fid":         fid,
		"resolutions": "normal,low,high,super,2k,4k",
		"supports":    "fmp4,m3u8",
	}
	for attempt := 0; attempt <= transcodeRetries; attempt++ {
		var resp struct {
			Status  int    `json:"status"`
			Code    int    `json:"code"`
			Message string `json:"message"`
			Data    struct {
				VideoList []struct {
					Resolution string `json:"resolution"`
					VideoInfo  struct {
						URL    string `json:"url"`
						Width  int    `json:"width"`
						Height int    `json:"height"`
						Size   int64  `json:"size"`
					} `json:"video_info"`
				} `json:"video_list"`
			} `json:"data"`
		}
		newCK, err := b.doJSON(ctx, c, serverID, ck, http.MethodPost, b.apiBase+"/file/v2/play?pr=ucpro&fr=pc&uc_param_str=", payload, &resp)
		ck = newCK
		if err != nil {
			return nil, ck, err
		}
		// 21002: 视频云端转码中
		if resp.Code == 21002 && attempt < transcodeRetries {
			select {
			case <-time.After(3 * time.Second):
				continue
			case <-ctx.Done():
				return nil, ck, ctx.Err()
			}
		}
		if err := checkAPIStatus(resp.Status, resp.Code, resp.Message); err != nil {
			return nil, ck, err
		}
		var out []transcodeStream
		seen := map[string]bool{}
		for _, v := range resp.Data.VideoList {
			u := strings.TrimSpace(v.VideoInfo.URL)
			res := strings.ToLower(strings.TrimSpace(v.Resolution))
			if u == "" || res == "" || seen[res] {
				continue
			}
			seen[res] = true
			label, rank := resolutionMeta(res, v.VideoInfo.Width, v.VideoInfo.Height)
			out = append(out, transcodeStream{
				Resolution: res,
				Label:      label,
				Rank:       rank,
				URL:        u,
			})
		}
		sort.SliceStable(out, func(i, j int) bool { return out[i].Rank > out[j].Rank })
		return out, ck, nil
	}
	return nil, ck, source.Msg("云端转码尚未就绪，请稍后重试")
}

func pickTranscode(list []transcodeStream, wantRes string) (transcodeStream, bool) {
	if len(list) == 0 {
		return transcodeStream{}, false
	}
	if wantRes != "" {
		for _, item := range list {
			if item.Resolution == wantRes {
				return item, true
			}
		}
	}
	return list[0], true
}

func resolutionMeta(res string, width, height int) (string, int) {
	dim := ""
	if width > 0 && height > 0 {
		dim = fmt.Sprintf(" %dp", min(width, height))
	}
	switch res {
	case "4k":
		return "云端 4K (转码流)", 400
	case "2k":
		return "云端 2K (转码流)", 300
	case "super":
		return "云端超清 1080P", 200
	case "high":
		return "云端高清 720P", 100
	case "normal":
		return "云端流畅 480P", 50
	case "low":
		return "云端省流 360P", 20
	default:
		return "云端转码 (" + strings.ToUpper(res) + dim + ")", 40
	}
}

// resolveSiblingSubtitles 从目录缓存中匹配同目录同名外挂字幕并下载到本地临时目录。
// 任何失败一律静默跳过，绝不阻塞视频起播。
func (b *Backend) resolveSiblingSubtitles(ctx context.Context, c *http.Client, serverID, ck string, e *source.Entry) []source.Subtitle {
	if e == nil || len(e.Raw) == 0 {
		return []source.Subtitle{}
	}
	var rawMeta struct {
		PdirFid string `json:"pdir_fid"`
	}
	if json.Unmarshal(e.Raw, &rawMeta) != nil || rawMeta.PdirFid == "" {
		return []source.Subtitle{}
	}

	cacheKey := serverID + "|" + rawMeta.PdirFid
	b.mu.Lock()
	ci, ok := b.dirCache[cacheKey]
	if ok && time.Since(ci.at) > dirCacheTTL {
		delete(b.dirCache, cacheKey)
		ok = false
	}
	b.mu.Unlock()
	if !ok {
		return []source.Subtitle{}
	}

	videoStem := strings.ToLower(strings.TrimSuffix(e.Name, filepath.Ext(e.Name)))
	if videoStem == "" {
		return []source.Subtitle{}
	}

	var matched []source.Entry
	for _, item := range ci.entries {
		if item.IsDir || item.ID == e.ID {
			continue
		}
		ext := strings.ToLower(strings.TrimPrefix(filepath.Ext(item.Name), "."))
		if !subtitleExtensions[ext] {
			continue
		}
		if item.Size != nil && *item.Size > maxSubFileBytes {
			continue
		}
		subStem := strings.ToLower(strings.TrimSuffix(item.Name, filepath.Ext(item.Name)))
		if subStem == videoStem || strings.HasPrefix(subStem, videoStem+".") || strings.HasPrefix(subStem, videoStem+"_") || strings.HasPrefix(subStem, videoStem+"-") {
			matched = append(matched, item)
		}
	}
	if len(matched) == 0 {
		return []source.Subtitle{}
	}

	subCtx, cancel := context.WithTimeout(ctx, 6*time.Second)
	defer cancel()
	fids := make([]string, 0, len(matched))
	for _, m := range matched {
		fids = append(fids, m.ID)
	}
	urlMap, newCK, err := b.fetchDownloadURLs(subCtx, c, serverID, ck, fids)
	if err != nil || len(urlMap) == 0 {
		return []source.Subtitle{}
	}
	ck = newCK

	cacheDir := filepath.Join(paths.CacheDir(), "quark-subs")
	_ = os.MkdirAll(cacheDir, 0o755)

	out := make([]source.Subtitle, 0, len(matched))
	for _, m := range matched {
		dl := urlMap[m.ID]
		if dl == "" {
			continue
		}
		ext := strings.ToLower(filepath.Ext(m.Name))
		sum := sha256.Sum256([]byte(m.ID + "|" + m.Name))
		localPath := filepath.Join(cacheDir, hex.EncodeToString(sum[:8])+ext)
		if _, statErr := os.Stat(localPath); statErr != nil {
			if err := downloadSmallFile(subCtx, c, dl, ck, localPath); err != nil {
				continue
			}
		}
		title := m.Name
		out = append(out, source.Subtitle{
			URL:         localPath,
			Title:       &title,
			HTTPHeaders: map[string]string{},
		})
	}
	return out
}

func downloadSmallFile(ctx context.Context, c *http.Client, rawURL, ck, dst string) error {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, rawURL, nil)
	if err != nil {
		return err
	}
	applyQuarkHeaders(req, ck)
	resp, err := c.Do(req)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return fmt.Errorf("subtitle status %d", resp.StatusCode)
	}
	data, err := io.ReadAll(io.LimitReader(resp.Body, maxSubFileBytes+1))
	if err != nil || len(data) == 0 || len(data) > maxSubFileBytes {
		return errors.New("subtitle empty or too large")
	}
	tmp := dst + ".tmp"
	if err := os.WriteFile(tmp, data, 0o644); err != nil {
		return err
	}
	return os.Rename(tmp, dst)
}

func (b *Backend) doJSON(ctx context.Context, c *http.Client, serverID, ck, method, rawURL string, payload any, dst any) (string, error) {
	var bodyReader io.Reader
	if payload != nil {
		bs, err := json.Marshal(payload)
		if err != nil {
			return ck, source.Msg("编码夸克请求失败: %v", err)
		}
		bodyReader = bytes.NewReader(bs)
	}
	req, err := http.NewRequestWithContext(ctx, method, rawURL, bodyReader)
	if err != nil {
		return ck, source.Msg("构造夸克请求失败: %v", err)
	}
	applyQuarkHeaders(req, ck)
	if payload != nil {
		req.Header.Set("Content-Type", "application/json;charset=UTF-8")
	}
	resp, err := c.Do(req)
	if err != nil {
		return ck, source.Msg("请求夸克网盘失败: %v", err)
	}
	defer resp.Body.Close()

	ck = b.updateCookieFromResponse(serverID, ck, resp.Cookies())
	body, err := io.ReadAll(io.LimitReader(resp.Body, 8<<20))
	if err != nil {
		return ck, source.Msg("读取夸克响应失败: %v", err)
	}
	if resp.StatusCode == http.StatusUnauthorized || resp.StatusCode == http.StatusForbidden {
		return ck, source.Auth("夸克登录状态已失效（HTTP %d），请重新扫码或更新 Cookie", resp.StatusCode)
	}
	if err := json.Unmarshal(body, dst); err != nil {
		if resp.StatusCode >= 400 {
			return ck, source.Msg("夸克接口返回 HTTP %d", resp.StatusCode)
		}
		return ck, source.Msg("解析夸克响应失败: %v", err)
	}
	return ck, nil
}

func applyQuarkHeaders(req *http.Request, cookie string) {
	req.Header.Set("User-Agent", DefaultUA)
	req.Header.Set("Referer", defaultReferer)
	req.Header.Set("Origin", defaultOrigin)
	req.Header.Set("Accept", "application/json, text/plain, */*")
	if cookie != "" {
		req.Header.Set("Cookie", cookie)
	}
}

func checkAPIStatus(status, code int, message string) error {
	if (status == 0 || status == 200) && code == 0 {
		return nil
	}
	msg := strings.TrimSpace(message)
	switch {
	case status == 401 || code == 31001 || code == 41008 || code == 10002:
		if msg == "" {
			msg = "登录已失效，请重新扫码或更新 Cookie"
		}
		return source.Auth("夸克认证失败: %s", msg)
	case code == 23018:
		return source.Msg("夸克直链触发单文件大小限制 (code=23018)")
	default:
		if msg == "" {
			msg = fmt.Sprintf("status=%d code=%d", status, code)
		}
		return source.Msg("夸克网盘返回错误: %s", msg)
	}
}

type quarkFileItem struct {
	Fid        string `json:"fid"`
	PdirFid    string `json:"pdir_fid"`
	FileName   string `json:"file_name"`
	Dir        bool   `json:"dir"`
	File       bool   `json:"file"`
	Size       int64  `json:"size"`
	FormatType string `json:"format_type"`
	PreviewURL string `json:"preview_url"`
	Thumbnail  string `json:"thumbnail"`
	UpdatedAt  int64  `json:"l_updated_at"`
}

func (f quarkFileItem) toEntry(pdir string) source.Entry {
	isDir := f.Dir || (!f.File && f.FormatType == "")
	isVideo := !isDir && (source.IsVideoFileName(f.FileName) || strings.HasPrefix(strings.ToLower(f.FormatType), "video/"))
	var sz *int64
	if !isDir && f.Size > 0 {
		v := f.Size
		sz = &v
	}
	var thumb *string
	if t := strings.TrimSpace(f.PreviewURL); t != "" {
		thumb = &t
	} else if t := strings.TrimSpace(f.Thumbnail); t != "" {
		thumb = &t
	}
	parent := f.PdirFid
	if parent == "" {
		parent = pdir
	}
	raw, _ := json.Marshal(map[string]any{
		"fid":         f.Fid,
		"pdir_fid":    parent,
		"file_name":   f.FileName,
		"size":        f.Size,
		"format_type": f.FormatType,
		"updated_at":  f.UpdatedAt,
	})
	return source.Entry{
		ID:       f.Fid,
		Name:     f.FileName,
		IsDir:    isDir,
		IsVideo:  isVideo,
		Size:     sz,
		ThumbURL: thumb,
		Raw:      raw,
	}
}

type quarkListResp struct {
	Status  int    `json:"status"`
	Code    int    `json:"code"`
	Message string `json:"message"`
	Data    struct {
		List []quarkFileItem `json:"list"`
	} `json:"data"`
	Metadata struct {
		Total int `json:"_total"`
	} `json:"metadata"`
}

// ---------------------------------------------------------------------------
// Cookie 解析与合并（保持键唯一与确定性顺序，支持 __puus 等动态令牌轮换）
// ---------------------------------------------------------------------------

type cookiePair struct {
	Key string
	Val string
}

func parseCookiePairs(raw string) []cookiePair {
	var out []cookiePair
	idx := map[string]int{}
	for _, part := range strings.Split(raw, ";") {
		part = strings.TrimSpace(part)
		if part == "" {
			continue
		}
		k, v, ok := strings.Cut(part, "=")
		k = strings.TrimSpace(k)
		v = strings.TrimSpace(v)
		if !ok || k == "" {
			continue
		}
		if pos, exists := idx[k]; exists {
			out[pos].Val = v
		} else {
			idx[k] = len(out)
			out = append(out, cookiePair{Key: k, Val: v})
		}
	}
	return out
}

func formatCookiePairs(pairs []cookiePair) string {
	parts := make([]string, 0, len(pairs))
	for _, p := range pairs {
		if p.Key == "" {
			continue
		}
		parts = append(parts, p.Key+"="+p.Val)
	}
	return strings.Join(parts, "; ")
}

func mergeCookieHeader(oldHeader string, setCookies []*http.Cookie) (string, bool) {
	if len(setCookies) == 0 {
		return oldHeader, false
	}
	pairs := parseCookiePairs(oldHeader)
	idx := make(map[string]int, len(pairs))
	for i, p := range pairs {
		idx[p.Key] = i
	}
	changed := false
	for _, sc := range setCookies {
		if sc == nil || strings.TrimSpace(sc.Name) == "" {
			continue
		}
		// 跳过明确删除且值为空的 Set-Cookie
		if sc.Value == "" && sc.MaxAge < 0 {
			continue
		}
		name := strings.TrimSpace(sc.Name)
		val := strings.TrimSpace(sc.Value)
		if val == "" {
			continue
		}
		if pos, ok := idx[name]; ok {
			if pairs[pos].Val != val {
				pairs[pos].Val = val
				changed = true
			}
		} else {
			idx[name] = len(pairs)
			pairs = append(pairs, cookiePair{Key: name, Val: val})
			changed = true
		}
	}
	if !changed {
		return oldHeader, false
	}
	return formatCookiePairs(pairs), true
}
