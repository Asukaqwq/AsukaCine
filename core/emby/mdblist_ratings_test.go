package emby

import (
	"context"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"

	"linplayer/core/paths"
)

func TestParseMDBListRatings_真实载荷兼容数字URL与popcorn(t *testing.T) {
	// 按实测 api.mdblist.com/tmdb/movie/157336 返回构造（含 url 为整数 94、popcorn 键名及 null 项）
	sample := []byte(`{
		"title":"Interstellar",
		"ratings":[
			{"source":"imdb","value":8.7,"score":87,"votes":2644716,"url":94},
			{"source":"metacriticuser","value":null,"score":null,"votes":null,"url":null},
			{"source":"trakt","value":88,"score":88,"votes":89141,"url":null},
			{"source":"tomatoes","value":73,"score":73,"votes":374,"url":"/m/interstellar_2014","fresh":1},
			{"source":"popcorn","value":87,"score":87,"votes":100000,"url":"/m/interstellar_2014"},
			{"source":"tmdb","value":84,"score":84,"votes":42220,"url":null}
		]
	}`)
	got := parseMDBListRatings(sample)
	if len(got) != 4 {
		t.Fatalf("应取前 4 项核心评分，实得 %d: %+v", len(got), got)
	}
	want := []struct{ src, txt string }{
		{"imdb", "8.7"},
		{"trakt", "8.8"},
		{"tomatoes", "73%"},
		{"popcorn", "87%"},
	}
	for i, w := range want {
		if got[i].Source != w.src || got[i].Text != w.txt {
			t.Errorf("第 %d 项: 实得 %s=%s, 期望 %s=%s", i, got[i].Source, got[i].Text, w.src, w.txt)
		}
	}
}

func TestFetchExternalRatings_命中内存与磁盘缓存只请求一次(t *testing.T) {
	paths.SetRoot(t.TempDir())
	var hits atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		hits.Add(1)
		if r.URL.Path != "/tmdb/show/62715" {
			t.Errorf("路径不对: %s", r.URL.Path)
		}
		_, _ = w.Write([]byte(`{"ratings":[
			{"source":"imdb","value":8.3},
			{"source":"trakt","value":80},
			{"source":"tomatoes","value":87},
			{"source":"popcorn","value":78}
		]}`))
	}))
	defer srv.Close()

	origBase, origKey := mdblistAPIBase, mdblistKeyFn
	mdblistAPIBase = srv.URL
	mdblistKeyFn = func() string { return "test-key" }
	defer func() {
		mdblistAPIBase = origBase
		mdblistKeyFn = origKey
		mdblistMu.Lock()
		mdblistMem = map[string]mdblistCacheEntry{}
		mdblistMu.Unlock()
	}()
	mdblistMu.Lock()
	mdblistMem = map[string]mdblistCacheEntry{}
	mdblistMu.Unlock()

	r1 := FetchExternalRatings(context.Background(), "Series", "62715", "")
	if len(r1) != 4 || r1[0].Text != "8.3" || r1[1].Text != "8.0" || r1[2].Text != "87%" || r1[3].Text != "78%" {
		t.Fatalf("首次查询结果错: %+v", r1)
	}
	// 清掉内存缓存，验证 14 天磁盘缓存命中，不再出网
	mdblistMu.Lock()
	mdblistMem = map[string]mdblistCacheEntry{}
	mdblistMu.Unlock()
	r2 := FetchExternalRatings(context.Background(), "Series", "62715", "")
	if len(r2) != 4 || r2[0].Text != "8.3" {
		t.Fatalf("磁盘缓存读取失败: %+v", r2)
	}
	if hits.Load() != 1 {
		t.Fatalf("应只请求 1 次上游，实得 %d 次", hits.Load())
	}
}
