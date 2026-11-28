#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
CARGO_OFFLINE=(
  --offline
  --config 'source.crates-io.replace-with="rsproxy-sparse"'
  --config 'source.rsproxy-sparse.registry="sparse+https://rsproxy.cn/index/"'
)

echo "[1/5] Rust compile check (--all-targets)..."
(cd "$ROOT/server" && cargo check --all-targets "${CARGO_OFFLINE[@]}")

echo "[2/5] Rust unit & end-to-end integration tests..."
(cd "$ROOT/server" && cargo test "${CARGO_OFFLINE[@]}")

echo "[3/5] Render 800x480 sample frames (calendar & photo modes)..."
mkdir -p "$ROOT/output"
(cd "$ROOT/server" && cargo run "${CARGO_OFFLINE[@]}" -- render-sample --mode calendar --output ../output/sample-calendar.png)
(cd "$ROOT/server" && cargo run "${CARGO_OFFLINE[@]}" -- render-sample --mode photo --output ../output/sample-photo.png)
test -s "$ROOT/output/sample-calendar.png"
test -s "$ROOT/output/sample-photo.png"

echo "[4/5] C++17 firmware protocol unit tests & Rust <-> C++17 interop..."
bash "$ROOT/firmware/host_tests/run_tests.sh"

echo "[5/5] Security & repo hygiene scan..."
if grep -rnE "BEGIN (EC |RSA |OPENSSH )?PRIVATE KEY|txbj\.[a-z]|192\.168\.[0-9]|10\.[0-9]+\.[0-9]+\.[0-9]+" \
    "$ROOT/README.md" "$ROOT/docs" "$ROOT/server/src" "$ROOT/server/tests" "$ROOT/server/static" \
    "$ROOT/firmware/components" "$ROOT/firmware/main" "$ROOT/firmware/host_tests" \
    | grep -v "192.168.4.1" ; then
  echo "ERROR: Potential hardcoded secret or private IP detected!" >&2
  exit 1
fi

echo "ALL CHECKS PASSED (Phase 1 + Phase 2 + Phase 3)."
