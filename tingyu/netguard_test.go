package main

import (
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"strings"
	"testing"
	"time"
)

// TestMain 给整个测试二进制放开回环：httptest 起在上游/服务端都在 127.0.0.1，
// 默认的段校验会把所有用例挡在门口。专门验证「拦截」的用例自己用 t.Setenv 关掉。
func TestMain(m *testing.M) {
	if os.Getenv("SY_NET_ALLOW_LOCAL") == "" {
		os.Setenv("SY_NET_ALLOW_LOCAL", "1")
	}
	os.Exit(m.Run())
}

func TestIPBlockedTable(t *testing.T) {
	cases := []struct {
		ip   string
		want bool
	}{
		{"127.0.0.1", true},
		{"127.1.2.3", true},
		{"10.0.0.5", true},
		{"172.16.3.4", true},
		{"192.168.31.123", true},
		{"169.254.169.254", true}, // 云元数据
		{"100.64.1.1", true},      // CGNAT
		{"0.0.0.0", true},
		{"198.18.0.1", true},
		{"255.255.255.255", true},
		{"::1", true},
		{"fd00::1", true},
		{"fe80::1", true},
		{"::ffff:127.0.0.1", true}, // v4-mapped 不能绕过
		{"8.8.8.8", false},
		{"1.1.1.1", false},
		{"2400:3200::1", false},
	}
	for _, c := range cases {
		ip := net.ParseIP(c.ip)
		if ip == nil {
			t.Fatalf("坏用例 %s", c.ip)
		}
		if got := ipBlocked(ip); got != c.want {
			t.Errorf("ipBlocked(%s)=%v want %v", c.ip, got, c.want)
		}
	}
}

func TestCheckPublicURLRejectsInternal(t *testing.T) {
	t.Setenv("SY_NET_ALLOW_LOCAL", "0")
	bad := []string{
		"http://127.0.0.1:52100/api/stats",
		"http://127.0.0.1.nip.io/x",
		"http://localhost/x",
		"http://foo.localhost/x",
		"http://169.254.169.254/latest/meta-data/",
		"http://[::1]/x",
		"http://10.0.0.1/x",
		"http://192.168.1.1/x",
		"http://0.0.0.0/x",
		"file:///etc/passwd",
		"gopher://127.0.0.1:6379/_INFO",
		"ftp://example.com/x",
		"http:///nohost",
	}
	for _, raw := range bad {
		if _, err := checkPublicURL(raw); err == nil {
			t.Errorf("checkPublicURL(%q) 应当拒绝", raw)
		}
	}
}

func TestCheckPublicURLAcceptsPublicIP(t *testing.T) {
	t.Setenv("SY_NET_ALLOW_LOCAL", "0")
	if _, err := checkPublicURL("http://8.8.8.8/x.png"); err != nil {
		t.Fatalf("公网 IP 应放行：%v", err)
	}
	if _, err := checkPublicURL("https://1.1.1.1:8443/a?b=1"); err != nil {
		t.Fatalf("带端口/查询的公网 URL 应放行：%v", err)
	}
}

// 关键用例：入口校验通过不代表连接安全。这里直接打回环，
// 模拟「URL 看着像公网、真正连的时候解析到 127.0.0.1」的 rebinding 后果。
func TestGuardedClientBlocksLoopbackDial(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Write([]byte("ok"))
	}))
	defer srv.Close()

	t.Setenv("SY_NET_ALLOW_LOCAL", "0")
	c := newGuardedClient(3 * time.Second)
	if _, err := c.Get(srv.URL); err == nil {
		t.Fatal("连接期应拦住回环地址")
	} else if !strings.Contains(err.Error(), "内网") && !strings.Contains(err.Error(), "拒绝") {
		t.Fatalf("期望明确的拒绝原因，实际：%v", err)
	}

	// 放开后同一个 client 能连上（证明拦的是地址判定，不是请求本身写坏了）
	t.Setenv("SY_NET_ALLOW_LOCAL", "1")
	resp, err := c.Get(srv.URL)
	if err != nil {
		t.Fatalf("放开回环后应能连通：%v", err)
	}
	resp.Body.Close()
}

func TestRedirectGuardRejectsPrivateHop(t *testing.T) {
	t.Setenv("SY_NET_ALLOW_LOCAL", "0")
	via := []*http.Request{{}}
	target, _ := http.NewRequest("GET", "http://169.254.169.254/latest/meta-data/", nil)
	if err := redirectGuard(target, via); err == nil {
		t.Fatal("重定向到元数据地址应被拒绝")
	}
	ok, _ := http.NewRequest("GET", "https://8.8.8.8/x", nil)
	if err := redirectGuard(ok, via); err != nil {
		t.Fatalf("重定向到公网地址应放行：%v", err)
	}
}

// 图片代理是外部可直接调用的入口，用它验证接线是否真的生效（不只是函数能跑）。
func TestImageProxyRejectsInternalURL(t *testing.T) {
	env := newTestEnv(t)
	t.Setenv("SY_NET_ALLOW_LOCAL", "0")
	for _, raw := range []string{
		"http://169.254.169.254/latest/meta-data/",
		"http://127.0.0.1:52100/api/stats",
		"file:///etc/passwd",
	} {
		code, body := env.do(t, "GET", "/api/proxy/image?url="+url.QueryEscape(raw), env.token, nil)
		if code != 403 && code != 400 {
			t.Errorf("url=%s 期望 4xx，实际 %d（body=%s）", raw, code, strings.TrimSpace(string(body)))
		}
	}
}
