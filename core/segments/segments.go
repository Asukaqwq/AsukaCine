// Package segments 片头片尾时间戳的外部数据源。
//
// 为什么要有它:片头片尾本来只认 Emby 的章节,而**章节是服务端刮削出来的** ——
// 没刮过章节的库返回空表,「自动跳过」就整个不工作。用户 2026-09-06:
// 「很多 Emby 服务器没有数据,增加三个片头片尾数据源提高成功率」。
//
// 三个源按顺序问,**取到什么留什么**:片头从 A 来、片尾从 B 来是允许的 ——
// 目标是提高命中率,不是让某一个源赢。
package segments

import (
	"context"
	"math"
	"strings"
	"sync"
	"time"
)

// Range 一个可跳过的区间(秒)。
type Range struct {
	Start float64 `json:"start"`
	End   float64 `json:"end"`
}

// Meta 查询依据。字段缺得越多能问的源越少,但**不缺就一定要传** ——
// 三个源用的是三种 id,少传一个就等于少一个源。
type Meta struct {
	IMDb        string // tt 开头,IntroDB 唯一认的 id
	TMDb        string // TheIntroDB 的首选 id
	TVDb        string // TheIntroDB 的备选
	MAL         string // MyAnimeList id,AniSkip 唯一认的 id
	Season      int
	Episode     int
	// AbsEpisode 原始集号（长番跨季折算前，如龙珠 Z 的 126）。AniSkip 按 MAL 绝对集号查询时使用。
	AbsEpisode  int
	// PreferAnime 标记动画/动漫剧集：优先查询 AniSkip（带精确片长校验），避免 TheIntroDB 美版偏移时间轴截胡。
	PreferAnime bool
	RuntimeSecs float64
	IsMovie     bool
}

// Result 查到的东西。Intro / Outro 为 nil 表示这个源没有。
type Result struct {
	Intro *Range `json:"intro"`
	Outro *Range `json:"outro"`
	// From 片头和片尾各自来自哪个源,用于界面上说清楚数据的出处。
	From string `json:"from"`

	// 片长存在轻度偏差（如 AniSkip 8~30s 剪辑版差值）的降级候选：
	// 不抢占高置信度主源，只有所有后续源都未命中时才用来补齐。
	fallbackIntro *Range
	fallbackOutro *Range
}

// source 一个数据源。查不到返回 (nil, nil) —— **查不到不是错误**,
// 这三个源本来就都是「有就用、没有就算」。
type source struct {
	name string
	get  func(ctx context.Context, m Meta) (*Result, error)
}

func sourcesFor(m Meta) []source {
	if m.PreferAnime || m.MAL != "" {
		return []source{
			{"AniSkip", aniSkip},
			{"TheIntroDB", theIntroDB},
			{"IntroDB", introDB},
		}
	}
	return []source{
		{"IntroDB", introDB},
		{"TheIntroDB", theIntroDB},
	}
}

/* ponytail: 只有内存缓存,不落盘。
   一次起播最多三个小 JSON,连播时命中的就是这份内存表;
   重启后重查的代价是三次几百字节的请求。真要落盘,照 danmaku/cache.go 那套加。 */
const cacheMaxEntries = 1024

var (
	cacheMu  sync.Mutex
	cache    = map[string]cached{}
	negative = 12 * time.Hour
)

type cached struct {
	res *Result
	at  time.Time
	// 空结果的有效期短一些:这三个源都是众投的,今天没有的明天可能就有了
	empty bool
}

func keyOf(m Meta) string {
	pa := "0"
	if m.PreferAnime {
		pa = "1"
	}
	rt := 0
	if m.RuntimeSecs > 0 {
		rt = int(math.Round(m.RuntimeSecs))
	}
	return strings.Join([]string{
		m.IMDb, m.TMDb, m.TVDb, m.MAL,
		itoa(m.Season), itoa(m.Episode), itoa(m.AbsEpisode), pa, itoa(rt),
	}, "|")
}

// Lookup 依次问三个源,把拿到的片头片尾拼起来。
//
// ★ 两段都拿到就**不再问后面的源** —— 剩下的问了也用不上,而每一次都是一趟网络。
// ★ 某个源报错不中断:它挂了不该让另外两个也查不成。
func Lookup(ctx context.Context, m Meta) *Result {
	if m.IMDb == "" && m.TMDb == "" && m.TVDb == "" && m.MAL == "" {
		return nil
	}
	k := keyOf(m)
	cacheMu.Lock()
	if c, ok := cache[k]; ok && (!c.empty || time.Since(c.at) < negative) {
		cacheMu.Unlock()
		return c.res
	}
	cacheMu.Unlock()

	out := &Result{}
	var from []string
	var fallbackIntro, fallbackOutro *Range
	var fallbackIntroSrc, fallbackOutroSrc string
	addFrom := func(name string) {
		if name == "" {
			return
		}
		for _, ex := range from {
			if ex == name {
				return
			}
		}
		from = append(from, name)
	}
	for _, s := range sourcesFor(m) {
		if out.Intro != nil && out.Outro != nil {
			break
		}
		r, err := s.get(ctx, m)
		if err != nil {
			logSourceErr(s.name, err)
			continue
		}
		if r == nil {
			continue
		}
		hit := false
		if out.Intro == nil && r.Intro != nil {
			out.Intro, hit = r.Intro, true
		}
		if out.Outro == nil && r.Outro != nil {
			out.Outro, hit = r.Outro, true
		}
		if hit {
			addFrom(s.name)
		}
		if fallbackIntro == nil && r.fallbackIntro != nil {
			fallbackIntro, fallbackIntroSrc = r.fallbackIntro, s.name
		}
		if fallbackOutro == nil && r.fallbackOutro != nil {
			fallbackOutro, fallbackOutroSrc = r.fallbackOutro, s.name
		}
	}
	if out.Intro == nil && fallbackIntro != nil {
		out.Intro = fallbackIntro
		addFrom(fallbackIntroSrc)
	}
	if out.Outro == nil && fallbackOutro != nil {
		out.Outro = fallbackOutro
		addFrom(fallbackOutroSrc)
	}
	if out.Intro != nil && out.Outro != nil && out.Intro.End >= out.Outro.Start {
		out.Outro = nil
	}
	out.From = strings.Join(from, " + ")

	res := out
	if out.Intro == nil && out.Outro == nil {
		res = nil
	}
	now := time.Now()
	cacheMu.Lock()
	if len(cache) >= cacheMaxEntries {
		for ek, ev := range cache {
			if ev.empty && now.Sub(ev.at) >= negative {
				delete(cache, ek)
			}
		}
		if len(cache) >= cacheMaxEntries {
			clear(cache)
		}
	}
	cache[k] = cached{res: res, at: now, empty: res == nil}
	cacheMu.Unlock()
	return res
}

// Clear 清掉缓存。设置页换了开关之后要用,不然改完还是上一轮的结果。
func Clear() {
	cacheMu.Lock()
	cache = map[string]cached{}
	cacheMu.Unlock()
}

// sane 挡掉明显不合理的区间（基础起止与片长校验）。
//
// ★ 众投数据里出现过 start>end、负数、比片长还长的条目 ——
// 照单全收的结果是「点跳过之后跳到片尾」或者直接跳出片长,而那不报错。
func sane(r *Range, runtimeSecs float64) *Range {
	if r == nil || r.End <= r.Start || r.Start < 0 {
		return nil
	}
	if runtimeSecs > 0 && r.End > runtimeSecs+1 {
		return nil
	}
	// 短于 3 秒的段跳不跳都一样,而按钮弹一下反而打扰
	if r.End-r.Start < 3 {
		return nil
	}
	return r
}

// saneIntro 片头语义校验：拦截众投错标在后半段（如 17:18~18:48）或过长的异常“片头”。
func saneIntro(r *Range, runtimeSecs float64, isMovie bool) *Range {
	if sane(r, runtimeSecs) == nil {
		return nil
	}
	dur := r.End - r.Start
	maxDur := 300.0 // 剧集/动画片头上限 5 分钟（与 emby/chapters.go IntroRange 一致）
	maxStartRatio := 0.40
	maxEndRatio := 0.50
	if isMovie {
		maxDur = 600.0
		maxStartRatio = 0.30
		maxEndRatio = 0.40
	}
	if dur > maxDur {
		return nil
	}
	if runtimeSecs > 0 {
		if dur > runtimeSecs*0.35 {
			return nil
		}
		if r.Start >= runtimeSecs*maxStartRatio || r.End > runtimeSecs*maxEndRatio {
			return nil
		}
	} else if r.Start > 900 {
		return nil
	}
	return r
}

// saneOutro 片尾语义校验：拦截众投错标在前半段或过长的异常“片尾”。
func saneOutro(r *Range, runtimeSecs float64, isMovie bool) *Range {
	if sane(r, runtimeSecs) == nil {
		return nil
	}
	dur := r.End - r.Start
	maxDur := 600.0 // 剧集/动画片尾上限 10 分钟
	if isMovie {
		maxDur = 1800.0 // 电影演职员表上限 30 分钟
	}
	if dur > maxDur {
		return nil
	}
	if runtimeSecs > 0 {
		if dur > runtimeSecs*0.40 {
			return nil
		}
		if r.Start < runtimeSecs*0.60 {
			return nil
		}
	}
	return r
}

func itoa(n int) string {
	if n == 0 {
		return ""
	}
	neg := n < 0
	if neg {
		n = -n
	}
	var b []byte
	for n > 0 {
		b = append([]byte{byte('0' + n%10)}, b...)
		n /= 10
	}
	if neg {
		return "-" + string(b)
	}
	return string(b)
}

// SetEndpointsForTest 把三个源指到假服务器上,返回还原函数。**只给测试用。**
//
// ★ 没有这个钩子的话,跨包(core/player)的三层优先级就只能靠打真外网来测,
// 而那种测试要么慢要么假绿 —— 于是那段代码等于没有测试。
func SetEndpointsForTest(introDB, theIntroDB, aniSkip string) func() {
	old := [4]string{introDBBase, theIntroDBBase, aniSkipBase, armBase}
	introDBBase, theIntroDBBase, aniSkipBase, armBase = introDB, theIntroDB, aniSkip, ""
	Clear()
	malMu.Lock()
	malCache = map[string]malMemEntry{}
	malMu.Unlock()
	return func() {
		introDBBase, theIntroDBBase, aniSkipBase, armBase = old[0], old[1], old[2], old[3]
		Clear()
		malMu.Lock()
		malCache = map[string]malMemEntry{}
		malMu.Unlock()
	}
}
