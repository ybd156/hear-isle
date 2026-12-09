package main

import (
	"io"
	"io/fs"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

// 前端资产版本只有一个来源：index.html 写占位符，main.go 出网时替换。
// 这条用例守两件事 —— 有人把 ?v= 写死回版本号（门禁也会红），
// 以及 serveIndex 忘了替换导致浏览器去请求 app.js?v=__ASSET_V__。
func TestServeIndexReplacesAssetPlaceholder(t *testing.T) {
	sub, err := fs.Sub(webEmbed, "web")
	if err != nil {
		t.Fatalf("fs.Sub: %v", err)
	}
	raw, err := fs.ReadFile(sub, "index.html")
	if err != nil {
		t.Fatalf("读内嵌 index.html: %v", err)
	}
	if !strings.Contains(string(raw), "__ASSET_V__") {
		t.Fatalf("index.html 里没有 __ASSET_V__ 占位符，说明又有人把 ?v= 写死了")
	}

	rec := httptest.NewRecorder()
	if err := serveIndex(rec, sub); err != nil {
		t.Fatalf("serveIndex: %v", err)
	}
	body := rec.Body.String()
	if strings.Contains(body, "__ASSET_V__") {
		t.Fatalf("占位符没有被替换：%s", firstN(body, 200))
	}
	want := "?v=" + assetVersion()
	if !strings.Contains(body, want) {
		t.Fatalf("响应里应出现 %q，实际：%s", want, firstN(body, 200))
	}
	if got := rec.Header().Get("Cache-Control"); got != "no-store" {
		t.Fatalf("首页缓存头应为 no-store，实际 %q", got)
	}
	if ct := rec.Header().Get("Content-Type"); !strings.HasPrefix(ct, "text/html") {
		t.Fatalf("Content-Type 应为 text/html…，实际 %q", ct)
	}
}

// 端到端：SPA 回落路径也要替换占位符。
// 注意 api.go 的根兜底只把「/、/index.html、favicon、静态后缀」交给 SPA，
// 其余未注册路径一律 JSON 404（否则 App 拿到 HTML 会判「版本过低」）；
// 所以这里用「静态后缀但文件不存在」（/app.js.map）触发 webHandler 的回落分支。
func TestWebHandlerFallbackServesStampedIndex(t *testing.T) {
	env := newTestEnv(t)
	for _, path := range []string{"/", "/index.html", "/app.js.map"} {
		res, err := http.Get(env.srv.URL + path)
		if err != nil {
			t.Fatalf("GET %s: %v", path, err)
		}
		raw, err := io.ReadAll(res.Body)
		res.Body.Close()
		if err != nil {
			t.Fatalf("GET %s 读响应: %v", path, err)
		}
		body := string(raw)
		if res.StatusCode != 200 {
			t.Fatalf("GET %s 状态码 %d", path, res.StatusCode)
		}
		if strings.Contains(body, "__ASSET_V__") {
			t.Fatalf("GET %s 把占位符原样吐出来了", path)
		}
		if !strings.Contains(body, "?v="+assetVersion()) {
			t.Fatalf("GET %s 里没有版本化的资产引用", path)
		}
	}
	// 反过来守住「未注册路径不许回 HTML」这条：官方向 App 就靠它区分「不支持」。
	res, err := http.Get(env.srv.URL + "/some/unknown/route")
	if err != nil {
		t.Fatalf("GET 未知路径: %v", err)
	}
	raw, _ := io.ReadAll(res.Body)
	res.Body.Close()
	if res.StatusCode != 404 || strings.Contains(string(raw), "<html") {
		t.Fatalf("未注册路径应回 JSON 404，实际 %d %s", res.StatusCode, firstN(string(raw), 120))
	}
}

func firstN(s string, n int) string {
	if len(s) <= n {
		return s
	}
	return s[:n] + "…"
}

// PWA 清单必须真的能取到：index.html 里 <link rel="manifest"> 指向它，
// 取 404 时浏览器会静默忽略，安卓「添加到主屏幕」就拿不到名称与图标。
func TestManifestServed(t *testing.T) {
	env := newTestEnv(t)
	res, err := http.Get(env.srv.URL + "/manifest.json")
	if err != nil {
		t.Fatalf("GET /manifest.json: %v", err)
	}
	raw, _ := io.ReadAll(res.Body)
	res.Body.Close()
	if res.StatusCode != 200 {
		t.Fatalf("GET /manifest.json 状态码 %d body=%s", res.StatusCode, firstN(string(raw), 120))
	}
	if ct := res.Header.Get("Content-Type"); !strings.Contains(ct, "json") {
		t.Fatalf("Content-Type 应含 json，实际 %q", ct)
	}
	body := string(raw)
	for _, want := range []string{`"short_name"`, `"icons"`, `"start_url"`} {
		if !strings.Contains(body, want) {
			t.Fatalf("清单缺字段 %s：%s", want, firstN(body, 200))
		}
	}
}

// 放行清单就是「网页入口白名单」，多放一个就会把 App 的 /music/*、/api/* 探针
// 变成 200+HTML，客户端据此报「音乐应用版本过低」。所以两侧都要钉住。
func TestIsWebPath(t *testing.T) {
	for _, p := range []string{"/", "/index.html", "/favicon.ico", "/manifest.json",
		"/app.js", "/style.css", "/favicon.svg"} {
		if !isWebPath(p) {
			t.Fatalf("isWebPath(%q) 应为 true", p)
		}
	}
	for _, p := range []string{"/api/stats", "/music/rest/ping.view", "/some/unknown/route",
		"/manifest.jsonx", "/api/manifest.json"} {
		if isWebPath(p) {
			t.Fatalf("isWebPath(%q) 应为 false", p)
		}
	}
}
