#!/bin/bash
# HLS 의 조각도 인증서를 확인하고 받는지: hls-certs.sh open예제 [앞에 붙일 명령]
# 목록은 믿는 서버에 두고, 조각은 믿는 서버와 믿지 않는 서버에 하나씩 둔다. 시스템의 인증서 자리를 바꾸므로 컨테이너에서 돌린다.
# CA_FILE=/etc/pki/tls/certs/ca-bundle.crt 이면 데비안이 아닌 배포판처럼 그 자리에만 인증서를 둔다
set -euo pipefail
open=$1; shift; T=$(mktemp -d); trap 'kill $P 2>/dev/null; rm -rf "$T"' EXIT; P=
debian=/etc/ssl/certs/ca-certificates.crt; CA_FILE=${CA_FILE:-$debian}
cd "$T"
for n in good bad; do
  openssl req -x509 -newkey rsa:2048 -nodes -keyout $n-ca.key -out $n-ca.pem -days 2 -subj "/CN=$n" 2>/dev/null
  openssl req -newkey rsa:2048 -nodes -keyout $n.key -out $n.csr -subj /CN=localhost 2>/dev/null
  openssl x509 -req -in $n.csr -CA $n-ca.pem -CAkey $n-ca.key -CAcreateserial -days 2 -extfile <(echo subjectAltName=DNS:localhost) -out $n.pem 2>/dev/null
done
rm -f "$debian"; mkdir -p "$(dirname "$CA_FILE")"; cp good-ca.pem "$CA_FILE"
mkdir w; ffmpeg -v error -f lavfi -i testsrc=s=320x180:r=25:d=4 -c:v mpeg2video -f mpegts w/s.ts
for n in good:8443 bad:8444; do printf '#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:4\n#EXTINF:4,\nhttps://localhost:%s/s.ts\n#EXT-X-ENDLIST\n' ${n#*:} >w/${n%:*}.m3u8; done
cat >s.py <<'Y'
import http.server as h, ssl, threading
class H(h.SimpleHTTPRequestHandler):
    def log_message(s, *a): print(s.server.server_port, s.path, flush=True)
for port, n in ((8443, "good"), (8444, "bad")):
    s = h.ThreadingHTTPServer(("127.0.0.1", port), lambda *a: H(*a, directory="w")); c = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER); c.load_cert_chain(n + ".pem", n + ".key")
    s.socket = c.wrap_socket(s.socket, server_side=True, do_handshake_on_connect=False); threading.Thread(target=s.serve_forever).start()
Y
python3 s.py >>log 2>/dev/null & P=$!; sleep 1
try() { : >log; timeout 40 "$@" 2>&1 | tail -1; }
r=0
echo "믿는 서버의 조각: $(try "$@" "$open" https://localhost:8443/good.m3u8)"
grep -q '^8443 /s.ts' log || { echo "→ 받지 못했다"; r=1; }
echo "믿지 않는 서버의 조각: $(try "$@" "$open" https://localhost:8443/bad.m3u8)"
if grep -q '^8444 ' log; then echo "→ 믿지 않는 서버에서 받았다"; r=1; fi
[ $r = 0 ] && echo 통과
exit $r
