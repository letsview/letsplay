#!/bin/bash
# 설치한 앱을 가짜 화면에 띄워 실제로 영상이 나오고 끄라는 신호에 꺼지는지 본다(xvfb, dbus, ffmpeg 필요). scripts/smoke.sh [실행 파일·AppImage]
set -euo pipefail
APP=${1:-letsplay}
[[ $APP != */* ]] || APP=$(realpath "$APP")
if [ -z "${SMOKE_INSIDE:-}" ]; then
  exec env SMOKE_INSIDE=1 timeout 90 dbus-run-session -- xvfb-run -a -s "-screen 0 1280x800x24" "$0" "$APP"
fi
T=$(mktemp -d); P=
# 앱이 꺼지면서도 캐시를 쓴다. 다 꺼진 뒤 지우고, 못 지워도 시험 결과를 바꾸지 않는다
clean() {
  [ -z "$P" ] || { kill "$P" 2>/dev/null || true; wait "$P" 2>/dev/null || true; }
  for _ in 1 2 3 4 5; do rm -rf "$T" 2>/dev/null && return; sleep 0.5; done
  echo "임시 폴더를 지우지 못함: $T" >&2
}
trap clean EXIT
export HOME=$T XDG_CONFIG_HOME=$T/c XDG_DATA_HOME=$T/d XDG_CACHE_HOME=$T/k XDG_RUNTIME_DIR=$T/r GDK_BACKEND=x11 NO_AT_BRIDGE=1 GTK_USE_PORTAL=0
mkdir -m 700 "$T/r"
# UTF-8 이 아닌 이름(EUC-KR "영상")으로 — 온통 빨간 영상이라 화면에서 가려내기 쉽다
F=$T/$(printf '\xbf\xb5\xbb\xf3').mp4
# 소리도 넣는다 — libmpv 가 소리 장치를 찾다가 종료 신호를 빼앗긴 적이 있다
make() { ffmpeg -loglevel error -y -f lavfi -i color=red:s=1280x720:r=30:d=30 -f lavfi -i sine=d=30 -c:a aac "$@" -pix_fmt yuv420p "$F"; }
make -c:v libx264 -preset ultrafast 2>/dev/null || make -c:v mpeg4 -q:v 3 # x264 가 없는 배포판
# 상대 경로로 준다 — AppImage 는 작업 폴더를 옮긴다
cd "$T"
LETSPLAY_LOG=1 "$APP" "${F##*/}" > "$T/log" 2>&1 & P=$!
red() { ffmpeg -loglevel error -f x11grab -video_size 1280x800 -i "$DISPLAY" -frames:v 1 -vf scale=32:20 -f rawvideo -pix_fmt rgb24 - | od -An -v -tu1 -w3 | awk '$1>180 && $2<70 && $3<70{n++} END{print n+0}'; }
for _ in $(seq 40); do
  sleep 1
  kill -0 "$P" 2>/dev/null || break
  if grep -aq 'State(Playing)' "$T/log" && n=$(red) && [ "$n" -gt 100 ]; then
    echo "영상이 나옴(화면 640칸 가운데 $n칸)"
    # 재생 중에 끄라는 신호를 받으면 스스로 끝나야 한다
    kill "$P"
    for _ in $(seq 20); do
      kill -0 "$P" 2>/dev/null || { P=; echo "신호를 받고 꺼짐"; exit 0; }
      sleep 0.5
    done
    echo "신호를 받고도 꺼지지 않음" >&2; kill -9 "$P"; exit 1
  fi
done
echo "영상이 나오지 않음" >&2; tail -30 "$T/log" >&2; exit 1
