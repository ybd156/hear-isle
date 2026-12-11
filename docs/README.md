# docs 目录

## tingyu/ — 听屿项目文档
- `DESIGN.md` 前端设计规范（配色/组件/交互，源自 stitch 设计稿）
- `home.html` 设计参考稿（stitch 产出）
- `code-map.md` 后端代码地图（63 个 Go 文件 / 20 个域，自动生成；计数以 `tools/gates/check_docs_counts.mjs` 实跑为准）

## legacy/ — 历史项目文档（非听屿，仅存档）
| 目录 | 内容 | 文件数 |
|---|---|---|
| app-android | 飞牛音乐 App 的 Android 构建/HTTPS 固定/真机验证 | 4 |
| app-appcenter | AppCenter 上架与生命周期 | 7 |
| app-update | 0.1.x 版本更新说明 | 67 |
| audio-fn | fnAudio / FNOS / FN_CONNECT 连接协议与审核对照 | 17 |
| nas-changes | NAS 端 v76~v87 变更说明 | 12 |
| nas-ops | 架构/审计/部署/决策等运维文档 | 10 |
| playback-library | 播放器、媒体库、MPD、真机验收 | 26 |
| trim-series | 各模块 trim 瘦身方案 | 13 |
| misc | 其余零散文档 | 53 |

听屿项目请只看 `tingyu/`；`legacy/` 里任何内容都不适用于当前架构。
