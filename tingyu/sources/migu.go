// 对应上游 musicdl/modules/sources/migu.py（MiguMusicClient）。
//
// 咪咕的特点：搜索接口与取链接口都可能返回「加密体」——响应头 signature:1 或正文以
// AB CD 01 开头时，要用固定 KEY 做一次滚动异或还原。这一步不还原就只会看到乱码。
package sources

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"sort"
	"strconv"
	"strings"
)

const (
	miguSearch = "https://c.musicapp.migu.cn/v1.0/content/search_all.do"
	miguListen = "https://c.musicapp.migu.cn/strategy/listen-url/h5/v2.4"
	miguDirect = "https://app.pd.nf.migu.cn/MIGUM3.0/v1.0/content/sub/listenSong.do"
)

var (
	miguMagic = []byte{0xab, 0xcd, 0x01}
	miguKey   = []byte("Jk8qzuePiJ1qE3mDYhLQ3T73DtDoAhLP")
	// 音质标识从高到低；SQ 及以上是 flac，PQ/LQ 是 mp3。
	miguTones = []string{"SQ", "HQ", "PQ", "LQ"}
)

type miguSource struct{}

func init() { Register(miguSource{}) }

func (miguSource) Name() string { return "migu" }

func miguHeaders(req *http.Request) {
	req.Header.Set("User-Agent", ua)
	req.Header.Set("Accept", "application/json, text/plain, */*")
	req.Header.Set("Origin", "https://h5.nf.migu.cn")
	req.Header.Set("Referer", "https://h5.nf.migu.cn/")
	req.Header.Set("ua", "Android_migu")
	req.Header.Set("version", "6.8.8")
	req.Header.Set("channel", "014021I")
	req.Header.Set("subchannel", "014021I")
}

// miguDecode 还原加密体：seed=第 4 字节，正文从第 5 字节起按 (b+seed-key[i]) & 0xFF 还原。
func miguDecode(resp *http.Response) ([]byte, error) {
	raw, err := io.ReadAll(io.LimitReader(resp.Body, 8<<20))
	if err != nil {
		return nil, err
	}
	if resp.Header.Get("signature") == "1" || bytes.HasPrefix(raw, miguMagic) {
		if len(raw) < 5 {
			return nil, fmt.Errorf("migu: 加密体过短")
		}
		seed := raw[3]
		plain := make([]byte, 0, len(raw)-4)
		for i, b := range raw[4:] {
			plain = append(plain, b+seed-miguKey[i%len(miguKey)])
		}
		return plain, nil
	}
	return raw, nil
}

// miguGet 发请求并把响应解成 JSON。
func miguGet(ctx context.Context, rawurl string, extraHeaders map[string]string, out any) error {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, rawurl, nil)
	if err != nil {
		return err
	}
	miguHeaders(req)
	for k, v := range extraHeaders {
		req.Header.Set(k, v)
	}
	resp, err := hc.Do(req)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	body, err := miguDecode(resp)
	if err != nil {
		return err
	}
	if err := json.Unmarshal(body, out); err != nil {
		return fmt.Errorf("migu parse: %w (%s)", err, strings.TrimSpace(string(body))[:min(120, len(body))])
	}
	return nil
}

// miguFormat 是音质条目；size 用来挑最高可用档。
type miguFormat struct {
	FormatType   string `json:"formatType"`
	ResourceType string `json:"resourceType"`
	Size         any    `json:"size"`
	IOSSize      any    `json:"iosSize"`
	AndroidSize  any    `json:"androidSize"`
	ISize        any    `json:"isize"`
	ASize        any    `json:"asize"`
}

type miguSong struct {
	ContentID   string `json:"contentId"`
	CopyrightID string `json:"copyrightId"`
	Name        string `json:"name"`
	SongName    string `json:"songName"`
	Singers     []struct {
		Name string `json:"name"`
	} `json:"singers"`
	SingerList []struct {
		Name string `json:"name"`
	} `json:"singerList"`
	Album  string                  `json:"album"`
	Albums []struct{ Name string } `json:"albums"`
	Img1   string                  `json:"img1"`
	Img2   string                  `json:"img2"`
	Img3   string                  `json:"img3"`
	PicURL string                  `json:"picUrl"`
	// 搜索接口实际只给 imgItems（imgSizeType 03 最大、02 中、01 小），img1..3/picUrl 基本是空的
	ImgItems []struct {
		ImgSizeType string `json:"imgSizeType"`
		Img         string `json:"img"`
	} `json:"imgItems"`
	Formats []miguFormat `json:"rateFormats"`
	New     []miguFormat `json:"newRateFormats"`
	Audio   []miguFormat `json:"audioFormats"`
}

func (s miguSong) singer() string {
	var names []string
	for _, v := range s.Singers {
		if v.Name != "" {
			names = append(names, v.Name)
		}
	}
	if len(names) == 0 {
		for _, v := range s.SingerList {
			if v.Name != "" {
				names = append(names, v.Name)
			}
		}
	}
	return clean(strings.Join(names, ", "))
}

func (s miguSong) cover() string {
	// 优先 imgItems 里最大的那张（03），其次 02、01，最后才用 img1..3/picUrl
	var by2023 []string
	for _, want := range []string{"03", "02", "01"} {
		for _, it := range s.ImgItems {
			if it.ImgSizeType == want && strings.TrimSpace(it.Img) != "" {
				by2023 = append(by2023, it.Img)
			}
		}
	}
	for _, v := range append(by2023, s.Img3, s.Img2, s.Img1, s.PicURL) {
		if v == "" {
			continue
		}
		if !strings.HasPrefix(v, "http") {
			v = "https://d.musicapp.migu.cn" + "/" + strings.TrimPrefix(v, "/")
		}
		return v
	}
	return ""
}

// best 选体积最大的可用音质（上游按 size 降序挑，Z3D 是加密格式必须跳过）。
func (s miguSong) best() (tone, rtype string) {
	all := append(append(append([]miguFormat{}, s.Formats...), s.New...), s.Audio...)
	type cand struct {
		tone, rtype string
		size        float64
	}
	var list []cand
	for _, f := range all {
		if f.FormatType == "" || f.FormatType == "Z3D" || f.ResourceType == "" {
			continue
		}
		list = append(list, cand{f.FormatType, f.ResourceType, miguSize(f)})
	}
	sort.SliceStable(list, func(i, j int) bool { return list[i].size > list[j].size })
	if len(list) > 0 {
		return list[0].tone, list[0].rtype
	}
	return "", ""
}

func miguSize(f miguFormat) float64 {
	for _, v := range []any{f.Size, f.IOSSize, f.AndroidSize, f.ISize, f.ASize} {
		s := strings.TrimSpace(strings.TrimSuffix(str(v), "MB"))
		if n, err := strconv.ParseFloat(s, 64); err == nil {
			return n
		}
	}
	return 0
}

func (miguSource) Search(ctx context.Context, keyword string, limit int) ([]Song, error) {
	if limit <= 0 {
		limit = 10
	}
	// 服务端单页硬上限 20 条，且排序是「综合相关」——实测搜「七里香」，
	// 同名曲排在第 10 位、前 9 位全是同专辑其它歌。只取 limit 条会把正确答案丢掉，
	// 所以先多抓几页，再用公共 Sort 按标题命中重排。
	want := limit * 3
	if want < 20 {
		want = 20
	}
	if want > 60 {
		want = 60
	}
	miguPageCap := 20
	var rowsAll []miguSong
	for page := 1; page <= (want+miguPageCap-1)/miguPageCap; page++ {
		q := url.Values{}
		q.Set("text", keyword)
		q.Set("pageNo", strconv.Itoa(page))
		q.Set("pageSize", strconv.Itoa(miguPageCap))
		q.Set("isCopyright", "1")
		q.Set("sort", "1")
		q.Set("searchSwitch", `{"song":1,"album":0,"singer":0,"tagSong":1,"mvSong":0,"bestShow":1}`)
		var payload struct {
			SongResultData struct {
				Result []miguSong `json:"result"`
			} `json:"songResultData"`
		}
		if err := miguGet(ctx, miguSearch+"?"+q.Encode(), nil, &payload); err != nil {
			if page == 1 {
				return nil, err
			}
			break // 后续页失败不致命：已有的结果仍然可用
		}
		rows := payload.SongResultData.Result
		rowsAll = append(rowsAll, rows...)
		if len(rows) < miguPageCap {
			break
		}
	}
	out := make([]Song, 0, len(rowsAll))
	for _, r := range rowsAll {
		name := clean(r.Name)
		if name == "" {
			name = clean(r.SongName)
		}
		if r.ContentID == "" || name == "" {
			continue
		}
		tone, rtype := r.best()
		album := clean(r.Album)
		if album == "" && len(r.Albums) > 0 {
			album = clean(r.Albums[0].Name)
		}
		out = append(out, Song{
			Source: "migu",
			ID:     r.ContentID,
			Name:   name,
			Singer: r.singer(),
			Album:  album,
			Cover:  r.cover(),
			Extra: map[string]string{
				"copyright": r.CopyrightID,
				"tone":      tone,
				"rtype":     rtype,
			},
		})
	}
	Sort(out, keyword)
	if len(out) > limit {
		out = out[:limit]
	}
	return out, nil
}

func (miguSource) Resolve(ctx context.Context, s Song) (string, error) {
	copyright, tone, rtype := "", "", ""
	if s.Extra != nil {
		copyright, tone, rtype = s.Extra["copyright"], s.Extra["tone"], s.Extra["rtype"]
	}
	if s.ID == "" || copyright == "" {
		return "", fmt.Errorf("%w: migu 候选缺少 contentId/copyrightId", ErrNoURL)
	}
	if rtype == "" {
		rtype = "2"
	}
	// 先按搜索给出的最高档试，再按标准档位下探。
	tries := []string{}
	if tone != "" {
		tries = append(tries, tone)
	}
	for _, t := range miguTones {
		if t != tone {
			tries = append(tries, t)
		}
	}
	var lastErr error
	for _, t := range tries {
		q := url.Values{}
		q.Set("contentId", s.ID)
		q.Set("copyrightId", copyright)
		q.Set("resourceType", rtype)
		q.Set("netType", "01")
		q.Set("toneFlag", t)
		q.Set("scene", "")
		q.Set("lowerQualityContentId", s.ID)
		var payload struct {
			Data struct {
				URL string `json:"url"`
			} `json:"data"`
		}
		hdr := map[string]string{
			"Content-Type": "application/json;charset=UTF-8",
			"birth":        "h5page",
			"signature":    "1",
		}
		if err := miguGet(ctx, miguListen+"?"+q.Encode(), hdr, &payload); err != nil {
			lastErr = err
			continue
		}
		if link := strings.TrimSpace(payload.Data.URL); strings.HasPrefix(link, "http") {
			return link, nil
		}
	}
	// 兜底：老的 listenSong.do 不签名，部分曲目只有它返回直链。
	q := url.Values{}
	q.Set("channel", "mx")
	q.Set("copyrightId", copyright)
	q.Set("contentId", s.ID)
	q.Set("toneFlag", "PQ")
	q.Set("resourceType", rtype)
	q.Set("netType", "00")
	if lastErr != nil {
		return "", fmt.Errorf("%w: migu %s: %v", ErrNoURL, s.ID, lastErr)
	}
	return miguDirect + "?" + q.Encode(), nil
}
