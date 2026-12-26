// Package interp 是补帧:档位表、平台后端、(Windows)运行时组件。
//
// 两个平台两套后端,档位口径一致(算法 × 2/3/4 倍,补完超过屏幕刷新率不给开):
//   - Windows(vs_windows.go):mpv 的 vf=vapoursynth 跑 DRBA / RIFE,推理走 DirectML;
//     运行时约 110MB,用户点了才下(runtime.go)。
//   - 安卓(ocl_android.go):自编 libmpv 里的 vf=lpinterp,OpenCL 光流(third_party/mpv-interp)。
//
// 实测数字和踩过的坑见 docs/lessons/player-mpv.md「补帧」。
package interp

import (
	"fmt"
	"math"
	"strconv"
	"strings"
	"sync/atomic"
)

// Level 档位表里的一档。**顺序就是 UI 里的顺序**。
type Level struct {
	ID    string `json:"id"`
	Name  string `json:"name"`
	Group string `json:"group"`
	// Multi 输出帧率是源的几倍。0 = 关。
	Multi int `json:"multi"`
}

// Spec 一档实际交给滤镜的参数。
type Spec struct {
	Algo   string
	Multi  int // 整数倍(2/3/4); TargetFPS > 0 时为 0
	// TargetFPS 自定义目标帧率(如 60/90/120/144/180); > 0 时由滤镜按片源帧率换算最简分数倍。
	TargetFPS int
	Height    int // 补帧前降到的高度;0 = 滤镜自己定
	// Backend Windows 上的推理后端:"dml"(默认,任何 DX12 独显)/ "trt"(N 卡加速包装好之后)
	Backend string
}

// 自定义目标帧率的允许区间。
const (
	MinTargetFPS = 30
	MaxTargetFPS = 360
)

// Label 给提示/日志用的可读档位名。
func (s Spec) Label() string {
	if s.TargetFPS > 0 {
		return fmt.Sprintf("目标 %d 帧", s.TargetFPS)
	}
	return MultiName(s.Multi)
}

// ExpectedFPS 这一档在给定片源帧率下的预期输出帧率。
func (s Spec) ExpectedFPS(srcFPS float64) float64 {
	if s.TargetFPS > 0 {
		return float64(s.TargetFPS)
	}
	return srcFPS * float64(s.Multi)
}

// algo 平台后端提供的一种算法。height[倍数] 必须有键,那一档才存在。
type algo struct {
	id, name string
	height   map[int]int
}

// NativeSmoothID mpv 原生 GPU 时域平滑补帧档位（免下载运行库，零伪影，适配任意分辨率与高刷显示器）。
const NativeSmoothID = "mpv_smooth"

// NormalizeEcoMode 规范化安卓端补帧功耗档位，非法或空值回落到 "balanced"。
func NormalizeEcoMode(s string) string {
	switch strings.ToLower(strings.TrimSpace(s)) {
	case "ultra":
		return "ultra"
	case "quality":
		return "quality"
	default:
		return "balanced"
	}
}

// EcoModeLevel 将功耗档位映射为滤镜环境变量 LPI_ECO 的整数码：
// 0 = quality（画质优先），1 = balanced（均衡省电，默认），2 = ultra（极省电）。
func EcoModeLevel(s string) int {
	switch NormalizeEcoMode(s) {
	case "quality":
		return 0
	case "ultra":
		return 2
	default:
		return 1
	}
}

// Levels 全部档位。平台不支持时只有「关闭」。
func Levels() []Level {
	out := []Level{
		{ID: "off", Name: "关闭"},
		{ID: NativeSmoothID, Name: "原生平滑补帧", Group: "GPU 时域插帧（免下载）", Multi: 1},
	}
	for _, a := range algos {
		if !algoAvailable(a.id) {
			continue
		}
		for _, m := range []int{2, 3, 4} {
			if _, ok := a.height[m]; ok {
				out = append(out, Level{ID: a.id + "_" + strconv.Itoa(m), Name: MultiName(m), Group: a.name, Multi: m})
			}
		}
	}
	return out
}

// MultiName 档位名按「补几倍」叫【用户定 2026-09-17:「1 倍率,比如 24 补帧到 48」】。
// 内部 Multi 仍是「输出是源的几倍」(2 = 24→48),id 也不变,记住的档位不受影响。
func MultiName(multi int) string { return "补 " + strconv.Itoa(multi-1) + " 倍" }

// FPSNote 片源帧率已知时给档位带上实际帧数,免得对「倍」的理解再对不上。
func FPSNote(multi int, srcFPS float64) string {
	if srcFPS <= 0 || multi < 2 { // 「关闭」那一档 multi=0,不该写成「24→0 帧」
		return ""
	}
	return fmt.Sprintf("%.0f→%.0f 帧", srcFPS, srcFPS*float64(multi))
}

// SpecOf 档位 id → 滤镜参数。认不出就报错,**不回落默认档** —— 回落等于用户选 A 实际跑 B。
// 支持整数倍(`<algo>_2|3|4`)以及平台允许的自定义目标帧率(`<algo>_fps<30..360>`)。
func SpecOf(id string) (Spec, error) {
	if id == NativeSmoothID {
		return Spec{Algo: "mpv", Multi: 1}, nil
	}
	name, n, ok := strings.Cut(id, "_")
	if !ok {
		return Spec{}, fmt.Errorf("未知的补帧档位:%s", id)
	}
	if SupportsTargetFPS && strings.HasPrefix(n, "fps") {
		if name == "fxfg" || name == "fxfgb" || name == "fxfgp" {
			return Spec{}, fmt.Errorf("Frayxel 仅支持 2/3/4 倍整数补帧，请选择上方固定倍率档")
		}
		fps, err := strconv.Atoi(strings.TrimPrefix(n, "fps"))
		if err != nil || fps < MinTargetFPS || fps > MaxTargetFPS {
			return Spec{}, fmt.Errorf("目标帧率需在 %d-%d 之间:%s", MinTargetFPS, MaxTargetFPS, id)
		}
		for _, a := range algos {
			if a.id == name {
				// 按 24fps 片源等效倍率选高度上限: <=55 走 2x 档, <=80 走 3x 档, 其余走 4x 档
				h := a.height[4]
				if fps <= 55 {
					h = a.height[2]
				} else if fps <= 80 {
					h = a.height[3]
				}
				return Spec{Algo: name, TargetFPS: fps, Height: h}, nil
			}
		}
		return Spec{}, fmt.Errorf("未知的补帧算法:%s", id)
	}
	m, err := strconv.Atoi(n)
	if err == nil {
		for _, a := range algos {
			if h, has := a.height[m]; a.id == name && has {
				return Spec{Algo: name, Multi: m, Height: h}, nil
			}
		}
	}
	return Spec{}, fmt.Errorf("未知的补帧档位:%s", id)
}

// MaxSourceFPS 超过这个帧率的片源不补。和两个平台滤镜里的判断是同一个数。
const MaxSourceFPS = 32

// WhyNot 这一档在当前片源 / 屏幕下为什么不该开。空串 = 可以开。
// 片源帧率或刷新率未知(<=0)时不判那一条 —— 猜一个会把整张表藏空。
//
// ★ 补出来的帧率超过屏幕刷新率就没有意义:多出来的帧 VO 只能扔,画面看不出区别,
// 还会被丢帧闸当成「显卡跑不动」。
func WhyNot(spec Spec, srcFPS, displayHz float64) string {
	if spec.Algo == "mpv" {
		return "" // 原生 GPU 时域插帧不限片源帧率与刷新率
	}
	if srcFPS > MaxSourceFPS {
		return fmt.Sprintf("片源已经是 %.0f 帧,不需要补帧", srcFPS)
	}
	if spec.TargetFPS > 0 {
		if srcFPS > 0 && float64(spec.TargetFPS) <= srcFPS+0.5 {
			return fmt.Sprintf("目标帧率 %d 帧不高于片源帧率 %.0f 帧", spec.TargetFPS, srcFPS)
		}
		if displayHz > 0 && float64(spec.TargetFPS) > displayHz+1 {
			return fmt.Sprintf("目标帧率 %d 帧超过了屏幕刷新率 %.0fHz,多出来的帧显示不出来",
				spec.TargetFPS, displayHz)
		}
		return ""
	}
	if srcFPS > 0 && displayHz > 0 && srcFPS*float64(spec.Multi) > displayHz+1 {
		return fmt.Sprintf("补到 %.0f 帧超过了屏幕刷新率 %.0fHz,多出来的帧显示不出来",
			srcFPS*float64(spec.Multi), displayHz)
	}
	return ""
}

// quote 把值包成 mpv 选项解析器的定长引用 `%字节数%值`。
// 路径里有空格、逗号、冒号都不会被切开 —— 用户的数据目录可能在「D:\新建 文件夹」里。
func quote(v string) string { return "%" + strconv.Itoa(len(v)) + "%" + v }

// reportedHz UI 报上来的屏幕刷新率(安卓的核心层拿不到窗口系统,只能由 UI 传)。
var reportedHz atomic.Uint64

// SetDisplayHz 记下 UI 报的刷新率。<=0 忽略。
func SetDisplayHz(hz float64) {
	if hz > 0 {
		reportedHz.Store(math.Float64bits(hz))
	}
}

func reported() float64 { return math.Float64frombits(reportedHz.Load()) }
