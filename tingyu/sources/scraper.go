// 对应上游 musicdl/modules/thirdpartysites/*.py：盗链站（第三方下载站）的公共抓取骨架。
//
// 这 18 个站结构高度同质：一个搜索页 + 一个详情页（或一个播放接口），差别只在
// URL 模板、请求头和「结果落在 HTML 的哪个位置」。所以公共部分收在这里，
// 站点文件只留自己的常量与正则，一眼能看出对应上游哪个 client。
//
// 两条硬约定：
//  1. 解析不出东西必须报错，不能返回空切片。空切片在上层看起来像「这个站没有这首歌」，
//     会把「页面改版」误判成「曲库没有」，最后表现为搜不到歌却没人知道为什么。
//  2. 不在包级变量里存 cookie。这些站的会话是「一次搜索/一次解析」内有效的，
//     用带 jar 的临时 client，天然并发安全（多 goroutine 同时搜不会互相顶掉会话）。
package sources

import (
	"context"
	"errors"
	"fmt"
	"html"
	"io"
	"net"
	"net/http"
	"net/http/cookiejar"
	"net/url"
	"regexp"
	"strings"
	"time"
)

// scrapeHeaders 返回一套普通 Chrome 的请求头。这些站大多校验 UA，个别（gequke）
// 还校验 sec-ch-ua 指纹，照浏览器原样发最省事；Referer 由调用方按页面传。
func scrapeHeaders(referer string) map[string]string {
	h := map[string]string{
		"User-Agent":      ua,
		"Accept":          "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8",
		"Accept-Language": "zh-CN,zh;q=0.9,en;q=0.8",
	}
	if referer != "" {
		h["Referer"] = referer
	}
	return h
}

// scrapeXHRHeaders 是 XHR 场景的头（播放接口基本都是 $.ajax 发的）。
// 少了 X-Requested-With 会被站点的风控直接判成「访问异常」。
func scrapeXHRHeaders(referer, origin string) map[string]string {
	h := scrapeHeaders(referer)
	h["Accept"] = "application/json, text/javascript, */*; q=0.01"
	h["X-Requested-With"] = "XMLHttpRequest"
	if origin != "" {
		h["Origin"] = origin
		h["Sec-Fetch-Dest"] = "empty"
		h["Sec-Fetch-Mode"] = "cors"
		h["Sec-Fetch-Site"] = "same-origin"
		h["Sec-Ch-Ua"] = `"Google Chrome";v="149", "Chromium";v="149", "Not)A;Brand";v="24"`
		h["Sec-Ch-Ua-Mobile"] = "?0"
		h["Sec-Ch-Ua-Platform"] = `"Windows"`
	}
	return h
}

// scrapeTransport 是这三个站共用的连接池。
// 单独建它（而不是用 hc 的默认 transport）只为一件事：把 TLS 握手超时压到 6s。
// gequbao 大概三次里有一次握手会卡住十秒，用默认的 10s 会让「重试」根本没时间发生。
var scrapeTransport = &http.Transport{
	Proxy:                 http.ProxyFromEnvironment,
	DialContext:           (&net.Dialer{Timeout: 6 * time.Second, KeepAlive: 30 * time.Second}).DialContext,
	TLSHandshakeTimeout:   6 * time.Second,
	ResponseHeaderTimeout: 12 * time.Second,
	MaxIdleConnsPerHost:   4,
}

// scrapePlain 是「只要页面、不需要会话」的 client（搜索页都走它）。
var scrapePlain = &http.Client{Timeout: 20 * time.Second, Transport: scrapeTransport}

// scrapeClient 每次调用新建一个带 cookie jar 的 client。
// 不复用全局 client 的唯一原因就是 jar：2t58 的人机验证、gequbao/gequke 的播放接口
// 都要把上一步拿到的会话带过去，而 jar 是有状态的，共享它就得加锁。
func scrapeClient() *http.Client {
	jar, _ := cookiejar.New(nil)
	return &http.Client{Timeout: hc.Timeout, Jar: jar, Transport: scrapeTransport}
}

// scrapeStatusError 保留非 2xx 的状态码与正文。
// 站点把「没有搜索结果」也做成了 404（gequbao 就是），调用方需要靠状态码把它和
// 「真的出错了」区分开，否则会把「没这首歌」误报成「站点挂了」。
type scrapeStatusError struct {
	Status int
	Body   string
}

func (e *scrapeStatusError) Error() string {
	return fmt.Sprintf("HTTP %d: %s", e.Status, scrapeSnippet(e.Body))
}

// scrapeFetch 发请求并读回正文。非 2xx 一律当失败：这些站出错时经常是 403 + 一段
// 「访问异常」的 JSON，继续往下解析只会得到更难懂的空结果。
func scrapeFetch(ctx context.Context, c *http.Client, method, rawurl string, form url.Values, hdr map[string]string) (string, error) {
	var body io.Reader
	if form != nil {
		body = strings.NewReader(form.Encode())
	}
	req, err := http.NewRequestWithContext(ctx, method, rawurl, body)
	if err != nil {
		return "", err
	}
	// 复制一份，避免调用方复用同一张 map 时被这里塞进 Content-Type。
	merged := make(map[string]string, len(hdr)+1)
	for k, v := range hdr {
		merged[k] = v
	}
	if form != nil {
		merged["Content-Type"] = "application/x-www-form-urlencoded; charset=UTF-8"
	}
	for k, v := range merged {
		req.Header.Set(k, v)
	}
	resp, err := c.Do(req)
	if err != nil {
		return "", err
	}
	defer resp.Body.Close()
	raw, err := io.ReadAll(io.LimitReader(resp.Body, 8<<20))
	if err != nil {
		return "", err
	}
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return "", &scrapeStatusError{Status: resp.StatusCode, Body: string(raw)}
	}
	return string(raw), nil
}

// scrapeText 把一段 HTML 片段变成纯文本：去标签、解实体、压空白。
// 站点的歌名/歌手常带 &amp; 与零宽字符，不处理会污染下游的去重与比对。
func scrapeText(s string) string {
	if i := strings.IndexByte(s, '<'); i >= 0 {
		s = scrapeTagRe.ReplaceAllString(s, " ")
	}
	s = html.UnescapeString(s)
	s = strings.ReplaceAll(s, "\u200b", "")
	s = strings.ReplaceAll(s, "\ufeff", "")
	return clean(strings.Join(strings.Fields(s), " "))
}

var scrapeTagRe = regexp.MustCompile(`(?s)<[^>]*>`)

// scrapeFetchRetry 对「连接层」失败重试：这三个站时不时握手卡住或连接被重置，
// 但 HTTP 层的 4xx/5xx 是站点在说话（比如 404 = 没结果），重试没有意义。
func scrapeFetchRetry(ctx context.Context, c *http.Client, method, rawurl string, form url.Values, hdr map[string]string, tries int) (string, error) {
	if tries < 1 {
		tries = 1
	}
	var lastErr error
	for i := 0; i < tries; i++ {
		if i > 0 {
			select {
			case <-ctx.Done():
				return "", ctx.Err()
			case <-time.After(400 * time.Millisecond):
			}
		}
		body, err := scrapeFetch(ctx, c, method, rawurl, form, hdr)
		if err == nil {
			return body, nil
		}
		lastErr = err
		var se *scrapeStatusError
		if errors.As(err, &se) {
			return "", err
		}
		if ctx.Err() != nil {
			return "", lastErr
		}
	}
	return "", lastErr
}

// scrapeSnippet 把响应正文压成一行短摘要，用在报错里定位「返回的到底是什么」。
func scrapeSnippet(s string) string {
	s = strings.Join(strings.Fields(s), " ")
	if len(s) > 120 {
		s = s[:120] + "…"
	}
	return s
}
