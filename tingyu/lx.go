package main

import (
	"bufio"
	"bytes"
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"
)

// ---- merged from lx_api.go ----

// 洛雪自定义源的 HTTP 接口与取链逻辑。
//
// 接口（都挂在 a.auth 后面，和 /api/online/* 同一套登录态）：
//
//	GET    /api/lx/scripts              列表（含启用状态 / sources / qualitys）
//	POST   /api/lx/scripts              {"name","script"} 先跑 --list 校验再入库
//	DELETE /api/lx/scripts/{id}         删除
//	POST   /api/lx/scripts/{id}/enable  {"source":"tx","enabled":true}
//	POST   /api/lx/scripts/{id}/test    直接转发宿主，给前端「测试」按钮用
//
// 取链：某个 LX 脚本对当前 source 启用时优先走脚本，失败落回 Go 源 / sidecar。

// lxRuntime 把「脚本仓库 + 宿主进程」绑在一起，随 API 实例创建。
type lxRuntime struct {
	store    *LXStore
	storeErr error
	// host 是运行时抽象：默认 nodeRuntime（node + lxhost/host.mjs），
	// 以后可换纯 Go 的 goja/quickjs 实现，Docker 里就不用装 node。
	host lxRuntimeBackend
}

// newLXRuntime 只建对象，不拉起 node（首次取链才启动宿主）。
func newLXRuntime(dataDir string) *lxRuntime {
	rt := &lxRuntime{host: newNodeRuntime()}
	st, err := OpenLXStore(filepath.Join(dataDir, "lx"))
	if err != nil {
		logf("[lx] 自定义源仓库不可用: %v", err)
		rt.storeErr = err
		return rt
	}
	rt.store = st
	return rt
}

// enabledFor 对 nil runtime / nil store 都安全。
func (rt *lxRuntime) enabledFor(source string) (lxScriptEntry, string, bool) {
	if rt == nil || rt.store == nil {
		return lxScriptEntry{}, "", false
	}
	return rt.store.EnabledFor(source)
}

// enabledList 返回该源按优先级排好的全部脚本（可同时启用多个）。
func (rt *lxRuntime) enabledList(source string) []lxScriptEntry {
	if rt == nil || rt.store == nil {
		return nil
	}
	return rt.store.EnabledList(source)
}

func (rt *lxRuntime) err() error {
	if rt == nil {
		return errors.New("自定义源没有初始化")
	}
	return rt.storeErr
}

// StopLX 由 main 在退出时调用，回收本进程拉起的宿主。
func (a *API) StopLX() {
	if a != nil && a.lx != nil && a.lx.host != nil {
		_ = a.lx.host.Close()
	}
}

// requireRuntime 运行时不可用（没装 node / 缺 host.mjs）时给 503，
// 让前端能区分「脚本有问题」和「服务端缺运行时」。
func (rt *lxRuntime) requireRuntime(w http.ResponseWriter) bool {
	if err := rt.host.Available(); err != nil {
		writeErr(w, 503, "自定义源运行时不可用："+err.Error())
		return false
	}
	return true
}

// ---- HTTP 接口 ----

func (a *API) handleLXScripts(w http.ResponseWriter, r *http.Request) {
	rt := a.lx
	if rt == nil || rt.store == nil {
		writeErr(w, 500, "自定义源仓库不可用："+lxErrString(rt.err()))
		return
	}
	base, running := rt.host.Status()
	writeJSON(w, 200, map[string]any{
		"scripts": rt.store.List(),
		"sources": lxSourceKeys,
		// 宿主是懒启动的：没取过链就是「未启动」，不是坏了。这里把「能不能起」
		// 和「为什么没起」一并给出去，页面才能显示有意义的状态而不是干巴巴三个字。
		"host": map[string]any{
			"running":  running,
			"base":     base,
			"canStart": rt.host.Available() == nil,
			"reason":   lxHostReason(running),
		},
	})
}

// handleLXHostStart 立即拉起自定义源宿主（页面上「启动宿主」按钮）。
func (a *API) handleLXHostStart(w http.ResponseWriter, r *http.Request) {
	rt := a.lx
	if rt == nil {
		writeErr(w, 500, "自定义源不可用")
		return
	}
	ctx, cancel := context.WithTimeout(r.Context(), 25*time.Second)
	defer cancel()
	base, err := rt.host.Start(ctx)
	ok := err == nil && base != ""
	out := map[string]any{"running": ok, "base": base, "reason": lxHostReason(ok)}
	if err != nil {
		out["error"] = err.Error()
	}
	writeJSON(w, 200, out)
}

// handleLXAdd 上传脚本：先落临时文件跑一次宿主 --list，通过才入库。
func (a *API) handleLXAdd(w http.ResponseWriter, r *http.Request) {
	rt := a.lx
	if rt == nil || rt.store == nil {
		writeErr(w, 500, "自定义源仓库不可用："+lxErrString(rt.err()))
		return
	}
	var in struct {
		Name   string `json:"name"`
		Script string `json:"script"`
	}
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 8<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "请求体不是合法 JSON（需要 {\"name\":\"...\",\"script\":\"...\"}）")
		return
	}
	script := strings.TrimSpace(in.Script)
	if script == "" {
		writeErr(w, 400, "script 不能为空")
		return
	}
	// 允许直接粘脚本地址：洛雪源的发布页给的就是 .js 直链，
	// 用户不会去浏览器里「另存为」再上传，粘进来就当成脚本体交给 Node 会在 init 阶段
	// 报 "Unexpected end of input"（一个 URL 不是合法 JS）。这里先替用户下载。
	if u, ok := lxScriptURL(script); ok {
		body, err := fetchLXScript(r.Context(), u)
		if err != nil {
			writeErr(w, 400, "下载脚本失败："+err.Error())
			return
		}
		script = body
	}
	if !rt.requireRuntime(w) {
		return
	}

	tmpDir := rt.store.TmpDir()
	if err := os.MkdirAll(tmpDir, 0o755); err != nil {
		writeErr(w, 500, "创建临时目录失败："+err.Error())
		return
	}
	tmp, err := os.CreateTemp(tmpDir, "validate-*.js")
	if err != nil {
		writeErr(w, 500, "创建临时文件失败："+err.Error())
		return
	}
	tmpPath := tmp.Name()
	if _, err := tmp.WriteString(script); err != nil {
		tmp.Close()
		os.Remove(tmpPath)
		writeErr(w, 500, "写入临时文件失败："+err.Error())
		return
	}
	if err := tmp.Close(); err != nil {
		os.Remove(tmpPath)
		writeErr(w, 500, "写入临时文件失败："+err.Error())
		return
	}
	defer os.Remove(tmpPath)

	ctx, cancel := context.WithTimeout(r.Context(), 25*time.Second)
	defer cancel()
	listed, err := rt.host.List(ctx, tmpPath)
	if err != nil {
		if ctx.Err() != nil {
			writeErr(w, 400, "脚本校验超时（25 秒）：这个脚本初始化太慢或卡死，换一个源脚本试试")
			return
		}
		writeErr(w, 400, "脚本校验失败："+err.Error())
		return
	}
	if !listed.Ok {
		stage := listed.Stage
		if stage == "" {
			stage = "init"
		}
		writeErr(w, 400, "脚本校验失败（"+stage+"）："+lxFallback(listed.Error, "未知错误"))
		return
	}
	if len(listed.Sources) == 0 {
		writeErr(w, 400, "脚本校验失败：没有声明任何音乐源（lx.send(inited, { sources }) 为空）")
		return
	}
	meta := lxScriptMeta{}
	if listed.Meta != nil {
		meta = *listed.Meta
	}
	entry, err := rt.store.Add(in.Name, []byte(script), meta, listed.Sources)
	if err != nil {
		writeErr(w, 500, "保存脚本失败："+err.Error())
		return
	}
	logf("[lx] 已导入自定义源 %s（%s），源: %s", entry.Name, entry.ID, lxKeys(entry.Sources))
	writeJSON(w, 200, entry)
}

func (a *API) handleLXDelete(w http.ResponseWriter, r *http.Request) {
	rt := a.lx
	if rt == nil || rt.store == nil {
		writeErr(w, 500, "自定义源仓库不可用："+lxErrString(rt.err()))
		return
	}
	id := r.PathValue("id")
	if err := rt.store.Delete(id); err != nil {
		if errors.Is(err, errLXNotFound) {
			writeErr(w, 404, err.Error())
			return
		}
		writeErr(w, 500, "删除失败："+err.Error())
		return
	}
	writeJSON(w, 200, map[string]any{"deleted": id})
}

func (a *API) handleLXEnable(w http.ResponseWriter, r *http.Request) {
	rt := a.lx
	if rt == nil || rt.store == nil {
		writeErr(w, 500, "自定义源仓库不可用："+lxErrString(rt.err()))
		return
	}
	var in struct {
		Source  string `json:"source"`
		Enabled *bool  `json:"enabled"`
	}
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "请求体不是合法 JSON（需要 {\"source\":\"tx\",\"enabled\":true}）")
		return
	}
	source := lxSourceKey(in.Source)
	if source == "" {
		writeErr(w, 400, "source 只支持 "+strings.Join(lxSourceKeys, "/"))
		return
	}
	enabled := true
	if in.Enabled != nil {
		enabled = *in.Enabled
	}
	entry, err := rt.store.SetEnabled(r.PathValue("id"), source, enabled)
	if err != nil {
		if errors.Is(err, errLXNotFound) {
			writeErr(w, 404, err.Error())
			return
		}
		writeErr(w, 400, err.Error())
		return
	}
	// 同一个源可以同时启用多个脚本，新启用的排在已有脚本后面。
	list := rt.store.EnabledList(source)
	order := lxOrderPayload(list, source)
	out := map[string]any{"script": entry, "source": source, "enabled": enabled, "order": order}
	writeJSON(w, 200, out)
}

// handleLXOrder 调整某个源里多个脚本的取链优先级：body {"source":"kw","ids":["id1","id2"]}。
func (a *API) handleLXOrder(w http.ResponseWriter, r *http.Request) {
	rt := a.lx
	if rt == nil || rt.store == nil {
		writeErr(w, 500, "自定义源仓库不可用："+lxErrString(rt.err()))
		return
	}
	var in struct {
		Source string   `json:"source"`
		IDs    []string `json:"ids"`
	}
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "请求体不是合法 JSON（需要 {\"source\":\"kw\",\"ids\":[\"a\",\"b\"]}）")
		return
	}
	source := lxSourceKey(in.Source)
	if source == "" {
		writeErr(w, 400, "source 只支持 "+strings.Join(lxSourceKeys, "/"))
		return
	}
	list, err := rt.store.SetOrder(source, in.IDs)
	if err != nil {
		writeErr(w, 400, err.Error())
		return
	}
	order := lxOrderPayload(list, source)
	writeJSON(w, 200, map[string]any{"source": source, "order": order})
}

// lxOrderPayload 把「当前取链顺序」摊平成前端要的形状：名次 + 战绩 + 成功率。
// 名次就是实际尝试次序（成功率优先、手动 Rank 兜底），前端直接照着显示即可。
func lxOrderPayload(list []lxScriptEntry, source string) []map[string]any {
	out := make([]map[string]any, 0, len(list))
	for i, o := range list {
		st := o.Stats[source]
		item := map[string]any{
			"id": o.ID, "name": o.Name, "rank": i + 1,
			"ok": st.OK, "fail": st.Fail,
		}
		if st.OK+st.Fail > 0 {
			item["rate"] = float64(st.OK) / float64(st.OK+st.Fail)
		}
		out = append(out, item)
	}
	return out
}

// handleLXTest 直接转发宿主，前端「测试」按钮用：
// body {"source":"tx","action":"musicUrl","quality":"320k","info":{...musicInfo}}
func (a *API) handleLXTest(w http.ResponseWriter, r *http.Request) {
	rt := a.lx
	if rt == nil || rt.store == nil {
		writeErr(w, 500, "自定义源仓库不可用："+lxErrString(rt.err()))
		return
	}
	id := r.PathValue("id")
	entry, ok := rt.store.Get(id)
	if !ok {
		writeErr(w, 404, errLXNotFound.Error())
		return
	}
	if !rt.requireRuntime(w) {
		return
	}
	var in struct {
		Source  string          `json:"source"`
		Action  string          `json:"action"`
		Quality string          `json:"quality"`
		Info    json.RawMessage `json:"info"`
		Timeout int             `json:"timeout"`
	}
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 2<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "请求体不是合法 JSON")
		return
	}
	source := lxSourceKey(in.Source)
	if in.Source != "" && source == "" {
		writeErr(w, 400, "source 只支持 "+strings.Join(lxSourceKeys, "/"))
		return
	}
	action := strings.TrimSpace(in.Action)
	if action == "" {
		action = "musicUrl"
	}
	switch action {
	case "musicUrl", "lyric", "pic":
	default:
		writeErr(w, 400, "action 只支持 musicUrl/lyric/pic")
		return
	}
	timeout := in.Timeout
	if timeout <= 0 {
		timeout = 30000
	}
	ctx, cancel := context.WithTimeout(r.Context(), time.Duration(timeout)*time.Millisecond+10*time.Second)
	defer cancel()
	resp, err := rt.host.Invoke(ctx, lxInvokeRequest{
		Script:  rt.store.ScriptPath(entry.ID),
		Source:  source,
		Action:  action,
		Quality: lxNormalizeQuality(in.Quality),
		Info:    rawOrNil(in.Info),
		Timeout: timeout,
	})
	if err != nil {
		writeErr(w, 502, "自定义源宿主不可用："+err.Error())
		return
	}
	writeJSON(w, 200, resp)
}

// ---- 取链 ----

// lxResolveInput 一次取链需要的最小信息（来自 /api/online/resolve 的查询参数）。
type lxResolveInput struct {
	Source   string
	ID       string
	Name     string
	Singer   string
	Album    string
	Interval int
	Quality  string
	// Cheap 只试成功率最高的前几个脚本：列表补「大小/音质」要一次问十几行，
	// 每行都跑全套脚本会把宿主（每个脚本一个实例、内部串行）淹掉，
	// 结果连真正要播放的那一首都在排队。播放/下载走完整链路。
	Cheap bool
}

// lxLink 取链结果。
type lxLink struct {
	URL     string
	Quality string
	Script  lxScriptEntry
}

// lxFlightCall 是一次正在进行的取链。同一首歌的并发请求共享它。
type lxFlightCall struct {
	done chan struct{}
	link lxLink
	err  error
}

var lxFlight sync.Map // "src\x00id" -> *lxFlightCall

// lxLinkFor 用启用的自定义源脚本换直链。未启用/宿主不可用都返回明确 error。
//
// 播放器、列表补全、下载三处会同时要同一首歌的直链：不合并就是同一首曲子
// 十几条 /invoke 并发打上游（日志里就是这样，也最容易触发对方限流）。
func (a *API) lxLinkFor(ctx context.Context, in lxResolveInput) (lxLink, error) {
	src := lxSourceKey(in.Source)
	if src == "" || in.ID == "" {
		return a.lxLinkForSlow(ctx, in)
	}
	if l, ok := lxMemoGet(src, in.ID); ok {
		return l, nil
	}
	key := src + "\x00" + in.ID
	if v, ok := lxFlight.Load(key); ok {
		f, _ := v.(*lxFlightCall)
		select {
		case <-f.done:
			return f.link, f.err
		case <-ctx.Done():
			return lxLink{}, fmt.Errorf("%w：等同一首歌的取链结果超时", errLxTimeout)
		}
	}
	call := &lxFlightCall{done: make(chan struct{})}
	if v, loaded := lxFlight.LoadOrStore(key, call); loaded {
		f, _ := v.(*lxFlightCall)
		select {
		case <-f.done:
			return f.link, f.err
		case <-ctx.Done():
			return lxLink{}, fmt.Errorf("%w：等同一首歌的取链结果超时", errLxTimeout)
		}
	}
	// 抢一个「同时取链」的名额：抢不到就等，别把宿主的脚本实例全占满。
	select {
	case lxChainSem <- struct{}{}:
		defer func() { <-lxChainSem }()
	case <-ctx.Done():
		lxFlight.Delete(key)
		close(call.done)
		return lxLink{}, fmt.Errorf("%w：等空闲取链名额超时", errLxTimeout)
	}
	link, err := a.lxLinkForSlow(ctx, in)
	lxFlight.Delete(key)
	call.link, call.err = link, err
	close(call.done)
	return link, err
}

// lxLinkForSlow 是真正的取链实现（分波并发、战绩记账）。
func (a *API) lxLinkForSlow(ctx context.Context, in lxResolveInput) (lxLink, error) {
	src := lxSourceKey(in.Source)
	if src == "" {
		return lxLink{}, fmt.Errorf("源 %q 不支持自定义源", in.Source)
	}
	list := a.lx.enabledList(src)
	if len(list) == 0 {
		return lxLink{}, fmt.Errorf("源 %s 未启用自定义源脚本", src)
	}
	if in.Cheap && len(list) > lxCheapScripts {
		// 已按成功率排好序，取前几个就够：整屏补全不该把 15 个脚本全跑一遍。
		list = list[:lxCheapScripts]
	}
	// 把「冷却期内的死脚本」从波里剔掉：它们只会占用预算与耗时。
	// 全被剔掉（例如一整批都是废域名）时退回原列表——不能因为没人可用就什么都不试。
	alive := make([]lxScriptEntry, 0, len(list))
	for _, e := range list {
		if !lxScriptDeadRecent(e, src) {
			alive = append(alive, e)
		}
	}
	if len(alive) > 0 {
		list = alive
	}
	// 同一个源可以启用多个脚本：按用户排好的优先级依次试，第一个成功的就用它。
	// 每次失败都记下来（不是只留第一条）：只报首个脚本的错，会让人以为后面的脚本没被试过。
	var errs []string
	timeouts := 0
	note := func(err error) {
		if err != nil {
			errs = append(errs, err.Error())
		}
	}
	// 串行试 15 个脚本时，任何一个卡在连不通的域名上都会把整条链的预算吃光
	// （实测 yinyue.haitangw.net 一挂，后面十几个脚本全报 context deadline exceeded，
	// 用户看到的就是「lx 全挂」）。这里改成「按优先级分波、波内并发、波内任一成功即返回」：
	// 首选那几个一起试，谁先换到能播的直链就用谁；整波都失败才轮到下一波。
	// 顺序语义仍然保留——只有同一波里的脚本才算「并列」，跨波依然是上面的优先。
	for start := 0; start < len(list); start += lxWaveSize {
		if rem, ok := lxRemaining(ctx); ok && rem < 500*time.Millisecond {
			note(fmt.Errorf("取链预算用完了，剩下 %d 个脚本没试到", len(list)-start))
			break
		}
		end := start + lxWaveSize
		if end > len(list) {
			end = len(list)
		}
		batch := list[start:end]
		type lxRes struct {
			idx   int
			entry lxScriptEntry
			link  lxLink
			err   error
		}
		ch := make(chan lxRes, len(batch))
		wctx, wcancel := context.WithCancel(ctx)
		for i, entry := range batch {
			go func(idx int, e lxScriptEntry) {
				// 单个脚本的时间不能超过整条链剩余预算的一半，否则「6 秒的播放预算」
				// 会被第一个脚本独吞，后面的脚本又变成没被试过就超时。
				per := lxAttemptTimeout
				if rem, ok := lxRemaining(ctx); ok && rem/2 < per {
					per = rem / 2
				}
				if per < 1500*time.Millisecond {
					per = 1500 * time.Millisecond
				}
				actx, acancel := context.WithTimeout(wctx, per)
				defer acancel()
				link, err := a.lxTryScript(actx, e, src, in)
				ch <- lxRes{idx: idx, entry: e, link: link, err: err}
			}(i, entry)
		}
		res := make([]lxRes, 0, len(batch))
		for range batch {
			res = append(res, <-ch)
		}
		wcancel()
		// 波内按原顺序挑赢家：并发不代表低优先级能抢在首选前面。
		win := -1
		for i := range res {
			if res[i].err == nil && (win < 0 || res[i].idx < res[win].idx) {
				win = i
			}
		}
		if win >= 0 {
			for i := range res {
				if res[i].err == nil && i != win {
					// 同波里也成功但没被采用的，同样算这个脚本「能给链」，记成功。
					a.lx.store.RecordResult(res[i].entry.ID, src, true)
				}
			}
			a.lx.store.RecordResult(res[win].entry.ID, src, true)
			lxMemoPut(src, in.ID, res[win].link)
			return res[win].link, nil
		}
		for i := range res {
			err := res[i].err
			if errors.Is(err, errLxTimeout) || errors.Is(err, errLxNoBudget) {
				// 我们自己没给够时间，不是脚本的错：只写进错误串，不记战绩。
				// 否则一次慢网络就能把好脚本的成功率打到 0，按成功率排序时永远排在最后。
				// 超时单独计数、最后合成一句：15 个脚本各来一行「超时」只会把日志刷成噪音。
				timeouts++
				continue
			}
			a.lx.store.RecordResult(res[i].entry.ID, src, false)
			note(err)
		}
	}
	if timeouts > 0 {
		note(fmt.Errorf("%d 个脚本没轮到/没跑完（预算用完）", timeouts))
	}
	if len(errs) == 0 {
		return lxLink{}, fmt.Errorf("源 %s 没有可用的自定义源脚本", src)
	}
	return lxLink{}, fmt.Errorf("%s", strings.Join(errs, "；"))
}

// errLxTimeout / errLxNoBudget 区分「我们没给够时间」与「脚本真的失败」：
// 前者不该写进成功率战绩，否则慢网络会把好脚本永久压到队尾。
var (
	errLxTimeout  = errors.New("自定义源超时")
	errLxNoBudget = errors.New("取链预算用完")
)

// lxWaveSize / lxAttemptTimeout：每波同时试几个脚本、单个脚本最多给多久。
// 15 个脚本按 6 个一波、单脚本 8s：最坏两波就把 20s 预算用满，
// 而不是像以前 3 个一波那样到第三波就没预算、剩下一半脚本只报「超时」。
const (
	// 波大小：一轮就把所有启用脚本都发出去。宿主里每个脚本一个实例，脚本之间互不排队，
	// 真正排队的是「同一个脚本被并发调用」——而一条链里每个脚本只试一次，所以并发
	// 十几个脚本并不会互相拖慢。反而是分批（6/8 个一波）会让排在后面的脚本撞上总预算，
	// 日志里就是「N 个脚本没轮到/没跑完（预算用完）」：明明能出链的脚本压根没被试。
	lxWaveSize       = 32
	lxAttemptTimeout = 8 * time.Second
	lxCheapScripts   = 4
)

// lxChainSem 限制同时进行的取链条数（不是脚本数）：宿主里每个脚本只有一个实例，
// 一次开十几条链等于自己把自己排到队尾。播放/下载与列表补全共用这 6 个名额。
var lxChainSem = make(chan struct{}, 6)

// lxLinkMemoTTL：同源同曲在这么短时间内重复取链，直接用上一次的直链。
// 上游直链一般 20 分钟有效，取 15 分钟留余量：反复播放、列表补 meta、
// 播放器重连都不必再走一遍 15 个脚本（那是 10 秒级的等待）。
const lxLinkMemoTTL = 15 * time.Minute

type lxLinkMemo struct {
	link lxLink
	at   time.Time
}

var lxLinkCache sync.Map // "src\x00id" -> lxLinkMemo

func lxMemoGet(src, id string) (lxLink, bool) {
	if src == "" || id == "" {
		return lxLink{}, false
	}
	k := src + "\x00" + id
	v, ok := lxLinkCache.Load(k)
	if !ok {
		return lxLink{}, false
	}
	m, _ := v.(lxLinkMemo)
	if m.link.URL == "" || time.Since(m.at) > lxLinkMemoTTL {
		lxLinkCache.Delete(k)
		return lxLink{}, false
	}
	return m.link, true
}

func lxMemoPut(src, id string, l lxLink) {
	if src == "" || id == "" || l.URL == "" {
		return
	}
	lxLinkCache.Store(src+"\x00"+id, lxLinkMemo{link: l, at: time.Now()})
}

// lxRemaining 返回整条链还剩多少预算（调用方没给 deadline 时 ok=false）。
func lxRemaining(ctx context.Context) (time.Duration, bool) {
	dl, ok := ctx.Deadline()
	if !ok {
		return 0, false
	}
	return time.Until(dl), true
}

// lxTryScript 试一个脚本：invoke → 取 URL → 可播性（可达 + 不是试听片段）
// → 中转域名死了就试同族镜像。返回 errLxTimeout 表示时间是我们掐的。
func (a *API) lxTryScript(ctx context.Context, entry lxScriptEntry, src string, in lxResolveInput) (lxLink, error) {
	decl := entry.Sources[src]
	if len(decl.Actions) > 0 && !lxHasString(decl.Actions, "musicUrl") {
		return lxLink{}, fmt.Errorf("脚本 %s 没有声明 %s 的 musicUrl", entry.Name, src)
	}
	quality := lxPickQuality(decl.Qualitys, in.Quality)
	info := lxMusicInfo(src, in.ID, in.Name, in.Singer, in.Album, in.Interval)
	resp, err := a.lx.host.Invoke(ctx, lxInvokeRequest{
		Script:  a.lx.store.ScriptPath(entry.ID),
		Source:  src,
		Action:  "musicUrl",
		Quality: quality,
		Info:    info,
	})
	if err != nil {
		if lxIsDeadline(err) {
			return lxLink{}, fmt.Errorf("脚本 %s %w（%v）", entry.Name, errLxTimeout, err)
		}
		return lxLink{}, fmt.Errorf("脚本 %s 调用失败：%w", entry.Name, err)
	}
	if !resp.Ok {
		stage := resp.Stage
		if stage == "" {
			stage = "request"
		}
		return lxLink{}, fmt.Errorf("脚本 %s 取链失败（%s）：%s", entry.Name, stage, lxFallback(resp.Error, "未知错误"))
	}
	link, err := lxResultURL(resp.Result)
	if err != nil {
		return lxLink{}, fmt.Errorf("脚本 %s：%w", entry.Name, err)
	}
	// 脚本能"换到地址"不代表地址能播：中转域名被墙、防盗链、上游 5xx 都会让
	// 直链变成死链。可达性检查必须放在这个循环里逐个脚本做，否则第一个脚本
	// 返回一条死链就整体回落到 Go 源，后面明明可用的脚本根本没机会被试。
	if err := a.lxLinkPlayable(ctx, link, in.Interval); err != nil {
		if lxIsDeadline(err) {
			return lxLink{}, fmt.Errorf("脚本 %s %w（探直链：%v）", entry.Name, errLxTimeout, err)
		}
		// 常见的「脚本没坏、它指的中转域名死了」：社区脚本普遍写死
		// yinyue.haitangw.net 这类免费中转，域名一挂整条脚本就全废，用户看到的是
		// 「自定义源不能用」。同一家族常有仍活着的镜像（同为 /music/<src>.php），
		// 这里做一次可验证的改写：改写后仍要过同一个门禁，探不通就用原错误。
		if mirror := lxMirrorURL(link); mirror != "" {
			if err2 := a.lxLinkPlayable(ctx, mirror, in.Interval); err2 == nil {
				logf("[lx] %s 的直链域名已失效，自动改写为镜像：%s", entry.Name, mirror)
				return lxLink{URL: mirror, Quality: quality, Script: entry}, nil
			}
		}
		return lxLink{}, fmt.Errorf("脚本 %s 给的直链不可用：%w", entry.Name, err)
	}
	return lxLink{URL: link, Quality: quality, Script: entry}, nil
}

// lxIsDeadline 判断错误是不是「时间到」类（我方预算耗尽），而不是脚本/源站的真失败。
func lxIsDeadline(err error) bool {
	return errors.Is(err, context.DeadlineExceeded) || errors.Is(err, context.Canceled) ||
		strings.Contains(err.Error(), "context deadline exceeded")
}

// lxResolveItem 把 LX 直链包成和 goResolveItem 同形状的条目。
func (a *API) lxResolveItem(ctx context.Context, in lxResolveInput) (map[string]any, error) {
	link, err := a.lxLinkFor(ctx, in)
	if err != nil {
		return nil, err
	}
	// 可达性已在 lxLinkFor 的逐脚本循环里验过（挑脚本时就要知道哪条能播），
	// 这里再探一次只是白花一个往返：同一批 CDN 偶发 521 还会把刚验过的链误判成死链。
	item := map[string]any{
		"source":    in.Source,
		"id":        in.ID,
		"name":      in.Name,
		"singer":    in.Singer,
		"album":     in.Album,
		"url":       link.URL,
		"direct":    true,
		"lx_script": link.Script.Name,
	}
	if link.Script.ID != "" {
		item["lx_script_id"] = link.Script.ID
	}
	if link.Quality != "" {
		item["quality"] = link.Quality
	}
	return item, nil
}

// lxAttach 落回原链路时把自定义源的失败原因塞进 item，前端/日志能看出「为什么没用脚本」。
func lxAttach(item map[string]any, err error) map[string]any {
	if item == nil || err == nil {
		return item
	}
	item["lx_error"] = err.Error()
	return item
}

// lxErrText 拼在错误消息后面，保持原有措辞不变。
func lxErrText(err error) string {
	if err == nil {
		return ""
	}
	return "；自定义源：" + err.Error()
}

// ---- 映射与组装 ----

// lxSourceKey 把前端/sidecar 的源名归一成洛雪 key，不支持返回空。
func lxSourceKey(name string) string {
	switch strings.ToLower(strings.TrimSpace(name)) {
	case "kw", "kuwo", "酷我":
		return "kw"
	case "kg", "kugou", "酷狗":
		return "kg"
	case "tx", "qq", "tencent", "qqmusic", "qq音乐":
		return "tx"
	case "wy", "netease", "网易", "网易云", "网易云音乐":
		return "wy"
	case "mg", "migu", "咪咕":
		return "mg"
	}
	return ""
}

// lxNormalizeQuality 把本项目的音质写法归一到洛雪 quality。
func lxNormalizeQuality(v string) string {
	switch strings.ToLower(strings.TrimSpace(v)) {
	case "flac24bit", "hires", "hi-res", "24bit":
		return "flac24bit"
	case "flac", "lossless", "无损", "sq":
		return "flac"
	case "320k", "320", "hq", "高品质":
		return "320k"
	case "128k", "128", "standard", "标准":
		return "128k"
	}
	return ""
}

// lxPickQuality 在脚本声明支持的音质里挑最接近请求的一档。
func lxPickQuality(declared []string, want string) string {
	has := func(q string) bool { return lxHasStringFold(declared, q) }
	w := lxNormalizeQuality(want)
	if w != "" && has(w) {
		return w
	}
	for _, q := range []string{"flac24bit", "flac", "320k", "128k"} {
		if has(q) {
			return q
		}
	}
	// 脚本没声明 qualitys 时把请求原样交给它自己决定
	return w
}

// lxJoinSinger 统一成洛雪惯用的「、」分隔（脚本里常按 '、' 拆歌手）。
func lxJoinSinger(s string) string {
	s = strings.TrimSpace(s)
	if s == "" {
		return ""
	}
	repl := strings.NewReplacer(" / ", "、", "/", "、", ", ", "、", ",", "、", "&", "、", ";", "、")
	out := repl.Replace(s)
	for strings.Contains(out, "、、") {
		out = strings.ReplaceAll(out, "、、", "、")
	}
	return strings.Trim(out, "、 ")
}

// lxMusicInfo 按洛雪约定组装 info.musicInfo。
// 本源 id 字段名各源不同：kw/tx/wy 用 songmid，kg 用 hash，mg 用 copyrightId。
func lxMusicInfo(src, id, name, singer, album string, interval int) map[string]any {
	m := map[string]any{
		"source":    src,
		"name":      name,
		"albumName": album,
		"interval":  interval,
	}
	if singer != "" {
		m["singer"] = lxJoinSinger(singer)
	}
	if id != "" {
		m["id"] = id
		switch src {
		case "kw":
			m["songmid"] = id
			m["rid"] = id
		case "kg":
			m["hash"] = id
			m["songmid"] = id
		case "tx":
			m["songmid"] = id
			m["songId"] = id
		case "wy":
			m["songmid"] = id
		case "mg":
			m["copyrightId"] = id
			m["songmid"] = id
		}
	}
	return m
}

// lxResultURL 脚本返回值可能是字符串，也可能是 {url}（个别实现这么给）。
func lxResultURL(raw json.RawMessage) (string, error) {
	if len(raw) == 0 || string(raw) == "null" {
		return "", errors.New("脚本没有返回直链")
	}
	var s string
	if err := json.Unmarshal(raw, &s); err == nil {
		s = strings.TrimSpace(s)
	}
	if s == "" {
		var obj struct {
			URL  string `json:"url"`
			Data string `json:"data"`
		}
		if err := json.Unmarshal(raw, &obj); err == nil {
			s = strings.TrimSpace(obj.URL)
			if s == "" {
				s = strings.TrimSpace(obj.Data)
			}
		}
	}
	if s == "" {
		return "", fmt.Errorf("脚本没有返回直链: %s", lxSnippet(raw))
	}
	u, err := url.Parse(s)
	if err != nil || (u.Scheme != "http" && u.Scheme != "https") || u.Host == "" {
		return "", fmt.Errorf("脚本返回的地址不可用: %s", s)
	}
	return s, nil
}

func lxHasString(list []string, want string) bool {
	for _, s := range list {
		if s == want {
			return true
		}
	}
	return false
}

func lxHasStringFold(list []string, want string) bool {
	for _, s := range list {
		if strings.EqualFold(strings.TrimSpace(s), want) {
			return true
		}
	}
	return false
}

func lxKeys(m map[string]lxSourceDecl) string {
	keys := make([]string, 0, len(m))
	for _, k := range lxSourceKeys {
		if _, ok := m[k]; ok {
			keys = append(keys, k)
		}
	}
	if len(keys) == 0 {
		return "(无)"
	}
	return strings.Join(keys, ",")
}

func lxErrString(err error) string {
	if err == nil {
		return "未知原因"
	}
	return err.Error()
}

func rawOrNil(raw json.RawMessage) any {
	if len(raw) == 0 {
		return nil
	}
	return raw
}

func atoiTrim(s string) int {
	if n, err := strconv.Atoi(strings.TrimSpace(s)); err == nil {
		return n
	}
	return 0
}

// ---- merged from lx_client.go ----

// 洛雪自定义源宿主（lxhost/host.mjs）的 Go 客户端。
//
// 采用 README 推荐的 --serve 常驻形态：进程按需拉起（首次取链时），
// 读 stdout 首行确认 ready，之后每次取链就是一次 POST /invoke（本机 ~8ms）。
// 没有 node / 找不到 host.mjs / 宿主崩了都只返回 error，调用方降级到原链路。

const lxDefaultPort = 53110

// lxScriptMeta 脚本文件头（@name/@version/...）解析出来的元信息。
type lxScriptMeta struct {
	Name        string `json:"name"`
	Description string `json:"description"`
	Version     string `json:"version"`
	Author      string `json:"author"`
	Homepage    string `json:"homepage"`
}

// lxInvokeRequest POST /invoke 的请求体。
// Info 就是脚本里看到的 info.musicInfo（宿主会自己包成 {type, musicInfo}）。
type lxInvokeRequest struct {
	Script string `json:"script"`
	// Code 是脚本源码的 base64。传了它就不传 Script：宿主不用读磁盘，
	// 于是 serve 进程可以完全关掉文件系统权限。
	Code    string `json:"code,omitempty"`
	Name    string `json:"name,omitempty"`
	Source  string `json:"source,omitempty"`
	Action  string `json:"action"`
	Quality string `json:"quality,omitempty"`
	Info    any    `json:"info,omitempty"`
	Timeout int    `json:"timeout,omitempty"`
}

// lxHostResponse 宿主所有形态（list/serve/health/invoke）共用的输出形状。
type lxHostResponse struct {
	Ok        bool                    `json:"ok"`
	Stage     string                  `json:"stage"`
	Error     string                  `json:"error"`
	Source    string                  `json:"source"`
	Action    string                  `json:"action"`
	Quality   string                  `json:"quality"`
	Script    string                  `json:"script"`
	Result    json.RawMessage         `json:"result"`
	Meta      *lxScriptMeta           `json:"meta"`
	Sources   map[string]lxSourceDecl `json:"sources"`
	Listen    string                  `json:"listen"`
	PID       int                     `json:"pid"`
	Host      string                  `json:"host"`
	LxVersion string                  `json:"lxVersion"`
	Cached    []string                `json:"cached"`
}

// lxHost 常驻宿主进程的句柄；零值不可用，用 newLXHost 构造。
type lxHost struct {
	mu     sync.Mutex
	port   int
	base   string
	cmd    *exec.Cmd
	owned  bool // true=本进程拉起的（可以 Kill）；false=复用了别人已经在跑的
	client *http.Client
}

// newLXHost 端口默认 0（127.0.0.1:0 让宿主自己挑空闲端口，从 ready 行读回），
// 环境变量 SY_LX_PORT 可以固定端口。容器/NAS 上 53110 很可能被占。
func newLXHost() *lxHost {
	port := 0
	if v := strings.TrimSpace(os.Getenv("SY_LX_PORT")); v != "" {
		if n, err := strconv.Atoi(v); err == nil && n >= 0 && n < 65536 {
			port = n
		}
	}
	return &lxHost{
		port: port,
		// 不能带全局 Timeout（取链时长由 ctx 决定），也显式禁用代理：
		// 127.0.0.1 绝不该走 HTTP_PROXY。
		client: &http.Client{Transport: &http.Transport{
			Proxy:             nil,
			MaxIdleConns:      8,
			IdleConnTimeout:   90 * time.Second,
			DisableKeepAlives: false,
		}},
	}
}

func (h *lxHost) baseURL() string { return "http://127.0.0.1:" + strconv.Itoa(h.port) }

// Status 只观察、不拉起进程：给「自定义源」页面显示宿主状态用。
func (h *lxHost) Status() (base string, running bool) {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.base, h.base != ""
}

// Stop 退出时回收本进程拉起的宿主（复用的别人的不动）。
func (h *lxHost) Stop() {
	h.mu.Lock()
	defer h.mu.Unlock()
	h.killLocked()
}

func (h *lxHost) killLocked() {
	if h.cmd != nil && h.owned {
		lxKillProcess(h.cmd)
	}
	h.cmd = nil
	h.owned = false
	h.base = ""
}

// ensure 保证有一个可用宿主，返回 base URL。串行化启动，避免并发拉起多个进程。
func (h *lxHost) ensure() (string, error) {
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.base != "" {
		if h.owned {
			// owned 且进程还没被 wait goroutine 清掉：认为活着
			if h.cmd != nil {
				return h.base, nil
			}
		} else if h.ping(h.base, 500*time.Millisecond) {
			return h.base, nil
		}
		h.killLocked()
	}
	if err := h.startLocked(); err != nil {
		return "", err
	}
	return h.base, nil
}

// reset 连接层失败后丢弃当前实例，下次 ensure 重新拉起。
func (h *lxHost) reset(base string) {
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.base == base {
		h.killLocked()
	}
}

// startLocked 先尝试复用端口上已在跑的宿主，否则拉起新进程并等 ready 行。
func (h *lxHost) startLocked() error {
	// 固定端口时先看看端口上是不是已经有宿主（别的实例/用户自己起的）
	var base string
	if h.port > 0 {
		base = h.baseURL()
		if h.ping(base, 500*time.Millisecond) {
			h.base, h.owned, h.cmd = base, false, nil
			logf("[lx] 复用已在运行的自定义源宿主 %s", base)
			return nil
		}
	}
	node, err := lxNodePath()
	if err != nil {
		return err
	}
	hostScript, err := lxHostScriptPath()
	if err != nil {
		return err
	}
	// 沙箱参数先带着起；宿主如果因为不认这个参数而秒退，去掉沙箱再起一次。
	// vm 隔离始终在（见 host.mjs 的 codeGeneration:false），进程级沙箱只是第二层，
	// 不能为了它把整个自定义源功能拖死。
	sandbox := lxSandboxArgs(node, hostScript)
	cmd, stdout, ready, err := h.spawnLocked(node, hostScript, sandbox)
	if err != nil && len(sandbox) > 0 {
		logf("[lx] 带沙箱参数启动失败（%v），改为只做 vm 隔离后重试", err)
		cmd, stdout, ready, err = h.spawnLocked(node, hostScript, nil)
	}
	if err != nil {
		return err
	}
	// --port 0：真实端口由宿主分配，只能从 ready 行读回
	if h.port == 0 {
		base = strings.TrimRight(strings.TrimSpace(ready.Listen), "/")
		if base == "" {
			lxKillProcess(cmd)
			go func() { _ = cmd.Wait() }()
			return errors.New("自定义源宿主没有报告监听地址（ready 行缺 listen）")
		}
	}
	h.cmd, h.owned, h.base = cmd, true, base
	// 宿主就绪后 stdout 不再写业务数据，排空它避免管道写满；进程退出时这里读到 EOF。
	go func() { _, _ = io.Copy(io.Discard, stdout) }()
	go func() {
		werr := cmd.Wait()
		h.mu.Lock()
		if h.cmd == cmd {
			h.cmd = nil
			h.owned = false
			h.base = ""
		}
		h.mu.Unlock()
		if werr != nil {
			logf("[lx] 自定义源宿主已退出: %v", werr)
		}
	}()
	return nil
}

// spawnLocked 起一次宿主进程并等它的 ready 行；sandbox 为 nil 表示不加进程级沙箱。
// 失败时会自己回收子进程，调用方只需要决定要不要换个参数再试。
func (h *lxHost) spawnLocked(node, hostScript string, sandbox []string) (*exec.Cmd, io.ReadCloser, *lxHostResponse, error) {
	args := append(append([]string(nil), sandbox...), hostScript, "--serve", "--port", strconv.Itoa(h.port))
	cmd := lxCommand(node, args...)
	lxApplyHidden(cmd)
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		return nil, nil, nil, err
	}
	stderr, err := cmd.StderrPipe()
	if err != nil {
		return nil, nil, nil, err
	}
	if err := cmd.Start(); err != nil {
		return nil, nil, nil, fmt.Errorf("启动自定义源宿主失败（%s）: %w", node, err)
	}
	trackChild(cmd)
	go lxPumpLog(stderr)

	ready, err := lxWaitReady(stdout)
	if err != nil {
		lxKillProcess(cmd)
		go func() { _ = cmd.Wait() }()
		return nil, nil, nil, err
	}
	if !ready.Ok {
		stage := ready.Stage
		if stage == "" {
			stage = "init"
		}
		lxKillProcess(cmd)
		go func() { _ = cmd.Wait() }()
		return nil, nil, nil, fmt.Errorf("自定义源宿主启动失败（%s）: %s", stage, lxFallback(ready.Error, "未知错误"))
	}
	return cmd, stdout, ready, nil
}

// ping 探活 /health。
func (h *lxHost) ping(base string, d time.Duration) bool {
	ctx, cancel := context.WithTimeout(context.Background(), d)
	defer cancel()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, base+"/health", nil)
	if err != nil {
		return false
	}
	resp, err := h.client.Do(req)
	if err != nil {
		return false
	}
	defer resp.Body.Close()
	var out lxHostResponse
	if err := json.NewDecoder(io.LimitReader(resp.Body, 1<<20)).Decode(&out); err != nil {
		return false
	}
	return out.Ok && out.Stage == "health"
}

// Invoke 调宿主取链。传输层失败会重试一次（宿主可能刚好被重启）；
// 宿主返回 ok=false 不算 error，由调用方判断。
func (h *lxHost) Invoke(ctx context.Context, req lxInvokeRequest) (*lxHostResponse, error) {
	// 优先把脚本源码直接塞进请求：宿主进程因此完全不需要读文件权限。
	if req.Code == "" && req.Script != "" {
		if code, rerr := os.ReadFile(req.Script); rerr == nil {
			req.Code = base64.StdEncoding.EncodeToString(code)
			req.Name = filepath.Base(req.Script)
			req.Script = ""
		}
	}
	var lastErr error
	for attempt := 0; attempt < 2; attempt++ {
		base, err := h.ensure()
		if err != nil {
			return nil, err
		}
		out, err := h.post(ctx, base, "/invoke", req)
		if err == nil {
			return out, nil
		}
		lastErr = err
		if ctx.Err() != nil {
			return nil, ctx.Err()
		}
		h.reset(base)
	}
	return nil, fmt.Errorf("自定义源宿主调用失败: %w", lastErr)
}

// post 发一次 JSON 请求并解析响应；HTTP 400 也是合法 JSON，照样解析。
func (h *lxHost) post(ctx context.Context, base, path string, payload any) (*lxHostResponse, error) {
	raw, err := json.Marshal(payload)
	if err != nil {
		return nil, err
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, base+path, bytes.NewReader(raw))
	if err != nil {
		return nil, err
	}
	req.Header.Set("Content-Type", "application/json")
	resp, err := h.client.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	b, err := io.ReadAll(io.LimitReader(resp.Body, 8<<20))
	if err != nil {
		return nil, err
	}
	var out lxHostResponse
	if err := json.Unmarshal(b, &out); err != nil {
		return nil, fmt.Errorf("宿主返回不是合法 JSON: %v（%s）", err, lxSnippet(b))
	}
	return &out, nil
}

// ---- 运行时抽象 ----

// lxRuntimeBackend 是「脚本运行时」的接口：默认 nodeRuntime 走 node + host.mjs，
// 以后要换纯 Go 的 goja/quickjs 实现时只要实现这个接口，
// Docker/NAS 里就可以不装 node。
type lxRuntimeBackend interface {
	Invoke(ctx context.Context, req lxInvokeRequest) (*lxHostResponse, error)
	List(ctx context.Context, scriptPath string) (*lxHostResponse, error)
	Status() (base string, running bool)
	Start(ctx context.Context) (base string, err error)
	Available() error
	Close() error
}

// nodeRuntime 是本仓库默认实现：node lxhost/host.mjs --serve。
type nodeRuntime struct{ host *lxHost }

func newNodeRuntime() *nodeRuntime { return &nodeRuntime{host: newLXHost()} }

func (n *nodeRuntime) Invoke(ctx context.Context, req lxInvokeRequest) (*lxHostResponse, error) {
	return n.host.Invoke(ctx, req)
}

func (n *nodeRuntime) List(ctx context.Context, scriptPath string) (*lxHostResponse, error) {
	return lxListOnce(ctx, scriptPath)
}

func (n *nodeRuntime) Status() (string, bool) { return n.host.Status() }

// Start 主动拉起宿主（页面上的「启动宿主」按钮）；失败的错因直接给人看。
func (n *nodeRuntime) Start(ctx context.Context) (string, error) {
	if err := n.Available(); err != nil {
		return "", err
	}
	if err := ctx.Err(); err != nil {
		return "", err
	}
	return n.host.ensure()
}

// Available 只做静态检查（node 可执行文件 + host.mjs 是否存在），不拉起进程。
func (n *nodeRuntime) Available() error {
	if _, err := lxNodePath(); err != nil {
		return fmt.Errorf("lx runtime unavailable: %w", err)
	}
	if _, err := lxHostScriptPath(); err != nil {
		return fmt.Errorf("lx runtime unavailable: %w", err)
	}
	return nil
}

func (n *nodeRuntime) Close() error {
	n.host.Stop()
	return nil
}

// ---- 进程/路径解析 ----

// lxNodePath node 解析顺序：SY_NODE → PATH 里的 node → PATH 里的 nodejs
// （Debian 系有的发行版叫 nodejs）→ 平台兜底（仅 Windows 桌面端有）。
func lxNodePath() (string, error) {
	if v := strings.TrimSpace(os.Getenv("SY_NODE")); v != "" {
		if _, err := os.Stat(v); err == nil {
			return v, nil
		}
		if p, err := exec.LookPath(v); err == nil {
			return p, nil
		}
		return "", fmt.Errorf("SY_NODE 指向的 node 不可用: %s", v)
	}
	for _, name := range []string{"node", "nodejs"} {
		if p, err := exec.LookPath(name); err == nil {
			return p, nil
		}
	}
	for _, p := range lxNodeFallbackPaths() {
		if st, err := os.Stat(p); err == nil && !st.IsDir() {
			return p, nil
		}
	}
	return "", errors.New("node not found（安装 node，或设置 SY_NODE 指向可执行文件；Docker 里也可换用内置运行时）")
}

// lxCommand node 是 .cmd/.bat 时要经 cmd.exe /c 才能执行（CreateProcess 不认批处理）。
func lxCommand(node string, args ...string) *exec.Cmd {
	switch strings.ToLower(filepath.Ext(node)) {
	case ".cmd", ".bat":
		return exec.Command("cmd.exe", append([]string{"/c", node}, args...)...)
	}
	return exec.Command(node, args...)
}

// lxCommandContext 同 lxCommand，但带 ctx（一次性校验用）。
func lxCommandContext(ctx context.Context, node string, args ...string) *exec.Cmd {
	switch strings.ToLower(filepath.Ext(node)) {
	case ".cmd", ".bat":
		return exec.CommandContext(ctx, "cmd.exe", append([]string{"/c", node}, args...)...)
	}
	return exec.CommandContext(ctx, node, args...)
}

// ─────────────────────────────────────────── 脚本沙箱（Node 权限模型）
//
// Node 的 vm 不是安全边界（官方文档明说）：脚本拿到宿主传进去的任何一个函数，
// 就能顺着 fn.constructor 拿到宿主的 Function，进而拿到 process / require，
// 等于任意代码执行。所以真正的边界放在进程层：给宿主进程加 --permission，
// 只放行「读 host.mjs 与脚本文件」，其余 fs / child_process / worker_threads
// 一律 ERR_ACCESS_DENIED。vm 内的 codeGeneration 关掉是第二层（见 host.mjs）。

var (
	lxAllowMu   sync.RWMutex
	lxAllowDirs []string

	lxPermOnce sync.Once
	lxPermFlag string
)

// lxRegisterReadDir 登记脚本沙箱允许读取的目录（幂等，重复登记会被忽略）。
func lxRegisterReadDir(dirs ...string) {
	lxAllowMu.Lock()
	defer lxAllowMu.Unlock()
	for _, d := range dirs {
		d = strings.TrimSpace(d)
		if d == "" {
			continue
		}
		dup := false
		for _, x := range lxAllowDirs {
			if x == d {
				dup = true
				break
			}
		}
		if !dup {
			lxAllowDirs = append(lxAllowDirs, d)
		}
	}
}

func lxReadDirs() []string {
	lxAllowMu.RLock()
	defer lxAllowMu.RUnlock()
	return append([]string(nil), lxAllowDirs...)
}

// lxPermissionFlag 探测这个 node 到底认哪个权限开关，返回要加的参数（空 = 不支持）。
//
// 不能只看版本号：Node 20/22 认的是 --experimental-permission，--permission 是 Node 23
// 才有的名字。容器里是 Alpine 的 node 20.15.1，按「>=20 就加 --permission」会直接
// 报 `bad option: --permission`，宿主进程一起退，自定义源全线取链失败。
// 所以两个候选各试一次（`-e 0` 立刻退出），记住认的那个。
func lxPermissionFlag(node string) string {
	lxPermOnce.Do(func() {
		ctx, cancel := context.WithTimeout(context.Background(), 8*time.Second)
		defer cancel()
		cmd := lxCommandContext(ctx, node, "-v")
		lxApplyHidden(cmd)
		out, err := cmd.Output()
		if err != nil {
			logf("[lx] 读不到 node 版本（%v）：自定义源脚本只有 vm 隔离", err)
			return
		}
		ver := strings.TrimSpace(string(out))
		// 形如 v18.20.4；解析不出来就当不支持，保守降级
		body := strings.TrimPrefix(ver, "v")
		major, convErr := strconv.Atoi(strings.SplitN(body, ".", 2)[0])
		if convErr != nil {
			logf("[lx] 认不出 node 版本 %q：自定义源脚本只有 vm 隔离", ver)
			return
		}
		if major < 20 {
			logf("[lx] node %s 低于 20：自定义源脚本只有 vm 隔离（功能不受影响，升级 node 可加进程级沙箱）", ver)
			return
		}
		// 顺序有意义：先试新名字，认不出再试实验名。
		for _, flag := range []string{"--permission", "--experimental-permission"} {
			probe := lxCommandContext(ctx, node, flag, "-e", "0")
			lxApplyHidden(probe)
			if err := probe.Run(); err == nil {
				lxPermFlag = flag
				logf("[lx] node %s 进程级沙箱可用（%s）", ver, flag)
				return
			}
		}
		logf("[lx] node %s 不支持权限开关：自定义源脚本只有 vm 隔离", ver)
	})
	return lxPermFlag
}

// lxSandboxArgs 生成宿主进程的沙箱参数；extra 是本次额外要放行读取的目录。
func lxSandboxArgs(node, hostScript string, extra ...string) []string {
	flag := lxPermissionFlag(node)
	if flag == "" {
		return nil
	}
	args := []string{flag, "--allow-fs-read=" + filepath.Dir(hostScript)}
	seen := map[string]bool{}
	for _, d := range append(lxReadDirs(), extra...) {
		if d == "" || seen[d] {
			continue
		}
		seen[d] = true
		args = append(args, "--allow-fs-read="+d)
	}
	return args
}

// lxHostDiag 用一句人话说明「为什么现在没在跑」：缺 node、缺 host.mjs，
// 或者只是还没轮到它（宿主懒启动，第一次取链时才拉起）。
// lxHostReason 按当前状态给一句话，running 时不要再说「按需启动」，
// 否则用户点了启动、状态回到页面上还是「没在跑」的味道。
func lxHostReason(running bool) string {
	if running {
		return "自定义源宿主正在运行，取链会优先走脚本"
	}
	return lxHostDiag()
}

func lxHostDiag() string {
	if _, err := lxNodePath(); err != nil {
		return "找不到 node：装 node 或设 SY_NODE 指向它"
	}
	if _, err := lxHostScriptPath(); err != nil {
		return "找不到 lxhost/host.mjs：用 SY_LX_HOST 指定，或把 lxhost 目录放在程序旁边"
	}
	return "宿主按需启动：第一次取链时自动拉起，平常不常驻"
}

// lxHostScriptPath 找 lxhost/host.mjs：SY_LX_HOST → 可执行文件旁 → 工作目录。
func lxHostScriptPath() (string, error) {
	var tried []string
	pick := func(p string) (string, bool) {
		if p == "" {
			return "", false
		}
		tried = append(tried, p)
		if st, err := os.Stat(p); err == nil && !st.IsDir() {
			return p, true
		}
		return "", false
	}
	if p, ok := pick(strings.TrimSpace(os.Getenv("SY_LX_HOST"))); ok {
		return p, nil
	}
	if exe, err := os.Executable(); err == nil {
		if p, ok := pick(filepath.Join(filepath.Dir(exe), "lxhost", "host.mjs")); ok {
			return p, nil
		}
	}
	if wd, err := os.Getwd(); err == nil {
		if p, ok := pick(filepath.Join(wd, "lxhost", "host.mjs")); ok {
			return p, nil
		}
	}
	return "", fmt.Errorf("找不到 lxhost/host.mjs（试过：%s）", strings.Join(tried, "；"))
}

// lxListOnce 一次性子进程跑 --list：上传校验专用，脚本有问题时错误最干净。
func lxListOnce(ctx context.Context, scriptPath string, extraReadDirs ...string) (*lxHostResponse, error) {
	node, err := lxNodePath()
	if err != nil {
		return nil, err
	}
	hostScript, err := lxHostScriptPath()
	if err != nil {
		return nil, err
	}
	// 校验用的临时脚本放在 TmpDir，这里连它的目录一起放行。
	dirs := append([]string{filepath.Dir(scriptPath)}, extraReadDirs...)
	args := append(lxSandboxArgs(node, hostScript, dirs...), hostScript, "--script", scriptPath, "--list")
	cmd := lxCommandContext(ctx, node, args...)
	// WaitDelay：node 被 ctx 杀掉后，它派生的子进程/句柄可能还占着 stdout 管道，
	// cmd.Output() 会一直等管道关闭——表现就是「导入一个混淆脚本，请求永远不返回」。
	// 给一个兜底等待窗口，超时就强制收尾并返回 ctx 的错误。
	cmd.WaitDelay = 5 * time.Second
	lxApplyHidden(cmd)
	var stderr bytes.Buffer
	cmd.Stderr = &stderr
	out, runErr := cmd.Output()
	if ctx.Err() != nil {
		return nil, ctx.Err()
	}
	line := lxLastJSONLine(out)
	var resp lxHostResponse
	if line == "" || json.Unmarshal([]byte(line), &resp) != nil {
		msg := strings.TrimSpace(stderr.String())
		if msg == "" && runErr != nil {
			msg = runErr.Error()
		}
		return nil, fmt.Errorf("宿主没有输出校验结果: %s", lxSnippet([]byte(msg)))
	}
	return &resp, nil
}

// lxWaitReady 读 stdout 直到拿到第一条合法 JSON（--serve 的 ready 行）。
func lxWaitReady(reader io.Reader) (*lxHostResponse, error) {
	type readyRes struct {
		resp *lxHostResponse
		err  error
	}
	ch := make(chan readyRes, 1)
	go func() {
		// panic 也必须送一个结果，否则调用方只能干等 12s 超时。
		defer func() {
			if r := recover(); r != nil {
				logPanic("lx-ready", r)
				ch <- readyRes{err: errors.New("自定义源宿主启动时异常")}
			}
		}()
		sc := bufio.NewScanner(reader)
		sc.Buffer(make([]byte, 64*1024), 1<<20)
		for sc.Scan() {
			line := strings.TrimSpace(sc.Text())
			if line == "" {
				continue
			}
			if !strings.HasPrefix(line, "{") {
				logf("[lx] 宿主 stdout: %s", lxSnippet([]byte(line)))
				continue
			}
			var resp lxHostResponse
			if err := json.Unmarshal([]byte(line), &resp); err == nil {
				ch <- readyRes{resp: &resp}
				return
			}
			logf("[lx] 宿主 stdout 不是 JSON: %s", lxSnippet([]byte(line)))
		}
		ch <- readyRes{err: errors.New("自定义源宿主未输出就绪信息（进程可能已退出）")}
	}()
	select {
	case r := <-ch:
		return r.resp, r.err
	case <-time.After(12 * time.Second):
		return nil, errors.New("自定义源宿主 12s 内未就绪")
	}
}

// lxPumpLog 把宿主 stderr 转进服务日志（脚本 console 也走这里）。
func lxPumpLog(r io.Reader) {
	sc := bufio.NewScanner(r)
	sc.Buffer(make([]byte, 64*1024), 1<<20)
	for sc.Scan() {
		line := strings.TrimSpace(sc.Text())
		if line != "" {
			logf("[lxhost] %s", line)
		}
	}
}

// lxLastJSONLine 从后往前找第一条能解析的 JSON 行（CLI 失败时 stdout 仍有一行 JSON）。
func lxLastJSONLine(out []byte) string {
	lines := strings.Split(strings.TrimSpace(string(out)), "\n")
	for i := len(lines) - 1; i >= 0; i-- {
		line := strings.TrimSpace(lines[i])
		if line == "" || !strings.HasPrefix(line, "{") {
			continue
		}
		if json.Valid([]byte(line)) {
			return line
		}
	}
	return ""
}

// lxSnippet 截断日志/错误里的长文本。
func lxSnippet(b []byte) string {
	s := strings.TrimSpace(string(b))
	if len(s) > 500 {
		s = s[:500] + "…"
	}
	if s == "" {
		return "(空)"
	}
	return s
}

func lxFallback(s, def string) string {
	if strings.TrimSpace(s) == "" {
		return def
	}
	return s
}

// ---- merged from lx_fetch.go ----

// 洛雪自定义源支持「粘贴 .js 直链」导入：
// 发布页给的是 raw.githubusercontent.com 之类的地址，用户直接粘进来当成脚本体
// 交给 Node 会在 init 阶段报 "Unexpected end of input"，所以这里先替用户下载。

const (
	lxScriptMaxBytes = 4 << 20
	lxFetchTimeout   = 12 * time.Second
)

// lxScriptURL 判断粘贴内容是不是一个 http(s) 地址；是则返回规范化 URL。
func lxScriptURL(s string) (string, bool) {
	s = strings.TrimSpace(s)
	// 多行的一定是脚本本体，不是地址
	if s == "" || strings.ContainsAny(s, "\n\r") {
		return "", false
	}
	if len(s) > 2048 {
		return "", false
	}
	low := strings.ToLower(s)
	if !strings.HasPrefix(low, "http://") && !strings.HasPrefix(low, "https://") {
		return "", false
	}
	u, err := url.Parse(s)
	if err != nil || u.Host == "" {
		return "", false
	}
	return u.String(), true
}

// lxScriptMirrors 给 raw.githubusercontent.com 的地址补上国内可达的镜像。
// 本机/很多 NAS 直连 raw 会超时（实测 20s 无响应），而 jsdelivr 与 ghproxy 能拿到同一份文件。
func lxScriptMirrors(raw string) []string {
	u, err := url.Parse(raw)
	if err != nil {
		return nil
	}
	if !strings.EqualFold(u.Host, "raw.githubusercontent.com") {
		return nil
	}
	// /<owner>/<repo>/<branch>/<path...>
	parts := strings.SplitN(strings.TrimPrefix(u.Path, "/"), "/", 4)
	if len(parts) < 4 {
		return nil
	}
	owner, repo, branch, rest := parts[0], parts[1], parts[2], parts[3]
	return []string{
		fmt.Sprintf("https://cdn.jsdelivr.net/gh/%s/%s@%s/%s", owner, repo, branch, rest),
		"https://ghproxy.net/" + raw,
	}
}

// fetchLXScript 下载脚本文本，限制大小与超时。
// raw.githubusercontent.com 在国内经常整段超时（实测 20s 无响应），所以有镜像时先走镜像，
// 直连放最后兜底——否则一次导入要白等二十秒。
func fetchLXScript(ctx context.Context, raw string) (string, error) {
	cands := append(lxScriptMirrors(raw), raw)
	var firstErr error
	for _, u := range cands {
		body, err := fetchLXScriptOnce(ctx, u)
		if err == nil {
			return body, nil
		}
		if firstErr == nil {
			firstErr = err
		}
	}
	return "", firstErr
}

func fetchLXScriptOnce(ctx context.Context, raw string) (string, error) {
	return fetchLXScriptBody(ctx, raw)
}

// lxMirrorURL 把「已死的免费中转域名」改写到同家族的活镜像。
//
// 社区脚本（海棠系）把地址写死成 http://yinyue.haitangw.net/<src>/<xxx>.php；
// 该域名早已 Cloudflare 521。同一家族的 https://musicapi.haitangw.net/music/<src>.php
// 仍在提供服务（wy/kw 实测可用，kg/qq/mg 已废）。这里只做「域名 + 路径前缀」替换，
// 查询参数原样保留，并在调用方过一次可达性门禁——探不通就当没改写。
func lxMirrorURL(link string) string {
	u, err := url.Parse(strings.TrimSpace(link))
	if err != nil || u.Host == "" {
		return ""
	}
	host := strings.ToLower(u.Hostname())
	switch host {
	case "yinyue.haitangw.net", "music.haitangw.cc", "175.27.166.236":
	default:
		return ""
	}
	seg := strings.Split(strings.Trim(strings.ToLower(u.Path), "/"), "/")
	if len(seg) == 0 {
		return ""
	}
	var src string
	switch {
	case strings.HasPrefix(seg[0], "wy"):
		src = "wy"
	case strings.HasPrefix(seg[0], "kw"):
		src = "kw"
	case strings.HasPrefix(seg[0], "kg"):
		src = "kg"
	case strings.HasPrefix(seg[0], "qq"):
		src = "qq"
	case strings.HasPrefix(seg[0], "mg"):
		src = "mg"
	default:
		return ""
	}
	q := u.Query()
	if q.Get("type") == "" {
		q.Set("type", "mp3")
	}
	m := url.URL{Scheme: "https", Host: "musicapi.haitangw.net", Path: "/music/" + src + ".php", RawQuery: q.Encode()}
	return m.String()
}

// lxLinkReachable 用 1 字节 Range 探一下自定义源给的直链：脚本能换出地址不代表
// 地址真能播（常被防盗链/地域限制掐掉，表现为 403/521/空响应）。探不通就让调用方
// 回落到内置源，而不是把一个死链丢给播放器。
func (a *API) lxLinkReachable(ctx context.Context, link string) error {
	link = strings.TrimSpace(link)
	if link == "" {
		return fmt.Errorf("直链为空")
	}
	ctx, cancel := context.WithTimeout(ctx, 8*time.Second)
	defer cancel()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, link, nil)
	if err != nil {
		return err
	}
	req.Header.Set("Range", "bytes=0-0")
	req.Header.Set("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36")
	// 部分源站(酷我/酷狗/咪咕的 CDN)校验 Referer：探针不带 Referer 会被 403，
	// 于是「直链其实能播」被误判成死链，整条洛雪链路就被跳过了。这里按域名补上，
	// 与实际播放(handleOnlinePreview 的直连分支)保持一致。
	if u, perr := url.Parse(link); perr == nil {
		if ref := goPlayReferer(strings.ToLower(u.Hostname())); ref != "" {
			req.Header.Set("Referer", ref)
		}
	}
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	io.Copy(io.Discard, io.LimitReader(resp.Body, 4096))
	switch resp.StatusCode {
	case http.StatusOK, http.StatusPartialContent:
		// 200 也不代表能播：中转镜像对会员曲会回「200 + JSON 错误体」
		// （{"code":"200000","info":"暂不提供试听地址"}），把这种当成功，
		// 播放器拿到的就是一串 JSON。判死，让调用方换脚本/换源。
		if !looksLikeAudioType(resp.Header.Get("Content-Type")) {
			return fmt.Errorf("直链返回的不是音频（%s）", resp.Header.Get("Content-Type"))
		}
		return nil
	}
	return fmt.Errorf("直链返回 HTTP %d", resp.StatusCode)
}

// lxLinkPlayable 在「能连上」之上再判一次「是不是整首」。
//
// 中转镜像对会员曲会给 200 + 低码率片段（实测 481115 字节 / 231 秒 ≈ 16kbps，
// 也就是 30 秒试听拼出来的整段静音），这种地址能播、也能被当成「成功」记进战绩，
// 结果就是用户点了播放只听到一小段，而按成功率排序时它反而排到最前面。
// duration 来自播放请求（歌曲时长，秒）；拿不到长度时不做判断，避免误杀。
func (a *API) lxLinkPlayable(ctx context.Context, link string, duration int) error {
	if err := a.lxLinkReachable(ctx, link); err != nil {
		return err
	}
	if duration <= 0 {
		return nil
	}
	if kbps := lxLinkBitrateKbps(ctx, link, duration); kbps > 0 && kbps < lxPreviewFloorKbps {
		return fmt.Errorf("直链只有 %.0fkbps，多半是试听片段（整首 %d 秒）", kbps, duration)
	}
	return nil
}

// lxPreviewBitrateFloor 是「试听片段」与「正常音乐」之间最保守的分界（kbps）。
// 主流源最低也给 128k，64k 不会误杀；而中转镜像的 16k 片段一定低于它。
// SY_PREVIEW_MIN_KBPS 可以把这条线挪开：有些版权曲只剩低码率试听，
// 想「能听就行」的人把它设成 0 就不再拦；默认 64 保持原判据。
var lxPreviewFloorKbps = func() float64 {
	if v := envStr("SY_PREVIEW_MIN_KBPS", ""); v != "" {
		if f, err := strconv.ParseFloat(v, 64); err == nil && f >= 0 {
			return f
		}
	}
	return 64
}()

// lxLinkBitrateKbps 用一次 1 字节的 Range 探测拿总长度，按 duration 折算码率。
// 拿不到长度（没有 Content-Range/Content-Length）就返回 0，表示「判断不了」。
func lxLinkBitrateKbps(ctx context.Context, link string, duration int) float64 {
	if duration <= 0 {
		return 0
	}
	ctx, cancel := context.WithTimeout(ctx, 6*time.Second)
	defer cancel()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, link, nil)
	if err != nil {
		return 0
	}
	req.Header.Set("Range", "bytes=0-0")
	req.Header.Set("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		return 0
	}
	defer resp.Body.Close()
	io.Copy(io.Discard, io.LimitReader(resp.Body, 1024))
	total := lxContentTotal(resp)
	if total <= 0 {
		return 0
	}
	return float64(total) * 8 / float64(duration) / 1000
}

// lxContentTotal 取资源总字节数：优先 Content-Range 的 total，其次 Content-Length。
func lxContentTotal(resp *http.Response) int64 {
	if cr := resp.Header.Get("Content-Range"); cr != "" {
		if i := strings.LastIndex(cr, "/"); i >= 0 {
			if n, err := strconv.ParseInt(strings.TrimSpace(cr[i+1:]), 10, 64); err == nil && n > 0 {
				return n
			}
		}
	}
	if n, err := strconv.ParseInt(strings.TrimSpace(resp.Header.Get("Content-Length")), 10, 64); err == nil && n > 0 {
		return n
	}
	return 0
}

func fetchLXScriptBody(ctx context.Context, raw string) (string, error) {
	ctx, cancel := context.WithTimeout(ctx, lxFetchTimeout)
	defer cancel()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, raw, nil)
	if err != nil {
		return "", err
	}
	req.Header.Set("User-Agent", "tingyu/"+appVersion)
	req.Header.Set("Accept", "text/javascript, application/javascript, text/plain, */*")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		return "", err
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return "", fmt.Errorf("HTTP %d", resp.StatusCode)
	}
	b, err := io.ReadAll(io.LimitReader(resp.Body, lxScriptMaxBytes+1))
	if err != nil {
		return "", err
	}
	if len(b) > lxScriptMaxBytes {
		return "", fmt.Errorf("脚本超过 %d MB", lxScriptMaxBytes>>20)
	}
	body := strings.TrimSpace(string(b))
	if body == "" {
		return "", fmt.Errorf("下载到的内容是空的")
	}
	// GitHub raw 有时返回 HTML 登录页/404 页，直接给 Node 只会得到更难懂的报错。
	if strings.HasPrefix(strings.ToLower(body), "<!doctype html") || strings.HasPrefix(strings.ToLower(body), "<html") {
		return "", fmt.Errorf("拿到的是网页而不是脚本，检查地址是否指向 .js 文件")
	}
	return body, nil
}

// ---- merged from lx_store.go ----

// 洛雪音乐（LX Music）自定义源脚本仓库。
//
// 落盘布局（<data> 就是 -data 指定的数据目录）：
//
//	<data>/lx/scripts/<id>.js   脚本原文
//	<data>/lx/index.json        元数据 + 启用状态
//
// 这一层只负责「存脚本」和「哪个源启用了哪个脚本」，执行全部交给 lxhost。
// 同一个 source 允许同时启用多个脚本，按 Rank 从小到大依次尝试取链：
// 新启用的脚本排在已有的后面（用户口径：「新添加的默认在旧的下面」）。

// lxSourceKeys 洛雪自定义源允许声明的源 key，顺序也是前端展示顺序。
var lxSourceKeys = []string{"kw", "kg", "tx", "wy", "mg"}

// lxValidSourceKey 判断 source 是否是洛雪规范里的合法 key。
func lxValidSourceKey(k string) bool {
	for _, s := range lxSourceKeys {
		if s == k {
			return true
		}
	}
	return false
}

// lxSourceDecl 脚本对某个源声明的能力（来自 lx.send(inited, {sources})）。
type lxSourceDecl struct {
	Name     string   `json:"name,omitempty"`
	Actions  []string `json:"actions"`
	Qualitys []string `json:"qualitys"`
}

// lxScriptEntry index.json 里的一条脚本记录。
type lxScriptEntry struct {
	ID          string                  `json:"id"`
	Name        string                  `json:"name"`
	Version     string                  `json:"version,omitempty"`
	Author      string                  `json:"author,omitempty"`
	Description string                  `json:"description,omitempty"`
	Homepage    string                  `json:"homepage,omitempty"`
	Sources     map[string]lxSourceDecl `json:"sources"`
	Enabled     map[string]bool         `json:"enabled"`
	// Rank 是「同一 source 内的取链优先级」，1 最先尝试。0 表示从未排过序。
	Rank map[string]int `json:"rank,omitempty"`
	// Stats 是按源累计的取链成败次数。取链顺序先看成功率、再看 Rank：
	// 排在前面的脚本要真能换到可播的直链才有意义，手动排序只作为同分时的次序。
	Stats   map[string]lxStat `json:"stats,omitempty"`
	AddedAt int64             `json:"addedAt"`
	Mtime   int64             `json:"mtime"`
	Size    int64             `json:"size"`
}

// lxStat 是一条脚本在某个源上的取链战绩：OK 成功、Fail 失败。
type lxStat struct {
	OK   int   `json:"ok"`
	Fail int   `json:"fail"`
	At   int64 `json:"at,omitempty"` // 最后一次出结果的时刻（秒），用来给「连挂」脚本设冷却
}

// 一个脚本在该源上「一次都没成功、且已经挂了这么多次」就当成死的：
// 波里带上它只是白吃预算（实测 15 个脚本里有 6 个域名已废弃/接口已下线）。
// 冷却期过后再试一次，上游修好了能自己回来；用户手动拖动排序会清空战绩，也就立刻恢复。
const (
	lxDeadStreak   = 20
	lxDeadCooldown = 6 * time.Hour
)

// lxScriptDeadRecent 判断脚本在该源上是否处于「连挂冷却期」。
func lxScriptDeadRecent(e lxScriptEntry, src string) bool {
	st := e.Stats[src]
	if st.OK > 0 || st.Fail < lxDeadStreak || st.At == 0 {
		return false
	}
	return time.Since(time.Unix(st.At, 0)) < lxDeadCooldown
}

// lxRate 返回平滑后的成功率（拉普拉斯平滑）。
//
// 直接用 OK/(OK+Fail) 会让「试过一次成功」的脚本拿到 100%，压过「试过 80 次成功 76 次」
// 的老脚本；加一平滑后前者 2/3、后者 77/82，样本越多越可信，这正是想要的次序。
// 一次都没试过的新脚本落在 0.5：排在已验证可用的后面、已验证失败的（如 0/4→0.17）前面。
func lxRate(st lxStat) float64 {
	return float64(st.OK+1) / float64(st.OK+st.Fail+2)
}

type lxIndex struct {
	Scripts []*lxScriptEntry `json:"scripts"`
}

// errLXNotFound 脚本不存在（HTTP 层翻成 404）。
var errLXNotFound = errors.New("自定义源脚本不存在")

// LXStore 脚本仓库，并发安全。
type LXStore struct {
	mu    sync.Mutex
	dir   string
	index lxIndex
}

// OpenLXStore 打开（必要时初始化）<data>/lx 目录。
func OpenLXStore(dir string) (*LXStore, error) {
	s := &LXStore{dir: dir}
	if err := os.MkdirAll(filepath.Join(dir, "scripts"), 0o755); err != nil {
		return nil, err
	}
	// 脚本沙箱（--permission）只放行这两个目录：脚本原文 + 校验临时文件。
	lxRegisterReadDir(s.scriptsDir(), s.TmpDir())
	b, err := os.ReadFile(s.indexPath())
	if err == nil && len(b) > 0 {
		if uerr := json.Unmarshal(b, &s.index); uerr != nil {
			return nil, fmt.Errorf("lx/index.json 解析失败: %w", uerr)
		}
	} else if err != nil && !os.IsNotExist(err) {
		return nil, err
	}
	for _, e := range s.index.Scripts {
		if e != nil {
			s.normalize(e)
		}
	}
	return s, nil
}

func (s *LXStore) Dir() string        { return s.dir }
func (s *LXStore) indexPath() string  { return filepath.Join(s.dir, "index.json") }
func (s *LXStore) scriptsDir() string { return filepath.Join(s.dir, "scripts") }
func (s *LXStore) TmpDir() string     { return filepath.Join(s.dir, "tmp") }

// ScriptPath 返回某条脚本的原文路径（id 只由随机 hex 组成，不会越界）。
func (s *LXStore) ScriptPath(id string) string {
	return filepath.Join(s.scriptsDir(), id+".js")
}

// normalize 补齐 enabled/sources，并把 enabled 里的非法 key 清掉。
func (s *LXStore) normalize(e *lxScriptEntry) {
	if e.Sources == nil {
		e.Sources = map[string]lxSourceDecl{}
	}
	en := make(map[string]bool, len(lxSourceKeys))
	rk := make(map[string]int, len(lxSourceKeys))
	stt := make(map[string]lxStat, len(lxSourceKeys))
	for _, k := range lxSourceKeys {
		en[k] = e.Enabled[k]
		rk[k] = e.Rank[k]
		stt[k] = e.Stats[k]
	}
	e.Enabled = en
	e.Rank = rk
	e.Stats = stt
}

// cloneEntry 深拷贝：调用方拿到的副本不能和仓库里的 map 共享。
func cloneEntry(e *lxScriptEntry) lxScriptEntry {
	out := *e
	out.Sources = make(map[string]lxSourceDecl, len(e.Sources))
	for k, v := range e.Sources {
		cp := v
		cp.Actions = append([]string(nil), v.Actions...)
		cp.Qualitys = append([]string(nil), v.Qualitys...)
		out.Sources[k] = cp
	}
	out.Enabled = make(map[string]bool, len(e.Enabled))
	for k, v := range e.Enabled {
		out.Enabled[k] = v
	}
	out.Rank = make(map[string]int, len(e.Rank))
	for k, v := range e.Rank {
		out.Rank[k] = v
	}
	return out
}

// List 返回全部脚本（按加入时间倒序），并顺手刷新 mtime/size。
func (s *LXStore) List() []lxScriptEntry {
	s.mu.Lock()
	defer s.mu.Unlock()
	out := make([]lxScriptEntry, 0, len(s.index.Scripts))
	for _, e := range s.index.Scripts {
		s.touchLocked(e)
		out = append(out, cloneEntry(e))
	}
	sort.SliceStable(out, func(i, j int) bool {
		if out[i].AddedAt == out[j].AddedAt {
			return out[i].ID < out[j].ID
		}
		return out[i].AddedAt > out[j].AddedAt
	})
	return out
}

// Get 取单条脚本。
func (s *LXStore) Get(id string) (lxScriptEntry, bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if e := s.findLocked(id); e != nil {
		return cloneEntry(e), true
	}
	return lxScriptEntry{}, false
}

func (s *LXStore) findLocked(id string) *lxScriptEntry {
	id = strings.TrimSpace(id)
	if id == "" {
		return nil
	}
	for _, e := range s.index.Scripts {
		if e.ID == id {
			return e
		}
	}
	return nil
}

// touchLocked 让 mtime/size 与磁盘一致（宿主缓存键就是路径 + mtime + size）。
func (s *LXStore) touchLocked(e *lxScriptEntry) {
	if st, err := os.Stat(s.ScriptPath(e.ID)); err == nil {
		e.Mtime = st.ModTime().UnixMilli()
		e.Size = st.Size()
	}
}

// Add 落盘一条新脚本。sources 来自宿主 --list 的校验结果。
func (s *LXStore) Add(name string, content []byte, meta lxScriptMeta, sources map[string]lxSourceDecl) (lxScriptEntry, error) {
	if len(content) == 0 {
		return lxScriptEntry{}, errors.New("脚本内容为空")
	}
	s.mu.Lock()
	defer s.mu.Unlock()

	id := s.newIDLocked()
	path := s.ScriptPath(id)
	if err := lxWriteFileAtomic(path, content); err != nil {
		return lxScriptEntry{}, err
	}
	st, err := os.Stat(path)
	if err != nil {
		os.Remove(path)
		return lxScriptEntry{}, err
	}
	if strings.TrimSpace(name) == "" {
		name = strings.TrimSpace(meta.Name)
	}
	if name == "" {
		name = id
	}
	e := &lxScriptEntry{
		ID:          id,
		Name:        name,
		Version:     meta.Version,
		Author:      meta.Author,
		Description: meta.Description,
		Homepage:    meta.Homepage,
		Sources:     map[string]lxSourceDecl{},
		AddedAt:     time.Now().Unix(),
		Mtime:       st.ModTime().UnixMilli(),
		Size:        st.Size(),
	}
	for k, v := range sources {
		if lxValidSourceKey(k) {
			e.Sources[k] = v
		}
	}
	s.normalize(e)
	s.index.Scripts = append(s.index.Scripts, e)
	if err := s.saveLocked(); err != nil {
		s.index.Scripts = s.index.Scripts[:len(s.index.Scripts)-1]
		os.Remove(path)
		return lxScriptEntry{}, err
	}
	return cloneEntry(e), nil
}

// Delete 删除脚本与原文；它启用的源随之失效。
func (s *LXStore) Delete(id string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	e := s.findLocked(id)
	if e == nil {
		return errLXNotFound
	}
	idx := -1
	for i, cur := range s.index.Scripts {
		if cur.ID == e.ID {
			idx = i
			break
		}
	}
	s.index.Scripts = append(s.index.Scripts[:idx], s.index.Scripts[idx+1:]...)
	if err := s.saveLocked(); err != nil {
		// 回滚内存，保持与磁盘一致
		s.index.Scripts = append(s.index.Scripts, nil)
		copy(s.index.Scripts[idx+1:], s.index.Scripts[idx:])
		s.index.Scripts[idx] = e
		return err
	}
	os.Remove(s.ScriptPath(e.ID))
	return nil
}

// SetEnabled 更新某条脚本对某个源的启用状态。
//
// 同一个源可以同时启用多个脚本（先试排在前面的，失败再试下一个）。新启用的
// 脚本排到队尾：用户明确要求「新添加的默认在旧的下面」，不要抢老脚本的位置。
func (s *LXStore) SetEnabled(id, source string, enabled bool) (lxScriptEntry, error) {
	if !lxValidSourceKey(source) {
		return lxScriptEntry{}, fmt.Errorf("不支持的源 %q（只支持 %s）", source, strings.Join(lxSourceKeys, "/"))
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	e := s.findLocked(id)
	if e == nil {
		return lxScriptEntry{}, errLXNotFound
	}
	prev := e.Enabled[source]
	prevRank := e.Rank[source]
	e.Enabled[source] = enabled
	if enabled && e.Rank[source] <= 0 {
		e.Rank[source] = s.nextRankLocked(source, e.ID)
	}
	s.touchLocked(e)
	if err := s.saveLocked(); err != nil {
		e.Enabled[source] = prev
		e.Rank[source] = prevRank
		return lxScriptEntry{}, err
	}
	return cloneEntry(e), nil
}

// nextRankLocked 取该源当前最大 rank + 1（排队尾）。
func (s *LXStore) nextRankLocked(source, exceptID string) int {
	max := 0
	for _, o := range s.index.Scripts {
		if o.ID == exceptID || !o.Enabled[source] {
			continue
		}
		if r := o.Rank[source]; r > max {
			max = r
		}
	}
	return max + 1
}

// EnabledList 返回对 source 启用的全部脚本，按 rank 升序（同 rank 按加入时间）。
// 脚本文件被手工删掉时跳过，避免取链时反复报「脚本不存在」。
func (s *LXStore) EnabledList(source string) []lxScriptEntry {
	if !lxValidSourceKey(source) {
		return nil
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	out := make([]lxScriptEntry, 0, len(s.index.Scripts))
	for _, e := range s.index.Scripts {
		if !e.Enabled[source] {
			continue
		}
		if _, err := os.Stat(s.ScriptPath(e.ID)); err != nil {
			continue
		}
		out = append(out, cloneEntry(e))
	}
	sort.SliceStable(out, func(i, j int) bool {
		return lxBefore(out[i], out[j], source)
	})
	return out
}

// SetOrder 重排某个源的取链顺序，ids 必须都是已启用该源的脚本（未列出的排到末尾）。
func (s *LXStore) SetOrder(source string, ids []string) ([]lxScriptEntry, error) {
	if !lxValidSourceKey(source) {
		return nil, fmt.Errorf("不支持的源 %q（只支持 %s）", source, strings.Join(lxSourceKeys, "/"))
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	rank := 1
	seen := map[string]bool{}
	for _, id := range ids {
		e := s.findLocked(id)
		if e == nil {
			return nil, fmt.Errorf("脚本 %s 不存在", id)
		}
		if !e.Enabled[source] {
			return nil, fmt.Errorf("脚本 %s 没有启用 %s", e.Name, source)
		}
		if seen[e.ID] {
			continue
		}
		seen[e.ID] = true
		e.Rank[source] = rank
		rank++
	}
	// 没列到的（前端漏传）保持可用，排在最后
	for _, e := range s.index.Scripts {
		if e.Enabled[source] && !seen[e.ID] {
			e.Rank[source] = rank
			rank++
		}
	}
	// 手动拖动 = 用户明确表态「就按这个顺序」，此时清掉该源的战绩：
	// 否则成功率高的脚本会立刻把刚拖到下面的脚本顶回去，看着像拖动没生效。
	// 清空后新顺序立即生效，后续取链重新累计。
	for _, e := range s.index.Scripts {
		if e.Enabled[source] {
			e.Stats[source] = lxStat{}
		}
	}
	if err := s.saveLocked(); err != nil {
		return nil, err
	}
	return s.enabledListLocked(source), nil
}

// RecordResult 记一次取链成败（ok=true 成功）。用于成功率打分与自动重排。
//
// 只记脚本自身的原因（调用失败、没换到地址、直链不可播）；「没声明 musicUrl」
// 这类配置问题不算脚本战绩，不计入。
func (s *LXStore) RecordResult(id, source string, ok bool) {
	if !lxValidSourceKey(source) {
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	e := s.findLocked(id)
	if e == nil {
		return
	}
	if e.Stats == nil {
		e.Stats = map[string]lxStat{}
	}
	st := e.Stats[source]
	if ok {
		st.OK++
	} else {
		st.Fail++
	}
	st.At = time.Now().Unix()
	e.Stats[source] = st
	if err := s.saveLocked(); err != nil {
		logf("[lx] 保存取链战绩失败：%v", err)
	}
}

func (s *LXStore) enabledListLocked(source string) []lxScriptEntry {
	out := make([]lxScriptEntry, 0, len(s.index.Scripts))
	for _, e := range s.index.Scripts {
		if e.Enabled[source] {
			out = append(out, cloneEntry(e))
		}
	}
	sort.SliceStable(out, func(i, j int) bool {
		return lxBefore(out[i], out[j], source)
	})
	return out
}

// lxBefore 是取链顺序的唯一判据（两处排序共用，避免两套规则漂移）：
// 成功率高的先试，同分再按用户手动排的 Rank，最后按导入时间保证稳定。
func lxBefore(a, b lxScriptEntry, source string) bool {
	ra, rb := lxRate(a.Stats[source]), lxRate(b.Stats[source])
	if ra != rb {
		return ra > rb
	}
	ri, rj := a.Rank[source], b.Rank[source]
	if ri == 0 {
		ri = 1 << 20
	}
	if rj == 0 {
		rj = 1 << 20
	}
	if ri != rj {
		return ri < rj
	}
	return a.AddedAt < b.AddedAt
}

// EnabledFor 返回该源优先级最高的脚本（旧调用点的兼容入口）。
func (s *LXStore) EnabledFor(source string) (lxScriptEntry, string, bool) {
	list := s.EnabledList(source)
	if len(list) == 0 {
		return lxScriptEntry{}, "", false
	}
	return list[0], s.ScriptPath(list[0].ID), true
}

// newIDLocked 生成不与现有记录/文件冲突的 id（12 位 hex）。
func (s *LXStore) newIDLocked() string {
	for {
		id := randomHex(6)
		if s.findLocked(id) != nil {
			continue
		}
		if _, err := os.Stat(s.ScriptPath(id)); err == nil {
			continue
		}
		return id
	}
}

// saveLocked 写 index.json（临时文件 + rename，避免半截文件）。
func (s *LXStore) saveLocked() error {
	if s.index.Scripts == nil {
		s.index.Scripts = []*lxScriptEntry{}
	}
	b, err := json.MarshalIndent(&s.index, "", "  ")
	if err != nil {
		return err
	}
	return lxWriteFileAtomic(s.indexPath(), append(b, '\n'))
}

// lxWriteFileAtomic 同目录临时文件写完再改名。
func lxWriteFileAtomic(path string, data []byte) error {
	dir := filepath.Dir(path)
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return err
	}
	tmp, err := os.CreateTemp(dir, ".lx-*.tmp")
	if err != nil {
		return err
	}
	tmpName := tmp.Name()
	if _, err := tmp.Write(data); err != nil {
		tmp.Close()
		os.Remove(tmpName)
		return err
	}
	if err := tmp.Close(); err != nil {
		os.Remove(tmpName)
		return err
	}
	if err := os.Rename(tmpName, path); err != nil {
		os.Remove(tmpName)
		return err
	}
	return nil
}
