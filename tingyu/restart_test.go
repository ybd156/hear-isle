package main

// 重启的单飞保护：并发两个请求会各起一个实例抢同一端口，
// 表现为「重启后服务没了」。这里只测判据本身（进程退出路径没法单测）。

import "testing"

func TestBeginRestartIsSingleFlight(t *testing.T) {
	restartInFlight.Store(false)
	defer restartInFlight.Store(false)

	if !beginRestart() {
		t.Fatal("第一次调用应拿到重启权")
	}
	if beginRestart() {
		t.Fatal("第二次调用不该再拿到重启权")
	}
	// 拿不到时 handler 要回 409，这里顺带确认判据可复位（异常分支用）
	restartInFlight.Store(false)
	if !beginRestart() {
		t.Fatal("复位后应能重新拿到重启权")
	}
}
