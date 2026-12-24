<#
.SYNOPSIS
    Puts the built app into dist\Mirra: a folder that runs by double-clicking mirra.exe.
.DESCRIPTION
    Copies what is already built, downloads nothing. Build first with
    cargo build --release -p mirra-cli --target x86_64-pc-windows-gnu
#>
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$built = Join-Path $root 'target\x86_64-pc-windows-gnu\release'
$out = Join-Path $root 'dist\Mirra'

New-Item -ItemType Directory -Force $out | Out-Null
$files = @(
    (Join-Path $built 'mirra.exe'),
    (Join-Path $built 'mirra_ffmpeg.dll'),
    (Join-Path $root 'LICENSE-MIT'),
    (Join-Path $root 'LICENSE-APACHE'),
    (Join-Path $root 'THIRD-PARTY-NOTICES.txt')
)
foreach ($file in $files) { Copy-Item $file $out -Force }
Copy-Item (Join-Path $root 'crates\mirra-input\src\bluetooth\LICENSE-IceScreenTouch') $out -Force
Copy-Item (Join-Path $root '.tools\ffmpeg-src\ffmpeg-7.1.6\COPYING.LGPLv2.1') (Join-Path $out 'FFmpeg-LICENSE-LGPL-2.1.txt') -Force
Get-ChildItem $out | Select-Object Name, Length
