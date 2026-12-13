package main

import (
	"net/http"
	"testing"
	"time"
)

// sidecar 的 /download 是同步接口：没有直链时要走多中转站深度取链（单曲 20~40s），
// 拿到直链还要把整首歌拉完才回 JSON。用常规 20s client 会稳定报
// 「timeout awaiting response headers」（线上实测 502 就是这么来的）。
func TestSidecarDownloadUsesSlackClient(t *testing.T) {
	c := &onlineClient{hc: &http.Client{Timeout: 20 * time.Second}}
	if got := c.pickClient(http.MethodPost, "/download"); got != sidecarDownloadClient {
		t.Fatalf("/download 应该走宽松 client，实际用了 %p", got)
	}
	tr, ok := sidecarDownloadClient.Transport.(*http.Transport)
	if !ok {
		t.Fatalf("sidecarDownloadClient 的 Transport 不是 *http.Transport")
	}
	if tr.ResponseHeaderTimeout < 5*time.Minute {
		t.Fatalf("响应头超时太短：%s，只有深度取链一首歌的时间", tr.ResponseHeaderTimeout)
	}
	if sidecarDownloadClient.Timeout != 0 {
		t.Fatalf("不该给长下载设总超时：%s", sidecarDownloadClient.Timeout)
	}
}

// 其余请求必须保持快速失败，不能被上面那个宽松 client 连带拖住。
func TestOtherOnlineRequestsKeepFastClient(t *testing.T) {
	fast := &http.Client{Timeout: 20 * time.Second}
	c := &onlineClient{hc: fast}
	for _, tc := range []struct{ method, path string }{
		{http.MethodGet, "/search"},
		{http.MethodGet, "/healthz"},
		{http.MethodPost, "/probe"},
	} {
		if got := c.pickClient(tc.method, tc.path); got != fast {
			t.Fatalf("%s %s 应该在快速 client 上，实际用了 %p", tc.method, tc.path, got)
		}
	}
}
