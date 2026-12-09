// 酷我（上游：musicdl/sources/kuwo.py · KuwoMusicClient）
//
// 对应关系：
//
//	Search   ← 上游 search()：先走老接口 search.kuwo.cn/r.s（伪 JSON，快），
//	           失败再走 www/api/www/search/searchMusicBykeyWord（真 JSON，需要 kw_token cookie）
//	Resolve  ← 上游 download()：anti.s?type=convert_url&rid=MUSIC_<rid>
//
// 上游改动时只需要动本文件的三个地方：老接口字段名、www 接口字段名、anti.s 参数。
package sources

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"math"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"time"
)

const (
	kuwoSearchOld = "http://search.kuwo.cn/r.s"
	kuwoSearchWww = "https://www.kuwo.cn/api/www/search/searchMusicBykeyWord"
	kuwoAnti      = "http://antiserver.kuwo.cn/anti.s"
	kuwoCoverBase = "http://img3.kuwo.cn/star/albumcover/"
)

type kuwoSource struct{}

func init() { Register(kuwoSource{}) }

func (kuwoSource) Name() string { return "kuwo" }

func (kuwoSource) Search(ctx context.Context, keyword string, limit int) ([]Song, error) {
	kw := strings.Join(strings.Fields(keyword), "") // 酷我多词会走慢速模糊匹配
	if kw == "" {
		return nil, nil
	}
	if limit <= 0 || limit > 50 {
		limit = 20
	}
	if songs, err := kuwoSearchOldAPI(ctx, kw, limit); err == nil && len(songs) > 0 {
		return songs, nil
	}
	return kuwoSearchWwwAPI(ctx, kw, limit)
}

func (kuwoSource) Resolve(ctx context.Context, s Song) (string, error) {
	rid := strings.TrimPrefix(strings.TrimSpace(s.ID), "MUSIC_")
	if rid == "" {
		return "", ErrNoURL
	}
	q := url.Values{}
	q.Set("type", "convert_url")
	q.Set("format", "mp3")
	q.Set("response", "url")
	q.Set("rid", "MUSIC_"+rid)
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, kuwoAnti+"?"+q.Encode(), nil)
	if err != nil {
		return "", err
	}
	req.Header.Set("User-Agent", ua)
	req.Header.Set("Referer", "http://www.kuwo.cn/")
	resp, err := hc.Do(req)
	if err != nil {
		return "", err
	}
	defer resp.Body.Close()
	body, _ := io.ReadAll(io.LimitReader(resp.Body, 8<<10))
	link := strings.TrimSpace(string(body))
	if strings.HasPrefix(link, "http") {
		return link, nil
	}
	return "", ErrNoURL
}

// ---- 老接口（伪 JSON）----

func kuwoSearchOldAPI(ctx context.Context, keyword string, limit int) ([]Song, error) {
	q := url.Values{}
	q.Set("all", keyword)
	q.Set("ft", "music")
	q.Set("itemset", "web_2013")
	q.Set("client", "kt")
	q.Set("pn", "0")
	q.Set("rn", strconv.Itoa(limit))
	q.Set("rformat", "json")
	q.Set("encoding", "utf8")
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, kuwoSearchOld+"?"+q.Encode(), nil)
	if err != nil {
		return nil, err
	}
	req.Header.Set("User-Agent", ua)
	resp, err := hc.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	if resp.StatusCode != 200 {
		return nil, fmt.Errorf("kuwo old search http %d", resp.StatusCode)
	}
	body, err := io.ReadAll(io.LimitReader(resp.Body, 2<<20))
	if err != nil {
		return nil, err
	}
	var payload map[string]any
	if err := json.Unmarshal([]byte(pseudoToJSON(string(body))), &payload); err != nil {
		return nil, fmt.Errorf("kuwo old search parse: %w", err)
	}
	list, _ := payload["abslist"].([]any)
	out := make([]Song, 0, len(list))
	for _, it := range list {
		m, ok := it.(map[string]any)
		if !ok {
			continue
		}
		rid := str(kuwoField(m, "MUSICRID", "DC_TARGETID", "MKVRID"))
		rid = strings.TrimPrefix(rid, "MUSIC_")
		name := clean(str(kuwoField(m, "SONGNAME", "NAME")))
		if rid == "" || name == "" {
			continue
		}
		out = append(out, Song{
			Source:   "kuwo",
			ID:       rid,
			Name:     name,
			Singer:   clean(str(kuwoField(m, "ARTIST"))),
			Album:    clean(str(kuwoField(m, "ALBUM", "ALBUMNAME"))),
			Duration: atoi(str(kuwoField(m, "DURATION"))),
			Cover:    kuwoCover(m),
			Extra:    kuwoExtra(m),
		})
	}
	return out, nil
}

func kuwoCover(m map[string]any) string {
	for _, key := range []string{"albumpic", "pic", "web_albumpic_short"} {
		v := str(m[key])
		if v == "" {
			continue
		}
		if strings.HasPrefix(v, "http") {
			return v
		}
		if key == "web_albumpic_short" {
			return kuwoCoverBase + strings.TrimPrefix(v, "/")
		}
	}
	return ""
}

// kuwoField 兼容大小写/多别名：老接口有的返回 ALBUM，有的返回 album。
func kuwoField(m map[string]any, keys ...string) any {
	for _, k := range keys {
		if v, ok := m[k]; ok {
			return v
		}
		if v, ok := m[strings.ToLower(k)]; ok {
			return v
		}
	}
	return nil
}

// ---- www 接口（真 JSON，需要 kw_token cookie + csrf 头）----

func kuwoSearchWwwAPI(ctx context.Context, keyword string, limit int) ([]Song, error) {
	// 先取一次首页拿 kw_token；没有它接口直接回 "The request is illegal!"
	var token string
	if req, err := http.NewRequestWithContext(ctx, http.MethodGet, "http://www.kuwo.cn/", nil); err == nil {
		req.Header.Set("User-Agent", ua)
		if resp, err := hc.Do(req); err == nil {
			for _, c := range resp.Cookies() {
				if c.Name == "kw_token" {
					token = c.Value
				}
			}
			resp.Body.Close()
		}
	}
	q := url.Values{}
	q.Set("key", keyword)
	q.Set("pn", "1")
	q.Set("rn", strconv.Itoa(limit))
	q.Set("httpsStatus", "1")
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, kuwoSearchWww+"?"+q.Encode(), nil)
	if err != nil {
		return nil, err
	}
	req.Header.Set("User-Agent", ua)
	req.Header.Set("csrf", token)
	req.Header.Set("Referer", "http://www.kuwo.cn/")
	req.Header.Set("Accept", "application/json, text/plain, */*")
	resp, err := hc.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	body, _ := io.ReadAll(io.LimitReader(resp.Body, 2<<20))
	var payload struct {
		Success bool `json:"success"`
		Data    struct {
			List []map[string]any `json:"list"`
		} `json:"data"`
	}
	if err := json.Unmarshal(body, &payload); err != nil {
		return nil, fmt.Errorf("kuwo www parse: %w", err)
	}
	if !payload.Success && len(payload.Data.List) == 0 {
		return nil, fmt.Errorf("kuwo www: %s", strings.TrimSpace(string(body))[:min(160, len(body))])
	}
	out := make([]Song, 0, len(payload.Data.List))
	for _, m := range payload.Data.List {
		rid := strings.TrimPrefix(str(kuwoField(m, "rid", "musicrid")), "MUSIC_")
		name := clean(str(kuwoField(m, "name", "songName")))
		if rid == "" || name == "" {
			continue
		}
		out = append(out, Song{
			Source:   "kuwo",
			ID:       rid,
			Name:     name,
			Singer:   clean(str(kuwoField(m, "artist"))),
			Album:    clean(str(kuwoField(m, "album"))),
			Duration: atoi(str(kuwoField(m, "duration"))),
			Cover:    kuwoCover(m),
			Extra:    kuwoExtra(m),
		})
	}
	return out, nil
}

// kuwoExtra 从 MINFO / N_MINFO 里取最高码率档，补出「音质 / 大小 / 后缀」。
// 字段形如：
//
//	level:h,bitrate:128,format:mp3,size:885.08Kb;level:s,bitrate:48,format:aac,size:334.81Kb
//
// 酷我搜索接口本来就不给单独的大小字段，只有这一段里能拿到，缺了列表就会一直显示「-」。
func kuwoExtra(m map[string]any) map[string]string {
	extra := map[string]string{"pay": str(kuwoField(m, "PAY"))}
	q, size, ext := kuwoQuality(m)
	if q != "" {
		extra["quality"] = q
	}
	if size > 0 {
		extra["size"] = strconv.FormatInt(size, 10)
	}
	if ext != "" {
		extra["ext"] = ext
	}
	return extra
}

func kuwoQuality(m map[string]any) (string, int64, string) {
	bestBr, bestExt := 0, ""
	var bestSize int64
	for _, key := range []string{"N_MINFO", "MINFO"} {
		for _, seg := range strings.Split(str(m[key]), ";") {
			br, size, format := 0, int64(0), ""
			for _, kv := range strings.Split(seg, ",") {
				parts := strings.SplitN(strings.TrimSpace(kv), ":", 2)
				if len(parts) != 2 {
					continue
				}
				switch strings.ToLower(strings.TrimSpace(parts[0])) {
				case "bitrate":
					br = atoi(strings.TrimSpace(parts[1]))
				case "format":
					format = strings.ToLower(strings.TrimSpace(parts[1]))
				case "size":
					size = kbSize(parts[1])
				}
			}
			switch format {
			case "mp3", "aac", "flac", "ogg", "wav", "m4a":
			default:
				continue
			}
			if br < 32 || br > 1500 {
				continue
			}
			if br > bestBr {
				bestBr, bestSize, bestExt = br, size, format
			}
		}
	}
	if bestBr == 0 {
		return "", 0, ""
	}
	// 只回档位（"320k"），容器格式单独放在 ext 里——
	// 「音质」和「格式」在列表上是两列，合在一起显示会变成「mp3 320k」。
	return strconv.Itoa(bestBr) + "k", bestSize, bestExt
}

// kbSize 解析「885.08Kb」「3.32Mb」「1.2Gb」这类带单位的体积。
func kbSize(v string) int64 {
	s := strings.TrimSpace(strings.ToLower(v))
	if s == "" {
		return 0
	}
	mult := float64(1024)
	switch {
	case strings.HasSuffix(s, "mb"):
		s, mult = strings.TrimSuffix(s, "mb"), 1024*1024
	case strings.HasSuffix(s, "gb"):
		s, mult = strings.TrimSuffix(s, "gb"), 1024*1024*1024
	case strings.HasSuffix(s, "kb"):
		s, mult = strings.TrimSuffix(s, "kb"), 1024
	case strings.HasSuffix(s, "b"):
		s, mult = strings.TrimSuffix(s, "b"), 1
	}
	f, err := strconv.ParseFloat(strings.TrimSpace(s), 64)
	if err != nil || f <= 0 {
		return 0
	}
	return int64(math.Round(f * mult))
}

// ---- 工具 ----

// pseudoToJSON 把酷我老接口的单引号伪 JSON 转成合法 JSON。
// 只做一件事：把「结构位上的单引号」换成双引号；值内部的撇号（下一个字符不是 , } ] :）
// 保持原样，避免把 "don't" 这类歌词/歌名改坏。
func pseudoToJSON(s string) string {
	var b strings.Builder
	b.Grow(len(s) + 16)
	inStr := false
	esc := false
	rs := []rune(s)
	for i := 0; i < len(rs); i++ {
		ch := rs[i]
		if inStr {
			if esc {
				esc = false
				b.WriteRune(ch)
				continue
			}
			switch ch {
			case '\\':
				esc = true
				b.WriteRune(ch)
			case '"':
				b.WriteString(`\"`)
			case '\'':
				// 结构位才当收尾引号
				next := rune(0)
				if i+1 < len(rs) {
					next = rs[i+1]
				}
				if next == ',' || next == '}' || next == ']' || next == ':' || next == 0 {
					inStr = false
					b.WriteRune('"')
				} else {
					b.WriteRune('\'')
				}
			default:
				b.WriteRune(ch)
			}
			continue
		}
		if ch == '\'' {
			inStr = true
			b.WriteRune('"')
			continue
		}
		b.WriteRune(ch)
	}
	return b.String()
}

func str(v any) string {
	switch t := v.(type) {
	case nil:
		return ""
	case string:
		return strings.TrimSpace(t)
	case float64:
		return strconv.FormatFloat(t, 'f', -1, 64)
	case bool:
		return strconv.FormatBool(t)
	default:
		return fmt.Sprint(t)
	}
}

func atoi(s string) int {
	s = strings.TrimSpace(s)
	if s == "" {
		return 0
	}
	if n, err := strconv.Atoi(s); err == nil {
		return n
	}
	if f, err := strconv.ParseFloat(s, 64); err == nil {
		return int(f)
	}
	return 0
}

func min(a, b int) int {
	if a < b {
		return a
	}
	return b
}

var _ = time.Second
