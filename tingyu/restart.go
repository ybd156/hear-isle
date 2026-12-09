package main

// 监听地址在线修改 + 进程自重启。
// 端口存在 <data>/runtime.json：启动时若命令行没显式覆盖，就用文件里的值；
// 重启走「起一个脱离父进程的子进程 + 当前进程退出」，避免守护进程缺失时服务停住。

import (
	"encoding/json"
	"fmt"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"sync/atomic"
	"time"
)

// restartInFlight 保证同一时刻只有一个重启在跑：两个并发请求会各起一个
// 新实例，抢同一个端口 —— 一个绑上、另一个立刻退出，日志里看像「重启后
// 又没了」，而且旧进程可能已经关掉监听。
var restartInFlight atomic.Bool

// beginRestart 返回 true 表示本次调用拿到了重启权（整个进程生命周期只用一次）。
func beginRestart() bool { return restartInFlight.CompareAndSwap(false, true) }

type runtimeConfig struct {
	Addr    string `json:"addr"`
	TLSAddr string `json:"tlsAddr"`
}

func runtimeConfigPath(dir string) string { return filepath.Join(dir, "runtime.json") }

func loadRuntimeConfig(dir string) runtimeConfig {
	var c runtimeConfig
	b, err := os.ReadFile(runtimeConfigPath(dir))
	if err != nil {
		return c
	}
	_ = json.Unmarshal(b, &c)
	return c
}

func saveRuntimeConfig(dir string, c runtimeConfig) error {
	b, err := json.MarshalIndent(c, "", "  ")
	if err != nil {
		return err
	}
	p := runtimeConfigPath(dir)
	tmp := p + ".tmp"
	if err := os.WriteFile(tmp, b, 0o644); err != nil {
		return err
	}
	return os.Rename(tmp, p)
}

// validListen 校验 "host:port" 或 ":port"；端口必须在 1..65535。
func validListen(s string) bool {
	s = strings.TrimSpace(s)
	if s == "" {
		return false
	}
	host, port, err := net.SplitHostPort(s)
	if err != nil {
		return false
	}
	if host != "" && net.ParseIP(host) == nil && host != "localhost" {
		return false
	}
	n, err := strconv.Atoi(port)
	return err == nil && n > 0 && n < 65536
}

func (a *API) handleNetListenSet(w http.ResponseWriter, r *http.Request) {
	var body struct {
		Addr    string `json:"addr"`
		TLSAddr string `json:"tlsAddr"`
	}
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<14)).Decode(&body); err != nil {
		writeErr(w, http.StatusBadRequest, "请求体不是合法 JSON")
		return
	}
	addr := strings.TrimSpace(body.Addr)
	tlsAddr := strings.TrimSpace(body.TLSAddr)
	if !validListen(addr) {
		writeErr(w, http.StatusBadRequest, "HTTP 监听地址格式不对，应形如 :52100 或 0.0.0.0:52100")
		return
	}
	if tlsAddr != "" && !validListen(tlsAddr) {
		writeErr(w, http.StatusBadRequest, "HTTPS 监听地址格式不对，应形如 :52101")
		return
	}
	if tlsAddr != "" && tlsAddr == addr {
		writeErr(w, http.StatusBadRequest, "HTTP 与 HTTPS 不能监听同一个端口")
		return
	}
	cfg := runtimeConfig{Addr: addr, TLSAddr: tlsAddr}
	if err := saveRuntimeConfig(a.dataDir(), cfg); err != nil {
		writeErr(w, http.StatusInternalServerError, "写入 runtime.json 失败: "+err.Error())
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"addr":            addr,
		"tlsAddr":         tlsAddr,
		"saved":           true,
		"restartRequired": true,
		"restartUrl":      "/api/system/restart",
	})
}

// handleSystemRestart 起一个脱离父进程的新实例，随后当前进程退出。
func (a *API) handleSystemRestart(w http.ResponseWriter, r *http.Request) {
	if !beginRestart() {
		writeErr(w, http.StatusConflict, "重启已在执行中，请等几秒再刷新")
		return
	}
	exe, err := os.Executable()
	if err != nil {
		restartInFlight.Store(false) // 没真开始，别把后续请求永久挡在 409
		writeErr(w, http.StatusInternalServerError, "取不到的当前程序路径: "+err.Error())
		return
	}
	args := append([]string{}, os.Args[1:]...)
	cmd := exec.Command(exe, args...)
	cmd.Dir = filepath.Dir(exe)
	cmd.Stdout = nil
	cmd.Stderr = nil
	cmd.Stdin = nil
	a.runShutdown()
	detachProcess(cmd)
	if err := cmd.Start(); err != nil {
		// 此时监听已经关掉了（runShutdown 在前面，否则新进程抢不到端口）。
		// 留着半死的进程比退出更糟：先把库落盘，再用非零码退出，
		// 有守护进程的部署能自动拉起，没有的也能从日志看出「需要手工启动」。
		logf("[restart] 启动新进程失败，本进程退出：%v", err)
		writeErr(w, http.StatusInternalServerError, fmt.Sprintf("启动新进程失败: %v（服务已停止，请手动启动）", err))
		if a.db != nil {
			a.db.Save()
		}
		go func() { time.Sleep(300 * time.Millisecond); os.Exit(1) }()
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"restarting": true, "pid": cmd.Process.Pid})
	go func() {
		time.Sleep(600 * time.Millisecond)
		// os.Exit 会跳过所有 defer：这里必须自己把库落盘，
		// 否则重启前最后一次改动（新增/删除/歌单）会丢。
		if a.db != nil {
			a.db.Save()
		}
		os.Exit(0)
	}()
}

// handleNetListenGet 回当前监听与文件里保存的值。
func (a *API) handleNetListenGet(w http.ResponseWriter, r *http.Request) {
	saved := loadRuntimeConfig(a.dataDir())
	writeJSON(w, http.StatusOK, map[string]any{
		"running": map[string]any{"addr": a.httpAddr, "tlsAddr": a.tlsAddr},
		"saved":   map[string]any{"addr": saved.Addr, "tlsAddr": saved.TLSAddr},
	})
}

// applyRuntimeConfig 供 main 在 flag 解析后调用：命令行没显式给值时才用 runtime.json。
func applyRuntimeConfig(c *config, dir string, addrExplicit, tlsExplicit bool) {
	rc := loadRuntimeConfig(dir)
	if rc.Addr == "" && rc.TLSAddr == "" {
		return
	}
	if !addrExplicit && rc.Addr != "" && validListen(rc.Addr) {
		c.Addr = rc.Addr
	}
	if !tlsExplicit && rc.TLSAddr != "" && validListen(rc.TLSAddr) {
		c.TLSAddr = rc.TLSAddr
	}
}
