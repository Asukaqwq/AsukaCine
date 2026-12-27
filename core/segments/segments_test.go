package segments

import (
	"context"
	"net/http"
	"net/http/httptest"
	"testing"
)

// 三个源的假服务器。每个只回一份写死的 body,路径和 query 由各用例自己断言。
func fake(t *testing.T, h http.HandlerFunc) *httptest.Server {
	t.Helper()
	s := httptest.NewServer(h)
	t.Cleanup(s.Close)
	return s
}

func reset() { Clear() }

func TestIntroDB读秒字段(t *testing.T) {
	reset()
	var gotQuery string
	s := fake(t, func(w http.ResponseWriter, r *http.Request) {
		gotQuery = r.URL.RawQuery
		_, _ = w.Write([]byte(`{"imdb_id":"tt1","season":1,"episode":2,
			"intro":{"start_ms":30000,"end_ms":90000,"start_sec":30,"end_sec":90},
			"recap":null,"outro":null}`))
	})
	introDBBase = s.URL
	r, err := introDB(context.Background(), Meta{IMDb: "tt1", Season: 1, Episode: 2, RuntimeSecs: 1400})
	if err != nil {
		t.Fatal(err)
	}
	if r == nil || r.Intro == nil || r.Intro.Start != 30 || r.Intro.End != 90 {
		t.Fatalf("片头没解出来: %+v", r)
	}
	if r.Outro != nil {
		t.Fatal("outro 是 null,不该造出一个区间")
	}
	for _, want := range []string{"imdb_id=tt1", "season=1", "episode=2"} {
		if !contains(gotQuery, want) {
			t.Fatalf("请求少了 %s,实际 %s", want, gotQuery)
		}
	}
}

// IntroDB 现已支持电影查询(携带 is_movie=true,不传 season/episode)。
func TestIntroDB电影支持is_movie参数(t *testing.T) {
	reset()
	var gotQuery string
	s := fake(t, func(w http.ResponseWriter, r *http.Request) {
		gotQuery = r.URL.RawQuery
		_, _ = w.Write([]byte(`{"imdb_id":"tt0371746","is_movie":true,
			"intro":null,"outro":{"start_sec":7000,"end_sec":7500}}`))
	})
	introDBBase = s.URL
	res, err := introDB(context.Background(), Meta{IMDb: "tt0371746", IsMovie: true, RuntimeSecs: 7600})
	if err != nil {
		t.Fatal(err)
	}
	if !contains(gotQuery, "is_movie=true") {
		t.Fatalf("电影请求应携带 is_movie=true, 实际 %s", gotQuery)
	}
	if res == nil || res.Outro == nil || res.Outro.Start != 7000 || res.Outro.End != 7500 {
		t.Fatalf("电影片尾没解出来: %+v", res)
	}
}

func TestTheIntroDB片尾叫credits且null结束等于片尾(t *testing.T) {
	reset()
	s := fake(t, func(w http.ResponseWriter, r *http.Request) {
		_, _ = w.Write([]byte(`{"tmdb_id":1,"type":"tv","season":1,"episode":1,
			"intro":[{"start_ms":30000,"end_ms":90000}],
			"credits":[{"start_ms":5801777,"end_ms":null}]}`))
	})
	theIntroDBBase = s.URL
	r, err := theIntroDB(context.Background(), Meta{TMDb: "1", Season: 1, Episode: 1, RuntimeSecs: 6000})
	if err != nil {
		t.Fatal(err)
	}
	if r.Intro == nil || r.Intro.End != 90 {
		t.Fatalf("intro 解错: %+v", r.Intro)
	}
	// end_ms 是 null 表示「一直到片尾」。当成 0 的话区间反过来,sane 会把它整个丢掉
	if r.Outro == nil || r.Outro.End != 6000 {
		t.Fatalf("credits 的 null 结束没落到片长上: %+v", r.Outro)
	}
}

func TestAniSkip必带episodeLength且认found(t *testing.T) {
	reset()
	var gotQuery, gotPath string
	s := fake(t, func(w http.ResponseWriter, r *http.Request) {
		gotQuery, gotPath = r.URL.RawQuery, r.URL.Path
		_, _ = w.Write([]byte(`{"statusCode":200,"message":"ok","found":true,"results":[
			{"interval":{"startTime":60,"endTime":150},"skipType":"op","skipId":"x","episodeLength":1440},
			{"interval":{"startTime":1380,"endTime":1440},"skipType":"ed","skipId":"y","episodeLength":1440}]}`))
	})
	aniSkipBase = s.URL
	r, err := aniSkip(context.Background(), Meta{MAL: "20", Episode: 3, RuntimeSecs: 1440})
	if err != nil {
		t.Fatal(err)
	}
	if !contains(gotQuery, "episodeLength=") {
		t.Fatalf("episodeLength 是必填,漏了整条请求会 400。实际 query: %s", gotQuery)
	}
	if gotPath != "/skip-times/20/3" {
		t.Fatalf("路径不对: %s", gotPath)
	}
	if r.Intro == nil || r.Intro.Start != 60 || r.Outro == nil || r.Outro.Start != 1380 {
		t.Fatalf("op/ed 没映射到片头片尾: %+v", r)
	}
}

// found=false 时 results 可能仍是空数组,HTTP 也是 200 —— 只看 HTTP 码会把它当成有数据
func TestAniSkipFound为假当没有(t *testing.T) {
	reset()
	s := fake(t, func(w http.ResponseWriter, r *http.Request) {
		_, _ = w.Write([]byte(`{"statusCode":404,"message":"not found","found":false,"results":[]}`))
	})
	aniSkipBase = s.URL
	r, err := aniSkip(context.Background(), Meta{MAL: "20", Episode: 3, RuntimeSecs: 1440})
	if err != nil || r != nil {
		t.Fatalf("found=false 该当成没有数据,实得 r=%+v err=%v", r, err)
	}
}

// 限流必须是**错误**,不能被吞成「没有数据」——
// 吞掉的后果是整天被限流而界面上一直显示「这一集没有片头数据」。
func TestGet限流不当成没有数据(t *testing.T) {
	reset()
	s := fake(t, func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusTooManyRequests)
	})
	b, err := get(context.Background(), s.URL)
	if err == nil {
		t.Fatal("429 必须报错")
	}
	if b != nil {
		t.Fatal("429 不该带回 body")
	}
}

func TestGet404是没有数据不是错误(t *testing.T) {
	reset()
	s := fake(t, func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusNotFound)
	})
	b, err := get(context.Background(), s.URL)
	if err != nil || b != nil {
		t.Fatalf("404 该是「查过,没有」,实得 b=%v err=%v", b, err)
	}
}

// 片头从一个源来、片尾从另一个源来 —— 这正是「三个源提高成功率」的意义
func TestLookup跨源拼接(t *testing.T) {
	reset()
	a := fake(t, func(w http.ResponseWriter, r *http.Request) {
		_, _ = w.Write([]byte(`{"intro":{"start_sec":10,"end_sec":100},"outro":null}`))
	})
	b := fake(t, func(w http.ResponseWriter, r *http.Request) {
		_, _ = w.Write([]byte(`{"credits":[{"start_ms":1000000,"end_ms":1200000}]}`))
	})
	introDBBase, theIntroDBBase = a.URL, b.URL
	got := Lookup(context.Background(), Meta{
		IMDb: "tt1", TMDb: "9", Season: 1, Episode: 1, RuntimeSecs: 1400,
	})
	if got == nil || got.Intro == nil || got.Outro == nil {
		t.Fatalf("两段没拼齐: %+v", got)
	}
	if got.From != "IntroDB + TheIntroDB" {
		t.Fatalf("出处该记两个源,实得 %q", got.From)
	}
}

func TestLookup全空回nil(t *testing.T) {
	reset()
	empty := fake(t, func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusNotFound)
	})
	introDBBase, theIntroDBBase, aniSkipBase = empty.URL, empty.URL, empty.URL
	if got := Lookup(context.Background(), Meta{IMDb: "tt1", Season: 1, Episode: 1}); got != nil {
		t.Fatalf("一个源都没数据时该回 nil,实得 %+v", got)
	}
}

// 一集查过就别再查:连播时同一集会被起播路径问好几次
func TestLookup走缓存(t *testing.T) {
	reset()
	n := 0
	s := fake(t, func(w http.ResponseWriter, r *http.Request) {
		n++
		_, _ = w.Write([]byte(`{"intro":{"start_sec":10,"end_sec":100},"outro":{"start_sec":1300,"end_sec":1400}}`))
	})
	introDBBase = s.URL
	m := Meta{IMDb: "tt7", Season: 2, Episode: 5, RuntimeSecs: 1400}
	_ = Lookup(context.Background(), m)
	_ = Lookup(context.Background(), m)
	if n != 1 {
		t.Fatalf("同一集问了 %d 次,缓存没生效", n)
	}
}

func TestSane挡掉不合理区间(t *testing.T) {
	cases := []struct {
		name string
		r    *Range
		rt   float64
	}{
		{"倒着的", &Range{100, 30}, 1400},
		{"负的", &Range{-5, 100}, 1400},
		{"超出片长", &Range{100, 9999}, 1400},
		{"短于三秒", &Range{100, 102}, 1400},
	}
	for _, c := range cases {
		if got := sane(c.r, c.rt); got != nil {
			t.Fatalf("%s 该被挡掉,实得 %+v", c.name, got)
		}
	}
	if sane(&Range{30, 90}, 1400) == nil {
		t.Fatal("正常区间被误挡")
	}
}

func TestSaneIntroAndOutro挡掉错标区间(t *testing.T) {
	// 实测还原：龙珠GT S1E22 (1478s)，AniSkip 把 OP 错标在 17:18~18:48 (1038~1128s)
	if got := saneIntro(&Range{1038.433, 1128.433}, 1478, false); got != nil {
		t.Fatalf("落在全片 70%% 处的伪片头必须被拦截，实得 %+v", got)
	}
	// 超过 5 分钟的剧集片头应被拦截
	if got := saneIntro(&Range{0, 360}, 1478, false); got != nil {
		t.Fatalf("超 5 分钟剧集片头应被拦截，实得 %+v", got)
	}
	// 正常冷开场后片头（24 分钟第 6 分钟开始）应放行
	if got := saneIntro(&Range{360, 450}, 1478, false); got == nil {
		t.Fatal("正常冷开场片头被误拦截")
	}
	// 落在前半段的伪片尾应被拦截
	if got := saneOutro(&Range{200, 300}, 1478, false); got != nil {
		t.Fatalf("前半段伪片尾应被拦截，实得 %+v", got)
	}
	// 正常带 30s 预告的片尾应放行
	if got := saneOutro(&Range{1352.4, 1448.4}, 1478, false); got == nil {
		t.Fatal("正常片尾被误拦截")
	}
}

func TestLookup拒绝AniSkip脏片头并回退TheIntroDB(t *testing.T) {
	reset()
	// 实测还原：龙珠GT S1E22，AniSkip 返回 17:18~18:48 脏 OP，TheIntroDB 返回正确片头片尾
	aniSrv := fake(t, func(w http.ResponseWriter, r *http.Request) {
		_, _ = w.Write([]byte(`{"found":true,"results":[
			{"interval":{"startTime":1038.433,"endTime":1128.433},"skipType":"op","episodeLength":1476.266}
		]}`))
	})
	tidbSrv := fake(t, func(w http.ResponseWriter, r *http.Request) {
		_, _ = w.Write([]byte(`{"tvdb_id":79275,"type":"tv","season":1,"episode":22,
			"intro":[{"start_ms":null,"end_ms":108253}],
			"credits":[{"start_ms":1352385,"end_ms":1448421}]}`))
	})
	emptySrv := fake(t, func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusNotFound)
	})
	defer SetEndpointsForTest(emptySrv.URL, tidbSrv.URL, aniSrv.URL)()

	got := Lookup(context.Background(), Meta{
		TMDb:        "12697",
		MAL:         "225",
		Season:      1,
		Episode:     22,
		AbsEpisode:  22,
		PreferAnime: true,
		RuntimeSecs: 1478,
	})
	if got == nil || got.Intro == nil || got.Outro == nil {
		t.Fatalf("应回退到 TheIntroDB 拿到完整片头片尾，实得 %+v", got)
	}
	if got.From != "TheIntroDB" {
		t.Fatalf("From = %q, want TheIntroDB", got.From)
	}
	if got.Intro.Start != 0 || got.Intro.End < 108 || got.Intro.End > 109 {
		t.Fatalf("片头应采用 TheIntroDB (0~108.25s)，实得 %+v", got.Intro)
	}
}

func TestLookup_AniSkip片长偏差降级与兜底策略(t *testing.T) {
	reset()
	// 场景 A（实测还原龙珠Z 24:40 vs AniSkip 1467.7s，差 12.3s）：
	// AniSkip 偏差在 8~30s 内降级为兜底，让 TheIntroDB 精准接管
	aniSrv := fake(t, func(w http.ResponseWriter, r *http.Request) {
		_, _ = w.Write([]byte(`{"found":true,"results":[
			{"interval":{"startTime":0.6,"endTime":125.6},"skipType":"op","episodeLength":1467.7},
			{"interval":{"startTime":1370.2,"endTime":1467.0},"skipType":"ed","episodeLength":1467.7}
		]}`))
	})
	tidbSrv := fake(t, func(w http.ResponseWriter, r *http.Request) {
		_, _ = w.Write([]byte(`{"tvdb_id":81472,"type":"tv","season":9,"episode":25,
			"intro":[{"start_ms":null,"end_ms":109550}],
			"credits":[{"start_ms":1353663,"end_ms":1450173}]}`))
	})
	emptySrv := fake(t, func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusNotFound)
	})
	defer SetEndpointsForTest(emptySrv.URL, tidbSrv.URL, aniSrv.URL)()

	gotA := Lookup(context.Background(), Meta{
		TMDb:        "12971",
		MAL:         "813",
		Season:      9,
		Episode:     25,
		AbsEpisode:  278,
		PreferAnime: true,
		RuntimeSecs: 1480,
	})
	if gotA == nil || gotA.From != "TheIntroDB" {
		t.Fatalf("AniSkip 偏差 12.3s 应让位给 TheIntroDB，实得 %+v", gotA)
	}
	if gotA.Intro == nil || gotA.Intro.End < 109 || gotA.Intro.End > 110 {
		t.Fatalf("龙珠Z 片头应采用 TheIntroDB (~109.55s)，实得 %+v", gotA.Intro)
	}

	// 场景 B：当 TheIntroDB / IntroDB 均无数据时，8~30s 偏差的 AniSkip 仍可兜底生效
	Clear()
	defer SetEndpointsForTest(emptySrv.URL, emptySrv.URL, aniSrv.URL)()
	gotB := Lookup(context.Background(), Meta{
		TMDb:        "99999",
		MAL:         "813",
		Season:      1,
		Episode:     1,
		AbsEpisode:  278,
		PreferAnime: true,
		RuntimeSecs: 1480,
	})
	if gotB == nil || gotB.From != "AniSkip" || gotB.Intro == nil || gotB.Outro == nil {
		t.Fatalf("其他源均空时，12.3s 偏差 AniSkip 应作为兜底生效，实得 %+v", gotB)
	}

	// 场景 C：偏差 > 30s（不同剪辑版）直接丢弃，避免误切正片
	Clear()
	gotC := Lookup(context.Background(), Meta{
		TMDb:        "99999",
		MAL:         "813",
		Season:      1,
		Episode:     1,
		AbsEpisode:  278,
		PreferAnime: true,
		RuntimeSecs: 1520, // 与 1467.7 差 52.3s > 30s
	})
	if gotC != nil {
		t.Fatalf("片长相差 > 30s 的 AniSkip 应直接丢弃，实得 %+v", gotC)
	}
}

func contains(s, sub string) bool {
	for i := 0; i+len(sub) <= len(s); i++ {
		if s[i:i+len(sub)] == sub {
			return true
		}
	}
	return false
}
