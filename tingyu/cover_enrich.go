package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"strings"
	"sync"
	"time"
)

// 封面补全：本地文件没有内嵌封面的歌，去在线源（sidecar /enrich）捞一张存进 CoverStore。
//
// 只写库里的 coverKey，不动音频文件本身：APE/WMA/DSF 塞封面很容易把文件写坏，
// 而 coverKey 已经能驱动列表、专辑、播放器所有封面位，够用且随时可回滚。
//
// 三条约束：
//   - 单飞：整轮补全同一时刻只跑一个，避免用户连点按钮把 sidecar 打满；
//   - 限流：并发 3，单首失败只记日志，不中断整轮；
//   - 幂等：只挑没有 coverKey 的曲目，重复跑不会覆盖已有封面。

const (
	coverEnrichDefaultLimit = 100
	coverEnrichMaxLimit     = 500
	coverEnrichWorkers      = 3
	coverEnrichTimeout      = 8 * time.Second  // sidecar /enrich 单次超时
	coverEnrichImageTimeout = 20 * time.Second // 拉图上限，与 fetchRemoteImage 的客户端超时对齐
	coverEnrichMinBytes     = 1024             // 太小的多半是 1x1 占位图或错误页
	coverEnrichSaveEvery    = 25               // 每 N 首落一次盘，避免逐首整份重写 library.json
	coverIngestBatch        = 200              // 「新入库」这一批最多补多少首，剩下的交给整库轮次
)

var (
	errCoverMissing   = errors.New("在线源没有匹配到封面")
	errCoverTooSmall  = errors.New("封面数据过小，已丢弃")
	errCoverStoreFail = errors.New("封面落盘失败")
)

// coverEnrichProgress 是 GET /api/covers/enrich 回给前端的状态。
// 进程内保存，重启即清零——补全是可重入的，不需要跨重启的进度。
type coverEnrichProgress struct {
	Running bool  `json:"running"`
	Total   int   `json:"total"`
	Done    int   `json:"done"`
	Failed  int   `json:"failed"`
	At      int64 `json:"at"`
}

type coverEnrichTracker struct {
	mu sync.Mutex
	v  coverEnrichProgress
}

func (t *coverEnrichTracker) snapshot() coverEnrichProgress {
	t.mu.Lock()
	defer t.mu.Unlock()
	return t.v
}

func (t *coverEnrichTracker) update(fn func(*coverEnrichProgress)) {
	t.mu.Lock()
	fn(&t.v)
	t.mu.Unlock()
}

var (
	// coverEnrichMu 是整轮补全的单飞锁：TryLock 失败说明已有一轮在跑。
	coverEnrichMu sync.Mutex
	coverEnrich   = &coverEnrichTracker{}
	// coverEnrichOffset 是下一轮的取队起点（只在持有 coverEnrichMu 时读写）。
	// 每次从上次停下的地方继续取：否则上一轮失败的那批会一直占住队首，
	// 用户连点「补全」也永远轮不到后面的歌。
	coverEnrichOffset int
)

// coverImageFetch 默认走 fetchRemoteImage（自带私网拦截 + 图床 Referer）。
// 单测里替换成直连本地假图床的版本：httptest 只能监听 127.0.0.1，
// 会被私网保护挡掉，而那是给线上用的，不该为了测试放宽。
var coverImageFetch = func(ctx context.Context, raw string) ([]byte, error) {
	return fetchRemoteImage(ctx, raw)
}

// coverCandidate 是补全需要的最小字段集。
// 用值拷贝而不是 *Track：网络请求要在 db 锁外跑，不能抓着库里的指针。
type coverCandidate struct {
	ID     string
	Title  string
	Artist string
	Album  string
}

// albumUnknown 判断专辑名是不是等于没有（空的、占位串、或就是目录名兜底出来的「未知专辑」）。
func albumUnknown(album string) bool {
	switch strings.TrimSpace(album) {
	case "", "未知专辑", "Unknown", "unknown", "未知":
		return true
	}
	return false
}

// coverCandidates 在锁内挑出「可见且还没有封面」的曲目，从 offset 开始取 limit 条并回绕。
func (db *DB) coverCandidates(limit, offset int) []coverCandidate {
	if db == nil || limit <= 0 {
		return nil
	}
	db.mu.RLock()
	defer db.mu.RUnlock()
	all := make([]coverCandidate, 0, 256)
	for _, t := range db.data.Tracks {
		if t.Hidden {
			continue
		}
		// 缺封面或缺专辑都值得去源站问一次：专辑名刮下来后，专辑墙才有名字
		if t.CoverKey != "" && !albumUnknown(t.Album) {
			continue
		}
		if strings.TrimSpace(t.Title) == "" {
			continue // 连标题都没有，查了也是白发请求
		}
		all = append(all, coverCandidate{ID: t.ID, Title: t.Title, Artist: t.Artist, Album: t.Album})
	}
	if len(all) == 0 {
		return nil
	}
	if offset < 0 {
		offset = 0
	}
	offset %= len(all)
	out := make([]coverCandidate, 0, limit)
	for i := 0; i < len(all) && len(out) < limit; i++ {
		out = append(out, all[(offset+i)%len(all)])
	}
	return out
}

// coverCandidatesByID 按 id 精确取候选：只保留「可见、标题非空、还缺封面或缺专辑」的曲目。
// 与 coverCandidates 的区别是不做全库扫描——刚下载入库的那几首直接补，不必等整库轮次。
func (db *DB) coverCandidatesByID(ids []string) []coverCandidate {
	if db == nil || len(ids) == 0 {
		return nil
	}
	want := make(map[string]struct{}, len(ids))
	for _, id := range ids {
		if id != "" {
			want[id] = struct{}{}
		}
	}
	if len(want) == 0 {
		return nil
	}
	db.mu.RLock()
	defer db.mu.RUnlock()
	out := make([]coverCandidate, 0, len(want))
	for _, t := range db.data.Tracks {
		if _, ok := want[t.ID]; !ok {
			continue
		}
		if t.Hidden {
			continue
		}
		if t.CoverKey != "" && !albumUnknown(t.Album) {
			continue
		}
		if strings.TrimSpace(t.Title) == "" {
			continue
		}
		out = append(out, coverCandidate{ID: t.ID, Title: t.Title, Artist: t.Artist, Album: t.Album})
	}
	return out
}

// setTrackCover 只改一条曲目的封面字段（锁内完成），落盘交给调用方批量做：
// 每次落盘都是整份 library.json，逐首写会把 IO 放大到不可接受。
func (db *DB) setTrackCover(id, key string) bool {
	if id == "" || key == "" {
		return false
	}
	db.mu.Lock()
	defer db.mu.Unlock()
	for _, t := range db.data.Tracks {
		if t.ID != id {
			continue
		}
		if t.CoverKey == key {
			return true
		}
		t.CoverKey = key
		t.HasCover = true
		db.dirty++
		return true
	}
	return false
}

// setTrackAlbum 只改一条曲目的专辑名（锁内完成）。
func (db *DB) setTrackAlbum(id, album string) bool {
	album = strings.TrimSpace(album)
	if id == "" || album == "" {
		return false
	}
	db.mu.Lock()
	defer db.mu.Unlock()
	for _, t := range db.data.Tracks {
		if t.ID != id {
			continue
		}
		if strings.TrimSpace(t.Album) == album {
			return true
		}
		t.Album = album
		if t.AlbumID == "" {
			t.AlbumID = sha1hex("album:" + album + "|" + t.Artist)[:16]
		}
		db.dirty++
		return true
	}
	return false
}

func clampCoverLimit(limit int) int {
	if limit <= 0 {
		return coverEnrichDefaultLimit
	}
	if limit > coverEnrichMaxLimit {
		return coverEnrichMaxLimit
	}
	return limit
}

// fetchCoverForKey 走一次 sidecar /enrich → 拉图 → 存盘，返回 (coverKey, album)。
// 只拿到专辑名也算成功：专辑墙能显示名字，封面留占位。
func (a *API) fetchCoverForKey(c coverCandidate) (string, string, error) {
	ctx, cancel := context.WithTimeout(context.Background(), coverEnrichTimeout)
	defer cancel()

	q := url.Values{}
	q.Set("name", c.Title)
	if s := strings.TrimSpace(c.Artist); s != "" {
		q.Set("singer", s)
	}
	var out struct {
		Cover       string `json:"cover"`
		CoverSource string `json:"coverSource"`
		Album       string `json:"album"`
	}
	if err := a.online.do(ctx, "GET", "/enrich", q, nil, &out); err != nil {
		return "", "", fmt.Errorf("sidecar: %w", err)
	}
	// 专辑名同样是远端文本，可能带着 `\u0026` 这类没解码的转义，落库前先清洗
	album := cleanRemoteText(out.Album)
	raw := strings.TrimSpace(out.Cover)
	if raw == "" {
		// 只有专辑名也算有收获：专辑墙能显示名字，封面留占位
		if album != "" {
			return "", album, nil
		}
		return "", "", errCoverMissing
	}

	imgCtx, imgCancel := context.WithTimeout(context.Background(), coverEnrichImageTimeout)
	defer imgCancel()
	data, err := coverImageFetch(imgCtx, raw)
	if err != nil {
		if album != "" {
			return "", album, nil
		}
		return "", "", fmt.Errorf("取图: %w", err)
	}
	if len(data) < coverEnrichMinBytes {
		if album != "" {
			return "", album, nil
		}
		return "", "", errCoverTooSmall
	}
	key := a.covers.Put(data)
	if key == "" {
		return "", album, errCoverStoreFail
	}
	return key, album, nil
}

// enrichMissingCovers 给缺失封面的可见曲目补一张在线封面。
// 单飞：已有一轮在跑时直接返回 (0,0)，不排队、不叠加压力。
func (a *API) enrichMissingCovers(limit int) (done, failed int) {
	if !coverEnrichMu.TryLock() {
		logf("[cover] 补全已在进行中，跳过本次请求")
		return 0, 0
	}
	defer coverEnrichMu.Unlock()
	return a.enrichMissingCoversLocked(limit)
}

// enrichMissingCoversLocked 是真正干活的部分，调用方必须已持有 coverEnrichMu。
// 拆出来是为了让「异步启动」的 goroutine 先抢锁再跑，避免启动与检查之间的竞态。
func (a *API) enrichMissingCoversLocked(limit int) (done, failed int) {
	limit = clampCoverLimit(limit)
	if a == nil || a.db == nil || a.covers == nil {
		return 0, 0
	}
	if a.online == nil {
		logf("[cover] 未配置在线服务，跳过封面补全")
		return 0, 0
	}

	cand := a.db.coverCandidates(limit, coverEnrichOffset)
	coverEnrich.update(func(p *coverEnrichProgress) {
		*p = coverEnrichProgress{Running: true, Total: len(cand), At: time.Now().Unix()}
	})
	if len(cand) == 0 {
		coverEnrich.update(func(p *coverEnrichProgress) {
			p.Running = false
			p.At = time.Now().Unix()
		})
		logf("[cover] 没有需要补封面的曲目")
		return 0, 0
	}
	logf("[cover] 开始补全 %d 首缺失封面（并发 %d）", len(cand), coverEnrichWorkers)

	start := time.Now()
	done, failed = a.enrichCandidateSet(cand, true)
	coverEnrichOffset += len(cand) // 下一轮从这批之后继续，避免反复卡在同一批失败项上

	if done > 0 {
		a.db.Save()
		// 专辑/艺术家的封面是从曲目推导出来的（reindexLocked），不重建一次，
		// 列表页的专辑封面还是空的——用户会觉得"补了跟没补一样"。
		a.db.Reindex()
	}
	coverEnrich.update(func(p *coverEnrichProgress) {
		p.Running = false
		p.At = time.Now().Unix()
	})
	logf("[cover] 补全结束：成功 %d，失败 %d，耗时 %s", done, failed, time.Since(start).Round(time.Second))
	return done, failed
}

// enrichCandidateSet 并发补一批候选曲目的专辑/封面，返回成功与失败数。
// progress=true 时同步更新全局进度并周期性落盘（整库轮次用）；
// progress=false 时只干活记账（新入库的小批量用，不去覆盖用户看到的整库进度）。
func (a *API) enrichCandidateSet(cand []coverCandidate, progress bool) (done, failed int) {
	if len(cand) == 0 {
		return 0, 0
	}
	sem := make(chan struct{}, coverEnrichWorkers)
	var wg sync.WaitGroup
	var mu sync.Mutex // 保护 done/failed 计数

	// note 记一笔进度；小批量（progress=false）不动全局进度条
	note := func(fail bool) {
		if !progress {
			return
		}
		coverEnrich.update(func(p *coverEnrichProgress) {
			if fail {
				p.Failed++
			} else {
				p.Done++
			}
			p.At = time.Now().Unix()
		})
	}

	for _, c := range cand {
		sem <- struct{}{}
		wg.Add(1)
		go func(c coverCandidate) {
			defer wg.Done()
			defer func() { <-sem }()
			defer recoverG("cover-fetch")

			key, album, err := a.fetchCoverForKey(c)
			// 专辑名先写回：哪怕封面拿不到，专辑墙也不再是「未知专辑」
			albumSaved := false
			if album != "" && albumUnknown(c.Album) {
				albumSaved = a.db.setTrackAlbum(c.ID, album)
			}
			if err != nil && !albumSaved {
				mu.Lock()
				failed++
				mu.Unlock()
				note(true)
				logf("[cover] %s - %s 补全失败: %v", c.Artist, c.Title, err)
				return
			}
			if key != "" && !a.db.setTrackCover(c.ID, key) {
				mu.Lock()
				failed++
				mu.Unlock()
				note(true)
				logf("[cover] %s - %s 回写失败：曲目已不在库里", c.Artist, c.Title)
				return
			}
			mu.Lock()
			done++
			n := done
			mu.Unlock()
			note(false)
			if progress && n%coverEnrichSaveEvery == 0 {
				a.db.Save()
			}
		}(c)
	}
	wg.Wait()
	return done, failed
}

// enrichIngestedTracks 给「刚下载入库」的一批曲目补专辑名与封面：
// 复用 sidecar /enrich → 拉图 → covers/ → coverKey 这条链路，但只处理这批 id。
// 由 Scanner 在扫描收尾时通过 SetEnrichHook 异步调用。
func (a *API) enrichIngestedTracks(ids []string) {
	if a == nil || a.db == nil || a.covers == nil || a.online == nil || len(ids) == 0 {
		return
	}
	if a.db.Settings().CoverEnrichOff {
		logf("[cover] 自动补封面已在设置里关闭，跳过新入库 %d 首", len(ids))
		return
	}
	cand := a.db.coverCandidatesByID(ids)
	if len(cand) == 0 {
		return
	}
	// 强制重扫会把全库缺封面的歌都算成「新入库」，这里截断一下：
	// 剩下的交给扫描后的整库轮次（afterScanCoverEnrich），别一次打爆源站。
	if len(cand) > coverIngestBatch {
		logf("[cover] 新入库候选 %d 首，本轮只补前 %d 首", len(cand), coverIngestBatch)
		cand = cand[:coverIngestBatch]
	}
	if !coverEnrichMu.TryLock() {
		logf("[cover] 整库补全正在跑，%d 首新入库曲目留到下一轮", len(cand))
		return
	}
	defer coverEnrichMu.Unlock()

	logf("[cover] 新入库 %d 首缺专辑/封面，开始补全", len(cand))
	done, failed := a.enrichCandidateSet(cand, false)
	if done > 0 {
		a.db.Save()
		a.db.Reindex() // 专辑页要立刻看到新专辑/新封面
	}
	logf("[cover] 新入库补全结束：成功 %d，失败 %d", done, failed)
}

// startCoverEnrich 先抢单飞锁再起 goroutine，返回是否真的启动了。
// 这样「已在跑」能被准确回答，不会出现「返回 started:true 但其实什么都没做」。
func (a *API) startCoverEnrich(limit int) bool {
	if !coverEnrichMu.TryLock() {
		return false
	}
	limit = clampCoverLimit(limit)
	go func() {
		defer coverEnrichMu.Unlock()
		defer recoverG("cover-enrich")
		a.enrichMissingCoversLocked(limit)
	}()
	return true
}

// handleCoverEnrich POST /api/covers/enrich：异步补全，立刻返回。
func (a *API) handleCoverEnrich(w http.ResponseWriter, r *http.Request) {
	if a.online == nil {
		writeErr(w, 503, "未配置在线音乐服务：设置 SY_ONLINE_URL 指向 musicdl sidecar")
		return
	}
	var in struct {
		Limit int `json:"limit"`
	}
	// body 可省略：空 body 会落到默认值
	_ = json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in)

	if !a.startCoverEnrich(in.Limit) {
		writeJSON(w, 200, map[string]any{
			"started": false, "running": true, "state": coverEnrich.snapshot(),
		})
		return
	}
	writeJSON(w, 200, map[string]any{"started": true, "limit": clampCoverLimit(in.Limit)})
}

// handleCoverEnrichState GET /api/covers/enrich：最近一次补全的状态。
func (a *API) handleCoverEnrichState(w http.ResponseWriter, r *http.Request) {
	writeJSON(w, 200, coverEnrich.snapshot())
}

// afterScanCoverEnrich 扫描后自动补一轮：延时 10 秒（扫描是异步的，太早跑会扫到空表），
// 再等扫描真正收尾（大库可能远超 10 秒），最后补 50 首。全程后台，不阻塞请求。
func (a *API) afterScanCoverEnrich() {
	if a.online == nil {
		return // 没有在线服务，等 10 秒也只是白发一次请求
	}
	time.Sleep(10 * time.Second)
	deadline := time.Now().Add(10 * time.Minute)
	for a.sc != nil && a.sc.State().Running && time.Now().Before(deadline) {
		time.Sleep(2 * time.Second)
	}
	if done, failed := a.enrichMissingCovers(50); done > 0 || failed > 0 {
		logf("[cover] 扫描后自动补全：成功 %d，失败 %d", done, failed)
	}
}
