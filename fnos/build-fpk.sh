#!/bin/bash
# 将已构建的听屿服务端二进制与 fnOS 原生应用清单打成一个可安装的 .fpk。
# 用法：fnos/build-fpk.sh [binary] [output-dir]
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${1:-${ROOT}/.tools/target-release-native/release/tingyu}"
OUT_DIR="${2:-${ROOT}/dist}"
FNpack="${FNPACK:-${ROOT}/.tools/fnos/fnpack}"
SRC="${ROOT}/fnos/tingyu"
STAGE="${ROOT}/.tmp/fnos-pkg/tingyu"

if [ ! -x "$BIN" ]; then
    echo "missing binary: $BIN" >&2
    exit 1
fi
if [ ! -x "$FNpack" ]; then
    echo "missing fnpack: $FNpack" >&2
    exit 1
fi

rm -rf "$STAGE"
mkdir -p "$STAGE/app" "$(dirname "$STAGE")/out" "$OUT_DIR"
cp -a "$SRC/." "$STAGE/"
install -m 0755 "$BIN" "$STAGE/app/tingyu"
chmod 0755 "$STAGE"/cmd/*

(
    cd "$(dirname "$STAGE")/out"
    "$FNpack" build --nosign -d "$STAGE"
)
FPK="$(find "$(dirname "$STAGE")/out" -maxdepth 1 -name '*.fpk' -type f | head -n 1)"
if [ -z "$FPK" ]; then
    echo "fnpack produced no .fpk" >&2
    exit 1
fi
cp "$FPK" "$OUT_DIR/"
echo "$OUT_DIR/$(basename "$FPK")"
