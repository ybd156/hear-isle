package main

import (
	"encoding/json"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

// 官方客户端的 lyric/list DTO 是
// LyricDto{guid, content, isLRC, offset, source(Int?)} + LyricDataDto{list, preferred(String?)}，
// 且 preferred 存的是**歌词条的 guid**。以前返回 id/lyric/source:"local"/preferred:0，
// 客户端反序列化后拿不到 content，界面只能显示「暂无歌词」。
func TestCompatLyricMatchesClientDto(t *testing.T) {
	dataDir := t.TempDir()
	db, err := OpenDB(dataDir)
	if err != nil {
		t.Fatal(err)
	}
	api := NewAPI(db, nil, OpenCovers(filepath.Join(dataDir, "covers")), nil, "", nil)
	if err := os.MkdirAll(api.lyricDir(), 0o755); err != nil {
		t.Fatal(err)
	}

	// 整首才算数（残片会被 lyricForName 有意忽略并重新联网），所以喂 12 行
	var buf strings.Builder
	for i := 0; i < 12; i++ {
		buf.WriteString("[00:" + string(rune('1'+i%9)) + "0.00]窗外的麻雀 在电线杆上多嘴\n")
	}
	body := buf.String()
	name := "name_" + sha1hex("lyric|七里香|周杰伦")[:16] + ".lrc"
	if err := os.WriteFile(filepath.Join(api.lyricDir(), name), []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}

	rec := httptest.NewRecorder()
	api.compatLyric(rec, httptest.NewRequest("GET",
		"/music/api/v1/lyric/list?title=七里香&artist=周杰伦", nil))

	var out map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &out); err != nil {
		t.Fatalf("响应不是 JSON：%s", rec.Body.String())
	}
	if out["code"] != float64(0) {
		t.Fatalf("应成功，实际 %v", out)
	}
	data, _ := out["data"].(map[string]any)
	list, _ := data["list"].([]any)
	if len(list) != 1 {
		t.Fatalf("应给出一条歌词，实际 %v", out)
	}
	row, _ := list[0].(map[string]any)
	if row["content"] != body {
		t.Fatalf("content 应是 LRC 正文，实际 %q", row["content"])
	}
	if row["isLRC"] != true {
		t.Fatalf("带时间轴应报 isLRC=true，实际 %v", row["isLRC"])
	}
	guid, _ := row["guid"].(string)
	if guid == "" {
		t.Fatalf("歌词条必须有 guid，实际 %v", row)
	}
	if data["preferred"] != guid {
		t.Fatalf("preferred 必须等于歌词条 guid（客户端按它挑），实际 %v / %q", data["preferred"], guid)
	}
	if _, ok := row["source"].(float64); !ok {
		t.Fatalf("source 必须是数字（客户端模型是 Int?），实际 %T %v", row["source"], row["source"])
	}
	// 自研 web 端还在读 id/lyric，两个旧键不能丢
	if row["id"] == nil || row["lyric"] != body {
		t.Fatalf("旧键 id/lyric 应保留，实际 %v", row)
	}
}

// lyricIsLRC 决定客户端走「逐行同步」还是「整段文本」，判错会退化成无时间轴。
func TestLyricIsLRC(t *testing.T) {
	cases := []struct {
		in   string
		want bool
	}{
		{"[00:01.00]一句\n[00:05.00]两句\n", true},
		{"[123:45.678]长分钟\n", true},
		{"[ti:七里香]\n[ar:周杰伦]\n正文没有时间轴\n", false},
		{"", false},
		{"[abc]不是时间轴\n", false},
	}
	for _, c := range cases {
		if got := lyricIsLRC(c.in); got != c.want {
			t.Fatalf("%q：期望 %v，实得 %v", c.in, c.want, got)
		}
	}
}

// 飞牛客户端只有在 hasLyric=true 时才会来说「给我词」，所以这里必须乐观：
// 只要歌名在手，就算还没抓过也先报「有」。等它真的来要，再现场刮削。
func TestCompatTrackReportsOptimisticLyric(t *testing.T) {
	with := compatTrackObj(&Track{ID: "t1", Title: "七里香", Artist: "周杰伦"}, nil)
	if with["hasLyric"] != true {
		t.Fatalf("有歌名就该报 hasLyric=true，实际 %v", with["hasLyric"])
	}
	if with["lyricId"] != "local" {
		t.Fatalf("lyricId 应为 local，实际 %v", with["lyricId"])
	}

	// 有本地 .lrc 同样报有，且不是「猜」出来的结果
	file := compatTrackObj(&Track{ID: "t2", Title: "稻香", LyricPath: "/music/stream/t2/lyric"}, nil)
	if file["hasLyric"] != true {
		t.Fatalf("有 .lrc 应报 hasLyric=true，实际 %v", file["hasLyric"])
	}

	// 连歌名都没有的（纯占位行）不能瞎报，否则客户端会反复来要词
	empty := compatTrackObj(&Track{ID: "t3"}, nil)
	if empty["hasLyric"] != false || empty["lyricId"] != "" {
		t.Fatalf("无歌名无 .lrc 应报 false/空，实际 %v / %v", empty["hasLyric"], empty["lyricId"])
	}
}

// 刮削结果要能说清「这个值是哪个源给的」：前端据此显示「网易（来自 lx:xxx）」。
func TestScrapeReportsFieldSources(t *testing.T) {
	env := newTestEnv(t)
	id := firstTrackID(t, env)
	stubScrape(t, scrapeCand{
		// 专辑名故意给成和 tag 里不同的值：值没变的话会被判「跳过」，测不到来源
		Hit: true, Name: "七里香", Singer: "周杰伦", Album: "七里香（2004 重发）", Year: 2004, Genre: "流行",
		Cover: "http://127.0.0.1:1/cover.jpg", Source: "lx:某脚本",
	}, "[00:01.00]窗外的麻雀\n")

	got := env.data(t, "POST", "/api/scrape", map[string]any{
		"ids": []string{id}, "fields": []string{"album", "genre"}, "dryRun": true,
		"overwrite": true,
	})
	results, _ := got["results"].([]any)
	if len(results) != 1 {
		t.Fatalf("应有 1 条结果，实际 %d", len(results))
	}
	row := results[0].(map[string]any)
	sources, _ := row["sources"].(map[string]any)
	// overwrite=true 才保证 album 真的被改写（原始 tag 里本来就有专辑）
	if sources["album"] != "lx:某脚本" {
		t.Fatalf("专辑来源应记脚本名，实际 %v", sources["album"])
	}
	if sources["genre"] != "lx:某脚本" {
		t.Fatalf("曲风来源应记脚本名，实际 %v", sources)
	}
	if row["source"] != "lx:某脚本" {
		t.Fatalf("顶层候选来源应记脚本名，实际 %v", row["source"])
	}
}

func TestScrapeSrcLabel(t *testing.T) {
	// 残片不该算「整首」：酷狗列表里有只有两行的第三方词
	if lyricRich("[00:01.00]有\n[00:02.00]还记得你说\n") {
		t.Fatal("两行残片不该判成整首")
	}
	var many strings.Builder
	for i := 0; i < 10; i++ {
		many.WriteString("[00:0" + string(rune('0'+i%10)) + ".00]一句\n")
	}
	if !lyricRich(many.String()) {
		t.Fatal("十行带时间戳应判成整首")
	}
	cases := []struct {
		name string
		in   map[string]any
		want string
	}{
		{"洛雪脚本带名", map[string]any{"lx": true, "lxName": "小蜗"}, "lx:小蜗"},
		{"洛雪脚本无名", map[string]any{"lx": true}, "lx"},
		{"内置源", map[string]any{"source": "kugou"}, "kugou"},
		{"别的键名", map[string]any{"provider": "gequbao"}, "gequbao"},
		{"啥都没有", map[string]any{}, ""},
	}
	for _, c := range cases {
		if got := scrapeSrcLabel(c.in); got != c.want {
			t.Fatalf("%s：期望 %q，实得 %q", c.name, c.want, got)
		}
	}
}

// 预检必须真的去找候选、真的比对：以前它只回显歌名，
// 界面上「预检」和没点一样，看不出会改什么、来自哪个源。
func TestScrapeDryRunShowsWhatWouldChange(t *testing.T) {
	env := newTestEnv(t)
	id := firstTrackID(t, env)
	before := env.data(t, "GET", "/api/tracks?limit=5", nil)["items"].([]any)[0].(map[string]any)

	stubScrape(t, scrapeCand{
		Hit: true, Name: "七里香", Singer: "周杰伦", Album: "七里香（2004 重发）",
		Year: 2004, Genre: "流行", Source: "kugou",
	}, "")
	got := env.data(t, "POST", "/api/scrape", map[string]any{
		"ids": []string{id}, "fields": []string{"album", "genre"},
		"dryRun": true, "overwrite": true,
	})
	if got["touched"] == nil || got["touched"].(float64) == 0 {
		t.Fatalf("预检应报告会改几首，实际 %v", got["touched"])
	}
	row := got["results"].([]any)[0].(map[string]any)
	if row["candidate"] == nil || row["candidate"] == "" {
		t.Fatalf("预检应给出候选名，实际 %v", row["candidate"])
	}
	if ap, _ := row["applied"].([]any); len(ap) == 0 {
		t.Fatalf("预检应列出会改的字段，实际 %v", row)
	}
	sources, _ := row["sources"].(map[string]any)
	if sources["album"] != "kugou" {
		t.Fatalf("预检也要标来源，实际 %v", sources)
	}

	after := env.data(t, "GET", "/api/tracks?limit=5", nil)["items"].([]any)[0].(map[string]any)
	if after["album"] != before["album"] {
		t.Fatalf("预检不该写库：%v → %v", before["album"], after["album"])
	}
}

// 按「歌名+歌手」抓到的词要落盘复用：第二次问同一个名字不再联网。
func TestLyricForNameReusesCache(t *testing.T) {
	dataDir := t.TempDir()
	db, err := OpenDB(dataDir)
	if err != nil {
		t.Fatal(err)
	}
	api := NewAPI(db, nil, OpenCovers(filepath.Join(dataDir, "covers")), nil, "", nil)

	// 缓存里放的必须是「整首」：两行残片会被有意忽略并重新抓一次
	var buf strings.Builder
	for i := 0; i < 12; i++ {
		buf.WriteString("[00:" + string(rune('1'+i%9)) + "0.00]窗外的麻雀 在电线杆上多嘴\n")
	}
	want := buf.String()
	if err := os.MkdirAll(api.lyricDir(), 0o755); err != nil {
		t.Fatal(err)
	}
	sum := sha1hex("lyric|七里香|周杰伦")
	if err := os.WriteFile(filepath.Join(api.lyricDir(), "name_"+sum[:16]+".lrc"), []byte(want), 0o644); err != nil {
		t.Fatal(err)
	}

	if got := api.lyricForName("七里香", "周杰伦"); got != want {
		t.Fatalf("应命中缓存文件，实际 %q", got)
	}
	// 空格差异不该造成重复抓取
	if got := api.lyricForName(" 七里香 ", " 周杰伦 "); got != want {
		t.Fatalf("去空格后应命中同一缓存，实际 %q", got)
	}
	// 抓不到的情况预先标 miss，免得测试真的去联网等满 3.5s 预算
	missKey := "name:" + sha1hex("lyric|没人听过的歌名|无名氏")[:16]
	lyricMissMu.Lock()
	lyricMiss[missKey] = time.Now().Add(time.Minute)
	lyricMissMu.Unlock()
	t.Cleanup(func() {
		lyricMissMu.Lock()
		delete(lyricMiss, missKey)
		lyricMissMu.Unlock()
	})
	if got := api.lyricForName("没人听过的歌名", "无名氏"); got != "" {
		t.Fatalf("标记 miss 后应直接返回空串，实际 %q", got)
	}
}

// Subsonic 的 getLyrics 以前只认 t.LyricPath，远程/无 lrc 的曲目一律空。
// 现在要能按 id 找到曲目并给出本地词（抓不到才联网）。
func TestSubsonicGetLyricsUsesLocalLrc(t *testing.T) {
	env := newTestEnv(t)
	items, _ := env.data(t, "GET", "/api/tracks?limit=20", nil)["items"].([]any)
	var id string
	for _, it := range items {
		m := it.(map[string]any)
		if m["title"] == "稻香" && m["lyricPath"] != nil && m["lyricPath"] != "" {
			id = m["id"].(string)
			break
		}
	}
	if id == "" {
		t.Fatal("测试库里应有带 .lrc 的《稻香》")
	}
	// 别让测试真的去联网：把这个 id 标成「刚抓过、没抓到」，
	// 走的就是「本地残片兜底」这条分支，也不会等满 3.5s 预算。
	lyricMissMu.Lock()
	lyricMiss[id] = time.Now().Add(time.Minute)
	lyricMissMu.Unlock()
	t.Cleanup(func() {
		lyricMissMu.Lock()
		delete(lyricMiss, id)
		lyricMissMu.Unlock()
	})
	code, body := env.do(t, "GET", "/rest/getLyrics.view?u=admin&p=admin&v=1.16.1&c=test&f=json&id="+id, "", nil)
	if code != 200 {
		t.Fatalf("getLyrics HTTP %d：%s", code, body)
	}
	var raw map[string]any
	if err := json.Unmarshal(body, &raw); err != nil {
		t.Fatalf("响应不是 JSON：%s", body)
	}
	resp, _ := raw["subsonic-response"].(map[string]any)
	if resp["status"] != "ok" {
		t.Fatalf("getLyrics 应成功，实际 %v", raw)
	}
	ly, _ := resp["lyrics"].(map[string]any)
	// Subsonic 规范里歌词正文就叫 value（兼容客户端可能读 lyric，两个都认）
	text, _ := ly["value"].(string)
	if text == "" {
		text, _ = ly["lyric"].(string)
	}
	if !strings.Contains(text, "对这个世界") {
		t.Fatalf("应返回本地 .lrc 内容，实际 %q（整体 %v）", text, raw)
	}
}

// 客户端「暂无歌词」的真因：词已经按曲目 id 落在 <data>/lyrics/<id>.lrc，
// 但 t.LyricPath 没回填，再碰上 miss 缓存就直接返回空串。
// 现在 lyricForTrack 必须认这份按 id 落盘的词，并清掉 miss。
func TestLyricForTrackUsesByIDFile(t *testing.T) {
	dataDir := t.TempDir()
	db, err := OpenDB(dataDir)
	if err != nil {
		t.Fatal(err)
	}
	api := NewAPI(db, nil, OpenCovers(filepath.Join(dataDir, "covers")), nil, "", nil)
	t.Setenv("SY_LYRIC_ENRICH", "off")

	const id = "lyrictest00000001"
	rich := "[00:01.00]第一句词\n[00:05.00]第二句词\n[00:09.00]第三句词\n[00:13.00]第四句词\n" +
		"[00:17.00]第五句词\n[00:21.00]第六句词\n[00:25.00]第七句词\n[00:29.00]第八句词\n"
	if err := os.MkdirAll(api.lyricDir(), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(api.lyricDir(), id+".lrc"), []byte(rich), 0o644); err != nil {
		t.Fatal(err)
	}
	lyricMissMu.Lock()
	lyricMiss[id] = time.Now().Add(time.Minute)
	lyricMissMu.Unlock()
	t.Cleanup(func() {
		lyricMissMu.Lock()
		delete(lyricMiss, id)
		lyricMissMu.Unlock()
	})

	tr := &Track{ID: id, Title: "按 id 落盘的词", Artist: "测试"}
	if got := api.lyricForTrack(tr); got != rich {
		t.Fatalf("应命中 lyrics/%s.lrc，实际 %q", id, got)
	}
	if lyricMissed(id) {
		t.Fatal("命中本地整首词后应清掉 miss，否则 5 分钟内继续返回空")
	}
	if tr.LyricPath == "" {
		t.Fatal("应把命中的路径回填到 LyricPath，下次直接命中")
	}
}
