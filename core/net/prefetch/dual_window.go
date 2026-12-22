package prefetch

import (
	"context"
	"fmt"
	"io"
	"net"
	"net/http"
	"strings"
	"sync"
)

const (
	// 坏交织专用多窗口内存流缓存:
	// 4 个固定窗口 × 3 MiB = 12 MiB 上限(零落盘)。
	// 用 4 个窗口而不是 2 个,可同时容纳视频 + 音频 + 字幕/探测流而不互相驱逐;
	// 每个窗口只起 1 个常驻 worker 协程,彻底杜绝高频 seek 下的 goroutine / dial 爆炸。
	dualWindowCount     = 4
	dualWindowCap       = 3 * 1024 * 1024
	dualWindowKeepBack  = 512 * 1024
	dualWindowRebaseGap = 512 * 1024
	dualWindowCompactAt = 512 * 1024
	// 显式小范围有界 Range(<= 256 KiB)仍走精确 serveDirect。
	dualWindowMinRange int64 = 256 * 1024
	// 单次请求最多允许窗口重基 2 次,超过直接回落 serveDirect 防活锁互踢。
	dualWindowMaxRebase = 2
)

type streamWindow struct {
	mu       sync.Mutex
	cond     *sync.Cond
	origin   *origin
	id       int
	active   bool
	base     int64 // buf[0] 对应的文件偏移
	buf      []byte
	readPos  int64 // 最近消费到的位置
	lastUsed uint64

	// activeReaders 防止正在传输的窗口被新请求误踢造成乒乓驱逐。
	activeReaders int

	gen           uint64
	fetching      bool
	hasPending    bool
	pendingStart  int64
	workerRunning bool
	eof           bool
	err           error
	cancel        context.CancelFunc
	closed        bool
}

type dualWindow struct {
	mu      sync.Mutex
	tick    uint64
	windows [dualWindowCount]*streamWindow
}

func newDualWindow(o *origin) *dualWindow {
	dw := &dualWindow{}
	for i := range dw.windows {
		w := &streamWindow{origin: o, id: i}
		w.cond = sync.NewCond(&w.mu)
		dw.windows[i] = w
	}
	return dw
}

func (o *origin) getDual() *dualWindow {
	o.dualMu.Lock()
	defer o.dualMu.Unlock()
	if o.dual == nil {
		o.dual = newDualWindow(o)
	}
	return o.dual
}

func (o *origin) closeDual() {
	o.dualMu.Lock()
	dw := o.dual
	o.dual = nil
	o.dualMu.Unlock()
	if dw == nil {
		return
	}
	for _, w := range dw.windows {
		w.close()
	}
}

func (w *streamWindow) close() {
	w.mu.Lock()
	w.closed = true
	w.gen++
	w.hasPending = false
	cancel := w.cancel
	w.cancel = nil
	w.buf = nil
	w.active = false
	w.fetching = false
	w.cond.Broadcast()
	w.mu.Unlock()
	if cancel != nil {
		cancel()
	}
}

func (w *streamWindow) coversLocked(pos int64) bool {
	if !w.active {
		return false
	}
	end := w.base + int64(len(w.buf))
	if pos >= w.base && pos < end {
		return true
	}
	if (w.fetching || w.hasPending) && pos >= w.base && pos <= end+dualWindowRebaseGap {
		return true
	}
	return false
}

// pickOrStart 选择命中 pos 的窗口,否则优先淘汰空闲(activeReaders==0)的 LRU 窗口并复用其单 worker。
// 返回时已为调用方递增该窗口的 activeReaders,调用方用完必须调用 releaseReader()。
func (dw *dualWindow) pickOrStart(pos int64) *streamWindow {
	dw.mu.Lock()
	dw.tick++
	nowTick := dw.tick

	var best *streamWindow
	var bestDist int64

	var lru *streamWindow
	var lruActive bool
	var lruReaders int
	var lruLastUsed uint64

	for _, w := range dw.windows {
		w.mu.Lock()
		if w.closed {
			w.mu.Unlock()
			continue
		}
		if w.coversLocked(pos) {
			end := w.base + int64(len(w.buf))
			dist := int64(0)
			if pos > end {
				dist = pos - end
			}
			if best == nil || dist < bestDist {
				best = w
				bestDist = dist
			}
		}
		betterVictim := false
		if lru == nil {
			betterVictim = true
		} else if w.activeReaders == 0 && lruReaders > 0 {
			betterVictim = true
		} else if (w.activeReaders == 0) == (lruReaders == 0) {
			if !w.active && lruActive {
				betterVictim = true
			} else if w.active == lruActive && w.lastUsed < lruLastUsed {
				betterVictim = true
			}
		}
		if betterVictim {
			lru = w
			lruActive = w.active
			lruReaders = w.activeReaders
			lruLastUsed = w.lastUsed
		}
		w.mu.Unlock()
	}

	if best != nil {
		best.mu.Lock()
		best.lastUsed = nowTick
		best.activeReaders++
		if pos > best.readPos {
			best.readPos = pos
		}
		best.cond.Broadcast()
		best.mu.Unlock()
		dw.mu.Unlock()
		return best
	}

	// 若全部 4 个窗口都有活跃读者正在写 socket,直接返回 nil 让上层走 serveDirect,避免互踢活锁。
	if lru == nil || lruReaders > 0 {
		dw.mu.Unlock()
		return nil
	}
	if !lru.scheduleRebase(pos, nowTick) {
		dw.mu.Unlock()
		return nil
	}
	dw.mu.Unlock()
	return lru
}

func (w *streamWindow) releaseReader() {
	w.mu.Lock()
	if w.activeReaders > 0 {
		w.activeReaders--
	}
	w.mu.Unlock()
}

// scheduleRebase 复用本窗口唯一常驻 worker 切到新起点 pos,绝不重复起新协程。
// 成功返回时已递增 activeReaders。
func (w *streamWindow) scheduleRebase(pos int64, tick uint64) bool {
	w.mu.Lock()
	if w.closed {
		w.mu.Unlock()
		return false
	}
	oldCancel := w.cancel
	w.cancel = nil
	w.gen++
	w.active = true
	w.activeReaders++
	w.base = pos
	w.readPos = pos
	w.lastUsed = tick
	w.buf = w.buf[:0]
	if cap(w.buf) < dualWindowCap {
		w.buf = make([]byte, 0, dualWindowCap)
	}
	w.eof = false
	w.err = nil
	w.fetching = true
	w.hasPending = true
	w.pendingStart = pos
	spawn := !w.workerRunning
	if spawn {
		w.workerRunning = true
	}
	w.cond.Broadcast()
	w.mu.Unlock()

	if oldCancel != nil {
		oldCancel()
	}
	if spawn {
		go w.workerLoop()
	}
	return true
}

func (w *streamWindow) compactLocked() {
	if len(w.buf) == 0 {
		return
	}
	keepFrom := w.readPos - dualWindowKeepBack
	if keepFrom <= w.base {
		return
	}
	drop := keepFrom - w.base
	if drop > int64(len(w.buf)) {
		drop = int64(len(w.buf))
	}
	if drop < dualWindowCompactAt && len(w.buf) < dualWindowCap {
		return
	}
	rem := copy(w.buf, w.buf[drop:])
	w.buf = w.buf[:rem]
	w.base += drop
}

// workerLoop 每个窗口生命周期内最多运行 1 个协程,循环消费最新的 pendingStart。
func (w *streamWindow) workerLoop() {
	o := w.origin
	for {
		w.mu.Lock()
		for !w.closed && !o.over() && !w.hasPending {
			// 无待办任务即退出,下次 rebase 再起;同时仍保证单窗口并发 worker 数恒 <= 1。
			w.workerRunning = false
			w.mu.Unlock()
			return
		}
		if w.closed || o.over() {
			w.workerRunning = false
			w.fetching = false
			w.cond.Broadcast()
			w.mu.Unlock()
			return
		}
		start := w.pendingStart
		gen := w.gen
		w.hasPending = false
		ctx, cancel := context.WithCancel(context.Background())
		w.cancel = cancel
		w.mu.Unlock()

		w.runFetch(ctx, gen, start)
		cancel()

		w.mu.Lock()
		if w.gen == gen {
			w.fetching = false
			w.cancel = nil
			w.cond.Broadcast()
		}
		w.mu.Unlock()
	}
}

func (w *streamWindow) runFetch(ctx context.Context, gen uint64, start int64) {
	o := w.origin
	var resp *http.Response
	var lastErr error
	for attempt := 0; attempt < 2; attempt++ {
		if ctx.Err() != nil || o.over() {
			return
		}
		w.mu.Lock()
		stale := w.gen != gen || w.closed
		w.mu.Unlock()
		if stale {
			return
		}
		u, usedResolved := o.upstreamURL()
		reqCtx, slot := withTTLSlot(ctx)
		req, err := http.NewRequestWithContext(reqCtx, http.MethodGet, u, nil)
		if err != nil {
			lastErr = err
			break
		}
		req.Header.Set("Range", fmt.Sprintf("bytes=%d-%d", start, o.totalSize-1))
		req.Header.Set("User-Agent", o.ua)

		r, err := o.client.Do(req)
		if err != nil {
			lastErr = err
			if attempt == 0 && ctx.Err() == nil && !o.over() {
				if usedResolved {
					o.dropResolved()
				}
				continue
			}
			break
		}
		if r.StatusCode == http.StatusPartialContent || (r.StatusCode >= 200 && r.StatusCode < 300) {
			o.noteResolved(u, r.Request.URL.String(), slot.ttl())
			resp = r
			break
		}
		_, _ = io.Copy(io.Discard, r.Body)
		_ = r.Body.Close()
		lastErr = fmt.Errorf("上游双窗口状态异常: %d", r.StatusCode)
		if attempt == 0 && ctx.Err() == nil && !o.over() {
			if usedResolved {
				o.dropResolved()
			} else {
				o.refreshUpstream(ctx)
			}
			continue
		}
		break
	}
	if resp == nil {
		w.mu.Lock()
		if w.gen == gen && ctx.Err() == nil {
			w.err = lastErr
			w.cond.Broadcast()
		}
		w.mu.Unlock()
		return
	}
	defer resp.Body.Close()

	tmp := make([]byte, 64*1024)
	for {
		w.mu.Lock()
		for w.gen == gen && !w.closed && ctx.Err() == nil && !o.over() {
			w.compactLocked()
			if len(w.buf) < dualWindowCap {
				break
			}
			w.cond.Wait()
		}
		if w.gen != gen || w.closed || ctx.Err() != nil || o.over() {
			w.mu.Unlock()
			return
		}
		space := dualWindowCap - len(w.buf)
		w.mu.Unlock()

		toRead := len(tmp)
		if space < toRead {
			toRead = space
		}
		n, err := resp.Body.Read(tmp[:toRead])
		if n > 0 {
			w.mu.Lock()
			if w.gen == gen && !w.closed {
				w.compactLocked()
				if len(w.buf)+n > dualWindowCap {
					if drop := len(w.buf) + n - dualWindowCap; drop > 0 && drop <= len(w.buf) {
						rem := copy(w.buf, w.buf[drop:])
						w.buf = w.buf[:rem]
						w.base += int64(drop)
					}
				}
				w.buf = append(w.buf, tmp[:n]...)
				w.cond.Broadcast()
			}
			w.mu.Unlock()
		}
		if err == io.EOF {
			w.mu.Lock()
			if w.gen == gen {
				w.eof = true
				w.cond.Broadcast()
			}
			w.mu.Unlock()
			return
		}
		if err != nil {
			w.mu.Lock()
			if w.gen == gen && ctx.Err() == nil {
				w.err = err
				w.cond.Broadcast()
			}
			w.mu.Unlock()
			return
		}
	}
}

// readFrom 从窗口读 [pos, end] 中的可用连续字节到 dst。
func (w *streamWindow) readFrom(pos int64, dst []byte) (n int, needRebase bool, err error) {
	w.mu.Lock()
	defer w.mu.Unlock()
	for {
		if w.closed || w.origin.over() {
			return 0, false, io.EOF
		}
		end := w.base + int64(len(w.buf))
		if !w.active || pos < w.base || (!(w.fetching || w.hasPending) && pos >= end) || ((w.fetching || w.hasPending) && pos > end+dualWindowRebaseGap) {
			if w.err != nil && pos >= end {
				return 0, false, w.err
			}
			if w.eof && pos >= end {
				return 0, false, io.EOF
			}
			return 0, true, nil
		}
		if pos < end {
			off := int(pos - w.base)
			avail := len(w.buf) - off
			if avail > len(dst) {
				avail = len(dst)
			}
			n = copy(dst, w.buf[off:off+avail])
			nextPos := pos + int64(n)
			if nextPos > w.readPos {
				w.readPos = nextPos
			}
			w.cond.Broadcast()
			return n, false, nil
		}
		if w.err != nil {
			return 0, false, w.err
		}
		if w.eof {
			return 0, false, io.EOF
		}
		if pos > w.readPos {
			w.readPos = pos
		}
		w.cond.Broadcast()
		w.cond.Wait()
	}
}

// serveDualWindow 用 4 窗口固定 worker 内存预读服务 bad-interleave 的 Range 请求。
// 若窗口全忙或多次被重基,直接回落 serveDirect,绝不活锁互踢或泄漏协程。
func (o *origin) serveDualWindow(conn *net.TCPConn, start, end int64) error {
	dw := o.getDual()
	tmp := make([]byte, 64*1024)
	pos := start
	wroteHeader := false
	rebases := 0

	for pos <= end {
		if o.over() {
			return nil
		}
		w := dw.pickOrStart(pos)
		if w == nil {
			if !wroteHeader {
				return o.serveDirect(conn, pos, end, true)
			}
			return nil
		}
		want := len(tmp)
		if rem := end - pos + 1; rem < int64(want) {
			want = int(rem)
		}
		n, needRebase, err := w.readFrom(pos, tmp[:want])
		w.releaseReader()
		if needRebase {
			rebases++
			if rebases > dualWindowMaxRebase {
				if !wroteHeader {
					return o.serveDirect(conn, pos, end, true)
				}
				return nil
			}
			continue
		}
		if err != nil {
			return err
		}
		if n == 0 {
			continue
		}
		if !wroteHeader {
			var head strings.Builder
			head.WriteString("HTTP/1.1 206 Partial Content\r\n")
			fmt.Fprintf(&head, "Content-Range: bytes %d-%d/%d\r\n", start, end, o.totalSize)
			head.WriteString("Accept-Ranges: bytes\r\n")
			head.WriteString("Connection: close\r\n")
			fmt.Fprintf(&head, "Content-Type: %s\r\n", o.contentType)
			fmt.Fprintf(&head, "Content-Length: %d\r\n\r\n", end-start+1)
			if _, err := conn.Write([]byte(head.String())); err != nil {
				return err
			}
			wroteHeader = true
		}
		if _, err := conn.Write(tmp[:n]); err != nil {
			// 客户端主动断连(ffmpeg 切去读另一条音/视频轨):保留窗口后台缓冲热态。
			return nil
		}
		pos += int64(n)
		rebases = 0
	}
	return nil
}
