package main

import (
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"tingyu/sources"
)

// ===== merged from online_test.go =====

// stubSidecar 模拟 musicdl sidecar 的契约，用来验证 Go 侧的代理行为
// （不依赖真实 Python 服务与外部音源）。
func stubSidecar(t *testing.T) *httptest.Server {
	t.Helper()
	mux := http.NewServeMux()
	mux.HandleFunc("/healthz", func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Bearer secret" {
			w.WriteHeader(401)
			w.Write([]byte(`{"error":"bad token"}`))
			return
		}
		w.Write([]byte(`{"ok":true,"musicdl":"0.0.0-stub"}`))
	})
	mux.HandleFunc("/search", func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Query().Get("q") == "" {
			w.WriteHeader(400)
			w.Write([]byte(`{"error":"missing q"}`))
			return
		}
		w.Write([]byte(`{"items":[{"source":"netease","id":"1","name":"稻香","singer":"周杰伦","album":"魔杰座","ext":"mp3","size":1234,"url":"http://x/y.mp3"}],"errors":[{"source":"migu","error":"timeout"}]}`))
	})
	mux.HandleFunc("/lyric", func(w http.ResponseWriter, r *http.Request) {
		w.Write([]byte(`{"lyric":"[00:01.00]对这个世界如果你有太多的抱怨\n[00:05.00]跌倒了就不敢继续往前走","has_lyric":true}`))
	})
	mux.HandleFunc("/download", func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodPost {
			w.WriteHeader(405)
			return
		}
		var in map[string]any
		json.NewDecoder(r.Body).Decode(&in)
		if in["name"] == "" {
			w.WriteHeader(400)
			w.Write([]byte(`{"error":"missing name"}`))
			return
		}
		tok, _ := in["token"].(string)
		w.Write([]byte(`{"saved":true,"path":"/music/在线/稻香.mp3","bytes":1234,"got_token":"` + tok + `"}`))
	})
	mux.HandleFunc("/probe", func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodPost {
			w.WriteHeader(405)
			return
		}
		var in struct {
			Items  []map[string]any `json:"items"`
			Budget float64          `json:"budget"`
		}
		json.NewDecoder(r.Body).Decode(&in)
		out := make([]map[string]any, 0, len(in.Items))
		for _, it := range in.Items {
			key, _ := it["key"].(string)
			if strings.Contains(key, "bad") {
				out = append(out, map[string]any{
					"key": key, "playable": false, "definitive": true, "size": 185000,
					"reason": "只有试听片段（185000 字节）", "ctype": "audio/mpeg",
				})
				continue
			}
			out = append(out, map[string]any{
				"key": key, "playable": true, "definitive": true, "size": 9000000, "ctype": "audio/mpeg", "ms": 120,
			})
		}
		json.NewEncoder(w).Encode(map[string]any{"items": out})
	})
	return httptest.NewServer(mux)
}

func newOnlineEnv(t *testing.T, sidecarURL string) *testEnv {
	t.Helper()
	// 这些用例是拿 stub sidecar 验证代理行为的，关掉 Go 原生源，
	// 免得顺手打到真实源站（既有测试的价值就在于完全不依赖外网）。
	t.Setenv("SY_ONLINE_GO", "off")
	lib := t.TempDir()
	writeTemp(t, lib, "a/x.mp3", buildMP3("x", "y", "z", nil))
	dataDir := t.TempDir()
	db, err := OpenDB(dataDir)
	if err != nil {
		t.Fatal(err)
	}
	db.EnsureRoots([]string{lib})
	db.PutUser(&User{Name: "admin", Salt: "s", Hash: hashPassword("s", "admin")})
	covers := OpenCovers(dataDir + "/covers")
	sc := NewScanner(db, covers, dataDir+"/lyrics")
	api := NewAPI(db, sc, covers, webHandler(), "", newOnlineClient(sidecarURL, "secret"))
	srv := httptest.NewServer(api.Routes())
	t.Cleanup(srv.Close)
	env := &testEnv{srv: srv, lib: lib, sc: sc}
	env.token = env.login(t, "admin", "admin")
	return env
}

func TestOnlineSearchProxy(t *testing.T) {
	side := stubSidecar(t)
	defer side.Close()
	env := newOnlineEnv(t, side.URL)

	d := env.data(t, "GET", "/api/online/search?q="+urlEnc("稻香"), nil)
	items := d["items"].([]any)
	if len(items) != 1 {
		t.Fatalf("应返回 1 条结果，实际 %d", len(items))
	}
	first := items[0].(map[string]any)
	if first["name"] != "稻香" || first["source"] != "netease" {
		t.Fatalf("结果字段不对: %v", first)
	}
	// 单源失败要透传给前端，而不是整体失败
	errs := d["errors"].([]any)
	if len(errs) != 1 {
		t.Fatalf("单源错误应透传: %v", d["errors"])
	}

	if code, _ := env.do(t, "GET", "/api/online/search?q=", env.token, nil); code != 400 {
		t.Fatalf("空关键词应 400，实际 %d", code)
	}
}

func TestOnlineDownloadTriggersScan(t *testing.T) {
	side := stubSidecar(t)
	defer side.Close()
	env := newOnlineEnv(t, side.URL)

	d := env.data(t, "POST", "/api/online/download", map[string]any{
		"source": "netease", "id": "1", "token": "tk-123", "name": "稻香", "singer": "周杰伦", "album": "魔杰座",
	})
	if d["saved"] != true || d["path"] != "/music/在线/稻香.mp3" {
		t.Fatalf("下载返回不对: %v", d)
	}
	if d["got_token"] != "tk-123" {
		t.Fatalf("token 没有透传给 sidecar: %v", d["got_token"])
	}

	// 下载后应自动触发扫描（此处只是断言接口不报错且扫描状态可读）
	env.data(t, "GET", "/api/scan", nil)
	env.waitScan(t)
}

func TestOnlineDisabled(t *testing.T) {
	env := newTestEnv(t) // 这个 env 没配 online
	code, body := env.do(t, "GET", "/api/online/search?q=x", env.token, nil)
	if code != 503 || !strings.Contains(string(body), "SY_ONLINE_URL") {
		t.Fatalf("未配置时应 503 并提示配置项，实际 %d %s", code, body)
	}
}

func TestOnlineBadToken(t *testing.T) {
	side := stubSidecar(t)
	defer side.Close()
	lib := t.TempDir()
	dataDir := t.TempDir()
	db, _ := OpenDB(dataDir)
	db.EnsureRoots([]string{lib})
	db.PutUser(&User{Name: "admin", Salt: "s", Hash: hashPassword("s", "admin")})
	covers := OpenCovers(dataDir + "/covers")
	sc := NewScanner(db, covers, dataDir+"/lyrics")
	api := NewAPI(db, sc, covers, webHandler(), "", newOnlineClient(side.URL, "wrong"))
	srv := httptest.NewServer(api.Routes())
	defer srv.Close()
	env := &testEnv{srv: srv, lib: lib, sc: sc}
	env.token = env.login(t, "admin", "admin")

	code, body := env.do(t, "GET", "/api/online/health", env.token, nil)
	if code != 502 {
		t.Fatalf("sidecar 401 应映射成 502，实际 %d %s", code, body)
	}
}

func TestOnlineProbeMarksUnplayableAndCaches(t *testing.T) {
	side := stubSidecar(t)
	defer side.Close()
	env := newOnlineEnv(t, side.URL)

	body := map[string]any{
		"budget": 5,
		"items": []map[string]string{
			{"key": "good-1", "token": "t1", "source": "netease", "id": "1"},
			{"key": "bad-1", "token": "t2", "source": "kuwo", "id": "2"},
		},
	}
	data := env.data(t, "POST", "/api/online/probe", body)
	items, _ := data["items"].([]any)
	if len(items) != 2 {
		t.Fatalf("期望 2 条探测结果，实际 %d: %v", len(items), data)
	}
	got := map[string]map[string]any{}
	for _, it := range items {
		m, _ := it.(map[string]any)
		key, _ := m["key"].(string)
		got[key] = m
	}
	if p, ok := got["good-1"]["playable"].(bool); !ok || !p {
		t.Fatalf("good-1 应可播: %v", got["good-1"])
	}
	if p, ok := got["bad-1"]["playable"].(bool); !ok || p {
		t.Fatalf("bad-1 应判不可播: %v", got["bad-1"])
	}
	if reason, _ := got["bad-1"]["reason"].(string); !strings.Contains(reason, "试听片段") {
		t.Fatalf("不可播应带原因，实际 %q", reason)
	}

	// 第二次同样的 key 必须走缓存（cached=true），不再打 sidecar
	data2 := env.data(t, "POST", "/api/online/probe", body)
	items2, _ := data2["items"].([]any)
	cached := 0
	for _, it := range items2 {
		if m, ok := it.(map[string]any); ok {
			if c, _ := m["cached"].(bool); c {
				cached++
			}
		}
	}
	if cached != 2 {
		t.Fatalf("第二次应全部命中缓存，实际 cached=%d", cached)
	}
}

func TestEnrichDownloadedWritesLyricInsideLibrary(t *testing.T) {
	side := stubSidecar(t)
	defer side.Close()

	lib := t.TempDir()
	dataDir := t.TempDir()
	db, err := OpenDB(dataDir)
	if err != nil {
		t.Fatal(err)
	}
	db.EnsureRoots([]string{lib})
	covers := OpenCovers(dataDir + "/covers")
	sc := NewScanner(db, covers, dataDir+"/lyrics")
	api := NewAPI(db, sc, covers, webHandler(), "", newOnlineClient(side.URL, "secret"))

	dir := filepath.Join(lib, "在线")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	audio := filepath.Join(dir, "稻香.mp3")
	if err := os.WriteFile(audio, buildMP3("稻香", "周杰伦", "魔杰座", nil), 0o644); err != nil {
		t.Fatal(err)
	}

	res := api.enrichDownloaded(audio, downloadMeta{
		Source: "netease", ID: "1", Name: "稻香", Singer: "周杰伦", Album: "魔杰座",
	})
	if !res.Lyric {
		t.Fatalf("应写入歌词，实际 %+v", res)
	}
	lrc := strings.TrimSuffix(audio, ".mp3") + ".lrc"
	b, err := os.ReadFile(lrc)
	if err != nil || !strings.Contains(string(b), "跌倒了就不敢继续往前走") {
		t.Fatalf("歌词文件内容不对: %v %q", err, string(b))
	}

	// 已有歌词时不覆盖
	if err := os.WriteFile(lrc, []byte("[00:00.00]用户自己改的歌词\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	api.enrichDownloaded(audio, downloadMeta{Source: "netease", ID: "1", Name: "稻香"})
	b2, _ := os.ReadFile(lrc)
	if !strings.Contains(string(b2), "用户自己改的歌词") {
		t.Fatalf("已有歌词被覆盖了: %q", string(b2))
	}
}

func TestEnrichDownloadedSkipsOutsideLibrary(t *testing.T) {
	side := stubSidecar(t)
	defer side.Close()

	lib := t.TempDir()
	dataDir := t.TempDir()
	db, _ := OpenDB(dataDir)
	db.EnsureRoots([]string{lib})
	covers := OpenCovers(dataDir + "/covers")
	sc := NewScanner(db, covers, dataDir+"/lyrics")
	api := NewAPI(db, sc, covers, webHandler(), "", newOnlineClient(side.URL, "secret"))

	outside := filepath.Join(t.TempDir(), "别处.mp3")
	if err := os.WriteFile(outside, buildMP3("x", "y", "z", nil), 0o644); err != nil {
		t.Fatal(err)
	}
	res := api.enrichDownloaded(outside, downloadMeta{Source: "netease", ID: "1", Name: "x", Cover: "http://127.0.0.1:1/x.jpg"})
	if res.Lyric || res.Cover {
		t.Fatalf("曲库外不应写入任何文件: %+v", res)
	}
	if !strings.Contains(res.Note, "曲库") {
		t.Fatalf("应说明跳过原因: %+v", res)
	}
	if _, err := os.Stat(strings.TrimSuffix(outside, ".mp3") + ".lrc"); err == nil {
		t.Fatal("曲库外不应生成 .lrc")
	}
}

// ===== merged from online_go_test.go =====

// goTestSource 是本包测试专用的假音源：Go 通道的搜索/解析行为全由用例注入。
type goTestSource struct {
	search  func(ctx context.Context, kw string, limit int) ([]sources.Song, error)
	resolve func(ctx context.Context, s sources.Song) (string, error)
}

func (goTestSource) Name() string { return "gotest" }

func (g goTestSource) Search(ctx context.Context, kw string, limit int) ([]sources.Song, error) {
	if g.search == nil {
		return nil, nil
	}
	return g.search(ctx, kw, limit)
}

func (g goTestSource) Resolve(ctx context.Context, s sources.Song) (string, error) {
	if g.resolve == nil {
		return "", sources.ErrNoURL
	}
	return g.resolve(ctx, s)
}

// stubGoSearch 把「跨源兜底」搜索换成测试内实现：否则用例会打到真实源站，
// 既慢又不可能稳定（真实站点会真的返回稻香，兜底用例就永远回不到 sidecar）。
func stubGoSearch(t *testing.T, fn func(context.Context, string, int, ...string) []sources.Song) {
	t.Helper()
	old := onlineGoSearch
	onlineGoSearch = fn
	t.Cleanup(func() { onlineGoSearch = old })
}

func TestOnlineGoSearchPrefersNativeSource(t *testing.T) {
	side := stubSidecar(t)
	defer side.Close()
	env := newOnlineEnv(t, side.URL)
	t.Setenv("SY_ONLINE_GO", "1") // newOnlineEnv 默认关了开关，这里显式打开

	sources.Register(goTestSource{search: func(context.Context, string, int) ([]sources.Song, error) {
		return []sources.Song{{Source: "gotest", ID: "g1", Name: "稻香", Singer: "周杰伦"}}, nil
	}})

	d := env.data(t, "GET", "/api/online/search?q="+urlEnc("稻香")+"&sources=gotest", nil)
	items := d["items"].([]any)
	if len(items) != 1 {
		t.Fatalf("应只用 Go 源返回 1 条，实际 %d: %v", len(items), d)
	}
	first := items[0].(map[string]any)
	if first["source"] != "gotest" || first["id"] != "g1" {
		t.Fatalf("Go 结果字段不对: %v", first)
	}
}

func TestOnlineGoSearchStreamWritesNDJSON(t *testing.T) {
	side := stubSidecar(t)
	defer side.Close()
	env := newOnlineEnv(t, side.URL)
	t.Setenv("SY_ONLINE_GO", "1")

	sources.Register(goTestSource{search: func(context.Context, string, int) ([]sources.Song, error) {
		return []sources.Song{{Source: "gotest", ID: "g2", Name: "晴天"}}, nil
	}})

	code, body := env.do(t, "GET", "/api/online/search/stream?q=x&sources=gotest", env.token, nil)
	if code != 200 {
		t.Fatalf("流式搜索应 200，实际 %d %s", code, body)
	}
	lines := strings.Split(strings.TrimSpace(string(body)), "\n")
	if len(lines) < 2 {
		t.Fatalf("NDJSON 至少要 source+done 两行，实际 %q", body)
	}
	var first map[string]any
	if err := json.Unmarshal([]byte(lines[0]), &first); err != nil {
		t.Fatalf("第一行不是合法 JSON: %v", err)
	}
	if first["type"] != "source" || first["source"] != "gotest" {
		t.Fatalf("第一行应是 source 消息: %v", first)
	}
	if got := first["items"].([]any); len(got) != 1 {
		t.Fatalf("source 消息应带 1 条结果: %v", first["items"])
	}
	var last map[string]any
	if err := json.Unmarshal([]byte(lines[len(lines)-1]), &last); err != nil {
		t.Fatalf("最后一行不是合法 JSON: %v", err)
	}
	if last["type"] != "done" {
		t.Fatalf("最后一行应是 done: %v", last)
	}
}

func TestOnlineGoDownloadSavesDirectLink(t *testing.T) {
	side := stubSidecar(t)
	defer side.Close()
	audio := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "audio/mpeg")
		w.Write([]byte(strings.Repeat("MP3", 100)))
	}))
	defer audio.Close()

	env := newOnlineEnv(t, side.URL)
	t.Setenv("SY_ONLINE_GO", "1")
	stubGoSearch(t, func(context.Context, string, int, ...string) []sources.Song { return nil })
	sources.Register(goTestSource{
		search: func(context.Context, string, int) ([]sources.Song, error) { return nil, nil },
		resolve: func(context.Context, sources.Song) (string, error) {
			return audio.URL + "/a.mp3", nil
		},
	})

	d := env.data(t, "POST", "/api/online/download", map[string]any{
		"source": "gotest", "id": "g1", "name": "稻香", "singer": "周杰伦", "album": "魔杰座",
	})
	if d["saved"] != true {
		t.Fatalf("Go 直链应下载成功: %v", d)
	}
	path, _ := d["path"].(string)
	if !strings.Contains(path, "在线") || !strings.HasSuffix(path, ".mp3") {
		t.Fatalf("落盘路径不对: %q", path)
	}
	st, err := os.Stat(path)
	// 补标签/封面会往里追加字节，只要求「至少原始音频长度」
	if err != nil || st.Size() < 300 {
		t.Fatalf("落盘文件不对: %v size=%v", err, st)
	}
	// 下载后会自动触发扫描：等它跑完再退，否则 t.TempDir 清理会撞上正在写文件的扫描器
	env.waitScan(t)
}

func TestOnlineGoDownloadFallsBackToSidecar(t *testing.T) {
	side := stubSidecar(t)
	defer side.Close()
	env := newOnlineEnv(t, side.URL)
	t.Setenv("SY_ONLINE_GO", "1")
	stubGoSearch(t, func(context.Context, string, int, ...string) []sources.Song { return nil })
	// Go 侧解析必然失败：既没有同曲候选，直链也拿不到
	sources.Register(goTestSource{
		search: func(context.Context, string, int) ([]sources.Song, error) { return nil, nil },
		resolve: func(context.Context, sources.Song) (string, error) {
			return "", sources.ErrNoURL
		},
	})

	d := env.data(t, "POST", "/api/online/download", map[string]any{
		"source": "gotest", "id": "g1", "token": "tk-123", "name": "稻香", "singer": "周杰伦", "album": "魔杰座",
	})
	if d["saved"] != true || d["path"] != "/music/在线/稻香.mp3" {
		t.Fatalf("应回落到 sidecar 下载: %v", d)
	}
	env.waitScan(t)
}

// Go 源的条目没有 sidecar token，试听前必须先由本进程把 (source,id) 换成直链。
func TestOnlineGoResolveReturnsDirectURL(t *testing.T) {
	side := stubSidecar(t)
	defer side.Close()
	env := newOnlineEnv(t, side.URL)
	t.Setenv("SY_ONLINE_GO", "1")
	stubGoSearch(t, func(context.Context, string, int, ...string) []sources.Song { return nil })
	sources.Register(goTestSource{resolve: func(context.Context, sources.Song) (string, error) {
		return "https://sharefs.kugou.com/a.mp3", nil
	}})

	d := env.data(t, "GET", "/api/online/resolve?source=gotest&id=g1&name="+urlEnc("稻香")+"&singer="+urlEnc("周杰伦"), nil)
	item, ok := d["item"].(map[string]any)
	if !ok {
		t.Fatalf("应返回 item: %v", d)
	}
	if item["direct"] != true || item["url"] != "https://sharefs.kugou.com/a.mp3" {
		t.Fatalf("Go 解析应给出直链: %v", item)
	}
}

// 直链模式的 preview 完全绕开 sidecar：sidecar 停掉也必须能出声。
func TestOnlinePreviewDirectStreamsWithoutSidecar(t *testing.T) {
	audio := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "audio/mpeg")
		w.Write([]byte(strings.Repeat("MP3", 64)))
	}))
	defer audio.Close()

	env := newOnlineEnv(t, "") // sidecar 地址为空 = 完全不可用
	t.Setenv("SY_ONLINE_DIRECT_ANY", "1")

	code, body := env.do(t, "GET", "/api/online/preview?url="+urlEnc(audio.URL+"/a.mp3")+
		"&source=gotest&id=g1&name="+urlEnc("稻香")+"&singer="+urlEnc("周杰伦"), env.token, nil)
	if code != 200 {
		t.Fatalf("直链试听应 200，实际 %d %s", code, body)
	}
	if len(body) < 100 {
		t.Fatalf("应把音频字节转发给客户端，实际 %d 字节", len(body))
	}
	env.waitScan(t)
}

// 白名单之外的主机不许由服务端转发，避免这个接口变成任意 URL 代理。
func TestOnlinePreviewRejectsNonAllowlistedHost(t *testing.T) {
	env := newOnlineEnv(t, "")
	t.Setenv("SY_ONLINE_DIRECT_ANY", "")
	t.Setenv("SY_ONLINE_DIRECT_HOSTS", "")

	code, body := env.do(t, "GET", "/api/online/preview?url="+urlEnc("http://127.0.0.1:1/a.mp3"), env.token, nil)
	if code != 400 {
		t.Fatalf("非白名单直链应 400，实际 %d %s", code, body)
	}
}

// ===== merged from online_match_test.go =====

func mkItems(names ...string) []any {
	out := make([]any, 0, len(names))
	for _, n := range names {
		out = append(out, map[string]any{"name": n, "singer": "某人", "playable": true})
	}
	return out
}

// 搜索「同花顺」时，原唱必须排在 Live/翻唱/伴奏版前面——这是用户报"排序一塌糊涂"的核心。
func TestRankPutsOriginalFirst(t *testing.T) {
	items := mkItems(
		"同花顺 (Live)",
		"同花顺 (伴奏)",
		"同花顺",
		"同花顺 (翻自 张三)",
	)
	ranked := rankOnlineItems(items, "同花顺", matchSmart)
	if len(ranked) != 4 {
		t.Fatalf("智能匹配不该丢条目，实际 %d 条", len(ranked))
	}
	first := ranked[0].(map[string]any)["name"].(string)
	if first != "同花顺" {
		t.Fatalf("原唱没排第一，实际第一是 %q", first)
	}
}

// 不可播条目要留在列表里但被压后；这是"点了播不了"的可见性保证。
func TestRankDemotesUnplayable(t *testing.T) {
	good := map[string]any{"name": "同花顺", "singer": "某人", "playable": true, "size": 8000000}
	bad := map[string]any{"name": "同花顺", "singer": "某人", "playable": false, "size": 8000000}
	ranked := rankOnlineItems([]any{bad, good}, "同花顺", matchSmart)
	if ranked[0].(map[string]any)["playable"] != true {
		t.Fatalf("不可播条目被排到了前面")
	}
}

// 歌名精确模式必须真的过滤掉别的歌。
func TestRankTitleModeFilters(t *testing.T) {
	items := mkItems("同花顺", "同花顺 Predator", "完全无关")
	ranked := rankOnlineItems(items, "同花顺", matchTitle)
	// 括号里的版本注释不算另一首歌，所以要留；确认「同花顺 Predator」这种真异名被剔掉。
	if len(ranked) != 1 {
		names := []string{}
		for _, v := range ranked {
			names = append(names, v.(map[string]any)["name"].(string))
		}
		t.Fatalf("歌名精确模式应只剩 1 条，实际 %d 条：%v", len(ranked), names)
	}
}

// 歌名模式保留括号版本（同花顺 (Live)），但原唱必须排在它前面。
func TestRankTitleModeKeepsVersionedAfterExact(t *testing.T) {
	items := mkItems("同花顺 (Live)", "同花顺")
	ranked := rankOnlineItems(items, "同花顺", matchTitle)
	if len(ranked) != 2 {
		t.Fatalf("括号版本不该被丢，实际 %d 条", len(ranked))
	}
	if got := ranked[0].(map[string]any)["name"].(string); got != "同花顺" {
		t.Fatalf("原唱应排第一，实际 %q", got)
	}
}

// 歌手模式按歌手名过滤。
func TestRankSingerMode(t *testing.T) {
	items := []any{
		map[string]any{"name": "随便", "singer": "海伦"},
		map[string]any{"name": "同花顺", "singer": "别人"},
	}
	if got := rankOnlineItems(items, "海伦", matchSinger); len(got) != 1 {
		t.Fatalf("歌手模式应只剩 1 条，实际 %d", len(got))
	}
}

func TestParseMatchModeAliases(t *testing.T) {
	cases := map[string]matchMode{
		"":         matchSmart,
		"smart":    matchSmart,
		"歌名":       matchTitle,
		"contains": matchContains,
		"歌手":       matchSinger,
		"album":    matchAlbum,
	}
	for in, want := range cases {
		if got := parseMatchMode(in); got != want {
			t.Fatalf("parseMatchMode(%q)=%v 期望 %v", in, got, want)
		}
	}
}

// 流式改写：每个 chunk 的 items 都要被过滤重排，其它字段与行数保持不变。
func TestMatchStreamWriterRewritesItems(t *testing.T) {
	rec := httptest.NewRecorder()
	mw := &matchStreamWriter{w: rec, ctx: context.Background(), q: "同花顺", mode: matchTitle}
	body := `{"source":"netease","items":[{"name":"同花顺 (Live)"},{"name":"同花顺","playable":true}]}` + "\n" +
		`{"done":true}` + "\n"
	if _, err := mw.Write([]byte(body)); err != nil {
		t.Fatal(err)
	}
	mw.tail()
	lines := strings.Split(strings.TrimSpace(rec.Body.String()), "\n")
	if len(lines) != 2 {
		t.Fatalf("行数应为 2，实际 %d：%q", len(lines), rec.Body.String())
	}
	var chunk struct {
		Items []struct {
			Name string `json:"name"`
		} `json:"items"`
	}
	if err := json.Unmarshal([]byte(lines[0]), &chunk); err != nil {
		t.Fatalf("第一行不是合法 JSON：%s", lines[0])
	}
	if len(chunk.Items) != 2 || chunk.Items[0].Name != "同花顺" {
		t.Fatalf("第一行应按歌名精确模式重排（原唱在前）：%s", lines[0])
	}
	if !strings.Contains(lines[1], `"done":true`) {
		t.Fatalf("非 items 行必须原样透传：%s", lines[1])
	}
}

// charCoverage 按顺序统计关键词被覆盖了多少：整串命中 1.0，只剩「归期」0.5。
func TestCharCoverage(t *testing.T) {
	cases := []struct {
		q, text string
		want    float64
	}{
		{"莫问归期", "莫问归期", 1.0},
		{"莫问归期", "莫问归期 (DJ版)", 1.0},
		{"莫问归期", "归期赶路人", 0.5},
		{"莫问归期", "忘了归期东东", 0.5},
		{"莫问归期", "不问归期", 0.75},
		{"莫问归期", "完全不同", 0.0},
	}
	for _, c := range cases {
		if got := charCoverage(c.q, c.text); got != c.want {
			t.Fatalf("charCoverage(%q,%q)=%v 期望 %v", c.q, c.text, got, c.want)
		}
	}
}

// 用户实证：搜「莫问归期」智能匹配返回 240 条，顶部全是各源把关键词拆开的垃圾串
// （归期赶路人 / 忘了归期东东 …），真正想要的那首被压到后面。这里用真实垃圾串复现：
// 智能模式必须只留下整串命中的条目，且同名原唱排第一。
func TestRankSmartFiltersSplitKeywordJunk(t *testing.T) {
	items := []any{
		map[string]any{"name": "归期赶路人", "singer": "千千", "playable": true, "size": 5000000, "duration": 200},
		map[string]any{"name": "忘了归期东东", "singer": "千千", "playable": true, "size": 5000000, "duration": 201},
		map[string]any{"name": "莫问归期/DJ版", "singer": "某人", "playable": true, "size": 6000000, "duration": 240},
		map[string]any{"name": "莫问归期", "singer": "某人", "playable": true, "size": 8000000, "duration": 235},
	}
	ranked := rankOnlineItems(items, "莫问归期", matchSmart)

	names := make([]string, 0, len(ranked))
	for _, v := range ranked {
		names = append(names, v.(map[string]any)["name"].(string))
	}
	if len(ranked) != 2 {
		t.Fatalf("智能模式应只剩名字含「莫问归期」的 2 条，实际 %d 条：%v", len(ranked), names)
	}
	for _, n := range names {
		if !strings.Contains(n, "莫问归期") {
			t.Fatalf("拆字垃圾串没被筛掉：%q（全部结果 %v）", n, names)
		}
	}
	if names[0] != "莫问归期" {
		t.Fatalf("完全同名的那条应排第一，实际第一是 %q（全部结果 %v）", names[0], names)
	}

	// 每条输出都要带 _score，且按分数递减。
	prev := 1e9
	for i, v := range ranked {
		it := v.(map[string]any)
		sc, ok := it["_score"].(float64)
		if !ok {
			t.Fatalf("第 %d 条缺少 float64 类型的 _score：%#v", i, it)
		}
		if sc > prev {
			t.Fatalf("_score 不是递减的：第 %d 条 %v > 上一条 %v", i, sc, prev)
		}
		prev = sc
	}
}

// 用户实证的那一整屏千千(qianqian)垃圾（全部标「不可播」）：搜「莫问归期」智能匹配
// 过滤前 9 条全在列表里、真歌被压后面；过滤后应只剩真歌那一条。
func TestRankSmartDropsReportedQianqianJunk(t *testing.T) {
	junk := []string{
		"归期赶路人", "忘了归期东东", "归期WZW元唢试", "风里归期（粤语）",
		"归期未有期厚士小姐", "静待归期蜜小妮", "盼你归期余汾", "不问归期张邦林",
	}
	items := make([]any, 0, len(junk)+1)
	for _, n := range junk {
		items = append(items, map[string]any{"name": n, "singer": "千千", "playable": false})
	}
	items = append(items, map[string]any{"name": "莫问归期", "singer": "姜云升", "playable": true, "size": 8000000, "duration": 235})

	ranked := rankOnlineItems(items, "莫问归期", matchSmart)
	names := make([]string, 0, len(ranked))
	for _, v := range ranked {
		names = append(names, v.(map[string]any)["name"].(string))
	}
	t.Logf("过滤前 %d 条 → 过滤后 %d 条：%v", len(items), len(ranked), names)
	if len(ranked) != 1 || names[0] != "莫问归期" {
		t.Fatalf("应只剩「莫问归期」1 条且排第一，实际 %d 条：%v", len(ranked), names)
	}
}

// 同样的垃圾串但谎报可播（最坏情况）：过滤后仍必须让「莫问归期」排第一，
// 拆字串只可能留在列表尾部，不可能再占住顶部。
func TestRankSmartJunkNeverOutranksRealSongEvenIfPlayable(t *testing.T) {
	junk := []string{
		"归期赶路人", "忘了归期东东", "归期WZW元唢试", "风里归期（粤语）",
		"归期未有期厚士小姐", "静待归期蜜小妮", "盼你归期余汾", "不问归期张邦林",
	}
	items := make([]any, 0, len(junk)+1)
	for _, n := range junk {
		items = append(items, map[string]any{"name": n, "singer": "千千", "playable": true, "size": 5000000, "duration": 200})
	}
	items = append(items, map[string]any{"name": "莫问归期", "singer": "姜云升", "playable": true, "size": 8000000, "duration": 235})

	ranked := rankOnlineItems(items, "莫问归期", matchSmart)
	names := make([]string, 0, len(ranked))
	for _, v := range ranked {
		names = append(names, v.(map[string]any)["name"].(string))
	}
	t.Logf("垃圾谎报可播时：过滤前 %d 条 → 过滤后 %d 条：%v", len(items), len(ranked), names)
	if len(ranked) == 0 || names[0] != "莫问归期" {
		t.Fatalf("真歌必须排第一，实际 %v", names)
	}
	for _, n := range names {
		if strings.Contains(n, "归期赶路人") || strings.Contains(n, "忘了归期东东") {
			t.Fatalf("只覆盖 2/4 字的拆字串不该留在列表里：%v", names)
		}
	}
}

// 歌名精确模式：括号里的版本注释剥掉后主干相同仍要保留（「莫问归期 (DJ版)」不算另一首歌）。
func TestRankTitleModeKeepsParenthesizedVersion(t *testing.T) {
	items := mkItems("莫问归期 (DJ版)", "归期赶路人")
	ranked := rankOnlineItems(items, "莫问归期", matchTitle)
	if len(ranked) != 1 {
		t.Fatalf("歌名模式应只剩 1 条，实际 %d 条", len(ranked))
	}
	if got := ranked[0].(map[string]any)["name"].(string); got != "莫问归期 (DJ版)" {
		t.Fatalf("括号版本被误删，实际保留 %q", got)
	}
}

// 宁多勿空：智能模式一条都不达标时回退成未达标候选，不能把列表清空
// （查询是编号/英文缩写时源回的全不相关，清空会让用户以为"没搜到"）。
func TestRankSmartKeepsFallbackWhenNothingMatches(t *testing.T) {
	items := mkItems("晴天", "稻香")
	ranked := rankOnlineItems(items, "x", matchSmart)
	if len(ranked) != 2 {
		t.Fatalf("全部不达标时应回退保留 2 条，实际 %d 条", len(ranked))
	}
	for i, v := range ranked {
		if _, ok := v.(map[string]any)["_score"].(float64); !ok {
			t.Fatalf("兜底条目第 %d 条缺少 _score：%#v", i, v)
		}
	}
}

// 流式路径：智能模式也必须过滤重排，并同步 count（以前智能模式原样透传，等于没匹配）。
func TestMatchStreamWriterSmartFiltersAndSyncsCount(t *testing.T) {
	rec := httptest.NewRecorder()
	mw := &matchStreamWriter{w: rec, ctx: context.Background(), q: "莫问归期", mode: matchSmart}
	body := `{"source":"qianqian","count":4,"items":[` +
		`{"name":"归期赶路人","playable":true,"size":5000000,"duration":200},` +
		`{"name":"忘了归期东东","playable":true,"size":5000000,"duration":201},` +
		`{"name":"莫问归期/DJ版","playable":true,"size":6000000,"duration":240},` +
		`{"name":"莫问归期","playable":true,"size":8000000,"duration":235}]}` + "\n"
	if _, err := mw.Write([]byte(body)); err != nil {
		t.Fatal(err)
	}
	mw.tail()
	var chunk struct {
		Count int `json:"count"`
		Items []struct {
			Name  string  `json:"name"`
			Score float64 `json:"_score"`
		} `json:"items"`
	}
	line := strings.TrimSpace(rec.Body.String())
	if err := json.Unmarshal([]byte(line), &chunk); err != nil {
		t.Fatalf("输出不是合法 JSON：%s", line)
	}
	if chunk.Count != len(chunk.Items) || chunk.Count != 2 {
		t.Fatalf("count 应同步为过滤后的 2，实际 count=%d items=%d", chunk.Count, len(chunk.Items))
	}
	if chunk.Items[0].Name != "莫问归期" {
		t.Fatalf("智能模式没有把同名原唱排到第一：%s", line)
	}
	if chunk.Items[0].Score <= 0 {
		t.Fatalf("输出条目应带 _score：%s", line)
	}
}

// 音质与歌词源参数归一。
func TestQualityAndLyricParams(t *testing.T) {
	if qualityParam("flac") != "lossless" || qualityParam("320K") != "320k" || qualityParam("auto") != "" {
		t.Fatalf("qualityParam 归一错误：%q %q %q", qualityParam("flac"), qualityParam("320K"), qualityParam("auto"))
	}
	if lyricPrefer("wy") != "netease" || lyricPrefer("酷狗") != "kugou" || lyricPrefer("auto") != "" {
		t.Fatalf("lyricPrefer 归一错误")
	}
}

// searchKeyword 要同时吃 q 与 keyword。
func TestSearchKeywordAlias(t *testing.T) {
	r := httptest.NewRequest("GET", "/api/online/search?keyword=%E5%90%8C%E8%8A%B1%E9%A1%BA", nil)
	if got := searchKeyword(r); got != "同花顺" {
		t.Fatalf("keyword 参数没被识别，实际 %q", got)
	}
	r2 := httptest.NewRequest("GET", "/api/online/search?q=abc", nil)
	if got := searchKeyword(r2); got != "abc" {
		t.Fatalf("q 参数没被识别，实际 %q", got)
	}
	_ = sort.SliceStable
	_ = http.StatusOK
}

// ===== merged from online_preview_slice_test.go =====

// 客户端拖进度条时上游若忽略 Range（一律回 200 整段），代理必须自己切片回 206，
// 否则浏览器会把整首当新资源、进度条直接跳回 0。
func TestOnlinePreviewSlicesWhenUpstreamIgnoresRange(t *testing.T) {
	body := bytes.Repeat([]byte("0123456789"), 100) // 1000 字节
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		// 故意忽略 Range，模拟不少源站的直链行为
		w.Header().Set("Content-Type", "audio/mpeg")
		w.Header().Set("Content-Length", strconv.Itoa(len(body)))
		w.WriteHeader(http.StatusOK)
		_, _ = w.Write(body)
	}))
	defer srv.Close()

	t.Setenv("SY_ONLINE_DIRECT_ANY", "1")
	api := newSettingsAPI(t, srv.URL)

	req := httptest.NewRequest("GET", "/api/online/preview?url="+url.QueryEscape(srv.URL+"/a.mp3"), nil)
	req.Header.Set("Range", "bytes=400-")
	w := httptest.NewRecorder()
	api.handleOnlinePreview(w, req)

	if w.Code != http.StatusPartialContent {
		t.Fatalf("上游忽略 Range 时应自己回 206，实际 %d: %s", w.Code, w.Body.String())
	}
	if got := w.Header().Get("Content-Range"); got != "bytes 400-999/1000" {
		t.Fatalf("Content-Range 不对: %q", got)
	}
	if got := w.Header().Get("Content-Length"); got != "600" {
		t.Fatalf("Content-Length 不对: %q", got)
	}
	if w.Body.Len() != 600 {
		t.Fatalf("切片长度应为 600，实际 %d", w.Body.Len())
	}
	if !bytes.Equal(w.Body.Bytes(), body[400:]) {
		t.Fatal("切片内容不是从 400 字节开始的后半段")
	}
}

// 上游正常回 206 时必须原样透传，不能被二次切片。
func TestOnlinePreviewPassesThroughUpstreamRange(t *testing.T) {
	body := bytes.Repeat([]byte("abcdefghij"), 50) // 500 字节
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		want := r.Header.Get("Range")
		if want != "bytes=100-" {
			t.Errorf("上游应收到 bytes=100-，实际 %q", want)
		}
		w.Header().Set("Content-Type", "audio/mpeg")
		w.Header().Set("Content-Range", "bytes 100-499/500")
		w.Header().Set("Content-Length", "400")
		w.WriteHeader(http.StatusPartialContent)
		_, _ = w.Write(body[100:])
	}))
	defer srv.Close()

	t.Setenv("SY_ONLINE_DIRECT_ANY", "1")
	api := newSettingsAPI(t, srv.URL)

	req := httptest.NewRequest("GET", "/api/online/preview?url="+url.QueryEscape(srv.URL+"/b.mp3"), nil)
	req.Header.Set("Range", "bytes=100-")
	w := httptest.NewRecorder()
	api.handleOnlinePreview(w, req)

	if w.Code != http.StatusPartialContent {
		t.Fatalf("应透传 206，实际 %d", w.Code)
	}
	if got := w.Header().Get("Content-Range"); got != "bytes 100-499/500" {
		t.Fatalf("Content-Range 应原样透传: %q", got)
	}
	if !bytes.Equal(w.Body.Bytes(), body[100:]) {
		t.Fatal("透传内容不对")
	}
}

// 上游回了 206 但起点比客户端要的更早（有的 CDN 会从头给）：仍要切到正确位置。
func TestOnlinePreviewFixesMismatchedUpstreamRange(t *testing.T) {
	body := bytes.Repeat([]byte("abcdefghij"), 50) // 500 字节
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "audio/mpeg")
		w.Header().Set("Content-Range", "bytes 0-499/500")
		w.Header().Set("Content-Length", "500")
		w.WriteHeader(http.StatusPartialContent)
		_, _ = w.Write(body)
	}))
	defer srv.Close()

	t.Setenv("SY_ONLINE_DIRECT_ANY", "1")
	api := newSettingsAPI(t, srv.URL)

	req := httptest.NewRequest("GET", "/api/online/preview?url="+url.QueryEscape(srv.URL+"/c.mp3"), nil)
	req.Header.Set("Range", "bytes=300-")
	w := httptest.NewRecorder()
	api.handleOnlinePreview(w, req)

	if w.Code != http.StatusPartialContent {
		t.Fatalf("应回 206，实际 %d", w.Code)
	}
	if got := w.Header().Get("Content-Range"); got != "bytes 300-499/500" {
		t.Fatalf("Content-Range 应修正为 bytes 300-499/500，实际 %q", got)
	}
	if !bytes.Equal(w.Body.Bytes(), body[300:]) {
		t.Fatalf("应只剩 300 之后的内容，实际 %d 字节", w.Body.Len())
	}
}

func TestParseRangeStart(t *testing.T) {
	cases := map[string]int64{
		"bytes=0-":      0,
		"bytes=123-":    123,
		"bytes=123-456": 123,
		"bytes=5-9,20-": 5,
		"":              -1,
		"items=1-":      -1,
		"bytes=-500":    -1,
	}
	for in, want := range cases {
		if got := parseRangeStart(in); got != want {
			t.Fatalf("parseRangeStart(%q) = %d，应为 %d", in, got, want)
		}
	}
}

// ===== merged from online_settings_test.go =====

// newSettingsAPI 造一个只带 DB + sidecar 的最小 API：这些用例只关心转发参数，
// 不需要扫描器/封面库，也不联网。
func newSettingsAPI(t *testing.T, sidecarURL string) *API {
	t.Helper()
	db, err := OpenDB(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	return &API{db: db, online: newOnlineClient(sidecarURL, "")}
}

// ---- 1) 单源条数与单源超时 ----

func TestGoSearchLimitAndTimeoutFromSettings(t *testing.T) {
	api := newSettingsAPI(t, "")
	st := api.db.Settings()
	st.SourceLimit = 7
	st.SourceTimeout = 5
	api.db.SetSettings(st)

	plain := httptest.NewRequest("GET", "/api/online/search?q=x", nil)
	if n := api.goSearchLimit(plain); n != 7 {
		t.Fatalf("单源条数应取设置里的 7，实际 %d", n)
	}
	// 前端要得更少时按前端来，但不能超过设置上限
	small := httptest.NewRequest("GET", "/api/online/search?q=x&limit=3", nil)
	if n := api.goSearchLimit(small); n != 3 {
		t.Fatalf("前端 limit=3 时应为 3，实际 %d", n)
	}
	big := httptest.NewRequest("GET", "/api/online/search?q=x&limit=99", nil)
	if n := api.goSearchLimit(big); n != 7 {
		t.Fatalf("前端 limit 超过设置时应截到 7，实际 %d", n)
	}

	opts := api.goSearchOpts(plain)
	if opts.Limit != 7 {
		t.Fatalf("SearchOpts.Limit 应为 7，实际 %d", opts.Limit)
	}
	if opts.Timeout != 5*time.Second {
		t.Fatalf("SearchOpts.Timeout 应为 5s，实际 %v", opts.Timeout)
	}
}

// limitProbe 是本包测试专用的假源：记录拿到的 limit 与 ctx 预算。
type limitProbe struct {
	name     string
	mu       sync.Mutex
	gotLimit int
	gotWin   time.Duration
}

func (p *limitProbe) Name() string { return p.name }

func (p *limitProbe) Search(ctx context.Context, _ string, limit int) ([]sources.Song, error) {
	p.mu.Lock()
	p.gotLimit = limit
	if dl, ok := ctx.Deadline(); ok {
		p.gotWin = time.Until(dl)
	}
	p.mu.Unlock()
	return []sources.Song{{Source: p.name, ID: "1", Name: "晴天"}}, nil
}

func (p *limitProbe) Resolve(context.Context, sources.Song) (string, error) {
	return "", sources.ErrNoURL
}

func TestGoSearchAllPassesSettingsToSources(t *testing.T) {
	api := newSettingsAPI(t, "")
	st := api.db.Settings()
	st.SourceLimit = 12
	st.SourceTimeout = 4
	api.db.SetSettings(st)

	probe := &limitProbe{name: "t-probe-settings"}
	sources.Register(probe)

	req := httptest.NewRequest("GET", "/api/online/search?q=x", nil)
	out, hit := api.goSearchAll(context.Background(), "晴天", api.goSearchOpts(req), []string{probe.name})
	if !hit {
		t.Fatal("假源应有结果")
	}
	probe.mu.Lock()
	defer probe.mu.Unlock()
	if probe.gotLimit != 12 {
		t.Fatalf("源收到的 limit 应来自设置（12），实际 %d", probe.gotLimit)
	}
	if probe.gotWin <= 3*time.Second || probe.gotWin > 4*time.Second {
		t.Fatalf("源收到的超时应约 4s，实际 %v", probe.gotWin)
	}
	if items, _ := out["items"].([]any); len(items) != 1 {
		t.Fatalf("结果条目数不对: %d", len(items))
	}
}

// ---- 2) 试听音质上限 ----

func TestOnlinePreviewAppliesQualityCap(t *testing.T) {
	var mu sync.Mutex
	var got []string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/preview" {
			w.WriteHeader(404)
			return
		}
		mu.Lock()
		got = append(got, r.URL.Query().Get("quality"))
		mu.Unlock()
		w.Header().Set("Content-Type", "audio/mpeg")
		_, _ = w.Write([]byte("ID3fake-audio"))
	}))
	defer srv.Close()
	api := newSettingsAPI(t, srv.URL)

	call := func() {
		t.Helper()
		// Range 起点非 0 → 纯代理，不落 .part，用例不碰磁盘
		req := httptest.NewRequest("GET", "/api/online/preview?source=netease&id=1&stoken=t", nil)
		req.Header.Set("Range", "bytes=1-")
		w := httptest.NewRecorder()
		api.handleOnlinePreview(w, req)
		// 上游若忽略 Range 回 200，代理会自己切出 206（进度条拖动不能跳回 0），
		// 所以这两种状态都算正常。
		if w.Code != 200 && w.Code != http.StatusPartialContent {
			t.Fatalf("预览应 200/206，实际 %d: %s", w.Code, w.Body.String())
		}
	}
	setQuality := func(v string) {
		st := api.db.Settings()
		st.PreviewQuality = v
		api.db.SetSettings(st)
	}

	setQuality("128k")
	call()
	setQuality("320k")
	call()
	setQuality("auto")
	call()

	mu.Lock()
	defer mu.Unlock()
	// auto 不再「交白卷」：源站/脚本的 auto 会给最高一档（flac 25~35MB），
	// 中转镜像只有 40~100KB/s，边下边播必然卡，所以 preview 把 auto 兜成 128k。
	want := []string{"128k", "320k", "128k"}
	if len(got) != len(want) {
		t.Fatalf("sidecar 收到的请求数不对: %v", got)
	}
	for i := range want {
		if got[i] != want[i] {
			t.Fatalf("第 %d 次 preview 的 quality 应为 %q，实际 %q（全部: %v）", i+1, want[i], got[i], got)
		}
	}
}

// ---- 3) 歌词源优先 ----

func TestOnlineLyricPreferFromSettings(t *testing.T) {
	var mu sync.Mutex
	var got []string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/lyric" {
			w.WriteHeader(404)
			return
		}
		mu.Lock()
		got = append(got, r.URL.Query().Get("prefer"))
		mu.Unlock()
		_, _ = w.Write([]byte(`{"lyric":"[00:01.00]x","has_lyric":true}`))
	}))
	defer srv.Close()
	api := newSettingsAPI(t, srv.URL)

	setPrefer := func(v string) {
		st := api.db.Settings()
		st.LyricPrefer = v
		api.db.SetSettings(st)
	}
	call := func(url string) {
		t.Helper()
		req := httptest.NewRequest("GET", url, nil)
		w := httptest.NewRecorder()
		api.handleOnlineLyric(w, req)
		if w.Code != 200 {
			t.Fatalf("歌词应 200，实际 %d: %s", w.Code, w.Body.String())
		}
	}

	setPrefer("kugou")
	call("/api/online/lyric?source=netease&id=1")
	// 前端显式带 prefer 时以它为准，压过设置
	call("/api/online/lyric?source=netease&id=1&prefer=netease")
	setPrefer("auto")
	call("/api/online/lyric?source=netease&id=1")

	mu.Lock()
	defer mu.Unlock()
	want := []string{"kugou", "netease", ""}
	if len(got) != len(want) {
		t.Fatalf("sidecar 收到的请求数不对: %v", got)
	}
	for i := range want {
		if got[i] != want[i] {
			t.Fatalf("第 %d 次 lyric 的 prefer 应为 %q，实际 %q（全部: %v）", i+1, want[i], got[i], got)
		}
	}
}

// ---- 4) 删除默认行为 ----

func TestDeleteWithFilesModes(t *testing.T) {
	api := newSettingsAPI(t, "")
	cases := []struct {
		mode  string
		query string
		want  bool
	}{
		{"ask", "", false},          // ask：让前端先问，不主动删文件
		{"ask", "?files=1", true},   // 前端确认「连文件删」→ 覆盖设置
		{"lib", "", false},          // lib：只删索引
		{"file", "", true},          // file：默认连文件一起删
		{"file", "?files=0", false}, // 显式不删文件时以请求为准
		{"lib", "?files=1", true},
		{"ask", "?files=true", true},
	}
	for _, c := range cases {
		st := api.db.Settings()
		st.DeleteMode = c.mode
		api.db.SetSettings(st)
		req := httptest.NewRequest("DELETE", "/api/track/x"+c.query, nil)
		if got := api.deleteWithFiles(req); got != c.want {
			t.Fatalf("deleteMode=%s query=%q 应为 %v，实际 %v", c.mode, c.query, c.want, got)
		}
	}
}
