package main

// 排行榜（热歌/新歌/飙升/原创），三个源各取一份。
//
// 为什么不用 sidecar：sidecar 的 /playlist 对网易云只回得到榜名、拿不到曲目
// （实测 count=0），酷狗/QQ 也没有榜单入口。三个源各有各的公开接口：
//   - 网易云：每个榜是一个公开歌单，v6 playlist/detail 带 Referer/Cookie 回 100 首
//   - QQ：经典 fcg_v8_toplist_cp 接口，回 songname/singername/albumname/interval
//   - 酷狗：mobilecdn 的 rank/song，filename 是「歌手 - 歌名」，没有专辑名
// 榜单 id 十几年没换过，写死在目录里；名字/封面都从接口回读，改版也不影响。
// 取不到的歌照样能播：条目落到播放器后会走 /api/online/preview 的跨源兜底。

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"regexp"
	"strconv"
	"strings"
	"sync"
	"time"
)

type chartDef struct {
	Source string
	ID     string
	Name   string
}

var chartCatalog = []chartDef{
	{"netease", "3778678", "热歌榜"},
	{"netease", "3779629", "新歌榜"},
	{"netease", "19723756", "飙升榜"},
	{"netease", "2884035", "原创榜"},
	{"qq", "26", "热歌榜"},
	{"qq", "27", "新歌榜"},
	{"qq", "62", "飙升榜"},
	{"qq", "4", "流行指数榜"},
	{"kugou", "8888", "TOP500"},
	{"kugou", "6666", "飙升榜"},
	{"kugou", "74534", "新歌榜"},
	{"kugou", "31308", "内地榜"},
}

// 榜单内容变化很慢（小时级），缓存 10 分钟足够，也避免每次进页面都打十几个请求。
const chartCacheTTL = 10 * time.Minute

type chartEntry struct {
	at    time.Time
	name  string
	cover string
	items []map[string]any
	err   error
}

var (
	chartMu    sync.Mutex
	chartCache = map[string]*chartEntry{}
)

func chartKey(source, id string) string { return source + ":" + id }

// chartName 查目录里的榜名：酷狗的接口不回报榜名，命中不了就留空由调用方兜底。
func chartName(source, id string) string {
	for _, c := range chartCatalog {
		if c.Source == source && c.ID == id {
			return c.Name
		}
	}
	return ""
}

func chartCached(source, id string) (*chartEntry, bool) {
	chartMu.Lock()
	defer chartMu.Unlock()
	e := chartCache[chartKey(source, id)]
	if e == nil || time.Since(e.at) > chartCacheTTL {
		return nil, false
	}
	return e, true
}

func chartStore(source, id, name, cover string, items []map[string]any, err error) *chartEntry {
	e := &chartEntry{at: time.Now(), name: name, cover: cover, items: items, err: err}
	chartMu.Lock()
	chartCache[chartKey(source, id)] = e
	chartMu.Unlock()
	return e
}

// fetchChartForce 跳过缓存重取：界面上写的是「打开即实时取」，
// 用户主动点开某个榜时就别再喂 10 分钟前的库存。
func fetchChartForce(ctx context.Context, source, id string) *chartEntry {
	chartMu.Lock()
	delete(chartCache, chartKey(source, id))
	chartMu.Unlock()
	return fetchChart(ctx, source, id)
}

// fetchChart 取一个榜单：按 source 分发，缓存共用。
func fetchChart(ctx context.Context, source, id string) *chartEntry {
	if e, ok := chartCached(source, id); ok {
		return e
	}
	var (
		name, cover string
		items       []map[string]any
		err         error
	)
	switch source {
	case "", "netease":
		source = "netease"
		name, cover, items, err = fetchNeteaseChart(ctx, id)
	case "qq":
		name, cover, items, err = fetchQQChart(ctx, id)
	case "kugou":
		name, cover, items, err = fetchKugouChart(ctx, id)
	default:
		return chartStore(source, id, "", "", nil, errString("暂不支持的榜单源："+source))
	}
	if name == "" {
		name = chartName(source, id)
	}
	if err != nil && len(items) == 0 {
		// 抓取失败（接口限流 / 网络抽风）不进缓存：否则一次限流会让
		// /api/online/chart 在 TTL（10 分钟）内稳定 502，用户点「实时取」也没用。
		return &chartEntry{at: time.Now(), name: name, cover: cover, items: items, err: err}
	}
	return chartStore(source, id, name, cover, items, err)
}

type errString string

func (e errString) Error() string { return string(e) }

func fetchNeteaseChart(ctx context.Context, id string) (string, string, []map[string]any, error) {
	raw := "https://music.163.com/api/v6/playlist/detail?id=" + id + "&n=100&s=8"
	b, err := lyricGet(ctx, raw, map[string]string{
		"Referer": "https://music.163.com/",
		// 没有 appver/os/NMTID 这几个 cookie，接口会回空 tracks（外面看是「榜单是空的」）
		"Cookie": "appver=8.9.70; os=pc; NMTID=00O1234567890abcdef",
	})
	if err != nil {
		return "", "", nil, err
	}
	var resp struct {
		Playlist struct {
			Name        string `json:"name"`
			CoverImgURL string `json:"coverImgUrl"`
			Tracks      []struct {
				ID   int64  `json:"id"`
				Name string `json:"name"`
				DT   int64  `json:"dt"`
				AR   []struct {
					Name string `json:"name"`
				} `json:"ar"`
				AL struct {
					Name   string `json:"name"`
					PicURL string `json:"picUrl"`
				} `json:"al"`
			} `json:"tracks"`
		} `json:"playlist"`
	}
	if err := json.Unmarshal(b, &resp); err != nil {
		return "", "", nil, err
	}
	pl := resp.Playlist
	items := make([]map[string]any, 0, len(pl.Tracks))
	for _, t := range pl.Tracks {
		names := make([]string, 0, len(t.AR))
		for _, a := range t.AR {
			if a.Name != "" {
				names = append(names, a.Name)
			}
		}
		cover := t.AL.PicURL
		if cover == "" {
			cover = pl.CoverImgURL
		}
		items = append(items, map[string]any{
			"source": "netease",
			"id":     strconv.FormatInt(t.ID, 10),
			"name":   t.Name,
			"singer": strings.Join(names, "/"),
			"album":  t.AL.Name,
			"cover":  cover,
			// 前端按 duration 显示时长（sidecar 的 duration_s 也兼容），这里给秒
			"duration": t.DT / 1000,
			"token":    "",
		})
	}
	if len(items) == 0 {
		return pl.Name, pl.CoverImgURL, nil, errString("榜单这次没取到曲目（接口限流或缺 cookie）")
	}
	return pl.Name, pl.CoverImgURL, items, nil
}

// qqChartPageSize 是该接口一次能给的最大条数；100 首要翻两页。
const qqChartPageSize = 50

func fetchQQChart(ctx context.Context, id string) (string, string, []map[string]any, error) {
	var (
		name  string
		cover string
		items []map[string]any
	)
	// 一个榜最多取 100 首：再多前端一屏也看不完，还会拖慢「存为歌单」
	for begin := 0; begin < 100; begin += qqChartPageSize {
		raw := fmt.Sprintf("https://c.y.qq.com/v8/fcg-bin/fcg_v8_toplist_cp.fcg?topid=%s&format=json&page=detail&type=top&song_begin=%d&song_num=%d&g_tk=5381&uin=0&hostUin=0&platform=yqq&needNewCode=0", id, begin, qqChartPageSize)
		b, err := lyricGet(ctx, raw, map[string]string{"Referer": "https://y.qq.com/"})
		if err != nil {
			if begin == 0 {
				return "", "", nil, err
			}
			break
		}
		var resp struct {
			TopInfo struct {
				ListName string `json:"ListName"`
			} `json:"topinfo"`
			SongList []struct {
				Data struct {
					SongName string `json:"songname"`
					Singer   []struct {
						Name string `json:"name"`
					} `json:"singer"`
					AlbumName string `json:"albumname"`
					AlbumMid  string `json:"albummid"`
					SongMid   string `json:"songmid"`
					Interval  int    `json:"interval"`
				} `json:"data"`
			} `json:"songlist"`
		}
		if err := json.Unmarshal(b, &resp); err != nil {
			if begin == 0 {
				return "", "", nil, err
			}
			break
		}
		if begin == 0 {
			name = resp.TopInfo.ListName
		}
		if len(resp.SongList) == 0 {
			break
		}
		for _, s := range resp.SongList {
			d := s.Data
			if d.SongName == "" || d.SongMid == "" {
				continue
			}
			// fcg_v8 的歌手是数组，没有 singername 字段（老接口改版过）
			names := make([]string, 0, len(d.Singer))
			for _, s := range d.Singer {
				if s.Name != "" {
					names = append(names, s.Name)
				}
			}
			c := ""
			if d.AlbumMid != "" {
				c = "https://y.gtimg.cn/music/photo_new/T002R300x300M000" + d.AlbumMid + "_3.jpg"
			}
			if cover == "" {
				cover = c
			}
			items = append(items, map[string]any{
				"source":   "qq",
				"id":       d.SongMid,
				"name":     d.SongName,
				"singer":   strings.Join(names, "/"),
				"album":    d.AlbumName,
				"cover":    c,
				"duration": d.Interval,
				"token":    "",
			})
		}
		if len(resp.SongList) < qqChartPageSize {
			break
		}
	}
	if len(items) == 0 {
		return name, cover, nil, errString("QQ 榜单这次没取到曲目")
	}
	return name, cover, items, nil
}

// 酷狗 filename 是「歌手 - 歌名」，前面可能带「1.」这种序号。
var kugouIndexPrefix = regexp.MustCompile(`^\d+\.`)

// splitKugouFileName 把酷狗的 filename 拆成歌手/歌名；拆不出来就把整串当歌名。
func splitKugouFileName(fn string) (string, string) {
	fn = strings.TrimSpace(kugouIndexPrefix.ReplaceAllString(strings.TrimSpace(fn), ""))
	if i := strings.Index(fn, " - "); i > 0 {
		return strings.TrimSpace(fn[:i]), strings.TrimSpace(fn[i+3:])
	}
	return "", fn
}

func fetchKugouChart(ctx context.Context, id string) (string, string, []map[string]any, error) {
	raw := fmt.Sprintf("http://mobilecdn.kugou.com/api/v3/rank/song?rankid=%s&page=1&pagesize=100&format=json", id)
	b, err := lyricGet(ctx, raw, nil)
	if err != nil {
		return "", "", nil, err
	}
	var resp struct {
		Data struct {
			Total int `json:"total"`
			Info  []struct {
				FileName string `json:"filename"`
				Duration int    `json:"duration"`
				Hash     string `json:"hash"`
				// 酷狗这里把 album_id 当字符串回（数字/字符串混着出现是它的常态），
				// 所以按 json.Number 收，再自己转，别让一条脏数据把整榜打成 502。
				AlbumID json.Number `json:"album_id"`
			} `json:"info"`
		} `json:"data"`
	}
	if err := json.Unmarshal(b, &resp); err != nil {
		return "", "", nil, err
	}
	items := make([]map[string]any, 0, len(resp.Data.Info))
	albumOf := make([]int64, 0, len(resp.Data.Info))
	for _, s := range resp.Data.Info {
		singer, name := splitKugouFileName(s.FileName)
		if name == "" || s.Hash == "" {
			continue
		}
		items = append(items, map[string]any{
			"source":   "kugou",
			"id":       s.Hash,
			"name":     name,
			"singer":   singer,
			"album":    "",
			"cover":    "",
			"duration": s.Duration,
			"token":    "",
		})
		aid, _ := s.AlbumID.Int64()
		albumOf = append(albumOf, aid)
	}
	if len(items) == 0 {
		return "", "", nil, errString("酷狗榜单这次没取到曲目")
	}
	// 酷狗榜单接口只给 album_id，不给专辑名和封面：按专辑去重后并发补一次。
	// 补不到就留空（列表照常可用），别为了封面把整榜卡住。
	fillKugouAlbums(ctx, items, albumOf)
	cover := ""
	if c, _ := items[0]["cover"].(string); c != "" {
		cover = c
	}
	return "", cover, items, nil
}

// fillKugouAlbums 用专辑接口把「专辑名 + 封面」补齐到榜单条目上。
// 一次榜单最多 100 首，去重后一般几十个专辑；并发 10、总预算 6 秒，
// 超时就带着已补齐的部分返回（没补到的仍是空串）。
func fillKugouAlbums(ctx context.Context, items []map[string]any, albumOf []int64) {
	ids := make([]int64, 0, len(albumOf))
	seen := map[int64]bool{}
	for _, id := range albumOf {
		if id <= 0 || seen[id] {
			continue
		}
		seen[id] = true
		ids = append(ids, id)
		if len(ids) >= 120 {
			break
		}
	}
	if len(ids) == 0 {
		return
	}
	actx, cancel := context.WithTimeout(ctx, 6*time.Second)
	defer cancel()
	var mu sync.Mutex
	cache := make(map[int64][2]string, len(ids))
	sem := make(chan struct{}, 10)
	var wg sync.WaitGroup
	for _, id := range ids {
		wg.Add(1)
		go func(albumID int64) {
			defer wg.Done()
			select {
			case sem <- struct{}{}:
			case <-actx.Done():
				return
			}
			defer func() { <-sem }()
			u := fmt.Sprintf("http://mobilecdn.kugou.com/api/v3/album/info?albumid=%d&version=9108&plat=0", albumID)
			b, err := lyricGet(actx, u, nil)
			if err != nil {
				return
			}
			var r struct {
				Data struct {
					AlbumName string `json:"albumname"`
					ImgURL    string `json:"imgurl"`
				} `json:"data"`
			}
			if json.Unmarshal(b, &r) != nil {
				return
			}
			cover := strings.Replace(r.Data.ImgURL, "{size}", "400", 1)
			mu.Lock()
			cache[albumID] = [2]string{r.Data.AlbumName, cover}
			mu.Unlock()
		}(id)
	}
	wg.Wait()
	for i, it := range items {
		if i >= len(albumOf) {
			break
		}
		v, ok := cache[albumOf[i]]
		if !ok {
			continue
		}
		if v[0] != "" {
			it["album"] = v[0]
		}
		if v[1] != "" {
			it["cover"] = v[1]
		}
	}
}

// handleOnlineCharts 返回榜单目录；cover 顺手带上（并行取，取不到就留空）。
func (a *API) handleOnlineCharts(w http.ResponseWriter, r *http.Request) {
	ctx, cancel := context.WithTimeout(r.Context(), 8*time.Second)
	defer cancel()
	out := make([]map[string]any, len(chartCatalog))
	var wg sync.WaitGroup
	for i, c := range chartCatalog {
		wg.Add(1)
		go func(i int, c chartDef) {
			defer wg.Done()
			e := fetchChart(ctx, c.Source, c.ID)
			name := e.name
			if name == "" {
				name = c.Name
			}
			out[i] = map[string]any{
				"source": c.Source,
				"id":     c.ID,
				"name":   name,
				"cover":  e.cover,
				"count":  len(e.items),
			}
		}(i, c)
	}
	wg.Wait()
	writeJSON(w, 200, map[string]any{"items": out})
}

// handleOnlineChart 返回榜单曲目，形状与 /api/online/search 的 items 一致，
// 前端可以直接丢给 onlineTable 渲染、也能整批「存为歌单」。
func (a *API) handleOnlineChart(w http.ResponseWriter, r *http.Request) {
	id := strings.TrimSpace(r.URL.Query().Get("id"))
	if id == "" {
		writeErr(w, 400, "缺少榜单 id")
		return
	}
	source := strings.TrimSpace(r.URL.Query().Get("source"))
	if source == "" {
		source = "netease"
	}
	ctx, cancel := context.WithTimeout(r.Context(), 15*time.Second)
	defer cancel()
	var e *chartEntry
	if r.URL.Query().Get("fresh") == "1" {
		e = fetchChartForce(ctx, source, id)
	} else {
		e = fetchChart(ctx, source, id)
	}
	if e.err != nil && len(e.items) == 0 {
		writeErr(w, 502, "取榜单失败："+e.err.Error())
		return
	}
	writeJSON(w, 200, map[string]any{
		"name":   e.name,
		"cover":  e.cover,
		"source": source,
		"id":     id,
		"items":  e.items,
	})
}
