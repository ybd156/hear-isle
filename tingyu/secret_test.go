package main

import (
	"bytes"
	"crypto/md5"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

// 用完即弃：确认库里既不存明文，也不存 base64(明文)。
func TestPasswordNotStoredInPlaintext(t *testing.T) {
	dir := t.TempDir()
	db, err := OpenDB(dir)
	if err != nil {
		t.Fatal(err)
	}
	const pw = "Tingyu-Pass-9x"
	if _, err := db.CreateUser("alice", pw, false); err != nil {
		t.Fatal(err)
	}
	raw, err := os.ReadFile(filepath.Join(dir, "library.json"))
	if err != nil {
		t.Fatal(err)
	}
	if bytes.Contains(raw, []byte(pw)) {
		t.Fatal("library.json 里出现了明文口令")
	}
	if bytes.Contains(raw, []byte(base64.StdEncoding.EncodeToString([]byte(pw)))) {
		t.Fatal("library.json 里出现了 base64(明文口令)")
	}
	var p persisted
	if err := json.Unmarshal(raw, &p); err != nil {
		t.Fatal(err)
	}
	u := p.Users["alice"]
	if u == nil {
		t.Fatal("alice 没落盘")
	}
	if !strings.HasPrefix(u.Enc, secretPrefix) {
		t.Fatalf("Enc 没有加密前缀: %q", u.Enc)
	}
	if plain, ok := openSecret(u.Enc); !ok || plain != pw {
		t.Fatalf("还原口令失败: %q ok=%v", plain, ok)
	}
}

// 老库（base64 明文）打开后应就地加密，且重复打开不会二次加密。
func TestLegacyPlaintextPasswordMigrated(t *testing.T) {
	dir := t.TempDir()
	const pw = "Secret123"
	legacy := persisted{
		Version: 1,
		Users: map[string]*User{
			"admin": {
				Name: "admin", Salt: "s", Hash: hashPassword("s", pw),
				Enc: base64.StdEncoding.EncodeToString([]byte(pw)),
			},
		},
	}
	b, err := json.Marshal(&legacy)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "library.json"), b, 0o600); err != nil {
		t.Fatal(err)
	}

	for round := 1; round <= 2; round++ {
		db, err := OpenDB(dir)
		if err != nil {
			t.Fatalf("第 %d 次打开失败: %v", round, err)
		}
		u := db.User("admin")
		if u == nil {
			t.Fatal("admin 丢了")
		}
		if !strings.HasPrefix(u.Enc, secretPrefix) {
			t.Fatalf("第 %d 次打开后 Enc 仍未加密: %q", round, u.Enc)
		}
		if plain, ok := openSecret(u.Enc); !ok || plain != pw {
			t.Fatalf("第 %d 次打开后还原失败: %q ok=%v", round, plain, ok)
		}
	}
	raw, err := os.ReadFile(filepath.Join(dir, "library.json"))
	if err != nil {
		t.Fatal(err)
	}
	if bytes.Contains(raw, []byte(base64.StdEncoding.EncodeToString([]byte(pw)))) {
		t.Fatal("迁移后库里仍留着 base64(明文)")
	}
}

// Subsonic 的 t=md5(password+salt) 必须仍然可用（Enc 是加密存储，不是哈希）。
func TestSubsonicTokenAuthAfterSealing(t *testing.T) {
	env := newTestEnv(t)
	const salt = "abcdefgh"
	sum := md5.Sum([]byte("admin" + salt))
	q := "/rest/getAlbumList2?u=admin&s=" + salt + "&t=" + hex.EncodeToString(sum[:]) + "&v=1.16.1&c=test&f=json"
	code, body := env.do(t, "GET", q, "", nil)
	if code != 200 {
		t.Fatalf("token 认证请求失败 %d: %s", code, body)
	}
	var resp map[string]any
	if err := json.Unmarshal(body, &resp); err != nil {
		t.Fatal(err)
	}
	r, ok := resp["subsonic-response"].(map[string]any)
	if !ok || r["status"] != "ok" {
		t.Fatalf("token 认证应通过，实际 %v", r["status"])
	}
}

// 库文件解析失败时必须先把原文另存，不能静默当空库继续跑（下一次保存会覆盖）。
func TestCorruptLibraryQuarantined(t *testing.T) {
	dir := t.TempDir()
	bad := []byte(`{"version":1,"tracks":[{"id":`)
	path := filepath.Join(dir, "library.json")
	if err := os.WriteFile(path, bad, 0o600); err != nil {
		t.Fatal(err)
	}
	db, err := OpenDB(dir)
	if err != nil {
		t.Fatalf("坏库不应导致启动失败: %v", err)
	}
	if tracks, _, _ := db.Snapshot(); len(tracks) != 0 {
		t.Fatalf("坏库应按空库启动，实际 %d 首", len(tracks))
	}
	matches, err := filepath.Glob(path + ".broken-*")
	if err != nil {
		t.Fatal(err)
	}
	if len(matches) != 1 {
		t.Fatalf("应另存 1 份坏库，实际 %d 份: %v", len(matches), matches)
	}
	got, err := os.ReadFile(matches[0])
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(got, bad) {
		t.Fatal("另存的坏库内容与原文不一致")
	}
}

// 老库只缺 transcodeBitrate 时，不能把用户调过的其它设置整体抹回默认。
func TestSettingsDefaultsDoNotWipe(t *testing.T) {
	dir := t.TempDir()
	old := persisted{
		Version: 1,
		Users:   map[string]*User{},
		Settings: Settings{
			DeleteMode: "file", TrashDays: 7, CrossOff: true,
		},
	}
	b, err := json.Marshal(&old)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "library.json"), b, 0o600); err != nil {
		t.Fatal(err)
	}
	db, err := OpenDB(dir)
	if err != nil {
		t.Fatal(err)
	}
	st := db.Settings()
	if st.TranscodeBitrate != "192k" {
		t.Fatalf("空字段应补默认值，实际 %q", st.TranscodeBitrate)
	}
	if st.DeleteMode != "file" || st.TrashDays != 7 || !st.CrossOff {
		t.Fatalf("用户设置被抹掉了: %+v", st)
	}
	if !st.Dedupe {
		t.Fatal("老库的 Dedupe 应保持默认开启")
	}
}

// 库文件必须是 0600（Windows 不体现 POSIX 模式位，跳过语义断言）。
func TestLibraryFileMode(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("Windows 上 Chmod 只影响只读位")
	}
	dir := t.TempDir()
	db, err := OpenDB(dir)
	if err != nil {
		t.Fatal(err)
	}
	db.Save()
	st, err := os.Stat(filepath.Join(dir, "library.json"))
	if err != nil {
		t.Fatal(err)
	}
	if perm := st.Mode().Perm(); perm != 0o600 {
		t.Fatalf("库文件权限应为 0600，实际 %o", perm)
	}
}

// 备份必须带上 secret.key：库里是加密口令，丢了密钥就再也还原不出来。
func TestBackupCarriesSecretKey(t *testing.T) {
	dataDir := t.TempDir()
	backupDir := t.TempDir()
	key := bytes.Repeat([]byte{7}, 32)
	if err := os.WriteFile(filepath.Join(dataDir, "secret.key"), key, 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dataDir, "library.json"), []byte(`{"version":1}`), 0o600); err != nil {
		t.Fatal(err)
	}
	zipPath, err := BackupNow(dataDir, backupDir, 3)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(filepath.Join(dataDir, "secret.key")); err != nil {
		t.Fatal(err)
	}
	if _, err := RestoreBackup(zipPath, dataDir); err != nil {
		t.Fatal(err)
	}
	got, err := os.ReadFile(filepath.Join(dataDir, "secret.key"))
	if err != nil {
		t.Fatalf("还原后 secret.key 缺失: %v", err)
	}
	if !bytes.Equal(got, key) {
		t.Fatal("还原出来的 secret.key 与原件不一致")
	}
}
