package main

import (
	"bytes"
	"context"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

// ===== merged from compat_folder_test.go =====

// folderFixture 建一个三首歌的小曲库（两个目录），返回 API 与曲库根。
func folderFixture(t *testing.T) (*API, *DB, string) {
	t.Helper()
	lib := t.TempDir()
	writeTemp(t, lib, "周杰伦/稻香.mp3", buildMP3("稻香", "周杰伦", "在线", nil))
	writeTemp(t, lib, "周杰伦/晴天.mp3", buildMP3("晴天", "周杰伦", "在线", nil))
	writeTemp(t, lib, "其他/别的.mp3", buildMP3("别的", "某人", "其他", nil))

	dataDir := t.TempDir()
	db, err := OpenDB(dataDir)
	if err != nil {
		t.Fatal(err)
	}
	db.EnsureRoots([]string{lib})
	covers := OpenCovers(filepath.Join(dataDir, "covers"))
	sc := NewScanner(db, covers, filepath.Join(dataDir, "lyrics"))
	runScan(t, sc)
	return NewAPI(db, sc, covers, nil, "", nil), db, lib
}

func decodeEnv(t *testing.T, rec *httptest.ResponseRecorder) map[string]any {
	t.Helper()
	var out map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &out); err != nil {
		t.Fatalf("响应不是 JSON: %v (%s)", err, rec.Body.String())
	}
	return out
}

func folderPost(t *testing.T, path string, body any) (*httptest.ResponseRecorder, *http.Request) {
	t.Helper()
	buf, _ := json.Marshal(body)
	req := httptest.NewRequest("POST", path, bytes.NewReader(buf))
	// 直接调用 handler（不经 auth 中间件），这里手动补上当前用户，
	// 否则 canEditPlaylist 拿到空用户会把歌单操作判成 403。
	req = req.WithContext(context.WithValue(req.Context(), userKey, "admin"))
	return httptest.NewRecorder(), req
}

func trackByTitle(db *DB, title string) *Track {
	tracks, _, _ := db.Snapshot()
	for _, tr := range tracks {
		if tr.Title == title {
			return tr
		}
	}
	return nil
}

func TestFolderViewListRootAndSub(t *testing.T) {
	api, _, lib := folderFixture(t)

	rec := httptest.NewRecorder()
	api.compatFolderList(rec, httptest.NewRequest("GET", "/music/api/v1/folder-view/list", nil))
	env := decodeEnv(t, rec)
	if env["code"].(float64) != 0 {
		t.Fatalf("list 失败: %v", env)
	}
	data := env["data"].(map[string]any)
	folder := data["folder"].(map[string]any)
	folders := folder["folders"].([]any)
	if len(folders) != 2 {
		t.Fatalf("根目录应有 2 个子目录，实际 %d: %v", len(folders), folders)
	}
	if len(folder["tracks"].([]any)) != 0 {
		t.Fatalf("根目录不该有直属曲目")
	}
	// folder-view 的默认排序是 title,asc（不是曲目列表的 addedAt,desc）
	if data["sort"] != "title,asc" {
		t.Fatalf("默认排序应为 title,asc，实际 %v", data["sort"])
	}

	// 子目录：绝对路径与相对路径都要能解析
	for _, parent := range []string{filepath.Join(lib, "周杰伦"), "周杰伦"} {
		rec = httptest.NewRecorder()
		api.compatFolderList(rec, httptest.NewRequest("GET", "/music/api/v1/folder-view/list?parentPath="+parent, nil))
		env = decodeEnv(t, rec)
		folder = env["data"].(map[string]any)["folder"].(map[string]any)
		if n := len(folder["tracks"].([]any)); n != 2 {
			t.Fatalf("parentPath=%s 应有 2 首，实际 %d", parent, n)
		}
		if folder["name"] != "周杰伦" {
			t.Fatalf("目录名应为 周杰伦，实际 %v", folder["name"])
		}
	}
}

func TestFolderViewDeleteKeepsFileAndBlocksRescan(t *testing.T) {
	api, db, _ := folderFixture(t)
	target := trackByTitle(db, "稻香")
	if target == nil {
		t.Fatal("找不到测试曲目")
	}
	path := target.Path

	rec, req := folderPost(t, "/music/api/v1/folder-view/delete",
		map[string]any{"trackGUIDs": []string{target.ID}, "isPermanent": false})
	api.compatFolderDelete(rec, req)
	env := decodeEnv(t, rec)
	if env["code"].(float64) != 0 {
		t.Fatalf("delete 失败: %v", env)
	}
	if got := env["data"].(map[string]any)["deleted"].(float64); got < 1 {
		t.Fatalf("应至少删掉 1 条索引，实际 %v", got)
	}
	if _, err := os.Stat(path); err != nil {
		t.Fatalf("isPermanent=false 不该删文件: %v", err)
	}
	if trackByTitle(db, "稻香") != nil {
		t.Fatal("索引里还留着这条曲目")
	}

	// 重扫不应把它复活（Ignored 名单生效）
	runScan(t, api.sc)
	if trackByTitle(db, "稻香") != nil {
		t.Fatal("重扫后曲目复活了，Ignored 名单没生效")
	}
}

func TestFolderViewDeletePermanentRemovesFile(t *testing.T) {
	api, db, _ := folderFixture(t)
	target := trackByTitle(db, "别的")
	if target == nil {
		t.Fatal("找不到测试曲目")
	}
	path := target.Path
	rec, req := folderPost(t, "/music/api/v1/folder-view/delete",
		map[string]any{"trackGUIDs": []string{target.ID}, "isPermanent": true})
	api.compatFolderDelete(rec, req)
	env := decodeEnv(t, rec)
	if env["code"].(float64) != 0 {
		t.Fatalf("delete 失败: %v", env)
	}
	if _, err := os.Stat(path); !os.IsNotExist(err) {
		t.Fatalf("isPermanent=true 应删掉文件，stat err=%v", err)
	}
}

func TestFolderViewDeleteByFolderPath(t *testing.T) {
	api, db, lib := folderFixture(t)
	rec, req := folderPost(t, "/music/api/v1/folder-view/delete",
		map[string]any{"folderPaths": []string{filepath.Join(lib, "周杰伦")}, "isPermanent": false})
	api.compatFolderDelete(rec, req)
	env := decodeEnv(t, rec)
	deleted := env["data"].(map[string]any)["deleted"].(float64)
	if deleted != 2 {
		t.Fatalf("按目录删应删掉 2 条，实际 %v", deleted)
	}
	if trackByTitle(db, "别的") == nil {
		t.Fatal("别的目录的曲目被误删")
	}
}

func TestFolderViewRecoverRestoresScan(t *testing.T) {
	api, db, lib := folderFixture(t)
	target := trackByTitle(db, "稻香")
	rec, req := folderPost(t, "/music/api/v1/folder-view/delete",
		map[string]any{"trackGUIDs": []string{target.ID}, "isPermanent": false})
	api.compatFolderDelete(rec, req)
	if trackByTitle(db, "稻香") != nil {
		t.Fatal("删除没生效")
	}

	rec, req = folderPost(t, "/music/api/v1/folder-view/recover",
		map[string]any{"folderPaths": []string{filepath.Join(lib, "周杰伦")}})
	api.compatFolderRecover(rec, req)
	env := decodeEnv(t, rec)
	if env["code"].(float64) != 0 {
		t.Fatalf("recover 失败: %v", env)
	}
	if env["data"].(map[string]any)["restored"].(float64) < 1 {
		t.Fatalf("应清掉至少 1 条 Ignored: %v", env["data"])
	}
	// 恢复只代表已提交，真正回来靠重扫（recover 内部已经异步起了一次，这里等它跑完）
	deadline := time.Now().Add(15 * time.Second)
	for api.sc.State().Running {
		if time.Now().After(deadline) {
			t.Fatal("恢复后的扫描超时")
		}
		time.Sleep(20 * time.Millisecond)
	}
	if trackByTitle(db, "稻香") == nil {
		t.Fatal("恢复后重扫没把曲目找回来")
	}
}

func TestFolderViewAddToPlaylist(t *testing.T) {
	api, db, lib := folderFixture(t)
	p := db.CreatePlaylist("测试歌单", "admin")
	rec, req := folderPost(t, "/music/api/v1/folder-view/add-to-playlist", map[string]any{
		"folderPaths":  []string{filepath.Join(lib, "周杰伦")},
		"playlistGUID": p.ID,
	})
	api.compatFolderAddToPlaylist(rec, req)
	env := decodeEnv(t, rec)
	if env["code"].(float64) != 0 {
		t.Fatalf("add-to-playlist 失败: %v", env)
	}
	got, _ := db.Playlist(p.ID)
	if got == nil || len(got.TrackIDs) != 2 {
		t.Fatalf("歌单应有 2 首，实际 %v", got)
	}
}

// ===== merged from cover_enrich_test.go =====

// 封面补全的单测全部跑在本地假服务上：假 sidecar（/enrich）+ 假图床（返回 ~1.5KB 假 JPEG）。
// 真实 sidecar 与外部图床不参与，用例可离线复现。

func fakeCoverBytes() []byte {
	b := fakeJPEG() // 复用 meta_test.go 里能被 DetectContentType 认出的最小 JPEG
	for len(b) < 1536 {
		b = append(b, 0x42)
	}
	return b
}

// stubCoverImageFetch 把取图换成"直连本地假图床"。
// 线上那层 fetchRemoteImage 带私网拦截，而 httptest 只能监听 127.0.0.1——
// 那个拦截是给真实部署用的，不该为了测试放宽，所以只在测试里换掉这一跳。
func stubCoverImageFetch(t *testing.T) {
	t.Helper()
	old := coverImageFetch
	coverImageFetch = func(ctx context.Context, raw string) ([]byte, error) {
		req, err := http.NewRequestWithContext(ctx, "GET", raw, nil)
		if err != nil {
			return nil, err
		}
		resp, err := http.DefaultClient.Do(req)
		if err != nil {
			return nil, err
		}
		defer resp.Body.Close()
		if resp.StatusCode >= 400 {
			return nil, fmt.Errorf("http %d", resp.StatusCode)
		}
		return io.ReadAll(io.LimitReader(resp.Body, 8<<20))
	}
	t.Cleanup(func() { coverImageFetch = old })
}

func resetCoverEnrichState() {
	coverEnrich.update(func(p *coverEnrichProgress) { *p = coverEnrichProgress{} })
	coverEnrichOffset = 0
}

type coverTestEnv struct {
	te        *testEnv
	api       *API
	db        *DB
	covers    *CoverStore
	dataDir   string
	lib       string
	side      *httptest.Server
	img       *httptest.Server
	hits      int32
	mu        sync.Mutex
	names     []string        // sidecar 收到过的 name，用来断言"没有为已有封面的歌发请求"
	failNames map[string]bool // 这些名字让假 sidecar 返回 404，用来验证"失败后下一轮换一首"
}

// newCoverTestEnv 造一套「2 首无封面 + 1 首已有封面」的曲库。
// gate 非 nil 时假 sidecar 会卡在 <-gate，用于验证单飞（同一时刻只跑一轮）。
func newCoverTestEnv(t *testing.T, gate chan struct{}) *coverTestEnv {
	t.Helper()
	resetCoverEnrichState()
	stubCoverImageFetch(t)

	lib := t.TempDir()
	dataDir := t.TempDir()
	env := &coverTestEnv{lib: lib, dataDir: dataDir}

	var imgHits int32
	env.img = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		n := atomic.AddInt32(&imgHits, 1)
		body := append(fakeCoverBytes(), byte(n)) // 每张略有不同，coverKey 才能区分开
		w.Header().Set("Content-Type", "image/jpeg")
		w.Write(body)
	}))
	t.Cleanup(env.img.Close)

	env.side = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/enrich" {
			w.WriteHeader(404)
			return
		}
		// 先记一次"已进入"，再决定要不要卡住：
		// 单飞用例靠这个计数判断第一轮确实已经在跑。
		atomic.AddInt32(&env.hits, 1)
		if gate != nil {
			<-gate
		}
		name := r.URL.Query().Get("name")
		if name == "" {
			w.WriteHeader(400)
			w.Write([]byte(`{"error":"missing name"}`))
			return
		}
		env.mu.Lock()
		bad := env.failNames[name]
		if !bad {
			env.names = append(env.names, name)
		}
		env.mu.Unlock()
		if bad {
			w.WriteHeader(404)
			w.Write([]byte(`{"error":"no cover"}`))
			return
		}
		json.NewEncoder(w).Encode(map[string]any{
			"cover":       env.img.URL + "/cover.jpg",
			"coverSource": "kugou",
			"lyric":       "[00:01.00]不该被这条链路碰到",
		})
	}))
	t.Cleanup(env.side.Close)

	db, err := OpenDB(dataDir)
	if err != nil {
		t.Fatal(err)
	}
	db.EnsureRoots([]string{lib})
	db.PutUser(&User{Name: "admin", Salt: "s", Hash: hashPassword("s", "admin")})

	mk := func(rel, title, artist, album, coverKey string, hasCover bool) *Track {
		return &Track{
			ID: shortID(trackKey(lib, rel)), Root: lib, RelPath: rel,
			Path:  filepath.Join(lib, filepath.FromSlash(rel)),
			Title: title, Artist: artist, Album: album, AlbumArtist: artist,
			Format: "mp3", Size: 1024, MTime: 1, AddedAt: 1,
			CoverKey: coverKey, HasCover: hasCover,
		}
	}
	for _, tr := range []*Track{
		mk("a/01 稻香.mp3", "稻香", "周杰伦", "魔杰座", "", false),
		mk("a/02 晴天.mp3", "晴天", "周杰伦", "叶惠美", "", false),
		mk("a/03 七里香.mp3", "七里香", "周杰伦", "七里香", "keep-existing-cover", true),
	} {
		db.UpsertTrack(tr)
	}
	db.Reindex()

	covers := OpenCovers(filepath.Join(dataDir, "covers"))
	sc := NewScanner(db, covers, filepath.Join(dataDir, "lyrics"))
	api := NewAPI(db, sc, covers, webHandler(), "", newOnlineClient(env.side.URL, "secret"))
	srv := httptest.NewServer(api.Routes())
	t.Cleanup(srv.Close)

	te := &testEnv{srv: srv, lib: lib, sc: sc}
	te.token = te.login(t, "admin", "admin")

	env.te, env.api, env.db, env.covers = te, api, db, covers
	return env
}

func (e *coverTestEnv) sidecarNames() []string {
	e.mu.Lock()
	defer e.mu.Unlock()
	return append([]string(nil), e.names...)
}

func (e *coverTestEnv) track(t *testing.T, title string) *Track {
	t.Helper()
	tracks, _, _ := e.db.Snapshot()
	for _, tr := range tracks {
		if tr.Title == title {
			return tr
		}
	}
	t.Fatalf("曲库里找不到 %q", title)
	return nil
}

func TestEnrichMissingCoversFillsGaps(t *testing.T) {
	env := newCoverTestEnv(t, nil)

	done, failed := env.api.enrichMissingCovers(10)
	if done != 2 || failed != 0 {
		t.Fatalf("应补全 2 首、失败 0，实际 done=%d failed=%d", done, failed)
	}

	for _, title := range []string{"稻香", "晴天"} {
		tr := env.track(t, title)
		if tr.CoverKey == "" || !tr.HasCover {
			t.Fatalf("%s 没补上封面: key=%q hasCover=%v", title, tr.CoverKey, tr.HasCover)
		}
		p, ok := env.covers.Path(tr.CoverKey)
		if !ok {
			t.Fatalf("%s 的 coverKey 没登记进 CoverStore: %q", title, tr.CoverKey)
		}
		st, err := os.Stat(p)
		if err != nil || st.Size() < coverEnrichMinBytes {
			t.Fatalf("%s 的封面文件不对: %v size=%v", title, err, st)
		}
	}

	// 已有封面的曲目不能被覆盖，也不该为它去打 sidecar
	if got := env.track(t, "七里香").CoverKey; got != "keep-existing-cover" {
		t.Fatalf("已有封面被覆盖了: %q", got)
	}
	for _, n := range env.sidecarNames() {
		if n == "七里香" {
			t.Fatal("不该为已有封面的曲目请求在线源")
		}
	}
	if hits := atomic.LoadInt32(&env.hits); hits != 2 {
		t.Fatalf("sidecar 应只被调用 2 次，实际 %d", hits)
	}

	// covers 目录里确实落了两个文件
	entries, err := os.ReadDir(filepath.Join(env.dataDir, "covers"))
	if err != nil {
		t.Fatal(err)
	}
	if len(entries) != 2 {
		t.Fatalf("covers 目录应有 2 个文件，实际 %d", len(entries))
	}

	// 落盘验证：重开库还能读到 coverKey
	db2, err := OpenDB(env.dataDir)
	if err != nil {
		t.Fatal(err)
	}
	reloaded := db2.Track(env.track(t, "稻香").ID)
	if reloaded == nil || reloaded.CoverKey == "" {
		t.Fatalf("coverKey 没持久化: %+v", reloaded)
	}

	// 再跑一轮：没有可补的了，也不该再打 sidecar
	done2, failed2 := env.api.enrichMissingCovers(10)
	if done2 != 0 || failed2 != 0 {
		t.Fatalf("第二轮不应有动作，实际 done=%d failed=%d", done2, failed2)
	}
	if hits := atomic.LoadInt32(&env.hits); hits != 2 {
		t.Fatalf("第二轮又打了 sidecar：%d 次", hits)
	}
}

func TestEnrichMissingCoversSidecarDown(t *testing.T) {
	env := newCoverTestEnv(t, nil)
	env.side.Close() // 模拟 sidecar 挂掉

	done, failed := env.api.enrichMissingCovers(10)
	if done != 0 || failed != 2 {
		t.Fatalf("sidecar 不可用时应 done=0 failed=2，实际 done=%d failed=%d", done, failed)
	}
	for _, title := range []string{"稻香", "晴天"} {
		if tr := env.track(t, title); tr.CoverKey != "" {
			t.Fatalf("%s 不该有封面: %q", title, tr.CoverKey)
		}
	}
	st := coverEnrich.snapshot()
	if st.Running || st.Failed != 2 {
		t.Fatalf("状态不对: %+v", st)
	}
}

// 上一轮失败的那首不能一直占着队首：第二轮要换一首，否则用户连点也补不到后面的歌。
func TestEnrichMissingCoversAdvancesPastFailures(t *testing.T) {
	env := newCoverTestEnv(t, nil)
	env.mu.Lock()
	env.failNames = map[string]bool{"稻香": true}
	env.mu.Unlock()

	done, failed := env.api.enrichMissingCovers(1)
	if done != 0 || failed != 1 {
		t.Fatalf("第一轮应失败 1 首，实际 done=%d failed=%d", done, failed)
	}
	done, failed = env.api.enrichMissingCovers(1)
	if done != 1 || failed != 0 {
		t.Fatalf("第二轮应换一首并成功，实际 done=%d failed=%d", done, failed)
	}
	if tr := env.track(t, "晴天"); tr.CoverKey == "" {
		t.Fatal("晴天 应在第二轮补上")
	}
	if tr := env.track(t, "稻香"); tr.CoverKey != "" {
		t.Fatalf("稻香 不该有封面: %q", tr.CoverKey)
	}
}

func TestEnrichMissingCoversSingleFlight(t *testing.T) {
	gate := make(chan struct{})
	env := newCoverTestEnv(t, gate)

	var wg sync.WaitGroup
	wg.Add(1)
	go func() {
		defer wg.Done()
		env.api.enrichMissingCovers(10)
	}()

	// 等第一轮真的进到 sidecar 里（说明它已经持锁在跑）
	deadline := time.Now().Add(5 * time.Second)
	for atomic.LoadInt32(&env.hits) == 0 {
		if time.Now().After(deadline) {
			close(gate)
			wg.Wait()
			t.Fatal("第一轮没有发出 sidecar 请求")
		}
		time.Sleep(10 * time.Millisecond)
	}

	start := time.Now()
	done, failed := env.api.enrichMissingCovers(10)
	if done != 0 || failed != 0 {
		t.Fatalf("并发调用应直接跳过，实际 done=%d failed=%d", done, failed)
	}
	if cost := time.Since(start); cost > time.Second {
		t.Fatalf("被拒的那次应立即返回，实际耗时 %s", cost)
	}

	close(gate)
	wg.Wait()
	if tr := env.track(t, "稻香"); tr.CoverKey == "" {
		t.Fatal("第一轮应正常补完")
	}
}

func TestCoverEnrichHTTP(t *testing.T) {
	env := newCoverTestEnv(t, nil)

	d := env.te.data(t, "POST", "/api/covers/enrich", map[string]any{"limit": 10})
	if d["started"] != true {
		t.Fatalf("应异步启动: %v", d)
	}

	deadline := time.Now().Add(10 * time.Second)
	var st map[string]any
	for {
		st = env.te.data(t, "GET", "/api/covers/enrich", nil)
		if st["running"] == false && st["done"].(float64) >= 2 {
			break
		}
		if time.Now().After(deadline) {
			t.Fatalf("补全超时，状态 %v", st)
		}
		time.Sleep(50 * time.Millisecond)
	}
	if st["total"].(float64) != 2 || st["failed"].(float64) != 0 {
		t.Fatalf("状态数字不对: %v", st)
	}

	// 未登录必须 401
	if code, _ := env.te.do(t, "POST", "/api/covers/enrich", "", map[string]any{}); code != 401 {
		t.Fatalf("未登录应 401，实际 %d", code)
	}
}

// ===== merged from dedupe_test.go =====

// runScan 起一次扫描并等它跑完（与 api_test.go 里的等待逻辑一致）。
func runScan(t *testing.T, sc *Scanner) {
	t.Helper()
	if !sc.Start() {
		t.Fatal("扫描未启动")
	}
	deadline := time.Now().Add(15 * time.Second)
	for sc.State().Running {
		if time.Now().After(deadline) {
			t.Fatal("扫描超时")
		}
		time.Sleep(20 * time.Millisecond)
	}
}

// TestDeleteTrackGroupRemovesAllCopies 验证：删一组同内容文件时全部删掉，
// 不同内容的不受影响，且重扫不会把删掉的副本复活。
func TestDeleteTrackGroupRemovesAllCopies(t *testing.T) {
	lib := t.TempDir()
	dup := buildMP3("同一首歌", "测试歌手", "测试专辑", nil)
	other := buildMP3("另一首歌", "测试歌手", "测试专辑", nil)
	writeTemp(t, lib, "a/同一首歌.mp3", dup)
	writeTemp(t, lib, "b/同一首歌 (1).mp3", dup)
	writeTemp(t, lib, "c/同一首歌 - 副本.mp3", dup)
	writeTemp(t, lib, "d/另一首歌.mp3", other)

	dataDir := t.TempDir()
	db, err := OpenDB(dataDir)
	if err != nil {
		t.Fatal(err)
	}
	db.EnsureRoots([]string{lib})
	covers := OpenCovers(filepath.Join(dataDir, "covers"))
	sc := NewScanner(db, covers, filepath.Join(dataDir, "lyrics"))
	runScan(t, sc)

	tracks, _, _ := db.Snapshot()
	if len(tracks) != 4 {
		t.Fatalf("扫描后应有 4 条曲目，实际 %d", len(tracks))
	}
	hidden, visibleDup := 0, (*Track)(nil)
	for _, tr := range tracks {
		if tr.Hidden {
			hidden++
			continue
		}
		if tr.Title == "同一首歌" {
			visibleDup = tr
		}
	}
	if hidden != 2 {
		t.Fatalf("应有 2 条隐藏副本，实际 %d", hidden)
	}
	if visibleDup == nil {
		t.Fatal("没有找到可见的重复曲目")
	}

	removed, err := db.DeleteTrackGroup(visibleDup.ID)
	if err != nil {
		t.Fatalf("DeleteTrackGroup 失败: %v", err)
	}
	if removed != 3 {
		t.Fatalf("应删掉 3 条同内容曲目，实际 %d", removed)
	}

	tracks, _, _ = db.Snapshot()
	if len(tracks) != 1 {
		t.Fatalf("删一组后应只剩 1 条，实际 %d", len(tracks))
	}
	if tracks[0].Title != "另一首歌" {
		t.Fatalf("剩下的应是「另一首歌」，实际 %q", tracks[0].Title)
	}
	if st := db.Stats(); st["hidden"].(int) != 0 {
		t.Fatalf("删完后不应再有隐藏副本，实际 hidden=%v", st["hidden"])
	}

	// 模拟重扫：被删的路径进了忽略名单，不该复活
	runScan(t, sc)
	tracks, _, _ = db.Snapshot()
	if len(tracks) != 1 {
		t.Fatalf("重扫后曲目数应仍为 1，实际 %d（有副本复活）", len(tracks))
	}
	for _, tr := range tracks {
		if tr.Title == "同一首歌" {
			t.Fatal("重扫后同内容曲目复活了")
		}
	}
	if st := db.Stats(); st["hidden"].(int) != 0 {
		t.Fatalf("重扫后不应有隐藏副本，实际 hidden=%v", st["hidden"])
	}

	// 忽略名单是落盘的：重开 DB 再扫一遍，同样不该复活
	db2, err := OpenDB(dataDir)
	if err != nil {
		t.Fatal(err)
	}
	sc2 := NewScanner(db2, covers, filepath.Join(dataDir, "lyrics"))
	runScan(t, sc2)
	if tracks, _, _ := db2.Snapshot(); len(tracks) != 1 {
		t.Fatalf("重启后重扫应仍为 1 条，实际 %d（有副本复活）", len(tracks))
	}

	// 未知 id
	if _, err := db.DeleteTrackGroup("不存在的id"); !errors.Is(err, ErrTrackNotFound) {
		t.Fatalf("未知 id 应返回 ErrTrackNotFound，实际 %v", err)
	}
}

// TestDeleteTrackGroupKeepsUnrelated 验证只有一条时删除仍返回 1，且不影响别的专辑。
func TestDeleteTrackGroupSingle(t *testing.T) {
	lib := t.TempDir()
	writeTemp(t, lib, "x/唯一.mp3", buildMP3("唯一", "歌手A", "专辑A", nil))
	writeTemp(t, lib, "y/别的.mp3", buildMP3("别的", "歌手B", "专辑B", nil))

	dataDir := t.TempDir()
	db, err := OpenDB(dataDir)
	if err != nil {
		t.Fatal(err)
	}
	db.EnsureRoots([]string{lib})
	sc := NewScanner(db, OpenCovers(filepath.Join(dataDir, "covers")), filepath.Join(dataDir, "lyrics"))
	runScan(t, sc)

	tracks, _, _ := db.Snapshot()
	var id string
	for _, tr := range tracks {
		if tr.Title == "唯一" {
			id = tr.ID
		}
	}
	if id == "" {
		t.Fatal("没扫描到「唯一」")
	}
	removed, err := db.DeleteTrackGroup(id)
	if err != nil {
		t.Fatal(err)
	}
	if removed != 1 {
		t.Fatalf("单条删除应返回 1，实际 %d", removed)
	}
	if tracks, _, _ := db.Snapshot(); len(tracks) != 1 || tracks[0].Title != "别的" {
		t.Fatalf("删除范围不对: %+v", tracks)
	}
}

// TestDeleteTrackGroupReportsFileFailures 守住「文件没删掉要报出来」这条：
// 索引先删、文件后删，文件删失败时旧实现只让 files 少加一，界面就显示
// 「已彻底删除（0 个文件）」，而文件还躺在盘上、重扫又回来。
func TestDeleteTrackGroupReportsFileFailures(t *testing.T) {
	lib := t.TempDir()
	writeTemp(t, lib, "gone/先没了.mp3", buildMP3("先没了", "歌手A", "专辑A", nil))
	writeTemp(t, lib, "ok/还在.mp3", buildMP3("还在", "歌手B", "专辑B", nil))

	dataDir := t.TempDir()
	db, err := OpenDB(dataDir)
	if err != nil {
		t.Fatal(err)
	}
	db.EnsureRoots([]string{lib})
	sc := NewScanner(db, OpenCovers(filepath.Join(dataDir, "covers")), filepath.Join(dataDir, "lyrics"))
	runScan(t, sc)

	tracks, _, _ := db.Snapshot()
	ids := map[string]string{}
	for _, tr := range tracks {
		ids[tr.Title] = tr.ID
	}
	if ids["先没了"] == "" || ids["还在"] == "" {
		t.Fatalf("扫描结果不对: %+v", ids)
	}

	// 扫描之后把文件从盘上拿掉：删除时 os.Remove 会 ENOENT，正好模拟被占用/已消失。
	if err := os.Remove(filepath.Join(lib, "gone", "先没了.mp3")); err != nil {
		t.Fatal(err)
	}
	removed, files, failed, ferr := db.DeleteTrackGroupFilesOptEx(ids["先没了"], true, true)
	if removed != 1 {
		t.Fatalf("索引应删掉 1 条，实际 %d", removed)
	}
	if files != 0 || failed != 1 {
		t.Fatalf("文件删不掉时应 files=0 failed=1，实际 files=%d failed=%d", files, failed)
	}
	if ferr == nil {
		t.Fatal("文件删失败必须带回错误，不能静默吞掉")
	}

	// 正常路径：文件在、彻底删除成功，failed 必须是 0。
	removed, files, failed, ferr = db.DeleteTrackGroupFilesOptEx(ids["还在"], true, true)
	if removed != 1 || files != 1 || failed != 0 || ferr != nil {
		t.Fatalf("正常删除结果不对: removed=%d files=%d failed=%d err=%v", removed, files, failed, ferr)
	}
	if _, err := os.Stat(filepath.Join(lib, "ok", "还在.mp3")); !os.IsNotExist(err) {
		t.Fatalf("彻底删除后文件应不存在，stat err=%v", err)
	}
}

// TestPendingLifecycleAndPersistence 覆盖 pending 的增删改查、幂等入队、
// 状态流转、并发写入，以及重开 DB 后的读回。
func TestPendingLifecycleAndPersistence(t *testing.T) {
	dir := t.TempDir()
	db, err := OpenDB(dir)
	if err != nil {
		t.Fatal(err)
	}

	p, err := db.AddPending(Pending{
		Source: "netease", TrackID: "1001", Token: "tk", Name: "夜曲",
		Singer: "周杰伦", Album: "十一月的萧邦", Cover: "http://127.0.0.1:52100/cover.jpg",
		Target: "fav",
	})
	if err != nil {
		t.Fatalf("AddPending 失败: %v", err)
	}
	if p.ID == "" || p.Status != PendingStatusPending || p.CreatedAt == 0 || p.UpdatedAt == 0 {
		t.Fatalf("入队结果字段不全: %+v", p)
	}
	if !p.IsFav() || p.PlaylistID() != "" {
		t.Fatalf("Target 解析错误: %+v", p)
	}

	// 重复点收藏不该堆任务
	same, err := db.AddPending(Pending{Source: "netease", TrackID: "1001", Target: "fav"})
	if err != nil {
		t.Fatal(err)
	}
	if same.ID != p.ID {
		t.Fatalf("重复入队应复用同一条，实际 %s != %s", same.ID, p.ID)
	}
	if n := len(db.ListPending("")); n != 1 {
		t.Fatalf("去重后应只有 1 条，实际 %d", n)
	}

	// 同一首在线曲目加进歌单是另一条任务
	pl, err := db.AddPending(Pending{Source: "netease", TrackID: "1001", Target: "playlist:pl-1"})
	if err != nil {
		t.Fatal(err)
	}
	if pl.ID == p.ID {
		t.Fatal("不同 Target 应是不同任务")
	}
	if pl.PlaylistID() != "pl-1" || pl.IsFav() {
		t.Fatalf("歌单 Target 解析错误: %+v", pl)
	}
	if n := len(db.ListPending("")); n != 2 {
		t.Fatalf("应有 2 条任务，实际 %d", n)
	}
	if n := len(db.ListPending(PendingStatusDone)); n != 0 {
		t.Fatalf("不应有 done 任务，实际 %d", n)
	}

	if got, ok := db.GetPending(p.ID); !ok || got.TrackID != "1001" || got.Name != "夜曲" {
		t.Fatalf("GetPending 读回错误: %+v ok=%v", got, ok)
	}
	if got, ok := db.PendingByOnlineID("netease", "1001"); !ok || got.TrackID != "1001" {
		t.Fatalf("PendingByOnlineID 错误: %+v ok=%v", got, ok)
	}
	if _, ok := db.PendingByOnlineID("netease", "9999"); ok {
		t.Fatal("不存在的在线 id 不该命中")
	}

	// 参数校验
	if _, err := db.AddPending(Pending{Source: "netease", Target: "fav"}); err == nil {
		t.Fatal("缺 trackId 应报错")
	}
	if _, err := db.AddPending(Pending{Source: "netease", TrackID: "1", Target: "乱写"}); err == nil {
		t.Fatal("非法 target 应报错")
	}

	// 状态流转
	if err := db.MarkPendingRunning(p.ID); err != nil {
		t.Fatal(err)
	}
	if got, _ := db.GetPending(p.ID); got.Status != PendingStatusRunning {
		t.Fatalf("应为 running，实际 %q", got.Status)
	}
	if err := db.MarkPendingDone(p.ID, "local-abc"); err != nil {
		t.Fatal(err)
	}
	if err := db.MarkPendingFailed(pl.ID, "下载超时"); err != nil {
		t.Fatal(err)
	}
	if err := db.MarkPendingDone("不存在", "x"); !errors.Is(err, ErrPendingNotFound) {
		t.Fatalf("未知 id 应返回 ErrPendingNotFound，实际 %v", err)
	}

	// 重开 DB：状态必须读回
	db2, err := OpenDB(dir)
	if err != nil {
		t.Fatal(err)
	}
	if all := db2.ListPending(""); len(all) != 2 {
		t.Fatalf("重开后应有 2 条任务，实际 %d", len(all))
	}
	got, ok := db2.GetPending(p.ID)
	if !ok || got.Status != PendingStatusDone || got.LocalTrackID != "local-abc" || got.Name != "夜曲" {
		t.Fatalf("重开后 done 任务读回错误: %+v ok=%v", got, ok)
	}
	if got.UpdatedAt < got.CreatedAt {
		t.Fatalf("UpdatedAt 应不早于 CreatedAt: %+v", got)
	}
	failed, ok := db2.GetPending(pl.ID)
	if !ok || failed.Status != PendingStatusFailed || failed.Error != "下载超时" {
		t.Fatalf("重开后 failed 任务读回错误: %+v ok=%v", failed, ok)
	}
	if n := len(db2.ListPending(PendingStatusFailed)); n != 1 {
		t.Fatalf("failed 列表应有 1 条，实际 %d", n)
	}

	// 删除 + 重开确认真的没了
	del, err := db2.AddPending(Pending{Source: "kuwo", TrackID: "777", Target: "fav"})
	if err != nil {
		t.Fatal(err)
	}
	if !db2.DeletePending(del.ID) {
		t.Fatal("DeletePending 应返回 true")
	}
	if _, ok := db2.GetPending(del.ID); ok {
		t.Fatal("删除后仍能读到")
	}
	db3, err := OpenDB(dir)
	if err != nil {
		t.Fatal(err)
	}
	if _, ok := db3.GetPending(del.ID); ok {
		t.Fatal("删除后重开 DB 仍存在")
	}

	// 并发写入：20 个 goroutine 同时入队，一条都不该丢
	var wg sync.WaitGroup
	for i := 0; i < 20; i++ {
		wg.Add(1)
		go func(i int) {
			defer wg.Done()
			if _, err := db3.AddPending(Pending{Source: "kuwo", TrackID: fmt.Sprintf("k-%d", i), Target: "fav"}); err != nil {
				t.Errorf("并发 AddPending 失败: %v", err)
			}
		}(i)
	}
	wg.Wait()
	if n := len(db3.ListPending(PendingStatusPending)); n != 20 {
		t.Fatalf("并发入队后应有 20 条 pending，实际 %d", n)
	}
	db4, err := OpenDB(dir)
	if err != nil {
		t.Fatal(err)
	}
	if n := len(db4.ListPending("")); n != 22 {
		t.Fatalf("并发写入后重开应有 22 条，实际 %d", n)
	}
}

// ===== merged from download_meta_test.go =====

// ---------- 反转义 ----------

func TestUnescapeJSONText(t *testing.T) {
	cases := []struct{ name, in, want string }{
		{"实体字符", `D小学生\u0026暗号的主人`, "D小学生&暗号的主人"},
		{"中文码点", `\u5f52\u671f`, "归期"},
		{"代理对 emoji", `\uD83C\uDFA7`, "🎧"},
		{"代理对 emoji 夹在文字里", `歌\uD83C\uDFA7名`, "歌🎧名"},
		{"斜杠转义", `a\/b`, "a/b"},
		{"换行与制表", `line1\nline2\tend`, "line1\nline2\tend"},
		{"引号与反斜杠", `say \"hi\" \\ ok`, `say "hi" \ ok`},
		{"大写十六进制", `\u00B7`, "·"},
		{"二次转义", `\\u0026`, "&"},
		{"纯文本原样", "小镇故事 - 归期", "小镇故事 - 归期"},
		{"未知转义保留", `C:\Music\a.mp3`, `C:\Music\a.mp3`},
		{"截断的 u 保留", `abc\u12`, `abc\u12`},
		{"空串", "", ""},
	}
	for _, c := range cases {
		got := unescapeJSONText(c.in)
		t.Logf("%s: %q -> %q", c.name, c.in, got)
		if got != c.want {
			t.Fatalf("%s: unescapeJSONText(%q) = %q，期望 %q", c.name, c.in, got, c.want)
		}
		// 幂等：已经干净了的文本再过一遍不该再变
		if again := unescapeJSONText(unescapeJSONText(c.in)); again != unescapeJSONText(c.in) {
			t.Fatalf("%s: 反转义不幂等: %q -> %q", c.name, unescapeJSONText(c.in), again)
		}
	}

	// 孤立代理项解不出合法字符，按 U+FFFD 处理；cleanRemoteText 会把它丢掉
	if got := unescapeJSONText(`\ud800`); !strings.ContainsRune(got, '\uFFFD') {
		t.Fatalf("孤立代理项应变成 U+FFFD，实际 %q", got)
	}
	if got := cleanRemoteText(`A\ud800B`); got != "AB" {
		t.Fatalf("孤立代理项应被丢弃，实际 %q", got)
	}
}

func TestCleanRemoteTextCollapsesWhitespace(t *testing.T) {
	got := cleanRemoteText("  \u3000 归期 \n\t ")
	if got != "归期" {
		t.Fatalf("空白应被折叠成单个空格并去掉首尾，实际 %q", got)
	}
	if got := cleanRemoteText("归期\u0026暗号"); got != "归期&暗号" {
		t.Fatalf("实体字符没还原: %q", got)
	}
}

// ---------- 入库后库里不留转义 ----------

func waitScanDone(t *testing.T, sc *Scanner) {
	t.Helper()
	deadline := time.Now().Add(20 * time.Second)
	for time.Now().Before(deadline) {
		if !sc.State().Running {
			return
		}
		time.Sleep(20 * time.Millisecond)
	}
	t.Fatal("扫描超时未结束")
}

// TestDownloadMetaCleanStoredText 是用户实证的复现：远端把 JSON 字面量当字符串塞进标签，
// 入库后界面上就出现 `D小学生\u0026暗号的主人`。这里走完整扫描链路，断言库里存的是干净文本。
func TestDownloadMetaCleanStoredText(t *testing.T) {
	dir := t.TempDir()
	lib := filepath.Join(dir, "lib")
	if err := os.MkdirAll(lib, 0o755); err != nil {
		t.Fatal(err)
	}
	// 标签里全是没解码的转义：歌手 `D小学生\u0026暗号的主人`、专辑 `小镇故事`（转义写法）
	mp3 := buildMP3(`D小学生\u0026暗号的主人 - \u5f52\u671f`, `D小学生\u0026暗号的主人`, `\u5c0f\u9547\u6545\u4e8b`, nil)
	if err := os.WriteFile(filepath.Join(lib, "归期.mp3"), mp3, 0o644); err != nil {
		t.Fatal(err)
	}

	db, err := OpenDB(filepath.Join(dir, "data"))
	if err != nil {
		t.Fatal(err)
	}
	db.EnsureRoots([]string{lib})
	covers := OpenCovers(filepath.Join(dir, "covers"))
	sc := NewScanner(db, covers, "")
	if !sc.Start() {
		t.Fatal("扫描没能启动")
	}
	waitScanDone(t, sc)

	tracks, _, _ := db.Snapshot()
	if len(tracks) != 1 {
		t.Fatalf("应有 1 首曲目，实际 %d", len(tracks))
	}
	tr := tracks[0]
	for field, v := range map[string]string{
		"Title": tr.Title, "Artist": tr.Artist, "Album": tr.Album, "AlbumArtist": tr.AlbumArtist,
	} {
		if strings.Contains(v, `\u`) || strings.Contains(v, `\/`) {
			t.Fatalf("%s 里还有转义残留: %q", field, v)
		}
	}
	// `&` 在艺术家字段里是「多人合作」的分隔符：先还原 `\u0026`，
	// 再由 artistnorm.go 拆成两个人、统一用 `/` 拼回去。
	if tr.Artist != "D小学生/暗号的主人" {
		t.Fatalf("Artist = %q，期望 %q", tr.Artist, "D小学生/暗号的主人")
	}
	if tr.Album != "小镇故事" {
		t.Fatalf("Album = %q，期望 %q", tr.Album, "小镇故事")
	}
	if tr.Title != "归期" {
		t.Fatalf("Title = %q，期望 %q", tr.Title, "归期")
	}
}

// TestDownloadMetaRepairStoredText 覆盖历史数据：老库里已经写进转义的记录，
// CleanTitles 在启动时要把它们洗干净（用户不用手动重扫曲库）。
func TestDownloadMetaRepairStoredText(t *testing.T) {
	db, err := OpenDB(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	db.UpsertTrack(&Track{
		ID: "t1", Title: `\u5f52\u671f`, Artist: `Sixteen17\u00b7\u5c0f\u9547`,
		AlbumArtist: `Sixteen17\u00b7\u5c0f\u9547`, Album: `\u5c0f\u9547\u6545\u4e8b`,
		Format: "mp3",
	})
	db.Reindex()

	if fixed := db.CleanTitles(); fixed != 1 {
		t.Fatalf("应修好 1 首，实际 %d", fixed)
	}
	tr := db.Track("t1")
	if tr == nil {
		t.Fatal("曲目丢了")
	}
	if tr.Title != "归期" || tr.Album != "小镇故事" || !strings.Contains(tr.Artist, "·") {
		t.Fatalf("历史记录没洗干净: title=%q artist=%q album=%q", tr.Title, tr.Artist, tr.Album)
	}
	if strings.Contains(tr.Artist, `\u`) {
		t.Fatalf("Artist 仍有转义: %q", tr.Artist)
	}
	// 索引要跟着更新：专辑页显示的是清洗后的名字
	_, albums, _ := db.Snapshot()
	if len(albums) != 1 || albums[0].Name != "小镇故事" {
		t.Fatalf("专辑索引没跟着更新: %+v", albums)
	}
}

// ---------- 专辑聚合不产生同名脏专辑 ----------

func TestDownloadMetaAlbumGroup(t *testing.T) {
	db, err := OpenDB(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	mk := func(id, album string) *Track {
		return &Track{
			ID: id, Title: "歌" + id, Artist: "张三", AlbumArtist: "张三",
			Album: album, Format: "mp3",
		}
	}
	// 空专辑、占位串、英文 Unknown 都是「没有专辑」，必须合成同一张「未知专辑」；
	// 只差空白的同一个专辑名也不能拆成两张。
	for _, tr := range []*Track{
		mk("t1", ""),
		mk("t2", "未知专辑"),
		mk("t3", "Unknown"),
		mk("t4", "小镇故事"),
		mk("t5", " 小镇故事 "),
	} {
		db.UpsertTrack(tr)
	}
	db.Reindex()

	_, albums, _ := db.Snapshot()
	byName := map[string]*Album{}
	for _, al := range albums {
		if _, dup := byName[al.Name]; dup {
			t.Fatalf("出现两张同名专辑 %q", al.Name)
		}
		byName[al.Name] = al
	}
	if len(albums) != 2 {
		t.Fatalf("应聚合成 2 张专辑（未知专辑 + 小镇故事），实际 %d: %+v", len(albums), albums)
	}
	if al := byName["未知专辑"]; al == nil || al.TrackCount != 3 {
		t.Fatalf("「未知专辑」应含 3 首，实际 %+v", al)
	}
	if al := byName["小镇故事"]; al == nil || al.TrackCount != 2 {
		t.Fatalf("「小镇故事」应含 2 首，实际 %+v", al)
	}
	// 三首「没有专辑」的歌必须落在同一个 AlbumID 上，否则专辑页还是裂的
	if db.Track("t1").AlbumID != db.Track("t2").AlbumID || db.Track("t2").AlbumID != db.Track("t3").AlbumID {
		t.Fatalf("未知专辑没有聚到同一个 ID: %q %q %q",
			db.Track("t1").AlbumID, db.Track("t2").AlbumID, db.Track("t3").AlbumID)
	}
}

// ---------- 新入库曲目自动补专辑/封面 ----------

// TestDownloadMetaEnrichIngested 验证「下载入库」这条路：只给这几首补，不扫全库，
// 且 sidecar 回来的专辑名（可能仍带转义）要洗干净再落库。
func TestDownloadMetaEnrichIngested(t *testing.T) {
	resetCoverEnrichState()
	stubCoverImageFetch(t)

	img := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "image/jpeg")
		w.Write(fakeCoverBytes())
	}))
	defer img.Close()

	side := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/enrich" {
			w.WriteHeader(404)
			return
		}
		// 专辑名故意用转义写法：证明回填进库前会被反转义
		json.NewEncoder(w).Encode(map[string]any{
			"cover":       img.URL + "/cover.jpg",
			"coverSource": "kugou",
			"album":       `\u5c0f\u9547\u6545\u4e8b`,
		})
	}))
	defer side.Close()

	dir := t.TempDir()
	db, err := OpenDB(filepath.Join(dir, "data"))
	if err != nil {
		t.Fatal(err)
	}
	lib := filepath.Join(dir, "lib")
	db.EnsureRoots([]string{lib})
	db.UpsertTrack(&Track{
		ID: "new1", Root: lib, RelPath: "在线/归期.mp3", Path: filepath.Join(lib, "在线", "归期.mp3"),
		Title: "归期", Artist: "张三", AlbumArtist: "张三", Album: "未知专辑", Format: "mp3",
	})
	db.Reindex()

	covers := OpenCovers(filepath.Join(dir, "covers"))
	sc := NewScanner(db, covers, "")
	api := NewAPI(db, sc, covers, webHandler(), "", newOnlineClient(side.URL, "secret"))

	api.enrichIngestedTracks([]string{"new1"})

	tr := db.Track("new1")
	if tr.CoverKey == "" || !tr.HasCover {
		t.Fatalf("新入库曲目没补上封面: key=%q hasCover=%v", tr.CoverKey, tr.HasCover)
	}
	if _, ok := covers.Path(tr.CoverKey); !ok {
		t.Fatalf("coverKey 没登记进 CoverStore: %q", tr.CoverKey)
	}
	if tr.Album != "小镇故事" {
		t.Fatalf("专辑没回填或没反转义: %q", tr.Album)
	}
	// 专辑页要能立刻看到这张新专辑
	_, albums, _ := db.Snapshot()
	found := false
	for _, al := range albums {
		if al.Name == "小镇故事" && al.CoverKey != "" {
			found = true
		}
	}
	if !found {
		t.Fatalf("专辑索引里没有带上封面的「小镇故事」: %+v", albums)
	}
}

// ===== merged from meta_test.go =====

// ---------- 合成测试素材（协议合法的最小文件） ----------

func synch(n int) []byte {
	return []byte{byte(n >> 21 & 0x7f), byte(n >> 14 & 0x7f), byte(n >> 7 & 0x7f), byte(n & 0x7f)}
}

func id3Frame(id string, body []byte) []byte {
	var b bytes.Buffer
	b.WriteString(id)
	b.Write([]byte{byte(len(body) >> 24), byte(len(body) >> 16), byte(len(body) >> 8), byte(len(body))})
	b.Write([]byte{0, 0}) // flags
	b.Write(body)
	return b.Bytes()
}

func textFrame(id, val string) []byte {
	return id3Frame(id, append([]byte{3}, []byte(val)...)) // enc=3 UTF-8
}

// buildMP3 造一个带 ID3v2.3 标签与合法 MPEG1 Layer3 帧头的 mp3。
// 帧头 0xFF 0xFB 0x90 0x00 = MPEG1 / Layer3 / 128kbps / 44.1kHz。
func buildMP3(title, artist, album string, cover []byte) []byte {
	var frames bytes.Buffer
	frames.Write(textFrame("TIT2", title))
	frames.Write(textFrame("TPE1", artist))
	frames.Write(textFrame("TALB", album))
	frames.Write(textFrame("TRCK", "3/10"))
	frames.Write(textFrame("TYER", "2024"))
	frames.Write(textFrame("TCON", "Pop"))
	if len(cover) > 0 {
		body := []byte{0} // enc latin1
		body = append(body, []byte("image/jpeg")...)
		body = append(body, 0)
		body = append(body, 3) // front cover
		body = append(body, 0) // 空描述
		body = append(body, cover...)
		frames.Write(id3Frame("APIC", body))
	}
	tag := bytes.NewBufferString("ID3")
	tag.Write([]byte{3, 0, 0})
	tag.Write(synch(frames.Len()))
	tag.Write(frames.Bytes())

	audio := bytes.Repeat([]byte{0xFF, 0xFB, 0x90, 0x00}, 40000) // ~160KB，按 128kbps 约 10 秒
	return append(tag.Bytes(), audio...)
}

func flacBlock(typ byte, last bool, payload []byte) []byte {
	var b bytes.Buffer
	h := typ
	if last {
		h |= 0x80
	}
	b.WriteByte(h)
	b.Write([]byte{byte(len(payload) >> 16), byte(len(payload) >> 8), byte(len(payload))})
	b.Write(payload)
	return b.Bytes()
}

// buildFLAC 造一个含 STREAMINFO + VORBIS_COMMENT + PICTURE 的 flac。
func buildFLAC(title, artist, album string, seconds int, cover []byte) []byte {
	sr, ch, bps := 44100, 2, 16
	total := uint64(sr * seconds)

	si := make([]byte, 34)
	binary.BigEndian.PutUint16(si[0:2], 4096)
	binary.BigEndian.PutUint16(si[2:4], 4096)
	si[10] = byte(sr >> 12)
	si[11] = byte(sr >> 4)
	si[12] = byte((sr&0x0F)<<4) | byte(((ch-1)&0x07)<<1) | byte(((bps-1)>>4)&0x01)
	si[13] = byte(((bps - 1) & 0x0F) << 4)
	si[13] |= byte((total >> 32) & 0x0F)
	binary.BigEndian.PutUint32(si[14:18], uint32(total&0xFFFFFFFF))

	var vc bytes.Buffer
	binary.Write(&vc, binary.LittleEndian, uint32(4))
	vc.WriteString("test")
	comments := []string{"TITLE=" + title, "ARTIST=" + artist, "ALBUM=" + album, "TRACKNUMBER=7", "DATE=2021"}
	binary.Write(&vc, binary.LittleEndian, uint32(len(comments)))
	for _, c := range comments {
		binary.Write(&vc, binary.LittleEndian, uint32(len(c)))
		vc.WriteString(c)
	}

	var pic bytes.Buffer
	binary.Write(&pic, binary.BigEndian, uint32(3)) // front cover
	binary.Write(&pic, binary.BigEndian, uint32(10))
	pic.WriteString("image/jpeg")
	binary.Write(&pic, binary.BigEndian, uint32(0))
	binary.Write(&pic, binary.BigEndian, uint32(0)) // w
	binary.Write(&pic, binary.BigEndian, uint32(0)) // h
	binary.Write(&pic, binary.BigEndian, uint32(0)) // depth
	binary.Write(&pic, binary.BigEndian, uint32(0)) // colors
	binary.Write(&pic, binary.BigEndian, uint32(len(cover)))
	pic.Write(cover)

	out := bytes.NewBufferString("fLaC")
	out.Write(flacBlock(0, false, si))
	out.Write(flacBlock(4, false, vc.Bytes()))
	out.Write(flacBlock(6, true, pic.Bytes()))
	out.Write(bytes.Repeat([]byte{0xFF, 0xF8}, 4000)) // 假帧数据
	return out.Bytes()
}

// 一个最小但可被 DetectContentType 识别的 JPEG
func fakeJPEG() []byte {
	b := []byte{0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 'J', 'F', 'I', 'F', 0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00}
	b = append(b, bytes.Repeat([]byte{0x42}, 512)...)
	b = append(b, 0xFF, 0xD9)
	return b
}

func writeTemp(t *testing.T, dir, name string, data []byte) string {
	t.Helper()
	p := filepath.Join(dir, name)
	if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(p, data, 0o644); err != nil {
		t.Fatal(err)
	}
	return p
}

// ---------- 用例 ----------

func TestParseMP3(t *testing.T) {
	dir := t.TempDir()
	cover := fakeJPEG()
	p := writeTemp(t, dir, "a.mp3", buildMP3("七里香", "周杰伦", "七里香", cover))

	m, err := ParseAudio(p, "mp3", fileSize(t, p))
	if err != nil {
		t.Fatal(err)
	}
	if m.Title != "七里香" || m.Artist != "周杰伦" || m.Album != "七里香" {
		t.Fatalf("标签解析错误: %+v", m)
	}
	if m.TrackNo != 3 || m.Year != 2024 || m.Genre != "Pop" {
		t.Fatalf("轨号/年份/流派错误: %+v", m)
	}
	if m.SampleRate != 44100 || m.Bitrate != 128 {
		t.Fatalf("音频参数错误: sr=%d br=%d", m.SampleRate, m.Bitrate)
	}
	if m.Duration <= 0 {
		t.Fatalf("时长未算出: %d", m.Duration)
	}
	if len(m.Cover) == 0 {
		t.Fatal("内嵌封面未取到")
	}
}

func TestParseFLAC(t *testing.T) {
	dir := t.TempDir()
	p := writeTemp(t, dir, "b.flac", buildFLAC("稻香", "周杰伦", "魔杰座", 12, fakeJPEG()))

	m, err := ParseAudio(p, "flac", fileSize(t, p))
	if err != nil {
		t.Fatal(err)
	}
	if m.Title != "稻香" || m.Artist != "周杰伦" || m.Album != "魔杰座" {
		t.Fatalf("Vorbis comment 解析错误: %+v", m)
	}
	if m.Duration != 12 {
		t.Fatalf("STREAMINFO 时长应为 12，实际 %d", m.Duration)
	}
	if m.SampleRate != 44100 || m.Channels != 2 || m.BitsPerSample != 16 {
		t.Fatalf("STREAMINFO 参数错误: %+v", m)
	}
	if len(m.Cover) == 0 {
		t.Fatal("PICTURE 未取到")
	}
}

func TestParseWAV(t *testing.T) {
	dir := t.TempDir()
	// 44.1k / 单声道 / 16bit，1 秒
	data := make([]byte, 88200)
	var b bytes.Buffer
	b.WriteString("RIFF")
	binary.Write(&b, binary.LittleEndian, uint32(36+len(data)))
	b.WriteString("WAVE")
	b.WriteString("fmt ")
	binary.Write(&b, binary.LittleEndian, uint32(16))
	binary.Write(&b, binary.LittleEndian, uint16(1))
	binary.Write(&b, binary.LittleEndian, uint16(1))
	binary.Write(&b, binary.LittleEndian, uint32(44100))
	binary.Write(&b, binary.LittleEndian, uint32(88200))
	binary.Write(&b, binary.LittleEndian, uint16(2))
	binary.Write(&b, binary.LittleEndian, uint16(16))
	b.WriteString("data")
	binary.Write(&b, binary.LittleEndian, uint32(len(data)))
	b.Write(data)

	p := writeTemp(t, dir, "c.wav", b.Bytes())
	m, _ := ParseAudio(p, "wav", fileSize(t, p))
	if m.Duration != 1 || m.SampleRate != 44100 || m.Channels != 1 {
		t.Fatalf("WAV 解析错误: %+v", m)
	}
}

func TestParseBrokenFileDoesNotPanic(t *testing.T) {
	dir := t.TempDir()
	p := writeTemp(t, dir, "bad.mp3", bytes.Repeat([]byte{0x00, 0xFF, 0x13}, 300))
	if _, err := ParseAudio(p, "mp3", fileSize(t, p)); err != nil {
		t.Fatalf("坏文件不应返回错误: %v", err)
	}
	// 截断的 FLAC
	p2 := writeTemp(t, dir, "bad.flac", []byte("fLaC\x00\x00\x00\x20garbage"))
	if _, err := ParseAudio(p2, "flac", fileSize(t, p2)); err != nil {
		t.Fatalf("截断 FLAC 不应返回错误: %v", err)
	}
}

func fileSize(t *testing.T, p string) int64 {
	t.Helper()
	st, err := os.Stat(p)
	if err != nil {
		t.Fatal(err)
	}
	return st.Size()
}

// TestDecodeTextUTF16ASCIITail 回归：UTF-16 文本的终结符是两个字节的 0x0000，
// 末尾若是 ASCII 字符（如 ")"），该字符自身的第二个字节也是 0x00。
// 早期实现用 bytes.TrimRight(b, "\x00") 按字节裁，会把它一起吃掉，
// 导致「万里长城永不倒 (DJ完整版)」入库成「万里长城永不倒 (DJ完整版」。
func TestDecodeTextUTF16ASCIITail(t *testing.T) {
	utf16le := func(s string) []byte {
		var b []byte
		b = append(b, 0xFF, 0xFE) // BOM
		for _, r := range s {
			b = append(b, byte(r), byte(r>>8))
		}
		return append(b, 0, 0) // 终结符
	}

	cases := []string{
		"万里长城永不倒 (DJ完整版)",
		"咏春 (DJ版)",
		"孤勇者 (奥特曼版)",
		"壁上观",
	}
	for _, want := range cases {
		if got := decodeText(1, utf16le(want)); got != want {
			t.Fatalf("decodeText(UTF-16) = %q, want %q", got, want)
		}
	}

	// 无终结符（有些写入器不补 0x0000）也必须完整保留末尾 ASCII 字符。
	noTerm := []byte{0xFF, 0xFE, 'D', 0, 'J', 0, ')', 0}
	if got := decodeText(1, noTerm); got != "DJ)" {
		t.Fatalf("decodeText(无终结符) = %q, want %q", got, "DJ)")
	}
}

// TestDeleteTrackAPISurfacesFileFailure 前端 deleteToast 依赖 failed/error 字段：
// 文件删不掉时接口必须回 failed>0 且带 error，否则界面会显示「已彻底删除」而文件还在盘上。
func TestDeleteTrackAPISurfacesFileFailure(t *testing.T) {
	env := newTestEnv(t)
	tr := env.data(t, "GET", "/api/tracks", nil)
	items := tr["items"].([]any)
	if len(items) == 0 {
		t.Fatal("测试曲库为空，无法验证删除失败上报")
	}
	first := items[0].(map[string]any)
	id, _ := first["id"].(string)
	path, _ := first["path"].(string)
	if id == "" || path == "" {
		t.Fatalf("曲目缺少 id/path：%v", first)
	}
	// 让文件删除必然失败：先把它挪走，os.Remove 会回 ENOENT。
	if err := os.Remove(path); err != nil {
		t.Fatalf("准备失败场景时无法移除文件 %s：%v", path, err)
	}

	d := env.data(t, "DELETE", "/api/track/"+id+"?files=1", nil)
	if d["ok"] != true {
		t.Fatalf("索引删除应成功，实际响应 %v", d)
	}
	if n, _ := d["failed"].(float64); n < 1 {
		t.Fatalf("文件删除失败必须上报 failed>=1，实际 %v", d)
	}
	if s, _ := d["error"].(string); s == "" {
		t.Fatalf("上报失败时必须带 error 文案，实际 %v", d)
	}
}
