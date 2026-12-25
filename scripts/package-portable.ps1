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
New-Item -ItemType Directory -Force (Join-Path $out 'licenses') | Out-Null
Copy-Item (Join-Path $root 'packaging\licenses\*') (Join-Path $out 'licenses') -Force
Get-ChildItem $out | Select-Object Name, Length
