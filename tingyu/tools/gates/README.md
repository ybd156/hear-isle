# 静态门禁（tools/gates）

提交前跑一次：

```
cd tingyu
node tools/gates/run.mjs
```

任一门禁失败即以非 0 退出，可直接挂 pre-commit / CI。

| 门禁 | 抓什么 | 为什么必须有 |
|---|---|---|
| `check_assets.mjs` | index.html 引用的 css/js 是否存在、`?v=` 是否只有一个版本、app.js/style.css 是否都带版本、本地资产是否指向外网 | 改前端忘升版本 → 用户拿到旧 JS（「改了没效果」）；引用不存在的文件 → 白屏 |
| `check_api_contract.mjs` | `web/*.js` 里的每个 `/api/...` 字面量是否都能匹配到 `HandleFunc` 注册 | 未注册的 `/api/*` 会被 `mux.Handle("/", spa)` 兜成 200+HTML，客户端解析失败报「音乐应用版本过低」，运行时才暴露 |
| `check_acceptance.mjs` | `tools/acceptance` 下脚本不得 `require()`、不得以无条件 `process.exit(0)` 收尾、必须有失败路径、起浏览器的必须有 BASE 来源 | 一批脚本跑完永远 exit 0（无断言/无失败路径），被当成「已验证」的证据，实为空转绿灯 |
| `check_deploy_sync.mjs` | `deploy-tingyu/online/service.py` 与 `online/service.py` 是否逐字节相同、`deploy-tingyu/lxhost` 与 `lxhost` 是否双向一致（不缺/不多/内容一致） | 发布副本与源长期漂移，镜像里跑的是另一个版本，本地开发完全看不出来 |
| `check_docs_counts.mjs` | `docs/tingyu/code-map.md` 顶部 `<!-- counts:begin -->` 块里的文件数/行数是否与源码实际一致（`--fix` 可重算） | 文档里的数字没人重算就一直错（曾写 49 文件/18205 行，实际 55 文件/2 万行），读的人不会去数 |

## 例外登记

`check_api_contract` 允许逐行登记例外，写在同目录 `api-allowlist.txt`，一行一条，前缀匹配（`#` 开头为注释）。只在「确实由别的进程/静态资源处理」时登记。

## 自证区分力

门禁本身必须证明会红，否则等于没接。做法：把 `tools/gates/*.mjs` 复制进一棵空树再跑。

```
mkdir -p .tmp/gate-empty/tools/gates && cp tools/gates/*.mjs .tmp/gate-empty/tools/gates/
cd .tmp/gate-empty && node tools/gates/run.mjs   # 期望 0/3 通过、exit 1
```

2026-12-09 实测：空树 → `0/5 通过`，exit 1（缺 web/index.html、缺 tools/acceptance、扫不到脚本、找不到 online/service.py、找不到 docs 等各自报错）。
