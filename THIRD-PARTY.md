# 第三方组件与许可证

本仓库自己的代码按 [LICENSE](LICENSE)（MIT）发布。下面是它依赖、打包或调用到的第三方组件，
各自的许可证以对方为准。**其中 musicdl 是非商业许可，这决定了整个 sidecar 镜像的使用范围。**

## 打包进镜像的

| 组件 | 版本 | 许可证 | 说明 |
|---|---|---|---|
| musicdl | 2.14.2 | **PolyForm-Noncommercial-1.0.0** | `online/` sidecar 用它取链/下载。仅限**非商业**用途；不得移除其版权与许可声明。内置源（网易/酷我/酷狗/QQ/咪咕）全部经它取链，所以 `tingyu-online` 镜像只能非商业分发与使用。 |
| Node.js | Alpine `nodejs` 包 | MIT | 只给洛雪自定义源宿主 `lxhost/host.mjs` 当运行时。 |
| ffmpeg | Alpine `ffmpeg` 包 | GPL-2.0-or-later AND LGPL-2.1-or-later（Alpine 打包口径） | 把 APE/WMA/DSF 等浏览器放不了的格式实时转码；sidecar 里也用它处理 HLS 转封装。 |
| Alpine Linux | 3.20 | 各包各自许可 | 应用镜像基础层。 |
| python | 3.12-slim | PSF-2.0 | sidecar 基础层。 |

## 只调接口、不含源码的

- **洛雪音乐（LX Music）自定义源接口**：`lxhost/host.mjs` 是自行实现的宿主，按洛雪自定义源脚本
  期望的 `lx.*` API 形状提供能力（`request` / `utils.crypto` / `musicUrl` 等），仓库里**不包含**
  LX Music 的源码，也不分发它的安装包。
- **各家音乐平台的公开接口**：由 musicdl 与用户自行导入的洛雪脚本调用，仓库不打包任何平台客户端。

## 使用边界

- 自己听、自己搭：没问题。
- 对外提供服务并收费、或把 sidecar 镜像打包进商业产品：需要先解决 musicdl 的非商业限制
  （换掉取链实现，或取得其商业授权）。
- 仓库里的曲库、口令、密钥一律不进版本库（见 `.gitignore`）。
