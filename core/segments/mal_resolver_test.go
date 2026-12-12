package segments

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"

	"linplayer/core/paths"
)

func TestAniSkip_AutoResolvesMALFromIMDbAndTMDbWithDiskCache(t *testing.T) {
	paths.SetRoot(t.TempDir())

	var armHits atomic.Int32
	armSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		armHits.Add(1)
		w.Header().Set("Content-Type", "application/json")
		switch r.URL.Path {
		case "/imdb":
			if r.URL.Query().Get("id") == "tt0121220" {
				_ = json.NewEncoder(w).Encode([]map[string]any{{"myanimelist": 813}})
				return
			}
		case "/themoviedb":
			if r.URL.Query().Get("id") == "62715" {
				_ = json.NewEncoder(w).Encode([]map[string]any{{"myanimelist": 30694}})
				return
			}
		}
		http.NotFound(w, r)
	}))
	defer armSrv.Close()

	aniSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		switch r.URL.Path {
		case "/skip-times/813/126":
			_ = json.NewEncoder(w).Encode(map[string]any{
				"found": true,
				"results": []map[string]any{
					{"skipType": "op", "interval": map[string]float64{"startTime": 1.0, "endTime": 110.0}},
					{"skipType": "ed", "interval": map[string]float64{"startTime": 1353.0, "endTime": 1448.0}},
				},
			})
			return
		case "/skip-times/30694/1":
			_ = json.NewEncoder(w).Encode(map[string]any{
				"found": true,
				"results": []map[string]any{
					{"skipType": "op", "interval": map[string]float64{"startTime": 3.4, "endTime": 93.4}},
				},
			})
			return
		}
		http.NotFound(w, r)
	}))
	defer aniSrv.Close()

	emptySrv := httptest.NewServer(http.NotFoundHandler())
	defer emptySrv.Close()

	restoreEp := SetEndpointsForTest(emptySrv.URL, emptySrv.URL, aniSrv.URL)
	defer restoreEp()
	restoreARM := SetARMBaseForTest(armSrv.URL)
	defer restoreARM()

	// 1) 龙珠Z：极空间只有 IMDb + TMDb（无 MAL），且经过跨季折算 Season=4, Episode=19, AbsEpisode=126
	res1 := Lookup(context.Background(), Meta{
		IMDb:        "tt0121220",
		TMDb:        "12971",
		Season:      4,
		Episode:     19,
		AbsEpisode:  126,
		PreferAnime: true,
		RuntimeSecs: 1479,
	})
	if res1 == nil || res1.Intro == nil || res1.Outro == nil {
		t.Fatalf("expected AniSkip hit via IMDb->MAL(813) + AbsEpisode(126), got %+v", res1)
	}
	if res1.From != "AniSkip" {
		t.Fatalf("From = %q, want AniSkip", res1.From)
	}

	// 2) 龙珠超：极空间只有 TMDb=62715（无 IMDb、无 MAL）
	res2 := Lookup(context.Background(), Meta{
		TMDb:        "62715",
		Season:      1,
		Episode:     1,
		AbsEpisode:  1,
		PreferAnime: true,
		RuntimeSecs: 1420,
	})
	if res2 == nil || res2.Intro == nil {
		t.Fatalf("expected AniSkip hit via TMDb->MAL(30694), got %+v", res2)
	}

	// 3) 清掉内存缓存后，应命中磁盘 MAL 缓存，不再增加 ARM 请求次数
	hitsBefore := armHits.Load()
	Clear()
	malMu.Lock()
	malCache = map[string]malMemEntry{}
	malMu.Unlock()

	res3 := Lookup(context.Background(), Meta{
		TMDb:        "62715",
		Season:      1,
		Episode:     1,
		AbsEpisode:  1,
		PreferAnime: true,
		RuntimeSecs: 1420,
	})
	if res3 == nil || res3.Intro == nil {
		t.Fatalf("expected disk cache hit for MAL mapping, got %+v", res3)
	}
	if armHits.Load() != hitsBefore {
		t.Fatalf("expected 0 extra ARM requests after disk cache, got %d -> %d", hitsBefore, armHits.Load())
	}
}

func TestLookup_AnimePrefersAniSkipOverTheIntroDB(t *testing.T) {
	paths.SetRoot(t.TempDir())

	var armHits atomic.Int32
	armSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		armHits.Add(1)
		w.Header().Set("Content-Type", "application/json")
		if r.URL.Path == "/themoviedb" && r.URL.Query().Get("id") == "62715" {
			_ = json.NewEncoder(w).Encode([]map[string]any{{"myanimelist": 30694}})
			return
		}
		http.NotFound(w, r)
	}))
	defer armSrv.Close()

	// TheIntroDB 返回偏移 22s 的美版数据
	tidbSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_ = json.NewEncoder(w).Encode(map[string]any{
			"intro":   []map[string]any{{"start_ms": 0, "end_ms": 86000}},
			"credits": []map[string]any{{"start_ms": 1295000, "end_ms": 1354000}},
		})
	}))
	defer tidbSrv.Close()

	// AniSkip 返回精确日版数据（且把 mixed-op 放前面检验 op 优先）
	aniSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_ = json.NewEncoder(w).Encode(map[string]any{
			"found": true,
			"results": []map[string]any{
				{"skipType": "mixed-op", "interval": map[string]float64{"startTime": 30.0, "endTime": 120.0}},
				{"skipType": "op", "interval": map[string]float64{"startTime": 3.4, "endTime": 93.4}},
				{"skipType": "ed", "interval": map[string]float64{"startTime": 1317.6, "endTime": 1375.6}},
			},
		})
	}))
	defer aniSrv.Close()

	emptySrv := httptest.NewServer(http.NotFoundHandler())
	defer emptySrv.Close()

	restoreEp := SetEndpointsForTest(emptySrv.URL, tidbSrv.URL, aniSrv.URL)
	defer restoreEp()
	restoreARM := SetARMBaseForTest(armSrv.URL)
	defer restoreARM()

	// 动漫：必须优先选 AniSkip 的纯 op/ed，而不是被 TheIntroDB 截胡
	animeRes := Lookup(context.Background(), Meta{
		TMDb:        "62715",
		Season:      1,
		Episode:     1,
		AbsEpisode:  1,
		PreferAnime: true,
		RuntimeSecs: 1402,
	})
	if animeRes == nil || animeRes.From != "AniSkip" {
		t.Fatalf("anime should prefer AniSkip, got %+v", animeRes)
	}
	if animeRes.Intro == nil || animeRes.Intro.Start != 3.4 || animeRes.Outro == nil || animeRes.Outro.Start != 1317.6 {
		t.Fatalf("expected AniSkip pure op/ed (3.4 / 1317.6), got intro=%+v outro=%+v", animeRes.Intro, animeRes.Outro)
	}

	// 真人剧：走 TheIntroDB，不应触碰 ARM
	hitsBeforeLive := armHits.Load()
	liveRes := Lookup(context.Background(), Meta{
		TMDb:        "93405",
		Season:      2,
		Episode:     1,
		AbsEpisode:  1,
		PreferAnime: false,
		RuntimeSecs: 3600,
	})
	if liveRes == nil || liveRes.From != "TheIntroDB" {
		t.Fatalf("live-action should use TheIntroDB, got %+v", liveRes)
	}
	if armHits.Load() != hitsBeforeLive {
		t.Fatalf("live-action should not query ARM, got %d -> %d", hitsBeforeLive, armHits.Load())
	}
}
