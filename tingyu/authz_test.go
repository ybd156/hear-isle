package main

// 权限面回归测试。
//
// 这些用例对应评审里最容易被「以后某次改动」悄悄退化的几条边界：
//   - 管理/破坏性路由必须只对管理员开放（原来只校验「已登录」）
//   - 跨站写请求必须被 Origin 校验挡住
//   - 登出后 token 必须立刻失效
//   - 备份恢复只认备份目录里的文件（不能指哪恢复哪）
//   - 兼容层歌单不能被非 owner 读写

import (
	"encoding/json"
	"io"
	"net/http"
	"strings"
	"testing"
)

// compatDo 打兼容层（/music/api/v1/*），返回 code 字段（0 = 成功）。
func compatDo(t *testing.T, env *testEnv, method, path, token string, body any) (int, map[string]any) {
	t.Helper()
	var rd io.Reader
	if body != nil {
		b, _ := json.Marshal(body)
		rd = strings.NewReader(string(b))
	}
	req, err := http.NewRequest(method, env.srv.URL+path, rd)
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
	raw, _ := io.ReadAll(resp.Body)
	var out map[string]any
	if err := json.Unmarshal(raw, &out); err != nil {
		t.Fatalf("%s %s 响应不是 JSON: %s", method, path, raw)
	}
	if c, ok := out["code"].(float64); ok {
		return int(c), out
	}
	return resp.StatusCode, out
}

// createUser 建用户：创建接口回 201，env.data 只认 200，所以单独包一层。
func createUser(t *testing.T, env *testEnv, name, pw string, admin bool) {
	t.Helper()
	code, raw := env.do(t, "POST", "/api/users", env.token,
		map[string]any{"name": name, "password": pw, "admin": admin})
	if code != 200 && code != 201 {
		t.Fatalf("建用户 %s 失败 %d：%s", name, code, raw)
	}
}

// TestAdminOnlyRoutes 普通用户碰管理/破坏性接口必须 403；管理员不能被误挡。
func TestAdminOnlyRoutes(t *testing.T) {
	env := newTestEnv(t)
	createUser(t, env, "bob", "bobpass", false)
	bob := env.login(t, "bob", "bobpass")

	cases := []struct {
		method, path string
		body         any
	}{
		{"PUT", "/api/settings", map[string]any{"scanInterval": "5m"}},
		{"POST", "/api/scan", map[string]any{}},
		{"POST", "/api/library/roots", map[string]any{"path": "/tmp/tingyu-nope"}},
		{"DELETE", "/api/library/roots", map[string]any{"path": "/tmp/tingyu-nope"}},
		{"POST", "/api/covers/enrich", map[string]any{}},
		{"GET", "/api/backup", nil},
		{"POST", "/api/backup/restore", map[string]any{"path": "x.zip"}},
		{"POST", "/api/trash/purge", map[string]any{}},
		{"POST", "/api/cache/prune", map[string]any{}},
		{"POST", "/api/net/listen", map[string]any{}},
		{"POST", "/api/lx/scripts", map[string]any{"name": "x", "script": "1"}},
	}

	for _, c := range cases {
		code, raw := env.do(t, c.method, c.path, bob, c.body)
		if code != http.StatusForbidden {
			t.Fatalf("%s %s 普通用户应 403，实际 %d：%s", c.method, c.path, code, raw)
		}
	}
	// 管理员：只要不是 403 就行（可能是 400/500，业务参数不对没关系）。
	for _, c := range cases {
		code, raw := env.do(t, c.method, c.path, env.token, c.body)
		if code == http.StatusForbidden {
			t.Fatalf("%s %s 管理员不应被 403 挡住：%s", c.method, c.path, raw)
		}
	}
}

// TestCrossSiteWriteRejected 跨站写请求必须被 Origin 校验拒绝，同源请求照常放行。
func TestCrossSiteWriteRejected(t *testing.T) {
	env := newTestEnv(t)

	send := func(origin string) int {
		req, err := http.NewRequest("PUT", env.srv.URL+"/api/settings",
			strings.NewReader(`{"scanInterval":"7m"}`))
		if err != nil {
			t.Fatal(err)
		}
		req.Header.Set("Content-Type", "application/json")
		req.Header.Set("Authorization", "Bearer "+env.token)
		req.Header.Set("Origin", origin)
		resp, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer resp.Body.Close()
		io.Copy(io.Discard, resp.Body)
		return resp.StatusCode
	}

	if code := send("https://evil.example"); code != http.StatusForbidden {
		t.Fatalf("跨站写请求应 403，实际 %d", code)
	}
	if code := send(env.srv.URL); code != http.StatusOK {
		t.Fatalf("同源写请求应 200，实际 %d", code)
	}
	// 不带 Origin 的非浏览器客户端（curl / App）不该被误伤。
	req, _ := http.NewRequest("PUT", env.srv.URL+"/api/settings", strings.NewReader(`{"scanInterval":"7m"}`))
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("Authorization", "Bearer "+env.token)
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	io.Copy(io.Discard, resp.Body)
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("无 Origin 的写请求应 200，实际 %d", resp.StatusCode)
	}
}

// TestLogoutInvalidatesToken 登出必须让当前 token 立刻失效。
func TestLogoutInvalidatesToken(t *testing.T) {
	env := newTestEnv(t)
	tok := env.login(t, "admin", "admin")

	if code, raw := env.do(t, "GET", "/api/settings", tok, nil); code != 200 {
		t.Fatalf("登录态应可用，实际 %d：%s", code, raw)
	}
	if code, raw := env.do(t, "POST", "/api/auth/logout", tok, nil); code != 200 {
		t.Fatalf("登出失败 %d：%s", code, raw)
	}
	if code, raw := env.do(t, "GET", "/api/settings", tok, nil); code != http.StatusUnauthorized {
		t.Fatalf("登出后旧 token 应 401，实际 %d：%s", code, raw)
	}
}

// TestBackupRestoreRejectsOutsidePath 恢复只认备份目录内的文件。
func TestBackupRestoreRejectsOutsidePath(t *testing.T) {
	env := newTestEnv(t)
	outside := []string{
		"../../../etc/passwd.zip",
		"/etc/passwd.zip",
		`C:\Windows\win.ini`,
	}
	for _, p := range outside {
		code, raw := env.do(t, "POST", "/api/backup/restore", env.token, map[string]any{"path": p})
		if code != http.StatusBadRequest {
			t.Fatalf("path=%q 应 400，实际 %d：%s", p, code, raw)
		}
	}
}

// TestCompatPlaylistOwnership 兼容层歌单只有 owner 和管理员能看能改。
func TestCompatPlaylistOwnership(t *testing.T) {
	env := newTestEnv(t)
	createUser(t, env, "bob", "bobpass", false)
	createUser(t, env, "carol", "carolpass", false)
	bob := env.login(t, "bob", "bobpass")
	carol := env.login(t, "carol", "carolpass")

	code, out := compatDo(t, env, "POST", "/music/api/v1/playlist/create", bob, map[string]any{"name": "bob 的歌单"})
	if code != 0 {
		t.Fatalf("bob 建歌单失败：%v", out)
	}
	data, _ := out["data"].(map[string]any)
	guid, _ := data["guid"].(string)
	if guid == "" {
		t.Fatalf("建歌单没有返回 guid：%v", out)
	}

	// 另一个普通用户读详情应被拒
	if code, out := compatDo(t, env, "GET", "/music/api/v1/playlist/detail?guid="+guid, carol, nil); code != 403 {
		t.Fatalf("非 owner 读歌单详情应 403，实际 %d：%v", code, out)
	}
	// 另一个普通用户的列表里不该出现别人的歌单
	_, out = compatDo(t, env, "GET", "/music/api/v1/playlist/list", carol, nil)
	if list, ok := out["data"].(map[string]any)["list"].([]any); ok {
		for _, it := range list {
			if m, _ := it.(map[string]any); m["guid"] == guid {
				t.Fatalf("列表里泄漏了别人的歌单：%v", m)
			}
		}
	}
	// 另一个普通用户删别人的歌单应被拒
	if code, out := compatDo(t, env, "POST", "/music/api/v1/playlist/delete", carol, map[string]any{"guid": guid}); code != 403 {
		t.Fatalf("非 owner 删歌单应 403，实际 %d：%v", code, out)
	}
	// owner 自己能读到
	if code, out := compatDo(t, env, "GET", "/music/api/v1/playlist/detail?guid="+guid, bob, nil); code != 0 {
		t.Fatalf("owner 读自己的歌单应成功，实际 %d：%v", code, out)
	}
	// 管理员可以看（与 web 端 canEditPlaylist 同语义：管理员有全库权限）
	if code, out := compatDo(t, env, "GET", "/music/api/v1/playlist/detail?guid="+guid, env.token, nil); code != 0 {
		t.Fatalf("管理员读歌单应成功，实际 %d：%v", code, out)
	}
}

// TestWeakPasswordFlag 默认/弱口令要在 /api/settings 里暴露出来，改强后消失。
func TestWeakPasswordFlag(t *testing.T) {
	env := newTestEnv(t)
	// newTestEnv 里 admin 的明文口令是 "admin"，属于弱口令
	d := env.data(t, "GET", "/api/settings", nil)
	if d["weakPassword"] != true {
		t.Fatalf("弱口令应标记 weakPassword=true：%v", d["weakPassword"])
	}
	env.data(t, "POST", "/api/auth/pw", map[string]any{"old": "admin", "new": "Str0ng-Passw0rd!"})
	d = env.data(t, "GET", "/api/settings", nil)
	if d["weakPassword"] != false {
		t.Fatalf("改成强口令后 weakPassword 应为 false：%v", d["weakPassword"])
	}
}
