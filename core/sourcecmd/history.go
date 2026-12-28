package sourcecmd

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"time"

	"linplayer/core/bus"
	"linplayer/core/config"
	"linplayer/core/paths"
)

const sourceHistoryMax = 200

// SourceHistoryRecord 单条网盘 / 文件浏览源（如夸克网盘）的本地观看记录。
// 持久化于 userdata/source_history.json，供 Windows 与 Android 双端共享结构。
type SourceHistoryRecord struct {
	ServerID   string          `json:"server_id"`
	ServerName string          `json:"server_name"`
	SourceKind string          `json:"source_kind"`
	FileID     string          `json:"file_id"`
	Name       string          `json:"name"`
	DirPath    string          `json:"dir_path,omitempty"`
	PosSecs    float64         `json:"pos_secs"`
	DurSecs    float64         `json:"dur_secs"`
	Finished   bool            `json:"finished"`
	UpdatedAt  int64           `json:"updated_at"` // Unix 毫秒
	Raw        json.RawMessage `json:"raw,omitempty"`
}

var sourceHistMu sync.Mutex

func sourceHistoryFile() string {
	root := paths.Root()
	if root == "" {
		return ""
	}
	return filepath.Join(root, "source_history.json")
}

// loadSourceHistoryLocked 始终从磁盘读取最新列表，保证 Windows 独立播放进程与主窗口实时同步。
func loadSourceHistoryLocked() []SourceHistoryRecord {
	p := sourceHistoryFile()
	if p == "" {
		return nil
	}
	b, err := os.ReadFile(p)
	if err != nil || len(b) == 0 {
		return nil
	}
	var list []SourceHistoryRecord
	if json.Unmarshal(b, &list) != nil {
		return nil
	}
	return list
}

func writeSourceHistoryLocked(list []SourceHistoryRecord) error {
	p := sourceHistoryFile()
	if p == "" {
		return nil
	}
	if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
		return err
	}
	if list == nil {
		list = []SourceHistoryRecord{}
	}
	b, err := json.MarshalIndent(list, "", "  ")
	if err != nil {
		return err
	}
	tmp, err := os.CreateTemp(filepath.Dir(p), ".source-history-*.tmp")
	if err != nil {
		return err
	}
	tmpPath := tmp.Name()
	if _, err := tmp.Write(b); err != nil {
		_ = tmp.Close()
		_ = os.Remove(tmpPath)
		return err
	}
	if err := tmp.Close(); err != nil {
		_ = os.Remove(tmpPath)
		return err
	}
	if err := os.Rename(tmpPath, p); err != nil {
		// Windows 目标已存在时 Rename 可能报错，兜底覆盖写
		_ = os.Remove(p)
		if err2 := os.Rename(tmpPath, p); err2 != nil {
			_ = os.Remove(tmpPath)
			return err2
		}
	}
	return nil
}

func normHistServer(s string) string {
	return strings.TrimRight(strings.TrimSpace(s), "/")
}

func cmdHistorySave(_ context.Context, _ int64, a map[string]any) (any, error) {
	fileID := strings.TrimSpace(str(a, "file_id"))
	if fileID == "" {
		return nil, bus.NewErr(bus.EInvalid, "缺少 file_id")
	}
	srvID := normHistServer(str(a, "server_id"))
	srvName := strings.TrimSpace(str(a, "server_name"))
	kind := strings.ToLower(strings.TrimSpace(str(a, "source_kind")))
	if srvID != "" {
		if acc := config.Current().Resolve(srvID); acc != nil {
			srvID = normHistServer(acc.Server)
			if srvName == "" {
				srvName = acc.DisplayName()
			}
			if kind == "" {
				kind = strings.ToLower(acc.SourceKind())
			}
		}
	}
	if srvName == "" {
		if kind == "local" {
			srvName = "本机文件夹"
		} else {
			srvName = "夸克网盘"
		}
	}
	if kind == "" {
		kind = "quark"
	}

	name := strings.TrimSpace(str(a, "name"))
	dirPath := strings.TrimSpace(str(a, "dir_path"))
	pos := num(a, "pos_secs")
	if pos < 0 {
		pos = 0
	}
	dur := num(a, "dur_secs")
	if dur < 0 {
		dur = 0
	}
	finished, hasFinished := a["finished"].(bool)
	if !hasFinished && dur > 60 && pos >= dur*0.92 {
		finished = true
	}

	var rawBytes json.RawMessage
	if rawVal, ok := a["raw"]; ok && rawVal != nil {
		if b, err := json.Marshal(rawVal); err == nil && len(b) > 0 && string(b) != "null" {
			rawBytes = b
		}
	}

	sourceHistMu.Lock()
	defer sourceHistMu.Unlock()

	list := loadSourceHistoryLocked()
	var prev *SourceHistoryRecord
	kept := make([]SourceHistoryRecord, 0, len(list)+1)
	for i := range list {
		if normHistServer(list[i].ServerID) == srvID && list[i].FileID == fileID {
			cp := list[i]
			prev = &cp
			continue
		}
		kept = append(kept, list[i])
	}

	rec := SourceHistoryRecord{
		ServerID:   srvID,
		ServerName: srvName,
		SourceKind: kind,
		FileID:     fileID,
		Name:       name,
		DirPath:    dirPath,
		PosSecs:    pos,
		DurSecs:    dur,
		Finished:   finished,
		UpdatedAt:  time.Now().UnixMilli(),
		Raw:        rawBytes,
	}
	if prev != nil {
		if rec.Name == "" {
			rec.Name = prev.Name
		}
		if rec.DirPath == "" {
			rec.DirPath = prev.DirPath
		}
		if rec.ServerName == "" {
			rec.ServerName = prev.ServerName
		}
		if rec.SourceKind == "" {
			rec.SourceKind = prev.SourceKind
		}
		if len(rec.Raw) == 0 {
			rec.Raw = prev.Raw
		}
		if rec.DurSecs <= 0 && prev.DurSecs > 0 {
			rec.DurSecs = prev.DurSecs
		}
		if hasFinished && finished && rec.PosSecs <= 0 && prev.PosSecs > 0 {
			rec.PosSecs = prev.PosSecs
		}
	}
	if rec.Name == "" {
		rec.Name = fileID
	}

	out := make([]SourceHistoryRecord, 0, len(kept)+1)
	out = append(out, rec)
	out = append(out, kept...)
	if len(out) > sourceHistoryMax {
		out = out[:sourceHistoryMax]
	}
	if err := writeSourceHistoryLocked(out); err != nil {
		return nil, bus.NewErr(bus.EInternal, "保存网盘播放记录失败: %v", err)
	}
	return rec, nil
}

func cmdHistoryList(_ context.Context, _ int64, a map[string]any) (any, error) {
	filterSrv := normHistServer(str(a, "server_id"))
	includeFinished := true
	if v, ok := a["include_finished"].(bool); ok {
		includeFinished = v
	}
	limit := int(num(a, "limit"))
	if limit <= 0 || limit > sourceHistoryMax {
		limit = 60
	}

	sourceHistMu.Lock()
	list := loadSourceHistoryLocked()
	sourceHistMu.Unlock()

	sort.SliceStable(list, func(i, j int) bool {
		return list[i].UpdatedAt > list[j].UpdatedAt
	})

	out := make([]SourceHistoryRecord, 0, len(list))
	for _, r := range list {
		if filterSrv != "" && normHistServer(r.ServerID) != filterSrv {
			continue
		}
		if !includeFinished && r.Finished {
			continue
		}
		out = append(out, r)
		if len(out) >= limit {
			break
		}
	}
	return out, nil
}

func cmdHistoryDelete(_ context.Context, _ int64, a map[string]any) (any, error) {
	fileID := strings.TrimSpace(str(a, "file_id"))
	if fileID == "" {
		return nil, bus.NewErr(bus.EInvalid, "缺少 file_id")
	}
	srvID := normHistServer(str(a, "server_id"))

	sourceHistMu.Lock()
	defer sourceHistMu.Unlock()

	list := loadSourceHistoryLocked()
	kept := make([]SourceHistoryRecord, 0, len(list))
	for _, r := range list {
		if r.FileID == fileID && (srvID == "" || normHistServer(r.ServerID) == srvID) {
			continue
		}
		kept = append(kept, r)
	}
	if err := writeSourceHistoryLocked(kept); err != nil {
		return nil, bus.NewErr(bus.EInternal, "删除网盘播放记录失败: %v", err)
	}
	return map[string]any{"ok": true}, nil
}

func cmdHistoryClear(_ context.Context, _ int64, a map[string]any) (any, error) {
	srvID := normHistServer(str(a, "server_id"))

	sourceHistMu.Lock()
	defer sourceHistMu.Unlock()

	if srvID == "" {
		if err := writeSourceHistoryLocked([]SourceHistoryRecord{}); err != nil {
			return nil, bus.NewErr(bus.EInternal, "清空网盘播放记录失败: %v", err)
		}
		return map[string]any{"ok": true}, nil
	}

	list := loadSourceHistoryLocked()
	kept := make([]SourceHistoryRecord, 0, len(list))
	for _, r := range list {
		if normHistServer(r.ServerID) == srvID {
			continue
		}
		kept = append(kept, r)
	}
	if err := writeSourceHistoryLocked(kept); err != nil {
		return nil, bus.NewErr(bus.EInternal, "清空网盘播放记录失败: %v", err)
	}
	return map[string]any{"ok": true}, nil
}
