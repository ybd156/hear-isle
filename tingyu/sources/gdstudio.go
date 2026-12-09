// 对应上游 musicdl/modules/common/gdstudio.py（GDStudioMusicClient）。
//
// 它是「网关型」源：一次接入就覆盖 netease / tencent / kuwo / joox / tidal / qobuz /
// apple / bilibili / ytmusic 等，取链逻辑集中在服务端，客户端只按 root 源转发。
// 因此本文件与其它源不同：Search 会并发打 N 次 api.php（每个 root 一次），
// Resolve 必须知道 root 源，root 存在 Song.Extra["root"] 里。
package sources

import (
	"context"
	"crypto/md5"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"sync"
	"time"
)

const (
	gdHost    = "music.gdstudio.xyz"
	gdVersion = "2026.09.25"
	gdAPI     = "https://music.gdstudio.xyz/api.php"
	gdTimeURL = "https://music.gdstudio.xyz/time"
	// gdProxy 是上游提供的直链中转：源站直链 403 时套一层往往能过。
	gdProxy = "https://music-proxy.gdstudio.org/"
)

// gdRoots 是默认参与搜索的 root 源。只放华语主流四个：
// tidal/qobuz/apple 需要境外网络，bilibili 结果多为翻唱，放进默认集会明显拖慢并稀释结果。
var gdRoots = []string{"netease", "kuwo", "tencent", "joox"}

// gdQualities 是取链尝试的码率序列，999 表示源站最高。
var gdQualities = []int{999, 320, 128}

// gdClient 单独计时：这个域名在部分网络下整段不通（实测直连与本地代理都超时），
// 用默认 client 会把调用方的 ctx 余额一次性耗光，让「多源并发搜索」退化成串行等待。
var gdClient = &http.Client{
	Timeout: 8 * time.Second,
	Transport: &http.Transport{
		Proxy:                 http.ProxyFromEnvironment,
		DialContext:           (&net.Dialer{Timeout: 4 * time.Second}).DialContext,
		TLSHandshakeTimeout:   4 * time.Second,
		ResponseHeaderTimeout: 6 * time.Second,
		MaxIdleConnsPerHost:   4,
		IdleConnTimeout:       60 * time.Second,
	},
}

// gdDown 记录「主机不可达」并冷却一段时间：四个 root 打的是同一台主机，
// 一次不通就没有必要再问三遍；冷却期过后再试，避免网络恢复后永久沉默。
var gdDown struct {
	mu    sync.Mutex
	until time.Time
	last  string
}

// gdNetErr 标记「根本没连上」（区别于「连上了但 4xx/5xx」）。
type gdNetErr struct{ err error }

func (e gdNetErr) Error() string { return e.err.Error() }
func (e gdNetErr) Unwrap() error { return e.err }

func gdMarkDown(err error) {
	gdDown.mu.Lock()
	gdDown.until = time.Now().Add(90 * time.Second)
	gdDown.last = err.Error()
	gdDown.mu.Unlock()
}

// gdUnreachable 返回冷却期内缓存的失败原因；未冷却或从未失败则返回空串。
func gdUnreachable() string {
	gdDown.mu.Lock()
	defer gdDown.mu.Unlock()
	if time.Now().Before(gdDown.until) {
		return gdDown.last
	}
	return ""
}

type gdstudioSource struct{}

func init() { Register(gdstudioSource{}) }

func (gdstudioSource) Name() string { return "gdstudio" }

// ---- 时间与签名 ----
//
// 服务端用「服务器时间的前 9 位」参与签名，所以必须先把 /time 拿回来；
// 局域网里这个请求很便宜，但仍缓存 5 分钟，避免每个 root 都打一次。

var gdClock struct {
	mu  sync.Mutex
	ts  string
	got time.Time
}

func gdServerTime(ctx context.Context) string {
	gdClock.mu.Lock()
	defer gdClock.mu.Unlock()
	if gdClock.ts != "" && time.Since(gdClock.got) < 5*time.Minute {
		return gdClock.ts
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, gdTimeURL, nil)
	if err == nil {
		req.Header.Set("User-Agent", ua)
		if resp, e := gdClient.Do(req); e == nil {
			body, _ := io.ReadAll(io.LimitReader(resp.Body, 4096))
			resp.Body.Close()
			if ts := strings.TrimSpace(string(body)); len(ts) >= 9 {
				if _, e := strconv.ParseInt(ts, 10, 64); e == nil {
					gdClock.ts, gdClock.got = ts, time.Now()
					return ts
				}
			}
		}
	}
	// 拿不到就用本机时间兜底：只要误差在分钟级，前 9 位仍然一致。
	ts := strconv.FormatInt(time.Now().Unix(), 10)
	gdClock.ts, gdClock.got = ts, time.Now()
	return ts
}

// jsEncodeURIComponent 等价于上游的 jsencodeuricomponent：
// 除了 A-Za-z0-9-_.~ 全部转 %XX，空格转 %20（不是 +）。
// Go 的 url.QueryEscape 只差「空格写成 +」这一点，替换掉即可。
func jsEncodeURIComponent(s string) string {
	return strings.ReplaceAll(url.QueryEscape(s), "+", "%20")
}

// gdSign = md5("<时间前9位>|<host>|<版本补齐两位>|<payload>") 的后 8 位大写。
func gdSign(ctx context.Context, payload string) string {
	ts := gdServerTime(ctx)
	if len(ts) > 9 {
		ts = ts[:9]
	}
	sum := md5.Sum([]byte(ts + "|" + gdHost + "|" + gdNormVersion(gdVersion) + "|" + payload))
	return strings.ToUpper(hex.EncodeToString(sum[:])[24:])
}

// gdNormVersion 把 "2026.9.25" 补成 "2026.09.25"。
func gdNormVersion(v string) string {
	parts := strings.Split(v, ".")
	for i, p := range parts {
		if len(p) == 1 {
			parts[i] = "0" + p
		}
	}
	return strings.Join(parts, ".")
}

// ---- 请求 ----

func gdGet(ctx context.Context, q url.Values, out any) error {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, gdAPI+"?"+q.Encode(), nil)
	if err != nil {
		return err
	}
	req.Header.Set("User-Agent", ua)
	req.Header.Set("Referer", "https://"+gdHost+"/")
	req.Header.Set("Origin", "https://"+gdHost)
	req.Header.Set("Accept", "application/json, text/javascript, */*; q=0.01")
	req.Header.Set("X-Requested-With", "XMLHttpRequest")
	resp, err := gdClient.Do(req)
	if err != nil {
		return gdNetErr{err}
	}
	defer resp.Body.Close()
	body, _ := io.ReadAll(io.LimitReader(resp.Body, 4<<20))
	if resp.StatusCode != http.StatusOK {
		return fmt.Errorf("gdstudio %d: %s", resp.StatusCode, strings.TrimSpace(string(body))[:min(120, len(body))])
	}
	if err := json.Unmarshal(body, out); err != nil {
		return fmt.Errorf("gdstudio parse: %w (%s)", err, strings.TrimSpace(string(body))[:min(120, len(body))])
	}
	return nil
}

// gdResult 是 api.php?types=search 的单项。
type gdResult struct {
	ID       string   `json:"id"`
	URLID    string   `json:"url_id"`
	Source   string   `json:"source"`
	Name     string   `json:"name"`
	Artist   []string `json:"artist"`
	Album    string   `json:"album"`
	PicID    string   `json:"pic_id"`
	LyricID  string   `json:"lyric_id"`
	Duration float64  `json:"-"`
}

// gdURL 是 api.php?types=url 的响应。
type gdURL struct {
	URL  string `json:"url"`
	Size any    `json:"size"`
	BR   any    `json:"br"`
}

func (gdstudioSource) Search(ctx context.Context, keyword string, limit int) ([]Song, error) {
	if limit <= 0 {
		limit = 10
	}
	if why := gdUnreachable(); why != "" {
		return nil, fmt.Errorf("gdstudio: %s 当前不可达，跳过（%s）", gdHost, why)
	}
	per := limit // 每个 root 各取 limit 条，调用方统一排序后再截断
	var (
		wg     sync.WaitGroup
		mu     sync.Mutex
		out    []Song
		errs   []string
		netErr error // 任一 root 连不上就足够判定整台主机不可达
	)
	for _, root := range gdRoots {
		wg.Add(1)
		go func(root string) {
			defer wg.Done()
			defer recoverG("gdstudio-search:" + root)
			// 单 root 限 6s：签名要先用 /time 拿服务器时间，再发一次搜索，两跳够用了。
			cctx, cancel := context.WithTimeout(ctx, 6*time.Second)
			defer cancel()
			q := url.Values{}
			q.Set("types", "search")
			q.Set("count", strconv.Itoa(per))
			q.Set("pages", "1")
			q.Set("name", keyword)
			q.Set("source", root)
			q.Set("s", gdSign(cctx, jsEncodeURIComponent(keyword)))
			var rows []gdResult
			if err := gdGet(cctx, q, &rows); err != nil {
				mu.Lock()
				errs = append(errs, root+": "+err.Error())
				var ne gdNetErr
				if netErr == nil && errors.As(err, &ne) {
					netErr = err
				}
				mu.Unlock()
				return
			}
			got := make([]Song, 0, len(rows))
			for _, r := range rows {
				if r.Name == "" || r.URLID == "" {
					continue
				}
				rootSrc := r.Source
				if rootSrc == "" {
					rootSrc = root
				}
				got = append(got, Song{
					Source: "gdstudio",
					ID:     r.URLID,
					Name:   clean(r.Name),
					Singer: clean(strings.Join(r.Artist, ", ")),
					Album:  clean(r.Album),
					Extra: map[string]string{
						"root":     rootSrc,
						"id":       r.ID,
						"pic_id":   r.PicID,
						"lyric_id": r.LyricID,
					},
				})
			}
			mu.Lock()
			out = append(out, got...)
			mu.Unlock()
		}(root)
	}
	wg.Wait()
	if netErr != nil {
		gdMarkDown(netErr) // 让接下来的几次搜索直接快速失败
	}
	if len(out) == 0 && len(errs) > 0 {
		return nil, fmt.Errorf("gdstudio: %s", strings.Join(errs, "; "))
	}
	return out, nil
}

func (gdstudioSource) Resolve(ctx context.Context, s Song) (string, error) {
	// s.ID 是 api.php 的 url_id；root 源必须由 Search 带过来，否则服务端不知道去哪取。
	root := ""
	if s.Extra != nil {
		root = s.Extra["root"]
	}
	rootID := s.ID
	if root == "" || rootID == "" {
		return "", fmt.Errorf("%w: gdstudio 候选缺少 root 源", ErrNoURL)
	}
	if why := gdUnreachable(); why != "" {
		return "", fmt.Errorf("%w: gdstudio 主机不可达（%s）", ErrNoURL, why)
	}
	var lastErr error
	for _, br := range gdQualities {
		q := url.Values{}
		q.Set("types", "url")
		q.Set("id", rootID)
		q.Set("source", root)
		q.Set("br", strconv.Itoa(br))
		q.Set("s", gdSign(ctx, jsEncodeURIComponent(rootID)))
		var r gdURL
		if err := gdGet(ctx, q, &r); err != nil {
			lastErr = err
			var ne gdNetErr
			if errors.As(err, &ne) {
				gdMarkDown(err)
				break // 同一台主机，换码率也没用
			}
			continue
		}
		if r.URL == "" {
			continue
		}
		if v := str(r.BR); v == "-1" {
			continue // 服务端明确表示该码率不可用
		}
		link := r.URL
		if !strings.HasPrefix(link, "http") {
			link = "https://" + gdHost + "/" + strings.TrimPrefix(link, "/")
		}
		return link, nil
	}
	if lastErr != nil {
		return "", fmt.Errorf("%w: gdstudio %s/%s: %v", ErrNoURL, root, rootID, lastErr)
	}
	return "", fmt.Errorf("%w: gdstudio %s/%s", ErrNoURL, root, rootID)
}
