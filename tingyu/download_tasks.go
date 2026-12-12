package main

import (
	"context"
	"fmt"
	"io"
	"sort"
	"strings"
	"sync"
	"sync/atomic"
	"time"
)

// 下载任务注册表：给「下载页」提供**正在进行中**的实时状态。
//
// 为什么需要它：`Download` 记录只在下载结束（成功/失败）时才落库，
// 一首 30MB 的无损在慢源上要几十秒，这段时间里界面上什么都看不到，
// 用户会以为点了没反应。注册表只活在内存里：进程重启后「下载中」清零，
// 已完成的记录仍在 DB 里，两者互补。

// dlTaskState 是任务状态取值。
const (
	dlTaskRunning = "running"
	dlTaskDone    = "done"
	dlTaskFailed  = "failed"
)

// dlTask 是一条进行中/刚结束的下载任务。
type dlTask struct {
	ID        string `json:"id"`
	Name      string `json:"name"`
	Singer    string `json:"singer"`
	Album     string `json:"album"`
	Source    string `json:"source"`
	State     string `json:"state"`
	Total     int64  `json:"total"` // 源站给了 Content-Length 才有，否则 0（进度未知）
	StartedAt int64  `json:"startedAt"`
	EndedAt   int64  `json:"endedAt,omitempty"`
	Path      string `json:"path,omitempty"`
	Error     string `json:"error,omitempty"`

	// 已下载字节数用原子量：进度由下载 goroutine 写，HTTP 接口在别的 goroutine 上读。
	// 对外 JSON 的 "bytes" 字段就取它的 Load()。
	bytes atomic.Int64
}

// dlRegistry 保存最近的任务。完成的任务最多留 dlKeepFinished 条，
// 更早的交给 DB 里的 Download 记录（下载页显示「已完成」用的是记录）。
type dlRegistry struct {
	mu    sync.Mutex
	tasks []*dlTask
	seq   int64
}

const dlKeepFinished = 60

func newDLRegistry() *dlRegistry { return &dlRegistry{} }

// dlReg 是进程内唯一的任务表。做成包级变量而不是 API 字段：
// 测试里大量直接 &API{...} 构造，字段式注册表要么到处补初始化，要么到处判空。
var dlReg = newDLRegistry()

// Begin 登记一条「下载中」任务。
func (r *dlRegistry) Begin(meta downloadMeta) *dlTask {
	r.mu.Lock()
	defer r.mu.Unlock()
	r.seq++
	t := &dlTask{
		ID:        fmt.Sprintf("t%d-%d", time.Now().UnixNano(), r.seq),
		Name:      strings.TrimSpace(meta.Name),
		Singer:    strings.TrimSpace(meta.Singer),
		Album:     strings.TrimSpace(meta.Album),
		Source:    strings.TrimSpace(meta.Source),
		State:     dlTaskRunning,
		StartedAt: nowUnix(),
	}
	r.tasks = append(r.tasks, t)
	r.trimLocked()
	return t
}

// trimLocked 只保留「全部进行中 + 最近 dlKeepFinished 条已完成」。
// 从尾部往前挑再翻回来：一次遍历就定死上限，不用先数总数再算要丢几条。
func (r *dlRegistry) trimLocked() {
	keep := make([]*dlTask, 0, len(r.tasks))
	slots := dlKeepFinished
	for i := len(r.tasks) - 1; i >= 0; i-- {
		t := r.tasks[i]
		if t.State == dlTaskRunning {
			keep = append(keep, t)
			continue
		}
		if slots > 0 {
			slots--
			keep = append(keep, t)
		}
	}
	for i, j := 0, len(keep)-1; i < j; i, j = i+1, j-1 {
		keep[i], keep[j] = keep[j], keep[i]
	}
	r.tasks = keep
}

// setTotal 记录源站给的总字节数（没有 Content-Length 时为 0）。
func (t *dlTask) setTotal(n int64) {
	if t == nil {
		return
	}
	t.Total = n
}

// addBytes 累加已写入字节数。
func (t *dlTask) addBytes(n int64) {
	if t == nil || n <= 0 {
		return
	}
	t.bytes.Add(n)
}

// done 把任务标成成功。
func (t *dlTask) done(path string, size int64) {
	if t == nil || t.State != dlTaskRunning {
		return
	}
	if size > 0 {
		t.bytes.Store(size)
	}
	t.Path = path
	t.State = dlTaskDone
	t.EndedAt = nowUnix()
}

// fail 把任务标成失败。
func (t *dlTask) fail(err error) {
	if t == nil || t.State != dlTaskRunning {
		return
	}
	if err != nil {
		t.Error = err.Error()
	}
	t.State = dlTaskFailed
	t.EndedAt = nowUnix()
}

// List 返回任务快照：正在跑的在前（按开始时间升序），已结束的在后（新的在前）。
func (r *dlRegistry) List() []map[string]any {
	r.mu.Lock()
	defer r.mu.Unlock()
	// 在读取时再裁一次：任务是在 Begin 时登记、done 时才变成已完成的，
	// 只在 Begin 里裁的话，最后一次「完成」之后会多留一条，上限对不上。
	r.trimLocked()
	running := make([]*dlTask, 0, len(r.tasks))
	finished := make([]*dlTask, 0, len(r.tasks))
	for _, t := range r.tasks {
		if t.State == dlTaskRunning {
			running = append(running, t)
			continue
		}
		finished = append(finished, t)
	}
	sort.SliceStable(running, func(i, j int) bool { return running[i].StartedAt < running[j].StartedAt })
	sort.SliceStable(finished, func(i, j int) bool { return finished[i].StartedAt > finished[j].StartedAt })

	out := make([]map[string]any, 0, len(r.tasks))
	for _, t := range append(running, finished...) {
		item := map[string]any{
			"id": t.ID, "name": t.Name, "singer": t.Singer, "album": t.Album,
			"source": t.Source, "state": t.State, "bytes": t.bytes.Load(), "total": t.Total,
			"startedAt": t.StartedAt,
		}
		if t.EndedAt > 0 {
			item["endedAt"] = t.EndedAt
		}
		if t.Path != "" {
			item["path"] = t.Path
		}
		if t.Error != "" {
			item["error"] = t.Error
		}
		out = append(out, item)
	}
	return out
}

// Running 返回正在进行的任务数。
func (r *dlRegistry) Running() int {
	r.mu.Lock()
	defer r.mu.Unlock()
	n := 0
	for _, t := range r.tasks {
		if t.State == dlTaskRunning {
			n++
		}
	}
	return n
}

// ---- 任务随 context 传递 ----
//
// 下载链路（Go 直链 / sidecar）有多层调用，逐层加参数会把签名改得到处都是；
// 用 context 携带任务指针，落盘处按需取出来报进度。

type dlTaskKey struct{}

func withDLTask(ctx context.Context, t *dlTask) context.Context {
	if t == nil {
		return ctx
	}
	return context.WithValue(ctx, dlTaskKey{}, t)
}

func dlTaskFrom(ctx context.Context) *dlTask {
	if ctx == nil {
		return nil
	}
	t, _ := ctx.Value(dlTaskKey{}).(*dlTask)
	return t
}

// dlProgressWriter 把写入量记到任务上：io.Copy 每写一块就更新一次，
// 前端轮询就能看到字节数在涨。
type dlProgressWriter struct {
	w io.Writer
	t *dlTask
}

func (p dlProgressWriter) Write(b []byte) (int, error) {
	n, err := p.w.Write(b)
	p.t.addBytes(int64(n))
	return n, err
}
