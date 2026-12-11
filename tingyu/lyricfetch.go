package main

// 歌词按需抓取：以前 compatLyric / handleLyric 只读 t.LyricPath，
// 扫不到内嵌歌词的曲目（绝大多数下载曲）在官方客户端里就是「没有歌词」。
// 这里补一条在线兜底链路，命中后落盘到 <data>/lyrics/<id>.lrc 并回填 LyricPath，
// 下次直接读文件，不再联网。

import (
	"bytes"
	"context"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"io"
	"math"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"sort"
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

// lyricMissClear 清掉 miss：本地已经有整首词时，「这首没词」这个结论就不成立了，
// 留着它会让下一次请求在 5 分钟内继续返回空。
func lyricMissClear(key string) {
	lyricMissMu.Lock()
	delete(lyricMiss, key)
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
	return a.lyricForTrackBudget(t, lyricPageBudget)
}

// lyricForTrackBudget 同 lyricForTrack，但可以指定「这次愿意为联网等多久」。
// 官方客户端拿词时容忍度比网页高（它整页就等这一件事），所以那边给更长的预算，
// 否则 3.5 秒一到就回空列表，客户端只会显示「暂无歌词」——而词其实下一秒就落盘了。
func (a *API) lyricForTrackBudget(t *Track, budget time.Duration) string {
	if t == nil {
		return ""
	}
	cached := readLyricFile(t.LyricPath)
	// 落盘的词里带一行内部标记 [ty-src:<秒>]，记着「这份词对应那一版音频多长」。
	// 读的时候按本地音频时长重排时间轴：DJ 版/剪辑版比原版长或短时，
	// 不重排客户端就会「词比唱的快半句」，也就是用户说的「歌词进度不同步」。
	cached = lyricApplyTime(cached, float64(t.Duration))
	// 自己抓来落盘的词（<data>/lyrics 下）要核对 [ti:]/[ar:]：老版本抓错过版本，
	// 不过这一关会一直把「游京(繁华版)」的词发给「游京(奋斗进行曲)」。
	// 随音频文件的 .lrc 是用户自己带的，直接信。
	trusted := true
	if strings.HasPrefix(t.LyricPath, a.lyricDir()) {
		trusted = lyricMatches(cached, t.Title, t.Artist)
	}
	if lyricUsable(cached) && lyricRich(cached) && trusted {
		return cached
	}
	// 按曲目 id 落盘的词也要认：扫描或早期抓取把词写进了 <data>/lyrics/<id>.lrc，
	// 但 LyricPath 没回填（比如 attachLyric 之后又重扫了一次），这时只看 LyricPath
	// 会当成「没词」，再配上 miss 缓存就永远返回空——客户端就一直是「暂无歌词」。
	byID := filepath.Join(a.lyricDir(), t.ID+".lrc")
	// 版本后缀不一致但主干同名也算这首歌的词（「游京 (繁华版)」的词发给
	// 「游京 (奋斗进行曲)」虽然编曲不同，但比「暂无歌词」有用；时间轴那边
	// 会按音频时长重排）。以前只认完全匹配，结果自己抓的词永远被自己否掉。
	if s := readLyricFile(byID); lyricUsable(s) && lyricRich(s) &&
		(lyricMatches(s, t.Title, t.Artist) || lyricSameBaseTitle(s, t.Title)) {
		s = lyricApplyTime(s, float64(t.Duration))
		a.attachLyric(t, byID, s)
		lyricMissClear(t.ID)
		return s
	}
	// 同目录同名 .lrc 也算本地命中（扫描时可能没来得及关联）。
	sideText := ""
	if t.Path != "" {
		side := strings.TrimSuffix(t.Path, filepath.Ext(t.Path)) + ".lrc"
		if s := readLyricFile(side); lyricUsable(s) {
			// 跟音频放在一起的 .lrc 是用户/抓取方自己带的，哪怕只有两句也算
			// 「这首歌的词」——以前为了躲网络残片，把这种本地文件也压到兜底，
			// 结果联网来的另一版本词（比如只有副歌的那种）反而盖过了它。
			// 但同目录文件也可能是早期按歌名搜错版本留下的（「游京 (繁华版)」
			// 就落在「游京 (奋斗进行曲)」旁边），所以仍要过一遍 [ti:]/[ar:]。
			if lyricMatches(s, t.Title, t.Artist) {
				s = lyricApplyTime(s, float64(t.Duration))
				a.attachLyric(t, side, s)
				return s
			}
			if sideText == "" {
				sideText = lyricApplyTime(s, float64(t.Duration))
			}
		}
	}
	fallback := cached
	if fallback == "" {
		fallback = sideText
	}
	if !a.lyricEnrichOn() {
		return cachedFallback(fallback)
	}
	path := filepath.Join(a.lyricDir(), t.ID+".lrc")
	if text := a.lyricFetchBudget(t.ID, t.Title, t.Artist, float64(t.Duration), path, budget); lyricUsable(text) {
		// 歌词库里那一版的时长跟本地音频不一致时（DJ 版、0.8x、剪辑版很常见），
		// 客户端会「词比唱的快/慢」：按两边时长比对后重排时间轴再发出去。
		text = lyricApplyTime(text, float64(t.Duration))
		a.attachLyric(t, path, text)
		return text
	}
	return cachedFallback(fallback)
}

// lyricRich 判断一份词是不是「整首」：酷狗列表里的第三方残片只有两三行，
// 命中它会让人以为这首歌只有两句词。行首带时间戳的行够多才算整首。
func lyricRich(s string) bool {
	lines := 0
	for _, ln := range strings.Split(s, "\n") {
		if strings.HasPrefix(strings.TrimSpace(ln), "[") && strings.Contains(ln, "]") {
			if lines++; lines >= 8 {
				return true
			}
		}
	}
	return false
}

// cachedFallback：联网也拿不到时，有残片总比没有强。
func cachedFallback(s string) string {
	if lyricUsable(s) {
		return s
	}
	return ""
}

// lyricPageBudget 是「页面/客户端等得起」的联网预算：抓得到就直接给，
// 抓不到就让后台 goroutine 继续跑完并落盘，下次打开就是本地词。
const lyricPageBudget = 3500 * time.Millisecond

// lyricEnrichOn 表示允许按需联网抓词（设置项 lyricEnrichOff 是「关掉自动补词」）。
func (a *API) lyricEnrichOn() bool {
	return !a.db.Settings().LyricEnrichOff
}

// lyricFetchBudget 后台抓一次词，最多等 budget；成功则落盘到 savePath。
// 抓不到会写 miss 键，短时间内同一首不再重复联网。
func (a *API) lyricFetchBudget(key, name, singer string, wantDur float64, savePath string, budget time.Duration) string {
	if lyricMissed(key) {
		return ""
	}
	done := make(chan string, 1)
	go func() {
		// panic 时也必须往 done 送一个值：否则调用方的 select 会白等满整个预算，
		// 而未捕获的 panic 还会直接把整个进程带走。
		defer func() {
			if r := recover(); r != nil {
				logPanic("lyric-fetch "+key, r)
				done <- ""
			}
		}()
		ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
		defer cancel()
		text, _ := a.fetchLyricOnline(ctx, name, singer, wantDur)
		if !lyricUsable(text) {
			markLyricMiss(key)
			done <- ""
			return
		}
		// 搜索结果是按「歌名+歌手」打分的，源站常常把同一首的不同编曲挂在同名条目下，
		// 回来的词 [ti:] 却是另一个版本（「游京 (繁华版)」配「游京 (奋斗进行曲)」），
		// 时间轴对得上、词却是另一套，用户听着就是「歌词不同步」。这里做最后一道校验：
		// 词里的版本标签和曲目对不上，就当这次没抓到，不落盘。
		// 例外：词末时间戳已经贴着音频结尾（差 20 秒以内），说明就是这条音频的词，
		// 只是源站把版本名写成了别的（DJ 版互相翻录很常见），照收。
		if !lyricMatches(text, name, singer) {
			last := lyricLastStamp(text)
			fits := wantDur > 0 && last > 0 && last >= wantDur-20 && last <= wantDur+10
			if !fits {
				logf("[lyric] %s 抓到的词是另一个版本（[ti:%s]，词末 %.1fs / 音频 %.0fs），丢弃",
					name, lrcTag(text, "ti"), last, wantDur)
				done <- ""
				return
			}
			logf("[lyric] %s 词末 %.1fs 与音频 %.0fs 吻合，接受版本名不同的词（[ti:%s]）",
				name, last, wantDur, lrcTag(text, "ti"))
		}
		if savePath != "" {
			// 原子写：同一首被两个请求同时抓时，固定名字的直写会互相覆盖，
			// 读的人可能拿到写了一半的词（后台那次超时返回后还会继续写）。
			_ = writeFileAtomic(filepath.Dir(savePath), filepath.Base(savePath), []byte(text), 0o644)
		}
		done <- text
	}()
	select {
	case text := <-done:
		return text
	case <-time.After(budget):
		// 超时只是「这次没等到」，不是「这首没有词」：别写 miss，
		// 否则源站慢一下就让客户端在 5 分钟内一直看不到歌词。
		// 后台那次还会继续跑完并落盘，下次请求直接命中文件。
		return ""
	}
}

// lyricForName 给「只有歌名+歌手、没有曲目行」的请求抓词：
// Subsonic 的 getLyrics 就是这种形态，官方客户端对远程曲目也一样。
// 结果按「歌名|歌手」哈希落盘，同一首再问直接读文件。
func (a *API) lyricForName(name, singer string) string {
	name = strings.TrimSpace(name)
	singer = strings.TrimSpace(singer)
	if name == "" || !a.lyricEnrichOn() {
		return ""
	}
	sum := sha1hex("lyric|" + name + "|" + singer)
	path := filepath.Join(a.lyricDir(), "name_"+sum[:16]+".lrc")
	cached := readLyricFile(path)
	cached = lyricApplyTime(cached, 0)
	// 残片（只有两三行）不再当成命中：重新抓一次，抓不到才退回残片。
	// 另外要核对 [ti:]/[ar:]：早期按「歌名 歌手」搜到的别的版本（比如
	// 游京(繁华版) vs 游京(奋斗进行曲)）已经被落盘，留着会让客户端一直显示错词。
	if lyricUsable(cached) && lyricRich(cached) && lyricMatches(cached, name, singer) {
		return cached
	}
	if text := a.lyricFetchBudget("name:"+sum[:16], name, singer, 0, path, lyricPageBudget); lyricUsable(text) {
		text = lyricApplyTime(text, 0)
		return text
	}
	return cachedFallback(cached)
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
// wantDur 是本地音频时长（秒，0=不知道）：只用来挑「同一版」的词。
func (a *API) fetchLyricOnline(ctx context.Context, name, singer string, wantDur float64) (string, string) {
	name = strings.TrimSpace(name)
	singer = strings.TrimSpace(singer)
	if name == "" {
		return "", ""
	}
	// 「莫问归期 (超燃节奏版)」这种带版本后缀的，歌词库里往往只有主干名那一版，
	// 所以原歌名和主干名都要问。只在原歌名失败后才问主干名是不够的：原歌名
	// 能拿到词但拿到的是别的版本（酷狗没有时长，判断不了对不对），这时还得
	// 有时间长能对上的主干名那版来比一比——「游京(奋斗进行曲)」就是这样。
	base := lyricCleanName(name)
	if base == "" || base == name {
		return a.fetchLyricOnce(ctx, name, singer, wantDur)
	}
	type res struct {
		text string
		src  string
		dur  float64
	}
	var got [2]res
	var wg sync.WaitGroup
	wg.Add(2)
	go func() {
		defer wg.Done()
		text, src := a.fetchLyricOnce(ctx, name, singer, wantDur)
		got[0] = res{text, src, lyricMarkedDur(text)}
	}()
	go func() {
		defer wg.Done()
		text, src := a.fetchLyricOnce(ctx, base, singer, wantDur)
		got[1] = res{text, src, lyricMarkedDur(text)}
	}()
	wg.Wait()
	pick := -1
	// 时长对得上优先，其次行数多的优先。
	score := func(r res) int {
		if !lyricUsable(r.text) {
			return -(1 << 30)
		}
		sc := lyricScore(r.text)
		if wantDur > 0 && r.dur > 0 && math.Abs(r.dur-wantDur) <= 2 {
			sc += 60
		}
		return sc
	}
	if s0, s1 := score(got[0]), score(got[1]); s1 > s0 {
		pick = 1
	} else if s0 > -(1 << 30) {
		pick = 0
	}
	if pick < 0 {
		return "", ""
	}
	return got[pick].text, got[pick].src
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

func (a *API) fetchLyricOnce(ctx context.Context, name, singer string, wantDur float64) (string, string) {
	kw := strings.TrimSpace(name + " " + singer)
	// 顺序：酷狗 → 网易 → sidecar。
	// 以前 sidecar 排第一、给 4s，而页面预算只有 3.5s，慢一点的歌整个预算
	// 都被 sidecar 吃掉，酷狗根本没机会跑（「晴天」就是这样一直没词）。
	// 酷狗直连 200~300ms 就有结果，放前面；sidecar 兜底只留 1.2s。
	//
	// 「可用」之外还要「够整」：有的源对某些曲目只回四五句（Mojito 就是），
	// 以前拿到就返回，客户端只好对着半截词滚。现在先记下这类短的当兜底，
	// 继续问下一个源；全都只有残片才发残片。
	var best, bestSrc string
	// bestDur 是「这份词对应那一版音频」的时长（秒，仅 QQ 会给）；跟本地音频
	// 不一致时用它把时间轴缩放到本地音频，否则歌词和歌声会越走越偏。
	bestDur := 0.0
	bestScore := -(1 << 30)
	try := func(s, src string, srcDur float64) bool {
		if !lyricUsable(s) || !lyricMatches(s, name, singer) {
			return false
		}
		sc := lyricScore(s)
		// 时长对得上 = 就是这一版的词：DJ 版/剪辑版的原版词时间轴会整段错位，
		// 所以「时长吻合」比「行数多一点」更能说明对不对。
		if wantDur > 0 && srcDur > 0 && math.Abs(srcDur-wantDur) <= 2 {
			sc += 60
		}
		if sc > bestScore || (best == "" && len(s) > 0) {
			best, bestSrc, bestDur = s, src, srcDur
			bestScore = sc
		}
		// 「够好」= 行数够多、从开头就进词、也不是翻唱引流词。
		// 够好才允许提前收工；否则继续问下一个源，最后按分数取最好的一份。
		return lyricRich(s) && !lyricThin(s) && !lyricJunk(s) && lyricStampCount(s) >= 40
	}
	// 酷狗和 QQ 都问一遍再决定：酷狗对「稻香」只回副歌版（38 行、从副歌开始），
	// QQ 有专辑原词，只问一个源就会把副歌版当成答案交出去。
	// 两家并发去问，串行要多花一倍时间（实测 2.3s → 1.2s），页面预算只有 3.5s。
	type one struct {
		text string
		src  string
		dur  float64
	}
	var got [2]one
	var wg sync.WaitGroup
	wg.Add(2)
	go func() { defer wg.Done(); got[0] = one{kugouLyric(ctx, kw, name, singer), "kugou", 0} }()
	go func() {
		defer wg.Done()
		text, dur := qqLyric(ctx, kw, name, singer)
		got[1] = one{text, "qq", dur}
	}()
	wg.Wait()
	kugouOK := try(got[0].text, got[0].src, got[0].dur)
	qqOK := try(got[1].text, got[1].src, got[1].dur)
	if kugouOK || qqOK {
		return lyricMarkSource(best, bestDur), bestSrc
	}
	if try(neteaseLyric(ctx, kw, name, singer), "netease", 0) {
		return lyricMarkSource(best, bestDur), bestSrc
	}
	if a.online != nil {
		q := url.Values{}
		q.Set("name", name)
		if singer != "" {
			q.Set("singer", singer)
		}
		q.Set("lyric", "1")
		var out map[string]any
		sctx, cancel := context.WithTimeout(ctx, 1200*time.Millisecond)
		err := a.online.do(sctx, "GET", "/enrich", q, nil, &out)
		cancel()
		if err == nil {
			if s, _ := out["lyric"].(string); try(s, "sidecar", 0) {
				return lyricMarkSource(best, bestDur), bestSrc
			}
		}
	}
	return lyricMarkSource(best, bestDur), bestSrc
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

// lyricPost 与 lyricGet 同一套护栏，给 QQ 榜单这种只认 POST JSON 的接口用。
func lyricPost(ctx context.Context, rawURL string, header map[string]string, body []byte) ([]byte, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, rawURL, bytes.NewReader(body))
	if err != nil {
		return nil, err
	}
	req.Header.Set("User-Agent", lyricUA)
	req.Header.Set("Content-Type", "application/json")
	for k, v := range header {
		req.Header.Set(k, v)
	}
	resp, err := lyricClient.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	return io.ReadAll(io.LimitReader(resp.Body, 4<<20))
}

// kugouLyric 走公开的 krcs 搜索 + 下载接口，返回 LRC 文本。
// 关键词要试几种写法：有的歌只认「歌名 歌手」，有的只认「歌手 - 歌名」，
// 「晴天 周杰伦」这种在酷狗是零候选，换成「晴天」才有。
func kugouLyric(ctx context.Context, keyword, wantName, wantSinger string) string {
	keys := []string{strings.TrimSpace(keyword)}
	if parts := strings.Fields(keyword); len(parts) >= 2 {
		name := parts[0]
		singer := strings.Join(parts[1:], " ")
		// 「歌手 - 歌名」在酷狗最准，放前面；纯歌名放最后（同名的歌太多）
		keys = append(keys, singer+" - "+name, name+" - "+singer, name)
	}
	// 每个关键词都问一遍，取「行数最多、且不是只剩副歌」的那份。
	// 以前第一个关键词喂出什么都直接返回，酷狗的「稻香」正好只回副歌版，
	// 于是再换关键词也没机会试。
	best, bestScore := "", -(1 << 30)
	for _, k := range keys {
		if strings.TrimSpace(k) == "" {
			continue
		}
		s := kugouSearchOnce(ctx, k, wantName, wantSinger)
		if !lyricUsable(s) || !lyricMatches(s, wantName, wantSinger) {
			continue
		}
		sc := lyricScore(s)
		if sc > bestScore {
			best, bestScore = s, sc
		}
		// 足够整的词就收工，不再为多一两行多打一轮网络。
		if !lyricThin(s) && !lyricJunk(s) && lyricStampCount(s) >= 40 {
			break
		}
	}
	return best
}

// kugouSearchOnce 搜一次、按候选顺序最多下三份，取最长的那份。
// 酷狗列表里常有「第三方歌词」的残片排在最前（只有两行），挑最短的会把
// 一份整词换成两行，所以这里比较长度而不是直接取 candidates[0]。
func kugouSearchOnce(ctx context.Context, keyword, wantName, wantSinger string) string {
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
	// 按「歌名+版本后缀+歌手」打分排序。以前只把「歌名包含目标名」的提到前面，
	// 剩下的照样参与、还取最长的一份，于是「游京(奋斗进行曲)」会拿到
	// 「游京(繁华版)」的词——版本不同、词也不同，客户端显示出来就是"跟歌对不上"。
	type cand struct {
		idx   int
		score int
	}
	ranked := make([]cand, 0, len(res.Candidates))
	for i, c := range res.Candidates {
		if sc := scoreCandidate(c.Song, c.Singer, wantName, wantSinger); sc >= lyricScoreMin {
			ranked = append(ranked, cand{i, sc})
		}
	}
	sort.SliceStable(ranked, func(i, j int) bool { return ranked[i].score > ranked[j].score })
	best := ""
	bestScore := -(1 << 30)
	for n, rc := range ranked {
		if n >= 3 {
			break
		}
		c := res.Candidates[rc.idx]
		dl := "https://lyrics.kugou.com/download?ver=1&client=pc&id=" + url.QueryEscape(c.ID) +
			"&accesskey=" + url.QueryEscape(c.AccessKey) + "&fmt=lrc&charset=utf8"
		raw2, err := lyricGet(ctx, dl, map[string]string{"Referer": "https://www.kugou.com/"})
		if err != nil {
			continue
		}
		var got struct {
			Content string `json:"content"`
			Fmt     string `json:"fmt"`
		}
		if json.Unmarshal(raw2, &got) != nil || got.Content == "" {
			continue
		}
		dec, err := base64.StdEncoding.DecodeString(got.Content)
		if err != nil {
			continue
		}
		// 取「时间戳行数最多」的那份，只剩副歌的（从半中间开始）额外降权：
		// 以前按长度取，结果挑中的是更长的残词（稻香就是 38 行、第一句直接跳到副歌）。
		if s := string(dec); lyricUsable(s) && lyricLooksLikeLyric(s) && lyricMatches(s, wantName, wantSinger) {
			sc := lyricScore(s)
			if sc > bestScore {
				best, bestScore = s, sc
			}
		}
	}
	return best
}

func containsInt(xs []int, v int) bool {
	for _, x := range xs {
		if x == v {
			return true
		}
	}
	return false
}

// neteaseLyric 搜一首再取词；只在酷狗没给的时候用。
func neteaseLyric(ctx context.Context, keyword, wantName, wantSinger string) string {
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
				ID      int64  `json:"id"`
				Name    string `json:"name"`
				Artists []struct {
					Name string `json:"name"`
				} `json:"artists"`
				Album struct {
					Name string `json:"name"`
				} `json:"album"`
			} `json:"songs"`
		} `json:"result"`
	}
	if json.Unmarshal(body, &res) != nil || len(res.Result.Songs) == 0 {
		return ""
	}
	// 以前没对上歌名就直接拿 Songs[0]，于是「游京(奋斗进行曲)」被塞进
	// 「游京(繁华版)」的词。这里改成先打分，一分都拿不到就当作没有，
	// 让客户端显示「无歌词」也比显示另一首歌的词强。
	var id int64
	best := 0
	for _, s := range res.Result.Songs {
		names := make([]string, 0, len(s.Artists))
		for _, a := range s.Artists {
			names = append(names, a.Name)
		}
		if sc := scoreCandidate(s.Name, strings.Join(names, "/"), wantName, wantSinger); sc > best {
			best, id = sc, s.ID
		}
	}
	if id == 0 || best < lyricScoreMin {
		return ""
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

// ---------- 歌名 / 版本 / 歌手 匹配 ----------
//
// 之前只按「歌名包含关系」挑候选、还取最长的一份，结果同名的不同版本互相串词：
// 「游京 (奋斗进行曲)」拿到「游京 (繁华版)」的词，客户端看着就是「歌词跟歌对不上」。
// 下面这套打分把「歌名 + 版本后缀 + 歌手」一起看，低于阈值的候选直接不要——
// 宁可让客户端显示「无歌词」，也不要发另一首歌的词。

// lyricScoreMin 是可接受候选的最低分。
const lyricScoreMin = 50

// normTitle 归一化歌名：小写、去空格与常见标点，全角括号统一成半角。
func normTitle(s string) string {
	var b strings.Builder
	for _, r := range strings.ToLower(strings.TrimSpace(s)) {
		switch r {
		case ' ', '\u3000', '\t', '-', '–', '—', '\u00a0':
			continue
		case '（', '[':
			r = '('
		case '）', ']':
			r = ')'
		case '【':
			r = '('
		case '】':
			r = ')'
		case '《', '》', '"', '\'', '“', '”', '‘', '’', '「', '」':
			continue
		}
		b.WriteRune(r)
	}
	return b.String()
}

// baseTitle 是去掉版本后缀后的主干歌名（「游京 (奋斗进行曲)」→「游京」）。
func baseTitle(s string) string {
	return normTitle(lyricCleanName(s))
}

// versionTag 取第一个括号里的版本描述（「(奋斗进行曲)」→「奋斗进行曲」）。
func versionTag(s string) string {
	i := strings.IndexAny(s, "(（[【")
	if i < 0 {
		return ""
	}
	rest := s[i:]
	j := strings.IndexAny(rest[1:], ")）]】")
	if j < 0 {
		return ""
	}
	return normTitle(rest[1 : 1+j])
}

// scoreCandidate 给一个候选（歌名 + 歌手）打分；返回负数表示绝不能要。
func scoreCandidate(song, singer, wantName, wantSinger string) int {
	sn, wn := normTitle(song), normTitle(wantName)
	if sn == "" || wn == "" {
		return 0
	}
	score := 0
	sb, wb := baseTitle(song), baseTitle(wantName)
	st, wt := versionTag(song), versionTag(wantName)
	switch {
	case sn == wn:
		score = 100
	case sb != "" && sb == wb:
		switch {
		case st == wt:
			score = 80
		case st != "" && wt != "":
			// 同一个主干名、两个不同的版本后缀：词也不同，直接否掉。
			return -1000
		default:
			// 一边有版本后缀、一边没有：算「同一首的另一个版本」，可接受但不优先。
			score = 50
		}
	case sb != "" && (strings.Contains(sn, wb) || strings.Contains(wn, sb)):
		score = 30
	default:
		return 0
	}
	// 版本标签一模一样（都是「奋斗进行曲」）比「同名但没写版本」可信得多：
	// 后者常常挂着另一个编曲的歌词（同名条目下词是繁华版的），听着就是不同步。
	if st != "" && st == wt {
		score += 30
	}
	if strings.TrimSpace(wantSinger) != "" && strings.TrimSpace(singer) != "" {
		if singerMatches(singer, wantSinger) {
			score += 30
		} else {
			score -= 25
		}
	}
	return score
}

// singerMatches 判断候选歌手与目标歌手是否相关（多歌手任一段命中即可）。
func singerMatches(cand, want string) bool {
	c, w := normTitle(cand), normTitle(want)
	if c == "" || w == "" {
		return true
	}
	if strings.Contains(c, w) || strings.Contains(w, c) {
		return true
	}
	for _, p := range strings.FieldsFunc(c, func(r rune) bool {
		return r == '/' || r == ',' || r == '&' || r == '、' || r == ';' || r == '；'
	}) {
		if p != "" && (strings.Contains(w, p) || strings.Contains(p, w)) {
			return true
		}
	}
	return false
}

// lrcTag 读 [ti:...] / [ar:...] 这类头部标签；没有就返回空串。
func lrcTag(text, tag string) string {
	lower := strings.ToLower(text)
	needle := "[" + tag + ":"
	i := strings.Index(lower, needle)
	if i < 0 {
		return ""
	}
	rest := text[i+len(needle):]
	j := strings.IndexByte(rest, ']')
	if j < 0 {
		return ""
	}
	return strings.TrimSpace(rest[:j])
}

// lyricMatches 用 LRC 自带的 [ti:]/[ar:] 反查这份词是不是这首歌的。
// 没有标签时只能放过（酷狗很多词不带标签），由调用方另做形状检查。
func lyricMatches(text, wantName, wantSinger string) bool {
	if strings.TrimSpace(wantName) == "" {
		return true
	}
	if ti := lrcTag(text, "ti"); ti != "" {
		if scoreCandidate(ti, "", wantName, "") < lyricScoreMin {
			return false
		}
	}
	if ar := lrcTag(text, "ar"); ar != "" && strings.TrimSpace(wantSinger) != "" {
		if !singerMatches(ar, wantSinger) {
			return false
		}
	}
	return true
}

// lyricSameBaseTitle 只比主干：忽略「(繁华版)/(奋斗进行曲)/(DJ版)」这类版本后缀。
// 用在「这份词是我们自己抓来落盘的」场景：编曲不同但仍是同一首歌，
// 比直接回「暂无歌词」有用，时间轴那边会按音频时长重排。
func lyricSameBaseTitle(text, wantName string) bool {
	ti := lrcTag(text, "ti")
	if ti == "" || strings.TrimSpace(wantName) == "" {
		return false
	}
	a, b := baseTitle(normTitle(ti)), baseTitle(normTitle(wantName))
	return a != "" && a == b
}

// lyricLastStamp 返回歌词里最后一个时间轴的秒数（没有时间轴返回 0）。
func lyricLastStamp(text string) float64 {
	last := 0.0
	for _, ln := range strings.Split(text, "\n") {
		ln = strings.TrimSpace(ln)
		if len(ln) < 4 || ln[0] != '[' {
			continue
		}
		j := strings.IndexByte(ln, ']')
		if j < 0 {
			continue
		}
		if sec, _, ok := lrcStampSeconds(ln[1:j]); ok && sec > last {
			last = sec
		}
	}
	return last
}

// lyricLooksLikeLyric 挡掉「纯音乐，请欣赏」之外的畸形返回值：
// 要么至少有 5 行带时间轴，要么是没有任何时间轴的纯文本词。
func lyricLooksLikeLyric(s string) bool {
	lines, stamps := 0, 0
	for _, ln := range strings.Split(s, "\n") {
		if strings.TrimSpace(ln) == "" {
			continue
		}
		lines++
		if lyricIsLRC(ln) {
			stamps++
		}
	}
	if lines < 4 {
		return false
	}
	return stamps >= 5 || stamps == 0
}

// lyricStampCount 数带时间戳的行。
func lyricStampCount(s string) int {
	n := 0
	for _, ln := range strings.Split(s, "\n") {
		if lyricIsLRC(ln) {
			n++
		}
	}
	return n
}

// lyricThin 判断这份词像「只有副歌/从中间开始」：时间戳不少但首句出现得太晚，
// 或者本来就是明显偏短的一份。酷狗的「稻香」就是这种——38 行、第一句直接跳到
// 副歌「还记得你说家是唯一的城堡」，客户端放出来自然觉得跟歌对不上。
func lyricThin(s string) bool {
	stamps := lyricStampCount(s)
	if stamps < 12 {
		return true
	}
	return stamps < 35 && lyricStartSec(s) > 15
}

// lyricJunk 认「翻唱/引流」词：这类词前面往往插一句广告，时间轴按翻唱版本排，
// 套到原唱上就是整段错位。宁可要短一点的官方词，也不给用户一份跑偏的。
func lyricJunk(s string) bool {
	head := strings.ToLower(s)
	if len(head) > 1200 {
		head = head[:1200]
	}
	for _, bad := range []string{"翻唱", "本歌曲", "一键翻唱", "由vemus", "未音"} {
		if strings.Contains(head, bad) {
			return true
		}
	}
	return false
}

// lyricScore 给一份候选词打分：时间戳行数为主，太短/半中间开始/翻唱引流减分。
func lyricScore(s string) int {
	sc := lyricStampCount(s) * 4
	if lyricThin(s) {
		sc -= 200
	}
	if lyricJunk(s) {
		sc -= 150
	}
	return sc
}

// qqLyric 走 QQ 音乐的公开搜索 + 歌词接口。
// 中文流行这块 QQ 的曲库最全：网易云缺版权、酷狗对部分歌只回副歌版
// （「稻香」就是典型，38 行、第一句直接是副歌），QQ 给的是专辑原词。
// qqLyric 返回歌词文本和「这份词对应那一版音频的时长（秒，0 表示未知）」。
// QQ 的搜索结果带 interval，正好用来判断本地音频是不是同一版（DJ 版、
// 剪辑版时长差很多，歌词时间轴就对不上了）。
func qqLyric(ctx context.Context, keyword, wantName, wantSinger string) (string, float64) {
	q := url.Values{}
	q.Set("p", "1")
	q.Set("n", "10")
	q.Set("w", keyword)
	q.Set("format", "json")
	q.Set("cr", "1")
	q.Set("new_json", "1")
	body, err := lyricGet(ctx, "https://c.y.qq.com/soso/fcgi-bin/client_search_cp?"+q.Encode(),
		map[string]string{"Referer": "https://y.qq.com/"})
	if err != nil {
		return "", 0
	}
	var res struct {
		Data struct {
			Song struct {
				List []struct {
					Mid      string `json:"mid"`
					Name     string `json:"name"`
					Interval int    `json:"interval"`
					Singer   []struct {
						Name string `json:"name"`
					} `json:"singer"`
				} `json:"list"`
			} `json:"song"`
		} `json:"data"`
	}
	if json.Unmarshal(unwrapJSON(body), &res) != nil || len(res.Data.Song.List) == 0 {
		return "", 0
	}
	type cand struct {
		mid      string
		interval int
		score    int
	}
	ranked := make([]cand, 0, len(res.Data.Song.List))
	for _, s := range res.Data.Song.List {
		names := make([]string, 0, len(s.Singer))
		for _, a := range s.Singer {
			names = append(names, a.Name)
		}
		if sc := scoreCandidate(s.Name, strings.Join(names, "/"), wantName, wantSinger); sc >= lyricScoreMin {
			ranked = append(ranked, cand{s.Mid, s.Interval, sc})
		}
	}
	sort.SliceStable(ranked, func(i, j int) bool { return ranked[i].score > ranked[j].score })
	best, bestScore := "", -(1 << 30)
	bestDur := 0.0
	for n, c := range ranked {
		if n >= 3 || c.mid == "" {
			break
		}
		text := qqLyricByMid(ctx, c.mid)
		if !lyricUsable(text) || !lyricMatches(text, wantName, wantSinger) {
			continue
		}
		if sc := lyricScore(text); sc > bestScore {
			best, bestScore = text, sc
			bestDur = float64(c.interval)
		}
		if !lyricThin(text) && !lyricJunk(text) && lyricStampCount(text) >= 40 {
			break
		}
	}
	return best, bestDur
}

func qqLyricByMid(ctx context.Context, mid string) string {
	raw := "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg?songmid=" + url.QueryEscape(mid) +
		"&format=json&nobase64=0&g_tk=5381&loginUin=0&hostUin=0&inCharset=utf8&outCharset=utf-8&notice=0&platform=yqq.json&needNewCode=0"
	body, err := lyricGet(ctx, raw, map[string]string{
		"Referer": "https://y.qq.com/portal/player.html",
	})
	if err != nil {
		return ""
	}
	var got struct {
		Lyric string `json:"lyric"`
	}
	if json.Unmarshal(unwrapJSON(body), &got) != nil || got.Lyric == "" {
		return ""
	}
	b64 := strings.NewReplacer("\n", "", "\r", "", " ", "").Replace(got.Lyric)
	dec, err := base64.StdEncoding.DecodeString(b64)
	if err != nil {
		return ""
	}
	return string(dec)
}

// unwrapJSON 去掉 JSONP 外壳（callback(...) / MusicJsonCallback(...)）。
func unwrapJSON(b []byte) []byte {
	s := strings.TrimSpace(string(b))
	if i := strings.IndexByte(s, '('); i > 0 && strings.HasSuffix(s, ")") {
		s = s[i+1 : len(s)-1]
	}
	return []byte(s)
}

// lyricStartSec 返回 LRC 第一个时间戳的秒数；没有时间轴返回 9999。
func lyricStartSec(s string) int {
	for _, ln := range strings.Split(s, "\n") {
		t := strings.TrimSpace(ln)
		if len(t) < 5 || t[0] != '[' {
			continue
		}
		i := 1
		m := 0
		for i < len(t) && t[i] >= '0' && t[i] <= '9' {
			m = m*10 + int(t[i]-'0')
			i++
		}
		if i >= len(t) || t[i] != ':' {
			continue
		}
		i++
		sec := 0
		for i < len(t) && t[i] >= '0' && t[i] <= '9' {
			sec = sec*10 + int(t[i]-'0')
			i++
		}
		return m*60 + sec
	}
	return 9999
}

// lyricSrcMark 是落盘歌词里的内部标记前缀，记「这份词对应那一版音频多长」。
// 客户端永远看不到它：读的时候由 lyricApplyTime 剥掉。
const lyricSrcMark = "[ty-src:"

// lyricMarkedDur 读回 lyricMarkSource 写下的时长（0=没有标记）。
func lyricMarkedDur(text string) float64 {
	i := strings.LastIndex(text, lyricSrcMark)
	if i < 0 {
		return 0
	}
	rest := text[i+len(lyricSrcMark):]
	if j := strings.IndexByte(rest, ']'); j >= 0 {
		rest = rest[:j]
	}
	v, err := strconv.ParseFloat(strings.TrimSpace(rest), 64)
	if err != nil {
		return 0
	}
	return v
}

// lyricMarkSource 在词尾追加内部时长标记，供以后按本地音频重排时间轴。
func lyricMarkSource(text string, srcDur float64) string {
	if text == "" || srcDur <= 0 {
		return text
	}
	return strings.TrimRight(text, "\r\n") + "\n" + fmt.Sprintf("%s%.0f]", lyricSrcMark, srcDur)
}

// lyricApplyTime 剥掉内部标记，并在知道本地音频时长时重排时间轴。
// wantDur<=0（比如只有歌名+歌手、不知道时长）时只剥标记、不动时间轴。
func lyricApplyTime(text string, wantDur float64) string {
	if text == "" {
		return ""
	}
	src := 0.0
	keep := make([]string, 0, 64)
	for _, ln := range strings.Split(text, "\n") {
		t := strings.TrimSpace(ln)
		if strings.HasPrefix(t, lyricSrcMark) && strings.HasSuffix(t, "]") {
			raw := strings.TrimSuffix(strings.TrimPrefix(t, lyricSrcMark), "]")
			if v, err := strconv.ParseFloat(raw, 64); err == nil {
				src = v
			}
			continue
		}
		keep = append(keep, strings.TrimRight(ln, "\r"))
	}
	out := strings.Join(keep, "\n")
	if src <= 0 {
		// 抓词源没报时长（酷狗、网易云都不报）：拿「词最后一句」当这一版的结尾估算。
		// 整首词的最后一句几乎总落在音频尾部，差得远说明唱的不是同一版，
		// 按比例拉一下，客户端才不会「词比唱的快半句」。
		if last := lyricLastStamp(out); last > 60 && wantDur > 0 {
			if ratio := wantDur / last; ratio > 0.75 && ratio < 1.35 && math.Abs(ratio-1) > 0.04 {
				return lyricRetime(out, ratio)
			}
		}
		return out
	}
	return lyricRetimeFor(out, wantDur, src)
}

// lyricRetimeFor 把歌词时间轴缩放到「本地这份音频」的时长上。
// wantDur 是本地音频时长（秒），srcDur 是这份词对应的那一版音频时长（秒）。
// 任何一边未知、或比例离谱（多半是匹配到了别的版本）都原样返回。
func lyricRetimeFor(text string, wantDur, srcDur float64) string {
	if text == "" || wantDur <= 0 || srcDur <= 0 {
		return text
	}
	return lyricRetime(text, wantDur/srcDur)
}

// lyricRetime 按比例重写所有 [mm:ss.xx] 时间戳，保留原有小数位数。
// 只缩放 0.8~1.3 这个区间：DJ 版/剪辑版的差距就在这个量级（游京 187s ↔ 231s
// 这种 1.24 倍很常见），再大就说明词和音频不是同一首歌，
// 硬缩放只会把词推到更乱的位置。
//
// 误差 8% 以内不动：词末比音频早十几秒很常见（结尾是纯伴奏），
// 这种情况本来就是对的时间轴，一缩放反而把每一句都往前推。
func lyricRetime(text string, ratio float64) string {
	if text == "" || ratio <= 0 || math.Abs(ratio-1) < 0.08 {
		return text
	}
	if ratio < 0.8 || ratio > 1.3 {
		return text
	}
	var b strings.Builder
	b.Grow(len(text))
	for i := 0; i < len(text); {
		if text[i] != '[' {
			b.WriteByte(text[i])
			i++
			continue
		}
		end := strings.IndexByte(text[i:], ']')
		if end < 0 {
			b.WriteString(text[i:])
			break
		}
		end += i
		sec, prec, ok := lrcStampSeconds(text[i+1 : end])
		if !ok {
			b.WriteString(text[i : end+1])
			i = end + 1
			continue
		}
		b.WriteByte('[')
		b.WriteString(formatLRCStamp(sec*ratio, prec))
		b.WriteByte(']')
		i = end + 1
	}
	return b.String()
}

// lrcStampSeconds 解析 mm:ss / mm:ss.xx / mm:ss:xx 形式的时间戳正文（不含方括号），
// 返回秒数和小数位数。
func lrcStampSeconds(inner string) (float64, int, bool) {
	colon := strings.IndexByte(inner, ':')
	if colon <= 0 || colon > 3 {
		return 0, 0, false
	}
	mm, err := strconv.Atoi(inner[:colon])
	if err != nil || mm < 0 {
		return 0, 0, false
	}
	rest := inner[colon+1:]
	prec := 0
	sep := strings.IndexAny(rest, ".:")
	secPart := rest
	fracPart := ""
	if sep >= 0 {
		secPart = rest[:sep]
		fracPart = rest[sep+1:]
		prec = len(fracPart)
		if prec > 3 {
			// [00:07.7345] 这种多一位的，按三位算，免得把秒数当毫秒。
			fracPart = fracPart[:3]
			prec = 3
		}
	}
	if secPart == "" || len(secPart) > 2 {
		return 0, 0, false
	}
	for _, r := range secPart {
		if r < '0' || r > '9' {
			return 0, 0, false
		}
	}
	ss, err := strconv.Atoi(secPart)
	if err != nil {
		return 0, 0, false
	}
	v := float64(mm*60 + ss)
	if fracPart != "" {
		for _, r := range fracPart {
			if r < '0' || r > '9' {
				return 0, 0, false
			}
		}
		n, err := strconv.Atoi(fracPart)
		if err != nil {
			return 0, 0, false
		}
		v += float64(n) / math.Pow(10, float64(len(fracPart)))
	}
	return v, prec, true
}

// formatLRCStamp 按 mm:ss（prec=0）/ mm:ss.xx 的原有精度写回时间戳。
func formatLRCStamp(sec float64, prec int) string {
	if sec < 0 || math.IsNaN(sec) {
		sec = 0
	}
	mm := int(sec) / 60
	rest := sec - float64(mm*60)
	if prec <= 0 {
		ss := int(rest)
		if ss >= 60 {
			mm++
			ss -= 60
		}
		return fmt.Sprintf("%02d:%02d", mm, ss)
	}
	mul := math.Pow(10, float64(prec))
	total := int(math.Round(rest * mul))
	ss := total / int(mul)
	frac := total - ss*int(mul)
	if ss >= 60 {
		mm++
		ss -= 60
	}
	return fmt.Sprintf("%02d:%02d.%0*d", mm, ss, prec, frac)
}
