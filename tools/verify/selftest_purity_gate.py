"""t81 自测：把 e2e 的纯净度闸门接成「hits>0 → FAIL → RESULT FAIL」的可红证明。

做法：把真实的 `tingyu-web/src` 复制到临时目录，再往副本里塞一个**伪造事件处理器**
（`get_attribute("data-x")` 出现在事件闭包里 —— probe_purity_check 的 HIT 判据），
然后用**同一份** `check_dist_gate()` 跑一遍，看它是否记 FAIL 行并让 `report.failed()` 非空。

不碰仓库里的 `rust/**`：只读源码，写入只发生在临时副本。
"""
import os
import shutil
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import e2e_acceptance as E  # noqa: E402

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
SRC = os.path.join(ROOT, "rust", "crates", "tingyu-web", "src")

POISON = """
use leptos::prelude::*;

#[component]
pub fn T81Poison() -> impl IntoView {
    let (n, set_n) = signal(0);
    // 伪造「处理器里读 DOM」：probe_purity_check 的 HIT 判据是
    // `on:<event>=` 后面紧跟的闭包里出现 get_attribute/tag_name/closest/...
    view! {
        <button on:click=move |ev: leptos::ev::MouseEvent| {
            let el = ev.target().unwrap();
            let _ = el.get_attribute("data-row");
            set_n.update(|v| *v += 1);
        }>{move || n.get()}</button>
    }
}
"""


def main():
    tmp = tempfile.mkdtemp(prefix="t81-purity-")
    ok = True
    try:
        src_copy = os.path.join(tmp, "src")
        shutil.copytree(SRC, src_copy)

        def run_gate(tag):
            rep = E.Report()
            ctx = {"rep": rep, "web_src": src_copy, "dist_dir": "", "exe_path": ""}
            E.check_dist_gate(ctx)
            rows = [r for r in rep.rows if r["area"] == "purity"]
            return rep, rows

        # A 干净副本：PASS
        rep, rows = run_gate("A")
        st = rows[0]["status"] if rows else "MISSING"
        print("A clean: purity=%s failed=%s detail=%s" % (st, bool(rep.failed()), rows[0]["detail"] if rows else "-"))
        if st != E.PASS or rep.failed():
            ok = False

        # B 塞伪造 handler：FAIL 且 rep.failed() 非空（RESULT 判据同源）
        with open(os.path.join(src_copy, "t81_poison.rs"), "w", encoding="utf-8") as f:
            f.write(POISON)
        rep, rows = run_gate("B")
        st = rows[0]["status"] if rows else "MISSING"
        print("B poison: purity=%s failed=%s detail=%s" % (st, bool(rep.failed()), rows[0]["detail"] if rows else "-"))
        if st != E.FAIL or not rep.failed():
            ok = False

        # C 删掉毒文件：回到 PASS（证明 B 的红来自那一行，不是缓存）
        os.remove(os.path.join(src_copy, "t81_poison.rs"))
        rep, rows = run_gate("C")
        st = rows[0]["status"] if rows else "MISSING"
        print("C restored: purity=%s failed=%s" % (st, bool(rep.failed())))
        if st != E.PASS or rep.failed():
            ok = False
    finally:
        shutil.rmtree(tmp, ignore_errors=True)

    print("PURITY_GATE_SELFTEST: " + ("PASS" if ok else "FAIL"))
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
