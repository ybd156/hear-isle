# 听屿 · 飞牛 fnOS 原生应用

`fnos/tingyu/` 是可直接交给飞牛应用中心安装的原生 `.fpk` 工程：服务端二进制内嵌完整 Web 前端，不依赖 Docker 或外部 Node 运行时。

## 包内容

- `manifest`：应用名 `tingyu`、显示名「听屿」、`platform=x86`；`checkport=false`（网关 Socket 模式不再监听 TCP 端口）。
- `config/privilege`：以专用包用户 `tingyu` 运行，不请求 root。
- `config/resource`：声明共享目录 `tingyu/music`；应用设置中还可授权已有音乐目录。
- `app/ui/config`：飞牛桌面入口，使用统一网关 `gatewayPrefix=/app/tingyu`、`gatewaySocket=app.sock`，`allUsers=true`。
- `cmd/main`：启动、停止、状态检查；以 `-gateway-socket ${TRIM_APPDEST}/app.sock -base-path /app/tingyu` 启动，仅监听 Unix Socket，健康检查走 `curl --unix-socket`。启动前把 `TRIM_PKGVAR` 映射为数据目录，把 `TRIM_DATA_ACCESSIBLE_PATHS`（或共享目录 `TRIM_DATA_SHARE_PATHS`）映射为曲库目录。
- `app/tingyu`：构建时由 `build-fpk.sh` 注入的 Linux x86_64 服务端二进制（不提交到 Git）。

## 构建

前提：

1. 先构建内嵌前端：`cd rust/crates/tingyu-web && trunk build --release`，确认 `dist/index.html` 与哈希 CSS 存在。
2. 再构建服务端 release 二进制，目标系统为 Debian 12（GLIBC ≤ 2.36）。本仓库 `.tools/bin/cc236` 是 Zig 的 GLIBC 2.36 包装器：

```bash
export CARGO_HOME="$PWD/.tools/cargo" RUSTUP_HOME="$PWD/.tools/rustup"
export PATH="$PWD/.tools/rustup/toolchains/1.89.0-x86_64-unknown-linux-gnu/bin:$PWD/.tools/bin:$PATH"
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER="$PWD/.tools/bin/cc236"
export CC="$PWD/.tools/bin/cc236" CXX="$PWD/.tools/bin/cxx236"
export CARGO_TARGET_DIR="$PWD/.tools/target-release-native"
cargo build --manifest-path rust/Cargo.toml -p tingyu-server --release --locked --bin tingyu
```

3. 打包（官方 `fnpack` 1.3.3 放在 `.tools/fnos/fnpack`）：

```bash
fnos/build-fpk.sh
# 输出 dist/tingyu.fpk
```

`--nosign` 生成的是本地调试包，飞牛会提示接受本地应用签名风险；正式分发时用 `fnpack cert import` 导入开发者证书后去掉 `--nosign`。

## 安装与运维

```bash
sudo appcenter-cli install-fpk /tmp/tingyu.fpk -v 1
appcenter-cli status tingyu
sudo appcenter-cli start tingyu
sudo appcenter-cli stop tingyu
```

安装后：

- 从飞牛桌面「听屿」图标打开，或经 NAS 统一网关访问 `/app/tingyu/`（例如 `https://<NAS>/app/tingyu/`）。飞牛网关会先完成 NAS 登录校验，再通过 `${TRIM_APPDEST}/app.sock` 转发并注入 `X-Trim-Userid` / `X-Trim-Username` / `X-Trim-Isadmin`。
- **账号体系**：网关模式下无需再输入听屿密码，前端也不会显示本地登录页/退出按钮。服务端只信任 Socket 模式下的网关头（普通 TCP 模式一律忽略，防伪造），把 NAS 用户映射为内部账号 `fnos:<uid>`，显示名取 `X-Trim-Username`（支持 URL 编码中文）；管理员标记每次按 `X-Trim-Isadmin` 同步。歌单、收藏、播放历史、分享归属均按该 NAS 用户隔离。
- **飞牛音乐 App 兼容接口**：经统一网关访问 `/music/api/v1/*` 时，`password-login` 与后续接口同样沿用网关注入的 NAS 身份，自动映射到 `fnos:<uid>` 并签发 `music-token`，不再要求听屿本地密码；没有网关身份头的直连请求仍按本地账号校验。
- 子路径部署：服务端把入口 HTML 的根绝对资源改为相对路径并注入 `<base href="/app/tingyu/">` 与运行时 URL 前缀垫片；网关模式下自动禁用 Service Worker，避免 `/sw.js` 越过 `/app/tingyu/` 作用域。
- 本地独立 TCP 部署仍支持原有 `admin` 账号密码登录；应用私有目录的 `initial-admin-password` 仅用于该兼容模式/内部引导，不用于网关免密登录。
- 曲库默认是共享目录 `tingyu/music`；在飞牛「应用中心 → 听屿 → 设置」授权已有音乐目录后，重启应用即可把授权目录作为曲库。
- 运行日志：`/vol1/@appdata/tingyu/logs/tingyu.log`；生命周期日志：`/vol1/@appdata/tingyu/app.log`。
- 数据目录：`/vol1/@appdata/tingyu/data/`（SQLite、封面、歌词、下载等）。
