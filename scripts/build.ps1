# Runs cargo, then deletes the build output it replaced, so that target\ stops growing.
#
#   .\scripts\build.ps1                       release build of mirra.exe
#   .\scripts\build.ps1 test --workspace      any cargo command
#   .\scripts\build.ps1 clean-old             only delete old output
#
# Kept: the two newest copies of each part of Mirra (one from build/test, one from check/clippy),
# and all third-party crates. If a profile is still over MIRRA_TARGET_MAX_GB (default 10), its
# build output is deleted completely and the next build starts from scratch.
# mirra.exe, its DLL and everything else outside build\ and incremental\ is never touched.

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$triple = 'x86_64-pc-windows-gnu'
$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }
$maxGB = if ($env:MIRRA_TARGET_MAX_GB) { [double]$env:MIRRA_TARGET_MAX_GB } else { 10 }
$keep = 2

function Get-FolderBytes([string]$path) {
    $sum = [long]0
    if (Test-Path -LiteralPath $path) {
        foreach ($f in ([IO.DirectoryInfo]$path).EnumerateFiles('*', 'AllDirectories')) { $sum += $f.Length }
    }
    $sum
}

# Cargo waits while these files are locked. Returns $null when a build is using the folder.
function Lock-Profile([string]$dir) {
    $locks = @()
    foreach ($name in '.cargo-lock', '.cargo-build-lock', '.cargo-artifact-lock') {
        $file = Join-Path $dir $name
        if (-not (Test-Path -LiteralPath $file)) { continue }
        try {
            $stream = [IO.File]::Open($file, 'Open', 'ReadWrite', 'ReadWrite, Delete')
            $locks += $stream
            $stream.Lock(0, [long]::MaxValue)
        } catch {
            $locks | ForEach-Object { $_.Dispose() }
            return $null
        }
    }
    , $locks
}

# The copies of our own crates that newer ones replaced.
function Get-OldOutput([string]$dir) {
    $build = Join-Path $dir 'build'
    if (Test-Path -LiteralPath $build) {
        Get-ChildItem -LiteralPath $build -Directory |
            Where-Object { $_.Name -match '^(mirra-|shairplay$)' } |
            ForEach-Object {
                Get-ChildItem -LiteralPath $_.FullName -Directory | ForEach-Object {
                    # "lib-mirra_core", "test-lib-mirra_core", ... tells what this copy was built for.
                    $kind = Get-ChildItem -LiteralPath (Join-Path $_.FullName 'fingerprint') -Filter '*.json' -ErrorAction SilentlyContinue |
                        Select-Object -First 1
                    if ($kind) {
                        [pscustomobject]@{ Path = $_.FullName; Kind = $_.Parent.Name + '/' + $kind.BaseName; Time = $kind.LastWriteTimeUtc }
                    }
                } | Group-Object Kind | ForEach-Object {
                    $_.Group | Sort-Object Time -Descending | Select-Object -Skip $keep
                }
            } | ForEach-Object { $_.Path }
    }
    $incremental = Join-Path $dir 'incremental'
    if (Test-Path -LiteralPath $incremental) {
        # A crate has one cache as a library and one as a test program, for each copy kept above.
        Get-ChildItem -LiteralPath $incremental -Directory |
            Group-Object { $_.Name -replace '-[0-9a-z]+$', '' } |
            ForEach-Object { $_.Group | Sort-Object LastWriteTimeUtc -Descending | Select-Object -Skip ($keep * 2) } |
            ForEach-Object { $_.FullName }
    }
}

function Remove-Output([string]$dir, [string[]]$paths) {
    $trash = Join-Path $dir '_old'
    New-Item -ItemType Directory -Force $trash | Out-Null
    foreach ($path in $paths) {
        # Moving first keeps a copy whole when one of its programs is still running.
        try { Move-Item -LiteralPath $path (Join-Path $trash ([guid]::NewGuid())) } catch { Write-Host "Still in use, kept: $path" }
    }
    Remove-Item -LiteralPath $trash -Recurse -Force -Confirm:$false
}

function Clear-OldOutput {
    foreach ($dir in "$targetDir\$triple\debug", "$targetDir\$triple\release", "$targetDir\debug", "$targetDir\release") {
        if (-not (Test-Path -LiteralPath $dir)) { continue }
        $locks = Lock-Profile $dir
        if ($null -eq $locks) { Write-Host "Another build is running, not cleaned: $dir"; continue }
        try {
            $before = Get-FolderBytes $dir
            $old = @(Get-OldOutput $dir)
            if ($old) { Remove-Output $dir $old }
            $after = Get-FolderBytes $dir
            if ($after -gt $maxGB * 1GB) {
                Remove-Output $dir @("$dir\build", "$dir\incremental" | Where-Object { Test-Path -LiteralPath $_ })
                $after = Get-FolderBytes $dir
            }
            Write-Host ('{0}: {1:N1} GB, freed {2:N1} GB' -f $dir, ($after / 1GB), (($before - $after) / 1GB))
        } finally {
            $locks | ForEach-Object { $_.Dispose() }
        }
    }
}

if ($args.Count -eq 1 -and $args[0] -eq 'clean-old') { Clear-OldOutput; exit 0 }

$cargoArgs = @(if ($args) { $args } else { 'build', '--release', '--locked', '-p', 'mirra-cli', '--target', $triple })
$ucrt = 'C:\msys64\ucrt64\bin'
if (Test-Path $ucrt) { $env:PATH = "$ucrt;$env:PATH" }
if (-not $env:RUSTUP_TOOLCHAIN) {
    # Without this, rustup downloads the pinned toolchain when it is missing.
    $pinned = [regex]::Match((Get-Content -Raw "$root\rust-toolchain.toml"), 'channel\s*=\s*"([^"]+)"').Groups[1].Value
    $installed = @(rustup toolchain list) -replace ' .*$', ''
    if ($installed -notcontains $pinned -and $installed -contains "stable-$triple") {
        $env:RUSTUP_TOOLCHAIN = "stable-$triple"
        Write-Host "Rust $pinned is not installed, using stable."
    }
}

# A build uses every core. Below normal, which cargo and rustc take over from this process, typing
# and the mouse go first. Put back afterwards, because this can be the user's own shell.
$self = Get-Process -Id $PID
$priority = $self.PriorityClass
if ($priority -eq 'Normal') { $self.PriorityClass = 'BelowNormal' }
Push-Location $root
$ErrorActionPreference = 'Continue'
try { & cargo @cargoArgs; $code = $LASTEXITCODE } finally { Pop-Location; $self.PriorityClass = $priority }
$ErrorActionPreference = 'Stop'
# After a failed build the older copies may still be needed.
if ($code -eq 0) { Clear-OldOutput }
exit $code
