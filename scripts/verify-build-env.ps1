<#
.SYNOPSIS
    Verifies pinned GNU build toolchain, lockfile integrity, and Windows PE metadata/imports.
.EXAMPLE
    .\scripts\verify-build-env.ps1
    .\scripts\verify-build-env.ps1 -BinaryPath target\release\mirra.exe -ForbidImports mfplat.dll
.EXAMPLE
    .\scripts\verify-build-env.ps1 -PeOnly -BinaryPath dist\Mirra\mirra.exe -ForbidImports mfplat.dll
#>
[CmdletBinding()]
param(
    [string]$ExpectedTarget = "x86_64-pc-windows-gnu",
    [string]$BinaryPath = "",
    [string[]]$ForbidImports = @(),
    [switch]$RequireIscc,
    [switch]$PeOnly
)

$ErrorActionPreference = "Stop"

function Invoke-ToolDiagnostic {
    param([string]$Tool, [string[]]$Arguments)

    Write-Host "  > $Tool $($Arguments -join ' ')"
    $lines = & $Tool @Arguments
    $code = $LASTEXITCODE
    $lines | ForEach-Object { Write-Host $_ }
    if ($code -ne 0) {
        throw "$Tool $($Arguments -join ' ') failed (exit $code)."
    }
    $lines
}

function Assert-BuildEnvironment {
    param([string]$RepoRoot, [string]$ExpectedTarget, [switch]$RequireIscc)

    $toolchainFile = Get-Content (Join-Path $repoRoot "rust-toolchain.toml") -Raw
    if ($toolchainFile -notmatch '(?m)^channel\s*=\s*"(\d+\.\d+\.\d+)-(x86_64-pc-windows-gnu)"\s*$') {
        throw "rust-toolchain.toml must pin an exact Windows x64 GNU host toolchain."
    }
    $expectedVersion = $Matches[1]
    $expectedHost = $Matches[2]
    $expectedToolchain = "$expectedVersion-$expectedHost"
    if ($ExpectedTarget -ne "x86_64-pc-windows-gnu") {
        throw "The validated production compilation target is x86_64-pc-windows-gnu (requested $ExpectedTarget)."
    }

    $linker = if ($env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER) { $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER } else { "gcc" }
    $windres = if ($env:MIRRA_WINDRES) { $env:MIRRA_WINDRES } else { "windres" }
    $requiredTools = @("rustup", "rustc", "cargo", $linker, $windres, "objdump")
    foreach ($tool in $requiredTools) {
        $cmd = Get-Command $tool -ErrorAction SilentlyContinue
        if (-not $cmd) {
            throw "Required build tool '$tool' not found in PATH. Install Rust GNU toolchain and MinGW binutils."
        }
        Write-Host ("  Tool {0,-10} : {1}" -f $tool, $cmd.Source)
    }

    Invoke-ToolDiagnostic rustup @("show") | Out-Null
    $active = Invoke-ToolDiagnostic rustup @("show", "active-toolchain") | Select-Object -First 1
    $components = @(Invoke-ToolDiagnostic rustup @("component", "list", "--installed"))
    $targets = @(Invoke-ToolDiagnostic rustup @("target", "list", "--installed"))
    $rustcInfo = (Invoke-ToolDiagnostic rustc @("-vV")) -join "`n"
    $cargoVersion = Invoke-ToolDiagnostic cargo @("--version") | Select-Object -First 1
    if (($active -split '\s+')[0] -ne $expectedToolchain) {
        throw "Active Rust toolchain '$active' differs from the repository pin '$expectedToolchain'. Check Rustup overrides."
    }
    $versionPattern = [regex]::Escape($expectedVersion)
    if ($rustcInfo -notmatch "(?m)^release: $versionPattern\s*$" -or
        $rustcInfo -notmatch "(?m)^host: $([regex]::Escape($expectedHost))\s*$" -or
        $cargoVersion -notmatch "^cargo $versionPattern(?:\s|$)") {
        throw "rustc and Cargo must both be from $expectedToolchain. Check the executable paths above."
    }
    if ($ExpectedTarget -notin $targets) {
        throw "Rust standard library for $ExpectedTarget is missing from $expectedToolchain."
    }
    foreach ($component in @("rustfmt", "clippy")) {
        if ("$component-$expectedHost" -notin $components) {
            throw "Rust component '$component' is missing from $expectedToolchain."
        }
    }
    Invoke-ToolDiagnostic cargo @("fmt", "--version") | Out-Null
    Invoke-ToolDiagnostic cargo @("clippy", "--version") | Out-Null

    $gccTarget = Invoke-ToolDiagnostic $linker @("-dumpmachine") | Select-Object -First 1
    if ($gccTarget -ne "x86_64-w64-mingw32") {
        throw "The configured GNU linker must be a Windows x64 MinGW GCC (reported '$gccTarget')."
    }
    Invoke-ToolDiagnostic $linker @("--version") | Out-Null
    Invoke-ToolDiagnostic $windres @("--version") | Out-Null
    Invoke-ToolDiagnostic objdump @("--version") | Out-Null

    if ($RequireIscc) {
        $isccCmd = Get-Command "iscc" -ErrorAction SilentlyContinue
        $isccPath = if ($isccCmd) { $isccCmd.Source } else {
            @(
                "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
                "C:\Program Files\Inno Setup 6\ISCC.exe",
                (Join-Path $PSScriptRoot "..\.tools\inno\ISCC.exe")
            ) | Where-Object { Test-Path $_ } | Select-Object -First 1
        }
        if (-not $isccPath) {
            throw "Inno Setup Compiler (ISCC.exe) is required for release packaging but was not found."
        }
        Write-Host "  ISCC    : $isccPath"
    }

    & cargo metadata --locked --format-version 1 --filter-platform $ExpectedTarget | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "Locked Cargo dependency resolution failed for $ExpectedTarget." }
    Write-Host "  [OK] Cargo.lock verified (--locked)" -ForegroundColor Green
}

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Push-Location $repoRoot

try {
    $checkName = if ($PeOnly) { "Verifying Mirra Artifact Contract" } else { "Verifying Mirra Build Environment Contract (GNU)" }
    Write-Host "==> $checkName" -ForegroundColor Cyan

    if ($env:ImageVersion) {
        Write-Host "  Runner ImageVersion : $($env:ImageVersion)"
    } else {
        Write-Host "  Runner ImageVersion : local-host"
    }

    if ($PeOnly) {
        if (-not $BinaryPath -or $RequireIscc) {
            throw "PeOnly requires BinaryPath and is incompatible with RequireIscc."
        }
    } else {
        Assert-BuildEnvironment -RepoRoot $repoRoot -ExpectedTarget $ExpectedTarget -RequireIscc:$RequireIscc
    }

    # Read the expected version for the PE metadata check.
    $cargoToml = Get-Content (Join-Path $repoRoot "Cargo.toml") -Raw
    if ($cargoToml -notmatch '(?m)^version\s*=\s*"(\d+)\.(\d+)\.(\d+)"') {
        throw "Failed to parse workspace SemVer from Cargo.toml"
    }
    $expectedVer = "$($Matches[1]).$($Matches[2]).$($Matches[3])"
    $expectedFileVer = "$expectedVer.0"
    Write-Host "  Workspace Version : $expectedVer (target=$ExpectedTarget)"

    if ($BinaryPath) {
        $resolvedBin = (Resolve-Path $BinaryPath).Path
        $item = Get-Item $resolvedBin
        if ($item.Length -le 0) {
            throw "Built binary is empty: $resolvedBin"
        }
        $vi = $item.VersionInfo
        Write-Host "==> Verifying PE Metadata & Direct Imports: $resolvedBin" -ForegroundColor Cyan
        Write-Host "  Size           : $($item.Length) bytes"
        Write-Host "  ProductName    : $($vi.ProductName)"
        Write-Host "  CompanyName    : $($vi.CompanyName)"
        Write-Host "  FileVersion    : $($vi.FileVersion)"
        Write-Host "  ProductVersion : $($vi.ProductVersion)"

        if ($vi.ProductName -ne "Mirra") {
            throw "PE ProductName mismatch: expected 'Mirra', got '$($vi.ProductName)' (windres resource missing?)"
        }
        if ($vi.CompanyName -ne "Mirra") {
            throw "PE CompanyName mismatch: expected 'Mirra', got '$($vi.CompanyName)'"
        }
        if ($vi.ProductVersion -ne $expectedVer) {
            throw "PE ProductVersion mismatch: expected '$expectedVer', got '$($vi.ProductVersion)'"
        }
        if ($vi.FileVersion -ne $expectedFileVer) {
            throw "PE FileVersion mismatch: expected '$expectedFileVer', got '$($vi.FileVersion)'"
        }

        $objOut = & objdump -p $resolvedBin
        if ($LASTEXITCODE -ne 0) {
            throw "objdump -p failed on $resolvedBin"
        }
        if (-not ($objOut -match 'file format pei-x86-64\s*$')) {
            throw "Expected an x64 Windows PE executable: $resolvedBin"
        }
        $dlls = @()
        foreach ($line in $objOut) {
            if ($line -match '^\s*DLL Name:\s*(.+)$') {
                $dlls += $Matches[1].Trim()
            }
        }
        $dlls = @($dlls | Sort-Object -Unique)
        if ($dlls.Count -eq 0) { throw "Could not read any PE direct imports: $resolvedBin" }
        Write-Host ("  Direct PE DLL Imports ({0}): {1}" -f $dlls.Count, ($dlls -join ", "))

        # Never unexpectedly ship runtime dependencies on MinGW libgcc/libstdc++ or MSVC runtime DLLs in GNU build
        $devRuntimeDlls = @("libgcc_s_seh-1.dll", "libstdc++-6.dll", "libwinpthread-1.dll", "vcruntime140.dll", "msvcp140.dll")
        foreach ($bad in $devRuntimeDlls) {
            if ($dlls | Where-Object { $_.ToLowerInvariant() -eq $bad }) {
                throw "Forbidden dev/runtime DLL found in PE direct imports: $bad"
            }
        }

        foreach ($forbid in $ForbidImports) {
            $f = $forbid.Trim().ToLowerInvariant()
            if ($f -and ($dlls | Where-Object { $_.ToLowerInvariant() -eq $f })) {
                throw "Forbidden DLL found in PE direct imports: $forbid"
            }
        }

        $sha = (Get-FileHash $resolvedBin -Algorithm SHA256).Hash.ToLowerInvariant()
        Write-Host "  SHA-256        : $sha"
        Write-Host "  [OK] PE metadata and import contract verified." -ForegroundColor Green
    }
} finally {
    Pop-Location
}
