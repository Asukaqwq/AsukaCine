package hlsproxy

import (
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
)

func TestHLSProxy_TLS重定向与fMP4分片透传(t *testing.T) {
	var (
		mu       sync.Mutex
		gotHdrs  []http.Header
		gotPaths []string
	)
	record := func(r *http.Request) {
		mu.Lock()
		defer mu.Unlock()
		gotPaths = append(gotPaths, r.URL.Path)
		gotHdrs = append(gotHdrs, r.Header.Clone())
	}

	const initPayload = "FTYP-INIT-SEGMENT-0123456789"
	const segPayload = "MOOF-MDAT-SEGMENT-ABCDEFGHIJKLMNOPQRSTUVWXYZ"
	const keyPayload = "0123456789abcdef"

	var srv *httptest.Server
	srv = httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		record(r)
		switch r.URL.Path {
		case "/entry/master.m3u8":
			// 模拟 CDN 302 跳转至不同目录，验证相对路径按最终 URL 解析
			http.Redirect(w, r, "/cdn/v2/master.m3u8?auth=ok", http.StatusFound)
		case "/cdn/v2/master.m3u8":
			w.Header().Set("Content-Type", "application/vnd.apple.mpegurl")
			fmt.Fprint(w, "#EXTM3U\r\n"+
				"#EXT-X-STREAM-INF:BANDWIDTH=4000000\r\n"+
				"sub/media?tok=1\r\n")
		case "/cdn/v2/sub/media":
			// 无 .m3u8 后缀的子播放列表，靠 #EXT-X-STREAM-INF 与 Content-Type 识别
			w.Header().Set("Content-Type", "application/vnd.apple.mpegurl")
			fmt.Fprint(w, "#EXTM3U\n"+
				"#EXT-X-TARGETDURATION:6\n"+
				`#EXT-X-KEY:METHOD=AES-128,URI="/keys/k1.key"`+"\n"+
				`#EXT-X-MAP:URI="init.mp4",BYTERANGE="10@0"`+"\n"+
				"#EXTINF:6.0,\n"+
				srv.URL+"/cdn/v2/sub/seg001.m4s?sign=abc\n"+
				"#EXT-X-ENDLIST\n")
		case "/keys/k1.key":
			w.Header().Set("Content-Type", "application/octet-stream")
			_, _ = io.WriteString(w, keyPayload)
		case "/cdn/v2/sub/init.mp4":
			w.Header().Set("Content-Type", "video/mp4")
			if r.Header.Get("Range") == "bytes=0-9" {
				w.Header().Set("Content-Range", fmt.Sprintf("bytes 0-9/%d", len(initPayload)))
				w.WriteHeader(http.StatusPartialContent)
				_, _ = io.WriteString(w, initPayload[:10])
				return
			}
			_, _ = io.WriteString(w, initPayload)
		case "/cdn/v2/sub/seg001.m4s":
			if r.URL.RawQuery != "sign=abc" {
				http.Error(w, "missing query", http.StatusForbidden)
				return
			}
			w.Header().Set("Content-Type", "video/iso.segment")
			_, _ = io.WriteString(w, segPayload)
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()

	headers := map[string]string{
		"Cookie":  "__puus=testcookie",
		"Referer": "https://pan.quark.cn/",
		"Origin":  "https://pan.quark.cn",
	}
	h, err := startWithTransport(srv.URL+"/entry/master.m3u8", "QuarkTestUA/1.0", headers, srv.Client().Transport)
	if err != nil {
		t.Fatalf("启动 HLS 代理失败: %v", err)
	}
	defer h.Close()

	if !strings.HasPrefix(h.URL, "http://127.0.0.1:") || !strings.HasSuffix(h.URL, ".m3u8") {
		t.Fatalf("本地播放地址形态异常: %s", h.URL)
	}

	// 1. 拉主播放列表
	resp, err := http.Get(h.URL)
	if err != nil {
		t.Fatalf("请求本地 master 失败: %v", err)
	}
	masterBody, _ := io.ReadAll(resp.Body)
	resp.Body.Close()
	if resp.StatusCode != 200 {
		t.Fatalf("master 状态码 %d: %s", resp.StatusCode, string(masterBody))
	}
	if strings.Contains(string(masterBody), "sub/media") {
		t.Fatalf("master 中子列表路径未被重写:\n%s", string(masterBody))
	}

	// 提取重写后的子列表路径
	var subPath string
	for _, ln := range strings.Split(string(masterBody), "\n") {
		ln = strings.TrimSpace(ln)
		if ln != "" && !strings.HasPrefix(ln, "#") {
			subPath = ln
		}
	}
	if !strings.HasPrefix(subPath, "/"+h.token+"/m/") {
		t.Fatalf("子播放列表应重写到 /<token>/m/，实得 %q", subPath)
	}

	// 2. 拉子播放列表
	baseLocal := "http://" + h.ln.Addr().String()
	resp, err = http.Get(baseLocal + subPath)
	if err != nil {
		t.Fatalf("请求子播放列表失败: %v", err)
	}
	mediaBodyBytes, _ := io.ReadAll(resp.Body)
	resp.Body.Close()
	mediaBody := string(mediaBodyBytes)
	if strings.Contains(mediaBody, srv.URL) || strings.Contains(mediaBody, "/keys/k1.key") || strings.Contains(mediaBody, `"init.mp4"`) {
		t.Fatalf("子列表内 URI 未全部重写:\n%s", mediaBody)
	}
	if !strings.Contains(mediaBody, `BYTERANGE="10@0"`) {
		t.Fatalf("重写 #EXT-X-MAP 时破坏了 BYTERANGE 属性:\n%s", mediaBody)
	}

	// 提取 key / map / seg 的本地路径
	uris := uriAttrRe.FindAllStringSubmatch(mediaBody, -1)
	if len(uris) != 2 {
		t.Fatalf("期望 2 条内嵌 URI（KEY + MAP），实得 %d:\n%s", len(uris), mediaBody)
	}
	keyPath := uris[0][1]
	mapPath := uris[1][1]
	var segPath string
	for _, ln := range strings.Split(mediaBody, "\n") {
		ln = strings.TrimSpace(ln)
		if ln != "" && !strings.HasPrefix(ln, "#") {
			segPath = ln
		}
	}

	// 3. 验证 KEY 透传
	resp, err = http.Get(baseLocal + keyPath)
	if err != nil {
		t.Fatalf("拉 key 失败: %v", err)
	}
	gotKey, _ := io.ReadAll(resp.Body)
	resp.Body.Close()
	if string(gotKey) != keyPayload {
		t.Fatalf("key 内容不对: %q", string(gotKey))
	}

	// 4. 验证 MAP + Range 206 透传
	req, _ := http.NewRequest(http.MethodGet, baseLocal+mapPath, nil)
	req.Header.Set("Range", "bytes=0-9")
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatalf("拉 init Range 失败: %v", err)
	}
	gotInit, _ := io.ReadAll(resp.Body)
	resp.Body.Close()
	if resp.StatusCode != http.StatusPartialContent || string(gotInit) != initPayload[:10] {
		t.Fatalf("init Range 透传不对: status=%d body=%q", resp.StatusCode, string(gotInit))
	}

	// 5. 验证分片 + query 保留
	resp, err = http.Get(baseLocal + segPath)
	if err != nil {
		t.Fatalf("拉 seg 失败: %v", err)
	}
	gotSeg, _ := io.ReadAll(resp.Body)
	resp.Body.Close()
	if resp.StatusCode != 200 || string(gotSeg) != segPayload {
		t.Fatalf("seg 透传不对: status=%d body=%q", resp.StatusCode, string(gotSeg))
	}

	// 6. 验证所有上游请求（包括 302 跳转后）都带上了 Cookie / Referer / Origin / UA
	mu.Lock()
	defer mu.Unlock()
	if len(gotHdrs) < 6 {
		t.Fatalf("上游请求次数异常少: %d (%v)", len(gotHdrs), gotPaths)
	}
	for i, hdr := range gotHdrs {
		if hdr.Get("Cookie") != "__puus=testcookie" ||
			hdr.Get("Referer") != "https://pan.quark.cn/" ||
			hdr.Get("User-Agent") != "QuarkTestUA/1.0" {
			t.Fatalf("第 %d 次上游请求(%s)丢了自定义头: %+v", i, gotPaths[i], hdr)
		}
	}
}

func TestHLSProxy_鉴权与防越权(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/vnd.apple.mpegurl")
		_, _ = io.WriteString(w, "#EXTM3U\n#EXT-X-ENDLIST\n")
	}))
	defer srv.Close()

	h, err := startWithTransport(srv.URL+"/a.m3u8", "", nil, srv.Client().Transport)
	if err != nil {
		t.Fatal(err)
	}
	defer h.Close()

	base := "http://" + h.ln.Addr().String()
	// 错误 token 必须 404
	resp, err := http.Get(base + "/wrongtoken/m/0.m3u8")
	if err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	if resp.StatusCode != http.StatusNotFound {
		t.Fatalf("错误 token 应 404，实得 %d", resp.StatusCode)
	}
	// 未登记的 ID 必须 404
	resp, err = http.Get(base + "/" + h.token + "/s/999.ts")
	if err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	if resp.StatusCode != http.StatusNotFound {
		t.Fatalf("未登记 ID 应 404，实得 %d", resp.StatusCode)
	}
}
