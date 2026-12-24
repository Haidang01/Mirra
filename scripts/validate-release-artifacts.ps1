<#
.SYNOPSIS
    Validates immutable release candidate artifacts, SHA256SUMS, ZIP integrity, PE contract, and optional Authenticode signatures.
.EXAMPLE
    .\scripts\validate-release-artifacts.ps1 -DistDir dist -ExpectedVersion 0.0.1
    .\scripts\validate-release-artifacts.ps1 -DistDir dist -ExpectedVersion 0.0.1 -RequireInstaller -RequireSignature
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$DistDir,

    [Parameter(Mandatory = $true)]
    [string]$ExpectedVersion,

    [switch]$RequireInstaller,
    [switch]$RequireSignature
)

$ErrorActionPreference = "Stop"

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Push-Location $repoRoot

try {
    $resolvedDist = (Resolve-Path $DistDir).Path
    $ver = $ExpectedVersion.TrimStart("v")
    $tag = "v$ver"

    Write-Host "==> Validating Release Candidate Artifacts in $resolvedDist ($tag)" -ForegroundColor Cyan

    $standaloneExe = Join-Path $resolvedDist "mirra-$tag-windows-x64.exe"
    $portableZip   = Join-Path $resolvedDist "Mirra-$tag-windows-x64-portable.zip"
    $setupExe      = Join-Path $resolvedDist "Mirra-$tag-windows-x64-setup.exe"
    $shaFile       = Join-Path $resolvedDist "SHA256SUMS.txt"
    $manifestFile  = Join-Path $resolvedDist "artifact-manifest.json"
    $sbomFile      = Join-Path $resolvedDist "sbom.cdx.json"
    $notesFile     = Join-Path $resolvedDist "RELEASE_NOTES.md"

    foreach ($req in @($standaloneExe, $portableZip, $shaFile, $manifestFile, $sbomFile, $notesFile)) {
        if (-not (Test-Path $req)) {
            throw "Required release artifact missing: $req"
        }
    }
    if ($RequireInstaller -and -not (Test-Path $setupExe)) {
        throw "Required Windows Setup Installer missing: $setupExe"
    }

    # 1. Verify PE metadata & zero eager mfplat.dll import on standalone EXE
    & (Join-Path $PSScriptRoot "verify-build-env.ps1") -PeOnly -BinaryPath $standaloneExe -ForbidImports "mfplat.dll"
    if ($LASTEXITCODE -ne 0) {
        throw "Standalone PE validation failed."
    }

    $standaloneHash = (Get-FileHash $standaloneExe -Algorithm SHA256).Hash.ToLowerInvariant()

    # 2. Verify SHA256SUMS.txt matches every listed artifact byte-for-byte
    $shaLines = @(Get-Content $shaFile | Where-Object { $_.Trim() -ne "" })
    if ($shaLines.Count -lt 2) {
        throw "SHA256SUMS.txt has fewer than 2 entries."
    }
    $checkedNames = @()
    foreach ($line in $shaLines) {
        if ($line -notmatch '^([0-9a-fA-F]{64})\s{2}(.+)$') {
            throw "Malformed line in SHA256SUMS.txt: $line"
        }
        $expectedHash = $Matches[1].ToLowerInvariant()
        $fileName = $Matches[2].Trim()
        $filePath = Join-Path $resolvedDist $fileName
        if (-not (Test-Path $filePath)) {
            throw "Artifact listed in SHA256SUMS.txt does not exist: $fileName"
        }
        $actualHash = (Get-FileHash $filePath -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actualHash -ne $expectedHash) {
            throw "SHA-256 mismatch for ${fileName}: expected=$expectedHash actual=$actualHash"
        }
        $checkedNames += $fileName
        Write-Host "  [SHA256 OK] $fileName" -ForegroundColor Green
    }

    # 3. Inspect Portable ZIP entries (no traversal, required notices present, mirra.exe exact byte match)
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [System.IO.Compression.ZipFile]::OpenRead($portableZip)
    try {
        $entryNames = @()
        $tempExe = Join-Path ([System.IO.Path]::GetTempPath()) ("mirra-zip-check-" + [guid]::NewGuid().ToString("N") + ".exe")
        try {
            foreach ($entry in $zip.Entries) {
                if ($entry.FullName -match '\.\.' -or $entry.FullName.StartsWith("/") -or $entry.FullName.StartsWith("\")) {
                    throw "Unsafe path traversal entry detected in ZIP: $($entry.FullName)"
                }
                $entryNames += $entry.FullName
                if ($entry.FullName -eq "mirra.exe") {
                    [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $tempExe, $true)
                }
            }
            $requiredZipEntries = @("mirra.exe", "README.md", "LICENSE-MIT", "LICENSE-APACHE", "THIRD-PARTY-NOTICES.txt")
            foreach ($need in $requiredZipEntries) {
                if ($need -notin $entryNames) {
                    throw "Portable ZIP is missing required file: $need"
                }
            }
            $zipExeHash = (Get-FileHash $tempExe -Algorithm SHA256).Hash.ToLowerInvariant()
            if ($zipExeHash -ne $standaloneHash) {
                throw "Portable ZIP mirra.exe SHA-256 ($zipExeHash) differs from standalone EXE ($standaloneHash)!"
            }
            Write-Host "  [ZIP OK] All 5 required entries present & mirra.exe matches standalone SHA-256." -ForegroundColor Green
        } finally {
            if (Test-Path $tempExe) { Remove-Item $tempExe -Force -ErrorAction SilentlyContinue }
        }
    } finally {
        $zip.Dispose()
    }

    # 4. Verify artifact-manifest.json consistency
    $manifest = Get-Content $manifestFile -Raw | ConvertFrom-Json
    if ($manifest.schema -ne "mirra.release_candidate_manifest.v1") {
        throw "Unexpected manifest schema: $($manifest.schema)"
    }
    if ($manifest.version -ne $ver) {
        throw "Manifest version mismatch: expected=$ver actual=$($manifest.version)"
    }

    # 5. Optional Authenticode signature check (mandatory in production signed releases)
    if ($RequireSignature) {
        $exesToCheck = @($standaloneExe)
        if (Test-Path $setupExe) { $exesToCheck += $setupExe }
        foreach ($exe in $exesToCheck) {
            $sig = Get-AuthenticodeSignature -FilePath $exe
            if ($sig.Status -ne "Valid") {
                throw "Authenticode signature check FAILED for $(Split-Path -Leaf $exe): status=$($sig.Status) ($($sig.StatusMessage))"
            }
            Write-Host "  [SIGN OK] $(Split-Path -Leaf $exe) signed by $($sig.SignerCertificate.Subject)" -ForegroundColor Green
        }
    } else {
        Write-Host "  [INFO] Authenticode signature check skipped (unsigned local/rehearsal build; pass -RequireSignature for production G07)." -ForegroundColor Yellow
    }

    Write-Host "[OK] Release candidate artifact validation PASSED ($($checkedNames.Count) hashed artifacts)." -ForegroundColor Green
} finally {
    Pop-Location
}
