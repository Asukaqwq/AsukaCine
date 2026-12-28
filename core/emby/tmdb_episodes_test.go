package emby

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"

	"linplayer/core/config"
	"linplayer/core/paths"
	"linplayer/core/secrets"
)

func TestIsPlaceholderEpisodeName(t *testing.T) {
	cases := []struct {
		in   string
		want bool
	}{
		{"", true},
		{"126", true},
		{"040", true},
		{"126.mp4", true},
		{"S01E126", true},
		{"Episode 12", true},
		{"第 126 集", true},
		{"第12话", true},
		{"01 - 01", true},
		{"迷你悟饭", false},
		{"找不到气的人造人", false},
		{"Dragon Ball", false},
	}
	for _, tc := range cases {
		if got := isPlaceholderEpisodeName(tc.in); got != tc.want {
			t.Errorf("isPlaceholderEpisodeName(%q) = %v, want %v", tc.in, got, tc.want)
		}
	}
}

func TestMapToTMDBSeasonEpisode_AbsoluteFallback(t *testing.T) {
	meta := &tmdbSeriesMeta{
		TMDBID: "12971",
		Seasons: []tmdbSeasonSummary{
			{SeasonNumber: 1, EpisodeCount: 39},
			{SeasonNumber: 2, EpisodeCount: 35},
			{SeasonNumber: 3, EpisodeCount: 33},
			{SeasonNumber: 4, EpisodeCount: 32},
		},
	}
	// S1E39 仍在第 1 季内
	if ts, te, ok := mapToTMDBSeasonEpisode(meta, 1, 39); !ok || ts != 1 || te != 39 {
		t.Fatalf("S1E39 => (%d,%d,%v), want (1,39,true)", ts, te, ok)
	}
	// S1E40 越出第 1 季（39 集）→ 自动映射到 S2E1
	if ts, te, ok := mapToTMDBSeasonEpisode(meta, 1, 40); !ok || ts != 2 || te != 1 {
		t.Fatalf("S1E40 => (%d,%d,%v), want (2,1,true)", ts, te, ok)
	}
	// S1E126: 39 + 35 + 33 = 107 → 第 4 季第 19 集
	if ts, te, ok := mapToTMDBSeasonEpisode(meta, 1, 126); !ok || ts != 4 || te != 19 {
		t.Fatalf("S1E126 => (%d,%d,%v), want (4,19,true)", ts, te, ok)
	}
	// S2E10 正常分季直接命中
	if ts, te, ok := mapToTMDBSeasonEpisode(meta, 2, 10); !ok || ts != 2 || te != 10 {
		t.Fatalf("S2E10 => (%d,%d,%v), want (2,10,true)", ts, te, ok)
	}
}

func TestSeasonEpisodes_EmbyPriorityAndTMDBFallback(t *testing.T) {
	paths.SetRoot(t.TempDir())
	resetTMDBEpisodeCacheForTest()
	secrets.SetRuntimeAPIKeys("test-tmdb-key", "")
	defer secrets.SetRuntimeAPIKeys("", "")

	var tmdbHits atomic.Int32
	tmdbSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		tmdbHits.Add(1)
		w.Header().Set("Content-Type", "application/json")
		switch r.URL.Path {
		case "/tv/12971":
			_ = json.NewEncoder(w).Encode(map[string]any{
				"seasons": []map[string]any{
					{"season_number": 0, "episode_count": 5},
					{"season_number": 1, "episode_count": 39},
					{"season_number": 2, "episode_count": 35},
					{"season_number": 3, "episode_count": 33},
					{"season_number": 4, "episode_count": 32},
				},
			})
		case "/tv/12971/season/4":
			_ = json.NewEncoder(w).Encode(map[string]any{
				"episodes": []map[string]any{
					{
						"episode_number": 19,
						"name":           "人造人登场！找不到气的敌人",
						"overview":       "人造人19号与20号在南都大肆破坏，悟空一行人赶到现场却完全感应不到他们的气。",
						"still_path":     "/dbz_s4e19_still.jpg",
					},
				},
			})
		default:
			http.NotFound(w, r)
		}
	}))
	defer tmdbSrv.Close()

	oldBase := tmdbAPIBase
	tmdbAPIBase = tmdbSrv.URL
	defer func() { tmdbAPIBase = oldBase }()

	embySrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		switch r.URL.Path {
		case "/Users/u1/Items/series-1":
			_ = json.NewEncoder(w).Encode(map[string]any{
				"Id":          "series-1",
				"Name":        "龙珠Z",
				"Type":        "Series",
				"ProviderIds": map[string]string{"Tmdb": "12971"},
			})
		case "/Shows/series-1/Episodes":
			_ = json.NewEncoder(w).Encode(map[string]any{
				"TotalRecordCount": 2,
				"Items": []map[string]any{
					{
						"Id":                "ep-1",
						"Name":              "极空间自有集名",
						"Type":              "Episode",
						"SeriesId":          "series-1",
						"ParentIndexNumber": 1,
						"IndexNumber":       1,
						"Overview":          "极空间已经刮好的本集简介",
					},
					{
						"Id":                "ep-126",
						"Name":              "126",
						"Type":              "Episode",
						"SeriesId":          "series-1",
						"ParentIndexNumber": 1,
						"IndexNumber":       126,
						"Overview":          "",
					},
				},
			})
		case "/Users/u1/Items/ep-126":
			_ = json.NewEncoder(w).Encode(map[string]any{
				"Id":                "ep-126",
				"Name":              "126.mp4",
				"Type":              "Episode",
				"SeriesId":          "series-1",
				"ParentIndexNumber": 1,
				"IndexNumber":       126,
				"Overview":          "",
			})
		default:
			http.NotFound(w, r)
		}
	}))
	defer embySrv.Close()

	client := NewClient("LinPlayer/test")
	sess := &Session{Server: embySrv.URL, Token: "tok", UserID: "u1", DeviceID: "d1"}

	page, err := client.SeasonEpisodes(context.Background(), sess, "series-1", 0, 50)
	if err != nil {
		t.Fatalf("SeasonEpisodes failed: %v", err)
	}
	if len(page.Items) != 2 {
		t.Fatalf("got %d items, want 2", len(page.Items))
	}

	// 第 1 集：极空间已有集名和简介，必须完全保留，不触发覆盖且不覆盖 PosterURL
	if page.Items[0].Name != "极空间自有集名" || page.Items[0].Overview != "极空间已经刮好的本集简介" || page.Items[0].PosterURL != "" {
		t.Fatalf("ep1 should preserve server metadata: got name=%q overview=%q poster=%q", page.Items[0].Name, page.Items[0].Overview, page.Items[0].PosterURL)
	}
	// 第 126 集：极空间只有占位名 "126" 且无简介，应由 TMDB S4E19 兜底补齐集名、简介与专属剧照
	if page.Items[1].Name != "人造人登场！找不到气的敌人" {
		t.Fatalf("ep126 name = %q, want TMDB title", page.Items[1].Name)
	}
	if page.Items[1].Overview == "" {
		t.Fatalf("ep126 overview should be filled by TMDB")
	}
	wantStill := "https://image.tmdb.org/t/p/w500/dbz_s4e19_still.jpg"
	if page.Items[1].PosterURL != wantStill {
		t.Fatalf("ep126 poster_url = %q, want %q", page.Items[1].PosterURL, wantStill)
	}

	// 单集详情页（手机端和桌面端点进单集）也应命中磁盘/内存缓存直接补齐，不再多打 TMDB
	hitsBeforeDetail := tmdbHits.Load()
	det, err := client.Detail(context.Background(), sess, "ep-126", false)
	if err != nil {
		t.Fatalf("Detail(ep-126) failed: %v", err)
	}
	if det.Name != "人造人登场！找不到气的敌人" || det.Overview == "" || det.PosterURL != wantStill {
		t.Fatalf("single episode detail not enriched: name=%q overview=%q poster=%q", det.Name, det.Overview, det.PosterURL)
	}
	if tmdbHits.Load() != hitsBeforeDetail {
		t.Fatalf("expected cache hit with 0 extra TMDB calls, got %d -> %d", hitsBeforeDetail, tmdbHits.Load())
	}

	// 清空内存缓存后验证磁盘缓存命中（依然 0 次 TMDB 网络请求）
	resetTMDBEpisodeCacheForTest()
	det2, err := client.Detail(context.Background(), sess, "ep-126", false)
	if err != nil {
		t.Fatalf("Detail(ep-126) disk cache failed: %v", err)
	}
	if det2.Name != "人造人登场！找不到气的敌人" || det2.Overview == "" {
		t.Fatalf("disk cache enrichment failed: name=%q overview=%q", det2.Name, det2.Overview)
	}
	if tmdbHits.Load() != hitsBeforeDetail {
		t.Fatalf("expected disk cache hit with 0 extra TMDB calls, got %d -> %d", hitsBeforeDetail, tmdbHits.Load())
	}
}

func TestSeasonEpisodes_DisallowedServerSkipsTMDB(t *testing.T) {
	resetTMDBEpisodeCacheForTest()
	origBase := tmdbAPIBase
	defer func() { tmdbAPIBase = origBase }()
	secrets.SetRuntimeAPIKeys("test-tmdb-key", "")
	defer secrets.SetRuntimeAPIKeys("", "")

	paths.SetRoot(t.TempDir())
	cfg, err := config.Load()
	if err != nil {
		t.Fatalf("config.Load failed: %v", err)
	}
	p := cfg.PrefsOf()
	p.APIScopeMode = "selected"
	p.APIAllowedServers = []string{"https://only-allowed-nas.local"}
	if err := cfg.SetPrefs(p); err != nil {
		t.Fatalf("SetPrefs failed: %v", err)
	}
	if err := cfg.Save(); err != nil {
		t.Fatalf("cfg.Save failed: %v", err)
	}
	t.Cleanup(func() {
		paths.SetRoot(t.TempDir())
		_, _ = config.Load()
	})

	var tmdbHits atomic.Int32
	tmdbSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		tmdbHits.Add(1)
		http.NotFound(w, r)
	}))
	defer tmdbSrv.Close()
	tmdbAPIBase = tmdbSrv.URL

	embySrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		switch r.URL.Path {
		case "/Users/u1/Items/series-1":
			_ = json.NewEncoder(w).Encode(map[string]any{"Id": "series-1", "ProviderIds": map[string]string{"Tmdb": "12971"}})
		case "/Users/u1/Items":
			_ = json.NewEncoder(w).Encode(map[string]any{
				"TotalRecordCount": 1,
				"Items": []map[string]any{
					{"Id": "ep-1", "Name": "1", "Type": "Episode", "SeriesId": "series-1", "ParentIndexNumber": 1, "IndexNumber": 1, "Overview": ""},
				},
			})
		default:
			http.NotFound(w, r)
		}
	}))
	defer embySrv.Close()

	client := NewClient("LinPlayer/test")
	sess := &Session{Server: embySrv.URL, Token: "tok", UserID: "u1", DeviceID: "d1"}
	if _, err := client.SeasonEpisodes(context.Background(), sess, "series-1", 0, 20); err != nil {
		t.Fatalf("SeasonEpisodes failed: %v", err)
	}
	if tmdbHits.Load() != 0 {
		t.Fatalf("disallowed server should make 0 TMDB calls, got %d", tmdbHits.Load())
	}
}
