package main

import (
	"strings"
	"testing"
)

// stubScrape 替换刮削的两个外部入口：候选固定给一条「歌名 - 歌手 / 专辑 /
// 2001 年 / 摇滚 / 图床地址」，歌词固定给一段可用 LRC。
// 返回 restore，defer 里调它还原，避免污染别的测试。
func stubScrape(t *testing.T, cand scrapeCand, lyric string) {
	t.Helper()
	oldCand, oldLyric := scrapeCandLookup, scrapeLyricFetch
	scrapeCandLookup = func(a *API, tr *Track) scrapeCand { return cand }
	scrapeLyricFetch = func(a *API, tr *Track) (string, string) { return lyric, "stub" }
	t.Cleanup(func() { scrapeCandLookup, scrapeLyricFetch = oldCand, oldLyric })
}

func firstTrackID(t *testing.T, env *testEnv) string {
	t.Helper()
	tr := env.data(t, "GET", "/api/tracks?limit=5", nil)
	items, _ := tr["items"].([]any)
	if len(items) == 0 {
		t.Fatal("库里没有曲目，测试前置不成立")
	}
	return items[0].(map[string]any)["id"].(string)
}

func TestScrapeValidation(t *testing.T) {
	env := newTestEnv(t)
	id := firstTrackID(t, env)

	cases := []struct {
		name string
		body map[string]any
		want int
	}{
		{"没有字段", map[string]any{"ids": []string{id}}, 400},
		{"字段不认识", map[string]any{"ids": []string{id}, "fields": []string{"bpm"}}, 400},
		{"没有曲目", map[string]any{"ids": []string{}, "fields": []string{"album"}}, 400},
		{"超过上限", map[string]any{"ids": manyIDs(id, scrapeMaxTracks+1), "fields": []string{"album"}}, 400},
	}
	for _, c := range cases {
		if code, raw := env.do(t, "POST", "/api/scrape", env.token, c.body); code != c.want {
			t.Fatalf("%s: 期望 %d，实得 %d %s", c.name, c.want, code, raw)
		}
	}
}

func manyIDs(id string, n int) []string {
	out := make([]string, 0, n)
	for i := 0; i < n; i++ {
		// 不能全用同一个 id：服务端会去重，51 个重复 id 只剩 1 个，反而测不到上限。
		out = append(out, id+"-"+strings.Repeat("x", i+1))
	}
	return out
}

func TestScrapeDryRunDoesNotWrite(t *testing.T) {
	env := newTestEnv(t)
	id := firstTrackID(t, env)
	before := env.data(t, "GET", "/api/tracks?limit=5", nil)["items"].([]any)[0].(map[string]any)

	got := env.data(t, "POST", "/api/scrape", map[string]any{
		"ids": []string{id}, "fields": []string{"album"}, "dryRun": true,
	})
	if got["dryRun"] != true {
		t.Fatalf("dryRun 回执不对: %v", got)
	}
	after := env.data(t, "GET", "/api/tracks?limit=5", nil)["items"].([]any)[0].(map[string]any)
	if before["album"] != after["album"] {
		t.Fatalf("dryRun 不该改库: %v -> %v", before["album"], after["album"])
	}
}

func TestScrapeAppliesChosenFieldsOnly(t *testing.T) {
	env := newTestEnv(t)
	id := firstTrackID(t, env)

	stubScrape(t, scrapeCand{
		Hit: true, Name: "Test Song", Singer: "Test Artist",
		Album: "Test Album", Year: 2001, Genre: "Rock",
	}, "[00:01.00]第一句\n[00:05.00]第二句\n")

	got := env.data(t, "POST", "/api/scrape", map[string]any{
		"ids": []string{id}, "fields": []string{"album", "artist"}, "overwrite": true,
	})
	results, _ := got["results"].([]any)
	if len(results) != 1 {
		t.Fatalf("回执条数不对: %v", got)
	}
	one := results[0].(map[string]any)
	if _, ok := one["candidate"]; !ok {
		t.Fatalf("命中候选却没回执候选名: %v", one)
	}
	applied := fieldNames(one["applied"])
	if !strings.Contains(applied, "album") || !strings.Contains(applied, "artist") {
		t.Fatalf("勾中的字段没写: %v", applied)
	}
	if strings.Contains(applied, "year") || strings.Contains(applied, "lyric") {
		t.Fatalf("没勾的字段被写了: %v", applied)
	}

	tr := env.data(t, "GET", "/api/tracks?limit=5", nil)["items"].([]any)[0].(map[string]any)
	if tr["album"] != "Test Album" || tr["artist"] != "Test Artist" {
		t.Fatalf("库里没写进去: album=%v artist=%v", tr["album"], tr["artist"])
	}
}

func TestScrapeSkipsExistingUnlessOverwrite(t *testing.T) {
	env := newTestEnv(t)
	id := firstTrackID(t, env)
	stubScrape(t, scrapeCand{Hit: true, Name: "Test Song", Singer: "Other Artist", Album: "Other Album"}, "")

	got := env.data(t, "POST", "/api/scrape", map[string]any{
		"ids": []string{id}, "fields": []string{"album"}, "overwrite": false,
	})
	one := got["results"].([]any)[0].(map[string]any)
	applied := fieldNames(one["applied"])
	tr := env.data(t, "GET", "/api/tracks?limit=5", nil)["items"].([]any)[0].(map[string]any)
	if tr["album"] != "" && strings.Contains(applied, "album") {
		t.Fatalf("已有专辑却被覆盖: album=%v applied=%v", tr["album"], applied)
	}
}

func TestScrapeNoCandidateSkipsWithoutWriting(t *testing.T) {
	env := newTestEnv(t)
	id := firstTrackID(t, env)
	stubScrape(t, scrapeCand{}, "")

	got := env.data(t, "POST", "/api/scrape", map[string]any{
		"ids": []string{id}, "fields": []string{"album", "cover"}, "overwrite": true,
	})
	one := got["results"].([]any)[0].(map[string]any)
	if n := len(fieldNames(one["applied"])); n != 0 {
		t.Fatalf("无候选却写了 %d 项: %v", n, one["applied"])
	}
	skipped := one["skipped"].([]any)
	if len(skipped) != 2 {
		t.Fatalf("应当两项都报「找不到候选」: %v", skipped)
	}
	for _, it := range skipped {
		pair := it.([]any)
		if pair[1] != "找不到候选" {
			t.Fatalf("跳过原因不对: %v", pair)
		}
	}
}

// fieldNames 把 applied/skipped 的 [字段, 值] 对拼成一行，便于 strings.Contains 断言。
func fieldNames(v any) string {
	pairs, _ := v.([]any)
	var b strings.Builder
	for _, it := range pairs {
		pair, ok := it.([]any)
		if !ok || len(pair) == 0 {
			continue
		}
		if s, ok := pair[0].(string); ok {
			b.WriteString(s + " ")
		}
	}
	return strings.TrimSpace(b.String())
}

// joinAny 把 JSON 数组拼成逗号串，供测试断言字段集合。
func joinAny(v any) string {
	arr, _ := v.([]any)
	out := make([]string, 0, len(arr))
	for _, it := range arr {
		if s, ok := it.(string); ok {
			out = append(out, s)
		}
	}
	return strings.Join(out, ",")
}

// TestSanitizeScrapeFields 字段名收敛：只留已知字段、按固定顺序排、不重复；全丢时给 nil。
// 这条是「记住上次选择」的守门人——脏值一旦进库，下次进页面就拿着它去勾选。
func TestSanitizeScrapeFields(t *testing.T) {
	cases := []struct {
		in   []string
		want string // 逗号拼接；空串表示期望 nil
	}{
		{nil, ""},
		{[]string{"lyric", "Cover", "bogus"}, "cover,lyric"},
		{[]string{"year", "year", "album"}, "album,year"},
		{[]string{"bogus", ""}, ""},
		{[]string{"  LYRIC  "}, "lyric"},
	}
	for _, c := range cases {
		if got := strings.Join(sanitizeScrapeFields(c.in), ","); got != c.want {
			t.Fatalf("sanitizeScrapeFields(%v) = %q，期望 %q", c.in, got, c.want)
		}
	}
}

// TestScrapeFieldsRememberedInSettings 刮削页勾的字段要能存进设置、下次读回，且不顺带改掉别的设置项。
func TestScrapeFieldsRememberedInSettings(t *testing.T) {
	env := newTestEnv(t)
	before := env.data(t, "GET", "/api/settings", nil)["settings"].(map[string]any)
	bitrate := before["transcodeBitrate"]

	if code, raw := env.do(t, "PUT", "/api/settings", env.token, map[string]any{
		"scrapeFields": []string{"lyric", "Cover", "bogus"},
	}); code != 200 {
		t.Fatalf("写刮削字段应 200，实际 %d：%s", code, raw)
	}
	after := env.data(t, "GET", "/api/settings", nil)["settings"].(map[string]any)
	if got := joinAny(after["scrapeFields"]); got != "cover,lyric" {
		t.Fatalf("记住的字段 = %q，期望 cover,lyric", got)
	}
	if after["transcodeBitrate"] != bitrate {
		t.Fatalf("转码码率被顺带改掉了：%v → %v", bitrate, after["transcodeBitrate"])
	}

	// 传空数组 = 恢复默认，不能残留旧值
	if code, raw := env.do(t, "PUT", "/api/settings", env.token, map[string]any{
		"scrapeFields": []string{},
	}); code != 200 {
		t.Fatalf("清空刮削字段应 200，实际 %d：%s", code, raw)
	}
	after = env.data(t, "GET", "/api/settings", nil)["settings"].(map[string]any)
	if got := joinAny(after["scrapeFields"]); got != "" {
		t.Fatalf("清空后不该再有字段，实际 %q", got)
	}
}
