#!/bin/bash
# libmpv·FFmpeg 과 시험 도구를 시스템에 설치하지 않고 .sysroot 에 푼다(관리자 권한 불필요, Ubuntu/Debian).
#   scripts/sysroot.sh          받아서 풀기
#   . scripts/env.sh            이 폴더를 쓰도록 환경 변수 설정
set -euo pipefail
cd "$(dirname "$0")/.."; R=$PWD/.sysroot; mkdir -p "$R/debs"
WANT=(libmpv-dev libavformat-dev libavcodec-dev libswscale-dev libavutil-dev libswresample-dev libavfilter-dev libasound2-dev libass-dev ffmpeg weston)
mapfile -t PK < <(apt-get -s install --no-install-recommends "${WANT[@]}" | awk '$1=="Inst"{print $2}')
[ ${#PK[@]} -gt 0 ] || { echo "모두 시스템에 설치되어 있음"; exit 0; }
cd "$R/debs"; printf '%s\n' "${PK[@]}" | xargs -P 6 -n 6 apt-get download -qq
for d in *.deb; do dpkg-deb -x "$d" "$R"; done
# .pc 파일의 경로를 푼 자리로
find "$R/usr/lib" -name '*.pc' -exec sed -i "s#^prefix=/usr#prefix=$R/usr#; s#=/usr/#=$R/usr/#g" {} +
# 본체는 시스템에 있고 개발용 링크만 받은 것은 시스템의 것을 가리키게
find "$R/usr/lib" -xtype l -name '*.so' | while read -r l; do t=/usr/lib/$(uname -m)-linux-gnu/$(basename "$(readlink "$l")"); [ ! -e "$t" ] || ln -sf "$t" "$l"; done
echo "패키지 ${#PK[@]}개를 $R 에 풀었음"
