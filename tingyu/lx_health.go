package main

// LX 自定义源的「健康自检」：把「数据侧悄悄烂掉、代码侧毫无感知」变成数字和告警。
//
// 两条真实事故（不要再丢）：
//
//	事故 A：脚本 5dac36969137.js 的 suyin163GetUrl 读 body.data.url，上游改成
//	        body.data.items[0].url → 唯一活源被判「无效URL」→ 五源全灭 →
//	        「所有音源均失败」，一天刷 202 次日志、无人发现。
//	事故 B：index.json 的 wy 排序被改成 changqing rank=1（模板拼串、不验可达，
//	        直接返回 yinyue.haitangw.net 死链就算成功），补丁过的「非常刀 rank=2」
//	        永远轮不到 → 5 首 302 到死链。
//
// 因此这里只做三件事，全部 observe-only：
//  1. 取链成功时看脚本给的「原样 URL」落在不在死镜像表里，连续 3 次就置 suspect；
//  2. 取链失败时按 (source, script) 累加 fail 次数，让事故 A 那种「一天 202 次」
//     变成可读的数字；
//  3. 启动时把每个源的启用顺序、脚本文件完整性、rank=0 的脚本打到第一屏日志。
//
// 硬约束：不改变任何 resolve 结果、不阻断 302、不改 enabledFor/EnabledList 的排序、
// 不自动改写 index.json。告警按 10 分钟限流，但计数器照常累加。

import (
	"fmt"
	"net/http"
	"net/url"
	"os"
	"sort"
	"strings"
	"sync"
	"time"
)

const (
	// lxHealthWarnWindow 同一 (脚本, 死镜像) / (脚本, 源) 的 WARN 最短间隔。
	// 只压日志、不压计数：窗口里命中照样累加，只是不再刷屏。
	lxHealthWarnWindow = 10 * time.Minute
	// lxHealthSuspectStreak 连续多少次给出同一个死镜像就判定「这个脚本的源废了」。
	lxHealthSuspectStreak = 3
)

// lxDeadMirrorHosts 已知整体不可用的中转站（2026-12 实测整站 521/522/404）。
// 这些域名的共同点是「社区脚本写死的中转，模板拼串就能返回一条 URL」——
// 脚本自认为成功，用户拿到的是死链（事故 B）。发现新的死镜像往这里加一行即可。
var lxDeadMirrorHosts = map[string]string{
	"yinyue.haitangw.net":   "整站 521/522（2026-12 起）",
	"musicapi.haitangw.net": "整站 521/522（2026-12 起）",
	"music.haitangw.cc":     "整站 521/522（2026-12 起）",
	"music.nxinxz.com":      "整站 521/522（2026-12 起）",
	"175.27.166.236":        "裸 IP 中转，404/超时（2026-12 起）",
}

// lxHealthSourceStat 某个脚本在某个源上的健康度（/api/lx/health 的叶子节点）。
type lxHealthSourceStat struct {
	Rank     int    `json:"rank"`
	DeadHits int    `json:"deadHits"`
	Fails    int    `json:"fails"`
	LastHost string `json:"lastHost"`
	LastSeen string `json:"lastSeen"`
	Suspect  bool   `json:"suspect"`
}

// lxHealthScriptStat 一个脚本的全部观测（按源分）。
type lxHealthScriptStat struct {
	ID      string                         `json:"id"`
	Name    string                         `json:"name"`
	Sources map[string]*lxHealthSourceStat `json:"sources"`
}

// lxHealthSnapshot 只读快照，直接当 /api/lx/health 的响应体。
type lxHealthSnapshot struct {
	Scripts []lxHealthScriptStat `json:"scripts"`
}

// lxHealthEntry 一个 (source, script) 的内存计数。字段全部由 lxHealth.mu 保护。
type lxHealthEntry struct {
	hits       map[string]int // 每个死镜像命中过多少次（保留全量，不随连续计数清零）
	deadHits   int
	fails      int
	streak     int    // 当前连续命中同一个死镜像的次数
	streakHost string // 正在连击的死镜像
	failStreak int    // 当前连续取链失败次数（换到链即归零）
	lastHost   string
	lastSeen   time.Time
	lastErr    string
	suspect    bool
	warnAt     map[string]time.Time // key: "dead|<host>" / "fail|<source>"
}

// lxHealth 观测器。now/emit 可注入：单测不用真等 10 分钟，也不靠抓日志文本。
type lxHealth struct {
	mu    sync.Mutex
	stats map[string]*lxHealthEntry // key: "<source>|<scriptID>"
	now   func() time.Time
	emit  func(format string, args ...any)
}

func newLXHealth() *lxHealth {
	return &lxHealth{stats: map[string]*lxHealthEntry{}, now: time.Now, emit: logf}
}

func lxHealthKey(source, id string) string { return source + "|" + id }

func (h *lxHealth) entryLocked(source, id string) *lxHealthEntry {
	key := lxHealthKey(source, id)
	e := h.stats[key]
	if e == nil {
		e = &lxHealthEntry{hits: map[string]int{}, warnAt: map[string]time.Time{}}
		h.stats[key] = e
	}
	return e
}

// lxHostOf 从脚本给的「原样 URL」里取 host（含端口时丢掉端口）。
func lxHostOf(raw string) string {
	raw = strings.TrimSpace(raw)
	if raw == "" {
		return ""
	}
	u, err := url.Parse(raw)
	if err != nil || u.Host == "" {
		if u2, err2 := url.Parse("http://" + strings.TrimPrefix(raw, "//")); err2 == nil {
			u = u2
		}
	}
	if u == nil {
		return ""
	}
	return strings.ToLower(u.Hostname())
}

// observeLink 记录「脚本换到一条链」的观测。pos 是该脚本在这个源上的顺位（1 起）。
// 只在成功路径调用：失败走 observeFail，两条计数互不影响。
func (h *lxHealth) observeLink(source string, script lxScriptEntry, pos int, rawURL string) {
	if h == nil {
		return
	}
	host := lxHostOf(rawURL)
	h.mu.Lock()
	defer h.mu.Unlock()
	e := h.entryLocked(source, script.ID)
	now := h.now()
	e.lastSeen = now
	e.failStreak = 0 // 这次换到了链：失败连击归零
	if host != "" {
		e.lastHost = host
	}
	reason, dead := lxDeadMirrorHosts[host]
	if !dead {
		// 正常链：连续计数归零，但 hits / deadHits 这类历史计数保留。
		e.streakHost, e.streak = "", 0
		return
	}
	e.deadHits++
	e.hits[host]++
	if e.streakHost == host {
		e.streak++
	} else {
		e.streakHost, e.streak = host, 1
	}
	if e.streak < lxHealthSuspectStreak {
		return
	}
	e.suspect = true
	key := "dead|" + host
	if t, ok := e.warnAt[key]; ok && now.Sub(t) < lxHealthWarnWindow {
		return // 计数照常累加，只是这条 WARN 10 分钟内不重复刷
	}
	e.warnAt[key] = now
	h.emit("[lx-health] 脚本「%s」(%s) 连续 %d 次给出死镜像 %s（%s 当前 rank=%d，第 %d 顺位）：%s；建议调整该源排序",
		script.Name, script.ID, e.streak, host, source, script.Rank[source], pos, reason)
}

// observeFail 记录「这个脚本这次没换到链」。事故 A 就靠它从「一天 202 次日志」
// 变成一个能排序的数字：哪个脚本在哪个源上失败最多，一眼就能看见。
func (h *lxHealth) observeFail(source string, script lxScriptEntry, err error) {
	if h == nil || err == nil {
		return
	}
	h.mu.Lock()
	defer h.mu.Unlock()
	e := h.entryLocked(source, script.ID)
	now := h.now()
	e.fails++
	e.failStreak++
	e.lastSeen = now
	e.lastErr = err.Error()
	key := "fail|" + source
	if t, ok := e.warnAt[key]; ok && now.Sub(t) < lxHealthWarnWindow {
		return
	}
	e.warnAt[key] = now
	h.emit("[lx-health] 脚本「%s」(%s) 在 %s 上连续 %d 次取链失败，最近错误：%v",
		script.Name, script.ID, source, e.failStreak, err)
}

// snapshot 生成只读快照。名字/排序从仓库现取（观测器只存计数，不复制仓库状态）。
func (h *lxHealth) snapshot(rt *lxRuntime) lxHealthSnapshot {
	snap := lxHealthSnapshot{Scripts: []lxHealthScriptStat{}}
	if h == nil {
		return snap
	}
	type obs struct {
		source string
		id     string
		e      lxHealthEntry
	}
	var all []obs
	h.mu.Lock()
	for key, e := range h.stats {
		src, id, ok := strings.Cut(key, "|")
		if !ok {
			continue
		}
		cp := *e
		cp.hits = nil // 快照不暴露逐 host 明细，只给聚合数字
		cp.warnAt = nil
		all = append(all, obs{source: src, id: id, e: cp})
	}
	h.mu.Unlock()
	sort.Slice(all, func(i, j int) bool {
		if all[i].id != all[j].id {
			return all[i].id < all[j].id
		}
		return all[i].source < all[j].source
	})
	idx := map[string]int{}
	for _, o := range all {
		name := o.id
		rank := 0
		if rt != nil && rt.store != nil {
			entry, found := rt.store.Get(o.id)
			if !found {
				// 脚本已删除：观测记录不再有意义，否则页面上会留下一行只有 id 的残影。
				continue
			}
			name = entry.Name
			rank = entry.Rank[o.source]
		}
		i, ok := idx[o.id]
		if !ok {
			snap.Scripts = append(snap.Scripts, lxHealthScriptStat{ID: o.id, Name: name, Sources: map[string]*lxHealthSourceStat{}})
			i = len(snap.Scripts) - 1
			idx[o.id] = i
		}
		last := ""
		if !o.e.lastSeen.IsZero() {
			last = o.e.lastSeen.Format(time.RFC3339)
		}
		snap.Scripts[i].Sources[o.source] = &lxHealthSourceStat{
			Rank:     rank,
			DeadHits: o.e.deadHits,
			Fails:    o.e.fails,
			LastHost: o.e.lastHost,
			LastSeen: last,
			Suspect:  o.e.suspect,
		}
	}
	return snap
}

// LogLXHealthStartup 由 main 在启动时调用一次：把启用顺序与脚本文件完整性打到第一屏。
func (a *API) LogLXHealthStartup() {
	if a == nil || a.lx == nil || a.lx.store == nil {
		return
	}
	a.lx.store.logHealthStartup()
}

// logHealthStartup 启动自检：排序是否被改坏、脚本文件是否还在，一眼能看出。
// 事故 B 的根治点就在这里——下次有人把 rank 改坏，重启日志第一屏就能看见。
func (s *LXStore) logHealthStartup() {
	if s == nil {
		return
	}
	listed := 0
	for _, src := range lxSourceKeys {
		list := s.EnabledList(src)
		if len(list) == 0 {
			continue
		}
		listed += len(list)
		parts := make([]string, 0, len(list))
		for i, e := range list {
			parts = append(parts, fmt.Sprintf("%d=%s(%s)", i+1, e.Name, e.ID))
		}
		logf("[lx-health] %s 启用脚本按序：%s", src, strings.Join(parts, " "))
	}
	if listed == 0 {
		logf("[lx-health] 没有任何源启用自定义源脚本（未导入或全部关闭）")
	}
	var missing, rankZero []string
	for _, e := range s.List() {
		switch st, err := os.Stat(s.ScriptPath(e.ID)); {
		case err != nil:
			missing = append(missing, e.ID+"(缺失)")
		case st.Size() == 0:
			missing = append(missing, e.ID+"(0B)")
		}
		for _, src := range lxSourceKeys {
			if e.Enabled[src] && e.Rank[src] == 0 {
				rankZero = append(rankZero, fmt.Sprintf("%s@%s", e.ID, src))
			}
		}
	}
	if len(missing) > 0 {
		logf("[lx-health] 脚本文件缺失或为空：%s（这些脚本不会参与取链，重新导入即可）", strings.Join(missing, "、"))
	}
	if len(rankZero) > 0 {
		logf("[lx-health] 以下脚本 rank=0（从未排序，会排到最后）：%s", strings.Join(rankZero, "、"))
	}
}

// handleLXHealth 只读查询：观测计数 + suspect 状态。没有观测时返回 200 + 空列表。
func (a *API) handleLXHealth(w http.ResponseWriter, r *http.Request) {
	var snap lxHealthSnapshot
	if a.lxHealth != nil {
		snap = a.lxHealth.snapshot(a.lx)
	}
	if snap.Scripts == nil {
		snap.Scripts = []lxHealthScriptStat{}
	}
	writeJSON(w, 200, snap)
}
