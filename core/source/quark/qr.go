package quark

import (
	"context"
	"crypto/rand"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/cookiejar"
	"net/url"
	"strings"
	"time"

	qrcode "github.com/skip2/go-qrcode"

	"linplayer/core/source"
)

const (
	qrClientID = "532"
	qrVersion  = "1.2"
)

// QRSession 一次夸克扫码登录会话。
type QRSession struct {
	Token       string `json:"token"`
	RequestID   string `json:"request_id"`
	QRURL       string `json:"qr_url"`
	QRPNGBase64 string `json:"qr_png_base64"`
}

// QRPollResult 扫码状态轮询结果。
type QRPollResult struct {
	// State: waiting | scanned | confirmed | expired | error
	State    string `json:"state"`
	Message  string `json:"message"`
	Cookie   string `json:"-"` // 敏感凭据，不直接序列化回前端事件或日志
	Nickname string `json:"nickname,omitempty"`
}

// QRStart 向夸克认证中心申请扫码会话并生成 256px 二维码 PNG（Base64）。
func (b *Backend) QRStart(ctx context.Context, c *http.Client) (*QRSession, error) {
	reqID := newUUIDv4()
	q := url.Values{}
	q.Set("client_id", qrClientID)
	q.Set("v", qrVersion)
	q.Set("request_id", reqID)

	u := b.uopBase + "/cas/ajax/getTokenForQrcodeLogin?" + q.Encode()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, u, nil)
	if err != nil {
		return nil, source.Msg("构造扫码请求失败: %v", err)
	}
	req.Header.Set("User-Agent", DefaultUA)
	req.Header.Set("Referer", defaultReferer)
	req.Header.Set("Accept", "application/json, text/plain, */*")

	resp, err := c.Do(req)
	if err != nil {
		return nil, source.Msg("请求夸克二维码失败: %v", err)
	}
	defer resp.Body.Close()
	body, err := io.ReadAll(io.LimitReader(resp.Body, 1<<20))
	if err != nil {
		return nil, source.Msg("读取夸克二维码响应失败: %v", err)
	}

	var qrResp struct {
		Status  int    `json:"status"`
		Message string `json:"message"`
		Data    struct {
			Members struct {
				Token string `json:"token"`
			} `json:"members"`
		} `json:"data"`
	}
	if err := json.Unmarshal(body, &qrResp); err != nil {
		return nil, source.Msg("解析夸克二维码响应失败: %v", err)
	}
	token := strings.TrimSpace(qrResp.Data.Members.Token)
	if qrResp.Status != 2000000 || token == "" {
		msg := strings.TrimSpace(qrResp.Message)
		if msg == "" {
			msg = fmt.Sprintf("status=%d", qrResp.Status)
		}
		return nil, source.Msg("获取夸克登录二维码失败: %s", msg)
	}

	qrURL := fmt.Sprintf(
		"https://su.quark.cn/4_eMHBJ?token=%s&client_id=%s&ssb=weblogin&uc_param_str=&uc_biz_str=S%%3Acustom%%7CC%%3Atitlebar_fix",
		url.QueryEscape(token), qrClientID,
	)
	pngBytes, err := qrcode.Encode(qrURL, qrcode.Medium, 256)
	if err != nil {
		return nil, source.Msg("生成二维码图片失败: %v", err)
	}

	return &QRSession{
		Token:       token,
		RequestID:   reqID,
		QRURL:       qrURL,
		QRPNGBase64: base64.StdEncoding.EncodeToString(pngBytes),
	}, nil
}

// QRPoll 轮询一次夸克扫码状态；确认后自动以 service_ticket 兑换网盘完整 Cookie（含 __puus）。
func (b *Backend) QRPoll(ctx context.Context, c *http.Client, token, requestID string) (*QRPollResult, error) {
	token = strings.TrimSpace(token)
	requestID = strings.TrimSpace(requestID)
	if token == "" || requestID == "" {
		return nil, source.Msg("缺少扫码会话参数")
	}

	q := url.Values{}
	q.Set("client_id", qrClientID)
	q.Set("v", qrVersion)
	q.Set("request_id", requestID)
	q.Set("token", token)

	u := b.uopBase + "/cas/ajax/getServiceTicketByQrcodeToken?" + q.Encode()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, u, nil)
	if err != nil {
		return nil, source.Msg("构造扫码轮询请求失败: %v", err)
	}
	req.Header.Set("User-Agent", DefaultUA)
	req.Header.Set("Referer", defaultReferer)
	req.Header.Set("Accept", "application/json, text/plain, */*")

	resp, err := c.Do(req)
	if err != nil {
		return nil, source.Msg("轮询夸克扫码状态失败: %v", err)
	}
	defer resp.Body.Close()
	body, err := io.ReadAll(io.LimitReader(resp.Body, 1<<20))
	if err != nil {
		return nil, source.Msg("读取扫码状态响应失败: %v", err)
	}

	var pollResp struct {
		Status  int    `json:"status"`
		Message string `json:"message"`
		Data    struct {
			Members struct {
				ServiceTicket string `json:"service_ticket"`
			} `json:"members"`
		} `json:"data"`
	}
	if err := json.Unmarshal(body, &pollResp); err != nil {
		return nil, source.Msg("解析扫码状态失败: %v", err)
	}

	switch pollResp.Status {
	case 50004001:
		return &QRPollResult{State: "waiting", Message: "请使用夸克 App 扫描二维码"}, nil
	case 50004002:
		return &QRPollResult{State: "expired", Message: "二维码已过期，请点击刷新"}, nil
	case 50004003:
		return &QRPollResult{State: "scanned", Message: "已扫码，请在夸克 App 上确认登录"}, nil
	case 2000000:
		st := strings.TrimSpace(pollResp.Data.Members.ServiceTicket)
		if st == "" {
			return nil, source.Msg("扫码成功但未返回登录票据")
		}
		cookie, nickname, err := b.exchangeServiceTicket(ctx, c, st)
		if err != nil {
			return nil, err
		}
		return &QRPollResult{
			State:    "confirmed",
			Message:  "扫码登录成功",
			Cookie:   cookie,
			Nickname: nickname,
		}, nil
	default:
		msg := strings.TrimSpace(pollResp.Message)
		if strings.Contains(msg, "确认") || strings.Contains(msg, "扫描") {
			return &QRPollResult{State: "scanned", Message: msg}, nil
		}
		if strings.Contains(msg, "过期") || strings.Contains(msg, "失效") {
			return &QRPollResult{State: "expired", Message: msg}, nil
		}
		if msg == "" {
			msg = fmt.Sprintf("扫码状态异常 (status=%d)", pollResp.Status)
		}
		return &QRPollResult{State: "waiting", Message: msg}, nil
	}
}

func (b *Backend) exchangeServiceTicket(ctx context.Context, baseClient *http.Client, st string) (string, string, error) {
	jar, _ := cookiejar.New(nil)
	var collected []*http.Cookie
	tr := http.DefaultTransport
	if baseClient != nil && baseClient.Transport != nil {
		tr = baseClient.Transport
	}
	scClient := &http.Client{
		Transport: tr,
		Jar:       jar,
		Timeout:   20 * time.Second,
		CheckRedirect: func(req *http.Request, via []*http.Request) error {
			if req.Response != nil {
				collected = append(collected, req.Response.Cookies()...)
			}
			if len(via) >= 10 {
				return fmt.Errorf("too many redirects")
			}
			return nil
		},
	}

	// 1. 使用 service_ticket 换取 pan.quark.cn 会话 Cookie 与昵称
	infoURL := fmt.Sprintf("%s/account/info?st=%s&lw=scan", b.panBase, url.QueryEscape(st))
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, infoURL, nil)
	if err != nil {
		return "", "", source.Msg("构造换票请求失败: %v", err)
	}
	applyQuarkHeaders(req, "")
	resp, err := scClient.Do(req)
	if err != nil {
		return "", "", source.Msg("兑换夸克会话失败: %v", err)
	}
	body, _ := io.ReadAll(io.LimitReader(resp.Body, 1<<20))
	collected = append(collected, resp.Cookies()...)
	resp.Body.Close()

	var nickname string
	var infoResp struct {
		Data struct {
			Nickname string `json:"nickname"`
		} `json:"data"`
	}
	if json.Unmarshal(body, &infoResp) == nil {
		nickname = strings.TrimSpace(infoResp.Data.Nickname)
	}

	merged, _ := mergeCookieHeader("", collected)
	if panU, err := url.Parse(b.panBase); err == nil {
		if m, ch := mergeCookieHeader(merged, jar.Cookies(panU)); ch {
			merged = m
		}
	}

	// 2. 访问 drive-pc /config 补齐 __puus
	cfgURL := b.apiBase + "/config?pr=ucpro&fr=pc&uc_param_str="
	cfgReq, err := http.NewRequestWithContext(ctx, http.MethodGet, cfgURL, nil)
	if err == nil {
		applyQuarkHeaders(cfgReq, merged)
		if cfgResp, derr := scClient.Do(cfgReq); derr == nil {
			_, _ = io.Copy(io.Discard, io.LimitReader(cfgResp.Body, 256*1024))
			if m, ch := mergeCookieHeader(merged, cfgResp.Cookies()); ch {
				merged = m
			}
			cfgResp.Body.Close()
		}
	}
	if apiU, err := url.Parse(b.apiBase); err == nil {
		if m, ch := mergeCookieHeader(merged, jar.Cookies(apiU)); ch {
			merged = m
		}
	}

	if strings.TrimSpace(merged) == "" {
		return "", nickname, source.Auth("扫码已确认但未获取到有效 Cookie，请重试或改用粘贴 Cookie")
	}
	return merged, nickname, nil
}

func newUUIDv4() string {
	var b [16]byte
	_, _ = rand.Read(b[:])
	b[6] = (b[6] & 0x0f) | 0x40
	b[8] = (b[8] & 0x3f) | 0x80
	return fmt.Sprintf("%08x-%04x-%04x-%04x-%012x", b[0:4], b[4:6], b[6:8], b[8:10], b[10:16])
}
