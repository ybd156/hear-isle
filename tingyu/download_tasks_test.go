package main

import (
	"fmt"
	"os"
	"path/filepath"
	"testing"
)

// ===== 下载任务注册表 =====

func TestDLRegistryLifecycle(t *testing.T) {
	r := newDLRegistry()
	task := r.Begin(downloadMeta{Name: "夜曲", Singer: "周杰伦", Source: "netease"})
	if task.ID == "" || task.State != dlTaskRunning {
		t.Fatalf("新任务状态不对: %+v", task)
	}
	if n := r.Running(); n != 1 {
		t.Fatalf("进行中应为 1，实际 %d", n)
	}

	task.setTotal(1000)
	task.addBytes(300)
	list := r.List()
	if len(list) != 1 {
		t.Fatalf("应有一条任务，实际 %d", len(list))
	}
	if got := list[0]["bytes"].(int64); got != 300 {
		t.Fatalf("已下载字节应为 300，实际 %d", got)
	}
	if got := list[0]["total"].(int64); got != 1000 {
		t.Fatalf("总字节应为 1000，实际 %d", got)
	}

	task.done("/music/在线/夜曲.mp3", 0)
	if n := r.Running(); n != 0 {
		t.Fatalf("完成后进行中应为 0，实际 %d", n)
	}
	list = r.List()
	if list[0]["state"] != dlTaskDone {
		t.Fatalf("状态应为 done，实际 %v", list[0]["state"])
	}
	if list[0]["path"] != "/music/在线/夜曲.mp3" {
		t.Fatalf("路径没记下来: %v", list[0]["path"])
	}
}

func TestDLRegistryFail(t *testing.T) {
	r := newDLRegistry()
	task := r.Begin(downloadMeta{Name: "晴天"})
	task.fail(fmt.Errorf("直链返回 403"))
	item := r.List()[0]
	if item["state"] != dlTaskFailed {
		t.Fatalf("状态应为 failed，实际 %v", item["state"])
	}
	if item["error"] != "直链返回 403" {
		t.Fatalf("错误信息没带上: %v", item["error"])
	}
	// 失败后不能再被 done 覆盖成成功
	task.done("/x.mp3", 10)
	if r.List()[0]["state"] != dlTaskFailed {
		t.Fatalf("失败任务被改成了成功")
	}
}

func TestDLRegistryTrim(t *testing.T) {
	r := newDLRegistry()
	running := r.Begin(downloadMeta{Name: "还在下"})
	for i := 0; i < dlKeepFinished+20; i++ {
		t := r.Begin(downloadMeta{Name: fmt.Sprintf("第 %d 首", i)})
		t.done("", 0)
	}
	list := r.List()
	if len(list) > dlKeepFinished+1 {
		t.Fatalf("已完成任务应被裁剪到 %d 条，实际 %d", dlKeepFinished, len(list))
	}
	// 正在跑的任务不能被裁掉
	found := false
	for _, it := range list {
		if it["id"] == running.ID {
			found = true
		}
	}
	if !found {
		t.Fatal("裁剪把进行中的任务也丢了")
	}
}

// ===== 记录删除 =====

// newTestDB 起一个空库（只测记录层，不需要曲库/扫描器）。
func newTestDB(t *testing.T) *DB {
	t.Helper()
	db, err := OpenDB(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	return db
}

func TestDownloadRecordHasIDAndDeletes(t *testing.T) {
	db := newTestDB(t)
	db.AddDownload(Download{Name: "A", OK: true, Path: "/x/a.mp3"})
	db.AddDownload(Download{Name: "B", OK: false, Error: "超时"})

	raw := db.DownloadsRaw()
	if len(raw) != 2 {
		t.Fatalf("应有 2 条记录，实际 %d", len(raw))
	}
	for _, d := range raw {
		if d.ID == "" {
			t.Fatalf("记录缺少 id: %+v", d)
		}
	}
	total, ok, failed := db.DownloadStats()
	if total != 2 || ok != 1 || failed != 1 {
		t.Fatalf("统计不对: total=%d ok=%d failed=%d", total, ok, failed)
	}

	got, found := db.DeleteDownload(raw[0].ID)
	if !found || got.Name != "A" {
		t.Fatalf("删除失败: %+v found=%v", got, found)
	}
	if _, found := db.DeleteDownload(raw[0].ID); found {
		t.Fatal("同一条记录被删了两次")
	}
	if _, found := db.DeleteDownload("不存在"); found {
		t.Fatal("不存在的 id 不该删成功")
	}
	if total, _, _ := db.DownloadStats(); total != 1 {
		t.Fatalf("删后应剩 1 条，实际 %d", total)
	}
}

// ===== HTTP：列表计数 + 单删 + 连文件删 =====

func TestDownloadsAPIListAndDelete(t *testing.T) {
	env := newTestEnv(t)
	env.waitScan(t)

	file := filepath.Join(env.lib, "在线", "测试曲.mp3")
	if err := os.MkdirAll(filepath.Dir(file), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(file, []byte("fake audio"), 0o644); err != nil {
		t.Fatal(err)
	}
	env.db.AddDownload(Download{Name: "测试曲", Singer: "某人", OK: true, Path: file, Bytes: 10})
	env.db.AddDownload(Download{Name: "失败曲", OK: false, Error: "直链返回 403"})

	d := env.data(t, "GET", "/api/downloads", nil)
	counts := d["counts"].(map[string]any)
	if counts["done"].(float64) != 1 || counts["failed"].(float64) != 1 {
		t.Fatalf("计数不对: %+v", counts)
	}
	items := d["items"].([]any)
	if len(items) != 2 {
		t.Fatalf("应返回 2 条记录，实际 %d", len(items))
	}
	first := items[0].(map[string]any)
	if first["id"] == "" {
		t.Fatal("列表里的记录缺少 id")
	}

	// 只删记录，文件保留
	code, raw := env.do(t, "DELETE", "/api/downloads/"+first["id"].(string), env.token, nil)
	if code != 200 {
		t.Fatalf("删记录 -> %d %s", code, raw)
	}
	if _, err := os.Stat(file); err != nil {
		t.Fatalf("只删记录时文件不该被动: %v", err)
	}
	if total, _, _ := env.db.DownloadStats(); total != 1 {
		t.Fatalf("删后应剩 1 条，实际 %d", total)
	}

	// 删不存在的 id
	if code, _ := env.do(t, "DELETE", "/api/downloads/没有这条", env.token, nil); code != 404 {
		t.Fatalf("删不存在的记录应 404，实际 %d", code)
	}
}

func TestDeleteDownloadWithFile(t *testing.T) {
	env := newTestEnv(t)
	env.waitScan(t)

	file := filepath.Join(env.lib, "在线", "连文件.mp3")
	if err := os.MkdirAll(filepath.Dir(file), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(file, []byte("fake audio"), 0o644); err != nil {
		t.Fatal(err)
	}
	env.db.AddDownload(Download{Name: "连文件", OK: true, Path: file})
	id := env.db.DownloadsRaw()[0].ID

	d := env.data(t, "DELETE", "/api/downloads/"+id+"?file=1", nil)
	if d["filesRemoved"].(float64) != 1 {
		t.Fatalf("应删掉 1 个文件: %+v", d)
	}
	if _, err := os.Stat(file); !os.IsNotExist(err) {
		t.Fatalf("文件应该已被删除，stat err=%v", err)
	}
	env.waitScan(t)
}

func TestDeleteDownloadFileOutsideLibraryRefused(t *testing.T) {
	env := newTestEnv(t)
	env.waitScan(t)

	outside := filepath.Join(t.TempDir(), "别动我.mp3")
	if err := os.WriteFile(outside, []byte("x"), 0o644); err != nil {
		t.Fatal(err)
	}
	env.db.AddDownload(Download{Name: "越界", OK: true, Path: outside})
	id := env.db.DownloadsRaw()[0].ID

	d := env.data(t, "DELETE", "/api/downloads/"+id+"?file=1", nil)
	if d["filesFailed"].(float64) != 1 {
		t.Fatalf("曲库外的文件应被拒绝: %+v", d)
	}
	if _, err := os.Stat(outside); err != nil {
		t.Fatalf("曲库外的文件不该被删: %v", err)
	}
}

func TestClearDownloadsWithFiles(t *testing.T) {
	env := newTestEnv(t)
	env.waitScan(t)

	dir := filepath.Join(env.lib, "在线")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	var files []string
	for i := 0; i < 2; i++ {
		p := filepath.Join(dir, fmt.Sprintf("清空%d.mp3", i))
		if err := os.WriteFile(p, []byte("x"), 0o644); err != nil {
			t.Fatal(err)
		}
		files = append(files, p)
		env.db.AddDownload(Download{Name: "清空", OK: true, Path: p})
	}

	d := env.data(t, "DELETE", "/api/downloads?file=1", nil)
	if d["filesRemoved"].(float64) != 2 {
		t.Fatalf("应删掉 2 个文件: %+v", d)
	}
	if total, _, _ := env.db.DownloadStats(); total != 0 {
		t.Fatalf("记录应被清空，实际 %d", total)
	}
	for _, p := range files {
		if _, err := os.Stat(p); !os.IsNotExist(err) {
			t.Fatalf("%s 应该已被删除", p)
		}
	}
	env.waitScan(t)
}
