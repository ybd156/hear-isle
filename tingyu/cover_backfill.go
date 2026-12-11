package main

import (
	"context"
	"net/http"
	"strings"
	"sync"
	"time"

	"tingyu/sources"
)

// 给「在线虚拟曲目」补源站封面。
//
// 背景：虚拟曲目只有 (source,id)，没有本地文件也就没有 CoverKey。早期版本的
// 收藏/导入根本没记 OnlineCover，于是「我的歌单」里每一行、以及整张歌单的封面
// 全是灰占位，用户以为「封面没同步」。新收藏已经会带上封面，这里是给老数据补票。
//
// 只补空值，重复调用安全；找不到就记 missed，不编造、不下载。
//
// 这是全库扫描 + 逐条回源站搜：串行跑最坏要几十分钟，HTTP 请求早就断了。
// 所以改成后台任务——POST 立刻回进度（202），GET 查进度；已经在跑时重复 POST
// 只回当前进度，不会把同一批条目再刮一遍。

// coverBackfillJob 是补票任务的进度快照。
type coverBackfillJob struct {
	Running    bool   `json:"running"`
	Total      int    `json:"total"`
	Done       int    `json:"done"`
	Fixed      int    `json:"fixed"`
	Missed     int    `json:"missed"`
	Skipped    int    `json:"skipped"`
	MetaFixed  int    `json:"metaFixed"`
	Error      string `json:"error,omitempty"`
	StartedAt  int64  `json:"startedAt"`
	FinishedAt int64  `json:"finishedAt,omitempty"`
}

var (
	coverBackfillMu    sync.Mutex
	coverBackfillState coverBackfillJob
)

// coverBackfillWorkers 是并发回源站搜的条数。太高会被源站限流，反而全 miss。
const coverBackfillWorkers = 4

// coverBackfillTrackTime 是单条的回源站预算（搜两次：全名 + 主干名）。
const coverBackfillTrackTime = 12 * time.Second

func coverBackfillSnapshot() coverBackfillJob {
	coverBackfillMu.Lock()
	defer coverBackfillMu.Unlock()
	return coverBackfillState
}

// handleOnlineCoverBackfill 启动一次补票（已在跑则只回进度）。
func (a *API) handleOnlineCoverBackfill(w http.ResponseWriter, r *http.Request) {
	coverBackfillMu.Lock()
	if coverBackfillState.Running {
		st := coverBackfillState
		coverBackfillMu.Unlock()
		writeJSON(w, 202, st)
		return
	}
	coverBackfillMu.Unlock()

	tracks, _, _ := a.db.Snapshot()
	todo := make([]*Track, 0, len(tracks))
	for _, t := range tracks {
		if t == nil || strings.TrimSpace(t.OnlineSource) == "" || strings.TrimSpace(t.OnlineID) == "" {
			continue
		}
		todo = append(todo, t)
	}

	coverBackfillMu.Lock()
	coverBackfillState = coverBackfillJob{Running: true, Total: len(todo), StartedAt: nowUnix()}
	st := coverBackfillState
	coverBackfillMu.Unlock()

	go a.runOnlineCoverBackfill(todo)
	writeJSON(w, 202, st)
}

// handleOnlineCoverBackfillState 查补票进度。
func (a *API) handleOnlineCoverBackfillState(w http.ResponseWriter, r *http.Request) {
	writeJSON(w, 200, coverBackfillSnapshot())
}

func (a *API) runOnlineCoverBackfill(todo []*Track) {
	defer func() {
		if rec := recover(); rec != nil {
			logPanic("cover-backfill", rec)
			coverBackfillMu.Lock()
			coverBackfillState.Running = false
			if coverBackfillState.Error == "" {
				coverBackfillState.Error = "补票过程中出错，已中止"
			}
			coverBackfillState.FinishedAt = nowUnix()
			coverBackfillMu.Unlock()
		}
	}()

	incr := func(f func(*coverBackfillJob)) {
		coverBackfillMu.Lock()
		f(&coverBackfillState)
		coverBackfillMu.Unlock()
	}

	var wg sync.WaitGroup
	sem := make(chan struct{}, coverBackfillWorkers)
	for _, t := range todo {
		sem <- struct{}{}
		wg.Add(1)
		go func(t *Track) {
			defer wg.Done()
			defer func() { <-sem }()
			ctx, cancel := context.WithTimeout(context.Background(), coverBackfillTrackTime)
			defer cancel()

			// 顺手修被污染过的专辑/歌手：历史上展示逻辑把「单曲」回写进了库，
			// 源专辑名丢了。这里按 id 回源站取一次，原样写回。
			metaFixed := false
			if album, singer, ok := a.lookupTrackMeta(ctx, t); ok {
				// 歌手要过别名归一：收藏/加入歌单两条路都过了，这里不过会写回
				// 一个和库里其它条目写法不一致的名字（同一歌手裂成两个）。
				singer = NormalizeArtistField(a.db.DataDir(), singer)
				if a.db.SetOnlineMeta(t.ID, album, singer) {
					metaFixed = true
				}
			}
			if strings.TrimSpace(t.OnlineCover) != "" {
				incr(func(j *coverBackfillJob) {
					j.Skipped++
					j.Done++
					if metaFixed {
						j.MetaFixed++
					}
				})
				return
			}
			cover := a.lookupTrackCover(ctx, t)
			fixed := cover != "" && a.db.SetOnlineCover(t.ID, cover)
			incr(func(j *coverBackfillJob) {
				j.Done++
				if metaFixed {
					j.MetaFixed++
				}
				switch {
				case fixed:
					j.Fixed++
				case cover == "":
					j.Missed++
				}
			})
		}(t)
	}
	wg.Wait()

	st := coverBackfillSnapshot()
	if st.Fixed > 0 {
		logf("[cover-backfill] 补了 %d 条虚拟曲目封面（没找到 %d，已有 %d）", st.Fixed, st.Missed, st.Skipped)
	}
	if st.MetaFixed > 0 {
		logf("[cover-backfill] 按源站修正 %d 条虚拟曲目的专辑/歌手", st.MetaFixed)
	}
	coverBackfillMu.Lock()
	coverBackfillState.Running = false
	coverBackfillState.FinishedAt = nowUnix()
	coverBackfillMu.Unlock()
}

// lookupTrackMeta 按 id 回源站取这条曲目的专辑名与歌手。只认 id 精确命中，
// 不按名字猜——猜错会把别的版本的专辑名写进库，比留空更糟。
func (a *API) lookupTrackMeta(ctx context.Context, t *Track) (album, singer string, ok bool) {
	src, found := sources.Get(t.OnlineSource)
	if !found {
		return "", "", false
	}
	queries := []string{strings.TrimSpace(t.Title + " " + t.Artist), crossNameCore(t.Title)}
	for _, q := range queries {
		q = strings.TrimSpace(q)
		if q == "" || ctx.Err() != nil {
			continue
		}
		songs, err := src.Search(ctx, q, 10)
		if err != nil {
			continue
		}
		for _, s := range songs {
			if !strings.EqualFold(strings.TrimSpace(s.ID), strings.TrimSpace(t.OnlineID)) {
				continue
			}
			album = strings.TrimSpace(s.Album)
			singer = strings.TrimSpace(s.Singer)
			if album == "" && singer == "" {
				return "", "", false
			}
			return album, singer, true
		}
	}
	return "", "", false
}

// lookupTrackCover 到源站搜一次，按 id 优先、其次按「歌名主干 + 歌手」挑封面。
// 只在同一个源里找：跨源找到的封面可能挂着别的版本，宁可留空也不挂错图。
func (a *API) lookupTrackCover(ctx context.Context, t *Track) string {
	src, ok := sources.Get(t.OnlineSource)
	if !ok {
		return ""
	}
	queries := []string{strings.TrimSpace(t.Title + " " + t.Artist), crossNameCore(t.Title)}
	for _, q := range queries {
		q = strings.TrimSpace(q)
		if q == "" {
			continue
		}
		if err := ctx.Err(); err != nil {
			return ""
		}
		songs, err := src.Search(ctx, q, 10)
		if err != nil {
			continue
		}
		for _, s := range songs {
			if strings.EqualFold(strings.TrimSpace(s.ID), strings.TrimSpace(t.OnlineID)) && strings.TrimSpace(s.Cover) != "" {
				return s.Cover
			}
		}
		for _, s := range songs {
			if strings.TrimSpace(s.Cover) == "" {
				continue
			}
			if crossNameMatch(t.Title, s) && crossSingerMatch(t.Artist, s) {
				return s.Cover
			}
		}
	}
	return ""
}
