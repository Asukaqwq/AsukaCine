package prefetch

import (
	"bytes"
	"context"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"strconv"
	"sync"
	"testing"
	"time"
)

func TestNoteRangeJumpThresholds(t *testing.T) {
	o := &origin{}
	t0 := time.Now()

	// 普通起播: 头 -> 尾 -> 续播点(2 次大跳)不触发旁路
	if o.noteRangeJump(0, t0) {
		t.Fatal("initial request must not bypass")
	}
	if o.noteRangeJump(500<<20, t0.Add(50*time.Millisecond)) {
		t.Fatal("single jump must not bypass")
	}
	if o.noteRangeJump(100<<20, t0.Add(100*time.Millisecond)) {
		t.Fatal("two jumps must not bypass")
	}

	// 小跨度(< 32MiB)不计数
	for i := 0; i < 10; i++ {
		if o.noteRangeJump(int64(100+i)<<20, t0.Add(time.Duration(200+i*10)*time.Millisecond)) {
			t.Fatal("small jumps must not trigger bypass")
		}
	}

	// 超过窗口后计数应重置
	t1 := t0.Add(thrashWindow + time.Second)
	for i := 0; i < thrashThreshold; i++ {
		pos := int64(0)
		if i%2 == 1 {
			pos = 64 << 20
		}
		if o.noteRangeJump(pos, t1.Add(time.Duration(i*50)*time.Millisecond)) {
			t.Fatalf("jump #%d after window reset should not bypass yet", i)
		}
	}
	// 第 thrashThreshold 次跳变(共 6 次 >= 32MiB 跳变)应触发直透
	if !o.noteRangeJump(0, t1.Add(500*time.Millisecond)) {
		t.Fatal("expected directBypass after thrashThreshold large jumps")
	}
	if !o.directBypass.Load() {
		t.Fatal("directBypass atomic flag must be set")
	}
}

func TestBadInterleaveTriggersDirectBypass(t *testing.T) {
	const total int64 = 256 * 1024 * 1024 // 256 MiB 虚拟流
	var mu sync.Mutex
	var gotRanges []string

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		rng := r.Header.Get("Range")
		mu.Lock()
		gotRanges = append(gotRanges, rng)
		mu.Unlock()
		start, end := int64(0), total-1
		if s, e, ok := parseRange(rng); ok {
			start = s
			if e >= 0 && e < end {
				end = e
			}
		}
		n := end - start + 1
		if n > 1<<20 {
			// 只给请求方要的字节(避免测试中生成 256MiB 内存);这里配合客户端发有界 Range
			n = 1 << 20
		}
		w.Header().Set("Content-Type", "video/mp4")
		w.Header().Set("Content-Range", fmt.Sprintf("bytes %d-%d/%d", start, start+n-1, total))
		w.Header().Set("Content-Length", strconv.FormatInt(n, 10))
		w.WriteHeader(http.StatusPartialContent)
		_, _ = w.Write(bodyAt(start, int(n)))
	}))
	defer srv.Close()

	h, err := StartPassthrough(context.Background(), srv.URL+"/bad.mp4", 64*1024*1024, nil)
	if err != nil {
		t.Fatalf("StartPassthrough failed: %v", err)
	}
	defer h.Close()

	client := &http.Client{Timeout: 5 * time.Second}
	readRange := func(start, length int64) []byte {
		req, _ := http.NewRequest(http.MethodGet, h.URL, nil)
		req.Header.Set("Range", fmt.Sprintf("bytes=%d-%d", start, start+length-1))
		resp, err := client.Do(req)
		if err != nil {
			t.Fatalf("GET range %d+%d failed: %v", start, length, err)
		}
		defer resp.Body.Close()
		b, err := io.ReadAll(resp.Body)
		if err != nil {
			t.Fatalf("read range %d+%d failed: %v", start, length, err)
		}
		return b
	}

	// 连续模拟音视频错位乒乓跳读(±128 MiB, 每次只读 4KB)
	offsets := []int64{
		16 << 20, 144 << 20,
		16<<20 + 4096, 144<<20 + 4096,
		16<<20 + 8192, 144<<20 + 8192,
		16<<20 + 12288,
	}
	for _, off := range offsets {
		got := readRange(off, 4096)
		if !bytes.Equal(got, bodyAt(off, 4096)) {
			t.Fatalf("bytes mismatch at offset %d", off)
		}
	}
	if !h.origin.directBypass.Load() {
		t.Fatal("expected proxy to switch to directBypass on ping-pong seeks")
	}

	// 触发旁路后,上游应收到精确的 4096 字节 Range(而不是被放大成 4MB 分块)
	mu.Lock()
	last := gotRanges[len(gotRanges)-1]
	mu.Unlock()
	wantLast := fmt.Sprintf("bytes=%d-%d", offsets[len(offsets)-1], offsets[len(offsets)-1]+4095)
	if last != wantLast {
		t.Fatalf("after bypass, expected exact upstream Range %q, got %q", wantLast, last)
	}
}
