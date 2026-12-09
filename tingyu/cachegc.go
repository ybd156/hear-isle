package main

// 本文件只放「可测的库函数」：封面缓存 GC、tee 分片清理、磁盘余量。
// 刻意不注册任何 HTTP 路由（api.go 由别人维护），接线时直接调这些函数即可。
//
// 平台相关部分拆到 build-tag 文件里（与 lx_proc_* 同一套习惯）：
//   - cachegc_windows.go：DiskFree（kernel32!GetDiskFreeSpaceExW）+ isLockedErr
//   - cachegc_other.go  ：非 Windows 的空实现，保证 NAS/Docker 也能编译
//
// 删除策略的核心：Windows 上文件可能正被播放/转码/杀毒占用，os.Remove 会返回
// ERROR_SHARING_VIOLATION。此时必须「跳过并计数」，绝不能整体返回错误——
// 否则一次清理就会因为一个正在试听的 .part 而全盘失败。

import (
	"fmt"
	"log"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync/atomic"
	"time"
)

// CacheStats 是缓存目录的一次快照。
type CacheStats struct {
	Files  int       // 常规文件个数（不含子目录）
	Bytes  int64     // 常规文件总字节
	Oldest time.Time // 最旧的 ModTime（空目录为零值）
	Newest time.Time // 最新的 ModTime（空目录为零值）
}

// cacheGCSkipped 记录因被占用/权限不足而跳过的文件数（进程内累计）。
var cacheGCSkipped atomic.Int64

// CacheGCSkipped 返回进程启动以来 GC 跳过的文件数，供 /api 状态展示。
// 被占用不是错误：下一轮 GC 会再试一次。
func CacheGCSkipped() int64 { return cacheGCSkipped.Load() }

// cacheFile 是 GC 的候选文件（路径 + 大小 + 修改时间）。
type cacheFile struct {
	path string
	size int64
	mod  time.Time
}

// CoverCacheStats 统计 dir 下常规文件的数量与总字节，以及 ModTime 跨度。
// 目录不存在按「空缓存」处理（0 值 + nil）：全新安装还没拉过封面是正常状态。
func CoverCacheStats(dir string) (CacheStats, error) {
	var st CacheStats
	if strings.TrimSpace(dir) == "" {
		return st, fmt.Errorf("cachegc: CoverCacheStats: 目录为空")
	}
	entries, err := os.ReadDir(dir)
	if err != nil {
		if os.IsNotExist(err) {
			return st, nil
		}
		return st, fmt.Errorf("cachegc: 读目录 %s: %w", dir, err)
	}
	for _, e := range entries {
		if !e.Type().IsRegular() {
			continue
		}
		fi, ierr := e.Info()
		if ierr != nil {
			continue // 统计期间被并发删掉，忽略
		}
		st.Files++
		st.Bytes += fi.Size()
		mt := fi.ModTime()
		if st.Oldest.IsZero() || mt.Before(st.Oldest) {
			st.Oldest = mt
		}
		if st.Newest.IsZero() || mt.After(st.Newest) {
			st.Newest = mt
		}
	}
	return st, nil
}

// PruneCoverCache 在封面缓存总量超过 maxBytes 时，按 ModTime 最旧优先删除，
// 直到总量降到 maxBytes 的 80% 以下（含 80%）。
//
//	maxBytes <= 0            不限量，直接返回 0,0,nil
//	minAge   > 0             只删比 now-minAge 更旧的文件，保护正在用的新封面
//
// 返回实际删除数与释放字节。被占用的文件跳过并计入 CacheGCSkipped()，
// 不影响其余文件的清理，也不返回错误。
func PruneCoverCache(dir string, maxBytes int64, minAge time.Duration) (removed int, freed int64, err error) {
	if maxBytes <= 0 {
		return 0, 0, nil
	}
	st, err := CoverCacheStats(dir)
	if err != nil {
		return 0, 0, err
	}
	if st.Bytes <= maxBytes {
		return 0, 0, nil
	}
	entries, err := os.ReadDir(dir)
	if err != nil {
		if os.IsNotExist(err) {
			return 0, 0, nil
		}
		return 0, 0, fmt.Errorf("cachegc: 读目录 %s: %w", dir, err)
	}
	files := make([]cacheFile, 0, len(entries))
	for _, e := range entries {
		if !e.Type().IsRegular() {
			continue
		}
		fi, ierr := e.Info()
		if ierr != nil {
			continue
		}
		files = append(files, cacheFile{
			path: filepath.Join(dir, e.Name()),
			size: fi.Size(),
			mod:  fi.ModTime(),
		})
	}
	// 最旧优先；同 ModTime 用路径兜底，保证顺序确定、测试可复算。
	sort.Slice(files, func(i, j int) bool {
		if files[i].mod.Equal(files[j].mod) {
			return files[i].path < files[j].path
		}
		return files[i].mod.Before(files[j].mod)
	})

	// 目标水位：maxBytes 的 80%。写成 maxBytes - maxBytes/5 避免 *8 溢出。
	target := maxBytes - maxBytes/5
	var cutoff time.Time
	if minAge > 0 {
		cutoff = time.Now().Add(-minAge)
	}

	total := st.Bytes
	skipped := 0
	for _, f := range files {
		if total <= target {
			break
		}
		if !cutoff.IsZero() && !f.mod.Before(cutoff) {
			continue // 新封面受保护：宁可不达标，也不删正在用的封面
		}
		if rerr := os.Remove(f.path); rerr != nil {
			if isLockedErr(rerr) {
				skipped++
				cacheGCSkipped.Add(1)
				continue
			}
			// 其它错误（路径消失、权限）同样不整体失败，记账后继续。
			skipped++
			cacheGCSkipped.Add(1)
			log.Printf("[cachegc] 删除封面 %s 失败: %v", f.path, rerr)
			continue
		}
		removed++
		freed += f.size
		total -= f.size
	}
	if skipped > 0 {
		log.Printf("[cachegc] 封面清理跳过 %d 个文件（进程内累计 %d）", skipped, CacheGCSkipped())
	}
	return removed, freed, nil
}

// CleanTeeParts 清理试听残留分片：
//   - dir 下所有 *.part 且 ModTime 早于 now-olderThan
//   - alsoOrphans 里给出的绝对路径（调用方保证不传正在播放的文件），按同样规则处理
//
// olderThan <= 0 时按 1 小时处理；dir 不存在视为没有分片（0,0,nil）。
// 被占用的分片跳过并计数，不影响其余清理。
func CleanTeeParts(dir string, olderThan time.Duration, alsoOrphans []string) (removed int, freed int64, err error) {
	if olderThan <= 0 {
		olderThan = time.Hour
	}
	cutoff := time.Now().Add(-olderThan)
	seen := make(map[string]bool, len(alsoOrphans)+8)
	skipped := 0

	removeOne := func(path string, fi os.FileInfo) {
		if rerr := os.Remove(path); rerr != nil {
			if isLockedErr(rerr) {
				skipped++
				cacheGCSkipped.Add(1)
				return
			}
			skipped++
			cacheGCSkipped.Add(1)
			log.Printf("[cachegc] 删除分片 %s 失败: %v", path, rerr)
			return
		}
		removed++
		freed += fi.Size()
	}

	if d := strings.TrimSpace(dir); d != "" {
		entries, rerr := os.ReadDir(d)
		switch {
		case rerr != nil && os.IsNotExist(rerr):
			// 没试听过就没有 tee 目录，不是错误
		case rerr != nil:
			return 0, 0, fmt.Errorf("cachegc: 读目录 %s: %w", d, rerr)
		default:
			for _, e := range entries {
				if !e.Type().IsRegular() || !strings.HasSuffix(e.Name(), ".part") {
					continue
				}
				p := filepath.Join(d, e.Name())
				seen[partKey(p)] = true
				fi, ierr := e.Info()
				if ierr != nil {
					continue
				}
				if !fi.ModTime().Before(cutoff) {
					continue
				}
				removeOne(p, fi)
			}
		}
	}

	for _, raw := range alsoOrphans {
		p := strings.TrimSpace(raw)
		if p == "" {
			continue
		}
		if abs, aerr := filepath.Abs(p); aerr == nil {
			p = abs
		}
		key := partKey(p)
		if seen[key] {
			continue // 目录扫描已经处理过（或已删）
		}
		seen[key] = true
		fi, serr := os.Stat(p)
		if serr != nil {
			continue // 已经不在了：目标已达成
		}
		if !fi.Mode().IsRegular() {
			continue
		}
		if !fi.ModTime().Before(cutoff) {
			continue
		}
		removeOne(p, fi)
	}
	if skipped > 0 {
		log.Printf("[cachegc] 分片清理跳过 %d 个文件（进程内累计 %d）", skipped, CacheGCSkipped())
	}
	return removed, freed, nil
}

// partKey 生成去重键：Windows 路径大小写不敏感。
func partKey(p string) string {
	return strings.ToLower(filepath.Clean(p))
}

// humanUnits 是 HumanBytes 的单位阶梯，最大到 TB。
var humanUnits = [...]string{"B", "KB", "MB", "GB", "TB"}

// HumanBytes 把字节数写成 "1.2 GB" 这种一位小数形式。
// 小于 1KB 不带小数（字节没有小数意义），往上每 1024 进一位。
func HumanBytes(n int64) string {
	if n < 1024 {
		return fmt.Sprintf("%d B", n)
	}
	f := float64(n)
	i := 0
	for f >= 1024 && i < len(humanUnits)-1 {
		f /= 1024
		i++
	}
	// 四舍五入到 1 位后如果顶到 1024（例如 1048575 → 1024.0 KB），再进一位。
	if f >= 1023.95 && i < len(humanUnits)-1 {
		f /= 1024
		i++
	}
	return fmt.Sprintf("%.1f %s", f, humanUnits[i])
}
