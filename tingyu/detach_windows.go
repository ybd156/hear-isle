//go:build windows

package main

import (
	"os/exec"
	"syscall"
)

// detachProcess 让子进程脱离当前控制台、当前作业对象独立运行：
// 父进程退出后新实例继续活着。
//
// CREATE_BREAKAWAY_FROM_JOB 是必须的：本进程的子进程默认会继承父进程所在的
// 作业对象，而主进程的作业对象带「最后一个句柄关闭就杀光成员」。不加这个标志，
// 自重启拉起的新实例会在旧进程退出的瞬间被内核一起收掉。
func detachProcess(cmd *exec.Cmd) {
	const (
		createNewProcessGroup  = 0x00000200
		detachedProcess        = 0x00000008
		createBreakawayFromJob = 0x01000000
	)
	cmd.SysProcAttr = &syscall.SysProcAttr{
		HideWindow:    true,
		CreationFlags: createNewProcessGroup | detachedProcess | createBreakawayFromJob,
	}
}
