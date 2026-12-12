package main

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

// 回环基地址只能由监听配置算出来，不能受请求里的任何东西影响。
func TestLoopbackBaseIgnoresRequestHost(t *testing.T) {
	api := &API{httpAddr: ":52100"}
	if got, want := api.loopbackBase(), "http://127.0.0.1:52100"; got != want {
		t.Fatalf("loopbackBase() = %q，期望 %q", got, want)
	}

	// 换监听端口 + 挂子路径：端口跟着配置走，前缀必须带上（否则挂在 /tingyu 下回环 404）。
	api.httpAddr = "0.0.0.0:53001"
	api.SetBasePath("/tingyu")
	if got, want := api.loopbackBase(), "http://127.0.0.1:53001/tingyu"; got != want {
		t.Fatalf("带子路径时 loopbackBase() = %q，期望 %q", got, want)
	}
}

// serveOnline 的自访问请求不能把 Host 交给客户端。
// 以前 loopbackBase 用 r.Host 拼 URL，任何人只要伪造 Host（分享页的公开流式接口就能触发）
// 就能让服务端带着库内 token 去敲自己的服务器——一次请求同时拿到 SSRF 与凭证外带。
func TestServeOnlineNeverDialsRequestHost(t *testing.T) {
	var hits int32
	evil := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		atomic.AddInt32(&hits, 1)
		w.WriteHeader(http.StatusOK)
	}))
	defer evil.Close()

	db, err := OpenDB(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	// 指向一个没人监听的端口：回环必然失败，但失败也不许落到请求 Host 上。
	api := &API{db: db, httpAddr: ":52999"}
	req := httptest.NewRequest(http.MethodGet, "/api/stream/x", nil)
	req.Host = strings.TrimPrefix(evil.URL, "http://")
	rec := httptest.NewRecorder()

	api.serveOnline(rec, req, &Track{ID: "t1", OnlineSource: "netease", OnlineID: "123"})

	if n := atomic.LoadInt32(&hits); n != 0 {
		t.Fatalf("回环请求打到了请求 Host 指向的服务器 %d 次（SSRF 未修好）", n)
	}
}

// 兼容层的破坏性路由必须要求管理员：普通账号能登录不等于能删库。
func TestCompatDestructiveRoutesRequireAdmin(t *testing.T) {
	env := newTestEnv(t)
	defer env.waitScan(t)

	env.db.PutUser(&User{Name: "bob", Salt: "s1", Hash: hashPassword("s1", "bob-pass-1")})
	const bobTok = "token-bob-not-admin"
	env.db.PutToken(bobTok, Token{User: "bob", ExpiresAt: time.Now().Add(time.Hour).Unix()})

	tracks, _, _ := env.db.Snapshot()
	if len(tracks) == 0 {
		t.Fatal("曲库为空，测不了删除路由")
	}
	id := tracks[0].ID

	code, body := env.do(t, http.MethodPost, "/music/api/v1/track/delete", bobTok, map[string]any{"trackGUIDs": []string{id}})
	if code != http.StatusForbidden {
		t.Fatalf("普通用户删曲目返回 %d（body=%s），期望 403", code, body)
	}
	if env.db.Track(id) == nil {
		t.Fatal("普通用户把曲目删掉了")
	}

	// 同一条路由，管理员照旧能用：别把功能一起锁死。
	code, body = env.do(t, http.MethodPost, "/music/api/v1/track/delete", env.token, map[string]any{"trackGUIDs": []string{id}})
	if code != http.StatusOK {
		t.Fatalf("管理员删曲目返回 %d（body=%s），期望 200", code, body)
	}
}
