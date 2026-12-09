# musicdl HTTP sidecar
# 构建: docker build -t musicdl-sidecar .
# 运行: docker run -d -p 53000:53000 -v /srv/music:/downloads musicdl-sidecar
FROM python:3.12-slim

# ffmpeg 供 musicdl 处理 HLS 转封装 / 音频标签；不需要可 --build-arg WITH_FFMPEG=0
ARG WITH_FFMPEG=1

ENV PYTHONUNBUFFERED=1 \
    PYTHONDONTWRITEBYTECODE=1 \
    PIP_NO_CACHE_DIR=1 \
    PIP_DISABLE_PIP_VERSION_CHECK=1 \
    DOWNLOAD_DIR=/downloads \
    PORT=53000 \
    LIMIT_DEFAULT=10 \
    HTTP_TIMEOUT=30 \
    MAX_CONCURRENCY=4

WORKDIR /app

RUN if [ "$WITH_FFMPEG" = "1" ]; then \
        apt-get update && \
        apt-get install -y --no-install-recommends ffmpeg && \
        rm -rf /var/lib/apt/lists/*; \
    fi

COPY requirements.txt ./
RUN pip install --no-cache-dir -r requirements.txt

COPY service.py ./

RUN mkdir -p /downloads

EXPOSE 53000

CMD ["python", "service.py"]
