package prefetch

import (
	"bytes"
	"context"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"runtime"
	"strconv"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

func TestDualWindowPingPongOpenEndedRanges(t *testing.T) {
	const total int64 = 512 * 1024 * 1024 // 512 MiB 虚拟坏交织 MP4
	var upstreamReqs atomic.Int64

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		upstreamReqs.Add(1)
		start, end := int64(0), total-1
		if s, e, ok := parseRange(r.Header.Get("Range")); ok {
			start = s
			if e >= 0 && e < end {
				end = e
			}
		}
		if r.Method == http.MethodHead {
			w.Header().Set("Accept-Ranges", "bytes")
			w.Header().Set("Content-Type", "video/mp4")
			w.Header().Set("Content-Length", strconv.FormatInt(total, 10))
			w.WriteHeader(http.StatusOK)
			return
		}
		w.Header().Set("Accept-Ranges", "bytes")
		w.Header().Set("Content-Type", "video/mp4")
		w.Header().Set("Content-Range", fmt.Sprintf("bytes %d-%d/%d", start, end, total))
		w.Header().Set("Content-Length", strconv.FormatInt(end-start+1, 10))
		w.WriteHeader(http.StatusPartialContent)

		// 最多按 64 KiB 切片流式写入,客户端断开或超过 16 MiB 即停止。
		buf := make([]byte, 64*1024)
		pos := start
		limit := start + 16*1024*1024
		if limit > end+1 {
			limit = end + 1
		}
		for pos < limit {
			n := len(buf)
			if rem := limit - pos; rem < int64(n) {
				n = int(rem)
			}
			copy(buf[:n], bodyAt(pos, n))
			if _, err := w.Write(buf[:n]); err != nil {
				return
			}
			if f, ok := w.(http.Flusher); ok {
				f.Flush()
			}
			pos += int64(n)
		}
	}))
	defer srv.Close()

	h, err := StartPassthrough(context.Background(), srv.URL+"/juq-sim.mp4", 64*1024*1024, nil)
	if err != nil {
		t.Fatalf("StartPassthrough failed: %v", err)
	}
	defer h.Close()

	client := &http.Client{Timeout: 5 * time.Second}
	readOpenEnded := func(start int64, want int) []byte {
		req, _ := http.NewRequest(http.MethodGet, h.URL, nil)
		req.Header.Set("Range", fmt.Sprintf("bytes=%d-", start))
		resp, err := client.Do(req)
		if err != nil {
			t.Fatalf("GET range %d- failed: %v", start, err)
		}
		defer resp.Body.Close()
		b := make([]byte, want)
		if _, err := io.ReadFull(resp.Body, b); err != nil {
			t.Fatalf("read %d bytes at %d failed: %v", want, start, err)
		}
		return b
	}

	// 先触发 bad-interleave 检测(3s 内 >= 6 次 >= 32 MiB 跳变)
	const vidBase int64 = 16 * 1024 * 1024
	const audBase int64 = 400 * 1024 * 1024
	for i := 0; i < 4; i++ {
		if got := readOpenEnded(vidBase+int64(i)*16384, 16384); !bytes.Equal(got, bodyAt(vidBase+int64(i)*16384, 16384)) {
			t.Fatalf("warmup vid mismatch at %d", i)
		}
		if got := readOpenEnded(audBase+int64(i)*16384, 16384); !bytes.Equal(got, bodyAt(audBase+int64(i)*16384, 16384)) {
			t.Fatalf("warmup aud mismatch at %d", i)
		}
	}
	if !h.origin.directBypass.Load() {
		t.Fatal("expected directBypass to be enabled")
	}

	// 稳定期模拟连续 60 轮(120 次)音视频乒乓跳读,每次读 16 KiB 后立刻断连。
	// 若走双窗口内存流预读,上游新增请求应仅 <= 4 次(理论上就是 2 条长连接)!
	reqsBefore := upstreamReqs.Load()
	for i := 4; i < 64; i++ {
		vOff := vidBase + int64(i)*16384
		aOff := audBase + int64(i)*16384
		if got := readOpenEnded(vOff, 16384); !bytes.Equal(got, bodyAt(vOff, 16384)) {
			t.Fatalf("vid mismatch at step %d", i)
		}
		if got := readOpenEnded(aOff, 16384); !bytes.Equal(got, bodyAt(aOff, 16384)) {
			t.Fatalf("aud mismatch at step %d", i)
		}
	}
	reqsDelta := upstreamReqs.Load() - reqsBefore
	t.Logf("120 ping-pong reads triggered only %d upstream HTTP requests", reqsDelta)
	if reqsDelta > 4 {
		t.Fatalf("expected dual-window to reuse <= 4 upstream streams across 120 ping-pong reads, got %d", reqsDelta)
	}
}

func TestDualWindowMultiRegionThrashNoGoroutineExplosion(t *testing.T) {
	const total int64 = 1024 * 1024 * 1024 // 1 GiB
	var upstreamReqs atomic.Int64

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		upstreamReqs.Add(1)
		start, end := int64(0), total-1
		if s, e, ok := parseRange(r.Header.Get("Range")); ok {
			start = s
			if e >= 0 && e < end {
				end = e
			}
		}
		if r.Method == http.MethodHead {
			w.Header().Set("Accept-Ranges", "bytes")
			w.Header().Set("Content-Type", "video/mp4")
			w.Header().Set("Content-Length", strconv.FormatInt(total, 10))
			w.WriteHeader(http.StatusOK)
			return
		}
		// 模拟极影视轻微 TTFB,放大并发重基压力
		time.Sleep(5 * time.Millisecond)
		w.Header().Set("Accept-Ranges", "bytes")
		w.Header().Set("Content-Type", "video/mp4")
		w.Header().Set("Content-Range", fmt.Sprintf("bytes %d-%d/%d", start, end, total))
		w.Header().Set("Content-Length", strconv.FormatInt(end-start+1, 10))
		w.WriteHeader(http.StatusPartialContent)
		buf := make([]byte, 64*1024)
		for pos := start; pos <= end && pos-start < 2*1024*1024; pos += int64(len(buf)) {
			n := len(buf)
			if end-pos+1 < int64(n) {
				n = int(end - pos + 1)
			}
			copy(buf[:n], bodyAt(pos, n))
			if _, err := w.Write(buf[:n]); err != nil {
				return
			}
		}
	}))
	defer srv.Close()

	h, err := StartPassthrough(context.Background(), srv.URL+"/thrash.mp4", 64*1024*1024, nil)
	if err != nil {
		t.Fatalf("StartPassthrough failed: %v", err)
	}
	defer h.Close()

	baseG := runtime.NumGoroutine()
	var peakG atomic.Int64
	stop := make(chan struct{})
	var wg sync.WaitGroup
	// 6 个远距区域并发高频跳读(超过 4 个窗口),验证绝不出现协程/拨号爆炸。
	for i := 0; i < 6; i++ {
		wg.Add(1)
		go func(id int) {
			defer wg.Done()
			cl := &http.Client{Timeout: 3 * time.Second}
			for step := 0; step < 30; step++ {
				select {
				case <-stop:
					return
				default:
				}
				off := int64(id)*120*1024*1024 + int64(step)*8192
				if step%5 == 0 {
					off += 60 * 1024 * 1024
				}
				rq, _ := http.NewRequest(http.MethodGet, h.URL, nil)
				rq.Header.Set("Range", fmt.Sprintf("bytes=%d-", off))
				rs, err := cl.Do(rq)
				if err == nil {
					buf := make([]byte, 8192)
					_, _ = io.ReadFull(rs.Body, buf)
					rs.Body.Close()
				}
				cur := int64(runtime.NumGoroutine())
				for {
					prev := peakG.Load()
					if cur <= prev || peakG.CompareAndSwap(prev, cur) {
						break
					}
				}
			}
		}(i)
	}
	wg.Wait()
	close(stop)
	h.Close()
	time.Sleep(150 * time.Millisecond)
	afterDelta := runtime.NumGoroutine() - baseG
	delta := int(peakG.Load()) - baseG
	t.Logf("6-region thrash: peak goroutine delta=%d afterCloseDelta=%d upstreamReqs=%d", delta, afterDelta, upstreamReqs.Load())
	// 6 路并发客户端 + httptest 服务端 + MaxConnsPerHost=14 峰值必然在 ~100 左右(对比修复前的 29,000 协程爆炸)
	if delta > 200 {
		t.Fatalf("goroutine explosion detected: peak delta=%d", delta)
	}
	if afterDelta > 15 {
		t.Fatalf("goroutine leak detected after Close(): afterCloseDelta=%d", afterDelta)
	}
}
