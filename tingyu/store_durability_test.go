package main

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// 库文件是唯一真源：写坏一次就没了全部索引，所以 saveLocked 必须留上一版 .bak，
// 而 OpenDB 在读到坏文件时必须真的用上它（只留 .broken 副本仍然要用户手工救）。
func TestSaveKeepsBakAndOpenDBRecoversFromIt(t *testing.T) {
	dir := t.TempDir()
	db, err := OpenDB(dir)
	if err != nil {
		t.Fatalf("OpenDB: %v", err)
	}
	db.UpsertTrack(&Track{ID: "t1", Root: dir, RelPath: "a.mp3", Title: "A"})
	db.Save()
	// 第二次保存才会把「有内容的那一版」挪进 .bak
	db.UpsertTrack(&Track{ID: "t2", Root: dir, RelPath: "b.mp3", Title: "B"})
	db.Save()

	bak := filepath.Join(dir, "library.json.bak")
	if _, err := os.Stat(bak); err != nil {
		t.Fatalf("保存两次后应存在 %s: %v", bak, err)
	}

	// 把主文件写成半截 JSON，模拟写坏/掉电
	if err := os.WriteFile(filepath.Join(dir, "library.json"), []byte(`{"tracks":[`), 0o600); err != nil {
		t.Fatalf("写坏主文件: %v", err)
	}
	db2, err := OpenDB(dir)
	if err != nil {
		t.Fatalf("OpenDB(损坏后): %v", err)
	}
	tracks, _, _ := db2.Snapshot()
	if !snapshotHas(tracks, "t1") {
		t.Fatalf(".bak 里有一版完整库（含 t1），却按空库或残缺库启动，实际 %d 首", len(tracks))
	}
	// 坏文件本身仍要留档，供手工修复
	ents, _ := os.ReadDir(dir)
	found := false
	for _, e := range ents {
		if strings.Contains(e.Name(), ".broken-") {
			found = true
		}
	}
	if !found {
		t.Fatalf("坏库原文没有另存为 .broken-<时间戳>，用户无从手工修复")
	}
}

// 删除必须当场落盘：以前只改内存等「攒够 200 条改动」，重启后被删的歌会原样回来。
func TestRemoveTrackPersistsImmediately(t *testing.T) {
	dir := t.TempDir()
	db, err := OpenDB(dir)
	if err != nil {
		t.Fatalf("OpenDB: %v", err)
	}
	db.UpsertTrack(&Track{ID: "t1", Root: dir, RelPath: "a.mp3", Title: "A"})
	db.Save()
	if !snapshotHas(snapshotOf(db), "t1") {
		t.Fatalf("写入后应能查到 t1")
	}

	db.RemoveTrack("t1")
	if snapshotHas(snapshotOf(db), "t1") {
		t.Fatalf("RemoveTrack 后内存里不该还有 t1")
	}

	// 不调用任何额外 Save，直接重新打开
	db2, err := OpenDB(dir)
	if err != nil {
		t.Fatalf("OpenDB(重开): %v", err)
	}
	if snapshotHas(snapshotOf(db2), "t1") {
		t.Fatalf("删除没有落盘：重开后 t1 又回来了")
	}
}

// 日志落盘前的脱敏：口令/token 出现在 body 里时不能原样进日志。
func TestRedactBodyMasksSecrets(t *testing.T) {
	cases := []struct{ in, want string }{
		{`{"password":"hunter2"}`, `"password":"***"`},
		{`{"token":"abc123","user":"admin"}`, `"token":"***"`},
		{`user=admin&pwd=hunter2`, `pwd=***`},
		{`{"authx":"deadbeef"}`, `"authx":"***"`},
		// 本项目登录体就是 {"name":..,"pw":..}：早先没列 pw，真实口令会明文落盘。
		{`{"name":"admin","pw":"hunter2"}`, `"pw":"***"`},
		// 引号值里带空格：单字符类写法会在空格处截断，后半段照样泄漏。
		{`{"password":"a b c"}`, `"password":"***"`},
		{`pass=abc123&remember=1`, `pass=***`},
		{`{"client_secret":"s3cret"}`, `"client_secret":"***"`},
	}
	for _, c := range cases {
		got := redactBody(c.in)
		if !strings.Contains(got, c.want) {
			t.Fatalf("redactBody(%q) = %q，应含 %q", c.in, got, c.want)
		}
		for _, leak := range []string{"hunter2", "abc123", "deadbeef", "s3cret", "a b c"} {
			if strings.Contains(got, leak) {
				t.Fatalf("redactBody(%q) 仍泄漏明文 %q：%q", c.in, leak, got)
			}
		}
	}
	if in := `{"title":"夜曲","artist":"周杰伦"}`; redactBody(in) != in {
		t.Fatalf("普通字段不该被改动：%q", redactBody(in))
	}
}

func snapshotOf(db *DB) []*Track {
	tracks, _, _ := db.Snapshot()
	return tracks
}

func snapshotHas(tracks []*Track, id string) bool {
	for _, t := range tracks {
		if t.ID == id {
			return true
		}
	}
	return false
}
