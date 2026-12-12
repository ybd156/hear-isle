package main

import (
	"testing"
	"time"
)

// 扫描此前没有「停」：大库全量扫描要跑几分钟，误点或改了目录结构只能干等或重启。
// 这里钉住两条：①没在扫时 Stop 要老实返回 false；②停止收尾**不许**做删除清理。

func TestScanStopIdleReturnsFalse(t *testing.T) {
	env := newTestEnv(t)
	if env.sc.Stop() {
		t.Fatal("没有扫描在跑时 Stop 应返回 false，否则界面会误报「正在停止」")
	}
	st := env.sc.State()
	if st.Stopping || st.Cancelled {
		t.Fatalf("空转状态不该带停止标记: %+v", st)
	}
}

// 停一次扫描不能把「还没扫到」的曲目当成「文件已删除」清掉——
// seen 里只有扫过的文件，此时若走 prune，库会瞬间掉一半。
func TestScanCancelledKeepsLibrary(t *testing.T) {
	env := newTestEnv(t)
	tracks, _, _ := env.db.Snapshot()
	if len(tracks) == 0 {
		t.Fatal("前置条件：测试库应已入库若干曲目")
	}

	env.sc.finishCancelled(time.Now().Add(-3*time.Second), 100, 7)

	st := env.sc.State()
	if st.Running {
		t.Fatal("停止收尾后 Running 必须为 false，否则界面永远转圈")
	}
	if !st.Cancelled {
		t.Fatal("停止收尾后应标记 cancelled，界面才能提示「已停止」")
	}
	if st.Done != 7 || st.Total != 100 {
		t.Fatalf("停止时应保留「扫到 7/100」的真实进度，实际 %d/%d", st.Done, st.Total)
	}
	if st.Removed != 0 {
		t.Fatalf("停止不应报删除数，实际 %d", st.Removed)
	}

	after, _, _ := env.db.Snapshot()
	if len(after) != len(tracks) {
		t.Fatalf("停止扫描后曲目数变了：%d → %d（清理逻辑被误触发）", len(tracks), len(after))
	}
	if last := env.db.LastScan(); last.Total == 100 || last.Cancelled {
		t.Fatalf("半程结果不该写进 LastScan，实际 %+v", last)
	}
}

// 停止后还能立刻重新开扫：标志位必须被 start 复位，否则第二次扫描一开始就自杀。
func TestScanRestartsAfterCancel(t *testing.T) {
	env := newTestEnv(t)
	env.sc.finishCancelled(time.Now(), 10, 10)
	if !env.sc.Start() {
		t.Fatal("停止后应能重新启动扫描")
	}
	quiesceScanner(env.sc, 200*time.Millisecond)
	if st := env.sc.State(); st.Running {
		t.Fatal("扫描应已跑完")
	}
}
