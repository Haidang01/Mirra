<#
.SYNOPSIS
    Builds Minimal LGPL FFmpeg n7.1.1 static libraries (libavcodec.a + libavutil.a) for Windows GNU CI.
.DESCRIPTION
    Deterministic, commit-pinned LGPL-2.1+ minimal build with ONLY the AAC/AAC-ELD decoder enabled:
    - Pinned commit: FFmpeg n7.1.1 (db69d06eeeab4f46da15030a80d539efb4503ca8)
    - Flags: --disable-everything --disable-gpl --disable-nonfree --enable-decoder=aac
             --disable-pthreads --enable-w32threads --enable-static --disable-shared --enable-small
    - Uses the already-provisioned MinGW gcc/ar/ranlib on PATH + MSYS2 bash/make on GitHub windows-2022.
    - Exports MIRRA_LIBAVCODEC_STATIC_DIR to GITHUB_ENV (and current process env).
#>
[CmdletBinding()]
param(
    [string]$OutDir = ""
)

$ErrorActionPreference = "Stop"

$pinnedTag = "n7.1.1"
$pinnedSha = "db69d06eeeab4f46da15030a80d539efb4503ca8"

if (-not $OutDir) {
    $base = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { [System.IO.Path]::GetTempPath() }
    $OutDir = Join-Path $base "mirra-libavcodec-static"
}

$avcodecLib = Join-Path $OutDir "lib\libavcodec.a"
$avutilLib  = Join-Path $OutDir "lib\libavutil.a"
$avcodecHdr = Join-Path $OutDir "include\libavcodec\avcodec.h"

if ((Test-Path -LiteralPath $avcodecLib) -and (Test-Path -LiteralPath $avutilLib) -and (Test-Path -LiteralPath $avcodecHdr)) {
    Write-Host "[OK] Minimal LGPL libavcodec static prefix already ready at $OutDir" -ForegroundColor Green
    $env:MIRRA_LIBAVCODEC_STATIC_DIR = $OutDir
    if ($env:GITHUB_ENV) {
        Add-Content -LiteralPath $env:GITHUB_ENV -Value "MIRRA_LIBAVCODEC_STATIC_DIR=$OutDir" -Encoding UTF8
    }
    return
}

$gccCmd = Get-Command "gcc.exe" -ErrorAction SilentlyContinue
if (-not $gccCmd) {
    throw "gcc.exe not found on PATH. Run install-ci-windows-tools.ps1 before building libavcodec."
}
$mingwBin = Split-Path -Parent $gccCmd.Source

$msysBash = @(
    "C:\msys64\usr\bin\bash.exe",
    "C:\tools\msys64\usr\bin\bash.exe"
) | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1

if (-not $msysBash) {
    $bashCmd = Get-Command "bash.exe" -ErrorAction SilentlyContinue
    if ($bashCmd) { $msysBash = $bashCmd.Source }
}
if (-not $msysBash) {
    throw "MSYS2 bash.exe not found on runner."
}

$workBase = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { [System.IO.Path]::GetTempPath() }
$srcDir = Join-Path $workBase ("ffmpeg-lgpl-" + [guid]::NewGuid().ToString("N").Substring(0, 8))

try {
    Write-Host "==> Cloning FFmpeg $pinnedTag (LGPL minimal AAC/AAC-ELD static build)..." -ForegroundColor Cyan
    & git clone --depth 1 --branch $pinnedTag https://github.com/FFmpeg/FFmpeg.git $srcDir
    if ($LASTEXITCODE -ne 0) {
        throw "git clone FFmpeg $pinnedTag failed (exit $LASTEXITCODE)."
    }

    $actualSha = (& git -C $srcDir rev-parse HEAD).Trim()
    if ($actualSha -ne $pinnedSha) {
        throw "FFmpeg $pinnedTag commit SHA mismatch: expected $pinnedSha, got $actualSha."
    }
    Write-Host "  [OK] Verified FFmpeg $pinnedTag commit SHA: $actualSha" -ForegroundColor Green

    $buildScriptPath = Join-Path $srcDir "mirra_build_minimal.sh"
    $bashScript = @'
#!/usr/bin/env bash
set -euo pipefail

MINGW_POSIX="$(cygpath -u "$MINGW_BIN_WIN")"
SRC_POSIX="$(cygpath -u "$SRC_DIR_WIN")"
export PATH="$MINGW_POSIX:/usr/bin:/c/ProgramData/chocolatey/bin:$PATH"

cd "$SRC_POSIX"

MAKE_BIN="make"
MAKE_EXTRA=()
if ! command -v make >/dev/null 2>&1; then
    if command -v mingw32-make >/dev/null 2>&1; then
        MAKE_BIN="mingw32-make"
        MAKE_EXTRA=("SHELL=/usr/bin/sh")
    else
        echo "ERROR: neither make nor mingw32-make found on PATH=$PATH" >&2
        exit 1
    fi
fi

echo "==> Compiler: $(which gcc) ($(gcc -dumpmachine))"
echo "==> Make    : $(which "$MAKE_BIN")"

./configure \
  --prefix=./out-static \
  --target-os=mingw32 \
  --arch=x86_64 \
  --cc=gcc \
  --disable-everything \
  --disable-programs \
  --disable-doc \
  --disable-network \
  --disable-autodetect \
  --disable-iconv \
  --disable-avdevice \
  --disable-avformat \
  --disable-swscale \
  --disable-swresample \
  --disable-avfilter \
  --disable-gpl \
  --disable-nonfree \
  --disable-pthreads \
  --enable-w32threads \
  --disable-x86asm \
  --disable-debug \
  --enable-small \
  --enable-decoder=aac \
  --enable-static \
  --disable-shared

JOBS="$(nproc 2>/dev/null || echo 4)"
"$MAKE_BIN" "${MAKE_EXTRA[@]}" -j"$JOBS"
"$MAKE_BIN" "${MAKE_EXTRA[@]}" install
'@
    [System.IO.File]::WriteAllText($buildScriptPath, $bashScript.Replace("`r`n", "`n"), [System.Text.UTF8Encoding]::new($false))

    $env:MINGW_BIN_WIN = $mingwBin
    $env:SRC_DIR_WIN = $srcDir
    try {
        & $msysBash -lc "bash '$(($buildScriptPath -replace '\\','/'))'"
        if ($LASTEXITCODE -ne 0) {
            throw "Minimal LGPL FFmpeg build failed (exit $LASTEXITCODE)."
        }
    } finally {
        Remove-Item Env:MINGW_BIN_WIN -ErrorAction SilentlyContinue
        Remove-Item Env:SRC_DIR_WIN -ErrorAction SilentlyContinue
    }

    $builtPrefix = Join-Path $srcDir "out-static"
    if (-not (Test-Path -LiteralPath (Join-Path $builtPrefix "lib\libavcodec.a")) -or
        -not (Test-Path -LiteralPath (Join-Path $builtPrefix "lib\libavutil.a"))) {
        throw "Expected libavcodec.a and libavutil.a not found in $builtPrefix\lib"
    }

    if (Test-Path -LiteralPath $OutDir) {
        Remove-Item -LiteralPath $OutDir -Recurse -Force
    }
    New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
    Copy-Item -Path (Join-Path $builtPrefix "*") -Destination $OutDir -Recurse -Force

    $codecBytes = (Get-Item -LiteralPath $avcodecLib).Length
    $utilBytes  = (Get-Item -LiteralPath $avutilLib).Length
    Write-Host ("  [OK] Built minimal LGPL static libs -> $OutDir (libavcodec.a=$codecBytes B, libavutil.a=$utilBytes B)") -ForegroundColor Green

    $env:MIRRA_LIBAVCODEC_STATIC_DIR = $OutDir
    if ($env:GITHUB_ENV) {
        Add-Content -LiteralPath $env:GITHUB_ENV -Value "MIRRA_LIBAVCODEC_STATIC_DIR=$OutDir" -Encoding UTF8
    }
} finally {
    if (Test-Path -LiteralPath $srcDir) {
        Remove-Item -LiteralPath $srcDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
