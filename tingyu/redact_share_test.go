package main

import (
	"io"
	"net/http"
	"strings"
	"testing"
	"time"
)

// 访问日志里的请求行必须打码：日志长期留存、还会被用户整段贴进工单。
// 这里逐条钉住「敏感值不许出现在结果里」和「参数名本身要留着」（不然排查时看不出请求长什么样）。
func TestRedactURI(t *testing.T) {
	cases := []struct {
		name    string
		in      string
		keep    []string
		secrets []string
	}{
		{"会话 token", "/api/stream/abc?token=deadbeefcafe", []string{"token="}, []string{"deadbeefcafe"}},
		{"改密口令", "/api/user/password?password=hunter2&user=admin", []string{"password=", "user=admin"}, []string{"hunter2"}},
		{"Subsonic p", "/rest/ping.view?u=a&p=s3cret&v=1", []string{"p="}, []string{"s3cret"}},
		{"stoken", "/rest/stream?stoken=abcd1234", []string{"stoken="}, []string{"abcd1234"}},
		{"非敏感参数不动", "/api/tracks?sort=title&limit=50", []string{"sort=title", "limit=50"}, nil},
		{"解析失败走兜底", "://bad?token=zzz999", []string{"token="}, []string{"zzz999"}},
	}
	for _, c := range cases {
		got := redactURI(c.in)
		for _, k := range c.keep {
			if !strings.Contains(got, k) {
				t.Errorf("%s: 结果 %q 里应该保留 %q", c.name, got, k)
			}
		}
		for _, s := range c.secrets {
			if strings.Contains(got, s) {
				t.Errorf("%s: 结果 %q 里不该出现 %q", c.name, got, s)
			}
		}
	}
	if got := redactURI("/api/proxy/image?url=" + strings.Repeat("a", 400)); len(got) > 210 {
		t.Errorf("超长 URL 没截断，长度 %d", len(got))
	}
	if got := redactURI(""); got != "" {
		t.Errorf("空串应原样返回，得到 %q", got)
	}
}

// 分享有效期策略：默认就带期限，超大值封顶，只有显式 permanent 才是永久。
// 以前前端一律 ttlHours:0，等于每条分享都是永久免登录链接。
func TestShareTTLPolicy(t *testing.T) {
	env := newTestEnv(t)
	// 用扫描出来的真实曲目：UpsertTrack 不刷新 byID 索引，db.Track(id) 会查不到。
	tracks, _, _ := env.db.Snapshot()
	if len(tracks) == 0 {
		t.Fatal("测试库里没有曲目")
	}
	id := tracks[0].ID

	expiry := func(body map[string]any) (string, time.Time) {
		t.Helper()
		d := env.data(t, "POST", "/api/share", body)
		txt, _ := d["expiresAt"].(string)
		if txt == "" {
			t.Fatalf("响应缺 expiresAt: %v", d)
		}
		if txt == "永久" {
			return txt, time.Time{}
		}
		at, err := time.Parse(time.RFC3339, txt)
		if err != nil {
			t.Fatalf("expiresAt 不是 RFC3339：%q", txt)
		}
		return txt, at
	}
	near := func(at time.Time, d time.Duration) bool {
		diff := time.Until(at) - d
		return diff > -2*time.Hour && diff < 2*time.Hour
	}

	// 1) 不传 ttlHours：默认 7 天
	txt, at := expiry(map[string]any{"kind": "track", "id": id})
	if !near(at, 7*24*time.Hour) {
		t.Fatalf("缺省有效期应是 7 天，得到 %s", txt)
	}
	// 2) 老前端传 0：仍然必须是 7 天，不能退化成永久
	txt, at = expiry(map[string]any{"kind": "track", "id": id, "ttlHours": 0})
	if !near(at, 7*24*time.Hour) {
		t.Fatalf("ttlHours:0 应回落到 7 天，得到 %s", txt)
	}
	// 3) 负数同样回落
	txt, at = expiry(map[string]any{"kind": "track", "id": id, "ttlHours": -5})
	if !near(at, 7*24*time.Hour) {
		t.Fatalf("负数应回落到 7 天，得到 %s", txt)
	}
	// 4) 超大值封顶 1 年
	txt, at = expiry(map[string]any{"kind": "track", "id": id, "ttlHours": 999999})
	if !near(at, 365*24*time.Hour) {
		t.Fatalf("超大值应封顶 1 年，得到 %s", txt)
	}
	// 5) 显式永久才永久
	if txt, _ = expiry(map[string]any{"kind": "track", "id": id, "permanent": true}); txt != "永久" {
		t.Fatalf("permanent:true 应为永久，得到 %s", txt)
	}
}

// 前端不再把 token 拼进媒体地址（<img src>、<audio src>），改靠登录时种下的
// HttpOnly cookie。这条测试就是那个改动的守门人：只带 cookie、不带任何查询参数，
// /api/cover 与 /api/stream 必须能过鉴权；不带 cookie 仍然 401。
// 一旦有人把 cookie 分支从 tokenFrom 里删掉，封面和播放会整体 401，这里立刻红。
func TestMediaAuthByCookieOnly(t *testing.T) {
	env := newTestEnv(t)
	tracks, _, _ := env.db.Snapshot()
	var id, key string
	for _, tr := range tracks {
		if tr.CoverKey != "" && id == "" {
			id, key = tr.ID, tr.CoverKey
		}
	}
	if id == "" || key == "" {
		t.Fatal("测试库里没有带封面的曲目")
	}

	// 登录拿 Set-Cookie
	req, _ := http.NewRequest("POST", env.srv.URL+"/api/auth/login",
		strings.NewReader(`{"username":"admin","pw":"admin"}`))
	req.Header.Set("Content-Type", "application/json")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	var cookie *http.Cookie
	for _, c := range resp.Cookies() {
		if c.Name == "ty_token" && c.Value != "" {
			cookie = c
		}
	}
	if cookie == nil {
		t.Fatal("登录响应没有种下 ty_token cookie")
	}

	get := func(path string, withCookie bool) int {
		t.Helper()
		r, _ := http.NewRequest("GET", env.srv.URL+path, nil)
		if withCookie {
			r.AddCookie(cookie)
		}
		rs, err := http.DefaultClient.Do(r)
		if err != nil {
			t.Fatal(err)
		}
		io.Copy(io.Discard, io.LimitReader(rs.Body, 1<<20))
		rs.Body.Close()
		return rs.StatusCode
	}

	if code := get("/api/cover/"+key, true); code != 200 {
		t.Fatalf("只带 cookie 取封面应 200，得到 %d", code)
	}
	if code := get("/api/cover/"+key, false); code != 401 {
		t.Fatalf("不带凭证取封面应 401，得到 %d", code)
	}
	if code := get("/api/stream/"+id, true); code == 401 {
		t.Fatal("只带 cookie 取流不该 401")
	}
}
