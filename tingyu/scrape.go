package main

// scrape.go —— 按字段刮削：用户挑若干首歌、勾要哪几项元数据，服务端逐首去在线源
// 找最像的候选，只把勾中的字段写回库。
//
// 设计口径（写死在字段表和回执里，别在别处另立一套）：
//   - 只做「补」和「覆盖」两种语义：overwrite=false 时只填空字段，已有值一律不动；
//   - 候选永远来自一次搜索的最相似项（归一化比较复用 online.go 的 normMatch），
//     搜索不到就整首报「无候选」，绝不拿别的歌的数据硬填；
//   - 年份/曲风在源里经常没有，没有就如实报「源未提供」，不猜、不取当前年份；
//   - 歌词走 lyricfetch 的现有链路（sidecar→kugou→netease），不依赖 sidecar 存在。

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"time"
)

// 可刮字段：键是接口参数，值是界面上给人看的名字。
var scrapeFields = map[string]string{
	"cover":  "封面",
	"album":  "专辑",
	"artist": "歌手",
	"year":   "年份",
	"genre":  "曲风",
	"lyric":  "歌词",
}

// 字段固定顺序，回执和界面都按这个顺序排，别让 map 迭代顺序漏到输出里。
var scrapeFieldOrder = []string{"cover", "album", "artist", "year", "genre", "lyric"}

const (
	scrapeMaxTracks  = 50
	scrapeSearchTime = 10 * time.Second
	scrapeLyricTime  = 15 * time.Second
	// scrapeRequestBudget 是**一次请求**的总预算：单首的搜索/封面/歌词各有超时，
	// 但 50 首串起来最坏能跑二十多分钟，客户端早断了服务端还在刮。
	scrapeRequestBudget = 8 * time.Minute
)

// scrapeStop 决定要不要中止这一批：客户端已断开，或超出本次请求的总预算。
// 返回空串表示继续。
func scrapeStop(r *http.Request, deadline time.Time) string {
	if r.Context().Err() != nil {
		return "客户端已断开"
	}
	if time.Now().After(deadline) {
		return "超出本次刮削时间预算"
	}
	return ""
}

// sanitizeScrapeFields 把外部传来的字段名收敛成「已知字段、按固定顺序、不重复」。
// 用途一：校验 POST /api/scrape 的 fields；用途二：清洗存进 settings 的上次选择。
// 未知字段直接丢掉而不是报错——settings 那条路是「记偏好」，不该因为多一个旧字段就写不进去。
func sanitizeScrapeFields(in []string) []string {
	if len(in) == 0 {
		return nil
	}
	want := make(map[string]bool, len(in))
	for _, v := range in {
		v = strings.ToLower(strings.TrimSpace(v))
		if _, ok := scrapeFields[v]; ok {
			want[v] = true
		}
	}
	out := make([]string, 0, len(want))
	for _, f := range scrapeFieldOrder {
		if want[f] {
			out = append(out, f)
		}
	}
	if len(out) == 0 {
		return nil
	}
	return out
}

// 两个外部入口做成变量，只为让测试能替换（真跑时就是下面这两个默认值）。
var (
	scrapeCandLookup = func(a *API, t *Track) scrapeCand { return a.scrapeSearchCand(t) }
	scrapeLyricFetch = func(a *API, t *Track) (string, string) {
		ctx, cancel := context.WithTimeout(context.Background(), scrapeLyricTime)
		defer cancel()
		// 带上时长：同一首歌的 DJ 版/剪辑版时长差很多，靠它挑「这一版」的词。
		return a.fetchLyricOnline(ctx, t.Title, t.Artist, float64(t.Duration))
	}
)

// setTrackMeta 在库锁内改一首歌的标量字段。
// mutate 返回 true 才算真改了（免得没变化也标脏、白写盘）。
func (db *DB) setTrackMeta(id string, mutate func(*Track) bool) bool {
	if id == "" {
		return false
	}
	db.mu.Lock()
	defer db.mu.Unlock()
	for _, t := range db.data.Tracks {
		if t.ID != id {
			continue
		}
		if !mutate(t) {
			return false
		}
		db.dirty++
		return true
	}
	return false
}

// scrapeCand 是一次搜索里挑出来的候选。
type scrapeCand struct {
	Hit    bool
	Name   string
	Singer string
	Album  string
	Cover  string
	Year   int
	Genre  string
	Source string // 这条候选来自哪个源（kugou/netease/…，洛雪脚本为 lx:<脚本名>）
}

// scrapeSrcLabel 给候选标一个「来自哪个源」的短标签：
// 内置源直接用条目里的 source 字段；洛雪自定义源脚本返回的条目带 lx 标记，
// 标成 lx / lx:<脚本名>，界面上再翻译成「洛雪·脚本名」。
func scrapeSrcLabel(m map[string]any) string {
	if v, ok := m["lx"]; ok {
		switch t := v.(type) {
		case bool:
			if t {
				if name := scrapeItemStr(m, "lxName", "lxNameLabel", "scriptName"); name != "" {
					return "lx:" + name
				}
				return "lx"
			}
		case string:
			if strings.EqualFold(strings.TrimSpace(t), "true") {
				if name := scrapeItemStr(m, "lxName", "scriptName"); name != "" {
					return "lx:" + name
				}
				return "lx"
			}
		}
	}
	return scrapeItemStr(m, "source", "src", "provider")
}

func scrapeItemStr(m map[string]any, keys ...string) string {
	for _, k := range keys {
		if s, ok := m[k].(string); ok {
			s = strings.TrimSpace(cleanRemoteText(s))
			if s != "" && !strings.EqualFold(s, "null") && !strings.EqualFold(s, "none") {
				return s
			}
		}
	}
	return ""
}

func scrapeItemInt(m map[string]any, keys ...string) int {
	for _, k := range keys {
		switch v := m[k].(type) {
		case float64:
			if v > 0 {
				return int(v)
			}
		case int:
			if v > 0 {
				return v
			}
		case string:
			if n, err := strconv.Atoi(strings.TrimSpace(v)); err == nil && n > 0 {
				return n
			}
		}
	}
	return 0
}

// pickScrapeCand 从搜索结果里挑最像的一首：先看归一化后名字是否完全相等，
// 再退到「候选名包含库里名字」；同分优先同一歌手。都没有就返回未命中。
func pickScrapeCand(t *Track, items []any) scrapeCand {
	want := normMatch(t.Title)
	if want == "" {
		return scrapeCand{}
	}
	baseWant := normMatch(titleCore(t.Title))
	singer := normMatch(t.Artist)

	best := scrapeCand{}
	bestScore := 0
	for _, it := range items {
		m, ok := it.(map[string]any)
		if !ok {
			continue
		}
		name := scrapeItemStr(m, "name", "title", "song")
		if name == "" {
			continue
		}
		got := normMatch(name)
		gotBase := normMatch(titleCore(name))
		score := 0
		switch {
		case got == want || (baseWant != "" && gotBase == baseWant):
			score = 100
		case strings.Contains(got, want) || strings.Contains(want, got):
			score = 60
		}
		if score == 0 {
			continue
		}
		if singer != "" {
			if s := normMatch(scrapeItemStr(m, "singer", "artist")); s != "" && (strings.Contains(s, singer) || strings.Contains(singer, s)) {
				score += 20
			}
		}
		if score > bestScore {
			bestScore = score
			best = scrapeCand{
				Hit:    true,
				Name:   name,
				Singer: scrapeItemStr(m, "singer", "artist"),
				Album:  scrapeItemStr(m, "album", "albumName"),
				Cover:  scrapeItemStr(m, "cover", "pic", "img"),
				Year:   scrapeItemInt(m, "year", "publishTime", "pubtime"),
				Genre:  scrapeItemStr(m, "genre", "style"),
				Source: scrapeSrcLabel(m),
			}
		}
	}
	return best
}

// scrapeSearchCand 拿「歌名 + 歌手」搜一次，取最像的候选。没配在线服务返回未命中。
func (a *API) scrapeSearchCand(t *Track) scrapeCand {
	if a.online == nil {
		return scrapeCand{}
	}
	q := strings.TrimSpace(strings.TrimSpace(t.Title) + " " + strings.TrimSpace(t.Artist))
	if q == "" {
		return scrapeCand{}
	}
	params := url.Values{}
	params.Set("q", q)
	params.Set("limit", "8")
	ctx, cancel := context.WithTimeout(context.Background(), scrapeSearchTime)
	defer cancel()
	var out map[string]any
	if err := a.online.do(ctx, "GET", "/search", params, nil, &out); err != nil {
		logf("[scrape] 搜索失败 %s: %v", t.ID, err)
		return scrapeCand{}
	}
	items, _ := out["items"].([]any)
	return pickScrapeCand(t, items)
}

// scrapeCover 取候选封面并存盘，返回 coverKey。候选没封面时退回 enrich 链路。
func (a *API) scrapeCover(t *Track, cand scrapeCand) (string, error) {
	if cand.Cover != "" {
		ctx, cancel := context.WithTimeout(context.Background(), coverEnrichImageTimeout)
		defer cancel()
		data, err := coverImageFetch(ctx, cand.Cover)
		if err == nil && len(data) >= coverEnrichMinBytes {
			if key := a.covers.Put(data); key != "" {
				return key, nil
			}
		}
	}
	if a.online == nil {
		return "", fmt.Errorf("候选没有可用封面")
	}
	key, _, err := a.fetchCoverForKey(coverCandidate{ID: t.ID, Title: t.Title, Artist: t.Artist})
	if err != nil {
		return "", err
	}
	if key == "" {
		return "", fmt.Errorf("候选没有可用封面")
	}
	return key, nil
}

// scrapeLyric 抓一份歌词落到 lyricDir/<id>.lrc 并挂到曲目上，返回词来自哪个源。
func (a *API) scrapeLyric(t *Track) (string, error) {
	text, src := scrapeLyricFetch(a, t)
	if !lyricUsable(text) {
		return "", fmt.Errorf("源站没有可用歌词")
	}
	dir := a.lyricDir()
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return src, fmt.Errorf("建歌词目录: %w", err)
	}
	name := t.ID + ".lrc"
	path := filepath.Join(dir, name)
	// 原子写：和后台抓词那条路一样，避免并发写同一个 <id>.lrc 留下残缺文件。
	if err := writeFileAtomic(dir, name, []byte(text), 0o644); err != nil {
		return src, fmt.Errorf("写歌词文件: %w", err)
	}
	a.attachLyric(t, path, text)
	return src, nil
}

// scrapeOne 刮一首歌：返回 {id,title,artist,candidate,applied[],skipped[],errors[]}。
// applied 是真正改了的字段，skipped 是 [字段, 原因] 对，errors 同理。
// dry=true 时照样走一遍找候选和比对，但一个字都不写库、不下载、不抓词，
// 让「预检」能显示「会改成什么、来自哪个源」而不是只把歌名复述一遍。
func (a *API) scrapeOne(id string, want map[string]bool, overwrite, dry bool) map[string]any {
	t := a.db.Track(id)
	out := map[string]any{"id": id}
	if t == nil {
		out["errors"] = [][]string{{"", "曲目不存在"}}
		return out
	}
	out["title"] = t.Title
	out["artist"] = t.Artist
	applied := [][]string{}
	skipped := [][]string{}
	errs := [][]string{}
	// sources: 字段 → 这次的值是谁给的（kugou/netease/lx:<脚本名>/enrich…）。
	// 界面上据此显示「网易」「洛雪·xxx」，让用户知道刮来的东西出自哪。
	sources := map[string]string{}
	add := func(dst *[][]string, f, why string) {
		*dst = append(*dst, []string{f, why})
	}

	needCand := want["cover"] || want["album"] || want["artist"] || want["year"] || want["genre"]
	cand := scrapeCand{}
	if needCand {
		cand = scrapeCandLookup(a, t)
		if !cand.Hit {
			for _, f := range scrapeFieldOrder {
				if want[f] && f != "lyric" {
					add(&skipped, f, "找不到候选")
				}
			}
		} else {
			out["candidate"] = strings.TrimSpace(cand.Name + " - " + cand.Singer)
		}
	}
	markSrc := func(field string) {
		if cand.Source != "" {
			sources[field] = cand.Source
		}
	}

	// 封面
	if want["cover"] && cand.Hit {
		if t.HasCover && t.CoverKey != "" && !overwrite {
			add(&skipped, "cover", "已有封面")
		} else if dry {
			if cand.Cover != "" {
				add(&applied, "cover", "待下载")
				markSrc("cover")
			} else {
				add(&skipped, "cover", "候选没有封面")
			}
		} else if key, err := a.scrapeCover(t, cand); err != nil {
			add(&errs, "cover", err.Error())
		} else if a.db.setTrackCover(id, key) {
			add(&applied, "cover", key)
			markSrc("cover")
		}
	}

	// 专辑
	if want["album"] && cand.Hit {
		switch {
		case cand.Album == "":
			add(&skipped, "album", "候选没有专辑名")
		case strings.TrimSpace(t.Album) == cand.Album:
			add(&skipped, "album", "已经是这个专辑")
		case t.Album != "" && !overwrite:
			add(&skipped, "album", "已有专辑："+t.Album)
		case dry:
			add(&applied, "album", cand.Album)
			markSrc("album")
		case a.db.setTrackAlbum(id, cand.Album):
			add(&applied, "album", cand.Album)
			markSrc("album")
		default:
			add(&errs, "album", "写库失败")
		}
	}

	// 歌手
	if want["artist"] && cand.Hit {
		switch {
		case cand.Singer == "":
			add(&skipped, "artist", "候选没有歌手名")
		case strings.TrimSpace(t.Artist) == cand.Singer:
			add(&skipped, "artist", "已经是这个歌手")
		case t.Artist != "" && !overwrite:
			add(&skipped, "artist", "已有歌手："+t.Artist)
		case dry:
			add(&applied, "artist", cand.Singer)
			markSrc("artist")
		case a.db.setTrackMeta(id, func(x *Track) bool {
			if x.Artist == cand.Singer {
				return false
			}
			x.Artist = cand.Singer
			return true
		}):
			add(&applied, "artist", cand.Singer)
			markSrc("artist")
		default:
			add(&errs, "artist", "写库失败")
		}
	}

	// 年份
	if want["year"] && cand.Hit {
		switch {
		case cand.Year <= 0:
			add(&skipped, "year", "源未提供年份")
		case t.Year == cand.Year:
			add(&skipped, "year", "已经是这个年份")
		case t.Year > 0 && !overwrite:
			add(&skipped, "year", "已有年份："+strconv.Itoa(t.Year))
		case dry:
			add(&applied, "year", strconv.Itoa(cand.Year))
			markSrc("year")
		case a.db.setTrackMeta(id, func(x *Track) bool {
			if x.Year == cand.Year {
				return false
			}
			x.Year = cand.Year
			return true
		}):
			add(&applied, "year", strconv.Itoa(cand.Year))
			markSrc("year")
		default:
			add(&errs, "year", "写库失败")
		}
	}

	// 曲风
	if want["genre"] && cand.Hit {
		switch {
		case cand.Genre == "":
			add(&skipped, "genre", "源未提供曲风")
		case strings.TrimSpace(t.Genre) == cand.Genre:
			add(&skipped, "genre", "已经是这个曲风")
		case t.Genre != "" && !overwrite:
			add(&skipped, "genre", "已有曲风："+t.Genre)
		case dry:
			add(&applied, "genre", cand.Genre)
			markSrc("genre")
		case a.db.setTrackMeta(id, func(x *Track) bool {
			if x.Genre == cand.Genre {
				return false
			}
			x.Genre = cand.Genre
			return true
		}):
			add(&applied, "genre", cand.Genre)
			markSrc("genre")
		default:
			add(&errs, "genre", "写库失败")
		}
	}

	// 歌词
	if want["lyric"] {
		have := ""
		if t.LyricPath != "" {
			have = readLyricFile(t.LyricPath)
		}
		if lyricUsable(have) && !overwrite {
			add(&skipped, "lyric", "已有歌词")
		} else if dry {
			// 预检不联网抓词，所以这里没有来源可报，只说「会去抓」
			add(&applied, "lyric", "待抓取")
		} else if src, err := a.scrapeLyric(t); err != nil {
			add(&errs, "lyric", err.Error())
		} else {
			add(&applied, "lyric", "已写入")
			if src != "" {
				sources["lyric"] = src
			}
		}
	}

	out["applied"] = applied
	out["skipped"] = skipped
	out["errors"] = errs
	out["source"] = cand.Source
	out["sources"] = sources
	return out
}

func (a *API) handleScrape(w http.ResponseWriter, r *http.Request) {
	var in struct {
		IDs       []string `json:"ids"`
		Fields    []string `json:"fields"`
		Overwrite bool     `json:"overwrite"`
		DryRun    bool     `json:"dryRun"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "参数错误")
		return
	}
	want := map[string]bool{}
	for _, f := range in.Fields {
		f = strings.ToLower(strings.TrimSpace(f))
		if _, ok := scrapeFields[f]; !ok {
			writeErr(w, 400, "不支持的字段："+f)
			return
		}
		want[f] = true
	}
	if len(want) == 0 {
		writeErr(w, 400, "至少选一项要刮的信息")
		return
	}
	ids := make([]string, 0, len(in.IDs))
	seen := map[string]bool{}
	for _, id := range in.IDs {
		id = strings.TrimSpace(id)
		if id == "" || seen[id] {
			continue
		}
		seen[id] = true
		ids = append(ids, id)
	}
	if len(ids) == 0 {
		writeErr(w, 400, "没有选中曲目")
		return
	}
	if len(ids) > scrapeMaxTracks {
		writeErr(w, 400, fmt.Sprintf("一次最多 %d 首，请分批", scrapeMaxTracks))
		return
	}
	if in.DryRun {
		out := make([]map[string]any, 0, len(ids))
		dryTouched := 0
		deadline := time.Now().Add(scrapeRequestBudget)
		stopped := ""
		for _, id := range ids {
			// 预检同样要联网找候选，超预算/客户端断开就不往下跑了。
			if s := scrapeStop(r, deadline); s != "" {
				stopped = s
				break
			}
			// 预检也要真去找候选、真去比对，否则界面上只有歌名，
			// 用户根本看不出「这次会改哪些字段、值来自哪个源」。
			res := a.scrapeOne(id, want, in.Overwrite, true)
			if n, ok := res["applied"].([][]string); ok && len(n) > 0 {
				dryTouched++
			}
			out = append(out, res)
		}
		// 没轮到的要说清楚，否则用户只看到「会改几首」，不知道还有一批没跑。
		for _, id := range ids[len(out):] {
			out = append(out, map[string]any{"id": id, "errors": [][]string{{"", stopped + "，未处理"}}})
		}
		writeJSON(w, 200, map[string]any{
			"dryRun": true, "total": len(out), "touched": dryTouched,
			"fields": in.Fields, "results": out, "stopped": stopped,
		})
		return
	}

	results := make([]map[string]any, 0, len(ids))
	touched := 0
	deadline := time.Now().Add(scrapeRequestBudget)
	stopped := ""
	for _, id := range ids {
		if s := scrapeStop(r, deadline); s != "" {
			stopped = s
			break
		}
		res := a.scrapeOne(id, want, in.Overwrite, false)
		if n, ok := res["applied"].([][]string); ok && len(n) > 0 {
			touched++
		}
		results = append(results, res)
	}
	for _, id := range ids[len(results):] {
		results = append(results, map[string]any{"id": id, "errors": [][]string{{"", stopped + "，未处理"}}})
	}
	// 专辑/歌手墙是按曲目重新归并出来的，改完必须重建一次索引，
	// 否则界面上还是旧的分组（改名后凭空多出一个新专辑）。
	if touched > 0 {
		a.db.Reindex()
	}
	fields := make([]string, 0, len(want))
	for _, f := range scrapeFieldOrder {
		if want[f] {
			fields = append(fields, scrapeFields[f])
		}
	}
	writeJSON(w, 200, map[string]any{
		"total":   len(results),
		"touched": touched,
		"fields":  fields,
		"results": results,
		"stopped": stopped,
	})
}
