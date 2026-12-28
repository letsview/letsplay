#!/bin/bash
# 함께 넣을 libmpv 와 FFmpeg 을 LGPL 로 빌드해 .libmpv 에 둔다(AppImage 용. Ubuntu 22.04 에서).
# 배포판의 libmpv 는 GPL 이라 앱에 넣으면 전체를 GPL 조건으로 배포해야 한다.
#   sudo apt install $(scripts/libmpv.sh --deps) && pip install meson ninja && scripts/libmpv.sh
set -euo pipefail
DEPS="build-essential git pkg-config nasm python3-pip python3-jinja2 libass-dev libdav1d-dev libgnutls28-dev libva-dev libdrm-dev hwdata libegl-dev libgl-dev libgbm-dev libpulse-dev libasound2-dev zlib1g-dev libbz2-dev liblzma-dev"
if [ "${1:-}" = --deps ]; then echo "$DEPS"; exit; fi
cd "$(dirname "$0")/.."; P=$PWD/.libmpv; B=$P/build; mkdir -p "$B"
# 이름 주소 태그 커밋 — 태그가 옮겨지면 멈춘다
get() {
  [ -d "$B/$1" ] || git -c advice.detachedHead=false clone -q --depth 1 --branch "$3" --recurse-submodules --shallow-submodules "$2" "$B/$1"
  [ "$(git -C "$B/$1" rev-parse HEAD)" = "$4" ] || { echo "$1 $3 의 커밋이 다름" >&2; exit 1; }
}
get nv https://github.com/FFmpeg/nv-codec-headers n13.0.19.0 e844e5b26f46bb77479f063029595293aa8f812d &
get ffmpeg https://github.com/FFmpeg/FFmpeg n8.0.4 254f19d922331abe208bd4f0b7df0fb0d493fd4a &
get placebo https://github.com/haasn/libplacebo v7.360.1 cee9b076f2c63104ccfd497fa79c39a867293ec4 &
get mpv https://github.com/mpv-player/mpv v0.41.0 41f6a645068483470267271e1d09966ca3b9f413 &
get display https://gitlab.freedesktop.org/emersion/libdisplay-info 0.2.0 66b802d05b374cd8f388dc6ad1e7ae4f08cb3300 &
for _ in 1 2 3 4 5; do wait -n; done
export PKG_CONFIG_PATH=$P/lib/pkgconfig LD_LIBRARY_PATH=$P/lib
make -s -C "$B/nv" PREFIX="$P" install
# --enable-gpl·--enable-nonfree 를 쓰지 않는다. 재생만 하므로 인코더·먹서는 뺀다
(cd "$B/ffmpeg" && ./configure --prefix="$P" --libdir="$P/lib" --enable-shared --disable-static --disable-programs --disable-doc \
  --disable-autodetect --disable-encoders --disable-muxers --disable-devices --disable-debug \
  --enable-gnutls --enable-libdav1d --enable-vaapi --enable-libdrm --enable-ffnvcodec --enable-nvdec --enable-cuvid \
  --enable-zlib --enable-bzlib --enable-lzma --enable-iconv >/dev/null && make -s -j"$(nproc)" && make -s install) &
(cd "$B/placebo" && meson setup build --prefix="$P" --libdir=lib --buildtype=release -Dvulkan=disabled -Dopengl=enabled -Dshaderc=disabled -Dglslang=disabled -Dlcms=disabled -Ddovi=disabled -Dlibdovi=disabled -Dunwind=disabled -Ddemos=false -Dtests=false >/dev/null && ninja -C build install >/dev/null) &
(cd "$B/display" && meson setup build --prefix="$P" --libdir=lib --buildtype=release >/dev/null && ninja -C build install >/dev/null) & # mpv 의 vaapi 에 필요
wait -n; wait -n; wait -n
(cd "$B/mpv" && meson setup build --prefix="$P" --libdir=lib --buildtype=release -Dgpl=false -Dlibmpv=true -Dcplayer=false -Dbuild-date=false \
  -Dlua=disabled -Djavascript=disabled -Dmanpage-build=disabled -Dvaapi=enabled -Degl=enabled -Dgl=enabled -Dpulse=enabled -Dalsa=enabled && ninja -C build install >/dev/null)
mkdir -p "$P/doc"; cp "$B/mpv/LICENSE.LGPL" "$P/doc/mpv-LICENSE.LGPL"; cp "$B/mpv/Copyright" "$P/doc/mpv-Copyright"; cp "$B/ffmpeg/LICENSE.md" "$P/doc/ffmpeg-LICENSE.md"; cp "$B/ffmpeg/COPYING.LGPLv2.1" "$P/doc/"; cp "$B/placebo/LICENSE" "$P/doc/libplacebo-LICENSE"; cp "$B/display/LICENSE" "$P/doc/libdisplay-info-LICENSE"
cat > "$P/doc/README" <<T
LetsPlay 의 AppImage 에 든 libmpv·FFmpeg·libplacebo 는 LGPL-2.1+ 로 빌드했다. 고치지 않은 소스:
$(for d in mpv ffmpeg placebo; do echo "  $(git -C "$B/$d" remote get-url origin) $(git -C "$B/$d" rev-parse HEAD)"; done)
빌드 방법: https://github.com/letsview/letsplay/blob/master/scripts/libmpv.sh
T
ls -lh "$P"/lib/lib{mpv,avcodec,avformat,placebo}.so
