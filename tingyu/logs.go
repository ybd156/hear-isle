package main

// 运行日志查看：把 tingyu.log 的尾部读出来给前端看，省得为了看一行原因去开终端。
// 只读、只暴露尾部 N 行，不做下载/搜索整个文件——那是 journalctl 的活。

import (
	"io"
	"net/http"
	"os"
	"strconv"
	"strings"
	"sync/atomic"
)

// logPath 由 main 在启动时写入（-log-file 或 data/tingyu.log）。
var logPath atomic.Value // string

// SetLogPath 记录当前进程实际在写的日志文件，供 handleLogs 读取。
func SetLogPath(p string) { logPath.Store(strings.TrimSpace(p)) }

// currentLogPath 返回日志文件路径；没配置时返回空串。
func currentLogPath() string {
	v, _ := logPath.Load().(string)
	return v
}

const (
	logTailWindow = 512 << 10 // 只读文件末尾 512KB，几十万行的日志也不会把内存吃满
	logTailMax    = 2000      // 一次最多返回 2000 行
)

// handleLogs 返回日志尾部：
//
//	GET /api/logs?lines=200&q=preview
//
// lines 默认 200（上限 2000），q 为不区分大小写的子串过滤。
func (a *API) handleLogs(w http.ResponseWriter, r *http.Request) {
	path := currentLogPath()
	if path == "" {
		writeErr(w, 409, "没有配置日志文件（-log-file）")
		return
	}
	n := 200
	if v := r.URL.Query().Get("lines"); v != "" {
		if x, err := strconv.Atoi(v); err == nil && x > 0 {
			n = x
		}
	}
	if n > logTailMax {
		n = logTailMax
	}
	q := strings.TrimSpace(r.URL.Query().Get("q"))

	lines, err := tailFileLines(path, logTailWindow)
	if err != nil {
		writeErr(w, 500, "读日志失败："+err.Error())
		return
	}
	if q != "" {
		lq := strings.ToLower(q)
		kept := lines[:0]
		for _, ln := range lines {
			if strings.Contains(strings.ToLower(ln), lq) {
				kept = append(kept, ln)
			}
		}
		lines = kept
	}
	total := len(lines)
	if total > n {
		lines = lines[total-n:]
	}
	writeJSON(w, 200, map[string]any{
		"file":  path,
		"lines": lines,
		"total": total,
		"shown": len(lines),
	})
}

// tailFileLines 读文件末尾 maxBytes，按行拆开（第一行可能是被截断的半行，丢掉）。
func tailFileLines(path string, maxBytes int64) ([]string, error) {
	f, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	st, err := f.Stat()
	if err != nil {
		return nil, err
	}
	off := int64(0)
	if st.Size() > maxBytes {
		off = st.Size() - maxBytes
	}
	if _, err := f.Seek(off, io.SeekStart); err != nil {
		return nil, err
	}
	b, err := io.ReadAll(f)
	if err != nil {
		return nil, err
	}
	s := string(b)
	if off > 0 {
		if i := strings.IndexByte(s, '\n'); i >= 0 {
			s = s[i+1:]
		}
	}
	s = strings.TrimRight(s, "\r\n")
	if s == "" {
		return []string{}, nil
	}
	return strings.Split(strings.ReplaceAll(s, "\r\n", "\n"), "\n"), nil
}
