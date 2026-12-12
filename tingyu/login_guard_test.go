package main

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"
)

// 限速器本身：同一 IP 连续失败到上限后必须拦；换个 IP 但同一账号也要拦；
// 登录成功后计数要清空（否则一家人共用出口 IP 会把自家门锁死）。
func TestLoginLimiterCountsBothIPAndAccount(t *testing.T) {
	l := newLoginLimiter()

	for i := 0; i < l.maxIP-1; i++ {
		if wait := l.check("1.2.3.4", "u"+string(rune('a'+i))); wait != 0 {
			t.Fatalf("第 %d 次不该拦，实际要等 %v", i+1, wait)
		}
		l.fail("1.2.3.4", "u"+string(rune('a'+i)))
	}
	if wait := l.check("1.2.3.4", "other"); wait != 0 {
		t.Fatalf("还差一次才到上限，不该拦：%v", wait)
	}
	l.fail("1.2.3.4", "last")
	if wait := l.check("1.2.3.4", "other"); wait <= 0 {
		t.Fatal("IP 达到上限后应拦住")
	}
	// 换 IP 仍可用 —— 但同一账号要另算
	if wait := l.check("5.6.7.8", "other"); wait != 0 {
		t.Fatalf("换 IP 不该被 IP 计数牵连：%v", wait)
	}

	l2 := newLoginLimiter()
	for i := 0; i < l2.maxUser; i++ {
		l2.fail("10.0.0."+string(rune('1'+i)), "admin")
	}
	if wait := l2.check("10.0.0.99", "admin"); wait <= 0 {
		t.Fatal("同一账号被换 IP 打满后应拦住")
	}
	if wait := l2.check("10.0.0.99", "someone-else"); wait != 0 {
		t.Fatalf("别的账号不该被牵连：%v", wait)
	}

	// 成功登录清计数：账号与 IP 两档一起清（本人刚证明了自己有口令，没理由再锁）。
	l2.reset("10.0.0.1", "admin")
	if wait := l2.check("10.0.0.1", "admin"); wait != 0 {
		t.Fatalf("成功登录后应放行：%v", wait)
	}
}

// 过期窗口要能自愈：不能因为一次手滑就永久锁号。
func TestLoginLimiterExpires(t *testing.T) {
	l := newLoginLimiter()
	l.window = 30 * time.Millisecond
	for i := 0; i < l.maxUser; i++ {
		l.fail("1.1.1.1", "admin")
	}
	if wait := l.check("1.1.1.1", "admin"); wait <= 0 {
		t.Fatal("打满后应拦住")
	}
	time.Sleep(60 * time.Millisecond)
	if wait := l.check("1.1.1.1", "admin"); wait != 0 {
		t.Fatalf("窗口过期后应放行：%v", wait)
	}
}

// HTTP 层：连续输错后要回 429 且带 Retry-After，而不是无限试。
func TestLoginReturns429AfterTooManyFailures(t *testing.T) {
	env := newTestEnv(t)
	var code int
	for i := 0; i < loginMaxPerAcc; i++ {
		code, _ = env.do(t, "POST", "/api/auth/login", "", map[string]string{"username": "admin", "pw": "wrong"})
		if code != 401 {
			t.Fatalf("第 %d 次错误口令应 401，实际 %d", i+1, code)
		}
	}
	code, raw := env.do(t, "POST", "/api/auth/login", "", map[string]string{"username": "admin", "pw": "wrong"})
	if code != http.StatusTooManyRequests {
		t.Fatalf("超过上限应 429，实际 %d %s", code, raw)
	}
	// 口令对了也先拦住——限速必须在验证之前，否则它只是拖慢而没防住。
	code, _ = env.do(t, "POST", "/api/auth/login", "", map[string]string{"username": "admin", "pw": "admin"})
	if code != http.StatusTooManyRequests {
		t.Fatalf("限速期内即使口令正确也应 429，实际 %d", code)
	}
}

// 默认口令只许内网登录：公网来源直接 403，内网照常。
func TestDefaultPasswordRejectedFromPublicIP(t *testing.T) {
	env := newTestEnv(t)
	weakAdminPassword.Store(true)
	defer weakAdminPassword.Store(false)

	post := func(remote string) *httptest.ResponseRecorder {
		body := strings.NewReader(`{"username":"admin","pw":"admin"}`)
		req := httptest.NewRequest(http.MethodPost, "/api/auth/login", body)
		req.RemoteAddr = remote
		rr := httptest.NewRecorder()
		env.api.originGuard(env.api.handleLogin)(rr, req)
		return rr
	}

	if rr := post("203.0.113.9:5555"); rr.Code != http.StatusForbidden {
		t.Fatalf("公网 + 默认口令应 403，实际 %d %s", rr.Code, rr.Body.String())
	} else if !strings.Contains(rr.Body.String(), "默认口令") {
		t.Fatalf("403 应给出改密提示，实际 %s", rr.Body.String())
	}
	if rr := post("192.168.1.20:5555"); rr.Code != http.StatusOK {
		t.Fatalf("内网 + 默认口令应放行，实际 %d %s", rr.Code, rr.Body.String())
	}
}

func TestIsLocalIP(t *testing.T) {
	cases := map[string]bool{
		"127.0.0.1":   true,
		"::1":         true,
		"192.168.1.7": true,
		"10.1.2.3":    true,
		"172.16.0.9":  true,
		"fd00::1":     true,
		"8.8.8.8":     false,
		"203.0.113.9": false,
		"":            true, // 解析不出来按本机处理（Unix socket 之类）
		"not-an-ip":   true,
		"[::1]":       true,
	}
	for in, want := range cases {
		if got := isLocalIP(in); got != want {
			t.Fatalf("isLocalIP(%q) = %v，期望 %v", in, got, want)
		}
	}
}

// 安全头必须挂在所有响应上（含 404 与静态页），否则漏一条就少一层防护。
func TestSecurityHeadersOnEveryResponse(t *testing.T) {
	env := newTestEnv(t)
	for _, path := range []string{"/api/auth/me", "/api/nope", "/"} {
		resp, err := http.Get(env.srv.URL + path)
		if err != nil {
			t.Fatal(err)
		}
		resp.Body.Close()
		h := resp.Header
		if got := h.Get("X-Content-Type-Options"); got != "nosniff" {
			t.Fatalf("%s: X-Content-Type-Options = %q", path, got)
		}
		if got := h.Get("Referrer-Policy"); got != "no-referrer" {
			t.Fatalf("%s: Referrer-Policy = %q", path, got)
		}
		csp := h.Get("Content-Security-Policy")
		for _, must := range []string{"default-src 'self'", "object-src 'none'", "frame-ancestors 'self'", "base-uri 'none'"} {
			if !strings.Contains(csp, must) {
				t.Fatalf("%s: CSP 缺 %q（实际 %q）", path, must, csp)
			}
		}
	}
}

// 登录成功要清掉失败计数：否则手滑几次之后正常登录也会被挡。
func TestLoginSuccessClearsFailures(t *testing.T) {
	env := newTestEnv(t)
	for i := 0; i < loginMaxPerAcc-1; i++ {
		env.do(t, "POST", "/api/auth/login", "", map[string]string{"username": "admin", "pw": "wrong"})
	}
	if code, raw := env.do(t, "POST", "/api/auth/login", "", map[string]string{"username": "admin", "pw": "admin"}); code != 200 {
		t.Fatalf("未到上限时应能正常登录，实际 %d %s", code, raw)
	}
	for i := 0; i < loginMaxPerAcc-1; i++ {
		if code, raw := env.do(t, "POST", "/api/auth/login", "", map[string]string{"username": "admin", "pw": "wrong"}); code != 401 {
			t.Fatalf("成功登录后计数应清零，第 %d 次错口令应 401，实际 %d %s", i+1, code, raw)
		}
	}
	var out map[string]any
	code, raw := env.do(t, "POST", "/api/auth/login", "", map[string]string{"username": "admin", "pw": "admin"})
	json.Unmarshal(raw, &out)
	if code != 200 {
		t.Fatalf("清零后应还能登录，实际 %d %s", code, raw)
	}
}
