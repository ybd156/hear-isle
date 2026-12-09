package main

import (
	"bytes"
	"encoding/json"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"testing"
)

func TestSanitizeSubRejectsEscapes(t *testing.T) {
	bad := []string{"..", "../x", "a/../../b", "/etc", "C:\\Windows", "\\\\server\\share", "a/../../../..", "a/b/../c"}
	for _, in := range bad {
		if got, err := sanitizeSub(in); err == nil {
			t.Fatalf("sanitizeSub(%q) 应拒绝，实际返回 %q", in, got)
		}
	}
	ok := map[string]string{
		"":            "",
		"/":           "",
		"a":           "a",
		"a/b":         "a/b",
		"a\\b":        "a/b",
		"./a/./b":     "a/b",
		"在线/华语":       "在线/华语",
		"trailing/":   "trailing",
		"deep/a/b/c/": "deep/a/b/c",
	}
	for in, want := range ok {
		got, err := sanitizeSub(in)
		if err != nil {
			t.Fatalf("sanitizeSub(%q) 不该报错：%v", in, err)
		}
		if got != want {
			t.Fatalf("sanitizeSub(%q) = %q，应为 %q", in, got, want)
		}
	}
}

func TestJoinUnderKeepsInsideRoot(t *testing.T) {
	root := t.TempDir()
	sub := filepath.Join("a", "b")
	if err := os.MkdirAll(filepath.Join(root, sub), 0o755); err != nil {
		t.Fatal(err)
	}
	got, err := joinUnder(root, "a/b")
	if err != nil {
		t.Fatalf("根内子目录应允许：%v", err)
	}
	if !pathEqual(got, filepath.Join(root, sub)) {
		t.Fatalf("joinUnder 结果不对：%q", got)
	}
	if _, err := joinUnder(root, "../../../etc"); err == nil {
		t.Fatalf("穿越子路径必须被拒绝")
	}
	if _, err := joinUnder(root, "C:\\Windows"); err == nil {
		t.Fatalf("绝对路径子路径必须被拒绝")
	}
	// 同前缀的兄弟目录不能算在根内（/music2 不是 /music 的子目录）
	sibling := root + "2"
	if pathWithin(root, sibling) {
		t.Fatalf("pathWithin 把同前缀兄弟目录判成了子目录")
	}
}

func TestPathWithinBasics(t *testing.T) {
	root := t.TempDir()
	if !pathWithin(root, root) {
		t.Fatalf("根应当包含自身")
	}
	if !pathWithin(root, filepath.Join(root, "x", "y")) {
		t.Fatalf("深层子目录应判为包含")
	}
	if pathWithin(root, filepath.Dir(root)) {
		t.Fatalf("父目录不该判为包含")
	}
}

func TestPlausibleLibraryRoot(t *testing.T) {
	dir := t.TempDir()
	media := filepath.Join(dir, "music")
	if err := os.MkdirAll(media, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := plausibleLibraryRoot(media); err != nil {
		t.Fatalf("普通目录应通过：%v", err)
	}
	if err := plausibleLibraryRoot(filepath.VolumeName(dir) + string(filepath.Separator)); err == nil {
		t.Fatalf("盘符根不该通过")
	}
	if err := plausibleLibraryRoot(filepath.Join(dir, "不存在")); err == nil {
		t.Fatalf("不存在的目录不该通过")
	}
}

// compat 层以前把根外绝对路径静默改指 roots[0]：客户端拿这个 path 去删除，
// 删的就是另一个目录里的东西。
func TestCompatFolderResolveRejectsOutside(t *testing.T) {
	dir := t.TempDir()
	db, err := OpenDB(dir)
	if err != nil {
		t.Fatal(err)
	}
	root := filepath.Join(dir, "lib")
	if err := os.MkdirAll(root, 0o755); err != nil {
		t.Fatal(err)
	}
	db.EnsureRoots([]string{root})
	a := &API{db: db}

	if r, sub, ok := a.compatFolderResolve(root); !ok || !pathEqual(r, root) || sub != "" {
		t.Fatalf("根本身应解析成功：%q %q %v", r, sub, ok)
	}
	if _, sub, ok := a.compatFolderResolve(filepath.Join(root, "a", "b")); !ok || sub != "a/b" {
		t.Fatalf("根内子目录应解析成 a/b，实际 sub=%q ok=%v", sub, ok)
	}
	for _, bad := range []string{
		filepath.Join(dir, "other"),
		root + "/../../etc",
	} {
		if _, _, ok := a.compatFolderResolve(bad); ok {
			t.Fatalf("根外路径 %q 必须被拒绝", bad)
		}
	}
}

// /api/folders 的 root 来自查询参数，以前不校验就能列任意目录。
func TestFoldersRejectsRootOutsideLibrary(t *testing.T) {
	env := newTestEnv(t)
	defer env.waitScan(t)
	outside := t.TempDir()

	code, body := env.do(t, "GET", "/api/folders?root="+url.QueryEscape(outside), env.token, nil)
	if code != 403 {
		t.Fatalf("库外 root 应 403，实际 %d：%s", code, body)
	}
	code, body = env.do(t, "GET", "/api/folders?root="+url.QueryEscape(env.lib)+"&path="+url.QueryEscape("../.."), env.token, nil)
	if code == 200 {
		t.Fatalf("穿越 path 不该 200：%s", body)
	}
	// 正常用法不受影响
	if code, body := env.do(t, "GET", "/api/folders?root="+url.QueryEscape(env.lib)+"&path="+url.QueryEscape("周杰伦"), env.token, nil); code != 200 {
		t.Fatalf("库内子目录应 200，实际 %d：%s", code, body)
	}
}

// 整块盘/系统目录不能注册成曲库根。
func TestAddRootRejectsSystemPaths(t *testing.T) {
	env := newTestEnv(t)
	defer env.waitScan(t)
	vol := filepath.VolumeName(env.lib) + string(filepath.Separator)
	code, body := env.do(t, "POST", "/api/library/roots", env.token, map[string]string{"path": vol})
	if code != 400 {
		t.Fatalf("盘符根应 400，实际 %d：%s", code, body)
	}
}

// compat 的「编辑音乐文件夹」以前只 os.Stat 就 RemoveRoot+AddRoot：
// 既能把系统目录换成曲库根，也会在校验失败前就把旧根摘掉。
func TestCompatLibraryEditRejectsSystemPathAndKeepsOldRoot(t *testing.T) {
	dir := t.TempDir()
	db, err := OpenDB(dir)
	if err != nil {
		t.Fatal(err)
	}
	root := filepath.Join(dir, "lib")
	if err := os.MkdirAll(root, 0o755); err != nil {
		t.Fatal(err)
	}
	db.EnsureRoots([]string{root})
	a := &API{db: db}

	vol := filepath.VolumeName(root) + string(filepath.Separator)
	bad, _ := json.Marshal(map[string]string{"guid": libGUID(root), "path": vol})
	rec := httptest.NewRecorder()
	a.compatSharedLibraryEdit(rec, httptest.NewRequest("POST", "/music/api/v1/shared-library/edit", bytes.NewReader(bad)))

	var resp struct {
		Code int `json:"code"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &resp); err != nil {
		t.Fatalf("响应不是 JSON：%s", rec.Body.String())
	}
	if resp.Code != 400 {
		t.Fatalf("把盘符根改成曲库根应回 400，实际 %d：%s", resp.Code, rec.Body.String())
	}
	roots := db.Roots()
	if len(roots) != 1 || !pathEqual(roots[0], root) {
		t.Fatalf("校验失败不该动旧根，实际 roots=%v", roots)
	}
}

// /api/fs/dirs 只该放行曲库根、根的祖先链与常见挂载点；
// 以前对任意 X:\… 直接 return true，等于开放整台机器的目录树。
func TestFSDirsRejectsOutsideRoots(t *testing.T) {
	env := newTestEnv(t)
	defer env.waitScan(t)
	outside := t.TempDir()
	code, body := env.do(t, "GET", "/api/fs/dirs?path="+url.QueryEscape(outside), env.token, nil)
	if code != 403 {
		t.Fatalf("库外目录应 403，实际 %d：%s", code, body)
	}
	if code, body := env.do(t, "GET", "/api/fs/dirs?path="+url.QueryEscape(env.lib), env.token, nil); code != 200 {
		t.Fatalf("曲库根应 200，实际 %d：%s", code, body)
	}
}
