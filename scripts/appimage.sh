#!/bin/bash
# AppImage 만들기(Ubuntu 22.04 에서. 먼저 scripts/libmpv.sh). 결과: target/release/bundle/appimage/*.AppImage
set -euo pipefail
cd "$(dirname "$0")/.."; R=$PWD
[ -f .libmpv/lib/libmpv.so.2 ] || { echo "먼저 scripts/libmpv.sh" >&2; exit 1; }
export LD_LIBRARY_PATH=$R/.libmpv/lib APPIMAGE_EXTRACT_AND_RUN=1
# FFmpeg 엔진은 libmpv 와 같은 라이브러리를 쓴다. .libmpv 를 만든 곳과 지금 폴더가 다를 수 있다(컨테이너)
O=$(sed -n 's/^prefix=//p' .libmpv/lib/pkgconfig/libavformat.pc); [ "$O" = "$R/.libmpv" ] || sed -i "s|$O|$R/.libmpv|g" .libmpv/lib/pkgconfig/*.pc
export PKG_CONFIG_PATH=$R/.libmpv/lib/pkgconfig
(cd app && ${TAURI:-cargo tauri} build --bundles appimage --features ffmpeg -- --locked)
cd target/release/bundle/appimage; A=$(echo *.AppDir); O=$(echo *.AppImage)
# 그래픽 가속(libva)은 그 PC 의 드라이버와 짝이라 시스템의 것을 먼저 쓴다. 없는 PC 를 위해 함께 넣은 것은 따로 둔다
mkdir -p "$A/usr/lib/fallback"; find "$A/usr/lib" -maxdepth 1 -name 'libva*.so*' -exec mv {} "$A/usr/lib/fallback/" \;
# GPL 라이브러리가 딸려 들어오지 않았는지
if find "$A" -name 'libx26[45]*' -o -name 'libpostproc*' -o -name 'libsmbclient*' -o -name 'librubberband*' | grep .; then echo "GPL 라이브러리가 들어 있음" >&2; exit 1; fi
rm "$O"; # Tauri 가 받아 둔 도구. CLI 에 따라 두는 곳이 다르다
T=$(find "$PWD" "$R/target/.tauri" "${XDG_CACHE_HOME:-$HOME/.cache}/tauri" -name 'linuxdeploy-plugin-appimage*.AppImage' 2>/dev/null | head -1 || true)
[ -n "$T" ] || { echo "linuxdeploy-plugin-appimage 를 찾지 못함" >&2; exit 1; }; chmod +x "$T"
ARCH=x86_64 OUTPUT=$O "$T" --appimage-extract-and-run --appdir "$A" >/dev/null 2>&1
ls -lh "$O"
