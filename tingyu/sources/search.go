package sources

import (
	"context"
	"errors"
	"fmt"
	"strings"
	"sync"
	"time"
)

// 多源聚合的时间预算：单源 8s 让它自己认输，整体 10s 保证用户不会无限等。
// 外面的请求 ctx 可能更短，WithTimeout 只会收紧不会放宽，所以两级超时都留着。
const (
	searchOneTimeout  = 8 * time.Second
	searchAllTimeout  = 10 * time.Second
	resolveOneTimeout = 8 * time.Second
	// 源以后只会越接越多，全量一次性起飞容易被本机 FD/上游限速拖死，封个上限。
	searchMaxWorkers = 6
	// 网关源（gdstudio）经常整段不可达，给它更短的判死时间，别拖着用户等 8 秒。
	slowSourceTimeout = 3 * time.Second
)

// sourceSearchTimeout 按源给搜索超时：默认 8s，已知常年不可达的网关源收紧到 3s。
func sourceSearchTimeout(name string) time.Duration {
	switch name {
	case "gdstudio":
		return slowSourceTimeout
	}
	return searchOneTimeout
}

// SearchOpts 是一次多源检索的可调参数，来自设置页（单源条数 / 单源超时）。
// 零值表示沿用历史默认：条数由调用方给，超时 8s（gdstudio 3s）。
type SearchOpts struct {
	Limit   int           // 单源返回条数上限，<=0 由调用方先归一
	Timeout time.Duration // 单源超时，<=0 表示按源默认
}

// sourceTimeout 按源给搜索超时：设置里给了统一预算就用它，
// 但已知常年不可达的网关源仍然收紧到 3s，别让一次搜索被它拖满整轮。
func (o SearchOpts) sourceTimeout(name string) time.Duration {
	if o.Timeout <= 0 {
		return sourceSearchTimeout(name)
	}
	if name == "gdstudio" && o.Timeout > slowSourceTimeout {
		return slowSourceTimeout
	}
	return o.Timeout
}

// allTimeout 整轮预算：单源预算调大后整轮也得跟着放宽，否则设置形同虚设；
// 仍是「单源预算 + 2s」封顶，用户不会无限等。
func (o SearchOpts) allTimeout() time.Duration {
	if o.Timeout > 0 && o.Timeout+2*time.Second > searchAllTimeout {
		return o.Timeout + 2*time.Second
	}
	return searchAllTimeout
}

// SearchAsync 逐源回调：每源一返回就交出去，流式接口靠它边收边发。
// 回调可能来自不同 goroutine，调用方自己加锁；回调里不要阻塞太久，否则会拖慢整池。
func SearchAsync(ctx context.Context, keyword string, limitPerSource int, onSource func(name string, songs []Song, err error, took time.Duration), names ...string) {
	SearchAsyncOpts(ctx, keyword, SearchOpts{Limit: limitPerSource}, onSource, names...)
}

// SearchAsyncOpts 与 SearchAsync 相同，但单源条数与单源超时都来自 opts（设置页可调）。
// 保留 SearchAsync 这个老入口：老调用点不必改，行为仍与历史一致。
func SearchAsyncOpts(ctx context.Context, keyword string, opts SearchOpts, onSource func(name string, songs []Song, err error, took time.Duration), names ...string) {
	limitPerSource := opts.Limit
	if limitPerSource <= 0 {
		limitPerSource = 10
	}
	list := searchTargets(names)
	if len(list) == 0 {
		return
	}
	ctx, cancel := context.WithTimeout(ctx, opts.allTimeout())
	defer cancel()

	jobs := make(chan string, len(list))
	for _, n := range list {
		jobs <- n
	}
	close(jobs)

	var wg sync.WaitGroup
	workers := min(len(list), searchMaxWorkers)
	wg.Add(workers)
	for i := 0; i < workers; i++ {
		go func() {
			defer wg.Done()
			for name := range jobs {
				// 单个音源 panic（第三方返回体畸形时最常发生）只应判死这一个源，
				// 不能让整个搜索进程跟着退出。
				func(name string) {
					defer recoverG("search:" + name)
					src, ok := Get(name)
					if !ok {
						if onSource != nil {
							onSource(name, nil, fmt.Errorf("未知音源 %q", name), 0)
						}
						return
					}
					// 每个源单独派生超时：一个源超时不能让同批其它源一起被判死。
					sctx, scancel := context.WithTimeout(ctx, opts.sourceTimeout(name))
					start := time.Now()
					songs, err := src.Search(sctx, keyword, limitPerSource)
					scancel()
					took := time.Since(start)
					if err != nil {
						if onSource != nil {
							onSource(name, nil, err, took)
						}
						return
					}
					// 个别实现忘了填 Source，下游 ResolveFirst 要靠它找源，这里兜一下。
					for i := range songs {
						if songs[i].Source == "" {
							songs[i].Source = name
						}
						// 时长统一成秒：各源给的有的是毫秒、有的是 0，排序和「试听片段」判据都读它。
						songs[i].Duration = NormDuration(songs[i].Duration)
					}
					if onSource != nil {
						onSource(name, songs, nil, took)
					}
				}(name)
			}
		}()
	}
	wg.Wait()
}

// searchTargets 把外部传进来的源名收敛成本包真实注册过的列表：
// 保序、去重、跳过没注册的（前端 localStorage 里可能留着早就下线的源名）。
func searchTargets(names []string) []string {
	if len(names) == 0 {
		return Names()
	}
	out := make([]string, 0, len(names))
	seen := make(map[string]bool, len(names))
	for _, n := range names {
		n = strings.TrimSpace(n)
		if n == "" || seen[n] {
			continue
		}
		if _, ok := Get(n); !ok {
			continue
		}
		seen[n] = true
		out = append(out, n)
	}
	return out
}

// SearchAll 并发问所有指定源，单源超时 8s，任何一个源失败只影响自己。
// names 为空表示全量；结果按与关键词的相关度排序后返回。
func SearchAll(ctx context.Context, keyword string, limitPerSource int, names ...string) []Song {
	return SearchAllOpts(ctx, keyword, SearchOpts{Limit: limitPerSource}, names...)
}

// SearchAllOpts 与 SearchAll 相同，单源条数与单源超时来自 opts。
func SearchAllOpts(ctx context.Context, keyword string, opts SearchOpts, names ...string) []Song {
	var mu sync.Mutex
	var out []Song
	SearchAsyncOpts(ctx, keyword, opts, func(_ string, songs []Song, err error, _ time.Duration) {
		if err != nil || len(songs) == 0 {
			return
		}
		mu.Lock()
		out = append(out, songs...)
		mu.Unlock()
	}, names...)
	if len(out) == 0 {
		return nil
	}
	// 排序放在收齐之后：rank 打分要看整批，边收边排反而会把好结果压到底下。
	Sort(out, keyword)
	return out
}

// ResolveFirst 按顺序尝试前 tries 个候选，返回第一个拿到直链的（这就是多源兜底）。
// 全失败时把前几个候选的原因带出去，排查"为什么这首放不出来"不用再翻日志。
func ResolveFirst(ctx context.Context, songs []Song, tries int) (Song, string, error) {
	return ResolveFirstOpts(ctx, songs, tries, 0)
}

// ResolveFirstOpts 与 ResolveFirst 相同，timeout 是单次解析的超时（<=0 用默认 8s）。
// 取直链同样受设置页「单源超时」控制：源站慢的时候宁可快点换下一个候选。
func ResolveFirstOpts(ctx context.Context, songs []Song, tries int, timeout time.Duration) (Song, string, error) {
	if timeout <= 0 {
		timeout = resolveOneTimeout
	}
	if len(songs) == 0 {
		return Song{}, "", fmt.Errorf("%w: 没有候选", ErrNoURL)
	}
	if tries <= 0 || tries > len(songs) {
		tries = len(songs)
	}

	notes := make([]string, 0, tries)
	for i := 0; i < tries; i++ {
		s := songs[i]
		label := s.Source + ":" + s.ID
		src, ok := Get(s.Source)
		if !ok {
			notes = append(notes, label+" 未知音源")
			continue
		}
		rctx, cancel := context.WithTimeout(ctx, timeout)
		link, err := src.Resolve(rctx, s)
		cancel()
		if err == nil {
			if link = strings.TrimSpace(link); link != "" {
				return s, link, nil
			}
			err = ErrNoURL
		}
		if errors.Is(err, context.Canceled) && ctx.Err() != nil {
			// 外层已经取消（用户切走了），剩下的候选再试也是白烧请求。
			notes = append(notes, label+" 已取消")
			break
		}
		notes = append(notes, label+" "+oneLine(err.Error()))
	}

	if len(notes) > 3 {
		notes = notes[:3]
	}
	return Song{}, "", fmt.Errorf("%w: %s", ErrNoURL, strings.Join(notes, "；"))
}

// oneLine 把上游多行报错压成一行，错误摘要只留够定位的那句。
func oneLine(s string) string {
	s = strings.TrimSpace(s)
	if i := strings.IndexByte(s, '\n'); i >= 0 {
		s = s[:i]
	}
	if len(s) > 120 {
		s = s[:120] + "…"
	}
	return s
}
