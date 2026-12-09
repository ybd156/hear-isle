// 对应上游 musicdl/modules/thirdpartysites/gequke.py（GequkeMusicClient）。
//
// 搜索结果是 table#myTables 里的普通行：序号 / <a href="/song/{数字}">歌名</a> / 歌手。
// 直链不在详情页 HTML 里：详情页只给 window.play_id + window.mp3_type，要 POST
// /api/music 换 JSON。这个接口有指纹校验——只带 UA/Referer 会返回
// {"code":403,"msg":"访问异常"}，必须补齐 Sec-Ch-Ua / Sec-Fetch-* / Origin 等
// 浏览器头（用约定俗成的 X-Requested-With: http 而不是 XMLHttpRequest）。
package sources

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/url"
	"regexp"
	"strings"
	"time"
)

const gequkeBase = "https://www.gequke.com"

type gequkeSource struct{}

func init() { Register(gequkeSource{}) }

func (gequkeSource) Name() string { return "gequke" }

var (
	// 整行一起匹配：只要三列的顺序/内容对不上就整体失配，避免错位取到别人的歌手。
	gequkeRowRe = regexp.MustCompile(`(?s)<tr>\s*<td[^>]*>\s*\d+\s*</td>\s*<td[^>]*>\s*` +
		`<a href="/song/(\d+)"[^>]*>(.*?)</a>\s*</td>\s*<td[^>]*>(.*?)</td>`)
	gequkePlayIDRe  = regexp.MustCompile(`window\.play_id\s*=\s*'([^']*)'`)
	gequkeMp3TypeRe = regexp.MustCompile(`window\.mp3_type\s*=\s*'?(\d+)'?`)
)

func (gequkeSource) Search(ctx context.Context, keyword string, limit int) ([]Song, error) {
	if limit <= 0 {
		limit = 10
	}
	body, err := gequkeFetchSearch(ctx, keyword)
	if err != nil {
		return nil, fmt.Errorf("gequke: %w", err)
	}

	seen := make(map[string]bool)
	out := make([]Song, 0, limit)
	for _, m := range gequkeRowRe.FindAllStringSubmatch(body, -1) {
		id := m[1]
		name := scrapeText(m[2])
		singer := scrapeText(m[3])
		if id == "" || name == "" || seen[id] {
			continue
		}
		seen[id] = true
		out = append(out, Song{
			Source: "gequke",
			ID:     id,
			Name:   name,
			Singer: singer,
			Extra: map[string]string{
				"page":     gequkeBase + "/song/" + id,
				"music_id": id,
			},
		})
		if len(out) >= limit {
			break
		}
	}
	if len(out) == 0 {
		// 三种「没有行」要分开报，否则「没这首歌」会被误读成「改版了」：
		// 有结果表 / 站点的「暂未搜到相关结果」提示 = 真没歌；
		// 仍是「正在搜索中」= 异步检索还没跑完。
		switch {
		case strings.Contains(body, "myTables"), strings.Contains(body, "暂未搜到相关结果"):
			return nil, fmt.Errorf("gequke: 未搜到结果（页面结构正常，确无匹配）")
		case strings.Contains(body, "正在搜索中"):
			return nil, fmt.Errorf("gequke: 站点异步搜索未完成（仍在排队）")
		}
		return nil, fmt.Errorf("gequke: 结构与预期不符（页面可能改版）")
	}
	return out, nil
}

// gequkeFetchSearch 取搜索结果页。这个站的检索是异步的：首次访问 /search?s= 往往只拿到
// 一个「正在搜索中...」的骨架（没有 myTables），真正的检索要前端 POST /api/s 触发，
// 服务端排队完成后 code=1 页面才有结果表；code=2 表示排队中，要轮询 /api/query-map。
// 不补这一步，冷门关键词会被误判成「页面改版」。
func gequkeFetchSearch(ctx context.Context, keyword string) (string, error) {
	c := scrapeClient()
	page := gequkeBase + "/search?s=" + url.QueryEscape(keyword)
	body, err := scrapeFetchRetry(ctx, c, "GET", page, nil, scrapeHeaders(gequkeBase+"/"), 2)
	if err != nil {
		return "", err
	}
	// 页面已有结果表、或站点已明确给出「暂未搜到相关结果」，都不必再触发检索。
	if strings.Contains(body, "myTables") || strings.Contains(body, "暂未搜到相关结果") ||
		!strings.Contains(body, "正在搜索中") {
		return body, nil
	}

	form := url.Values{}
	form.Set("keyword", keyword)
	form.Set("page", "1")
	code, msg, err := gequkeTrigger(ctx, c, "/api/s", form, page)
	if err != nil {
		return "", err
	}
	// code 2 = 服务端排队中，用 /api/query-map 轮询到完成（站点前端也是这个节奏）。
	for i := 0; i < 8 && code == 2; i++ {
		if err := gequkeSleep(ctx, 800*time.Millisecond); err != nil {
			return "", err
		}
		q := url.Values{}
		q.Set("keyword", keyword)
		code, msg, err = gequkeTrigger(ctx, c, "/api/query-map", q, page)
		if err != nil {
			return "", err
		}
	}
	if code != 1 {
		return "", fmt.Errorf("触发搜索失败（code=%d %s）", code, msg)
	}

	// 结果入库和页面缓存有几百毫秒延迟，重取几轮再交出去。
	for i := 0; i < 3; i++ {
		if err := gequkeSleep(ctx, 600*time.Millisecond); err != nil {
			return "", err
		}
		if body, err = scrapeFetch(ctx, c, "GET", page, nil, scrapeHeaders(gequkeBase+"/")); err != nil {
			return "", err
		}
		if strings.Contains(body, "myTables") {
			return body, nil
		}
	}
	return body, nil
}

func gequkeTrigger(ctx context.Context, c *http.Client, endpoint string, form url.Values, referer string) (int, string, error) {
	resp, err := scrapeFetch(ctx, c, "POST", gequkeBase+endpoint, form, gequkeAPIHeaders(referer))
	if err != nil {
		return 0, "", fmt.Errorf("%s %w", endpoint, err)
	}
	var r struct {
		Code int    `json:"code"`
		Msg  string `json:"msg"`
	}
	if err := json.Unmarshal([]byte(resp), &r); err != nil {
		return 0, "", fmt.Errorf("%s 返回非 JSON: %s", endpoint, scrapeSnippet(resp))
	}
	return r.Code, r.Msg, nil
}

func gequkeSleep(ctx context.Context, d time.Duration) error {
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-time.After(d):
		return nil
	}
}

// gequkeAPIHeaders 是 /api/music 通关所需的完整指纹头。
// 缺 X-Custom-Header 或 Sec-Fetch-* 会被判成「访问异常」，这是实测出来的最小集合。
func gequkeAPIHeaders(page string) map[string]string {
	h := scrapeXHRHeaders(page, gequkeBase)
	h["X-Requested-With"] = "http"
	h["X-Custom-Header"] = "Key"
	h["Accept"] = "application/json, text/javascript, */*; q=0.01"
	return h
}

func (gequkeSource) Resolve(ctx context.Context, s Song) (string, error) {
	if s.ID == "" {
		return "", fmt.Errorf("%w: gequke 候选缺少 song id", ErrNoURL)
	}
	c := scrapeClient()
	page := gequkeBase + "/song/" + url.PathEscape(s.ID)
	body, err := scrapeFetch(ctx, c, "GET", page, nil, scrapeHeaders(gequkeBase+"/"))
	if err != nil {
		return "", fmt.Errorf("gequke: 详情页 %w", err)
	}
	pm := gequkePlayIDRe.FindStringSubmatch(body)
	if pm == nil || pm[1] == "" {
		return "", fmt.Errorf("gequke: 详情页未取到 play_id（页面可能改版）")
	}
	mp3Type := "0"
	if m := gequkeMp3TypeRe.FindStringSubmatch(body); m != nil {
		mp3Type = m[1]
	}

	form := url.Values{}
	form.Set("id", pm[1])
	form.Set("type", mp3Type)
	resp, err := scrapeFetch(ctx, c, "POST", gequkeBase+"/api/music", form, gequkeAPIHeaders(page))
	if err != nil {
		return "", fmt.Errorf("gequke: 播放接口 %w", err)
	}
	var payload struct {
		Code int    `json:"code"`
		Msg  string `json:"msg"`
		Data struct {
			URL string `json:"url"`
		} `json:"data"`
	}
	if err := json.Unmarshal([]byte(resp), &payload); err != nil {
		return "", fmt.Errorf("gequke: 播放接口返回非 JSON（页面可能改版）: %s", scrapeSnippet(resp))
	}
	if link := strings.TrimSpace(payload.Data.URL); strings.HasPrefix(link, "http") {
		return link, nil
	}
	return "", fmt.Errorf("%w: gequke: code=%d %s", ErrNoURL, payload.Code, strings.TrimSpace(payload.Msg))
}
