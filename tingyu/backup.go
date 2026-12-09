package main

import (
	"archive/zip"
	"encoding/json"
	"fmt"
	"io"
	"io/fs"
	"log"
	"os"
	"path"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"time"
)

// backupStateFiles 是要纳入备份的数据目录顶层状态文件；缺失的会被静默跳过。
// secret.key 必须和 library.json 同进同出：库里存的是加密口令，少了它这些
// 口令（Subsonic token / 兼容层 SHA-256 校验）就再也还原不出来。
var backupStateFiles = []string{"library.json", "playlists.json", "settings.json", "users.json", "secret.key"}

const (
	backupFilePrefix    = "backup-"
	backupFileSuffix    = ".zip"
	backupTimeLayout    = "20060102-150405"
	backupCoverMaxDepth = 2 // covers/ 下最多允许 2 层子目录
	backupDefaultKeep   = 10
)

// BackupInfo 描述 backupDir 里的一个备份包。
type BackupInfo struct {
	Name    string
	Path    string
	Size    int64
	ModTime time.Time
}

// BackupNow 把 dataDir 的状态文件与 covers/ 打成 backup-<时间>.zip 放到 backupDir，
// 并按时间倒序只保留最新 keep 个（keep<=0 时默认 10）。返回 zip 的绝对路径。
func BackupNow(dataDir, backupDir string, keep int) (string, error) {
	absData, err := filepath.Abs(dataDir)
	if err != nil {
		return "", fmt.Errorf("backup: resolve data dir %q: %w", dataDir, err)
	}
	if _, err := os.Stat(absData); err != nil {
		return "", fmt.Errorf("backup: stat data dir %q: %w", absData, err)
	}
	absBackup, err := filepath.Abs(backupDir)
	if err != nil {
		return "", fmt.Errorf("backup: resolve backup dir %q: %w", backupDir, err)
	}
	if err := os.MkdirAll(absBackup, 0o755); err != nil {
		return "", fmt.Errorf("backup: create backup dir %q: %w", absBackup, err)
	}
	if keep <= 0 {
		keep = backupDefaultKeep
	}

	zipPath := uniqueBackupPath(filepath.Join(absBackup, backupFilePrefix+time.Now().Format(backupTimeLayout)+backupFileSuffix))
	tmp := zipPath + ".part"
	if err := writeBackupZip(tmp, absData); err != nil {
		os.Remove(tmp)
		return "", err
	}
	if err := os.Rename(tmp, zipPath); err != nil {
		os.Remove(tmp)
		return "", fmt.Errorf("backup: rename %q -> %q: %w", tmp, zipPath, err)
	}
	pruneBackups(absBackup, keep)
	return zipPath, nil
}

// ListBackups 列出 backupDir 下的备份包，按时间倒序（同时间按文件名倒序）。
// backupDir 不存在时返回空列表而不是错误，便于 UI 首次渲染。
func ListBackups(backupDir string) ([]BackupInfo, error) {
	entries, err := os.ReadDir(backupDir)
	if err != nil {
		if os.IsNotExist(err) {
			return nil, nil
		}
		return nil, fmt.Errorf("backup: list %q: %w", backupDir, err)
	}
	out := make([]BackupInfo, 0, len(entries))
	for _, e := range entries {
		name := e.Name()
		if e.IsDir() || !strings.HasPrefix(name, backupFilePrefix) || !strings.HasSuffix(name, backupFileSuffix) {
			continue
		}
		info, err := e.Info()
		if err != nil {
			continue
		}
		out = append(out, BackupInfo{
			Name:    name,
			Path:    filepath.Join(backupDir, name),
			Size:    info.Size(),
			ModTime: info.ModTime(),
		})
	}
	sort.Slice(out, func(i, j int) bool {
		if !out[i].ModTime.Equal(out[j].ModTime) {
			return out[i].ModTime.After(out[j].ModTime)
		}
		return out[i].Name > out[j].Name
	})
	return out, nil
}

// RestoreBackup 校验后把 zip 内容写回 dataDir。
// 校验先行：必须含 library.json，所有 .json 条目都必须是合法 JSON，且不得出现 zip-slip；
// 任一条失败即整体中止，不动任何文件。校验通过后，四个顶层状态文件写盘前会改名为
// <name>.before-restore-<时间戳> 保留，covers/ 里的文件直接覆盖。返回被恢复的相对路径。
func RestoreBackup(zipPath, dataDir string) (restored []string, err error) {
	absData, err := filepath.Abs(dataDir)
	if err != nil {
		return nil, fmt.Errorf("backup: resolve data dir %q: %w", dataDir, err)
	}
	zr, err := zip.OpenReader(zipPath)
	if err != nil {
		return nil, fmt.Errorf("backup: open %q: %w", zipPath, err)
	}
	defer zr.Close()

	type restoreItem struct {
		entry *zip.File
		rel   string
	}
	items := make([]restoreItem, 0, len(zr.File))
	hasLibrary := false
	for _, f := range zr.File {
		if strings.HasSuffix(f.Name, "/") {
			continue // 目录条目本身不需要落盘
		}
		rel, err := safeZipRel(f.Name)
		if err != nil {
			return nil, fmt.Errorf("backup: restore %q: %w", zipPath, err)
		}
		target := filepath.Join(absData, rel)
		if !withinDir(absData, target) {
			return nil, fmt.Errorf("backup: restore %q: zip-slip entry %q escapes data dir", zipPath, f.Name)
		}
		if rel == "library.json" {
			hasLibrary = true
		}
		if strings.HasSuffix(strings.ToLower(rel), ".json") {
			rc, err := f.Open()
			if err != nil {
				return nil, fmt.Errorf("backup: read zip entry %q: %w", f.Name, err)
			}
			body, err := io.ReadAll(io.LimitReader(rc, 512<<20))
			rc.Close()
			if err != nil {
				return nil, fmt.Errorf("backup: read zip entry %q: %w", f.Name, err)
			}
			if !json.Valid(body) {
				return nil, fmt.Errorf("backup: restore %q: entry %q is not valid JSON, aborting", zipPath, f.Name)
			}
		}
		items = append(items, restoreItem{entry: f, rel: rel})
	}
	if !hasLibrary {
		return nil, fmt.Errorf("backup: restore %q: archive has no library.json, aborting", zipPath)
	}

	stamp := time.Now().Format(backupTimeLayout)
	restored = make([]string, 0, len(items))
	for _, it := range items {
		target := filepath.Join(absData, it.rel)
		if err := os.MkdirAll(filepath.Dir(target), 0o755); err != nil {
			return restored, fmt.Errorf("backup: restore mkdir %q: %w", filepath.Dir(target), err)
		}
		if isBackupStateFile(it.rel) {
			if st, err := os.Stat(target); err == nil && !st.IsDir() {
				old := uniqueSuffixedPath(target + ".before-restore-" + stamp)
				if err := os.Rename(target, old); err != nil {
					return restored, fmt.Errorf("backup: keep previous %q: %w", target, err)
				}
			}
		}
		if err := extractZipEntry(it.entry, target); err != nil {
			return restored, err
		}
		restored = append(restored, filepath.ToSlash(it.rel))
	}
	return restored, nil
}

// AutoBackupLoop 先立刻备份一次，之后每 interval 备份一次，失败只记日志。
// interval<=0 时返回空操作的 stop。stop 幂等。
func AutoBackupLoop(dataDir, backupDir string, interval time.Duration, keep int) (stop func()) {
	if interval <= 0 {
		return func() {}
	}
	done := make(chan struct{})
	var once sync.Once
	go func() {
		run := func() {
			// 单次备份失败不该把整个定时器带走：这里兜住 panic，
			// 下一轮照常重试（否则一次异常就永久停止自动备份）。
			defer recoverG("auto-backup")
			p, err := BackupNow(dataDir, backupDir, keep)
			if err != nil {
				log.Printf("backup: auto backup failed: %v", err)
				return
			}
			log.Printf("backup: auto backup written: %s", p)
		}
		run()
		tk := time.NewTicker(interval)
		defer tk.Stop()
		for {
			select {
			case <-done:
				return
			case <-tk.C:
				run()
			}
		}
	}()
	return func() {
		once.Do(func() { close(done) })
	}
}

// writeBackupZip 在 dst 生成备份包；缺失的状态文件跳过，covers/ 只收深度不超过
// backupCoverMaxDepth 层的文件（covers/a/b/c.jpg 收，covers/a/b/c/d.jpg 不收）。
func writeBackupZip(dst, dataDir string) error {
	f, err := os.Create(dst)
	if err != nil {
		return fmt.Errorf("backup: create zip %q: %w", dst, err)
	}
	zw := zip.NewWriter(f)
	fail := func(err error) error {
		zw.Close()
		f.Close()
		return err
	}
	for _, name := range backupStateFiles {
		src := filepath.Join(dataDir, name)
		info, err := os.Stat(src)
		if err != nil {
			if os.IsNotExist(err) {
				continue
			}
			return fail(fmt.Errorf("backup: stat %q: %w", src, err))
		}
		if !info.Mode().IsRegular() {
			continue
		}
		if err := addZipFile(zw, src, name, info); err != nil {
			return fail(err)
		}
	}
	covers := filepath.Join(dataDir, "covers")
	if st, err := os.Stat(covers); err == nil && st.IsDir() {
		err := filepath.WalkDir(covers, func(p string, d fs.DirEntry, err error) error {
			if err != nil {
				return err
			}
			rel, rerr := filepath.Rel(covers, p)
			if rerr != nil {
				return rerr
			}
			if d.IsDir() {
				if rel != "." && relDepth(rel) > backupCoverMaxDepth {
					return filepath.SkipDir
				}
				return nil
			}
			if relDepth(rel) > backupCoverMaxDepth {
				return nil
			}
			info, ierr := d.Info()
			if ierr != nil {
				return ierr
			}
			return addZipFile(zw, p, path.Join("covers", filepath.ToSlash(rel)), info)
		})
		if err != nil {
			return fail(fmt.Errorf("backup: walk covers %q: %w", covers, err))
		}
	}
	if err := zw.Close(); err != nil {
		f.Close()
		return fmt.Errorf("backup: finalize zip %q: %w", dst, err)
	}
	if err := f.Close(); err != nil {
		return fmt.Errorf("backup: close zip %q: %w", dst, err)
	}
	return nil
}

func addZipFile(zw *zip.Writer, src, name string, info fs.FileInfo) error {
	hdr, err := zip.FileInfoHeader(info)
	if err != nil {
		return fmt.Errorf("backup: zip header %q: %w", name, err)
	}
	hdr.Name = name
	hdr.Method = zip.Deflate
	w, err := zw.CreateHeader(hdr)
	if err != nil {
		return fmt.Errorf("backup: zip create %q: %w", name, err)
	}
	in, err := os.Open(src)
	if err != nil {
		return fmt.Errorf("backup: open %q: %w", src, err)
	}
	defer in.Close()
	if _, err := io.Copy(w, in); err != nil {
		return fmt.Errorf("backup: copy %q into zip: %w", src, err)
	}
	return nil
}

func pruneBackups(dir string, keep int) {
	list, err := ListBackups(dir)
	if err != nil {
		log.Printf("backup: prune list %q: %v", dir, err)
		return
	}
	if len(list) <= keep {
		return
	}
	for _, info := range list[keep:] {
		if err := os.Remove(info.Path); err != nil && !os.IsNotExist(err) {
			log.Printf("backup: prune remove %q: %v", info.Path, err)
		}
	}
}

func uniqueBackupPath(p string) string {
	if _, err := os.Stat(p); os.IsNotExist(err) {
		return p
	}
	stem := strings.TrimSuffix(p, backupFileSuffix)
	for i := 2; ; i++ {
		cand := fmt.Sprintf("%s-%d%s", stem, i, backupFileSuffix)
		if _, err := os.Stat(cand); os.IsNotExist(err) {
			return cand
		}
	}
}

func uniqueSuffixedPath(p string) string {
	if _, err := os.Stat(p); os.IsNotExist(err) {
		return p
	}
	for i := 2; ; i++ {
		cand := fmt.Sprintf("%s-%d", p, i)
		if _, err := os.Stat(cand); os.IsNotExist(err) {
			return cand
		}
	}
}

// safeZipRel 归一化 zip 内条目名；拒绝绝对路径、.. 回溯与盘符/ADS 冒号。
func safeZipRel(name string) (string, error) {
	slash := filepath.ToSlash(name)
	if slash == "" {
		return "", fmt.Errorf("empty entry name")
	}
	if strings.HasPrefix(slash, "/") {
		return "", fmt.Errorf("absolute entry path %q", name)
	}
	clean := path.Clean(slash)
	if clean == "." || clean == ".." || strings.HasPrefix(clean, "../") {
		return "", fmt.Errorf("unsafe entry path %q", name)
	}
	if strings.Contains(clean, ":") {
		return "", fmt.Errorf("unsafe entry path %q", name)
	}
	return filepath.FromSlash(clean), nil
}

func withinDir(base, target string) bool {
	rel, err := filepath.Rel(base, target)
	if err != nil {
		return false
	}
	return rel != ".." && !strings.HasPrefix(rel, ".."+string(os.PathSeparator))
}

func isBackupStateFile(rel string) bool {
	for _, name := range backupStateFiles {
		if rel == name {
			return true
		}
	}
	return false
}

func extractZipEntry(f *zip.File, target string) error {
	rc, err := f.Open()
	if err != nil {
		return fmt.Errorf("backup: read zip entry %q: %w", f.Name, err)
	}
	defer rc.Close()
	tmp := target + ".restore-tmp"
	out, err := os.OpenFile(tmp, os.O_CREATE|os.O_TRUNC|os.O_WRONLY, 0o644)
	if err != nil {
		return fmt.Errorf("backup: create %q: %w", tmp, err)
	}
	if _, err := io.Copy(out, rc); err != nil {
		out.Close()
		os.Remove(tmp)
		return fmt.Errorf("backup: write %q: %w", tmp, err)
	}
	if err := out.Close(); err != nil {
		os.Remove(tmp)
		return fmt.Errorf("backup: close %q: %w", tmp, err)
	}
	if err := os.Rename(tmp, target); err != nil {
		os.Remove(tmp)
		return fmt.Errorf("backup: install %q: %w", target, err)
	}
	return nil
}

// relDepth 返回相对路径的目录层数（a.jpg -> 0，a/b.jpg -> 1，a/b/c.jpg -> 2）。
func relDepth(rel string) int {
	dir := path.Dir(filepath.ToSlash(rel))
	if dir == "." || dir == "/" {
		return 0
	}
	return strings.Count(dir, "/") + 1
}
