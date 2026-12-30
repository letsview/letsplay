#!/bin/bash
# 단위 시험 + 엔진 공통 시험 + 계층 검사
set -euo pipefail
cd "$(dirname "$0")/.."; . scripts/env.sh
for f in ui/*.js ui/kit/*.js ui/lang/*.js; do node --check --input-type=module < "$f"; done
grep -ln __TAURI__ ui/*.js ui/kit/*.js ui/lang/*.js | grep -vx ui/host.js && { echo "host.js 밖에서 __TAURI__ 를 씀" >&2; exit 1; }
node scripts/words.mjs # 화면의 말이 언어마다 다 있는지
# 브라우저의 기본 요소는 kit 안에서만, 색은 theme 안에서만
if grep -nE '<(button|input|select|option|textarea|form|label|dialog|progress|svg|a)[ >]|createElement|\bh\("(button|input|select|textarea|form|label|dialog|svg|a)"' ui/index.html ui/app.js; then
  echo "위 요소는 ui/kit 의 부품으로" >&2; exit 1
fi
if cat ui/app.css ui/kit/kit.css | tr '}' '\n' | sed 's/.*{//' | grep -E '#[0-9a-fA-F]{3,8}|(rgb|hsl)a?\('; then echo "색은 ui/theme 에" >&2; exit 1; fi
# 중립 계층에 엔진·플랫폼·화면 라이브러리가 섞이지 않았는지
for c in lp-core lp-session; do
  if cargo tree -p $c -e normal --prefix none | grep -E '^(tauri|gtk|gdk|glow|cpal|libloading|windows|lp-(engine|platform|render|audio))'; then
    echo "$c 가 위 크레이트에 의존함" >&2; exit 1
  fi
done
cargo test --workspace --features letsplay/ffmpeg "$@"
