// 对应上游 musicdl/modules/thirdpartysites/twot58.py（Twot58MusicClient）。
//
// 这个站有「安全人机验证」中间页：直接 GET /so/{kw}.html 只会拿到一段带 csrf_token
// 的表单页，必须把 token 连同 human_check=on POST 回同一个 URL，而**POST 的响应体
// 就是搜索结果**（验证通过后服务端不再回验证页，但会话没被记住，再 GET 一次仍回验证页）。
// 所以这里不能像别的站那样「GET 一次再解析」，必须直接消费 POST 的响应。
//
// 直链不走详情页：/plug/down.php 会用 302 把浏览器甩到真实音频地址，
// 取 Location 即可，不必下载整首歌。
package sources

import (
	"context"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"regexp"
	"strings"
	"time"
)

const twot58Base = "https://www.2t58.com"

type twot58Source struct{}

func init() { Register(twot58Source{}) }

func (twot58Source) Name() string { return "twot58" }

var (
	// 结果行：<div class="name"><a href="/song/ZG1reGNk.html" ...>歌手 - 歌名</a>
	// 用 [?:" ] 兼容属性顺序被改版重排（站方改版时最常见的就是换属性顺序）。
	twot58NameRe = regexp.MustCompile(`(?s)<div class="name">\s*<a href="/song/([^"]+?)\.html"[^>]*>(.*?)</a>`)
	// 验证页的 csrf_token（可能带隐藏 input 的 name 属性顺序变化）。
	twot58CSRFRe = regexp.MustCompile(`name="csrf_token"\s+value="([^"]+)"`)
)

func (twot58Source) searchPageURL(keyword string, page int) string {
	if page <= 1 {
		return twot58Base + "/so/" + url.PathEscape(keyword) + ".html"
	}
	return fmt.Sprintf("%s/so/%s/%d.html", twot58Base, url.PathEscape(keyword), page)
}

// fetchSearch 消掉人机验证页，返回真正的结果 HTML。
func twot58FetchSearch(ctx context.Context, c *http.Client, keyword string) (string, error) {
	page := twot58Source{}.searchPageURL(keyword, 1)
	body, err := scrapeFetchRetry(ctx, c, "GET", page, nil, scrapeHeaders(twot58Base+"/"), 2)
	if err != nil {
		return "", err
	}
	// 站点对 UA 缺失/被判定为爬虫时返回一段纯文本而不是 403，直接解析只会得到空结果。
	if strings.Contains(body, "禁止爬虫") || strings.Contains(body, "访问被拒绝") {
		return "", fmt.Errorf("站点拒绝访问（%s）", scrapeSnippet(body))
	}
	if !twot58IsVerify(body) {
		return body, nil
	}
	m := twot58CSRFRe.FindStringSubmatch(body)
	if m == nil {
		return "", fmt.Errorf("twot58: 人机验证页缺少 csrf_token（页面可能改版）")
	}
	form := url.Values{}
	form.Set("csrf_token", m[1])
	form.Set("human_check", "on")
	hdr := scrapeHeaders(page)
	hdr["Origin"] = twot58Base
	posted, err := scrapeFetch(ctx, c, "POST", page, form, hdr)
	if err != nil {
		return "", err
	}
	if twot58IsVerify(posted) {
		return "", fmt.Errorf("twot58: 人机验证未通过（IP 或频率被拦）")
	}
	return posted, nil
}

func twot58IsVerify(body string) bool {
	return strings.Contains(body, "安全人机验证") && strings.Contains(body, `name="csrf_token"`) &&
		strings.Contains(body, `name="human_check"`)
}

func (twot58Source) Search(ctx context.Context, keyword string, limit int) ([]Song, error) {
	if limit <= 0 {
		limit = 10
	}
	c := scrapeClient()
	body, err := twot58FetchSearch(ctx, c, keyword)
	if err != nil {
		return nil, fmt.Errorf("twot58: %w", err)
	}

	seen := make(map[string]bool)
	out := make([]Song, 0, limit)
	for _, m := range twot58NameRe.FindAllStringSubmatch(body, -1) {
		id, title := m[1], scrapeText(m[2])
		if id == "" || title == "" || seen[id] {
			continue
		}
		seen[id] = true
		name, singer := twot58SplitTitle(title)
		out = append(out, Song{
			Source: "twot58",
			ID:     id,
			Name:   name,
			Singer: singer,
			Extra: map[string]string{
				"page":     twot58Base + "/song/" + id + ".html",
				"music_id": id,
			},
		})
		if len(out) >= limit {
			break
		}
	}
	if len(out) == 0 {
		// 有结果容器却没解析出行 = 真没歌；容器都没有 = 改版。两者不能混。
		if strings.Contains(body, "play_list") {
			return nil, fmt.Errorf("twot58: 未搜到结果（页面结构正常，确无匹配）")
		}
		return nil, fmt.Errorf("twot58: 结构与预期不符（页面可能改版）")
	}
	return out, nil
}

// twot58SplitTitle 列表标题固定是「歌手 - 歌名」，和别的站顺序相反。
func twot58SplitTitle(title string) (name, singer string) {
	parts := strings.SplitN(title, " - ", 2)
	if len(parts) == 2 {
		return scrapeText(parts[1]), scrapeText(parts[0])
	}
	return title, ""
}

// errTwot58Quota 是站点对匿名下载的配额限制：同一 IP 每日可下载次数用完后，
// down.php 会回一段 alert 脚本而不是 302。它不是代码问题，重试没有意义，
// 单独成一个可识别的错误，免得被当成「解析失败」反复重试消耗额度。
var errTwot58Quota = errors.New("twot58: 站点提示「您的下载次数已用完」，本机 IP 当日下载配额耗尽")

// twot58Qualities 优先无损，拿不到再退 320k。
var twot58Qualities = []string{"flac", "wav", "320"}

func (twot58Source) Resolve(ctx context.Context, s Song) (string, error) {
	if s.ID == "" {
		return "", fmt.Errorf("%w: twot58 候选缺少 song id", ErrNoURL)
	}
	c := scrapeClient()
	page := twot58Base + "/song/" + url.PathEscape(s.ID) + ".html"
	// 先走一遍详情页：down.php 认 PHPSESSID，冷启动直接请求会拿到 200 + 空 JSON
	// （看起来像「无资源」，其实只是没会话）。顺手也能确认这页还在。
	warmCtx, cancel := context.WithTimeout(ctx, 6*time.Second)
	_, err := scrapeFetch(warmCtx, c, "GET", page, nil, scrapeHeaders(twot58Base+"/"))
	cancel()
	if err != nil {
		return "", fmt.Errorf("twot58: 详情页 %w", err)
	}

	var lastErr error
	for _, q := range twot58Qualities {
		// 站点对连续下载请求会限流（回 200 空 JSON 或拖到几秒才响应），
		// 所以每个音质只试一次、单请求 5s 封顶，宁可快速失败也不要吃满上层超时。
		if dl, ok := ctx.Deadline(); ok && time.Until(dl) < 6*time.Second {
			lastErr = fmt.Errorf("剩余时间不足，未尝试 k=%s", q)
			break
		}
		loc, status, err := twot58Probe(ctx, c, s.ID, q, page)
		if errors.Is(err, errTwot58Quota) {
			return "", fmt.Errorf("%w: %v", ErrNoURL, err)
		}
		if err != nil {
			lastErr = err
			continue
		}
		if loc != "" && strings.HasPrefix(loc, "http") {
			return loc, nil
		}
		lastErr = fmt.Errorf("k=%s 未返回跳转（HTTP %d，可能该音质无资源或被限流）", q, status)
	}
	if lastErr == nil {
		lastErr = fmt.Errorf("所有音质均无直链")
	}
	return "", fmt.Errorf("%w: twot58: %v", ErrNoURL, lastErr)
}

// twot58Probe 探一次 down.php 的 302。必须关掉自动跟随，否则只会拿到音频流本身；
// 同时要复用搜索阶段的 cookie jar，否则会被当成新会话拒绝。
func twot58Probe(ctx context.Context, base *http.Client, id, quality, referer string) (string, int, error) {
	link := fmt.Sprintf("%s/plug/down.php?ac=music&id=%s&k=%s",
		twot58Base, url.QueryEscape(id), quality)
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, link, nil)
	if err != nil {
		return "", 0, err
	}
	for k, v := range scrapeHeaders(referer) {
		req.Header.Set(k, v)
	}
	c := &http.Client{
		// 单请求 5s 封顶：健康的 302 都在 1s 内回来，慢的都是被限流，
		// 等下去只会把上层的单源超时吃光。
		Timeout: 5 * time.Second,
		Jar:     base.Jar,
		CheckRedirect: func(*http.Request, []*http.Request) error {
			return http.ErrUseLastResponse
		},
	}
	resp, err := c.Do(req)
	if err != nil {
		return "", 0, err
	}
	defer resp.Body.Close()
	// 只看头，不读音频流；200 的 JSON 正文也很短，读一下便于报错定位。
	if resp.Header.Get("Location") != "" {
		return resp.Header.Get("Location"), resp.StatusCode, nil
	}
	body, _ := io.ReadAll(io.LimitReader(resp.Body, 512))
	if strings.Contains(string(body), "下载次数已用完") {
		return "", resp.StatusCode, errTwot58Quota
	}
	if len(strings.TrimSpace(string(body))) > 0 {
		return "", resp.StatusCode, fmt.Errorf("k=%s HTTP %d 无跳转: %s", quality, resp.StatusCode, scrapeSnippet(string(body)))
	}
	return "", resp.StatusCode, nil
}
