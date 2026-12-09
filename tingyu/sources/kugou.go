// 对应上游 musicdl/modules/sources/kugou.py（KugouMusicClient）。
//
// 只移植「官方两条腿」，上游那 9 个第三方中转（haitangw / cocodownloader / baka / lzmhhh /
// chksz / xianyuw / 317ak / jbsou / 90svip / tom / qqovo）全部不要：它们是别人的白嫖接口，
// 随时会挂、还会把本站 IP 与曲目 hash 交出去。官方链路不通时按 ErrNoURL 返回，让调用方换源。
//
// 官方链路：
//
//	Search  songsearch.kugou.com/song_search_v2  无需签名，只要 platform=WebFilter
//	Resolve trackercdn.kugou.com/i/v2             key = md5(hash + "kgcloudv2")
//	兜底    m.kugou.com/app/i/getSongInfo.php     cmd=playInfo&hash=…（老接口，部分曲目仍可用）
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
)

const (
	kgSearch = "https://songsearch.kugou.com/song_search_v2"
	kgCDN    = "https://trackercdn.kugou.com/i/v2/"
	kgInfo   = "https://m.kugou.com/app/i/getSongInfo.php"
)

type kugouSource struct{}

func init() { Register(kugouSource{}) }

func (kugouSource) Name() string { return "kugou" }

func kgHeaders(req *http.Request) {
	req.Header.Set("User-Agent", ua)
	req.Header.Set("Referer", "https://www.kugou.com/")
	req.Header.Set("Accept", "application/json, text/plain, */*")
}

func kgGet(ctx context.Context, rawurl string, out any) error {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, rawurl, nil)
	if err != nil {
		return err
	}
	kgHeaders(req)
	resp, err := hc.Do(req)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	body, _ := io.ReadAll(io.LimitReader(resp.Body, 8<<20))
	if resp.StatusCode != http.StatusOK {
		return fmt.Errorf("kugou %d: %s", resp.StatusCode, strings.TrimSpace(string(body))[:min(120, len(body))])
	}
	if err := json.Unmarshal(body, out); err != nil {
		return fmt.Errorf("kugou parse: %w (%s)", err, strings.TrimSpace(string(body))[:min(120, len(body))])
	}
	return nil
}

// kgItem 是 song_search_v2 的 data.lists[] 单项。字段名保持上游原样（首字母大写）。
type kgItem struct {
	FileHash   string `json:"FileHash"`
	SongName   string `json:"SongName"`
	SingerName string `json:"SingerName"`
	AlbumName  string `json:"AlbumName"`
	AlbumID    string `json:"AlbumID"`
	Duration   int    `json:"Duration"` // 秒
	Image      string `json:"Image"`
	FileName   string `json:"FileName"`
	Audioid    int64  `json:"Audioid"`
}

func (kugouSource) Search(ctx context.Context, keyword string, limit int) ([]Song, error) {
	if limit <= 0 {
		limit = 10
	}
	// 库的排序偏「热门」，多取一点再本地重排，能把同名曲顶上来。
	want := limit * 3
	if want < 30 {
		want = 30
	}
	q := url.Values{}
	q.Set("format", "json")
	q.Set("keyword", keyword)
	q.Set("platform", "WebFilter")
	q.Set("page", "1")
	q.Set("pagesize", strconv.Itoa(want))
	var payload struct {
		Data struct {
			Total int      `json:"total"`
			Lists []kgItem `json:"lists"`
		} `json:"data"`
		Error    int    `json:"error"`
		ErrorMsg string `json:"err_msg"`
	}
	if err := kgGet(ctx, kgSearch+"?"+q.Encode(), &payload); err != nil {
		return nil, err
	}
	if payload.Error != 0 {
		return nil, fmt.Errorf("kugou: %s (code=%d)", payload.ErrorMsg, payload.Error)
	}
	out := make([]Song, 0, len(payload.Data.Lists))
	for _, it := range payload.Data.Lists {
		name := clean(it.SongName)
		if name == "" {
			name = clean(strings.TrimSuffix(it.FileName, ".mp3"))
		}
		if it.FileHash == "" || name == "" {
			continue
		}
		out = append(out, Song{
			Source:   "kugou",
			ID:       it.FileHash,
			Name:     name,
			Singer:   clean(it.SingerName),
			Album:    clean(it.AlbumName),
			Duration: it.Duration,
			Cover:    clean(strings.ReplaceAll(it.Image, "{size}", "400")),
			Extra: map[string]string{
				"hash":     it.FileHash,
				"album_id": it.AlbumID,
				"filename": it.FileName,
			},
		})
	}
	Sort(out, keyword)
	if len(out) > limit {
		out = out[:limit]
	}
	return out, nil
}

// kgURLResult 覆盖 i/v2 与 getSongInfo 两种返回：字段名各家不一致，全部收进来再挑。
type kgURLResult struct {
	URL       any    `json:"url"`
	BackupURL any    `json:"backup_url"`
	BackupUrl any    `json:"backupUrl"`
	Mp3URL    any    `json:"mp3Url"`
	BackupM3  any    `json:"backupMp3Url"`
	Status    int    `json:"status"`
	Error     string `json:"error"`
	ExtName   string `json:"extName"`
	BitRate   int    `json:"bitRate"`
}

func (r kgURLResult) pick() string {
	for _, v := range []any{r.URL, r.BackupURL, r.BackupUrl, r.Mp3URL, r.BackupM3} {
		s := firstURL(v)
		if strings.HasPrefix(s, "http") {
			return s
		}
	}
	return ""
}

// firstURL 兼容「字符串」与「字符串数组」两种形态（上游对两者都做了处理）。
func firstURL(v any) string {
	switch t := v.(type) {
	case string:
		return strings.TrimSpace(t)
	case []any:
		for _, x := range t {
			if s, ok := x.(string); ok && strings.TrimSpace(s) != "" {
				return strings.TrimSpace(s)
			}
		}
	}
	return ""
}

func (kugouSource) Resolve(ctx context.Context, s Song) (string, error) {
	hash := s.ID
	if s.Extra != nil && s.Extra["hash"] != "" {
		hash = s.Extra["hash"]
	}
	if hash == "" {
		return "", fmt.Errorf("%w: kugou 候选缺少 hash", ErrNoURL)
	}
	// 主链路：kgcloudv2 的 key 是 md5(hash + "kgcloudv2")，没有时间戳也没有签名盐。
	sum := md5.Sum([]byte(hash + "kgcloudv2"))
	q := url.Values{}
	q.Set("cdnBackup", "1")
	q.Set("behavior", "download")
	q.Set("pid", "1")
	q.Set("cmd", "21")
	q.Set("appid", "1001")
	q.Set("hash", hash)
	q.Set("key", hex.EncodeToString(sum[:]))
	var r kgURLResult
	if err := kgGet(ctx, kgCDN+"?"+q.Encode(), &r); err == nil {
		if link := r.pick(); link != "" {
			return link, nil
		}
	}
	// 兜底：老的 playInfo 接口。它只给 mp3，且对 VIP 曲目返回空 url。
	q2 := url.Values{}
	q2.Set("cmd", "playInfo")
	q2.Set("hash", hash)
	var r2 struct {
		URL     string `json:"url"`
		ExtName string `json:"extName"`
		Status  int    `json:"status"`
		Err     string `json:"err"`
	}
	if err := kgGet(ctx, kgInfo+"?"+q2.Encode(), &r2); err != nil {
		return "", fmt.Errorf("%w: kugou %s: %v", ErrNoURL, hash, err)
	}
	if link := strings.TrimSpace(r2.URL); strings.HasPrefix(link, "http") {
		return link, nil
	}
	return "", fmt.Errorf("%w: kugou %s（试听/付费曲目无直链）", ErrNoURL, hash)
}
