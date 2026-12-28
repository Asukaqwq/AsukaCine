package emby

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"linplayer/core/bus"
	"linplayer/core/httpx"
	"linplayer/core/paths"
	"linplayer/core/secrets"
)

// ExternalRating 来自 MDBList 的单条外部专业评分（IMDb / Trakt / 烂番茄 / 爆米花 / TMDB / MAL）。
type ExternalRating struct {
	Source string  `json:"source"`
	Label  string  `json:"label"`
	Value  float64 `json:"value"`
	Text   string  `json:"text"`
}

const (
	mdblistCacheTTL    = 180 * 24 * time.Hour
	mdblistNegativeTTL = 24 * time.Hour
	mdblistMemMax      = 256
)

var (
	mdblistAPIBase = "https://api.mdblist.com"
	mdblistKeyFn   = secrets.MDBListKey

	mdblistMu           sync.Mutex
	mdblistMem          = map[string]mdblistCacheEntry{}
	mdblistInFlight     = map[string]chan struct{}{}
	mdblistKeyChangedAt int64
)

func init() {
	secrets.RegisterAPIKeysChangedHook(func() {
		mdblistMu.Lock()
		mdblistKeyChangedAt = time.Now().Unix()
		for k, e := range mdblistMem {
			if e.Empty {
				delete(mdblistMem, k)
			}
		}
		mdblistMu.Unlock()
	})
}

func putMDBListMemLocked(cacheKey string, e mdblistCacheEntry) {
	if len(mdblistMem) >= mdblistMemMax {
		for k := range mdblistMem {
			delete(mdblistMem, k)
			if len(mdblistMem) <= mdblistMemMax*3/4 {
				break
			}
		}
	}
	mdblistMem[cacheKey] = e
}

type mdblistCacheEntry struct {
	Ratings   []ExternalRating `json:"ratings"`
	FetchedAt int64            `json:"fetched_at"`
	Empty     bool             `json:"empty,omitempty"`
}

type mdblistRawResp struct {
	Ratings []struct {
		Source string   `json:"source"`
		Value  *float64 `json:"value"`
		Score  *float64 `json:"score"`
		Votes  *int64   `json:"votes"`
	} `json:"ratings"`
}

func normalizeMDBListMediaType(t string) string {
	switch strings.ToLower(strings.TrimSpace(t)) {
	case "movie", "movies":
		return "movie"
	case "show", "series", "season", "episode", "tv":
		return "show"
	default:
		return "movie"
	}
}

func mdblistDiskPath(cacheKey string) string {
	root := paths.MetaCache()
	if root == "" {
		return ""
	}
	safe := strings.NewReplacer("/", "_", "\\", "_", ":", "_", "|", "_").Replace(cacheKey)
	return filepath.Join(root, "mdblist-ratings", safe+".json")
}

func readMDBListCache(cacheKey string) ([]ExternalRating, bool) {
	now := time.Now().Unix()
	mdblistMu.Lock()
	changedAt := mdblistKeyChangedAt
	if e, ok := mdblistMem[cacheKey]; ok {
		ttl := mdblistCacheTTL
		if e.Empty {
			ttl = mdblistNegativeTTL
		}
		if (!e.Empty || e.FetchedAt >= changedAt) && now-e.FetchedAt < int64(ttl.Seconds()) {
			out := append([]ExternalRating(nil), e.Ratings...)
			mdblistMu.Unlock()
			return out, true
		}
	}
	mdblistMu.Unlock()

	p := mdblistDiskPath(cacheKey)
	if p == "" {
		return nil, false
	}
	b, err := os.ReadFile(p)
	if err != nil {
		return nil, false
	}
	var e mdblistCacheEntry
	if json.Unmarshal(b, &e) != nil || e.FetchedAt <= 0 {
		return nil, false
	}
	if e.Empty && e.FetchedAt < changedAt {
		return nil, false
	}
	ttl := mdblistCacheTTL
	if e.Empty {
		ttl = mdblistNegativeTTL
	}
	if now-e.FetchedAt >= int64(ttl.Seconds()) {
		return nil, false
	}
	mdblistMu.Lock()
	putMDBListMemLocked(cacheKey, e)
	mdblistMu.Unlock()
	return append([]ExternalRating(nil), e.Ratings...), true
}

func writeMDBListCache(cacheKey string, ratings []ExternalRating) {
	e := mdblistCacheEntry{
		Ratings:   ratings,
		FetchedAt: time.Now().Unix(),
		Empty:     len(ratings) == 0,
	}
	mdblistMu.Lock()
	putMDBListMemLocked(cacheKey, e)
	mdblistMu.Unlock()

	p := mdblistDiskPath(cacheKey)
	if p == "" {
		return
	}
	if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
		return
	}
	if b, err := json.Marshal(e); err == nil {
		_ = os.WriteFile(p, b, 0o644)
	}
}

// parseMDBListRatings 提取并按 VidHub 顺序规整多源评分（最多返回 4 项，避免手机窄屏换行拥挤）：
// 顺序优先：IMDb → Trakt → 烂番茄(tomatoes) → 爆米花(popcorn)，缺位时由 TMDB / MAL 补齐。
func parseMDBListRatings(body []byte) []ExternalRating {
	var raw mdblistRawResp
	if err := json.Unmarshal(body, &raw); err != nil {
		return nil
	}
	bySrc := map[string]ExternalRating{}
	for _, r := range raw.Ratings {
		if r.Value == nil || *r.Value <= 0 {
			continue
		}
		v := *r.Value
		src := strings.ToLower(strings.TrimSpace(r.Source))
		switch src {
		case "imdb":
			bySrc["imdb"] = ExternalRating{
				Source: "imdb", Label: "IMDb", Value: v, Text: fmt.Sprintf("%.1f", v),
			}
		case "trakt":
			disp := v
			if disp > 10.0 {
				disp = disp / 10.0
			}
			bySrc["trakt"] = ExternalRating{
				Source: "trakt", Label: "Trakt", Value: disp, Text: fmt.Sprintf("%.1f", disp),
			}
		case "tomatoes", "rottentomatoes":
			bySrc["tomatoes"] = ExternalRating{
				Source: "tomatoes", Label: "烂番茄", Value: v, Text: fmt.Sprintf("%.0f%%", v),
			}
		case "popcorn", "tomatoesaudience":
			bySrc["popcorn"] = ExternalRating{
				Source: "popcorn", Label: "爆米花", Value: v, Text: fmt.Sprintf("%.0f%%", v),
			}
		case "tmdb":
			disp := v
			if disp > 10.0 {
				disp = disp / 10.0
			}
			bySrc["tmdb"] = ExternalRating{
				Source: "tmdb", Label: "TMDB", Value: disp, Text: fmt.Sprintf("%.1f", disp),
			}
		case "myanimelist":
			bySrc["mal"] = ExternalRating{
				Source: "mal", Label: "MAL", Value: v, Text: fmt.Sprintf("%.1f", v),
			}
		}
	}
	order := []string{"imdb", "trakt", "tomatoes", "popcorn", "tmdb", "mal"}
	out := make([]ExternalRating, 0, 4)
	for _, k := range order {
		if item, ok := bySrc[k]; ok {
			out = append(out, item)
			if len(out) >= 4 {
				break
			}
		}
	}
	return out
}

// FetchExternalRatings 通过 MDBList 查询多源评分（14 天本地磁盘缓存 + 内存缓存）。
func FetchExternalRatings(ctx context.Context, mediaType, tmdbID, imdbID string) []ExternalRating {
	tmdbID = strings.TrimSpace(tmdbID)
	imdbID = strings.TrimSpace(imdbID)
	if tmdbID == "" && imdbID == "" {
		return nil
	}
	key := strings.TrimSpace(mdblistKeyFn())
	if key == "" {
		return nil
	}
	mt := normalizeMDBListMediaType(mediaType)
	cacheKey := mt + "_tmdb_" + tmdbID
	if tmdbID == "" {
		cacheKey = mt + "_imdb_" + imdbID
	}
	if cached, hit := readMDBListCache(cacheKey); hit {
		return cached
	}

	// 并发去重（singleflight）：首页 Hero 与详情页同时请求同一条目时只打一次 MDBList。
	var result []ExternalRating
	for {
		mdblistMu.Lock()
		ch, busy := mdblistInFlight[cacheKey]
		if !busy {
			ch = make(chan struct{})
			mdblistInFlight[cacheKey] = ch
			mdblistMu.Unlock()
			break
		}
		mdblistMu.Unlock()
		select {
		case <-ch:
			if cached, hit := readMDBListCache(cacheKey); hit {
				return cached
			}
		case <-ctx.Done():
			return nil
		}
	}
	defer func() {
		mdblistMu.Lock()
		if ch, ok := mdblistInFlight[cacheKey]; ok {
			delete(mdblistInFlight, cacheKey)
			close(ch)
		}
		mdblistMu.Unlock()
	}()
	if cached, hit := readMDBListCache(cacheKey); hit {
		return cached
	}

	var reqURL string
	base := strings.TrimRight(mdblistAPIBase, "/")
	if tmdbID != "" {
		reqURL = fmt.Sprintf("%s/tmdb/%s/%s?apikey=%s", base, mt, url.PathEscape(tmdbID), url.QueryEscape(key))
	} else {
		reqURL = fmt.Sprintf("%s/?apikey=%s&i=%s", base, url.QueryEscape(key), url.QueryEscape(imdbID))
	}

	reqCtx, cancel := context.WithTimeout(ctx, 6*time.Second)
	defer cancel()
	req, err := http.NewRequestWithContext(reqCtx, http.MethodGet, reqURL, nil)
	if err != nil {
		return nil
	}
	req.Header.Set("User-Agent", httpx.UA())
	resp, err := httpx.Client().Do(req)
	if err != nil {
		return nil
	}
	defer resp.Body.Close()
	if resp.StatusCode == http.StatusNotFound {
		writeMDBListCache(cacheKey, nil)
		return nil
	}
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		bus.Logf("warn", "mdblist 评分查询失败: HTTP %d (%s)", resp.StatusCode, cacheKey)
		return nil
	}
	body, err := io.ReadAll(io.LimitReader(resp.Body, 256*1024))
	if err != nil {
		return nil
	}
	result = parseMDBListRatings(body)
	writeMDBListCache(cacheKey, result)
	return result
}
