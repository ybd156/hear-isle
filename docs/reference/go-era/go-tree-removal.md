# Go 树删除前置核验（t71）

> 结论先行：**运行期可以删，但现在还别按删除键。**
> 编译期/运行期的代码依赖实测为 **0 处**（无 `include_*!`、无 `build.rs` 指向、无 `fs::read` 指向 Go 树），
> 卡住的只有 4 件「删了会立刻坏或立刻失忆」的事：**CI 镜像流水线（硬依赖 Go 编译）**、
> **`docs/README.md` 的文档索引（全部指向 Go 文档）**、**基线当前非绿（他人 in-flight）**、
> **删前快照与 3 段留证还没做**。详见 §5。

- 调查时间：2026-12-14 23:25–23:40
- 只读核验，未执行 `git rm`，未改任何 `.rs` / `.go`
- 扫描面：`rust/**`、`tools/**`、`docs/**`、`.github/**`、`online/**` + 仓库根 `*.md`/`*.yml`/`*.json`/`*.csv`/`*.toml` 共 **473 个文件**，命中 `tingyu/`、`tingyu\`、`deploy-tingyu` 共 **234 处**

---

## 1. 引用清单（按「删了会怎样」分级）

### 表 1-A 编译期 / 运行期依赖 —— 实际 0 处硬依赖

| # | 位置 | 内容 | 判定 |
|---|---|---|---|
| A1 | `rust/crates/tingyu-core/src/online/lx/embedded_probe.rs:963-968` | `repo_script()` 里 `Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tingyu/data-real/lx/scripts")` | **唯一一处代码路径指向 Go 树**，但只在 `#[cfg(test)] mod tests` 内、`fs::read_to_string(..).ok()` 返回 `Option`，文件不在时调用方 `eprintln!("[skip] …")`（:1126）**自跳过**。`tingyu/data-real/` 本来就被 `.gitignore:17` 忽略（183 MB 运行时数据），新克隆机上本来就不存在 → **删树不改变行为**，本测试在删前后都是 skip。 |
| A2 | `rust/crates/tingyu-core/src/online/mod.rs:380` | `PathBuf::from("/tmp/tingyu/downloads")` | **假阳性**：这是数据目录名，不是仓库路径。 |
| A3 | `online/stream.rs:27`、`online/lx/fetch.rs:21` | `PROBE_UA = "tingyu/1.0"`、`LX_UA = "tingyu/2.0"` | **假阳性**：User-Agent 字符串。 |
| A4 | `compat/subsonic/mod.rs:271`、`compat/subsonic/respond.rs:111` | `type="tingyu"`、`"type":"tingyu"` | **假阳性**：Subsonic 响应字段值。 |
| A5 | `build.rs`（仅 `rust/crates/tingyu-server/build.rs` 一个） | 只探测 `rust/crates/tingyu-web/dist`（:51-54），缺失时 `cargo:warning` 降级、不 panic（:59-64） | **零 Go 依赖**。 |
| A6 | 全仓 `include_str!` / `include_bytes!` / `include_dir!` / `rust_embed` | 无一处指向 Go 树（`build.rs:80` 生成的 `include_bytes!` 只指向 `tingyu-web/dist`） | **零依赖**。 |

> 结论：**删 Go 树不会让任何 crate 编译失败**。`cargo` 看不见 `tingyu/`。

### 表 1-B CI / 部署 / 脚本 —— 1 处硬依赖（必须同批改）

| # | 位置 | 内容 | 判定 |
|---|---|---|---|
| B1 | `.github/workflows/image.yml:12,14,35,36,40,44,60,67` | `paths: tingyu/**`、`setup-go with go-version-file: tingyu/go.mod`、`working-directory: tingyu` + `go build … -o ../deploy-tingyu/tingyu-linux-amd64`、`docker buildx … deploy-tingyu`、`docker buildx … deploy-tingyu/online` | **硬依赖，必改**。删树后该 workflow 在 push 时直接失败（找不到 `tingyu/go.mod`），且 `ghcr.io/*/tingyu:latest` 镜像断供。见 §5 待办 1。 |
| B2 | `docker-compose.yml:8` | 注释「需要自己从源码构建镜像时，用 `deploy-tingyu/docker-compose.yml`」 | **软引用**，改成指向 Rust 构建方式即可（改注释 1 行）。 |
| B3 | `README.md:201,208,210,211,232,233` | 「完整列表见 `docs/tingyu/code-map.md` 与 `tingyu/api.go` 的路由表」、仓库结构表里的 `tingyu/`、`deploy-tingyu/`、`docs/tingyu/` 三行、「改了 `tingyu/web/` 必须重编二进制」「改了 `online/service.py` 要同步到 `deploy-tingyu/online/`」 | **必改**（README 是门面，删后直接指向不存在的目录）。结构表应改为 `rust/` 五 crate + `online/` + `tools/verify/`。 |
| B4 | `docs/README.md:7-9` | 文档索引三行全部指向 `tingyu/code-map.md`、`tingyu/DESIGN.md`、`tingyu/musicdl-sources.md`，末行指向 `tingyu/tools/gates/README.md` | **必改**：这是 docs 的门面索引，删后 4 条全死。见 §5 待办 2。 |
| B5 | `tingyu/build.bat`、`tingyu/start-tingyu.ps1`、`tingyu/start-tingyu.vbs`、`tingyu/stop-tingyu.bat`、`tingyu/tools/gates/*.mjs`（含 `check_deploy_sync.mjs`：比对 `online/service.py` ↔ `deploy-tingyu/online/service.py`） | Go 构建/启动脚本 + Go 时代门禁 | **随树一起删**，Rust 侧无需替代（`tools/verify/run-e2e.ps1` 已覆盖验收；`build.rs` 覆盖前端内嵌）。**额外收益**：一并移除 `stop-tingyu.bat:4` 的 `taskkill /IM tingyu.exe /F`——它**按镜像名杀**，会把同机所有 `tingyu.exe`（含正在跑 e2e 的那个）一起杀掉，是 t96「服务端零日志消失 + `EXIT=0xFFFFFFFF`」的唯一已知同机成因（见 `docs/rust-e2e-acceptance.md` §11.2）。删树后这台机上不再有按名 killers。 |
| B6 | `run-e2e.ps1:14,17,269,293,311` 的 `tingyu.exe` | 指 **Rust 自己的** `rust/target*/debug/tingyu.exe`（同名二进制） | **假阳性，不需要动**。 |
| B7 | `rust/crates/tingyu-server/src/api/system_api.rs:421` | 注释里的注册表值 `"C:\path\tingyu.exe" -data …` | **假阳性**（注释）。 |

### 表 1-C 文档证据链 —— 删后 `tingyu/xxx.go:行号` 变死链（不阻塞，但要标注）

| # | 文档 | 命中 | 性质 | 建议 |
|---|---|---|---|---|
| C1 | `docs/tingyu/ONLINE-DIRECT-REVIEW-2026-12-11.md` | 90 | 在线链路逐条对照（整篇以 Go 行号为锚） | **已加**：H1 后统一 blockquote（口径见下） |
| C2 | `docs/tingyu/ONLINE-DIRECT-FINAL-2026-12-11.md` | 43 | 同上（终稿） | **已加**（同上口径） |
| C3 | `docs/tingyu/ONLINE-DIRECT-VERIFY-2026-12-11.md` | 20 | 同上（验证记录） | **已加**（同上口径） |
| C4 | `docs/rust-parity-matrix.md` | 10 | **活文档**：每行 `Go 侧` 列都是 `tingyu/xxx.go:行号` | **已加**（同上口径）+「**不要逐行改**」（改了反而丢失对照价值） |
| C5 | `docs/fnos-compat-acceptance.md` | 4 | 验收记录引用 Go 行为 | **已加**（同上口径） |
| C6 | `docs/api-surface-decisions.md` | 1 | 决策记录 | **已加**（同上口径，t85 补齐） |
| C7 | `docs/authz-parity.md`（t62） | 1 | 鉴权逐条对照，`Rust 未做` 列指 `fnos/auth.rs:3` 注释里的 Go 语义 | **已加**（同上口径，t85 补齐） |
| C8 | `docs/rust-e2e-acceptance.md` | 1 | 验收手册 | **已加**（同上口径，t85 补齐） |
| C9 | `rust/docs/api-contract.md:1-8` | 3 | **「从 `tingyu/api.go` 机械提取」「Go 源码是唯一真源」「行号指 `tingyu/api.go`」** | **已改**：真源=本文档，历史真源指向 commit `3bfb1a0` |

统一口径（C1–C8 全部逐字相同，`grep` 可校验）：

```
> 历史档案：本文的 Go 行号引用指向已移除的 Go 实现，原文见 3bfb1a0（归档复算命令见 docs/README.md）。
```

**为什么不打 tag**：tag 是仓库 ref，需要仓库所有者同意才能落；`3bfb1a0` 这个 commit sha 本身就是长期可引用的锚点
（`git show 3bfb1a0:tingyu/compat.go`），不依赖任何额外 ref。
| C10 | `docs/tingyu/{DESIGN.md,code-map.md,musicdl-sources.md}` + 3 篇 ONLINE-* | 全篇 | Go 时代设计/代码地图/音源笔记 | 保留，`docs/README.md` 里改标「历史档案（Go 时代）」 |
| C11 | `rust/**` 里 ~25 个 `.rs` 的 doc-comment（`share.rs:3`、`tee.rs:3`、`autostart.rs:3`、`api/assets.rs:3`、`api/share.rs:3`、`compat/fnos/{mod,sys,track,hls}.rs`、`compat/subsonic/respond.rs`、`tingyu-web/src/{api,router}.rs` 等） | 每处 1 行「对齐 Go `tingyu/xxx.go:行号`」 | **建议保留不动**（它们记录「这段为什么这么写」的来源，是资产不是负债；删掉反而让后来者无从追溯） | 仅在 C4/C9 的头部统一说明坐标含义 |
| C12 | `tools/verify/authz_matrix.py:6` | 1 行注释引用 `compat.go:212-227` | 注释 | 保留 |

---

## 2. 必须搬走才能删的东西（逐项判定）

| # | 资产 | 核验结果 | 判定 |
|---|---|---|---|
| 2.1 | `tingyu/lxhost/host.mjs` = `deploy-tingyu/lxhost/host.mjs` = `rust/crates/tingyu-core/assets/lxhost/host.mjs` | **三份逐字节相同**：SHA256 `5F14E3815BCFD15F…`，均 39,464 B | **不用搬**（t14 的结论复核通过，运行时用的是 Rust 内嵌那份） |
| 2.2 | `tingyu/lxhost/README.md`（12,330 B）+ `sample.js`(1,313 B) + `sample-http.js`(2,428 B) | Rust 侧 `assets/lxhost/` 只有 `host.mjs`；仓库内没有任何等价协议文档（`docs/` 里 `lxhost` 7 处命中全在 parity-matrix 与 ONLINE-* 的历史叙述里） | **建议搬**：把 `README.md` 移到 `docs/lxhost-protocol.md`（或 `rust/crates/tingyu-core/assets/lxhost/README.md`）。这是**唯一「删了就丢知识」的资产**——LX 宿主支持哪些 `lx.*` API、`--serve` 协议、超时语义都在这份里。`sample*.js` 可选（自测用，Rust 侧 `embedded_probe` 已有自己的夹具）。 |
| 2.3 | `tingyu/web/**`（30 个 tracked 文件 / 578 KB，`//go:embed` 进 Go 二进制） | Rust 用独立 Leptos crate；`rust/crates/tingyu-web/dist` 由 `trunk build` 生成（本机实测存在：`index.html` 14,053 B + `tingyu-web_bg.wasm` 84,529,296 B 等 6 项），`.gitignore:12` 的 `dist/` 规则忽略它（任一层的 `dist/`）；`build.rs` 缺 dist 时只 warn 并走「503 + 提示」分支 | **不搬**。删 Go 树不影响运行期，也不影响 trunk 产物路径。 |
| 2.4 | `*_test.go` / `testdata/` 素材 | `rust/**` 与 `tools/**` 全量 grep `testdata` → **0 命中**；`tools/verify/` 全部用自造 fixture（`e2e_acceptance.py` 104 KB、`authz_matrix.py` 21 KB、`cover_backfill_check.py` 19 KB） | **不搬**（无依赖） |
| 2.5 | `tingyu.exe`（Go 产物）相关脚本 | `.gitignore:5-11` 已忽略 `tingyu/tingyu.exe` 等；`run-e2e.ps1` 里的 5 处指 Rust 同名二进制 | **不搬** |
| 2.6 | sidecar：`online/service.py`(138,731 B) vs `deploy-tingyu/online/service.py`；`online/Dockerfile` vs `deploy-tingyu/online/Dockerfile`；`requirements.txt` | **三对全部逐字节相同**：`8C732178DA359817…` / `B6D7A930D1F40541…` / `03451CEDB84B9EA2…`。根 `online/` 自带 Dockerfile 与 requirements | **不搬**（`deploy-tingyu/online` 只是副本；删后 `online/Dockerfile` 仍可构镜像） |
| 2.7 | `api-routes.csv`（11,358 B，Go 路由 × handler × 响应体清单） | 根目录文件，Go 生成物 | **建议保留**：它是 Rust 契约对照表，删 Go 源码后仍是有用的「历史真源快照」。在文件头/README 标注「由 Go 树生成，含 commit `3bfb1a0`」。 |
| 2.8 | `tingyu/tools/compat/compat_probe.py`（Go 时代 FNOS 协议探针，纯 HTTP 客户端） | 对任何运行中的服务都能跑（`sys/config` → 登录 → `track/list` → … 顺序断言）；Rust 的 `tools/verify/e2e_acceptance.py` 已覆盖同类断言（102 条） | **可选搬**到 `tools/verify/compat_probe.py` 当第二意见；**不搬也不影响**删除。 |
| 2.9 | `tingyu/data-real/`（183 MB，含口令密文/密钥） | `.gitignore:17` 忽略，从未进库 | **不删，删树那天先移出仓库**（到仓库同级目录），再 `git rm -r tingyu`。这是**唯一不可逆的数据面**，步骤与检查点见 §6.1。 |

---

## 3. 删后验证计划（可执行清单）

### 3.0 前置：先取基线（当前非绿，不能作为基线）

实测（2026-12-14 23:33–23:37，`CARGO_TARGET_DIR=D:\AItool\rust\target-t71`）：

| 命令 | 实测 | 备注 |
|---|---|---|
| `cargo check --workspace --all-targets --offline` | **exit 101**（10 s） | `error[E0615] attempted to take value of method 'status' on type 'online_api::PreviewFault'` + `error[E0061] this method takes 1 argument but 0 arguments were supplied` ×3 → 他人正在改 `api/online_api.rs`（在线链路成员在飞） |
| `cargo test -p tingyu-core --offline` | **ok. 488 passed; 0 failed; 4 ignored**（71 s） | 绿 |
| `cargo test -p tingyu-core --offline --features lx-rquickjs` | **ok. 501 passed; 0 failed; 4 ignored**（77 s） | 绿（比默认多 13 条 rquickjs 用例） |
| `cargo test -p tingyu-server --offline` | **FAILED. 202 passed; 2 failed**（92 s） | 同上 in-flight；23:31 的 191 passed 是更早的绿点 |

> **删树操作必须选在「无人在飞」的窗口**：`cargo test -p tingyu-server` 绿（0 failed）时再动手，否则删完分不清是谁的锅。

### 3.1 删除顺序（一次 commit 只做一件事）

```powershell
# 0) 确认工作区干净（当前 91 个 modified 是各成员的 rust 改动，必须先提交）
git status --porcelain

# 1) 确认锚点 + 快照（§3.3）：不打 tag，commit sha 就是锚点
git log --oneline -1                     # 期望 3bfb1a0 …
git archive --format=zip -o archive/go-tree-2026-12-14.zip 3bfb1a0 tingyu deploy-tingyu

# 2) 只删树，别夹带 rust 改动
git rm -r --cached tingyu deploy-tingyu   # 先只动索引，看清 staged 列表
git rm -r tingyu deploy-tingyu            # 真正删工作区文件（含被 .gitignore 的 data-real）
git status --porcelain | Measure-Object   # 期望：约 201 条 D

# 3) 同批改 CI 与文档门面（§5 待办 1/2），否则 main 立刻红
# 4) commit 一次：chore: 删除 Go 树（锚点 3bfb1a0，不打 tag）
# 5) 跑 §3.2 的 5 步验证
```

### 3.2 验证顺序 + 预期 + 回滚

| # | 命令（`cd rust`，环境变量见下） | 预期 | 失败时 |
|---|---|---|---|
| V0 | `git status --porcelain` | 只剩 `tingyu/*`、`deploy-tingyu/*` 的 `D`（+ 你改的 CI/docs） | 有异常文件 → `git restore --staged .` 后重来 |
| V1 | `cargo check --workspace --all-targets --offline` | `Finished`，warning 数 ≈ 47（既有），**0 error** | 若报 `could not find tingyu/…` → 说明还有引用没清干净，按报错文件回查表 1-A；**回滚见 3.4-R1** |
| V2 | `cargo test -p tingyu-core --offline` | `test result: ok. 488 passed; 0 failed; 4 ignored`（±新增） | 若 `embedded_probe` 相关用例 panic（预期不会，它自跳过）→ 见 3.4-R1 |
| V3 | `cargo test -p tingyu-core --offline --features lx-rquickjs` | `ok. 501 passed; 0 failed; 4 ignored` | 同上（rquickjs 只多 13 条） |
| V4 | `cargo test -p tingyu-server --offline` | `ok. ≥202 passed; 0 failed` | 任何 failed → **先确认删树前的绿点也在同样用例失败**（比对基线），否则 3.4-R1 |
| V5 | `cd crates/tingyu-web; trunk build` | 生成 `dist/`（13 文件 / ~80.9 MB，`build.rs` warn 行会打印「web dist 命中」） | **本机当前没有 trunk**（`Get-Command trunk` → 不存在）。跳过时用已有 dist 兜底，并在验收记录里注明「trunk 未验证」 |
| V6 | `pwsh tools/verify/run-e2e.ps1` | `RESULT: PASS (TOTAL=102 …)`、`FAIL=0`（t40 实测 `TOTAL=102 PASS=98 FAIL=0 SKIP=4`） | `FAIL>0` → `$Exe` 指定旧 exe 对照，确认是否删树引入 → 否则 3.4-R1/R2 |

环境变量（每步都要）：
```powershell
$env:CARGO_HOME='D:\AItool\rust\cargo'; $env:RUSTUP_HOME='D:\AItool\rust\rustup'
$env:PATH="D:\AItool\rust\cargo\bin;$env:PATH"; $env:CARGO_TARGET_DIR='D:\AItool\rust\target-t71'
```

### 3.3 删前快照（已定：commit 锚点 + 一份归档，不打 tag）

| 项 | 决定 | 命令 / 事实 |
|---|---|---|
| **锚点** | 用 commit sha `3bfb1a0`（不打 tag） | `git show 3bfb1a0:tingyu/compat.go`；`git ls-tree 3bfb1a0 --name-only tingyu`。tag 是 ref，需仓库所有者同意，sha 已足够当长期锚点 |
| **归档（唯一一份）** | `archive/go-tree-2026-12-14.zip` | `git archive --format=zip -o archive/go-tree-2026-12-14.zip 3bfb1a0 tingyu deploy-tingyu` → **218 条目 / 892,476 B / SHA256 `F54056C49D6846A2788C657C06D73B62F7C9DCBCD501B88908B89202C1AF5C31`**（实测：从 `3bfb1a0` 复算与现有文件逐字节相同） |
| **入库策略** | **不入库**：`.gitignore:91` 已写 `archive/` | 0.85 MB 二进制不随仓库走，但 clone 后可从 `3bfb1a0` 用上面那条命令 1:1 复算，并以 SHA256 校验 |
| **不采用** | `git bundle`、`.archive/` 双份副本 | bundle 只在「迁移到另一个仓库」时必要；双份副本已被删除（`git archive` 可复现，无需冗余） |

建议同时把 `.gitignore` 里的死规则清掉（删树后无意义）：第 5–11 行（`tingyu/tingyu.exe*`）、13–14 行（`deploy-tingyu/tingyu-linux-*`）、36 行（`tingyu/.gocache/` 保留 `.gocache/`）、43–45 行（`tingyu/tools/acceptance/*`、`tingyu/tools/**/node_modules/`）、61 行（`tingyu-linux-amd64`）。

### 3.4 回滚分级（`git checkout -- .` 不够，逐条说清）

| 级别 | 场景 | 正确动作 |
|---|---|---|
| **R1** | 已 `git rm` 但**还没 commit** | `git restore --staged tingyu deploy-tingyu && git restore --worktree tingyu deploy-tingyu`。注意：`git rm -r` 会**物理删除**工作区文件（含未跟踪的 `data-real/`），`restore --worktree` 只恢复已跟踪部分；`data-real/` 只能从移出的副本恢复 → 所以 §6.1 要求**先移出再删**（zip 也不含它） |
| **R2** | 已 commit 未 push | `git reset --soft HEAD~1` 撤 commit、保留改动 → 再按 R1 恢复文件 |
| **R3** | 已 push | `git revert --no-commit <sha> && git commit -m "revert: 恢复 Go 树"`（**不要** `reset --hard` 改写公共历史） |
| **R4** | 只要 `3bfb1a0` 这个 commit 还在历史里（任何级别） | `git checkout 3bfb1a0 -- tingyu deploy-tingyu` → `git status` 出现约 201 个 `A` → commit 即完整恢复 |
| R5 | 想先「预演」不删 | `git rm -r --cached tingyu deploy-tingyu`（只动索引）→ 跑 V1/V4/V6，确认无引用后再 `--cached` 反向恢复 |

**关键纪律**：先提交 rust 侧的 91 个 modified（或 `git stash -u` 但 stash 会连未跟踪文件一起藏，恢复顺序要小心），**再删树**；不要在同一 commit 里混「rust 改动 + 删树」，否则 R2 回滚会把两件事一起撤掉。

---

## 4. 矩阵联动：`missing/partial` 逐条判定

`docs/rust-parity-matrix.md` 表体实测仍有 **15 partial + 8 missing**（表头自述 26 missing 是「28 条路径展开」的老口径）。**逐条复核后 13 条已被后续任务补齐但矩阵没回写（stale）**，真正剩余 10 条见 4.2。

### 4.1 矩阵写 missing / partial，但实测已 ported（删前无需补，建议回写矩阵）

| 矩阵行 | 原状态 | 实测证据 | 建议改判 |
|---|---|---|---|
| 38 `/api/v1/*` 前缀 | missing | `api/mod.rs:250-252`（visit 三条）+ `:449-471` 双前缀一致性单测 | **ported**（t40） |
| 40 `/s/{token}` 分享页 | missing | `api/mod.rs:136` `.route("/s/:token", get(share::page))` + `api/share.rs` | **ported**（t40） |
| 42 `assets-manifest.json` | missing | `api/mod.rs:244-247` 两条路径 + `api/assets.rs` | **ported**（t40） |
| 123 `sharePageHTML` | missing | 同 40 | **ported**（t40） |
| 39 `basepath reRoot`（`/s/`、`/trimcon`） | partial | `/s/` 见上；`/trimcon` 见 41 | **ported** |
| 41 `/trimcon`、`/trimcon/` | missing | `compat/fnos/mod.rs:74-75` + 单测 `:894-901`（登录前也命中） | **ported** |
| 70 `store.go:448 UnignorePrefix` | missing | `tingyu-core/src/store.rs:339-352` + 3 条单测（`:978/:995/:1010`）；`compat/fnos/folder.rs:539` 调用 | **ported** |
| 135 `tee.go` 回放缓冲 | missing | `tingyu-core/src/online/tee.rs`：`TeeSession{write,flush,discard}`、`TeeStore{acquire,release,part_path,sweep_stale}` 全套 | **ported** |
| 150 `sidecar.go:30 autoStartSidecar` | missing | `online/autostart.rs` + `state.rs`/`api/system_api.rs` 接线（46 处命中） | **ported** |
| 232 `visit/{info,domain}`、`fn/con` | missing | `api/mod.rs:250-252` + 单测 `:529-556`（信封是 `msg` 不是 `message`） | **ported** |
| 252 `Task*`（缺 `task/cancel` 别名） | partial | `compat/fnos/mod.rs:271` 已注册 `task/cancel`（与 `task/ack` 同 handler）+ 单测 `:766-776` | **ported** |
| 255 `compatNasOAuth` | missing | `compat/fnos/mod.rs` + `sys.rs` 的 `nasOAuth` 字段（trimcon 返回块内） | **ported** |
| 257 `compatAdmin` 门禁缺失（P0） | partial | t45 已补齐 `admin_router()` 10 条与 `compatAdmin` 10 条一一对应；403 + 「需要管理员权限」双侧一致（t62 复核） | **ported**，但见 4.3 的 D1/D2 |

### 4.2 真正剩余的 gap（逐条判定「删前必须补」还是「可带 partial 删」）

| 矩阵行 | 内容 | 判定 | 理由 |
|---|---|---|---|
| 163 `online.go:932 maybeAutoSavePreview` | 预览自动存盘（`auto_save` 全仓 0 命中） | **可带 missing 删** | 运行时行为差异（少一个便利：预览后自动落盘），与 Go 树存在与否无关；Rust 侧要补也是新写，不需要 Go 源码。**但删后没有参考实现** → 把 `online.go:900-960` 的 20 行抄进矩阵备注（§4.3 留证） |
| 238 `compatTranscode`/`compatHLS`/heartbeat/quit | 标 partial「未验证真实转码会话」 | **可带 partial 删** | 路由 5 条 + `hls.rs` 分段器都在；缺的是**验收素材**（没有真实转码会话可测），不是代码。删树不影响运行 |
| 167 `handleOnlinePreview` Range 越界 502 vs 416 | partial（已知 bug） | **建议删前修**（不阻塞删除，阻塞发布） | 修法已在矩阵写明（`online_api.rs` 别把上游 416 折成 `BAD_GATEWAY`），**不依赖再读 Go**；但这是 captain 验收硬指标 |
| 174 `handleOnlineFavorite` 在线↔本地映射 | partial（P0，`online_refs` 未接线） | **可带 partial 删**，但**发布前必须补** | 与删树无关；P0 是发布门槛不是删除门槛 |
| 68 `store.go:976 migrate` 旧库结构升级 | partial「是否需迁移 Go 旧 db.json」 | **可带 partial 删，但必须先留证** | 删树后**没有任何地方能查到 Go 旧 schema**。若线上有 Go 时代 db.json，这是唯一不可再生信息 → 把 `store.go` 的 JSON 结构体定义抄进 `docs/`（约 60 行） |
| 82 `meta.go` 逐格式解析 | partial（第三方库替代，ape/wma/dsf 未验） | **可带 partial 删** | Go 是手写解析，Rust 用 lofty；两者不会逐字相等，删树不改变现状。要验 ape/wma 只需真实样本，不需要 Go 代码 |
| 107 `postprocess.go:72 writeTags` | partial（只产 ffmpeg 参数，不写标签） | **可带 partial 删**（明确不实现） | Rust 的设计选择是走 ffmpeg 而非库写标签；理由已写在矩阵。删树后无法回看 Go 实现，但也不需要 |
| 54 `login_guard.go` Retry-After | partial（未验证多 IP 口径） | **可带 partial 删** | `guard.rs` 已有 `Retry-After`（17 处命中）；缺的是多 IP 维度验证，属测试覆盖 |
| 58 `authz_test.go` 越权矩阵 | partial（Rust 无等价单测） | **可带 partial 删** | t62 已产 `docs/authz-parity.md`（74 行全表 + 16 条可执行断言 + 真机 bob/alice 矩阵）；且 t62 发现 **D1/D2 两个真缺口**（见 4.3） |
| 37 `main.go:368 webHandler` | partial（缺 assets-manifest，已由 42 补） | **可带 partial 删** | Rust 四级解析 + dist 内嵌（`build.rs` 实测 13 文件 / 80.9 MB）已覆盖 |

> **一句话**：**没有任何一条 missing/partial 会因为「删 Go 树」而变成坏的功能**。唯一代价是「以后想再逐字对照 Go 就没源了」——所以只对 3 处做**最小留证**。

### 4.3 删前最小留证清单（3 段代码 + 2 个安全缺口）

| # | 留什么 | 从哪抄 | 为什么 |
|---|---|---|---|
| L1 | `online.go:900-960`（`maybeAutoSavePreview` 全函数） | `tingyu/online.go` | 唯一「Rust 明确还没有」的行为，删后无参考 |
| L2 | `store.go` 的 `dbFile`/`libraryJSON` 结构体（老库 schema） | `tingyu/store.go` | 老用户升级路径的唯一依据 |
| L3 | `compat.go:2210-2418`（`compatTranscode` 会话生命周期 + 分段命名/总时长口径） | `tingyu/compat.go` | 标 partial「未验证」的那条，删后无法再核 |
| S1 | **D1**：兼容层未登录 Rust = `HTTP 200 + {code:401,"invalid token"}`，Go = 真 `401「未登录或登录已过期」`（`compat.go:203` vs `compat/fnos/envelope.rs:78-80`） | t62 已记录 | 客户端是否依赖真 401 的差别；**修起来只需一行**（`fail_status(401)`），**建议删前修**——因为修完还想回 Go 对照一眼 |
| S2 | **D2**：`GET track/playlist-detail/list`、`GET playlist/purge-track-count` 缺 owner 检查（`fnos/track.rs:158-179`、`collection.rs:257-271`），真机 bob 打 alice 歌单拿到 `code:0` | t62 已记录 | **真越权**，建议删前修（同上，修时想对照 `compat.go:1378/2672`） |

---

## 5. 现在能不能删？还差哪几项

**一句话**：**运行期能删（代码 0 依赖），但建议先做完下面 5 项再按删除键** —— 都不大，半天内能清。

| # | 待办 | 谁 | 工作量 | 不做会怎样 |
|---|---|---|---|---|
| 1 | **改 `.github/workflows/image.yml`**：删 `paths: tingyu/**`、`setup-go`、`go build` 三步，改成 `cargo build --release`（+ 可选 `trunk build`）后 `docker buildx` 用新的 Rust Dockerfile；同时补一个 Rust 的 `Dockerfile`（当前**只有** `deploy-tingyu/Dockerfile` 与 `online/Dockerfile`，删完主镜像没有构建文件） | captain/server | 半天 | main 每次 push 必红；`ghcr.io/*/tingyu:latest` 断供，NAS `docker compose pull` 拿不到新版 |
| 2 | **重写文档门面**：`docs/README.md`（4 条索引全指向 Go 文档）、`README.md:201,208-211,232-233`（结构表 + 构建说明）、`rust/docs/api-contract.md:1-8`（「Go 源码是唯一真源」改成「本文档是真源 + commit 锚点」） | captain/docs | 1 小时 | 读者点进去全是 404；`api-contract.md` 自称真源却指向不存在的文件 |
| 3 | **取绿基线**：`cargo test -p tingyu-server` 当前 2 failed（`online_api::PreviewFault` E0615/E0061，他人 in-flight）；等在线链路成员收工后跑一遍 `check --workspace --all-targets` + 两个 test，记下数字再删 | 你 | 10 分钟 | 删完分不清失败是删树引起还是别人没写完 |
| 4 | **快照 + 留证**：`git archive --format=zip -o archive/go-tree-2026-12-14.zip 3bfb1a0 tingyu deploy-tingyu`；`archive/` 已进 `.gitignore`（第 91 行）；**不打 tag**（sha 即锚点）；抄 §4.3 的 L1–L3 | 你 | 30 分钟 | `git rm -r` 会物理删掉 `tingyu/data-real/`（183 MB，含口令密文/密钥，**不可再生**）→ 按 §6.1 **先移出再删** |
| 5 | **（建议）修 S1/S2 再删**：D1 一行改动（`envelope::unauthorized` → 真 401）、D2 两处 `can_view` 补检查；顺手把 §2.2 的 `lxhost/README.md` 搬成 `docs/lxhost-protocol.md` | server | 1–2 小时 | 删了以后想对照 Go 原语义就没源了（S1 的文案「未登录或登录已过期」、S2 的 403 语义都在 `compat.go` 里） |

**可以带着走的部分**（明确不需要补）：矩阵 4.2 里的 `writeTags`（明确不实现）、`tee`/`autostart`/`UnignorePrefix`/`visit`/`task/cancel`/`nasOAuth`（已实现，只是矩阵没回写）、`login_guard` 多 IP 口径（测试覆盖差异）。

---

## 1-D 历史档案指向（t73 落地，t85 订正锚点）

`tingyu/` 与 `deploy-tingyu/` **尚未物理删除**（删树流程见 §3.1）。为了让删掉之后行号仍然可追，
已经做了两件事，**没有动任何一行现有行号、没有删任何章节**。

### 快照（已存在，不是计划）

| 物 | 事实 |
|---|---|
| 复算命令（**唯一权威**） | `git archive --format=zip -o archive/go-tree-2026-12-14.zip 3bfb1a0 tingyu deploy-tingyu` |
| `archive/go-tree-2026-12-14.zip` | 由上面那条命令从 commit **`3bfb1a0`**（HEAD，2026-12-14「tingyu: 接通在线搜索/取链/歌词，下载质量标签按实际扩展名回填」）导出。**218 条目 / 892,476 B / SHA256 `F54056C49D6846A2788C657C06D73B62F7C9DCBCD501B88908B89202C1AF5C31`**（`tingyu/` 202 条含目录项、`deploy-tingyu/` 16 条）。t85 实测：从 `3bfb1a0` 复算出的 zip 与现有文件 **SHA256 完全相同**（可复现）。导出时 `git status -- tingyu/ deploy-tingyu/` 为 clean，所以快照 ≡ 工作树。**不含**被 `.gitignore` 的 `tingyu/data-real/`（183 MB 运行时数据，从未入库） |
| commit 锚点（**不打 tag**） | 锚点就是 `3bfb1a0`：`git show 3bfb1a0:tingyu/compat.go`、`git ls-tree 3bfb1a0 --name-only tingyu`。tag 是仓库 ref，需仓库所有者同意；sha 已能长期引用，**不再计划打 tag** |
| `archive/` 是否入 .gitignore | **是**（`.gitignore:91`，`archive/`）。0.85 MB 二进制不随仓库走；clone 后按上面那条复算命令从 `3bfb1a0` 取回，并核对 SHA256 |

### 各文档顶部的档案说明（只加 blockquote，行号语义不变）

| # | 文档 | 加在哪 | 写了什么 |
|---|---|---|---|
| C1 | `docs/tingyu/ONLINE-DIRECT-REVIEW-2026-12-11.md` | H1 之后（第 3–4 行） | 统一口径句（见上一节）：Go 行号 → `3bfb1a0`；当前实现在 `rust/` |
| C2 | `docs/tingyu/ONLINE-DIRECT-FINAL-2026-12-11.md` | H1 之后（第 3–4 行） | 统一口径句；实测对象是 Go 二进制，Rust 验收见 `rust-e2e-acceptance.md` |
| C3 | `docs/tingyu/ONLINE-DIRECT-VERIFY-2026-12-11.md` | H1 之后（第 3–4 行） | 统一口径句 |
| C4 | `docs/rust-parity-matrix.md` | H1 之后（第 3–4 行） | 统一口径句 +「Go 侧」列不要逐行改行号（改了反而丢失对照价值）；「Rust 侧」列才指当前实现 |
| C5 | `docs/fnos-compat-acceptance.md` | H1 之后（第 3–4 行） | 统一口径句；Rust 实现在 `compat/fnos/`，越权见 `authz-parity.md` |
| C6 | `docs/api-surface-decisions.md` | H1 之后（第 3–4 行） | 统一口径句（t85 补齐） |
| C7 | `docs/authz-parity.md` | H1 之后（第 3–4 行） | 统一口径句（t85 补齐） |
| C8 | `docs/rust-e2e-acceptance.md` | H1 之后（第 3–4 行） | 统一口径句（t85 补齐） |
| C9 | `rust/docs/api-contract.md` | 第 1–8 行（改写文档头） | **真源从「Go 源码」改为本文档**；生成方式保留，Go 行号降级为历史锚点 |

### C6–C8（t73 留白，t85 已补齐）

C6 `docs/api-surface-decisions.md`、C7 `docs/authz-parity.md`、C8 `docs/rust-e2e-acceptance.md`
原先各只有 1–2 处句内的「Go 语义」提及。t85 已按 C1–C5 的**同一句**补齐 blockquote，
12 份文档现在口径完全一致（`grep '历史档案：本文的 Go 行号引用'` 应命中 8 处）。

### 与门面文档的联动

* `docs/README.md` 已重写为三段：**当前实现（活文档）** / **历史档案（Go 时代）** / **历史档案在哪**（快照路径 + SHA256 + 复算命令 + commit 锚点 `3bfb1a0`）；
  原来 4 条指向 `tingyu/` 的索引全部改成「当前看哪」。
* 仓库根 `README.md`：`:201` 路由表指向 `rust/docs/api-contract.md`；结构块（原 `:208-211`）改为 `rust/` 五 crate + `online/` + `docker/` + `archive/` + `tools/verify/`；
  「开发」段（原 `:220-233`）从 Go 命令改为 `cargo fmt/clippy/test` + `run-e2e.ps1`。
* LX 协议从 `tingyu/lxhost/README.md` 迁到 **`docs/lxhost-protocol.md`** 并按 Rust 实现校订（两套后端差异、`--serve` 端口自协商、`code` 必须 base64），
  样例脚本放 `docs/samples/lx/`（与 Go 树内的同名文件逐字节相同）。

---

## 6. §5 那 5 项待办的现状（2026-12-15 回填）

§5 表里的「谁 / 工作量 / 不做会怎样」保持原样作决策记录，这里只补**实际状态**（回填时点：快照已出、门面已改、绿基线已取）：

| # | 状态 | 证据 / 剩余动作 |
|---|---|---|
| 1 CI + Dockerfile | **已完成** | `.github/workflows/image.yml` 单 job 15 步：checkout → `dtolnay/rust-toolchain` → cargo 缓存/`cargo fetch` → `trunk build` 出 `dist/` → `cargo build --release` → 摆二进制 → `buildx` 依次构建**主镜像与 sidecar**（`build-push-action`）→ 保存/上传 artifact；Go 的 `setup-go`/`go build` 已删净。新增 `docker/Dockerfile`（双 final stage：`runtime` 只拷二进制+web dist，`from-source` 可现场编译，供 `docker/docker-compose.yml` 按需选）。**未在本机构建过镜像**（Docker 守护进程未运行），首次 push 后看 Actions |
| 2 文档门面 | **已完成** | `docs/README.md` 三段式重写、`README.md:201/208-211/232-233` 四处改指当前实现、`rust/docs/api-contract.md:1-8` 真源改为本文档 |
| 3 绿基线 | **已完成** | `cargo check --workspace --all-targets` 0 错；`tingyu-core` 488 passed（开 `rquickjs` 501 passed）；`tingyu-server` 205 passed；`run-e2e.ps1` `TOTAL=120 PASS=114 FAIL=0 SKIP=6 RESULT: PASS` |
| 4 快照 + 留证 | **已完成** | 快照 `archive/go-tree-2026-12-14.zip`（892,476 B，SHA256 已记，可从 `3bfb1a0` 1:1 复算）；`archive/` 已入 `.gitignore:91`（不入库）；**不打 tag**，锚点用 commit sha `3bfb1a0`；`tingyu/data-real/` **定了：不删**，删树那天先移出仓库（步骤见 §6.1） |
| 5 S1/S2 + lxhost 迁移 | **部分完成** | `lxhost/README.md` → `docs/lxhost-protocol.md` 已迁并校订；**S1（`envelope::unauthorized` 返回真 401）与 S2（两处 `can_view`）仍未改**，删树前建议由 server 侧处理 |

### 6.1 `tingyu/data-real/` 的处置（已定：不删，先移出）

它是**唯一不可逆的数据面**：183 MB 曲库样本 + 口令密文/密钥，被 `.gitignore:17` 忽略、从未入库。
`git rm -r tingyu` 会**物理删除**工作区里的它，`git restore` 也找不回来（不在对象库里）。所以删树那天按下面顺序做：

```powershell
# 1) 移动前确认它在（不存在就说明早被清过，别当成「已移出」）
Test-Path tingyu/data-real                        # 期望 True
(Get-ChildItem tingyu/data-real -Recurse -File).Count   # 记下这个数，命名为 $before

# 2) 移出仓库（到仓库同级目录，保留原名 + 日期）
Move-Item tingyu/data-real ..\tingyu-data-real-2026-12-15

# 3) 移动后校验：目标存在 + 文件数一致 + 源已空
(Get-ChildItem ..\tingyu-data-real-2026-12-15 -Recurse -File).Count   # 必须 == $before
Test-Path tingyu/data-real                        # 期望 False

# 4) 再删树（§3.1 第 2 步）
git rm -r tingyu deploy-tingyu
```

检查点（缺一不可）：

| # | 检查 | 期望 | 不一致时 |
|---|---|---|---|
| P1 | `Test-Path tingyu/data-real`（移动前） | `True` | 若 `False`：先查 `git status --ignored tingyu/`，确认不是路径写错，再决定是否跳过移动 |
| P2 | 文件数 `$before` | > 0，且移动后目标侧**相等** | 数量不等 → 立刻停手，回滚 `Move-Item` 并重试（别在数量不明的状态下删树） |
| P3 | `Test-Path tingyu/data-real`（移动后） | `False` | 若仍 `True`：还有子目录没搬走，检查是否有进程占用句柄 |
| P4 | 备份目录的可读性 | 能 `Get-ChildItem` 列出顶层条目 | 不可读 → 先修权限，再删树 |

## 附：合并时对 `main` 上新 Go 提交的处置（2026-12-15）

删树之前，`main` 上又落了 5 个提交（其中 1 个是 #1 的合并提交），其余 4 个都改在 Go 侧。合并 `origin/main` 时这些改动与"已删除"冲突，处置如下——**逐条给出 Rust 侧等价物或明确记为缺口，不静默丢**。

| main 提交 | 改了什么 | 处置 | 证据 |
|---|---|---|---|
| `5d47993` 可播性门禁可配 `SY_PREVIEW_MIN_KBPS` | `tingyu/lx.go`：把「试听片段」的码率下限从常量 `64.0` 改为 env 可配（`0` = 不拦） | **缺口，已开 t117 移植**：Rust `lx/` 下无此判据（grep `kbps`/`64.0` 无命中） | 该提交只动 `lx.go`；Rust 侧 `rust/crates/tingyu-core/src/online/lx/*` 无对应常量 |
| `9e38a4c` 下载链路 | 候选按歌手校验、网易云支持登录态与降码率、失败原因聚合 | **大部分已覆盖**：候选按歌手 → `matching.rs` 的 `MatchMode::Singer`（`singer` 命中 0.8+0.2+0.1）；网易云登录态 → `tingyu-sources/src/lib.rs:133 pub netease_cookie` + `core_backend.rs:542` 明确"手工配置 env `NETEASE_COOKIE`"；**失败原因聚合未做**（Rust 是每任务单条 `error`，见 `downloads.rs:599/640`）→ 记为已知差异 | 上述 file:line |
| `b17982f` compose 把网易云 cookie 传给 online sidecar | 只动 `deploy-tingyu/docker-compose.yml` | **N/A**：sidecar 已随树删除，Rust 直接读 env（同上） | 该提交仅 compose |
| `dee1dff` compose 深度取链超时 90s→45s | 只动 `deploy-tingyu/docker-compose.yml` | **N/A**：同上，Rust 的取链超时由 `SCRAPE_*`/preview 自身预算控制，不在 compose 里 | 该提交仅 compose |

> 结论：真正会丢行为的只有 `SY_PREVIEW_MIN_KBPS` 一条，且它是"把常量变成 env"，移植成本很低（已在 t117 里做）；其余三条要么 Rust 侧已有更完整实现（歌手校验、登录态），要么属于已删除组件的部署参数。
