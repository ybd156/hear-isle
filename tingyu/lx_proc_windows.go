//go:build windows

package main

import (
	"os/exec"
	"strconv"
	"syscall"
)

// hiddenProcAttr Windows 下隐藏 node 子进程的控制台窗口。
// 这类平台专属逻辑必须放在 build-tag 文件里：Linux/NAS/Docker 构建时由
// lx_proc_other.go 提供空实现，主逻辑只调 hiddenProcAttr()。
//
// HideWindow 只保证 STARTF_USESHOWWINDOW=SW_HIDE；再补 CREATE_NO_WINDOW，
// 这样即使宿主自己是控制台程序，也不会给子进程分配控制台（双击运行时不闪黑窗）。
func hiddenProcAttr() *syscall.SysProcAttr {
	const createNoWindow = 0x08000000
	return &syscall.SysProcAttr{HideWindow: true, CreationFlags: createNoWindow}
}

// lxApplyHidden 是主逻辑唯一入口：Windows 上真正设置隐藏窗口。
func lxApplyHidden(cmd *exec.Cmd) {
	if cmd == nil {
		return
	}
	cmd.SysProcAttr = hiddenProcAttr()
}

// lxKillProcess 杀掉宿主整棵进程树。
// Windows 上 node 可能是 .cmd 垫片（cmd.exe /c node.cmd），只 Kill 父进程会留下
// 真正在监听的子进程，所以用 taskkill /T /F。
func lxKillProcess(cmd *exec.Cmd) {
	if cmd == nil || cmd.Process == nil {
		return
	}
	err := exec.Command("taskkill", "/PID", strconv.Itoa(cmd.Process.Pid), "/T", "/F").Run()
	if err != nil {
		_ = cmd.Process.Kill()
	}
}

// lxNodeFallbackPaths Windows 桌面端自带的 node（其他平台没有这个兜底）。
// 只在 SY_NODE 和 PATH 里的 node/nodejs 都找不到时才用。
func lxNodeFallbackPaths() []string {
	return []string{
		`C:\Users\Z\AppData\Roaming\dsh-desktop\harness\.desktop-bin\node.cmd`,
	}
}
