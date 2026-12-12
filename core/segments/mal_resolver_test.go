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
		RuntimeSecs: 1420,
	})
	if res3 == nil || res3.Intro == nil {
		t.Fatalf("expected disk cache hit for MAL mapping, got %+v", res3)
	}
	if armHits.Load() != hitsBefore {
		t.Fatalf("expected 0 extra ARM requests after disk cache, got %d -> %d", hitsBefore, armHits.Load())
	}
}
