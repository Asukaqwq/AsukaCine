//go:build !windows && !android

package interp

import "errors"

// IsAndroid 当前是否为安卓构建。
const IsAndroid = false

// SetEcoMode 其他平台不使用安卓 OpenCL 滤镜环境变量。
func SetEcoMode(string) {}

// Supported Linux 还没有补帧(PC 的 vapoursynth 方案要换 Linux 运行时,没做)。
const Supported = false

// NeedsRuntime 见 vs_windows.go。
const NeedsRuntime = false

// SupportsTargetFPS 见 vs_windows.go。
const SupportsTargetFPS = false

var algos []algo

func algoAvailable(string) bool { return true }

// Device 见 vs_windows.go。
func Device() (string, int, error) { return "", 0, errors.New("这个平台还没有补帧") }

// Preload 见 vs_windows.go。
func Preload() error { return errors.New("这个平台还没有补帧") }

// DisplayHz 见 vs_windows.go。
func DisplayHz() float64 { return reported() }

// FilterString 见 vs_windows.go。
func FilterString(scriptPath string, spec Spec, gpu int) string { return "" }

// ScriptPath 见 vs_windows.go。
func ScriptPath() (string, error) { return "", errors.New("这个平台还没有补帧") }
