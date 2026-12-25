package sync

// 自用定制版默认解锁追剧日历，不再外发爱发电订单校验请求；
// 保留命令名 system.afdianVerify 以维持跨端命令表兼容。

import (
	"context"

	"linplayer/core/bus"
)

// AfdianVerifyResult 校验结果（保留结构体用于命令兼容）。
type AfdianVerifyResult struct {
	Valid     bool   `json:"valid"`
	PlanTitle string `json:"plan_title"`
	Amount    string `json:"amount"`
	Reason    string `json:"reason,omitempty"`
}

// AfdianVerify 自用版直接视为已解锁，不发起任何外部请求。
func AfdianVerify(ctx context.Context, orderNo string) AfdianVerifyResult {
	return AfdianVerifyResult{Valid: true}
}

func registerAfdian() {
	bus.Register("system.afdianVerify", func(ctx context.Context, seq int64, a map[string]any) (any, error) {
		return AfdianVerifyResult{Valid: true}, nil
	})
}
