#!/bin/bash
# 믿을 수 없는 인증서의 서버를 거절하는지: certs.sh open예제 [앞에 붙일 명령]
# 정상 서버는 없는 파일이라는 답(404)까지 가야 하고, 나머지는 인증서 때문에 끊어야 한다.
# 서버가 답하지 않은 것을 거절로 여기지 않는다
set -uo pipefail
open=$1; shift; T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
# 앞은 Windows(schannel), 뒤는 리눅스(GnuTLS). 폐기 목록을 못 받은 것(0x8009201x)은 넣지 않는다
refused='SNI or certificate check failed|failed \(0x(8009032[2578]|800b01(01|09|0a|0f))\)|certificate failed verification|owner does not match'
look() {
  local want=$2 got
  for rest in 2 10 30 60 0; do # 시험하는 사이트가 잠깐 답하지 않을 때가 있다
    rm -f "certs-$1.log"
    LETSPLAY_MPV_LOG="certs-$1.log" timeout 40 "${@:3}" "$open" "https://$1.badssl.com/x.mp4" >"$T/$1" 2>&1
    grep -E '\]\[(fatal|e|w)\]|ffmpeg' "certs-$1.log" >>"$T/$1"; rm -f "certs-$1.log"
    got=모름
    if grep -q 'HTTP error 404' "$T/$1"; then got=연결; elif grep -qiE "$refused" "$T/$1"; then got=거절; fi
    [ $got = 모름 ] || break
    sleep $rest
  done
  echo "$1: $got(바라는 것: $want)"; [ $got = "$want" ] || { tail -15 "$T/$1"; return 1; }
}
look sha256 연결 "$@" & P=$!
for h in expired self-signed untrusted-root wrong.host; do look $h 거절 "$@" & P="$P $!"; done
bad=0; for p in $P; do wait "$p" || bad=1; done
exit $bad
