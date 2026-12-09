package main

// 文件名解析的辅助函数：剥序号前缀、判断拆出来的前半段是否像艺术家。

import "strings"

// stripTrackPrefix 去掉 "01 - "、"01."、"01_"、"[02] "、"(3) " 这类前缀。
// 只在数字后确实跟了分隔符时才剥，避免把 "2024 跨年" 这种歌名切坏。
func stripTrackPrefix(base string) string {
	s := strings.TrimSpace(base)
	if s == "" {
		return s
	}
	if s[0] == '[' || s[0] == '(' {
		closer := byte(']')
		if s[0] == '(' {
			closer = ')'
		}
		if i := strings.IndexByte(s, closer); i > 1 && i <= 4 && allDigits(s[1:i]) {
			if rest := strings.TrimLeft(s[i+1:], " .-_"); rest != "" {
				return strings.TrimSpace(rest)
			}
		}
	}
	i := 0
	for i < len(s) && i < 3 && s[i] >= '0' && s[i] <= '9' {
		i++
	}
	if i > 0 && i < len(s) {
		rest := s[i:]
		trimmed := strings.TrimLeft(rest, " .-_")
		if trimmed != rest && trimmed != "" {
			return strings.TrimSpace(trimmed)
		}
	}
	return s
}

func allDigits(s string) bool {
	if s == "" {
		return false
	}
	for i := 0; i < len(s); i++ {
		if s[i] < '0' || s[i] > '9' {
			return false
		}
	}
	return true
}

// looksLikeArtist 判断「A - B」里的 A 能否当作艺术家：
// 纯数字、空、过长、或只是序号样式（track 01）都不算。
func looksLikeArtist(s string) bool {
	s = strings.TrimSpace(s)
	if s == "" || len([]rune(s)) > 40 || allDigits(s) {
		return false
	}
	lower := strings.ToLower(s)
	for _, bad := range []string{"track", "unknown", "未知", "va ", "various"} {
		if lower == bad || strings.HasPrefix(lower, bad) {
			return false
		}
	}
	return true
}
