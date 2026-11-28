#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
FW_DIR="$ROOT/firmware"
DATA_DIR="${1:-}"

if [[ -n "$DATA_DIR" ]]; then
  mkdir -p "$DATA_DIR"
  DATA_DIR_ABS="$(cd "$DATA_DIR" && pwd)"
  echo "Exporting server public key from $DATA_DIR_ABS -> firmware/main/server_public_key.h"
  (
    cd "$ROOT/server"
    cargo run --offline \
      --config 'source.crates-io.replace-with="rsproxy-sparse"' \
      --config 'source.rsproxy-sparse.registry="sparse+https://rsproxy.cn/index/"' \
      -- export-server-key --data-dir "$DATA_DIR_ABS" --output "$FW_DIR/main/server_public_key.h"
  )
fi

if command -v idf.py >/dev/null 2>&1; then
  echo "Building with local idf.py..."
  (cd "$FW_DIR" && idf.py set-target esp32s3 && idf.py build)
elif command -v docker >/dev/null 2>&1; then
  echo "Building with official ESP-IDF Docker image (espressif/idf:v5.3.2)..."
  docker run --rm -v "$FW_DIR":/project -w /project espressif/idf:v5.3.2 \
    bash -c "idf.py set-target esp32s3 && idf.py build"
else
  echo "Error: neither idf.py nor docker is installed." >&2
  exit 1
fi
