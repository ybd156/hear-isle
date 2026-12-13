# 文档

面向使用者的说明在仓库根 `README.md`；这里只放开发时需要的两份参考。

| 文件 | 内容 |
|---|---|
| `tingyu/code-map.md` | 后端代码地图：Go 文件按域分组、每个文件负责什么、路由归属。顶部有一段自动维护的计数块，改代码后用 `node tingyu/tools/gates/check_docs_counts.mjs --fix` 重算，别手改。 |
| `tingyu/DESIGN.md` | 前端设计规范：配色、字号、间距、组件与动效的「意图 → 代码值」对照表。取值以 `tingyu/web/css/tokens.css` 为准。 |
| `tingyu/musicdl-sources.md` | 在线搜歌各音源的字段差异、取流方式与已知坑（改 sidecar 解析时先看这份）。 |

门禁与验收脚本的用法见 `tingyu/tools/gates/README.md`。
