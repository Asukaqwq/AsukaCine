package prefetch

import (
	"bytes"
	"context"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"
)

func TestStartWithHeadersPropagatesHeadersAcrossRedirectsAndResign(t *testing.T) {
	payload := bytes.Repeat([]byte("QUARK-STREAM-0123456789ABCDEF"), 20000) // ~580 KB
	var resignCount atomic.Int32
	var expired atomic.Bool

	var srvURL string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Referer") != "https://pan.quark.cn/" || r.Header.Get("User-Agent") != "QuarkTestUA/1.0" {
			http.Error(w, "bad referer/ua", http.StatusForbidden)
			return
		}
		if r.URL.Path == "/v1" {
			if r.Header.Get("Cookie") != "__pus=v1" {
				http.Error(w, "bad v1 cookie", http.StatusForbidden)
				return
			}
			if expired.Load() {
				http.Error(w, "link expired", http.StatusForbidden)
				return
			}
			http.Redirect(w, r, srvURL+"/cdn", http.StatusFound)
			return
		}
		if r.URL.Path == "/v2" {
			if r.Header.Get("Cookie") != "__pus=v2" {
				http.Error(w, "bad v2 cookie", http.StatusForbidden)
				return
			}
			http.Redirect(w, r, srvURL+"/cdn2", http.StatusFound)
			return
		}
		if r.URL.Path == "/cdn" && r.Header.Get("Cookie") != "__pus=v1" {
			http.Error(w, "redirect lost cookie", http.StatusForbidden)
			return
		}
		if r.URL.Path == "/cdn2" && r.Header.Get("Cookie") != "__pus=v2" {
			http.Error(w, "redirect2 lost cookie", http.StatusForbidden)
			return
		}
		var start, end int
		end = len(payload) - 1
		if rng := r.Header.Get("Range"); rng != "" {
			_, _ = fmt.Sscanf(rng, "bytes=%d-%d", &start, &end)
			if end >= len(payload) || end < start {
				end = len(payload) - 1
			}
		}
		w.Header().Set("Content-Type", "video/mp4")
		w.Header().Set("Content-Range", fmt.Sprintf("bytes %d-%d/%d", start, end, len(payload)))
		w.WriteHeader(http.StatusPartialContent)
		_, _ = w.Write(payload[start : end+1])
	}))
	defer srv.Close()
	srvURL = srv.URL

	h, err := StartWithHeaders(
		context.Background(),
		srvURL+"/v1",
		3,
		64*1024*1024,
		"QuarkTestUA/1.0",
		map[string]string{
			"Cookie":  "__pus=v1",
			"Referer": "https://pan.quark.cn/",
		},
		func(ctx context.Context) (string, map[string]string) {
			resignCount.Add(1)
			return srvURL + "/v2", map[string]string{
				"Cookie":  "__pus=v2",
				"Referer": "https://pan.quark.cn/",
			}
		},
	)
	if err != nil {
		t.Fatalf("StartWithHeaders failed: %v", err)
	}
	defer h.Close()

	// 读取全部内容，验证带 Cookie 跨 302 重定向正常工作
	resp, err := http.Get(h.URL)
	if err != nil {
		t.Fatalf("GET proxy failed: %v", err)
	}
	got, err := io.ReadAll(resp.Body)
	resp.Body.Close()
	if err != nil {
		t.Fatalf("read proxy body failed: %v", err)
	}
	if !bytes.Equal(got, payload) {
		t.Fatalf("proxy body mismatch: got %d want %d", len(got), len(payload))
	}

	// 触发重签并验证新 URL + 新 Cookie 被更新到 origin
	expired.Store(true)
	h.origin.refreshUpstream(context.Background())
	if resignCount.Load() != 1 {
		t.Fatalf("resignCount = %d, want 1", resignCount.Load())
	}
	h.origin.upMu.Lock()
	gotURL := h.origin.url
	gotCookie := h.origin.headers["Cookie"]
	h.origin.upMu.Unlock()
	if gotURL != srvURL+"/v2" || gotCookie != "__pus=v2" {
		t.Fatalf("after resign: url=%q cookie=%q", gotURL, gotCookie)
	}
}

func TestRefreshUpstreamCanceledCtxDoesNotDisableResign(t *testing.T) {
	calls := atomic.Int32{}
	o := &origin{
		url:    "http://127.0.0.1/v1",
		stopCh: make(chan struct{}),
		onInvalidHeaders: func(ctx context.Context) (string, map[string]string) {
			calls.Add(1)
			if ctx.Err() != nil {
				return "", nil
			}
			return "http://127.0.0.1/v2", map[string]string{"Cookie": "k=2"}
		},
	}

	canceledCtx, cancel := context.WithCancel(context.Background())
	cancel()
	o.refreshUpstream(canceledCtx)

	o.upMu.Lock()
	disabled := o.resignDisabled
	o.upMu.Unlock()
	if disabled {
		t.Fatalf("canceled ctx must not permanently disable resign")
	}

	o.refreshUpstream(context.Background())
	o.upMu.Lock()
	gotURL := o.url
	gotCK := o.headers["Cookie"]
	o.upMu.Unlock()
	if gotURL != "http://127.0.0.1/v2" || gotCK != "k=2" {
		t.Fatalf("subsequent resign failed: url=%q cookie=%q calls=%d", gotURL, gotCK, calls.Load())
	}
}
