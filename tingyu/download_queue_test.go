package main

import "testing"

// 批量下载的队列语义：整单先登记成「排队中」，worker 取到才转「下载中」。
// 前端就是靠这个状态把「还有 N 首在等」画在下载页上的。
func TestDLQueuePendingThenPromote(t *testing.T) {
	r := newDLRegistry()
	task := r.Enqueue(downloadMeta{Source: "netease", ID: "1", Name: "排队的一首"})
	if task.State != dlTaskPending {
		t.Fatalf("刚登记应为 pending，实际 %q", task.State)
	}
	if task.QueuedAt == 0 {
		t.Fatal("排队中的任务应记下 queuedAt，界面要显示等了多久")
	}
	snap := r.List()
	if len(snap) != 1 || snap[0]["state"] != dlTaskPending {
		t.Fatalf("List 应能看到排队中的任务，实际 %#v", snap)
	}
	if n := r.Pending(); n != 1 {
		t.Fatalf("Pending() = %d，期望 1", n)
	}

	if !r.promote(task) {
		t.Fatal("排队中的任务应该能转成下载中")
	}
	if task.State != dlTaskRunning || task.StartedAt == 0 {
		t.Fatalf("promote 后应为 running 且有 startedAt，实际 %q/%d", task.State, task.StartedAt)
	}
	if n := r.Pending(); n != 0 {
		t.Fatalf("转成下载中后 Pending() 应为 0，实际 %d", n)
	}

	task.done("/music/在线/a.flac", 2048)
	if task.State != dlTaskDone || task.Path == "" {
		t.Fatalf("done 后应为 done 且有路径，实际 %q/%q", task.State, task.Path)
	}
	if r.promote(task) {
		t.Fatal("已结束的任务不该再被 promote")
	}
}

// 取消：排队中的直接标失败，worker 取到后必须跳过。
func TestDLQueueCancelPending(t *testing.T) {
	r := newDLRegistry()
	task := r.Enqueue(downloadMeta{Source: "netease", ID: "2", Name: "要取消的"})
	if !r.Cancel(task.ID) {
		t.Fatal("排队中的任务应该能取消")
	}
	if task.State != dlTaskFailed {
		t.Fatalf("取消后应为 failed，实际 %q", task.State)
	}
	if task.Error == "" {
		t.Fatal("取消也要写原因，否则下载页只显示一个空失败")
	}
	if !task.isCancelled() {
		t.Fatal("isCancelled 应为 true，worker 靠它跳过这首")
	}
	if r.Cancel(task.ID) {
		t.Fatal("已结束的任务再取消应返回 false")
	}
	if r.promote(task) {
		t.Fatal("被取消的任务不能再被 worker 转成下载中")
	}
}

// 「只用自定义源取链」的判定：开关打开 + 该源确实启用脚本才生效。
// 没配脚本的源必须放行，否则用户一开开关就会发现那些源全都播不了。
func TestLXOnlyGate(t *testing.T) {
	env := newTestEnv(t)
	rt := newLXRuntime(t.TempDir())
	if rt.store == nil {
		t.Fatalf("自定义源仓库没建起来: %v", rt.storeErr)
	}
	entry, err := rt.store.Add("测试脚本", []byte("// test"), lxScriptMeta{}, lxTestSources())
	if err != nil {
		t.Fatalf("Add: %v", err)
	}
	if _, err := rt.store.SetEnabled(entry.ID, "wy", true); err != nil {
		t.Fatalf("SetEnabled: %v", err)
	}
	env.api.lx = rt

	if env.api.lxOnlyFor("netease") {
		t.Fatal("设置里还没打开开关，不该生效")
	}
	s := env.db.Settings()
	s.LXOnly = true
	env.db.SetSettings(s)

	if !env.api.lxOnlyFor("netease") {
		t.Fatal("开关打开且 wy 有启用脚本时，netease 应该只走自定义源")
	}
	if !env.api.lxOnlyFor("wy") {
		t.Fatal("洛雪缩写 wy 是同一个源，也该判为只用自定义源")
	}
	if env.api.lxOnlyFor("kuwo") {
		t.Fatal("kuwo 没有启用任何脚本，不该被这条开关拦住")
	}
	if env.api.lxOnlyFor("local") {
		t.Fatal("不支持的源应返回 false，交给原链路报错")
	}
}

// 批量下载接口的基本校验：空列表要明确报错，别起一个空队列。
func TestDownloadBatchRejectsEmpty(t *testing.T) {
	env := newTestEnv(t)
	code, raw := env.do(t, "POST", "/api/online/download/batch", env.token, map[string]any{"items": []any{}})
	if code != 400 {
		t.Fatalf("空 items 应回 400，实际 %d %s", code, raw)
	}
	code, raw = env.do(t, "POST", "/api/online/download/batch", env.token, map[string]any{"items": []any{
		map[string]any{"name": "没有源和 id"},
	}})
	if code != 400 {
		t.Fatalf("全都没有 source/id 时应回 400，实际 %d %s", code, raw)
	}
}
