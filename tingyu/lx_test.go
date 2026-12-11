package main

import (
	"context"
	"encoding/json"
	"errors"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"
)

// ===== merged from lx_client_test.go =====

// TestLxLinkReachableRejectsDeadLink 直链可达性门：521/403 判死，206/200 判活。
// 这条门必须逐脚本判，否则第一个脚本返回死链就整体回落，后面能用的脚本没机会被试。
func TestLxLinkReachableRejectsDeadLink(t *testing.T) {
	ctx := context.Background()
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/live":
			w.Header().Set("Content-Range", "bytes 0-0/100")
			w.Header().Set("Content-Type", "audio/mpeg")
			w.WriteHeader(http.StatusPartialContent)
			w.Write([]byte("x"))
		case "/200":
			w.Header().Set("Content-Type", "audio/mpeg")
			w.WriteHeader(http.StatusOK)
			w.Write([]byte("x"))
		// 「200 + JSON 错误体」：中转镜像对会员曲就这么回，必须判死。
		case "/json200":
			w.Header().Set("Content-Type", "application/json;charset=utf-8")
			w.WriteHeader(http.StatusOK)
			w.Write([]byte(`{"code":"200000","info":"暂不提供试听地址"}`))
		case "/521":
			w.WriteHeader(521)
			w.Write([]byte("<html>origin down</html>"))
		default:
			w.WriteHeader(http.StatusForbidden)
		}
	}))
	defer srv.Close()
	a := &API{}
	for _, p := range []string{"/live", "/200"} {
		if err := a.lxLinkReachable(ctx, srv.URL+p); err != nil {
			t.Fatalf("%s 应判可用，实得 %v", p, err)
		}
	}
	if err := a.lxLinkReachable(ctx, srv.URL+"/521"); err == nil || !strings.Contains(err.Error(), "521") {
		t.Fatalf("HTTP 521 应判不可用并带状态码，实得 %v", err)
	}
	if err := a.lxLinkReachable(ctx, srv.URL+"/403"); err == nil {
		t.Fatalf("HTTP 403 应判不可用")
	}
	err := a.lxLinkReachable(ctx, srv.URL+"/json200")
	if err == nil || !strings.Contains(err.Error(), "不是音频") {
		t.Fatalf("200 但回 JSON 应判不可用，实得 %v", err)
	}
	if err := a.lxLinkReachable(ctx, "   "); err == nil {
		t.Fatalf("空直链应报错")
	}
}

// 自定义源宿主客户端测试：
//   - 纯函数（musicInfo / quality 归一）随时跑；
//   - 真 node 宿主的用例会比较慢，-short 时跳过。

// 编译期确认默认实现满足运行时接口
var _ lxRuntimeBackend = (*nodeRuntime)(nil)

func lxTestFreePort(t *testing.T) int {
	t.Helper()
	l, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("找空闲端口失败: %v", err)
	}
	defer func() { _ = l.Close() }()
	return l.Addr().(*net.TCPAddr).Port
}

// lxTestSample 返回 lxhost/sample.js 的绝对路径；没有 lxhost 时跳过用例。
func lxTestSample(t *testing.T) string {
	t.Helper()
	host, err := lxHostScriptPath()
	if err != nil {
		t.Skipf("没有可用的 lxhost: %v", err)
	}
	p := filepath.Join(filepath.Dir(host), "sample.js")
	if st, err := os.Stat(p); err != nil || st.IsDir() {
		t.Skipf("没有 sample.js: %s", p)
	}
	return p
}

func TestLxMusicInfo(t *testing.T) {
	m := lxMusicInfo("tx", "003abc", "测试歌曲", "歌手A/歌手B", "测试专辑", 208)
	if m["name"] != "测试歌曲" || m["albumName"] != "测试专辑" || m["source"] != "tx" {
		t.Fatalf("基本字段不对: %+v", m)
	}
	if m["singer"] != "歌手A、歌手B" {
		t.Fatalf("歌手分隔应该归一成「、」: %q", m["singer"])
	}
	if m["interval"] != 208 {
		t.Fatalf("interval 应该是秒数: %v", m["interval"])
	}
	if m["songmid"] != "003abc" || m["songId"] != "003abc" || m["id"] != "003abc" {
		t.Fatalf("tx 的 id 字段不对: %+v", m)
	}

	// 各源的本源 id 字段名不一样，脚本靠这些字段自己拼请求
	cases := map[string][]string{
		"kw": {"songmid", "rid"},
		"kg": {"hash", "songmid"},
		"wy": {"songmid"},
		"mg": {"copyrightId", "songmid"},
	}
	for src, keys := range cases {
		got := lxMusicInfo(src, "X1", "歌", "", "", 0)
		for _, k := range keys {
			if got[k] != "X1" {
				t.Errorf("%s 缺少 %s=X1: %+v", src, k, got)
			}
		}
		if _, ok := got["singer"]; ok {
			t.Errorf("%s: 空歌手不该写 singer", src)
		}
	}
}

func TestLxQualityAndURL(t *testing.T) {
	if got := lxNormalizeQuality("lossless"); got != "flac" {
		t.Fatalf("lossless 应归一为 flac，得到 %q", got)
	}
	if got := lxNormalizeQuality("hires"); got != "flac24bit" {
		t.Fatalf("hires 应归一为 flac24bit，得到 %q", got)
	}
	if got := lxPickQuality([]string{"128k", "320k"}, "flac"); got != "320k" {
		t.Fatalf("请求 flac 但脚本只有 320k 时应降级到 320k，得到 %q", got)
	}
	if got := lxPickQuality([]string{"flac", "320k"}, "320k"); got != "320k" {
		t.Fatalf("脚本支持请求的音质时应尊重请求，得到 %q", got)
	}
	if got := lxPickQuality(nil, "320k"); got != "320k" {
		t.Fatalf("脚本没声明 qualitys 时原样下发，得到 %q", got)
	}

	u, err := lxResultURL(json.RawMessage(`"https://example.com/a.mp3"`))
	if err != nil || u != "https://example.com/a.mp3" {
		t.Fatalf("字符串直链解析失败: %q %v", u, err)
	}
	if _, err := lxResultURL(json.RawMessage(`{"url":"https://example.com/b.mp3"}`)); err != nil {
		t.Fatalf("{url} 形式直链解析失败: %v", err)
	}
	if _, err := lxResultURL(json.RawMessage(`""`)); err == nil {
		t.Fatal("空直链应该报错")
	}
	if _, err := lxResultURL(json.RawMessage(`"file:///etc/passwd"`)); err == nil {
		t.Fatal("非 http(s) 直链应该报错")
	}
}

func TestLxListOnce(t *testing.T) {
	if testing.Short() {
		t.Skip("-short：跳过真实 node 宿主")
	}
	sample := lxTestSample(t)
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()

	resp, err := lxListOnce(ctx, sample)
	if err != nil {
		t.Fatalf("--list 失败: %v", err)
	}
	if !resp.Ok || resp.Stage != "list" {
		t.Fatalf("--list 返回异常: ok=%v stage=%s err=%s", resp.Ok, resp.Stage, resp.Error)
	}
	if resp.Meta == nil || resp.Meta.Name == "" {
		t.Fatalf("没读到脚本 meta: %+v", resp.Meta)
	}
	decl, ok := resp.Sources["tx"]
	if !ok {
		t.Fatalf("sample.js 应该声明 tx 源: %+v", resp.Sources)
	}
	if !lxHasString(decl.Actions, "musicUrl") || !lxHasString(decl.Qualitys, "320k") {
		t.Fatalf("tx 的 actions/qualitys 不对: %+v", decl)
	}

	// 坏脚本必须给出 ok=false + 错误文本（上传校验靠这个）
	bad := filepath.Join(t.TempDir(), "bad.js")
	if err := os.WriteFile(bad, []byte("this is not valid js (((\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	resp2, err := lxListOnce(ctx, bad)
	if err != nil {
		t.Fatalf("坏脚本不该在传输层失败: %v", err)
	}
	if resp2.Ok || resp2.Error == "" {
		t.Fatalf("坏脚本应该返回 ok=false + error: ok=%v err=%q", resp2.Ok, resp2.Error)
	}
}

func TestLxHostInvokeLive(t *testing.T) {
	if testing.Short() {
		t.Skip("-short：跳过真实 node 宿主")
	}
	sample := lxTestSample(t)
	t.Setenv("SY_LX_PORT", strconv.Itoa(lxTestFreePort(t)))
	h := newLXHost()
	defer h.Stop()

	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	resp, err := h.Invoke(ctx, lxInvokeRequest{
		Script:  sample,
		Source:  "tx",
		Action:  "musicUrl",
		Quality: "320k",
		Info:    lxMusicInfo("tx", "003abc", "测试歌曲", "歌手A、歌手B", "测试专辑", 208),
	})
	if err != nil {
		t.Fatalf("Invoke 失败: %v", err)
	}
	if !resp.Ok {
		t.Fatalf("宿主返回失败: stage=%s error=%s", resp.Stage, resp.Error)
	}
	u, err := lxResultURL(resp.Result)
	if err != nil {
		t.Fatalf("解析直链失败: %v（result=%s）", err, string(resp.Result))
	}
	if u != "https://example.com/test.mp3" {
		t.Fatalf("直链不对: %s", u)
	}
	if _, running := h.Status(); !running {
		t.Fatal("调用成功后宿主状态应该记为运行中")
	}

	// 同一个宿主再来一次：验证复用，不会每次都拉新进程
	resp2, err := h.Invoke(ctx, lxInvokeRequest{
		Script: sample, Source: "tx", Action: "musicUrl", Quality: "128k",
		Info: lxMusicInfo("tx", "003abc", "测试歌曲", "", "", 0),
	})
	if err != nil || !resp2.Ok {
		t.Fatalf("第二次调用失败: %v %+v", err, resp2)
	}
}

func TestLxHostInvokeTimeout(t *testing.T) {
	if testing.Short() {
		t.Skip("-short：跳过真实 node 宿主")
	}
	_ = lxTestSample(t) // 确保 lxhost 存在，否则直接跳过
	t.Setenv("SY_LX_PORT", strconv.Itoa(lxTestFreePort(t)))
	h := newLXHost()
	defer h.Stop()

	dir := t.TempDir()
	script := filepath.Join(dir, "slow.js")
	code := `globalThis.lx.on('request', () => {
  const t = Date.now()
  while (Date.now() - t < 5000) { /* 阻塞事件循环，模拟卡死的源 */ }
  return { status: false, message: 'too slow' }
})
globalThis.lx.send('inited', { openDevTools: false, sources: { tx: { name: '慢源', actions: ['musicUrl'], qualitys: ['128k', '320k'] } } })`
	if err := os.WriteFile(script, []byte(code), 0o644); err != nil {
		t.Fatal(err)
	}

	ctx, cancel := context.WithTimeout(context.Background(), 1500*time.Millisecond)
	defer cancel()
	start := time.Now()
	_, err := h.Invoke(ctx, lxInvokeRequest{
		Script: script, Source: "tx", Action: "musicUrl", Quality: "128k",
		Info: map[string]any{"name": "x"},
	})
	if err == nil {
		t.Fatal("阻塞脚本应该按 ctx 超时返回错误")
	}
	if !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("期望 context.DeadlineExceeded，得到 %v", err)
	}
	if d := time.Since(start); d > 4*time.Second {
		t.Fatalf("没有在 ctx 到期附近返回，耗时 %v", d)
	}
}

// 默认端口 127.0.0.1:0：宿主自己挑空闲端口，ready 行的 listen 必须被读回。
func TestLxHostEphemeralPort(t *testing.T) {
	if testing.Short() {
		t.Skip("-short：跳过真实 node 宿主")
	}
	sample := lxTestSample(t)
	t.Setenv("SY_LX_PORT", "")
	h := newLXHost()
	defer h.Stop()

	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	resp, err := h.Invoke(ctx, lxInvokeRequest{
		Script: sample, Source: "tx", Action: "musicUrl", Quality: "128k",
		Info: lxMusicInfo("tx", "1", "歌", "", "", 0),
	})
	if err != nil || !resp.Ok {
		t.Fatalf("Invoke 失败: %v %+v", err, resp)
	}
	base, running := h.Status()
	if !running || !strings.HasPrefix(base, "http://127.0.0.1:") {
		t.Fatalf("宿主状态不对: running=%v base=%q", running, base)
	}
	if strings.HasSuffix(base, ":0") {
		t.Fatalf("没有从 ready 行读回真实端口: %q", base)
	}

	// 退出路径：Stop 之后状态必须归零（main 里 defer api.StopLX() 走的就是这里）
	h.Stop()
	if base, running := h.Status(); running || base != "" {
		t.Fatalf("Stop 之后宿主状态没清干净: running=%v base=%q", running, base)
	}
}

// 没有 node 时接口必须给出可读错误，而不是 panic 或空指针。
func TestLxRuntimeAvailable(t *testing.T) {
	if _, err := lxNodePath(); err != nil {
		t.Skipf("本机没有 node: %v", err)
	}
	rt := newNodeRuntime()
	if err := rt.Available(); err != nil {
		t.Fatalf("有 node 时 Available 不应报错: %v", err)
	}
	t.Setenv("SY_NODE", filepath.Join(t.TempDir(), "no-such-node"))
	err := rt.Available()
	if err == nil || !strings.Contains(err.Error(), "lx runtime unavailable") {
		t.Fatalf("node 缺失时应返回 lx runtime unavailable，得到 %v", err)
	}
	rt.Close()
}

// 落回原链路时 item 必须带 lx_error（前端/日志据此排查脚本为什么没用上）。
func TestLxAttachError(t *testing.T) {
	item := map[string]any{"url": "https://example.com/a.mp3", "direct": true}
	got := lxAttach(item, errors.New("脚本挂了"))
	if got["lx_error"] != "脚本挂了" {
		t.Fatalf("lx_error 没写进去: %+v", got)
	}
	if got["url"] != "https://example.com/a.mp3" {
		t.Fatalf("原条目字段被破坏: %+v", got)
	}
	clean := lxAttach(map[string]any{"url": "x"}, nil)
	if _, ok := clean["lx_error"]; ok {
		t.Fatalf("没有错误时不该有 lx_error: %+v", clean)
	}
	if s := lxErrText(errors.New("boom")); !strings.Contains(s, "boom") {
		t.Fatalf("错误消息里没拼上原因: %q", s)
	}
	if lxErrText(nil) != "" {
		t.Fatal("nil 错误不该产生文本")
	}
}

// ===== merged from lx_fetch_test.go =====

func TestLXScriptURL(t *testing.T) {
	cases := []struct {
		in   string
		want bool
	}{
		{"https://raw.githubusercontent.com/pdone/lx-music-source/main/changqing/latest.js", true},
		{"  http://example.com/a.js  ", true},
		{"//cdn.jsdelivr.net/gh/x/y@main/a.js", false},
		{"var a = 1;\nconsole.log(a);", false},
		{"https://example.com/", true},
		{"not a url", false},
		{"", false},
	}
	for _, c := range cases {
		if _, ok := lxScriptURL(c.in); ok != c.want {
			t.Errorf("lxScriptURL(%q) = %v, want %v", c.in, ok, c.want)
		}
	}
}

func TestLXScriptMirrors(t *testing.T) {
	got := lxScriptMirrors("https://raw.githubusercontent.com/pdone/lx-music-source/main/changqing/latest.js")
	if len(got) != 2 {
		t.Fatalf("应有两个镜像，实际 %v", got)
	}
	want := "https://cdn.jsdelivr.net/gh/pdone/lx-music-source@main/changqing/latest.js"
	if got[0] != want {
		t.Errorf("jsdelivr 镜像不对: %q", got[0])
	}
	if !strings.Contains(got[1], "ghproxy.net/https://raw.githubusercontent.com/pdone/") {
		t.Errorf("ghproxy 镜像不对: %q", got[1])
	}
	// 非 raw 地址不生成镜像
	if m := lxScriptMirrors("https://cdn.jsdelivr.net/gh/a/b@main/c.js"); len(m) != 0 {
		t.Errorf("非 raw 地址不该生成镜像: %v", m)
	}
	if m := lxScriptMirrors("https://raw.githubusercontent.com/only/two"); len(m) != 0 {
		t.Errorf("路径不足四段不该生成镜像: %v", m)
	}
}

// ===== merged from lx_store_test.go =====

// 自定义源仓库的单元测试：入库 / 启用互斥 / 删除 / 持久化，不依赖 node。

func lxTestSources() map[string]lxSourceDecl {
	return map[string]lxSourceDecl{
		"tx": {Name: "测试源", Actions: []string{"musicUrl", "lyric"}, Qualitys: []string{"128k", "320k"}},
	}
}

func TestLxStoreAddEnableDelete(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "lx")
	st, err := OpenLXStore(dir)
	if err != nil {
		t.Fatalf("OpenLXStore: %v", err)
	}

	a, err := st.Add("A 脚本", []byte("// script a\n"), lxScriptMeta{Name: "A源", Version: "1.0.0"}, lxTestSources())
	if err != nil {
		t.Fatalf("Add A: %v", err)
	}
	if a.ID == "" || len(a.ID) != 12 {
		t.Fatalf("id 形状不对: %q", a.ID)
	}
	if _, err := os.Stat(st.ScriptPath(a.ID)); err != nil {
		t.Fatalf("脚本原文没落盘: %v", err)
	}
	if a.Enabled["tx"] {
		t.Fatal("新脚本不应该是启用状态")
	}
	if _, _, ok := st.EnabledFor("tx"); ok {
		t.Fatal("没启用却报告已启用")
	}

	ent, err := st.SetEnabled(a.ID, "tx", true)
	if err != nil {
		t.Fatalf("SetEnabled: %v", err)
	}
	if !ent.Enabled["tx"] {
		t.Fatalf("启用结果不对: enabled=%v", ent.Enabled["tx"])
	}
	if got := ent.Rank["tx"]; got != 1 {
		t.Fatalf("首个启用的脚本 rank 应该是 1，实际 %d", got)
	}
	if _, path, ok := st.EnabledFor("tx"); !ok || path != st.ScriptPath(a.ID) {
		t.Fatalf("EnabledFor 没找到: ok=%v path=%q", ok, path)
	}

	// 第二个脚本启用同一个源：两个都要保留，新启用的排在后面
	b, err := st.Add("B 脚本", []byte("// script b\n"), lxScriptMeta{}, lxTestSources())
	if err != nil {
		t.Fatalf("Add B: %v", err)
	}
	ent2, err := st.SetEnabled(b.ID, "tx", true)
	if err != nil {
		t.Fatalf("SetEnabled B: %v", err)
	}
	if !ent2.Enabled["tx"] {
		t.Fatal("B 没被启用")
	}
	if got := ent2.Rank["tx"]; got != 2 {
		t.Fatalf("新启用的脚本应该排在最后（rank=2），实际 %d", got)
	}
	if got, _ := st.Get(a.ID); !got.Enabled["tx"] {
		t.Fatal("A 被意外停用了，同源应该允许同时启用多个")
	}
	list := st.EnabledList("tx")
	if len(list) != 2 || list[0].ID != a.ID || list[1].ID != b.ID {
		t.Fatalf("同源启用顺序不对: %+v", list)
	}
	// 手工调序：B 提到最前面
	if _, err := st.SetOrder("tx", []string{b.ID, a.ID}); err != nil {
		t.Fatalf("SetOrder: %v", err)
	}
	if list := st.EnabledList("tx"); len(list) != 2 || list[0].ID != b.ID {
		t.Fatalf("SetOrder 之后顺序不对: %+v", list)
	}
	if _, err := st.SetOrder("tx", []string{a.ID, b.ID}); err != nil {
		t.Fatalf("SetOrder 还原: %v", err)
	}

	// 重新打开：启用状态必须持久化
	st2, err := OpenLXStore(dir)
	if err != nil {
		t.Fatalf("重新打开: %v", err)
	}
	if ent, _, ok := st2.EnabledFor("tx"); !ok || ent.ID != a.ID {
		t.Fatal("重新打开后启用状态丢了")
	}
	if got, ok := st2.Get(a.ID); !ok || !got.Enabled["tx"] {
		t.Fatalf("重新打开后 A 的启用状态不对: ok=%v enabled=%v", ok, got.Enabled["tx"])
	}
	if list := st2.EnabledList("tx"); len(list) != 2 {
		t.Fatalf("重新打开后同源启用数量不对: %d", len(list))
	}

	if err := st2.Delete(b.ID); err != nil {
		t.Fatalf("Delete: %v", err)
	}
	if _, err := os.Stat(st2.ScriptPath(b.ID)); !os.IsNotExist(err) {
		t.Fatalf("删除后脚本原文还在: %v", err)
	}
	if ent, _, ok := st2.EnabledFor("tx"); !ok || ent.ID != a.ID {
		t.Fatal("删掉 B 之后应该仍然回到 A")
	}
	if err := st2.Delete(a.ID); err != nil {
		t.Fatalf("Delete A: %v", err)
	}
	if _, _, ok := st2.EnabledFor("tx"); ok {
		t.Fatal("删掉全部启用脚本后仍然报告已启用")
	}
	if err := st2.Delete(b.ID); err == nil {
		t.Fatal("重复删除应该返回错误")
	}
}

func TestLxStoreRejectsBadSource(t *testing.T) {
	st, err := OpenLXStore(filepath.Join(t.TempDir(), "lx"))
	if err != nil {
		t.Fatalf("OpenLXStore: %v", err)
	}
	a, err := st.Add("A", []byte("// a"), lxScriptMeta{}, lxTestSources())
	if err != nil {
		t.Fatalf("Add: %v", err)
	}
	if _, err := st.SetEnabled(a.ID, "local", true); err == nil {
		t.Fatal("local 源现在还不支持，应该报错")
	}
	if _, err := st.SetEnabled(a.ID, "qqq", true); err == nil {
		t.Fatal("非法 source 应该报错")
	}
	if _, err := st.SetEnabled("missing", "tx", true); err == nil {
		t.Fatal("不存在的 id 应该报错")
	}
}

// 源名归一：前端/侧车写法都要能落到洛雪 key 上。
func TestLxSourceKey(t *testing.T) {
	cases := map[string]string{
		"tx": "tx", "QQ": "tx", "tencent": "tx", "qq音乐": "tx",
		"kw": "kw", "kuwo": "kw", "酷我": "kw",
		"kg": "kg", "kugou": "kg",
		"wy": "wy", "netease": "wy", "网易云": "wy",
		"mg": "mg", "migu": "mg", "咪咕": "mg",
		"local": "", "": "", "spotify": "",
	}
	for in, want := range cases {
		if got := lxSourceKey(in); got != want {
			t.Errorf("lxSourceKey(%q) = %q，期望 %q", in, got, want)
		}
	}
}

// 死掉的中转域名要能改写到同家族活镜像，且不能把源标识写错（wy/kw/kg/qq/mg）。
func TestLxMirrorURL(t *testing.T) {
	cases := []struct{ in, want string }{
		{"http://yinyue.haitangw.net/wy/wy.php?type=mp3&id=287398&level=exhigh",
			"https://musicapi.haitangw.net/music/wy.php?id=287398&level=exhigh&type=mp3"},
		{"http://yinyue.haitangw.net/kg/kg_song_kw.php?type=mp3&id=AAA&level=standard",
			"https://musicapi.haitangw.net/music/kg.php?id=AAA&level=standard&type=mp3"},
		{"http://yinyue.haitangw.net/qq/qq_kw.php?type=mp3&id=003&level=exhigh",
			"https://musicapi.haitangw.net/music/qq.php?id=003&level=exhigh&type=mp3"},
		{"https://musicapi.haitangw.net/music/wy.php?type=mp3&id=1", ""},
		{"https://car-er.kuwo.cn/a.mp3", ""},
		{"", ""},
	}
	for _, c := range cases {
		if got := lxMirrorURL(c.in); got != c.want {
			t.Errorf("lxMirrorURL(%q)=%q want %q", c.in, got, c.want)
		}
	}
}
