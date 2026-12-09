package main

// 维护类接口：备份 / 恢复、回收站、缓存清理。
// 数据目录与曲库同源（-data 指向的目录），不额外引入配置项。

import (
	"encoding/json"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"time"
)

func (a *API) dataDir() string { return filepath.Dir(a.db.path) }

func (a *API) backupDir() string { return filepath.Join(a.dataDir(), "backups") }

func (a *API) trashDir() string { return filepath.Join(a.dataDir(), "trash") }

func (a *API) teeDir() string { return filepath.Join(a.dataDir(), "tee") }

// ---- 备份 / 恢复 ----

func (a *API) handleBackupList(w http.ResponseWriter, r *http.Request) {
	list, err := ListBackups(a.backupDir())
	if err != nil {
		writeErr(w, http.StatusInternalServerError, err.Error())
		return
	}
	out := make([]map[string]any, 0, len(list))
	for _, b := range list {
		out = append(out, map[string]any{
			"name":    b.Name,
			"size":    b.Size,
			"sizeTxt": HumanBytes(b.Size),
			"modTime": b.ModTime.Format(time.RFC3339),
		})
	}
	writeJSON(w, http.StatusOK, map[string]any{"dir": a.backupDir(), "items": out})
}

func (a *API) handleBackupRun(w http.ResponseWriter, r *http.Request) {
	path, err := BackupNow(a.dataDir(), a.backupDir(), 10)
	if err != nil {
		writeErr(w, http.StatusInternalServerError, err.Error())
		return
	}
	var size int64
	if st, err := os.Stat(path); err == nil {
		size = st.Size()
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"name": filepath.Base(path), "size": size, "sizeTxt": HumanBytes(size),
	})
}

func (a *API) handleBackupRestore(w http.ResponseWriter, r *http.Request) {
	var body struct {
		Name string `json:"name"`
		Path string `json:"path"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&body); err != nil {
		writeErr(w, http.StatusBadRequest, "请求体不是合法 JSON")
		return
	}
	base := a.backupDir()
	target := ""
	switch {
	case strings.TrimSpace(body.Path) != "":
		p := strings.TrimSpace(body.Path)
		if !filepath.IsAbs(p) {
			p = filepath.Join(base, p)
		}
		abs, err := filepath.Abs(p)
		if err != nil {
			writeErr(w, http.StatusBadRequest, "备份路径无效")
			return
		}
		// 只允许恢复备份目录内的文件：path 参数原本可以指向磁盘上任意 zip，
		// 恢复后 library.json 的内容与曲库路径全由攻击者决定，等于任意文件写。
		if !withinDir(base, abs) {
			writeErr(w, http.StatusBadRequest, "只能恢复备份目录内的文件")
			return
		}
		// 备份目录里可能有人放了指向别处的符号链接：解析真实路径后再判一次。
		if resolved, err := filepath.EvalSymlinks(abs); err == nil {
			baseResolved := base
			if b, err := filepath.EvalSymlinks(base); err == nil {
				baseResolved = b
			}
			if !withinDir(baseResolved, resolved) {
				writeErr(w, http.StatusBadRequest, "只能恢复备份目录内的文件")
				return
			}
			abs = resolved
		}
		target = abs
	case strings.TrimSpace(body.Name) != "":
		target = filepath.Join(base, filepath.Base(body.Name))
	default:
		writeErr(w, http.StatusBadRequest, "需要 name 或 path")
		return
	}
	restored, err := RestoreBackup(target, a.dataDir())
	if err != nil {
		writeErr(w, http.StatusBadRequest, err.Error())
		return
	}
	// 恢复的是磁盘状态，内存里的库必须重读，否则会拿旧索引继续服务
	if err := a.db.ReloadFromDisk(); err != nil {
		writeJSON(w, http.StatusOK, map[string]any{
			"restored": restored, "reloadError": err.Error(),
		})
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"restored": restored, "reloaded": true})
}

// ---- 回收站 ----

func (a *API) handleTrashList(w http.ResponseWriter, r *http.Request) {
	list, bad, err := ListTrash(a.trashDir())
	if err != nil {
		writeErr(w, http.StatusInternalServerError, err.Error())
		return
	}
	out := make([]map[string]any, 0, len(list))
	var total int64
	for _, e := range list {
		total += e.Size
		out = append(out, map[string]any{
			"id":        e.ID,
			"original":  e.OriginalPath,
			"name":      filepath.Base(e.OriginalPath),
			"size":      e.Size,
			"sizeTxt":   HumanBytes(e.Size),
			"deletedAt": e.DeletedAt.Format(time.RFC3339),
		})
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"items": out, "count": len(out), "bad": bad, "totalTxt": HumanBytes(total),
	})
}

func (a *API) handleTrashRestore(w http.ResponseWriter, r *http.Request) {
	var body struct {
		ID string `json:"id"`
	}
	if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
		writeErr(w, http.StatusBadRequest, "请求体不是合法 JSON")
		return
	}
	e, err := RestoreFromTrash(a.trashDir(), strings.TrimSpace(body.ID))
	if err != nil {
		writeErr(w, http.StatusBadRequest, err.Error())
		return
	}
	a.sc.Start()
	writeJSON(w, http.StatusOK, map[string]any{"id": e.ID, "path": e.OriginalPath, "rescan": true})
}

func (a *API) handleTrashPurge(w http.ResponseWriter, r *http.Request) {
	var body struct {
		Days int `json:"days"`
	}
	_ = json.NewDecoder(r.Body).Decode(&body)
	if body.Days <= 0 {
		body.Days = 30
	}
	n, freed, err := PurgeTrash(a.trashDir(), time.Duration(body.Days)*24*time.Hour)
	if err != nil {
		writeErr(w, http.StatusInternalServerError, err.Error())
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"removed": n, "freed": freed, "freedTxt": HumanBytes(freed),
	})
}

// ---- 缓存与临时文件 ----

func (a *API) handleCacheStats(w http.ResponseWriter, r *http.Request) {
	cv, err := CoverCacheStats(a.covers.dir)
	if err != nil {
		writeErr(w, http.StatusInternalServerError, err.Error())
		return
	}
	free, _ := DiskFree(a.dataDir())
	writeJSON(w, http.StatusOK, map[string]any{
		"cover": map[string]any{
			"files":    cv.Files,
			"bytes":    cv.Bytes,
			"bytesTxt": HumanBytes(cv.Bytes),
			"oldest":   cv.Oldest.Format(time.RFC3339),
			"newest":   cv.Newest.Format(time.RFC3339),
		},
		"teeDir":      a.teeDir(),
		"diskFree":    free,
		"diskFreeTxt": HumanBytes(free),
		"skipped":     CacheGCSkipped(),
	})
}

func (a *API) handleCachePrune(w http.ResponseWriter, r *http.Request) {
	var body struct {
		MaxMB     int64 `json:"maxMB"`
		MinAgeMin int   `json:"minAgeMin"`
	}
	_ = json.NewDecoder(r.Body).Decode(&body)
	if body.MaxMB <= 0 {
		body.MaxMB = 512
	}
	if body.MinAgeMin <= 0 {
		body.MinAgeMin = 30
	}
	removed, freed, err := PruneCoverCache(a.covers.dir, body.MaxMB<<20, time.Duration(body.MinAgeMin)*time.Minute)
	if err != nil {
		writeErr(w, http.StatusInternalServerError, err.Error())
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"removed": removed, "freed": freed, "freedTxt": HumanBytes(freed),
	})
}

func (a *API) handleCacheCleanTee(w http.ResponseWriter, r *http.Request) {
	var body struct {
		OlderMin int `json:"olderMin"`
	}
	_ = json.NewDecoder(r.Body).Decode(&body)
	if body.OlderMin <= 0 {
		body.OlderMin = 60
	}
	removed, freed, err := CleanTeeParts(a.teeDir(), time.Duration(body.OlderMin)*time.Minute, nil)
	if err != nil {
		writeErr(w, http.StatusInternalServerError, err.Error())
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"removed": removed, "freed": freed, "freedTxt": HumanBytes(freed),
	})
}
