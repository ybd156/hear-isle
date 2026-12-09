//go:build !windows

package main

import "os/exec"

// 非 Windows 平台没有「控制台窗口」与作业对象的概念：全部退化为空操作，
// 退出回收交给进程组信号。

func applyWindowless(cmd *exec.Cmd) {}

func trackChild(cmd *exec.Cmd) {}

func killTree(cmd *exec.Cmd) {
	if cmd == nil || cmd.Process == nil {
		return
	}
	_ = cmd.Process.Kill()
	_, _ = cmd.Process.Wait()
}

func consoleAttached() bool { return true }
