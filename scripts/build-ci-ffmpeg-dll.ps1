<#
.SYNOPSIS
    Builds .tools\ffmpeg-dll\mirra_ffmpeg.dll (HEVC and AAC decoders, LGPL) on GitHub Actions.
.DESCRIPTION
    Downloads the FFmpeg source and NASM, checks their SHA-256, then runs the same two scripts
    as a local build. Run install-ci-windows-tools.ps1 first: it puts gcc on PATH.
#>
$ErrorActionPreference = "Stop"

if (-not $env:RUNNER_TEMP) { throw "This script requires GitHub Actions runner paths." }
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

$gcc = Get-Command "gcc.exe" -ErrorAction SilentlyContinue
if (-not $gcc) { throw "gcc.exe not found on PATH. Run install-ci-windows-tools.ps1 first." }

$bash = @("C:\msys64\usr\bin\bash.exe", "C:\tools\msys64\usr\bin\bash.exe") |
    Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
if (-not $bash) { throw "MSYS2 bash.exe not found on this runner." }

function Get-VerifiedAsset {
    param([string]$Url, [string]$Destination, [string]$Sha256)

    Write-Host "Downloading $Url"
    & curl.exe --fail --location --silent --show-error --retry 3 --connect-timeout 20 --max-time 300 --output $Destination $Url
    if ($LASTEXITCODE -ne 0) { throw "Download failed for $Url (exit $LASTEXITCODE)." }
    $actual = (Get-FileHash -LiteralPath $Destination -Algorithm SHA256).Hash
    if ($actual -ne $Sha256) { throw "SHA-256 mismatch for $Url (expected $Sha256, got $actual)." }
}

$sourceDir = Join-Path $repoRoot ".tools\ffmpeg-src"
$nasmDir = Join-Path $repoRoot ".tools\nasm"
New-Item -ItemType Directory -Force -Path $sourceDir, $nasmDir | Out-Null

$sourceArchive = Join-Path $env:RUNNER_TEMP "ffmpeg.tar.xz"
Get-VerifiedAsset `
    -Url "https://ffmpeg.org/releases/ffmpeg-7.1.6.tar.xz" `
    -Destination $sourceArchive `
    -Sha256 "d1406dea139dba8b99409d78222272fe25fe30cc5dad7e11c70874f45e4ed17f"
$nasmArchive = Join-Path $env:RUNNER_TEMP "nasm.zip"
Get-VerifiedAsset `
    -Url "https://www.nasm.us/pub/nasm/releasebuilds/3.02/win64/nasm-3.02-win64.zip" `
    -Destination $nasmArchive `
    -Sha256 "161d0bfaff53c2f9e9f3e69fd0672323ebabafd1268976a5cec11be92a19aee7"
Expand-Archive -LiteralPath $nasmArchive -DestinationPath $nasmDir -Force

$env:MIRRA_ROOT_WIN = $repoRoot
$env:MIRRA_SOURCE_WIN = $sourceArchive
$env:MIRRA_GCC_WIN = Split-Path -Parent $gcc.Source
$build = @(
    'set -euo pipefail'
    'export PATH="/usr/bin:$PATH" MINGW_BIN="$(cygpath -u "$MIRRA_GCC_WIN")"'
    '# Another make on the runner cannot read paths like /d/a, which configure writes.'
    'pacman -Sy --needed --noconfirm make'
    '[ "$(PATH="$MINGW_BIN:$PATH" command -v make)" = /usr/bin/make ]'
    'cd "$(cygpath -u "$MIRRA_ROOT_WIN")"'
    'tar -xJf "$(cygpath -u "$MIRRA_SOURCE_WIN")" -C .tools/ffmpeg-src'
    'bash scripts/build-ffmpeg-libs.sh'
    'bash scripts/build-ffmpeg-dll.sh'
) -join "`n"
$buildScript = Join-Path $env:RUNNER_TEMP "build-ffmpeg-dll.sh"
[System.IO.File]::WriteAllText($buildScript, "$build`n", [System.Text.UTF8Encoding]::new($false))
& $bash --noprofile --norc $buildScript.Replace('\', '/')
if ($LASTEXITCODE -ne 0) { throw "Building mirra_ffmpeg.dll failed (exit $LASTEXITCODE)." }

$dll = Join-Path $repoRoot ".tools\ffmpeg-dll\mirra_ffmpeg.dll"
if (-not (Test-Path -LiteralPath $dll -PathType Leaf)) { throw "Expected $dll after the build." }
Write-Host "[OK] Built $dll ($((Get-Item -LiteralPath $dll).Length) bytes)" -ForegroundColor Green
