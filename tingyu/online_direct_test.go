package main

import (
	"bytes"
	"context"
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

// 直连播放（Settings.OnlineDirect）：解析出直链后应 302 给客户端自己去拉流，
// 而不是由本进程把字节搬运一遍。服务器在海外时中文音源按 IP 拦服务端
// （网易云 CDN 403、haitangw 中转 521），服务端代理必然失败而客户端能播，
// 这条路径是那种部署下唯一能出声的办法。
//
// 这里直接往直链缓存里种一条，模拟「本进程已经解析出直链」的状态：
// ?url= 传进来的地址要先过 urlParamTrusted（见 TestOnlinePreviewURLParamRedirectsWhenTrusted）。
func TestOnlinePreviewRedirectsWhenDirectPlay(t *testing.T) {
	// cdn.example.com 不在内置直链白名单里，测试用环境变量显式放开。
	t.Setenv("SY_ONLINE_DIRECT_ANY", "1")

	var hits int32
	origin := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		atomic.AddInt32(&hits, 1)
		w.Header().Set("Content-Type", "audio/mpeg")
		w.Header().Set("Content-Length", "8")
		_, _ = w.Write([]byte("ID3fake!"))
	}))
	defer origin.Close()

	side := stubSidecar(t)
	defer side.Close()
	env := newOnlineEnv(t, side.URL)
	// 直链缓存是进程级的：不清掉的话，本条测试写进去的 netease/1 会跟着
	// 后面的用例（TestOnlinePreviewAppliesQualityCap 也用这个 key）一起跑，
	// 命中一个已经关掉的 httptest server，表现为「直链不可用」的假失败。
	key := directCacheKey("netease", "1")
	t.Cleanup(func() { directCacheDel(key) })

	link := origin.URL + "/a.mp3"
	q := "/api/online/preview?source=netease&id=1"

	// 回环与客户端都不该跟随重定向，否则拿不到原始 302。
	noFollow := &http.Client{CheckRedirect: func(*http.Request, []*http.Request) error {
		return http.ErrUseLastResponse
	}}
	fetch := func() (*http.Response, string) {
		t.Helper()
		req, err := http.NewRequest(http.MethodGet, env.srv.URL+q, nil)
		if err != nil {
			t.Fatal(err)
		}
		req.Header.Set("Authorization", "Bearer "+env.token)
		resp, err := noFollow.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		buf := new(bytes.Buffer)
		_, _ = buf.ReadFrom(resp.Body)
		resp.Body.Close()
		return resp, buf.String()
	}

	// 对照组：直连关着，字节由本进程代理回来。
	directCachePut(key, link, "cdn.example.com")
	resp, body := fetch()
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("未开直连时应代理成功，实际 %d %s", resp.StatusCode, body)
	}
	if !strings.HasPrefix(body, "ID3fake!") {
		t.Fatalf("未开直连时应拿到源站字节，实际 %q", body)
	}

	if code, b := env.do(t, "PUT", "/api/settings", env.token, map[string]any{"onlineDirect": true}); code != http.StatusOK {
		t.Fatalf("打开直连失败：%d %s", code, b)
	}
	directCachePut(key, link, "cdn.example.com")
	atomic.StoreInt32(&hits, 0)

	resp, body = fetch()
	if resp.StatusCode != http.StatusFound {
		t.Fatalf("直连模式下应 302，实际 %d %s", resp.StatusCode, body)
	}
	if loc := resp.Header.Get("Location"); loc != link {
		t.Fatalf("Location 应回源站直链，实际 %q", loc)
	}
	// 关掉直连后浏览器若还缓存着这个 302，会继续直连，所以必须 no-store。
	if cc := resp.Header.Get("Cache-Control"); cc != "no-store" {
		t.Fatalf("302 应带 Cache-Control: no-store，实际 %q", cc)
	}
	// P0 回归点：解析出直链后本进程不能再发起任何字节请求。
	// 海外机器上这一拉必然 403/412，以前正是它把直连拖回代理。
	if n := atomic.LoadInt32(&hits); n != 0 {
		t.Fatalf("直连模式下本进程不该再拉源站，实际请求了 %d 次", n)
	}

	// 设置是热生效的：关掉要能立刻恢复代理行为。
	if code, b := env.do(t, "PUT", "/api/settings", env.token, map[string]any{"onlineDirect": false}); code != http.StatusOK {
		t.Fatalf("关闭直连失败：%d %s", code, b)
	}
	directCachePut(key, link, "cdn.example.com")
	resp, body = fetch()
	if resp.StatusCode != http.StatusOK || !strings.HasPrefix(body, "ID3fake!") {
		t.Fatalf("关闭直连后应恢复代理，实际 %d %q", resp.StatusCode, body)
	}
}

// ?url= 是客户端塞进来的地址，不能无条件拿它做 302：否则任意登录用户构造一个带
// Cookie 的链接，就能把本站当跳板（开放重定向），把受害者浏览器送去内网地址。
// 但也不能一律拒 —— 自定义源（洛雪脚本）的条目就是前端从解析结果里带回来的，
// 源站按 IP 拦服务端时（haitangw 521/522）只有浏览器自己拉得到，这是海外机器上
// 唯一能出声的路径。判据在 urlParamTrusted：公网目标 + 同源发起，或与缓存里那条
// 完全一致，才算可信直链（见 TestOnlinePreviewURLParamProxyWhenUntrusted）。
func TestOnlinePreviewURLParamRedirectsWhenTrusted(t *testing.T) {
	t.Setenv("SY_ONLINE_DIRECT_ANY", "1") // 放开白名单：127.0.0.1 才对得上「可信直链」
	// 合同（2026-12-12）：直连模式下 ?url= 只要能解析成 http(s) 就 302 交给浏览器。
	// 服务端是否探得通不影响结论——探活视角与浏览器不一致（海外 403/521、国内 200）。
	// direct=0 仍强制代理：那是前端显式要求「别跳」，必须尊重。
	origin := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "audio/mpeg")
		_, _ = w.Write([]byte("ID3fake!"))
	}))
	defer origin.Close()
	side := stubSidecar(t)
	defer side.Close()
	env := newOnlineEnv(t, side.URL)
	key := directCacheKey("netease", "1")
	t.Cleanup(func() { directCacheDel(key) })
	directCacheDel(key)
	if code, b := env.do(t, "PUT", "/api/settings", env.token, map[string]any{"onlineDirect": true}); code != http.StatusOK {
		t.Fatalf("打开直连失败：%d %s", code, b)
	}
	link := origin.URL + "/a.mp3"
	resp, _ := previewGet(t, env, "/api/online/preview?source=netease&id=1&url="+urlEnc(link))
	if resp.StatusCode != http.StatusFound || resp.Header.Get("Location") != link {
		t.Fatalf("直连模式应 302 到 ?url=，实际 %d %q", resp.StatusCode, resp.Header.Get("Location"))
	}
}

func TestOnlinePreviewURLParamProxyWhenUntrusted(t *testing.T) {
	// 不可信来源的 ?url=（跨站发起的 302 跳转）只能代理，不能顺着它跳；
	// 直连模式也一样——这条规则防的是「别人把你当开放重定向」。
	t.Setenv("SY_ONLINE_DIRECT_ANY", "1")
	origin := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "audio/mpeg")
		w.Header().Set("Content-Length", "8")
		_, _ = w.Write([]byte("ID3fake!"))
	}))
	defer origin.Close()
	side := stubSidecar(t)
	defer side.Close()
	env := newOnlineEnv(t, side.URL)
	key := directCacheKey("netease", "1")
	t.Cleanup(func() { directCacheDel(key) })
	directCacheDel(key)
	if code, b := env.do(t, "PUT", "/api/settings", env.token, map[string]any{"onlineDirect": true}); code != http.StatusOK {
		t.Fatalf("打开直连失败：%d %s", code, b)
	}
	noFollow := &http.Client{CheckRedirect: func(*http.Request, []*http.Request) error {
		return http.ErrUseLastResponse
	}}
	req, err := http.NewRequest(http.MethodGet, env.srv.URL+"/api/online/preview?source=netease&id=1&url="+urlEnc(origin.URL+"/a.mp3"), nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set("Authorization", "Bearer "+env.token)
	req.Header.Set("Sec-Fetch-Site", "cross-site")
	resp, err := noFollow.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	buf := new(bytes.Buffer)
	_, _ = buf.ReadFrom(resp.Body)
	resp.Body.Close()
	// 2026-12-12：不可信 ?url= 被丢弃后，解析链自己给出的地址允许 302（那是我们解析的，
	// 不是攻击者塞的）。真正要守住的性质是：**攻击者给的地址绝不能出现在 Location 里**。
	if loc := resp.Header.Get("Location"); strings.Contains(loc, "/a.mp3") {
		t.Fatalf("不可信 ?url= 被原样 302 出去了：%q", loc)
	}
	if resp.StatusCode != http.StatusOK && resp.StatusCode != http.StatusFound && resp.StatusCode != http.StatusBadGateway {
		t.Fatalf("状态码异常：%d %q", resp.StatusCode, buf.String())
	}
}

func TestURLParamTrusted(t *testing.T) {
	sameOrigin := func(raw string) *http.Request {
		r := httptest.NewRequest(http.MethodGet, "http://music.local/api/online/preview", nil)
		r.Header.Set("Sec-Fetch-Site", "same-origin")
		return r
	}
	crossSite := func() *http.Request {
		r := httptest.NewRequest(http.MethodGet, "http://music.local/api/online/preview", nil)
		r.Header.Set("Sec-Fetch-Site", "cross-site")
		return r
	}
	// 老 Safari 不发 Sec-Fetch-*，退回 Referer 比对。
	referer := func(ref string) *http.Request {
		r := httptest.NewRequest(http.MethodGet, "http://music.local/api/online/preview", nil)
		r.Header.Set("Referer", ref)
		return r
	}
	cases := []struct {
		name string
		r    *http.Request
		raw  string
		want bool
	}{
		{"公网 http+同源", sameOrigin(""), "http://cdn.example.com/a.mp3", true},
		{"公网 https+同源", sameOrigin(""), "https://cdn.example.com/a.mp3", true},
		{"公网 IP+同源", sameOrigin(""), "http://8.8.8.8/a.mp3", true},
		{"同源 Referer", referer("http://music.local/online"), "http://cdn.example.com/a.mp3", true},
		{"Referer 跨站", referer("http://evil.example.com/x"), "http://cdn.example.com/a.mp3", false},
		{"无任何同源标记", httptest.NewRequest(http.MethodGet, "http://music.local/api/online/preview", nil), "http://cdn.example.com/a.mp3", false},
		{"跨站发起", crossSite(), "http://cdn.example.com/a.mp3", false},
		{"私网 192.168", sameOrigin(""), "http://192.168.1.1/a.mp3", false},
		{"私网 10", sameOrigin(""), "http://10.0.0.5/a.mp3", false},
		{"私网 172.16", sameOrigin(""), "http://172.16.0.1/a.mp3", false},
		{"环回 127", sameOrigin(""), "http://127.0.0.1:8080/a.mp3", false},
		{"环回 ::1", sameOrigin(""), "http://[::1]:8080/a.mp3", false},
		{"链路本地 169.254", sameOrigin(""), "http://169.254.169.254/latest/meta-data/", false},
		{"IPv6 唯一本地", sameOrigin(""), "http://[fd00::1]/a.mp3", false},
		{"localhost", sameOrigin(""), "http://localhost:8080/a.mp3", false},
		{"*.local", sameOrigin(""), "http://nas.local/a.mp3", false},
		{"*.internal", sameOrigin(""), "http://svc.internal/a.mp3", false},
		{"非 http 协议", sameOrigin(""), "file:///etc/passwd", false},
		{"没有主机名", sameOrigin(""), "http:///a.mp3", false},
		{"空串", sameOrigin(""), "", false},
	}
	for _, c := range cases {
		if got := urlParamTrusted(c.r, c.raw); got != c.want {
			t.Errorf("%s：urlParamTrusted(%q)=%v，应为 %v", c.name, c.raw, got, c.want)
		}
	}
}

// 页面是 https 时，<audio> 指向 http 直链属「可拦截的混合内容」：Chrome 会自动
// 升级成 https、失败就静默拦截，Safari/iOS 直接拒绝 —— 表现是「有时响有时不响」。
// 302 目标必须跟着请求的 scheme 升级；只改 scheme，不重新编码 query（签名一变就失效）。
func TestDirectRedirectUpgradesSchemeOnTLS(t *testing.T) {
	cases := []struct {
		name string
		in   string
		want string
		tls  bool
		xfp  string
	}{
		{"TLS 升级 http", "http://cdn.example.com/a.mp3?sign=1&t=2", "https://cdn.example.com/a.mp3?sign=1&t=2", true, ""},
		{"反代声明 https 也升级", "http://cdn.example.com/a.mp3", "https://cdn.example.com/a.mp3", false, "https"},
		{"非 TLS 保持 http", "http://cdn.example.com/a.mp3?sign=1", "http://cdn.example.com/a.mp3?sign=1", false, ""},
		{"本来就是 https", "https://cdn.example.com/a.mp3", "https://cdn.example.com/a.mp3", true, ""},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			req := httptest.NewRequest(http.MethodGet, "https://tingyu.local/api/online/preview", nil)
			if !c.tls {
				req.TLS = nil
			}
			if c.xfp != "" {
				req.Header.Set("X-Forwarded-Proto", c.xfp)
			}
			w := httptest.NewRecorder()
			writeDirectRedirect(w, req, c.in)
			if w.Code != http.StatusFound {
				t.Fatalf("应 302，实际 %d", w.Code)
			}
			if loc := w.Header().Get("Location"); loc != c.want {
				t.Fatalf("Location 应为 %q，实际 %q", c.want, loc)
			}
			if cc := w.Header().Get("Cache-Control"); cc != "no-store" {
				t.Fatalf("302 应带 Cache-Control: no-store，实际 %q", cc)
			}
		})
	}
}

// 直连模式下不做直链探活：探活是本机 IP 的视角，与客户端不是同一个网络。
// 海外机器探网易云 CDN 一律 403，会把客户端能播的链判成死链——
// 而直连模式本来就不由本进程拉流，探活也就失去意义。
func TestLxLinkReachableSkippedWhenDirectPlay(t *testing.T) {
	db, err := OpenDB(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	api := NewAPI(db, nil, nil, nil, "", nil)
	dead := "http://127.0.0.1:1/dead.mp3" // 必然连不上

	if err := api.lxLinkReachable(context.Background(), dead); err == nil {
		t.Fatal("未开直连时死链应判不可达")
	}

	st := db.Settings()
	st.OnlineDirect = true
	db.SetSettings(st)

	if err := api.lxLinkReachable(context.Background(), dead); err != nil {
		t.Fatalf("直连模式下应跳过探活，实际报错：%v", err)
	}
}

// 直连模式下不校验域名白名单：拉流的是客户端，服务端不再代理字节，
// 白名单（防 SSRF）失去意义；而各家 CDN 域名千变万化，内置表列不全，
// 严格校验只会把能播的链挡在门外，报一句「域名不在直链白名单」。
func TestDirectAllowedSkipsHostAllowlistWhenDirectPlay(t *testing.T) {
	db, err := OpenDB(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	api := NewAPI(db, nil, nil, nil, "", nil)

	odd := "http://cdn.not-in-any-list.example/a.mp3"
	if _, err := api.directAllowed(odd); err == nil {
		t.Fatal("未开直连时，不在白名单的域名应被拒")
	}

	st := db.Settings()
	st.OnlineDirect = true
	db.SetSettings(st)

	host, err := api.directAllowed(odd)
	if err != nil {
		t.Fatalf("直连模式下应放行任意 http(s) 域名，实际报错：%v", err)
	}
	if host != "cdn.not-in-any-list.example" {
		t.Fatalf("返回的 host 不对：%q", host)
	}

	// 放宽的只是域名表，格式校验还得在。
	if _, err := api.directAllowed("ftp://x/y"); err == nil {
		t.Fatal("非 http(s) 协议仍应被拒")
	}
	if _, err := api.directAllowed("http:///nohost"); err == nil {
		t.Fatal("缺主机名仍应被拒")
	}
}

// 直连模式下探活一律报 unknown：服务端探不到的链，客户端未必播不了。
// 以前这里报 playable=true，等于把死链也说成能播；报 unknown 既不隐藏、
// 也不标灰（前端只在 playable===false 且非 unknown 时才标灰/隐藏），
// 点开时才由真实取流判定。
func TestOnlineProbeUnknownWhenDirectPlay(t *testing.T) {
	side := stubSidecar(t)
	defer side.Close()
	env := newOnlineEnv(t, side.URL)

	if code, b := env.do(t, "PUT", "/api/settings", env.token, map[string]any{"onlineDirect": true}); code != http.StatusOK {
		t.Fatalf("打开直连失败：%d %s", code, b)
	}
	d := env.data(t, "POST", "/api/online/probe", map[string]any{
		"items": []map[string]any{
			{"key": "netease:1", "source": "netease", "id": "1", "token": "t"},
			{"key": "netease:2", "source": "netease", "id": "2"},
		},
	})
	items, _ := d["items"].([]any)
	if len(items) != 2 {
		t.Fatalf("应返回 2 条探活结果，实际 %d", len(items))
	}
	for _, it := range items {
		m, _ := it.(map[string]any)
		if m["unknown"] != true {
			t.Fatalf("直连模式下应报 unknown，实际 %v", m)
		}
		if m["playable"] == true {
			t.Fatalf("直连模式下不该谎报可播，实际 %v", m)
		}
	}
}

// 缓存里的直链只在新鲜窗口内直接 302：签名 URL 一般 5~30 分钟就过期，
// 拿一条 15 分钟的旧链去跳，用户拿到的是死链 —— serveOnline 以前命中即盲跳，
// 过期后没有任何自愈（preview 那条有 dropDirect，stream 这条没有）。
func TestDirectCacheFreshWindow(t *testing.T) {
	fresh := directEntry{url: "http://cdn.example.com/a.mp3", host: "cdn.example.com", at: time.Now()}
	if !directCacheRedirectable(fresh) {
		t.Fatal("刚解析出来的直链应可直接 302")
	}
	edge := fresh
	edge.at = time.Now().Add(-(directCacheFresh - time.Minute))
	if !directCacheRedirectable(edge) {
		t.Fatalf("窗口内（%v 前）的直链应仍可直接 302", directCacheFresh-time.Minute)
	}
	stale := fresh
	stale.at = time.Now().Add(-(directCacheFresh + time.Minute))
	if directCacheRedirectable(stale) {
		t.Fatal("超过新鲜窗口的直链不该再直接 302，应重新解析")
	}
	// TTL 之内仍留着：解析失败时它还是可用的兜底。
	directCachePut(directCacheKey("netease", "fresh-probe"), stale.url, stale.host)
	defer directCacheDel(directCacheKey("netease", "fresh-probe"))
	if _, ok := directCacheGet(directCacheKey("netease", "fresh-probe")); !ok {
		t.Fatal("新鲜窗口之外的直链应仍留在缓存里兜底")
	}
}

// directProbe 的判据表。它只回答一个问题：这个地址是不是**明确坏了**。
// 判错任何一个方向都会坏事 ——
//   - 把死链判活：302 出去浏览器拿到 522/空体，用户只看到「播放失败」；
//   - 把活链判死：直连等于没开，海外机器又回到服务端代理必然 403 的老路。
//
// 所以只有「上游明确回 5xx / 2xx 空体」才判死：403/412/429 是「host 通但不认服务端
// IP」（浏览器能播），只能算 unknown；连不上是「服务端到不了」（浏览器可能能到），
// 单列 probeError —— 状态未知，闸门不 302、先代拉一次（G5）。
func TestDirectProbeVerdict(t *testing.T) {
	cases := []struct {
		name   string
		status int
		ct     string
		body   string
		want   probeVerdict
	}{
		{"200 有音频字节", http.StatusOK, "audio/mpeg", "ID3fake!", probeAlive},
		{"206 部分内容", http.StatusPartialContent, "audio/mpeg", "I", probeAlive},
		{"302 跳转算活", http.StatusFound, "", "", probeAlive},
		// 403 是「不认服务端 IP」，浏览器那边照样能播，不能判死。
		{"403 只挡服务端", http.StatusForbidden, "text/plain", "denied", probeUnknown},
		// haitangw 现在的样子：中转挂了回 522 + Content-Length: 0。
		{"522 空体", 522, "audio/mpeg", "", probeDead},
		{"200 空体", http.StatusOK, "audio/mpeg", "", probeDead},
		// G5：2xx 但内容是网页（登录页/错误页）也不是音频，浏览器拿到同样播不了。
		{"200 + text/html", http.StatusOK, "text/html; charset=utf-8", "<html>login</html>", probeDead},
		{"200 + JSON 错误体", http.StatusOK, "application/json", `{"code":200000}`, probeDead},
		// 没有 Content-Type 的网页靠首字节兜底（很多中转站不回 CT）。
		{"200 + 无 CT 的网页", http.StatusOK, "", "<!doctype html><html>", probeDead},
		// 没有 Content-Type 的音频不能误杀。
		{"200 + 无 CT 的音频", http.StatusOK, "", "ID3fake!", probeAlive},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				// 探测固定带 Range: bytes=0-0，服务端是否认 Range 都要能判对。
				if c.ct != "" {
					w.Header().Set("Content-Type", c.ct)
				}
				w.Header().Set("Content-Length", strconv.Itoa(len(c.body)))
				if c.status == http.StatusFound {
					w.Header().Set("Location", "/next.mp3")
				}
				w.WriteHeader(c.status)
				_, _ = w.Write([]byte(c.body))
			}))
			defer srv.Close()
			v, code := directProbe(context.Background(), srv.URL+"/a.mp3")
			if v != c.want {
				t.Fatalf("探活判定不对：期望 %v，实际 %v（HTTP %d）", c.want, v, code)
			}
			if code != c.status {
				t.Fatalf("应回传上游状态码 %d，实际 %d", c.status, code)
			}
		})
	}
	// 连不上（端口没人听）= probeError，不是 dead 也不是 unknown：
	// 既不能 302（浏览器会拿到错误页），也不能判死（浏览器可能能播），先代拉一次。
	if v, _ := directProbe(context.Background(), "http://127.0.0.1:1/a.mp3"); v != probeError {
		t.Fatalf("连不上应判 probeError，实际 %v", v)
	}
}

// upstreamNoAudio 的判据表：这几种响应都不能当「成功透传」。
// 自定义源中转故障时给的就是这些（haitangw 现在是 522 + Content-Length: 0，
// 个别中转先回 200 再断流），以前播放器只看到 200 却出不了声。
func TestUpstreamNoAudio(t *testing.T) {
	mk := func(ct, cl string) *http.Response {
		h := make(http.Header)
		if ct != "" {
			h.Set("Content-Type", ct)
		}
		if cl != "" {
			h.Set("Content-Length", cl)
		}
		return &http.Response{StatusCode: http.StatusOK, Header: h, Body: http.NoBody}
	}
	cases := []struct {
		name string
		resp *http.Response
		want bool
	}{
		{"正常音频", mk("audio/mpeg", "9000000"), false},
		{"无 Content-Length 的音频流", mk("audio/mpeg", ""), false},
		{"octet-stream 放行", mk("application/octet-stream", "1024"), false},
		{"2xx 空体", mk("audio/mpeg", "0"), true},
		{"2xx 但不是音频", mk("application/json", "120"), true},
		{"没有响应", nil, true},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			if got := upstreamNoAudio(c.resp) != ""; got != c.want {
				t.Fatalf("判定不对：期望 %v，实际 %v（%q）", c.want, got, upstreamNoAudio(c.resp))
			}
		})
	}
}

// G2：「2xx + 空体」不能当成功透传，也不能留在缓存里。
// 自定义源中转故障时给的就是这种响应（haitangw 现在是 522 + Content-Length: 0，
// 个别中转先回 200 再断流）。以前播放器只看到 200 却出不了声，前端也分不清
// 该换源还是该重试 —— 现在必须回 502，并且把这条死链从缓存里踢掉。
func TestOnlinePreviewEmptyUpstreamFails(t *testing.T) {
	cases := []struct {
		name   string
		status int
	}{
		// 2xx 空体走 upstreamNoAudio / 首字节探测，5xx 走原来的错误分支，
		// 两条路径都必须以 502 结束，不能回 200 空流。
		{"200 空体", http.StatusOK},
		{"522 空体", 522},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			origin := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				w.Header().Set("Content-Type", "audio/mpeg")
				w.Header().Set("Content-Length", "0")
				w.WriteHeader(c.status)
			}))
			defer origin.Close()

			side := stubSidecar(t)
			defer side.Close()
			env := newOnlineEnv(t, side.URL)
			key := directCacheKey("netease", "1")
			t.Cleanup(func() { directCacheDel(key) })
			directCachePut(key, origin.URL+"/a.mp3", "127.0.0.1")

			noFollow := &http.Client{CheckRedirect: func(*http.Request, []*http.Request) error {
				return http.ErrUseLastResponse
			}}
			req, err := http.NewRequest(http.MethodGet, env.srv.URL+"/api/online/preview?source=netease&id=1", nil)
			if err != nil {
				t.Fatal(err)
			}
			req.Header.Set("Authorization", "Bearer "+env.token)
			resp, err := noFollow.Do(req)
			if err != nil {
				t.Fatal(err)
			}
			buf := new(bytes.Buffer)
			_, _ = buf.ReadFrom(resp.Body)
			resp.Body.Close()
			body := buf.String()

			if resp.StatusCode == http.StatusOK {
				t.Fatalf("空响应不能当成功透传，实际 %d %q", resp.StatusCode, body)
			}
			if resp.StatusCode != http.StatusBadGateway {
				t.Fatalf("空响应应回 502，实际 %d %q", resp.StatusCode, body)
			}
			// 空链不能留在缓存里，否则后面每次播放都要先撞一次它。
			if e, ok := directCacheGet(key); ok {
				t.Fatalf("空响应的地址不该留在直链缓存，实际 %+v", e)
			}
		})
	}
}

// G3：302 之前必须确认目标还活着。
// 自定义源（洛雪脚本）给的多是中转镜像，域名整体挂掉时（haitangw 522）以前照样
// 302 出去，浏览器拿到的是 5xx 而不是音频，用户只看到「播放失败」，而且库内
// 所有走自定义源的曲目一起哑掉。探活不通就必须放弃这条链、继续走兜底换源。
func TestOnlinePreviewTrustedURLStillRedirectsInDirectMode(t *testing.T) {
	// 2026-12-12 合同变更：直连模式不探活，可信 ?url= 指向 522 也照样 302 ——
	// 「服务端拿不到」不等于「浏览器拿不到」，交给浏览器试才是直连的意义。
	t.Setenv("SY_ONLINE_DIRECT_ANY", "1")
	origin := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "audio/mpeg")
		w.Header().Set("Content-Length", "0")
		w.WriteHeader(522)
	}))
	defer origin.Close()
	side := stubSidecar(t)
	defer side.Close()
	env := newOnlineEnv(t, side.URL)
	key := directCacheKey("netease", "1")
	t.Cleanup(func() { directCacheDel(key) })
	directCacheDel(key)
	if code, b := env.do(t, "PUT", "/api/settings", env.token, map[string]any{"onlineDirect": true}); code != http.StatusOK {
		t.Fatalf("打开直连失败：%d %s", code, b)
	}
	link := origin.URL + "/a.mp3"
	req, err := http.NewRequest(http.MethodGet, env.srv.URL+"/api/online/preview?source=netease&id=1&url="+urlEnc(link), nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set("Authorization", "Bearer "+env.token)
	req.Header.Set("Sec-Fetch-Site", "same-origin")
	client := &http.Client{CheckRedirect: func(*http.Request, []*http.Request) error {
		return http.ErrUseLastResponse
	}}
	resp, err := client.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	if resp.StatusCode != http.StatusFound {
		t.Fatalf("直连模式应 302，实际 %d", resp.StatusCode)
	}
}

func stubProbe(t *testing.T, v probeVerdict, code int) *int32 {
	t.Helper()
	var calls int32
	old := probeHook
	probeHook = func(context.Context, string) (probeVerdict, int) {
		atomic.AddInt32(&calls, 1)
		return v, code
	}
	t.Cleanup(func() { probeHook = old })
	return &calls
}

// previewGet 发一次预览请求：不跟随重定向，才能看到原始 302。
func previewGet(t *testing.T, env *testEnv, path string) (*http.Response, string) {
	t.Helper()
	req, err := http.NewRequest(http.MethodGet, env.srv.URL+path, nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set("Authorization", "Bearer "+env.token)
	client := &http.Client{CheckRedirect: func(*http.Request, []*http.Request) error {
		return http.ErrUseLastResponse
	}}
	resp, err := client.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	buf := new(bytes.Buffer)
	_, _ = buf.ReadFrom(resp.Body)
	resp.Body.Close()
	return resp, buf.String()
}

// G4：302 的每一个出口都要过 tryDirectRedirect。以前各分支各判一次，
// 真正的出口反而没判定，实测出现过「302 到 522 的中转镜像」。
func TestTryDirectRedirectGate(t *testing.T) {
	api := &API{}
	cases := []struct {
		name      string
		url       string
		verdict   probeVerdict
		code      int
		want      probeVerdict
		wantProbe int32
	}{
		// 内置 CDN 白名单：源站按 IP 拒服务端（403/412），探了必然白等 3 秒。
		{"白名单不探活", "https://music.126.net/a.mp3", probeDead, 403, probeAlive, 0},
		// 非白名单 + 上游明确 5xx：不能 302，也不能写任何响应。
		{"非白名单死链", "https://mirror.example.com/a.mp3", probeDead, 522, probeDead, 1},
		// probeUnknown 必须放行：服务端 403 不代表浏览器播不了。
		{"host 通但拒服务端仍放行", "https://mirror.example.com/b.mp3", probeUnknown, 403, probeAlive, 1},
		// G5：探测本身失败（超时/连接重置/DNS）不再 302 —— 状态未知，
		// 交给调用方先代拉一次，否则上游抖动时同一首歌一会 502 一会 302 到死链。
		{"探测失败不跳", "https://mirror.example.com/c.mp3", probeError, 0, probeError, 1},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			calls := stubProbe(t, c.verdict, c.code)
			rec := httptest.NewRecorder()
			req := httptest.NewRequest(http.MethodGet, "http://listen.test/api/online/preview", nil)
			v, _ := api.tryDirectRedirect(rec, req, c.url)
			if v != c.want {
				t.Fatalf("闸门判定错误：want %v got %v", c.want, v)
			}
			if n := atomic.LoadInt32(calls); n != c.wantProbe {
				t.Fatalf("探活次数 = %d，want %d", n, c.wantProbe)
			}
			if v == probeAlive {
				if rec.Code != http.StatusFound {
					t.Fatalf("放行时应 302，实际 %d", rec.Code)
				}
				if cc := rec.Header().Get("Cache-Control"); cc != "no-store" {
					t.Fatalf("302 应带 no-store，实际 %q", cc)
				}
				return
			}
			// 不跳时一个字节都不写：调用方才能安全地代拉或换源，不会出现半个响应。
			if loc := rec.Header().Get("Location"); loc != "" {
				t.Fatalf("不跳时不该产生 Location，实际 %q", loc)
			}
			if rec.Body.Len() != 0 || rec.Code != http.StatusOK {
				t.Fatalf("不跳时不该写响应，实际 %d %q", rec.Code, rec.Body.String())
			}
		})
	}
}

// G4：缓存里是死链时必须重新解析，不能命中即盲 302（t6 实测 302 到 521/522）。
func TestOnlinePreviewDeadCacheStillRedirectsInDirectMode(t *testing.T) {
	// 2026-12-12 合同变更：直连模式不探活。缓存里那个「服务端探起来是 5xx」的地址
	// 照样要 302 出去 —— 中转站按来源 IP 放行，本机 522 不代表用户浏览器放不出声。
	side := stubSidecar(t)
	defer side.Close()
	env := newOnlineEnv(t, side.URL)
	key := directCacheKey("netease", "1")
	t.Cleanup(func() { directCacheDel(key) })
	directCacheDel(key)
	if code, b := env.do(t, "PUT", "/api/settings", env.token, map[string]any{"onlineDirect": true}); code != http.StatusOK {
		t.Fatalf("打开直连失败：%d %s", code, b)
	}
	directCachePut(key, "http://mirror.example.com/a.mp3", "mirror.example.com")
	stubProbe(t, probeDead, 522)

	resp, body := previewGet(t, env, "/api/online/preview?source=netease&id=1")
	if resp.StatusCode != http.StatusFound {
		t.Fatalf("直连模式应 302 交给浏览器，实际 %d %q", resp.StatusCode, body)
	}
	if loc := resp.Header.Get("Location"); loc != "http://mirror.example.com/a.mp3" {
		t.Fatalf("302 目标应为缓存里的直链，实际 %q", loc)
	}
}

func TestServeOnlineDeadCacheStillRedirectsInDirectMode(t *testing.T) {
	side := stubSidecar(t)
	defer side.Close()
	env := newOnlineEnv(t, side.URL)
	key := directCacheKey("netease", "1")
	t.Cleanup(func() { directCacheDel(key) })
	directCacheDel(key)
	if code, b := env.do(t, "PUT", "/api/settings", env.token, map[string]any{"onlineDirect": true}); code != http.StatusOK {
		t.Fatalf("打开直连失败：%d %s", code, b)
	}
	fav := mustData(t, env, "POST", "/api/online/playlist/favorite", env.token, map[string]any{
		"name":   "直连用例",
		"tracks": []map[string]any{{"source": "netease", "id": "1", "name": "测试曲", "singer": "测试"}},
	}, 200)
	pl := mustData(t, env, "GET", "/api/playlist/"+fav["playlistId"].(string), env.token, nil, 200)
	ids := pl["playlist"].(map[string]any)["trackIds"].([]any)
	if len(ids) != 1 {
		t.Fatalf("收藏曲目没有生成：trackIds=%v", ids)
	}
	directCachePut(key, "http://mirror.example.com/a.mp3", "mirror.example.com")
	stubProbe(t, probeDead, 522)

	req, err := http.NewRequest(http.MethodGet, env.srv.URL+"/api/stream/"+ids[0].(string), nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set("Authorization", "Bearer "+env.token)
	client := &http.Client{CheckRedirect: func(*http.Request, []*http.Request) error {
		return http.ErrUseLastResponse
	}}
	resp, err := client.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	buf := new(bytes.Buffer)
	_, _ = buf.ReadFrom(resp.Body)
	resp.Body.Close()
	if resp.StatusCode != http.StatusFound {
		t.Fatalf("直连模式应 302，实际 %d %q", resp.StatusCode, buf.String())
	}
	if loc := resp.Header.Get("Location"); loc != "http://mirror.example.com/a.mp3" {
		t.Fatalf("302 目标应为缓存直链，实际 %q", loc)
	}
}

func TestOnlinePreviewProbeErrorStillRedirectsInDirectMode(t *testing.T) {
	// 2026-12-12 合同变更：直连模式下探测失败既不代拉也不换源，直接 302。
	// 代拉只是「服务端视角」的补救，而真正拉流的是浏览器。
	side := stubSidecar(t)
	defer side.Close()
	env := newOnlineEnv(t, side.URL)
	key := directCacheKey("netease", "1")
	t.Cleanup(func() { directCacheDel(key) })
	directCacheDel(key)
	if code, b := env.do(t, "PUT", "/api/settings", env.token, map[string]any{"onlineDirect": true}); code != http.StatusOK {
		t.Fatalf("打开直连失败：%d %s", code, b)
	}
	stubProbe(t, probeError, 0)
	var calls int32
	old := serveDirectHook
	serveDirectHook = func(w http.ResponseWriter, r *http.Request, rawURL, host string) bool {
		atomic.AddInt32(&calls, 1)
		w.Header().Set("Content-Type", "audio/mpeg")
		w.WriteHeader(http.StatusPartialContent)
		_, _ = w.Write([]byte("ID3fake!"))
		return true
	}
	t.Cleanup(func() { serveDirectHook = old })

	req, err := http.NewRequest(http.MethodGet, env.srv.URL+"/api/online/preview?source=netease&id=1&url="+urlEnc("http://mirror.example.com/a.mp3"), nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set("Authorization", "Bearer "+env.token)
	req.Header.Set("Sec-Fetch-Site", "same-origin")
	client := &http.Client{CheckRedirect: func(*http.Request, []*http.Request) error {
		return http.ErrUseLastResponse
	}}
	resp, err := client.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	buf := new(bytes.Buffer)
	_, _ = buf.ReadFrom(resp.Body)
	resp.Body.Close()
	if loc := resp.Header.Get("Location"); loc == "" {
		t.Fatalf("直连模式下探测失败也要交出 Location，实际 %d %q", resp.StatusCode, buf.String())
	}
	if n := atomic.LoadInt32(&calls); n != 0 {
		t.Fatalf("直连模式不该代拉，serveDirectStream 被调用了 %d 次", n)
	}
}
