package quark

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"testing"

	"linplayer/core/paths"
	"linplayer/core/source"
)

func TestNormalizeAndMergeCookie(t *testing.T) {
	got := NormalizeCookie("Cookie: __pus=abc;\n __uid=123; __pus=xyz")
	if got != "__pus=xyz; __uid=123" {
		t.Fatalf("NormalizeCookie = %q", got)
	}
	merged, changed := mergeCookieHeader(got, []*http.Cookie{
		{Name: "__puus", Value: "fresh_token"},
		{Name: "__uid", Value: "123"},
	})
	if !changed || merged != "__pus=xyz; __uid=123; __puus=fresh_token" {
		t.Fatalf("mergeCookieHeader = (%q, %v)", merged, changed)
	}
}

func TestListDirNaturalSortAndCookieRotation(t *testing.T) {
	var seenUA, seenReferer string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		seenUA = r.Header.Get("User-Agent")
		seenReferer = r.Header.Get("Referer")
		http.SetCookie(w, &http.Cookie{Name: "__puus", Value: "rotated_999"})
		_ = json.NewEncoder(w).Encode(map[string]any{
			"status": 200, "code": 0,
			"data": map[string]any{
				"list": []map[string]any{
					{"fid": "v10", "file_name": "P10 完结.mp4", "file": true, "size": 1000, "format_type": "video/mp4"},
					{"fid": "v2", "file_name": "P2 进阶.mp4", "file": true, "size": 800, "format_type": "video/mp4"},
					{"fid": "d1", "file_name": "B站合集", "dir": true},
					{"fid": "v1", "file_name": "P1 开篇.mp4", "file": true, "size": 500, "format_type": "video/mp4"},
				},
			},
			"metadata": map[string]any{"_total": 4},
		})
	}))
	defer srv.Close()

	b := newWithBases(srv.URL, srv.URL, srv.URL)
	ck := "__pus=old"
	s := &source.Server{ID: "Quark", Token: &ck}
	entries, err := b.ListDir(context.Background(), srv.Client(), s, "")
	if err != nil {
		t.Fatalf("ListDir failed: %v", err)
	}
	if seenUA != DefaultUA || seenReferer != defaultReferer {
		t.Fatalf("headers mismatch: ua=%q referer=%q", seenUA, seenReferer)
	}
	wantNames := []string{"B站合集", "P1 开篇.mp4", "P2 进阶.mp4", "P10 完结.mp4"}
	if len(entries) != len(wantNames) {
		t.Fatalf("entries len = %d", len(entries))
	}
	for i, w := range wantNames {
		if entries[i].Name != w {
			t.Fatalf("entry[%d] = %q, want %q", i, entries[i].Name, w)
		}
	}
	if !entries[0].IsDir || !entries[1].IsVideo {
		t.Fatalf("entry flags wrong: dir=%v video=%v", entries[0].IsDir, entries[1].IsVideo)
	}
	rot := b.TakeRotatedCredentials("Quark")
	if !strings.Contains(rot["cookie"], "__puus=rotated_999") {
		t.Fatalf("expected rotated __puus, got %v", rot)
	}
}

func TestResolvePlayDualStreamFallbackAndSiblingSub(t *testing.T) {
	paths.SetRoot(t.TempDir())
	blockDirect := false
	var srvURL string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/file/sort":
			_ = json.NewEncoder(w).Encode(map[string]any{
				"status": 200, "code": 0,
				"data": map[string]any{
					"list": []map[string]any{
						{"fid": "vid1", "pdir_fid": "dirA", "file_name": "ep01.mp4", "file": true, "size": 50000, "format_type": "video/mp4"},
						{"fid": "sub1", "pdir_fid": "dirA", "file_name": "ep01.zh.ass", "file": true, "size": 120},
					},
				},
			})
		case "/file/download":
			var req struct {
				Fids []string `json:"fids"`
			}
			_ = json.NewDecoder(r.Body).Decode(&req)
			if len(req.Fids) == 1 && req.Fids[0] == "sub1" {
				_ = json.NewEncoder(w).Encode(map[string]any{
					"status": 200, "code": 0,
					"data": []map[string]any{{"fid": "sub1", "download_url": srvURL + "/sub/ep01.ass"}},
				})
				return
			}
			if blockDirect {
				_ = json.NewEncoder(w).Encode(map[string]any{
					"status": 400, "code": 23018, "message": "download file size limit",
				})
				return
			}
			_ = json.NewEncoder(w).Encode(map[string]any{
				"status": 200, "code": 0,
				"data": []map[string]any{{"fid": "vid1", "download_url": srvURL + "/dl/ep01.mp4"}},
			})
		case "/file/v2/play":
			_ = json.NewEncoder(w).Encode(map[string]any{
				"status": 200, "code": 0,
				"data": map[string]any{
					"video_list": []map[string]any{
						{"resolution": "super", "video_info": map[string]any{"url": srvURL + "/hls/1080p.m3u8", "width": 1920, "height": 1080}},
						{"resolution": "4k", "video_info": map[string]any{"url": srvURL + "/hls/4k.m3u8", "width": 3840, "height": 2160}},
					},
				},
			})
		case "/sub/ep01.ass":
			_, _ = w.Write([]byte("[Script Info]\nTitle: test\n"))
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()
	srvURL = srv.URL

	b := newWithBases(srv.URL, srv.URL, srv.URL)
	ck := "__pus=ok; __puus=ok2"
	s := &source.Server{ID: "Quark", Token: &ck}

	entries, err := b.ListDir(context.Background(), srv.Client(), s, "dirA")
	if err != nil {
		t.Fatal(err)
	}
	var vid source.Entry
	for _, e := range entries {
		if e.ID == "vid1" {
			vid = e
		}
	}

	// 1. 默认优先原画直链，且返回全部清晰度 + 同目录字幕落盘
	rp, err := b.ResolvePlay(context.Background(), srv.Client(), s, &vid, "")
	if err != nil {
		t.Fatalf("ResolvePlay original failed: %v", err)
	}
	if rp.URL != srvURL+"/dl/ep01.mp4" || rp.SelectedQualityID == nil || *rp.SelectedQualityID != QualityOriginal {
		t.Fatalf("unexpected original resolved: %+v", rp)
	}
	if len(rp.Qualities) != 3 {
		t.Fatalf("expected 3 qualities (original+4k+super), got %d: %+v", len(rp.Qualities), rp.Qualities)
	}
	if len(rp.Subtitles) != 1 {
		t.Fatalf("expected 1 sibling subtitle, got %d", len(rp.Subtitles))
	}
	if _, err := os.Stat(rp.Subtitles[0].URL); err != nil {
		t.Fatalf("cached subtitle file missing: %v", err)
	}

	// 2. 显式切到云端 1080P 转码流
	rpTr, err := b.ResolvePlay(context.Background(), srv.Client(), s, &vid, "transcode:super")
	if err != nil {
		t.Fatalf("ResolvePlay transcode failed: %v", err)
	}
	if rpTr.URL != srvURL+"/hls/1080p.m3u8" || rpTr.SelectedQualityID == nil || *rpTr.SelectedQualityID != "transcode:super" {
		t.Fatalf("unexpected transcode resolved: %+v", rpTr)
	}

	// 3. 原画直链触发 23018 时自动回落最高清晰度转码流 (4k)
	blockDirect = true
	rpFb, err := b.ResolvePlay(context.Background(), srv.Client(), s, &vid, "original")
	if err != nil {
		t.Fatalf("ResolvePlay fallback failed: %v", err)
	}
	if rpFb.URL != srvURL+"/hls/4k.m3u8" || rpFb.SelectedQualityID == nil || *rpFb.SelectedQualityID != "transcode:4k" {
		t.Fatalf("expected 4k fallback, got: %+v", rpFb)
	}
}

func TestQRLoginFlow(t *testing.T) {
	step := 0
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/cas/ajax/getTokenForQrcodeLogin":
			_ = json.NewEncoder(w).Encode(map[string]any{
				"status": 2000000,
				"data":   map[string]any{"members": map[string]any{"token": "qr_tok_123"}},
			})
		case "/cas/ajax/getServiceTicketByQrcodeToken":
			step++
			if step == 1 {
				_ = json.NewEncoder(w).Encode(map[string]any{"status": 50004001, "message": "waiting"})
				return
			}
			_ = json.NewEncoder(w).Encode(map[string]any{
				"status": 2000000,
				"data":   map[string]any{"members": map[string]any{"service_ticket": "st_xyz"}},
			})
		case "/account/info":
			http.SetCookie(w, &http.Cookie{Name: "__pus", Value: "pus_val"})
			_ = json.NewEncoder(w).Encode(map[string]any{
				"success": true,
				"data":    map[string]any{"nickname": "Asuka"},
			})
		case "/config":
			http.SetCookie(w, &http.Cookie{Name: "__puus", Value: "puus_val"})
			_ = json.NewEncoder(w).Encode(map[string]any{"status": 200, "code": 0})
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()

	b := newWithBases(srv.URL, srv.URL, srv.URL)
	sess, err := b.QRStart(context.Background(), srv.Client())
	if err != nil {
		t.Fatalf("QRStart failed: %v", err)
	}
	if sess.Token != "qr_tok_123" || !strings.Contains(sess.QRURL, "qr_tok_123") {
		t.Fatalf("unexpected QRSession: %+v", sess)
	}
	pngRaw, err := base64.StdEncoding.DecodeString(sess.QRPNGBase64)
	if err != nil || len(pngRaw) < 32 || string(pngRaw[:4]) != "\x89PNG" {
		t.Fatalf("invalid QR PNG base64: err=%v len=%d", err, len(pngRaw))
	}

	p1, err := b.QRPoll(context.Background(), srv.Client(), sess.Token, sess.RequestID)
	if err != nil || p1.State != "waiting" {
		t.Fatalf("expected waiting, got %+v err=%v", p1, err)
	}
	p2, err := b.QRPoll(context.Background(), srv.Client(), sess.Token, sess.RequestID)
	if err != nil || p2.State != "confirmed" {
		t.Fatalf("expected confirmed, got %+v err=%v", p2, err)
	}
	if p2.Nickname != "Asuka" || !strings.Contains(p2.Cookie, "__pus=pus_val") || !strings.Contains(p2.Cookie, "__puus=puus_val") {
		t.Fatalf("unexpected confirmed result: nickname=%q cookie=%q", p2.Nickname, p2.Cookie)
	}
}

func TestReloginOverridesStaleCookieAndConcurrentRotateMerges(t *testing.T) {
	var lastListCookie string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/file/sort":
			lastListCookie = r.Header.Get("Cookie")
			if strings.Contains(lastListCookie, "old_pus") {
				http.SetCookie(w, &http.Cookie{Name: "__puus", Value: "rotated_old"})
			}
			_ = json.NewEncoder(w).Encode(map[string]any{
				"status": 200, "code": 0,
				"data": map[string]any{"list": []any{}},
			})
		case "/file/download":
			http.SetCookie(w, &http.Cookie{Name: "dl_k", Value: "from_dl"})
			_ = json.NewEncoder(w).Encode(map[string]any{
				"status": 200, "code": 0,
				"data": []any{map[string]any{"fid": "f1", "download_url": "https://cdn.example/f1.mp4"}},
			})
		case "/file/v2/play":
			http.SetCookie(w, &http.Cookie{Name: "tr_k", Value: "from_tr"})
			_ = json.NewEncoder(w).Encode(map[string]any{
				"status": 200, "code": 0,
				"data": map[string]any{"video_list": []any{
					map[string]any{"resolution": "high", "video_info": map[string]any{"url": "https://cdn.example/f1.m3u8"}},
				}},
			})
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()

	b := newWithBases(srv.URL, srv.URL, srv.URL)
	oldTok := "__pus=old_pus"
	sOld := &source.Server{ID: "Quark", Token: &oldTok}
	if _, err := b.ListDir(context.Background(), srv.Client(), sOld, ""); err != nil {
		t.Fatalf("first ListDir failed: %v", err)
	}
	if !strings.Contains(b.cookieOf(sOld), "__puus=rotated_old") {
		t.Fatalf("expected rotated old cookie cached, got %q", b.cookieOf(sOld))
	}

	// 1) 同一 serverID 重新登录换入新 Cookie：必须立刻覆写旧缓存而不是死咬旧 Cookie
	newTok := "__pus=fresh_pus"
	sNew := &source.Server{ID: "Quark", Token: &newTok}
	if _, err := b.ListDir(context.Background(), srv.Client(), sNew, ""); err != nil {
		t.Fatalf("relogin ListDir failed: %v", err)
	}
	if !strings.Contains(lastListCookie, "__pus=fresh_pus") || strings.Contains(lastListCookie, "old_pus") {
		t.Fatalf("relogin sent stale cookie: %q", lastListCookie)
	}

	// 2) ResolvePlay 并发拉取直链与转码列表分别下发不同 Set-Cookie：两者必须全部保留
	rp, err := b.ResolvePlay(context.Background(), srv.Client(), sNew, &source.Entry{ID: "f1", Name: "v.mp4"}, "")
	if err != nil {
		t.Fatalf("ResolvePlay failed: %v", err)
	}
	gotCK := rp.HTTPHeaders["Cookie"]
	if !strings.Contains(gotCK, "dl_k=from_dl") || !strings.Contains(gotCK, "tr_k=from_tr") {
		t.Fatalf("concurrent cookie rotation lost update: %q", gotCK)
	}
	rot := b.TakeRotatedCredentials("Quark")["cookie"]
	if !strings.Contains(rot, "dl_k=from_dl") || !strings.Contains(rot, "tr_k=from_tr") {
		t.Fatalf("rotated credentials lost update: %q", rot)
	}
}
