package main

import (
	"bytes"
	"crypto/tls"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"
)

// F1 事故回放（t12）。目标机同时开了 52100（明文）和 52101（TLS）：
// 旧实现按 r.Host 拼回环，TLS 入口拼出 https://<host>:52101，回环客户端用默认
// Transport 校验证书（自签 + SAN 未必覆盖客户端此刻的 host）失败后退成
// http://<同一个 host:port>（online_stream.go 的明文退路），明文撞 TLS 监听器 →
// Go 回 400「Client sent an HTTP request to an HTTPS server.」→ 外层 502。
// 现在的规矩：回环只认进程实际监听的明文端口，scheme 恒 http，不再看 r.Host。
func TestLoopbackBaseUsesPlainListenAddr(t *testing.T) {
	cases := []struct {
		name string
		addr string
		want string
	}{
		{"仅端口", ":52100", "http://127.0.0.1:52100"},
		{"绑定全部 IPv4", "0.0.0.0:52100", "http://127.0.0.1:52100"},
		{"绑定全部 IPv6", "[::]:52100", "http://127.0.0.1:52100"},
		{"绑定具体网卡", "192.168.150.100:52100", "http://192.168.150.100:52100"},
	}
	for _, c := range cases {
		a := &API{}
		a.SetListen(c.addr, "192.168.150.100:52101")
		// 事故现场：客户端从 TLS 入口进来，Host 是外部域名，反代还声明了 https。
		req := httptest.NewRequest("GET", "https://example.com:52101/api/stream/on1", nil)
		req.Host = "example.com:52101"
		req.Header.Set("X-Forwarded-Proto", "https")
		if req.TLS == nil {
			req.TLS = &tls.ConnectionState{}
		}
		if got := a.loopbackBase(req); got != c.want {
			t.Fatalf("%s：回环 base = %q，want %q（必须走明文端口、不跟 r.Host）", c.name, got, c.want)
		}
	}

	// 子路径部署时前缀不能丢，否则回环会打到别的应用上。
	a := &API{basePath: "/tingyu"}
	a.SetListen(":52100", "")
	if got := a.loopbackBase(httptest.NewRequest("GET", "http://x/api/stream/on1", nil)); got != "http://127.0.0.1:52100/tingyu" {
		t.Fatalf("子路径回环 base = %q，want http://127.0.0.1:52100/tingyu", got)
	}
}

// 没有 SetListen 记录明文地址时（老单测、嵌入式调用）退回按入口拼，保持既有行为；
// 这条同时钉住「部署态不会走到回退分支」——真部署都会先 SetListen。
func TestLoopbackBaseFallsBackWithoutListenAddr(t *testing.T) {
	a := &API{}
	req := httptest.NewRequest("GET", "https://h:52101/api/stream/on1", nil)
	if got := a.loopbackBase(req); got != "https://h:52101" {
		t.Fatalf("无监听地址时回环 base = %q，want https://h:52101", got)
	}
}

// 回环客户端的底线：不跟随重定向（直连 302 要原样转给客户端），且不许为了
// 迁就自签证书关掉 TLS 校验——修法是走明文端口，不是关校验。
func TestLoopbackClientKeepsTLSVerification(t *testing.T) {
	if loopbackClient.CheckRedirect == nil {
		t.Fatal("loopbackClient 必须保留不跟随重定向")
	}
	if tr, ok := loopbackClient.Transport.(*http.Transport); ok && tr.TLSClientConfig != nil && tr.TLSClientConfig.InsecureSkipVerify {
		t.Fatal("loopbackClient 不许开 InsecureSkipVerify：回环已走明文端口，TLS 校验保持默认")
	}
}

// stubSidecarAudio 同形于 stubSidecar，但 /preview 直接吐音频字节（1.1 MiB 假 mp3），
// 让「服务端必须自己搬字节」这条代拉链真能跑通——t12 的 502 正是挂在这条链上。
func stubSidecarAudio(t *testing.T, audio []byte) *httptest.Server {
	t.Helper()
	mux := http.NewServeMux()
	mux.HandleFunc("/healthz", func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Bearer secret" {
			w.WriteHeader(401)
			w.Write([]byte(`{"error":"bad token"}`))
			return
		}
		w.Write([]byte(`{"ok":true,"musicdl":"0.0.0-stub"}`))
	})
	// sidecar 的 /preview 是「直接给音频流」，Go 侧把这条流原样搬给客户端。
	mux.HandleFunc("/preview", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "audio/mpeg")
		http.ServeContent(w, r, "a.mp3", time.Time{}, bytes.NewReader(audio))
	})
	mux.HandleFunc("/search", func(w http.ResponseWriter, r *http.Request) {
		body, _ := json.Marshal(map[string]any{"items": []map[string]any{{
			"source": "netease", "id": "1", "name": "稻香", "singer": "周杰伦",
			"album": "魔杰座", "ext": "mp3", "size": len(audio),
		}},
		})
		w.Write(body)
	})
	mux.HandleFunc("/lyric", func(w http.ResponseWriter, r *http.Request) {
		w.Write([]byte(`{"lyric":"","has_lyric":false}`))
	})
	mux.HandleFunc("/", func(w http.ResponseWriter, r *http.Request) {
		t.Logf("[sidecar] 未预期请求 %s %s", r.Method, r.URL.String())
		http.NotFound(w, r)
	})
	return httptest.NewServer(mux)
}

// 端到端：TLS 入口 + direct=0（服务端必须自己搬字节）也要拿到音频，不能 502。
// 用的是同一个 API 的两套监听——明文 httptest（SetListen 记录的正是它）和 TLS
// httptest，等价于线上的 52100 / 52101。修复前这条用例稳定 502：
// body 是「Client sent an HTTP request to an HTTPS server.」。
func TestOnlineStreamTLSFetchesAudioViaPlainLoopback(t *testing.T) {
	audio := bytes.Repeat([]byte("ID3\x04\x00\x00\x00\x00\x00\x00"), 1<<17) // ≈1.1 MiB
	side := stubSidecarAudio(t, audio)
	defer side.Close()
	env := newOnlineEnv(t, side.URL)
	// 回环推导只认这个地址：正是进程实际监听的明文端口。
	env.api.SetListen(env.srv.Listener.Addr().String(), "127.0.0.1:1")

	tlsSrv := httptest.NewTLSServer(env.api.Routes())
	defer tlsSrv.Close()

	fav := mustData(t, env, "POST", "/api/online/playlist/favorite", env.token, map[string]any{
		"name":   "TLS 回环",
		"tracks": []map[string]any{{"source": "netease", "id": "1", "name": "稻香", "singer": "周杰伦"}},
	}, 200)
	pl := mustData(t, env, "GET", "/api/playlist/"+fav["playlistId"].(string), env.token, nil, 200)
	ids := pl["playlist"].(map[string]any)["trackIds"].([]any)
	if len(ids) != 1 {
		t.Fatalf("虚拟曲目没建出来，trackIds=%v", ids)
	}

	req, err := http.NewRequest(http.MethodGet, tlsSrv.URL+"/api/stream/"+ids[0].(string)+"?direct=0", nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set("Authorization", "Bearer "+env.token)
	resp, err := tlsSrv.Client().Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	body, _ := io.ReadAll(resp.Body)

	if resp.StatusCode != http.StatusOK && resp.StatusCode != http.StatusPartialContent {
		t.Fatalf("TLS 入口代拉应拿到音频，实际 %d %q", resp.StatusCode, string(body))
	}
	if !strings.HasPrefix(resp.Header.Get("Content-Type"), "audio/") {
		t.Fatalf("TLS 入口代拉 Content-Type = %q，want audio/*", resp.Header.Get("Content-Type"))
	}
	if len(body) <= 1<<20 {
		t.Fatalf("字节数 = %d，want > 1 MiB（回环没把整段搬回来）", len(body))
	}
}
