#!/bin/bash
# 단위 시험 + 엔진 공통 시험 + 계층 검사
set -euo pipefail
cd "$(dirname "$0")/.."; . scripts/env.sh
for f in ui/*.js; do node --check --input-type=module < "$f"; done
# 중립 계층에 엔진·플랫폼·화면 라이브러리가 섞이지 않았는지
if cargo tree -p lp-core -e normal --prefix none | grep -E '^(tauri|gtk|gdk|glow|libloading|windows|lp-(engine|platform|render))'; then
  echo "lp-core 가 위 크레이트에 의존함" >&2; exit 1
fi
cargo test --workspace --features letsplay/ffmpeg "$@"
