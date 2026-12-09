package main

// 多用户与权限：管理员视角的用户管理接口（/api/users*）。
// 非管理员一律 403；删除/降级都要保住「至少一个管理员」这条不变量。

import (
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"sort"
	"strings"
	"time"
)

type UserInfo struct {
	Name      string `json:"name"`
	Admin     bool   `json:"admin"`
	CreatedAt int64  `json:"createdAt"`
}

var (
	errUserName     = errors.New("用户名需为 2–32 个字符")
	errUserExists   = errors.New("同名用户已存在")
	errUserNotFound = errors.New("用户不存在")
	errUserPwShort  = errors.New("密码至少 6 位")
	errDeleteSelf   = errors.New("不能删除当前登录的账号")
	errLastAdmin    = errors.New("至少需要保留一个管理员")
)

// ---------- DB：用户管理 ----------

// UsersSnapshot 是管理员列表的数据源（不含 salt/hash/enc）。
// 顺带跑一次老库兜底迁移，保证从备份重载后角色也正确。
func (db *DB) UsersSnapshot() []UserInfo {
	db.mu.Lock()
	defer db.mu.Unlock()
	db.ensureAdminsLocked()
	out := make([]UserInfo, 0, len(db.data.Users))
	for _, u := range db.data.Users {
		if u == nil {
			continue
		}
		out = append(out, UserInfo{Name: u.Name, Admin: u.Admin, CreatedAt: u.CreatedAt})
	}
	sort.Slice(out, func(i, j int) bool {
		if out[i].CreatedAt != out[j].CreatedAt {
			return out[i].CreatedAt < out[j].CreatedAt
		}
		return out[i].Name < out[j].Name
	})
	return out
}

// IsAdmin 判断用户是否有管理员权限；不存在返回 false。
func (db *DB) IsAdmin(name string) bool {
	db.mu.Lock()
	defer db.mu.Unlock()
	db.ensureAdminsLocked()
	u := db.data.Users[name]
	return u != nil && u.Admin
}

// UserInfoOf 取单个用户的公开信息（/api/auth/me 用）。
func (db *DB) UserInfoOf(name string) (UserInfo, bool) {
	db.mu.Lock()
	defer db.mu.Unlock()
	db.ensureAdminsLocked()
	u := db.data.Users[name]
	if u == nil {
		return UserInfo{}, false
	}
	return UserInfo{Name: u.Name, Admin: u.Admin, CreatedAt: u.CreatedAt}, true
}

// CreateUser 新建用户；第一个用户自动成为管理员。
func (db *DB) CreateUser(name, pw string, admin bool) (*User, error) {
	name = strings.TrimSpace(name)
	if len(name) < 2 || len(name) > 32 {
		return nil, errUserName
	}
	if len(pw) < 6 {
		return nil, errUserPwShort
	}
	db.mu.Lock()
	defer db.mu.Unlock()
	if _, exists := db.data.Users[name]; exists {
		return nil, errUserExists
	}
	u := &User{
		Name:      name,
		Admin:     admin,
		CreatedAt: time.Now().Unix(),
	}
	u.setPassword(pw)
	if db.adminCountLocked() == 0 {
		u.Admin = true
	}
	db.data.Users[name] = u
	db.saveLocked()
	cp := *u
	return &cp, nil
}

// DeleteUser 删除用户，并清掉他的 token、收藏、历史归属。
func (db *DB) DeleteUser(name, actor string) error {
	db.mu.Lock()
	defer db.mu.Unlock()
	u := db.data.Users[name]
	if u == nil {
		return errUserNotFound
	}
	if name == actor {
		return errDeleteSelf
	}
	if u.Admin && db.adminCountLocked() <= 1 {
		return errLastAdmin
	}
	delete(db.data.Users, name)
	for tok, t := range db.data.Tokens {
		if t.User == name {
			delete(db.data.Tokens, tok)
		}
	}
	delete(db.data.FavoritesByUser, name)
	keep := db.data.History[:0]
	for _, h := range db.data.History {
		if h.User != name {
			keep = append(keep, h)
		}
	}
	db.data.History = keep
	db.saveLocked()
	return nil
}

// SetUserPassword 管理员重置他人密码；旧会话一并作废。
func (db *DB) SetUserPassword(name, pw string) error {
	if len(pw) < 6 {
		return errUserPwShort
	}
	db.mu.Lock()
	defer db.mu.Unlock()
	u := db.data.Users[name]
	if u == nil {
		return errUserNotFound
	}
	u.setPassword(pw)
	for tok, t := range db.data.Tokens {
		if t.User == name {
			delete(db.data.Tokens, tok)
		}
	}
	db.saveLocked()
	return nil
}

// SetUserAdmin 授予/取消管理员；不能取消最后一个管理员。
func (db *DB) SetUserAdmin(name string, admin bool) error {
	db.mu.Lock()
	defer db.mu.Unlock()
	u := db.data.Users[name]
	if u == nil {
		return errUserNotFound
	}
	if !admin && u.Admin && db.adminCountLocked() <= 1 {
		return errLastAdmin
	}
	u.Admin = admin
	db.saveLocked()
	return nil
}

// ---------- HTTP ----------

// requireAdmin 必须套在 a.auth 里面使用：此时 context 里已有当前用户名。
func (a *API) requireAdmin(h http.HandlerFunc) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		name, _ := r.Context().Value(userKey).(string)
		if !a.db.IsAdmin(name) {
			writeErr(w, 403, "需要管理员权限")
			return
		}
		h(w, r)
	}
}

func writeUserErr(w http.ResponseWriter, err error) {
	switch {
	case errors.Is(err, errUserExists):
		writeErr(w, 409, err.Error())
	case errors.Is(err, errUserNotFound):
		writeErr(w, 404, err.Error())
	case errors.Is(err, errUserName), errors.Is(err, errUserPwShort),
		errors.Is(err, errDeleteSelf), errors.Is(err, errLastAdmin):
		writeErr(w, 400, err.Error())
	default:
		writeErr(w, 500, "操作失败")
	}
}

// GET /api/users → {items:[{name,admin,createdAt}],count}
func (a *API) handleUsersList(w http.ResponseWriter, r *http.Request) {
	items := a.db.UsersSnapshot()
	writeJSON(w, 200, map[string]any{"items": items, "count": len(items)})
}

// POST /api/users {name,password,admin}
func (a *API) handleCreateUser(w http.ResponseWriter, r *http.Request) {
	var in struct {
		Name     string `json:"name"`
		Password string `json:"password"`
		Admin    *bool  `json:"admin"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "参数错误")
		return
	}
	admin := in.Admin != nil && *in.Admin
	u, err := a.db.CreateUser(in.Name, in.Password, admin)
	if err != nil {
		writeUserErr(w, err)
		return
	}
	writeJSON(w, 201, UserInfo{Name: u.Name, Admin: u.Admin, CreatedAt: u.CreatedAt})
}

// DELETE /api/users/{name}
func (a *API) handleDeleteUser(w http.ResponseWriter, r *http.Request) {
	actor, _ := r.Context().Value(userKey).(string)
	if err := a.db.DeleteUser(r.PathValue("name"), actor); err != nil {
		writeUserErr(w, err)
		return
	}
	writeJSON(w, 200, map[string]any{"ok": true})
}

// POST /api/users/{name}/pw {password}
func (a *API) handleSetUserPassword(w http.ResponseWriter, r *http.Request) {
	var in struct {
		Password string `json:"password"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "参数错误")
		return
	}
	if err := a.db.SetUserPassword(r.PathValue("name"), in.Password); err != nil {
		writeUserErr(w, err)
		return
	}
	writeJSON(w, 200, map[string]any{"ok": true})
}

// POST /api/users/{name}/admin {admin}
func (a *API) handleSetUserAdmin(w http.ResponseWriter, r *http.Request) {
	var in struct {
		Admin bool `json:"admin"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "参数错误")
		return
	}
	if err := a.db.SetUserAdmin(r.PathValue("name"), in.Admin); err != nil {
		writeUserErr(w, err)
		return
	}
	writeJSON(w, 200, map[string]any{"ok": true, "admin": in.Admin})
}
