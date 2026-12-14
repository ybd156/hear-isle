# syntax=docker/dockerfile:1
# 听屿主镜像（Rust 版）。替换原 deploy-tingyu/Dockerfile（Go 交叉编译产物的装载器）。
#
# 与 Go 版的差异（部署前必读）：
#   1) **入口二进制仍是 `tingyu`**，参数/环境变量名与 Go 版一致（`-data` / `-addr` /
#      `-music` / `-port` / `-user` / `-pass` / `-log` / `-base-path` / `-web`），
#      见 rust/crates/tingyu-server/src/config.rs:1-6 与 :196-247。
#   2) **曲库目录用 `SY_MUSIC_DIR`，不是 `SY_LIBRARY`**。Go 版读 SY_LIBRARY，
#      Rust 版 config.rs:162 只认 SY_MUSIC_DIR（这里两个都设，方便老的 compose 直接复用）。
#   3) **不再 COPY lxhost/**：洛雪宿主脚本已编译进二进制（tingyu-core/src/online/lx/
#      host_script.rs:35 的 include_str!），启动时按需释放到 `<data>/lxhost/host.mjs`。
#   4) ffmpeg 仍不随镜像分发（GPL）。程序查找顺序：`SY_FFMPEG` → PATH → /usr/bin、
#      /usr/local/bin、/opt/bin（state.rs:523-545）。设置页装到 `/data/tools` 的那份
#      **不在**查找路径里，要么 `ln -s /data/tools/ffmpeg /usr/local/bin/ffmpeg`，
#      要么 `SY_FFMPEG=/data/tools/ffmpeg`（该值被直接采信，指向的文件必须真存在）。
#   5) 前端：Leptos 产物由 `rust/crates/tingyu-server/build.rs` 编译期内嵌，
#      所以**镜像里没有前端文件也要先有 dist**（否则二进制只提供 API，页面 503）。
#
# 两种构建方式：
#   A) 已有 linux/amd64 二进制（CI 走这条，秒级，与 Go 版命令行一致）：
#        cargo build --release -p tingyu-server --locked
#        cp rust/target/release/tingyu docker/tingyu-linux-amd64
#        docker buildx build --platform linux/amd64 --target runtime -t tingyu:local docker
#   B) 源码多阶段构建（不想在本机装 Rust；在**仓库根**执行，默认 target）：
#        docker build -f docker/Dockerfile -t tingyu:local .
#      （B 要求 `rust/crates/tingyu-web/dist` 已由 `trunk build --release` 生成并留在树里）
#
# 验证状态：本机 docker daemon 未运行（npipe 连不上），**未做镜像构建验证**；
# 可用的验证命令见上两行与 README「部署」一节。

# ── 源码构建阶段（只在 target=from-source 时执行；runtime 目标会跳过它）────────────
# rust-version 见 rust/Cargo.toml（1.80），网页 crate 要 1.88（tingyu-web/Cargo.toml:4），取大者。
ARG RUST_IMAGE=rust:1.88-bookworm
FROM ${RUST_IMAGE} AS builder

# .cargo/config.toml 里 target-dir 写死了 Windows 路径（D:/AItool/rust/target），
# 容器里必须用环境变量盖掉，否则产物会落到 /src/rust/D:/AItool/...
ENV CARGO_TARGET_DIR=/src/target
WORKDIR /src/rust
COPY rust/ /src/rust/
RUN cargo build --release --locked -p tingyu-server

# ── 运行时公共层 ────────────────────────────────────────────────────────────────
FROM debian:bookworm-slim AS runtime-base

# reqwest 走 rustls（rust/Cargo.toml 的 workspace 依赖），所以不需要 libssl；
# 只要根证书、时区、以及给 HEALTHCHECK 用的 wget。
RUN set -eux; \
    apt-get update; \
    apt-get install -y --no-install-recommends ca-certificates tzdata wget; \
    rm -rf /var/lib/apt/lists/*; \
    groupadd --gid 10001 app; \
    useradd --uid 10001 --gid 10001 --home-dir /app --shell /usr/sbin/nologin app; \
    mkdir -p /app /data /music; \
    chown -R 10001:10001 /app /data /music

# SY_LIBRARY 只为兼容旧 compose/旧文档；Rust 侧实际生效的是 SY_MUSIC_DIR。
ENV SY_DATA=/data \
    SY_MUSIC_DIR=/music \
    SY_LIBRARY=/music \
    SY_ADDR=:52100 \
    TZ=Asia/Shanghai

WORKDIR /app
EXPOSE 52100
VOLUME ["/music", "/data"]

# /healthz 不需要登录（server/src/api/mod.rs:225 → system_api::healthz）。
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s \
    CMD wget -qO- http://127.0.0.1:52100/healthz || exit 1

# ── 出口 1：装载预先编译好的二进制（CI 默认走这条）────────────────────────────────
FROM runtime-base AS runtime
ARG TINGYU_BIN=tingyu-linux-amd64
COPY --chmod=0755 ${TINGYU_BIN} /usr/local/bin/tingyu
USER app
ENTRYPOINT ["/usr/local/bin/tingyu"]

# ── 出口 2：源码多阶段构建的产物（`docker build -f docker/Dockerfile .`）────────────
FROM runtime-base AS from-source
COPY --chmod=0755 --from=builder /src/target/release/tingyu /usr/local/bin/tingyu
USER app
ENTRYPOINT ["/usr/local/bin/tingyu"]
