package main

// 可选组件：镜像里不带 ffmpeg（它是 GPL 二进制，不随镜像分发），
// 用户在设置页点「安装」时才下载一份静态构建到 <data>/tools/ffmpeg。
// 装好之后 a.ff() 会自动找到它，转码立刻可用；没装就退化成「只能播浏览器原生支持的格式」。

import (
	"compress/gzip"
	"context"
	"fmt"
	"io"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"time"
)

// ffmpegStaticURL：eugeneware/ffmpeg-static 的 linux x64 静态构建（单文件，不依赖 glibc）。
const ffmpegStaticURL = "https://github.com/eugeneware/ffmpeg-static/releases/download/b6.0/ffmpeg-linux-x64.gz"

type toolInstall struct {
	mu       sync.Mutex
	running  bool
	err      string
	started  time.Time
	finished time.Time
}

var ffmpegInstall toolInstall

// toolsDir 放在数据目录下（<data>/tools），容器重建后仍在。
func (a *API) toolsDir() string {
	return filepath.Join(filepath.Dir(a.db.path), "tools")
}

// ff 返回当前可用的 ffmpeg 路径：启动时探测到的优先，其次用户装到 <data>/tools 的那份。
func (a *API) ff() string {
	if a.ffmpeg != "" {
		return a.ffmpeg
	}
	p := filepath.Join(a.toolsDir(), "ffmpeg")
	if st, err := os.Stat(p); err == nil && !st.IsDir() {
		return p
	}
	return ""
}

func toolVersion(ctx context.Context, bin string, args ...string) string {
	if bin == "" {
		return ""
	}
	c, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	out, err := exec.CommandContext(c, bin, args...).Output()
	if err != nil && len(out) == 0 {
		return ""
	}
	line := strings.TrimSpace(strings.SplitN(string(out), "\n", 2)[0])
	if len(line) > 120 {
		line = line[:120]
	}
	return line
}

// handleToolsStatus 给设置页用：ffmpeg / node 装没装、版本、正在装没有。
func (a *API) handleToolsStatus(w http.ResponseWriter, r *http.Request) {
	ff := a.ff()
	node, nodeErr := exec.LookPath("node")

	ffmpegInstall.mu.Lock()
	installing, installErr := ffmpegInstall.running, ffmpegInstall.err
	ffmpegInstall.mu.Unlock()

	writeJSON(w, 200, map[string]any{
		"ffmpeg": map[string]any{
			"installed":  ff != "",
			"path":       ff,
			"version":    toolVersion(r.Context(), ff, "-version"),
			"installing": installing,
			"error":      installErr,
			"url":        ffmpegStaticURL,
			"note":       "转码 APE/WMA/DSF 等浏览器放不了的格式要用它；不装也能听 flac/mp3",
		},
		"node": map[string]any{
			"installed": nodeErr == nil,
			"path":      node,
			"version":   toolVersion(r.Context(), node, "-v"),
			"note":      "洛雪自定义源脚本要靠 node 跑；内置源不需要",
		},
	})
}

// handleToolsInstall 下载并安装 ffmpeg（后台线程，前端轮询 status）。
func (a *API) handleToolsInstall(w http.ResponseWriter, r *http.Request) {
	ffmpegInstall.mu.Lock()
	if ffmpegInstall.running {
		ffmpegInstall.mu.Unlock()
		writeErr(w, 409, "正在安装中，请稍候")
		return
	}
	ffmpegInstall.running = true
	ffmpegInstall.err = ""
	ffmpegInstall.started = time.Now()
	ffmpegInstall.mu.Unlock()

	go func() {
		err := downloadFFmpeg(a.toolsDir())
		ffmpegInstall.mu.Lock()
		ffmpegInstall.running = false
		ffmpegInstall.finished = time.Now()
		if err != nil {
			ffmpegInstall.err = err.Error()
		}
		ffmpegInstall.mu.Unlock()
	}()

	writeJSON(w, 200, map[string]any{"started": true})
}

// downloadFFmpeg 拉静态构建、解 gzip、落到 <dir>/ffmpeg（先写临时文件再 rename，避免半截文件）。
func downloadFFmpeg(dir string) error {
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return fmt.Errorf("建目录失败：%w", err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Minute)
	defer cancel()

	req, err := http.NewRequestWithContext(ctx, http.MethodGet, ffmpegStaticURL, nil)
	if err != nil {
		return err
	}
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		return fmt.Errorf("下载失败：%w", err)
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return fmt.Errorf("下载失败：HTTP %d", resp.StatusCode)
	}

	gz, err := gzip.NewReader(resp.Body)
	if err != nil {
		return fmt.Errorf("解压失败：%w", err)
	}
	defer gz.Close()

	tmp := filepath.Join(dir, "ffmpeg.tmp")
	f, err := os.OpenFile(tmp, os.O_CREATE|os.O_WRONLY|os.O_TRUNC, 0o755)
	if err != nil {
		return fmt.Errorf("写临时文件失败：%w", err)
	}
	if _, err := io.Copy(f, gz); err != nil {
		f.Close()
		os.Remove(tmp)
		return fmt.Errorf("写入失败：%w", err)
	}
	if err := f.Close(); err != nil {
		os.Remove(tmp)
		return fmt.Errorf("写入失败：%w", err)
	}
	if err := os.Chmod(tmp, 0o755); err != nil {
		return fmt.Errorf("设置权限失败：%w", err)
	}
	final := filepath.Join(dir, "ffmpeg")
	if err := os.Rename(tmp, final); err != nil {
		os.Remove(tmp)
		return fmt.Errorf("落盘失败：%w", err)
	}
	return nil
}
