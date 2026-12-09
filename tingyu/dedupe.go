package main

import (
	"errors"
	"os"
	"path/filepath"
	"strconv"
	"strings"
)

// ErrTrackNotFound 表示按 id 找不到曲目，HTTP 层可以据此回 404。
var ErrTrackNotFound = errors.New("曲目不存在")

// dedupeKey 是"同一首歌"的判定键，与 reindexLocked 里决定 Hidden 的键逐字一致：
// 艺人 + 标题（都做小写/去空白归一）+ 时长按 5 秒一档。
//
// 为什么用它当"内容指纹"：scan.go 只记录了 size/mtime，并没有算文件内容 hash
// （整个仓库只有 subsonic.go 用 md5 做鉴权，没有内容摘要）。所以"同内容"只能用
// 现有去重依据来判定——而这恰好也是 UI 决定"哪条显示、哪条 Hidden"的依据。
// 删除必须按同一个键分组，否则删掉可见的那条之后，下一条 Hidden 副本会顶上来。
func dedupeKey(t *Track) string {
	if t == nil {
		return ""
	}
	return strings.ToLower(strings.TrimSpace(t.Artist)) + "\x00" +
		strings.ToLower(strings.TrimSpace(t.Title)) + "\x00" + strconv.Itoa(t.Duration/5)
}

// DeleteTrackGroup 删除一条曲目，以及库里与它同内容（同 dedupeKey）的全部副本。
//
// 语义与现有 handleDeleteTrack 完全一致：只动索引、不删磁盘文件；
// 每一条被删的曲目都按 root\x00rel 记进 Ignored 名单，因此重扫（scanOne 里的
// IsIgnored 判断）不会把它们复活。收藏与歌单里指向这些 id 的条目由 reindexLocked 清理。
//
// 返回值 removed 是本次真正从库里摘掉的条数（含点中的那条）。曲目不存在时
// 返回 (0, ErrTrackNotFound)。
//
// 当 Settings.Dedupe 关闭时，UI 里每条文件都是独立曲目，此时只删点中的这一条。
func (db *DB) DeleteTrackGroup(id string) (removed int, err error) {
	db.mu.Lock()
	defer db.mu.Unlock()

	target := db.byID[id]
	if target == nil {
		// 索引可能落后于曲目表（RemoveTrack 不重建索引），兜底直接扫一遍。
		for _, t := range db.data.Tracks {
			if t.ID == id {
				target = t
				break
			}
		}
	}
	if target == nil {
		return 0, ErrTrackNotFound
	}

	grouped := db.data.Settings.Dedupe
	key := dedupeKey(target)

	ignored := make(map[string]struct{}, len(db.data.Ignored))
	for _, k := range db.data.Ignored {
		ignored[k] = struct{}{}
	}

	keep := db.data.Tracks[:0]
	for _, t := range db.data.Tracks {
		if t.ID != id && (!grouped || dedupeKey(t) != key) {
			keep = append(keep, t)
			continue
		}
		k := trackKey(t.Root, t.RelPath)
		if _, ok := ignored[k]; !ok {
			db.data.Ignored = append(db.data.Ignored, k)
			ignored[k] = struct{}{}
		}
		removed++
	}
	db.data.Tracks = keep

	if removed == 0 {
		return 0, nil
	}
	db.reindexLocked()
	db.saveLocked()
	return removed, nil
}

// DeleteTrackGroupFiles 在 DeleteTrackGroup 的基础上，可选地把磁盘文件也删掉。
// deleteFiles=false 时与 DeleteTrackGroup 完全一致（只动索引）。
// 返回 (removed, files)：removed 是索引里摘掉的条数，files 是真正删掉的文件数。
// DeleteTrackGroupFiles 是按「删除文件」调用时的默认入口：文件先走回收站（设置里关了就直接删）。
func (db *DB) DeleteTrackGroupFiles(id string, deleteFiles bool) (removed, files int, err error) {
	return db.DeleteTrackGroupFilesOpt(id, deleteFiles, false)
}

// DeleteTrackGroupFilesOpt 多一个 permanent 开关：
//   - permanent=false：删文件时走回收站（可恢复），回收站关闭或失败才真删；
//   - permanent=true ：用户明确选了「彻底删除」，直接 os.Remove，不进回收站。
//
// 「只移出曲库」仍然是 deleteFiles=false，和以前一样只摘索引并写 Ignored 防复活。
//
// 保留这个三返回值版本给老调用方：它只在「索引没删成」时报错，
// 文件删失败仍按老语义忽略（要如实报失败数请用 DeleteTrackGroupFilesOptEx）。
func (db *DB) DeleteTrackGroupFilesOpt(id string, deleteFiles, permanent bool) (removed, files int, err error) {
	var failed int
	removed, files, failed, err = db.DeleteTrackGroupFilesOptEx(id, deleteFiles, permanent)
	_ = failed
	if removed == 0 {
		return 0, 0, err
	}
	return removed, files, nil
}

// DeleteTrackGroupFilesOptEx 在 DeleteTrackGroupFilesOpt 之上把「文件没删掉」也报出来。
//
// 为什么需要：索引是先删的，文件是后删的。文件删失败（Windows 上被播放器占用、
// 权限不足、共享盘掉线）时，旧实现只是让 files 少加一，调用方拿到 files=0 却 err=nil，
// 界面就会显示「已彻底删除（0 个文件）」——曲目从列表消失、文件还在盘上，重扫又回来，
// 用户以为删不掉。这里把失败数和第一个错误一起交出去，让接口层如实回话。
func (db *DB) DeleteTrackGroupFilesOptEx(id string, deleteFiles, permanent bool) (removed, files, failed int, firstErr error) {
	// 先把要删的文件路径收集出来（DeleteTrackGroup 之后这些曲目就从表里消失了）
	var paths []string
	collect := func(t *Track) {
		if t == nil || t.Path == "" {
			return
		}
		paths = append(paths, t.Path)
	}
	target := db.Track(id)
	if target == nil {
		return 0, 0, 0, ErrTrackNotFound
	}
	key := dedupeKey(target)
	grouped := db.Settings().Dedupe
	tracks, _, _ := db.Snapshot()
	for _, t := range tracks {
		if t.ID == id || (grouped && dedupeKey(t) == key) {
			collect(t)
		}
	}
	if len(paths) == 0 {
		collect(target)
	}

	removed, err := db.DeleteTrackGroup(id)
	if err != nil {
		return 0, 0, 0, err
	}
	if !deleteFiles {
		return removed, 0, 0, nil
	}
	for _, p := range paths {
		if err := removeFileByMode(p, permanent); err != nil {
			failed++
			if firstErr == nil {
				firstErr = err
			}
		} else {
			files++
		}
		// 顺手删同名 .lrc（失败无所谓）
		_ = os.Remove(strings.TrimSuffix(p, filepath.Ext(p)) + ".lrc")
	}
	return removed, files, failed, firstErr
}
