#!/usr/bin/env bash
# Builds the minimal LGPL FFmpeg static libraries that go into mirra_ffmpeg.dll:
# HEVC video (CPU + D3D11VA) and AAC/AAC-ELD audio decoders only.
# No GPL, no nonfree, no network, no external libraries.
#
# Run from an MSYS2 shell:  scripts/build-ffmpeg-libs.sh
# Needs (not downloaded by this script):
#   .tools/ffmpeg-src/ffmpeg-<version>/   source tarball from https://ffmpeg.org/releases/
#   .tools/nasm/nasm-<version>/nasm.exe   from https://www.nasm.us/
set -euo pipefail

FFMPEG_VERSION="${FFMPEG_VERSION:-7.1.6}"
NASM_VERSION="${NASM_VERSION:-3.02}"
JOBS="${JOBS:-6}"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SRC="$ROOT/.tools/ffmpeg-src/ffmpeg-$FFMPEG_VERSION"
BUILD="$ROOT/.tools/ffmpeg-build"
PREFIX="$ROOT/.tools/ffmpeg-out"
NASM_DIR="$ROOT/.tools/nasm/nasm-$NASM_VERSION"

[ -x "$SRC/configure" ] || { echo "Missing FFmpeg source: $SRC" >&2; exit 1; }
[ -f "$NASM_DIR/nasm.exe" ] || { echo "Missing NASM: $NASM_DIR" >&2; exit 1; }

# The MinGW bin folder has to come first: another folder's zlib1.dll or
# libwinpthread-1.dll makes ld.exe fail with "ld returned 116".
export PATH="${MINGW_BIN:-/c/msys64/ucrt64/bin}:$NASM_DIR:/usr/bin:$PATH"

mkdir -p "$BUILD"
# configure cannot use a Windows-style TMPDIR
export TMPDIR="$BUILD"
cd "$BUILD"

"$SRC/configure" \
  --prefix="$PREFIX" \
  --target-os=mingw32 \
  --arch=x86_64 \
  --cc=gcc \
  --x86asmexe=nasm \
  --disable-everything \
  --disable-autodetect \
  --disable-programs \
  --disable-doc \
  --disable-network \
  --disable-iconv \
  --disable-avdevice \
  --disable-avformat \
  --disable-avfilter \
  --disable-swscale \
  --disable-swresample \
  --disable-gpl \
  --disable-nonfree \
  --disable-debug \
  --disable-pthreads \
  --enable-w32threads \
  --enable-d3d11va \
  --enable-decoder=hevc \
  --enable-decoder=aac \
  --enable-hwaccel=hevc_d3d11va,hevc_d3d11va2 \
  --extra-cflags="-ffile-prefix-map=$(cygpath -m "$ROOT")/.tools/ffmpeg-src/=" \
  --enable-static \
  --disable-shared

grep -E '^#define (CONFIG_GPL|CONFIG_NONFREE|HAVE_X86ASM|HAVE_AVX2_EXTERNAL|CONFIG_D3D11VA|FFMPEG_LICENSE)' config.h
grep -E '^#define CONFIG_HEVC_(DECODER|D3D11VA2_HWACCEL)' config_components.h

# The compiler package used on GitHub calls its make mingw32-make
MAKE=(make)
command -v make >/dev/null || MAKE=(mingw32-make SHELL=/usr/bin/sh)
"${MAKE[@]}" -j"$JOBS"
"${MAKE[@]}" install
ls -la "$PREFIX/lib"
