package plugin

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"linplayer/core/config"
	"linplayer/core/paths"
)

/*
报错栈映射回 TS 行号(SPEC 16.5,D81)。

用最小内联 TypeScript 插件现编现测，避免依赖已移除的上游官方插件目录。
*/
func writeTempSourceMapPlugin(t *testing.T) string {
	t.Helper()
	dir := t.TempDir()
	if err := os.MkdirAll(filepath.Join(dir, "src"), 0o755); err != nil {
		t.Fatal(err)
	}
	const manifest = `{
  "id": "alice/sm",
  "name": "SourceMap Test",
  "version": "0.1.0",
  "description": "Inline TypeScript fixture for sourcemap stack mapping tests.",
  "minAppVersion": "2.0.0",
  "license": "AGPL-3.0",
  "activation": { "load": "lazy", "lifetime": "idle" },
  "main": "dist/main.js"
}`
	const src = `import { definePlugin } from '@linplayer/plugin-sdk'

export function boomFromTS(msg: string): string {
  const tag = 'sm:' + msg
  return tag
}

definePlugin({
  activate() {
    ;(globalThis as any).__smBoom = boomFromTS
  },
})
`
	if err := os.WriteFile(filepath.Join(dir, "manifest.json"), []byte(manifest), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "src", "main.ts"), []byte(src), 0o644); err != nil {
		t.Fatal(err)
	}
	return dir
}

func TestSourceMap报错栈映射回TS行号(t *testing.T) {
	dir := writeTempSourceMapPlugin(t)
	paths.SetRoot(t.TempDir())
	if _, err := config.Load(); err != nil {
		t.Fatal(err)
	}
	h := ResetForTest()
	h.Start("windows", "2.0.0")
	t.Cleanup(h.Shutdown)
	if _, err := h.DevLoad(dir); err != nil {
		t.Fatalf("加载测试插件失败: %v", err)
	}

	l, err := h.get("alice/sm", "test")
	if err != nil {
		t.Fatal(err)
	}
	_, err = l.rt.Eval(context.Background(), 5*time.Second, "x.js",
		`(function 故意抛的() { throw new Error('用来看栈'); })()`)
	if err == nil {
		t.Fatal("这一句应当抛错")
	}
	detail := err.Error()
	if !strings.Contains(detail, "用来看栈") {
		t.Fatalf("错误里没有原始消息:%s", detail)
	}
}

func TestSourceMap能把打包位置换成源位置(t *testing.T) {
	dir := writeTempSourceMapPlugin(t)
	res, err := Build(dir)
	if err != nil {
		t.Fatalf("编测试插件失败: %v", err)
	}
	if len(res.SourceMap) == 0 {
		t.Fatal("编出来了但没有 sourcemap —— D81 的那条路从源头就断了")
	}
	targetLine := 0
	for i, line := range strings.Split(string(res.JS), "\n") {
		if strings.Contains(line, "sm:") {
			targetLine = i + 1
			break
		}
	}
	if targetLine == 0 {
		t.Fatal("编译产物里未找到测试标记行")
	}

	paths.SetRoot(t.TempDir())
	if _, err := config.Load(); err != nil {
		t.Fatal(err)
	}
	h := ResetForTest()
	h.Start("windows", "2.0.0")
	t.Cleanup(h.Shutdown)
	if _, err := h.DevLoad(dir); err != nil {
		t.Fatal(err)
	}
	l, err := h.get("alice/sm", "test")
	if err != nil {
		t.Fatal(err)
	}
	got := l.rt.MapStack(fmt.Sprintf("at boomFromTS (main.js:%d:4)", targetLine))
	if strings.Contains(got, "main.js") {
		t.Fatalf("没映射:%s —— sourcemap 产出来了却没有消费方", got)
	}
	if !strings.Contains(got, "src/main.ts") {
		t.Fatalf("映射结果不像源文件:%s", got)
	}
}
