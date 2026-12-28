package sourcecmd

import (
	"context"
	"testing"

	"linplayer/core/paths"
)

func TestSourceHistory_SavePreserveFilterDeleteAndClear(t *testing.T) {
	paths.SetRoot(t.TempDir())
	ctx := context.Background()

	// 1. 保存带 raw 与 dir_path 的记录
	_, err := cmdHistorySave(ctx, 1, map[string]any{
		"server_id":   "quark://main",
		"server_name": "夸克网盘",
		"source_kind": "quark",
		"file_id":     "fid-1",
		"name":        "B站会员番剧-01.mp4",
		"dir_path":    "全部文件 / B站会员",
		"pos_secs":    125.0,
		"dur_secs":    1400.0,
		"raw":         map[string]any{"fid": "fid-1", "size": 512000},
	})
	if err != nil {
		t.Fatalf("save 1 failed: %v", err)
	}

	// 2. 后续播放定时上报不传 raw 与 dir_path 时必须保留原元数据
	_, err = cmdHistorySave(ctx, 2, map[string]any{
		"server_id": "quark://main",
		"file_id":   "fid-1",
		"pos_secs":  320.5,
		"dur_secs":  1400.0,
	})
	if err != nil {
		t.Fatalf("save 2 failed: %v", err)
	}

	// 3. 保存第二条已完成（>92%）的记录
	_, err = cmdHistorySave(ctx, 3, map[string]any{
		"server_id": "quark://main",
		"file_id":   "fid-2",
		"name":      "B站会员番剧-02.mp4",
		"pos_secs":  1360.0,
		"dur_secs":  1400.0,
	})
	if err != nil {
		t.Fatalf("save 3 failed: %v", err)
	}

	// 4. 全量列表：最新在前，fid-1 保留 raw 与 dir_path，fid-2 自动标 finished
	allAny, err := cmdHistoryList(ctx, 4, map[string]any{"server_id": "quark://main"})
	if err != nil {
		t.Fatalf("list all failed: %v", err)
	}
	all := allAny.([]SourceHistoryRecord)
	if len(all) != 2 {
		t.Fatalf("want 2 records, got %d", len(all))
	}
	if all[0].FileID != "fid-2" || !all[0].Finished {
		t.Fatalf("expected fid-2 newest & finished, got %+v", all[0])
	}
	if all[1].FileID != "fid-1" || all[1].DirPath != "全部文件 / B站会员" || len(all[1].Raw) == 0 || all[1].PosSecs != 320.5 {
		t.Fatalf("fid-1 metadata lost on progress update: %+v", all[1])
	}

	// 5. include_finished=false 仅返回未看完（用于继续观看）
	resAny, err := cmdHistoryList(ctx, 5, map[string]any{
		"server_id":        "quark://main",
		"include_finished": false,
	})
	if err != nil {
		t.Fatalf("list unfinished failed: %v", err)
	}
	res := resAny.([]SourceHistoryRecord)
	if len(res) != 1 || res[0].FileID != "fid-1" {
		t.Fatalf("want only fid-1 unfinished, got %+v", res)
	}

	// 6. 删除单条并清空
	if _, err := cmdHistoryDelete(ctx, 6, map[string]any{"server_id": "quark://main", "file_id": "fid-1"}); err != nil {
		t.Fatalf("delete failed: %v", err)
	}
	afterDel := mustListHist(t, ctx)
	if len(afterDel) != 1 || afterDel[0].FileID != "fid-2" {
		t.Fatalf("after delete want [fid-2], got %+v", afterDel)
	}

	if _, err := cmdHistoryClear(ctx, 7, map[string]any{}); err != nil {
		t.Fatalf("clear failed: %v", err)
	}
	if got := mustListHist(t, ctx); len(got) != 0 {
		t.Fatalf("after clear want 0, got %d", len(got))
	}
}

func mustListHist(t *testing.T, ctx context.Context) []SourceHistoryRecord {
	t.Helper()
	v, err := cmdHistoryList(ctx, 99, map[string]any{})
	if err != nil {
		t.Fatalf("list failed: %v", err)
	}
	return v.([]SourceHistoryRecord)
}
