//go:build !windows

package main

import (
	"os/exec"
	"syscall"
)

// hiddenProcAttr 非 Windows 平台没有「隐藏窗口」这回事（Linux/NAS/Docker）。
func hiddenProcAttr() *syscall.SysProcAttr { return nil }

// lxApplyHidden 非 Windows 平台不需要隐藏窗口。
func lxApplyHidden(cmd *exec.Cmd) {}

// lxKillProcess 非 Windows 平台上宿主就是 node 本体，直接 Kill 即可。
func lxKillProcess(cmd *exec.Cmd) {
	if cmd != nil && cmd.Process != nil {
		_ = cmd.Process.Kill()
	}
}

// lxNodeFallbackPaths 非 Windows 平台没有额外的 node 兜底路径。
func lxNodeFallbackPaths() []string { return nil }
