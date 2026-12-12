package main

import (
	"net/http/httptest"
	"os"
	"path/filepath"
	"testing"
)

// 在线歌单里的虚拟曲目一旦下载过，播放就该走本地文件：
// 同源同 id 命中 → serveFile 直接发本地字节，不再回环代理到在线源。
func TestServeFilePrefersLocalForDownloadedOnlineTrack(t *testing.T) {
	dir := t.TempDir()
	db, err := OpenDB(dir)
	if err != nil {
		t.Fatalf("OpenDB: %v", err)
	}
	audio := filepath.Join(dir, "夜曲.mp3")
	if err := os.WriteFile(audio, []byte("ID3-local-bytes"), 0o600); err != nil {
		t.Fatalf("写测试文件: %v", err)
	}
	db.UpsertTrack(&Track{ID: "t-local", Title: "夜曲", Path: audio, Format: "mp3"})
	db.Reindex()
	db.SetOnlineRef("netease", "1001", audio)

	// key 归一到「源小写 + id 去空白」，避免前端传参大小写不同就匹配不上。
	if got := db.LocalTrackForOnline("Netease", " 1001 "); got == nil || got.ID != "t-local" {
		t.Fatalf("同源同 id 应命中本地曲目，实际 %+v", got)
	}
	if got := db.LocalTrackForOnline("kuwo", "1001"); got != nil {
		t.Fatalf("不同源不能命中：%+v", got)
	}

	a := &API{db: db}
	rec := httptest.NewRecorder()
	req := httptest.NewRequest("GET", "/api/track/on-deadbeef/stream", nil)
	a.serveFile(rec, req, &Track{ID: "on-deadbeef", Title: "夜曲", OnlineSource: "netease", OnlineID: "1001"})
	if rec.Code != 200 {
		t.Fatalf("应 200 输出本地文件，实际 %d：%s", rec.Code, rec.Body.String())
	}
	if got := rec.Body.String(); got != "ID3-local-bytes" {
		t.Fatalf("输出的不是本地文件字节: %q", got)
	}
}

// 文件被删掉时必须回落到在线取流：localForOnline 得认「文件不在了」这件事，
// 否则用户点到的是 404 而不是在线播放。
func TestLocalForOnlineFallsBackWhenFileGone(t *testing.T) {
	dir := t.TempDir()
	db, err := OpenDB(dir)
	if err != nil {
		t.Fatalf("OpenDB: %v", err)
	}
	audio := filepath.Join(dir, "gone.mp3")
	if err := os.WriteFile(audio, []byte("x"), 0o600); err != nil {
		t.Fatalf("写测试文件: %v", err)
	}
	db.UpsertTrack(&Track{ID: "t-gone", Title: "没了", Path: audio, Format: "mp3"})
	db.Reindex()
	db.SetOnlineRef("netease", "2002", audio)
	a := &API{db: db}
	virtual := &Track{ID: "on-x", OnlineSource: "netease", OnlineID: "2002"}
	if got := a.localForOnline(virtual); got == nil || got.ID != "t-gone" {
		t.Fatalf("文件还在时应命中本地: %+v", got)
	}
	if err := os.Remove(audio); err != nil {
		t.Fatalf("删测试文件: %v", err)
	}
	if got := a.localForOnline(virtual); got != nil {
		t.Fatalf("文件已删就不该再用本地，实际 %+v", got)
	}
}
