package main

import (
	"os"
	"testing"
)

// 批量删除必须和单曲删除同语义：按「同一首歌」整组删，mode 决定
// 只动索引 / 进回收站 / 连文件永久删。前端「全选」就是靠这个接口一次删完。
func TestBatchDeleteTracks(t *testing.T) {
	env := newTestEnv(t)
	env.waitScan(t)

	tracks, _, _ := env.db.Snapshot()
	if len(tracks) < 3 {
		t.Fatalf("测试库应有 3 首以上，实际 %d", len(tracks))
	}
	ids := []string{tracks[0].ID, tracks[1].ID}
	paths := []string{tracks[0].Path, tracks[1].Path}
	for _, p := range paths {
		if _, err := os.Stat(p); err != nil {
			t.Fatalf("准备阶段文件不在: %s", p)
		}
	}

	resp := env.data(t, "POST", "/api/tracks/batch-delete?mode=purge", map[string]any{"ids": ids})
	if got := resp["removed"].(float64); got < 2 {
		t.Fatalf("removed 应 ≥ 2，实际 %v", got)
	}
	for _, id := range ids {
		if env.db.Track(id) != nil {
			t.Fatalf("曲目 %s 仍留在索引里", id)
		}
	}
	// purge 模式要连磁盘文件一起删
	for _, p := range paths {
		if _, err := os.Stat(p); !os.IsNotExist(err) {
			t.Fatalf("purge 模式应删掉文件，%s 还在（err=%v）", p, err)
		}
	}
}

// 空 ids / 全是无效 id 要给出明确的 4xx，而不是 500 或者「成功删了 0 条」。
func TestBatchDeleteTracksEdgeCases(t *testing.T) {
	env := newTestEnv(t)
	env.waitScan(t)

	code, body := env.do(t, "POST", "/api/tracks/batch-delete", env.token, map[string]any{"ids": []string{}})
	if code != 400 {
		t.Fatalf("空 ids 应 400，实际 %d：%s", code, body)
	}

	code, body = env.do(t, "POST", "/api/tracks/batch-delete", env.token,
		map[string]any{"ids": []string{"不存在的id"}})
	if code != 404 {
		t.Fatalf("全是无效 id 应 404，实际 %d：%s", code, body)
	}
}

// 批量删下载记录：默认只删记录，file=1 时连落盘文件一起删。
func TestBatchDeleteDownloads(t *testing.T) {
	env := newTestEnv(t)
	env.waitScan(t)

	keep := tracksPath(t, env, 0)
	drop := tracksPath(t, env, 1)
	env.db.AddDownload(Download{Name: "保留记录", OK: true, Path: keep})
	env.db.AddDownload(Download{Name: "删记录和文件", OK: true, Path: drop})

	items := env.db.DownloadsRaw()
	if len(items) < 2 {
		t.Fatalf("下载记录应 ≥ 2 条，实际 %d", len(items))
	}
	ids := []string{items[0].ID, items[1].ID}

	resp := env.data(t, "POST", "/api/downloads/batch-delete?file=1", map[string]any{"ids": ids})
	if got := resp["removed"].(float64); got != float64(len(ids)) {
		t.Fatalf("removed 应为 %d，实际 %v", len(ids), got)
	}
	if left := env.db.DownloadsRaw(); len(left) != 0 {
		t.Fatalf("记录应被删干净，还剩 %d 条", len(left))
	}
	// file=1：记录里指向曲库内的文件要真删掉
	if _, err := os.Stat(drop); !os.IsNotExist(err) {
		t.Fatalf("file=1 应删掉 %s（err=%v）", drop, err)
	}
}

// tracksPath 取第 i 首曲目的磁盘路径（测试里用来核对文件是否真被删）。
func tracksPath(t *testing.T, env *testEnv, i int) string {
	t.Helper()
	tracks, _, _ := env.db.Snapshot()
	if len(tracks) <= i {
		t.Fatalf("测试库曲目不够：要第 %d 首，只有 %d 首", i+1, len(tracks))
	}
	return tracks[i].Path
}
