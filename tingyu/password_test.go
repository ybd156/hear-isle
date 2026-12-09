package main

// 口令存储：PBKDF2 摘要 + 旧格式透明升级 + 改密吊销旧会话。
// 这里的用例刻意从"库里存的到底是什么"验起，而不是只验登录能不能过——
// 旧实现单轮 sha1 也能过登录测试，但那正是被审出来的问题。

import (
	"path/filepath"
	"strings"
	"testing"
)

func TestPasswordHashRoundTrip(t *testing.T) {
	h := newPasswordHash("Tingyu123")
	if !strings.HasPrefix(h, pbkdf2Prefix) {
		t.Fatalf("摘要不是 PBKDF2 格式: %q", h)
	}
	parts := strings.Split(strings.TrimPrefix(h, pbkdf2Prefix), "$")
	if len(parts) != 3 {
		t.Fatalf("格式应为 iter$salt$hash，实际 %d 段: %q", len(parts), h)
	}
	if parts[0] != "210000" {
		t.Fatalf("迭代次数应写进存储串，实际 %q", parts[0])
	}
	u := &User{Name: "a", Hash: h}
	if !verifyPassword(u, "Tingyu123") {
		t.Fatal("正确口令应校验通过")
	}
	if verifyPassword(u, "tingyu123") {
		t.Fatal("大小写不同的口令不该通过")
	}
	if verifyPassword(u, "") {
		t.Fatal("空口令不该通过")
	}
	if verifyPassword(nil, "Tingyu123") {
		t.Fatal("nil 用户不该通过")
	}
}

// 同一个口令两次生成的摘要必须不同（salt 随机），且不能出现明文。
func TestPasswordHashSalted(t *testing.T) {
	a := newPasswordHash("samepassword")
	b := newPasswordHash("samepassword")
	if a == b {
		t.Fatal("两次生成的摘要相同，salt 没有随机化")
	}
	if strings.Contains(a, "samepassword") || strings.Contains(b, "samepassword") {
		t.Fatal("摘要里出现了明文口令")
	}
	if !verifyPassword(&User{Hash: a}, "samepassword") || !verifyPassword(&User{Hash: b}, "samepassword") {
		t.Fatal("两个摘要都应能校验原口令")
	}
}

// 库里已有的单轮 sha1 摘要仍要能登录，并且标记为"需要升级"。
func TestPasswordLegacyStillVerifies(t *testing.T) {
	u := &User{Name: "old", Salt: "abc123", Hash: hashPassword("abc123", "OldPass1")}
	if !verifyPassword(u, "OldPass1") {
		t.Fatal("旧格式摘要应能校验通过")
	}
	if verifyPassword(u, "WrongPass") {
		t.Fatal("旧格式摘要不该接受错误口令")
	}
	if !passwordNeedsUpgrade(u) {
		t.Fatal("旧格式摘要应被标记为需要升级")
	}
	u.setPassword("OldPass1")
	if passwordNeedsUpgrade(u) {
		t.Fatal("升级后不该再要求升级")
	}
	if !verifyPassword(u, "OldPass1") {
		t.Fatal("升级后原口令应仍然可用")
	}
}

// 存储串里的迭代次数是外部输入，必须设上限，否则被篡改成 10^9 会把登录拖死。
func TestPasswordIterationGuard(t *testing.T) {
	salt := strings.Repeat("ab", 16)
	sum := strings.Repeat("cd", 32)
	u := &User{Hash: pbkdf2Prefix + "999999999$" + salt + "$" + sum}
	if verifyPassword(u, "whatever") {
		t.Fatal("超限迭代次数应拒绝校验，而不是硬算")
	}
	for _, bad := range []string{
		"pbkdf2$0$" + salt + "$" + sum,
		"pbkdf2$abc$" + salt + "$" + sum,
		"pbkdf2$1000$zzzz$" + sum,
		"pbkdf2$1000$" + salt,
	} {
		if verifyPassword(&User{Hash: bad}, "whatever") {
			t.Fatalf("畸形摘要应拒绝: %q", bad)
		}
	}
}

// 登录成功后旧摘要要被就地升级成 PBKDF2（用户不需要改密）。
func TestLoginUpgradesLegacyHash(t *testing.T) {
	env := newTestEnv(t)
	defer env.waitScan(t)
	env.db.PutUser(&User{Name: "legacy", Salt: "s1", Hash: hashPassword("s1", "LegacyPw1")})

	if !passwordNeedsUpgrade(env.db.User("legacy")) {
		t.Fatal("造数据失败：应是旧格式摘要")
	}
	env.login(t, "legacy", "LegacyPw1") // 登录失败会直接 Fatal
	u := env.db.User("legacy")
	if u == nil {
		t.Fatal("用户不见了")
	}
	if passwordNeedsUpgrade(u) {
		t.Fatalf("登录后摘要没有升级: %q", u.Hash)
	}
	if !verifyPassword(u, "LegacyPw1") {
		t.Fatal("升级后口令应仍可校验")
	}
	// 升级必须落盘：重新打开库还能登
	reopened, err := OpenDB(filepath.Dir(env.db.path))
	if err != nil {
		t.Fatal(err)
	}
	if !verifyPassword(reopened.User("legacy"), "LegacyPw1") {
		t.Fatal("升级后的摘要没有落盘")
	}
}

// 改密必须吊销其它会话，但保留当前这次请求的 token。
func TestChangePasswordRevokesOtherSessions(t *testing.T) {
	env := newTestEnv(t)
	defer env.waitScan(t)
	other := env.login(t, "admin", "admin")
	if other == env.token {
		t.Fatal("造数据失败：需要两个不同会话")
	}

	if code, body := env.do(t, "POST", "/api/auth/pw", env.token,
		map[string]string{"old": "admin", "new": "NewPass123"}); code != 200 {
		t.Fatalf("改密失败 %d: %s", code, body)
	}
	if code, _ := env.do(t, "GET", "/api/auth/me", other, nil); code != 401 {
		t.Fatalf("改密后另一个会话应失效，实际 %d", code)
	}
	if code, _ := env.do(t, "GET", "/api/auth/me", env.token, nil); code != 200 {
		t.Fatalf("当前会话不该被踢下线，实际 %d", code)
	}
	env.login(t, "admin", "NewPass123") // 新口令必须能登
	if code, _ := env.do(t, "POST", "/api/auth/login", "", map[string]string{"username": "admin", "pw": "admin"}); code != 401 {
		t.Fatalf("旧口令应失效，实际 %d", code)
	}
}
