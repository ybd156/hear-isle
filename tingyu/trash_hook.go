package main

// 删除文件时的回收站接管：库层（dedupe.go）调用 removeOrTrash，
// 由 API 层决定是「移入回收站」还是「直接销毁」。

import (
	"errors"
	"net/http"
	"os"
	"strings"
	"sync"
	"time"
)

// errTrashSkipped 表示「用户在设置里明确关掉了回收站」，只有这一种情况才允许直接删除。
var errTrashSkipped = errors.New("trash disabled")

var (
	trashMu sync.RWMutex
	trashFn func(string) error
)

// SetTrashHook 注册接管函数；传 nil 恢复默认的直接删除。
func SetTrashHook(fn func(string) error) {
	trashMu.Lock()
	trashFn = fn
	trashMu.Unlock()
}

// removeOrTrash 走回收站。只有「设置里明确关闭回收站」才回落为直接删除；
// 回收站自身失败（磁盘满、权限、跨卷移动失败）必须把错误抛给调用方，
// 绝不能静默降级成永久删除 —— 那会让一次误删变成不可恢复。
func removeOrTrash(path string) error {
	trashMu.RLock()
	fn := trashFn
	trashMu.RUnlock()
	if fn == nil {
		return os.Remove(path)
	}
	err := fn(path)
	if err == nil {
		return nil
	}
	if errors.Is(err, errTrashSkipped) {
		return os.Remove(path)
	}
	return err
}

// removeFileByMode 按用户这一单的选择删文件：permanent=true 直接销毁，否则走回收站。
func removeFileByMode(path string, permanent bool) error {
	if permanent {
		return os.Remove(path)
	}
	return removeOrTrash(path)
}

// deleteModeOf 把「这一单要删到什么程度」归一成三种：
// lib=只移出曲库、trash=删文件进回收站、purge=彻底删除文件。
// 兼容两套参数：新前端发 mode=lib|trash|purge+files=1，旧调用只发 files=1/0。
func (a *API) deleteModeOf(r *http.Request) string {
	q := r.URL.Query()
	switch strings.ToLower(strings.TrimSpace(q.Get("mode"))) {
	case "lib", "library", "index":
		return "lib"
	case "purge", "permanent", "hard", "harddelete":
		return "purge"
	case "trash", "recycle":
		return "trash"
	}
	switch strings.ToLower(strings.TrimSpace(q.Get("files"))) {
	case "1", "true", "yes", "on":
		// 老参数只表达「连文件一起删」：有回收站就进回收站。
		if v := strings.ToLower(strings.TrimSpace(q.Get("permanent"))); v == "1" || v == "true" {
			return "purge"
		}
		return "trash"
	}
	// 新旧参数都没给时，沿用设置里的默认删除方式（ask/lib/file）。
	if a.deleteWithFiles(r) {
		return "trash"
	}
	return "lib"
}

// installTrashHook 由 NewAPI 调用：按设置决定是否进回收站，并顺带做定期清理。
func (a *API) installTrashHook() {
	SetTrashHook(func(p string) error {
		st := a.db.Settings()
		if st.TrashOff {
			return errTrashSkipped
		}
		if _, err := MoveToTrash(a.trashDir(), p, ""); err != nil {
			return err
		}
		return nil
	})
	go func() {
		defer recoverG("trash-purge")
		for {
			st := a.db.Settings()
			days := st.TrashDays
			if days <= 0 {
				days = 30
			}
			if n, freed, err := PurgeTrash(a.trashDir(), time.Duration(days)*24*time.Hour); err == nil && n > 0 {
				logf("回收站：清理 %d 个过期条目，释放 %s", n, HumanBytes(freed))
			}
			time.Sleep(12 * time.Hour)
		}
	}()
}
