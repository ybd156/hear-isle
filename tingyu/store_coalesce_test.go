package main

import (
	"encoding/json"
	"os"
	"testing"
	"time"
)

// historyOnDisk 直接从库文件里数历史条数，绕开内存态。
func historyOnDisk(t *testing.T, db *DB) int {
	t.Helper()
	raw, err := os.ReadFile(db.path)
	if err != nil {
		if os.IsNotExist(err) {
			return 0
		}
		t.Fatalf("读库文件失败: %v", err)
	}
	var p persisted
	if err := json.Unmarshal(raw, &p); err != nil {
		t.Fatalf("解析库文件失败: %v", err)
	}
	return len(p.History)
}

// 历史记录必须合并落盘：一次播放就整库 Marshal + 写盘（持写锁）是「点一首歌全站卡一下」
// 的根源。这里锁住两个方向——窗口内不写盘，且改动最终一定会落地。
func TestHistorySaveIsCoalescedThenFlushed(t *testing.T) {
	db, err := OpenDB(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}

	db.AddHistory(HistoryEntry{User: "a", TrackID: "t1", At: 1000})
	db.AddHistory(HistoryEntry{User: "a", TrackID: "t2", At: 2000})
	if n := historyOnDisk(t, db); n != 0 {
		t.Fatalf("合并窗口内就落盘了（磁盘 %d 条）：播放仍在持写锁做整库 Marshal", n)
	}

	// 退出 / 重启 / 备份前只有 Save 这一条保证，它必须把攒着的改动一起写出去。
	db.Save()
	if n := historyOnDisk(t, db); n != 2 {
		t.Fatalf("Save 之后磁盘只有 %d 条历史，期望 2", n)
	}

	// 不调 Save 的路径也要能自己落地。
	db.AddHistory(HistoryEntry{User: "a", TrackID: "t3", At: 3000})
	time.Sleep(dbFlushDelay + 300*time.Millisecond)
	if n := historyOnDisk(t, db); n != 3 {
		t.Fatalf("合并窗口过后磁盘只有 %d 条历史，期望 3", n)
	}
}
