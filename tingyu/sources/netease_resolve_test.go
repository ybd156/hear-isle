package sources

import (
	"context"
	"errors"
	"io"
	"net/http"
	"strings"
	"testing"
)

type rtFunc func(*http.Request) (*http.Response, error)

func (f rtFunc) RoundTrip(r *http.Request) (*http.Response, error) { return f(r) }

func stubNetease(t *testing.T, handler func(br string) string) (*[]string, *string) {
	t.Helper()
	old := hc
	t.Cleanup(func() { hc = old })
	var brs []string
	var cookie string
	hc = &http.Client{Transport: rtFunc(func(r *http.Request) (*http.Response, error) {
		br := r.URL.Query().Get("br")
		brs = append(brs, br)
		cookie = r.Header.Get("Cookie")
		return &http.Response{
			StatusCode: 200,
			Header:     http.Header{"Content-Type": []string{"application/json"}},
			Body:       io.NopCloser(strings.NewReader(handler(br))),
			Request:    r,
		}, nil
	})}
	return &brs, &cookie
}

// 配了登录态时先试无损，且请求必须带 Cookie；高档位空则逐档降级。
func TestNeteaseResolveUsesCookieAndFallsBack(t *testing.T) {
	brs, cookie := stubNetease(t, func(br string) string {
		if br == "128000" {
			return `{"data":[{"url":"http://m10.music.126.net/a.mp3","code":200}]}`
		}
		return `{"data":[{"url":null,"code":404}]}`
	})
	t.Setenv("NETEASE_COOKIE", "MUSIC_U=abc123")

	link, err := neteaseSource{}.Resolve(context.Background(), Song{Source: "netease", ID: "2613724903"})
	if err != nil {
		t.Fatalf("应取到直链：%v", err)
	}
	if link != "http://m10.music.126.net/a.mp3" {
		t.Fatalf("直链不对：%q", link)
	}
	if *cookie != "MUSIC_U=abc123" {
		t.Fatalf("请求没带 Cookie：%q", *cookie)
	}
	want := []string{"999000", "320000", "128000"}
	if strings.Join(*brs, ",") != strings.Join(want, ",") {
		t.Fatalf("码率顺序 %v want %v", *brs, want)
	}
}

// 没配登录态时不试无损（那一档必然空），空直链最终仍是 ErrNoURL。
func TestNeteaseResolveWithoutCookie(t *testing.T) {
	brs, cookie := stubNetease(t, func(string) string {
		return `{"data":[{"url":null,"code":404}]}`
	})
	t.Setenv("NETEASE_COOKIE", "")

	_, err := neteaseSource{}.Resolve(context.Background(), Song{Source: "netease", ID: "2613724903"})
	if !errors.Is(err, ErrNoURL) {
		t.Fatalf("应回 ErrNoURL，实际 %v", err)
	}
	if *cookie != "" {
		t.Fatalf("没配 cookie 却发了 Cookie 头：%q", *cookie)
	}
	want := []string{"320000", "128000"}
	if strings.Join(*brs, ",") != strings.Join(want, ",") {
		t.Fatalf("码率顺序 %v want %v", *brs, want)
	}
}
