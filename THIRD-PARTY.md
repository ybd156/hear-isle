# 第三方组件与许可证

本仓库自己的代码按 [LICENSE](LICENSE)（MIT）发布。下面是它依赖、打包或调用到的第三方组件，
各自的许可证以对方为准。**musicdl 与 ffmpeg 都不随镜像分发**（前者非商业许可、后者 GPL），
由用户在网页「设置 → 组件」里按需安装到自己的数据目录。

## 打包进镜像的

| 组件 | 版本 | 许可证 | 说明 |
|---|---|---|---|
| Node.js | Alpine `nodejs` 包 | MIT | 只给洛雪自定义源宿主 `lxhost/host.mjs` 当运行时。 |
| Alpine Linux | 3.20 | 各包各自许可 | 应用镜像基础层。 |
| python | 3.12-slim | PSF-2.0 | sidecar 基础层。 |

## 不打包、由用户按需安装的

| 组件 | 版本 | 许可证 | 说明 |
|---|---|---|---|
| musicdl | 2.14.2（`MUSICDL_PIN` 可改） | **PolyForm-Noncommercial-1.0.0** | 内置源（网易/酷我/酷狗/QQ/咪咕）取链与下载全靠它。**镜像里不带**：用户在「设置 → 组件 → 内置源组件」点安装，由 sidecar 自己 `pip install` 到 `/deps` 持久卷。仅限**非商业**用途，不得移除其版权与许可声明。 |
| ffmpeg | eugeneware/ffmpeg-static b6.0（linux x64 静态构建） | GPL-2.0-or-later | APE/WMA/DSF 等浏览器放不了的格式转码。**镜像里不带**：用户在「设置 → 组件 → 转码组件」点安装，下载到 `<数据目录>/tools/ffmpeg`。不装只是这些格式不能转码，flac/mp3 照常。 |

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
