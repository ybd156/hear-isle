# syntax=docker/dockerfile:1
# 运行时镜像：直接装载交叉编译好的静态二进制（服务器内存小，不在 VPS 上跑 Go 编译）。
# 这是仓库里唯一的容器构建入口；原 tingyu/Dockerfile 的源码多阶段构建已合并到这里。
#
# 基镜像用 node:24-alpine 而不是 alpine+nodejs：Alpine 仓库里的 node 还停在 20，
# 而洛雪自定义源宿主只有在 Node 23+ 才有正式名字的 --permission（20/22 只有
# --experimental-permission，语义也更弱）。升到 24 后宿主能拿到进程级沙箱。
FROM node:24-alpine

# ffmpeg 不再随镜像分发：它是 GPL 二进制，由用户在「设置 → 可选组件」里按需装到 /data/tools。
# 不装也能听 flac/mp3，只是 APE/WMA/DSF 这类要转码的格式放不了。
RUN apk add --no-cache ca-certificates tzdata wget \
  && adduser -D -u 10001 -h /app app

COPY tingyu-linux-amd64 /usr/local/bin/tingyu
RUN chmod +x /usr/local/bin/tingyu

# 宿主脚本按「可执行文件旁/lxhost → 工作目录/lxhost」查找（lx_client.go:383），
# 工作目录是 /app，所以放 /app/lxhost。deploy-tingyu/lxhost 由 tingyu/build.bat 同步。
COPY lxhost /app/lxhost

# 容器以 uid 10001 运行，这些目录必须归它所有。
# 注意：docker-compose 里用 bind mount 挂 ./data 时，宿主机目录的属主会盖掉这里的设置，
# 首次部署前要在宿主机执行 chown -R 10001:10001 data（1Panel 用户在 compose 目录下做）。
RUN mkdir -p /app /data /music \
 && chown -R app:app /app /data /music

USER app
WORKDIR /app
EXPOSE 52100
ENV SY_LIBRARY=/music \
    SY_DATA=/data \
    SY_ADDR=:52100 \
    TZ=Asia/Shanghai
VOLUME ["/music", "/data"]
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s \
    CMD wget -qO- http://127.0.0.1:52100/healthz || exit 1
ENTRYPOINT ["/usr/local/bin/tingyu"]
