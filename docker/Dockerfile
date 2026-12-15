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
#      dist 不进 git（根 `.gitignore` 的 `dist/` 规则），必须先在构建机上生成。
#
# ⚠ 构建顺序不能反（改了会打出「没前端 / old 前端」的镜像，t107 的 P0 就是 old 前端）：
#      trunk build --release（生成 rust/crates/tingyu-web/dist）
#        → cargo build（build.rs 把 dist 逐文件 include_bytes! 进二进制）
#        → docker build（只是装载这个二进制）
#      Dockerfile 的 builder 阶段**不再**替你跑 trunk（见下面 ALLOW_MISSING_DIST 的说明），
#      而是在 cargo 之前加了一道守卫：dist 三件套缺任何一件就 fail。
#
# 两种构建方式：
#   A) 已有 linux/amd64 二进制（CI 走这条，秒级，与 Go 版命令行一致）：
#        cargo build --release -p tingyu-server --locked
#        cp rust/target/release/tingyu docker/tingyu-linux-amd64
#        docker buildx build --platform linux/amd64 --target runtime -t tingyu:local docker
#   B) 源码多阶段构建（不想在本机装 Rust；在**仓库根**执行，默认 target）：
#        docker build -f docker/Dockerfile -t tingyu:local .
#      （B 要求 `rust/crates/tingyu-web/dist` 已由 `trunk build --release` 生成并留在树里；
#        缺 dist 时 builder 会在 cargo 之前直接 fail 并打印补救命令——这是**故意的**，
#        见下方守卫；只想打 API-only 镜像（页面 503）要显式传
#        `--build-arg ALLOW_MISSING_DIST=1`）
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

# ── 前端 dist 守卫（必须在 cargo 之前）────────────────────────────────────────────
# 为什么是「守卫」而不是「builder 里自己跑 trunk」：
#   ① `cargo install --locked trunk` 在容器里要多编 3~5 分钟，且 trunk 运行期还会去下载
#      wasm-bindgen 等外部二进制——依赖网络，镜像构建的不确定性反而更大；
#   ② trunk 产物是内容相关的（wasm 80 MB + `.trunk-lock`），容器内生成的结果与构建机上的
#      dist 未必一致，出了「old 前端」问题更难对照；
#   ③ 守卫把「前置条件不满足」提前到 cargo 之前，错误信息直接给出补救命令——而 build.rs
#      遇到缺 dist 只**打一条 warning 继续编**（build.rs:9-12），结果是镜像构建成功、
#      页面 503，正是 t107 那类「悄悄产出坏镜像」。
# 只想打 API-only 镜像（页面 503）时，显式传 `--build-arg ALLOW_MISSING_DIST=1`。
ARG ALLOW_MISSING_DIST=0
RUN set -eu; \
    if [ "${ALLOW_MISSING_DIST:-0}" = "1" ]; then \
      echo "ALLOW_MISSING_DIST=1：跳过 web dist 校验（镜像将只有 API，页面 503）"; \
    else \
      missing=""; \
      for f in index.html tingyu-web.js tingyu-web_bg.wasm; do \
        [ -f "crates/tingyu-web/dist/$f" ] || missing="$missing $f"; \
      done; \
      if [ -n "$missing" ]; then \
        echo "缺少 web dist:$missing"; \
        echo "先在本机跑：cd rust/crates/tingyu-web && trunk build --release"; \
        echo "（dist 不进 git；只想打 API-only 镜像时传 --build-arg ALLOW_MISSING_DIST=1）"; \
        exit 1; \
      fi; \
      echo "web dist 就绪：$(ls -1 crates/tingyu-web/dist | tr '\n' ' ')"; \
    fi

RUN cargo build --release --locked -p tingyu-server

# ── 运行时公共层 ────────────────────────────────────────────────────────────────
FROM debian:bookworm-slim AS runtime-base

# reqwest 走 rustls（rust/Cargo.toml 的 workspace 依赖），所以不需要 libssl；
# 只要根证书、时区、以及给 HEALTHCHECK 用的 wget。
RUN set -eux; \
    apt-get update; \
    apt-get install -y --no-install-recommends ca-certificates tzdata wget libstdc++6; \
    rm -rf /var/lib/apt/lists/*; \
    groupadd --gid 10001 app; \
    useradd --uid 10001 --gid 10001 --home-dir /app --shell /usr/sbin/nologin app; \
    mkdir -p /app /data /music; \
    chown -R 10001:10001 /app /data /music

# 洛雪（LX）第三方脚本是 JS。本二进制默认把 rquickjs 编进去（CI 传 --features lx-rquickjs），
# auto 后端优先用进程内引擎；但脚本一旦用到引擎没实现的接口（crypto.aes / wasm 之类），
# auto 会回落到 node 子进程 —— 所以镜像里仍然放一份 node 作为兜底，否则那些脚本只能报错。
# 只拷 node 本体（~110 MB），不要 npm/corepack 那一堆。
FROM node:22-bookworm-slim AS nodebin
FROM runtime-base AS runtime-base-with-node
COPY --from=nodebin /usr/local/bin/node /usr/local/bin/node
RUN /usr/local/bin/node --version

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
FROM runtime-base-with-node AS runtime
ARG TINGYU_BIN=tingyu-linux-amd64
COPY --chmod=0755 ${TINGYU_BIN} /usr/local/bin/tingyu
USER app
ENTRYPOINT ["/usr/local/bin/tingyu"]

# ── 出口 2：源码多阶段构建的产物（`docker build -f docker/Dockerfile .`）────────────
FROM runtime-base-with-node AS from-source
COPY --chmod=0755 --from=builder /src/target/release/tingyu /usr/local/bin/tingyu
USER app
ENTRYPOINT ["/usr/local/bin/tingyu"]
