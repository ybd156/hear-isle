package main

import (
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strings"
	"sync"
)

const (
	// defaultLogMaxBytes 单个日志文件的大小上限：8 MiB。
	defaultLogMaxBytes int64 = 8 << 20
	// defaultLogKeep 轮转保留的文件总数（当前文件 + keep-1 个备份）。
	defaultLogKeep = 5
	// logFileMode 日志文件权限。
	logFileMode os.FileMode = 0o644
	// logTailChunk Tail 反向回读时的分块大小。
	logTailChunk int64 = 32 << 10
	// logTailMaxRead Tail 单次最多回读的字节数，避免超大文件吃光内存。
	logTailMaxRead = 4 << 20
)

// LogFile 是带大小轮转的日志文件写入器，内部用互斥锁保证并发写安全。
// 轮转命名：app.log -> app.log.1 -> ... -> app.log.<keep-1>，最老的备份被丢弃。
type LogFile struct {
	mu       sync.Mutex
	path     string
	maxBytes int64
	keep     int
	f        *os.File
	size     int64
}

// OpenLogFile 打开（或创建）日志文件。父目录不存在时自动创建；
// maxBytes<=0 使用默认 8 MiB，keep<=0 使用默认 5。
func OpenLogFile(path string, maxBytes int64, keep int) (*LogFile, error) {
	if strings.TrimSpace(path) == "" {
		return nil, errors.New("logfile: 日志文件路径为空")
	}
	if maxBytes <= 0 {
		maxBytes = defaultLogMaxBytes
	}
	if keep <= 0 {
		keep = defaultLogKeep
	}
	if dir := filepath.Dir(path); dir != "" && dir != "." {
		if err := os.MkdirAll(dir, 0o755); err != nil {
			return nil, fmt.Errorf("logfile: 创建日志目录 %s: %w", dir, err)
		}
	}
	f, err := os.OpenFile(path, os.O_CREATE|os.O_WRONLY|os.O_APPEND, logFileMode)
	if err != nil {
		return nil, fmt.Errorf("logfile: 打开 %s: %w", path, err)
	}
	lf := &LogFile{path: path, maxBytes: maxBytes, keep: keep, f: f}
	if st, err := f.Stat(); err == nil {
		lf.size = st.Size()
	}
	return lf, nil
}

// Write 实现 io.Writer。写入前若「当前大小 + 本次长度」超过上限就轮转；
// 轮转失败时退化为继续写原文件，不把日志问题升级成服务故障。
func (l *LogFile) Write(p []byte) (int, error) {
	if l == nil {
		return 0, errors.New("logfile: nil LogFile")
	}
	l.mu.Lock()
	defer l.mu.Unlock()
	if l.f == nil {
		f, err := os.OpenFile(l.path, os.O_CREATE|os.O_WRONLY|os.O_APPEND, logFileMode)
		if err != nil {
			return 0, fmt.Errorf("logfile: 重新打开 %s: %w", l.path, err)
		}
		l.f = f
		if st, err := f.Stat(); err == nil {
			l.size = st.Size()
		}
	}
	if len(p) > 0 && l.maxBytes > 0 && l.size+int64(len(p)) > l.maxBytes {
		// rotateLocked 失败时已经尝试重开原文件；失败也只降级，不返回轮转错误。
		_ = l.rotateLocked()
		if l.f == nil {
			return 0, fmt.Errorf("logfile: 轮转后无法打开 %s", l.path)
		}
	}
	n, err := l.f.Write(p)
	l.size += int64(n)
	return n, err
}

// rotateLocked 调用方必须持有 l.mu。
func (l *LogFile) rotateLocked() error {
	if l.f != nil {
		_ = l.f.Close()
		l.f = nil
	}
	if l.keep <= 1 {
		f, err := os.OpenFile(l.path, os.O_CREATE|os.O_WRONLY|os.O_TRUNC, logFileMode)
		if err != nil {
			return l.reopenAppendLocked(err)
		}
		l.f = f
		l.size = 0
		return nil
	}
	// 先丢掉最老的备份，再从后往前挪，避免相互覆盖。
	_ = os.Remove(fmt.Sprintf("%s.%d", l.path, l.keep-1))
	for i := l.keep - 2; i >= 1; i-- {
		src := fmt.Sprintf("%s.%d", l.path, i)
		if _, err := os.Stat(src); err != nil {
			if os.IsNotExist(err) {
				continue
			}
			return l.reopenAppendLocked(err)
		}
		if err := os.Rename(src, fmt.Sprintf("%s.%d", l.path, i+1)); err != nil {
			return l.reopenAppendLocked(err)
		}
	}
	if err := os.Rename(l.path, l.path+".1"); err != nil && !os.IsNotExist(err) {
		return l.reopenAppendLocked(err)
	}
	f, err := os.OpenFile(l.path, os.O_CREATE|os.O_WRONLY|os.O_TRUNC, logFileMode)
	if err != nil {
		return l.reopenAppendLocked(err)
	}
	l.f = f
	l.size = 0
	return nil
}

// reopenAppendLocked 轮转失败后的降级：重新以追加方式打开原文件，继续写入。
func (l *LogFile) reopenAppendLocked(cause error) error {
	if f, err := os.OpenFile(l.path, os.O_CREATE|os.O_WRONLY|os.O_APPEND, logFileMode); err == nil {
		l.f = f
		if st, statErr := f.Stat(); statErr == nil {
			l.size = st.Size()
		}
	}
	return cause
}

// Close 关闭底层文件；可重复调用。
func (l *LogFile) Close() error {
	if l == nil {
		return nil
	}
	l.mu.Lock()
	defer l.mu.Unlock()
	if l.f == nil {
		return nil
	}
	err := l.f.Close()
	l.f = nil
	l.size = 0
	return err
}

// Tail 返回当前日志文件末尾的 n 行（不含行尾换行符）；n<=0 时取 200 行。
// 只读当前文件，不跨轮转备份。
func (l *LogFile) Tail(n int) ([]string, error) {
	if n <= 0 {
		n = 200
	}
	if l == nil {
		return nil, nil
	}
	l.mu.Lock()
	path := l.path
	if l.f != nil {
		_ = l.f.Sync()
	}
	l.mu.Unlock()

	f, err := os.Open(path)
	if err != nil {
		if os.IsNotExist(err) {
			return nil, nil
		}
		return nil, err
	}
	defer f.Close()
	st, err := f.Stat()
	if err != nil {
		return nil, err
	}
	size := st.Size()
	if size == 0 {
		return nil, nil
	}

	pos := size
	buf := make([]byte, 0, 4096)
	for pos > 0 && len(buf) < logTailMaxRead {
		readSize := logTailChunk
		if readSize > pos {
			readSize = pos
		}
		pos -= readSize
		chunk := make([]byte, readSize)
		if _, err := f.ReadAt(chunk, pos); err != nil && err != io.EOF {
			return nil, err
		}
		buf = append(chunk, buf...)
		if strings.Count(string(buf), "\n") > n {
			break
		}
	}
	reachedStart := pos == 0

	text := string(buf)
	text = strings.TrimSuffix(text, "\n")
	if text == "" {
		return nil, nil
	}
	lines := strings.Split(text, "\n")
	for i := range lines {
		lines[i] = strings.TrimSuffix(lines[i], "\r")
	}
	if !reachedStart {
		// 第一行是从文件中途截断的，丢弃。
		if len(lines) <= 1 {
			return nil, nil
		}
		lines = lines[1:]
	}
	if len(lines) > n {
		lines = lines[len(lines)-n:]
	}
	return lines, nil
}
