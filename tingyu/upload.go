package main

// 上传：把浏览器选的文件写进曲库目录下的「上传/日期/」，写完可直接触发扫描。
// 只认曲库目录里的相对子路径（joinUnder 兜住越权），文件名一律重新清洗，
// 不覆盖同名文件（重名自动加「 (2)」），不落内存大文件（流式写临时文件再改名）。

import (
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"time"
	"unicode/utf8"
)

const (
	uploadMaxFileBytes = 1 << 30 // 单文件 1 GiB：DSD/母带也够用，再大基本是选错了
	uploadMaxParts     = 200     // 一次最多 200 个文件
	uploadFormMemLimit = 32 << 20
	uploadDirPrefix    = "上传"
	uploadNameMaxRunes = 100
)

// 允许上传的扩展名 → 归类（前端只用来分组显示，不影响行为）
var uploadAllowedExt = map[string]string{
	".mp3": "audio", ".flac": "audio", ".m4a": "audio", ".aac": "audio",
	".wav": "audio", ".ogg": "audio", ".opus": "audio", ".ape": "audio",
	".wma": "audio", ".dsf": "audio", ".aiff": "audio", ".aif": "audio",
	".lrc": "lyric", ".cue": "text", ".txt": "text",
	".jpg": "image", ".jpeg": "image", ".png": "image", ".webp": "image",
}

func (a *API) handleUpload(w http.ResponseWriter, r *http.Request) {
	roots := a.db.Roots()
	if len(roots) == 0 {
		writeErr(w, http.StatusConflict, "还没有曲库目录：先到「设置 → 曲库」加一个，再回来上传")
		return
	}
	// 上传只进第一个曲库目录：多个目录时让用户自己选一处在设置里挪到前面，避免"到底存哪了"。
	target := roots[0]
	day := time.Now().Format("2006-01-02")
	dir, err := joinUnder(target, filepath.Join(uploadDirPrefix, day))
	if err != nil {
		writeErr(w, http.StatusBadRequest, "上传目录不合法："+err.Error())
		return
	}
	if err := os.MkdirAll(dir, 0o755); err != nil {
		writeErr(w, http.StatusInternalServerError, "建上传目录失败："+err.Error())
		return
	}

	if err := r.ParseMultipartForm(uploadFormMemLimit); err != nil {
		writeErr(w, http.StatusBadRequest, "解析上传失败（可能是请求体太大）："+err.Error())
		return
	}
	defer func() {
		if r.MultipartForm != nil {
			_ = r.MultipartForm.RemoveAll()
		}
	}()

	parts := r.MultipartForm.File["files"]
	if len(parts) == 0 {
		writeErr(w, http.StatusBadRequest, "没有收到文件（字段名应为 files）")
		return
	}
	if len(parts) > uploadMaxParts {
		writeErr(w, http.StatusBadRequest, fmt.Sprintf("一次最多 %d 个文件，这次是 %d 个", uploadMaxParts, len(parts)))
		return
	}

	saved := make([]map[string]any, 0, len(parts))
	skipped := make([]map[string]any, 0)
	for _, fh := range parts {
		name := cleanUploadName(fh.Filename)
		ext := strings.ToLower(filepath.Ext(name))
		kind, ok := uploadAllowedExt[ext]
		if !ok {
			skipped = append(skipped, map[string]any{"name": name, "reason": "不支持的类型"})
			continue
		}
		if fh.Size > uploadMaxFileBytes {
			skipped = append(skipped, map[string]any{
				"name": name, "reason": "单文件超过 " + HumanBytes(uploadMaxFileBytes),
			})
			continue
		}
		dst, err := freeUploadName(dir, name)
		if err != nil {
			skipped = append(skipped, map[string]any{"name": name, "reason": "取文件名失败：" + err.Error()})
			continue
		}
		src, err := fh.Open()
		if err != nil {
			skipped = append(skipped, map[string]any{"name": name, "reason": "读取失败：" + err.Error()})
			continue
		}
		n, err := saveUploadStream(dst, src, uploadMaxFileBytes)
		_ = src.Close()
		if err != nil {
			skipped = append(skipped, map[string]any{"name": name, "reason": err.Error()})
			continue
		}
		saved = append(saved, map[string]any{
			"name":    filepath.Base(dst),
			"kind":    kind,
			"size":    n,
			"sizeTxt": HumanBytes(n),
			"rel":     filepath.ToSlash(filepath.Join(uploadDirPrefix, day, filepath.Base(dst))),
		})
	}

	started := false
	if len(saved) > 0 && r.URL.Query().Get("scan") != "0" {
		started = a.sc.Start()
		if started {
			go a.afterScanCoverEnrich()
		}
	}
	logf("[upload] %s：写入 %d 个、跳过 %d 个 → %s", day, len(saved), len(skipped), dir)
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":      true,
		"dir":     dir,
		"saved":   saved,
		"skipped": skipped,
		"started": started,
	})
}

// cleanUploadName 只留文件名本身，去掉路径、控制字符与 Windows 非法字符，限长。
// 浏览器在目录上传时会把相对路径塞进 filename（"a/b/c.mp3"），这里必须砍掉前导路径。
func cleanUploadName(raw string) string {
	raw = strings.ReplaceAll(raw, "\\", "/")
	if i := strings.LastIndex(raw, "/"); i >= 0 {
		raw = raw[i+1:]
	}
	raw = strings.Map(func(r rune) rune {
		switch r {
		case '<', '>', ':', '"', '/', '\\', '|', '?', '*':
			return '_'
		}
		if r < 0x20 || r == 0x7f {
			return -1
		}
		return r
	}, raw)
	raw = strings.TrimSpace(strings.TrimRight(raw, "."))
	if raw == "" || raw == "." || raw == ".." {
		return "upload"
	}
	if utf8.RuneCountInString(raw) > uploadNameMaxRunes {
		ext := filepath.Ext(raw)
		base := []rune(strings.TrimSuffix(raw, ext))
		if len(base) > uploadNameMaxRunes-len([]rune(ext)) {
			base = base[:uploadNameMaxRunes-len([]rune(ext))]
		}
		raw = string(base) + ext
	}
	return raw
}

// freeUploadName 同名不覆盖：a.mp3 → a (2).mp3 → a (3).mp3，试到 200 次就放弃。
func freeUploadName(dir, name string) (string, error) {
	base := strings.TrimSuffix(name, filepath.Ext(name))
	ext := filepath.Ext(name)
	for i := 1; i <= 200; i++ {
		cand := name
		if i > 1 {
			cand = fmt.Sprintf("%s (%d)%s", base, i, ext)
		}
		p := filepath.Join(dir, cand)
		if _, err := os.Stat(p); errors.Is(err, os.ErrNotExist) {
			return p, nil
		} else if err != nil {
			return "", err
		}
	}
	return "", fmt.Errorf("同名文件太多：%s", name)
}

// saveUploadStream 流式落盘：同目录建临时文件 → 写 → fsync → rename。
// 中途失败只留不下半截文件（rename 之前的目标名不存在）。
func saveUploadStream(dst string, r io.Reader, limit int64) (int64, error) {
	dir := filepath.Dir(dst)
	f, err := os.CreateTemp(dir, ".upload-*.tmp")
	if err != nil {
		return 0, fmt.Errorf("建临时文件失败：%w", err)
	}
	tmp := f.Name()
	fail := func(e error) (int64, error) {
		_ = f.Close()
		_ = os.Remove(tmp)
		return 0, e
	}
	n, err := io.Copy(f, io.LimitReader(r, limit+1))
	if err != nil {
		return fail(fmt.Errorf("写入失败：%w", err))
	}
	if n > limit {
		return fail(fmt.Errorf("超过单文件上限 %s", HumanBytes(limit)))
	}
	if err := f.Sync(); err != nil {
		return fail(fmt.Errorf("落盘失败：%w", err))
	}
	if err := f.Close(); err != nil {
		_ = os.Remove(tmp)
		return 0, fmt.Errorf("关闭文件失败：%w", err)
	}
	if err := os.Rename(tmp, dst); err != nil {
		_ = os.Remove(tmp)
		return 0, fmt.Errorf("改名失败：%w", err)
	}
	return n, nil
}
