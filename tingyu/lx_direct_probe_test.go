package main

// 直连模式下洛雪直链的可达性判据（lx.go lxLinkReachable）。
//
// 背景：这里曾经在直连模式下「完全跳过探活」，理由是服务端在海外、探活视角
// 与客户端不同。副作用是排在前面的脚本只要返回一个地址就算成功——哪怕它指的是
// 已经整体挂掉的免费中转（haitangw 521/522）。后面的脚本（非常刀 / fish_music /
// 野花）根本没机会被试，用户看到的就是「洛雪音源一条都没用上」。
//
// 现在的判据：只认「上游明确说这条路不通」——5xx、200 却不是音频、空地址；
// 403/412/418/429 与连接失败一律放行（那多半是「服务端到不了、浏览器到得了」）。

import (
	"context"
	"net/http"
	"net/http/httptest"
	"testing"
)

func directProbeAPI(t *testing.T) *API {
	t.Helper()
	db, err := OpenDB(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	st := db.Settings()
	st.OnlineDirect = true
	db.SetSettings(st)
	return NewAPI(db, nil, nil, nil, "", nil)
}

func TestLxLinkReachableDirectModeSkipsProbe(t *testing.T) {
	// 合同（2026-12-12 实测）：直连模式下不探活。中转站按来源 IP 放行——本机海外拿 521，
	// 用户浏览器国内拿 200 audio。用本机视角判链，会把「以前能播的歌」判成死链 → 502。
	api := directProbeAPI(t)
	ctx := context.Background()
	for _, c := range []struct {
		name  string
		code  int
		ctype string
	}{
		{"中转整体挂掉 521", 521, "text/html"},
		{"上游 502", 502, "text/html"},
		{"200 但是 JSON 错误体", 200, "application/json"},
		{"防盗链 403", 403, "text/html"},
	} {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			w.Header().Set("Content-Type", c.ctype)
			w.WriteHeader(c.code)
			_, _ = w.Write([]byte("x"))
		}))
		err := api.lxLinkReachable(ctx, srv.URL+"/wy/wy.php?type=mp3&id=1")
		srv.Close()
		if err != nil {
			t.Errorf("%s：直连模式下不应探活判死，实际 %v", c.name, err)
		}
	}
}

func TestLxLinkReachableProxyModeRejectsForbidden(t *testing.T) {
	db, err := OpenDB(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	api := NewAPI(db, nil, nil, nil, "", nil)

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusForbidden)
	}))
	defer srv.Close()
	if err := api.lxLinkReachable(context.Background(), srv.URL+"/a.mp3"); err == nil {
		t.Fatal("代理模式下 403 必须判不可达")
	}
}

// 试听链识别：网易云对无版权/VIP 曲目给的是 30 秒试听，CDN 路径带 -ts 段
// （/jd-musicrep-ts/…，URL 上还挂着 vuutv 授权参数）。这种链以前被当成「取链成功」，
// 浏览器放 30 秒就结束，界面显示 0:30 而表格里写着 3:51 —— 必须继续找整首。
func TestLxTrialURL(t *testing.T) {
	trial := []string{
		"http://m702.music.126.net/20261212175639/xx/jd-musicrep-ts/d1e3/0292/6aaa/244e.mp3?vuutv=B6h",
		"https://m801.music.126.net/20261212/ab/cd-ts/ef.mp3",
	}
	for _, u := range trial {
		if !lxTrialURL(u) {
			t.Fatalf("应判为试听：%s", u)
		}
	}
	full := []string{
		"http://m701.music.126.net/20261212175639/168a8148/jd-musicrep/d1e3/0292/244e.mp3",
		"https://webfs.tx.kugou.com/20261212/abcdef/other/part.mp3",
		"https://m801.music.126.net/2026/xx/mytstrack.mp3",
		"",
		"not a url",
	}
	for _, u := range full {
		if lxTrialURL(u) {
			t.Fatalf("误判为试听：%s", u)
		}
	}
}
