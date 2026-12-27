package localserve

import (
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"testing"

	"linplayer/core/imgcache"
	"linplayer/core/paths"
)

// tinyPNG 合法的 1×1 PNG 字节，用于校验 isLikelyImage 与缓存路径。
var tinyPNG = []byte{
	0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A,
	0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
	0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01,
	0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
	0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41,
	0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
	0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
	0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
	0x42, 0x60, 0x82,
}

// tinyJPEG 合法的最小 JPEG 头部字节，用于区分主图与兜底图来源。
var tinyJPEG = append([]byte{0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 'J', 'F', 'I', 'F', 0x00, 0x01, 0x01}, make([]byte, 24)...)

func getProxied(t *testing.T, srv *Server, rawSrc string) (*http.Response, []byte) {
	t.Helper()
	req, err := http.NewRequest(http.MethodGet, srv.BaseURL()+"/img?src="+url.QueryEscape(rawSrc)+"&h=180", nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set("X-LP-Token", srv.Token)
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	b, _ := io.ReadAll(resp.Body)
	resp.Body.Close()
	return resp, b
}

func TestActorAvatar_PrimaryFirstAndFallbackOn404OrMissingTag(t *testing.T) {
	embyHits := 0
	embySrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		embyHits++
		switch r.URL.Path {
		case "/Items/tmdb-ok/Images/Primary":
			w.Header().Set("Content-Type", "image/jpeg")
			_, _ = w.Write(tinyJPEG)
		case "/Items/zspace-404/Images/Primary":
			http.NotFound(w, r)
		case "/Items/zspace-json/Images/Primary":
			// 模拟极影视偶尔 200 但返回非图片 JSON
			w.Header().Set("Content-Type", "application/json")
			_, _ = w.Write([]byte(`{"code":404,"msg":"no image"}`))
		default:
			http.NotFound(w, r)
		}
	}))
	defer embySrv.Close()

	nasHits := 0
	nasSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		nasHits++
		switch r.URL.Path {
		case "/index.json":
			w.Header().Set("Content-Type", "application/json")
			_ = json.NewEncoder(w).Encode(map[string]string{
				"楪カレン": "SSIS-001/.actors/楪カレン.jpg",
			})
		case "/SSIS-001/.actors/楪カレン.jpg", "/橘メアリー.jpg":
			w.Header().Set("Content-Type", "image/png")
			_, _ = w.Write(tinyPNG)
		default:
			http.NotFound(w, r)
		}
	}))
	defer nasSrv.Close()

	srv, err := Start()
	if err != nil {
		t.Fatal(err)
	}
	defer srv.Close()
	srv.MinFetchInterval = 0
	srv.Allow(embySrv.URL, http.Header{"X-Emby-Token": {"tok"}})
	srv.SetActorAvatarSource(nasSrv.URL)

	// 1) Emby 主图存在 → 优先返回 Emby 主图，不打 NAS
	src1 := BuildActorAvatarURL("楪カレン", embySrv.URL+"/Items/tmdb-ok/Images/Primary?quality=90&tag=t1")
	resp, b := getProxied(t, srv, src1)
	if resp.StatusCode != 200 || len(b) < 4 || b[0] != 0xFF || b[1] != 0xD8 {
		t.Fatalf("expected Emby primary JPEG, got status=%d len=%d", resp.StatusCode, len(b))
	}
	if nasHits != 0 {
		t.Fatalf("expected 0 NAS hits when Emby primary succeeded, got %d", nasHits)
	}

	// 2) Emby 主图返回 404 → 自动按 index.json 兜底返回 NAS 头像
	src2 := BuildActorAvatarURL("楪カレン", embySrv.URL+"/Items/zspace-404/Images/Primary?quality=90&tag=bad")
	resp, b = getProxied(t, srv, src2)
	if resp.StatusCode != 200 || len(b) < 4 || b[0] != 0x89 || b[1] != 0x50 {
		t.Fatalf("expected NAS PNG fallback on 404, got status=%d len=%d", resp.StatusCode, len(b))
	}

	// 3) Emby 返回 200 + 非图片 JSON → 识别非图片并自动兜底 NAS 直拼文件名（橘メアリー.jpg）
	src3 := BuildActorAvatarURL("橘メアリー", embySrv.URL+"/Items/zspace-json/Images/Primary?quality=90&tag=bad2")
	resp, b = getProxied(t, srv, src3)
	if resp.StatusCode != 200 || len(b) < 4 || b[0] != 0x89 || b[1] != 0x50 {
		t.Fatalf("expected NAS PNG fallback on non-image 200, got status=%d len=%d", resp.StatusCode, len(b))
	}

	// 4) 无 PrimaryImageTag（primary 为空）→ 直接命中缓存/NAS，不再打 Emby
	beforeEmby := embyHits
	src4 := BuildActorAvatarURL("楪カレン", "")
	resp, b = getProxied(t, srv, src4)
	if resp.StatusCode != 200 || resp.Header.Get("X-LP-Cache") != "hit" {
		t.Fatalf("expected cached fallback hit, got status=%d cache=%q", resp.StatusCode, resp.Header.Get("X-LP-Cache"))
	}
	if embyHits != beforeEmby {
		t.Fatalf("expected 0 extra Emby hits when primary is empty, got +%d", embyHits-beforeEmby)
	}
}

func TestActorAvatar_LocalDotActorsDirectory(t *testing.T) {
	tmp := t.TempDir()
	actorsDir := filepath.Join(tmp, "SNOS-334", ".actors")
	if err := os.MkdirAll(actorsDir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(actorsDir, "瀬戸環奈.jpg"), tinyPNG, 0o644); err != nil {
		t.Fatal(err)
	}
	// 同目录 poster.jpg 不应被误当演员头像
	if err := os.WriteFile(filepath.Join(tmp, "SNOS-334", "poster.jpg"), tinyJPEG, 0o644); err != nil {
		t.Fatal(err)
	}

	srv, err := Start()
	if err != nil {
		t.Fatal(err)
	}
	defer srv.Close()
	srv.SetActorAvatarSource(tmp)

	resp, b := getProxied(t, srv, BuildActorAvatarURL("瀬戸環奈", ""))
	if resp.StatusCode != 200 || len(b) != len(tinyPNG) {
		t.Fatalf("expected local .actors PNG, got status=%d len=%d", resp.StatusCode, len(b))
	}

	respPoster, _ := getProxied(t, srv, BuildActorAvatarURL("poster", ""))
	if respPoster.StatusCode != 404 {
		t.Fatalf("expected poster.jpg outside .actors to be ignored (404), got %d", respPoster.StatusCode)
	}
}

func TestActorAvatar_MultiSourceFailoverCooldownAndSharedCache(t *testing.T) {
	// 1) 验证多源解析（逗号/中文逗号/分号/换行 + 去重保序）
	parsed := ParseActorSources(" http://192.168.1.10:8099 ， http://100.64.0.1:8099\nhttp://192.168.1.10:8099 ; Z:\\Link\\JAV ")
	if len(parsed) != 3 || parsed[0] != "http://192.168.1.10:8099" || parsed[1] != "http://100.64.0.1:8099" || parsed[2] != `Z:\Link\JAV` {
		t.Fatalf("unexpected ParseActorSources result: %#v", parsed)
	}

	// 2) 模拟“在家局域网源”当前不可达（已关闭监听端口），“外网 Tailscale 源”正常返回头像
	deadSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {}))
	deadURL := deadSrv.URL
	deadSrv.Close() // 立刻拒绝连接，模拟出门在外局域网源不可达

	tailscaleHits := 0
	tailscaleSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		tailscaleHits++
		switch r.URL.Path {
		case "/index.json":
			w.Header().Set("Content-Type", "application/json")
			_ = json.NewEncoder(w).Encode(map[string]string{
				"多源测试演员A": "多源测试演员A.jpg",
				"多源测试演员B": "多源测试演员B.jpg",
			})
		case "/多源测试演员A.jpg", "/多源测试演员B.jpg":
			w.Header().Set("Content-Type", "image/png")
			_, _ = w.Write(tinyPNG)
		default:
			http.NotFound(w, r)
		}
	}))
	defer tailscaleSrv.Close()

	srv, err := Start()
	if err != nil {
		t.Fatal(err)
	}
	defer srv.Close()
	srv.MinFetchInterval = 0
	srv.SetActorAvatarSource(deadURL + " , " + tailscaleSrv.URL)

	// 首次请求：局域网源连接失败 → 立刻记入 60s 冷却并无缝切到 Tailscale 源
	respA, bA := getProxied(t, srv, BuildActorAvatarURL("多源测试演员A", ""))
	if respA.StatusCode != 200 || len(bA) != len(tinyPNG) {
		t.Fatalf("expected failover to Tailscale for actor A, got status=%d len=%d", respA.StatusCode, len(bA))
	}
	if !srv.isActorSourceDown(deadURL) {
		t.Fatalf("expected dead LAN source to be marked in cooldown")
	}

	// 第二个演员：直接跳过冷却中的局域网源，0 延迟命中 Tailscale
	respB, bB := getProxied(t, srv, BuildActorAvatarURL("多源测试演员B", ""))
	if respB.StatusCode != 200 || len(bB) != len(tinyPNG) {
		t.Fatalf("expected direct hit on Tailscale for actor B, got status=%d len=%d", respB.StatusCode, len(bB))
	}

	// 切换配置（例如改端口或只保留单源）后，已落盘的跨线路统一缓存键依然 100% 命中，零回源
	beforeHits := tailscaleHits
	srv.SetActorAvatarSource(tailscaleSrv.URL)
	respCached, _ := getProxied(t, srv, BuildActorAvatarURL("多源测试演员A", ""))
	if respCached.StatusCode != 200 || respCached.Header.Get("X-LP-Cache") != "hit" {
		t.Fatalf("expected cross-line shared cache hit after changing source list, got status=%d cache=%q",
			respCached.StatusCode, respCached.Header.Get("X-LP-Cache"))
	}
	if tailscaleHits != beforeHits {
		t.Fatalf("expected 0 extra hits on shared cache hit, got +%d", tailscaleHits-beforeHits)
	}
}

func TestActorAvatar_TransientErrorsDoNotPoisonCache(t *testing.T) {
	paths.SetRoot(t.TempDir())
	imgcache.Clear()

	var primaryStatus int = http.StatusTooManyRequests
	primarySrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch primaryStatus {
		case http.StatusTooManyRequests:
			w.Header().Set("Retry-After", "5")
			w.WriteHeader(http.StatusTooManyRequests)
		case http.StatusOK:
			w.Header().Set("Content-Type", "application/json")
			_, _ = w.Write([]byte(`{"error":"not an image"}`))
		}
	}))
	defer primarySrv.Close()

	fbSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusServiceUnavailable)
	}))
	defer fbSrv.Close()

	srv, err := Start()
	if err != nil {
		t.Fatal(err)
	}
	defer srv.Close()
	srv.MinFetchInterval = 0
	srv.Allow(primarySrv.URL, http.Header{"X-Emby-Token": {"tok"}})
	srv.SetActorAvatarSource(fbSrv.URL)

	// 1) 主图返回 429：触发同源冷却，不写 primaryNeg；fallback 返回 503：不写 5 分钟 fallbackNeg
	u1 := BuildActorAvatarURL("瞬态测试演员1", primarySrv.URL+"/Items/p1/Images/Primary?tag=t1")
	resp1, _ := getProxied(t, srv, u1)
	if resp1.StatusCode != http.StatusNotFound {
		t.Fatalf("expected 404 when both fail, got %d", resp1.StatusCode)
	}
	if srv.cooldownRemaining(primarySrv.URL) <= 0 {
		t.Fatalf("expected 429 to set origin cooldown")
	}
	if srv.isActorNeg(true, primarySrv.URL+"/Items/p1/Images/Primary?tag=t1") {
		t.Fatalf("429 should not poison primary negative cache")
	}
	if srv.isActorNeg(false, actorFallbackCacheKey("瞬态测试演员1")) {
		t.Fatalf("503 should not poison fallback negative cache")
	}

	// 2) 主图返回 200+JSON 非图片体：绝不写入 imgcache
	srv.paceMu.Lock()
	delete(srv.cooldown, primarySrv.URL)
	srv.paceMu.Unlock()
	primaryStatus = http.StatusOK
	jsonURL := primarySrv.URL + "/Items/p2/Images/Primary?tag=t2"
	_, _ = getProxied(t, srv, BuildActorAvatarURL("瞬态测试演员2", jsonURL))
	if got := imgcache.Get2L(jsonURL); got != nil {
		t.Fatalf("non-image 200 response must not be cached in imgcache, got %d bytes", len(got))
	}
}
