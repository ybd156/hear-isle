package main

import (
	"errors"
	"os"
	"path"
	"path/filepath"
	"strings"
)

// 目录边界的唯一实现。以前这套判断在 api.go / compat.go 里各写了一遍，
// 结果三处口径不一致：网页端不校验 root、compat 层把根外绝对路径静默改指 roots[0]、
// fsAllowed 对任意盘符直接放行。所有「用户给了个路径」的地方都必须过这里。

var errPathOutside = errors.New("路径超出授权目录")

// canonPath 归一成绝对、已 Clean 的路径。
func canonPath(p string) (string, error) {
	a, err := filepath.Abs(strings.TrimSpace(p))
	if err != nil {
		return "", err
	}
	return filepath.Clean(a), nil
}

// trimSep 去掉尾分隔符，但保留盘符根（C:\）与 POSIX 根（/）。
func trimSep(p string) string {
	if p == "" {
		return p
	}
	if len(p) == 3 && p[1] == ':' && os.IsPathSeparator(p[2]) {
		return p
	}
	if len(p) == 1 && os.IsPathSeparator(p[0]) {
		return p
	}
	return strings.TrimRight(p, string(filepath.Separator)+"/")
}

// pathEqual 比较两个路径是否同一位置（Windows 下大小写不敏感）。
func pathEqual(a, b string) bool {
	ca, err1 := canonPath(a)
	cb, err2 := canonPath(b)
	if err1 != nil || err2 != nil {
		return false
	}
	return strings.EqualFold(trimSep(ca), trimSep(cb))
}

// pathWithin 判断 child 是否就是 parent 或在其子树内。
// 分隔符边界必须显式比对，否则 /music2 会被判成在 /music 之内。
func pathWithin(parent, child string) bool {
	cp, err1 := canonPath(parent)
	cc, err2 := canonPath(child)
	if err1 != nil || err2 != nil {
		return false
	}
	base := trimSep(cp)
	target := trimSep(cc)
	if strings.EqualFold(base, target) {
		return true
	}
	if strings.HasSuffix(base, string(filepath.Separator)) || strings.HasSuffix(base, "/") {
		// 盘符根 / POSIX 根：前缀即包含
		return strings.HasPrefix(strings.ToLower(target), strings.ToLower(base))
	}
	return strings.HasPrefix(strings.ToLower(target), strings.ToLower(base)+string(filepath.Separator))
}

// withinAnyRoot 判断 abs 是否落在任一曲库根内。
func withinAnyRoot(abs string, roots []string) bool {
	for _, r := range roots {
		if r == "" {
			continue
		}
		if pathWithin(r, abs) {
			return true
		}
	}
	return false
}

// sanitizeSub 归一「根内相对子路径」：拒绝绝对路径、盘符、以及任何 .. 段。
// 返回用 / 分隔的干净相对路径（空串表示根本身）。
func sanitizeSub(sub string) (string, error) {
	s := strings.TrimSpace(sub)
	if s == "" {
		return "", nil
	}
	s = strings.ReplaceAll(s, "\\", "/")
	if strings.Trim(s, "/") == "" {
		return "", nil // 只有斜杠 = 根自身
	}
	if strings.HasPrefix(s, "/") || filepath.VolumeName(s) != "" {
		return "", errPathOutside
	}
	for _, part := range strings.Split(s, "/") {
		if part == ".." {
			return "", errPathOutside
		}
	}
	s = strings.Trim(path.Clean("/"+s), "/")
	return s, nil
}

// plausibleLibraryRoot 校验「能不能当曲库根」。
//
// 以前 compat 层只 os.Stat 就 AddRoot：把 C:\、C:\Windows、/etc 注册成曲库根之后，
// 扫描器会把系统目录整个吞进索引（还会顺着它遍历整块盘）。
func plausibleLibraryRoot(p string) error {
	abs, err := canonPath(p)
	if err != nil {
		return err
	}
	st, err := os.Stat(abs)
	if err != nil || !st.IsDir() {
		return errors.New("目录不存在或不可读")
	}
	clean := trimSep(abs)
	// 盘符根 / POSIX 根
	if clean == trimSep(filepath.VolumeName(clean)+string(filepath.Separator)) || clean == "/" {
		return errors.New("不能把整块磁盘或系统根目录当曲库")
	}
	// 系统目录黑名单（小写、正斜杠比较）
	norm := strings.ToLower(filepath.ToSlash(clean))
	deny := []string{
		"c:/windows", "c:/program files", "c:/program files (x86)", "c:/programdata",
		"/etc", "/proc", "/sys", "/dev", "/boot", "/bin", "/sbin", "/usr", "/lib", "/var/lib",
	}
	for _, d := range deny {
		if norm == d || strings.HasPrefix(norm, d+"/") {
			return errors.New("系统目录不能当曲库")
		}
	}
	// 至少要有一层自己的目录名
	if filepath.Base(clean) == "" || filepath.Base(clean) == string(filepath.Separator) {
		return errors.New("目录路径不完整")
	}
	return nil
}

// joinUnder 把相对子路径拼到 root 下，并确认结果没有越界。
// 越界（含符号链接指到根外）一律返回 errPathOutside，绝不静默改指别的目录。
func joinUnder(root, sub string) (string, error) {
	if strings.TrimSpace(root) == "" {
		return "", errPathOutside
	}
	clean, err := sanitizeSub(sub)
	if err != nil {
		return "", err
	}
	abs := root
	if clean != "" {
		abs = filepath.Join(root, filepath.FromSlash(clean))
	}
	abs, err = canonPath(abs)
	if err != nil {
		return "", err
	}
	if !pathWithin(root, abs) {
		return "", errPathOutside
	}
	// 符号链接可能把根内的名字指到根外：能解析就按真实路径再判一次。
	if real, err := filepath.EvalSymlinks(abs); err == nil {
		if realRoot, err := filepath.EvalSymlinks(root); err == nil {
			if !pathWithin(realRoot, real) {
				return "", errPathOutside
			}
		}
	}
	return abs, nil
}
