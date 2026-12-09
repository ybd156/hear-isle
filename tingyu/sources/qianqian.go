// 对应上游 musicdl/modules/sources/qianqian.py（QianqianMusicClient，即「千千音乐」/太合音乐）。
//
// 它的接口全部要签名：参数按 key 排序拼成 k=v&... 后接固定 secret 再 md5，
// 并把 timestamp 一起带上。签名错会直接返回空结果，且不报错，所以要留意「0 条」这种表现。
package sources

import (
	"context"
	"crypto/md5"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"time"
)

const (
	qq90AppID  = "16073360"
	qq90Secret = "0b50b02fd0d73a9c4c8c3a781c30845f"
	qq90Search = "https://music.91q.com/v1/search"
	qq90Link   = "https://music.91q.com/v1/song/tracklink"
)

// 千千音的码率档位，从高到低。
var qq90Rates = []string{"3000", "320", "128"}

type qianqianSource struct{}

func init() { Register(qianqianSource{}) }

func (qianqianSource) Name() string { return "qianqian" }

// qq90Sign 给参数补 timestamp 与 sign（作用于传入的 map，调用方随后 urlencode）。
func qq90Sign(params map[string]string) {
	params["timestamp"] = strconv.FormatInt(time.Now().Unix(), 10)
	keys := make([]string, 0, len(params))
	for k := range params {
		keys = append(keys, k)
	}
	// 参数名固定且很少，插入排序足够，避免为一次签名引入 sort 依赖
	for i := 1; i < len(keys); i++ {
		for j := i; j > 0 && keys[j] < keys[j-1]; j-- {
			keys[j], keys[j-1] = keys[j-1], keys[j]
		}
	}
	var sb strings.Builder
	for _, k := range keys {
		if k == "sign" {
			continue
		}
		sb.WriteString(k)
		sb.WriteString("=")
		sb.WriteString(params[k])
		sb.WriteString("&")
	}
	raw := strings.TrimSuffix(sb.String(), "&") + qq90Secret
	sum := md5.Sum([]byte(raw))
	params["sign"] = hex.EncodeToString(sum[:])
}

func qq90Get(ctx context.Context, base string, params map[string]string, out any) error {
	q := url.Values{}
	for k, v := range params {
		q.Set(k, v)
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, base+"?"+q.Encode(), nil)
	if err != nil {
		return err
	}
	req.Header.Set("User-Agent", ua)
	req.Header.Set("Referer", "https://music.91q.com/player")
	req.Header.Set("Origin", "https://music.91q.com")
	req.Header.Set("from", "web")
	req.Header.Set("Accept", "*/*")
	resp, err := hc.Do(req)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	body, _ := io.ReadAll(io.LimitReader(resp.Body, 4<<20))
	if err := json.Unmarshal(body, out); err != nil {
		return fmt.Errorf("qianqian parse: %w (%s)", err, strings.TrimSpace(string(body))[:min(120, len(body))])
	}
	return nil
}

type qq90Track struct {
	TSID       string  `json:"TSID"`
	Title      string  `json:"title"`
	AlbumTitle string  `json:"albumTitle"`
	Pic        string  `json:"pic"`
	Lyric      string  `json:"lyric"`
	Duration   float64 `json:"duration"`
	Artist     []struct {
		Name string `json:"name"`
	} `json:"artist"`
}

func (qianqianSource) Search(ctx context.Context, keyword string, limit int) ([]Song, error) {
	if limit <= 0 {
		limit = 10
	}
	// 多要几倍再本地重排：千千的排序是「模糊相关度」，实测搜「弱水三千」前三条是
	// 软弱 / 示弱 / 等你三千年，真正同名的会掉到后面。只取 limit 条等于把正确答案丢掉。
	want := limit * 3
	if want < 20 {
		want = 20
	}
	if want > 50 {
		want = 50
	}
	params := map[string]string{
		"word":     keyword,
		"type":     "1",
		"pageNo":   "1",
		"pageSize": strconv.Itoa(want),
		"appid":    qq90AppID,
	}
	qq90Sign(params)
	var payload struct {
		Data struct {
			TypeTrack []qq90Track `json:"typeTrack"`
		} `json:"data"`
	}
	if err := qq90Get(ctx, qq90Search, params, &payload); err != nil {
		return nil, err
	}
	out := make([]Song, 0, len(payload.Data.TypeTrack))
	for _, t := range payload.Data.TypeTrack {
		name := clean(t.Title)
		if t.TSID == "" || name == "" {
			continue
		}
		var singers []string
		for _, a := range t.Artist {
			if a.Name != "" {
				singers = append(singers, a.Name)
			}
		}
		out = append(out, Song{
			Source:   "qianqian",
			ID:       t.TSID,
			Name:     name,
			Singer:   clean(strings.Join(singers, ", ")),
			Album:    clean(t.AlbumTitle),
			Duration: int(t.Duration),
			Cover:    clean(t.Pic),
			Extra:    map[string]string{"lyric": clean(t.Lyric)},
		})
	}
	Sort(out, keyword) // 公共排序：同名/前缀/包含优先，同分保留服务端原序
	if len(out) > limit {
		out = out[:limit]
	}
	return out, nil
}

func (qianqianSource) Resolve(ctx context.Context, s Song) (string, error) {
	if s.ID == "" {
		return "", fmt.Errorf("%w: qianqian 候选缺少 TSID", ErrNoURL)
	}
	var lastErr error
	for _, rate := range qq90Rates {
		params := map[string]string{
			"TSID":  s.ID,
			"appid": qq90AppID,
			"rate":  rate,
		}
		qq90Sign(params)
		var payload struct {
			Data struct {
				Path           string `json:"path"`
				TrailAudioInfo struct {
					Path string `json:"path"`
				} `json:"trail_audio_info"`
			} `json:"data"`
		}
		if err := qq90Get(ctx, qq90Link, params, &payload); err != nil {
			lastErr = err
			continue
		}
		link := strings.TrimSpace(payload.Data.Path)
		if link == "" {
			link = strings.TrimSpace(payload.Data.TrailAudioInfo.Path)
		}
		if strings.HasPrefix(link, "http") {
			return link, nil
		}
	}
	if lastErr != nil {
		return "", fmt.Errorf("%w: qianqian %s: %v", ErrNoURL, s.ID, lastErr)
	}
	return "", fmt.Errorf("%w: qianqian %s", ErrNoURL, s.ID)
}
