package main

import (
	"os"
	"path/filepath"
	"reflect"
	"testing"
)

func TestNormalizeArtistList(t *testing.T) {
	cases := []struct {
		raw  string
		want []string
	}{
		{"周杰伦/费玉清", []string{"周杰伦", "费玉清"}},
		{"周杰倫", []string{"周杰伦"}},
		{"Jay Chou", []string{"周杰伦"}},
		{"杰伦 / 周杰倫", []string{"周杰伦"}},  // 别名合并 + 去重
		{"蒋雪儿Snow.J", []string{"蒋雪儿"}}, // 别名表
		{"苏熠鸣(退网中)", []string{"苏熠鸣"}},  // 剥括注
		{"尘ah.", []string{"尘ah"}},      // 尾点被清掉
		{"YinTianXiang,云扶", []string{"YinTianXiang", "云扶"}},
		{"Various Artists", []string{ArtistUnknown}}, // 垃圾名单
		{"群星", []string{ArtistUnknown}},
		{"  ", []string{}},           // 空白不产出名字，归一化字段时由 NormalizeArtistField 兜底
		{"A-Lin", []string{"A-Lin"}}, // 连字符是名字的一部分
		{"G.E.M.", []string{"邓紫棋"}},  // 别名表里的英文写法
		{"（官方）周杰伦", []string{"周杰伦"}}, // 全角括注
		{"周杰伦 feat. 费玉清", []string{"周杰伦", "费玉清"}},
		{"周杰伦 × 费玉清", []string{"周杰伦", "费玉清"}},
		{"周杰伦 & 费玉清", []string{"周杰伦", "费玉清"}},
	}
	for _, c := range cases {
		got := NormalizeArtistList("", c.raw)
		if !reflect.DeepEqual(got, c.want) {
			t.Errorf("NormalizeArtistList(%q) = %v, want %v", c.raw, got, c.want)
		}
	}
}

func TestNormalizeArtistFieldJoinsAndNeverEmpty(t *testing.T) {
	if got := NormalizeArtistField("", "周杰伦/费玉清"); got != "周杰伦/费玉清" {
		t.Fatalf("got %q", got)
	}
	if got := NormalizeArtistField("", "   "); got != ArtistUnknown {
		t.Fatalf("空署名应落 %q，实际 %q", ArtistUnknown, got)
	}
}

// 用户自己的规则文件要能覆盖内置表，并且改文件后不必重启（按 mtime 失效）。
func TestArtistRulesFromFile(t *testing.T) {
	dir := t.TempDir()
	write := func(body string) {
		if err := os.WriteFile(filepath.Join(dir, artistAliasFile), []byte(body), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	write(`{"aliases":{"阿布":["阿布布"]},"drop":["测试垃圾"]}`)
	if got := NormalizeArtistList(dir, "阿布布"); !reflect.DeepEqual(got, []string{"阿布"}) {
		t.Fatalf("文件里的别名没生效：%v", got)
	}
	if got := NormalizeArtistList(dir, "测试垃圾"); !reflect.DeepEqual(got, []string{ArtistUnknown}) {
		t.Fatalf("文件里的垃圾名单没生效：%v", got)
	}
	// 内置规则仍然在（文件是追加，不是替换）
	if got := NormalizeArtistList(dir, "Jay Chou"); !reflect.DeepEqual(got, []string{"周杰伦"}) {
		t.Fatalf("内置别名被文件覆盖掉了：%v", got)
	}

	// 改文件、改 mtime → 新规则立即生效
	write(`{"aliases":{"阿布":["阿布布","阿布布布"]}}`)
	if got := NormalizeArtistList(dir, "阿布布布"); !reflect.DeepEqual(got, []string{"阿布"}) {
		t.Fatalf("改完规则文件后没重新加载：%v", got)
	}
}

// 同一人的两种写法在库里必须合成一位艺术家，而不是两条各一首。
func TestRenormalizeMergesAliases(t *testing.T) {
	db, err := OpenDB(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	db.UpsertTrack(&Track{ID: "t1", Path: "a.mp3", Title: "甲", Artist: "蒋雪儿", Format: "mp3"})
	db.UpsertTrack(&Track{ID: "t2", Path: "b.mp3", Title: "乙", Artist: "蒋雪儿Snow.J", Format: "mp3"})
	db.UpsertTrack(&Track{ID: "t3", Path: "c.mp3", Title: "丙", Artist: "周杰倫", Format: "mp3"})
	db.UpsertTrack(&Track{ID: "t4", Path: "d.mp3", Title: "丁", Artist: "Jay Chou", Format: "mp3"})

	if n := db.RenormalizeArtists(); n == 0 {
		t.Fatal("应该有名字被改写")
	}
	_, _, artists := db.Snapshot()
	byName := map[string]int{}
	for _, ar := range artists {
		byName[ar.Name] = ar.TrackCount
	}
	if byName["蒋雪儿"] != 2 {
		t.Fatalf("蒋雪儿应收 2 首，艺术家表：%+v", byName)
	}
	if byName["周杰伦"] != 2 {
		t.Fatalf("周杰伦应收 2 首，艺术家表：%+v", byName)
	}
	for name := range byName {
		if name == "蒋雪儿Snow.J" || name == "周杰倫" || name == "Jay Chou" {
			t.Fatalf("别名没被合并：%+v", byName)
		}
	}
}

// 规则接口要能真的写文件并立即生效：前端「保存并应用」走的正是它。
func TestArtistRulesEndpointSavesAndApplies(t *testing.T) {
	env := newTestEnv(t)
	env.db.UpsertTrack(&Track{ID: "x1", Path: "x.mp3", Title: "测试甲", Artist: "阿布布", Format: "mp3"})
	body := map[string]any{"content": `{"aliases":{"阿布":["阿布布"]}}`}
	mustData(t, env, "POST", "/api/artists/rules", env.token, body, 200)

	if _, err := os.Stat(filepath.Join(env.db.DataDir(), artistAliasFile)); err != nil {
		t.Fatalf("规则文件没落盘：%v", err)
	}
	_, _, artists := env.db.Snapshot()
	found := false
	for _, ar := range artists {
		if ar.Name == "阿布" {
			found = true
		}
	}
	if !found {
		t.Fatal("保存规则后没有立即重新归一化")
	}

	// 语法错误必须被挡住，且文件不能被写坏
	mustStatus(t, env, "POST", "/api/artists/rules", env.token, map[string]any{"content": `{bad json`}, 400)
}

// 前端把「合并后的完整列表」原样存回来：同一组重复保存不能越存越长。
func TestArtistRulesDedupeOnSave(t *testing.T) {
	dir := t.TempDir()
	full := filepath.Join(dir, artistAliasFile)
	body := `{"aliases":{"DJ筱轩":["筱轩","DJ Xiaoxuan","筱轩","DJ Xiaoxuan","DJ筱轩"]}}`
	if err := os.WriteFile(full, []byte(body), 0o600); err != nil {
		t.Fatal(err)
	}
	r := resolveArtistRules(dir)
	got := r.Aliases["DJ筱轩"]
	want := []string{"筱轩", "DJ Xiaoxuan"}
	if !reflect.DeepEqual(got, want) {
		t.Fatalf("别名没去重/没去掉自我映射：%v", got)
	}
	// 存回同样内容 → 再读一次仍然是两条（幂等）
	if err := os.WriteFile(full, []byte(`{"aliases":{"DJ筱轩":["筱轩","DJ Xiaoxuan"]}}`), 0o600); err != nil {
		t.Fatal(err)
	}
	if again := resolveArtistRules(dir).Aliases["DJ筱轩"]; !reflect.DeepEqual(again, want) {
		t.Fatalf("二次保存后列表变了：%v", again)
	}
}
