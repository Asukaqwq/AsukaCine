package localserve

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"net/http"
	"net/url"
	"os"
	"path"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"time"

	"linplayer/core/imgcache"
)

// ActorAvatarScheme 内部虚拟图片协议前缀：仅供 localserve.handleImg 识别并执行
// 「Emby PrimaryImageTag 主图优先 → 缺失/404/空图时按演员名回退自定义静态 HTTP/本地目录头像源 + 持久化缓存」。
const ActorAvatarScheme = "lp-actor://"

const (
	actorIndexTTL          = 10 * time.Minute
	actorPrimaryNegTTL     = 10 * time.Minute
	actorFallbackNegTTL    = 5 * time.Minute
	actorSourceDownTTL     = 60 * time.Second
	actorMultiProbeTimeout = 2500 * time.Millisecond
	actorIndexMaxBytes     = 8 * 1024 * 1024
)

var (
	actorSourceGlobalMu sync.RWMutex
	actorSourceGlobal   string
)

// SetActorAvatarSourceDefault 更新进程级自定义演员头像兜底源（支持多源），并立即失效旧索引与冷却状态。
func SetActorAvatarSourceDefault(raw string) {
	cleaned := strings.TrimSpace(raw)
	actorSourceGlobalMu.Lock()
	actorSourceGlobal = cleaned
	actorSourceGlobalMu.Unlock()
	if s := Default(); s != nil {
		s.SetActorAvatarSource(cleaned)
	}
}

// ActorAvatarSource 返回当前生效的进程级自定义演员头像源原始配置（空串表示关闭）。
func ActorAvatarSource() string {
	actorSourceGlobalMu.RLock()
	defer actorSourceGlobalMu.RUnlock()
	return actorSourceGlobal
}

// ParseActorSources 解析多兜底源配置：支持逗号（含中文逗号）、分号（含中文分号）与换行分隔，保持优先级顺序并去重。
func ParseActorSources(raw string) []string {
	raw = strings.TrimSpace(raw)
	if raw == "" {
		return nil
	}
	parts := strings.FieldsFunc(raw, func(r rune) bool {
		return r == '\n' || r == '\r' || r == ',' || r == ';' || r == '，' || r == '；'
	})
	out := make([]string, 0, len(parts))
	seen := make(map[string]bool, len(parts))
	for _, p := range parts {
		item := strings.Trim(strings.TrimSpace(p), `"'`)
		if item == "" || seen[item] {
			continue
		}
		seen[item] = true
		out = append(out, item)
	}
	return out
}

// BuildActorAvatarURL 构造演职员兜底代理虚拟地址（交由三端既有的 /img?src=... 通道加载）。
func BuildActorAvatarURL(name, primaryURL string) string {
	name = strings.TrimSpace(name)
	if name == "" {
		return ""
	}
	q := url.Values{}
	q.Set("name", name)
	if p := strings.TrimSpace(primaryURL); p != "" {
		q.Set("primary", p)
	}
	return ActorAvatarScheme + "avatar?" + q.Encode()
}

// actorFallbackCacheKey 跨线路统一持久化缓存键：不绑定具体局域网/Tailscale IP，
// 确保在房间局域网缓存的头像出门走 Tailscale 时 100% 复用本地磁盘缓存（365 天有效）。
func actorFallbackCacheKey(name string) string {
	return "lp-actor:v1:" + strings.TrimSpace(name)
}

type actorIndexCache struct {
	source    string
	fetchedAt time.Time
	exact     map[string]string
	folded    map[string]string
	baseURL   string // HTTP 索引的相对路径基址
	isLocal   bool
	localRoot string
}

type actorAvatarState struct {
	source      string
	indexes     map[string]*actorIndexCache
	idxInflight map[string]chan struct{}
	primaryNeg  map[string]time.Time
	fallbackNeg map[string]time.Time
	sourceDown  map[string]time.Time
}

func (s *Server) ensureActorStateLocked() *actorAvatarState {
	if s.actorState == nil {
		s.actorState = &actorAvatarState{
			source:      ActorAvatarSource(),
			indexes:     map[string]*actorIndexCache{},
			idxInflight: map[string]chan struct{}{},
			primaryNeg:  map[string]time.Time{},
			fallbackNeg: map[string]time.Time{},
			sourceDown:  map[string]time.Time{},
		}
	}
	return s.actorState
}

// SetActorAvatarSource 更新当前 localserve 实例的自定义演员头像源并清空旧索引、冷却与负缓存。
func (s *Server) SetActorAvatarSource(raw string) {
	cleaned := strings.TrimSpace(raw)
	s.actorMu.Lock()
	st := s.ensureActorStateLocked()
	st.source = cleaned
	clear(st.indexes)
	clear(st.primaryNeg)
	clear(st.fallbackNeg)
	clear(st.sourceDown)
	s.actorMu.Unlock()
}

func (s *Server) currentActorSource() string {
	s.actorMu.Lock()
	defer s.actorMu.Unlock()
	st := s.ensureActorStateLocked()
	if st.source != "" {
		return st.source
	}
	return ActorAvatarSource()
}

func (s *Server) isActorNeg(primary bool, key string) bool {
	if key == "" {
		return false
	}
	now := time.Now()
	s.actorMu.Lock()
	defer s.actorMu.Unlock()
	st := s.ensureActorStateLocked()
	m := st.fallbackNeg
	if primary {
		m = st.primaryNeg
	}
	exp, ok := m[key]
	if !ok {
		return false
	}
	if now.After(exp) {
		delete(m, key)
		return false
	}
	return true
}

func (s *Server) markActorNeg(primary bool, key string, ttl time.Duration) {
	if key == "" {
		return
	}
	s.actorMu.Lock()
	defer s.actorMu.Unlock()
	st := s.ensureActorStateLocked()
	m := st.fallbackNeg
	if primary {
		m = st.primaryNeg
	}
	if len(m) >= 4096 {
		clear(m)
	}
	m[key] = time.Now().Add(ttl)
}

func (s *Server) isActorSourceDown(src string) bool {
	if src == "" {
		return false
	}
	now := time.Now()
	s.actorMu.Lock()
	defer s.actorMu.Unlock()
	st := s.ensureActorStateLocked()
	exp, ok := st.sourceDown[src]
	if !ok {
		return false
	}
	if now.After(exp) {
		delete(st.sourceDown, src)
		return false
	}
	return true
}

func (s *Server) markActorSourceDown(src string, ttl time.Duration) {
	if src == "" {
		return
	}
	s.actorMu.Lock()
	defer s.actorMu.Unlock()
	st := s.ensureActorStateLocked()
	st.sourceDown[src] = time.Now().Add(ttl)
}

func (s *Server) clearActorSourceDown(src string) {
	if src == "" {
		return
	}
	s.actorMu.Lock()
	defer s.actorMu.Unlock()
	st := s.ensureActorStateLocked()
	delete(st.sourceDown, src)
}

// handleActorAvatar 处理 /img?src=lp-actor://avatar?name=...&primary=...
func (s *Server) handleActorAvatar(w http.ResponseWriter, r *http.Request, rawSrc string, q url.Values) {
	u, err := url.Parse(rawSrc)
	if err != nil {
		http.Error(w, "无效的演员头像地址", http.StatusBadRequest)
		return
	}
	aq := u.Query()
	name := strings.TrimSpace(aq.Get("name"))
	primary := strings.TrimSpace(aq.Get("primary"))
	if name == "" && primary == "" {
		http.Error(w, "缺少演员名称", http.StatusNotFound)
		return
	}

	wq, hq := q.Get("w"), q.Get("h")
	wantH := 0
	if allDigits(hq) {
		wantH, _ = strconv.Atoi(hq)
	}
	forceRefresh := q.Get("refresh") == "1"
	cacheOnly := q.Get("cache_only") == "1"

	// 1) 校验可选的 Emby 主图地址（严格复用既有白名单，绝不引入 SSRF 漏洞）
	var (
		primaryOK       bool
		primaryHeaders  http.Header
		primaryOrigin   string
		primaryUpstream string
		primaryKey      string
		primaryRaw      bool
	)
	if primary != "" {
		if h, ok := s.lookup(primary); ok {
			if o, okO := originOf(primary); okO {
				pRaw := s.isRaw(o)
				pw, ph := wq, hq
				if pRaw {
					pw, ph = "", ""
				}
				if up, uerr := withSize(primary, pw, ph); uerr == nil {
					primaryOK = true
					primaryHeaders = h
					primaryOrigin = o
					primaryUpstream = up
					primaryKey = s.canonicalKey(o, up)
					primaryRaw = pRaw
				}
			}
		}
	}

	sources := ParseActorSources(s.currentActorSource())
	fbKey := ""
	if len(sources) > 0 && name != "" {
		fbKey = actorFallbackCacheKey(name)
	}

	// 2) 优先命中已有磁盘/内存持久化缓存（主图缓存优先；若无主图或主图已确认 404，直接命中跨线路兜底缓存）
	if !forceRefresh {
		if primaryOK {
			if b := s.lookupCached(primaryOrigin, primary, primaryUpstream, primaryKey, wq, hq, primaryRaw); isLikelyImage(b) {
				if !primaryRaw && len(b) > healSizeThreshold {
					if shrunk := downscaleLimited(b, wantH); len(shrunk) < len(b) {
						b = shrunk
						imgcache.Put2L(primaryKey, b)
					}
				}
				writeImage(w, b, true, primaryRaw)
				return
			}
		}
		if fbKey != "" && (!primaryOK || s.isActorNeg(true, primaryKey)) {
			if b := imgcache.Get2L(fbKey); isLikelyImage(b) {
				writeImage(w, b, true, true)
				return
			}
		}
	}

	if cacheOnly {
		w.WriteHeader(http.StatusNoContent)
		return
	}

	// 3) 优先回源 Emby/极影视主图（存在 PrimaryImageTag 且未处于主图 404 负缓存中）
	if primaryOK && (forceRefresh || !s.isActorNeg(true, primaryKey)) {
		if rem := s.cooldownRemaining(primaryOrigin); rem <= 0 {
			b, ferr := s.fetchSingleflight(r.Context(), primaryOrigin, primaryKey, primaryUpstream, primaryHeaders, wantH, primaryRaw)
			if ferr == nil && isLikelyImage(b) {
				writeImage(w, b, false, primaryRaw)
				return
			}
			if errors.Is(ferr, context.Canceled) {
				return
			}
			// 仅主图明确 404/空体/非图片时写入短时负缓存；429/5xx/网络超时不毒化负缓存
			if isActorNotFoundErr(ferr) || (ferr == nil && !isLikelyImage(b)) {
				s.markActorNeg(true, primaryKey, actorPrimaryNegTTL)
			}
		}
	}

	// 4) 回退至自定义演员头像多源列表（按顺序容灾切换 + 断网源 60s 冷却 + 跨线路共享持久化缓存）
	if len(sources) == 0 || name == "" || fbKey == "" {
		http.Error(w, "演员头像不可用", http.StatusNotFound)
		return
	}
	if !forceRefresh {
		if b := imgcache.Get2L(fbKey); isLikelyImage(b) {
			writeImage(w, b, true, true)
			return
		}
		if s.isActorNeg(false, fbKey) {
			http.Error(w, "演员头像未命中", http.StatusNotFound)
			return
		}
	}

	b, ferr := s.fetchActorFallbackMulti(r.Context(), sources, name, forceRefresh)
	if ferr != nil || !isLikelyImage(b) {
		if errors.Is(ferr, context.Canceled) {
			return
		}
		// 仅明确 404/不存在/非图片时记入负缓存；切网瞬态超时或 5xx 不写 5 分钟负缓存，避免屏蔽 60s 冷却恢复
		if isActorNotFoundErr(ferr) || (ferr == nil && !isLikelyImage(b)) {
			s.markActorNeg(false, fbKey, actorFallbackNegTTL)
		}
		http.Error(w, "演员头像未命中", http.StatusNotFound)
		return
	}
	if wantH > 0 && len(b) > 128*1024 {
		if shrunk := downscaleLimited(b, wantH); len(shrunk) > 0 && isLikelyImage(shrunk) {
			b = shrunk
		}
	}
	imgcache.Put2L(fbKey, b)
	writeImage(w, b, false, true)
}

func isHTTPActorSource(source string) bool {
	low := strings.ToLower(source)
	return strings.HasPrefix(low, "http://") || strings.HasPrefix(low, "https://")
}

func isActorNotFoundErr(err error) bool {
	if err == nil {
		return false
	}
	if errors.Is(err, os.ErrNotExist) {
		return true
	}
	var uerr *upstreamStatusError
	if errors.As(err, &uerr) {
		return uerr.status == http.StatusNotFound || uerr.status == http.StatusGone
	}
	return false
}

// fetchActorFallbackMulti 按配置顺序遍历多个兜底源：
// - 自动跳过处于 60s 断网冷却中的不可达源（若全部都在冷却中则兜底按原顺序全试一遍）；
// - 多源模式下单个 HTTP 源使用 2.5s 快探超时，避免出门连不到局域网 IP 干等 20s；
// - 遇到网络错误/超时/5xx 时标记该源冷却 60s 并无缝切下一源；遇到 404 不拉黑但继续尝试后续源。
func (s *Server) fetchActorFallbackMulti(ctx context.Context, sources []string, name string, forceRefresh bool) ([]byte, error) {
	if len(sources) == 0 {
		return nil, os.ErrNotExist
	}
	multi := len(sources) > 1
	candidates := make([]string, 0, len(sources))
	if forceRefresh || !multi {
		candidates = sources
	} else {
		for _, src := range sources {
			if !s.isActorSourceDown(src) {
				candidates = append(candidates, src)
			}
		}
		// 若全部源都在冷却窗口内，放行按原顺序重探一遍，防止恢复联网后被锁死
		if len(candidates) == 0 {
			candidates = sources
		}
	}

	var lastErr error = os.ErrNotExist
	for _, src := range candidates {
		if ctx.Err() != nil {
			return nil, ctx.Err()
		}
		tryCtx := ctx
		var cancel context.CancelFunc
		if multi && isHTTPActorSource(src) {
			tryCtx, cancel = context.WithTimeout(ctx, actorMultiProbeTimeout)
		}
		b, err := s.fetchActorFallbackSingle(tryCtx, src, name, forceRefresh)
		if cancel != nil {
			cancel()
		}
		if err == nil && isLikelyImage(b) {
			s.clearActorSourceDown(src)
			return b, nil
		}
		if ctx.Err() != nil {
			return nil, ctx.Err()
		}
		if err != nil {
			lastErr = err
			if multi && isHTTPActorSource(src) && !isActorNotFoundErr(err) {
				// 连接超时、拒绝、不可达或 5xx：记入 60s 冷却，让同页其余演职员 0ms 跳过
				s.markActorSourceDown(src, actorSourceDownTTL)
			}
		}
	}
	return nil, lastErr
}

func (s *Server) fetchActorFallbackSingle(ctx context.Context, source, name string, forceRefresh bool) ([]byte, error) {
	if isHTTPActorSource(source) {
		return s.fetchActorHTTP(ctx, source, name, forceRefresh)
	}
	return s.fetchActorLocal(ctx, source, name, forceRefresh)
}

func (s *Server) fetchActorHTTP(ctx context.Context, source, name string, forceRefresh bool) ([]byte, error) {
	// 形态 1：模板地址，例如 http://nas:8099/actors/{name}.jpg
	if strings.Contains(source, "{name}") {
		target := strings.ReplaceAll(source, "{name}", url.PathEscape(name))
		b, err := s.fetch(ctx, target, nil)
		if err == nil && isLikelyImage(b) {
			return b, nil
		}
		return nil, err
	}

	isDirectIndex := strings.HasSuffix(strings.ToLower(strings.SplitN(source, "?", 2)[0]), ".json")

	// 形态 2：可选 index.json 索引（若探测 index.json 发生网络/超时错误则立刻返回该错误，触发多源快切）
	idx, idxErr := s.getOrLoadHTTPActorIndex(ctx, source, isDirectIndex, forceRefresh)
	if idxErr != nil && !isActorNotFoundErr(idxErr) {
		return nil, idxErr
	}
	if idx != nil {
		if rel, ok := lookupActorIndex(idx, name); ok {
			if target, okURL := resolveActorIndexedURL(source, idx.baseURL, rel); okURL {
				b, err := s.fetch(ctx, target, nil)
				if err == nil && isLikelyImage(b) {
					return b, nil
				}
				if err != nil && !isActorNotFoundErr(err) {
					return nil, err
				}
			}
		}
		if isDirectIndex {
			return nil, os.ErrNotExist
		}
	} else if isDirectIndex {
		return nil, os.ErrNotExist
	}

	// 形态 3：目录基址直拼 <base>/<encodeURIComponent(name)>.(jpg|jpeg|png|webp)
	base := strings.TrimRight(source, "/")
	escaped := url.PathEscape(name)
	for _, ext := range []string{".jpg", ".jpeg", ".png", ".webp"} {
		target := base + "/" + escaped + ext
		b, err := s.fetch(ctx, target, nil)
		if err == nil && isLikelyImage(b) {
			return b, nil
		}
		if err != nil && !isActorNotFoundErr(err) {
			// 连接拒绝 / 超时 / 5xx 等非 404 错误直接中止，立刻切下一源
			return nil, err
		}
	}
	return nil, os.ErrNotExist
}

func (s *Server) getOrLoadHTTPActorIndex(ctx context.Context, source string, isDirectIndex, forceRefresh bool) (*actorIndexCache, error) {
	for {
		s.actorMu.Lock()
		st := s.ensureActorStateLocked()
		if !forceRefresh {
			if cached, ok := st.indexes[source]; ok && cached != nil && !cached.isLocal && time.Since(cached.fetchedAt) < actorIndexTTL {
				s.actorMu.Unlock()
				return cached, nil
			}
		}
		if ch, busy := st.idxInflight[source]; busy {
			s.actorMu.Unlock()
			select {
			case <-ch:
				forceRefresh = false
				continue
			case <-ctx.Done():
				return nil, ctx.Err()
			}
		}
		ch := make(chan struct{})
		st.idxInflight[source] = ch
		s.actorMu.Unlock()

		var indexURL, baseURL string
		if isDirectIndex {
			indexURL = source
			if u, err := url.Parse(source); err == nil {
				dir := path.Dir(u.Path)
				if dir == "." {
					dir = "/"
				}
				u.Path = strings.TrimRight(dir, "/") + "/"
				u.RawQuery = ""
				u.Fragment = ""
				baseURL = u.String()
			}
		} else {
			baseURL = strings.TrimRight(source, "/") + "/"
			indexURL = baseURL + "index.json"
		}

		loaded := &actorIndexCache{
			source:    source,
			fetchedAt: time.Now(),
			exact:     map[string]string{},
			folded:    map[string]string{},
			baseURL:   baseURL,
		}
		fetchCtx, cancel := context.WithTimeout(ctx, 8*time.Second)
		b, fetchErr := s.fetchRawBounded(fetchCtx, indexURL, actorIndexMaxBytes)
		cancel()

		cacheIt := false
		if fetchErr == nil && len(b) > 0 {
			parseActorIndexJSON(b, loaded)
			cacheIt = true
		} else if isActorNotFoundErr(fetchErr) {
			// 服务端在线但未提供 index.json：缓存空索引 10 分钟，避免每次都多打一次 404
			cacheIt = true
		}

		s.actorMu.Lock()
		st = s.ensureActorStateLocked()
		if cacheIt {
			st.indexes[source] = loaded
		}
		if st.idxInflight[source] == ch {
			delete(st.idxInflight, source)
		}
		close(ch)
		s.actorMu.Unlock()

		if !cacheIt && fetchErr != nil {
			// 网络/超时错误不缓存空索引，返回错误给上层触发多源故障切换
			return nil, fetchErr
		}
		return loaded, nil
	}
}

func (s *Server) fetchRawBounded(ctx context.Context, u string, limit int64) ([]byte, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, u, nil)
	if err != nil {
		return nil, err
	}
	resp, err := s.Client.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return nil, &upstreamStatusError{status: resp.StatusCode}
	}
	return readAllLimited(resp.Body, limit)
}

func readAllLimited(r interface{ Read([]byte) (int, error) }, limit int64) ([]byte, error) {
	var buf bytes.Buffer
	tmp := make([]byte, 16*1024)
	var total int64
	for {
		n, err := r.Read(tmp)
		if n > 0 {
			total += int64(n)
			if total > limit {
				return nil, fmt.Errorf("响应超过上限 %d 字节", limit)
			}
			buf.Write(tmp[:n])
		}
		if err != nil {
			if err.Error() == "EOF" {
				return buf.Bytes(), nil
			}
			return buf.Bytes(), err
		}
	}
}

// parseActorIndexJSON 兼容常见 index.json 结构：
// 1) {"楪カレン": "楪カレン.jpg"} 或 {"楪カレン": "SSIS-001/.actors/楪カレン.jpg"}
// 2) {"actors": {...}, "base_url": "..."} / {"items": {...}}
// 3) ["楪カレン.jpg", "橘メアリー.png"]
func parseActorIndexJSON(b []byte, out *actorIndexCache) {
	b = bytes.TrimSpace(b)
	if len(b) == 0 {
		return
	}
	if b[0] == '[' {
		var list []string
		if json.Unmarshal(b, &list) == nil {
			for _, f := range list {
				f = strings.TrimSpace(f)
				if f == "" {
					continue
				}
				base := path.Base(strings.ReplaceAll(f, `\`, "/"))
				name := strings.TrimSuffix(base, path.Ext(base))
				addActorIndexEntry(out, name, f)
			}
		}
		return
	}
	var obj map[string]any
	if json.Unmarshal(b, &obj) != nil {
		return
	}
	if bu, ok := obj["base_url"].(string); ok && strings.TrimSpace(bu) != "" {
		if _, okO := originOf(bu); okO {
			out.baseURL = strings.TrimRight(strings.TrimSpace(bu), "/") + "/"
		}
	}
	for _, wrapper := range []string{"actors", "items", "map"} {
		if sub, ok := obj[wrapper].(map[string]any); ok {
			for k, v := range sub {
				if sv, ok := v.(string); ok {
					addActorIndexEntry(out, k, sv)
				}
			}
			return
		}
	}
	for k, v := range obj {
		if sv, ok := v.(string); ok {
			addActorIndexEntry(out, k, sv)
		}
	}
}

func addActorIndexEntry(out *actorIndexCache, name, rel string) {
	name = strings.TrimSpace(name)
	rel = strings.TrimSpace(rel)
	if name == "" || rel == "" {
		return
	}
	if _, exists := out.exact[name]; !exists {
		out.exact[name] = rel
	}
	folded := strings.ToLower(strings.Join(strings.Fields(name), ""))
	if folded != "" {
		if _, exists := out.folded[folded]; !exists {
			out.folded[folded] = rel
		}
	}
}

func lookupActorIndex(idx *actorIndexCache, name string) (string, bool) {
	if idx == nil {
		return "", false
	}
	name = strings.TrimSpace(name)
	if v, ok := idx.exact[name]; ok && v != "" {
		return v, true
	}
	folded := strings.ToLower(strings.Join(strings.Fields(name), ""))
	if v, ok := idx.folded[folded]; ok && v != "" {
		return v, true
	}
	return "", false
}

func resolveActorIndexedURL(source, baseURL, rel string) (string, bool) {
	rel = strings.TrimSpace(strings.ReplaceAll(rel, `\`, "/"))
	if rel == "" {
		return "", false
	}
	srcOrigin, okSrc := originOf(source)
	if !okSrc {
		return "", false
	}
	low := strings.ToLower(rel)
	if strings.HasPrefix(low, "http://") || strings.HasPrefix(low, "https://") {
		relOrigin, okRel := originOf(rel)
		// 仅放行与用户配置的静态源同源的 URL，防止 index.json 跳转内网任意地址
		if !okRel || relOrigin != srcOrigin {
			return "", false
		}
		return rel, true
	}
	// 拒绝路径穿越
	for _, seg := range strings.Split(rel, "/") {
		if seg == ".." {
			return "", false
		}
	}
	var prefix string
	if strings.HasPrefix(rel, "/") {
		prefix = srcOrigin
		rel = strings.TrimPrefix(rel, "/")
	} else {
		if baseURL != "" {
			if bOrigin, okB := originOf(baseURL); okB && bOrigin == srcOrigin {
				prefix = strings.TrimRight(baseURL, "/")
			}
		}
		if prefix == "" {
			prefix = strings.TrimRight(source, "/")
		}
	}
	parts := strings.Split(rel, "/")
	escaped := make([]string, 0, len(parts))
	for _, seg := range parts {
		if seg == "" || seg == "." {
			continue
		}
		escaped = append(escaped, escapeSegmentIfNeeded(seg))
	}
	if len(escaped) == 0 {
		return "", false
	}
	return prefix + "/" + strings.Join(escaped, "/"), true
}

func escapeSegmentIfNeeded(seg string) string {
	// 若调用方已在 index.json 里预先做过合法 %XX 编码则保留，否则按 PathEscape 编码
	if strings.Contains(seg, "%") {
		if unesc, err := url.PathUnescape(seg); err == nil && unesc != seg {
			return seg
		}
	}
	return url.PathEscape(seg)
}

func (s *Server) fetchActorLocal(ctx context.Context, root, name string, forceRefresh bool) ([]byte, error) {
	cleanRoot := filepath.Clean(root)
	if cleanRoot == "" || cleanRoot == "." {
		return nil, os.ErrNotExist
	}
	// 优先直查根目录平铺文件（零扫描延迟）
	for _, ext := range []string{".jpg", ".jpeg", ".png", ".webp"} {
		cand := filepath.Join(cleanRoot, name+ext)
		if isUnderDir(cand, cleanRoot) {
			if b, err := readLocalImageFile(cand); err == nil {
				return b, nil
			}
		}
	}
	// 其次查缓存的本地递归索引（支持 Z:\Link\JAV\<番号目录>\.actors\<演员名>.jpg）
	idx, err := s.getOrLoadLocalActorIndex(ctx, cleanRoot, forceRefresh)
	if err != nil {
		return nil, err
	}
	if target, ok := lookupActorIndex(idx, name); ok && isUnderDir(target, cleanRoot) {
		return readLocalImageFile(target)
	}
	return nil, os.ErrNotExist
}

func (s *Server) getOrLoadLocalActorIndex(ctx context.Context, cleanRoot string, forceRefresh bool) (*actorIndexCache, error) {
	for {
		s.actorMu.Lock()
		st := s.ensureActorStateLocked()
		if !forceRefresh {
			if cached, ok := st.indexes[cleanRoot]; ok && cached != nil && cached.isLocal && time.Since(cached.fetchedAt) < actorIndexTTL {
				s.actorMu.Unlock()
				return cached, nil
			}
		}
		if ch, busy := st.idxInflight[cleanRoot]; busy {
			s.actorMu.Unlock()
			select {
			case <-ch:
				forceRefresh = false
				continue
			case <-ctx.Done():
				return nil, ctx.Err()
			}
		}
		ch := make(chan struct{})
		st.idxInflight[cleanRoot] = ch
		s.actorMu.Unlock()

		loaded := &actorIndexCache{
			source:    cleanRoot,
			fetchedAt: time.Now(),
			exact:     map[string]string{},
			folded:    map[string]string{},
			isLocal:   true,
			localRoot: cleanRoot,
		}
		info, err := os.Stat(cleanRoot)
		if err == nil && info.IsDir() {
			rootDepth := strings.Count(cleanRoot, string(filepath.Separator))
			_ = filepath.WalkDir(cleanRoot, func(p string, d fs.DirEntry, werr error) error {
				if werr != nil {
					return nil
				}
				depth := strings.Count(p, string(filepath.Separator)) - rootDepth
				if d.IsDir() {
					if depth > 3 {
						return filepath.SkipDir
					}
					return nil
				}
				ext := strings.ToLower(filepath.Ext(d.Name()))
				if ext != ".jpg" && ext != ".jpeg" && ext != ".png" && ext != ".webp" {
					return nil
				}
				// 仅收录根目录文件与任意 .actors 目录下的头像，不误把影片 poster/fanart 当演员头像
				parentBase := strings.ToLower(filepath.Base(filepath.Dir(p)))
				if depth > 1 && parentBase != ".actors" && parentBase != "actors" {
					return nil
				}
				actorName := strings.TrimSuffix(d.Name(), filepath.Ext(d.Name()))
				addActorIndexEntry(loaded, actorName, p)
				return nil
			})
		}

		s.actorMu.Lock()
		st = s.ensureActorStateLocked()
		st.indexes[cleanRoot] = loaded
		if st.idxInflight[cleanRoot] == ch {
			delete(st.idxInflight, cleanRoot)
		}
		close(ch)
		s.actorMu.Unlock()
		return loaded, nil
	}
}

func isUnderDir(target, root string) bool {
	ct := filepath.Clean(target)
	cr := filepath.Clean(root)
	if ct == cr {
		return false
	}
	rel, err := filepath.Rel(cr, ct)
	if err != nil {
		return false
	}
	return rel != ".." && !strings.HasPrefix(rel, ".."+string(filepath.Separator))
}

func readLocalImageFile(p string) ([]byte, error) {
	fi, err := os.Stat(p)
	if err != nil || fi.IsDir() || fi.Size() <= 0 || fi.Size() > maxOneImage {
		return nil, os.ErrNotExist
	}
	b, err := os.ReadFile(p)
	if err != nil || !isLikelyImage(b) {
		return nil, os.ErrNotExist
	}
	return b, nil
}

// isLikelyImage 按文件魔数校验字节流是否为真实图片，避免极影视返回 200 + 空体/JSON 报错被当成有效头像。
func isLikelyImage(b []byte) bool {
	if len(b) < 12 {
		return false
	}
	// JPEG
	if b[0] == 0xFF && b[1] == 0xD8 && b[2] == 0xFF {
		return true
	}
	// PNG
	if bytes.HasPrefix(b, []byte{0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A}) {
		return true
	}
	// GIF
	if bytes.HasPrefix(b, []byte("GIF87a")) || bytes.HasPrefix(b, []byte("GIF89a")) {
		return true
	}
	// WebP
	if bytes.HasPrefix(b, []byte("RIFF")) && bytes.Equal(b[8:12], []byte("WEBP")) {
		return true
	}
	// BMP
	if b[0] == 'B' && b[1] == 'M' {
		return true
	}
	// AVIF / HEIF (ISO BMFF ftyp)
	if bytes.Equal(b[4:8], []byte("ftyp")) {
		return true
	}
	// SVG
	trim := bytes.TrimSpace(b[:min(len(b), 256)])
	if bytes.HasPrefix(trim, []byte("<svg")) || bytes.HasPrefix(trim, []byte("<?xml")) {
		return bytes.Contains(bytes.ToLower(trim), []byte("<svg"))
	}
	return false
}
