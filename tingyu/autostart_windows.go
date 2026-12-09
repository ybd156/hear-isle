//go:build windows

package main

// 开机自启（仅 Windows）：写 HKCU\Software\Microsoft\Windows\CurrentVersion\Run，
// 只影响当前用户，不需要管理员权限；命令里带当前进程的完整参数，重启后配置不丢。

import (
	"fmt"
	"os/exec"
	"strings"
)

const autostartRunKey = `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
const autostartValueName = "tingyu"

func autostartSupported() bool { return true }

func autostartCommand() string {
	return fmt.Sprintf(`"%s" %s`, autostartExe, autostartArgs)
}

// autostartState 读注册表，返回是否已启用与当前登记的命令。
func autostartState() (bool, string) {
	out, err := exec.Command("reg", "query", autostartRunKey, "/v", autostartValueName).Output()
	if err != nil {
		return false, ""
	}
	for _, line := range strings.Split(string(out), "\n") {
		fields := strings.Fields(line)
		if len(fields) >= 3 && strings.EqualFold(fields[0], autostartValueName) {
			idx := strings.Index(line, "REG_SZ")
			if idx >= 0 {
				return true, strings.TrimSpace(line[idx+len("REG_SZ"):])
			}
		}
	}
	return false, ""
}

func autostartEnable() error {
	cmd := exec.Command("reg", "add", autostartRunKey, "/v", autostartValueName, "/t", "REG_SZ", "/d", autostartCommand(), "/f")
	if out, err := cmd.CombinedOutput(); err != nil {
		return fmt.Errorf("写注册表失败: %v %s", err, strings.TrimSpace(string(out)))
	}
	return nil
}

func autostartDisable() error {
	cmd := exec.Command("reg", "delete", autostartRunKey, "/v", autostartValueName, "/f")
	if out, err := cmd.CombinedOutput(); err != nil {
		msg := strings.TrimSpace(string(out))
		// 本来就没登记，视为成功
		if strings.Contains(msg, "unable to find") || strings.Contains(msg, "找不到") {
			return nil
		}
		return fmt.Errorf("删注册表项失败: %v %s", err, msg)
	}
	return nil
}
