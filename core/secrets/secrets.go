// Package secrets 是编译期注入凭据的运行时解密。
//
// **Rust 版是黄金实现**,
// 加密方案(AES-256-CBC/PKCS7,IV = key[0:16],base64)与混淆口令**逐字节照抄** ——
// 换掉的话 CI 里现有的 Secret 全部作废,而且失败方式是「静默拿到空密钥」。
//
// ★ 安全边界说清楚:这是**混淆级**,不是加密级。口令就在同一个二进制里,
// 拿得到发行包就拿得到密钥(`docs/lessons` 里「弹弹配额被刷完」记的就是这件事)。
// 它挡的是「顺手 strings 一下就抄走」,挡不住有心人。真要防住只能挪到服务端。
//
// ★ Go 这边没有 build.rs,注入走 `-ldflags -X`(见 core/cmd/sealsecrets)。
// 密文而不是明文进 ldflags:明文会**原样出现在构建日志和进程命令行里**。
package secrets

import (
	"crypto/aes"
	"crypto/cipher"
	"encoding/base64"
	"strings"
	"sync"
)

// 这几个由 `-ldflags -X linplayer/core/secrets.xxx=...` 在链接期可选灌进来（公开构建不注入）。
// 不注入时是空串 —— 那是**合法状态**，用户可在设置中自行填写个人 TMDB / MDBList API Key。
var (
	dandanAppID     string
	dandanSecretEnc string
	tmdbKeyEnc      string
	mdblistKeyEnc   string

	runtimeMu           sync.RWMutex
	userTMDBKey         string
	userMDBListKey      string
	userDandanAppID     string
	userDandanAppSecret string
	changeHooks         []func()
)

// obfKey 与 core/cmd/sealsecrets 的同名常量必须逐字节一致。
// 字面量里的 tmdb-ranking 是历史名字,改它 = CI 里的密文全部解不开。
const obfKey = "LinPlayer-tmdb-ranking-key-v1!!!"

// decrypt 解一段 base64(AES-256-CBC(明文))。任何一步不对都返回空串 ——
// 调用方本来就要处理「没配置」,多一个「解不开」的分支只会让调用点更啰嗦。
func decrypt(enc string) string {
	enc = strings.TrimSpace(enc)
	if enc == "" {
		return ""
	}
	ct, err := base64.StdEncoding.DecodeString(enc)
	if err != nil || len(ct) == 0 || len(ct)%aes.BlockSize != 0 {
		return ""
	}
	block, err := aes.NewCipher([]byte(obfKey))
	if err != nil {
		return ""
	}
	out := make([]byte, len(ct))
	cipher.NewCBCDecrypter(block, []byte(obfKey[:aes.BlockSize])).CryptBlocks(out, ct)
	pt, ok := unpad(out)
	if !ok {
		return ""
	}
	return strings.TrimSpace(string(pt))
}

// unpad 去 PKCS#7 填充。★ 必须校验每一个填充字节:
// 只看最后一字节的话,一段乱码解出来也会被当成合法明文截断,
// 于是「密钥错了」会伪装成「密钥是一串乱码」—— 后者的报错在服务端,查起来远得多。
func unpad(b []byte) ([]byte, bool) {
	if len(b) == 0 {
		return nil, false
	}
	n := int(b[len(b)-1])
	if n == 0 || n > aes.BlockSize || n > len(b) {
		return nil, false
	}
	for _, c := range b[len(b)-n:] {
		if int(c) != n {
			return nil, false
		}
	}
	return b[:len(b)-n], true
}

// firstSecret 取多串轮换密钥里的**第一串**。
//
// ★★ AppSecret 可能是**多串换行分隔的**(同一个 AppId 配多个 Secret 做配额轮换)。
// 签名只能用其中一串,把整坨 "S1\nS2" 拿去 sha256 必然签错。
//
// 2026-07-21 事故:弹幕那条路有拆分 → 正常;排行榜没有 → **HTTP 403,整页空白**。
// 表现极具误导性:「同一个 AppId、同一个密钥,弹幕好好的,就排行榜不行」,
// 看起来像平台不给排行榜权限,实际是我们自己少了一次拆分。
func firstSecret(raw string) string {
	for _, line := range strings.Split(raw, "\n") {
		if s := strings.TrimSpace(line); s != "" {
			return s
		}
	}
	return ""
}

// SetRuntimeDandanCreds 更新用户在设置中配置的弹弹play 官方 AppId / AppSecret（优先级高于编译期可选注入）。
func SetRuntimeDandanCreds(appID, appSecret string) {
	id := strings.TrimSpace(appID)
	sec := strings.TrimSpace(appSecret)
	runtimeMu.Lock()
	changed := userDandanAppID != id || userDandanAppSecret != sec
	userDandanAppID = id
	userDandanAppSecret = sec
	hooks := append([]func(){}, changeHooks...)
	runtimeMu.Unlock()
	if changed {
		for _, fn := range hooks {
			fn()
		}
	}
}

// DandanAppID 弹弹play 官方 AppId（用户设置优先，其次可选编译期注入）。
func DandanAppID() string {
	runtimeMu.RLock()
	uid := userDandanAppID
	runtimeMu.RUnlock()
	if uid != "" {
		return uid
	}
	return strings.TrimSpace(dandanAppID)
}

// DandanAppSecret 弹弹play 官方 AppSecret（用户设置优先，其次可选编译期密文注入；多串换行取第一串）。
func DandanAppSecret() string {
	runtimeMu.RLock()
	usec := userDandanAppSecret
	runtimeMu.RUnlock()
	if usec != "" {
		return firstSecret(usec)
	}
	return firstSecret(decrypt(dandanSecretEnc))
}

// DandanCreds 凭据齐备则返回 (appID, secret, true)。
// 若用户仅填写了 AppId 或 AppSecret 其中一项，绝不与编译期另一半混拼，直接判未就绪。
func DandanCreds() (string, string, bool) {
	runtimeMu.RLock()
	uid, usec := userDandanAppID, userDandanAppSecret
	runtimeMu.RUnlock()
	if uid != "" || usec != "" {
		sec := firstSecret(usec)
		if uid == "" || sec == "" {
			return "", "", false
		}
		return uid, sec, true
	}
	id, sec := strings.TrimSpace(dandanAppID), firstSecret(decrypt(dandanSecretEnc))
	if id == "" || sec == "" {
		return "", "", false
	}
	return id, sec, true
}

// DandanConfigured 当前是否已配置可用的弹弹play 官方凭据。
func DandanConfigured() bool { _, _, ok := DandanCreds(); return ok }

// RegisterAPIKeysChangedHook 注册 API Key 变更回调（用于失效外部评分/TMDB 负缓存，避免循环依赖）。
func RegisterAPIKeysChangedHook(fn func()) {
	if fn == nil {
		return
	}
	runtimeMu.Lock()
	changeHooks = append(changeHooks, fn)
	runtimeMu.Unlock()
}

// SetRuntimeAPIKeys 更新用户在设置中配置的 TMDB / MDBList API Key（优先级高于编译期可选注入）。
func SetRuntimeAPIKeys(tmdbKey, mdblistKey string) {
	t := strings.TrimSpace(tmdbKey)
	m := strings.TrimSpace(mdblistKey)
	runtimeMu.Lock()
	changed := userTMDBKey != t || userMDBListKey != m
	userTMDBKey = t
	userMDBListKey = m
	hooks := append([]func(){}, changeHooks...)
	runtimeMu.Unlock()
	if changed {
		for _, fn := range hooks {
			fn()
		}
	}
}

// TMDBKey 返回当前生效的 TMDB API Key：用户设置优先，其次可选编译期注入；源码不硬编码任何密钥。
func TMDBKey() string {
	runtimeMu.RLock()
	u := userTMDBKey
	runtimeMu.RUnlock()
	if u != "" {
		return u
	}
	return decrypt(tmdbKeyEnc)
}

// TMDBConfigured 当前是否已配置可用 TMDB 密钥。
func TMDBConfigured() bool { return TMDBKey() != "" }

// MDBListKey 返回当前生效的 MDBList API Key：用户设置优先，其次可选编译期注入。
func MDBListKey() string {
	runtimeMu.RLock()
	u := userMDBListKey
	runtimeMu.RUnlock()
	if u != "" {
		return u
	}
	return decrypt(mdblistKeyEnc)
}

// MDBListConfigured 当前是否已配置可用 MDBList 密钥。
func MDBListConfigured() bool { return MDBListKey() != "" }
