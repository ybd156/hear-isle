package main

// 运行日志查看端点（logs.go）的单元测试：
// 只覆盖「尾部读取 + 过滤 + 截断」这三件容易写错的事，不碰真实日志目录。

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"strconv"
	"strings"
	"testing"
)

func TestTailFileLinesReadsTailAndDropsPartialLine(t *testing.T) {
	dir := t.TempDir()
	path := dir + "/app.log"
	var b strings.Builder
	for i := 0; i < 500; i++ {
		b.WriteString("line-")
		b.WriteString(strings.Repeat("x", 40))
		b.WriteString("-")
		b.WriteString(strconv.Itoa(i))
		b.WriteString("\n")
	}
	if err := os.WriteFile(path, []byte(b.String()), 0o644); err != nil {
		t.Fatal(err)
	}
	// 只给 200 字节窗口：第一行必然是被截断的半行，必须丢掉
	lines, err := tailFileLines(path, 200)
	if err != nil {
		t.Fatalf("tailFileLines: %v", err)
	}
	if len(lines) == 0 {
		t.Fatal("尾部读取返回 0 行")
	}
	for _, ln := range lines {
		if !strings.HasPrefix(ln, "line-") {
			t.Fatalf("出现被截断的残行：%q", ln)
		}
	}
	if !strings.HasSuffix(lines[len(lines)-1], "-499") {
		t.Fatalf("最后一行不是最新一条：%q", lines[len(lines)-1])
	}
}

func TestHandleLogsFilterAndLimit(t *testing.T) {
	dir := t.TempDir()
	path := dir + "/app.log"
	body := strings.Join([]string{
		"2026/12/12 [preview] 直连模式：302 交给客户端拉流",
		"2026/12/12 GET /api/online/meta -> 200",
		"2026/12/12 [preview] 上游返回空响应（读不到首字节）",
		"2026/12/12 GET /api/online/preview -> 502",
	}, "\n") + "\n"
	if err := os.WriteFile(path, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
	SetLogPath(path)
	t.Cleanup(func() { SetLogPath("") })

	a := &API{}
	req := httptest.NewRequest(http.MethodGet, "/api/logs?lines=2&q=PREVIEW", nil)
	rec := httptest.NewRecorder()
	a.handleLogs(rec, req)
	if rec.Code != 200 {
		t.Fatalf("状态码 %d，body=%s", rec.Code, rec.Body.String())
	}
	var resp struct {
		Data struct {
			Lines []string `json:"lines"`
			Total int      `json:"total"`
			Shown int      `json:"shown"`
		} `json:"data"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &resp); err != nil {
		t.Fatalf("解析响应：%v", err)
	}
	if resp.Data.Total != 3 {
		t.Fatalf("过滤后应有 3 行（大小写不敏感），实际 %d", resp.Data.Total)
	}
	if resp.Data.Shown != 2 || len(resp.Data.Lines) != 2 {
		t.Fatalf("lines=2 应只回最后 2 行，实际 shown=%d lines=%d", resp.Data.Shown, len(resp.Data.Lines))
	}
	if !strings.Contains(resp.Data.Lines[1], "502") {
		t.Fatalf("最后一行应是最新的 502，实际 %q", resp.Data.Lines[1])
	}
}

func TestHandleLogsWithoutPath(t *testing.T) {
	SetLogPath("")
	t.Cleanup(func() { SetLogPath("") })
	a := &API{}
	rec := httptest.NewRecorder()
	a.handleLogs(rec, httptest.NewRequest(http.MethodGet, "/api/logs", nil))
	if rec.Code != 409 {
		t.Fatalf("未配置日志文件应回 409，实际 %d", rec.Code)
	}
}
