package main

// 歌词按需抓取：以前 compatLyric / handleLyric 只读 t.LyricPath，
// 扫不到内嵌歌词的曲目（绝大多数下载曲）在官方客户端里就是「没有歌词」。
// 这里补一条在线兜底链路，命中后落盘到 <data>/lyrics/<id>.lrc 并回填 LyricPath，
// 下次直接读文件，不再联网。

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"time"
)

// 找不到就记一笔，5 分钟内不再为同一首曲子联网（列表里滚动/反复点开很常见）。
const lyricMissTTL = 5 * time.Minute

var (
	lyricMissMu sync.Mutex
	lyricMiss   = map[string]time.Time{}
)

func lyricMissed(key string) bool {
	lyricMissMu.Lock()
	defer lyricMissMu.Unlock()
	until, ok := lyricMiss[key]
	if !ok {
		return false
	}
	if time.Now().After(until) {
		delete(lyricMiss, key)
		return false
	}
	return true
}

func markLyricMiss(key string) {
	lyricMissMu.Lock()
	lyricMiss[key] = time.Now().Add(lyricMissTTL)
	lyricMissMu.Unlock()
}

func readLyricFile(path string) string {
	if path == "" {
		return ""
	}
	b, err := os.ReadFile(path)
	if err != nil {
		return ""
	}
	return string(b)
}

// lyricUsable 过滤「纯音乐，请欣赏」「暂无歌词」这类占位文案。
func lyricUsable(s string) bool {
	t := strings.TrimSpace(s)
	if len([]rune(t)) < 12 {
		return false
	}
	if strings.Contains(t, "纯音乐") && !strings.Contains(t, "[") {
		return false
	}
	return true
}

func (a *API) lyricDir() string {
	return filepath.Join(a.db.Dir(), "lyrics")
}

// lyricForTrack 返回曲目歌词（先本地文件，再在线抓取），没有就返回空串。
func (a *API) lyricForTrack(t *Track) string {
	if t == nil {
		return ""
	}
	if s := readLyricFile(t.LyricPath); lyricUsable(s) {
		return s
	}
	// 同目录同名 .lrc 也算本地命中（扫描时可能没来得及关联）。
	if t.Path != "" {
		side := strings.TrimSuffix(t.Path, filepath.Ext(t.Path)) + ".lrc"
		if s := readLyricFile(side); lyricUsable(s) {
			a.attachLyric(t, side, s)
			return s
		}
	}
	if lyricMissed(t.ID) {
		return ""
	}
	// 联网抓词最多让客户端等 3.5s：抓得到就直接返回；抓不到就让 goroutine 继续跑完
	// 并落盘，下次打开歌词页就是本地的了（源站慢的时候不至于卡住整个歌词页）。
	done := make(chan string, 1)
	go func() {
		// panic 时也必须往 done 送一个值：否则调用方的 select 会白等到 3.5s 超时，
		// 而未捕获的 panic 还会直接把整个进程带走。
		defer func() {
			if r := recover(); r != nil {
				logPanic("lyric-fetch "+t.ID, r)
				done <- ""
			}
		}()
		ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
		defer cancel()
		text, _ := a.fetchLyricOnline(ctx, t.Title, t.Artist)
		if !lyricUsable(text) {
			markLyricMiss(t.ID)
			done <- ""
			return
		}
		path := filepath.Join(a.lyricDir(), t.ID+".lrc")
		if err := os.MkdirAll(a.lyricDir(), 0o755); err == nil {
			if werr := os.WriteFile(path, []byte(text), 0o644); werr == nil {
				a.attachLyric(t, path, text)
			}
		}
		done <- text
	}()
	select {
	case text := <-done:
		return text
	case <-time.After(3500 * time.Millisecond):
		markLyricMiss(t.ID)
		return ""
	}
}

// attachLyric 把歌词落到曲目上并持久化，后续请求直接命中文件。
func (a *API) attachLyric(t *Track, path, text string) {
	if t == nil || !lyricUsable(text) {
		return
	}
	if t.LyricPath != path {
		t.LyricPath = path
		a.db.UpsertTrack(t)
	}
}

// fetchLyricOnline 依次尝试：本地 sidecar → 酷狗 → 网易。
func (a *API) fetchLyricOnline(ctx context.Context, name, singer string) (string, string) {
	name = strings.TrimSpace(name)
	singer = strings.TrimSpace(singer)
	if name == "" {
		return "", ""
	}
	// 第一轮用原歌名；「莫问归期 (超燃节奏版)」这种带版本后缀的，源站歌词库里
	// 往往只有主干名，剥掉括号/破折号后缀再试一次。
	if base := lyricCleanName(name); base != "" && base != name {
		if s, src := a.fetchLyricOnce(ctx, name, singer); lyricUsable(s) {
			return s, src
		}
		return a.fetchLyricOnce(ctx, base, singer)
	}
	return a.fetchLyricOnce(ctx, name, singer)
}

// lyricCleanName 去掉括号版本后缀与「A - B」里的前半段，得到歌词库里的主干名。
func lyricCleanName(name string) string {
	s := strings.TrimSpace(name)
	if i := strings.IndexAny(s, "(（[【"); i > 0 {
		s = strings.TrimSpace(s[:i])
	}
	if i := strings.Index(s, " - "); i > 0 {
		s = strings.TrimSpace(s[:i])
	}
	s = strings.Trim(s, "-–— ")
	return s
}

func (a *API) fetchLyricOnce(ctx context.Context, name, singer string) (string, string) {
	kw := strings.TrimSpace(name + " " + singer)
	if a.online != nil {
		q := url.Values{}
		q.Set("name", name)
		if singer != "" {
			q.Set("singer", singer)
		}
		q.Set("lyric", "1")
		var out map[string]any
		// sidecar 的 /enrich 会去逐个源试，慢的时候吃满整个预算；
		// 给它 4s，剩下的时间留给酷狗/网易直连。
		sctx, cancel := context.WithTimeout(ctx, 4*time.Second)
		err := a.online.do(sctx, "GET", "/enrich", q, nil, &out)
		cancel()
		if err == nil {
			if s, _ := out["lyric"].(string); lyricUsable(s) {
				return s, "sidecar"
			}
		}
	}
	if s := kugouLyric(ctx, kw, name); lyricUsable(s) {
		return s, "kugou"
	}
	if s := neteaseLyric(ctx, kw, name); lyricUsable(s) {
		return s, "netease"
	}
	return "", ""
}

// 歌词接口的 URL 由上游响应里的 id 拼出（酷我/酷狗的下载地址也来自响应），
// 因此同样过 netguard：连接期 IP 复检 + 逐跳重定向复检。
var lyricClient = newGuardedClient(10 * time.Second)

const lyricUA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36"

func lyricGet(ctx context.Context, rawURL string, header map[string]string) ([]byte, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, rawURL, nil)
	if err != nil {
		return nil, err
	}
	req.Header.Set("User-Agent", lyricUA)
	for k, v := range header {
		req.Header.Set(k, v)
	}
	resp, err := lyricClient.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	return io.ReadAll(io.LimitReader(resp.Body, 1<<20))
}

// kugouLyric 走公开的 krcs 搜索 + 下载接口，返回 LRC 文本。
func kugouLyric(ctx context.Context, keyword, wantName string) string {
	raw := "https://krcs.kugou.com/search?ver=1&man=yes&client=mobi&keyword=" +
		url.QueryEscape(keyword) + "&duration=&hash="
	body, err := lyricGet(ctx, raw, map[string]string{"Referer": "https://www.kugou.com/"})
	if err != nil {
		return ""
	}
	var res struct {
		Candidates []struct {
			ID        string `json:"id"`
			AccessKey string `json:"accesskey"`
			Song      string `json:"song"`
			Singer    string `json:"singer"`
		} `json:"candidates"`
	}
	if json.Unmarshal(body, &res) != nil || len(res.Candidates) == 0 {
		return ""
	}
	best := res.Candidates[0]
	for _, c := range res.Candidates {
		if strings.Contains(c.Song, wantName) {
			best = c
			break
		}
	}
	dl := "https://lyrics.kugou.com/download?ver=1&client=pc&id=" + url.QueryEscape(best.ID) +
		"&accesskey=" + url.QueryEscape(best.AccessKey) + "&fmt=lrc&charset=utf8"
	raw2, err := lyricGet(ctx, dl, map[string]string{"Referer": "https://www.kugou.com/"})
	if err != nil {
		return ""
	}
	var got struct {
		Content string `json:"content"`
		Fmt     string `json:"fmt"`
	}
	if json.Unmarshal(raw2, &got) != nil || got.Content == "" {
		return ""
	}
	dec, err := base64.StdEncoding.DecodeString(got.Content)
	if err != nil {
		return ""
	}
	return string(dec)
}

// neteaseLyric 搜一首再取词；只在酷狗没给的时候用。
func neteaseLyric(ctx context.Context, keyword, wantName string) string {
	form := url.Values{}
	form.Set("s", keyword)
	form.Set("type", "1")
	form.Set("limit", "5")
	req, err := http.NewRequestWithContext(ctx, http.MethodPost,
		"http://music.163.com/api/search/get", strings.NewReader(form.Encode()))
	if err != nil {
		return ""
	}
	req.Header.Set("User-Agent", lyricUA)
	req.Header.Set("Content-Type", "application/x-www-form-urlencoded")
	req.Header.Set("Referer", "https://music.163.com/")
	resp, err := lyricClient.Do(req)
	if err != nil {
		return ""
	}
	body, _ := io.ReadAll(io.LimitReader(resp.Body, 1<<20))
	resp.Body.Close()
	var res struct {
		Result struct {
			Songs []struct {
				ID   int64  `json:"id"`
				Name string `json:"name"`
			} `json:"songs"`
		} `json:"result"`
	}
	if json.Unmarshal(body, &res) != nil || len(res.Result.Songs) == 0 {
		return ""
	}
	id := res.Result.Songs[0].ID
	for _, s := range res.Result.Songs {
		if s.Name == wantName {
			id = s.ID
			break
		}
	}
	raw := "http://music.163.com/api/song/lyric?id=" + strconv.FormatInt(id, 10) + "&lv=1&kv=1&tv=-1"
	b2, err := lyricGet(ctx, raw, map[string]string{"Referer": "https://music.163.com/"})
	if err != nil {
		return ""
	}
	var got struct {
		Lrc struct {
			Lyric string `json:"lyric"`
		} `json:"lrc"`
	}
	if json.Unmarshal(b2, &got) != nil {
		return ""
	}
	return got.Lrc.Lyric
}
