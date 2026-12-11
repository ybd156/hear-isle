package main

import (
	"bytes"
	"encoding/json"
	"io"
	"mime/multipart"
	"net/http"
	"net/textproto"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

type upFile struct {
	name string
	data []byte
}

// uploadFiles 组一个 multipart 请求打到 /api/upload，返回状态码与解析后的响应。
func uploadFiles(t *testing.T, env *testEnv, token, query string, files []upFile) (int, map[string]any) {
	t.Helper()
	var buf bytes.Buffer
	mw := multipart.NewWriter(&buf)
	for _, f := range files {
		h := make(textproto.MIMEHeader)
		h.Set("Content-Disposition", `form-data; name="files"; filename="`+f.name+`"`)
		h.Set("Content-Type", "application/octet-stream")
		w, err := mw.CreatePart(h)
		if err != nil {
			t.Fatal(err)
		}
		if _, err := w.Write(f.data); err != nil {
			t.Fatal(err)
		}
	}
	if err := mw.Close(); err != nil {
		t.Fatal(err)
	}
	req, err := http.NewRequest("POST", env.srv.URL+"/api/upload"+query, &buf)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set("Content-Type", mw.FormDataContentType())
	if token != "" {
		req.Header.Set("Authorization", "Bearer "+token)
	}
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	raw, _ := io.ReadAll(resp.Body)
	var out struct {
		Code int            `json:"code"`
		Data map[string]any `json:"data"`
		Msg  string         `json:"message"`
	}
	if err := json.Unmarshal(raw, &out); err != nil {
		t.Fatalf("响应不是 JSON：%s", raw)
	}
	data := out.Data
	if data == nil {
		data = map[string]any{"message": out.Msg}
	}
	return resp.StatusCode, data
}

func savedList(t *testing.T, data map[string]any) []map[string]any {
	t.Helper()
	raw, ok := data["saved"].([]any)
	if !ok {
		t.Fatalf("saved 不是数组：%#v", data)
	}
	out := make([]map[string]any, 0, len(raw))
	for _, it := range raw {
		m, _ := it.(map[string]any)
		out = append(out, m)
	}
	return out
}

func skippedList(t *testing.T, data map[string]any) []map[string]any {
	t.Helper()
	raw, ok := data["skipped"].([]any)
	if !ok {
		t.Fatalf("skipped 不是数组：%#v", data)
	}
	out := make([]map[string]any, 0, len(raw))
	for _, it := range raw {
		m, _ := it.(map[string]any)
		out = append(out, m)
	}
	return out
}

// 正常上传：音频写进「上传/日期/」，不支持的类型只报告不落盘，且默认触发扫描。
func TestUploadWritesIntoLibrary(t *testing.T) {
	env := newTestEnv(t)
	body := []byte("ID3\x03\x00\x00\x00fake-mp3-payload")
	code, data := uploadFiles(t, env, env.token, "?scan=0", []upFile{
		{"新歌.mp3", body},
		{"note.exe", []byte("MZ")},
	})
	if code != 200 {
		t.Fatalf("上传应 200，实际 %d：%#v", code, data)
	}
	saved := savedList(t, data)
	if len(saved) != 1 {
		t.Fatalf("应只保存 1 个，实际 %d", len(saved))
	}
	if got, _ := saved[0]["name"].(string); got != "新歌.mp3" {
		t.Fatalf("保存名不对：%v", saved[0]["name"])
	}
	skipped := skippedList(t, data)
	if len(skipped) != 1 || skipped[0]["reason"] != "不支持的类型" {
		t.Fatalf("exe 应被跳过并给出原因，实际 %#v", skipped)
	}

	day := time.Now().Format("2006-01-02")
	dst := filepath.Join(env.lib, uploadDirPrefix, day, "新歌.mp3")
	got, err := os.ReadFile(dst)
	if err != nil {
		t.Fatalf("文件没写进曲库：%v", err)
	}
	if !bytes.Equal(got, body) {
		t.Fatalf("落盘内容不一致：%q", got)
	}
	if _, err := os.Stat(filepath.Join(env.lib, uploadDirPrefix, day, "note.exe")); err == nil {
		t.Fatal("不支持的类型不应该落盘")
	}
	if started, _ := data["started"].(bool); started {
		t.Fatal("?scan=0 时不应触发扫描")
	}
}

// 目录上传会带相对路径、甚至 ../，文件名必须被清洗且不能跑出上传目录。
func TestUploadSanitizesName(t *testing.T) {
	env := newTestEnv(t)
	code, data := uploadFiles(t, env, env.token, "?scan=0", []upFile{
		{"../../逃逸.mp3", []byte("x")},
		{`C:\Windows\evil:name.mp3`, []byte("y")},
	})
	if code != 200 {
		t.Fatalf("上传应 200，实际 %d", code)
	}
	saved := savedList(t, data)
	if len(saved) != 2 {
		t.Fatalf("两个都应保存，实际 %d", len(saved))
	}
	names := map[string]bool{}
	for _, s := range saved {
		n, _ := s["name"].(string)
		names[n] = true
		if filepath.Base(n) != n {
			t.Fatalf("文件名里不该留下路径分隔符：%q", n)
		}
	}
	if !names["逃逸.mp3"] {
		t.Fatalf("前导路径应被砍掉，实际 %v", names)
	}
	if !names["evil_name.mp3"] {
		t.Fatalf("Windows 非法字符应替换成下划线，实际 %v", names)
	}
	day := time.Now().Format("2006-01-02")
	for _, s := range saved {
		n, _ := s["name"].(string)
		p := filepath.Join(env.lib, uploadDirPrefix, day, n)
		if _, err := os.Stat(p); err != nil {
			t.Fatalf("%s 没落在上传目录里：%v", n, err)
		}
	}
	// 曲库根下不该出现逃逸出来的文件
	if _, err := os.Stat(filepath.Join(filepath.Dir(env.lib), "逃逸.mp3")); err == nil {
		t.Fatal("文件跑出了曲库目录")
	}
}

// 同名不覆盖：第二次上传变成「a (2).mp3」，原文件内容不被改。
func TestUploadNoOverwrite(t *testing.T) {
	env := newTestEnv(t)
	if code, data := uploadFiles(t, env, env.token, "?scan=0", []upFile{{"a.mp3", []byte("first")}}); code != 200 {
		t.Fatalf("第一次上传失败 %d %#v", code, data)
	}
	code, data := uploadFiles(t, env, env.token, "?scan=0", []upFile{{"a.mp3", []byte("second")}})
	if code != 200 {
		t.Fatalf("第二次上传失败 %d", code)
	}
	saved := savedList(t, data)
	if len(saved) != 1 {
		t.Fatalf("第二次应保存 1 个，实际 %d", len(saved))
	}
	if got, _ := saved[0]["name"].(string); got != "a (2).mp3" {
		t.Fatalf("重名应加序号，实际 %q", got)
	}
	dir := filepath.Join(env.lib, uploadDirPrefix, time.Now().Format("2006-01-02"))
	first, err := os.ReadFile(filepath.Join(dir, "a.mp3"))
	if err != nil || string(first) != "first" {
		t.Fatalf("原文件被覆盖了：%q %v", first, err)
	}
	second, err := os.ReadFile(filepath.Join(dir, "a (2).mp3"))
	if err != nil || string(second) != "second" {
		t.Fatalf("新文件内容不对：%q %v", second, err)
	}
}

// 匿名不能上传（不允许「先传文件再谈登录」）。
func TestUploadRequiresAuth(t *testing.T) {
	env := newTestEnv(t)
	code, _ := uploadFiles(t, env, "", "?scan=0", []upFile{{"a.mp3", []byte("x")}})
	if code != 401 {
		t.Fatalf("匿名上传应 401，实际 %d", code)
	}
}

// 空表单要给出可读的错误，而不是 200 + 空数组。
func TestUploadEmptyForm(t *testing.T) {
	env := newTestEnv(t)
	code, data := uploadFiles(t, env, env.token, "?scan=0", nil)
	if code != 400 {
		t.Fatalf("空表单应 400，实际 %d %#v", code, data)
	}
}

// cleanUploadName 的边界：空名/纯点号要兜住，超长要截断且保留扩展名。
func TestCleanUploadName(t *testing.T) {
	cases := [][2]string{
		{"", "upload"},
		{"...", "upload"},
		{"a/b/c.mp3", "c.mp3"},
		{`a\b\c.mp3`, "c.mp3"},
		{`bad<>:"|?*.flac`, "bad_______.flac"},
		{"  spaced.mp3  ", "spaced.mp3"},
		{"trailing...mp3", "trailing...mp3"},
	}
	for _, c := range cases {
		if got := cleanUploadName(c[0]); got != c[1] {
			t.Fatalf("cleanUploadName(%q) = %q，期望 %q", c[0], got, c[1])
		}
	}
	long := strings.Repeat("长", 300) + ".mp3"
	got := cleanUploadName(long)
	if len([]rune(got)) > uploadNameMaxRunes {
		t.Fatalf("超长名没截断：%d 个字符", len([]rune(got)))
	}
	if filepath.Ext(got) != ".mp3" {
		t.Fatalf("截断后扩展名丢了：%q", got)
	}
}
