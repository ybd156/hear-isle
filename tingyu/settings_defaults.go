package main

// 设置的默认值与白名单。老库（library.json 里没有新字段）读出来是零值，
// 统一在 DB.Settings() 出口处补默认值，这样运行期永远拿到可用的配置，
// 也不用为历史数据写迁移脚本。

import "strings"

// defaultCrossOrder 跨源兜底的默认顺序：酷我在 Go 侧给免费直链，咪咕其次，
// 酷狗/千千靠后（酷狗付费试听曲多）。
var defaultCrossOrder = []string{"kuwo", "migu", "kugou", "qianqian", "netease", "qq"}

// knownSources 允许出现在设置里的音源名。
var knownSources = map[string]bool{
	"kuwo": true, "migu": true, "kugou": true, "qianqian": true,
	"netease": true, "qq": true, "gdstudio": true,
}

func applySettingsDefaults(s *Settings) {
	if s.ScanInterval == "" {
		s.ScanInterval = "0"
	}
	if s.TranscodeBitrate == "" {
		s.TranscodeBitrate = "192k"
	}
	if s.TranscodeFormat == "" {
		s.TranscodeFormat = "mp3"
	}
	if s.PreferSource == "" {
		s.PreferSource = "netease"
	}
	if s.PreferFormat == "" {
		s.PreferFormat = "flac"
	}
	if len(s.CrossOrder) == 0 {
		s.CrossOrder = append([]string(nil), defaultCrossOrder...)
	}
	if s.SourceTimeout <= 0 || s.SourceTimeout > 60 {
		s.SourceTimeout = 8
	}
	if s.SourceLimit <= 0 || s.SourceLimit > 200 {
		s.SourceLimit = 50
	}
	switch strings.ToLower(strings.TrimSpace(s.PreviewQuality)) {
	case "320k", "128k":
		s.PreviewQuality = strings.ToLower(strings.TrimSpace(s.PreviewQuality))
	default:
		s.PreviewQuality = "auto"
	}
	switch strings.ToLower(strings.TrimSpace(s.LyricPrefer)) {
	case "netease", "qq", "kugou", "kuwo", "migu":
		s.LyricPrefer = strings.ToLower(strings.TrimSpace(s.LyricPrefer))
	default:
		s.LyricPrefer = "auto"
	}
	switch strings.ToLower(strings.TrimSpace(s.DeleteMode)) {
	case "lib", "file":
		s.DeleteMode = strings.ToLower(strings.TrimSpace(s.DeleteMode))
	default:
		s.DeleteMode = "ask"
	}
	if s.TrashDays <= 0 || s.TrashDays > 3650 {
		s.TrashDays = 30
	}
	switch strings.ToLower(strings.TrimSpace(s.FilenameRule)) {
	case "split", "title":
		s.FilenameRule = strings.ToLower(strings.TrimSpace(s.FilenameRule))
	default:
		s.FilenameRule = "auto"
	}
}

// sanitizeCrossOrder 去掉未知源与重复项；结果为空时回落默认顺序。
func sanitizeCrossOrder(in []string) []string {
	seen := map[string]bool{}
	out := make([]string, 0, len(in))
	for _, raw := range in {
		v := strings.ToLower(strings.TrimSpace(raw))
		if !knownSources[v] || seen[v] {
			continue
		}
		seen[v] = true
		out = append(out, v)
	}
	if len(out) == 0 {
		return append([]string(nil), defaultCrossOrder...)
	}
	return out
}
