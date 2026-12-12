// 登录防护：失败次数限速 + 默认口令只许内网登录。
//
// 背景（审计 P0-3）：/api/auth/login 只有「失败后 sleep 300ms」这一层，
// 单机每秒能试三次、多连接还能并行；配合默认 admin/admin，公网一暴露就是送号。
// sleep 挡不住并行请求，必须按 IP 与账号分别计数，并且把「还在用默认口令」这个
// 已知状态用在鉴权决策上，而不是只写一条启动日志。
package main

import (
	"net"
	"net/http"
	"strconv"
	"strings"
	"sync"
	"time"
)

// 登录失败限速参数：窗口内允许的失败次数。
// IP 一档放宽到 20，是因为一家人共用一个出口 IP，输错几次很正常；
// 账号一档收紧到 10，是为了让「换 IP 继续打同一个管理员」也走不通。
const (
	loginWindow    = 5 * time.Minute
	loginMaxPerIP  = 20
	loginMaxPerAcc = 10
)

type loginBucket struct {
	n     int
	until time.Time
}

type loginLimiter struct {
	mu      sync.Mutex
	window  time.Duration
	maxIP   int
	maxUser int
	ip      map[string]*loginBucket
	user    map[string]*loginBucket
}

func newLoginLimiter() *loginLimiter {
	return &loginLimiter{
		window:  loginWindow,
		maxIP:   loginMaxPerIP,
		maxUser: loginMaxPerAcc,
		ip:      make(map[string]*loginBucket),
		user:    make(map[string]*loginBucket),
	}
}

// check 返回还要等多久（0 表示放行）。
func (l *loginLimiter) check(ip, user string) time.Duration {
	if l == nil {
		return 0
	}
	l.mu.Lock()
	defer l.mu.Unlock()
	now := time.Now()
	if wait := overLimit(l.ip, ip, l.maxIP, now); wait > 0 {
		return wait
	}
	return overLimit(l.user, strings.ToLower(strings.TrimSpace(user)), l.maxUser, now)
}

func overLimit(m map[string]*loginBucket, key string, max int, now time.Time) time.Duration {
	if key == "" {
		return 0
	}
	b := m[key]
	if b == nil {
		return 0
	}
	if now.After(b.until) {
		delete(m, key)
		return 0
	}
	if b.n < max {
		return 0
	}
	return time.Until(b.until)
}

// fail 记一次失败；reset 在登录成功时清掉该账号与该 IP 的计数。
func (l *loginLimiter) fail(ip, user string) {
	if l == nil {
		return
	}
	l.mu.Lock()
	defer l.mu.Unlock()
	now := time.Now()
	bump(l.ip, ip, now, l.window)
	bump(l.user, strings.ToLower(strings.TrimSpace(user)), now, l.window)
	l.pruneLocked(now)
}

func bump(m map[string]*loginBucket, key string, now time.Time, window time.Duration) {
	if key == "" {
		return
	}
	b := m[key]
	if b == nil || now.After(b.until) {
		m[key] = &loginBucket{n: 1, until: now.Add(window)}
		return
	}
	b.n++
}

func (l *loginLimiter) reset(ip, user string) {
	if l == nil {
		return
	}
	l.mu.Lock()
	defer l.mu.Unlock()
	delete(l.ip, ip)
	delete(l.user, strings.ToLower(strings.TrimSpace(user)))
}

// pruneLocked 防止「海量随机 IP」把 map 撑爆：只在超过阈值时扫一遍过期的。
func (l *loginLimiter) pruneLocked(now time.Time) {
	if len(l.ip)+len(l.user) < 4096 {
		return
	}
	for k, b := range l.ip {
		if now.After(b.until) {
			delete(l.ip, k)
		}
	}
	for k, b := range l.user {
		if now.After(b.until) {
			delete(l.user, k)
		}
	}
}

// loginLimiter 挂在 API 上（进程级，重启清零；登录失败本来也不该跨重启记忆）。
func (a *API) loginGuard() *loginLimiter {
	a.limitOnce.Do(func() { a.limit = newLoginLimiter() })
	return a.limit
}

// isLocalIP 判断客户端是否来自内网/本机。
// 解析不出来时按「本机」处理：RemoteAddr 由 net/http 填写，正常情况下永远是 IP，
// 认不出来的形态只可能来自 Unix socket 之类的本地接入，不该因此把人锁在门外。
func isLocalIP(raw string) bool {
	ip := net.ParseIP(strings.TrimSpace(strings.Trim(raw, "[]")))
	if ip == nil {
		return true
	}
	return ip.IsLoopback() || ip.IsPrivate() || ip.IsLinkLocalUnicast()
}

// defaultPwHint 是默认口令被公网尝试时给出的提示：直接告诉用户怎么改，
// 不泄露「这个口令是对的」（所以只在验证通过之后才用）。
const defaultPwHint = "默认口令只允许内网登录。请在局域网内登录后到「设置 → 账号」改密，" +
	"或用 -pass / SY_ADMIN_PASS 指定强口令后重启。"

func writeRetryAfter(w http.ResponseWriter, wait time.Duration) {
	sec := int(wait.Seconds())
	if sec < 1 {
		sec = 1
	}
	w.Header().Set("Retry-After", strconv.Itoa(sec))
	writeErr(w, http.StatusTooManyRequests, "登录尝试过于频繁，请 "+strconv.Itoa(sec)+" 秒后再试")
}
