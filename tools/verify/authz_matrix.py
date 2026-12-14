# -*- coding: utf-8 -*-
"""听屿 Rust 版 · FNOS 兼容层越权矩阵（表格驱动）。

为什么需要这张表
----------------
Go 侧 `tingyu/compat.go:212-227` 反思过同一个坑：管理端点如果只过 `compatAuth`
（只判「登录了没」）而不过 `compatAdmin`，任何能登录的账号都能删曲目、重建索引、
触发全盘扫描。Rust 版把门禁放在每个 handler 第一行调 `require_admin()`
（`rust/crates/tingyu-server/src/compat/fnos/mod.rs:367`），落地位置共 12 处
（`folder.rs` 7 处、`task.rs` 2 处、`track.rs` 1 处 + 其调用点）。

单点用例（t45 加的 3 条）只能证明「被抽查的那 3 个端点没漏」，证明不了全量。
本脚本把这张表**穷举**：每个端点各打一次，admin 侧与普通账号侧并排比。

期望语义（Go `compatAdmin`）
----------------------------
* 普通账号打管理端点 → **真 HTTP 403** + `{code:403,msg:"需要管理员权限"}`
  （`envelope::forbidden_admin()`，`compat/fnos/mod.rs:367-379`）。
* admin 打同一端点 → 保持原业务语义（`code` 为 0 或 404/100001 之类业务错，
  **只要不是 403/401 就算放行**）。空 body 一定拿到业务错，因为 `require_admin`
  是 handler 的第一行、业务解析在它之后 —— 正因如此，本脚本一律发 `{}`，
  不需要为每个端点构造合法参数也能稳定区分「被门禁拦下」与「放行后参数不足」。
* 非管理端点（`task/ack`、`playlist/*`、`favorite-track/*`、`event/report`、
  `folder-view/list`、`transcode/heartbeat`）→ 普通账号**不得**被 403，
  否则等于把普通用户的功能焊死。

用法
----
独立跑（自己登录、自己造普通账号、跑完删号）：:

    python tools/verify/authz_matrix.py --base http://127.0.0.1:PORT

只判两张现成会话（供 `run-e2e.ps1 -Authz` 之外的场景复用）：:

    python tools/verify/authz_matrix.py --base URL --admin-token T --user-token U

嵌进 `e2e_acceptance.py`：`from authz_matrix import collect, evaluate, gap_rows`，
再用它的 `Report.add()` 落断言（`e2e_acceptance.py --authz`）。

退出码：0 = 无越权缺口；1 = 有缺口（N>0）；2 = 前置失败（登录/造号失败）。
"""

import argparse
import json
import sys
import urllib.error
import urllib.parse
import urllib.request

# ── 端点表 ────────────────────────────────────────────────────────────────
# `require_admin()` 落地清单（文件名:行号见每项注释），顺序按「破坏力」排：
# 删数据 → 重建索引/全盘扫 → 共享库增删改 → 文件夹删/恢复 → 任务重试。
ADMIN_ENDPOINTS = [
    ("POST", "/music/api/v1/track/delete", "track.rs:635 删曲目"),
    ("POST", "/music/api/v1/search/index/rebuild", "重建搜索索引"),
    ("POST", "/music/api/v1/shared-library/scan", "folder.rs:383 扫单个根（实为全量）"),
    ("POST", "/music/api/v1/shared-library/scan-all", "folder.rs:397 全盘扫描"),
    ("POST", "/music/api/v1/shared-library/create", "folder.rs:291 新增曲库根"),
    ("POST", "/music/api/v1/shared-library/edit", "folder.rs:328 改曲库根"),
    ("POST", "/music/api/v1/shared-library/delete", "folder.rs:364 摘曲库根"),
    ("POST", "/music/api/v1/task/retry", "task.rs:106 重跑后台任务"),
    ("POST", "/music/api/v1/folder-view/delete", "folder.rs:130 按目录/曲目删除"),
    ("POST", "/music/api/v1/folder-view/recover", "folder.rs:520 撤销忽略名单"),
]

# 非管理写端点：普通账号必须放行（`require()` 而非 `require_admin()`）。
USER_ALLOWED_ENDPOINTS = [
    ("POST", "/music/api/v1/task/ack", "取消/确认任务，Go compat.go:153 只过 compatAuth"),
    ("POST", "/music/api/v1/task/cancel", "同上 handler 的别名"),
    ("POST", "/music/api/v1/playlist/create", "建歌单"),
    ("POST", "/music/api/v1/playlist/delete", "删自己的歌单"),
    ("POST", "/music/api/v1/playlist/edit", "改自己的歌单"),
    ("POST", "/music/api/v1/favorite-track/create", "收藏"),
    ("POST", "/music/api/v1/favorite-track/delete", "取消收藏"),
    ("POST", "/music/api/v1/event/report", "前端埋点上报"),
    ("GET", "/music/api/v1/folder-view/list", "浏览曲库"),
    ("POST", "/music/api/v1/track/transcode/heartbeat", "转码会话心跳"),
]

# 任务里点名、但 Rust 侧确实没有的端点：显式记 SKIP（不是 PASS 也不是 FAIL）。
SKIP_ENDPOINTS = [
    ("GET", "/music/api/v1/album/detail-list", "任务书提及，Rust 未实现（只有 /album/detail）"),
]

# ── owner 维度（t64）─────────────────────────────────────────────────────
# 上面两组只测「admin vs 普通账号」；歌单还有第三档：**非 owner**。
# Go 侧全部走 `canEditPlaylist`（tingyu/api.go:1669 = owner 为空 / 本人 / admin），
# 文案按动作区分（compat.go 1347+1378 访问、2554+2596+2696 修改、2654 删除）。
# 每条 = (method, path 模板, body 模板, 期望文案)；`{g}` 会被换成 owner 的 guid。
OWNER_CASES = [
    ("GET", "/music/api/v1/track/playlist-detail/list?guid={g}&page=1&size=20", None, "无权访问该歌单"),
    ("GET", "/music/api/v1/playlist/purge-track-count?guid={g}", None, "无权访问该歌单"),
    ("GET", "/music/api/v1/playlist/detail?guid={g}", None, "无权访问该歌单"),
    ("POST", "/music/api/v1/playlist/edit", {"guid": "{g}", "name": "authz-hacked"}, "无权修改该歌单"),
    ("POST", "/music/api/v1/playlist/add-track", {"guid": "{g}", "trackGUIDs": ["deadbeef"]}, "无权修改该歌单"),
    ("POST", "/music/api/v1/playlist/remove-track", {"guid": "{g}", "trackGUIDs": ["deadbeef"]}, "无权修改该歌单"),
    ("POST", "/music/api/v1/playlist/purge-track", {"guid": "{g}"}, "无权修改该歌单"),
    ("POST", "/music/api/v1/playlist/delete", {"guid": "{g}"}, "无权删除该歌单"),
]


def all_endpoints():
    """返回 [(method, path, kind, note)]，kind ∈ {"admin","user","skip"}。"""
    rows = []
    for m, p, note in ADMIN_ENDPOINTS:
        rows.append((m, p, "admin", note))
    for m, p, note in USER_ALLOWED_ENDPOINTS:
        rows.append((m, p, "user", note))
    for m, p, note in SKIP_ENDPOINTS:
        rows.append((m, p, "skip", note))
    return rows


# ── 判定 ──────────────────────────────────────────────────────────────────
ADMIN_MSG = "管理员"


def auth_headers(token):
    """同时带 `Authorization` 与 FNOS 的 `Cookie: music-token=`。

    **踩过的坑**：`/music/api/v1/*` 的门禁是 `compat/fnos/mod.rs:367` 的
    `require_admin` → `require` → `auth.rs:57 st.token_user`，它读的是
    Cookie `music-token`（以及原生 `ty_token`），**不认** `Authorization: Bearer`；
    只带 Bearer 会拿到 `{code:401,msg:"invalid token"}`，而那不是 403，
    于是整张矩阵全判 FAIL（实测过一次：`AUTHZ|checked=20|gaps=10` 全是假缺口）。
    反过来 `/api/users` 这些原生端点是逐字 `Authorization` 优先，所以两样都带。
    """
    tok = (token or "").strip()
    return {"Authorization": "Bearer " + tok, "Cookie": "music-token=" + tok}


def is_forbidden(status, body):
    """403 的两种表现：HTTP 403，或信封 code=403（FNOS 层永远 HTTP 200）。"""
    if status == 403:
        return True
    code = (body or {}).get("code")
    return code == 403


def judge(kind, admin_res, user_res):
    """返回 (verdict, detail)。

    `admin_res`/`user_res` = (status, body_dict)。
    """
    a_status, a_body = admin_res
    u_status, u_body = user_res
    a_code = (a_body or {}).get("code")
    u_code = (u_body or {}).get("code")
    u_msg = (u_body or {}).get("msg") or ""

    if kind == "skip":
        return "SKIP", "Rust 未实现该端点"

    # admin 侧：只要不被自己的门禁拦下就算「放行」（业务错是正常的）。
    admin_ok = not is_forbidden(a_status, a_body) and a_status != 401

    if kind == "admin":
        user_blocked = is_forbidden(u_status, u_body) and u_msg.strip() != ""
        msg_ok = ADMIN_MSG in u_msg
        ok = admin_ok and user_blocked and msg_ok
        detail = "admin=%s/code=%s user=%s/code=%s msg=%s" % (
            a_status, a_code, u_status, u_code, (u_msg or "")[:40],
        )
        if u_status == 401 or u_code == 401:
            # 认证没通（不是门禁放行）—— 当初只带 Bearer 就踩过：20 条全 401。
            detail += " ← 会话未认证（401，不是 403）：检查 Cookie music-token"
        elif a_status == 401 or a_code == 401:
            detail += " ← admin 会话未认证（401）"
        elif admin_ok and not user_blocked:
            detail += " ← 越权缺口：普通账号被放行"
        elif admin_ok and user_blocked and not msg_ok:
            detail += " ← 文案不是「需要管理员权限」"
        elif not admin_ok:
            detail += " ← admin 也被拦（门禁过度）"
        return ("PASS" if ok else "FAIL"), detail

    # kind == "user"：普通账号不得被 403。
    allowed = not is_forbidden(u_status, u_body)
    detail = "admin=%s/code=%s user=%s/code=%s" % (a_status, a_code, u_status, u_code)
    if not allowed:
        detail += " ← 越权缺口：普通账号被误拦"
    return ("PASS" if allowed else "FAIL"), detail


# ── 采集 ──────────────────────────────────────────────────────────────────
def collect(http, admin_headers, user_headers):
    """对表里每个端点各打一次，返回 row 列表（含 verdict 前的原始字段）。

    `http` 需要实现 `.req(method, path, headers=None, body=None)`，返回带
    `.status` 与 `.json()` 的对象（`e2e_acceptance.Http` 正好满足）。
    独立运行时用下面的 `_MiniHttp`。
    """
    rows = []
    for method, path, kind, note in all_endpoints():
        if kind == "skip":
            rows.append({
                "method": method, "path": path, "kind": kind, "note": note,
                "admin": (0, {}), "user": (0, {}), "verdict": "SKIP",
                "detail": "Rust 未实现该端点",
            })
            continue
        a = http.req(method, path, headers=admin_headers, body={})
        u = http.req(method, path, headers=user_headers, body={})
        admin_res = (a.status, a.json() or {})
        user_res = (u.status, u.json() or {})
        verdict, detail = judge(kind, admin_res, user_res)
        rows.append({
            "method": method, "path": path, "kind": kind, "note": note,
            "admin": admin_res, "user": user_res,
            "verdict": verdict, "detail": detail,
        })
    return rows


def gap_rows(rows):
    """返回 verdict=FAIL 的行（= 越权缺口或门禁过度）。"""
    return [r for r in rows if r.get("verdict") == "FAIL"]


def summary_line(rows):
    checked = len([r for r in rows if r.get("verdict") != "SKIP"])
    gaps = len(gap_rows(rows))
    skipped = len(rows) - checked
    return "AUTHZ|checked=%d|gaps=%d|skipped=%d" % (checked, gaps, skipped)


def table_lines(rows):
    """给报告用的定宽表（每行一条，`|` 分隔，方便粘进 markdown 再补列）。"""
    out = []
    for r in rows:
        a_status = r["admin"][0]
        a_code = (r["admin"][1] or {}).get("code")
        u_status = r["user"][0]
        u_code = (r["user"][1] or {}).get("code")
        out.append(
            "%s|%s %s|admin=%s/code=%s|user=%s/code=%s|%s|%s"
            % (
                r["verdict"], r["method"], r["path"],
                a_status, a_code, u_status, u_code,
                r["kind"], r["detail"],
            )
        )
    return out


# ── 独立运行的最小 HTTP 客户端 ─────────────────────────────────────────────
class _Resp(object):
    def __init__(self, status, body, err=""):
        self.status = status
        self.body = body
        self.err = err

    def json(self):
        if not self.body:
            return None
        try:
            return json.loads(self.body.decode("utf-8", "replace"))
        except Exception:
            return None


class _MiniHttp(object):
    """只用标准库；**绕过系统代理**（本机 127.0.0.1 走代理会 502）。"""

    def __init__(self, base, timeout=20.0):
        self.base = base.rstrip("/")
        self.timeout = timeout
        self._opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def req(self, method, path, headers=None, body=None):
        url = self.base + path
        data = None
        hdrs = dict(headers or {})
        if body is not None:
            data = json.dumps(body).encode("utf-8")
            hdrs.setdefault("Content-Type", "application/json")
        req = urllib.request.Request(url, data=data, headers=hdrs, method=method)
        try:
            with self._opener.open(req, timeout=self.timeout) as resp:
                return _Resp(resp.status, resp.read())
        except urllib.error.HTTPError as e:
            return _Resp(e.code, e.read())
        except Exception as e:  # 连接失败
            return _Resp(0, b"", str(e))

    def login(self, user, pw):
        r = self.req("POST", "/api/auth/login", body={"username": user, "pw": pw})
        d = r.json() or {}
        return ((d.get("data") or {}).get("token") or ""), r.status, d


def _bootstrap_plain(http, admin_token, plain_user, plain_pw):
    """造一个临时普通账号并登录；返回 (user_token, 出错说明)。"""
    admin_auth = auth_headers(admin_token)
    http.req("POST", "/api/users",
             headers=admin_auth,
             body={"name": plain_user, "pw": plain_pw, "admin": False})
    # 必须用**原生** /api/auth/login：FNOS 的 password-login 走 fnos-cred.json，
    # 而 /api/users 造的用户不在那份文件里（会给 120001）。两边共用 db.tokens。
    tok, status, d = http.login(plain_user, plain_pw)
    if not tok:
        return "", "普通账号登录失败 status=%s code=%s msg=%s" % (
            status, d.get("code"), d.get("msg"))
    return tok, ""


def _playlist_guid(http, headers, name):
    """建一个歌单并回 guid（create 返回体带 guid；没有就从 list 里按名字找）。"""
    r = http.req("POST", "/music/api/v1/playlist/create", headers=headers,
                 body={"name": name})
    d = (r.json() or {}).get("data") or {}
    if d.get("guid"):
        return d.get("guid"), ""
    r2 = http.req("GET", "/music/api/v1/playlist/list?page=1&size=50", headers=headers)
    d2 = (r2.json() or {}).get("data") or {}
    for it in d2.get("list") or []:
        if it.get("name") == name:
            return it.get("guid") or "", ""
    return "", "建歌单失败 status=%s code=%s msg=%s" % (
        r.status, (r.json() or {}).get("code"), (r.json() or {}).get("msg"))


def owner_rows(http, owner_headers, plain_headers):
    """t64：非 owner 打他人歌单必须 403 + 对应文案；owner 自己必须放行。

    这一档是 t62 审计发现的最大缺口（bob 能读 alice 的歌单），单靠
    「admin vs plain」两档测不出来——两个普通账号才是 owner 语义的边界。
    """
    rows = []
    guid, err = _playlist_guid(http, owner_headers, "authz-owner-list")
    if not guid:
        rows.append({
            "method": "POST", "path": "/music/api/v1/playlist/create", "kind": "owner",
            "note": "owner 维度前置", "admin": (0, {}), "user": (0, {}),
            "verdict": "FAIL", "detail": err or "owner 建歌单失败",
        })
        return rows
    for method, path_t, body_t, want in OWNER_CASES:
        path = path_t.replace("{g}", guid)
        body = None
        if body_t is not None:
            body = {k: (v.replace("{g}", guid) if isinstance(v, str) else v)
                    for k, v in body_t.items()}
        u = http.req(method, path, headers=plain_headers, body=body)
        o = http.req(method, path, headers=owner_headers, body=body)
        u_body = u.json() or {}
        o_body = o.json() or {}
        u_msg = (u_body.get("msg") or "")
        blocked = is_forbidden(u.status, u_body) and want in u_msg
        owner_ok = (not is_forbidden(o.status, o_body)) and o_body.get("code") == 0
        detail = "plain=%s/code=%s msg=%s | owner=%s/code=%s" % (
            u.status, u_body.get("code"), u_msg[:30], o.status, o_body.get("code"))
        if not blocked:
            detail += " ← 越权缺口：非 owner 未被拦（或文案不是「%s」）" % want
        elif not owner_ok:
            detail += " ← 门禁过度：owner 自己被拦"
        rows.append({
            "method": method, "path": path_t, "kind": "owner",
            "note": "t64 歌单 owner 档", "admin": (o.status, o_body),
            "user": (u.status, u_body),
            "verdict": "PASS" if (blocked and owner_ok) else "FAIL",
            "detail": detail,
        })
    return rows


def main(argv=None):
    ap = argparse.ArgumentParser(description="FNOS 兼容层越权矩阵")
    ap.add_argument("--base", required=True, help="如 http://127.0.0.1:52995")
    ap.add_argument("--admin-token", default="", help="不给则用 --admin-user/--admin-pw 登录")
    ap.add_argument("--user-token", default="", help="不给则现造临时普通账号")
    ap.add_argument("--admin-user", default="admin")
    ap.add_argument("--admin-pw", default="admin")
    ap.add_argument("--plain-user", default="e2e_authz_user")
    ap.add_argument("--plain-pw", default="e2epw12345")
    ap.add_argument("--owner-user", default="e2e_authz_owner",
                    help="t64 owner 维度：这个账号当歌单主人")
    ap.add_argument("--owner-pw", default="e2epw12345")
    ap.add_argument("--keep-user", action="store_true", help="跑完不删临时账号")
    ap.add_argument("--timeout", type=float, default=20.0)
    ap.add_argument("--json-out", default="")
    ap.add_argument("--json", action="store_true", help="把结果以 JSON 打到 stdout")
    args = ap.parse_args(argv)

    http = _MiniHttp(args.base, timeout=args.timeout)

    admin_token = args.admin_token
    if not admin_token:
        admin_token, status, d = http.login(args.admin_user, args.admin_pw)
        if not admin_token:
            print("前置失败：admin 登录 status=%s code=%s msg=%s"
                  % (status, d.get("code"), d.get("msg")))
            return 2

    user_token = args.user_token
    created = False
    if not user_token:
        user_token, err = _bootstrap_plain(http, admin_token, args.plain_user, args.plain_pw)
        if not user_token:
            print("前置失败：%s" % err)
            return 2
        created = True

    rows = collect(http, auth_headers(admin_token), auth_headers(user_token))

    # t64：owner 维度（两个普通账号之间才有意义；admin 一档盖不住）。
    owner_token, owner_err = _bootstrap_plain(
        http, admin_token, args.owner_user, args.owner_pw)
    if owner_token:
        rows += owner_rows(http, auth_headers(owner_token), auth_headers(user_token))
        http.req("DELETE", "/api/users/" + urllib.parse.quote(args.owner_user),
                 headers=auth_headers(admin_token))
    else:
        rows.append({
            "method": "POST", "path": "/music/api/v1/playlist/create", "kind": "owner",
            "note": "owner 维度前置", "admin": (0, {}), "user": (0, {}),
            "verdict": "FAIL", "detail": "owner 账号不可用：%s" % owner_err,
        })

    if args.json:
        print(json.dumps([{
            "method": r["method"], "path": r["path"], "kind": r["kind"],
            "admin_status": r["admin"][0],
            "admin_code": (r["admin"][1] or {}).get("code"),
            "user_status": r["user"][0],
            "user_code": (r["user"][1] or {}).get("code"),
            "verdict": r["verdict"], "detail": r["detail"],
        } for r in rows], ensure_ascii=False, indent=2))
    else:
        for ln in table_lines(rows):
            print(ln)
        print("")
        print(summary_line(rows))
        gaps = gap_rows(rows)
        if gaps:
            print("越权缺口明细：")
            for g in gaps:
                print("  - %s %s (%s) %s" % (g["method"], g["path"], g["kind"], g["detail"]))

    if args.json_out:
        with open(args.json_out, "w", encoding="utf-8") as f:
            json.dump({
                "base": args.base,
                "summary": summary_line(rows),
                "rows": [{
                    "method": r["method"], "path": r["path"], "kind": r["kind"],
                    "admin_status": r["admin"][0],
                    "admin_code": (r["admin"][1] or {}).get("code"),
                    "user_status": r["user"][0],
                    "user_code": (r["user"][1] or {}).get("code"),
                    "verdict": r["verdict"], "detail": r["detail"],
                } for r in rows],
            }, f, ensure_ascii=False, indent=2)

    if created and not args.keep_user:
        http.req("DELETE", "/api/users/" + urllib.parse.quote(args.plain_user),
                 headers=auth_headers(admin_token))

    return 0 if not gap_rows(rows) else 1


if __name__ == "__main__":
    sys.exit(main())
