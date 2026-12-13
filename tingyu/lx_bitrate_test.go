package main

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"
)

// 中转镜像对会员曲会给「200 + 低码率片段」：实测 481115 字节 / 231 秒 ≈ 16kbps，
// 播起来就是一小段。这种地址原来会被判成功、记进战绩、排到最前面，
// 用户听到的是「歌只有前 30 秒」。这里锁住「按码率剔除试听片段」的判据。
func TestLXLinkPlayableRejectsPreviewClip(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "audio/mpeg")
		w.Header().Set("Content-Range", "bytes 0-0/481115") // 231 秒 → 约 16kbps
		w.WriteHeader(http.StatusPartialContent)
		_, _ = w.Write([]byte{0xff})
	}))
	defer srv.Close()

	a := &API{}
	err := a.lxLinkPlayable(context.Background(), srv.URL, 231)
	if err == nil {
		t.Fatalf("16kbps 的片段应该被判死")
	}
	if !strings.Contains(err.Error(), "kbps") {
		t.Fatalf("错误信息要说清是码率问题：%v", err)
	}
}

func TestLXLinkPlayableAcceptsRealAudio(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "audio/mpeg")
		w.Header().Set("Content-Range", "bytes 0-0/9000000") // 231 秒 → 约 311kbps
		w.WriteHeader(http.StatusPartialContent)
		_, _ = w.Write([]byte{0xff})
	}))
	defer srv.Close()

	a := &API{}
	if err := a.lxLinkPlayable(context.Background(), srv.URL, 231); err != nil {
		t.Fatalf("正常码率不该被拒：%v", err)
	}
}

// 拿不到时长就不做码率判断（否则老数据/null 会误杀正常链接）。
func TestLXLinkPlayableSkipsWhenDurationUnknown(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "audio/mpeg")
		w.Header().Set("Content-Range", "bytes 0-0/481115")
		w.WriteHeader(http.StatusPartialContent)
		_, _ = w.Write([]byte{0xff})
	}))
	defer srv.Close()

	a := &API{}
	if err := a.lxLinkPlayable(context.Background(), srv.URL, 0); err != nil {
		t.Fatalf("不知道时长时不该判码率：%v", err)
	}
}

func TestLXContentTotal(t *testing.T) {
	cases := []struct {
		name   string
		header map[string]string
		want   int64
	}{
		{"Content-Range", map[string]string{"Content-Range": "bytes 0-0/149177815"}, 149177815},
		{"Content-Length", map[string]string{"Content-Length": "12345"}, 12345},
		{"都没有", map[string]string{}, 0},
		{"Range 是 *", map[string]string{"Content-Range": "bytes 0-0/*"}, 0},
	}
	for _, tc := range cases {
		resp := &http.Response{Header: http.Header{}}
		for k, v := range tc.header {
			resp.Header.Set(k, v)
		}
		if got := lxContentTotal(resp); got != tc.want {
			t.Fatalf("%s：拿到 %d，期望 %d", tc.name, got, tc.want)
		}
	}
}

// 「15 个脚本全报 context deadline exceeded」曾经是把整条链的 20 秒预算
// 平均分给所有脚本时算错了：一个卡死的中转域名直接吃光预算，后面的脚本
// 连 invoke 都发不出去。这里锁住分配规则本身。
func TestLXShareFor(t *testing.T) {
	now := time.Now()
	cases := []struct {
		name string
		ctx  context.Context
		left int
		lo   time.Duration
		hi   time.Duration
	}{
		// 20s ÷ 15 = 1.33s：高于下限 1.2s，就按均分给
		{"15 个脚本分 20s", ctxWithDeadline(now.Add(20 * time.Second)), 15, 1200 * time.Millisecond, 1400 * time.Millisecond},
		// 60s ÷ 3 = 20s：超过上限就按 8s 给
		{"3 个脚本分 60s 封顶", ctxWithDeadline(now.Add(60 * time.Second)), 3, 8 * time.Second, 8 * time.Second},
		{"没有 deadline 用上限", context.Background(), 5, 8 * time.Second, 8 * time.Second},
		{"快没时间了就不给", ctxWithDeadline(now.Add(200 * time.Millisecond)), 4, 0, 0},
		{"剩余不足下限时按剩余给", ctxWithDeadline(now.Add(900 * time.Millisecond)), 5, 800 * time.Millisecond, 900 * time.Millisecond},
	}
	for _, tc := range cases {
		got := lxShareFor(tc.ctx, tc.left)
		if got < tc.lo || got > tc.hi {
			t.Fatalf("%s：拿到 %v，期望落在 [%v, %v]", tc.name, got, tc.lo, tc.hi)
		}
	}
}

func ctxWithDeadline(t time.Time) context.Context {
	ctx, cancel := context.WithDeadline(context.Background(), t)
	_ = cancel // 测试里不回收，避免误 Cancel 影响断言
	return ctx
}

// 超时是我们掐的，不能记成脚本失败（否则慢网络会把好脚本的成功率打到 0）。
func TestLXIsDeadline(t *testing.T) {
	yes := []error{
		context.DeadlineExceeded,
		fmt.Errorf("脚本 x 调用失败：%w", context.DeadlineExceeded),
		errors.New(`Get "http://yinyue.haitangw.net/x": context deadline exceeded`),
	}
	for _, err := range yes {
		if !lxIsDeadline(err) {
			t.Fatalf("应判为超时：%v", err)
		}
	}
	no := []error{
		errors.New("直链返回 HTTP 403"),
		errors.New("直链只有 16kbps，多半是试听片段（整首 231 秒）"),
	}
	for _, err := range no {
		if lxIsDeadline(err) {
			t.Fatalf("不该判为超时：%v", err)
		}
	}
}
