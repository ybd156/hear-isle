#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""事件处理器纯净性静态闸门（t67）。

背景（docs/ui-walkthrough.md §9 / §9.1）
----------------------------------------
t53/t65 的「收藏偶发不触发」最终被证明是**诊断探针自伤**：为了观测点击，在
`components/tracklist.rs` 的收藏按钮上加了 `on:mousedown` / `on:mouseup` / `on:click`
三个处理器，内部调用 `element.tag_name()` / `element.get_attribute("class")` /
`element.closest("[data-row-id]")` 并 `console::log`。本仓 wasm-bindgen 0.2.130 + debug
构建下，这类「读 DOM 字符串」的调用会让点击路径稳定 trap：

    panicked at wasm-bindgen-0.2.130\\src\\rt\\mod.rs:843:5:
    assertion failed: old_size > 0        // 来自 __wbindgen_realloc
    RuntimeError: unreachable             // __rust_abort ← __rust_start_panic

handler 当场被打断：不发请求、不改 `aria-pressed`、不写日志——外部表现与「按钮没绑
事件」一模一样，于是结论变成「产品有 bug」。把探针撤掉后同一条链路 20/20 全绿。

所以「不要在事件处理器里读 DOM」这条规矩不能只写在文档里（下一个人不会读）。本脚本
把它做成机器闸门：扫描 `tingyu-web/src` 里**事件处理器闭包体**，命中即非零退出。

判定范围与近似（有意保守，宁可漏报也不误报）
--------------------------------------------
* 处理器起点：`on:click=` / `on:mousedown=` / `on:mouseup=` / `on:input=` /
  `on:pointerdown=` / `on:change=` / `on:submit=`（在 `view!` 宏里写的事件绑定）。
* 处理器终点（近似，任务里明确允许"够用的近似"）：
  - `on:x=move |..| { .. }`：从闭包参数结束后的第一个 `{` 起按花括号配平，取配平点；
  - `on:x=|..| expr`（无花括号的单表达式）：扫到当前标签的 `>`（排除 `->` / `=>`）；
  - `on:x=some_fn`（不是闭包）：**不扫描**——这本身就是"处理器保持纯净"的正确写法。
* 只看**代码**：注释与字符串/字符字面量先被遮成空格（偏移不变，行号仍准确），所以
  `util.rs` 里那段警示注释里的 `tag_name()` 字样不会误报。
* 命中模式：`get_attribute(`、`tag_name(`、`closest(`、`class_name(`、`console::log`，
  以及 `dyn_into::<DOM 元素类型>`（`HtmlElement` / `Element` / `Node` / `HtmlInputElement`
  / `HtmlButtonElement` / `HtmlDivElement` / `HtmlImageElement` / `HtmlAnchorElement`）——
  处理器内部做 DOM 强转的唯一理由就是读 DOM 状态，因此按命中处理。
* 白名单必须显式给理由（见 `WHITELIST`），也支持在任意一行写
  `// probe-purity: allow <理由>` 就地豁免（同一行/同一段）。

退出码：0 = 干净；1 = 有命中；2 = 用法/IO 错误（与其他检查脚本语义一致）。

用法：
    python tools/verify/probe_purity_check.py
    python tools/verify/probe_purity_check.py --root rust/crates/tingyu-web/src
    python tools/verify/probe_purity_check.py --json-out %TEMP%\\purity.json
    python tools/verify/probe_purity_check.py --list-handlers   # 打印识别到的处理器
"""

from __future__ import annotations

import argparse
import json
import os
import re
import sys

HANDLER_RE = re.compile(
    r"on:(click|mousedown|mouseup|input|pointerdown|change|submit)\s*="
)

# (显示名, 正则)。顺序即报告顺序。
CALL_PATTERNS = [
    ("get_attribute(", re.compile(r"\bget_attribute\s*\(")),
    ("tag_name(", re.compile(r"\btag_name\s*\(")),
    ("closest(", re.compile(r"\bclosest\s*\(")),
    ("class_name(", re.compile(r"\bclass_name\s*\(")),
    # `console::log` 的宏/函数形态在 wasm 侧常写成 `log_1` / `log_2`，所以不能加右边界
    ("console::log", re.compile(r"\bconsole::log\w*")),
]

DOM_CAST_RE = re.compile(
    r"\.dyn_into\s*::\s*<\s*(?:web_sys::)?"
    r"(HtmlElement|Element|Node|HtmlInputElement|HtmlButtonElement|HtmlDivElement"
    r"|HtmlImageElement|HtmlAnchorElement|HtmlSpanElement)\s*>"
)

WHITELIST = {
    # 相对 --root 的路径后缀 → 理由（必须写清为什么允许）
    "util.rs": (
        "警示注释所在文件：只有一段说明为什么不能在 handler 里读 DOM 的注释，"
        "注释里的 tag_name()/get_attribute()/closest() 字样已被屏蔽逻辑排除；"
        "若将来这里真的出现 handler 内调用，会在下方独立报告（本白名单只豁免"
        "该文件里的**注释命中**，不豁免真实调用）。"
    ),
}

WHITELIST_SAFE = {
    # 这些文件只做「注释级」豁免：文件内真实命中仍报。当前为空。
}

ALLOW_MARK = "probe-purity: allow"


def mask_code(text: str) -> str:
    """把注释与字符串/字符字面量的内容替换成空格，保留换行与偏移。

    Rust 的块注释可嵌套，这里按嵌套处理；raw string（r"..." / r#"..."#）只做
    基础支持（成对引号 + 可选 # 定界），对本仓足够。
    """
    out = list(text)
    i, n = 0, len(text)

    def blank(a: int, b: int) -> None:
        for k in range(a, min(b, n)):
            if out[k] != "\n":
                out[k] = " "

    while i < n:
        c = text[i]
        # 行注释
        if c == "/" and i + 1 < n and text[i + 1] == "/":
            j = text.find("\n", i)
            j = n if j < 0 else j
            blank(i, j)
            i = j
            continue
        # 块注释（嵌套）
        if c == "/" and i + 1 < n and text[i + 1] == "*":
            depth, j = 1, i + 2
            while j < n and depth:
                if text.startswith("/*", j):
                    depth += 1
                    j += 2
                elif text.startswith("*/", j):
                    depth -= 1
                    j += 2
                else:
                    j += 1
            blank(i, j)
            i = j
            continue
        # raw string
        if c == "r" and i + 1 < n and text[i + 1] in '#"':
            k = i + 1
            hashes = 0
            while k < n and text[k] == "#":
                hashes += 1
                k += 1
            if k < n and text[k] == '"':
                start = k + 1
                end_marker = '"' + "#" * hashes
                j = text.find(end_marker, start)
                j = n if j < 0 else j + len(end_marker)
                blank(start, j - len(end_marker))
                i = j
                continue
        # 普通字符串
        if c == '"':
            j = i + 1
            while j < n:
                if text[j] == "\\":
                    j += 2
                    continue
                if text[j] == '"':
                    j += 1
                    break
                j += 1
            blank(i + 1, j - 1)
            i = j
            continue
        # 字符字面量（避开生命周期 'a）
        if c == "'":
            m = re.match(r"'(?:\\.|[^\\'])'", text[i:])
            if m:
                blank(i + 1, i + len(m.group(0)) - 1)
                i += len(m.group(0))
                continue
        i += 1
    return "".join(out)


def find_closure_body(masked: str, start: int):
    """从 `on:x=` 之后定位闭包体，返回 (body_start, body_end) 或 None。

    不是闭包（`on:click=some_fn`）时返回 None——那是正确写法，无需扫描。
    """
    n = len(masked)
    i = start
    while i < n and masked[i] in " \t\r\n":
        i += 1
    # 可选 `move`
    m = re.match(r"move\b\s*", masked[i:])
    if m:
        i += m.end()
    if i >= n or masked[i] != "|":
        return None
    # 跳过参数列表：`|_|` / `|ev: MouseEvent|` / `||`
    if masked.startswith("||", i):
        i += 2
    else:
        j = i + 1
        depth = 0
        while j < n:
            ch = masked[j]
            if ch in "([{<":
                depth += 1
            elif ch in ")]}>":
                depth = max(0, depth - 1)
            elif ch == "|" and depth == 0:
                j += 1
                break
            j += 1
        i = j
    while i < n and masked[i] in " \t\r\n":
        i += 1
    if i >= n:
        return None
    # 花括号体
    if masked[i] == "{":
        depth, j = 0, i
        while j < n:
            ch = masked[j]
            if ch == "{":
                depth += 1
            elif ch == "}":
                depth -= 1
                if depth == 0:
                    return i, j + 1
            j += 1
        return i, n - 1
    # 单表达式体：Rustfmt 下通常一行写完，这里扫到「深度 0 的换行」为止；
    # 若该行以运算符/开括号结尾（说明表达式续行），继续往下扫。
    # 也可以提前遇到标签结束的 `>`（排除 -> 与 =>）。
    j = i
    depth = 0
    while j < n:
        ch = masked[j]
        if ch in "([{":
            depth += 1
        elif ch in ")]}":
            depth = max(0, depth - 1)
        elif ch == "\n" and depth == 0:
            line = masked[i:j].rstrip()
            if line and line[-1] in ",([={.+-&|:?":
                j += 1
                continue
            return i, j
        elif ch == ">" and depth == 0:
            prev = masked[j - 1] if j > i else ""
            if prev not in "-=":
                return i, j
        j += 1
    return i, n


def line_of(text: str, idx: int) -> int:
    return text.count("\n", 0, idx) + 1


def snippet(text: str, a: int, b: int, limit: int = 110) -> str:
    raw = " ".join(text[a:b].split())
    return raw if len(raw) <= limit else raw[: limit - 1] + "…"


def scan_file(path: str, rel: str, handlers_out: list):
    with open(path, "r", encoding="utf-8", errors="replace") as fh:
        text = fh.read()
    masked = mask_code(text)
    hits = []
    for m in HANDLER_RE.finditer(masked):
        ev = m.group(1)
        body = find_closure_body(masked, m.end())
        if body is None:
            continue
        b0, b1 = body
        handlers_out.append(
            {
                "file": rel,
                "line": line_of(text, m.start()),
                "event": ev,
                "body_line": line_of(text, b0),
                "body_len": b1 - b0,
            }
        )
        region = masked[b0:b1]
        allowed_inline = ALLOW_MARK in " ".join(
            text[max(0, b0 - 200): b1].split()
        )
        for name, rx in CALL_PATTERNS:
            for hit in rx.finditer(region):
                at = b0 + hit.start()
                line_txt = text.splitlines()[line_of(text, at) - 1] if text else ""
                if allowed_inline or ALLOW_MARK in line_txt:
                    continue
                hits.append(
                    {
                        "file": rel,
                        "line": line_of(text, at),
                        "event": ev,
                        "handler_line": line_of(text, m.start()),
                        "pattern": name,
                        "snippet": snippet(text, at, min(len(text), at + 160)),
                    }
                )
        for hit in DOM_CAST_RE.finditer(region):
            at = b0 + hit.start()
            line_txt = text.splitlines()[line_of(text, at) - 1] if text else ""
            if allowed_inline or ALLOW_MARK in line_txt:
                continue
            hits.append(
                {
                    "file": rel,
                    "line": line_of(text, at),
                    "event": ev,
                    "handler_line": line_of(text, m.start()),
                    "pattern": "dyn_into::<%s>" % hit.group(1),
                    "snippet": snippet(text, at, min(len(text), at + 160)),
                }
            )
    return hits


def iter_rs(root: str):
    for dirpath, _dirnames, filenames in os.walk(root):
        for fn in filenames:
            if fn.endswith(".rs"):
                full = os.path.join(dirpath, fn)
                yield full, os.path.relpath(full, root).replace("\\", "/")


def main(argv) -> int:
    here = os.path.dirname(os.path.abspath(__file__))
    repo = os.path.dirname(os.path.dirname(here))
    ap = argparse.ArgumentParser(description="事件处理器纯净性静态闸门")
    ap.add_argument(
        "--root",
        default=os.path.join(repo, "rust", "crates", "tingyu-web", "src"),
        help="扫 tingyu-web 的 src 目录",
    )
    ap.add_argument("--json-out", default="", help="把结果写成 JSON")
    ap.add_argument("--list-handlers", action="store_true", help="打印识别到的处理器清单")
    args = ap.parse_args(argv)

    root = os.path.abspath(args.root)
    if not os.path.isdir(root):
        print("PURITY|ERROR|root not found: %s" % root)
        return 2

    handlers, hits, files = [], [], 0
    for full, rel in sorted(iter_rs(root)):
        files += 1
        try:
            file_hits = scan_file(full, rel, handlers)
        except OSError as e:
            print("PURITY|ERROR|%s: %s" % (rel, e))
            return 2
        for h in file_hits:
            reason = None
            for suffix, why in WHITELIST.items():
                if rel.endswith(suffix):
                    reason = why
                    break
            # 白名单只对「注释命中」有意义：注释已被 mask 掉，所以走到这里的都是
            # 真实代码调用 —— 一律照报，白名单仅用于提示读者该文件为何被登记。
            h["whitelisted"] = bool(reason)
            hits.append(h)

    if args.list_handlers:
        for h in handlers:
            print(
                "HANDLER %s:%d on:%s body@%d len=%d"
                % (h["file"], h["line"], h["event"], h["body_line"], h["body_len"])
            )

    for h in hits:
        print(
            "[HIT] %s:%d  on:%s  %s  … %s"
            % (h["file"], h["line"], h["event"], h["pattern"], h["snippet"])
        )

    print(
        "PURITY|files=%d|handlers=%d|hits=%d" % (files, len(handlers), len(hits))
    )
    print("PURITY_RESULT: %s" % ("PASS" if not hits else "FAIL"))

    if args.json_out:
        payload = {
            "root": root,
            "files": files,
            "handlers": handlers,
            "hits": hits,
            "result": "PASS" if not hits else "FAIL",
        }
        with open(args.json_out, "w", encoding="utf-8") as fh:
            json.dump(payload, fh, ensure_ascii=False, indent=2)

    return 0 if not hits else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
