# 听屿 · 飞牛 fnOS 原生应用

`fnos/tingyu/` 是可直接交给飞牛应用中心安装的原生 `.fpk` 工程：服务端二进制内嵌完整 Web 前端，不依赖 Docker 或外部 Node 运行时。

## 包内容

- `manifest`：应用名 `tingyu`、显示名「听屿」、`platform=x86`、`service_port=52100`。
- `config/privilege`：以专用包用户 `tingyu` 运行，不请求 root。
- `config/resource`：声明共享目录 `tingyu/music`；应用设置中还可授权已有音乐目录。
- `app/ui/config`：飞牛桌面入口，指向 `http://<NAS>:52100/`。
- `cmd/main`：启动、停止、状态检查；启动前把 `TRIM_PKGVAR` 映射为数据目录，把 `TRIM_DATA_ACCESSIBLE_PATHS`（或共享目录 `TRIM_DATA_SHARE_PATHS`）映射为曲库目录。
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

- 访问 `http://<NAS>:52100/`，或从飞牛桌面「听屿」图标打开。
- 管理员用户名是 `admin`，首次启动的随机口令保存在应用私有目录：
  `/vol1/@appdata/tingyu/initial-admin-password`（以实际 `TRIM_PKGVAR` 为准，权限 600）。
  登录后请在设置里修改口令；该文件只在首次生成，不会覆盖库里已修改的口令。
- 曲库默认是共享目录 `tingyu/music`；在飞牛「应用中心 → 听屿 → 设置」授权已有音乐目录后，重启应用即可把授权目录作为曲库。
- 运行日志：`/vol1/@appdata/tingyu/logs/tingyu.log`；生命周期日志：`/vol1/@appdata/tingyu/app.log`。
- 数据目录：`/vol1/@appdata/tingyu/data/`（SQLite、封面、歌词、下载等）。
