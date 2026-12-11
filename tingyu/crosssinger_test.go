package main

import (
	"net/url"
	"testing"

	"tingyu/sources"
)

// 换源兜底只许「同一歌手」的同名曲顶上：早先只比歌名，播出来是别人翻唱，
// 用户看起来就是「点了这首放了那首」。
func TestCrossSingerMatch(t *testing.T) {
	cases := []struct {
		want string
		cand string
		ok   bool
		why  string
	}{
		{"孙燕姿", "孙燕姿", true, "同一个人"},
		{"周杰伦", "周杰伦&温岚", true, "合唱里有人对上"},
		{"周杰伦, 杨瑞代", "杨瑞代", true, "逗号分隔也要拆开"},
		{"周杰伦 feat. 杨瑞代", "杨瑞代", true, "feat. 要拆开"},
		{"DJ.阿布", "阿布", true, "去掉标点后互为子串"},
		{"群星", "孙燕姿", true, "群星不参与比较"},
		{"", "李荣浩", true, "原歌手未知时放行"},
		{"孙燕姿", "", true, "候选歌手为空时放行"},
		{"孙燕姿", "李荣浩", false, "同名不同人必须拒绝"},
		{"周杰伦", "蔡依林&周杰伦", true, "合唱反方向也要认"},
	}
	for _, c := range cases {
		got := crossSingerMatch(c.want, sources.Song{Name: "x", Singer: c.cand})
		if got != c.ok {
			t.Fatalf("crossSingerMatch(%q,%q)=%v want %v（%s）", c.want, c.cand, got, c.ok, c.why)
		}
	}
}

// 拆词要吃掉括号说明、标点和各种分隔符，否则「周杰伦（Jay Chou）」这种写法对不上。
func TestSingerTokens(t *testing.T) {
	got := singerTokens("周杰伦（Jay Chou）、温岚")
	has := func(k string) bool {
		for _, g := range got {
			if g == k {
				return true
			}
		}
		return false
	}
	if !has("周杰伦") {
		t.Fatalf("singerTokens 少了 周杰伦：%v", got)
	}
	for _, g := range got {
		if g == "" {
			t.Fatalf("singerTokens 出现空片段：%v", got)
		}
	}
	if toks := singerTokens("群星"); len(toks) != 0 {
		t.Fatalf("群星应当被过滤：%v", toks)
	}
}

// 源站按歌名重搜时会把同名翻唱排在前面：id 变了以后必须靠歌名+歌手判断，
// 否则播放器会把别人的版本当成用户点的那首。
func TestResolveItemMatches(t *testing.T) {
	q := url.Values{}
	q.Set("source", "netease")
	q.Set("id", "287398")
	q.Set("name", "我不难过")
	q.Set("singer", "孙燕姿")

	same := map[string]any{"source": "netease", "id": "287398", "name": "我不难过", "singer": "孙燕姿"}
	if !resolveItemMatches(q, same) {
		t.Fatalf("同源同 id 应当命中")
	}
	other := map[string]any{"source": "netease", "id": "3469027121", "name": "我不难过", "singer": "李荣浩"}
	if resolveItemMatches(q, other) {
		t.Fatalf("同名不同人不应算命中")
	}
	cross := map[string]any{"source": "kuwo", "id": "x1", "name": "我不难过 (Live)", "singer": "孙燕姿"}
	if !resolveItemMatches(q, cross) {
		t.Fatalf("换源后的同名同人应当命中")
	}
	wrongName := map[string]any{"source": "kuwo", "id": "x2", "name": "开始懂了", "singer": "孙燕姿"}
	if resolveItemMatches(q, wrongName) {
		t.Fatalf("歌名对不上不应命中")
	}
}
