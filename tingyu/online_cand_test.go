package main

import (
	"testing"

	"tingyu/sources"
)

// 兜底候选混进同名不同人时，落盘会用请求的 meta 命名，存下来就是「名字对、内容错」。
func TestCandMatchesRejectsSameNameDifferentSinger(t *testing.T) {
	meta := downloadMeta{Name: "探故知", Singer: "吉泽树"}
	good := sources.Song{Source: "netease", ID: "1", Name: "探故知", Singer: "吉泽树"}
	// 带版本后缀、歌手名带括号备注，都算同一首
	sameWithSuffix := sources.Song{Source: "kuwo", ID: "2", Name: "探故知 (DJ版)", Singer: "吉泽树(退网中)"}
	other := sources.Song{Source: "kugou", ID: "3", Name: "探故知", Singer: "DJ筱轩"}
	otherName := sources.Song{Source: "migu", ID: "4", Name: "武家坡2021", Singer: "吉泽树"}

	if !candMatches(meta, good) {
		t.Fatal("同名同歌手应通过")
	}
	if !candMatches(meta, sameWithSuffix) {
		t.Fatal("带版本后缀/歌手备注的同一首应通过")
	}
	if candMatches(meta, other) {
		t.Fatal("同名不同歌手必须被拦下")
	}
	if candMatches(meta, otherName) {
		t.Fatal("不同曲名必须被拦下")
	}
	// 候选字段缺失时不拦：宁可按原名试一次，也别因为上游没给歌手就全灭
	if !candMatches(meta, sources.Song{Source: "twot58", ID: "5", Name: "探故知"}) {
		t.Fatal("候选缺歌手时应放行")
	}
}

func TestSingerOverlap(t *testing.T) {
	cases := []struct {
		want, got string
		ok        bool
	}{
		{"吉泽树", "吉泽树", true},
		{"吉泽树", "吉泽树(退网中)", true},
		{"周杰伦&费玉清", "费玉清", true},
		{"吉泽树", "DJ筱轩", false},
		{"", "谁", false},
	}
	for _, c := range cases {
		if got := singerOverlap(c.want, c.got); got != c.ok {
			t.Fatalf("singerOverlap(%q,%q)=%v want %v", c.want, c.got, got, c.ok)
		}
	}
}
