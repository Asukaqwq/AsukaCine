package player

// 睡眠定时（关 / 15 / 30 / 60 分钟 / 播完本集）。
// 仅在分钟定时激活时启动单个后台 goroutine，关闭态零开销、零唤醒。
// 倒计时最后 5 秒线性淡出音量，暂停后再恢复原音量（不落盘、不污染 prefs）。

import (
	"context"
	"math"
	"strconv"
	"sync"
	"time"

	"linplayer/core/bus"
)

const sleepFadeSecs = 5.0

var (
	sleepMu       sync.Mutex
	sleepMode     = "off" // "off" | "15" | "30" | "60" | "episode"
	sleepDeadline time.Time
	sleepStopCh   chan struct{}
	sleepFading   bool
	sleepOrigVol  float64
	sleepPausedAt bool
)

func sleepDurationOf(mode string) (time.Duration, bool) {
	switch mode {
	case "15":
		return 15 * time.Minute, true
	case "30":
		return 30 * time.Minute, true
	case "60":
		return 60 * time.Minute, true
	default:
		return 0, false
	}
}

func validSleepMode(mode string) bool {
	switch mode {
	case "off", "15", "30", "60", "episode":
		return true
	default:
		return false
	}
}

func sleepSnapshotLocked(now time.Time) (string, int64) {
	mode := sleepMode
	if _, isDur := sleepDurationOf(mode); isDur && !sleepDeadline.IsZero() {
		if now.After(sleepDeadline) {
			return mode, 0
		}
		return mode, int64(math.Ceil(sleepDeadline.Sub(now).Seconds()))
	}
	return mode, 0
}

func emitSleepEvent(event, mode string, remaining int64) {
	bus.Emit("player.sleepTimer", map[string]any{
		"event":          event,
		"mode":           mode,
		"remaining_secs": remaining,
	}, "")
}

// noteSleepManualVolume 在用户手动调节音量期间更新淡出恢复目标，避免盖回旧音量。
func noteSleepManualVolume(v float64) {
	sleepMu.Lock()
	if sleepFading {
		sleepOrigVol = v
		sleepFading = false
	}
	sleepMu.Unlock()
}

// cancelSleepTimer 取消当前睡眠定时；若处于淡出途中立即恢复原音量。
func cancelSleepTimer() {
	sleepMu.Lock()
	ch := sleepStopCh
	sleepStopCh = nil
	restore := sleepFading
	origVol := sleepOrigVol
	sleepFading = false
	sleepMode = "off"
	sleepDeadline = time.Time{}
	sleepPausedAt = false
	sleepMu.Unlock()

	if ch != nil {
		close(ch)
	}
	if restore {
		setProp("volume", strconv.FormatFloat(origVol, 'f', -1, 64))
	}
}

func setSleepTimerMode(mode string) (string, int64) {
	sleepMu.Lock()
	oldCh := sleepStopCh
	sleepStopCh = nil
	restore := sleepFading
	origVol := sleepOrigVol
	sleepFading = false
	sleepMode = mode
	sleepDeadline = time.Time{}
	sleepPausedAt = false

	var newCh chan struct{}
	var deadline time.Time
	if d, ok := sleepDurationOf(mode); ok {
		deadline = time.Now().Add(d)
		sleepDeadline = deadline
		newCh = make(chan struct{})
		sleepStopCh = newCh
	}
	curMode, rem := sleepSnapshotLocked(time.Now())
	sleepMu.Unlock()

	if oldCh != nil {
		close(oldCh)
	}
	if restore {
		setProp("volume", strconv.FormatFloat(origVol, 'f', -1, 64))
	}
	if newCh != nil {
		go runSleepTimerLoop(mode, deadline, newCh)
	}
	emitSleepEvent("updated", curMode, rem)
	return curMode, rem
}

func runSleepTimerLoop(mode string, deadline time.Time, stopCh <-chan struct{}) {
	ticker := time.NewTicker(500 * time.Millisecond)
	defer ticker.Stop()

	for {
		select {
		case <-stopCh:
			return
		case now := <-ticker.C:
			rem := deadline.Sub(now).Seconds()
			if rem > sleepFadeSecs {
				continue
			}
			if rem > 0 {
				sleepMu.Lock()
				if sleepStopCh != stopCh {
					sleepMu.Unlock()
					return
				}
				if !sleepFading && !sleepPausedAt {
					// 暂停态不做淡出，直接等倒计时到点再收尾。
					if prop("pause") != "yes" {
						v := propF("volume")
						if v > 0 {
							sleepOrigVol = v
							sleepFading = true
						}
					} else {
						sleepPausedAt = true
					}
				}
				fading := sleepFading
				origVol := sleepOrigVol
				sleepMu.Unlock()

				if fading {
					scale := rem / sleepFadeSecs
					if scale < 0 {
						scale = 0
					}
					if scale > 1 {
						scale = 1
					}
					target := origVol * scale
					setProp("volume", strconv.FormatFloat(target, 'f', 2, 64))
				}
				continue
			}

			// 倒计时到点：先静音尾音再暂停，稍候恢复原音量避免下次起播没声。
			sleepMu.Lock()
			if sleepStopCh != stopCh {
				sleepMu.Unlock()
				return
			}
			sleepStopCh = nil
			restore := sleepFading
			origVol := sleepOrigVol
			sleepFading = false
			sleepMode = "off"
			sleepDeadline = time.Time{}
			sleepPausedAt = false
			sleepMu.Unlock()

			setProp("pause", "yes")
			if restore {
				time.Sleep(120 * time.Millisecond)
				setProp("volume", strconv.FormatFloat(origVol, 'f', -1, 64))
			}
			emitSleepEvent("triggered", mode, 0)
			return
		}
	}
}

func registerSleepTimerCommands() {
	bus.Register("player.setSleepTimer", func(ctx context.Context, seq int64, a map[string]any) (any, error) {
		mode, hasMode := a["mode"].(string)
		if !hasMode || mode == "" {
			sleepMu.Lock()
			m, rem := sleepSnapshotLocked(time.Now())
			sleepMu.Unlock()
			return map[string]any{"mode": m, "remaining_secs": rem}, nil
		}
		if !validSleepMode(mode) {
			return nil, bus.NewErr(bus.EInvalid, "未知的睡眠定时档位: %s", mode)
		}
		m, rem := setSleepTimerMode(mode)
		return map[string]any{"mode": m, "remaining_secs": rem}, nil
	})
}
