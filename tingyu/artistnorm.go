package main

// 艺术家归一化：把第三方源/标签里那一串「A/B/C/D/E」「蒋雪儿Snow.J」
// 「苏熠鸣(退网中)」「Various Artists」收敛成真正的人。
//
// 为什么需要：在线源的 singer 字段是把整条署名原样塞进来的，
// 一首歌能带 5 个「艺术家」，其中一半是同一人的别名或后缀；
// 首页的艺术家列表于是从「几十位歌手」膨胀成「几百个条目」，
// 而且每个人都只有一首歌，看起来就是乱码。
//
// 规则分三层，顺序固定：
//  1. 清洗：全角转半角、去首尾引号/空白、剥括注（(退网中)、【官方】…）；
//  2. 拆分：/ 、 ; & , feat. ft. with × 都是「多人」分隔符；
//  3. 合并：别名表把「Jay Chou / 周杰倫」统一成「周杰伦」，
//     垃圾名单（群星 / Various Artists / 佚名…）统一并进「未知艺术家」。
//
// 内置表只覆盖最常见的一批，用户可以在 <data>/artist-alias.json 里
// 覆盖与追加（见 artistAliasExample）。

import (
	"encoding/json"
	"io"
	"log"
	"net/http"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"sync"
	"time"
)

// ArtistUnknown 是所有「没有可信艺术家」的曲目归并到的那一个桶。
const ArtistUnknown = "未知艺术家"

// artistAliasFile 是用户可编辑的规则文件名，放在 data 目录下。
const artistAliasFile = "artist-alias.json"

// artistBracketRe 匹配括注：圆括号/方括号/【】里的短内容（≤24 字）。
// 只吃短的，避免把「（Live at 红磡 1994 演唱会完整版）」这种有信息量的
// 长括注也一起删掉——那种情况保留原文更安全。
var artistBracketRe = regexp.MustCompile(`[\(（\[【][^\)）\]】]{0,24}[\)）\]】]`)

// artistSplitRe 是多人分隔符。注意不包含 `·`（「迈克尔·杰克逊」是名字的一部分）
// 也不包含 `-`（「A-Lin」）。
var artistSplitRe = regexp.MustCompile(`(?i)\s*(?:/|／|、|;|；|\||&|＆|\+|＋|,|，|\s+x\s+|×|feat\.?|ft\.?|with)\s*`)

// artistRules 是一份可落盘的规则。
type artistRules struct {
	// Aliases 是「规范名 → 别名列表」，命中任一别名即改写成规范名。
	Aliases map[string][]string `json:"aliases"`
	// Drop 里的名字一律并进「未知艺术家」。
	Drop []string `json:"drop"`
	// Strip 是括注里出现这些词时可以直接删掉括注。
	// 现在所有短括注都会被删，Strip 只用于「长括注里包含这些词也删」。
	Strip []string `json:"strip"`
}

// defaultArtistRules 是内置表。宁可少写也别写错：别名表里一个错的映射
// 会把两个不同的人合并，比不合并更难发现。
func defaultArtistRules() artistRules {
	return artistRules{
		Aliases: map[string][]string{
			"周杰伦":   {"周杰倫", "杰伦", "Jay Chou", "JayChou", "周董", "Zhou Jielun"},
			"林俊杰":   {"林俊傑", "JJ Lin", "JJLin", "林俊杰JJ"},
			"陈奕迅":   {"陳奕迅", "Eason Chan", "EasonChan"},
			"邓紫棋":   {"鄧紫棋", "G.E.M.", "GEM", "G.E.M", "邓紫琪"},
			"薛之谦":   {"薛之謙", "Joker Xue"},
			"李荣浩":   {"李榮浩", "Ronghao Li"},
			"毛不易":   {"毛不易MaoBuyi", "Mao Buyi"},
			"许嵩":    {"許嵩", "Vae", "许嵩Vae"},
			"汪苏泷":   {"汪蘇瀧", "Silence Wang"},
			"张学友":   {"張學友", "Jacky Cheung"},
			"王菲":    {"王靖雯", "Faye Wong"},
			"五月天":   {"Mayday"},
			"蒋雪儿":   {"蒋雪兒", "Snow.J", "蒋雪儿Snow.J"},
			"刘珂矣":   {"刘珂矣LIUKEYI", "LIUKEYI"},
			"尘ah":   {"尘ah.", "尘AH", "Chen ah"},
			"DJ阿布":  {"阿布", "DJ阿布(bool)", "DJ Abu"},
			"苏熠鸣":   {"苏熠鸣(退网中)", "Su Yiming"},
			"DJ筱轩":  {"筱轩", "DJ Xiaoxuan"},
			"DJ罐头鱼": {"罐头鱼", "DJ Guantouyu"},
		},
		Drop: []string{
			"未知", "未知艺术家", "未知歌手", "未知艺人", "未知作者",
			"群星", "华语群星", "群星合辑", "合辑", "合集", "精选",
			"Various Artists", "Various", "VA", "V.A.", "V.A",
			"佚名", "匿名", "Unknown", "Unknown Artist", "No Artist",
			"网络歌手", "网络翻唱", "抖音热歌", "背景音乐", "纯音乐",
			"-", "?", "??", "???", "0", "02", "01",
		},
		Strip: []string{
			"退网", "官方", "认证", "工作室", "音乐人", "男歌手", "女歌手",
			"中国", "香港", "台湾", "内地", "抖音", "快手", "翻唱", "原唱",
			"official", "channel", "vevo", "music", "band", "live",
		},
	}
}

// rulesState 缓存规则：文件按 mtime 失效，改完 json 下次调用就生效。
var rulesState struct {
	sync.Mutex
	dir     string
	mtime   time.Time
	size    int64
	rules   *artistRules
	byKey   map[string]string // 别名 key → 规范名
	dropSet map[string]bool
	strip   []string
}

// resolveArtistRules 读 <dataDir>/artist-alias.json（可缺省），与内置表合并。
// dedupeAliases 去掉重复项与「别名等于规范名」的自我映射（大小写/全半角按 artistKey 归一比较）。
func dedupeAliases(canon string, list []string) []string {
	seen := map[string]bool{artistKey(canon): true}
	out := make([]string, 0, len(list))
	for _, a := range list {
		k := artistKey(a)
		if k == "" || seen[k] {
			continue
		}
		seen[k] = true
		out = append(out, strings.TrimSpace(a))
	}
	return out
}

// 文件里的 Aliases 是**追加并覆盖**：同名规范名以文件为准。
func resolveArtistRules(dataDir string) *artistRules {
	rulesState.Lock()
	defer rulesState.Unlock()
	full := filepath.Join(dataDir, artistAliasFile)
	var mt time.Time
	var sz int64
	if st, err := os.Stat(full); err == nil {
		mt = st.ModTime()
		sz = st.Size()
	}
	// 只比 mtime 会漏：同一个文件在同一秒内被改两次（网页上连连点保存、
	// 或者文件系统 mtime 只有秒级精度），缓存会以为没变。带上大小一起比。
	if rulesState.rules != nil && rulesState.dir == dataDir &&
		rulesState.mtime.Equal(mt) && rulesState.size == sz {
		return rulesState.rules
	}

	rules := defaultArtistRules()
	if b, err := os.ReadFile(full); err == nil && len(b) > 0 {
		var user artistRules
		if err := json.Unmarshal(b, &user); err == nil {
			if user.Aliases != nil {
				for canon, list := range user.Aliases {
					// 文件里这一组**整体替换**内置值，而不是追加：
					// 前端把「合并后的完整列表」原样存回来，追加会让每次保存都把别名
					// 再抄一遍（表现为「筱轩, DJ Xiaoxuan」重复三四次）。
					rules.Aliases[canon] = dedupeAliases(canon, list)
				}
			}
			rules.Drop = append(rules.Drop, user.Drop...)
			rules.Strip = append(rules.Strip, user.Strip...)
		} else {
			// 规则文件写坏时不能整个库跟着坏：退回内置表，日志留痕。
			log.Printf("[artist] %s 解析失败，本次只用内置规则: %v", full, err)
		}
	}

	byKey := map[string]string{}
	for canon, list := range rules.Aliases {
		byKey[artistKey(canon)] = canon
		for _, alias := range list {
			byKey[artistKey(alias)] = canon
		}
	}
	dropSet := map[string]bool{}
	for _, d := range rules.Drop {
		dropSet[artistKey(d)] = true
	}
	strip := make([]string, 0, len(rules.Strip))
	for _, s := range rules.Strip {
		if s = strings.TrimSpace(strings.ToLower(s)); s != "" {
			strip = append(strip, s)
		}
	}

	rulesState.dir = dataDir
	rulesState.mtime = mt
	rulesState.size = sz
	rulesState.rules = &rules
	rulesState.byKey = byKey
	rulesState.dropSet = dropSet
	rulesState.strip = strip
	return &rules
}

// artistKey 是「同一个人」的比较键：忽略大小写、空白、引号与常见标点。
// 只用于比较，不用于展示。
func artistKey(s string) string {
	var b strings.Builder
	for _, r := range s {
		switch {
		case r >= 'A' && r <= 'Z':
			b.WriteRune(r + ('a' - 'A'))
		case r >= 'ａ' && r <= 'ｚ': // 全角字母
			b.WriteRune(r - 'ａ' + 'a')
		case r >= '０' && r <= '９':
			b.WriteRune(r - '０' + '0')
		case r == '　' || r == ' ' || r == '\t' || r == '\n':
			// 空白直接丢
		case strings.ContainsRune(`·・.．'’‘"“”‘’`+"`", r):
			// 标点丢弃
		case r >= 0x4e00 && r <= 0x9fff: // 汉字
			b.WriteRune(r)
		case (r >= 'a' && r <= 'z') || (r >= '0' && r <= '9'):
			b.WriteRune(r)
		default:
			// 其余符号（- _ 等）也丢，避免「A-Lin / A Lin」分成两个人
		}
	}
	return b.String()
}

// cleanArtistName 做单名清洗：全角括号转半角、剥括注、去首尾符号。
func cleanArtistName(s string) string {
	s = strings.TrimSpace(s)
	if s == "" {
		return ""
	}
	// 全角字母数字转半角，方便后面比对别名
	s = strings.Map(func(r rune) rune {
		switch {
		case r >= '０' && r <= '９':
			return r - '０' + '0'
		case r >= 'Ａ' && r <= 'Ｚ':
			return r - 'Ａ' + 'A'
		case r >= 'ａ' && r <= 'ｚ':
			return r - 'ａ' + 'a'
		case r == '（':
			return '('
		case r == '）':
			return ')'
		case r == '【':
			return '['
		case r == '】':
			return ']'
		}
		return r
	}, s)

	// 短括注一律剥掉；长括注只在含 Strip 关键词时剥。
	s = artistBracketRe.ReplaceAllString(s, "")
	s = strings.Trim(s, " \t\r\n-—_·,，、/／&＆+＋|｜:：")
	s = strings.TrimSpace(s)
	return s
}

// splitArtistNames 把「A/B/C」拆成 ["A","B","C"]，并做单名清洗。
func splitArtistNames(raw string) []string {
	parts := artistSplitRe.Split(raw, -1)
	out := make([]string, 0, len(parts))
	for _, p := range parts {
		if p = cleanArtistName(p); p != "" {
			out = append(out, p)
		}
	}
	return out
}

// normalizeArtistName 把单个名字规范成展示名：先查别名表，再查垃圾名单。
// 返回 ("", false) 表示这个名字应当被丢弃（空、或只有符号）。
func normalizeArtistName(dataDir, name string) (string, bool) {
	if name = cleanArtistName(name); name == "" {
		return "", false
	}
	resolveArtistRules(dataDir)
	rulesState.Lock()
	canon, drop := rulesState.byKey[artistKey(name)], rulesState.dropSet[artistKey(name)]
	rulesState.Unlock()
	if drop {
		return ArtistUnknown, true
	}
	if canon != "" {
		return canon, true
	}
	return name, true
}

// NormalizeArtistField 把一整条署名归一化成「周杰伦/费玉清」这样的展示串。
// 全部被丢弃时返回「未知艺术家」，绝不返回空串（空串会让专辑/艺术家索引缺键）。
func NormalizeArtistField(dataDir, raw string) string {
	names := NormalizeArtistList(dataDir, raw)
	if len(names) == 0 {
		return ArtistUnknown
	}
	return strings.Join(names, "/")
}

// NormalizeArtistList 是 NormalizeArtistField 的切片版，已去重且保序。
func NormalizeArtistList(dataDir, raw string) []string {
	seen := map[string]bool{}
	out := make([]string, 0, 4)
	for _, part := range splitArtistNames(raw) {
		name, ok := normalizeArtistName(dataDir, part)
		if !ok {
			continue
		}
		k := artistKey(name)
		if k == "" || seen[k] {
			continue
		}
		seen[k] = true
		out = append(out, name)
	}
	return out
}

// applyArtistRules 就地归一化整库曲目的 Artist/AlbumArtist。
// 返回被改动的条数，调用方据此决定要不要落盘。
// 注意：AlbumArtist 为空时保持为空——它有「继承 Artist」的语义，
// 这里写成「未知艺术家」会把单曲专辑的艺术家全打散。
func applyArtistRules(tracks []*Track, dataDir string) int {
	changed := 0
	for _, t := range tracks {
		// library.json 里混进 null 元素（手改/半截写入）时不能整库起不来：
		// 跳过这一条，其余照常归一化。
		if t == nil {
			continue
		}
		artist := NormalizeArtistField(dataDir, t.Artist)
		if artist != t.Artist {
			t.Artist = artist
			changed++
		}
		if strings.TrimSpace(t.AlbumArtist) != "" {
			aa := NormalizeArtistField(dataDir, t.AlbumArtist)
			if aa != t.AlbumArtist {
				t.AlbumArtist = aa
				changed++
			}
		}
	}
	return changed
}

// artistAliasExample 是用户编辑规则时可以直接照抄的模板。
// 服务启动时若文件不存在不会自动创建（避免把手写内容盖掉），
// 由 /api/artists/rules 接口按需下发。
const artistAliasExample = `{
  "aliases": {
    "周杰伦": ["周杰倫", "Jay Chou"],
    "蒋雪儿": ["蒋雪儿Snow.J", "Snow.J"]
  },
  "drop": ["群星", "Various Artists", "佚名"],
  "strip": ["官方", "退网", "翻唱"]
}`

// handleArtistRules 把当前生效的规则和可编辑文件路径一起下发，
// 前端「艺术家规则」面板据此显示「改了哪些」「文件在哪」。
func (a *API) handleArtistRules(w http.ResponseWriter, r *http.Request) {
	rules := resolveArtistRules(a.db.DataDir())
	path := filepath.Join(a.db.DataDir(), artistAliasFile)
	// 原始文本一并下发：前端保存时要在原文上只改三个字段。
	// 整份重建会把手写的其它键悄悄吃掉（保存接口只收整份 JSON 文本）。
	raw, err := os.ReadFile(path)
	content := ""
	if err == nil {
		content = string(raw)
	}
	writeJSON(w, 200, map[string]any{
		"path":    path,
		"content": content,
		"aliases": rules.Aliases,
		"drop":    rules.Drop,
		"strip":   rules.Strip,
		"unknown": ArtistUnknown,
		"example": artistAliasExample,
	})
}

// handleArtistRenormalize 重新读规则文件、把整库曲目再过一遍。
// 用户改完 artist-alias.json 不必重启：调一次这个接口即可。
func (a *API) handleArtistRenormalize(w http.ResponseWriter, r *http.Request) {
	changed := a.db.RenormalizeArtists()
	tracks, albums, artists := a.db.Snapshot()
	writeJSON(w, 200, map[string]any{
		"changed": changed,
		"tracks":  len(tracks),
		"albums":  len(albums),
		"artists": len(artists),
	})
}

// handleArtistRulesSave 保存用户编辑过的规则 JSON，并立刻重新归一化。
// 只收整份 JSON 文本：让前端原样提交，避免「结构化表单」把用户手写的
// 注释性字段（现在没有，将来可能有）吃掉。
func (a *API) handleArtistRulesSave(w http.ResponseWriter, r *http.Request) {
	var in struct {
		Content string `json:"content"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "参数错误")
		return
	}
	var probe artistRules
	if err := json.Unmarshal([]byte(in.Content), &probe); err != nil {
		writeErr(w, 400, "规则不是合法 JSON："+err.Error())
		return
	}
	path := filepath.Join(a.db.DataDir(), artistAliasFile)
	if err := writeFileAtomic(a.db.DataDir(), artistAliasFile, []byte(in.Content), 0o600); err != nil {
		writeErr(w, 500, "写规则文件失败："+err.Error())
		return
	}
	// 改了文件要让它重新加载（按 mtime 失效，这里显式再读一次更稳）。
	_ = os.Chtimes(path, time.Now(), time.Now())
	resolveArtistRules(a.db.DataDir())
	changed := a.db.RenormalizeArtists()
	_, _, artists := a.db.Snapshot()
	writeJSON(w, 200, map[string]any{"changed": changed, "artists": len(artists), "path": path})
}
