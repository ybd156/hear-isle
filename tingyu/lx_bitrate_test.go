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

func TestLXScriptDeadRecent(t *testing.T) {
	now := time.Now().Unix()
	cases := []struct {
		name string
		st   lxStat
		want bool
	}{
		{"没战绩", lxStat{}, false},
		{"成功过", lxStat{OK: 1, Fail: 99, At: now}, false},
		{"刚挂满一轮", lxStat{Fail: lxDeadStreak, At: now}, true},
		{"挂得还不够", lxStat{Fail: lxDeadStreak - 1, At: now}, false},
		{"冷却已过", lxStat{Fail: lxDeadStreak, At: now - int64(lxDeadCooldown/time.Second) - 60}, false},
	}
	for _, c := range cases {
		got := lxScriptDeadRecent(lxScriptEntry{Stats: map[string]lxStat{"wy": c.st}}, "wy")
		if got != c.want {
			t.Fatalf("%s：期望 %v，实际 %v", c.name, c.want, got)
		}
	}
}

func TestLXLinkMemo(t *testing.T) {
	lxLinkCache.Delete("wy\x00memo1")
	if _, ok := lxMemoGet("wy", "memo1"); ok {
		t.Fatal("空缓存不该命中")
	}
	lxMemoPut("wy", "memo1", lxLink{URL: "https://x/1.flac"})
	got, ok := lxMemoGet("wy", "memo1")
	if !ok || got.URL != "https://x/1.flac" {
		t.Fatalf("刚写入的直链应命中，实际 ok=%v url=%q", ok, got.URL)
	}
	// 空 URL 不写缓存，否则「取链失败」会被当成结果缓存下来
	lxMemoPut("wy", "memo2", lxLink{})
	if _, ok := lxMemoGet("wy", "memo2"); ok {
		t.Fatal("空直链不该进缓存")
	}
	// 过期即失效
	lxLinkCache.Store("wy\x00memo3", lxLinkMemo{link: lxLink{URL: "https://x/3.flac"}, at: time.Now().Add(-lxLinkMemoTTL - time.Minute)})
	if _, ok := lxMemoGet("wy", "memo3"); ok {
		t.Fatal("超过 TTL 的直链应失效")
	}
}

// 「15 个脚本全报 context deadline exceeded」的根因是整条链共用一个 deadline，
// 一个卡死的中转域名就能把后面全部饿死。改成按波并发后，判据变成「剩余预算」。
func TestLXRemaining(t *testing.T) {
	if _, ok := lxRemaining(context.Background()); ok {
		t.Fatalf("没有 deadline 时不该说还有预算")
	}
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	rem, ok := lxRemaining(ctx)
	if !ok || rem <= 0 || rem > 5*time.Second {
		t.Fatalf("剩余预算算错：%v %v", rem, ok)
	}
}

// 波大小与单脚本预算是调优过的常量，别被随手改小（改小了就退回「全部超时」）。
func TestLXWaveConstants(t *testing.T) {
	// 上限放到 64：社区脚本动辄二三十个，分批会让排在后面的脚本撞上总预算，
	// 日志里表现为「N 个脚本没轮到」——不是那些脚本不行，是我们压根没试。
	// 一条链里每个脚本只试一次，所以「一轮全发」不会造成同脚本并发排队。
	if lxWaveSize < 2 || lxWaveSize > 64 {
		t.Fatalf("波大小 %d 不合理：太小退化成串行，太大则一次发出过多请求", lxWaveSize)
	}
	if lxAttemptTimeout < 5*time.Second {
		t.Fatalf("单脚本预算 %v 太短：非常刀这类脚本要 3.5s", lxAttemptTimeout)
	}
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
