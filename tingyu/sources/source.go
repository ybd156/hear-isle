// Package sources 是「在线音源」的 Go 原生实现，用来替代 Python sidecar（musicdl）。
//
// 设计目标：跟上游仓库天然对齐。
//   - 一个源一个文件（kuwo.go / netease.go / ...），文件名 = 上游 client 类名的小写，
//     文件头写明「对应上游哪个类、哪个方法」，上游改接口时只动这一个文件。
//   - 只有两个能力需要实现：Search（关键词 → 候选）和 Resolve（候选 → 可下载直链）。
//     其余（去重、排序、歌词、封面）都在调用方，不在源里，避免每个源重复写一遍。
//   - 所有第三方返回都先过 parse 函数变成 []Song，解析失败只影响该源，不 panic 不外溢。
//
// 约定：Search 只做「取到并能解析」，不判断可播性；Resolve 才判断有没有直链。
package sources

import (
	"context"
	"errors"
	"net/http"
	"sort"
	"strconv"
	"strings"
	"time"
)

// Song 是各源统一的候选结构。字段全部是「原样字符串」，不做业务加工。
type Song struct {
	Source   string // 源标识：kuwo / netease / qq / migu / kugou
	ID       string // 源内唯一 id（kuwo 是 rid，netease 是 song id）
	Name     string
	Singer   string
	Album    string
	Duration int // 秒，0 表示未知
	Cover    string
	Extra    map[string]string // 源特有字段（如 kuwo 的 pay、netease 的 alias），下游按需取
}

// Source 是一个音源插件要实现的最小接口。
type Source interface {
	// Name 返回稳定的源标识，必须与文件、注册名一致。
	Name() string
	// Search 按关键词检索，limit 是上限；返回结果不做排序，由调用方统一排。
	Search(ctx context.Context, keyword string, limit int) ([]Song, error)
	// Resolve 把 Song 换成可直接 HTTP GET 的音频地址；拿不到返回 ErrNoURL。
	Resolve(ctx context.Context, s Song) (string, error)
}

// ErrNoURL 表示源认得这首歌但没有可用直链（版权/下架/需要 VIP）。
var ErrNoURL = errors.New("no downloadable url")

// 统一客户端：源站基本都是 20s 内必回，超时宁可换源也不要挂着。
var hc = &http.Client{Timeout: 20 * time.Second}

const ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 " +
	"(KHTML, like Gecko) Chrome/124.0 Safari/537.36"

var registry = map[string]Source{}

// Register 由各源文件的 init 调用；重复注册直接覆盖，便于测试里替换。
func Register(s Source) { registry[s.Name()] = s }

// Get 按标识取源。
func Get(name string) (Source, bool) {
	s, ok := registry[strings.ToLower(strings.TrimSpace(name))]
	return s, ok
}

// Names 返回已注册的源，顺序稳定（便于前端下拉框不跳动）。
func Names() []string {
	out := make([]string, 0, len(registry))
	for n := range registry {
		out = append(out, n)
	}
	sort.Strings(out)
	return out
}

// clean 抹掉各源常见的空值写法，统一成空串。
func clean(s string) string {
	s = strings.TrimSpace(strings.ReplaceAll(s, "&nbsp;", " "))
	switch strings.ToLower(s) {
	case "null", "none", "nan", "":
		return ""
	}
	return s
}

// rank 给候选打分：标题完全命中 > 前缀命中 > 包含；歌手命中再加分。
// 放在公共层而不是各源里，是为了不同源之间能直接比较。
func rank(s Song, keyword string) int {
	kw := strings.ToLower(strings.Join(strings.Fields(keyword), ""))
	name := strings.ToLower(strings.Join(strings.Fields(s.Name), ""))
	score := 0
	switch {
	case name == kw:
		score += 100
	case strings.HasPrefix(name, kw):
		score += 60
	case strings.Contains(name, kw):
		score += 30
	}
	if kw != "" && strings.Contains(strings.ToLower(s.Singer), kw) {
		score += 20
	}
	// 有时长的优先：没有时长的多是残缺条目
	if s.Duration > 0 {
		score += 5
	}
	if s.Album != "" {
		score += 2
	}
	// 封面比专辑更能决定「看着像不像一首正经歌」，列表里没封面的行最刺眼
	if s.Cover != "" {
		score += 6
	}
	// 用户搜「晴天」要的是原唱，不是 KTV 伴奏版、DJ 版、现场版或翻唱。
	// 这类条目标题里通常带着标记词，直接扣分比让它们排在第一条强。
	score += variantPenalty(s.Name)
	return score
}

// variantPenalty 对非原唱版本扣分：标题里带这些词的，一定不是用户要找的那版。
func variantPenalty(name string) int {
	low := strings.ToLower(name)
	penalty := 0
	for _, bad := range []struct {
		word string
		cut  int
	}{
		{"伴奏", 45},
		{"ktv", 45},
		{"纯音乐", 40},
		{"instrumental", 40},
		{"翻唱", 30},
		{"cover", 25},
		{"翻自", 25},
		{"remix", 18},
		{"dj版", 18},
		{"现场", 12},
		{"live", 12},
		{"片段", 30},
		{"铃声", 35},
		{"试听", 12},
		{"串烧", 15},
		{"消音", 40},
		{"升调", 30},
		{"降调", 30},
	} {
		if strings.Contains(low, bad.word) {
			penalty -= bad.cut
		}
	}
	return penalty
}

// NormDuration 把各源五花八门的时长口径收敛成「秒」，0 表示确实不知道。
//
// 上游三种写法都见过：秒（269）、毫秒（269000）、以及洛雪那类把毫秒当秒传下来的
// 小数（269.5 秒 / 309 毫秒）。判据用「一首歌不可能超过 10 小时，也不可能只有
// 几秒」，越界的按常见倍率修正，剩下的原样返回。
func NormDuration(d int) int {
	switch {
	case d <= 0:
		return 0
	case d < 10:
		// 0–9 秒不可能是歌，多半是把毫秒整除后的残值，当未知处理
		return 0
	case d > 36000:
		// 超过 10 小时：几乎肯定是毫秒
		return d / 1000
	}
	return d
}

// parseClock 解析 "04:29" / "1:02:03" / "269" 这几种时长写法，解析不出来返回 0。
func parseClock(s string) int {
	s = strings.TrimSpace(s)
	if s == "" {
		return 0
	}
	if !strings.Contains(s, ":") {
		if n, err := strconv.Atoi(s); err == nil {
			return NormDuration(n)
		}
		return 0
	}
	parts := strings.Split(s, ":")
	if len(parts) > 3 {
		return 0
	}
	total := 0
	for _, p := range parts {
		n, err := strconv.Atoi(strings.TrimSpace(p))
		if err != nil || n < 0 {
			return 0
		}
		total = total*60 + n
	}
	return NormDuration(total)
}

// Sort 按与关键词的相关度排序，同分保持源内原始顺序。
func Sort(songs []Song, keyword string) {
	sort.SliceStable(songs, func(i, j int) bool {
		return rank(songs[i], keyword) > rank(songs[j], keyword)
	})
}
