package segments

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"time"

	"linplayer/core/httpx"
	"linplayer/core/paths"
)

// armBase 公开免费的动漫外部 ID 映射服务（IMDb / TMDb → MyAnimeList），留为变量供单元测试注入。
var armBase = "https://arm.haglund.dev/api/v2"

const (
	malCacheTTL    = 180 * 24 * time.Hour
	malNegCacheTTL = 24 * time.Hour
	malReqTimeout  = 4 * time.Second
)

type malDiskEntry struct {
	IDs       []string `json:"ids"`
	FetchedAt int64    `json:"fetched_at"`
}

type malMemEntry struct {
	ids       []string
	fetchedAt time.Time
}

const malCacheMax = 1024

var (
	malMu     sync.Mutex
	malCache  = map[string]malMemEntry{}
	malFlight = map[string]chan struct{}{}
)

// SetARMBaseForTest 仅用于单元测试覆盖 ARM 端点。
func SetARMBaseForTest(base string) func() {
	old := armBase
	armBase = base
	malMu.Lock()
	malCache = map[string]malMemEntry{}
	malMu.Unlock()
	return func() {
		armBase = old
		malMu.Lock()
		malCache = map[string]malMemEntry{}
		malMu.Unlock()
	}
}

func malCacheDir() string {
	if strings.TrimSpace(paths.Root()) == "" {
		return ""
	}
	return filepath.Join(paths.MetaCache(), "segments-mal")
}

func sanitizeKey(s string) string {
	var b strings.Builder
	for _, r := range s {
		if (r >= '0' && r <= '9') || (r >= 'a' && r <= 'z') || (r >= 'A' && r <= 'Z') || r == '-' || r == '_' {
			b.WriteRune(r)
		}
	}
	if b.Len() == 0 {
		return "x"
	}
	return b.String()
}

func queryARM(ctx context.Context, kind, id string) ([]string, bool) {
	id = strings.TrimSpace(id)
	if id == "" || strings.TrimSpace(armBase) == "" {
		return nil, false
	}
	cacheKey := kind + ":" + id

	checkMem := func() ([]string, bool) {
		malMu.Lock()
		defer malMu.Unlock()
		e, ok := malCache[cacheKey]
		if !ok {
			return nil, false
		}
		ttl := malCacheTTL
		if len(e.ids) == 0 {
			ttl = malNegCacheTTL
		}
		if time.Since(e.fetchedAt) < ttl {
			return e.ids, true
		}
		return nil, false
	}
	if ids, ok := checkMem(); ok {
		return ids, true
	}

	// singleflight 防并发重复请求
	for {
		malMu.Lock()
		ch, busy := malFlight[cacheKey]
		if !busy {
			ch = make(chan struct{})
			malFlight[cacheKey] = ch
			malMu.Unlock()
			defer func() {
				malMu.Lock()
				delete(malFlight, cacheKey)
				close(ch)
				malMu.Unlock()
			}()
			break
		}
		malMu.Unlock()
		<-ch
		if ids, ok := checkMem(); ok {
			return ids, true
		}
	}

	diskPath := ""
	if d := malCacheDir(); d != "" {
		diskPath = filepath.Join(d, fmt.Sprintf("%s_%s.json", kind, sanitizeKey(id)))
		if info, err := os.Stat(diskPath); err == nil {
			if b, err := os.ReadFile(diskPath); err == nil {
				var de malDiskEntry
				if json.Unmarshal(b, &de) == nil {
					ttl := malCacheTTL
					if len(de.IDs) == 0 {
						ttl = malNegCacheTTL
					}
					if time.Since(info.ModTime()) < ttl {
						malMu.Lock()
						if len(malCache) >= malCacheMax {
							clear(malCache)
						}
						malCache[cacheKey] = malMemEntry{ids: de.IDs, fetchedAt: info.ModTime()}
						malMu.Unlock()
						return de.IDs, true
					}
				}
			}
		}
	}

	reqCtx, cancel := context.WithTimeout(ctx, malReqTimeout)
	defer cancel()
	u := fmt.Sprintf("%s/%s?id=%s&include=myanimelist", strings.TrimRight(armBase, "/"), kind, url.QueryEscape(id))
	body, code, err := httpx.GetJSON(reqCtx, httpx.Client(), u, http.Header{})
	if err != nil {
		logSourceErr("ARM("+kind+")", err)
		return nil, false
	}
	if code == http.StatusNotFound {
		saveMALCache(cacheKey, diskPath, nil)
		return nil, true
	}
	if code < 200 || code >= 300 {
		logSourceErr("ARM("+kind+")", fmt.Errorf("HTTP %d", code))
		return nil, false
	}

	var rows []struct {
		MAL *int64 `json:"myanimelist"`
	}
	if err := json.Unmarshal(body, &rows); err != nil {
		logSourceErr("ARM("+kind+")", err)
		return nil, false
	}
	seen := map[string]struct{}{}
	out := make([]string, 0, len(rows))
	for _, r := range rows {
		if r.MAL == nil || *r.MAL <= 0 {
			continue
		}
		s := strconv.FormatInt(*r.MAL, 10)
		if _, dup := seen[s]; dup {
			continue
		}
		seen[s] = struct{}{}
		out = append(out, s)
	}
	saveMALCache(cacheKey, diskPath, out)
	return out, true
}

func saveMALCache(cacheKey, diskPath string, ids []string) {
	now := time.Now()
	malMu.Lock()
	if len(malCache) >= malCacheMax {
		clear(malCache)
	}
	malCache[cacheKey] = malMemEntry{ids: ids, fetchedAt: now}
	malMu.Unlock()
	if diskPath == "" {
		return
	}
	if err := os.MkdirAll(filepath.Dir(diskPath), 0o755); err != nil {
		return
	}
	b, err := json.Marshal(malDiskEntry{IDs: ids, FetchedAt: now.Unix()})
	if err != nil {
		return
	}
	tmp := diskPath + ".tmp"
	if os.WriteFile(tmp, b, 0o644) == nil {
		_ = os.Rename(tmp, diskPath)
	}
}

// resolveMALCandidates 当 Emby 未提供 MAL ID 时，通过 ARM 将 IMDb（优先）或 TMDb 映射为候选 MAL ID 列表。
// 优先 IMDb：对于带多部剧场版的长番（如龙珠 Z），IMDb 仅匹配 TV 本体，而 TMDb 会混入剧场版词条。
func resolveMALCandidates(ctx context.Context, m Meta) []string {
	if m.MAL != "" {
		return []string{m.MAL}
	}
	if m.IsMovie {
		return nil
	}
	var ids []string
	if m.IMDb != "" {
		if got, ok := queryARM(ctx, "imdb", m.IMDb); ok && len(got) > 0 {
			ids = got
		}
	}
	if len(ids) == 0 && m.TMDb != "" {
		if got, ok := queryARM(ctx, "themoviedb", m.TMDb); ok && len(got) > 0 {
			ids = got
		}
	}
	if len(ids) == 0 {
		return nil
	}
	// 最多尝试前 3 个候选（优先对应季序或第一个 TV 主条目），避免长列表刷接口
	ordered := make([]string, 0, 3)
	add := func(s string) {
		for _, ex := range ordered {
			if ex == s {
				return
			}
		}
		if len(ordered) < 3 {
			ordered = append(ordered, s)
		}
	}
	if m.Season > 1 && m.Season <= len(ids) && m.AbsEpisode <= m.Episode {
		add(ids[m.Season-1])
	}
	for _, id := range ids {
		add(id)
	}
	return ordered
}
