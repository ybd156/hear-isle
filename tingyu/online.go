package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"
	"tingyu/sources"
	"unicode"
)

// ---- merged from online.go ----

// importJob 记录"整单加入我的歌单"的后台进度：
// 逐首解析 → 下载 → 扫描入库 → 建歌单，全程可查询。
type importJob struct {
	ID          string   `json:"id"`
	Name        string   `json:"name"`
	Total       int      `json:"total"`
	Done        int      `json:"done"`
	Failed      int      `json:"failed"`
	FailedNames []string `json:"failedNames"`
	Running     bool     `json:"running"`
	PlaylistID  string   `json:"playlistId"`
	Error       string   `json:"error"`
	// Cover 是源歌单封面，导入完成后写进歌单，歌单卡片就有图了。
	Cover string `json:"cover,omitempty"`
}

var (
	importMu   sync.Mutex
	importJobs = map[string]*importJob{}
)

// onlineClient 是 musicdl sidecar 的瘦代理。
// 主服务不直接起 Python，也不把第三方解析逻辑塞进 Go。
// sidecar 挂了只影响「在线搜歌」，本地曲库照常可用。
type onlineClient struct {
	base  string
	token string
	// hc 只服务搜索/解析这类短请求：整次请求必须有时限，sidecar 挂死时能尽快放弃。
	hc *http.Client
	// dl 专管音频下载：client 的 Timeout 会把慢速长音频在 45s 处截断，改由 ctx + 分阶段超时兜底。
	dl *http.Client
}

func newOnlineClient(base, token string) *onlineClient {
	base = strings.TrimRight(strings.TrimSpace(base), "/")
	if base == "" {
		return nil
	}
	return &onlineClient{
		base:  base,
		token: token,
		hc:    &http.Client{Timeout: 20 * time.Second},
		dl:    downloadHTTP,
	}
}

// downloadHTTP 全局共用一个下载 client：Go 直链下载和 sidecar /download 都是长连接，
// 各自新建 Transport 会丢连接复用，还会各自攒一堆空闲连接。
var downloadHTTP = newDownloadClient()

// directDownloadHTTP 专管「源站直链」落盘。直链可能来自洛雪脚本（用户可装），
// 所以要过 netguard；sidecar 那条仍用 downloadHTTP（它固定连 127.0.0.1）。
var directDownloadHTTP = newGuardedDownloadClient()

// newDownloadClient 给长音频下载用的 client：不设 Timeout（一首 320k 的 10 分钟歌在慢链路上
// 远超 45s，硬超时会留下半截文件），改成 Transport 上的分阶段超时——
// 连不上 10s 就放弃、30s 内必须给出响应头，之后读正文由调用方 ctx 限时。
func newDownloadClient() *http.Client {
	dialer := &net.Dialer{Timeout: 10 * time.Second, KeepAlive: 30 * time.Second}
	return &http.Client{
		Transport: &http.Transport{
			Proxy:                 http.ProxyFromEnvironment,
			DialContext:           dialer.DialContext,
			ResponseHeaderTimeout: 30 * time.Second,
			IdleConnTimeout:       90 * time.Second,
			ForceAttemptHTTP2:     true,
		},
	}
}

// sidecarDownloadClient 专给 sidecar 的 POST /download 用。
// 那条接口是同步的：sidecar 先把整首歌拉完才回 JSON；而网易云没有直链时还要走
// 「多中转站深度取链」（单曲 20~40s，上限 DEEP_RESOLVE_TIMEOUT=90s）。
// 用 30s 的响应头超时必然误杀（实测 502「timeout awaiting response headers」），
// 这里给到 10 分钟，真正的兜底是调用方传进来的 ctx。
var sidecarDownloadClient = &http.Client{
	Transport: &http.Transport{
		Proxy: http.ProxyFromEnvironment,
		DialContext: (&net.Dialer{Timeout: 10 * time.Second, KeepAlive: 30 * time.Second}).
			DialContext,
		ResponseHeaderTimeout: 10 * time.Minute,
		IdleConnTimeout:       90 * time.Second,
		ForceAttemptHTTP2:     true,
	},
}

var errOnlineDisabled = errors.New("在线音乐服务未配置")

// errLXOnly 是「只用自定义源取链」打开后，非自定义源通路统一返回的错误。
// 单列一个变量：上层要靠它区分「所有源都试过了」和「按设置不许试」。
var errLXOnly = errors.New("已开启「只用自定义源取链」")

func (c *onlineClient) do(ctx context.Context, method, path string, query url.Values, body any, out any) error {
	if c == nil {
		return errOnlineDisabled
	}
	u := c.base + path
	if len(query) > 0 {
		u += "?" + query.Encode()
	}
	var rd io.Reader
	if body != nil {
		b, err := json.Marshal(body)
		if err != nil {
			return err
		}
		rd = bytes.NewReader(b)
	}
	req, err := http.NewRequestWithContext(ctx, method, u, rd)
	if err != nil {
		return err
	}
	if body != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	if c.token != "" {
		req.Header.Set("Authorization", "Bearer "+c.token)
	}
	cli := c.pickClient(method, path)
	resp, err := cli.Do(req)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	data, err := io.ReadAll(io.LimitReader(resp.Body, 8<<20))
	if err != nil {
		return err
	}
	if resp.StatusCode >= 400 {
		var e struct {
			Error string `json:"error"`
		}
		if json.Unmarshal(data, &e) == nil && e.Error != "" {
			return errors.New(e.Error)
		}
		return errors.New("在线服务返回 " + resp.Status)
	}
	if out != nil {
		return json.Unmarshal(data, out)
	}
	return nil
}

// pickClient 决定这次请求用哪个 http.Client。
// sidecar 的 POST /download 是「拉完才回包」的同步接口：没有直链时它要先去多中转站
// 深度取链（单曲 20~40s），拿到直链还要把整首歌下载完才回 JSON，响应头可能要等几分钟。
// 用 20s/30s 的常规 client 必然误杀（实测 502「timeout awaiting response headers」），
// 所以单独给它一个宽松的 client；其余请求保持快速失败。
func (c *onlineClient) pickClient(method, path string) *http.Client {
	if method == http.MethodPost && path == "/download" {
		return sidecarDownloadClient
	}
	return c.hc
}

func (a *API) onlineOrFail(w http.ResponseWriter) bool {
	if a.online == nil {
		writeErr(w, 503, "未配置在线音乐服务：设置 SY_ONLINE_URL 指向 musicdl sidecar")
		return false
	}
	return true
}

func (a *API) handleOnlineHealth(w http.ResponseWriter, r *http.Request) {
	if !a.onlineOrFail(w) {
		return
	}
	var out map[string]any
	if err := a.online.do(r.Context(), "GET", "/healthz", nil, nil, &out); err != nil {
		writeErr(w, 502, "在线服务不可用："+err.Error())
		return
	}
	writeJSON(w, 200, out)
}

// handleOnlineSetup 透出 sidecar 的「内置源组件」状态：装没装、什么版本、正在装没有。
func (a *API) handleOnlineSetup(w http.ResponseWriter, r *http.Request) {
	if !a.onlineOrFail(w) {
		return
	}
	var out map[string]any
	if err := a.online.do(r.Context(), "GET", "/setup/status", nil, nil, &out); err != nil {
		writeErr(w, 502, "在线服务不可用："+err.Error())
		return
	}
	writeJSON(w, 200, out)
}

// handleOnlineSetupInstall 让 sidecar 在后台 pip 装 musicdl（非商业许可，不随镜像分发）。
func (a *API) handleOnlineSetupInstall(w http.ResponseWriter, r *http.Request) {
	if !a.onlineOrFail(w) {
		return
	}
	var out map[string]any
	if err := a.online.do(r.Context(), "POST", "/setup/install", nil, nil, &out); err != nil {
		writeErr(w, 502, err.Error())
		return
	}
	writeJSON(w, 200, out)
}

func (a *API) handleOnlineSearch(w http.ResponseWriter, r *http.Request) {
	if !a.onlineOrFail(w) {
		return
	}
	q := searchKeyword(r)
	if q == "" {
		writeErr(w, 400, "缺少搜索关键词")
		return
	}
	match := r.URL.Query().Get("match")
	var goOut map[string]any
	// Go 原生源优先：命中就不必再起 Python 侧车去回源那一跳；
	// 只有 Go 源一条都没搜到（或用户勾的源 Go 没覆盖）才继续走下面的 sidecar。
	if onlineGoEnabled() {
		if names, ok := goSearchPlan(r.URL.Query().Get("sources")); ok {
			if out, hit := a.goSearchAll(r.Context(), q, a.goSearchOpts(r), names); hit {
				applyOnlineMatch(out, q, match)
				normalizeItemDurations(out)
				backfillCovers(r.Context(), out, 12, 6*time.Second)
				writeJSON(w, 200, out)
				return
			} else if out != nil {
				// 没搜到≠没发生：各源超时/报错的原文要带回前端，
				// 否则界面只剩一句「没有结果」，看不出是源站挂了。
				goOut = out
			}
		}
	}
	params := url.Values{}
	params.Set("q", q)
	if s := r.URL.Query().Get("sources"); s != "" {
		params.Set("sources", s)
	}
	if l := r.URL.Query().Get("limit"); l != "" {
		params.Set("limit", l)
	}
	var out map[string]any
	// 侧车只给一个短预算：它是「一次问十个源」的聚合服务，网络一慢就会拖满
	// 整个请求。以前这里失败直接 502，界面上就是「搜歌手什么都没有」；
	// 现在超时/失败都只记一条 errors，把 Go 源已经拿到的结果照常交出去。
	sctx, cancelSide := context.WithTimeout(r.Context(), 4*time.Second)
	defer cancelSide()
	var sideErr string
	if err := a.online.do(sctx, "GET", "/search", params, nil, &out); err != nil {
		sideErr = err.Error()
		if out == nil {
			out = map[string]any{"items": []any{}, "errors": []any{}}
		}
		if errs, ok := out["errors"].([]any); ok {
			out["errors"] = append(errs, map[string]any{"source": "sidecar", "error": sideErr})
		}
	}
	// 部分源会把空字段写成字符串 "NULL"/"None"，统一抹平成空串，
	// 否则界面上会出现一堆 NULL。
	if items, ok := out["items"].([]any); ok {
		for _, it := range items {
			m, ok := it.(map[string]any)
			if !ok {
				continue
			}
			for _, k := range []string{"name", "singer", "album", "ext"} {
				s, ok := m[k].(string)
				if !ok {
					continue
				}
				if strings.EqualFold(strings.TrimSpace(s), "null") || strings.EqualFold(strings.TrimSpace(s), "none") {
					m[k] = ""
				}
			}
		}
	}
	if goOut != nil {
		// 把 Go 源各自的失败原因并进来（同一份 errors 数组，前端只认这一处）。
		goErrs, _ := goOut["errors"].([]any)
		cur, _ := out["errors"].([]any)
		out["errors"] = append(cur, goErrs...)
	}
	applyOnlineMatch(out, q, match)
	// sidecar 的 duration 是文本（"3:51"），秒数在 duration_s：统一成数字再出去，
	// 否则前端与「加入歌单 / 收藏」拿到的时长恒为 0。
	normalizeItemDurations(out)
	backfillCovers(r.Context(), out, 12, 6*time.Second)
	writeJSON(w, 200, out)
}

// handleOnlineArtists 是「按歌手搜」的后端：源站普遍没有稳定的歌手检索接口
// （酷狗有、网易云要 weapi 加密、咪咕改名频繁），所以这里不赌单一接口——
// 拿一次歌曲搜索的结果按演唱者聚合成歌手条目，顺带回一张代表封面。
// 前端点歌手名再用「歌曲」模式按这个名字搜一遍，等于自己拼出了歌手页。
func (a *API) handleOnlineArtists(w http.ResponseWriter, r *http.Request) {
	if !a.onlineOrFail(w) {
		return
	}
	q := searchKeyword(r)
	if q == "" {
		writeErr(w, 400, "缺少搜索关键词")
		return
	}
	// 聚合要比普通搜索看得多一点，否则小众歌手聚合不出条目。
	opts := a.goSearchOpts(r)
	if opts.Limit < 60 {
		opts.Limit = 60
	}
	var raw []any
	errs := make([]any, 0, 4)
	if onlineGoEnabled() {
		if names, ok := goSearchPlan(r.URL.Query().Get("sources")); ok {
			if out, _ := a.goSearchAll(r.Context(), q, opts, names); out != nil {
				if got, ok := out["items"].([]any); ok {
					raw = append(raw, got...)
				}
				if e, ok := out["errors"].([]any); ok {
					errs = append(errs, e...)
				}
			}
		}
	}
	// 只有 Go 源几乎什么都没拿到才回头问 sidecar：它一次扇出十来个源，
	// 慢的时候要 8–9 秒，以前按 <20 条就补问，等于让正常查询也去等它。
	if a.online != nil && len(raw) < 5 {
		params := url.Values{}
		params.Set("q", q)
		params.Set("limit", strconv.Itoa(opts.Limit))
		var out map[string]any
		// 9s：sidecar 一次搜索要扇出十来个源，4s 在冷启动/被限流时几乎必超，
		// 用户看到的就是「偶现超时」。这里给足预算，超了也不当作失败（见下面的 errs 过滤）。
		sctx, cancel := context.WithTimeout(r.Context(), 9*time.Second)
		if err := a.online.do(sctx, "GET", "/search", params, nil, &out); err == nil {
			if got, ok := out["items"].([]any); ok {
				raw = append(raw, got...)
			}
		} else {
			errs = append(errs, map[string]any{"source": "sidecar", "error": err.Error()})
		}
		cancel()
	}

	// 聚合：一个条目可能挂着「A、B」「A/B」「A & B」多个演唱者，先拆再计数。
	type agg struct {
		Name   string
		Count  int
		Cover  string
		Source string
		Sample string
	}
	byName := map[string]*agg{}
	order := make([]*agg, 0, 16)
	for _, v := range raw {
		m, ok := v.(map[string]any)
		if !ok {
			continue
		}
		singer := strings.TrimSpace(asStr(m["singer"]))
		if singer == "" || strings.EqualFold(singer, "null") {
			continue
		}
		for _, one := range splitSingerField(singer) {
			key := strings.ToLower(one)
			it := byName[key]
			if it == nil {
				it = &agg{Name: one, Sample: asStr(m["name"])}
				byName[key] = it
				order = append(order, it)
			}
			it.Count++
			if it.Cover == "" {
				it.Cover = asStr(m["cover"])
			}
			if it.Source == "" {
				it.Source = asStr(m["source"])
			}
		}
	}
	// 排序：查询词命中优先，其次出现次数，再按名字。
	qNorm := strings.ToLower(strings.TrimSpace(q))
	sort.SliceStable(order, func(i, j int) bool {
		hi := strings.Contains(strings.ToLower(order[i].Name), qNorm)
		hj := strings.Contains(strings.ToLower(order[j].Name), qNorm)
		if hi != hj {
			return hi
		}
		if order[i].Count != order[j].Count {
			return order[i].Count > order[j].Count
		}
		return order[i].Name < order[j].Name
	})
	limit := 30
	if v := strings.TrimSpace(r.URL.Query().Get("limit")); v != "" {
		if n, err := strconv.Atoi(v); err == nil && n > 0 && n < 100 {
			limit = n
		}
	}
	items := make([]any, 0, limit)
	for _, it := range order {
		if len(items) >= limit {
			break
		}
		items = append(items, map[string]any{
			"name":   it.Name,
			"count":  it.Count,
			"cover":  it.Cover,
			"source": it.Source,
			"sample": it.Sample,
		})
	}
	// 有结果就别把「某一路超时」甩给用户：歌手页本来就是聚合，缺一路照样能用。
	if len(items) > 0 {
		kept := make([]any, 0, len(errs))
		for _, e := range errs {
			if m, ok := e.(map[string]any); ok && isTimeoutText(asStr(m["error"])) {
				continue
			}
			kept = append(kept, e)
		}
		errs = kept
	} else if len(errs) > 0 {
		// 一条都没聚合出来、且确实有源超时：给一句人能看懂的，而不是原始 deadline 文本。
		srcs := make([]string, 0, len(errs))
		allTimeout := true
		for _, e := range errs {
			m, ok := e.(map[string]any)
			if !ok {
				allTimeout = false
				continue
			}
			srcs = append(srcs, asStr(m["source"]))
			if !isTimeoutText(asStr(m["error"])) {
				allTimeout = false
			}
		}
		if allTimeout {
			errs = []any{map[string]any{"source": "sidecar", "error": "源站响应慢（超时），再点一次搜索通常就出来了"}}
		}
	}
	writeJSON(w, 200, map[string]any{"items": items, "count": len(items), "errors": errs})
}

// isTimeoutText 判断错误文本是不是「等超时了」这一类（各源写法不统一，只能按关键词认）。
func isTimeoutText(s string) bool {
	l := strings.ToLower(s)
	for _, k := range []string{"timeout", "timed out", "deadline exceeded", "超时", "etimedout"} {
		if strings.Contains(l, k) {
			return true
		}
	}
	return false
}

// splitSingerField 拆多演唱者：源站习惯用「、」「/」「&」「feat.」拼接。
func splitSingerField(s string) []string {
	// 有的源把 & 转义成字面量「\u0026」再塞进 JSON，先还原，否则拆不开。
	s = strings.ReplaceAll(s, `\u0026`, "&")
	f := func(r rune) bool {
		return r == '、' || r == '/' || r == '&' || r == ',' || r == '，' || r == ';' || r == '；' || r == '|'
	}
	out := make([]string, 0, 4)
	for _, part := range strings.FieldsFunc(s, f) {
		part = strings.TrimSpace(part)
		if part == "" {
			continue
		}
		low := strings.ToLower(part)
		if i := strings.Index(low, "feat."); i > 0 {
			part = strings.TrimSpace(part[:i])
			low = strings.ToLower(part)
		}
		if i := strings.Index(low, "ft."); i > 0 {
			part = strings.TrimSpace(part[:i])
		}
		if part != "" {
			// 个别源留下的转义残渣（「周杰伦\」这类）会污染聚合结果，直接削掉。
			part = strings.Trim(part, "\\ \t")
			if part != "" {
				out = append(out, part)
			}
		}
	}
	return out
}

func (a *API) handleOnlineDownload(w http.ResponseWriter, r *http.Request) {
	if !a.onlineOrFail(w) {
		return
	}
	var in struct {
		Source       string `json:"source"`
		ID           string `json:"id"`
		Token        string `json:"token"`
		Name         string `json:"name"`
		Singer       string `json:"singer"`
		Album        string `json:"album"`
		Cover        string `json:"cover"`
		PreferSource string `json:"prefer_source"`
		PreferFormat string `json:"prefer_format"`
		Duration     int    `json:"duration"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "参数错误")
		return
	}
	if in.Name == "" && in.ID == "" {
		writeErr(w, 400, "缺少歌曲标识")
		return
	}
	st := a.db.Settings()
	meta := downloadMeta{
		Source: in.Source, ID: in.ID, Token: in.Token,
		Name: in.Name, Singer: in.Singer, Album: in.Album, Cover: in.Cover,
		Duration: in.Duration,
	}
	// 下载可能耗时较久，用独立超时而不是浏览器连接超时
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Minute)
	defer cancel()
	out, err := a.downloadOnline(ctx, meta, st.PreferSource, st.PreferFormat)
	if err != nil {
		writeErr(w, 502, "下载失败："+err.Error())
		return
	}
	// 收尾（记账 → 补歌词封面 → 扫描/回包）与 Go 路径共用，避免两处逻辑慢慢走偏。
	a.finishOnlineDownload(w, out, meta)
}

// downloadOnline 是 /api/online/download 背后的下载链路：
// Go 直链优先，拿不到直链（源站失效/要登录）就退回 sidecar /download。
// 试听「边听边存」复用同一套逻辑，两条路不再各写一份下载。
func (a *API) downloadOnline(ctx context.Context, meta downloadMeta, preferSource, preferFormat string) (map[string]any, error) {
	// 登记一条「下载中」任务：下载页要能看到实时进度（字节数随 io.Copy 增长）。
	// 任务只活在内存里，成功/失败都在这里收口，调用方不必管。
	task := dlReg.Begin(meta)
	ctx = withDLTask(ctx, task)
	out, err := a.downloadOnlineInner(ctx, meta, preferSource, preferFormat)
	if err != nil {
		task.fail(err)
		return nil, err
	}
	path, _ := out["path"].(string)
	var size int64
	if v, ok := out["bytes"].(float64); ok {
		size = int64(v)
	}
	task.done(path, size)
	return out, nil
}

// downloadOnlineInner 是真正的下载链路，外层 downloadOnline 只负责任务登记。
func (a *API) downloadOnlineInner(ctx context.Context, meta downloadMeta, preferSource, preferFormat string) (map[string]any, error) {
	// 前面几层失败的原因都留着：只回最后一层的「no valid download url」时，
	// 用户和日志都看不出到底是内置源没源、脚本全挂、还是 sidecar 没登录态。
	var tried []string
	// Go 直链优先：解析和落盘都在本进程完成，省掉 sidecar「回源再写一次盘」。
	if onlineGoEnabled() {
		if out, err := a.goDownloadOnline(ctx, meta); err == nil {
			return out, nil
		} else {
			tried = append(tried, "内置源："+err.Error())
			logf("[download] %s - %s 内置源失败：%v", meta.Name, meta.Singer, err)
		}
	}
	// 只用自定义源：Go 源那条已在 goDownloadOnline 里按同一条开关拒绝过，
	// 这里不能再退回 sidecar，否则开关等于没开。
	if a.lxOnlyFor(meta.Source) {
		return nil, errors.New("已开启「只用自定义源取链」：脚本没有给出可用的直链")
	}
	if a.online == nil {
		return nil, errors.New("未配置在线音乐服务")
	}
	body := map[string]any{
		"source": meta.Source, "id": meta.ID, "token": meta.Token,
		"name": meta.Name, "singer": meta.Singer, "album": meta.Album, "cover": meta.Cover,
		"prefer_source": preferSource, "prefer_format": preferFormat,
	}
	var out map[string]any
	if err := a.online.do(ctx, "POST", "/download", nil, body, &out); err != nil {
		msg := err.Error()
		if len(tried) > 0 {
			msg += "（" + strings.Join(tried, "；") + "）"
		}
		a.db.AddDownload(Download{
			Name: meta.Name, Singer: meta.Singer, Album: meta.Album, Source: meta.Source,
			At: nowUnix(), OK: false, Error: msg,
		})
		return nil, errors.New(msg)
	}
	// sidecar 这条支路原来不核时长：源站把 11 秒的试听片段当整首歌发过来时，
	// 它会照样回 saved=true，片段就进了曲库（酷我/咪咕会员曲常这样）。
	// 落盘后拿 ffmpeg 读一次，偏短就删掉并把错误抛给调用方，让上层换源。
	if p, _ := out["path"].(string); p != "" {
		if short, dur := a.audioLooksTruncated(ctx, p, meta.Name, meta.Duration); short {
			os.Remove(p)
			out = nil
			return nil, fmt.Errorf("%w: 源站只给了 %.0f 秒的试听片段", errShortClip, dur)
		}
	}
	return out, nil
}

// lxOnlyFor 判断这个源是否「只用自定义源取链」：
// 设置里开了开关、且该源确实启用了洛雪脚本时才生效；没配脚本的源照旧走原有兜底链，
// 否则打开开关会让没装脚本的源一首歌都播不出来。
func (a *API) lxOnlyFor(source string) bool {
	if a == nil || a.db == nil || !a.db.Settings().LXOnly || a.lx == nil {
		return false
	}
	src := lxSourceKey(source)
	if src == "" {
		return false
	}
	_, _, on := a.lx.enabledFor(src)
	return on
}

// ---- 批量下载队列 ----
//
// 「下载全部」以前是前端一首一首串行发请求：界面上只有正在下的那一首，其余的
// 既不在「正在下载」里、也不在任何列表里，看到的就是「点了 22 首只剩 1 个任务」。
// 这里把整单先登记成 pending（下载页立刻能看到全部），再由固定数量的 worker
// 依次转成 running。

// downloadWorkers 同时下载的条数：源站对并发取流很敏感（同一 IP 连开三四条
// 网易云就 403），完全串行又太慢。默认 2，可用 SY_DOWNLOAD_WORKERS 调（1~8）。
func downloadWorkers() int {
	n := envInt("SY_DOWNLOAD_WORKERS", 2)
	if n < 1 {
		n = 1
	}
	if n > 8 {
		n = 8
	}
	return n
}

type dlQueued struct {
	task *dlTask
	meta downloadMeta
}

// handleDownloadBatch 接受整单下载（POST /api/online/download/batch）。
func (a *API) handleDownloadBatch(w http.ResponseWriter, r *http.Request) {
	var in struct {
		Items        []downloadMeta `json:"items"`
		PreferSource string         `json:"prefer_source"`
		PreferFormat string         `json:"prefer_format"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 4<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "参数错误")
		return
	}
	if len(in.Items) == 0 {
		writeErr(w, 400, "没有要下载的曲目")
		return
	}
	if len(in.Items) > 200 {
		writeErr(w, 400, "一次最多下 200 首，请分批")
		return
	}
	queue := make([]dlQueued, 0, len(in.Items))
	ids := make([]string, 0, len(in.Items))
	for _, m := range in.Items {
		if strings.TrimSpace(m.Source) == "" || strings.TrimSpace(m.ID) == "" {
			continue
		}
		t := dlReg.Enqueue(m)
		queue = append(queue, dlQueued{task: t, meta: m})
		ids = append(ids, t.ID)
	}
	if len(queue) == 0 {
		writeErr(w, 400, "没有有效的曲目")
		return
	}
	go a.runDownloadQueue(queue, in.PreferSource, in.PreferFormat)
	logf("[download] 队列接收 %d 首（并发 %d）", len(queue), downloadWorkers())
	writeJSON(w, 200, map[string]any{"ok": true, "queued": len(queue), "tasks": ids})
}

// runDownloadQueue 用固定数量的 worker 依次处理整单。
// 上下文用 Background：批量下载不该因为发起请求的那次连接断开就整单停掉。
func (a *API) runDownloadQueue(queue []dlQueued, preferSource, preferFormat string) {
	ch := make(chan dlQueued)
	var wg sync.WaitGroup
	for i := 0; i < downloadWorkers(); i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for it := range ch {
				if it.task.isCancelled() {
					continue
				}
				ctx, cancel := context.WithTimeout(context.Background(), 30*time.Minute)
				it.task.setCancel(cancel)
				if !dlReg.promote(it.task) {
					// 排队期间被取消：promote 失败，跳过这首。
					cancel()
					it.task.clearCancel()
					continue
				}
				ctx = withDLTask(ctx, it.task)
				out, err := a.downloadOnlineInner(ctx, it.meta, preferSource, preferFormat)
				if err != nil {
					it.task.fail(err)
				} else {
					path, _ := out["path"].(string)
					var size int64
					if v, ok := out["bytes"].(float64); ok {
						size = int64(v)
					}
					it.task.done(path, size)
				}
				cancel()
				it.task.clearCancel()
			}
		}()
	}
	for _, it := range queue {
		ch <- it
	}
	close(ch)
	wg.Wait()
}

// ---- 可播性探测（探活 + 试听碎片判定）----
// 目的：搜索结果渲染时就标出"点了也放不出来"的曲目，
// 而不是让用户点试听、等 20 秒、再拿到一个 502。
type probeItem struct {
	Key    string `json:"key"`
	Token  string `json:"token,omitempty"`
	Source string `json:"source,omitempty"`
	ID     string `json:"id,omitempty"`
	Name   string `json:"name,omitempty"`
	Singer string `json:"singer,omitempty"`
}

type probeResult struct {
	Key        string `json:"key"`
	Playable   *bool  `json:"playable"`
	Definitive bool   `json:"definitive"`
	Unknown    bool   `json:"unknown,omitempty"`
	Reason     string `json:"reason"`
	Size       int64  `json:"size"`
	Ctype      string `json:"ctype"`
	Ms         int64  `json:"ms"`
	Cached     bool   `json:"cached"`
}

const probeCacheTTL = 10 * time.Minute

type probeEntry struct {
	at  time.Time
	res probeResult
}

var (
	probeMu    sync.Mutex
	probeCache = map[string]probeEntry{}
)

func probeCacheGet(key string) (probeResult, bool) {
	probeMu.Lock()
	defer probeMu.Unlock()
	e, ok := probeCache[key]
	if !ok || time.Since(e.at) > probeCacheTTL {
		return probeResult{}, false
	}
	return e.res, true
}

func probeCachePut(res probeResult) {
	// 超时类结论不是定论（换个时刻可能就好了），不进缓存。
	if res.Key == "" || !res.Definitive {
		return
	}
	probeMu.Lock()
	probeCache[res.Key] = probeEntry{at: time.Now(), res: res}
	if len(probeCache) > 2000 {
		for k, v := range probeCache {
			if time.Since(v.at) > probeCacheTTL {
				delete(probeCache, k)
			}
		}
	}
	probeMu.Unlock()
}

// ---- 直链短期缓存 ----
//
// 播放器一首歌会连发好几个 Range 请求（0- 探长度、拖动、卡了重连），
// 每个请求都回源重解析一次要 1~20 秒，听感就是「一卡一卡」。
// 解析出来的可播直链在这里存 15 分钟，后续 Range 直接打源站。
const directCacheTTL = 15 * time.Minute

type directEntry struct {
	url  string
	host string
	at   time.Time
}

var (
	directMu    sync.Mutex
	directCache = map[string]directEntry{}
)

func directCacheKey(source, id string) string {
	s, i := strings.ToLower(strings.TrimSpace(source)), strings.TrimSpace(id)
	if s == "" || i == "" {
		return ""
	}
	return s + ":" + i
}

func directCacheGet(key string) (directEntry, bool) {
	if key == "" {
		return directEntry{}, false
	}
	directMu.Lock()
	defer directMu.Unlock()
	e, ok := directCache[key]
	if !ok || time.Since(e.at) > directCacheTTL {
		return directEntry{}, false
	}
	return e, true
}

func directCachePut(key, url, host string) {
	if key == "" || url == "" {
		return
	}
	directMu.Lock()
	directCache[key] = directEntry{url: url, host: host, at: time.Now()}
	if len(directCache) > 500 {
		for k, v := range directCache {
			if time.Since(v.at) > directCacheTTL {
				delete(directCache, k)
			}
		}
	}
	directMu.Unlock()
}

func directCacheDel(key string) {
	if key == "" {
		return
	}
	directMu.Lock()
	delete(directCache, key)
	directMu.Unlock()
}

// ---- 边听边存：试听解析出直链后自动入库 ----
// 同一首（source+id）10 分钟内只入一次：循环播放/来回切歌不该把磁盘写爆。
const autoSavePreviewTTL = 10 * time.Minute

var (
	autoSaveMu   sync.Mutex
	autoSaveSeen = map[string]time.Time{}
)

// autoSaveClaim 登记一次入库机会；false 表示这首 10 分钟内已经入过（或正在入队）。
func autoSaveClaim(key string) bool {
	if key == "" {
		return false
	}
	autoSaveMu.Lock()
	defer autoSaveMu.Unlock()
	now := time.Now()
	if at, ok := autoSaveSeen[key]; ok && now.Sub(at) < autoSavePreviewTTL {
		return false
	}
	autoSaveSeen[key] = now
	if len(autoSaveSeen) > 2000 {
		for k, at := range autoSaveSeen {
			if now.Sub(at) >= autoSavePreviewTTL {
				delete(autoSaveSeen, k)
			}
		}
	}
	return true
}

// autoSaveStr 取条目里的字符串字段，空值回落到解析请求里的同名参数。
func autoSaveStr(item map[string]any, key, fallback string) string {
	if s, ok := item[key].(string); ok && strings.TrimSpace(s) != "" {
		return strings.TrimSpace(s)
	}
	return strings.TrimSpace(fallback)
}

// discardWriter 吞掉回包：自动入库不面向浏览器，但收尾仍复用 finishOnlineDownload。
type discardWriter struct{}

func (discardWriter) Header() http.Header         { return http.Header{} }
func (discardWriter) Write(b []byte) (int, error) { return len(b), nil }
func (discardWriter) WriteHeader(int)             {}

// autoSaveDuration 从 resolve 条目里取整首时长（秒），取不到返回 0。
// 片段识别靠它对齐列表标注：解析结果里带 duration 时，下载完可以确认「是不是只给了前 30 秒」。
func autoSaveDuration(item map[string]any) int {
	if item == nil {
		return 0
	}
	switch v := item["duration"].(type) {
	case float64:
		return int(v)
	case int:
		return v
	case int64:
		return int(v)
	case string:
		if n, err := strconv.Atoi(strings.TrimSpace(v)); err == nil {
			return n
		}
	}
	return 0
}

// maybeAutoSavePreview 「边听边存」触发点：resolve 成功、条目带 url+direct 时，
// 后台把这首交给 /api/online/download 的下载链路。任何失败只记日志，绝不影响试听响应。
func (a *API) maybeAutoSavePreview(ctx context.Context, item map[string]any, q url.Values) {
	if item == nil || !a.db.Settings().AutoSavePreview {
		return
	}
	link, _ := item["url"].(string)
	direct, _ := item["direct"].(bool)
	// 只有直链才算拿到了完整可播版本；只有 sidecar token 的条目不入库。
	if strings.TrimSpace(link) == "" || !direct {
		return
	}
	meta := downloadMeta{
		Source: autoSaveStr(item, "source", q.Get("source")),
		ID:     autoSaveStr(item, "id", q.Get("id")),
		Token:  autoSaveStr(item, "token", q.Get("token")),
		Name:   autoSaveStr(item, "name", q.Get("name")),
		Singer: autoSaveStr(item, "singer", q.Get("singer")),
		Album:  autoSaveStr(item, "album", q.Get("album")),
		Cover:  autoSaveStr(item, "cover", ""),
	}
	meta.Duration = autoSaveDuration(item)
	key := meta.Source + ":" + meta.ID
	if meta.ID == "" || !autoSaveClaim(key) {
		return
	}
	st := a.db.Settings()
	go func() {
		defer func() {
			if rec := recover(); rec != nil {
				logf("[autosave] %s 入库异常：%v", key, rec)
			}
		}()
		// 浏览器断开不该把入库掐掉：脱离父 ctx 的取消，但沿用其值，独立 5 分钟预算。
		dctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), 5*time.Minute)
		defer cancel()
		out, err := a.downloadOnline(dctx, meta, st.PreferSource, st.PreferFormat)
		if err != nil {
			logf("[autosave] %s %s - %s 入库失败：%v", key, meta.Name, meta.Singer, err)
			return
		}
		if out == nil {
			// sidecar 回了个空对象也要能进收尾，别在 nil map 上写字段
			out = map[string]any{}
		}
		// 与手动下载同一条收尾：记账 → 补歌词封面 → 触发扫描。
		a.finishOnlineDownload(discardWriter{}, out, meta)
		logf("[autosave] 已入库：%s - %s（%s）", meta.Singer, meta.Name, key)
	}()
}

// handleOnlineProbe 批量探活：已探测过的直接用 10 分钟缓存。
// 其余交给 sidecar 并发探测（总预算默认 12 秒，超时项标 unknown 而不是判死）。
func (a *API) handleOnlineProbe(w http.ResponseWriter, r *http.Request) {
	if !a.onlineOrFail(w) {
		return
	}
	var in struct {
		Items  []probeItem `json:"items"`
		Budget int         `json:"budget"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "参数错误")
		return
	}
	if len(in.Items) == 0 {
		writeErr(w, 400, "items 为空")
		return
	}
	if len(in.Items) > 60 {
		in.Items = in.Items[:60]
	}
	budget := in.Budget
	if budget <= 0 {
		budget = 12
	}
	if budget < 3 {
		budget = 3
	}
	if budget > 30 {
		budget = 30
	}

	out := make([]probeResult, 0, len(in.Items))
	todo := make([]probeItem, 0, len(in.Items))
	for _, it := range in.Items {
		key := strings.TrimSpace(it.Key)
		if key == "" {
			key = it.Source + ":" + it.ID
		}
		it.Key = key
		// 没有 sidecar token 的条目（Go 源直出）在列表阶段没法探活，
		// 硬判「不可播」会把整屏刷灰、刷新才恢复；标记成未知，点开时再判定。
		if strings.TrimSpace(it.Token) == "" {
			out = append(out, probeResult{Key: key, Unknown: true, Reason: "未探测：点开才知道能不能播"})
			continue
		}
		if c, ok := probeCacheGet(key); ok {
			c.Cached = true
			out = append(out, c)
			continue
		}
		todo = append(todo, it)
	}

	if len(todo) > 0 {
		ctx, cancel := context.WithTimeout(r.Context(), time.Duration(budget+3)*time.Second)
		defer cancel()
		var resp struct {
			Items []probeResult `json:"items"`
		}
		body := map[string]any{"items": todo, "budget": budget}
		if err := a.online.do(ctx, "POST", "/probe", nil, body, &resp); err != nil {
			for _, it := range todo {
				out = append(out, probeResult{Key: it.Key, Reason: "探测服务不可用：" + err.Error()})
			}
		} else {
			for _, res := range resp.Items {
				probeCachePut(res)
				out = append(out, res)
			}
		}
	}
	writeJSON(w, 200, map[string]any{"items": out})
}

// handleOnlineEnrich 多源补全：歌词/封面/艺人图（sidecar 并行问酷狗、网易、酷我）。
func (a *API) handleOnlineEnrich(w http.ResponseWriter, r *http.Request) {
	q := url.Values{}
	for _, k := range []string{"name", "singer", "album", "lyric", "cover"} {
		if v := r.URL.Query().Get(k); v != "" {
			q.Set(k, v)
		}
	}
	name := q.Get("name")
	if name == "" {
		writeErr(w, 400, "缺少歌名")
		return
	}
	// 先在 sidecar 里补（它还能给艺人图和逐字歌词）
	if a.online != nil {
		var out map[string]any
		ctx, cancel := context.WithTimeout(r.Context(), 15*time.Second)
		err := a.online.do(ctx, "GET", "/enrich", q, nil, &out)
		cancel()
		if err == nil {
			if cv, _ := out["cover"].(string); cv == "" {
				// 只有歌词没封面：用 Go 音源再补一张，别让播放条空着
				if c := goCoverLookup(r.Context(), name, q.Get("singer")); c != "" {
					if out == nil {
						out = map[string]any{}
					}
					out["cover"] = c
				}
			}
			writeJSON(w, 200, out)
			return
		}
	}
	// sidecar 没配/挂了：纯 Go 源兜底。
	c := a.goCoverLookupSettings(r.Context(), name, q.Get("singer"))
	if c == "" {
		writeErr(w, 502, "补全失败：没有找到封面")
		return
	}
	writeJSON(w, 200, map[string]any{"cover": c})
}

func (a *API) handleDownloads(w http.ResponseWriter, r *http.Request) {
	limit, _ := strconv.Atoi(r.URL.Query().Get("limit"))
	items := a.db.Downloads(limit)
	total, ok, failed := a.db.DownloadStats()
	running := dlReg.Running()
	pending := dlReg.Pending()
	writeJSON(w, 200, map[string]any{
		"total": len(items),
		"items": items,
		// counts 给下载页顶部那排数字用：任务数 = 排队中 + 下载中 + 记录数
		"counts": map[string]any{
			"pending": pending, "running": running, "done": ok, "failed": failed,
			"records": total, "tasks": pending + running + total,
		},
		// tasks 是本次进程内的任务（含刚结束的），带实时字节数
		"tasks": dlReg.List(),
	})
}

// handleDownloadCancel 取消排队中/下载中的任务（DELETE /api/downloads/task/{id}）。
// 下载记录的删除走 /api/downloads/{id}，两者 id 前缀不同（t… vs dl…），不会撞。
func (a *API) handleDownloadCancel(w http.ResponseWriter, r *http.Request) {
	if !dlReg.Cancel(r.PathValue("id")) {
		writeErr(w, 404, "任务不存在或已结束")
		return
	}
	writeJSON(w, 200, map[string]any{"ok": true})
}

func (a *API) handleClearDownloads(w http.ResponseWriter, r *http.Request) {
	// file=1 时连音频文件一起删；默认只清记录（与旧行为一致）
	removeFiles := r.URL.Query().Get("file") == "1"
	var paths []string
	if removeFiles {
		for _, d := range a.db.DownloadsRaw() {
			if d.Path != "" {
				paths = append(paths, d.Path)
			}
		}
	}
	a.db.ClearDownloads()
	removed, failed := a.removeDownloadFiles(paths)
	writeJSON(w, 200, map[string]any{"ok": true, "filesRemoved": removed, "filesFailed": failed})
}

// handleDeleteDownload 删单条记录（DELETE /api/downloads/{id}?file=1）。
func (a *API) handleDeleteDownload(w http.ResponseWriter, r *http.Request) {
	id := r.PathValue("id")
	d, ok := a.db.DeleteDownload(id)
	if !ok {
		writeErr(w, 404, "下载记录不存在")
		return
	}
	removed, failed := 0, 0
	if r.URL.Query().Get("file") == "1" && d.Path != "" {
		removed, failed = a.removeDownloadFiles([]string{d.Path})
	}
	writeJSON(w, 200, map[string]any{"ok": true, "filesRemoved": removed, "filesFailed": failed})
}

// handleBatchDeleteDownloads 批量删下载记录（POST /api/downloads/batch-delete?file=1）。
// 与单条删除一致：默认只删记录，file=1 时连落盘文件一起删（仍受曲库目录边界约束）。
func (a *API) handleBatchDeleteDownloads(w http.ResponseWriter, r *http.Request) {
	var in struct {
		IDs []string `json:"ids"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 4<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "请求体不是合法 JSON")
		return
	}
	if len(in.IDs) == 0 {
		writeErr(w, 400, "没有选中记录")
		return
	}
	withFile := r.URL.Query().Get("file") == "1"
	var paths []string
	deleted := 0
	for _, id := range in.IDs {
		d, ok := a.db.DeleteDownload(id)
		if !ok {
			continue
		}
		deleted++
		if withFile && d.Path != "" {
			paths = append(paths, d.Path)
		}
	}
	if deleted == 0 {
		writeErr(w, 404, "选中的记录都不存在了")
		return
	}
	removed, failed := a.removeDownloadFiles(paths)
	writeJSON(w, 200, map[string]any{
		"ok": true, "removed": deleted, "filesRemoved": removed, "filesFailed": failed,
	})
}

// removeDownloadFiles 删掉一批下载落盘的文件，返回成功/失败条数。
//
// 只删「曲库目录里的普通文件」：记录里的 path 来自历史数据与远端元数据，
// 不设边界的话一次误操作就能删到曲库外的文件。目录、符号链接一律跳过。
func (a *API) removeDownloadFiles(paths []string) (removed, failed int) {
	seen := map[string]bool{}
	for _, p := range paths {
		p = strings.TrimSpace(p)
		if p == "" || seen[p] {
			continue
		}
		seen[p] = true
		if !a.underLibrary(p) {
			failed++
			continue
		}
		st, err := os.Stat(p)
		if err != nil {
			// 文件本来就不在了：不算失败（记录已经删掉，用户目的达成）
			continue
		}
		if st.IsDir() {
			failed++
			continue
		}
		if err := os.Remove(p); err != nil {
			failed++
			continue
		}
		removed++
	}
	// 删了文件要让曲库跟上：否则界面上还留着一首点不动的曲目
	if removed > 0 {
		a.sc.Start()
	}
	return removed, failed
}

// handleOnlinePreview 代理 sidecar 的 /preview：边下边转，支持 Range。
// 用独立 client（不设总超时），否则长音频会被 45s 的整体超时切断。
var streamClient = &http.Client{
	Transport: &http.Transport{
		Proxy:                 http.ProxyFromEnvironment,
		ResponseHeaderTimeout: 30 * time.Second,
		IdleConnTimeout:       90 * time.Second,
	},
}

// directClient 只用于「源站直链」这一侧：长音频同样不设总超时，
// 但走 netguard 的连接期 IP 判定与逐跳重定向复检。
// sidecar 那条链路固定连 127.0.0.1，不能用这个 client。
var directClient = newGuardedStreamClient()

func (a *API) handleOnlinePreview(w http.ResponseWriter, r *http.Request) {
	q := url.Values{}
	// 注意：本服务的登录态也用 ?token=，所以 sidecar 的凭据走 stoken，
	// 否则两者会撞在一起（表现是 401 未登录）。
	for _, k := range []string{"source", "id", "name", "singer", "album"} {
		if v := r.URL.Query().Get(k); v != "" {
			q.Set(k, v)
		}
	}
	if v := r.URL.Query().Get("stoken"); v != "" {
		q.Set("token", v)
	}
	// 试听音质上限：设置页选了 128k/320k 就让 sidecar 降到该档；auto 不传，
	// 由源站自己给。Go 直链分支没法降质，忽略即可（不为此报错）。
	// 在线听歌默认 128k：设置里的 auto 以前一路交白卷，脚本就按自己最高一档给
	// （flac / flac24bit，一首 25~35MB），而中转镜像实测只有 40~100KB/s，
	// 边下边播必然一卡一卡。128k 每秒只要 16KB，才留得住缓冲。
	// 想听高音质在设置里显式选 320k / 无损即可。
	streamQuality := qualityParam(a.db.Settings().PreviewQuality)
	if streamQuality == "" {
		streamQuality = "128k"
	}
	q.Set("quality", streamQuality)

	// 直链模式：Go 源已经把可播 URL 解析好了，直接由本进程转发，
	// 不再让 sidecar 拿着 (source,id) 重搜一遍（那一步在 sidecar 缺该源时必失败）。
	rawURL := strings.TrimSpace(r.URL.Query().Get("url"))
	var directHost string
	if rawURL != "" {
		host, err := onlineDirectAllowed(rawURL)
		if err != nil {
			writeErr(w, 400, "直链不可用："+err.Error())
			return
		}
		directHost = host
	}
	direct := rawURL != ""
	// 刚播过的同一首：直接拿上次解析出来的直链，跳过整条解析链。
	// App 播放一首歌会连发很多次 Range（起播、拖动、卡顿重连），每次都重新解析
	// 就是每次十几秒，表现就是「点了没反应 / 播不动」。
	if !direct {
		if e, ok := directCacheGet(directCacheKey(q.Get("source"), q.Get("id"))); ok {
			rawURL, directHost, direct = e.url, e.host, true
			logf("[preview] %s/%s 命中直链缓存", q.Get("source"), q.Get("id"))
		}
	}
	if !direct && !a.onlineOrFail(w) {
		return
	}
	if !direct && q.Get("token") == "" && q.Get("source") == "" {
		writeErr(w, 400, "缺少 token 或 source")
		return
	}
	// 客户端自己拖进度条（Range 起点不是 0）时只做纯代理：
	// 把某个区间追加进 .part 会在文件里留下空洞，下次续传就废了。
	clientRange := r.Header.Get("Range")
	proxyOnly := clientRange != "" && !isZeroRange(clientRange)
	sliceFrom := int64(-1)
	if proxyOnly {
		sliceFrom = parseRangeStart(clientRange)
	}
	meta := downloadMeta{
		Source: q.Get("source"), ID: q.Get("id"), Token: q.Get("token"),
		Name: q.Get("name"), Singer: q.Get("singer"), Album: q.Get("album"),
	}

	// 网易云是唯一「id 有效但常常给不出直链」的源（VIP / 独家 / 已下架）：
	// 点播放会停在 502。这里在请求 sidecar 的同时按歌名去别的源并行备一条直链，
	// 只有后面三步（sidecar / 自定义源 / Go 源）全失败才用它——正常曲目零额外延迟。
	var crossCh chan map[string]any
	if strings.EqualFold(q.Get("source"), "netease") && strings.TrimSpace(q.Get("name")) != "" && onlineGoEnabled() && !a.lxOnlyFor(q.Get("source")) {
		if co := a.crossOptionsOf(); co.Enabled {
			crossCh = make(chan map[string]any, 1)
			crossName, crossSinger := q.Get("name"), q.Get("singer")
			go func() {
				defer func() {
					if rec := recover(); rec != nil {
						logPanic("preview-cross", rec)
						crossCh <- nil
					}
				}()
				// 跨源搜索要和「取链」并行跑完才有意义：sidecar 一步就要几秒，
				// 后面的自定义源重试常常拖到 20 秒开外，跨源若按 8 秒/12 秒收手，
				// 等真正需要它时结果早被自己的上下文取消了（表现为「明明别源有这首歌，
				// 换源却永远不生效」）。这里放到 20 秒预算、45 秒上下文，够跑两轮搜索。
				co2 := co
				if co2.Budget > 20*time.Second {
					co2.Budget = 20 * time.Second
				}
				cctx, cancel := context.WithTimeout(context.WithoutCancel(r.Context()), 45*time.Second)
				defer cancel()
				it, err := a.goResolveCrossSource(cctx, co2, crossName, crossSinger, "netease")
				if err != nil {
					logf("[preview-cross] %s/%s 跨源没找到：%v", crossName, crossSinger, err)
					it = nil
				}
				crossCh <- it
			}()
		}
	}
	var plan *teePlan
	if !proxyOnly {
		plan = a.teePrepare(meta)
	}

	// dropDirect 直链不可用时清缓存并放开兜底。以前只有「假音频」这一种会清缓存，
	// 而且 direct 一直保持 true，goRetry / lxRetry 两条兜底全被短路——
	// 一条 403/404/超时的坏直链就能让这首歌在缓存 TTL（15 分钟）内稳定 502。
	dropDirect := func() {
		directCacheDel(directCacheKey(q.Get("source"), q.Get("id")))
		direct, rawURL, directHost = false, "", ""
	}
	mk := func(rng string) (*http.Response, error) {
		if direct {
			req, err := http.NewRequestWithContext(r.Context(), "GET", rawURL, nil)
			if err != nil {
				dropDirect()
				return nil, err
			}
			req.Header.Set("User-Agent", onlineGoUA)
			if ref := goPlayReferer(directHost); ref != "" {
				req.Header.Set("Referer", ref)
			}
			if rng != "" {
				req.Header.Set("Range", rng)
			}
			resp, err := directClient.Do(req)
			if err != nil || resp == nil {
				dropDirect()
				if err == nil {
					err = fmt.Errorf("没有响应")
				}
				return nil, fmt.Errorf("直链不可用：%v", err)
			}
			// 「200 + JSON 错误体」不是音频：既不能当成功回给播放器，更不能进缓存。
			if !looksLikeAudioType(resp.Header.Get("Content-Type")) {
				ct := resp.Header.Get("Content-Type")
				resp.Body.Close()
				// 坏链不能留在缓存里：否则后面每一次播放都要先撞一次这个 JSON。
				dropDirect()
				return nil, fmt.Errorf("取到的不是音频（%s）", ct)
			}
			if resp.StatusCode >= 400 {
				// 403/404/5xx：缓存必须清掉，并把 direct 放开，让外层的
				// goRetry / lxRetry 有机会换一条链（响应体留给外层读错误详情）。
				dropDirect()
				return resp, nil
			}
			// 成功拿到的直链存一份：同一首歌后续的 Range 请求（拖动、重连）
			// 直接命中缓存，不再回源解析，否则每次都要等 1~20 秒。
			directCachePut(directCacheKey(q.Get("source"), q.Get("id")), rawURL, directHost)
			return resp, nil
		}
		// 只用自定义源取链时不回 sidecar：脚本全挂就照实报错，
		// 让用户看到「为什么没取到」，而不是悄悄换内置源。
		if a.lxOnlyFor(q.Get("source")) {
			return nil, errLXOnly
		}
		if a.online == nil {
			// 直链兜底把 direct 放开后才会走到这里：sidecar 没配就明确报错，别空指针。
			return nil, errOnlineDisabled
		}
		req, err := http.NewRequestWithContext(r.Context(), "GET", a.online.base+"/preview?"+q.Encode(), nil)
		if err != nil {
			return nil, err
		}
		if a.online.token != "" {
			req.Header.Set("Authorization", "Bearer "+a.online.token)
		}
		if rng != "" {
			req.Header.Set("Range", rng)
		}
		return streamClient.Do(req)
	}

	// 有 .part 就先按断点续传要：只取缺的后半段，缺的前缀本机已有。
	rng := clientRange
	if plan != nil {
		rng = ""
		if plan.PartSize > 0 {
			rng = "bytes=" + strconv.FormatInt(plan.PartSize, 10) + "-"
		}
	}

	// lxRetry：sidecar 拿不到直链（连不上、502/403/404）时，用洛雪自定义源再取一次，
	// 拿到直链就改走本进程的直连代理。歌单/搜索条目全靠 sidecar 解析，会员曲在那边
	// 常常直接 502——不兜这一次，用户点歌就只剩一句提示。
	lxRetry := func() (*http.Response, error) {
		if direct || a.lx == nil || q.Get("source") == "" {
			return nil, fmt.Errorf("没有可用的自定义源")
		}
		src := lxSourceKey(q.Get("source"))
		if src == "" {
			return nil, fmt.Errorf("源 %s 不支持自定义源", q.Get("source"))
		}
		if _, _, on := a.lx.enabledFor(src); !on {
			return nil, fmt.Errorf("源 %s 未启用自定义源脚本", src)
		}
		// 播放预算：脚本按波并发（一次 3 个）。6 秒连第一波都跑不完（一个脚本探中转
		// 镜像就能吃掉 6 秒），12 秒仍只够 2~3 波，靠后的脚本经常没被试到。
		// 现按「宁可多等几秒也要拿到链」调到 20 秒；首字节慢一点好过整首放不出来。
		ctx, cancel := context.WithTimeout(r.Context(), 20*time.Second)
		// 时长用来判「这条直链是不是 30 秒试听片段」（拿不到就不判）。
		interval := 0
		if t := a.db.Track(onlineTrackID(q.Get("source"), q.Get("id"))); t != nil {
			interval = t.Duration
		}
		item, lerr := a.lxResolveItem(ctx, lxResolveInput{
			Source:   q.Get("source"),
			ID:       q.Get("id"),
			Name:     q.Get("name"),
			Singer:   q.Get("singer"),
			Album:    q.Get("album"),
			Quality:  q.Get("quality"),
			Interval: interval,
		})
		cancel()
		if lerr != nil {
			return nil, lerr
		}
		u := strings.TrimSpace(asStr(item["url"]))
		if u == "" {
			return nil, fmt.Errorf("脚本没有给出直链")
		}
		host, herr := onlineDirectAllowed(u)
		if herr != nil {
			return nil, herr
		}
		logf("[lx] %s/%s 兜底取链成功（脚本 %v），改走直连代理", q.Get("source"), q.Get("id"), item["lx_script"])
		direct, rawURL, directHost = true, u, host
		if plan != nil {
			plan.abort()
			plan = a.teePrepare(meta)
		}
		r2 := clientRange
		if plan != nil {
			r2 = ""
			if plan.PartSize > 0 {
				r2 = "bytes=" + strconv.FormatInt(plan.PartSize, 10) + "-"
			}
		}
		return mk(r2)
	}

	// goRetry：自定义源全挂之后的第二选择。搜索行的条目常常自带 url（Go 源已经解析好），
	// 而歌单行的条目只有 sidecar 的 stoken——同一个播放动作于是走了两条完全不同的链路，
	// 表现就是「歌单里的歌取源逻辑不一样」。这里把 Go 源补进 preview 的链路，
	// 三条路顺序统一成：自定义源 → Go 源 → sidecar。
	goRetry := func() (*http.Response, error) {
		if direct || q.Get("source") == "" {
			return nil, fmt.Errorf("没有可用的 Go 源")
		}
		if a.lxOnlyFor(q.Get("source")) {
			return nil, errLXOnly
		}
		// SY_ONLINE_GO=off 是文档里的总开关（排障时退回纯 sidecar）。
		// 这里以前漏了这个判断：开关关掉了，preview 仍旧拿 Go 源去解析。
		if !onlineGoEnabled() {
			return nil, fmt.Errorf("Go 源已关闭")
		}
		// 注意别拿 lxSourceKey 的结果当 Go 源名：洛雪用 wy/kg/kw 这类缩写，
		// Go 这边认的是 netease/kugou/kuwo，直接改名会得到「源 wy 没有 Go 解析器」。
		src, ok := goSourceForAny(q.Get("source"))
		if !ok {
			return nil, fmt.Errorf("源 %s 没有 Go 解析器", q.Get("source"))
		}
		if q.Get("id") == "" && q.Get("name") == "" {
			return nil, fmt.Errorf("缺少 id/name，Go 源无从解析")
		}
		// 网易云「id 有效但给不出直链」占多数（VIP/独家），Go 源往往要等到超时
		// 才回「no downloadable url」。缩短它，把时间让给并行的跨源兜底。
		budget := 12 * time.Second
		if strings.EqualFold(src, "netease") {
			budget = 5 * time.Second
		}
		ctx, cancel := context.WithTimeout(r.Context(), budget)
		item, gerr := a.goResolveItem(ctx, src, q.Get("id"), q.Get("name"), q.Get("singer"))
		cancel()
		if gerr != nil {
			return nil, gerr
		}
		u := strings.TrimSpace(asStr(item["url"]))
		if u == "" {
			return nil, fmt.Errorf("Go 源没有给出直链")
		}
		host, herr := onlineDirectAllowed(u)
		if herr != nil {
			return nil, herr
		}
		logf("[preview] %s/%s 改用 Go 源直链", q.Get("source"), q.Get("id"))
		direct, rawURL, directHost = true, u, host
		if plan != nil {
			plan.abort()
			plan = a.teePrepare(meta)
		}
		r2 := clientRange
		if plan != nil {
			r2 = ""
			if plan.PartSize > 0 {
				r2 = "bytes=" + strconv.FormatInt(plan.PartSize, 10) + "-"
			}
		}
		return mk(r2)
	}

	// 洛雪自定义源优先：启用脚本就先让脚本取链（sidecar 缺源/会员曲基本必 502）。
	var lxErr error
	var goErr error
	var resp *http.Response
	var err error
	// 顺序：Go 原生源 → 自定义源 → sidecar。
	// 自定义源脚本现在大多落在中转镜像上（实测 0~100KB/s，一首 25MB 的 flac
	// 边下边播必然一卡一卡），而 Go 源给的是 CDN 直链（实测 300KB/s~6MB/s），
	// 所以先跑 Go；脚本只做「原生源没有这首歌」时的兜底。
	if r3, gerr := goRetry(); gerr == nil && r3.StatusCode < 400 {
		resp, err = r3, nil
	} else {
		if gerr != nil {
			goErr = gerr
		} else if r3 != nil {
			r3.Body.Close()
		}
		// 跨源并行那条通常更快：网易云 VIP 曲在别的源上多是 CDN 直链，
		// 比等脚本的中转镜像（0~100KB/s）强得多，所以先给它 6 秒。
		usedCross := false
		if crossCh != nil {
			select {
			case it := <-crossCh:
				crossCh = nil // 已经消费掉，后面的 select 不能再等它
				if it != nil {
					if u, _ := it["url"].(string); strings.TrimSpace(u) != "" {
						if host, herr := onlineDirectAllowed(u); herr == nil {
							rawURL, directHost, direct = u, host, true
							if plan != nil {
								plan.abort()
							}
							plan = a.teePrepare(meta)
							usedCross = true
						}
					}
				}
			case <-time.After(8 * time.Second):
			}
		}
		if usedCross {
			resp, err = mk(clientRange)
		} else if r2, lerr := lxRetry(); lerr == nil {
			resp, err = r2, nil
		} else {
			lxErr = lerr
			resp, err = mk(rng)
		}
	}
	if err != nil {
		// 前面几条路全灭时，跨源那条并行线可能才刚跑出结果（它要搜好几个源）。
		// 这里再等它一小会儿，能救回一首总比直接给播放器 502 强。
		if crossCh != nil {
			select {
			case it := <-crossCh:
				crossCh = nil
				if u, _ := it["url"].(string); strings.TrimSpace(u) != "" {
					if host, herr := onlineDirectAllowed(u); herr == nil {
						rawURL, directHost, direct = u, host, true
						if plan != nil {
							plan.abort()
						}
						plan = a.teePrepare(meta)
						resp, err = mk(clientRange)
					}
				}
			// 跨源现在还要在候选上跑自定义源脚本（每个 6 秒），比纯 Go 搜索慢；
			// 8 秒是「还能救回来」和「别让播放器干等」的折中。
			case <-time.After(8 * time.Second):
			}
		}
	}
	if err != nil {
		// sidecar 连不上/超时：自定义源 → Go 源，都失败才把错误抛给播放器
		r2, lerr := lxRetry()
		if lerr == nil {
			resp, err = r2, nil
		} else {
			r3, gerr := goRetry()
			if gerr == nil {
				resp, err = r3, nil
			} else {
				lxErr = fmt.Errorf("%v；Go 源：%v", lerr, gerr)
			}
		}
	}
	if err != nil {
		if plan != nil {
			plan.abort()
		}
		writeErr(w, 502, "试听失败："+err.Error())
		return
	}
	if resp.StatusCode == http.StatusRequestedRangeNotSatisfiable && plan != nil {
		// .part 已经不小于整首（上次转正失败留下的），这份缓存没用了，丢掉重下。
		resp.Body.Close()
		plan.discard()
		plan = a.teePrepare(meta)
		rng = clientRange
		if plan != nil {
			rng = ""
		}
		if resp, err = mk(rng); err != nil {
			if plan != nil {
				plan.abort()
			}
			// 客户端只看到 502，服务端必须留下原因：上游/自定义源各自的失败在这里合并，
			// 没有这条日志就只能靠用户复述「播放失败」来猜是超时、拒绝还是格式不对。
			logf("[online] 取流失败 meta=%s/%s rng=%q: %v", meta.Source, meta.ID, rng, err)
			writeErr(w, 502, "试听失败："+err.Error())
			return
		}
	}
	defer resp.Body.Close()
	if resp.StatusCode >= 400 {
		b, _ := io.ReadAll(io.LimitReader(resp.Body, 4096))
		// 上游明确报错（502/403/404）：按「Go 源 → 自定义源」再各取一次直链
		down := func(rs *http.Response) bool {
			if rs != nil {
				rs.Body.Close()
			}
			return false
		}
		if g3, gerr := goRetry(); gerr == nil && g3.StatusCode < 400 {
			resp.Body.Close()
			resp = g3
			defer resp.Body.Close() // 上面那条 defer 绑的是旧 body
		} else {
			_ = down(g3)
			if gerr != nil {
				goErr = gerr
			}
			if r2, lerr := lxRetry(); lerr == nil && r2.StatusCode < 400 {
				resp.Body.Close()
				resp = r2
				defer resp.Body.Close()
			} else {
				_ = down(r2)
				if lerr != nil {
					lxErr = lerr
				}
			}
		}
		// 三步全挂时再等并行跨源结果：网易云 VIP 曲在别的源上一般都能播。
		if resp.StatusCode >= 400 && crossCh != nil {
			select {
			case it := <-crossCh:
				if it != nil {
					if u, _ := it["url"].(string); strings.TrimSpace(u) != "" {
						if host, herr := onlineDirectAllowed(u); herr == nil {
							rawURL, directHost, direct = u, host, true
							resp.Body.Close()
							if plan != nil {
								plan.abort()
							}
							plan = a.teePrepare(meta)
							if r4, e4 := mk(""); e4 == nil && r4.StatusCode < 400 {
								resp = r4
								defer resp.Body.Close()
								goErr = fmt.Errorf("已按歌名换源：%v", it["source"])
								logf("[preview] %s/%s 换源命中 %v", q.Get("source"), q.Get("id"), it["source"])
							}
						}
					}
				}
			case <-time.After(18 * time.Second):
				// 跨源在 20 秒预算内都算有效：等 6 秒就收手会把「慢一点但有」的源判死。
				logf("[preview-cross] %s/%s 等跨源超时（18s），按失败处理", q.Get("name"), q.Get("singer"))
			}
		}
		if resp.StatusCode >= 400 {
			if plan != nil {
				plan.abort()
			}
			detail := []rune(redactBody(strings.TrimSpace(string(b))))
			if len(detail) > 200 {
				detail = detail[:200]
			}
			msg := "源站返回 " + resp.Status + ": " + string(detail)
			if lxErr != nil {
				msg += "；自定义源：" + lxErr.Error()
			}
			if goErr != nil {
				msg += "；Go 源：" + goErr.Error()
			}
			logf("[preview] %s/%s 取链失败: %s", q.Get("source"), q.Get("id"), msg)
			writeErr(w, 502, msg)
			return
		}
	}

	// 续传成功时上游给的是 206 + 后半段；客户端要的是「从头开始的完整流」，
	// 所以先把 .part 里已有的前缀回放给它，再续上尾巴，状态仍是 200。
	resume := plan != nil && plan.PartSize > 0 && resp.StatusCode == http.StatusPartialContent
	var expected int64
	// 客户端拖了进度条，但上游不认 Range（不少源站对直链一律回 200）：
	// 原样透传 200 会让浏览器把整首当成新资源、进度条直接跳回 0，
	// 所以这里自己丢掉前 sliceFrom 字节，回 206 + 正确的 Content-Range。
	slice := proxyOnly && sliceFrom > 0 && resp.StatusCode == http.StatusOK
	sliceSkip := sliceFrom
	if resume {
		expected = parseContentRangeTotal(resp.Header.Get("Content-Range"))
		if ct := resp.Header.Get("Content-Type"); ct != "" {
			w.Header().Set("Content-Type", ct)
		}
		if expected > 0 {
			w.Header().Set("Content-Length", strconv.FormatInt(expected, 10))
		}
		w.Header().Set("Accept-Ranges", "bytes")
		w.Header().Set("Cache-Control", "no-store")
		w.WriteHeader(200)
	} else {
		total := int64(0)
		if v, e := strconv.ParseInt(strings.TrimSpace(resp.Header.Get("Content-Length")), 10, 64); e == nil && v > 0 {
			total = v
		}
		// 上游回了 206，但起点不是我们要的那一段（有些 CDN 会从头给）：同样自己切。
		if proxyOnly && sliceFrom > 0 && resp.StatusCode == http.StatusPartialContent {
			if up := parseContentRangeStart(resp.Header.Get("Content-Range")); up >= 0 && up < sliceFrom {
				slice = true
				sliceSkip = sliceFrom - up
				if t := parseContentRangeTotal(resp.Header.Get("Content-Range")); t > 0 {
					total = t
				}
			}
		}
		if slice && total > 0 && sliceFrom >= total {
			resp.Body.Close()
			w.Header().Set("Content-Range", "bytes */"+strconv.FormatInt(total, 10))
			writeErr(w, 416, "请求的区间超出音频长度")
			return
		}
		for _, h := range []string{"Content-Type", "Content-Length", "Content-Range", "Accept-Ranges"} {
			if slice && (h == "Content-Length" || h == "Content-Range") {
				continue
			}
			if v := resp.Header.Get(h); v != "" {
				w.Header().Set(h, v)
			}
		}
		w.Header().Set("Cache-Control", "no-store")
		if slice {
			w.Header().Set("Accept-Ranges", "bytes")
			if total > 0 {
				w.Header().Set("Content-Range", "bytes "+strconv.FormatInt(sliceFrom, 10)+"-"+
					strconv.FormatInt(total-1, 10)+"/"+strconv.FormatInt(total, 10))
				w.Header().Set("Content-Length", strconv.FormatInt(total-sliceFrom, 10))
			} else {
				w.Header().Set("Content-Range", "bytes "+strconv.FormatInt(sliceFrom, 10)+"-/*")
			}
			w.WriteHeader(http.StatusPartialContent)
		} else {
			w.WriteHeader(resp.StatusCode)
		}
		if plan != nil {
			expected = total
		}
	}

	if plan == nil {
		if slice {
			if n, err := io.CopyN(io.Discard, resp.Body, sliceSkip); err != nil || n != sliceSkip {
				return
			}
		}
		io.Copy(w, resp.Body)
		return
	}
	plan.Ext = teeExtFor(resp.Header.Get("Content-Type"))
	if resume {
		if n := replayPart(w, plan.Part, plan.PartSize); n != plan.PartSize {
			plan.abort() // 本地 .part 读不全（被清或损坏），这次就不落盘。
			return
		}
	}
	res := a.teePreview(w, resp.Body, plan, expected)
	if res.Promoted {
		logf("[tee] %s - %s 已转正：%s，%d 字节", plan.Meta.Name, plan.Meta.Singer, res.Final, res.Wrote)
	} else if res.Enabled && res.Reason != "" {
		logf("[tee] %s - %s 未转正：%s", plan.Meta.Name, plan.Meta.Singer, res.Reason)
	}
}

func (a *API) handleOnlinePlaylist(w http.ResponseWriter, r *http.Request) {
	if !a.onlineOrFail(w) {
		return
	}
	raw := strings.TrimSpace(r.URL.Query().Get("url"))
	if raw == "" {
		raw = strings.TrimSpace(r.URL.Query().Get("id"))
	}
	if raw == "" {
		writeErr(w, 400, "缺少歌单链接或 id")
		return
	}
	q := url.Values{}
	q.Set("url", raw)
	if s := r.URL.Query().Get("source"); s != "" {
		q.Set("source", s)
	}
	var out map[string]any
	if err := a.online.do(r.Context(), "GET", "/playlist", q, nil, &out); err != nil {
		writeErr(w, 502, "歌单解析失败："+err.Error())
		return
	}
	writeJSON(w, 200, out)
}

func (a *API) handleOnlineLyric(w http.ResponseWriter, r *http.Request) {
	if !a.onlineOrFail(w) {
		return
	}
	q := url.Values{}
	for _, k := range []string{"source", "id", "name", "singer", "album"} {
		if v := r.URL.Query().Get(k); v != "" {
			q.Set(k, v)
		}
	}
	st := a.db.Settings()
	q.Set("prefer_source", st.PreferSource)
	q.Set("prefer_format", st.PreferFormat)
	// 歌词源：前端选了具体源就透传（sidecar 会优先用该源查词），auto 交给默认顺序。
	// 前端没带 prefer 时用设置页的「歌词源优先」，两处都是 auto/空 才不加参数。
	prefer := lyricPrefer(r.URL.Query().Get("prefer"))
	if prefer == "" {
		prefer = lyricPrefer(st.LyricPrefer)
	}
	if prefer != "" {
		q.Set("prefer", prefer)
	}
	if v := r.URL.Query().Get("stoken"); v != "" {
		q.Set("token", v)
	}
	if q.Get("token") == "" && q.Get("source") == "" {
		writeErr(w, 400, "缺少 stoken 或 source")
		return
	}
	var out map[string]any
	if err := a.online.do(r.Context(), "GET", "/lyric", q, nil, &out); err != nil {
		writeErr(w, 502, "取歌词失败："+err.Error())
		return
	}
	writeJSON(w, 200, out)
}

// handleOnlineSearchStream 把 sidecar 的 NDJSON 边收边转给浏览器。
// 哪个源先返回就先显示，不必等最慢的源（QQ/酷狗经常拖到 25s）。
func (a *API) handleOnlineSearchStream(w http.ResponseWriter, r *http.Request) {
	if !a.onlineOrFail(w) {
		return
	}
	q := searchKeyword(r)
	if q == "" {
		writeErr(w, 400, "缺少搜索关键词")
		return
	}
	// 流式响应统一过一层 NDJSON 改写器（Go 源与 sidecar 协议一致，写一份两边都生效）：
	// ① 补封面——sidecar 的 netease/第三方条目常常没有 cover；② 匹配方式不是「智能」时重排。
	mw := &matchStreamWriter{w: w, ctx: r.Context(), q: q, mode: parseMatchMode(r.URL.Query().Get("match"))}
	defer mw.tail()
	dst := http.ResponseWriter(mw)
	// 流式接口同样先走 Go 源：边搜边写 NDJSON，协议与 sidecar 完全一致，前端无需改。
	// streamGoSearch 在拿到第一条结果前不落笔，所以没结果时还能退回下面的 sidecar。
	// 勾选的源里混着 Go 没有的（5sing / joox 等）时，Go 先吃自己能干的那部分，
	// 剩下的源再交给 sidecar 补齐 —— 不再因为一个陌生源把整轮搜索推给 sidecar。
	var rest []string
	if onlineGoEnabled() {
		names, leftover := goSearchPlanSplit(r.URL.Query().Get("sources"))
		rest = leftover
		if len(names) > 0 && a.streamGoSearch(r.Context(), dst, q, a.goSearchOpts(r), names) {
			if len(rest) > 0 {
				a.proxySearchStream(r, dst, q, strings.Join(rest, ","))
			}
			return
		}
	}
	a.proxySearchStream(r, dst, q, r.URL.Query().Get("sources"))
	return
}

// proxySearchStream 把 sidecar 的 /search/stream 原样转发到前端（NDJSON 逐行透传）。
// 已经写过响应头时不再重复写，避免 "superfluous WriteHeader" 刷日志。
func (a *API) proxySearchStream(r *http.Request, dst http.ResponseWriter, q, sourcesCSV string) {
	params := url.Values{}
	params.Set("q", q)
	if sourcesCSV != "" {
		params.Set("sources", sourcesCSV)
	}
	if l := r.URL.Query().Get("limit"); l != "" {
		params.Set("limit", l)
	}
	req, err := http.NewRequestWithContext(r.Context(), "GET", a.online.base+"/search/stream?"+params.Encode(), nil)
	if err != nil {
		writeErr(dst, 500, "构造搜索请求失败")
		return
	}
	if a.online.token != "" {
		req.Header.Set("Authorization", "Bearer "+a.online.token)
	}
	resp, err := streamClient.Do(req)
	if err != nil {
		logf("[online] 搜索请求失败 %s: %v", req.URL.Redacted(), err)
		writeErr(dst, 502, "搜索失败："+err.Error())
		return
	}
	defer resp.Body.Close()
	if resp.StatusCode >= 400 {
		b, _ := io.ReadAll(io.LimitReader(resp.Body, 4096))
		logf("[online] 搜索上游 %s 返回 %s: %s", req.URL.Redacted(), resp.Status, strings.TrimSpace(string(b)))
		writeErr(dst, 502, "在线服务返回 "+resp.Status+": "+strings.TrimSpace(string(b)))
		return
	}
	if dst.Header().Get("Content-Type") == "" {
		dst.Header().Set("Content-Type", "application/x-ndjson; charset=utf-8")
		dst.Header().Set("Cache-Control", "no-store")
		dst.Header().Set("X-Accel-Buffering", "no")
		dst.WriteHeader(200)
	}
	flusher, _ := dst.(http.Flusher)
	buf := make([]byte, 8<<10)
	for {
		n, rerr := resp.Body.Read(buf)
		if n > 0 {
			if _, werr := dst.Write(buf[:n]); werr != nil {
				return
			}
			if flusher != nil {
				flusher.Flush()
			}
		}
		if rerr != nil {
			return
		}
	}
}

func (a *API) handleOnlinePlaylistSearch(w http.ResponseWriter, r *http.Request) {
	if !a.onlineOrFail(w) {
		return
	}
	q := strings.TrimSpace(r.URL.Query().Get("q"))
	if q == "" {
		writeErr(w, 400, "缺少歌单关键词")
		return
	}
	params := url.Values{}
	params.Set("q", q)
	if l := r.URL.Query().Get("limit"); l != "" {
		params.Set("limit", l)
	}
	if s := r.URL.Query().Get("source"); s != "" {
		params.Set("source", s)
	}
	var out map[string]any
	if err := a.online.do(r.Context(), "GET", "/playlist/search", params, nil, &out); err != nil {
		writeErr(w, 502, "歌单搜索失败："+err.Error())
		return
	}
	writeJSON(w, 200, out)
}

// handleOnlineResolve 把歌单里的 (source,id) 换成带 token 的可播条目。
// 歌单接口只给元数据，试听/下载前必须先 resolve 一次。
func (a *API) handleOnlineResolve(w http.ResponseWriter, r *http.Request) {
	q := url.Values{}
	for _, k := range []string{"source", "id", "name", "singer", "album"} {
		if v := r.URL.Query().Get(k); v != "" {
			q.Set(k, v)
		}
	}
	st := a.db.Settings()
	q.Set("prefer_source", st.PreferSource)
	q.Set("prefer_format", st.PreferFormat)
	// 音质：显式传参优先，没传就跟随设置里的偏好格式；auto 交给源站自己挑。
	if quality := qualityParam(r.URL.Query().Get("quality")); quality != "" {
		q.Set("quality", quality)
	} else if v := qualityParam(st.PreferFormat); v != "" {
		q.Set("quality", v)
	}
	if v := r.URL.Query().Get("stoken"); v != "" {
		q.Set("token", v)
	}
	if q.Get("source") == "" && q.Get("token") == "" {
		writeErr(w, 400, "缺少 source 或 stoken")
		return
	}
	// exclude：客户端发现某个源只给了试听片段（时长明显短于列表里的时长）后重解析用，
	// 跳过这个源的本源取链，直接走别的源。
	exclude := strings.TrimSpace(r.URL.Query().Get("exclude"))

	// LX 自定义源优先：用户在「自定义源」里给这个 source 启用了脚本时，先用脚本取链。
	// 脚本失败不阻断，记下原因继续走 Go 源 → 跨源 → sidecar，最终条目里带 lx_error。
	//
	// 注意这里**不能**按 q.Get("token") 是否为空来跳过：歌单/搜索条目普遍带着 sidecar
	// 的 stoken 进来，早先带了 token 就不试脚本，于是「洛雪优先」在歌单里等于没生效，
	// 一路落到 sidecar 拿到 502。stoken 只对 sidecar 有意义，跟脚本取链无关。
	var lxErr error
	if a.lx != nil && exclude != q.Get("source") {
		if src := lxSourceKey(q.Get("source")); src != "" {
			if _, _, on := a.lx.enabledFor(src); on {
				ctx, cancel := context.WithTimeout(r.Context(), 20*time.Second)
				item, err := a.lxResolveItem(ctx, lxResolveInput{
					Source:   q.Get("source"),
					ID:       q.Get("id"),
					Name:     q.Get("name"),
					Singer:   q.Get("singer"),
					Album:    q.Get("album"),
					Interval: atoiTrim(r.URL.Query().Get("interval")),
					Quality:  q.Get("quality"),
				})
				cancel()
				if err == nil {
					a.fillLinkMeta(r.Context(), item)
					a.maybeAutoSavePreview(r.Context(), item, q)
					writeJSON(w, 200, map[string]any{"item": item})
					return
				}
				lxErr = err
				logf("[lx] %s/%s 自定义源取链失败，落回原链路：%v", q.Get("source"), q.Get("id"), err)
			}
		}
	}

	// Go 源优先：这些源的直链只有本进程会解析，sidecar 那边要么没这个源，
	// 要么走的是第三方中转，返回的多半是另一首歌。解析成功直接回条目。
	var goErr error
	if onlineGoEnabled() && q.Get("token") == "" && exclude != q.Get("source") {
		if _, ok := goResolvable(q.Get("source")); ok {
			ctx, cancel := context.WithTimeout(r.Context(), 15*time.Second)
			item, err := a.goResolveItem(ctx, q.Get("source"), q.Get("id"), q.Get("name"), q.Get("singer"))
			cancel()
			if err == nil {
				a.fillLinkMeta(r.Context(), item)
				item = lxAttach(item, lxErr)
				a.maybeAutoSavePreview(r.Context(), item, q)
				writeJSON(w, 200, map[string]any{"item": item})
				return
			}
			goErr = err
		}
	}

	// 跨源兜底：本源解析不出来（网易云 VIP / 已下架最常见）就按歌名去别的源找
	// 一首同名可播版本。sidecar 对这类条目要九秒才回一个没有直链的 token，所以两边
	// 并行跑、谁先给出可播直链用谁——点一下「试听」不该干等十几秒。
	type crossRes struct {
		item map[string]any
		err  error
	}
	var crossCh chan crossRes
	crossOpt := a.crossOptionsOf()
	if onlineGoEnabled() && crossOpt.Enabled && strings.TrimSpace(q.Get("name")) != "" {
		crossCh = make(chan crossRes, 1)
		crossName, crossSinger, crossSource := q.Get("name"), q.Get("singer"), q.Get("source")
		if exclude != "" {
			crossSource = exclude
		}
		go func() {
			// panic 也要回一个结果，否则 waitCross 只能等到预算耗尽才走原路。
			defer func() {
				if rec := recover(); rec != nil {
					logPanic("cross-resolve", rec)
					crossCh <- crossRes{err: fmt.Errorf("兜底解析异常")}
				}
			}()
			// 浏览器可能提前断开，兜底解析不该被这个取消连带掐掉
			cctx, cancel := context.WithTimeout(context.WithoutCancel(r.Context()), crossOpt.Budget+5*time.Second)
			defer cancel()
			it, err := a.goResolveCrossSource(cctx, crossOpt, crossName, crossSinger, crossSource)
			crossCh <- crossRes{item: it, err: err}
		}()
	}
	// waitCross 在给定预算内取并行兜底结果；超时/失败回 false，让调用方走原路。
	waitCross := func(wait time.Duration, reason string) (map[string]any, bool) {
		if crossCh == nil {
			return nil, false
		}
		select {
		case res := <-crossCh:
			if res.err != nil || res.item == nil {
				return nil, false
			}
			res.item["note"] = reason
			return res.item, true
		case <-time.After(wait):
			return nil, false
		}
	}
	writeCross := func(item map[string]any) {
		a.maybeAutoSavePreview(r.Context(), item, q)
		writeJSON(w, 200, map[string]any{"item": lxAttach(item, lxErr), "fallback": true})
	}

	// 大多数歌名兜底一两秒就有结果：先给它 1.5 秒，命中就不必再等 sidecar 的九秒。
	if item, ok := waitCross(1500*time.Millisecond, "已换源"); ok {
		writeCross(item)
		return
	}

	if !a.onlineOrFail(w) {
		// sidecar 没起来时仍然可播：Go 源解析失败也只是这一首不行，报清楚原因
		if item, ok := waitCross(10*time.Second, "在线服务未启动，已换源"); ok {
			writeCross(item)
			return
		}
		if goErr != nil {
			writeErr(w, 502, "解析歌曲失败："+goErr.Error()+lxErrText(lxErr))
			return
		}
		writeErr(w, 502, "解析歌曲失败：在线服务未启动"+lxErrText(lxErr))
		return
	}
	// 客户端点名跳过这个源（它只给了几十秒的试听片段）：不必再问 sidecar 要同一个源，
	// 直接等跨源结果，等不到就明确告诉前端「只有试听片段」。
	if exclude != "" && exclude == q.Get("source") {
		if item, ok := waitCross(20*time.Second, "当前源只有试听片段，已换源"); ok {
			writeCross(item)
			return
		}
		writeErr(w, 502, "这首在当前源只有试听片段，没找到完整版本"+lxErrText(lxErr))
		return
	}
	var out map[string]any
	if err := a.online.do(r.Context(), "GET", "/resolve", q, nil, &out); err != nil {
		if item, ok := waitCross(10*time.Second, "本源解析失败，已换源"); ok {
			writeCross(item)
			return
		}
		if goErr != nil {
			writeErr(w, 502, "解析歌曲失败："+goErr.Error()+lxErrText(lxErr))
			return
		}
		writeErr(w, 502, "解析歌曲失败："+err.Error()+lxErrText(lxErr))
		return
	}
	// sidecar 有时只回 token 不回直链（源站要 VIP）：这种条目点下载能走 token 代理，
	// 但试听要的是直链，前端会当成「没有可播版本」。这里用并行兜底顶上。
	// 但先验一下「源站到底给的是不是这首」——VIP 拿不到直链时源站会按歌名重搜，
	// 同名不同人的翻唱经常排在第一位，照单全收就会播成别人的版本。
	if item, ok := out["item"].(map[string]any); ok && !resolveItemMatches(q, item) {
		gotName, _ := item["name"].(string)
		gotSinger, _ := item["singer"].(string)
		logf("[online] resolve 版本对不上：要求 %s/%s，源站给 %s/%s", q.Get("name"), q.Get("singer"), gotName, gotSinger)
		if alt, ok2 := waitCross(8*time.Second, "本源给的版本对不上，已换源"); ok2 {
			writeCross(alt)
			return
		}
		writeErr(w, 502, fmt.Sprintf("没找到可播的原版（源站只给了 %s 的版本）%s",
			strings.TrimSpace(gotName+"/"+gotSinger), lxErrText(lxErr)))
		return
	}
	if item, ok := out["item"].(map[string]any); ok {
		if u, _ := item["url"].(string); strings.TrimSpace(u) == "" {
			if alt, ok2 := waitCross(10*time.Second, "源站只给会员版，已换源"); ok2 {
				writeCross(alt)
				return
			}
		}
	}
	if item, ok := out["item"].(map[string]any); ok && lxErr != nil {
		item["lx_error"] = lxErr.Error()
	}
	if item, ok := out["item"].(map[string]any); ok {
		a.maybeAutoSavePreview(r.Context(), item, q)
	}
	writeJSON(w, 200, out)
}

type importTrack struct {
	Source string `json:"source"`
	ID     string `json:"id"`
	Name   string `json:"name"`
	Singer string `json:"singer"`
	Album  string `json:"album"`
	// DurationS 是列表里标注的整首时长（秒）。下载完用它判「是不是只给了试听片段」，
	// 偏短就当场删文件、换下一个源再试，免得把 11 秒的片段当整首歌存进曲库。
	DurationS float64 `json:"duration_s"`
	// Cover 是这条曲目在源站列表里带的封面地址：收藏/导入时存进 Track.OnlineCover，
	// 歌单里的小封面才不是灰占位（虚拟曲目没有本地文件，取不到 CoverKey）。
	Cover string `json:"cover"`
}

// handlePlaylistImport 把在线歌单整单搬进"我的歌单"：
// 后台逐首解析→下载→扫描→建歌单，前端轮询进度。
func (a *API) handlePlaylistImport(w http.ResponseWriter, r *http.Request) {
	if !a.onlineOrFail(w) {
		return
	}
	var in struct {
		Name   string        `json:"name"`
		Tracks []importTrack `json:"tracks"`
		Cover  string        `json:"cover"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 4<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "参数错误")
		return
	}
	if len(in.Tracks) == 0 {
		writeErr(w, 400, "歌单是空的")
		return
	}
	if len(in.Tracks) > 200 {
		in.Tracks = in.Tracks[:200]
	}
	name := strings.TrimSpace(in.Name)
	if name == "" {
		name = "在线歌单"
	}
	user, _ := r.Context().Value(userKey).(string)
	job := &importJob{ID: randomHex(6), Name: name, Total: len(in.Tracks), Running: true, Cover: strings.TrimSpace(in.Cover)}
	importMu.Lock()
	importJobs[job.ID] = job
	importMu.Unlock()

	go func() {
		defer func() {
			if r := recover(); r != nil {
				logPanic("playlist-import", r)
				// 不收尾的话前端进度条会永远停在「导入中」
				importMu.Lock()
				job.Running = false
				if job.Error == "" {
					job.Error = "导入过程中出错，已中止"
				}
				importMu.Unlock()
			}
		}()
		a.runPlaylistImport(job, in.Tracks, user)
	}()
	writeJSON(w, 200, job)
}

func (a *API) handlePlaylistImportStatus(w http.ResponseWriter, r *http.Request) {
	importMu.Lock()
	job := importJobs[r.PathValue("id")]
	var snapshot importJob
	if job != nil {
		snapshot = *job
	}
	importMu.Unlock()
	if job == nil {
		writeErr(w, 404, "任务不存在")
		return
	}
	writeJSON(w, 200, snapshot)
}

// importSourceChain 是「整单加入我的歌单」的取源顺序：先试条目本源，再按可下载性
// 依次试其它源。netease 只在它本身就是本源时试一次——没有登录凭据时它给不出
// 有效下载地址，排在链里只会白白拖慢每一首。
func importSourceChain(origin string) []string {
	origin = strings.ToLower(strings.TrimSpace(origin))
	chain := make([]string, 0, 5)
	if origin != "" {
		chain = append(chain, origin)
	}
	for _, s := range []string{"kuwo", "kugou", "qq", "migu", "qianqian"} {
		if s != origin {
			chain = append(chain, s)
		}
	}
	return chain
}

// importOne 用指定源解析并下载一首，返回实际使用的源、token、封面和 sidecar 结果。
func (a *API) importOne(ctx context.Context, t importTrack, src string) (string, string, string, map[string]any, error) {
	st := a.db.Settings()
	// 这里刻意**不走 /resolve**：resolve 带跨源兜底，常在 1.5 秒内把条目改投到
	// 别的源（netease 最常见），拿回来的 token 就不再属于我们要下载的那个源，
	// sidecar 于是报「没有有效下载地址」。整单导入要的是「这个源能不能下」，
	// 直接按 source+id 让 sidecar 自己去解析更准。
	// 源站列表里带的封面要一路传下去：下载入库后靠它回填 Track.OnlineCover，
	// 否则导入进来的在线曲目在歌单里全是灰占位。
	token, cover, id := "", strings.TrimSpace(t.Cover), t.ID
	body := map[string]any{
		"source": src, "id": id, "token": token,
		"name": t.Name, "singer": t.Singer, "album": t.Album, "cover": cover,
		"prefer_source": src, "prefer_format": st.PreferFormat,
	}
	// 单个源最多等 90 秒：kugou/qq 在源站抽风时会一直不回响应头，
	// 8 分钟的宽容会把整单导入拖成「看起来没反应」。超时就换下一个源。
	dctx, cancel := context.WithTimeout(ctx, 90*time.Second)
	defer cancel()
	var out map[string]any
	if err := a.online.do(dctx, "POST", "/download", nil, body, &out); err != nil {
		return src, token, cover, nil, err
	}
	return src, token, cover, out, nil
}

func (a *API) runPlaylistImport(job *importJob, tracks []importTrack, user string) {
	ctx := context.Background()
	paths := make([]string, 0, len(tracks))

	for _, t := range tracks {
		// 逐源试下载：以前只问一次 /resolve，跨源兜底可能把条目改投到 netease，
		// 而 netease 没登录时只能给「无有效下载地址」，整单就 0 首入库。
		// 现在按「本源 → 其它能下的源」顺序各试一次，谁先成谁算。
		var (
			out   map[string]any
			src   = t.Source
			token string
			cover string
			err   error
		)
		for _, cand := range importSourceChain(t.Source) {
			src, token, cover, out, err = a.importOne(ctx, t, cand)
			if err != nil {
				continue
			}
			if p, _ := out["path"].(string); p != "" {
				if short, dur := a.audioLooksTruncated(ctx, p, t.Name, int(t.DurationS)); short {
					os.Remove(p)
					err = fmt.Errorf("%w: 源站只给了 %.0f 秒的试听片段", errShortClip, dur)
					continue
				}
			}
			break
		}

		importMu.Lock()
		job.Done++
		if err != nil {
			job.Failed++
			if len(job.FailedNames) < 100 {
				job.FailedNames = append(job.FailedNames, t.Name)
			}
			importMu.Unlock()
			a.db.AddDownload(Download{Name: t.Name, Singer: t.Singer, Album: t.Album,
				Source: src, At: nowUnix(), OK: false, Error: err.Error()})
			continue
		}
		importMu.Unlock()

		p, _ := out["path"].(string)
		var size int64
		if v, ok := out["bytes"].(float64); ok {
			size = int64(v)
		}
		a.db.AddDownload(Download{Name: t.Name, Singer: t.Singer, Album: t.Album,
			Source: src, Path: p, Bytes: size, At: nowUnix(), OK: true})
		if p != "" {
			a.enrichDownloaded(p, downloadMeta{
				Source: src, ID: t.ID, Token: token,
				Name: t.Name, Singer: t.Singer, Album: t.Album, Cover: cover,
			})
			paths = append(paths, p)
		}
	}

	// 扫描入库（下载目录在曲库内），等它跑完再按路径反查 id
	a.sc.Start()
	deadline := time.Now().Add(5 * time.Minute)
	for a.sc.State().Running && time.Now().Before(deadline) {
		time.Sleep(500 * time.Millisecond)
	}

	ids := make([]string, 0, len(paths))
	for _, p := range paths {
		if id := a.db.TrackIDByPath(p); id != "" {
			ids = append(ids, id)
		}
	}

	name := job.Name
	for i := 2; i < 100; i++ {
		exists := false
		for _, pl := range a.db.Playlists() {
			if pl.Name == name {
				exists = true
				break
			}
		}
		if !exists {
			break
		}
		name = fmt.Sprintf("%s (%d)", job.Name, i)
	}

	pl := a.db.CreatePlaylist(name, user)
	if len(ids) > 0 || job.Cover != "" {
		a.db.UpdatePlaylist(pl.ID, func(p *Playlist) bool {
			p.TrackIDs = append(p.TrackIDs, ids...)
			if p.Cover == "" {
				p.Cover = job.Cover
			}
			return true
		})
	}

	importMu.Lock()
	job.Running = false
	job.PlaylistID = pl.ID
	if len(ids) == 0 {
		job.Error = "没有成功入库的曲目"
	}
	importMu.Unlock()
}

// ---- 删除默认行为 ----

// deleteWithFiles 决定这次删除要不要连磁盘文件一起删。
// 优先级：请求里的 ?files=1 / ?files=0 最明确（前端二次确认弹窗的「连文件删除」
// 就发 files=1）→ 设置页的 deleteMode：file=一起删、lib=只删索引、ask=交给前端问。
// 待接线：api.go 三处 `withFiles := r.URL.Query().Get("files") == "1"`
// 换成 `withFiles := a.deleteWithFiles(r)`。
func (a *API) deleteWithFiles(r *http.Request) bool {
	if r != nil {
		switch strings.ToLower(strings.TrimSpace(r.URL.Query().Get("files"))) {
		case "1", "true", "yes", "on":
			return true
		case "0", "false", "no", "off":
			return false
		}
	}
	switch strings.ToLower(strings.TrimSpace(a.db.Settings().DeleteMode)) {
	case "file":
		return true
	}
	// lib（只删索引）/ ask（让前端先问）都不主动删文件
	return false
}

// ---- merged from online_alt.go ----

// 跨源候选列表：用户在「在线搜歌」里点的某首放不出来（源站失效 / 只有试听片段）时，
// 前端弹一个候选列表让用户自己换源试听。这里只负责把候选找齐、筛干净、排好序，
// 播放/换源动作仍由前端走既有的 /resolve 与 /preview，不在本接口里发。

const (
	// altDefaultLimit 不传 limit 时的默认条数。
	altDefaultLimit = 12
	// altMaxLimit 一次最多回多少条：再多前端弹窗也放不下，白等源站。
	altMaxLimit = 30
	// altBudget 整个 handler 的硬预算。超时也照样回包，把已经拿到的候选交出去。
	altBudget = 12 * time.Second
	// altMinCandidates 去各源问的时候至少按这个量搜：候选要跨源，
	// 搜太少容易被原源的结果占满，换源就失去意义了。
	altMinCandidates = 30
)

// altCleanStr 抹平各源常见的空值写法（"NULL"/"None"/"nan"），统一成空串。
func altCleanStr(v any) string {
	s := strings.TrimSpace(asStr(v))
	switch strings.ToLower(s) {
	case "null", "none", "nan":
		return ""
	}
	return s
}

// altExcludeSet 解析 exclude（逗号分隔，可给多个源），并按别名归一：
// 前端写 exclude=qq 时，Go 侧 gdstudio 返回的 QQ 结果也要一起排掉。
func altExcludeSet(csv string) map[string]bool {
	out := map[string]bool{}
	for _, raw := range strings.Split(csv, ",") {
		name := strings.ToLower(strings.TrimSpace(raw))
		if name == "" {
			continue
		}
		out[name] = true
		if mapped, ok := goSourceAlias[name]; ok {
			out[mapped] = true
		}
	}
	return out
}

// altSourceExcluded 该源是否在 exclude 里（含别名）。
func altSourceExcluded(src string, exclude map[string]bool) bool {
	if len(exclude) == 0 {
		return false
	}
	name := strings.ToLower(strings.TrimSpace(src))
	if exclude[name] {
		return true
	}
	if mapped, ok := goSourceAlias[name]; ok && exclude[mapped] {
		return true
	}
	return false
}

// altRelevant 候选跟用户点的那首歌是否算同一首：
// 歌名主干含查询歌名的主干，或歌名/歌手含查询里的歌手，才留下。
// 归一化用 online_match.go 的 normMatch/titleCore，跟排序口径保持一致。
func altRelevant(m map[string]any, nameCore, nameNorm, singerNorm string) bool {
	rawName := altCleanStr(m["name"])
	title := normMatch(rawName)
	core := titleCore(rawName)
	if nameCore != "" && (strings.Contains(title, nameCore) || strings.Contains(core, nameCore)) {
		return true
	}
	if nameNorm != "" && strings.Contains(title, nameNorm) {
		return true
	}
	if singerNorm != "" {
		if strings.Contains(title, singerNorm) {
			return true
		}
		if strings.Contains(normMatch(altCleanStr(m["singer"])), singerNorm) {
			return true
		}
	}
	return false
}

// altItem 收敛成前端约定的形状：source/id/name/singer/album/cover/duration 一定有，
// size/ext/quality/token 有就原样带上（试听链路与下载都要用）。
func altItem(m map[string]any, score float64) map[string]any {
	out := map[string]any{
		"source":  altCleanStr(m["source"]),
		"id":      altCleanStr(m["id"]),
		"name":    altCleanStr(m["name"]),
		"singer":  altCleanStr(m["singer"]),
		"album":   altCleanStr(m["album"]),
		"cover":   altCleanStr(m["cover"]),
		"ext":     altCleanStr(m["ext"]),
		"quality": altCleanStr(m["quality"]),
	}
	// 部分源把时长写在 interval 上，两份都认
	d := itemNum(m, "duration")
	if d <= 0 {
		d = itemNum(m, "interval")
	}
	if d < 0 {
		d = 0
	}
	out["duration"] = int(d)
	out["size"] = int64(itemNum(m, "size"))
	if t := altCleanStr(m["token"]); t != "" {
		out["token"] = t
	}
	out["_score"] = score
	return out
}

// handleOnlineAlternatives GET /api/online/alternatives —— 跨源候选列表。
// Go 原生源优先，不可用（SY_ONLINE_GO 关了）或一条都没搜到时退回 sidecar。
func (a *API) handleOnlineAlternatives(w http.ResponseWriter, r *http.Request) {
	q := r.URL.Query()
	name := strings.TrimSpace(q.Get("name"))
	if name == "" {
		writeErr(w, 400, "缺少歌名")
		return
	}
	singer := strings.TrimSpace(q.Get("singer"))
	limit := altDefaultLimit
	if v := strings.TrimSpace(q.Get("limit")); v != "" {
		if n, err := strconv.Atoi(v); err == nil && n > 0 {
			limit = n
		}
	}
	if limit > altMaxLimit {
		limit = altMaxLimit
	}
	exclude := altExcludeSet(q.Get("exclude"))

	// 整次请求的硬上限：搜索慢也不拖住前端弹窗，到点就把手上有的交出去。
	ctx, cancel := context.WithTimeout(r.Context(), altBudget)
	defer cancel()

	keyword := strings.TrimSpace(name + " " + singer)
	want := limit * 3
	if want < altMinCandidates {
		want = altMinCandidates
	}

	var raw []any
	// 1) Go 原生源：一次并发问全部源，条目形状跟 sidecar 一致。
	if onlineGoEnabled() {
		if names, ok := goSearchPlan(""); ok {
			opts := a.goSearchOpts(r)
			opts.Limit = want
			if out, hit := a.goSearchAll(ctx, keyword, opts, names); hit {
				if got, ok := out["items"].([]any); ok {
					raw = append(raw, got...)
				}
			}
		}
	}
	// 2) sidecar 兜底：Go 关了或一条都没回来时，照 /api/online/search 的写法再问一次。
	if len(raw) == 0 && a.online != nil {
		params := url.Values{}
		params.Set("q", keyword)
		params.Set("limit", strconv.Itoa(want))
		var out map[string]any
		if err := a.online.do(ctx, "GET", "/search", params, nil, &out); err == nil {
			if got, ok := out["items"].([]any); ok {
				raw = append(raw, got...)
			}
		}
	}

	// 3) 过滤：空 source/id 丢掉、exclude 命中跳过、同一个 source:id 只留一条、
	// 跟这首歌无关的（歌名既不沾查询词主干也不沾歌手）丢掉。
	nameCore := titleCore(name)
	nameNorm := normMatch(name)
	singerNorm := normMatch(singer)
	seen := map[string]bool{}
	filtered := make([]any, 0, len(raw))
	for _, v := range raw {
		m, ok := v.(map[string]any)
		if !ok {
			continue
		}
		src := altCleanStr(m["source"])
		id := altCleanStr(m["id"])
		if src == "" || id == "" {
			continue
		}
		if altSourceExcluded(src, exclude) {
			continue
		}
		key := strings.ToLower(src) + ":" + id
		if seen[key] {
			continue
		}
		if !altRelevant(m, nameCore, nameNorm, singerNorm) {
			continue
		}
		seen[key] = true
		filtered = append(filtered, m)
	}

	// 4) 排序：复用搜索页的智能匹配，好的排前面（同时会把明显不相关的再筛一遍）。
	ranked := rankOnlineItems(filtered, name, parseMatchMode(""))

	// 5) 字段补全 + 截断到 limit。
	items := make([]any, 0, len(ranked))
	for _, v := range ranked {
		m, ok := v.(map[string]any)
		if !ok {
			continue
		}
		items = append(items, altItem(m, itemNum(m, "_score")))
		if len(items) >= limit {
			break
		}
	}

	// 6) 封面兜底：只补缺封面的前 limit 条，预算 4s，查不到就留空（前端显占位）。
	payload := map[string]any{"items": items}
	backfillCovers(ctx, payload, limit, 4*time.Second)

	writeJSON(w, 200, map[string]any{"items": items, "count": len(items)})
}

// ---- merged from online_cover.go ----

// asStr 把 map 里的任意值读成字符串（在线结果是 map[string]any，类型不统一）。
func asStr(v any) string {
	switch x := v.(type) {
	case string:
		return x
	case nil:
		return ""
	default:
		return fmt.Sprint(x)
	}
}

// 结果封面兜底：有些源（第三方站点、酷我的部分条目）搜索响应里没有封面字段，
// 榜单里就只剩一个 ♪ 占位。这里对缺封面的条目做一次有上限的反查：
// 只在条目自带歌名/歌手时尝试，最多 max 条、4 路并发、整体 6 秒预算，
// 查不到就保持空串（前端仍然显示占位，不阻塞列表）。
func backfillCovers(ctx context.Context, out map[string]any, max int, budget time.Duration) {
	if out == nil || max <= 0 {
		return
	}
	items, ok := out["items"].([]any)
	if !ok {
		return
	}
	// 先把要补的下标挑出来，避免持有锁做网络请求
	var todo []map[string]any
	for _, it := range items {
		m, ok := it.(map[string]any)
		if !ok {
			continue
		}
		if cv, _ := m["cover"].(string); strings.TrimSpace(cv) != "" {
			continue
		}
		if strings.TrimSpace(asStr(m["name"])) == "" {
			continue
		}
		todo = append(todo, m)
		if len(todo) >= max {
			break
		}
	}
	if len(todo) == 0 {
		return
	}

	if budget <= 0 {
		budget = 6 * time.Second
	}
	bctx, cancel := context.WithTimeout(ctx, budget)
	defer cancel()
	sem := make(chan struct{}, 4)
	var wg sync.WaitGroup
	for _, m := range todo {
		wg.Add(1)
		sem <- struct{}{}
		go func(m map[string]any) {
			defer wg.Done()
			defer func() { <-sem }()
			defer recoverG("online-cover")
			name := asStr(m["name"])
			singer := asStr(m["singer"])
			if c := goCoverLookup(bctx, name, singer); c != "" {
				m["cover"] = c
			}
		}(m)
	}
	wg.Wait()
}

// ---- merged from online_cross.go ----

// crossOptions 跨源兜底的运行参数，来自设置页（crossOff / crossOrder / sourceTimeout）。
type crossOptions struct {
	Enabled bool
	Order   []string
	Budget  time.Duration
}

// crossOptionsOf 把设置翻译成兜底参数；关闭时 Enabled=false，调用方直接跳过。
func (a *API) crossOptionsOf() crossOptions {
	st := a.db.Settings()
	order := sanitizeCrossOrder(st.CrossOrder)
	budget := time.Duration(st.SourceTimeout) * time.Second
	if budget < 3*time.Second {
		budget = 3 * time.Second
	}
	// 多源串行搜索，单源预算太短会全军覆没：至少留出「源数 × 单源预算」的一半
	if b := time.Duration(len(order)) * budget / 2; b > budget {
		budget = b
	}
	if budget > 30*time.Second {
		budget = 30 * time.Second
	}
	return crossOptions{Enabled: !st.CrossOff, Order: order, Budget: budget}
}

// crossNameCore 取歌名主干：「游京 (奋斗进行曲)」→「游京」，「弱水三千(0.8xDJ版)」→「弱水三千」。
// 歌单里常有 DJ 版/翻唱版后缀，主干相同就算同一首，附加信息交给排序。
func crossNameCore(name string) string {
	s := strings.TrimSpace(name)
	if s == "" {
		return ""
	}
	if i := strings.IndexAny(s, "(（[【"); i > 0 {
		s = s[:i]
	}
	if i := strings.IndexAny(s, " -—–"); i > 0 {
		s = s[:i]
	}
	return normCrossText(s)
}

// normCrossText 只留字母数字与汉字，统一小写：便于跨源比较，避免空格/符号差异。
func normCrossText(s string) string {
	var b strings.Builder
	for _, r := range strings.ToLower(s) {
		if unicode.IsLetter(r) || unicode.IsDigit(r) {
			b.WriteRune(r)
		}
	}
	return b.String()
}

// crossNameMatch 候选歌名是否值得解析：主干必须出现在候选里，且不能是明显的短试听段。
func crossNameMatch(want string, cand sources.Song) bool {
	core := crossNameCore(want)
	if core == "" {
		return false
	}
	got := normCrossText(cand.Name)
	if got == "" || !strings.Contains(got, core) {
		return false
	}
	// 45 秒以内基本是试听片段，别拿它当整首
	if cand.Duration > 0 && cand.Duration < 45 {
		return false
	}
	return true
}

// singerTokens 把歌手串拆成可比较的片段：去掉括号里的补充说明，按常见分隔符切开，
// 只留字母数字和汉字（"周杰伦&温岚" → ["周杰伦" "温岚"]）。
func singerTokens(s string) []string {
	s = strings.TrimSpace(strings.ToLower(s))
	if i := strings.IndexAny(s, "(（["); i > 0 {
		s = s[:i]
	}
	r := strings.NewReplacer("、", "/", "&", "/", "，", "/", ",", "/", ";", "/", "；", "/",
		" feat. ", "/", " feat ", "/", " ft. ", "/", " ft ", "/", " x ", "/", "×", "/")
	out := make([]string, 0, 4)
	for _, part := range strings.Split(r.Replace(s), "/") {
		t := normCrossText(part)
		if t == "" || t == "群星" || t == "variousartists" || t == "unknown" {
			continue
		}
		out = append(out, t)
	}
	return out
}

// crossSingerMatch 候选歌手与原始歌手是否算同一拨人：只要有一对片段互为子串就算。
// 原歌手或候选歌手为空时放行——合辑条目的歌手字段普遍是空的，硬卡会把可用版本全挡掉。
func crossSingerMatch(want string, cand sources.Song) bool {
	w := singerTokens(want)
	if len(w) == 0 {
		return true
	}
	got := singerTokens(cand.Singer)
	if len(got) == 0 {
		return true
	}
	for _, g := range got {
		for _, x := range w {
			if strings.Contains(g, x) || strings.Contains(x, g) {
				return true
			}
		}
	}
	return false
}

// resolveItemMatches 判断源站回来的条目到底是不是用户点的那首。
// 同源同 id 直接算命中；id 变了（换源兜底、源站按歌名重查）就退回比歌名主干和歌手。
// 网易云这类「VIP 拿不到直链 → 源站按歌名重搜」的链路很容易搜到别人翻唱，
// 以前是照单全收，播出来就是「点了这首放了那首」。
func resolveItemMatches(q url.Values, item map[string]any) bool {
	if item == nil {
		return false
	}
	gotID, _ := item["id"].(string)
	gotSrc, _ := item["source"].(string)
	wantID, wantSrc := q.Get("id"), q.Get("source")
	if gotID != "" && wantID != "" && gotID == wantID && (gotSrc == "" || wantSrc == "" || gotSrc == wantSrc) {
		return true
	}
	gotName, _ := item["name"].(string)
	if strings.TrimSpace(gotName) == "" {
		return true // 字段缺失时不做判断，避免把正常结果误杀
	}
	core := crossNameCore(q.Get("name"))
	if core != "" && !strings.Contains(normCrossText(gotName), core) {
		return false
	}
	gotSinger, _ := item["singer"].(string)
	return crossSingerMatch(q.Get("singer"), sources.Song{Singer: gotSinger})
}

// extraCrossSources 不在设置页里、但跨源兜底值得一问的源：twot58 是第三方站点
// （HTML 抓取，慢一点），胜在曲库杂、DJ 版/翻唱版齐，网易云会员曲在那边常有完整版。
var extraCrossSources = []string{"twot58"}

// goResolveCrossSource 本源拿不到直链时（网易云 VIP/下架最常见），按歌名去别的源
// 找一首同名可播版本。歌单条目只有元数据，缺的正是这一步。
func (a *API) goResolveCrossSource(ctx context.Context, opt crossOptions, name, singer, exclude string) (map[string]any, error) {
	if !opt.Enabled {
		return nil, errors.New("跨源兜底已在设置里关闭")
	}
	core := crossNameCore(name)
	if core == "" {
		return nil, errors.New("缺少歌名，无法跨源找替代版本")
	}
	kw := strings.TrimSpace(name + " " + singer)
	budget := opt.Budget
	if budget <= 0 {
		budget = 15 * time.Second
	}
	cctx, cancel := context.WithTimeout(ctx, budget)
	defer cancel()

	var cands []sources.Song
	nameOnly := 0 // 只对上歌名、歌手对不上的候选：有可播版本但不能自动顶上
	// 先按「完整歌名 + 歌手」搜一遍；全落空再只按歌名主干重搜一次。
	// 例：网易云的《游京 (奋斗进行曲)》在别的源上叫《游京》，带括注搜不到，
	// 只搜主干立刻能找到同一个歌手的版本——不重搜这一遍，VIP 曲就只能干看着。
	// 设置里可选的是「主流六源」，但第三方站点也有不少完整版（twot58 上连
	// 《弱水三千 (0.8x|DJ苏熠鸣版)》原唱都在）。跨源兜底本来就只在别的源都失败时
	// 才跑，顺手把这几个补进来，不为省一次搜索让用户白等一句「没找到」。
	order := append(append([]string{}, opt.Order...), extraCrossSources...)
	for round, query := range []string{kw, strings.TrimSpace(core + " " + singer)} {
		// 第一轮拿到候选**不能**就此收手：先搜回来的往往是同一个源上的试听/付费
		// 版本，真正有直链的同名版本要靠第二轮的主干名才搜得到。
		if round == 1 && strings.TrimSpace(query) == strings.TrimSpace(kw) {
			break
		}
		if err := cctx.Err(); err != nil {
			break
		}
		// 各源并行搜：串行搜七个源，光搜索就要十几秒，播放器等不起；
		// 并行之后整轮只花最慢那一个源的时间（twot58 是 HTML 抓取，最慢约 5 秒）。
		var mu sync.Mutex
		var wg sync.WaitGroup
		for _, src := range order {
			if exclude != "" && src == exclude {
				continue
			}
			wg.Add(1)
			go func(src string) {
				defer wg.Done()
				for _, s := range onlineGoSearch(cctx, query, 8, src) {
					if s.Source != src || !crossNameMatch(name, s) {
						continue
					}
					// 同名不同人（翻唱、DJ 版挂别人名下）不能当原曲顶上。
					if !crossSingerMatch(singer, s) {
						mu.Lock()
						nameOnly++
						mu.Unlock()
						continue
					}
					mu.Lock()
					if len(cands) < 24 {
						cands = append(cands, s)
					}
					mu.Unlock()
				}
			}(src)
		}
		wg.Wait()
	}
	if len(cands) == 0 {
		if nameOnly > 0 {
			return nil, fmt.Errorf("其他源只有别的歌手的同名曲（%d 个），没自动替换", nameOnly)
		}
		return nil, errors.New("其他源也没有这首歌")
	}
	// 候选按源优先级排队：twot58 这类「杂牌站」命中率最高（酷我/咪咕的候选常常
	// 只有试听或干脆取不到链，白占 ResolveFirst 的前几个名额）。
	prio := func(src string) int {
		for i, s := range extraCrossSources {
			if s == src {
				return i
			}
		}
		return len(extraCrossSources)
	}
	sort.SliceStable(cands, func(i, j int) bool { return prio(cands[i].Source) < prio(cands[j].Source) })
	song, link, err := sources.ResolveFirst(cctx, dedupeCandidates(cands), 8)
	if err != nil {
		// Go 原生解析器只认自己的取链方式，酷狗/酷我上有不少曲目它拿不到
		// （试听、付费、接口改了），但自定义源脚本能换出可播直链。
		// 例：《弱水三千 (0.8x|DJ苏熠鸣版)》酷狗 Go 源报 no downloadable url，
		// 脚本 fish_music 却给了酷我 CDN 的 flac。这里对排在前面的候选再走一趟脚本。
		if item := a.lxResolveCandidates(ctx, dedupeCandidates(cands), 5); item != nil {
			item["fallback"] = true
			return item, nil
		}
		return nil, err
	}
	item := goSongItem(song)
	item["url"] = link
	item["direct"] = true
	item["fallback"] = true
	return item, nil
}

// lxResolveCandidates 对跨源候选逐个问自定义源脚本，返回第一条真能播的直链。
// 只试前 limit 条、每条 6 秒：候选池是按「歌名+歌手」筛过的，前面的最可能是原唱。
func (a *API) lxResolveCandidates(ctx context.Context, cands []sources.Song, limit int) map[string]any {
	if a.lx == nil || len(cands) == 0 {
		return nil
	}
	if limit > len(cands) {
		limit = len(cands)
	}
	for _, s := range cands[:limit] {
		if err := ctx.Err(); err != nil {
			return nil
		}
		if _, _, on := a.lx.enabledFor(lxSourceKey(s.Source)); !on {
			continue
		}
		cctx, cancel := context.WithTimeout(ctx, 6*time.Second)
		item, err := a.lxResolveItem(cctx, lxResolveInput{
			Source: s.Source,
			ID:     s.ID,
			Name:   s.Name,
			Singer: s.Singer,
		})
		cancel()
		if err != nil {
			continue
		}
		u := strings.TrimSpace(asStr(item["url"]))
		if u == "" {
			continue
		}
		if _, herr := onlineDirectAllowed(u); herr != nil {
			continue
		}
		if rerr := a.lxLinkReachable(ctx, u); rerr != nil {
			continue
		}
		logf("[cross] %s 由脚本 %v 换出直链：%s", s.Name, item["lx_script"], u[:min(len(u), 60)])
		item["url"] = u
		item["direct"] = true
		return item
	}
	return nil
}

// ---- merged from online_go.go ----

// 这一层把 sources 包的 Go 原生音源接进现有的在线链路：
// 搜索/取直链先走 Go，sidecar 只在 Go 全空、或没覆盖到用户勾选的源时兜底。
// 开关 SY_ONLINE_GO=0/false/off 可一键退回原来的纯 sidecar 行为，便于对照排障。

// onlineGoEnabled Go 原生音源总开关，默认开。
func onlineGoEnabled() bool {
	switch strings.ToLower(strings.TrimSpace(os.Getenv("SY_ONLINE_GO"))) {
	case "0", "false", "off", "no":
		return false
	}
	return true
}

// goSourceAlias 前端源名 → 本包实现名。
// gdstudio 自己聚合了 tencent/joox 两个根，所以能顶前端的 QQ 与 JOOX；
// 其余没实现的名字一律视为「Go 覆盖不到」，交给 sidecar，避免悄悄少返回一个源。
var goSourceAlias = map[string]string{
	"qq":      "gdstudio",
	"tencent": "gdstudio",
	"joox":    "gdstudio",
}

// goSearchPlan 把请求里勾选的源换算成本包能查的列表。
// 只要有一个源 Go 覆盖不到就整体返回 false：宁可整次走 sidecar，也不能让用户勾的源无声消失。
func goSearchPlan(csv string) ([]string, bool) {
	csv = strings.TrimSpace(csv)
	if csv == "" {
		names := sources.Names()
		return names, len(names) > 0
	}
	var out []string
	seen := map[string]bool{}
	for _, raw := range strings.Split(csv, ",") {
		name := strings.ToLower(strings.TrimSpace(raw))
		if name == "" {
			continue
		}
		if mapped, ok := goSourceAlias[name]; ok {
			name = mapped
		}
		if _, ok := sources.Get(name); !ok {
			return nil, false
		}
		if !seen[name] {
			seen[name] = true
			out = append(out, name)
		}
	}
	return out, len(out) > 0
}

// goSourceTimeout 单源超时来自设置页；老库/异常值统一回落 8s。
func (a *API) goSourceTimeout() time.Duration {
	d := time.Duration(a.db.Settings().SourceTimeout) * time.Second
	if d <= 0 {
		d = 8 * time.Second
	}
	return d
}

// goSearchOpts 把设置页的「单源条数 / 单源超时」翻译成 sources 包的检索参数。
func (a *API) goSearchOpts(r *http.Request) sources.SearchOpts {
	return sources.SearchOpts{Limit: a.goSearchLimit(r), Timeout: a.goSourceTimeout()}
}

// goSearchPlanSplit 把前端勾选的源拆成两拨：Go 能直连的、只能交给 sidecar 的。
// 以前只要勾了 5sing / joox 这类 Go 没有的源，goSearchPlan 就整轮返回 false，
// 整个搜索整体回落到 sidecar —— 又慢又拿不到 netease/第三方站的封面。
func goSearchPlanSplit(csv string) (goNames []string, rest []string) {
	csv = strings.TrimSpace(csv)
	if csv == "" {
		return sources.Names(), nil
	}
	seen := map[string]bool{}
	for _, raw := range strings.Split(csv, ",") {
		name := strings.ToLower(strings.TrimSpace(raw))
		if name == "" {
			continue
		}
		if mapped, ok := goSourceAlias[name]; ok {
			name = mapped
		}
		if _, ok := sources.Get(name); !ok {
			rest = append(rest, name)
			continue
		}
		if !seen[name] {
			seen[name] = true
			goNames = append(goNames, name)
		}
	}
	return goNames, rest
}

// goSearchLimit 单源返回条数取设置里的 sourceLimit（默认 50）。
// 前端显式要更少的条数时按它来（列表只要 20 条就没必要多拿），但绝不会超过设置上限。
func (a *API) goSearchLimit(r *http.Request) int {
	n := a.db.Settings().SourceLimit
	if n <= 0 {
		n = 20
	}
	if v := strings.TrimSpace(r.URL.Query().Get("limit")); v != "" {
		if parsed, err := strconv.Atoi(v); err == nil && parsed > 0 && parsed < n {
			n = parsed
		}
	}
	return n
}

// goSongItem 转成 sidecar /search 的条目形状。
// token 故意留空：前端看到空 token 会先去 /resolve 拿真实 token，走 sidecar 那套试听链路。
func goSongItem(s sources.Song) map[string]any {
	m := map[string]any{
		"source": s.Source,
		"id":     s.ID,
		"name":   s.Name,
		"singer": s.Singer,
		"album":  s.Album,
		"cover":  s.Cover,
		"ext":    "",
		"token":  "",
	}
	if s.Duration > 0 {
		m["duration"] = s.Duration
	}
	// 源里带回来的后缀/音质/文件大小直接透给前端：在线列表要显示「音质 / 大小」两列，
	// 探活还没回来时先有这个也不至于空着。取不到就保持缺省，前端显示「—」。
	if s.Extra != nil {
		if v := strings.TrimSpace(s.Extra["ext"]); v != "" {
			m["ext"] = strings.TrimPrefix(v, ".")
		}
		if v := strings.TrimSpace(s.Extra["quality"]); v != "" {
			m["quality"] = v
		}
		if v := strings.TrimSpace(s.Extra["size"]); v != "" {
			if n, err := strconv.ParseInt(v, 10, 64); err == nil && n > 0 {
				m["size"] = n
			}
		}
	}
	return m
}

// goSearchAll 并发搜 Go 源并拼成与 sidecar 一致的 {items, errors}。
// 第二个返回值 false 表示一条都没有，调用方应回落到 sidecar。
func (a *API) goSearchAll(ctx context.Context, keyword string, opts sources.SearchOpts, names []string) (map[string]any, bool) {
	var mu sync.Mutex
	var all []sources.Song
	errs := make([]map[string]any, 0, len(names))
	sources.SearchAsyncOpts(ctx, keyword, opts, func(name string, songs []sources.Song, err error, _ time.Duration) {
		mu.Lock()
		defer mu.Unlock()
		if err != nil {
			errs = append(errs, map[string]any{"source": name, "error": err.Error()})
			return
		}
		all = append(all, songs...)
	}, names...)
	if len(all) == 0 {
		return nil, false
	}
	// 跨源合并后统一排序，和前端的「相似度优先」预期一致
	sources.Sort(all, keyword)
	items := make([]any, 0, len(all))
	for _, s := range all {
		items = append(items, goSongItem(s))
	}
	return map[string]any{"items": items, "errors": errs}, true
}

// streamGoSearch 直接给浏览器写 NDJSON（协议与 sidecar /search/stream 相同）。
// 第一条结果到手之前一个字节都不写：写过了 200 就再也回不到 sidecar 兜底了。
func (a *API) streamGoSearch(ctx context.Context, w http.ResponseWriter, keyword string, opts sources.SearchOpts, names []string) bool {
	flusher, ok := w.(http.Flusher)
	if !ok {
		return false
	}
	var (
		mu      sync.Mutex
		started bool
		alive   = true
		errs    []map[string]any
	)
	start := time.Now()
	writeLine := func(v any) bool {
		b, err := json.Marshal(v)
		if err != nil {
			return true
		}
		if _, err := w.Write(append(b, '\n')); err != nil {
			return false
		}
		flusher.Flush()
		return true
	}
	sources.SearchAsyncOpts(ctx, keyword, opts, func(name string, songs []sources.Song, err error, took time.Duration) {
		mu.Lock()
		defer mu.Unlock()
		if !alive {
			return
		}
		if err != nil {
			errs = append(errs, map[string]any{"type": "error", "source": name, "error": err.Error()})
			return
		}
		if len(songs) == 0 {
			return
		}
		if !started {
			started = true
			h := w.Header()
			h.Set("Content-Type", "application/x-ndjson; charset=utf-8")
			h.Set("Cache-Control", "no-store")
			h.Set("X-Accel-Buffering", "no")
			w.WriteHeader(200)
		}
		items := make([]any, 0, len(songs))
		for _, s := range songs {
			items = append(items, goSongItem(s))
		}
		alive = writeLine(map[string]any{"type": "source", "source": name, "items": items, "ms": took.Milliseconds()})
	}, names...)
	if !started {
		return false
	}
	mu.Lock()
	defer mu.Unlock()
	for _, e := range errs {
		if !writeLine(e) {
			break
		}
	}
	writeLine(map[string]any{"type": "done", "ms": time.Since(start).Milliseconds()})
	return true
}

// ---- 下载 ----

// onlineGoSearch 抽成变量：生产就是 sources.SearchAll，测试靠它隔离真实源站。
var onlineGoSearch = sources.SearchAll

// dedupeCandidates 同 source:id 只留一份；有 Extra 的那份优先——
// 下载请求体里没法带 Extra，靠按歌名重搜出来的候选把 gdstudio 的 root 补回来。
func dedupeCandidates(in []sources.Song) []sources.Song {
	out := make([]sources.Song, 0, len(in))
	at := map[string]int{}
	for _, s := range in {
		if s.Source == "" || s.ID == "" {
			continue
		}
		key := s.Source + ":" + s.ID
		if i, ok := at[key]; ok {
			if len(s.Extra) > len(out[i].Extra) {
				out[i] = s
			}
			continue
		}
		at[key] = len(out)
		out = append(out, s)
	}
	return out
}

// normName 归一化曲名/歌手：小写、去空白与常见标点，用来粗判「是不是同一首」。
// （refMatchKey 是「标题+歌手」的组合键，标题为空时返回空串，不能单用。）
func normName(s string) string {
	return strings.Map(func(r rune) rune {
		switch r {
		case ' ', '\t', '\u3000', '-', '_', '.', '·', '（', '）', '(', ')', '[', ']', '【', '】':
			return -1
		}
		return r
	}, strings.ToLower(strings.TrimSpace(s)))
}

// singerOverlap 判断两组歌手名有没有交集：「吉泽树」对上「吉泽树(退网中)」算命中，
// 「吉泽树」对「DJ筱轩」不算。归一化复用 refMatchKey（小写、去空白与常见标点）。
func singerOverlap(want, got string) bool {
	split := func(s string) []string {
		fields := strings.FieldsFunc(s, func(r rune) bool {
			switch r {
			case '&', ',', '，', '、', '/', ';', '；', '|':
				return true
			}
			return false
		})
		out := make([]string, 0, len(fields))
		for _, f := range fields {
			if k := normName(f); k != "" {
				out = append(out, k)
			}
		}
		return out
	}
	for _, w := range split(want) {
		for _, g := range split(got) {
			if w == g || strings.Contains(g, w) || strings.Contains(w, g) {
				return true
			}
		}
	}
	return false
}

// candMatches 粗校验候选是不是同一首歌：标题归一化后相同或互相包含，
// 且歌手有交集。信息缺失的候选放行（宁可按原名试，也不因字段空把候选全拦掉）。
// 作用：兜底候选里常混进「同名不同人」的翻唱，落盘时会用请求的 meta 命名，
// 存下来就是一首名字对、内容错的歌——这种宁可判失败让用户看见。
func candMatches(meta downloadMeta, s sources.Song) bool {
	name := normName(s.Name)
	if name == "" {
		return true
	}
	want := normName(meta.Name)
	if want != "" && !strings.Contains(want, name) && !strings.Contains(name, want) {
		return false
	}
	if strings.TrimSpace(meta.Singer) == "" || strings.TrimSpace(s.Singer) == "" {
		return true
	}
	return singerOverlap(meta.Singer, s.Singer)
}

// hostOfLink 取直链域名：日志里只留域名，不带 query（直链 token 不能进日志）。
func hostOfLink(link string) string {
	if u, err := url.Parse(link); err == nil {
		return u.Host
	}
	return ""
}

// goDownloadOnline 用 Go 源拿直链并自己落盘，返回与 sidecar /download 同形状的 path/bytes。
// 全部候选失败就把原因原样返回，上层据此退回 sidecar。
func (a *API) goDownloadOnline(ctx context.Context, meta downloadMeta) (map[string]any, error) {
	var primary []sources.Song
	if src := strings.TrimSpace(meta.Source); src != "" && strings.TrimSpace(meta.ID) != "" {
		primary = append(primary, sources.Song{
			Source: src, ID: strings.TrimSpace(meta.ID), Name: meta.Name,
			Singer: meta.Singer, Album: meta.Album, Cover: meta.Cover,
		})
	}
	// 该源启用了 LX 自定义源脚本时同样优先走脚本取链，
	// 保证「试听能播」和「下载能下」用的是同一条链路。
	lxOnly := a.lxOnlyFor(meta.Source)
	if a.lx != nil && len(primary) > 0 {
		if _, _, on := a.lx.enabledFor(lxSourceKey(meta.Source)); on {
			// 15 个脚本串行试，每个都要连自己的上游：预算给到 35s，
			// 否则后半段脚本会被预算饿死（表现为「全部 context deadline exceeded」）。
			lctx, lcancel := context.WithTimeout(ctx, 35*time.Second)
			link, lerr := a.lxLinkFor(lctx, lxResolveInput{
				Source: meta.Source,
				ID:     strings.TrimSpace(meta.ID),
				Name:   meta.Name,
				Singer: meta.Singer,
				Album:  meta.Album,
				// 时长用来判「这条直链是不是 30 秒试听片段」：拿不到时长就不判。
				Interval: meta.Duration,
			})
			lcancel()
			if lerr == nil {
				if out, serr := a.saveDirectLink(ctx, link.URL, meta); serr == nil {
					logf("[download] %s - %s 走自定义源「%s」host=%s", meta.Name, meta.Singer, link.Script.Name, hostOfLink(link.URL))
					return out, nil
				} else if lxOnly {
					// 只用自定义源：直链拿到了却下不动，也不再换别的源重试。
					return nil, serr
				}
			} else if lxOnly {
				return nil, fmt.Errorf("%w：脚本取链失败（%v）", errLXOnly, lerr)
			} else {
				logf("[lx] 下载走自定义源失败，落回 Go 源：%v", lerr)
			}
		}
	}
	if lxOnly {
		// 开关打开但该源一个脚本都没启用：直接说清楚，别悄悄回落到 Go 源。
		return nil, fmt.Errorf("%w：源 %s 没有启用任何脚本", errLXOnly, meta.Source)
	}
	// 先只解析用户点的那一首：主源能出直链就别等跨源重搜，一次下载不该先花 10s 搜索。
	if len(primary) > 0 {
		if _, link, err := sources.ResolveFirstOpts(ctx, primary, 1, a.goSourceTimeout()); err == nil {
			if out, serr := a.saveDirectLink(ctx, link, meta); serr == nil {
				logf("[download] %s - %s 主源直链 %s host=%s", meta.Name, meta.Singer, meta.Source, hostOfLink(link))
				return out, nil
			}
			// 直链拿到却下不动（403/链接过期）也别急着失败，继续走跨源兜底。
		}
	}
	kw := strings.TrimSpace(meta.Name + " " + meta.Singer)
	if kw == "" {
		return nil, fmt.Errorf("%w: Go 源没有候选", sources.ErrNoURL)
	}
	// 跨源兜底：按歌名重搜，酷我挂了还有咪咕/网易，不用让用户自己换源重下。
	// dedupe 保留带 Extra 的那份，gdstudio 的 root 只能从搜索结果里带回来。
	cands := dedupeCandidates(append(primary, onlineGoSearch(ctx, kw, 5)...))
	// 同名不同人的翻唱必须先剔掉：落盘用的是请求 meta 的文件名，混进来就是「名字对、内容错」。
	total := len(cands)
	keptBySinger := cands[:0]
	for _, c := range cands {
		if candMatches(meta, c) {
			keptBySinger = append(keptBySinger, c)
		}
	}
	cands = keptBySinger
	if len(cands) == 0 {
		return nil, fmt.Errorf("候选 %d 个都对不上「%s - %s」，没有可用的备源", total, meta.Name, meta.Singer)
	}
	if len(cands) < total {
		logf("[download] %s - %s 跳过 %d 个同名不同人的候选", meta.Name, meta.Singer, total-len(cands))
	}
	// 候选太多只会拖时间，前 6 个已经覆盖「主源 + 常用备源」
	// 逐个候选试：拿到直链不代表内容完整，源站给「试听片段」时换下一个源。
	var lastErr error
	for try := 0; try < 3 && len(cands) > 0; try++ {
		picked, link, err := sources.ResolveFirstOpts(ctx, cands, 6, a.goSourceTimeout())
		if err != nil {
			if lastErr == nil {
				lastErr = err
			}
			break
		}
		out, serr := a.saveDirectLink(ctx, link, meta)
		if serr == nil {
			logf("[download] %s - %s 兜底命中 %s:%s host=%s", meta.Name, meta.Singer, picked.Source, picked.ID, hostOfLink(link))
			return out, nil
		}
		lastErr = serr
		if !errors.Is(serr, errShortClip) {
			break
		}
		// 这个源只有片段：把它剔掉再来一轮
		kept := cands[:0]
		for _, c := range cands {
			if c.Source != picked.Source {
				kept = append(kept, c)
			}
		}
		cands = kept
	}
	if lastErr == nil {
		lastErr = sources.ErrNoURL
	}
	return nil, lastErr
}

// saveDirectLink 把直链下到 <根>/在线/：先写临时文件再改名，中途断开也不会留半截音频。
func (a *API) saveDirectLink(ctx context.Context, link string, meta downloadMeta) (map[string]any, error) {
	roots := a.db.Roots()
	if len(roots) == 0 {
		return nil, errors.New("没有配置曲库目录")
	}
	dir := filepath.Join(roots[0], "在线")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return nil, err
	}
	if !a.underLibrary(dir) {
		return nil, errors.New("目标目录不在曲库内")
	}

	// 直链要带 UA：不少源对空 UA 直接 403
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, link, nil)
	if err != nil {
		return nil, err
	}
	req.Header.Set("User-Agent", onlineGoUA)
	resp, err := directDownloadHTTP.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	if resp.StatusCode >= 400 {
		return nil, fmt.Errorf("直链返回 %s", resp.Status)
	}
	if ct := strings.ToLower(resp.Header.Get("Content-Type")); strings.HasPrefix(ct, "text/") || strings.Contains(ct, "json") {
		return nil, fmt.Errorf("直链返回的不是音频（%s）", ct)
	}
	// 1GiB 是硬上限：超过就别下，否则 io.LimitReader 会把超长音频悄悄截断后当成成功
	const maxAudioBytes = int64(1) << 30
	if resp.ContentLength > maxAudioBytes {
		return nil, fmt.Errorf("音频过大（%d 字节），超过单文件上限", resp.ContentLength)
	}
	// 有 Content-Length 就报总长，下载页据此画进度条；没有就只显示已下载量。
	task := dlTaskFrom(ctx)
	task.setTotal(resp.ContentLength)

	ext := teeExtFor(resp.Header.Get("Content-Type"))
	if u, perr := url.Parse(link); perr == nil {
		// audioExts 是既有的「后缀 → 格式」表，直接拿来当白名单用
		if e := strings.ToLower(filepath.Ext(u.Path)); audioExts[e] != "" {
			// 源站给了真实后缀就以它为准：Content-Type 常被 CDN 写成 application/octet-stream
			ext = e
		}
	}
	dst := teeUniquePath(dir, teeFileStem(meta), ext)

	// 先写同目录临时文件再改名：中途断开也不会在曲库里留下半截音频
	tmp, err := os.CreateTemp(dir, ".go-dl-*.part")
	if err != nil {
		return nil, err
	}
	tmpName := tmp.Name()
	written, err := io.Copy(dlProgressWriter{w: tmp, t: task}, io.LimitReader(resp.Body, maxAudioBytes))
	cerr := tmp.Close()
	if err == nil {
		err = cerr
	}
	if err != nil {
		os.Remove(tmpName)
		return nil, err
	}
	if written <= 0 {
		os.Remove(tmpName)
		return nil, errors.New("直链没有返回音频数据")
	}
	if written >= maxAudioBytes {
		os.Remove(tmpName)
		return nil, errors.New("音频超过单文件上限，已放弃")
	}
	if err := teeMoveFile(tmpName, dst); err != nil {
		os.Remove(tmpName)
		return nil, err
	}
	// 落到曲库之后再核一次：源站偶尔把「20~30 秒试听片段」当完整音频发过来
	// （酷我/咪咕会员曲常见），搜到的元数据却标着整首时长。留着它用户点播到一半就断，
	// 不如当场删掉、让调用方换下一个候选源。
	if short, dur := a.audioLooksTruncated(ctx, dst, meta.Name, meta.Duration); short {
		os.Remove(dst)
		return nil, fmt.Errorf("%w: 源站只给了 %.0f 秒的试听片段", errShortClip, dur)
	}
	// saved 字段和 sidecar /download 对齐：前端与既有测试都按这个形状判断成功。
	return map[string]any{"saved": true, "path": dst, "bytes": written}, nil
}

// onlineGoUA 与 sources 包内保持一致：源站按 UA 判断是否给直链。
const onlineGoUA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36"

// goCoverLookup 用 Go 音源按歌名找一张封面：搜索结果里的 cover 就是图床原图，
// 代理层会自动带 Referer 去取。sidecar 没配或没给封面时用它兜底。
// goCoverLookup 用默认 8s 预算找封面：online_cover.go 的补全流程走这个入口。
func goCoverLookup(ctx context.Context, name, singer string) string {
	return goCoverLookupWith(ctx, name, singer, 8*time.Second)
}

// goCoverLookupSettings 同 goCoverLookup，但预算跟随设置页的单源超时。
func (a *API) goCoverLookupSettings(ctx context.Context, name, singer string) string {
	return goCoverLookupWith(ctx, name, singer, a.goSourceTimeout())
}

func goCoverLookupWith(ctx context.Context, name, singer string, timeout time.Duration) string {
	kw := strings.TrimSpace(name + " " + singer)
	if kw == "" {
		return ""
	}
	if timeout <= 0 {
		timeout = 8 * time.Second
	}
	cctx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()
	for _, s := range sources.SearchAllOpts(cctx, kw, sources.SearchOpts{Limit: 5, Timeout: timeout}) {
		if s.Cover != "" {
			return s.Cover
		}
	}
	return ""
}

// ---- 试听 ----

// goResolvable 该源是否由本包解析（含别名 qq→gdstudio）。
func goResolvable(source string) (string, bool) {
	name := strings.ToLower(strings.TrimSpace(source))
	if name == "" {
		return "", false
	}
	if mapped, ok := goSourceAlias[name]; ok {
		name = mapped
	}
	if _, ok := sources.Get(name); !ok {
		return "", false
	}
	return name, true
}

// goSourceForAny 把「任何写法的源名」换算成 Go 源名。
// 洛雪脚本用 wy/kg/kw/tx/mg 这类缩写，前端/在线条目也可能写 netease、网易云；
// Go 源注册表认的是 netease/kugou/kuwo/migu/gdstudio/qianqian。
// 不先过这一层，歌单里的歌就会得到「源 wy 没有 Go 解析器」而不去取链。
func goSourceForAny(raw string) (string, bool) {
	if s, ok := goResolvable(raw); ok {
		return s, true
	}
	if k := lxSourceKey(raw); k != "" && k != raw {
		if s, ok := goResolvable(k); ok {
			return s, true
		}
	}
	switch strings.ToLower(strings.TrimSpace(raw)) {
	case "wy", "netease", "网易云", "网易":
		return goResolvable("netease")
	case "kw", "kuwo", "酷我":
		return goResolvable("kuwo")
	case "kg", "kugou", "酷狗":
		return goResolvable("kugou")
	case "tx", "qq", "qq音乐":
		return goResolvable("gdstudio")
	case "mg", "migu", "咪咕":
		return goResolvable("migu")
	case "bd", "qianqian", "千千":
		return goResolvable("qianqian")
	}
	return "", false
}

// goResolveItem 用 Go 源把 (source,id) 或 (name,singer) 换成可直接播的条目。
// 先按 id 直接解析（快），失败再按歌名重搜——歌单里的条目往往只剩元数据。
func (a *API) goResolveItem(ctx context.Context, source, id, name, singer string) (map[string]any, error) {
	src, ok := goResolvable(source)
	if !ok {
		return nil, sources.ErrNoURL
	}
	var cands []sources.Song
	if id != "" {
		cands = append(cands, sources.Song{Source: src, ID: id, Name: name, Singer: singer})
	}
	if len(cands) == 0 || name != "" {
		kw := strings.TrimSpace(name + " " + singer)
		if kw != "" {
			// 重搜时同一个源可能返回别的版本，所以只用本源的候选，别悄悄换源
			for _, s := range onlineGoSearch(ctx, kw, 5, src) {
				if s.Source != src {
					continue
				}
				// 重搜结果要卡歌名+歌手：网易云里同名翻唱一大堆，
				// 不卡就会把「我不难过/李荣浩」当成「我不难过/孙燕姿」播出去。
				if !crossNameMatch(name, s) || !crossSingerMatch(singer, s) {
					continue
				}
				cands = append(cands, s)
			}
		}
	}
	song, link, err := sources.ResolveFirstOpts(ctx, dedupeCandidates(cands), 6, a.goSourceTimeout())
	if err != nil {
		return nil, err
	}
	// 命中之后再过一遍：兜底候选里混进别人翻唱的，宁可报错也不播错的版本。
	if name != "" && (!crossNameMatch(name, song) || !crossSingerMatch(singer, song)) {
		return nil, fmt.Errorf("本源只找到别的版本（%s/%s）", song.Name, song.Singer)
	}
	// ResolveFirst 命中的可能只是「按 id 拼出来的空壳候选」（没封面没专辑），
	// 用它覆盖前端条目会让播放条丢封面：从候选里补齐元数据再返回。
	if song.Cover == "" || song.Album == "" {
		for _, c := range cands {
			if c.Source != song.Source || c.ID != song.ID {
				continue
			}
			if song.Cover == "" && c.Cover != "" {
				song.Cover = c.Cover
			}
			if song.Album == "" && c.Album != "" {
				song.Album = c.Album
			}
			if song.Duration == 0 && c.Duration > 0 {
				song.Duration = c.Duration
			}
		}
	}
	item := goSongItem(song)
	item["url"] = link
	item["direct"] = true
	return item, nil
}

// 直链只放行这几个源站域：preview 会原样去取 URL，白名单能挡住「拿本站当跳板」。
var onlineDirectHosts = []string{
	"kugou.com", "migu.cn", "dmhmusic.com", "taihe.com",
	"music.126.net", "qq.com", "sodaapi.com", "kuwo.cn",
}

// onlineDirectAllowed 判断这个直链是否允许由服务端转发。
// 不支持时返回原因，便于前端把「为什么播不了」显示出来。
func onlineDirectAllowed(raw string) (string, error) {
	u, err := url.Parse(strings.TrimSpace(raw))
	if err != nil || u.Host == "" {
		return "", errors.New("直链格式不对")
	}
	if u.Scheme != "http" && u.Scheme != "https" {
		return "", fmt.Errorf("不支持的协议 %s", u.Scheme)
	}
	host := strings.ToLower(u.Hostname())
	if host == "" {
		return "", errors.New("直链缺少域名")
	}
	// 显式放开（自建/测试用），默认不开
	if v := strings.ToLower(strings.TrimSpace(os.Getenv("SY_ONLINE_DIRECT_ANY"))); v == "1" || v == "true" {
		return host, nil
	}
	extra := strings.Split(os.Getenv("SY_ONLINE_DIRECT_HOSTS"), ",")
	for _, d := range append(append([]string{}, onlineDirectHosts...), extra...) {
		d = strings.ToLower(strings.TrimSpace(d))
		if d == "" {
			continue
		}
		if host == d || strings.HasSuffix(host, "."+d) {
			return host, nil
		}
	}
	return "", fmt.Errorf("域名 %s 不在直链白名单", host)
}

// goPlayReferer 部分 CDN 校验 Referer，按域名给一个能过的值。
func goPlayReferer(host string) string {
	switch {
	case strings.Contains(host, "kugou.com"):
		return "https://www.kugou.com/"
	case strings.Contains(host, "migu.cn"):
		return "https://music.migu.cn/"
	case strings.Contains(host, "dmhmusic.com") || strings.Contains(host, "taihe.com"):
		return "http://music.taihe.com/"
	case strings.Contains(host, "kuwo.cn"):
		return "http://www.kuwo.cn/"
	}
	return ""
}

// finishOnlineDownload 是两条下载路径共用的收尾：记账 → 补歌词/封面 → 触发扫描 → 回包。
func (a *API) finishOnlineDownload(w http.ResponseWriter, out map[string]any, meta downloadMeta) {
	path, _ := out["path"].(string)
	var size int64
	if v, ok := out["bytes"].(float64); ok {
		size = int64(v)
	}
	a.db.AddDownload(Download{
		Name: meta.Name, Singer: meta.Singer, Album: meta.Album, Source: meta.Source,
		Path: path, Bytes: size, At: nowUnix(), OK: true,
	})
	// 落盘后补歌词与内嵌封面（失败不影响下载结果），再触发扫描
	if path != "" {
		// 记下「这首在线曲目已经落地到哪个文件」：在线歌单里的虚拟曲目播放时据此改放本地。
		a.db.SetOnlineRef(meta.Source, meta.ID, path)
		enrich := a.enrichDownloaded(path, meta)
		out["lyric"] = enrich.Lyric
		out["cover"] = enrich.Cover
		out["tags"] = enrich.Tags
		if enrich.Note != "" {
			out["enrichNote"] = enrich.Note
		}
		a.sc.Start()
	}
	writeJSON(w, 200, out)
}

// ---- merged from online_match.go ----

// 匹配方式：在线搜歌返回的条目怎么筛、怎么排。
// 以前完全沿用上游各源自己的顺序（网易在前、酷狗在后，谁先回谁在前），
// 于是搜「同花顺」时 Live/cover/翻唱版本排在原唱前面，看着就是"一塌糊涂"。
type matchMode int

const (
	matchSmart    matchMode = iota // 智能：标题+歌手综合（默认）
	matchTitle                     // 歌名：歌名主干要等于/前缀命中关键词
	matchContains                  // 包含：歌名里出现关键词即可（最宽松）
	matchSinger                    // 歌手：按歌手名过滤
	matchAlbum                     // 专辑：按专辑名过滤
)

func parseMatchMode(s string) matchMode {
	switch strings.ToLower(strings.TrimSpace(s)) {
	case "title", "name", "歌名":
		return matchTitle
	case "contains", "contain", "包含", "模糊":
		return matchContains
	case "singer", "artist", "歌手":
		return matchSinger
	case "album", "专辑":
		return matchAlbum
	default:
		return matchSmart
	}
}

// 版本词：关键词里没出现、标题里却出现，说明是另一个版本，要往后压。
var variantWords = []string{
	"live", "cover", "dj", "remix", "伴奏", "纯音乐", "instrumental",
	"片段", "tribute", "翻自", "翻唱", "女声", "男声", "童声", "合唱",
	"降调", "升调", "加速", "慢速", "0.8x", "1.1x", "1.2x", "3d", "环绕",
}

// normMatch 只做匹配用的归一化，不用于展示：全角/半角标点、空格、引号都不参与比较。
func normMatch(s string) string {
	s = strings.ToLower(strings.TrimSpace(s))
	var b strings.Builder
	b.Grow(len(s))
	for _, r := range s {
		switch r {
		case ' ', '\u3000', '\t', '\u00a0',
			'"', '\'', '“', '”', '‘', '’', '·', '・',
			'-', '－', '_', '/', '\\', '|', ',', '，', '、', ':':
			continue
		}
		b.WriteRune(r)
	}
	return b.String()
}

// titleCore 去掉括号注释（“同花顺 (Live版)” → “同花顺”），书名号保留内容。
func titleCore(s string) string {
	var out []rune
	depth := 0
	for _, r := range s {
		switch r {
		case '（', '(', '[', '【', '〔', '{':
			depth++
			continue
		case '）', ')', ']', '】', '〕', '}':
			if depth > 0 {
				depth--
			}
			continue
		case '《', '》':
			continue
		}
		if depth == 0 {
			out = append(out, r)
		}
	}
	return normMatch(string(out))
}

func itemStr(it map[string]any, key string) string {
	if v, ok := it[key].(string); ok {
		return v
	}
	return ""
}

func itemNum(it map[string]any, key string) float64 {
	switch v := it[key].(type) {
	case float64:
		return v
	case int:
		return float64(v)
	case int64:
		return float64(v)
	}
	return 0
}

// normalizeItemDurations 把条目的 duration 统一成「秒数」。
// sidecar 的搜索条目给的是文本时长（"3:51"），秒数另放在 duration_s；前端与
// 「加入歌单 / 收藏」链路都按数字读，不归一的话时长恒为 0：登记出来的虚拟曲目
// Duration=0，音质估算（体积÷时长）与试听片段识别一起失效。
func normalizeItemDurations(out map[string]any) {
	items, ok := out["items"].([]any)
	if !ok {
		return
	}
	for _, it := range items {
		m, ok := it.(map[string]any)
		if !ok {
			continue
		}
		if itemNum(m, "duration") > 0 {
			continue
		}
		if secs := itemNum(m, "duration_s"); secs > 0 {
			m["duration"] = secs
			continue
		}
		if s, ok := m["duration"].(string); ok {
			if secs := parseDurationText(s); secs > 0 {
				m["duration"] = secs
			}
		}
	}
}

func runeLen(s string) int { return len([]rune(s)) }

// smartMinScore 智能模式的准入门槛：低于它的候选直接丢掉。
// 各源为了"多给点结果"会把关键词拆开来凑（搜「莫问归期」却回「归期赶路人」），
// 不设门槛的话 240 条列表里全是被拆散的近似串，真正想要的那首被挤到看不见。
const smartMinScore = 0.30

// charCoverage 按顺序统计 query 的字符有多少被 text 覆盖（最长公共子序列 / query 字数）。
// 用来给「莫问归期」被拆成「归期」这类部分命中打低分，而不是 0 分或直接当成命中。
func charCoverage(query, text string) float64 {
	q := []rune(normMatch(query))
	t := []rune(normMatch(text))
	if len(q) == 0 {
		return 0
	}
	// 一维滚动数组求 LCS，空间 O(len(t))。
	prev := make([]int, len(t)+1)
	cur := make([]int, len(t)+1)
	for i := 1; i <= len(q); i++ {
		for j := 1; j <= len(t); j++ {
			switch {
			case q[i-1] == t[j-1]:
				cur[j] = prev[j-1] + 1
			case prev[j] >= cur[j-1]:
				cur[j] = prev[j]
			default:
				cur[j] = cur[j-1]
			}
		}
		prev, cur = cur, prev
	}
	return float64(prev[len(t)]) / float64(len(q))
}

// onlineScore 给一条搜索结果打分：分数越高越该排前面；ok=false 表示不符合当前匹配方式。
// 智能模式低于 smartMinScore 一律不认——过滤靠这一层，排序靠返回值。
func onlineScore(it map[string]any, nq string, mode matchMode) (float64, bool) {
	sc, ok := onlineScoreInner(it, nq, mode)
	if !ok {
		return 0, false
	}
	if mode == matchSmart && sc < smartMinScore {
		return 0, false
	}
	return sc, true
}

// onlineScoreInner 只算分、不做智能模式门槛判断：rankOnlineItems 在"一条都不达标"时
// 要拿这些分数做兜底（宁多勿空），门槛仍由 onlineScore 负责。
func onlineScoreInner(it map[string]any, nq string, mode matchMode) (float64, bool) {
	if nq == "" {
		return 0, true
	}
	name := itemStr(it, "name")
	nt := normMatch(name)
	core := titleCore(name)
	ns := normMatch(itemStr(it, "singer"))
	na := normMatch(itemStr(it, "album"))

	// 标题相似度：完全等 > 主干等 > 前缀 > 包含。
	var title float64
	switch {
	case nt == nq || core == nq:
		title = 1.0
	case strings.HasPrefix(core, nq):
		title = 0.9 - 0.02*float64(runeLen(core)-runeLen(nq))
	case strings.Contains(core, nq):
		title = 0.7 - 0.02*float64(runeLen(core)-runeLen(nq))
	case strings.HasPrefix(nt, nq):
		title = 0.86
	case strings.Contains(nt, nq):
		title = 0.62 - 0.01*float64(runeLen(nt)-runeLen(nq))
	}
	if title < 0 {
		title = 0
	}
	singer := 0.0
	switch {
	case ns == "":
	case ns == nq:
		singer = 0.6
	case strings.Contains(ns, nq):
		singer = 0.32
	case strings.Contains(nq, ns):
		singer = 0.2
	}
	album := 0.0
	if na != "" && strings.Contains(na, nq) {
		album = 0.3
	}

	score := 0.0
	switch mode {
	case matchTitle:
		// 歌名精确模式只认"主干完全等于关键词"（括号里的版本注释已经剥掉），
		// 前缀命中不算——否则「同花顺 Predator」这种另一首歌会一起留下。
		if title < 0.95 {
			return 0, false
		}
		score = title
	case matchContains:
		if !strings.Contains(nt, nq) && !strings.Contains(core, nq) {
			return 0, false
		}
		score = 0.8 + title*0.2
	case matchSinger:
		if singer == 0 {
			return 0, false
		}
		score = 0.8 + singer*0.2 + title*0.1
	case matchAlbum:
		if album == 0 {
			return 0, false
		}
		score = 0.8 + album*0.2 + title*0.1
	default: // 智能
		score = title*0.78 + singer*0.35 + album*0.1
		// 标题没整体命中时，按"查询字符被覆盖了多少"补分：
		// 「莫问归期」只被「归期」命中算有点关系（0.45*0.5≈0.225），
		// 但远低于整串命中，落到下面的门槛之外自然被筛掉。
		if !strings.Contains(nt, nq) && !strings.Contains(core, nq) {
			score += 0.45 * charCoverage(nq, nt)
		}
		if score <= 0.05 {
			return 0, false
		}
	}

	// 版本词惩罚：查询没要求，标题里却带 Live/cover/DJ…说明是别的版本。
	nqLow := strings.ToLower(nq)
	pen := 0.0
	for _, w := range variantWords {
		if strings.Contains(strings.ToLower(name), w) && !strings.Contains(nqLow, w) {
			pen += 0.1
		}
	}
	if pen > 0.3 {
		pen = 0.3
	}
	score -= pen

	// 可播性：明确不可播的压到后面，但仍保留（用户可能想拷到别处找）。
	if v, ok := it["playable"].(bool); ok && !v {
		score -= 0.45
	}
	if itemNum(it, "size") > 0 || itemStr(it, "url") != "" {
		score += 0.05
	}
	if _, isStr := it["playable"].(string); !isStr {
		// sidecar 有时把 playable 写成 "false"/""，同样当不可播处理
	}
	if s := itemStr(it, "playable"); s == "false" || s == "0" {
		score -= 0.45
	}
	if itemNum(it, "duration") <= 0 && itemNum(it, "interval") <= 0 {
		score -= 0.02
	}
	return score, true
}

// rankOnlineItems 过滤 + 重排；输入是 sidecar 的 items 数组（[]any），返回同样结构。
func rankOnlineItems(items []any, q string, mode matchMode) []any {
	nq := normMatch(q)
	type scored struct {
		it    map[string]any
		score float64
		size  float64
	}
	list := make([]scored, 0, len(items))
	for _, v := range items {
		it, ok := v.(map[string]any)
		if !ok {
			continue
		}
		sc, ok := onlineScore(it, nq, mode)
		if !ok {
			continue
		}
		// 分数写回条目本身，前端要按它做跨源（多 chunk）排序。
		it["_score"] = sc
		list = append(list, scored{it: it, score: sc, size: itemNum(it, "size")})
	}
	// 宁多勿空：智能模式一条都过不了门槛时（源回的全不相关、查询是编号/英文缩写等），
	// 不清空列表，原样回退（每条补一个 _score，算不出来就是 0）让用户自己判断；
	// 只要有命中就只留命中——这才是「搜莫问归期不再满屏归期赶路人」的关键。
	if len(list) == 0 && mode == matchSmart && len(items) > 0 {
		out := make([]any, 0, len(items))
		for _, v := range items {
			it, ok := v.(map[string]any)
			if !ok {
				out = append(out, v)
				continue
			}
			sc, innerOK := onlineScoreInner(it, nq, mode)
			if !innerOK {
				sc = 0
			}
			it["_score"] = sc
			out = append(out, it)
		}
		return out
	}
	sort.SliceStable(list, func(i, j int) bool {
		if list[i].score != list[j].score {
			return list[i].score > list[j].score
		}
		if list[i].size != list[j].size {
			return list[i].size > list[j].size
		}
		return itemStr(list[i].it, "name") < itemStr(list[j].it, "name")
	})
	out := make([]any, 0, len(list))
	for _, s := range list {
		out = append(out, s.it)
	}
	return out
}

// applyOnlineMatch 就地改写 out["items"]；同时写入 count 便于前端显示"共 N 条"。
func applyOnlineMatch(out map[string]any, q, mode string) {
	items, ok := out["items"].([]any)
	if !ok {
		return
	}
	ranked := rankOnlineItems(items, q, parseMatchMode(mode))
	out["items"] = ranked
	out["count"] = len(ranked)
	out["match"] = matchModeName(parseMatchMode(mode))
}

func matchModeName(m matchMode) string {
	switch m {
	case matchTitle:
		return "title"
	case matchContains:
		return "contains"
	case matchSinger:
		return "singer"
	case matchAlbum:
		return "album"
	default:
		return "smart"
	}
}

// matchStreamWriter 逐行改写 NDJSON 流：匹配方式不是 smart 时，把每个 chunk 的 items
// 先按分数过滤再排序。sidecar 与 Go 源的流式响应协议相同（一行一个 {source, items: [...]}），
// 所以包一层 writer 就能同时覆盖两条路，不用两边各写一份。
type matchStreamWriter struct {
	w    http.ResponseWriter
	ctx  context.Context
	q    string
	mode matchMode
	buf  []byte
}

func (m *matchStreamWriter) Header() http.Header { return m.w.Header() }

func (m *matchStreamWriter) WriteHeader(code int) { m.w.WriteHeader(code) }

func (m *matchStreamWriter) Flush() {
	if f, ok := m.w.(http.Flusher); ok {
		f.Flush()
	}
}

func (m *matchStreamWriter) Write(p []byte) (int, error) {
	n := len(p)
	m.buf = append(m.buf, p...)
	for {
		i := bytes.IndexByte(m.buf, '\n')
		if i < 0 {
			break
		}
		line := m.buf[:i]
		m.buf = m.buf[i+1:]
		m.emit(line)
	}
	return n, nil
}

// emit 处理一行：能解析成对象且有 items 就过滤重排，否则原样透传。
func (m *matchStreamWriter) emit(line []byte) {
	trimmed := bytes.TrimSpace(line)
	orig := line
	if len(trimmed) == 0 {
		m.w.Write([]byte{'\n'})
		return
	}
	var obj map[string]any
	if err := json.Unmarshal(trimmed, &obj); err != nil {
		m.w.Write(orig)
		m.w.Write([]byte{'\n'})
		m.Flush()
		return
	}
	if items, ok := obj["items"].([]any); ok {
		// 这一层同时负责补封面：sidecar 返回的条目经常没有 cover（netease/第三方站），
		// 不补的话列表里整屏都是 ♪ 占位。限量 + 短预算，不拖住后续源。
		backfillCovers(m.ctx, obj, 10, 2500*time.Millisecond)
		// 智能模式以前直接透传上游顺序，等于没匹配；现在所有模式都过同一套过滤重排。
		ranked := rankOnlineItems(items, m.q, m.mode)
		obj["items"] = ranked
		obj["count"] = len(ranked)
		if b, err := json.Marshal(obj); err == nil {
			m.w.Write(b)
			m.w.Write([]byte{'\n'})
			m.Flush()
			return
		}
	}
	m.w.Write(orig)
	m.w.Write([]byte{'\n'})
	m.Flush()
}

// tail 把末尾没有换行的残留行也发出去（流结束时调用一次）。
func (m *matchStreamWriter) tail() {
	if len(m.buf) == 0 {
		return
	}
	m.emit(m.buf)
	m.buf = nil
}

// ---- merged from online_meta.go ----

// 在线条目的「音质 / 大小 / 后缀」补齐。
//
// 列表阶段能拿到的只有源站搜索接口里带回来的那几个字段：酷我有 MINFO、咪咕/千千偶尔有，
// 网易云、QQ 干脆不给。于是「音质 / 大小」两列经常整屏是「-」，用户会以为没刮到。
// 这里的做法是：等真正解析出直链之后再补一次（解析结果里带 Content-Length），
// 以及提供一个批量接口给前端对首屏几行做懒解析。

// fillLinkMeta 对刚解析出来的直链补 size / ext / quality（缺什么补什么，已有不覆盖）。
// 用 HEAD + Range: bytes=0-0 取 Content-Length/Content-Range 总量，失败就静默跳过。
func (a *API) fillLinkMeta(ctx context.Context, item map[string]any) {
	if item == nil {
		return
	}
	raw := strings.TrimSpace(asStr(item["url"]))
	if raw == "" || !strings.HasPrefix(raw, "http") {
		return
	}
	if itemNum(item, "size") > 0 && strings.TrimSpace(asStr(item["quality"])) != "" {
		return
	}
	hctx, cancel := context.WithTimeout(ctx, 3*time.Second)
	defer cancel()
	req, err := http.NewRequestWithContext(hctx, http.MethodGet, raw, nil)
	if err != nil {
		return
	}
	req.Header.Set("Range", "bytes=0-0")
	req.Header.Set("User-Agent", "tingyu/1.0")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		return
	}
	defer func() { _ = resp.Body.Close() }()
	_, _ = io.Copy(io.Discard, io.LimitReader(resp.Body, 4096))

	total := resp.ContentLength
	if cr := resp.Header.Get("Content-Range"); cr != "" {
		if v := parseContentRangeTotal(cr); v > 0 {
			total = v
		}
	}
	if total > 0 && itemNum(item, "size") <= 0 {
		item["size"] = total
	}
	ctype := strings.ToLower(strings.TrimSpace(resp.Header.Get("Content-Type")))
	// 以真正发过来的 Content-Type 为准：搜索接口标的 ext 只是「声明」，
	// 实际换到 flac 直链时它仍是 mp3，列表就会出现「格式 MP3 / 音质 无损」这种自相矛盾。
	if ext := extFromCtype(ctype); ext != "" {
		item["ext"] = ext
	}
	// 有些中转（和洛雪脚本）把 flac 也标成 audio/mpeg，但音质字段会写 flac / flac24bit：
	// 这种以音质为准把格式改回来，别让「格式 MP3、音质 无损」摆在一起。
	if q := strings.ToLower(strings.TrimSpace(asStr(item["quality"]))); strings.HasPrefix(q, "flac") || strings.Contains(q, "lossless") {
		if ext := strings.ToLower(strings.TrimSpace(asStr(item["ext"]))); ext == "" || ext == "mp3" {
			item["ext"] = "flac"
		}
	}
	if q := strings.TrimSpace(asStr(item["quality"])); q == "" {
		if br := qualityFromSize(int64(itemNum(item, "size")), int64(itemNum(item, "duration"))); br != "" {
			item["quality"] = br
		}
	}
	// 还是空着但格式已经是无损：直接标「无损」——比留一个空格子诚实
	// （flac 的体积÷时长有时算不出档位，例如 24bit 高码率的曲子）。
	if strings.TrimSpace(asStr(item["quality"])) == "" {
		switch strings.ToLower(strings.TrimSpace(asStr(item["ext"]))) {
		case "flac", "wav", "ape", "alac", "dsf", "dff":
			item["quality"] = "无损"
		}
	}
}

// extFromCtype 把常见音频 Content-Type 映射成后缀。
func extFromCtype(ct string) string {
	switch {
	case strings.Contains(ct, "mpeg"), strings.Contains(ct, "mp3"):
		return "mp3"
	case strings.Contains(ct, "flac"):
		return "flac"
	case strings.Contains(ct, "ogg"), strings.Contains(ct, "opus"):
		return "ogg"
	case strings.Contains(ct, "mp4"), strings.Contains(ct, "m4a"), strings.Contains(ct, "aac"):
		return "m4a"
	case strings.Contains(ct, "wav"):
		return "wav"
	}
	return ""
}

// qualityFromSize 用「体积 ÷ 时长」估一档码率，只作为展示用（解析不到码率时的兜底）。
func qualityFromSize(size, durationSec int64) string {
	if size <= 0 || durationSec <= 0 {
		return ""
	}
	kbps := size * 8 / durationSec / 1000
	switch {
	case kbps >= 900:
		return "无损"
	case kbps >= 256:
		return "320k"
	case kbps >= 160:
		return "192k"
	case kbps >= 96:
		return "128k"
	}
	return ""
}

// ---- 批量补全（前端首屏懒解析用）----

type metaItem struct {
	Key    string `json:"key"`
	Source string `json:"source"`
	ID     string `json:"id"`
	Name   string `json:"name"`
	Singer string `json:"singer"`
	Token  string `json:"token"`
	Dur    int    `json:"duration"`
}

type metaResult struct {
	Key      string `json:"key"`
	Size     int64  `json:"size"`
	Quality  string `json:"quality"`
	Ext      string `json:"ext"`
	Duration int64  `json:"duration"`
	LX       bool   `json:"lx,omitempty"`
	Error    string `json:"error,omitempty"`
}

const metaCacheTTL = 30 * time.Minute

type metaCacheEntry struct {
	metaResult
	at time.Time
}

var metaCache = struct {
	sync.Mutex
	m map[string]metaCacheEntry
}{m: map[string]metaCacheEntry{}}

// handleOnlineMeta 批量给若干条目补 size/quality/ext：
// body {"items":[{"key":"kuwo:123","source":"kuwo","id":"123","name":"x","singer":"y","token":""}]}
// 最多 40 条、总预算 18s，并发 3；解析不出来的条目只回 error，不影响其它条目。
// 并发别抬高：网易云这类源并发 6 会直接限流，表现成「冷启动时总有几行解析不出来」。
func (a *API) handleOnlineMeta(w http.ResponseWriter, r *http.Request) {
	if !a.onlineOrFail(w) {
		return
	}
	var in struct {
		Items []metaItem `json:"items"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "参数错误")
		return
	}
	if len(in.Items) == 0 {
		writeErr(w, 400, "items 为空")
		return
	}
	if len(in.Items) > 40 {
		in.Items = in.Items[:40]
	}
	ctx, cancel := context.WithTimeout(r.Context(), 18*time.Second)
	defer cancel()

	out := make([]metaResult, len(in.Items))
	// 并发 6：榜单一次要补 30 行，3 并发时一批要 2.5–4 秒，翻倍后基本压到 1 秒级。
	// 单项都有 18s 总预算兜着，调高并发只是让「批量」不被串行拖死。
	sem := make(chan struct{}, 6)
	var wg sync.WaitGroup
	for i, it := range in.Items {
		if strings.TrimSpace(it.Key) == "" {
			it.Key = it.Source + ":" + it.ID
		}
		if c, ok := metaCacheGet(it.Key); ok {
			out[i] = c
			continue
		}
		wg.Add(1)
		go func(i int, it metaItem) {
			defer wg.Done()
			sem <- struct{}{}
			defer func() { <-sem }()
			defer recoverG("meta-resolve")
			res := a.resolveMeta(ctx, it)
			res.Key = it.Key
			res.Quality, res.Ext = splitQualityExt(res.Quality, res.Ext)
			if res.Error == "" {
				metaCachePut(it.Key, res)
			}
			out[i] = res
		}(i, it)
	}
	wg.Wait()
	writeJSON(w, 200, map[string]any{"items": out})
}

// splitQualityExt 把挤在一个字段里的「mp3 320k」拆成后缀 + 档位，供两列分别显示。
func splitQualityExt(q, ext string) (string, string) {
	q = strings.TrimSpace(q)
	ext = strings.TrimSpace(ext)
	if f := strings.Fields(q); len(f) > 1 {
		if ext == "" {
			ext = f[0]
		}
		q = f[len(f)-1]
	}
	if ext != "" && strings.EqualFold(ext, q) {
		ext = ""
	}
	if q != "" && ext == "" {
		switch strings.ToLower(q) {
		case "mp3", "flac", "m4a", "aac", "ogg", "wav":
			ext, q = q, ""
		}
	}
	return q, ext
}

// crossMetaFallback 本源解析不出直链时，按歌名+歌手去别的源找一个可播版本，
// 用它的 size / quality 填列表（只是展示用；真正播放时前端会自己换源）。
func (a *API) crossMetaFallback(ctx context.Context, it metaItem) (metaResult, error) {
	opt := a.crossOptionsOf()
	if !opt.Enabled {
		return metaResult{}, errors.New("跨源兜底已关闭")
	}
	if strings.TrimSpace(it.Name) == "" {
		return metaResult{}, errors.New("没有歌名，无法换源")
	}
	cctx, cancel := context.WithTimeout(ctx, 8*time.Second)
	defer cancel()
	// 先原歌名；「莫问归期 (2024版)」这类带版本后缀的再试一次主干名。
	names := []string{it.Name}
	if core := strings.TrimSpace(it.Name); core != "" {
		if i := strings.IndexAny(core, "(（[【"); i > 0 {
			core = strings.TrimSpace(core[:i])
		}
		if i := strings.Index(core, " - "); i > 0 {
			core = strings.TrimSpace(core[:i])
		}
		if core != "" && core != it.Name {
			names = append(names, core)
		}
	}
	var item map[string]any
	var err error
	for _, nm := range names {
		item, err = a.goResolveCrossSource(cctx, opt, nm, it.Singer, it.Source)
		if err == nil && item != nil {
			break
		}
	}
	if err != nil {
		return metaResult{}, err
	}
	if item == nil {
		return metaResult{}, errors.New("没找到可播版本")
	}
	a.fillLinkMeta(ctx, item)
	res := metaResult{}
	res.Size = int64(itemNum(item, "size"))
	res.Quality = strings.TrimSpace(asStr(item["quality"]))
	res.Ext = strings.TrimSpace(asStr(item["ext"]))
	res.Duration = int64(itemNum(item, "duration"))
	// 有的源把后缀与档位挤在一个字段里（"mp3 320k"），拆开给两个格子用。
	if f := strings.Fields(res.Quality); len(f) > 1 {
		if res.Ext == "" {
			res.Ext = f[0]
		}
		res.Quality = f[len(f)-1]
	}
	if res.Quality == "" {
		dur := int64(it.Dur)
		if dur <= 0 {
			dur = res.Duration
		}
		if dur > 0 {
			res.Quality = qualityFromSize(res.Size, dur)
		}
	}
	if res.Size == 0 && res.Quality == "" {
		return res, errors.New("换源也没拿到大小")
	}
	return res, nil
}

// kugouMetaFast 用酷狗 playInfo 拿大小/格式/码率；失败返回 ok=false，
// 让调用方走原来的「解析直链再 HEAD」链路。
func kugouMetaFast(ctx context.Context, hash string) (metaResult, bool) {
	u := "http://m.kugou.com/app/i/getSongInfo.php?cmd=playInfo&hash=" + url.QueryEscape(hash)
	b, err := lyricGet(ctx, u, map[string]string{"Referer": "http://m.kugou.com/"})
	if err != nil {
		return metaResult{}, false
	}
	var r struct {
		Status   int    `json:"status"`
		FileSize int64  `json:"fileSize"`
		ExtName  string `json:"extName"`
		BitRate  int    `json:"bitRate"`
		Length   int    `json:"timeLength"`
	}
	if json.Unmarshal(b, &r) != nil || r.FileSize <= 0 {
		return metaResult{}, false
	}
	q := ""
	if r.BitRate > 0 {
		q = fmt.Sprintf("%dk", r.BitRate)
	}
	return metaResult{Size: r.FileSize, Quality: q, Ext: r.ExtName, Duration: int64(r.Length)}, true
}

func (a *API) resolveMeta(ctx context.Context, it metaItem) metaResult {
	res := metaResult{}
	// 酷狗有现成的 playInfo：一次请求（~90ms）就带 fileSize/extName/bitRate，
	// 没必要为了「大小」去解析直链再 HEAD —— 榜单几十行时那是几十秒的差别。
	if it.Token == "" && strings.EqualFold(it.Source, "kugou") && strings.TrimSpace(it.ID) != "" {
		if fast, ok := kugouMetaFast(ctx, it.ID); ok {
			return fast
		}
	}
	// 列表里本来就有时长，用它把「解析不出码率」的条目估个音质档，别让音质格空着。
	estimate := func(item map[string]any) {
		if strings.TrimSpace(asStr(item["quality"])) != "" {
			return
		}
		dur := int64(it.Dur)
		if dur <= 0 {
			dur = int64(itemNum(item, "duration"))
		}
		if dur > 0 {
			if q := qualityFromSize(int64(itemNum(item, "size")), dur); q != "" {
				item["quality"] = q
			}
		}
	}
	if strings.TrimSpace(it.Token) != "" {
		// sidecar 条目：它自己的 /resolve 会给 size/quality
		var out map[string]any
		// sidecar 的 /resolve 只注册在 do_GET（do_POST 白名单只有 /download、/probe），
		// 用 POST 打过去必然 404：这些行的 size/quality/ext 就永远是空的。
		q := url.Values{}
		q.Set("token", it.Token)
		q.Set("source", it.Source)
		q.Set("id", it.ID)
		q.Set("name", it.Name)
		q.Set("singer", it.Singer)
		if err := a.online.do(ctx, "GET", "/resolve", q, nil, &out); err != nil {
			res.Error = err.Error()
			return res
		}
		item, _ := out["item"].(map[string]any)
		if item == nil {
			item = out
		}
		res.Size = int64(itemNum(item, "size"))
		estimate(item)
		res.Quality = strings.TrimSpace(asStr(item["quality"]))
		res.Ext = strings.TrimSpace(asStr(item["ext"]))
		res.Duration = int64(itemNum(item, "duration"))
		if res.Size == 0 {
			a.fillLinkMeta(ctx, item)
			res.Size = int64(itemNum(item, "size"))
			if res.Quality == "" {
				res.Quality = strings.TrimSpace(asStr(item["quality"]))
			}
			if res.Ext == "" {
				res.Ext = strings.TrimSpace(asStr(item["ext"]))
			}
		}
		return res
	}

	// 自定义源优先，再走 Go 源——跟真正播放时的顺序保持一致，
	// 否则会出现「列表说 320k，点开却换了个源」。
	if a.lx != nil {
		if src := lxSourceKey(it.Source); src != "" {
			if _, _, on := a.lx.enabledFor(src); on {
				// 列表补「大小/音质」是后台批量活：给它单独的短预算。
				// 用播放那条 20s 的预算时，一首拿不到直链的歌会把整批（40 行 / 18s）拖死，
				// 结果整屏「音质 / 大小」都停在 "-"；10s 到点就走下面的 Go 源与跨源兜底
				// （再短会误杀「第三波才成功」的正常脚本：实测有一批要 7~9s）。
				lxCtx, lxCancel := context.WithTimeout(ctx, 10*time.Second)
				item, err := a.lxResolveItem(lxCtx, lxResolveInput{
					Source: it.Source, ID: it.ID, Name: it.Name, Singer: it.Singer,
					Cheap: true,
				})
				lxCancel()
				if err == nil {
					a.fillLinkMeta(ctx, item)
					res.LX = true
					res.Size = int64(itemNum(item, "size"))
					estimate(item)
					res.Quality = strings.TrimSpace(asStr(item["quality"]))
					res.Ext = strings.TrimSpace(asStr(item["ext"]))
					res.Duration = int64(itemNum(item, "duration"))
					return res
				}
			}
		}
	}
	if onlineGoEnabled() {
		if _, ok := goResolvable(it.Source); ok {
			item, err := a.goResolveItem(ctx, it.Source, it.ID, it.Name, it.Singer)
			if err != nil {
				// 网易云对无版权/会员曲不给直链（"no downloadable url"）。
				// 这种条目在本源永远给不出大小与码率，换源拿一个可播版本顶上，
				// 免得列表里这几行的「音质 / 大小」永远是空的。
				if alt, aerr := a.crossMetaFallback(ctx, it); aerr == nil {
					return alt
				}
				res.Error = err.Error()
				return res
			}
			a.fillLinkMeta(ctx, item)
			res.Size = int64(itemNum(item, "size"))
			estimate(item)
			res.Quality = strings.TrimSpace(asStr(item["quality"]))
			res.Ext = strings.TrimSpace(asStr(item["ext"]))
			res.Duration = int64(itemNum(item, "duration"))
			return res
		}
	}
	res.Error = "这个源不支持直接解析"
	return res
}

func metaCacheGet(key string) (metaResult, bool) {
	metaCache.Lock()
	defer metaCache.Unlock()
	e, ok := metaCache.m[key]
	if !ok || time.Since(e.at) > metaCacheTTL {
		delete(metaCache.m, key)
		return metaResult{}, false
	}
	return e.metaResult, true
}

func metaCachePut(key string, res metaResult) {
	metaCache.Lock()
	defer metaCache.Unlock()
	if len(metaCache.m) > 800 {
		now := time.Now()
		for k, e := range metaCache.m {
			if now.Sub(e.at) > metaCacheTTL {
				delete(metaCache.m, k)
			}
		}
	}
	metaCache.m[key] = metaCacheEntry{metaResult: res, at: time.Now()}
}

// ---- merged from online_params.go ----

// searchKeyword 兼容两种关键词参数：老前端发 q，新的选择项界面发 keyword。
// 两侧都支持就不用为了改名同时动前后端，也不会留下"搜索框点了没反应"的空窗。
func searchKeyword(r *http.Request) string {
	if v := strings.TrimSpace(r.URL.Query().Get("q")); v != "" {
		return v
	}
	return strings.TrimSpace(r.URL.Query().Get("keyword"))
}

// qualityParam 把界面上的音质选项归一成 sidecar 认识的档位。
// auto / 空 返回空串，表示"这次不指定，让下面按设置或源站默认走"。
func qualityParam(v string) string {
	switch strings.ToLower(strings.TrimSpace(v)) {
	case "lossless", "flac", "sq", "hires", "无损":
		return "lossless"
	case "320", "320k", "hq", "高品质":
		return "320k"
	case "128", "128k", "standard", "标准":
		return "128k"
	default:
		return ""
	}
}

// lyricPrefer 归一歌词源选项；auto 返回空串表示按默认顺序（本源 → 跨源兜底）。
func lyricPrefer(v string) string {
	s := strings.ToLower(strings.TrimSpace(v))
	switch s {
	case "", "auto", "自动":
		return ""
	case "netease", "wy", "网易云", "网易":
		return "netease"
	case "qq", "tx", "qq音乐":
		return "qq"
	case "kugou", "kg", "酷狗":
		return "kugou"
	case "kuwo", "kw", "酷我":
		return "kuwo"
	case "migu", "mg", "咪咕":
		return "migu"
	default:
		return ""
	}
}
