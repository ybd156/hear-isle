package main

import (
	"strings"
	"testing"
)

// 时间轴缩放：DJ 版音频比歌词库那一版长 23% 时，词必须跟着往后推，
// 否则客户端会出现「词唱到一半就跟不上」——这正是用户报的「歌词进度跟歌曲不同步」。
func TestLyricRetimeScalesStamps(t *testing.T) {
	src := "[ti:游京]\n[ar:DJ筱轩]\n[00:02.55]我走在长街中\n[01:00.00]听戏子唱京城\n[03:00.000]收尾"
	got := lyricRetime(src, 231.0/187.0)
	if want := "[00:03.15]我走在长街中"; !containsLine(got, want) {
		t.Fatalf("首句没按比例缩放：\n%s", got)
	}
	if want := "[01:14.12]听戏子唱京城"; !containsLine(got, want) {
		t.Fatalf("中段没按比例缩放：\n%s", got)
	}
	// 三位小数的行保持三位。
	if want := "[03:42.353]收尾"; !containsLine(got, want) {
		t.Fatalf("毫秒精度没保持：\n%s", got)
	}
	// 标签不能被动。
	if !containsLine(got, "[ti:游京]") || !containsLine(got, "[ar:DJ筱轩]") {
		t.Fatalf("标签被改坏了：\n%s", got)
	}
}

func TestLyricRetimeNoopCases(t *testing.T) {
	src := "[00:10.00]一句词"
	if got := lyricRetime(src, 1.0); got != src {
		t.Fatalf("比例 1 不该改：%q", got)
	}
	if got := lyricRetime(src, 1.01); got != src {
		t.Fatalf("差异 <2%% 不该改：%q", got)
	}
	if got := lyricRetime(src, 2.0); got != src {
		t.Fatalf("离谱比例不该改：%q", got)
	}
	if got := lyricRetime("", 1.2); got != "" {
		t.Fatalf("空文本应返回空：%q", got)
	}
}

func TestLyricRetimeForNeedsBothDurations(t *testing.T) {
	src := "[00:10.00]一句词"
	if got := lyricRetimeFor(src, 0, 187); got != src {
		t.Fatalf("缺本地时长不该改：%q", got)
	}
	if got := lyricRetimeFor(src, 231, 0); got != src {
		t.Fatalf("缺源时长不该改：%q", got)
	}
	if got := lyricRetimeFor(src, 231, 187); got == src {
		t.Fatalf("两边都有时长时应当缩放：%q", got)
	}
}

// 落盘的是「原始时间轴 + 内部标记」，读的时候才按本地音频重排：
// 同一份文件被不同时长的音频复用也不会改错，标记也绝不会发给客户端。
func TestLyricMarkSourceRoundTrip(t *testing.T) {
	raw := "[ti:游京]\n[00:10.00]一句词\n[01:00.00]二句词"
	saved := lyricMarkSource(raw, 187)
	if !strings.Contains(saved, "[ty-src:187]") {
		t.Fatalf("标记没写进去：%q", saved)
	}
	// 不知道本地时长：只剥标记，时间轴原样。
	if got := lyricApplyTime(saved, 0); strings.Contains(got, "ty-src") {
		t.Fatalf("标记没剥掉：%q", got)
	} else if got != raw {
		t.Fatalf("不知道时长时不该改时间轴：%q", got)
	}
	// 知道本地 231s：时间轴要按 231/187 推后。
	if got := lyricApplyTime(saved, 231); !strings.Contains(got, "[01:14.12]二句词") {
		t.Fatalf("按本地时长没重排：%q", got)
	}
	// 幂等：同一个文件读两次结果一样。
	a := lyricApplyTime(saved, 231)
	if b := lyricApplyTime(saved, 231); a != b {
		t.Fatalf("两次结果不一致：%q vs %q", a, b)
	}
}

func containsLine(text, want string) bool {
	for _, ln := range splitLines(text) {
		if ln == want {
			return true
		}
	}
	return false
}

func splitLines(s string) []string {
	out := []string{}
	cur := ""
	for _, r := range s {
		if r == '\n' {
			out = append(out, cur)
			cur = ""
			continue
		}
		if r == '\r' {
			continue
		}
		cur += string(r)
	}
	return append(out, cur)
}

// 抓词源不报时长时（酷狗/网易云），用「词最后一句」当这一版的结尾估算：
// 186 秒的词配 231 秒的音频，客户端会「词比唱的快半句」，必须按比例拉开。
func TestLyricApplyTimeEstimatesFromLastStamp(t *testing.T) {
	src := "[ti:游京 (繁华版)]\n[ar:DJ筱轩]\n[00:02.79]我走在长街中\n[01:33.00]锦袍跨马\n[03:06.88]不舍笑声离它"
	got := lyricApplyTime(src, 231)
	if !strings.Contains(got, "[ti:游京 (繁华版)]") {
		t.Fatalf("头部标签不该被动：\n%s", got)
	}
	if !strings.Contains(got, "[00:03.45]") {
		t.Fatalf("首句没按 231/186.88 缩放：\n%s", got)
	}
	last := lyricLastStamp(got)
	if last < 225 || last > 237 {
		t.Fatalf("末句应落在 231 秒附近，实际 %.2f", last)
	}
	// 时长不知道时（wantDur=0）一律不动。
	if out := lyricApplyTime(src, 0); out != src {
		t.Fatalf("wantDur=0 不该改时间轴：\n%s", out)
	}
	// 差得太远（多半是匹配到别的版本）也不动，免得把词拉成完全对不上。
	if out := lyricApplyTime(src, 600); out != src {
		t.Fatalf("比例离谱时不该缩放：\n%s", out)
	}
}

func TestLyricSameBaseTitle(t *testing.T) {
	text := "[ti:游京 (繁华版)]\n[ar:DJ筱轩]\n[00:01.00]x"
	if !lyricSameBaseTitle(text, "游京 (奋斗进行曲)") {
		t.Fatal("同主干不同版本后缀应视为同一首歌")
	}
	if lyricSameBaseTitle(text, "晴天") {
		t.Fatal("不同歌不该放过")
	}
	if lyricSameBaseTitle("[00:01.00]没有标签", "游京") {
		t.Fatal("没有 [ti:] 时不做判断")
	}
}
