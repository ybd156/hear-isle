# 部署（Docker）

镜像由 GitHub Actions 构建并推到 GHCR，不在本机编译：

| 服务 | 镜像 | 说明 |
| --- | --- | --- |
| 主程序 | `ghcr.io/ybd156/tingyu:latest` | Go 单体，`//go:embed` 打包前端，只监听明文 HTTP |
| 在线源 | `ghcr.io/ybd156/tingyu-online:latest` | Python sidecar，跑 musicdl 取链/下载 |

```bash
cp .env.example .env      # 填 SY_ADMIN_PASS、ONLINE_API_TOKEN
docker compose -f docker-compose.nas.yml pull
docker compose -f docker-compose.nas.yml up -d
```

## 卷与属主（最容易踩的坑）

| 宿主 | 容器 | 谁写 |
| --- | --- | --- |
| 曲库目录 | `/music`（`ro`） | 只读 |
| `/music/在线` | `/downloads` | **sidecar（uid 10001）** |
| `./data` | `/data` | 主程序（uid 10001） |
| `./deps` | `/deps` | sidecar 装 musicdl 用 |

两个容器都**以非 root 运行**。绑定挂载的宿主目录若属于 root，下载会报
`PermissionError: [Errno 13] Permission denied: '/downloads/.incoming'`。
部署前把可写目录交给 10001：

```bash
mkdir -p /music/在线 /opt/tingyu/data /opt/tingyu/deps
chown 10001:10001 /music/在线
chown -R 10001:10001 /opt/tingyu/data /opt/tingyu/deps
```

## HTTPS

程序不自签、不内置 TLS：`52100` 只讲明文 HTTP，HTTPS 交给反向代理终结
（1Panel / nginx：`proxy_pass http://127.0.0.1:52100;`）。页面里的播放地址会跟着
`X-Forwarded-Proto` 走，所以反代要打开 `SY_TRUST_PROXY=1`。

## 按需安装的组件

镜像里**不带** musicdl（PolyForm-Noncommercial-1.0.0，禁止再分发）和 ffmpeg：

- 内置源：网页「设置 → 内置源组件」点安装，pip 装到 `/deps`；
- 转码：网页「设置 → 工具」点安装 ffmpeg，落在 `/data/tools/ffmpeg`。

两者都持久化在卷里，重建容器不丢；不装也能用（内置源不可用 / 不做转码）。
