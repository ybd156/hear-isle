package main

import (
	"log"
	"net"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"time"
)

// sidecarProc 保管自动拉起的在线搜歌服务（Python + musicdl）进程。
type sidecarProc struct {
	cmd *exec.Cmd
	// token 是本次自动拉起时下发给 sidecar 的 API_TOKEN（crypto/rand 生成）。
	// 已经由用户自己起好的 sidecar 不会回填，调用方沿用配置里的值。
	token string
}

// autoStartSidecar 把 online/ 里的 sidecar 拉起来：用户只需要启动 tingyu 一个程序，
// 不用再单独开终端跑 Python、也不用把 53000 暴露到局域网（只绑 127.0.0.1）。
//
// 约定：
//   - SY_ONLINE_AUTOSTART=0 / false / off  关闭自动拉起
//   - SY_ONLINE_DIR  覆盖 sidecar 目录（默认：可执行文件上一级的 online/）
//   - SY_PYTHON      覆盖解释器（默认优先用 online/.venv 里的）
//   - 端口已在监听（用户自己起的）时不重复启动
func autoStartSidecar(onlineURL string, libRoots []string, token string) *sidecarProc {
	onlineURL = strings.TrimSpace(onlineURL)
	if onlineURL == "" {
		return nil
	}
	switch strings.ToLower(strings.TrimSpace(os.Getenv("SY_ONLINE_AUTOSTART"))) {
	case "0", "false", "off", "no":
		return nil
	}
	u, err := url.Parse(onlineURL)
	if err != nil {
		return nil
	}
	// 只接管本机 sidecar；指向远端说明用户自己管那台机器
	switch u.Hostname() {
	case "127.0.0.1", "localhost", "::1":
	default:
		return nil
	}
	port := u.Port()
	if port == "" {
		port = "53000"
	}
	addr := "127.0.0.1:" + port
	if conn, err := net.DialTimeout("tcp", addr, 250*time.Millisecond); err == nil {
		_ = conn.Close()
		log.Printf("[online] sidecar 已在 %s 运行，跳过自动启动", addr)
		return nil
	}

	// 自己拉起的 sidecar 一律带令牌：以前空令牌等于「不校验任何凭据」，
	// 任何本机进程都能调 /download 往曲库写文件。用户显式给了 -online-token 就沿用。
	token = strings.TrimSpace(token)
	if token == "" {
		token = randomHex(16)
	}

	dir := strings.TrimSpace(os.Getenv("SY_ONLINE_DIR"))
	if dir == "" {
		if exe, err := os.Executable(); err == nil {
			dir = filepath.Clean(filepath.Join(filepath.Dir(exe), "..", "online"))
		}
	}
	script := filepath.Join(dir, "service.py")
	if _, err := os.Stat(script); err != nil {
		log.Printf("[online] 没找到 %s，跳过自动启动（在线搜歌将不可用）", script)
		return nil
	}

	python := strings.TrimSpace(os.Getenv("SY_PYTHON"))
	if python == "" {
		for _, cand := range []string{
			filepath.Join(dir, ".venv", "Scripts", "python.exe"),
			filepath.Join(dir, ".venv", "bin", "python"),
		} {
			if _, err := os.Stat(cand); err == nil {
				python = cand
				break
			}
		}
	}
	if python == "" {
		python = "python"
	}

	cmd := exec.Command(python, script)
	cmd.Dir = dir
	applyWindowless(cmd)
	// 下载目录必须存在，否则 sidecar 写盘直接失败（表现为 /download 502）。
	// 默认放在第一个曲库根下的「在线」子目录：下完就在同一目录，扫描能直接收录。
	downloadDir := strings.TrimSpace(os.Getenv("SY_ONLINE_DOWNLOAD_DIR"))
	if downloadDir == "" && len(libRoots) > 0 && strings.TrimSpace(libRoots[0]) != "" {
		downloadDir = filepath.Join(libRoots[0], "在线")
	}
	if downloadDir != "" {
		_ = os.MkdirAll(downloadDir, 0o755)
	}
	env := append(os.Environ(), "PORT="+port, "LISTEN_HOST=127.0.0.1", "API_TOKEN="+token)
	if downloadDir != "" {
		env = append(env, "DOWNLOAD_DIR="+downloadDir)
	}
	cmd.Env = env
	if f, err := os.OpenFile(filepath.Join(dir, "_sidecar.log"), os.O_CREATE|os.O_WRONLY|os.O_APPEND, 0o644); err == nil {
		cmd.Stdout, cmd.Stderr = f, f
	}
	if err := cmd.Start(); err != nil {
		log.Printf("[online] 自动启动 sidecar 失败：%v", err)
		return nil
	}
	trackChild(cmd)
	log.Printf("[online] 已自动启动 sidecar（pid %d，127.0.0.1:%s）", cmd.Process.Pid, port)
	proc := &sidecarProc{cmd: cmd, token: token}

	go func() {
		defer recoverG("sidecar-probe")
		deadline := time.Now().Add(10 * time.Second)
		for time.Now().Before(deadline) {
			if conn, err := net.DialTimeout("tcp", addr, 300*time.Millisecond); err == nil {
				_ = conn.Close()
				log.Printf("[online] sidecar 已就绪")
				return
			}
			time.Sleep(200 * time.Millisecond)
		}
		log.Printf("[online] sidecar 10 秒内没起来，在线搜歌可能不可用（详见 online/_sidecar.log）")
	}()
	return proc
}

// Stop 在进程退出时收拾掉子进程，避免留下孤儿 Python。
func (s *sidecarProc) Stop() {
	if s == nil || s.cmd == nil || s.cmd.Process == nil {
		return
	}
	killTree(s.cmd)
	log.Printf("[online] sidecar 已停止")
}
