#!/bin/bash
# 단위 시험 + 엔진 공통 시험 + 계층 검사
set -euo pipefail
cd "$(dirname "$0")/.."; . scripts/env.sh
for f in ui/*.js; do node --check --input-type=module < "$f"; done
grep -ln __TAURI__ ui/*.js | grep -vx ui/host.js && { echo "host.js 밖에서 __TAURI__ 를 씀" >&2; exit 1; }
# 중립 계층에 엔진·플랫폼·화면 라이브러리가 섞이지 않았는지
for c in lp-core lp-session; do
  if cargo tree -p $c -e normal --prefix none | grep -E '^(tauri|gtk|gdk|glow|libloading|windows|lp-(engine|platform|render))'; then
    echo "$c 가 위 크레이트에 의존함" >&2; exit 1
  fi
done
cargo test --workspace --features letsplay/ffmpeg "$@"
