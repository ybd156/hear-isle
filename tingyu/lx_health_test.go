package main

// LX 健康自检的单测：只测观测与限流，不依赖 node / 真实音源 / 真实时钟。

import (
	"bytes"
	"encoding/json"
	"fmt"
	"log"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

// lxHealthFake 造一个假时钟 + 抓日志的观测器。
func lxHealthFake() (*lxHealth, *time.Time, *[]string) {
	h := newLXHealth()
	now := time.Date(2026, 12, 12, 12, 0, 0, 0, time.UTC)
	logs := []string{}
	h.now = func() time.Time { return now }
	h.emit = func(format string, args ...any) { logs = append(logs, fmt.Sprintf(format, args...)) }
	return h, &now, &logs
}

func lxHealthScript(name, id string, rank int) lxScriptEntry {
	return lxScriptEntry{ID: id, Name: name, Rank: map[string]int{"wy": rank}}
}

const lxDeadURL = "http://yinyue.haitangw.net/music/wy.php?id=1&quality=320k"

// 事故 B 的判据：连续 3 次给出同一个死镜像 → suspect，且只在这个阈值上报警一次。
func TestLXHealthSuspectAfterThreeDeadMirrorHits(t *testing.T) {
	h, _, logs := lxHealthFake()
	script := lxHealthScript("非常刀", "5dac36969137", 2)
	for i := 0; i < 3; i++ {
		h.observeLink("wy", script, 3, lxDeadURL)
	}
	e := h.stats[lxHealthKey("wy", "5dac36969137")]
	if e == nil {
		t.Fatal("没有记下观测")
	}
	if e.deadHits != 3 || e.streak != 3 {
		t.Fatalf("deadHits/streak 应为 3/3，实际 %d/%d", e.deadHits, e.streak)
	}
	if !e.suspect {
		t.Fatal("连续 3 次死镜像应该置 suspect")
	}
	if len(*logs) != 1 {
		t.Fatalf("阈值上应该只产生 1 条 WARN，实际 %d 条：%v", len(*logs), *logs)
	}
	got := (*logs)[0]
	for _, want := range []string{"[lx-health]", "非常刀", "5dac36969137", "yinyue.haitangw.net", "wy", "rank=2", "第 3 顺位"} {
		if !strings.Contains(got, want) {
			t.Fatalf("WARN 缺少 %q：%s", want, got)
		}
	}
}

// 中间插一条正常链：连续计数归零，但 hits 的历史保留（用来判断「偶发」还是「废了」）。
func TestLXHealthDeadStreakResetsOnLiveLink(t *testing.T) {
	h, _, _ := lxHealthFake()
	script := lxHealthScript("非常刀", "5dac36969137", 2)
	h.observeLink("wy", script, 1, lxDeadURL)
	h.observeLink("wy", script, 1, lxDeadURL)
	h.observeLink("wy", script, 1, "http://m701.music.126.net/a.mp3")
	h.observeLink("wy", script, 1, lxDeadURL)
	e := h.stats[lxHealthKey("wy", "5dac36969137")]
	if e.streak != 1 {
		t.Fatalf("插入正常链后连击应归零再计 1，实际 %d", e.streak)
	}
	if e.suspect {
		t.Fatal("没有连续 3 次，不该 suspect")
	}
	if e.hits["yinyue.haitangw.net"] != 3 || e.deadHits != 3 {
		t.Fatalf("hits/deadHits 应保留 3/3，实际 %d/%d", e.hits["yinyue.haitangw.net"], e.deadHits)
	}
	if e.lastHost != "yinyue.haitangw.net" {
		t.Fatalf("lastHost 应是最后一次的 host，实际 %q", e.lastHost)
	}
}

// 限流：窗口内只出 1 条 WARN，计数器照常累加；过窗口才允许第二条。
func TestLXHealthWarnRateLimited(t *testing.T) {
	h, now, logs := lxHealthFake()
	script := lxHealthScript("非常刀", "5dac36969137", 2)
	for i := 0; i < 4; i++ {
		h.observeLink("wy", script, 1, lxDeadURL)
	}
	if len(*logs) != 1 {
		t.Fatalf("10 分钟窗口内应只有 1 条 WARN，实际 %d 条", len(*logs))
	}
	e := h.stats[lxHealthKey("wy", "5dac36969137")]
	if e.deadHits != 4 {
		t.Fatalf("限流不该压计数，deadHits 应为 4，实际 %d", e.deadHits)
	}
	*now = now.Add(lxHealthWarnWindow + time.Second)
	h.observeLink("wy", script, 1, lxDeadURL)
	if len(*logs) != 2 {
		t.Fatalf("过窗口后应再出 1 条 WARN，实际共 %d 条", len(*logs))
	}
	if e.deadHits != 5 {
		t.Fatalf("deadHits 应为 5，实际 %d", e.deadHits)
	}
}

// 事故 A 的数字化：失败按 (source, script) 累加，同样限流。
func TestLXHealthFailCountsAndRateLimit(t *testing.T) {
	h, _, logs := lxHealthFake()
	script := lxHealthScript("非常刀", "5dac36969137", 1)
	err := fmt.Errorf("脚本 非常刀：无效URL")
	h.observeFail("wy", script, err)
	h.observeFail("wy", script, err)
	e := h.stats[lxHealthKey("wy", "5dac36969137")]
	if e.fails != 2 || e.failStreak != 2 {
		t.Fatalf("fails/failStreak 应为 2/2，实际 %d/%d", e.fails, e.failStreak)
	}
	if len(*logs) != 1 {
		t.Fatalf("窗口内失败只该报 1 条，实际 %d 条", len(*logs))
	}
	if !strings.Contains((*logs)[0], "连续 1 次取链失败") || !strings.Contains((*logs)[0], "无效URL") {
		t.Fatalf("失败 WARN 文本不对：%s", (*logs)[0])
	}
	// 换到链之后失败连击归零，但 fails 总数保留
	h.observeLink("wy", script, 1, "http://m701.music.126.net/a.mp3")
	if e.failStreak != 0 {
		t.Fatalf("成功一次后 failStreak 应归零，实际 %d", e.failStreak)
	}
	if e.fails != 2 {
		t.Fatalf("fails 总数应保留 2，实际 %d", e.fails)
	}
}

// 没有观测时 /api/lx/health 必须是 200 + 空列表（不是 404，也不是 null）。
func TestLXHealthEndpointEmpty(t *testing.T) {
	env := newOnlineEnv(t, "")
	code, raw := env.do(t, "GET", "/api/lx/health", env.token, nil)
	if code != 200 {
		t.Fatalf("GET /api/lx/health -> %d %s", code, raw)
	}
	var out struct {
		Code int `json:"code"`
		Data struct {
			Scripts []map[string]any `json:"scripts"`
		} `json:"data"`
	}
	if err := json.Unmarshal(raw, &out); err != nil {
		t.Fatalf("响应不是 JSON：%s", raw)
	}
	if out.Data.Scripts == nil {
		t.Fatalf("scripts 不能是 null：%s", raw)
	}
	if len(out.Data.Scripts) != 0 {
		t.Fatalf("没有观测时应为空，实际 %s", raw)
	}
}

// /api/lx/scripts 必须顺带给出同一份 health 快照（运维一次调用看全）。
func TestLXScriptsResponseCarriesHealth(t *testing.T) {
	env := newOnlineEnv(t, "")
	data := env.data(t, "GET", "/api/lx/scripts", nil)
	health, ok := data["health"].(map[string]any)
	if !ok {
		t.Fatalf("/api/lx/scripts 缺 health 字段：%v", data)
	}
	scripts, ok := health["scripts"].([]any)
	if !ok {
		t.Fatalf("health.scripts 形状不对：%v", health)
	}
	if len(scripts) != 0 {
		t.Fatalf("没观测时 health.scripts 应为空，实际 %v", scripts)
	}
}

// 脚本删掉之后不能再在快照里留残影（只剥 id 没有名字的那种行）。
func TestLXHealthSnapshotDropsDeletedScript(t *testing.T) {
	h, _, _ := lxHealthFake()
	dir := filepath.Join(t.TempDir(), "lx")
	st, err := OpenLXStore(dir)
	if err != nil {
		t.Fatalf("OpenLXStore: %v", err)
	}
	srcs := map[string]lxSourceDecl{"wy": {Actions: []string{"musicUrl"}, Qualitys: []string{"320k"}}}
	ent, err := st.Add("非常刀", []byte("// a\n"), lxScriptMeta{}, srcs)
	if err != nil {
		t.Fatalf("Add: %v", err)
	}
	if _, err := st.SetEnabled(ent.ID, "wy", true); err != nil {
		t.Fatalf("SetEnabled: %v", err)
	}
	h.observeLink("wy", ent, 1, lxDeadURL)

	snap := h.snapshot(&lxRuntime{store: st})
	if len(snap.Scripts) != 1 || snap.Scripts[0].Name != "非常刀" {
		t.Fatalf("健康脚本应带名字返回：%+v", snap.Scripts)
	}
	if err := st.Delete(ent.ID); err != nil {
		t.Fatalf("Delete: %v", err)
	}
	if snap := h.snapshot(&lxRuntime{store: st}); len(snap.Scripts) != 0 {
		t.Fatalf("脚本删除后快照应清空，实际 %+v", snap.Scripts)
	}
}

// 启动自检：第一屏要能看出「谁排第几」和「哪个脚本文件不见了」。
func TestLXHealthStartupLogsOrderAndMissingFile(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "lx")
	st, err := OpenLXStore(dir)
	if err != nil {
		t.Fatalf("OpenLXStore: %v", err)
	}
	srcs := map[string]lxSourceDecl{"wy": {Actions: []string{"musicUrl"}, Qualitys: []string{"320k"}}}
	first, err := st.Add("非常刀", []byte("// a\n"), lxScriptMeta{}, srcs)
	if err != nil {
		t.Fatalf("Add: %v", err)
	}
	second, err := st.Add("changqing", []byte("// b\n"), lxScriptMeta{}, srcs)
	if err != nil {
		t.Fatalf("Add: %v", err)
	}
	if _, err := st.SetEnabled(first.ID, "wy", true); err != nil {
		t.Fatalf("SetEnabled: %v", err)
	}
	if _, err := st.SetEnabled(second.ID, "wy", true); err != nil {
		t.Fatalf("SetEnabled: %v", err)
	}
	// 第二个脚本的文件被手工删掉：启动日志要把它点出来，而不是静默跳过。
	if err := os.Remove(st.ScriptPath(second.ID)); err != nil {
		t.Fatalf("Remove: %v", err)
	}

	var buf bytes.Buffer
	old := log.Writer()
	log.SetOutput(&buf)
	defer log.SetOutput(old)
	st.logHealthStartup()
	out := buf.String()

	wantOrder := fmt.Sprintf("[lx-health] wy 启用脚本按序：1=非常刀(%s)", first.ID)
	if !strings.Contains(out, wantOrder) {
		t.Fatalf("启动日志缺少排序行：\n%s", out)
	}
	if !strings.Contains(out, second.ID+"(缺失)") {
		t.Fatalf("启动日志没有点出缺失的脚本文件：\n%s", out)
	}
}
