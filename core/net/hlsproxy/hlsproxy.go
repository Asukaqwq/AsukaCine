// Package hlsproxy 为 libmpv 提供轻量本地 HTTP HLS(.m3u8) 转发代理。
//
// 为什么需要它：
//   - Android 端自编 libmpv 默认找不到系统 CA 证书库（尤其 Android 14+ 迁至
//     /apex/com.android.conscrypt/cacerts），直接打开 https://...m3u8 会报
//     "TLS certificate verification failed"。
//   - Go 标准库 crypto/x509 + 项目 tlspolicy 原生兼容全平台系统根证书与自签名白名单，
//     由本地 127.0.0.1 代理完成 HTTPS 握手与自定义 Header（Cookie / Referer / UA）透传，
//     mpv 只读本机明文回环，彻底消除跨平台 TLS 差异与全局 http-header-fields 污染。
//
// 安全约束：
//   - 仅监听 127.0.0.1 随机端口，路径前缀带本次随机生成的 128-bit token。
//   - 禁止开放 SSRF：仅允许访问主入口 URL 以及从上游合法 .m3u8 中解析登记的 http(s) URL。
//   - 媒体分片（.ts / .m4s / .mp4）零全量缓冲流式转发，并透传 Range / Content-Range。
package hlsproxy

import (
	"bytes"
	"context"
	"crypto/rand"
	"crypto/subtle"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"path"
	"regexp"
	"strconv"
	"strings"
	"sync"
	"time"

	"linplayer/core/httpx"
	"linplayer/core/net/tlspolicy"
)

const (
	maxRedirects     = 10
	maxPlaylistBytes = 8 * 1024 * 1024 // 8 MiB 上限，防异常响应耗尽内存
	maxEntries       = 65536           // 覆盖 70+ 小时 4s 分片，同时防止无界增长
)

var (
	uriAttrRe  = regexp.MustCompile(`URI="([^"]+)"`)
	safeExtRe  = regexp.MustCompile(`^\.[a-z0-9]{1,8}$`)
	utf8BOM    = []byte{0xEF, 0xBB, 0xBF}
)

type entry struct {
	upstream   string
	isPlaylist bool
	ext        string
}

// Handle 一个运行中的本地 HLS 转发代理。Close 即停服并取消全部在飞上游请求。
type Handle struct {
	// URL 交给 mpv 的本地播放列表地址，如 http://127.0.0.1:<port>/<token>/m/0.m3u8
	URL string

	upstream string
	token    string
	ua       string
	headers  map[string]string
	client   *http.Client
	rt       http.RoundTripper

	srv    *http.Server
	ln     net.Listener
	ctx    context.Context
	cancel context.CancelFunc
	once   sync.Once

	mu      sync.RWMutex
	entries map[int]entry
	byURL   map[string]int
	nextID  int
}

// Start 为一条 HLS 上游 URL 启动本地转发代理（使用项目 tlspolicy 证书策略）。
func Start(masterURL, ua string, headers map[string]string) (*Handle, error) {
	rt := tlspolicy.TransportWith(func(tr *http.Transport) {
		tr.ResponseHeaderTimeout = 20 * time.Second
		tr.IdleConnTimeout = 60 * time.Second
		tr.MaxIdleConnsPerHost = 8
	})
	return startWithTransport(masterURL, ua, headers, rt)
}

func startWithTransport(masterURL, ua string, headers map[string]string, rt http.RoundTripper) (*Handle, error) {
	u, err := url.Parse(strings.TrimSpace(masterURL))
	if err != nil || (u.Scheme != "http" && u.Scheme != "https") || u.Host == "" {
		return nil, fmt.Errorf("无效的 HLS 上游地址")
	}

	var tb [16]byte
	if _, err := rand.Read(tb[:]); err != nil {
		return nil, fmt.Errorf("生成代理令牌失败: %w", err)
	}
	token := hex.EncodeToString(tb[:])

	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		return nil, fmt.Errorf("监听本地 HLS 代理端口失败: %w", err)
	}

	hdrCopy := make(map[string]string, len(headers))
	for k, v := range headers {
		if strings.TrimSpace(k) != "" {
			hdrCopy[k] = v
		}
	}
	if strings.TrimSpace(ua) == "" {
		ua = httpx.UA()
	}

	ctx, cancel := context.WithCancel(context.Background())
	h := &Handle{
		upstream: u.String(),
		token:    token,
		ua:       ua,
		headers:  hdrCopy,
		rt:       rt,
		ln:       ln,
		ctx:      ctx,
		cancel:   cancel,
		entries:  make(map[int]entry, 64),
		byURL:    make(map[string]int, 64),
	}
	h.client = &http.Client{
		Transport: rt,
		CheckRedirect: func(req *http.Request, via []*http.Request) error {
			if len(via) >= maxRedirects {
				return errors.New("HLS 重定向次数过多")
			}
			h.applyHeaders(req)
			if len(via) > 0 {
				if rng := via[0].Header.Get("Range"); rng != "" && req.Header.Get("Range") == "" {
					req.Header.Set("Range", rng)
				}
				if ifRng := via[0].Header.Get("If-Range"); ifRng != "" && req.Header.Get("If-Range") == "" {
					req.Header.Set("If-Range", ifRng)
				}
			}
			return nil
		},
	}

	rootPath, ok := h.registerLocked(u.String(), true)
	if !ok {
		cancel()
		_ = ln.Close()
		return nil, errors.New("注册 HLS 根地址失败")
	}
	h.URL = "http://" + ln.Addr().String() + rootPath

	h.srv = &http.Server{
		Handler:           h,
		ReadHeaderTimeout: 10 * time.Second,
		IdleTimeout:       60 * time.Second,
		BaseContext:       func(net.Listener) context.Context { return ctx },
	}
	go func() {
		_ = h.srv.Serve(ln)
	}()
	return h, nil
}

// Upstream 返回主入口上游地址。
func (h *Handle) Upstream() string {
	if h == nil {
		return ""
	}
	return h.upstream
}

// Close 停止本地代理并中断在飞上游请求（幂等，可重复调用）。
func (h *Handle) Close() {
	if h == nil {
		return
	}
	h.once.Do(func() {
		h.cancel()
		if h.srv != nil {
			_ = h.srv.Close()
		}
		if h.ln != nil {
			_ = h.ln.Close()
		}
		if c, ok := h.rt.(interface{ CloseIdleConnections() }); ok {
			c.CloseIdleConnections()
		}
	})
}

func (h *Handle) applyHeaders(req *http.Request) {
	if h.ua != "" {
		req.Header.Set("User-Agent", h.ua)
	}
	for k, v := range h.headers {
		req.Header.Set(k, v)
	}
}

func safeExtOf(rawURL string) string {
	u, err := url.Parse(rawURL)
	if err != nil {
		return ""
	}
	ext := strings.ToLower(path.Ext(u.Path))
	if safeExtRe.MatchString(ext) {
		return ext
	}
	return ""
}

func isPlaylistPath(rawURL string) bool {
	ext := safeExtOf(rawURL)
	return ext == ".m3u8" || ext == ".m3u"
}

func (h *Handle) localPathFor(id int, e entry) string {
	if e.isPlaylist {
		return fmt.Sprintf("/%s/m/%d.m3u8", h.token, id)
	}
	return fmt.Sprintf("/%s/s/%d%s", h.token, id, e.ext)
}

func (h *Handle) registerLocked(upstream string, isPlaylist bool) (string, bool) {
	if id, exists := h.byURL[upstream]; exists {
		e := h.entries[id]
		if isPlaylist && !e.isPlaylist {
			e.isPlaylist = true
			h.entries[id] = e
		}
		return h.localPathFor(id, e), true
	}
	if len(h.entries) >= maxEntries {
		return "", false
	}
	id := h.nextID
	h.nextID++
	e := entry{
		upstream:   upstream,
		isPlaylist: isPlaylist,
		ext:        safeExtOf(upstream),
	}
	h.entries[id] = e
	h.byURL[upstream] = id
	return h.localPathFor(id, e), true
}

func (h *Handle) register(upstream string, isPlaylist bool) (string, bool) {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.registerLocked(upstream, isPlaylist)
}

func (h *Handle) lookup(id int) (entry, bool) {
	h.mu.RLock()
	defer h.mu.RUnlock()
	e, ok := h.entries[id]
	return e, ok
}

func (h *Handle) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet && r.Method != http.MethodHead {
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
		return
	}
	// 路径格式: /<token>/<m|s>/<id>[.<ext>]
	parts := strings.Split(strings.TrimPrefix(r.URL.Path, "/"), "/")
	if len(parts) != 3 {
		http.NotFound(w, r)
		return
	}
	if subtle.ConstantTimeCompare([]byte(parts[0]), []byte(h.token)) != 1 {
		http.NotFound(w, r)
		return
	}
	if parts[1] != "m" && parts[1] != "s" {
		http.NotFound(w, r)
		return
	}
	idStr := parts[2]
	if dot := strings.IndexByte(idStr, '.'); dot >= 0 {
		idStr = idStr[:dot]
	}
	id, err := strconv.Atoi(idStr)
	if err != nil || id < 0 {
		http.NotFound(w, r)
		return
	}
	ent, ok := h.lookup(id)
	if !ok {
		http.NotFound(w, r)
		return
	}

	req, err := http.NewRequestWithContext(r.Context(), r.Method, ent.upstream, nil)
	if err != nil {
		http.Error(w, "bad upstream request", http.StatusBadGateway)
		return
	}
	h.applyHeaders(req)
	if rng := r.Header.Get("Range"); rng != "" {
		req.Header.Set("Range", rng)
	}
	if ifRng := r.Header.Get("If-Range"); ifRng != "" {
		req.Header.Set("If-Range", ifRng)
	}

	resp, err := h.client.Do(req)
	if err != nil {
		if r.Context().Err() != nil {
			return
		}
		http.Error(w, "upstream error: "+err.Error(), http.StatusBadGateway)
		return
	}
	defer resp.Body.Close()

	ct := strings.ToLower(resp.Header.Get("Content-Type"))
	looksPlaylist := ent.isPlaylist ||
		strings.Contains(ct, "mpegurl") ||
		strings.Contains(ct, "application/vnd.apple.mpegurl")

	// HEAD 请求或非 2xx 响应直接透传头与状态码
	if r.Method == http.MethodHead || resp.StatusCode < 200 || resp.StatusCode >= 300 || !looksPlaylist {
		copyPassHeaders(w.Header(), resp)
		w.WriteHeader(resp.StatusCode)
		if r.Method != http.MethodHead {
			_, _ = io.Copy(w, resp.Body)
		}
		return
	}

	// 读取播放列表正文（限 8 MiB），以最终跳转后的 resp.Request.URL 为基准重写分片/子表 URI
	raw, err := io.ReadAll(io.LimitReader(resp.Body, maxPlaylistBytes+1))
	if err != nil {
		if r.Context().Err() != nil {
			return
		}
		http.Error(w, "read playlist failed", http.StatusBadGateway)
		return
	}
	if len(raw) > maxPlaylistBytes {
		http.Error(w, "playlist too large", http.StatusBadGateway)
		return
	}

	trimmed := bytes.TrimPrefix(raw, utf8BOM)
	trimmedCheck := bytes.TrimSpace(trimmed)
	if !bytes.HasPrefix(trimmedCheck, []byte("#EXTM3U")) {
		// 并非标准 M3U8（例如上游偶尔直接返回了流或 JSON）：原样透传不破坏数据
		copyPassHeaders(w.Header(), resp)
		w.Header().Set("Content-Length", strconv.Itoa(len(raw)))
		w.WriteHeader(resp.StatusCode)
		_, _ = w.Write(raw)
		return
	}

	baseURL := resp.Request.URL
	if baseURL == nil {
		baseURL, _ = url.Parse(ent.upstream)
	}
	rewritten := h.rewriteM3U8(string(trimmed), baseURL)
	w.Header().Set("Content-Type", "application/vnd.apple.mpegurl; charset=utf-8")
	w.Header().Set("Cache-Control", "no-store")
	w.Header().Set("Content-Length", strconv.Itoa(len(rewritten)))
	w.WriteHeader(resp.StatusCode)
	_, _ = io.WriteString(w, rewritten)
}

func copyPassHeaders(dst http.Header, resp *http.Response) {
	for _, k := range []string{"Content-Type", "Content-Range", "Accept-Ranges"} {
		if v := resp.Header.Get(k); v != "" {
			dst.Set(k, v)
		}
	}
	if !resp.Uncompressed && resp.ContentLength >= 0 {
		dst.Set("Content-Length", strconv.FormatInt(resp.ContentLength, 10))
	}
}

func (h *Handle) resolveAndRegister(rawRef string, baseURL *url.URL, forcePlaylist bool) string {
	refStr := strings.TrimSpace(rawRef)
	if refStr == "" || baseURL == nil {
		return rawRef
	}
	ref, err := url.Parse(refStr)
	if err != nil {
		return rawRef
	}
	// 保留 data: / skd: 等非 HTTP 内联或 DRM URI
	if ref.Scheme != "" && !strings.EqualFold(ref.Scheme, "http") && !strings.EqualFold(ref.Scheme, "https") {
		return rawRef
	}
	resolved := baseURL.ResolveReference(ref)
	if resolved == nil || (resolved.Scheme != "http" && resolved.Scheme != "https") || resolved.Host == "" {
		return rawRef
	}
	asPlaylist := forcePlaylist || isPlaylistPath(resolved.String())
	if localPath, ok := h.register(resolved.String(), asPlaylist); ok {
		return localPath
	}
	return rawRef
}

func (h *Handle) rewriteM3U8(body string, baseURL *url.URL) string {
	lines := strings.Split(body, "\n")
	out := make([]string, 0, len(lines))
	nextIsPlaylist := false
	for _, rawLine := range lines {
		line := strings.TrimRight(rawLine, "\r")
		trimmed := strings.TrimSpace(line)
		if trimmed == "" {
			out = append(out, line)
			continue
		}
		if strings.HasPrefix(trimmed, "#") {
			upper := strings.ToUpper(trimmed)
			if strings.HasPrefix(upper, "#EXT-X-STREAM-INF:") {
				nextIsPlaylist = true
			}
			// 标签内嵌 URI="..."（如 #EXT-X-KEY、#EXT-X-MAP、#EXT-X-MEDIA、#EXT-X-I-FRAME-STREAM-INF 等）
			if strings.Contains(line, `URI="`) {
				tagIsPlaylist := strings.HasPrefix(upper, "#EXT-X-MEDIA:") ||
					strings.HasPrefix(upper, "#EXT-X-I-FRAME-STREAM-INF:") ||
					strings.HasPrefix(upper, "#EXT-X-RENDITION-REPORT:")
				line = uriAttrRe.ReplaceAllStringFunc(line, func(match string) string {
					sub := uriAttrRe.FindStringSubmatch(match)
					if len(sub) != 2 {
						return match
					}
					rewritten := h.resolveAndRegister(sub[1], baseURL, tagIsPlaylist)
					return `URI="` + rewritten + `"`
				})
			}
			out = append(out, line)
			continue
		}
		rewritten := h.resolveAndRegister(trimmed, baseURL, nextIsPlaylist)
		nextIsPlaylist = false
		out = append(out, rewritten)
	}
	return strings.Join(out, "\n")
}
