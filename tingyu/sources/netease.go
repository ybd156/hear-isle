// 网易云（上游：musicdl/sources/netease.py · NeteaseMusicClient）
//
// 对应关系：
//
//	Search   ← music.163.com/api/cloudsearch/pc（POST 表单），字段在 result.songs，封面取 al.picUrl
//	           老接口 api/search/get 只回 album.picId、不给 picUrl（封面必空），所以只当兜底
//	Resolve  ← 上游 download()：music.163.com/api/song/enhance/player/url（ids 数组，br 码率）
//
// 上游改动时只需要动本文件：接口路径、表单字段名、返回里取 code/url 的位置。
// 注意：网易云的直链经常是空（无版权 / 需要登录），空即 ErrNoURL，由调用方换源。
package sources

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"strconv"
	"strings"
)

const (
	neteaseCloudSearch = "http://music.163.com/api/cloudsearch/pc"
	neteaseSearch      = "http://music.163.com/api/search/get"
	neteaseURL         = "http://music.163.com/api/song/enhance/player/url"
)

type neteaseSource struct{}

func init() { Register(neteaseSource{}) }

func (neteaseSource) Name() string { return "netease" }

func (neteaseSource) Search(ctx context.Context, keyword string, limit int) ([]Song, error) {
	kw := strings.TrimSpace(keyword)
	if kw == "" {
		return nil, nil
	}
	if limit <= 0 || limit > 100 {
		limit = 20
	}
	// 优先 cloudsearch：它同时给标题/歌手/专辑和 al.picUrl，列表才能出封面。
	if out, err := neteaseCloud(ctx, kw, limit); err == nil && len(out) > 0 {
		return out, nil
	}
	return neteaseLegacy(ctx, kw, limit)
}

// neteaseCloud 走 cloudsearch/pc：result.songs[].al.picUrl 是封面，ar 是歌手数组，dt 是毫秒时长。
func neteaseCloud(ctx context.Context, kw string, limit int) ([]Song, error) {
	form := url.Values{}
	form.Set("s", kw)
	form.Set("type", "1")
	form.Set("limit", strconv.Itoa(limit))
	form.Set("offset", "0")
	form.Set("total", "true")
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, neteaseCloudSearch, strings.NewReader(form.Encode()))
	if err != nil {
		return nil, err
	}
	req.Header.Set("Content-Type", "application/x-www-form-urlencoded")
	req.Header.Set("User-Agent", ua)
	req.Header.Set("Referer", "https://music.163.com/")
	resp, err := hc.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	body, _ := io.ReadAll(io.LimitReader(resp.Body, 4<<20))

	var payload struct {
		Code   int `json:"code"`
		Result struct {
			Songs []struct {
				ID       int64  `json:"id"`
				Name     string `json:"name"`
				Duration int    `json:"dt"`
				Ar       []struct {
					Name string `json:"name"`
				} `json:"ar"`
				Al struct {
					Name   string `json:"name"`
					PicURL string `json:"picUrl"`
				} `json:"al"`
			} `json:"songs"`
		} `json:"result"`
	}
	if err := json.Unmarshal(body, &payload); err != nil {
		return nil, fmt.Errorf("netease cloudsearch parse: %w", err)
	}
	if payload.Code != 200 {
		return nil, fmt.Errorf("netease cloudsearch code %d", payload.Code)
	}
	out := make([]Song, 0, len(payload.Result.Songs))
	for _, s := range payload.Result.Songs {
		if s.ID == 0 || clean(s.Name) == "" {
			continue
		}
		singers := make([]string, 0, len(s.Ar))
		for _, a := range s.Ar {
			if n := clean(a.Name); n != "" {
				singers = append(singers, n)
			}
		}
		out = append(out, Song{
			Source:   "netease",
			ID:       strconv.FormatInt(s.ID, 10),
			Name:     clean(s.Name),
			Singer:   strings.Join(singers, "&"),
			Album:    clean(s.Al.Name),
			Duration: s.Duration / 1000,
			Cover:    neteasePic(s.Al.PicURL, "300"),
		})
	}
	return out, nil
}

// neteasePic 统一成 http 并可选缩放（网易图床支持 ?param=300y300，列表里没必要拉原图）。
func neteasePic(raw, size string) string {
	p := strings.TrimSpace(raw)
	if p == "" {
		return ""
	}
	p = strings.Replace(p, "https://", "http://", 1)
	if size != "" && !strings.Contains(p, "?param=") {
		p += "?param=" + size + "y" + size
	}
	return p
}

// neteaseLegacy 是老接口（api/search/get）：只在 cloudsearch 失败/空结果时兜底。
func neteaseLegacy(ctx context.Context, kw string, limit int) ([]Song, error) {
	form := url.Values{}
	form.Set("s", kw)
	form.Set("type", "1")
	form.Set("limit", strconv.Itoa(limit))
	form.Set("offset", "0")
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, neteaseSearch, strings.NewReader(form.Encode()))
	if err != nil {
		return nil, err
	}
	req.Header.Set("Content-Type", "application/x-www-form-urlencoded")
	req.Header.Set("User-Agent", ua)
	req.Header.Set("Referer", "http://music.163.com/")
	resp, err := hc.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	body, _ := io.ReadAll(io.LimitReader(resp.Body, 4<<20))

	var payload struct {
		Code   int `json:"code"`
		Result struct {
			Songs []struct {
				ID       int64  `json:"id"`
				Name     string `json:"name"`
				Duration int    `json:"duration"` // 毫秒
				Artists  []struct {
					Name string `json:"name"`
				} `json:"artists"`
				Album struct {
					Name    string `json:"name"`
					PicURL  string `json:"picUrl"`
					BlurPic string `json:"blurPicUrl"`
				} `json:"album"`
			} `json:"songs"`
		} `json:"result"`
	}
	if err := json.Unmarshal(body, &payload); err != nil {
		return nil, fmt.Errorf("netease search parse: %w", err)
	}
	if payload.Code != 200 {
		return nil, fmt.Errorf("netease search code %d", payload.Code)
	}
	out := make([]Song, 0, len(payload.Result.Songs))
	for _, s := range payload.Result.Songs {
		if s.ID == 0 || clean(s.Name) == "" {
			continue
		}
		singers := make([]string, 0, len(s.Artists))
		for _, a := range s.Artists {
			if n := clean(a.Name); n != "" {
				singers = append(singers, n)
			}
		}
		cover := s.Album.PicURL
		if cover == "" {
			cover = s.Album.BlurPic
		}
		out = append(out, Song{
			Source:   "netease",
			ID:       strconv.FormatInt(s.ID, 10),
			Name:     clean(s.Name),
			Singer:   strings.Join(singers, "&"),
			Album:    clean(s.Album.Name),
			Duration: s.Duration / 1000,
			Cover:    cover,
		})
	}
	return out, nil
}

func (neteaseSource) Resolve(ctx context.Context, s Song) (string, error) {
	if strings.TrimSpace(s.ID) == "" {
		return "", ErrNoURL
	}
	// 码率从高到低试：320k 拿不到时 128k 仍有机会给一条能播的直链，
	// 只在带登录态（会员）时才试 999k 无损——没 cookie 时该档位一律空。
	brs := []string{"320000", "128000"}
	if neteaseCookie() != "" {
		brs = append([]string{"999000"}, brs...)
	}
	for _, br := range brs {
		link, err := neteasePlayerURL(ctx, s.ID, br)
		if err != nil {
			return "", err
		}
		if strings.HasPrefix(link, "http") {
			return link, nil
		}
	}
	return "", ErrNoURL
}

// neteaseCookie 取登录态：与 sidecar 用同一个环境变量名，配一次两边都生效。
// 不配也能用，只是 VIP/版权曲拿不到直链（player/url 返回 code 404、url 为空）。
func neteaseCookie() string {
	return strings.TrimSpace(os.Getenv("NETEASE_COOKIE"))
}

// neteasePlayerURL 问一次 player/url，返回直链（可能为空）与上游 code。
func neteasePlayerURL(ctx context.Context, id, br string) (string, error) {
	q := url.Values{}
	q.Set("ids", "["+id+"]")
	q.Set("br", br)
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, neteaseURL+"?"+q.Encode(), nil)
	if err != nil {
		return "", err
	}
	req.Header.Set("User-Agent", ua)
	req.Header.Set("Referer", "http://music.163.com/")
	if ck := neteaseCookie(); ck != "" {
		req.Header.Set("Cookie", ck)
	}
	resp, err := hc.Do(req)
	if err != nil {
		return "", err
	}
	defer resp.Body.Close()
	body, _ := io.ReadAll(io.LimitReader(resp.Body, 256<<10))
	var payload struct {
		Data []struct {
			URL  string `json:"url"`
			Code int    `json:"code"`
		} `json:"data"`
	}
	if err := json.Unmarshal(body, &payload); err != nil {
		return "", fmt.Errorf("netease url parse: %w", err)
	}
	for _, d := range payload.Data {
		if strings.HasPrefix(d.URL, "http") {
			return d.URL, nil
		}
	}
	return "", nil
}
