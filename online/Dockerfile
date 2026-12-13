# musicdl HTTP sidecar
# 构建: docker build -t tingyu-online .
# 运行: docker run -d -p 53000:53000 -v /srv/music:/downloads -v /srv/deps:/deps tingyu-online
#
# 镜像里**不带** musicdl：它是 PolyForm-Noncommercial-1.0.0（禁止分发），
# 由用户在网页「设置 → 内置源组件」里点安装，pip 装到 /deps（持久卷）上。
# 同理也不装 ffmpeg——转码用的那份由主程序按需装到 /data/tools。
FROM python:3.12-slim

ENV PYTHONUNBUFFERED=1 \
    PYTHONDONTWRITEBYTECODE=1 \
    PIP_NO_CACHE_DIR=1 \
    PIP_DISABLE_PIP_VERSION_CHECK=1 \
    DOWNLOAD_DIR=/downloads \
    PIP_TARGET=/deps \
    PORT=53000 \
    LIMIT_DEFAULT=10 \
    HTTP_TIMEOUT=30 \
    MAX_CONCURRENCY=4

WORKDIR /app

# 以非 root 跑；/deps 和 /downloads 必须可写（pip 装包、下载落盘）
RUN useradd -u 10001 -m -d /home/app app \
 && mkdir -p /downloads /deps \
 && chown -R app:app /app /downloads /deps

COPY requirements.txt ./
RUN pip install --no-cache-dir -r requirements.txt

COPY service.py ./

USER app

EXPOSE 53000

CMD ["python", "service.py"]
