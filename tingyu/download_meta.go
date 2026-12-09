package main

import (
	"strings"
	"unicode/utf8"
)

// 本文件处理「在线下载入库后元数据是垃圾」这一类问题：
// 远端接口把文本塞进 JSON 再取出来时，有些源站直接把 JSON 字面量当字符串给了，
// 于是库里就出现 `D小学生\u0026暗号的主人`、`Sixteen17\u00b7...` 这种没解码的转义，
// 界面上既难看又让「同一张专辑」被拆成两张（名字不同，聚合键就不同）。
//
// 规矩：只清洗**来自远端**的文本字段（曲名/歌手/专辑/流派），本地既有数据不动；
// 清洗点放在写库之前（scan.go 构造 Track 时），保证库里存下来的就是干净文本。

// unescapeJSONText 把字符串里残留的 JSON 转义还原成真实字符：
// `\uXXXX`（含 UTF-16 代理对拼出的 emoji）、`\/`、`\n`、`\t`、`\"`、`\\`。
//
// 只做 JSON 规定的那些转义，别的反斜杠（Windows 路径、正则）原样保留，
// 因此对普通文本是幂等的空操作。源站偶尔会二次转义（`\\u0026`），
// 所以最多再迭代两趟把套娃解开。
func unescapeJSONText(s string) string {
	if !strings.Contains(s, `\`) {
		return s
	}
	out := s
	for i := 0; i < 3; i++ {
		next := unescapeJSONOnce(out)
		if next == out {
			break
		}
		out = next
	}
	return out
}

// unescapeJSONOnce 做一趟反转义。遇到不认识的转义序列时保留反斜杠本身，
// 绝不吞字符——宁可留下 `\q` 也不能把后面的内容吃掉。
func unescapeJSONOnce(s string) string {
	if !strings.Contains(s, `\`) {
		return s
	}
	var b strings.Builder
	b.Grow(len(s))
	for i := 0; i < len(s); {
		if s[i] != '\\' {
			b.WriteByte(s[i])
			i++
			continue
		}
		if i+1 >= len(s) {
			b.WriteByte(s[i])
			i++
			continue
		}
		switch s[i+1] {
		case '"':
			b.WriteByte('"')
			i += 2
		case '\'':
			b.WriteByte('\'')
			i += 2
		case '\\':
			b.WriteByte('\\')
			i += 2
		case '/':
			b.WriteByte('/')
			i += 2
		case 'b':
			b.WriteByte('\b')
			i += 2
		case 'f':
			b.WriteByte('\f')
			i += 2
		case 'n':
			b.WriteByte('\n')
			i += 2
		case 'r':
			b.WriteByte('\r')
			i += 2
		case 't':
			b.WriteByte('\t')
			i += 2
		case 'u':
			r, n, ok := decodeJSONUnicodeAt(s, i)
			if !ok {
				b.WriteByte(s[i])
				i++
				continue
			}
			b.WriteRune(r)
			i += n
		default:
			b.WriteByte(s[i])
			i++
		}
	}
	return b.String()
}

// decodeJSONUnicodeAt 解码 s[i:] 处的 `\uXXXX`（或代理对 `\uD83D\uDE00`）。
// 返回解码出的字符、消耗的字节数、是否是一个合法转义。
// 孤立代理项无法映射成合法字符，按 U+FFFD 处理（随后会被 cleanRemoteText 丢掉）。
func decodeJSONUnicodeAt(s string, i int) (rune, int, bool) {
	if i < 0 || i+1 >= len(s) || s[i] != '\\' || s[i+1] != 'u' {
		return 0, 0, false
	}
	hi, ok := hex4At(s, i+2)
	if !ok {
		return 0, 0, false
	}
	if hi >= 0xD800 && hi <= 0xDBFF {
		// 高代理项：后面必须紧跟 \uDC00-\uDFFF 的低代理项才拼得出一个字
		if i+12 <= len(s) && s[i+6] == '\\' && s[i+7] == 'u' {
			if lo, ok := hex4At(s, i+8); ok && lo >= 0xDC00 && lo <= 0xDFFF {
				return 0x10000 + (rune(hi)-0xD800)<<10 + (rune(lo) - 0xDC00), 12, true
			}
		}
		return utf8.RuneError, 6, true
	}
	if hi >= 0xDC00 && hi <= 0xDFFF {
		return utf8.RuneError, 6, true
	}
	return rune(hi), 6, true
}

// hex4At 读 s[i:i+4] 的十六进制值。
func hex4At(s string, i int) (uint32, bool) {
	if i < 0 || i+4 > len(s) {
		return 0, false
	}
	var v uint32
	for k := 0; k < 4; k++ {
		c := s[i+k]
		var d uint32
		switch {
		case c >= '0' && c <= '9':
			d = uint32(c - '0')
		case c >= 'a' && c <= 'f':
			d = uint32(c-'a') + 10
		case c >= 'A' && c <= 'F':
			d = uint32(c-'A') + 10
		default:
			return 0, false
		}
		v = v<<4 | d
	}
	return v, true
}

// cleanRemoteText 是远端文本的统一入口：反转义 + 收拾控制字符 + 折叠空白。
// 曲名里带换行/制表符会把列表撑变形，所以这里一律压成单个空格。
func cleanRemoteText(s string) string {
	if s == "" {
		return ""
	}
	u := unescapeJSONText(s)
	var b strings.Builder
	b.Grow(len(u))
	space := false
	for _, r := range u {
		if r == '\u3000' { // 全角空格按空白处理
			r = ' '
		}
		if r == ' ' || r == '\t' || r == '\n' || r == '\r' || r == '\f' || r == '\v' {
			space = true
			continue
		}
		if r < 0x20 || r == 0x7f || r == utf8.RuneError {
			continue
		}
		if space && b.Len() > 0 {
			b.WriteByte(' ')
		}
		space = false
		b.WriteRune(r)
	}
	return b.String()
}

// cleanTrackTextFields 就地清洗一条曲目的远端文本字段。
func cleanTrackTextFields(t *Track) {
	if t == nil {
		return
	}
	t.Title = cleanRemoteText(t.Title)
	t.Artist = cleanRemoteText(t.Artist)
	t.AlbumArtist = cleanRemoteText(t.AlbumArtist)
	t.Album = cleanRemoteText(t.Album)
	t.Genre = cleanRemoteText(t.Genre)
}

// repairTrackText 就地清洗库里已有的一条曲目，返回是否有改动。
// 用于修历史记录：老版本入库时把转义写进了库，重启时补一遍就不用重扫整个曲库。
func repairTrackText(t *Track) bool {
	if t == nil {
		return false
	}
	changed := false
	fix := func(p *string) {
		if v := cleanRemoteText(*p); v != *p {
			*p = v
			changed = true
		}
	}
	fix(&t.Title)
	fix(&t.Artist)
	fix(&t.AlbumArtist)
	fix(&t.Album)
	fix(&t.Genre)
	return changed
}
