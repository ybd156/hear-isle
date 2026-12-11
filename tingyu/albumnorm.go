package main

// 专辑名清洗：只做「去空白、统一全半角、剥掉重复的『专辑』后缀」这类无损规整，
// **不推断、不归并**。
//
// 专辑归属一律以源站/标签给的专辑字段为准：源站说这首歌属于哪张专辑，
// 它就是哪张专辑；源站把单曲的专辑名写成歌名，那专辑页上就是一张一张的单曲。
// 早先试过「专辑名 ≈ 歌名就并成一张『单曲』合集」，那是替源站猜数据，
// 会出现「明明是两张不同专辑被强行合并」的反向错误，已撤掉。
//
// 唯一保留的兜底：专辑字段为空（老曲目/标签缺失）时显示「未知专辑」。

import (
	"strings"
	"unicode"
)

// SingleAlbumName 是「专辑字段为空」的兜底显示名，不用于任何归并。
const SingleAlbumName = "未知专辑"

// albumCompareKey 把专辑名/歌名压成比较键：全角括号先转半角，
// 再去掉所有空白与标点，只留字母、数字、汉字。
// 这样「弱水三千（DJ苏熠鸣版）」与「弱水三千 (DJ苏熠鸣版)」算同一个。
func albumCompareKey(s string) string {
	s = strings.ToLower(strings.TrimSpace(s))
	var b strings.Builder
	b.Grow(len(s))
	for _, r := range s {
		switch r {
		case '（':
			r = '('
		case '）':
			r = ')'
		case '【':
			r = '['
		case '】':
			r = ']'
		case '「':
			r = '['
		case '」':
			r = ']'
		}
		if unicode.IsLetter(r) || unicode.IsDigit(r) {
			b.WriteRune(r)
		}
	}
	return b.String()
}

// displayAlbumName 决定一条曲目在专辑页上算哪张专辑：源站/标签给什么就是什么。
// title 只为签名兼容保留——历史上这里拿它做过「专辑名≈歌名就归并」的推断，已撤。
func displayAlbumName(album, title string) string {
	_ = title
	if albumUnknown(album) {
		return SingleAlbumName
	}
	name := canonicalAlbumName(album)
	if albumCompareKey(name) == "" {
		return SingleAlbumName
	}
	return name
}
