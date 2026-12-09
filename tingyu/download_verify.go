package main

import (
	"context"
	"errors"
	"os"
	"os/exec"
	"regexp"
	"strconv"
	"strings"
)

// 下载与试听要对齐同一套「片段识别」逻辑：
// 试听侧由前端 rescueShortClip 判断「拿到的时长远小于列表标注」就换源；
// 下载侧没有浏览器，只能在落盘后用 ffmpeg 读一次真实时长，同样偏短就丢掉换下一个源。
// 不这样做的话，源站偶尔只给 20~30 秒试听片段时，会把片段当成完整歌曲存进曲库。

// downloadMinSeconds 是「短到不像完整歌曲」的下限（与前端短片段阈值默认 45s 对齐）。
const downloadMinSeconds = 45

// errShortClip 表示「下到的文件只是源站的试听片段」，调用方应换源重下而不是入库。
var errShortClip = errors.New("short clip")

// fragmentWords 命中这些词的条目本来就是短版本，不做片段判定。
var fragmentWords = []string{"片段", "伴奏", "铃声", "试听", "demo", "试听版"}

var ffDurationRe = regexp.MustCompile(`Duration:\s*(\d+):(\d+):(\d+(?:\.\d+)?)`)

// readAudioDuration 用 ffmpeg -i 读时长（秒）。读不到返回 0：
// 调用方应把 0 当成「无法判定」，而不是「片段」。
func readAudioDuration(ctx context.Context, ffmpeg, path string) float64 {
	if strings.TrimSpace(ffmpeg) == "" || path == "" {
		return 0
	}
	if _, err := os.Stat(path); err != nil {
		return 0
	}
	// ffmpeg 对「只探测不转码」的调用会返回非零退出码，输出在 stderr，所以要 CombinedOutput。
	probeCmd := exec.CommandContext(ctx, ffmpeg, "-hide_banner", "-i", path)
	applyWindowless(probeCmd)
	out, _ := probeCmd.CombinedOutput()
	m := ffDurationRe.FindSubmatch(out)
	if len(m) != 4 {
		return 0
	}
	h, _ := strconv.Atoi(string(m[1]))
	mi, _ := strconv.Atoi(string(m[2]))
	sec, _ := strconv.ParseFloat(string(m[3]), 64)
	return float64(h*3600+mi*60) + sec
}

// looksLikeFragmentName 判断条目本身就是短版本（伴奏/铃声/试听片段），不需要换源。
func looksLikeFragmentName(name string) bool {
	low := strings.ToLower(name)
	for _, w := range fragmentWords {
		if strings.Contains(low, w) {
			return true
		}
	}
	return false
}

// audioLooksTruncated 判断刚下到的文件是不是「只有一小段的试听片段」。
// expect 是列表里标注的整首时长（秒），0 表示未知：
//   - 已知 expect：实际时长 + 10s 仍短于 expect 就算片段；
//   - 未知 expect：实际时长 < 45s 才算片段（宁可少判，不要误删正常短歌）。
//
// 返回 (是否片段, 实际时长)。ffmpeg 读不出时长时一律返回 false。
func (a *API) audioLooksTruncated(ctx context.Context, path, name string, expect int) (bool, float64) {
	dur := readAudioDuration(ctx, a.ffmpeg, path)
	if dur <= 0 {
		return false, 0
	}
	if looksLikeFragmentName(name) {
		return false, dur
	}
	if expect > 0 {
		return dur+10 < float64(expect), dur
	}
	return dur < downloadMinSeconds, dur
}
