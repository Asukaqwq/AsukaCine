package segments

import (
	"context"
	"encoding/json"
	"fmt"
	"math"
	"net/http"
	"net/url"
	"strconv"
	"time"

	"linplayer/core/bus"
	"linplayer/core/httpx"
)

/* 三个源的端点都是照**权威 spec** 抄的,不是照第三方文章:
     IntroDB    api-1.json(官方 OpenAPI)
     TheIntroDB https://theintrodb.org/openapi.yaml(v3;api 根的 JSON 指过去的)
     AniSkip    https://api.aniskip.com/api-docs-json(/api-docs.json 是 404)
   改端点前先重新拉一次 spec —— 这三家都在活跃改版。
   写成 var 是为了让测试指向 httptest:不指的话这三个客户端一条都测不了,
   而「测不了」的代码就是**永远没跑过**的代码。 */
var (
	introDBBase    = "https://api.introdb.app"
	theIntroDBBase = "https://api.theintrodb.org/v4"
	aniSkipBase    = "https://api.aniskip.com/v2"
)

// errRateLimited 被限流。**必须和「没有数据」分开** ——
// 本仓踩过:弹弹 Play 整天回 429,界面上一直显示「未找到」,查了几个月。
var errRateLimited = fmt.Errorf("对方在限流(429)")

func logSourceErr(name string, err error) {
	bus.Logf("debug", "[片头源] %s: %v", name, err)
}

// get 打一个 JSON 接口。404 当「这一集没有数据」,回 (nil, nil)。
func get(ctx context.Context, u string) ([]byte, error) {
	reqCtx, cancel := context.WithTimeout(ctx, 4*time.Second)
	defer cancel()
	b, code, err := httpx.GetJSON(reqCtx, httpx.Client(), u, http.Header{})
	if err != nil {
		return nil, err
	}
	switch {
	case code == http.StatusNotFound:
		return nil, nil
	case code == http.StatusTooManyRequests:
		return nil, errRateLimited
	case code < 200 || code >= 300:
		return nil, fmt.Errorf("HTTP %d", code)
	}
	return b, nil
}

// ---------------------------------------------------------------- IntroDB

// introDB 用 IMDb id 查：剧集带 season/episode，电影带 is_movie=true。
func introDB(ctx context.Context, m Meta) (*Result, error) {
	if m.IMDb == "" {
		return nil, nil
	}
	q := url.Values{
		"imdb_id": {m.IMDb},
	}
	if m.IsMovie {
		q.Set("is_movie", "true")
	} else {
		if m.Season <= 0 || m.Episode <= 0 {
			return nil, nil
		}
		q.Set("season", strconv.Itoa(m.Season))
		q.Set("episode", strconv.Itoa(m.Episode))
	}
	b, err := get(ctx, introDBBase+"/segments?"+q.Encode())
	if b == nil || err != nil {
		return nil, err
	}
	var raw struct {
		Intro *struct {
			StartSec *float64 `json:"start_sec"`
			EndSec   *float64 `json:"end_sec"`
		} `json:"intro"`
		Outro *struct {
			StartSec *float64 `json:"start_sec"`
			EndSec   *float64 `json:"end_sec"`
		} `json:"outro"`
	}
	if err := json.Unmarshal(b, &raw); err != nil {
		return nil, err
	}
	out := &Result{}
	if raw.Intro != nil && raw.Intro.StartSec != nil && raw.Intro.EndSec != nil {
		out.Intro = saneIntro(&Range{*raw.Intro.StartSec, *raw.Intro.EndSec}, m.RuntimeSecs, m.IsMovie)
	}
	if raw.Outro != nil && raw.Outro.StartSec != nil && raw.Outro.EndSec != nil {
		out.Outro = saneOutro(&Range{*raw.Outro.StartSec, *raw.Outro.EndSec}, m.RuntimeSecs, m.IsMovie)
	}
	return out, nil
}

// ---------------------------------------------------------------- TheIntroDB

// theIntroDB 电影和剧都有（v4 端点）。
//
// ★ v4 id 优先级 tvdb > tmdb > imdb（兼容全部三种外部 id）。
// ★ 片尾在这儿叫 credits,不叫 outro。
// ★ 每种段是**数组**(同一集可能有多段),而且没有数据时该字段整个不出现。
func theIntroDB(ctx context.Context, m Meta) (*Result, error) {
	q := url.Values{}
	switch {
	case m.TVDb != "":
		q.Set("tvdb_id", m.TVDb)
	case m.TMDb != "":
		q.Set("tmdb_id", m.TMDb)
	case m.IMDb != "":
		q.Set("imdb_id", m.IMDb)
	default:
		return nil, nil
	}
	if !m.IsMovie && m.Season > 0 && m.Episode > 0 {
		q.Set("season", strconv.Itoa(m.Season))
		q.Set("episode", strconv.Itoa(m.Episode))
	}
	if m.RuntimeSecs > 0 {
		q.Set("duration_ms", strconv.FormatInt(int64(m.RuntimeSecs*1000), 10))
	}
	b, err := get(ctx, theIntroDBBase+"/media?"+q.Encode())
	if b == nil || err != nil {
		return nil, err
	}
	var raw struct {
		Intro   []msRange `json:"intro"`
		Credits []msRange `json:"credits"`
	}
	if err := json.Unmarshal(b, &raw); err != nil {
		return nil, err
	}
	return &Result{
		Intro: pickValidRange(raw.Intro, m.RuntimeSecs, m.IsMovie, false),
		Outro: pickValidRange(raw.Credits, m.RuntimeSecs, m.IsMovie, true),
	}, nil
}

type msRange struct {
	StartMs *int64 `json:"start_ms"`
	EndMs   *int64 `json:"end_ms"`
}

// pickValidRange 从数组中挑第一个通过语义校验的区间。
//
// ★ null 有含义:开始为 null = 从 0 起,结束为 null = 一直到片尾 ——
// 当成 0 处理的话「片尾从 95 分钟到 0 分钟」,区间当场作废。
func pickValidRange(list []msRange, runtimeSecs float64, isMovie, isOutro bool) *Range {
	for _, r := range list {
		start := 0.0
		if r.StartMs != nil {
			start = float64(*r.StartMs) / 1000
		}
		end := runtimeSecs
		if r.EndMs != nil {
			end = float64(*r.EndMs) / 1000
		}
		if end <= 0 {
			continue
		}
		cand := &Range{start, end}
		if isOutro {
			if ok := saneOutro(cand, runtimeSecs, isMovie); ok != nil {
				return ok
			}
		} else {
			if ok := saneIntro(cand, runtimeSecs, isMovie); ok != nil {
				return ok
			}
		}
	}
	return nil
}

// ---------------------------------------------------------------- AniSkip

const (
	// aniSkipExactDriftSecs AniSkip 条目的 episodeLength 与当前视频片长误差 <= 8s
	// 时视为同剪辑版本的高置信度命中；8~30s 视为轻度偏差兜底（优先让 TheIntroDB / IntroDB 竞争）；
	// > 30s 视为明显不同剪辑版本，直接丢弃避免误切正片。
	aniSkipExactDriftSecs    = 8.0
	aniSkipFallbackDriftSecs = 30.0
)

// aniSkip 只有动画,而且只认 MyAnimeList id。
//
// ★ episodeLength 是**必填**参数(spec 里 required),不是可选的 ——
// 漏了它整条请求 400,而 400 长得跟「这一集没有数据」很像。
// ★ 判有没有看 found 字段,不是看 HTTP 码。
func aniSkip(ctx context.Context, m Meta) (*Result, error) {
	if m.Episode <= 0 && m.AbsEpisode <= 0 {
		return nil, nil
	}
	malIDs := resolveMALCandidates(ctx, m)
	if len(malIDs) == 0 {
		return nil, nil
	}
	// AniSkip 对单季长番（如龙珠 Z MAL 813）用绝对集号，对分季番用季内集号；先试绝对集号再兜底季内集号
	epCandidates := make([]int, 0, 2)
	if m.AbsEpisode > 0 {
		epCandidates = append(epCandidates, m.AbsEpisode)
	}
	if m.Episode > 0 && m.Episode != m.AbsEpisode {
		epCandidates = append(epCandidates, m.Episode)
	}

	var lastErr error
	var fallbackRes *Result
	for _, malID := range malIDs {
		for _, epNo := range epCandidates {
			res, err := queryAniSkipOnce(ctx, malID, epNo, m.RuntimeSecs, m.IsMovie)
			if err != nil {
				lastErr = err
				continue
			}
			if res == nil {
				continue
			}
			if res.Intro != nil || res.Outro != nil {
				return res, nil
			}
			if fallbackRes == nil && (res.fallbackIntro != nil || res.fallbackOutro != nil) {
				fallbackRes = res
			}
		}
	}
	if fallbackRes != nil {
		return fallbackRes, nil
	}
	return nil, lastErr
}

type aniSkipPick struct {
	seg     *Range
	exact   bool
	pure    bool
	drift   float64
}

func betterAniSkipPick(cand aniSkipPick, cur *aniSkipPick) bool {
	if cur == nil {
		return true
	}
	if cand.exact != cur.exact {
		return cand.exact
	}
	if cand.pure != cur.pure {
		return cand.pure
	}
	return cand.drift < cur.drift
}

func queryAniSkipOnce(ctx context.Context, malID string, epNo int, runtimeSecs float64, isMovie bool) (*Result, error) {
	q := url.Values{}
	for _, t := range []string{"op", "ed", "mixed-op", "mixed-ed"} {
		q.Add("types", t)
	}
	q.Set("episodeLength", strconv.FormatFloat(runtimeSecs, 'f', 3, 64))
	u := fmt.Sprintf("%s/skip-times/%s/%d?%s",
		aniSkipBase, url.PathEscape(malID), epNo, q.Encode())
	b, err := get(ctx, u)
	if b == nil || err != nil {
		return nil, err
	}
	var raw struct {
		Found   bool `json:"found"`
		Results []struct {
			Interval struct {
				StartTime float64 `json:"startTime"`
				EndTime   float64 `json:"endTime"`
			} `json:"interval"`
			SkipType      string  `json:"skipType"`
			EpisodeLength float64 `json:"episodeLength"`
		} `json:"results"`
	}
	if err := json.Unmarshal(b, &raw); err != nil {
		return nil, err
	}
	if !raw.Found {
		return nil, nil
	}
	var bestIntro, bestOutro *aniSkipPick
	for _, r := range raw.Results {
		isIntroType := r.SkipType == "op" || r.SkipType == "mixed-op"
		isOutroType := r.SkipType == "ed" || r.SkipType == "mixed-ed"
		if !isIntroType && !isOutroType {
			continue
		}
		var seg *Range
		if isIntroType {
			seg = saneIntro(&Range{r.Interval.StartTime, r.Interval.EndTime}, runtimeSecs, isMovie)
		} else {
			seg = saneOutro(&Range{r.Interval.StartTime, r.Interval.EndTime}, runtimeSecs, isMovie)
		}
		if seg == nil {
			continue
		}
		drift := 0.0
		exact := true
		if runtimeSecs > 0 && r.EpisodeLength > 0 {
			drift = math.Abs(r.EpisodeLength - runtimeSecs)
			if drift > aniSkipFallbackDriftSecs {
				continue
			}
			exact = drift <= aniSkipExactDriftSecs
		}
		pick := aniSkipPick{
			seg:   seg,
			exact: exact,
			pure:  r.SkipType == "op" || r.SkipType == "ed",
			drift: drift,
		}
		if isIntroType {
			if betterAniSkipPick(pick, bestIntro) {
				p := pick
				bestIntro = &p
			}
		} else {
			if betterAniSkipPick(pick, bestOutro) {
				p := pick
				bestOutro = &p
			}
		}
	}
	out := &Result{}
	if bestIntro != nil {
		if bestIntro.exact {
			out.Intro = bestIntro.seg
		} else {
			out.fallbackIntro = bestIntro.seg
		}
	}
	if bestOutro != nil {
		if bestOutro.exact {
			out.Outro = bestOutro.seg
		} else {
			out.fallbackOutro = bestOutro.seg
		}
	}
	if out.Intro == nil && out.Outro == nil && out.fallbackIntro == nil && out.fallbackOutro == nil {
		return nil, nil
	}
	return out, nil
}
