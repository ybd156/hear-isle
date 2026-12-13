package main

import (
	"context"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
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
