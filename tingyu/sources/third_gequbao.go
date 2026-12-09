// 对应上游 musicdl/modules/thirdpartysites/gequbao.py（GequbaoMusicClient）。
//
// 搜索页是普通 HTML 列表，每首歌一个 <a href="/music/{id}" title="歌名 - 歌手">，
// 但真正的播放地址不在这条链接上：详情页把播放凭据藏在 window.appData 里（JSON.parse
// 的字面量），要先把 play_id 取出来，再 POST /member/common-play-url 换直链。
// 少了这一步只会拿到「解析播放链接失败」。
package sources

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"regexp"
	"strings"
)

const gequbaoBase = "https://www.gequbao.com"

type gequbaoSource struct{}

func init() { Register(gequbaoSource{}) }

func (gequbaoSource) Name() string { return "gequbao" }

var (
	// 搜索行：同一首歌有「标题链接」和「播放&下载」两个 href，后面按 id 去重。
	gequbaoRowRe    = regexp.MustCompile(`(?s)<a href="/music/(\d+)"[^>]*?title="([^"]*)"[^>]*>(.*?)</a>`)
	gequbaoNameRe   = regexp.MustCompile(`(?s)<span class="text-primary[^"]*">\s*(.*?)\s*</span>`)
	gequbaoSingerRe = regexp.MustCompile(`(?s)<small class="text-jade[^"]*">\s*(.*?)\s*</small>`)
	// 详情页：window.appData = JSON.parse('{\u0022mp3_id\u0022:...}')
	gequbaoAppDataRe = regexp.MustCompile(`window\.appData = JSON\.parse\('([^']*)'\)`)
	gequbaoPlayIDRe  = regexp.MustCompile(`"play_id":"([^"]+)"`)
)

func (gequbaoSource) Search(ctx context.Context, keyword string, limit int) ([]Song, error) {
	if limit <= 0 {
		limit = 10
	}
	page := gequbaoBase + "/s/" + url.PathEscape(keyword)
	body, err := scrapeFetchRetry(ctx, scrapePlain, "GET", page, nil, scrapeHeaders(gequbaoBase+"/"), 3)
	if err != nil {
		// 这个站对「搜不到」的响应是 404 + 「页面找不到了」，不是空列表。
		// 区分开才不会把「没这首歌」报成「站点挂了」。
		var se *scrapeStatusError
		if errors.As(err, &se) && se.Status == http.StatusNotFound {
			return nil, fmt.Errorf("gequbao: 未搜到结果（站点对无结果返回 404）")
		}
		return nil, fmt.Errorf("gequbao: %w", err)
	}

	seen := make(map[string]bool)
	out := make([]Song, 0, limit)
	for _, m := range gequbaoRowRe.FindAllStringSubmatch(body, -1) {
		id, title, inner := m[1], m[2], m[3]
		if seen[id] {
			continue
		}
		name, singer := "", ""
		if x := gequbaoNameRe.FindStringSubmatch(inner); x != nil {
			name = scrapeText(x[1])
		}
		if x := gequbaoSingerRe.FindStringSubmatch(inner); x != nil {
			singer = scrapeText(x[1])
		}
		// 列表标题固定是「歌名 - 歌手」，正则漏掉时用它兜底。
		if name == "" && title != "" {
			name, singer = gequbaoTitle(title, singer)
		}
		if id == "" || name == "" {
			continue
		}
		seen[id] = true
		out = append(out, Song{
			Source: "gequbao",
			ID:     id,
			Name:   name,
			Singer: singer,
			Extra: map[string]string{
				"page":     gequbaoBase + "/music/" + id,
				"music_id": id,
			},
		})
		if len(out) >= limit {
			break
		}
	}
	if len(out) == 0 {
		return nil, fmt.Errorf("gequbao: 结构与预期不符（页面可能改版）")
	}
	return out, nil
}

// gequbaoTitle 拆「歌名 - 歌手」；已从正则拿到歌手时不覆盖。
func gequbaoTitle(title, singer string) (name, artist string) {
	parts := strings.SplitN(title, " - ", 2)
	name = scrapeText(parts[0])
	if singer == "" && len(parts) == 2 {
		artist = scrapeText(parts[1])
	} else {
		artist = singer
	}
	return name, artist
}

func (gequbaoSource) Resolve(ctx context.Context, s Song) (string, error) {
	if s.ID == "" {
		return "", fmt.Errorf("%w: gequbao 候选缺少 music id", ErrNoURL)
	}
	c := scrapeClient()
	page := gequbaoBase + "/music/" + url.PathEscape(s.ID)
	body, err := scrapeFetch(ctx, c, "GET", page, nil, scrapeHeaders(gequbaoBase+"/"))
	if err != nil {
		return "", fmt.Errorf("gequbao: 详情页 %w", err)
	}

	m := gequbaoAppDataRe.FindStringSubmatch(body)
	if m == nil {
		return "", fmt.Errorf("gequbao: 详情页结构与预期不符（页面可能改版）")
	}
	// appData 是塞在 JS 单引号字符串里的 JSON：\u0022 是引号，\\u 是 unicode 转义。
	lit := strings.ReplaceAll(m[1], `\u0022`, `"`)
	lit = strings.ReplaceAll(lit, `\\u`, `\u`)
	pm := gequbaoPlayIDRe.FindStringSubmatch(lit)
	if pm == nil {
		return "", fmt.Errorf("gequbao: 未取到 play_id（页面可能改版）")
	}
	playID := strings.ReplaceAll(pm[1], `\/`, "/")

	form := url.Values{}
	form.Set("id", playID)
	form.Set("purpose", "play")
	resp, err := scrapeFetch(ctx, c, "POST", gequbaoBase+"/member/common-play-url", form,
		scrapeXHRHeaders(page, gequbaoBase))
	if err != nil {
		return "", fmt.Errorf("gequbao: 播放接口 %w", err)
	}
	var payload struct {
		Code int    `json:"code"`
		Msg  string `json:"msg"`
		Data struct {
			URL string `json:"url"`
		} `json:"data"`
	}
	if err := json.Unmarshal([]byte(resp), &payload); err != nil {
		return "", fmt.Errorf("gequbao: 播放接口返回非 JSON（页面可能改版）: %s", scrapeSnippet(resp))
	}
	// code 0 是失败（上游用 1 表示成功），拿不到 url 时把站点原话带出去。
	if link := strings.TrimSpace(payload.Data.URL); strings.HasPrefix(link, "http") {
		return link, nil
	}
	return "", fmt.Errorf("%w: gequbao: %s", ErrNoURL, strings.TrimSpace(payload.Msg))
}
