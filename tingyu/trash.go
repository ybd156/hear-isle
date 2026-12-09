package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"syscall"
	"time"
)

const (
	trashMetaSuffix   = ".meta.json"
	trashDefaultPurge = 30 * 24 * time.Hour
)

// renameFn 是移动文件的钩子，测试可替换它来模拟跨盘 EXDEV。
var renameFn = os.Rename

// TrashEntry 描述回收站里的一个文件。
type TrashEntry struct {
	ID           string    `json:"id"`
	OriginalPath string    `json:"originalPath"`
	StoredPath   string    `json:"storedPath"`
	Size         int64     `json:"size"`
	DeletedAt    time.Time `json:"deletedAt"`
	GUID         string    `json:"guid"`
}

// MoveToTrash 把 srcPath 移到 <trashDir>/<yyyymmdd>/<unixnano>-<basename>，
// 跨盘时退化为 copy+remove，并写同名 .meta.json 元数据。ID 即文件名里的 unixnano。
func MoveToTrash(trashDir, srcPath, guid string) (TrashEntry, error) {
	entry := TrashEntry{GUID: guid, DeletedAt: time.Now()}
	absSrc, err := filepath.Abs(srcPath)
	if err != nil {
		return entry, fmt.Errorf("trash: resolve source %q: %w", srcPath, err)
	}
	info, err := os.Stat(absSrc)
	if err != nil {
		return entry, fmt.Errorf("trash: stat source %q: %w", absSrc, err)
	}
	if !info.Mode().IsRegular() {
		return entry, fmt.Errorf("trash: source %q is not a regular file", absSrc)
	}
	absTrash, err := filepath.Abs(trashDir)
	if err != nil {
		return entry, fmt.Errorf("trash: resolve trash dir %q: %w", trashDir, err)
	}
	dayDir := filepath.Join(absTrash, time.Now().Format("20060102"))
	if err := os.MkdirAll(dayDir, 0o755); err != nil {
		return entry, fmt.Errorf("trash: create day dir %q: %w", dayDir, err)
	}

	base := filepath.Base(absSrc)
	ts := time.Now().UnixNano()
	var id int64 = ts
	var stored string
	for i := int64(0); ; i++ {
		stored = filepath.Join(dayDir, fmt.Sprintf("%d-%s", ts+i, base))
		if _, err := os.Lstat(stored); os.IsNotExist(err) {
			id = ts + i
			break
		}
		if i > 1000 {
			return entry, fmt.Errorf("trash: no free name for %q in %q", absSrc, dayDir)
		}
	}
	if err := movePath(absSrc, stored); err != nil {
		return entry, fmt.Errorf("trash: move %q -> %q: %w", absSrc, stored, err)
	}
	entry.ID = fmt.Sprintf("%d", id)
	entry.OriginalPath = absSrc
	entry.StoredPath = stored
	entry.Size = info.Size()
	if err := writeTrashMeta(stored, entry); err != nil {
		return entry, err
	}
	return entry, nil
}

// ListTrash 扫描回收站元数据，按 DeletedAt 倒序返回；损坏条目不列入，用 bad 计数。
func ListTrash(trashDir string) ([]TrashEntry, int, error) {
	absTrash, err := filepath.Abs(trashDir)
	if err != nil {
		return nil, 0, fmt.Errorf("trash: resolve trash dir %q: %w", trashDir, err)
	}
	if _, err := os.Stat(absTrash); err != nil {
		if os.IsNotExist(err) {
			return nil, 0, nil
		}
		return nil, 0, fmt.Errorf("trash: stat trash dir %q: %w", absTrash, err)
	}
	out := []TrashEntry{}
	bad := 0
	err = filepath.WalkDir(absTrash, func(p string, d os.DirEntry, walkErr error) error {
		if walkErr != nil {
			return walkErr
		}
		if d.IsDir() || !strings.HasSuffix(d.Name(), trashMetaSuffix) {
			return nil
		}
		body, rerr := os.ReadFile(p)
		if rerr != nil {
			bad++
			return nil
		}
		var e TrashEntry
		if uerr := json.Unmarshal(body, &e); uerr != nil || e.ID == "" || e.StoredPath == "" || e.OriginalPath == "" {
			bad++
			return nil
		}
		out = append(out, e)
		return nil
	})
	if err != nil {
		return out, bad, fmt.Errorf("trash: scan %q: %w", absTrash, err)
	}
	sort.Slice(out, func(i, j int) bool {
		if !out[i].DeletedAt.Equal(out[j].DeletedAt) {
			return out[i].DeletedAt.After(out[j].DeletedAt)
		}
		return out[i].ID > out[j].ID
	})
	return out, bad, nil
}

// RestoreFromTrash 按 ID 找回条目；目标路径已存在则报错不覆盖。恢复后删除元数据与空的日期目录。
func RestoreFromTrash(trashDir, id string) (TrashEntry, error) {
	var entry TrashEntry
	absTrash, err := filepath.Abs(trashDir)
	if err != nil {
		return entry, fmt.Errorf("trash: resolve trash dir %q: %w", trashDir, err)
	}
	metaPath, err := findTrashMeta(absTrash, id)
	if err != nil {
		return entry, err
	}
	body, err := os.ReadFile(metaPath)
	if err != nil {
		return entry, fmt.Errorf("trash: read meta %q: %w", metaPath, err)
	}
	if err := json.Unmarshal(body, &entry); err != nil {
		return entry, fmt.Errorf("trash: decode meta %q: %w", metaPath, err)
	}
	if entry.OriginalPath == "" || entry.StoredPath == "" {
		return entry, fmt.Errorf("trash: meta %q is missing paths", metaPath)
	}
	if _, err := os.Stat(entry.OriginalPath); err == nil {
		return entry, fmt.Errorf("trash: target %q already exists: refusing to overwrite", entry.OriginalPath)
	} else if !os.IsNotExist(err) {
		return entry, fmt.Errorf("trash: stat target %q: %w", entry.OriginalPath, err)
	}
	if _, err := os.Stat(entry.StoredPath); err != nil {
		return entry, fmt.Errorf("trash: stored file %q: %w", entry.StoredPath, err)
	}
	if err := os.MkdirAll(filepath.Dir(entry.OriginalPath), 0o755); err != nil {
		return entry, fmt.Errorf("trash: create target dir %q: %w", filepath.Dir(entry.OriginalPath), err)
	}
	if err := movePath(entry.StoredPath, entry.OriginalPath); err != nil {
		return entry, fmt.Errorf("trash: restore %q -> %q: %w", entry.StoredPath, entry.OriginalPath, err)
	}
	if err := os.Remove(metaPath); err != nil && !os.IsNotExist(err) {
		return entry, fmt.Errorf("trash: remove meta %q: %w", metaPath, err)
	}
	// 日期目录空了就清掉；非空时 os.Remove 报错属正常，不视为恢复失败。
	os.Remove(filepath.Dir(entry.StoredPath))
	return entry, nil
}

// PurgeTrash 清掉 DeletedAt 早于 now-olderThan 的条目（含元数据），olderThan<=0 时按 30 天。
// 返回删除条目数、释放字节数与首个错误。
func PurgeTrash(trashDir string, olderThan time.Duration) (n int, bytes int64, err error) {
	if olderThan <= 0 {
		olderThan = trashDefaultPurge
	}
	absTrash, aerr := filepath.Abs(trashDir)
	if aerr != nil {
		return 0, 0, fmt.Errorf("trash: resolve trash dir %q: %w", trashDir, aerr)
	}
	entries, _, lerr := ListTrash(absTrash)
	if lerr != nil {
		return 0, 0, lerr
	}
	cutoff := time.Now().Add(-olderThan)
	var firstErr error
	dirs := map[string]struct{}{}
	for _, e := range entries {
		if !e.DeletedAt.Before(cutoff) {
			continue
		}
		size := e.Size
		if st, serr := os.Stat(e.StoredPath); serr == nil {
			size = st.Size()
		}
		if rerr := os.Remove(e.StoredPath); rerr != nil && !os.IsNotExist(rerr) {
			if firstErr == nil {
				firstErr = fmt.Errorf("trash: purge stored %q: %w", e.StoredPath, rerr)
			}
			continue
		}
		meta := e.StoredPath + trashMetaSuffix
		if rerr := os.Remove(meta); rerr != nil && !os.IsNotExist(rerr) {
			if firstErr == nil {
				firstErr = fmt.Errorf("trash: purge meta %q: %w", meta, rerr)
			}
			continue
		}
		n++
		bytes += size
		dirs[filepath.Dir(e.StoredPath)] = struct{}{}
	}
	for d := range dirs {
		os.Remove(d)
	}
	return n, bytes, firstErr
}

// movePath 先尝试 rename，遇到跨盘错误退化为 copy+remove。
func movePath(src, dst string) error {
	err := renameFn(src, dst)
	if err == nil {
		return nil
	}
	if !isCrossDeviceError(err) {
		return err
	}
	if cerr := copyFileContents(src, dst); cerr != nil {
		return fmt.Errorf("cross-device copy: %w", cerr)
	}
	if rerr := os.Remove(src); rerr != nil {
		return fmt.Errorf("cross-device remove source: %w", rerr)
	}
	return nil
}

func copyFileContents(src, dst string) error {
	in, err := os.Open(src)
	if err != nil {
		return fmt.Errorf("open %q: %w", src, err)
	}
	defer in.Close()
	st, err := in.Stat()
	if err != nil {
		return fmt.Errorf("stat %q: %w", src, err)
	}
	out, err := os.OpenFile(dst, os.O_CREATE|os.O_TRUNC|os.O_WRONLY, st.Mode().Perm())
	if err != nil {
		return fmt.Errorf("create %q: %w", dst, err)
	}
	if _, err := io.Copy(out, in); err != nil {
		out.Close()
		os.Remove(dst)
		return fmt.Errorf("copy %q -> %q: %w", src, dst, err)
	}
	if err := out.Sync(); err != nil {
		out.Close()
		os.Remove(dst)
		return fmt.Errorf("sync %q: %w", dst, err)
	}
	if err := out.Close(); err != nil {
		os.Remove(dst)
		return fmt.Errorf("close %q: %w", dst, err)
	}
	return nil
}

// isCrossDeviceError 判断 rename 失败是否属于跨盘（Windows ERROR_NOT_SAME_DEVICE=17，Unix EXDEV=18）。
func isCrossDeviceError(err error) bool {
	var errno syscall.Errno
	if errors.As(err, &errno) {
		switch uint32(errno) {
		case 17, 18:
			return true
		}
	}
	msg := strings.ToLower(err.Error())
	for _, needle := range []string{"different disk", "not same device", "cross-device", "invalid cross-device link"} {
		if strings.Contains(msg, needle) {
			return true
		}
	}
	return false
}

func writeTrashMeta(stored string, e TrashEntry) error {
	body, err := json.MarshalIndent(e, "", "  ")
	if err != nil {
		return fmt.Errorf("trash: encode meta for %q: %w", stored, err)
	}
	metaPath := stored + trashMetaSuffix
	tmp := metaPath + ".tmp"
	if err := os.WriteFile(tmp, append(body, '\n'), 0o644); err != nil {
		return fmt.Errorf("trash: write meta %q: %w", tmp, err)
	}
	if err := os.Rename(tmp, metaPath); err != nil {
		os.Remove(tmp)
		return fmt.Errorf("trash: install meta %q: %w", metaPath, err)
	}
	return nil
}

func findTrashMeta(trashDir, id string) (string, error) {
	if id == "" {
		return "", fmt.Errorf("trash: empty id")
	}
	if strings.ContainsAny(id, `/\`) || strings.Contains(id, "..") {
		return "", fmt.Errorf("trash: invalid id %q", id)
	}
	var found string
	err := filepath.WalkDir(trashDir, func(p string, d os.DirEntry, walkErr error) error {
		if walkErr != nil {
			return walkErr
		}
		if d.IsDir() || !strings.HasSuffix(d.Name(), trashMetaSuffix) {
			return nil
		}
		// 元数据文件名形如 <id>-<basename>.meta.json，取第一段与 id 精确比对。
		stem := strings.TrimSuffix(d.Name(), trashMetaSuffix)
		if idOf(stem) != id {
			return nil
		}
		found = p
		return filepath.SkipAll
	})
	if err != nil {
		return "", fmt.Errorf("trash: scan %q: %w", trashDir, err)
	}
	if found == "" {
		return "", fmt.Errorf("trash: entry %q not found in %q", id, trashDir)
	}
	return found, nil
}

func idOf(stem string) string {
	if i := strings.IndexByte(stem, '-'); i > 0 {
		return stem[:i]
	}
	return stem
}
