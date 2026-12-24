#!/usr/bin/env bash
# Links mirra_ffmpeg.dll from the libraries made by build-ffmpeg-libs.sh.
# Usage (MSYS2 shell):  scripts/build-ffmpeg-dll.sh [output-folder]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PREFIX="$ROOT/.tools/ffmpeg-out"
OUT="${1:-$ROOT/.tools/ffmpeg-dll}"
SRC="$ROOT/crates/mirra-video/c"
export PATH="${MINGW_BIN:-/c/msys64/ucrt64/bin}:/usr/bin:$PATH"

mkdir -p "$OUT"
gcc -O2 -Wall -Wextra -shared -static -static-libgcc -DMIRRA_ELD_SHIM_EXPORT \
  -I"$PREFIX/include" \
  "$SRC/mirra_eld_shim.c" "$SRC/mirra_hevc_shim.c" \
  -L"$PREFIX/lib" -lavcodec -lavutil -lbcrypt -lole32 -luser32 \
  -Wl,--exclude-all-symbols -Wl,--dynamicbase -Wl,--nxcompat -Wl,--high-entropy-va -s \
  -o "$OUT/mirra_ffmpeg.dll"

ls -la "$OUT/mirra_ffmpeg.dll"
objdump -p "$OUT/mirra_ffmpeg.dll" | grep -E "DLL Name|mirra_"
