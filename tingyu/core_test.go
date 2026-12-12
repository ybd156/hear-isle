package main

import (
	"archive/zip"
	"bytes"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"reflect"
	"runtime"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"testing"
	"time"
)

// ===== merged from api_test.go =====

type testEnv struct {
	srv   *httptest.Server
	lib   string
	token string
	sc    *Scanner
	db    *DB
	api   *API
}

func newTestEnv(t *testing.T) *testEnv {
	t.Helper()
	lib := t.TempDir()
	writeTemp(t, lib, "周杰伦/七里香/01 七里香.mp3", buildMP3("七里香", "周杰伦", "七里香", fakeJPEG()))
	writeTemp(t, lib, "周杰伦/魔杰座/02 稻香.flac", buildFLAC("稻香", "周杰伦", "魔杰座", 30, nil))
	writeTemp(t, lib, "周杰伦/魔杰座/02 稻香.lrc", []byte("[00:01.00]对这个世界如果你有太多的抱怨\n[00:05.00]跌倒了就不敢继续往前走\n"))
	writeTemp(t, lib, "其他/晴天.mp3", buildMP3("晴天", "周杰伦", "叶惠美", nil))

	dataDir := t.TempDir()
	db, err := OpenDB(dataDir)
	if err != nil {
		t.Fatal(err)
	}
	db.EnsureRoots([]string{lib})
	db.PutUser(&User{Name: "admin", Salt: "abc", Hash: hashPassword("abc", "admin"), Enc: base64.StdEncoding.EncodeToString([]byte("admin"))})

	covers := OpenCovers(filepath.Join(dataDir, "covers"))
	sc := NewScanner(db, covers, filepath.Join(dataDir, "lyrics"))
	api := NewAPI(db, sc, covers, webHandler(), "", nil)
	srv := httptest.NewServer(api.Routes())
	t.Cleanup(srv.Close)
	// 服务端自访问（虚拟曲目取流/预热）在 httptest 里没有真实监听端口，
	// 显式把回环指到测试服务器；生产里这个钩子为空，回环只由监听配置决定。
	api.loopbackOverride = srv.URL

	if !sc.Start() {
		t.Fatal("扫描未启动")
	}
	deadline := time.Now().Add(15 * time.Second)
	for sc.State().Running {
		if time.Now().After(deadline) {
			t.Fatal("扫描超时")
		}
		time.Sleep(50 * time.Millisecond)
	}

	env := &testEnv{srv: srv, lib: lib, sc: sc, db: db, api: api}
	// 同 newTeeEnv：扫描器可能被测试里的文件操作唤醒，先让它安静再删临时目录。
	t.Cleanup(func() { quiesceScanner(sc, 250*time.Millisecond) })
	env.token = env.login(t, "admin", "admin")
	return env
}

// waitScan 等异步扫描落盘结束，避免 TempDir 清理与写文件打架。
func (e *testEnv) waitScan(t *testing.T) {
	t.Helper()
	deadline := time.Now().Add(15 * time.Second)
	for e.sc != nil && e.sc.State().Running {
		if time.Now().After(deadline) {
			t.Fatal("扫描超时")
		}
		time.Sleep(30 * time.Millisecond)
	}
	time.Sleep(50 * time.Millisecond)
}

func (e *testEnv) do(t *testing.T, method, path, token string, body any) (int, []byte) {
	t.Helper()
	var rd io.Reader
	if body != nil {
		b, _ := json.Marshal(body)
		rd = bytes.NewReader(b)
	}
	req, err := http.NewRequest(method, e.srv.URL+path, rd)
	if err != nil {
		t.Fatal(err)
	}
	if body != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	if token != "" {
		req.Header.Set("Authorization", "Bearer "+token)
	}
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	b, _ := io.ReadAll(resp.Body)
	return resp.StatusCode, b
}

func (e *testEnv) data(t *testing.T, method, path string, body any) map[string]any {
	t.Helper()
	code, raw := e.do(t, method, path, e.token, body)
	if code != 200 {
		t.Fatalf("%s %s -> %d %s", method, path, code, raw)
	}
	var out struct {
		Code int            `json:"code"`
		Data map[string]any `json:"data"`
	}
	if err := json.Unmarshal(raw, &out); err != nil {
		t.Fatalf("响应不是 JSON: %s", raw)
	}
	return out.Data
}

func (e *testEnv) login(t *testing.T, user, pw string) string {
	t.Helper()
	code, raw := e.do(t, "POST", "/api/auth/login", "", map[string]string{"username": user, "pw": pw})
	if code != 200 {
		t.Fatalf("登录失败 %d %s", code, raw)
	}
	var out struct {
		Data struct {
			Token string `json:"token"`
		} `json:"data"`
	}
	json.Unmarshal(raw, &out)
	if out.Data.Token == "" {
		t.Fatalf("没有拿到 token: %s", raw)
	}
	return out.Data.Token
}

func TestAuth(t *testing.T) {
	env := newTestEnv(t)
	if code, _ := env.do(t, "GET", "/api/stats", "", nil); code != 401 {
		t.Fatalf("未登录访问应 401，实际 %d", code)
	}
	if code, _ := env.do(t, "POST", "/api/auth/login", "", map[string]string{"username": "admin", "pw": "wrong"}); code != 401 {
		t.Fatalf("错误密码应 401，实际 %d", code)
	}
	if code, _ := env.do(t, "GET", "/api/stats", env.token, nil); code != 200 {
		t.Fatalf("带 token 应 200，实际 %d", code)
	}
}

func TestChangePassword(t *testing.T) {
	env := newTestEnv(t)

	// 旧密码错 → 400
	if code, _ := env.do(t, "POST", "/api/auth/pw", env.token, map[string]string{"old": "bad", "new": "newpass"}); code != 400 {
		t.Fatalf("旧密码错误应 400，实际 %d", code)
	}
	// 新密码太短 → 400
	if code, _ := env.do(t, "POST", "/api/auth/pw", env.token, map[string]string{"old": "admin", "new": "1"}); code != 400 {
		t.Fatalf("过短新密码应 400，实际 %d", code)
	}
	// 正常改密
	if code, _ := env.do(t, "POST", "/api/auth/pw", env.token, map[string]string{"old": "admin", "new": "s3cret!"}); code != 200 {
		t.Fatalf("改密码应 200，实际 %d", code)
	}
	// 旧密码不能再用
	if code, _ := env.do(t, "POST", "/api/auth/login", "", map[string]string{"username": "admin", "pw": "admin"}); code != 401 {
		t.Fatalf("旧密码应失效，实际 %d", code)
	}
	// 新密码可登录
	env.token = env.login(t, "admin", "s3cret!")
	// Subsonic 也要用新密码（enc 字段同步）
	if code, body := env.do(t, "GET", "/rest/getAlbumList2?u=admin&p=s3cret!&v=1.16.1&c=t&f=json", "", nil); code != 200 {
		t.Fatalf("Subsonic 新密码应可用，实际 %d %s", code, body)
	}
	if code, body := env.do(t, "GET", "/rest/getAlbumList2?u=admin&p=admin&v=1.16.1&c=t&f=json", "", nil); code != 200 || !strings.Contains(string(body), `"failed"`) {
		t.Fatalf("Subsonic 旧密码应失败，实际 %d %s", code, body)
	}
}

func TestSettingsEndpoint(t *testing.T) {
	env := newTestEnv(t)
	d := env.data(t, "GET", "/api/settings", nil)
	if d["version"] == "" {
		t.Fatal("settings 缺少版本号")
	}
	if _, ok := d["roots"].([]any); !ok {
		t.Fatalf("settings.roots 结构不对: %v", d["roots"])
	}
	online := d["online"].(map[string]any)
	if online["configured"] != false {
		t.Fatalf("未配置在线服务时应为 false: %v", online)
	}
}

func TestLibraryAndScan(t *testing.T) {
	env := newTestEnv(t)
	d := env.data(t, "GET", "/api/stats", nil)
	if d["tracks"].(float64) != 3 {
		t.Fatalf("应扫出 3 首，实际 %v", d["tracks"])
	}
	if d["albums"].(float64) != 3 {
		t.Fatalf("应识别 3 张专辑，实际 %v", d["albums"])
	}

	tr := env.data(t, "GET", "/api/tracks?q=稻香", nil)
	items := tr["items"].([]any)
	if len(items) != 1 {
		t.Fatalf("搜索「稻香」应命中 1 首，实际 %d", len(items))
	}
	first := items[0].(map[string]any)
	if first["artist"] != "周杰伦" || first["format"] != "flac" {
		t.Fatalf("元数据不对: %v", first)
	}
	if first["duration"].(float64) != 30 {
		t.Fatalf("FLAC 时长应为 30，实际 %v", first["duration"])
	}

	al := env.data(t, "GET", "/api/albums", nil)
	if len(al["items"].([]any)) != 3 {
		t.Fatalf("专辑列表数量不对: %v", al["total"])
	}
}

func TestStreamRangeAndCover(t *testing.T) {
	env := newTestEnv(t)
	tr := env.data(t, "GET", "/api/tracks?q=七里香", nil)
	track := tr["items"].([]any)[0].(map[string]any)
	id := track["id"].(string)

	// 带 Range 的分段请求必须 206
	req, _ := http.NewRequest("GET", env.srv.URL+"/api/stream/"+id+"?token="+env.token, nil)
	req.Header.Set("Range", "bytes=0-99")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	if resp.StatusCode != 206 {
		t.Fatalf("Range 请求应 206，实际 %d", resp.StatusCode)
	}
	if cr := resp.Header.Get("Content-Range"); !strings.HasPrefix(cr, "bytes 0-99/") {
		t.Fatalf("Content-Range 不对: %q", cr)
	}
	if ct := resp.Header.Get("Content-Type"); ct != "audio/mpeg" {
		t.Fatalf("Content-Type 不对: %q", ct)
	}

	// 无 token 必须 401
	if code, _ := env.do(t, "GET", "/api/stream/"+id, "", nil); code != 401 {
		t.Fatalf("裸流请求应 401，实际 %d", code)
	}

	// 封面
	key := track["coverKey"].(string)
	if key == "" {
		t.Fatal("内嵌封面没写进曲库")
	}
	code, body := env.do(t, "GET", "/api/cover/"+key+"?token="+env.token, "", nil)
	if code != 200 || len(body) < 100 {
		t.Fatalf("封面获取失败 %d len=%d", code, len(body))
	}
}

func TestLyricsAndFavorites(t *testing.T) {
	env := newTestEnv(t)
	tr := env.data(t, "GET", "/api/tracks?q=稻香", nil)
	id := tr["items"].([]any)[0].(map[string]any)["id"].(string)

	ly := env.data(t, "GET", "/api/lyric/"+id, nil)
	if !strings.Contains(ly["lyric"].(string), "跌倒了") {
		t.Fatalf("歌词未取到: %v", ly["lyric"])
	}

	env.data(t, "POST", "/api/favorite", map[string]any{"trackId": id, "on": true})
	fav := env.data(t, "GET", "/api/favorites", nil)
	if len(fav["items"].([]any)) != 1 {
		t.Fatalf("收藏数不对: %v", fav["total"])
	}
	env.data(t, "POST", "/api/favorite", map[string]any{"trackId": id, "on": false})
	if f2 := env.data(t, "GET", "/api/favorites", nil); len(f2["items"].([]any)) != 0 {
		t.Fatal("取消收藏未生效")
	}
}

func TestPlaylists(t *testing.T) {
	env := newTestEnv(t)
	tr := env.data(t, "GET", "/api/tracks", nil)
	ids := []string{}
	for _, it := range tr["items"].([]any)[:2] {
		ids = append(ids, it.(map[string]any)["id"].(string))
	}
	pl := env.data(t, "POST", "/api/playlists", map[string]any{"name": "通勤", "trackIds": ids})
	pid := pl["id"].(string)

	got := env.data(t, "GET", "/api/playlist/"+pid, nil)
	if len(got["tracks"].([]any)) != 2 {
		t.Fatalf("歌单曲目数不对: %v", len(got["tracks"].([]any)))
	}
	env.data(t, "DELETE", "/api/playlist/"+pid+"/tracks/"+ids[0], nil)
	got = env.data(t, "GET", "/api/playlist/"+pid, nil)
	if len(got["tracks"].([]any)) != 1 {
		t.Fatalf("移除曲目未生效: %v", len(got["tracks"].([]any)))
	}
	env.data(t, "DELETE", "/api/playlist/"+pid, nil)
	if all := env.data(t, "GET", "/api/playlists", nil); len(all["items"].([]any)) != 0 {
		t.Fatal("删除歌单未生效")
	}
}

func TestFoldersAndRoots(t *testing.T) {
	env := newTestEnv(t)
	roots := env.data(t, "GET", "/api/library/roots", nil)
	if len(roots["items"].([]any)) != 1 {
		t.Fatalf("目录数不对: %v", roots["items"])
	}
	f := env.data(t, "GET", "/api/folders?root=&path=", nil)
	dirs := f["dirs"].([]any)
	if len(dirs) != 2 { // 周杰伦 / 其他
		t.Fatalf("顶层目录应为 2 个，实际 %d", len(dirs))
	}
	sub := env.data(t, "GET", "/api/folders?path="+urlEnc("周杰伦/魔杰座"), nil)
	if len(sub["tracks"].([]any)) != 1 {
		t.Fatalf("子目录曲目数不对: %v", len(sub["tracks"].([]any)))
	}
}

func TestSubsonic(t *testing.T) {
	env := newTestEnv(t)
	base := "/rest/ping.view?u=admin&p=admin&v=1.16.1&c=test&f=json"
	code, body := env.do(t, "GET", base, "", nil)
	if code != 200 {
		t.Fatalf("ping 失败 %d", code)
	}
	var ping map[string]any
	json.Unmarshal(body, &ping)
	env1, ok := ping["subsonic-response"].(map[string]any)
	if !ok || env1["status"] != "ok" {
		t.Fatalf("ping 响应结构不对: %s", body)
	}

	code, body = env.do(t, "GET", "/rest/getAlbumList2?u=admin&p=admin&v=1.16.1&c=test&f=json", "", nil)
	if code != 200 {
		t.Fatalf("getAlbumList2 失败 %d", code)
	}
	var al map[string]any
	json.Unmarshal(body, &al)
	list := al["subsonic-response"].(map[string]any)["albumList2"].(map[string]any)["album"].([]any)
	if len(list) != 3 {
		t.Fatalf("Subsonic 专辑数应为 3，实际 %d", len(list))
	}

	// 错误密码必须失败（ping 按规范允许匿名，所以用需要鉴权的接口验证）
	code, body = env.do(t, "GET", "/rest/getAlbumList2?u=admin&p=bad&v=1.16.1&c=test&f=json", "", nil)
	var fail map[string]any
	json.Unmarshal(body, &fail)
	if r := fail["subsonic-response"].(map[string]any); r["status"] != "failed" {
		t.Fatalf("错误密码应返回 failed，实际 %v", r["status"])
	}

	// 音频流
	tr := env.data(t, "GET", "/api/tracks", nil)
	id := tr["items"].([]any)[0].(map[string]any)["id"].(string)
	code, body = env.do(t, "GET", "/rest/stream?id="+id+"&u=admin&p=admin&v=1.16.1&c=test", "", nil)
	if code != 200 || len(body) < 1000 {
		t.Fatalf("Subsonic 取流失败 %d len=%d", code, len(body))
	}
}

func TestRootAddRemove(t *testing.T) {
	env := newTestEnv(t)
	extra := t.TempDir()
	writeTemp(t, extra, "x/新歌.mp3", buildMP3("新歌", "测试", "单曲", nil))

	d := env.data(t, "POST", "/api/library/roots", map[string]any{"path": extra})
	if d["added"] != true {
		t.Fatalf("添加目录失败: %v", d)
	}
	// 等扫描把新目录纳入
	deadline := time.Now().Add(10 * time.Second)
	for {
		st := env.data(t, "GET", "/api/scan", nil)
		if st["running"] == false {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("新增目录后的扫描超时")
		}
		time.Sleep(50 * time.Millisecond)
	}
	stats := env.data(t, "GET", "/api/stats", nil)
	if stats["tracks"].(float64) != 4 {
		t.Fatalf("新增目录后应为 4 首，实际 %v", stats["tracks"])
	}

	env.data(t, "DELETE", "/api/library/roots?path="+urlEnc(extra), nil)
	if s2 := env.data(t, "GET", "/api/stats", nil); s2["tracks"].(float64) != 3 {
		t.Fatalf("移除目录后应为 3 首，实际 %v", s2["tracks"])
	}

	// 不存在的目录必须报错而不是静默通过
	code, _ := env.do(t, "POST", "/api/library/roots", env.token, map[string]any{"path": "/definitely/not/here"})
	if code != 400 {
		t.Fatalf("非法目录应 400，实际 %d", code)
	}
	env.waitScan(t)
}

func urlEnc(s string) string {
	return strings.ReplaceAll(strings.ReplaceAll(s, "/", "%2F"), " ", "%20")
}

var _ = fmt.Sprintf

// ===== merged from backup_test.go =====

func bkTestWrite(t *testing.T, p, body string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
		t.Fatalf("mkdir %s: %v", filepath.Dir(p), err)
	}
	if err := os.WriteFile(p, []byte(body), 0o644); err != nil {
		t.Fatalf("write %s: %v", p, err)
	}
}

func bkTestRead(t *testing.T, p string) string {
	t.Helper()
	b, err := os.ReadFile(p)
	if err != nil {
		t.Fatalf("read %s: %v", p, err)
	}
	return string(b)
}

func bkTestZip(t *testing.T, p string, files map[string]string) {
	t.Helper()
	f, err := os.Create(p)
	if err != nil {
		t.Fatalf("create zip %s: %v", p, err)
	}
	zw := zip.NewWriter(f)
	for name, body := range files {
		w, err := zw.Create(name)
		if err != nil {
			t.Fatalf("zip create %s: %v", name, err)
		}
		if _, err := w.Write([]byte(body)); err != nil {
			t.Fatalf("zip write %s: %v", name, err)
		}
	}
	if err := zw.Close(); err != nil {
		t.Fatalf("zip close: %v", err)
	}
	if err := f.Close(); err != nil {
		t.Fatalf("close zip file: %v", err)
	}
}

func bkTestZipNames(t *testing.T, p string) map[string]bool {
	t.Helper()
	zr, err := zip.OpenReader(p)
	if err != nil {
		t.Fatalf("open zip %s: %v", p, err)
	}
	defer zr.Close()
	out := map[string]bool{}
	for _, f := range zr.File {
		out[f.Name] = true
	}
	return out
}

func TestBackupRestoreRoundTrip(t *testing.T) {
	dataDir := t.TempDir()
	backupDir := filepath.Join(t.TempDir(), "backups")
	lib := `{"version":1,"tracks":[{"id":"t1"}]}`
	bkTestWrite(t, filepath.Join(dataDir, "library.json"), lib)
	bkTestWrite(t, filepath.Join(dataDir, "playlists.json"), `{"playlists":[]}`)
	bkTestWrite(t, filepath.Join(dataDir, "settings.json"), `{"theme":"dark"}`)
	bkTestWrite(t, filepath.Join(dataDir, "covers", "a.jpg"), "cover-a")
	bkTestWrite(t, filepath.Join(dataDir, "covers", "sub", "b.jpg"), "cover-b")
	bkTestWrite(t, filepath.Join(dataDir, "covers", "sub", "deep", "c.jpg"), "cover-c")
	bkTestWrite(t, filepath.Join(dataDir, "covers", "sub", "deep", "deeper", "d.jpg"), "cover-d")

	zipPath, err := BackupNow(dataDir, backupDir, 3)
	if err != nil {
		t.Fatalf("BackupNow: %v", err)
	}
	if !filepath.IsAbs(zipPath) {
		t.Fatalf("BackupNow returned non-absolute path %q", zipPath)
	}
	if _, err := os.Stat(zipPath); err != nil {
		t.Fatalf("backup missing: %v", err)
	}

	list, err := ListBackups(backupDir)
	if err != nil {
		t.Fatalf("ListBackups: %v", err)
	}
	if len(list) != 1 || list[0].Path != zipPath || list[0].Size <= 0 {
		t.Fatalf("unexpected backups: %+v", list)
	}

	names := bkTestZipNames(t, zipPath)
	for _, want := range []string{
		"library.json", "playlists.json", "settings.json",
		"covers/a.jpg", "covers/sub/b.jpg", "covers/sub/deep/c.jpg",
	} {
		if !names[want] {
			t.Fatalf("zip missing entry %q; got %v", want, names)
		}
	}
	if names["covers/sub/deep/deeper/d.jpg"] {
		t.Fatalf("cover deeper than 2 subdirs must be skipped")
	}
	if names["users.json"] {
		t.Fatalf("absent users.json must not be included")
	}

	// 破坏现场，验证恢复把原值写回，并留下 .before-restore 副本。
	bkTestWrite(t, filepath.Join(dataDir, "library.json"), `{"version":99}`)
	bkTestWrite(t, filepath.Join(dataDir, "covers", "a.jpg"), "corrupted")

	restored, err := RestoreBackup(zipPath, dataDir)
	if err != nil {
		t.Fatalf("RestoreBackup: %v", err)
	}
	got := map[string]bool{}
	for _, r := range restored {
		got[r] = true
	}
	for _, want := range []string{"library.json", "playlists.json", "settings.json", "covers/sub/deep/c.jpg"} {
		if !got[want] {
			t.Fatalf("restore list missing %q: %v", want, restored)
		}
	}
	if body := bkTestRead(t, filepath.Join(dataDir, "library.json")); body != lib {
		t.Fatalf("library.json not restored: %q", body)
	}
	if body := bkTestRead(t, filepath.Join(dataDir, "covers", "a.jpg")); body != "cover-a" {
		t.Fatalf("cover not overwritten on restore: %q", body)
	}
	if body := bkTestRead(t, filepath.Join(dataDir, "covers", "sub", "deep", "c.jpg")); body != "cover-c" {
		t.Fatalf("nested cover not restored: %q", body)
	}

	baks, err := filepath.Glob(filepath.Join(dataDir, "library.json.before-restore-*"))
	if err != nil {
		t.Fatalf("glob before-restore: %v", err)
	}
	if len(baks) != 1 {
		t.Fatalf("want exactly one rollback copy, got %v", baks)
	}
	if body := bkTestRead(t, baks[0]); body != `{"version":99}` {
		t.Fatalf("rollback copy has wrong body: %q", body)
	}
	coverBaks, err := filepath.Glob(filepath.Join(dataDir, "covers", "a.jpg.before-restore-*"))
	if err != nil {
		t.Fatalf("glob cover rollback: %v", err)
	}
	if len(coverBaks) != 0 {
		t.Fatalf("covers must be overwritten in place, found %v", coverBaks)
	}
}

func TestBackupKeepRotation(t *testing.T) {
	dataDir := t.TempDir()
	bkTestWrite(t, filepath.Join(dataDir, "library.json"), `{"version":1}`)
	backupDir := t.TempDir()
	for _, name := range []string{
		"backup-20010101-000001.zip",
		"backup-20010101-000002.zip",
		"backup-20010101-000003.zip",
	} {
		bkTestWrite(t, filepath.Join(backupDir, name), "old-backup")
	}

	if _, err := BackupNow(dataDir, backupDir, 2); err != nil {
		t.Fatalf("BackupNow: %v", err)
	}
	list, err := ListBackups(backupDir)
	if err != nil {
		t.Fatalf("ListBackups: %v", err)
	}
	if len(list) != 2 {
		t.Fatalf("want 2 backups after rotation, got %d: %+v", len(list), list)
	}
	if !strings.HasPrefix(list[0].Name, "backup-"+time.Now().Format("20060102")) {
		t.Fatalf("newest backup should be the fresh one, got %q", list[0].Name)
	}
	if list[1].Name != "backup-20010101-000003.zip" {
		t.Fatalf("second newest should keep 000003, got %q", list[1].Name)
	}
	if _, err := os.Stat(filepath.Join(backupDir, "backup-20010101-000001.zip")); !os.IsNotExist(err) {
		t.Fatalf("oldest backup should be pruned")
	}
}

func TestBackupDefaultKeep(t *testing.T) {
	dataDir := t.TempDir()
	bkTestWrite(t, filepath.Join(dataDir, "library.json"), `{}`)
	backupDir := t.TempDir()
	for i := 1; i <= 12; i++ {
		name := fmt.Sprintf("backup-20010101-%06d.zip", i)
		bkTestWrite(t, filepath.Join(backupDir, name), "x")
	}
	if _, err := BackupNow(dataDir, backupDir, 0); err != nil {
		t.Fatalf("BackupNow: %v", err)
	}
	list, err := ListBackups(backupDir)
	if err != nil {
		t.Fatalf("ListBackups: %v", err)
	}
	if len(list) != backupDefaultKeep {
		t.Fatalf("keep<=0 should default to %d, got %d", backupDefaultKeep, len(list))
	}
}

func TestRestoreRejectsBadJSON(t *testing.T) {
	dataDir := t.TempDir()
	keep := `{"keep":true}`
	bkTestWrite(t, filepath.Join(dataDir, "library.json"), keep)
	zipPath := filepath.Join(t.TempDir(), "bad.zip")
	bkTestZip(t, zipPath, map[string]string{
		"library.json":   `{"ok":true}`,
		"playlists.json": `{"broken":`,
	})
	if _, err := RestoreBackup(zipPath, dataDir); err == nil {
		t.Fatalf("RestoreBackup should reject invalid JSON")
	}
	if body := bkTestRead(t, filepath.Join(dataDir, "library.json")); body != keep {
		t.Fatalf("aborted restore must not touch library.json: %q", body)
	}
	baks, _ := filepath.Glob(filepath.Join(dataDir, "*before-restore*"))
	if len(baks) != 0 {
		t.Fatalf("aborted restore must not rename originals: %v", baks)
	}
	if _, err := os.Stat(filepath.Join(dataDir, "playlists.json")); !os.IsNotExist(err) {
		t.Fatalf("aborted restore must not create playlists.json")
	}
}

func TestRestoreRejectsZipSlip(t *testing.T) {
	dataDir := t.TempDir()
	bkTestWrite(t, filepath.Join(dataDir, "library.json"), `{"keep":true}`)
	zipPath := filepath.Join(t.TempDir(), "slip.zip")
	bkTestZip(t, zipPath, map[string]string{
		"library.json":           `{"ok":true}`,
		"../evil.txt":            "escaped",
		"covers/../../evil2.txt": "escaped2",
	})
	if _, err := RestoreBackup(zipPath, dataDir); err == nil {
		t.Fatalf("RestoreBackup should reject zip-slip entries")
	}
	parent := filepath.Dir(dataDir)
	for _, p := range []string{filepath.Join(parent, "evil.txt"), filepath.Join(parent, "evil2.txt")} {
		if _, err := os.Stat(p); !os.IsNotExist(err) {
			t.Fatalf("zip-slip wrote outside data dir: %s", p)
		}
	}
	if body := bkTestRead(t, filepath.Join(dataDir, "library.json")); body != `{"keep":true}` {
		t.Fatalf("rejected restore must not touch data: %q", body)
	}
}

func TestRestoreRequiresLibraryJSON(t *testing.T) {
	dataDir := t.TempDir()
	zipPath := filepath.Join(t.TempDir(), "nolib.zip")
	bkTestZip(t, zipPath, map[string]string{"playlists.json": `{"playlists":[]}`})
	_, err := RestoreBackup(zipPath, dataDir)
	if err == nil || !strings.Contains(err.Error(), "library.json") {
		t.Fatalf("want missing library.json error, got %v", err)
	}
	if entries, _ := os.ReadDir(dataDir); len(entries) != 0 {
		t.Fatalf("nothing should be written, got %v", entries)
	}
}

func TestAutoBackupLoopNoopAndIdempotentStop(t *testing.T) {
	dataDir := t.TempDir()
	backupDir := t.TempDir()
	stop := AutoBackupLoop(dataDir, backupDir, 0, 0)
	stop()
	stop() // 幂等
	list, err := ListBackups(backupDir)
	if err != nil {
		t.Fatalf("ListBackups: %v", err)
	}
	if len(list) != 0 {
		t.Fatalf("interval<=0 must not backup, got %v", list)
	}
}

func TestAutoBackupLoopRunsInitialBackup(t *testing.T) {
	dataDir := t.TempDir()
	bkTestWrite(t, filepath.Join(dataDir, "library.json"), `{"version":1}`)
	backupDir := t.TempDir()
	stop := AutoBackupLoop(dataDir, backupDir, time.Hour, 2)
	defer stop()

	deadline := time.Now().Add(5 * time.Second)
	for {
		list, err := ListBackups(backupDir)
		if err != nil {
			t.Fatalf("ListBackups: %v", err)
		}
		if len(list) == 1 {
			return
		}
		if time.Now().After(deadline) {
			t.Fatalf("initial auto backup did not appear")
		}
		time.Sleep(20 * time.Millisecond)
	}
}

// ===== merged from basepath_test.go =====

// 子路径中间件：剥前缀 + 给文本资源补前缀，默认（空前缀）完全透明。
func TestBasePathHandlerStripsPrefix(t *testing.T) {
	var gotPath string
	next := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		gotPath = r.URL.Path
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		w.Write([]byte(`<html><head><link href="/style.css?v=1"></head><body></body></html>`))
	})
	h := NewBasePathHandler("tingyu", next)

	rr := httptest.NewRecorder()
	h.ServeHTTP(rr, httptest.NewRequest("GET", "/tingyu/", nil))
	if gotPath != "/" {
		t.Fatalf("剥前缀后应是 /，实际 %q", gotPath)
	}
	body := rr.Body.String()
	if !strings.Contains(body, `href="/tingyu/style.css?v=1"`) {
		t.Fatalf("HTML 里的绝对路径没有补前缀：%s", body)
	}
	if cl := rr.Header().Get("Content-Length"); cl != "" && cl != itoaTest(rr.Body.Len()) {
		t.Fatalf("Content-Length 与实际不符：%s vs %d", cl, rr.Body.Len())
	}
}

func itoaTest(n int) string {
	if n == 0 {
		return "0"
	}
	var b []byte
	for n > 0 {
		b = append([]byte{byte('0' + n%10)}, b...)
		n /= 10
	}
	return string(b)
}

func TestBasePathHandlerRedirectsBarePrefix(t *testing.T) {
	h := NewBasePathHandler("/tingyu/", http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {}))
	rr := httptest.NewRecorder()
	h.ServeHTTP(rr, httptest.NewRequest("GET", "/tingyu", nil))
	if rr.Code != http.StatusTemporaryRedirect {
		t.Fatalf("裸前缀应 307，实际 %d", rr.Code)
	}
	if loc := rr.Header().Get("Location"); loc != "/tingyu/" {
		t.Fatalf("跳转地址不对：%q", loc)
	}
}

// 直连（不带前缀）时不能把人挡在外面。
func TestBasePathHandlerPassesThroughWithoutPrefix(t *testing.T) {
	var gotPath string
	h := NewBasePathHandler("/tingyu", http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		gotPath = r.URL.Path
	}))
	rr := httptest.NewRecorder()
	h.ServeHTTP(rr, httptest.NewRequest("GET", "/api/stats", nil))
	if gotPath != "/api/stats" {
		t.Fatalf("不带前缀的请求应原样透传，实际 %q", gotPath)
	}
}

// 二进制（音频）不能被缓冲改写。
func TestBasePathHandlerLeavesBinaryAlone(t *testing.T) {
	payload := []byte{0x49, 0x44, 0x33, 0x03, 0x00, 0xff, 0xfb}
	h := NewBasePathHandler("/tingyu", http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "audio/mpeg")
		w.Header().Set("Content-Length", "7")
		w.Write(payload)
	}))
	rr := httptest.NewRecorder()
	h.ServeHTTP(rr, httptest.NewRequest("GET", "/tingyu/api/stream/1", nil))
	if string(rr.Body.Bytes()) != string(payload) {
		t.Fatalf("音频被改写了：%v", rr.Body.Bytes())
	}
}

func TestAddBasePathSkipsAlreadyPrefixed(t *testing.T) {
	body := []byte(`fetch("/tingyu/api/stats")`)
	out := addBasePath(body, "/tingyu")
	if strings.Contains(string(out), "/tingyu/tingyu/") {
		t.Fatalf("重复加了前缀：%s", out)
	}
}

// ===== merged from cachegc_test.go =====

// writeSized 造一个 size 字节的文件，并把 atime/mtime 都设成 mod。
func writeSized(t *testing.T, path string, size int, mod time.Time) {
	t.Helper()
	if err := os.WriteFile(path, make([]byte, size), 0o644); err != nil {
		t.Fatalf("写 %s: %v", path, err)
	}
	if err := os.Chtimes(path, mod, mod); err != nil {
		t.Fatalf("Chtimes %s: %v", path, err)
	}
}

// TestPruneCoverCacheTarget80 验证：超限时按最旧优先删，停在 80% 水位以内。
func TestPruneCoverCacheTarget80(t *testing.T) {
	dir := t.TempDir()
	base := time.Now().Add(-48 * time.Hour).Truncate(time.Second)
	const count, size = 20, 1024 // 20 KB，maxBytes=10 KB，目标 8 KB
	for i := 0; i < count; i++ {
		writeSized(t, filepath.Join(dir, fmt.Sprintf("k%02d.jpg", i)), size, base.Add(time.Duration(i)*time.Minute))
	}

	st, err := CoverCacheStats(dir)
	if err != nil {
		t.Fatalf("CoverCacheStats: %v", err)
	}
	if st.Files != count || st.Bytes != count*size {
		t.Fatalf("统计不对: files=%d bytes=%d", st.Files, st.Bytes)
	}
	if !st.Oldest.Equal(base) {
		t.Fatalf("Oldest=%v，应为 %v", st.Oldest, base)
	}
	if !st.Newest.Equal(base.Add(19 * time.Minute)) {
		t.Fatalf("Newest=%v，应为 %v", st.Newest, base.Add(19*time.Minute))
	}

	removed, freed, err := PruneCoverCache(dir, 10000, 0)
	if err != nil {
		t.Fatalf("PruneCoverCache: %v", err)
	}
	// 20480 → 目标 8000：删 13 个（13312B）后剩 7168B，删 12 个还剩 8192B 不达标。
	if removed != 13 || freed != 13*size {
		t.Fatalf("removed=%d freed=%d，应为 13 / %d", removed, freed, 13*size)
	}
	st, err = CoverCacheStats(dir)
	if err != nil {
		t.Fatalf("清理后统计: %v", err)
	}
	if st.Bytes > 8000 {
		t.Fatalf("清理后仍有 %d 字节，超过 80%% 水位 8000", st.Bytes)
	}
	if st.Files != 7 {
		t.Fatalf("应剩 7 个文件，实际 %d", st.Files)
	}
	// 删掉的必须是最旧的 13 个，剩下的必须是最新的 7 个。
	for i := 0; i < 13; i++ {
		p := filepath.Join(dir, fmt.Sprintf("k%02d.jpg", i))
		if _, serr := os.Stat(p); !os.IsNotExist(serr) {
			t.Fatalf("最旧的 %s 应被删除，stat err=%v", p, serr)
		}
	}
	for i := 13; i < 20; i++ {
		p := filepath.Join(dir, fmt.Sprintf("k%02d.jpg", i))
		if _, serr := os.Stat(p); serr != nil {
			t.Fatalf("最新的 %s 不该被删: %v", p, serr)
		}
	}
}

// TestPruneCoverCacheMinAge 验证 minAge 保护：比 now-minAge 新的封面一个都不删。
func TestPruneCoverCacheMinAge(t *testing.T) {
	dir := t.TempDir()
	oldMod := time.Now().Add(-48 * time.Hour)
	freshMod := time.Now().Add(-time.Hour)
	const size = 1024
	for i := 0; i < 10; i++ { // k00..k09 旧
		writeSized(t, filepath.Join(dir, fmt.Sprintf("k%02d.jpg", i)), size, oldMod)
	}
	for i := 10; i < 20; i++ { // k10..k19 新
		writeSized(t, filepath.Join(dir, fmt.Sprintf("k%02d.jpg", i)), size, freshMod)
	}

	removed, freed, err := PruneCoverCache(dir, 10000, 24*time.Hour)
	if err != nil {
		t.Fatalf("PruneCoverCache: %v", err)
	}
	// 只有 10 个旧文件可删；删完仍有 10240B > 8000，但不能碰新封面。
	if removed != 10 || freed != 10*size {
		t.Fatalf("removed=%d freed=%d，应为 10 / %d", removed, freed, 10*size)
	}
	for i := 10; i < 20; i++ {
		p := filepath.Join(dir, fmt.Sprintf("k%02d.jpg", i))
		if _, serr := os.Stat(p); serr != nil {
			t.Fatalf("受 minAge 保护的新封面 %s 被删了: %v", p, serr)
		}
	}

	// maxBytes<=0 视为不限，必须一个都不删。
	if removed, freed, err = PruneCoverCache(dir, 0, 0); err != nil || removed != 0 || freed != 0 {
		t.Fatalf("maxBytes=0 应不删任何文件，得到 removed=%d freed=%d err=%v", removed, freed, err)
	}
	if removed, freed, err = PruneCoverCache(dir, -1, 0); err != nil || removed != 0 {
		t.Fatalf("maxBytes<0 应不删任何文件，得到 removed=%d err=%v", removed, err)
	}
}

// TestCoverCacheStatsMissingDir 空/不存在目录按空缓存处理。
func TestCoverCacheStatsMissingDir(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "covers-not-created")
	st, err := CoverCacheStats(dir)
	if err != nil {
		t.Fatalf("目录不存在不该报错: %v", err)
	}
	if st.Files != 0 || st.Bytes != 0 || !st.Oldest.IsZero() || !st.Newest.IsZero() {
		t.Fatalf("空目录统计应为零值，实际 %+v", st)
	}
	if removed, freed, err := PruneCoverCache(dir, 1024, time.Hour); err != nil || removed != 0 || freed != 0 {
		t.Fatalf("空目录 Prune 应为 0,0,nil，实际 %d,%d,%v", removed, freed, err)
	}
}

// TestCleanTeeParts 验证只删过期 .part、跳过非 .part、支持 alsoOrphans 且不重复计数。
func TestCleanTeeParts(t *testing.T) {
	root := t.TempDir()
	teeDir := filepath.Join(root, "tee")
	orphanDir := filepath.Join(root, "elsewhere")
	if err := os.MkdirAll(teeDir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(orphanDir, 0o755); err != nil {
		t.Fatal(err)
	}
	oldMod := time.Now().Add(-2 * time.Hour)
	freshMod := time.Now().Add(-5 * time.Minute)

	aPart := filepath.Join(teeDir, "a.part")
	bPart := filepath.Join(teeDir, "b.part")
	cOther := filepath.Join(teeDir, "c.txt")
	dPart := filepath.Join(teeDir, "d.part")
	writeSized(t, aPart, 300, oldMod)
	writeSized(t, bPart, 400, freshMod)
	writeSized(t, cOther, 500, oldMod)
	writeSized(t, dPart, 600, oldMod)
	o1 := filepath.Join(orphanDir, "o1.part")
	o2 := filepath.Join(orphanDir, "o2.part")
	writeSized(t, o1, 700, oldMod)
	writeSized(t, o2, 800, freshMod)

	// dPart 同时作为 orphan 传入：目录扫描已处理，不能重复删或重复计数。
	removed, freed, err := CleanTeeParts(teeDir, time.Hour, []string{dPart})
	if err != nil {
		t.Fatalf("CleanTeeParts: %v", err)
	}
	if removed != 2 || freed != 900 {
		t.Fatalf("removed=%d freed=%d，应为 2 / 900（a.part+d.part）", removed, freed)
	}
	if _, serr := os.Stat(aPart); !os.IsNotExist(serr) {
		t.Fatal("过期的 a.part 应被删除")
	}
	if _, serr := os.Stat(dPart); !os.IsNotExist(serr) {
		t.Fatal("过期的 d.part 应被删除")
	}
	if _, serr := os.Stat(bPart); serr != nil {
		t.Fatal("未过期的 b.part 不该被删")
	}
	if _, serr := os.Stat(cOther); serr != nil {
		t.Fatal("非 .part 的 c.txt 不该被删")
	}

	// orphans：只处理过期且存在的；missing 不存在必须安静跳过。
	missing := filepath.Join(orphanDir, "missing.part")
	removed, freed, err = CleanTeeParts(teeDir, time.Hour, []string{o1, o2, missing})
	if err != nil {
		t.Fatalf("CleanTeeParts(orphans): %v", err)
	}
	if removed != 1 || freed != 700 {
		t.Fatalf("removed=%d freed=%d，应为 1 / 700（只有 o1）", removed, freed)
	}
	if _, serr := os.Stat(o2); serr != nil {
		t.Fatal("未过期的 o2.part 不该被删")
	}

	// olderThan<=0 默认 1 小时。
	defDir := filepath.Join(root, "tee-default")
	if err := os.MkdirAll(defDir, 0o755); err != nil {
		t.Fatal(err)
	}
	oldPart := filepath.Join(defDir, "old.part")
	nearPart := filepath.Join(defDir, "near.part")
	writeSized(t, oldPart, 64, time.Now().Add(-2*time.Hour))
	writeSized(t, nearPart, 64, time.Now().Add(-10*time.Minute))
	removed, freed, err = CleanTeeParts(defDir, 0, nil)
	if err != nil {
		t.Fatalf("CleanTeeParts(default ttl): %v", err)
	}
	if removed != 1 || freed != 64 {
		t.Fatalf("默认 TTL 应只删 old.part，removed=%d freed=%d", removed, freed)
	}
	if _, serr := os.Stat(nearPart); serr != nil {
		t.Fatal("10 分钟前的分片不该被默认 TTL 删掉")
	}

	// 目录不存在：0,0,nil。
	if removed, freed, err = CleanTeeParts(filepath.Join(root, "no-such-tee"), time.Hour, nil); err != nil || removed != 0 || freed != 0 {
		t.Fatalf("目录不存在应返回 0,0,nil，实际 %d,%d,%v", removed, freed, err)
	}
}

// TestHumanBytes 覆盖单位边界与进位。
func TestHumanBytes(t *testing.T) {
	const (
		kb = int64(1024)
		mb = kb * 1024
		gb = mb * 1024
		tb = gb * 1024
	)
	cases := []struct {
		in   int64
		want string
	}{
		{0, "0 B"},
		{1, "1 B"},
		{512, "512 B"},
		{1023, "1023 B"},
		{kb, "1.0 KB"},
		{1536, "1.5 KB"},
		{mb, "1.0 MB"},
		{mb + 512*kb, "1.5 MB"},
		{gb, "1.0 GB"},
		{tb, "1.0 TB"},
		{tb * 1024, "1024.0 TB"},
		{mb - 1, "1.0 MB"}, // 1048575B 四舍五入到 1024.0KB，必须继续进位
	}
	for _, c := range cases {
		if got := HumanBytes(c.in); got != c.want {
			t.Errorf("HumanBytes(%d)=%q，应为 %q", c.in, got, c.want)
		}
	}
}

// TestDiskFreeWindows Windows 上必须返回正的剩余字节；其它平台按约定报 unsupported。
func TestDiskFreeWindows(t *testing.T) {
	dir := t.TempDir()
	free, err := DiskFree(dir)
	if runtime.GOOS != "windows" {
		if err == nil {
			t.Fatalf("非 Windows 平台应返回 unsupported，实际 free=%d", free)
		}
		return
	}
	if err != nil {
		t.Fatalf("DiskFree(%s): %v", dir, err)
	}
	if free <= 0 {
		t.Fatalf("DiskFree(%s)=%d，应为正数", dir, free)
	}
}

// TestIsLockedErr 验证共享冲突（Windows errno 32）被判为「可跳过」而非致命错误，
// 这是「文件被占用时不能整体失败」的策略落点。
func TestIsLockedErr(t *testing.T) {
	locked := &os.PathError{Op: "remove", Path: "x.part", Err: syscall.Errno(32)} // ERROR_SHARING_VIOLATION
	if runtime.GOOS == "windows" {
		if !isLockedErr(locked) {
			t.Fatalf("ERROR_SHARING_VIOLATION 应判为可跳过: %v", locked)
		}
	}
	if isLockedErr(errors.New("disk full")) {
		t.Fatal("普通错误不该判为可跳过")
	}
}

// ===== merged from filename_rule_test.go =====

func TestStripTrackPrefix(t *testing.T) {
	cases := map[string]string{
		"01 - 起风了":    "起风了",
		"02.起风了":      "起风了",
		"[03] 起风了":    "起风了",
		"(4) 起风了":     "起风了",
		"07_起风了":      "起风了",
		"2024 跨年":     "2024 跨年",
		"起风了":         "起风了",
		"123":         "123",
		" 05 -  小情歌 ": "小情歌",
		"[1234] 太长不剥": "[1234] 太长不剥",
	}
	for in, want := range cases {
		if got := stripTrackPrefix(in); got != want {
			t.Fatalf("stripTrackPrefix(%q) = %q，期望 %q", in, got, want)
		}
	}
}

func TestLooksLikeArtist(t *testing.T) {
	if looksLikeArtist("02") {
		t.Fatal("纯数字不应视为艺术家")
	}
	if !looksLikeArtist("周传雄") {
		t.Fatal("正常歌手应通过")
	}
	if looksLikeArtist("unknown artist") {
		t.Fatal("unknown 前缀应被拒绝")
	}
}

func TestFillFromFilenameRules(t *testing.T) {
	// auto：序号被剥掉，「歌手 - 歌名」正常拆
	tr := &Track{}
	fillFromFilename(tr, "/music/02 - 周传雄 - 冬天的秘密.flac", "auto")
	if tr.Artist != "周传雄" || tr.Title != "冬天的秘密" {
		t.Fatalf("auto 拆分错误: artist=%q title=%q", tr.Artist, tr.Title)
	}

	// auto：前半段是纯数字时不当作歌手，整串做标题
	tr2 := &Track{}
	fillFromFilename(tr2, "/music/07 - 起风了.mp3", "auto")
	if tr2.Title != "起风了" || tr2.Artist == "07" {
		t.Fatalf("auto 应剥前缀且不把序号当歌手: artist=%q title=%q", tr2.Artist, tr2.Title)
	}

	// title：整串（含「 - 」）都当标题
	tr3 := &Track{}
	fillFromFilename(tr3, "/music/周传雄 - 冬天的秘密.flac", "title")
	if tr3.Title != "周传雄 - 冬天的秘密" {
		t.Fatalf("title 规则错误: %q", tr3.Title)
	}

	// split：强制按「 - 」拆
	tr4 := &Track{}
	fillFromFilename(tr4, "/music/09 - 周传雄 - 冬天的秘密.flac", "split")
	if tr4.Artist != "周传雄" || tr4.Title != "冬天的秘密" {
		t.Fatalf("split 规则错误: artist=%q title=%q", tr4.Artist, tr4.Title)
	}
}

// ===== merged from logfile_test.go =====

// logfileTotalBytes 统计当前日志文件与全部备份的字节数。
func logfileTotalBytes(t *testing.T, path string, keep int) int64 {
	t.Helper()
	var total int64
	candidates := []string{path}
	for i := 1; i < keep; i++ {
		candidates = append(candidates, fmt.Sprintf("%s.%d", path, i))
	}
	for _, p := range candidates {
		st, err := os.Stat(p)
		if err != nil {
			if os.IsNotExist(err) {
				continue
			}
			t.Fatalf("stat %s: %v", p, err)
		}
		total += st.Size()
	}
	return total
}

func TestLogFileRotatesAndKeepsCount(t *testing.T) {
	dir := t.TempDir()
	// 父目录不存在时应自动创建。
	path := filepath.Join(dir, "nested", "deep", "app.log")
	lf, err := OpenLogFile(path, 100, 3)
	if err != nil {
		t.Fatalf("OpenLogFile: %v", err)
	}
	defer lf.Close()

	for i := 1; i <= 8; i++ {
		line := fmt.Sprintf("%02d%s\n", i, strings.Repeat("x", 57))
		if len(line) != 60 {
			t.Fatalf("line %d len = %d, want 60", i, len(line))
		}
		if _, err := lf.Write([]byte(line)); err != nil {
			t.Fatalf("write %d: %v", i, err)
		}
	}

	// keep=3：保留 当前文件 + .1 + .2，.3 必须不存在。
	if _, err := os.Stat(path + ".3"); !os.IsNotExist(err) {
		t.Fatalf("app.log.3 不应存在, err=%v", err)
	}
	for i := 1; i <= 2; i++ {
		if _, err := os.Stat(fmt.Sprintf("%s.%d", path, i)); err != nil {
			t.Fatalf("备份 %d 缺失: %v", i, err)
		}
	}

	content := func(p string) string {
		t.Helper()
		b, err := os.ReadFile(p)
		if err != nil {
			t.Fatalf("read %s: %v", p, err)
		}
		return string(b)
	}
	if got := content(path); !strings.Contains(got, "08") || len(got) != 60 {
		t.Fatalf("当前文件内容异常: %q", got)
	}
	if got := content(path + ".1"); !strings.Contains(got, "07") {
		t.Fatalf("app.log.1 应为倒数第二次写入, got %q", got)
	}
	if got := content(path + ".2"); !strings.Contains(got, "06") {
		t.Fatalf("app.log.2 应为倒数第三次写入, got %q", got)
	}
}

func TestLogFileDefaultsAndReopen(t *testing.T) {
	dir := t.TempDir()
	path := filepath.Join(dir, "app.log")
	lf, err := OpenLogFile(path, 0, 0)
	if err != nil {
		t.Fatalf("OpenLogFile: %v", err)
	}
	if lf.maxBytes != defaultLogMaxBytes {
		t.Fatalf("maxBytes = %d, want %d", lf.maxBytes, defaultLogMaxBytes)
	}
	if lf.keep != defaultLogKeep {
		t.Fatalf("keep = %d, want %d", lf.keep, defaultLogKeep)
	}
	if _, err := lf.Write([]byte("hello\n")); err != nil {
		t.Fatalf("write: %v", err)
	}
	if err := lf.Close(); err != nil {
		t.Fatalf("close: %v", err)
	}
	// Close 后可重复调用。
	if err := lf.Close(); err != nil {
		t.Fatalf("second close: %v", err)
	}
	// 追加模式重开，旧内容保留。
	lf2, err := OpenLogFile(path, 0, 0)
	if err != nil {
		t.Fatalf("reopen: %v", err)
	}
	defer lf2.Close()
	if _, err := lf2.Write([]byte("world\n")); err != nil {
		t.Fatalf("write after reopen: %v", err)
	}
	b, err := os.ReadFile(path)
	if err != nil {
		t.Fatalf("read: %v", err)
	}
	if string(b) != "hello\nworld\n" {
		t.Fatalf("content = %q", string(b))
	}
}

func TestLogFileTailReturnsLastLines(t *testing.T) {
	dir := t.TempDir()
	path := filepath.Join(dir, "tail.log")
	lf, err := OpenLogFile(path, 1<<20, 3)
	if err != nil {
		t.Fatalf("OpenLogFile: %v", err)
	}
	defer lf.Close()

	for i := 1; i <= 20; i++ {
		if _, err := fmt.Fprintf(lf, "line-%02d\n", i); err != nil {
			t.Fatalf("write %d: %v", i, err)
		}
	}

	got, err := lf.Tail(3)
	if err != nil {
		t.Fatalf("Tail(3): %v", err)
	}
	want := []string{"line-18", "line-19", "line-20"}
	if len(got) != len(want) {
		t.Fatalf("Tail(3) = %v, want %v", got, want)
	}
	for i := range want {
		if got[i] != want[i] {
			t.Fatalf("Tail(3)[%d] = %q, want %q", i, got[i], want[i])
		}
	}

	all, err := lf.Tail(0) // 默认 200 行
	if err != nil {
		t.Fatalf("Tail(0): %v", err)
	}
	if len(all) != 20 {
		t.Fatalf("Tail(0) 行数 = %d, want 20", len(all))
	}
	if all[0] != "line-01" || all[19] != "line-20" {
		t.Fatalf("Tail(0) 边界 = %q / %q", all[0], all[19])
	}

	// 过渡：要求超过文件总行数时返回全部。
	over, err := lf.Tail(1000)
	if err != nil {
		t.Fatalf("Tail(1000): %v", err)
	}
	if len(over) != 20 {
		t.Fatalf("Tail(1000) 行数 = %d, want 20", len(over))
	}
}

func TestLogFileTailHandlesLongLine(t *testing.T) {
	dir := t.TempDir()
	path := filepath.Join(dir, "long.log")
	lf, err := OpenLogFile(path, 1<<20, 3)
	if err != nil {
		t.Fatalf("OpenLogFile: %v", err)
	}
	defer lf.Close()
	long := strings.Repeat("y", 100<<10) // 100 KiB 单行，跨多个回读分块
	for i := 0; i < 3; i++ {
		if _, err := lf.Write([]byte(long + "\n")); err != nil {
			t.Fatalf("write %d: %v", i, err)
		}
	}
	if _, err := lf.Write([]byte("short\n")); err != nil {
		t.Fatalf("write short: %v", err)
	}
	got, err := lf.Tail(2)
	if err != nil {
		t.Fatalf("Tail: %v", err)
	}
	if len(got) != 2 {
		t.Fatalf("Tail(2) 行数 = %d, want 2", len(got))
	}
	if got[0] != long || got[1] != "short" {
		t.Fatalf("Tail(2) 内容不符：首行 len=%d, 次行=%q", len(got[0]), got[1])
	}
}

func TestLogFileConcurrentWrites(t *testing.T) {
	dir := t.TempDir()
	path := filepath.Join(dir, "conc.log")
	const maxBytes = 8192
	const keep = 8
	lf, err := OpenLogFile(path, maxBytes, keep)
	if err != nil {
		t.Fatalf("OpenLogFile: %v", err)
	}
	defer lf.Close()

	const workers = 8
	const perWorker = 40
	const lineLen = 100
	payload := func(w int) []byte {
		return []byte(fmt.Sprintf("%02d", w) + strings.Repeat("c", lineLen-3) + "\n")
	}

	var wg sync.WaitGroup
	for w := 0; w < workers; w++ {
		wg.Add(1)
		go func(w int) {
			defer wg.Done()
			p := payload(w)
			for i := 0; i < perWorker; i++ {
				if _, err := lf.Write(p); err != nil {
					t.Errorf("worker %d write %d: %v", w, i, err)
					return
				}
			}
		}(w)
	}
	wg.Wait()

	want := int64(workers * perWorker * lineLen)
	if got := logfileTotalBytes(t, path, keep); got != want {
		t.Fatalf("轮转后总字节数 = %d, want %d", got, want)
	}
	lines, err := lf.Tail(5)
	if err != nil {
		t.Fatalf("Tail: %v", err)
	}
	if len(lines) != 5 {
		t.Fatalf("Tail(5) 行数 = %d, want 5", len(lines))
	}
	for _, line := range lines {
		if len(line) != lineLen-1 {
			t.Fatalf("并发写入后行长度 = %d, want %d", len(line), lineLen-1)
		}
	}
}

// ===== merged from proxytrust_test.go =====

func TestNewProxyTrustDefaults(t *testing.T) {
	p, err := NewProxyTrust(true, "")
	if err != nil {
		t.Fatalf("NewProxyTrust: %v", err)
	}
	if !reflect.DeepEqual(p.TrustedCIDRs, defaultTrustedCIDRs) {
		t.Fatalf("默认信任列表 = %v, want %v", p.TrustedCIDRs, defaultTrustedCIDRs)
	}
	cases := []struct {
		ip   string
		want bool
	}{
		{"10.1.2.3", true},
		{"172.20.1.1", true},
		{"192.168.31.23", true},
		{"127.0.0.1", true},
		{"::1", true},
		{"8.8.8.8", false},
		{"203.0.113.9", false},
		{"2001:db8::1", false},
	}
	for _, c := range cases {
		ip := parseAddrIP(c.ip)
		if ip == nil {
			t.Fatalf("parse %q failed", c.ip)
		}
		if got := p.trusted(ip); got != c.want {
			t.Fatalf("trusted(%s) = %v, want %v", c.ip, got, c.want)
		}
	}
}

func TestNewProxyTrustSingleIPAndCIDR(t *testing.T) {
	p, err := NewProxyTrust(true, "192.168.1.5, ::1 , 2001:db8::/32")
	if err != nil {
		t.Fatalf("NewProxyTrust: %v", err)
	}
	want := []string{"192.168.1.5/32", "::1/128", "2001:db8::/32"}
	if !reflect.DeepEqual(p.TrustedCIDRs, want) {
		t.Fatalf("TrustedCIDRs = %v, want %v", p.TrustedCIDRs, want)
	}
	if !p.trusted(parseAddrIP("192.168.1.5")) {
		t.Fatal("单个 IP 应转成 /32 并被信任")
	}
	if !p.trusted(parseAddrIP("2001:db8::abcd")) {
		t.Fatal("IPv6 CIDR 未生效")
	}
	if p.trusted(parseAddrIP("192.168.1.6")) {
		t.Fatal("非列表内 IP 不应被信任")
	}

	if _, err := NewProxyTrust(true, "10.0.0.0/8,not-an-ip"); err == nil {
		t.Fatal("非法条目应返回错误")
	}
}

// proxyTrustCapture 记录中间件处理后的请求特征。
type proxyTrustCapture struct {
	clientIP string
	host     string
	proto    string
	protoOK  bool
}

func (c *proxyTrustCapture) handler() http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		c.clientIP = ClientIP(r)
		c.host = r.Host
		c.proto, c.protoOK = r.Context().Value(ctxKeyProto).(string)
		w.WriteHeader(http.StatusNoContent)
	})
}

func TestProxyTrustMiddlewareForwardedHeaders(t *testing.T) {
	p, err := NewProxyTrust(true, "")
	if err != nil {
		t.Fatalf("NewProxyTrust: %v", err)
	}
	var capture proxyTrustCapture
	h := p.Middleware(capture.handler())

	req := httptest.NewRequest(http.MethodGet, "http://backend.local/api/x", nil)
	req.RemoteAddr = "127.0.0.1:4321"
	req.Host = "backend.local"
	req.Header.Set("X-Forwarded-For", "203.0.113.99, 198.51.100.7, 10.0.0.5")
	req.Header.Set("X-Forwarded-Proto", "https")
	req.Header.Set("X-Forwarded-Host", "music.example.com")
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, req)

	if rec.Code != http.StatusNoContent {
		t.Fatalf("status = %d", rec.Code)
	}
	// 右起 10.0.0.5 可信 → 跳过；198.51.100.7 是第一个非信任地址；
	// 最左侧 203.0.113.99 可能是伪造，忽略。
	if capture.clientIP != "198.51.100.7" {
		t.Fatalf("clientIP = %q, want 198.51.100.7", capture.clientIP)
	}
	if capture.host != "music.example.com" {
		t.Fatalf("host = %q, want music.example.com", capture.host)
	}
	if !capture.protoOK || capture.proto != "https" {
		t.Fatalf("proto = %q ok=%v, want https", capture.proto, capture.protoOK)
	}
}

func TestProxyTrustMiddlewareUntrustedSourceIgnoresHeaders(t *testing.T) {
	p, err := NewProxyTrust(true, "10.0.0.0/8")
	if err != nil {
		t.Fatalf("NewProxyTrust: %v", err)
	}
	var capture proxyTrustCapture
	h := p.Middleware(capture.handler())

	req := httptest.NewRequest(http.MethodGet, "http://backend.local/api/x", nil)
	req.RemoteAddr = "203.0.113.9:5555"
	req.Host = "backend.local"
	req.Header.Set("X-Forwarded-For", "1.1.1.1")
	req.Header.Set("X-Forwarded-Proto", "https")
	req.Header.Set("X-Forwarded-Host", "evil.example.com")
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, req)

	if capture.clientIP != "203.0.113.9" {
		t.Fatalf("clientIP = %q, want 203.0.113.9（非信任来源不得改写）", capture.clientIP)
	}
	if capture.host != "backend.local" {
		t.Fatalf("host = %q, want backend.local", capture.host)
	}
	if capture.protoOK {
		t.Fatalf("非信任来源不应写入 proto, got %q", capture.proto)
	}
}

func TestProxyTrustMiddlewareIPv6(t *testing.T) {
	p, err := NewProxyTrust(true, "")
	if err != nil {
		t.Fatalf("NewProxyTrust: %v", err)
	}
	var capture proxyTrustCapture
	h := p.Middleware(capture.handler())

	req := httptest.NewRequest(http.MethodGet, "http://backend.local/", nil)
	req.RemoteAddr = "[::1]:9000"
	req.Header.Set("X-Forwarded-For", "[2001:db8::42]:443")
	req.Header.Set("X-Forwarded-Host", "[2001:db8::1]:8080")
	h.ServeHTTP(httptest.NewRecorder(), req)

	if capture.clientIP != "2001:db8::42" {
		t.Fatalf("IPv6 clientIP = %q, want 2001:db8::42", capture.clientIP)
	}
	if capture.host != "[2001:db8::1]:8080" {
		t.Fatalf("IPv6 host = %q", capture.host)
	}
}

func TestProxyTrustMiddlewareDisabled(t *testing.T) {
	p, err := NewProxyTrust(false, "")
	if err != nil {
		t.Fatalf("NewProxyTrust: %v", err)
	}
	var capture proxyTrustCapture
	h := p.Middleware(capture.handler())

	req := httptest.NewRequest(http.MethodGet, "http://backend.local/", nil)
	req.RemoteAddr = "127.0.0.1:1234"
	req.Host = "backend.local"
	req.Header.Set("X-Forwarded-For", "198.51.100.7")
	req.Header.Set("X-Forwarded-Host", "evil.example.com")
	h.ServeHTTP(httptest.NewRecorder(), req)

	if capture.clientIP != "127.0.0.1" {
		t.Fatalf("disabled clientIP = %q, want 127.0.0.1", capture.clientIP)
	}
	if capture.host != "backend.local" {
		t.Fatalf("disabled host = %q, want backend.local", capture.host)
	}
}

func TestProxyTrustNilSafe(t *testing.T) {
	var p *ProxyTrust
	var capture proxyTrustCapture
	h := p.Middleware(capture.handler())
	req := httptest.NewRequest(http.MethodGet, "http://backend.local/", nil)
	req.RemoteAddr = "127.0.0.1:1"
	h.ServeHTTP(httptest.NewRecorder(), req)
	if capture.clientIP != "127.0.0.1" {
		t.Fatalf("nil ProxyTrust clientIP = %q", capture.clientIP)
	}
}

func TestClientIP(t *testing.T) {
	cases := []struct {
		remote string
		want   string
	}{
		{"1.2.3.4:5678", "1.2.3.4"},
		{"[2001:db8::1]:443", "2001:db8::1"},
		{"127.0.0.1", "127.0.0.1"},
		{"::1", "::1"},
		{"broken-addr", "broken-addr"},
		{"", ""},
	}
	for _, c := range cases {
		r := &http.Request{RemoteAddr: c.remote}
		if got := ClientIP(r); got != c.want {
			t.Fatalf("ClientIP(%q) = %q, want %q", c.remote, got, c.want)
		}
	}
	if got := ClientIP(nil); got != "" {
		t.Fatalf("ClientIP(nil) = %q, want empty", got)
	}
}

// ===== merged from share_test.go =====

func TestShareStoreAddGetRemove(t *testing.T) {
	dir := t.TempDir()
	st := newShareStore(filepath.Join(dir, "shares.json"))

	s := &Share{Token: "tok1", Kind: "track", ID: "t1", Title: "歌", CreatedAt: time.Now().Unix()}
	st.Add(s)

	got := st.Peek("tok1")
	if got == nil || got.Title != "歌" {
		t.Fatalf("Peek 应命中，得到 %#v", got)
	}
	if hit := st.Get("tok1"); hit == nil {
		t.Fatal("Get 应命中")
	}
	if st.List()[0].Hits != 1 {
		t.Fatalf("Get 应累加命中数，实际 %d", st.List()[0].Hits)
	}
	if !st.Remove("tok1") {
		t.Fatal("Remove 应返回 true")
	}
	if st.Peek("tok1") != nil {
		t.Fatal("删除后不应命中")
	}
}

func TestShareStoreExpiry(t *testing.T) {
	st := newShareStore(filepath.Join(t.TempDir(), "shares.json"))
	st.Add(&Share{Token: "old", Kind: "track", ID: "t1", CreatedAt: time.Now().Add(-2 * time.Hour).Unix(), ExpiresAt: time.Now().Add(-time.Hour).Unix()})
	st.Add(&Share{Token: "new", Kind: "track", ID: "t2", CreatedAt: time.Now().Unix()})

	if st.Peek("old") != nil {
		t.Fatal("过期分享不应命中")
	}
	if st.Peek("new") == nil {
		t.Fatal("未过期分享应命中")
	}
	if n := len(st.List()); n != 1 {
		t.Fatalf("List 应只返回未过期项，实际 %d", n)
	}
	// 新增时顺手清掉过期项
	st.Add(&Share{Token: "x", Kind: "album", ID: "a1", CreatedAt: time.Now().Unix()})
	if st.Peek("old") != nil {
		t.Fatal("add 后过期项应被清理")
	}
}

func TestShareStorePersist(t *testing.T) {
	p := filepath.Join(t.TempDir(), "shares.json")
	st := newShareStore(p)
	st.Add(&Share{Token: "keep", Kind: "playlist", ID: "p1", Title: "歌单", CreatedAt: time.Now().Unix()})

	again := newShareStore(p)
	if got := again.Peek("keep"); got == nil || got.Title != "歌单" {
		t.Fatalf("应能从磁盘读回，得到 %#v", got)
	}
}

func TestSharePageHTMLEscapes(t *testing.T) {
	h := sharePageHTML(`<b>标题</b>`, `a&b`, "tok")
	if strings.Contains(h, "<b>标题</b>") {
		t.Fatal("标题必须转义，不能原样输出")
	}
	if !strings.Contains(h, "&lt;b&gt;") {
		t.Fatal("应包含转义后的标题")
	}
	if !strings.Contains(h, `const TK="tok"`) {
		t.Fatal("令牌应以 JSON 字符串注入")
	}
}

// ===== merged from tee_test.go =====

// ---- 假上游：模拟 sidecar 的 /preview（支持 bytes=N- 续传）----

type teeUpstream struct {
	mu     sync.Mutex
	ranges []string
	body   []byte
	delay  time.Duration // 每块之间睡一下，给测试留出「读到一半就关」的窗口
	cut    int           // >0 时只发这么多字节（模拟 Content-Length 撒谎的试听片段）
}

func (u *teeUpstream) lastRange() string {
	u.mu.Lock()
	defer u.mu.Unlock()
	if len(u.ranges) == 0 {
		return ""
	}
	return u.ranges[len(u.ranges)-1]
}

func (u *teeUpstream) allRanges() []string {
	u.mu.Lock()
	defer u.mu.Unlock()
	return append([]string(nil), u.ranges...)
}

func (u *teeUpstream) handle(w http.ResponseWriter, r *http.Request) {
	u.mu.Lock()
	u.ranges = append(u.ranges, r.Header.Get("Range"))
	body := u.body
	delay := u.delay
	cut := u.cut
	u.mu.Unlock()

	start := 0
	if rng := r.Header.Get("Range"); rng != "" {
		spec := strings.TrimPrefix(strings.ToLower(strings.TrimSpace(rng)), "bytes=")
		if i := strings.Index(spec, "-"); i > 0 {
			if n, err := strconv.Atoi(spec[:i]); err == nil {
				start = n
			}
		}
		if start >= len(body) {
			w.Header().Set("Content-Range", "bytes */"+strconv.Itoa(len(body)))
			w.WriteHeader(http.StatusRequestedRangeNotSatisfiable)
			return
		}
		w.Header().Set("Content-Range", fmt.Sprintf("bytes %d-%d/%d", start, len(body)-1, len(body)))
		w.Header().Set("Content-Length", strconv.Itoa(len(body)-start))
		w.Header().Set("Content-Type", "audio/mpeg")
		w.WriteHeader(http.StatusPartialContent)
	} else {
		w.Header().Set("Content-Length", strconv.Itoa(len(body)))
		w.Header().Set("Content-Type", "audio/mpeg")
		w.WriteHeader(http.StatusOK)
	}

	end := len(body)
	if cut > 0 && start+cut < end {
		end = start + cut
	}
	flusher, _ := w.(http.Flusher)
	const chunk = 16 << 10
	for off := start; off < end; off += chunk {
		to := off + chunk
		if to > end {
			to = end
		}
		if _, err := w.Write(body[off:to]); err != nil {
			return
		}
		if flusher != nil {
			flusher.Flush()
		}
		if delay > 0 {
			time.Sleep(delay)
		}
	}
}

// teeTestAudio 造一段内容确定的「音频」字节。
func teeTestAudio(n int) []byte {
	b := make([]byte, n)
	for i := range b {
		b[i] = byte(i*31 + 7)
	}
	copy(b, []byte("ID3\x04\x00\x00\x00\x00\x00\x00"))
	return b
}

// ---- 测试环境：直接挂 handleOnlinePreview，绕过登录态 ----

type teeEnv struct {
	t   *testing.T
	api *API
	db  *DB
	sc  *Scanner
	lib string
	srv *httptest.Server
}

func newTeeEnv(t *testing.T, upstreamURL string) *teeEnv {
	t.Helper()
	// 用例只验边听边存的落盘逻辑，上游是 httptest。preview 现在是「Go 源优先」，
	// 不关掉它，每个用例都会拿假 id 去打真源，卡在 DNS/超时上（实测整包挂死）。
	t.Setenv("SY_ONLINE_GO", "off")
	lib := t.TempDir()
	dataDir := t.TempDir()
	db, err := OpenDB(dataDir)
	if err != nil {
		t.Fatal(err)
	}
	db.EnsureRoots([]string{lib})
	covers := OpenCovers(filepath.Join(dataDir, "covers"))
	sc := NewScanner(db, covers, filepath.Join(dataDir, "lyrics"))
	api := NewAPI(db, sc, covers, webHandler(), "", newOnlineClient(upstreamURL, "secret"))
	srv := httptest.NewServer(http.HandlerFunc(api.handleOnlinePreview))
	t.Cleanup(srv.Close)
	// 这个环境只挂 preview 一个 handler：回环取流必须指到它，否则 tee 拿不到直链。
	api.loopbackOverride = srv.URL
	// 注册顺序很关键：这行在 t.TempDir() 之后，所以它先于目录清理执行。
	t.Cleanup(func() { quiesceScanner(sc, 250*time.Millisecond) })
	return &teeEnv{t: t, api: api, db: db, sc: sc, lib: lib, srv: srv}
}

// quiesceScanner 等到扫描器连续 quiet 时长都没在跑，才放行后面的目录删除。
// 起因：tee 转正（.part → 正式文件）会触发一次扫描，而 t.TempDir 的 RemoveAll
// 在 Windows 上与「目录正被写入」撞车，报 `TempDir RemoveAll cleanup: unlinkat …
// The directory is not empty.`——实测 30 次里 4 次，测试因此偶发红，让人不敢信
// 这套回归。这个函数在 TempDir cleanup 之前跑（注册更晚 ⇒ 先执行），留出安静期。
func quiesceScanner(sc *Scanner, quiet time.Duration) {
	if sc == nil {
		return
	}
	deadline := time.Now().Add(5 * time.Second)
	var calmSince time.Time
	for time.Now().Before(deadline) {
		if sc.State().Running {
			calmSince = time.Time{}
		} else if calmSince.IsZero() {
			calmSince = time.Now()
		} else if time.Since(calmSince) >= quiet {
			return
		}
		time.Sleep(20 * time.Millisecond)
	}
}

func (e *teeEnv) get(query string) *http.Response {
	e.t.Helper()
	resp, err := http.Get(e.srv.URL + "/preview?" + query)
	if err != nil {
		e.t.Fatal(err)
	}
	return resp
}

func (e *teeEnv) part(key string) string {
	return filepath.Join(e.db.Dir(), "tee", sha1hex(key)+".part")
}

// waitIdle 等 handler 收尾（tee 会话释放），避免断言时数据还在写。
func (e *teeEnv) waitIdle() {
	e.t.Helper()
	deadline := time.Now().Add(10 * time.Second)
	for time.Now().Before(deadline) {
		if teeMgr.activeCount() == 0 {
			time.Sleep(30 * time.Millisecond)
			if teeMgr.activeCount() == 0 {
				return
			}
		}
		time.Sleep(10 * time.Millisecond)
	}
	e.t.Fatal("tee 会话没有在预期时间内结束")
}

func (e *teeEnv) waitFile(p string) {
	e.t.Helper()
	deadline := time.Now().Add(10 * time.Second)
	for time.Now().Before(deadline) {
		if st, err := os.Stat(p); err == nil && st.Size() > 0 {
			return
		}
		time.Sleep(10 * time.Millisecond)
	}
	e.t.Fatalf("等不到文件：%s", p)
}

// waitScan 等转正后触发的后台扫描结束，免得 TempDir 清理与扫描打架。
func (e *teeEnv) waitScan() {
	e.t.Helper()
	time.Sleep(80 * time.Millisecond) // 给转正后的 goroutine 一点启动时间
	deadline := time.Now().Add(15 * time.Second)
	for time.Now().Before(deadline) {
		if !e.sc.State().Running {
			return
		}
		time.Sleep(20 * time.Millisecond)
	}
}

// teeQueryFor 每个用例用不同的 id：teeMgr 的 key 是全局的（sha1(source:id)），
// 同一首会在并发/残留会话时退化成纯代理，测试之间不能互相影响。
func teeQueryFor(id string) string {
	return "source=netease&id=" + id +
		"&name=%E7%A8%BB%E9%A6%99&singer=%E5%91%A8%E6%9D%B0%E4%BC%A6"
}

// 1) 完整听完：.part 内容与上游一致，结束后转正到 <根>/在线/ 且 .part 消失。
func TestTeeSavesAndPromotes(t *testing.T) {
	t.Setenv("SY_TEE", "1")
	body := teeTestAudio(256 << 10)
	up := &teeUpstream{body: body}
	upSrv := httptest.NewServer(http.HandlerFunc(up.handle))
	defer upSrv.Close()
	env := newTeeEnv(t, upSrv.URL)

	part := env.part("netease:1001")
	resp := env.get(teeQueryFor("1001"))
	if resp.StatusCode != 200 {
		t.Fatalf("应 200，实际 %d", resp.StatusCode)
	}
	if cl := resp.Header.Get("Content-Length"); cl != strconv.Itoa(len(body)) {
		t.Fatalf("Content-Length 应透传上游: %q", cl)
	}
	got, err := io.ReadAll(resp.Body)
	resp.Body.Close()
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(got, body) {
		t.Fatalf("客户端收到的字节与上游不一致：%d vs %d", len(got), len(body))
	}
	// 边听边存：读取过程中 .part 里的字节必须是上游的前缀
	env.waitIdle()

	final := filepath.Join(env.lib, "在线", "稻香 - 周杰伦.mp3")
	env.waitFile(final)
	saved, err := os.ReadFile(final)
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(saved, body) {
		t.Fatalf("转正文件内容不对：%d vs %d", len(saved), len(body))
	}
	if _, err := os.Stat(part); !os.IsNotExist(err) {
		t.Fatalf("转正后 .part 应消失，实际 %v", err)
	}
	env.waitScan()

	// 再听一遍：同名不能覆盖，应落成「稻香 - 周杰伦 (1).mp3」
	resp2 := env.get(teeQueryFor("1001"))
	if _, err := io.ReadAll(resp2.Body); err != nil {
		t.Fatal(err)
	}
	resp2.Body.Close()
	env.waitIdle()
	env.waitFile(filepath.Join(env.lib, "在线", "稻香 - 周杰伦 (1).mp3"))
	env.waitScan()
}

// 2) 中途关掉：不转正，.part 保留且内容是上游前缀。
func TestTeeKeepsPartWhenClientStops(t *testing.T) {
	t.Setenv("SY_TEE", "1")
	body := teeTestAudio(3 << 20)
	up := &teeUpstream{body: body, delay: 3 * time.Millisecond}
	upSrv := httptest.NewServer(http.HandlerFunc(up.handle))
	defer upSrv.Close()
	env := newTeeEnv(t, upSrv.URL)

	resp := env.get(teeQueryFor("1002"))
	head := make([]byte, 64<<10)
	if _, err := io.ReadFull(resp.Body, head); err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	env.waitIdle()

	part := env.part("netease:1002")
	st, err := os.Stat(part)
	if err != nil {
		t.Fatalf("中断后应保留 .part: %v", err)
	}
	if st.Size() == 0 || st.Size() >= int64(len(body)) {
		t.Fatalf(".part 大小不合理: %d（整首 %d）", st.Size(), len(body))
	}
	saved, err := os.ReadFile(part)
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(saved, body[:len(saved)]) {
		t.Fatalf(".part 不是上游字节的前缀：%d 字节", len(saved))
	}
	if _, err := os.Stat(filepath.Join(env.lib, "在线")); !os.IsNotExist(err) {
		t.Fatalf("中断不该转正，但 在线 目录已存在: %v", err)
	}
}

// 3) 续传：第二次从 .part 大小续写（向上游发 Range），最终文件等于上游全量。
func TestTeeResumesFromPart(t *testing.T) {
	t.Setenv("SY_TEE", "1")
	body := teeTestAudio(3 << 20)
	up := &teeUpstream{body: body, delay: 3 * time.Millisecond}
	upSrv := httptest.NewServer(http.HandlerFunc(up.handle))
	defer upSrv.Close()
	env := newTeeEnv(t, upSrv.URL)

	part := env.part("netease:1003")
	resp := env.get(teeQueryFor("1003"))
	if _, err := io.ReadFull(resp.Body, make([]byte, 64<<10)); err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	env.waitIdle()

	st, err := os.Stat(part)
	if err != nil {
		t.Fatalf("第一次应留下 .part: %v", err)
	}
	partSize := st.Size()
	if partSize == 0 || partSize >= int64(len(body)) {
		t.Fatalf("第一次的 .part 大小不合理: %d", partSize)
	}
	if n := teeMgr.activeCount(); n != 0 {
		t.Fatalf("前置条件：仍有 %d 个 tee 会话在跑，第二次会退化成纯代理", n)
	}

	// 第二次：应从断点续传，客户端仍拿到从头开始的完整流
	resp2 := env.get(teeQueryFor("1003"))
	got, err := io.ReadAll(resp2.Body)
	resp2.Body.Close()
	if err != nil {
		t.Fatal(err)
	}
	// tee 会话是异步收尾的：上游那条 Range 请求记进 ranges 的时刻可能比客户端的 EOF
	// 晚一拍（实测偶发：这里读 lastRange 拿到空串，紧接着 allRanges 里已经有这条）。
	// 所以先等会话结束，再断言「收到过这条续传 Range」——这才是要守的契约。
	env.waitIdle()
	want := fmt.Sprintf("bytes=%d-", partSize)
	gotRange := false
	for _, rng := range up.allRanges() {
		if rng == want {
			gotRange = true
			break
		}
	}
	if !gotRange {
		t.Fatalf("续传应发 Range %s，上游实际收到 %v", want, up.allRanges())
	}
	if !bytes.Equal(got, body) {
		t.Fatalf("续传后客户端应拿到完整流：%d vs %d", len(got), len(body))
	}

	final := filepath.Join(env.lib, "在线", "稻香 - 周杰伦.mp3")
	env.waitFile(final)
	saved, err := os.ReadFile(final)
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(saved, body) {
		t.Fatalf("续传转正后的文件不等于上游全量：%d vs %d", len(saved), len(body))
	}
	if _, err := os.Stat(part); !os.IsNotExist(err) {
		t.Fatalf("续传完成后 .part 应消失，实际 %v", err)
	}
	env.waitScan()
}

// 4) SY_TEE=0：纯代理，一个文件都不产生。
func TestTeeDisabledWritesNothing(t *testing.T) {
	t.Setenv("SY_TEE", "0")
	body := teeTestAudio(128 << 10)
	up := &teeUpstream{body: body}
	upSrv := httptest.NewServer(http.HandlerFunc(up.handle))
	defer upSrv.Close()
	env := newTeeEnv(t, upSrv.URL)

	resp := env.get(teeQueryFor("1004"))
	got, err := io.ReadAll(resp.Body)
	resp.Body.Close()
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(got, body) {
		t.Fatalf("关闭开关后仍应正常代理：%d vs %d", len(got), len(body))
	}
	teeDir := filepath.Join(env.db.Dir(), "tee")
	if entries, err := os.ReadDir(teeDir); err == nil && len(entries) > 0 {
		t.Fatalf("SY_TEE=0 不应产生 .part，实际 %d 个文件", len(entries))
	}
	if _, err := os.Stat(filepath.Join(env.lib, "在线")); !os.IsNotExist(err) {
		t.Fatalf("SY_TEE=0 不应转正: %v", err)
	}
}

// 4b) 默认（没设 SY_TEE）：试听是纯代理，不落盘、不入库。
// 用户反馈「试听就下专辑和歌」——默认开启边听边存会在点一下试听时
// 就往库里塞整首歌和一张专辑，所以默认值改成关闭。
func TestTeeOffByDefault(t *testing.T) {
	t.Setenv("SY_TEE", "")
	body := teeTestAudio(128 << 10)
	up := &teeUpstream{body: body}
	upSrv := httptest.NewServer(http.HandlerFunc(up.handle))
	defer upSrv.Close()
	env := newTeeEnv(t, upSrv.URL)

	if plan := env.api.teePrepare(downloadMeta{Source: "netease", ID: "1005", Name: "默认", Singer: "测试"}); plan != nil {
		t.Fatalf("未开启 SY_TEE 时不应下发落盘计划: %+v", plan)
	}
	resp := env.get(teeQueryFor("1005"))
	got, err := io.ReadAll(resp.Body)
	resp.Body.Close()
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(got, body) {
		t.Fatalf("默认应正常代理：%d vs %d", len(got), len(body))
	}
	if entries, err := os.ReadDir(filepath.Join(env.db.Dir(), "tee")); err == nil && len(entries) > 0 {
		t.Fatalf("默认不应产生 .part，实际 %d 个文件", len(entries))
	}
	if _, err := os.Stat(filepath.Join(env.lib, "在线")); !os.IsNotExist(err) {
		t.Fatalf("默认不应转正入库: %v", err)
	}
}

// 5) 上游长度撒谎（只给一小段）：读完了也不足 90%，保留 .part 不转正。
func TestTeeRejectsShortBody(t *testing.T) {
	t.Setenv("SY_TEE", "1")
	full := teeTestAudio(256 << 10)
	up := &teeUpstream{body: full}
	upSrv := httptest.NewServer(http.HandlerFunc(up.handle))
	defer upSrv.Close()
	env := newTeeEnv(t, upSrv.URL)

	meta := downloadMeta{Source: "netease", ID: "9", Name: "短片段", Singer: "测试"}
	plan := env.api.teePrepare(meta)
	if plan == nil {
		t.Fatal("应拿到落盘计划")
	}
	short := full[:len(full)/2]
	res := env.api.teePreview(io.Discard, bytes.NewReader(short), plan, int64(len(full)))
	if res.Promoted {
		t.Fatalf("不足 90%% 不应转正: %+v", res)
	}
	if _, err := os.Stat(plan.Part); err != nil {
		t.Fatalf(".part 应保留: %v", err)
	}
	if _, err := os.Stat(filepath.Join(env.lib, "在线")); !os.IsNotExist(err) {
		t.Fatalf("不应创建 在线 目录: %v", err)
	}
}

// 6) 过期 .part 清理。
func TestTeeSweepsStaleParts(t *testing.T) {
	dir := t.TempDir()
	old := filepath.Join(dir, "old.part")
	fresh := filepath.Join(dir, "fresh.part")
	for _, p := range []string{old, fresh} {
		if err := os.WriteFile(p, []byte("x"), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	stale := time.Now().Add(-25 * time.Hour)
	if err := os.Chtimes(old, stale, stale); err != nil {
		t.Fatal(err)
	}
	if n := teeSweepStale(dir, teePartTTL, map[string]bool{}); n != 1 {
		t.Fatalf("应只清理 1 个过期 .part，实际 %d", n)
	}
	if _, err := os.Stat(old); !os.IsNotExist(err) {
		t.Fatal("过期 .part 应被删除")
	}
	if _, err := os.Stat(fresh); err != nil {
		t.Fatal("未过期 .part 不应被删")
	}
	// 正在写的不能被清掉
	if err := os.Chtimes(fresh, stale, stale); err != nil {
		t.Fatal(err)
	}
	if n := teeSweepStale(dir, teePartTTL, map[string]bool{fresh: true}); n != 0 {
		t.Fatalf("正在写的 .part 不该被清理，实际删了 %d", n)
	}
}

// 7) 并发上限：最多 3 个，第 4 个淘汰最旧的；同一首并发时走纯代理。
func TestTeeCapsConcurrent(t *testing.T) {
	dir := t.TempDir()
	opened := make([]*teeSession, 0, teeMaxConcurrent+1)
	paths := make([]string, 0, teeMaxConcurrent+1)
	defer func() {
		for _, s := range opened {
			s.discard()
			teeMgr.release(s)
		}
	}()

	for i := 0; i < teeMaxConcurrent; i++ {
		p := filepath.Join(dir, fmt.Sprintf("k%d.part", i))
		s, err := teeMgr.acquire(fmt.Sprintf("cap-k%d", i), p, false)
		if err != nil {
			t.Fatalf("第 %d 个应能开: %v", i+1, err)
		}
		opened = append(opened, s)
		paths = append(paths, p)
	}
	if _, err := teeMgr.acquire("cap-k0", filepath.Join(dir, "dup.part"), false); err == nil {
		t.Fatal("同一首歌并发应被拒（退回纯代理）")
	}
	s4, err := teeMgr.acquire("cap-k3", filepath.Join(dir, "k3.part"), false)
	if err != nil {
		t.Fatalf("第 %d 个应能开（淘汰最旧）: %v", teeMaxConcurrent+1, err)
	}
	opened = append(opened, s4)
	if _, err := os.Stat(paths[0]); !os.IsNotExist(err) {
		t.Fatalf("最旧的 .part 应被删除: %v", err)
	}
	if n := teeMgr.activeCount(); n != teeMaxConcurrent {
		t.Fatalf("并发上限应为 %d，实际 %d", teeMaxConcurrent, n)
	}
}

// 8) 文件名清洗 + sidecar 命名习惯。
func TestTeeFilenameSanitized(t *testing.T) {
	got := sanitizeTeeName(`a/b\c:d*e?f"g<h>i|j` + "\x00\x07")
	if strings.ContainsAny(got, `/\:*?"<>|`) {
		t.Fatalf("非法字符没清干净: %q", got)
	}
	if strings.ContainsAny(got, "\x00\x07") {
		t.Fatalf("控制字符没清干净: %q", got)
	}
	if got != "a_b_c_d_e_f_g_h_i_j__" {
		t.Fatalf("清洗结果不符: %q", got)
	}
	if s := sanitizeTeeName("CON"); s != "_CON" {
		t.Fatalf("Windows 保留名应加前缀: %q", s)
	}
	if s := sanitizeTeeName("  ..  "); s != "track" {
		t.Fatalf("空名应回退 track: %q", s)
	}
	if s := sanitizeTeeName(strings.Repeat("歌", 200)); len([]rune(s)) != teeNameMaxRunes {
		t.Fatalf("超长应截断到 %d，实际 %d", teeNameMaxRunes, len([]rune(s)))
	}
	stem := teeFileStem(downloadMeta{Name: "稻香", Singer: "周杰伦", Album: "魔杰座"})
	if stem != "稻香 - 周杰伦 [魔杰座]" {
		t.Fatalf("命名应与 sidecar 一致: %q", stem)
	}
}

// ===== merged from trash_test.go =====

func trTestWrite(t *testing.T, p, body string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
		t.Fatalf("mkdir %s: %v", filepath.Dir(p), err)
	}
	if err := os.WriteFile(p, []byte(body), 0o644); err != nil {
		t.Fatalf("write %s: %v", p, err)
	}
}

func trTestRead(t *testing.T, p string) string {
	t.Helper()
	b, err := os.ReadFile(p)
	if err != nil {
		t.Fatalf("read %s: %v", p, err)
	}
	return string(b)
}

func TestTrashMoveListRestore(t *testing.T) {
	root := t.TempDir()
	src := filepath.Join(root, "song.mp3")
	body := "audio-bytes"
	trTestWrite(t, src, body)
	trashDir := filepath.Join(root, "trash")

	e, err := MoveToTrash(trashDir, src, "guid-1")
	if err != nil {
		t.Fatalf("MoveToTrash: %v", err)
	}
	if e.ID == "" || e.GUID != "guid-1" || e.Size != int64(len(body)) {
		t.Fatalf("unexpected entry: %+v", e)
	}
	if e.OriginalPath != src {
		t.Fatalf("original path = %q, want %q", e.OriginalPath, src)
	}
	if !strings.HasPrefix(filepath.Base(e.StoredPath), e.ID+"-") {
		t.Fatalf("stored name %q should start with id %q", filepath.Base(e.StoredPath), e.ID)
	}
	if _, err := os.Stat(src); !os.IsNotExist(err) {
		t.Fatalf("source should be gone after trash")
	}
	if _, err := os.Stat(e.StoredPath); err != nil {
		t.Fatalf("stored file missing: %v", err)
	}
	if _, err := os.Stat(e.StoredPath + trashMetaSuffix); err != nil {
		t.Fatalf("meta file missing: %v", err)
	}

	list, bad, err := ListTrash(trashDir)
	if err != nil {
		t.Fatalf("ListTrash: %v", err)
	}
	if bad != 0 || len(list) != 1 || list[0].ID != e.ID {
		t.Fatalf("unexpected list (bad=%d): %+v", bad, list)
	}

	got, err := RestoreFromTrash(trashDir, e.ID)
	if err != nil {
		t.Fatalf("RestoreFromTrash: %v", err)
	}
	if got.OriginalPath != src {
		t.Fatalf("restored to %q, want %q", got.OriginalPath, src)
	}
	if trTestRead(t, src) != body {
		t.Fatalf("restored content mismatch")
	}
	if _, err := os.Stat(e.StoredPath); !os.IsNotExist(err) {
		t.Fatalf("stored file should be gone after restore")
	}
	if _, err := os.Stat(e.StoredPath + trashMetaSuffix); !os.IsNotExist(err) {
		t.Fatalf("meta should be gone after restore")
	}
	if _, err := os.Stat(filepath.Dir(e.StoredPath)); !os.IsNotExist(err) {
		t.Fatalf("empty day dir should be removed")
	}
	list, bad, err = ListTrash(trashDir)
	if err != nil {
		t.Fatalf("ListTrash after restore: %v", err)
	}
	if bad != 0 || len(list) != 0 {
		t.Fatalf("trash should be empty, got %+v", list)
	}
}

func TestTrashRestoreRefusesOverwrite(t *testing.T) {
	root := t.TempDir()
	src := filepath.Join(root, "cover.jpg")
	trTestWrite(t, src, "original")
	trashDir := filepath.Join(root, "trash")

	e, err := MoveToTrash(trashDir, src, "guid-2")
	if err != nil {
		t.Fatalf("MoveToTrash: %v", err)
	}
	trTestWrite(t, src, "replacement")
	if _, err := RestoreFromTrash(trashDir, e.ID); err == nil {
		t.Fatalf("restore should refuse to overwrite existing target")
	}
	if body := trTestRead(t, src); body != "replacement" {
		t.Fatalf("existing file must stay untouched, got %q", body)
	}
	list, bad, err := ListTrash(trashDir)
	if err != nil || bad != 0 || len(list) != 1 {
		t.Fatalf("trashed entry should survive failed restore: list=%+v bad=%d err=%v", list, bad, err)
	}
}

func TestTrashMoveMissingSource(t *testing.T) {
	_, err := MoveToTrash(filepath.Join(t.TempDir(), "trash"), filepath.Join(t.TempDir(), "nope.mp3"), "g")
	if err == nil || !strings.HasPrefix(err.Error(), "trash:") {
		t.Fatalf("want contextual trash error, got %v", err)
	}
}

func TestTrashListSkipsBrokenMeta(t *testing.T) {
	root := t.TempDir()
	src := filepath.Join(root, "a.mp3")
	trTestWrite(t, src, "a")
	trashDir := filepath.Join(root, "trash")
	e, err := MoveToTrash(trashDir, src, "g")
	if err != nil {
		t.Fatalf("MoveToTrash: %v", err)
	}
	trTestWrite(t, filepath.Join(trashDir, "20200101", "1-broken.mp3.meta.json"), "{not json")
	list, bad, err := ListTrash(trashDir)
	if err != nil {
		t.Fatalf("ListTrash: %v", err)
	}
	if bad != 1 {
		t.Fatalf("want 1 bad entry, got %d", bad)
	}
	if len(list) != 1 || list[0].ID != e.ID {
		t.Fatalf("good entry should still be listed: %+v", list)
	}
}

func TestTrashPurge(t *testing.T) {
	root := t.TempDir()
	trashDir := filepath.Join(root, "trash")

	fresh := filepath.Join(root, "fresh.mp3")
	trTestWrite(t, fresh, "fresh-data")
	oldE, err := MoveToTrash(trashDir, fresh, "g1")
	if err != nil {
		t.Fatalf("MoveToTrash fresh: %v", err)
	}
	old := filepath.Join(root, "old.mp3")
	trTestWrite(t, old, "old-data-longer")
	staleE, err := MoveToTrash(trashDir, old, "g2")
	if err != nil {
		t.Fatalf("MoveToTrash old: %v", err)
	}

	// 把其中一个条目的删除时间改到 40 天前。
	staleE.DeletedAt = time.Now().Add(-40 * 24 * time.Hour)
	if err := writeTrashMeta(staleE.StoredPath, staleE); err != nil {
		t.Fatalf("rewrite meta: %v", err)
	}

	n, bytes, err := PurgeTrash(trashDir, time.Hour)
	if err != nil {
		t.Fatalf("PurgeTrash(1h): %v", err)
	}
	if n != 1 || bytes != staleE.Size {
		t.Fatalf("want 1 purged entry / %d bytes, got %d / %d", staleE.Size, n, bytes)
	}
	if _, err := os.Stat(staleE.StoredPath); !os.IsNotExist(err) {
		t.Fatalf("stale stored file should be purged")
	}
	if _, err := os.Stat(oldE.StoredPath); err != nil {
		t.Fatalf("fresh entry must survive: %v", err)
	}

	// olderThan<=0 走 30 天默认值：刚才 1 小时清理过的回收站里没有超过 30 天的条目。
	n, bytes, err = PurgeTrash(trashDir, 0)
	if err != nil {
		t.Fatalf("PurgeTrash(default): %v", err)
	}
	if n != 0 || bytes != 0 {
		t.Fatalf("default purge should delete nothing, got %d / %d", n, bytes)
	}
	list, bad, err := ListTrash(trashDir)
	if err != nil || bad != 0 || len(list) != 1 || list[0].ID != oldE.ID {
		t.Fatalf("remaining trash unexpected: %+v bad=%d err=%v", list, bad, err)
	}
}

func TestTrashCrossDeviceFallback(t *testing.T) {
	orig := renameFn
	renameFn = func(oldpath, newpath string) error {
		return &os.LinkError{Op: "rename", Old: oldpath, New: newpath, Err: syscall.Errno(17)}
	}
	t.Cleanup(func() { renameFn = orig })

	root := t.TempDir()
	src := filepath.Join(root, "cross.mp3")
	body := "cross-device-payload"
	trTestWrite(t, src, body)
	trashDir := filepath.Join(root, "trash")

	e, err := MoveToTrash(trashDir, src, "g-cross")
	if err != nil {
		t.Fatalf("MoveToTrash cross-device: %v", err)
	}
	if _, err := os.Stat(src); !os.IsNotExist(err) {
		t.Fatalf("copy+remove should drop the source")
	}
	if got := trTestRead(t, e.StoredPath); got != body {
		t.Fatalf("copied bytes mismatch: %q", got)
	}
	if e.Size != int64(len(body)) {
		t.Fatalf("size mismatch: %d", e.Size)
	}

	if _, err := RestoreFromTrash(trashDir, e.ID); err != nil {
		t.Fatalf("RestoreFromTrash cross-device: %v", err)
	}
	if got := trTestRead(t, src); got != body {
		t.Fatalf("restored bytes mismatch: %q", got)
	}
}

func TestTrashListEmptyDir(t *testing.T) {
	list, bad, err := ListTrash(filepath.Join(t.TempDir(), "missing"))
	if err != nil || bad != 0 || len(list) != 0 {
		t.Fatalf("missing trash dir should be empty, got %+v bad=%d err=%v", list, bad, err)
	}
}

func TestTrashMetaJSONRoundTrip(t *testing.T) {
	e := TrashEntry{ID: "123", OriginalPath: "a/b.mp3", StoredPath: "t/20200101/123-b.mp3", Size: 7, DeletedAt: time.Now().UTC(), GUID: "g"}
	body, err := json.Marshal(e)
	if err != nil {
		t.Fatalf("marshal: %v", err)
	}
	var back TrashEntry
	if err := json.Unmarshal(body, &back); err != nil {
		t.Fatalf("unmarshal: %v", err)
	}
	if back.ID != e.ID || back.GUID != e.GUID || back.Size != e.Size || !back.DeletedAt.Equal(e.DeletedAt) {
		t.Fatalf("round trip mismatch: %+v vs %+v", back, e)
	}
}

// ===== merged from users_admin_test.go =====

// 多用户与权限的回归测试：用户管理接口（仅管理员）+ 收藏/历史/歌单的用户隔离。
// 复用 api_test.go 的 newTestEnv（临时曲库 + 已扫描的曲目 + admin/admin 会话）。

// unwrapData 拆开统一响应壳 {code,message,data}。
func unwrapData(t *testing.T, raw []byte) map[string]any {
	t.Helper()
	var out struct {
		Data map[string]any `json:"data"`
	}
	if err := json.Unmarshal(raw, &out); err != nil {
		t.Fatalf("响应不是 JSON：%s", raw)
	}
	if out.Data == nil {
		return map[string]any{}
	}
	return out.Data
}

// mustData 断言状态码属于 ok 列表并返回 data。
func mustData(t *testing.T, env *testEnv, method, path, token string, body any, ok ...int) map[string]any {
	t.Helper()
	code, raw := env.do(t, method, path, token, body)
	for _, want := range ok {
		if code == want {
			return unwrapData(t, raw)
		}
	}
	t.Fatalf("%s %s -> %d（期望 %v）：%s", method, path, code, ok, raw)
	return nil
}

// mustStatus 断言状态码恰为 want。
func mustStatus(t *testing.T, env *testEnv, method, path, token string, body any, want int) {
	t.Helper()
	code, raw := env.do(t, method, path, token, body)
	if code != want {
		t.Fatalf("%s %s -> %d（期望 %d）：%s", method, path, code, want, raw)
	}
}

// trackIDs 取前 n 首曲目的 id（隔离测试要两首不同的歌）。
func trackIDs(t *testing.T, env *testEnv, token string, n int) []string {
	t.Helper()
	data := mustData(t, env, "GET", "/api/tracks?limit=10", token, nil, 200)
	items, _ := data["items"].([]any)
	if len(items) < n {
		t.Fatalf("曲库只有 %d 首，测试需要 %d 首", len(items), n)
	}
	out := make([]string, 0, n)
	for i := 0; i < n; i++ {
		m, _ := items[i].(map[string]any)
		out = append(out, m["id"].(string))
	}
	return out
}

func TestMultiUserPermissions(t *testing.T) {
	env := newTestEnv(t)
	ids := trackIDs(t, env, env.token, 2)
	trackA, trackB := ids[0], ids[1]

	// ---- ② admin 建用户 → 201，且列表里有 ----
	mustData(t, env, "POST", "/api/users", env.token,
		map[string]any{"name": "bob", "password": "bobpass", "admin": false}, 200, 201)
	bobTok := env.login(t, "bob", "bobpass")

	listCode, listRaw := env.do(t, "GET", "/api/users", env.token, nil)
	if listCode != 200 {
		t.Fatalf("GET /api/users -> %d：%s", listCode, listRaw)
	}
	t.Logf("GET /api/users 响应：%s", listRaw)
	list := unwrapData(t, listRaw)
	items, _ := list["items"].([]any)
	if len(items) != 2 {
		t.Fatalf("用户数应为 2，实际 %d：%v", len(items), list)
	}
	var sawAdmin, sawBob bool
	for _, it := range items {
		m, _ := it.(map[string]any)
		if _, leaked := m["hash"]; leaked {
			t.Fatalf("/api/users 不应返回 hash：%v", m)
		}
		switch m["name"] {
		case "admin":
			sawAdmin = true
			if m["admin"] != true {
				t.Fatalf("admin 应为管理员：%v", m)
			}
		case "bob":
			sawBob = true
			if m["admin"] != false {
				t.Fatalf("bob 不应是管理员：%v", m)
			}
			if _, ok := m["createdAt"]; !ok {
				t.Fatalf("缺少 createdAt：%v", m)
			}
		}
	}
	if !sawAdmin || !sawBob {
		t.Fatalf("列表缺少用户：%v", list)
	}

	// ---- ① 非管理员访问 /api/users → 403 ----
	mustStatus(t, env, "GET", "/api/users", bobTok, nil, 403)
	mustStatus(t, env, "POST", "/api/users", bobTok,
		map[string]any{"name": "eve", "password": "evepass"}, 403)
	mustStatus(t, env, "DELETE", "/api/users/admin", bobTok, nil, 403)

	// ---- ③ 删自己 → 400 ----
	mustStatus(t, env, "DELETE", "/api/users/admin", env.token, nil, 400)

	// ---- ④ 取消最后一个管理员 → 400（删最后一个 admin 同理，由同一不变量兜住）----
	mustStatus(t, env, "POST", "/api/users/admin/admin", env.token, map[string]any{"admin": false}, 400)
	// 直接删 admin 也只有一条路径能给 400：不能删自己 / 不能删最后一个管理员
	mustStatus(t, env, "DELETE", "/api/users/admin", env.token, nil, 400)

	// ---- ⑤ 收藏隔离：A 收藏的曲目不出现在 B 的列表里 ----
	mustData(t, env, "POST", "/api/favorite", env.token,
		map[string]any{"trackId": trackA, "on": true}, 200)
	mustData(t, env, "POST", "/api/favorite", bobTok,
		map[string]any{"trackId": trackB, "on": true}, 200)

	adminFavs := mustData(t, env, "GET", "/api/favorites", env.token, nil, 200)
	if !favHas(adminFavs, trackA) || favHas(adminFavs, trackB) {
		t.Fatalf("admin 收藏应只有 %s：%v", trackA, adminFavs)
	}
	bobFavs := mustData(t, env, "GET", "/api/favorites", bobTok, nil, 200)
	if !favHas(bobFavs, trackB) || favHas(bobFavs, trackA) {
		t.Fatalf("bob 收藏应只有 %s（不能看到 admin 的）：%v", trackB, bobFavs)
	}

	// ---- ⑥ 历史隔离 ----
	mustData(t, env, "POST", "/api/history", env.token,
		map[string]any{"trackId": trackA}, 200)
	mustData(t, env, "POST", "/api/history", bobTok,
		map[string]any{"trackId": trackB}, 200)

	adminHist := mustData(t, env, "GET", "/api/history", env.token, nil, 200)
	if !histHas(adminHist, trackA) || histHas(adminHist, trackB) {
		t.Fatalf("admin 历史应只有 %s：%v", trackA, adminHist)
	}
	bobHist := mustData(t, env, "GET", "/api/history", bobTok, nil, 200)
	if !histHas(bobHist, trackB) || histHas(bobHist, trackA) {
		t.Fatalf("bob 历史应只有 %s（不能看到 admin 的）：%v", trackB, bobHist)
	}

	// ---- ⑦ 歌单跨用户不可见 / 不可改 ----
	pl := mustData(t, env, "POST", "/api/playlists", env.token,
		map[string]any{"name": "admin 的歌单", "trackIds": []string{trackA}}, 200)
	plID, _ := pl["id"].(string)
	if plID == "" {
		t.Fatalf("建歌单没返回 id：%v", pl)
	}
	bobLists := mustData(t, env, "GET", "/api/playlists", bobTok, nil, 200)
	for _, it := range bobLists["items"].([]any) {
		if m, _ := it.(map[string]any); m["id"] == plID {
			t.Fatalf("bob 不应看到 admin 的歌单：%v", bobLists)
		}
	}
	mustStatus(t, env, "GET", "/api/playlist/"+plID, bobTok, nil, 403)
	mustStatus(t, env, "PATCH", "/api/playlist/"+plID, bobTok, map[string]any{"name": "改掉"}, 403)
	mustStatus(t, env, "POST", "/api/playlist/"+plID+"/tracks", bobTok, map[string]any{"trackId": trackB}, 403)
	mustStatus(t, env, "DELETE", "/api/playlist/"+plID, bobTok, nil, 403)
	// owner 自己仍然可以读写
	mustData(t, env, "GET", "/api/playlist/"+plID, env.token, nil, 200)

	// ---- 删除用户：会话立即失效，数据一并清掉 ----
	mustData(t, env, "DELETE", "/api/users/bob", env.token, nil, 200)
	mustStatus(t, env, "GET", "/api/favorites", bobTok, nil, 401)
	mustStatus(t, env, "POST", "/api/auth/login", "",
		map[string]string{"username": "bob", "pw": "bobpass"}, 401)
	if a := mustData(t, env, "GET", "/api/favorites", env.token, nil, 200); !favHas(a, trackA) {
		t.Fatalf("删 bob 不应影响 admin 的收藏：%v", a)
	}
}

// favHas 判断收藏列表里有没有某首歌。
func favHas(data map[string]any, id string) bool {
	items, _ := data["items"].([]any)
	for _, it := range items {
		if m, _ := it.(map[string]any); m["id"] == id {
			return true
		}
	}
	return false
}

// histHas 判断历史列表里有没有某首歌（每条是 {track:{...}}）。
func histHas(data map[string]any, id string) bool {
	items, _ := data["items"].([]any)
	for _, it := range items {
		m, _ := it.(map[string]any)
		if tr, _ := m["track"].(map[string]any); tr != nil && tr["id"] == id {
			return true
		}
	}
	return false
}

// TestUserAdminPasswordReset 覆盖管理员重置他人密码（原 /api/auth/pw 只改自己）。
func TestUserAdminPasswordReset(t *testing.T) {
	env := newTestEnv(t)
	mustData(t, env, "POST", "/api/users", env.token,
		map[string]any{"name": "carol", "password": "carolpw"}, 200, 201)
	// 密码太短 → 400
	mustStatus(t, env, "POST", "/api/users/carol/pw", env.token, map[string]any{"password": "123"}, 400)
	// 管理员重置 → 200，旧密码失效、新密码可登录
	mustData(t, env, "POST", "/api/users/carol/pw", env.token,
		map[string]any{"password": "newpass1"}, 200)
	mustStatus(t, env, "POST", "/api/auth/login", "",
		map[string]string{"username": "carol", "pw": "carolpw"}, 401)
	carolTok := env.login(t, "carol", "newpass1")
	if carolTok == "" {
		t.Fatal("新密码登录失败")
	}
	// 授予/取消管理员
	mustData(t, env, "POST", "/api/users/carol/admin", env.token, map[string]any{"admin": true}, 200)
	if me := mustData(t, env, "GET", "/api/auth/me", carolTok, nil, 200); me["admin"] != true {
		t.Fatalf("carol 应已是管理员：%v", me)
	}
	mustData(t, env, "POST", "/api/users/carol/admin", env.token, map[string]any{"admin": false}, 200)
	if me := mustData(t, env, "GET", "/api/auth/me", carolTok, nil, 200); me["admin"] != false {
		t.Fatalf("carol 应已不是管理员：%v", me)
	}
}

// TestLegacyLibraryMigration 老库（没有 admin/createdAt、收藏是公共 map）
// 载入后：唯一用户变管理员，公共收藏归到他名下，历史补上归属。
func TestLegacyLibraryMigration(t *testing.T) {
	dir := t.TempDir()
	legacy := `{"version":1,` +
		`"users":{"admin":{"name":"admin","salt":"s","hash":"h","enc":""}},` +
		`"tracks":[{"id":"track-old","path":"legacy/a.mp3","title":"旧歌","artist":"老歌手","album":"老专辑","duration":100}],` +
		`"playlists":[],"favorites":{"track-old":1700000000},` +
		`"history":[{"trackId":"track-old","at":1700000000,"source":"app"}]}`
	if err := os.WriteFile(filepath.Join(dir, "library.json"), []byte(legacy), 0o644); err != nil {
		t.Fatal(err)
	}
	db, err := OpenDB(dir)
	if err != nil {
		t.Fatal(err)
	}
	u := db.User("admin")
	if u == nil || !u.Admin {
		t.Fatalf("老库唯一用户应被提升为管理员：%+v", u)
	}
	if u.CreatedAt == 0 {
		t.Fatalf("createdAt 应被补齐：%+v", u)
	}
	if !db.IsAdmin("admin") {
		t.Fatal("IsAdmin(admin) 应为 true")
	}
	if favs := db.FavoriteIDsFor("admin"); favs["track-old"] != 1700000000 {
		t.Fatalf("公共收藏应迁到 admin 名下：%v", favs)
	}
	db.mu.RLock()
	histUser := ""
	if len(db.data.History) > 0 {
		histUser = db.data.History[0].User
	}
	legacyFavs := len(db.data.Favorites)
	db.mu.RUnlock()
	if histUser != "admin" {
		t.Fatalf("老历史应补上归属 admin，实际 %q", histUser)
	}
	if legacyFavs != 0 {
		t.Fatalf("旧 Favorites 应已清空，实际 %d 条", legacyFavs)
	}
	// 落盘后再读一次：迁移结果持久化，不会每次启动重复迁移出新问题
	db2, err := OpenDB(dir)
	if err != nil {
		t.Fatal(err)
	}
	if favs := db2.FavoriteIDsFor("admin"); favs["track-old"] != 1700000000 {
		t.Fatalf("重开库后收藏丢失：%v", favs)
	}
}
