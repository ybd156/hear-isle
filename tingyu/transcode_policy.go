package main

import (
	"path/filepath"
	"strings"
)

// 播放与下载的格式策略：
//   - 下载永远给源文件原样（用户在客户端里要的就是最大信息量，转码属于有损加工）；
//   - 播放只在「浏览器解不了这个容器」时才转码，能直接放的（mp3/flac/aac/m4a…）一律原样流式发送。
//
// 这样源站给的是 flac 就存 flac、给的是 ape 就存 ape，播 ape 的时候才现场转 mp3。

// webPlayableExts 是浏览器 <audio> 能直接解码的容器白名单。
var webPlayableExts = map[string]bool{
	".mp3":  true,
	".m4a":  true,
	".mp4":  true,
	".aac":  true,
	".flac": true,
	".wav":  true,
	".ogg":  true,
	".oga":  true,
	".opus": true,
	".weba": true,
	".webm": true,
	".m4b":  true,
}

// webPlayableFormat 判断某个曲目能不能直接交给浏览器播放。
// 判断依据优先用真实文件名后缀，其次用 Track.Format；两者都没有时按「不可播」处理
// （宁可转码，也不要发一个浏览器静默失败的流）。
func webPlayableFormat(path, format string) bool {
	ext := strings.ToLower(filepath.Ext(path))
	if ext == "" && strings.TrimSpace(format) != "" {
		ext = "." + strings.ToLower(strings.TrimPrefix(strings.TrimSpace(format), "."))
	}
	if ext == "" {
		return false
	}
	return webPlayableExts[ext]
}

// playbackTranscodeFormat 返回播放转码目标容器。
// 复用设置里的「转码格式」（mp3 / aac），非法值回落到 mp3。
func (a *API) playbackTranscodeFormat() string {
	f := strings.ToLower(strings.TrimSpace(a.db.Settings().TranscodeFormat))
	if f == "aac" {
		return "aac"
	}
	return "mp3"
}
