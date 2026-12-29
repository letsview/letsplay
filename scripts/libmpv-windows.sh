#!/bin/bash
# Windows 에 함께 넣을 libmpv 와 FFmpeg 을 LGPL 로 빌드해 .libmpv-windows 에 둔다. 버전은 libmpv.sh(AppImage)와 같다.
#   docker compose run --rm libmpv-windows
set -euo pipefail
cd "$(dirname "$0")/.."; P=$PWD/.libmpv-windows; B=$P/build; T=x86_64-w64-mingw32; mkdir -p "$B"
# 이름 주소 태그 커밋 — 태그가 옮겨지면 멈춘다
get() {
  [ -d "$B/$1" ] || git -c advice.detachedHead=false clone -q --depth 1 --branch "$3" "$2" "$B/$1"
  [ "$(git -C "$B/$1" rev-parse HEAD)" = "$4" ] || { echo "$1 $3 의 커밋이 다름" >&2; exit 1; }
}
# FFmpeg·libplacebo·mpv 는 리눅스 것과 같은 줄을 쓴다
eval "$(grep -E '^get (nv|ffmpeg|placebo|mpv) ' scripts/libmpv.sh | sed 's/ &$//; s/$/ \&/')"
get zlib https://github.com/madler/zlib v1.3.1 51b7f2abdade71cd9bb0e7a373ef2610ec6f9daf &
get iconv https://github.com/win-iconv/win-iconv v0.0.9 c09094ec5d070c2248ce09f4cbfccde0b56c71f7 &
get dav1d https://github.com/videolan/dav1d 1.5.1 42b2b24fb8819f1ed3643aa9cf2a62f03868e3aa &
get freetype https://github.com/freetype/freetype VER-2-13-3 42608f77f20749dd6ddc9e0536788eaad70ea4b5 &
get fribidi https://github.com/fribidi/fribidi v1.0.16 68162babff4f39c4e2dc164a5e825af93bda9983 &
get harfbuzz https://github.com/harfbuzz/harfbuzz 11.5.1 7497c4147469fd4102a7229222586ad5c743c5a1 &
get ass https://github.com/libass/libass 0.17.4 bbb3c7f1570a4a021e52683f3fbdf74fe492ae84 &
all() { while [ -n "$(jobs -rp)" ]; do wait -n; done; }
for _ in $(jobs -p); do wait -n; done
git -C "$B/placebo" submodule -q update --init --depth 1

export PKG_CONFIG_LIBDIR=$P/lib/pkgconfig PKG_CONFIG_PATH=
cat > "$B/cross.ini" <<T
[binaries]
c = '$T-gcc'
cpp = '$T-g++'
ar = '$T-ar'
strip = '$T-strip'
windres = '$T-windres'
dlltool = '$T-dlltool'
pkg-config = 'pkg-config'
nasm = 'nasm'
[built-in options]
c_args = ['-I$P/include', '-D_WIN32_WINNT=0x0A00']
cpp_args = ['-I$P/include', '-D_WIN32_WINNT=0x0A00']
c_link_args = ['-L$P/lib', '-static-libgcc']
cpp_link_args = ['-L$P/lib', '-static-libgcc', '-static-libstdc++']
[host_machine]
system = 'windows'
cpu_family = 'x86_64'
cpu = 'x86_64'
endian = 'little'
T
mes() { local d=$1; shift; meson setup "$B/$d/build" "$B/$d" --wipe --cross-file "$B/cross.ini" --prefix="$P" --libdir=lib --buildtype=release "$@" >"$B/$d.log" 2>&1 && ninja -C "$B/$d/build" install >>"$B/$d.log" 2>&1 || { tail -40 "$B/$d.log"; echo "$d 빌드 실패" >&2; exit 1; }; }
S=--default-library=static
make -s -C "$B/nv" PREFIX="$P" install
make -s -C "$B/zlib" -f win32/Makefile.gcc PREFIX=$T- BINARY_PATH="$P/bin" INCLUDE_PATH="$P/include" LIBRARY_PATH="$P/lib" libz.a install >/dev/null
(cd "$B/iconv" && $T-gcc -O2 -c win_iconv.c -o win_iconv.o && $T-ar rcs "$P/lib/libiconv.a" win_iconv.o && cp iconv.h "$P/include/")
mes dav1d $S -Denable_tools=false -Denable_tests=false &
mes fribidi $S -Ddocs=false -Dbin=false -Dtests=false &
mes freetype $S -Dbrotli=disabled -Dbzip2=disabled -Dpng=disabled -Dharfbuzz=disabled -Dzlib=disabled &
mes placebo $S -Dvulkan=disabled -Dd3d11=disabled -Dopengl=enabled -Dshaderc=disabled -Dglslang=disabled -Dlcms=disabled -Ddovi=disabled -Dlibdovi=disabled -Dunwind=disabled -Ddemos=false -Dtests=false &
for _ in 1 2 3 4; do wait -n; done
# TLS 는 Windows 의 것(schannel)이라 인증서도 Windows 의 목록으로 확인한다
{ [ -f "$B/ffmpeg.done" ] || (cd "$B/ffmpeg" && { [ ! -f ffbuild/config.mak ] || make -s distclean; } && ./configure --prefix="$P" --enable-cross-compile --target-os=mingw32 --arch=x86_64 --cross-prefix=$T- --pkg-config=pkg-config \
  --enable-shared --disable-static --disable-programs --disable-doc --disable-autodetect --disable-encoders --disable-muxers --disable-devices --disable-debug \
  --enable-schannel --enable-libdav1d --enable-d3d11va --enable-dxva2 --enable-ffnvcodec --enable-nvdec --enable-cuvid --enable-zlib --enable-iconv --enable-w32threads --disable-pthreads \
  --extra-cflags="-I$P/include" --extra-ldflags="-L$P/lib -static-libgcc" --extra-libs=-liconv >"$B/ffmpeg.log" 2>&1 && make -s -j"$(nproc)" >>"$B/ffmpeg.log" 2>&1 && make -s install >>"$B/ffmpeg.log" 2>&1 && touch "$B/ffmpeg.done"); } || { tail -30 "$B/ffmpeg.log"; exit 1; } &
(mes harfbuzz $S -Dfreetype=disabled -Dglib=disabled -Dgobject=disabled -Dcairo=disabled -Dicu=disabled -Dtests=disabled -Ddocs=disabled -Dutilities=disabled && mes ass $S -Dfontconfig=disabled -Ddirectwrite=enabled -Dasm=enabled -Dtest=disabled -Dcompare=disabled -Dprofile=disabled) &
for _ in 1 2; do wait -n; done
mes mpv -Dgpl=false -Dlibmpv=true -Dcplayer=false -Dbuild-date=false -Dlua=disabled -Djavascript=disabled -Dmanpage-build=disabled -Dgl=enabled -Dgl-win32=enabled -Dwasapi=enabled -Diconv=enabled -Dd3d-hwaccel=enabled -Dd3d11=disabled -Dvulkan=disabled \
  "-Dc_link_args=['-L$P/lib', '-static-libgcc', '-Wl,-Bstatic', '-lstdc++', '-Wl,-Bdynamic']" # libplacebo 는 C++ 도 쓴다

# 앱과 함께 넣을 것만 app 에 모은다: libmpv 와 그것이 부르는 우리 DLL 들
rm -rf "$P/app"; mkdir -p "$P/app" "$P/doc"; cp "$P/bin/libmpv-2.dll" "$P/app/"
for _ in 1 2 3; do
  for n in $($T-objdump -p "$P"/app/*.dll | sed -n 's/.*DLL Name: //p' | sort -u); do
    [ -f "$P/app/$n" ] && continue
    for d in "$P/bin" /usr/$T/lib /usr/lib/gcc/$T/*-posix; do [ -f "$d/$n" ] && cp "$d/$n" "$P/app/" && break; done || true
  done
done
$T-strip --strip-unneeded "$P"/app/*.dll
c() { cp "$B/$1/$2" "$P/doc/$1-$(basename "$2")"; }
c mpv LICENSE.LGPL; c mpv Copyright; c ffmpeg LICENSE.md; c ffmpeg COPYING.LGPLv2.1; c placebo LICENSE; c ass COPYING; c fribidi COPYING; c harfbuzz COPYING; c freetype docs/FTL.TXT; c dav1d COPYING; c zlib LICENSE
{
  echo "LetsPlay 의 Windows 판에 든 libmpv·FFmpeg·libplacebo·FriBidi 는 LGPL-2.1+ 로 빌드했다. 고치지 않은 소스:"
  for d in mpv ffmpeg placebo ass fribidi harfbuzz freetype dav1d zlib iconv; do echo "  $(git -C "$B/$d" remote get-url origin) $(git -C "$B/$d" rev-parse HEAD)"; done
  echo "빌드 방법: https://github.com/letsview/letsplay/blob/master/scripts/libmpv-windows.sh"
} > "$P/doc/README.txt"
ls -lh "$P/app"
