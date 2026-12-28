package emby

import (
	"context"
	"encoding/json"
	"fmt"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"sort"
	"strings"
	"sync"
	"time"
	"unicode"

	"linplayer/core/config"
	"linplayer/core/httpx"
	"linplayer/core/paths"
	"linplayer/core/secrets"
)

// tmdbAPIBase / tmdbStillBase 默认指向 TMDB v3 与 w500 剧照图床，留为变量供单元测试注入。
var (
	tmdbAPIBase   = "https://api.themoviedb.org/3"
	tmdbStillBase = "https://image.tmdb.org/t/p/w500"
)

const (
	tmdbEpCacheTTL    = 180 * 24 * time.Hour
	tmdbEpNegCacheTTL = 5 * time.Minute
	tmdbEpReqTimeout  = 5 * time.Second
	tmdbEpMaxConc     = 3
)

type tmdbSeasonSummary struct {
	SeasonNumber int `json:"season_number"`
	EpisodeCount int `json:"episode_count"`
}

type tmdbSeriesMeta struct {
	TMDBID    string              `json:"tmdb_id"`
	Seasons   []tmdbSeasonSummary `json:"seasons"`
	FetchedAt int64               `json:"fetched_at"`
}

type tmdbEpMeta struct {
	EpisodeNumber int    `json:"episode_number"`
	Name          string `json:"name"`
	Overview      string `json:"overview"`
	StillPath     string `json:"still_path,omitempty"`
}

type tmdbSeasonCache struct {
	TMDBID    string               `json:"tmdb_id"`
	SeasonNo  int                  `json:"season_no"`
	Episodes  map[int]tmdbEpMeta   `json:"episodes"`
	FetchedAt int64                `json:"fetched_at"`
}

type tmdbCacheEntry[T any] struct {
	val       *T
	fetchedAt time.Time
	failed    bool
}

const tmdbMemMax = 128

var (
	tmdbEpMu      sync.Mutex
	tmdbSeriesMem = map[string]tmdbCacheEntry[tmdbSeriesMeta]{}
	tmdbSeasonMem = map[string]tmdbCacheEntry[tmdbSeasonCache]{}
	tmdbInFlight  = map[string]chan struct{}{}
)

func init() {
	secrets.RegisterAPIKeysChangedHook(func() {
		tmdbEpMu.Lock()
		for k, e := range tmdbSeriesMem {
			if e.failed {
				delete(tmdbSeriesMem, k)
			}
		}
		for k, e := range tmdbSeasonMem {
			if e.failed {
				delete(tmdbSeasonMem, k)
			}
		}
		tmdbEpMu.Unlock()
	})
}

func putTMDBMemLocked[T any](m map[string]tmdbCacheEntry[T], key string, entry tmdbCacheEntry[T]) {
	if len(m) >= tmdbMemMax {
		for k := range m {
			delete(m, k)
			if len(m) <= tmdbMemMax*3/4 {
				break
			}
		}
	}
	m[key] = entry
}

var (
	reOnlyDigits   = regexp.MustCompile(`^[0-9]+$`)
	reFileExt      = regexp.MustCompile(`(?i)\.(mp4|mkv|avi|mov|flv|wmv|ts|m2ts|webm|rmvb|mpg|mpeg|m4v)$`)
	reEpPlaceholder = regexp.MustCompile(`(?i)^(s\d+\s*)?(e|ep|episode)\s*\d+$|^第\s*\d+\s*[集话話回]$`)
)

// isPlaceholderEpisodeName 判断服务端给的分集名是否只是纯数字、文件名或「第 X 集」这类占位名。
// 只有占位名才会被 TMDB 中文集名替换；服务端已有真实中文集名时绝不覆盖。
func isPlaceholderEpisodeName(name string) bool {
	s := strings.TrimSpace(name)
	if s == "" {
		return true
	}
	if reFileExt.MatchString(s) {
		return true
	}
	if reOnlyDigits.MatchString(s) {
		return true
	}
	if reEpPlaceholder.MatchString(s) {
		return true
	}
	// 全是数字/空白/标点（如 "01 - 01"）也视为占位名
	hasLetter := false
	for _, r := range s {
		if unicode.IsLetter(r) {
			hasLetter = true
			break
		}
	}
	return !hasLetter
}

func episodeNeedsTMDB(name, overview string) bool {
	return strings.TrimSpace(overview) == "" || isPlaceholderEpisodeName(name)
}

func tmdbCacheDir() string {
	root := strings.TrimSpace(paths.Root())
	if root == "" {
		return ""
	}
	return filepath.Join(paths.MetaCache(), "tmdb-episodes")
}

func readDiskJSON[T any](path string, maxAge time.Duration) (*T, bool) {
	if path == "" {
		return nil, false
	}
	info, err := os.Stat(path)
	if err != nil || time.Since(info.ModTime()) > maxAge {
		return nil, false
	}
	b, err := os.ReadFile(path)
	if err != nil {
		return nil, false
	}
	var out T
	if err := json.Unmarshal(b, &out); err != nil {
		return nil, false
	}
	return &out, true
}

func writeDiskJSON(path string, v any) {
	if path == "" {
		return
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return
	}
	b, err := json.Marshal(v)
	if err != nil {
		return
	}
	tmp := path + ".tmp"
	if err := os.WriteFile(tmp, b, 0o644); err != nil {
		return
	}
	_ = os.Rename(tmp, path)
}

func tmdbDoGet(ctx context.Context, pathAndQuery string) ([]byte, int, error) {
	key := secrets.TMDBKey()
	if key == "" {
		return nil, 0, fmt.Errorf("tmdb key not configured")
	}
	u := strings.TrimRight(tmdbAPIBase, "/") + pathAndQuery
	hdr := map[string][]string{}
	if strings.Contains(key, ".") {
		hdr["Authorization"] = []string{"Bearer " + key}
	} else {
		sep := "?"
		if strings.Contains(u, "?") {
			sep = "&"
		}
		u += sep + "api_key=" + url.QueryEscape(key)
	}
	reqCtx, cancel := context.WithTimeout(ctx, tmdbEpReqTimeout)
	defer cancel()
	return httpx.GetJSON(reqCtx, httpx.Client(), u, hdr)
}

// withInFlight 合并同一 key 的并发请求，避免翻页/并发详情重复打 TMDB。
func withInFlight(key string, fn func()) {
	for {
		tmdbEpMu.Lock()
		ch, busy := tmdbInFlight[key]
		if !busy {
			ch = make(chan struct{})
			tmdbInFlight[key] = ch
			tmdbEpMu.Unlock()
			defer func() {
				tmdbEpMu.Lock()
				delete(tmdbInFlight, key)
				close(ch)
				tmdbEpMu.Unlock()
			}()
			fn()
			return
		}
		tmdbEpMu.Unlock()
		<-ch
	}
}

func getTMDBSeriesMeta(ctx context.Context, tmdbID string) *tmdbSeriesMeta {
	tmdbID = strings.TrimSpace(tmdbID)
	if tmdbID == "" {
		return nil
	}
	checkMem := func() (*tmdbSeriesMeta, bool) {
		tmdbEpMu.Lock()
		defer tmdbEpMu.Unlock()
		ent, ok := tmdbSeriesMem[tmdbID]
		if !ok {
			return nil, false
		}
		ttl := tmdbEpCacheTTL
		if ent.failed {
			ttl = tmdbEpNegCacheTTL
		}
		if time.Since(ent.fetchedAt) < ttl {
			return ent.val, true
		}
		return nil, false
	}
	if v, ok := checkMem(); ok {
		return v
	}

	var result *tmdbSeriesMeta
	withInFlight("series:"+tmdbID, func() {
		if v, ok := checkMem(); ok {
			result = v
			return
		}
		diskPath := ""
		if d := tmdbCacheDir(); d != "" {
			diskPath = filepath.Join(d, fmt.Sprintf("tv_%s.json", sanitizeFileToken(tmdbID)))
			if v, ok := readDiskJSON[tmdbSeriesMeta](diskPath, tmdbEpCacheTTL); ok {
				tmdbEpMu.Lock()
				putTMDBMemLocked(tmdbSeriesMem, tmdbID, tmdbCacheEntry[tmdbSeriesMeta]{val: v, fetchedAt: time.Now()})
				tmdbEpMu.Unlock()
				result = v
				return
			}
		}

		body, status, err := tmdbDoGet(ctx, fmt.Sprintf("/tv/%s?language=zh-CN", url.PathEscape(tmdbID)))
		if err != nil || status < 200 || status >= 300 {
			if ctx.Err() == nil {
				tmdbEpMu.Lock()
				putTMDBMemLocked(tmdbSeriesMem, tmdbID, tmdbCacheEntry[tmdbSeriesMeta]{failed: true, fetchedAt: time.Now()})
				tmdbEpMu.Unlock()
			}
			return
		}
		var raw struct {
			Seasons []tmdbSeasonSummary `json:"seasons"`
		}
		if err := json.Unmarshal(body, &raw); err != nil {
			tmdbEpMu.Lock()
			putTMDBMemLocked(tmdbSeriesMem, tmdbID, tmdbCacheEntry[tmdbSeriesMeta]{failed: true, fetchedAt: time.Now()})
			tmdbEpMu.Unlock()
			return
		}
		regular := make([]tmdbSeasonSummary, 0, len(raw.Seasons))
		for _, s := range raw.Seasons {
			if s.SeasonNumber > 0 && s.EpisodeCount > 0 {
				regular = append(regular, s)
			}
		}
		sort.Slice(regular, func(i, j int) bool {
			return regular[i].SeasonNumber < regular[j].SeasonNumber
		})
		meta := &tmdbSeriesMeta{
			TMDBID:    tmdbID,
			Seasons:   regular,
			FetchedAt: time.Now().Unix(),
		}
		tmdbEpMu.Lock()
		putTMDBMemLocked(tmdbSeriesMem, tmdbID, tmdbCacheEntry[tmdbSeriesMeta]{val: meta, fetchedAt: time.Now()})
		tmdbEpMu.Unlock()
		writeDiskJSON(diskPath, meta)
		result = meta
	})
	return result
}

func getTMDBSeasonEpisodes(ctx context.Context, tmdbID string, seasonNo int) *tmdbSeasonCache {
	tmdbID = strings.TrimSpace(tmdbID)
	if tmdbID == "" || seasonNo < 0 {
		return nil
	}
	memKey := fmt.Sprintf("%s|%d", tmdbID, seasonNo)
	checkMem := func() (*tmdbSeasonCache, bool) {
		tmdbEpMu.Lock()
		defer tmdbEpMu.Unlock()
		ent, ok := tmdbSeasonMem[memKey]
		if !ok {
			return nil, false
		}
		ttl := tmdbEpCacheTTL
		if ent.failed {
			ttl = tmdbEpNegCacheTTL
		}
		if time.Since(ent.fetchedAt) < ttl {
			return ent.val, true
		}
		return nil, false
	}
	if v, ok := checkMem(); ok {
		return v
	}

	var result *tmdbSeasonCache
	withInFlight("season:"+memKey, func() {
		if v, ok := checkMem(); ok {
			result = v
			return
		}
		diskPath := ""
		if d := tmdbCacheDir(); d != "" {
			diskPath = filepath.Join(d, fmt.Sprintf("tv_%s_s%d_v2.json", sanitizeFileToken(tmdbID), seasonNo))
			if v, ok := readDiskJSON[tmdbSeasonCache](diskPath, tmdbEpCacheTTL); ok {
				tmdbEpMu.Lock()
				putTMDBMemLocked(tmdbSeasonMem, memKey, tmdbCacheEntry[tmdbSeasonCache]{val: v, fetchedAt: time.Now()})
				tmdbEpMu.Unlock()
				result = v
				return
			}
		}

		body, status, err := tmdbDoGet(ctx, fmt.Sprintf("/tv/%s/season/%d?language=zh-CN", url.PathEscape(tmdbID), seasonNo))
		if err != nil || status < 200 || status >= 300 {
			if ctx.Err() == nil {
				tmdbEpMu.Lock()
				putTMDBMemLocked(tmdbSeasonMem, memKey, tmdbCacheEntry[tmdbSeasonCache]{failed: true, fetchedAt: time.Now()})
				tmdbEpMu.Unlock()
			}
			return
		}
		var raw struct {
			Episodes []tmdbEpMeta `json:"episodes"`
		}
		if err := json.Unmarshal(body, &raw); err != nil {
			tmdbEpMu.Lock()
			putTMDBMemLocked(tmdbSeasonMem, memKey, tmdbCacheEntry[tmdbSeasonCache]{failed: true, fetchedAt: time.Now()})
			tmdbEpMu.Unlock()
			return
		}
		epMap := make(map[int]tmdbEpMeta, len(raw.Episodes))
		for _, ep := range raw.Episodes {
			ep.Name = strings.TrimSpace(ep.Name)
			ep.Overview = strings.TrimSpace(ep.Overview)
			ep.StillPath = strings.TrimSpace(ep.StillPath)
			epMap[ep.EpisodeNumber] = ep
		}
		sc := &tmdbSeasonCache{
			TMDBID:    tmdbID,
			SeasonNo:  seasonNo,
			Episodes:  epMap,
			FetchedAt: time.Now().Unix(),
		}
		tmdbEpMu.Lock()
		putTMDBMemLocked(tmdbSeasonMem, memKey, tmdbCacheEntry[tmdbSeasonCache]{val: sc, fetchedAt: time.Now()})
		tmdbEpMu.Unlock()
		writeDiskJSON(diskPath, sc)
		result = sc
	})
	return result
}

func sanitizeFileToken(s string) string {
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

// mapToTMDBSeasonEpisode 将本地 (seasonNo, episodeNo) 映射到 TMDB 的 (tmdbSeason, tmdbEp)。
// 若本地把整部长番塞在 S1（如龙珠 Z S1E126，而 TMDB S1 仅 39 集），自动按 TMDB 常规季累计集数折算到真实分季分集。
func mapToTMDBSeasonEpisode(meta *tmdbSeriesMeta, localSeason, localEp int) (int, int, bool) {
	if localEp <= 0 {
		return 0, 0, false
	}
	if localSeason == 0 {
		// 特典季直接按 S0 查
		return 0, localEp, true
	}
	if localSeason < 0 {
		localSeason = 1
	}
	if meta == nil || len(meta.Seasons) == 0 {
		return localSeason, localEp, true
	}
	// 1. 优先精确命中同季且集号未越界
	for _, s := range meta.Seasons {
		if s.SeasonNumber == localSeason && localEp <= s.EpisodeCount {
			return localSeason, localEp, true
		}
	}
	// 2. 集号超出第 1 季（常见于长番全放 S1 按绝对集号命名）：按常规季依次累计定位
	if localSeason == 1 {
		rem := localEp
		for _, s := range meta.Seasons {
			if rem <= s.EpisodeCount {
				return s.SeasonNumber, rem, true
			}
			rem -= s.EpisodeCount
		}
	}
	// 3. 兜底返回原季集号
	return localSeason, localEp, true
}

// enrichEpisodesWithTMDB 对缺少简介或仅有占位集名的分集，用 TMDB 中文元数据兜底补全。
// ★ 极空间/Emby 已有有效简介和集名时零改动、零外网请求。
func (c *Client) enrichEpisodesWithTMDB(ctx context.Context, s *Session, seriesID string, items []Item) {
	if len(items) == 0 || !secrets.TMDBConfigured() {
		return
	}
	if s != nil && !config.Current().APIEnabledFor(s.Server) {
		return
	}
	// 先快速扫描：全都有简介且无占位集名则直接零开销返回
	needIdx := make([]int, 0, len(items))
	for i := range items {
		it := &items[i]
		if it.Type != "" && it.Type != "Episode" {
			continue
		}
		if it.EpisodeNo == nil || *it.EpisodeNo <= 0 {
			continue
		}
		if episodeNeedsTMDB(it.Name, it.Overview) {
			needIdx = append(needIdx, i)
		}
	}
	if len(needIdx) == 0 {
		return
	}

	if seriesID == "" {
		for _, idx := range needIdx {
			if items[idx].SeriesID != nil && *items[idx].SeriesID != "" {
				seriesID = *items[idx].SeriesID
				break
			}
		}
	}
	if seriesID == "" {
		return
	}

	tmdbPtr := c.SeriesTmdbID(ctx, s, seriesID)
	if tmdbPtr == nil || *tmdbPtr == "" {
		return
	}
	tmdbID := *tmdbPtr

	// 限制同步等待 TMDB 的时间预算为 1.5s：本地命中或网络快时直接补全；
	// 5G/慢网下绝不长时间卡住集数列表，超时季转后台继续预热落盘供下次 0ms 命中。
	enrichCtx, cancel := context.WithTimeout(ctx, 1500*time.Millisecond)
	defer cancel()

	// 拉取剧集常规季结构（有内存+磁盘缓存，几乎零延迟）
	meta := getTMDBSeriesMeta(enrichCtx, tmdbID)
	if meta == nil && enrichCtx.Err() != nil {
		go func(id string) {
			bgCtx, bgCancel := context.WithTimeout(context.Background(), 12*time.Second)
			defer bgCancel()
			_ = getTMDBSeriesMeta(bgCtx, id)
		}(tmdbID)
		return
	}

	type target struct {
		idx       int
		tmdbS     int
		tmdbE     int
	}
	targets := make([]target, 0, len(needIdx))
	neededSeasons := map[int]struct{}{}
	for _, idx := range needIdx {
		it := &items[idx]
		localS := 1
		if it.SeasonNo != nil {
			localS = int(*it.SeasonNo)
		}
		localE := int(*it.EpisodeNo)
		ts, te, ok := mapToTMDBSeasonEpisode(meta, localS, localE)
		if !ok {
			continue
		}
		targets = append(targets, target{idx: idx, tmdbS: ts, tmdbE: te})
		neededSeasons[ts] = struct{}{}
	}
	if len(neededSeasons) == 0 {
		return
	}

	// 并发拉取涉及到的 TMDB 季（受 tmdbEpMaxConc 限流，且有内存+磁盘缓存）
	seasonList := make([]int, 0, len(neededSeasons))
	for sn := range neededSeasons {
		seasonList = append(seasonList, sn)
	}
	sort.Ints(seasonList)

	seasonData := make(map[int]*tmdbSeasonCache, len(seasonList))
	var mu sync.Mutex
	var wg sync.WaitGroup
	sem := make(chan struct{}, tmdbEpMaxConc)
	for _, sn := range seasonList {
		sn := sn
		wg.Add(1)
		sem <- struct{}{}
		go func() {
			defer wg.Done()
			defer func() { <-sem }()
			sc := getTMDBSeasonEpisodes(enrichCtx, tmdbID, sn)
			if sc != nil {
				mu.Lock()
				seasonData[sn] = sc
				mu.Unlock()
			} else if enrichCtx.Err() != nil {
				// 本次 1.5s 内未返回，转后台落盘预热，下次进页 0ms 命中
				go func(id string, snum int) {
					bgCtx, bgCancel := context.WithTimeout(context.Background(), 12*time.Second)
					defer bgCancel()
					_ = getTMDBSeasonEpisodes(bgCtx, id, snum)
				}(tmdbID, sn)
			}
		}()
	}
	wg.Wait()

	// 合并：极空间优先，仅补空缺
	for _, t := range targets {
		sc := seasonData[t.tmdbS]
		if sc == nil {
			continue
		}
		ep, ok := sc.Episodes[t.tmdbE]
		if !ok {
			continue
		}
		it := &items[t.idx]
		if strings.TrimSpace(it.Overview) == "" && ep.Overview != "" {
			it.Overview = ep.Overview
		}
		if isPlaceholderEpisodeName(it.Name) && ep.Name != "" {
			it.Name = ep.Name
		}
		// 仅对触发了 TMDB 兜底（服务端未刮削全）的分集替换专属官方剧照，避免服务端固定截取片头 OP 导致每集缩略图完全相同。
		if strings.TrimSpace(it.PosterURL) == "" && ep.StillPath != "" {
			it.PosterURL = strings.TrimRight(tmdbStillBase, "/") + ep.StillPath
		}
	}
}

// enrichSingleEpisodeWithTMDB 用于单集详情页（emby.detail 返回 Episode）补全缺失简介、占位集名与官方剧照。
func (c *Client) enrichSingleEpisodeWithTMDB(ctx context.Context, s *Session, seriesID string, seasonNo, epNo *int64, name, overview, posterURL *string) {
	if !secrets.TMDBConfigured() || seriesID == "" || epNo == nil || *epNo <= 0 {
		return
	}
	if s != nil && !config.Current().APIEnabledFor(s.Server) {
		return
	}
	if !episodeNeedsTMDB(*name, *overview) {
		return
	}
	tmdbPtr := c.SeriesTmdbID(ctx, s, seriesID)
	if tmdbPtr == nil || *tmdbPtr == "" {
		return
	}
	tmdbID := *tmdbPtr
	meta := getTMDBSeriesMeta(ctx, tmdbID)
	localS := 1
	if seasonNo != nil {
		localS = int(*seasonNo)
	}
	ts, te, ok := mapToTMDBSeasonEpisode(meta, localS, int(*epNo))
	if !ok {
		return
	}
	sc := getTMDBSeasonEpisodes(ctx, tmdbID, ts)
	if sc == nil {
		return
	}
	ep, ok := sc.Episodes[te]
	if !ok {
		return
	}
	if strings.TrimSpace(*overview) == "" && ep.Overview != "" {
		*overview = ep.Overview
	}
	if isPlaceholderEpisodeName(*name) && ep.Name != "" {
		*name = ep.Name
	}
	if posterURL != nil && strings.TrimSpace(*posterURL) == "" && ep.StillPath != "" {
		*posterURL = strings.TrimRight(tmdbStillBase, "/") + ep.StillPath
	}
}

// cacheProvidersFromDetail 在读取 Series 详情时顺手把 ProviderIds 与是否动画喂进缓存，省去后续查 TMDB/动画判定的额外往返。
func cacheProvidersFromDetail(s *Session, seriesID string, j map[string]any) {
	if s == nil || seriesID == "" {
		return
	}
	key := s.Server + "|" + seriesID
	m := map[string]string{}
	if raw, ok := j["ProviderIds"].(map[string]any); ok {
		for k, v := range raw {
			if sv, ok := v.(string); ok && strings.TrimSpace(sv) != "" {
				m[k] = strings.TrimSpace(sv)
			}
		}
	}
	var genres []string
	if arr, ok := j["Genres"].([]any); ok {
		for _, v := range arr {
			if sv, ok := v.(string); ok && sv != "" {
				genres = append(genres, sv)
			}
		}
	}
	isAnime := IsAnimeGenres(genres) || hasAnimeProvider(m)
	tmdbMu.Lock()
	if len(m) > 0 {
		provCache[key] = m
	}
	if len(genres) > 0 || isAnime {
		animeCache[key] = isAnime
	}
	tmdbMu.Unlock()
}

// ResolveTMDBSeasonEpisode 将本地 (seasonNo, episodeNo) 按 TMDB 常规季集数折算为真实分季分集。
// 用于长番全放 S1 按绝对集号命名（如龙珠 Z S1E126 → S4E19）时，让 IntroDB / TheIntroDB 能精准命中。
// 若未配置 TMDB Key 或无跨季越界，原样返回 (localSeason, localEp)。
func ResolveTMDBSeasonEpisode(ctx context.Context, tmdbID string, localSeason, localEp int) (int, int) {
	if localEp <= 0 || strings.TrimSpace(tmdbID) == "" || !secrets.TMDBConfigured() {
		return localSeason, localEp
	}
	meta := getTMDBSeriesMeta(ctx, tmdbID)
	if ts, te, ok := mapToTMDBSeasonEpisode(meta, localSeason, localEp); ok {
		return ts, te
	}
	return localSeason, localEp
}
// resetTMDBEpisodeCacheForTest 仅用于单元测试重置内存缓存。
func resetTMDBEpisodeCacheForTest() {
	tmdbEpMu.Lock()
	tmdbSeriesMem = map[string]tmdbCacheEntry[tmdbSeriesMeta]{}
	tmdbSeasonMem = map[string]tmdbCacheEntry[tmdbSeasonCache]{}
	tmdbEpMu.Unlock()
}
