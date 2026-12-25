<#
.SYNOPSIS
    Deterministic Windows x64 Build, Compliance, Staging & Artifact Packaging script for Mirra.
.DESCRIPTION
    Production Readiness Blueprint contract:
    - Does NOT kill running processes (no wildcard Stop-Process).
    - Uses a fresh unique staging directory per run (no stale stage contamination).
    - Resolves exact built binary path from Cargo JSON output (never falls back to stale binaries).
    - Runs portable locked unit & media harness tests before packaging.
    - Generates CycloneDX SBOM, THIRD-PARTY-NOTICES.txt, artifact-manifest.json, SHA256SUMS.txt, and RELEASE_NOTES.md.
    - Enforces PE metadata + zero eager mfplat.dll import + ZIP/SHA validation via validate-release-artifacts.ps1.
    - Never pushes tags or mutates git history by default (manual CI release workflow handles gated publishing).
.EXAMPLE
    .\scripts\release.ps1 -Target x86_64-pc-windows-gnu -PackageOnly
    .\scripts\release.ps1 -Target x86_64-pc-windows-gnu -PackageOnly -RequireInstaller -RequireComplianceGate
#>
[CmdletBinding()]
param(
    [string]$Target = "x86_64-pc-windows-gnu",
    [string]$OutDir = "",
    [string]$CargoFeatures = "",
    [switch]$PackageOnly,
    [switch]$RequireInstaller,
    [switch]$RequireComplianceGate,
    [switch]$RequireSignature,
    [switch]$SkipBuild,
    # Build with the active Rust version when the pinned one is not installed. The manifest records it.
    [switch]$SkipEnvironmentCheck
)

$ErrorActionPreference = "Stop"

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Push-Location $repoRoot

$runId = [guid]::NewGuid().ToString("N").Substring(0, 10)
$distDir = if ($OutDir) { $OutDir } else { Join-Path $repoRoot "dist" }
$stageDir = Join-Path $distDir "stage-$runId"

try {
    $cargoTomlPath = Join-Path $repoRoot "Cargo.toml"
    $cargoToml = [System.IO.File]::ReadAllText($cargoTomlPath, [System.Text.UTF8Encoding]::new($false))
    if ($cargoToml -notmatch '(?m)^version\s*=\s*"(\d+)\.(\d+)\.(\d+)"') {
        throw "Could not parse workspace SemVer from Cargo.toml"
    }
    $ver = "$($Matches[1]).$($Matches[2]).$($Matches[3])"
    $tag = "v$ver"

    $sourceSha = "unknown"
    try {
        $shaOut = & git rev-parse HEAD 2>$null
        if ($LASTEXITCODE -eq 0 -and $shaOut) { $sourceSha = $shaOut.Trim() }
    } catch {}

    Write-Host "==> Mirra Deterministic Candidate Packaging: $tag (sha=$sourceSha, target=$Target)" -ForegroundColor Cyan

    # 1. Verify build environment & lockfile
    if (-not $SkipEnvironmentCheck) {
        & (Join-Path $PSScriptRoot "verify-build-env.ps1") -ExpectedTarget $Target -RequireIscc:$RequireInstaller
        if ($LASTEXITCODE -ne 0) { throw "Build environment verification failed." }
    }

    # 2. Generate SBOM, THIRD-PARTY-NOTICES, and evaluate T03 compliance gate
    $complianceDir = Join-Path $distDir "compliance-$runId"
    & (Join-Path $PSScriptRoot "generate-sbom-and-compliance.ps1") `
        -Target $Target `
        -OutDir $complianceDir `
        -EnforceReleaseGate:$RequireComplianceGate
    if ($LASTEXITCODE -ne 0) { throw "Compliance / SBOM gate failed." }

    New-Item -ItemType Directory -Force -Path $stageDir | Out-Null
    $icoExport = Join-Path $stageDir "mirra.ico"
    $targetArgs = if ($Target) { @("--target", $Target) } else { @() }

    # 3. Run portable unit + integration tests (never skipped on candidate packaging)
    Write-Host "==> Running locked portable workspace unit & media harness tests..." -ForegroundColor Cyan
    & cargo test --locked --workspace --lib @targetArgs
    if ($LASTEXITCODE -ne 0) { throw "Portable workspace unit tests failed (exit $LASTEXITCODE)" }

    & cargo test --locked --bin mirra @targetArgs
    if ($LASTEXITCODE -ne 0) { throw "CLI tests failed (exit $LASTEXITCODE)" }

    & cargo test --locked -p mirra-video --test native_media @targetArgs
    if ($LASTEXITCODE -ne 0) { throw "Portable media harness tests failed (exit $LASTEXITCODE)" }

    $featureArgs = if ($CargoFeatures) { @("--features", $CargoFeatures) } else { @() }
    if ($CargoFeatures) {
        Write-Host "==> Running feature-enabled audio unit tests (--features $CargoFeatures)..." -ForegroundColor Cyan
        & cargo test --locked -p mirra-video --lib @featureArgs @targetArgs
        if ($LASTEXITCODE -ne 0) { throw "Feature-enabled mirra-video tests failed (exit $LASTEXITCODE)" }
    }

    # 4. Build optimized release binary & discover exact executable path from Cargo JSON output
    $env:MIRRA_EXPORT_ICO_PATH = $icoExport
    # Keep this PC's folder and user names out of the published program.
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
    $env:CARGO_ENCODED_RUSTFLAGS = @(
        "--remap-path-prefix=$env:USERPROFILE=home"
        "--remap-path-prefix=$cargoHome=cargo"
        "--remap-path-prefix=$repoRoot=mirra"
    ) -join [char]0x1f
    $exeSrc = ""
    if (-not $SkipBuild) {
        Write-Host "==> Building locked release binary (mirra.exe$(if ($CargoFeatures) { " --features $CargoFeatures" }))..." -ForegroundColor Cyan
        $cargoJson = & cargo build --locked --release -p mirra-cli --bin mirra --message-format=json @featureArgs @targetArgs
        if ($LASTEXITCODE -ne 0) { throw "Cargo release build failed (exit $LASTEXITCODE)" }

        foreach ($line in $cargoJson) {
            if ($line -and $line.StartsWith("{")) {
                $msg = $line | ConvertFrom-Json
                if ($msg.reason -eq "compiler-artifact" -and $msg.target.name -eq "mirra" -and $msg.executable) {
                    $exeSrc = $msg.executable
                }
            }
        }
    } else {
        $metadata = & cargo metadata --locked --no-deps --format-version 1
        if ($LASTEXITCODE -ne 0) { throw "Could not resolve Cargo's target directory (exit $LASTEXITCODE)." }
        $targetDir = ($metadata | ConvertFrom-Json).target_directory
        $exeSrc = Join-Path $targetDir "$Target\release\mirra.exe"
    }

    if (-not $exeSrc -or -not (Test-Path $exeSrc)) {
        throw "Could not resolve freshly built mirra.exe from Cargo output (resolved='$exeSrc')."
    }
    Write-Host "  [OK] Resolved exact built binary: $exeSrc" -ForegroundColor Green

    # Verify PE metadata & zero eager mfplat.dll import BEFORE staging
    & (Join-Path $PSScriptRoot "verify-build-env.ps1") -PeOnly -BinaryPath $exeSrc -ForbidImports "mfplat.dll"
    if ($LASTEXITCODE -ne 0) { throw "Built PE validation failed." }

    # Decoder for sound and HEVC, made by build-ffmpeg-libs.sh and build-ffmpeg-dll.sh
    $ffmpegDll = Join-Path $repoRoot ".tools\ffmpeg-dll\mirra_ffmpeg.dll"
    $hasDll = Test-Path $ffmpegDll
    if (-not $hasDll -and $CargoFeatures -notmatch "libavcodec-static") {
        throw "Missing $ffmpegDll. Without it the app has no sound."
    }
    foreach ($file in @($exeSrc) + @($ffmpegDll | Where-Object { $hasDll })) {
        $text = [System.Text.Encoding]::GetEncoding(28591).GetString([System.IO.File]::ReadAllBytes($file))
        foreach ($private in @($env:USERPROFILE, $env:USERPROFILE.Replace("\", "/"))) {
            if ($text.IndexOf($private, [System.StringComparison]::OrdinalIgnoreCase) -ge 0) {
                throw "$file contains the path of this user's folder. Build it again without local paths."
            }
        }
    }

    # 5. Stage immutable files into unique staging folder
    Write-Host "==> Staging immutable candidate payload..." -ForegroundColor Cyan
    $stagePayloadDir = Join-Path $stageDir "payload"
    New-Item -ItemType Directory -Force -Path $stagePayloadDir | Out-Null

    Copy-Item $exeSrc (Join-Path $stagePayloadDir "mirra.exe") -Force
    Copy-Item (Join-Path $repoRoot "README.md") (Join-Path $stagePayloadDir "README.md") -Force
    Copy-Item (Join-Path $repoRoot "LICENSE-MIT") (Join-Path $stagePayloadDir "LICENSE-MIT") -Force
    Copy-Item (Join-Path $repoRoot "LICENSE-APACHE") (Join-Path $stagePayloadDir "LICENSE-APACHE") -Force
    Copy-Item (Join-Path $complianceDir "THIRD-PARTY-NOTICES.txt") (Join-Path $stagePayloadDir "THIRD-PARTY-NOTICES.txt") -Force

    Copy-Item (Join-Path $repoRoot "packaging\licenses") (Join-Path $stagePayloadDir "licenses") -Recurse -Force
    if ($hasDll) { Copy-Item $ffmpegDll $stagePayloadDir -Force }

    $portableZipName   = "Mirra-$tag-windows-x64-portable.zip"
    $setupExeName      = "Mirra-$tag-windows-x64-setup.exe"

    $portableZipPath   = Join-Path $distDir $portableZipName
    $setupExePath      = Join-Path $distDir $setupExeName

    if (Test-Path $portableZipPath) { Remove-Item $portableZipPath -Force }
    Compress-Archive -Path (Join-Path $stagePayloadDir "*") -DestinationPath $portableZipPath -CompressionLevel Optimal -Force

    # 6. Build Windows per-user Setup Installer via Inno Setup
    $isccCmd = Get-Command "iscc" -ErrorAction SilentlyContinue
    $isccPath = if ($isccCmd) { $isccCmd.Source } else {
        @(
            "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
            "C:\Program Files\Inno Setup 6\ISCC.exe",
            (Join-Path $repoRoot ".tools\inno\ISCC.exe")
        ) | Where-Object { Test-Path $_ } | Select-Object -First 1
    }

    $hasInstaller = $false
    if ($isccPath) {
        Write-Host "==> Building Windows per-user Setup Installer via Inno Setup ($isccPath)..." -ForegroundColor Cyan
        $issPath = Join-Path $repoRoot "packaging\windows\mirra.iss"
        $isccArgs = @(
            "/DAppVersion=$ver",
            "/DSourceDir=$stagePayloadDir",
            "/DOutputDir=$distDir",
            "/DOutputBaseFilename=Mirra-$tag-windows-x64-setup"
        )
        if (Test-Path $icoExport) {
            $isccArgs += "/DIconFile=$icoExport"
        }
        $isccArgs += $issPath
        & $isccPath @isccArgs
        if ($LASTEXITCODE -ne 0) {
            throw "Inno Setup compiler failed with exit code $LASTEXITCODE"
        }
        $hasInstaller = Test-Path $setupExePath
        if (-not $hasInstaller) {
            throw "ISCC exited 0 but expected setup installer not found at $setupExePath"
        }
    } elseif ($RequireInstaller) {
        throw "ISCC.exe is required (-RequireInstaller) but was not found."
    } else {
        Write-Host "[INFO] Inno Setup (ISCC.exe) not found locally; skipping Setup Installer (use -RequireInstaller in release CI)." -ForegroundColor Yellow
    }

    # 7. Copy SBOM & compliance report into distDir and generate SHA256SUMS.txt
    $sbomDistPath = Join-Path $distDir "sbom.cdx.json"
    Copy-Item (Join-Path $complianceDir "sbom.cdx.json") $sbomDistPath -Force
    Copy-Item (Join-Path $complianceDir "compliance-report.json") (Join-Path $distDir "compliance-report.json") -Force

    $artifacts = @($portableZipPath)
    if ($hasInstaller) { $artifacts += $setupExePath }

    $shaLines = New-Object System.Collections.Generic.List[string]
    $manifestArtifacts = New-Object System.Collections.Generic.List[object]
    foreach ($art in $artifacts) {
        $hash = (Get-FileHash $art -Algorithm SHA256).Hash.ToLowerInvariant()
        $name = Split-Path -Leaf $art
        $size = (Get-Item $art).Length
        $role = if ($art -eq $portableZipPath) { "portable" }
                else { "installer" }
        $shaLines.Add("$hash  $name")
        $manifestArtifacts.Add([ordered]@{
            name   = $name
            bytes  = $size
            sha256 = $hash
            role   = $role
        })
    }
    $shaPath = Join-Path $distDir "SHA256SUMS.txt"
    [System.IO.File]::WriteAllText($shaPath, ($shaLines -join "`n") + "`n", [System.Text.ASCIIEncoding]::new())

    # 8. Write immutable Release Candidate Manifest
    $rustcVer = (& rustc -V).Trim()
    $manifest = [ordered]@{
        schema          = "mirra.release_candidate_manifest.v1"
        generated_at_utc = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
        version         = $ver
        tag             = $tag
        source_sha      = $sourceSha
        target          = $Target
        rustc           = $rustcVer
        cargo_features  = $CargoFeatures
        image_version   = if ($env:ImageVersion) { $env:ImageVersion } else { "local-host" }
        signed          = [bool]$RequireSignature
        artifacts       = $manifestArtifacts
    }
    $manifestPath = Join-Path $distDir "artifact-manifest.json"
    [System.IO.File]::WriteAllText(
        $manifestPath,
        ($manifest | ConvertTo-Json -Depth 6) + "`n",
        [System.Text.UTF8Encoding]::new($false)
    )

    # 9. Generate Release Notes
    $notesPath = Join-Path $distDir "RELEASE_NOTES.md"
    & (Join-Path $PSScriptRoot "generate-release-notes.ps1") -Tag $tag -Sha256File $shaPath -OutFile $notesPath
    if ($LASTEXITCODE -ne 0) { throw "Release notes generation failed." }

    # 10. Validate final staged artifacts
    & (Join-Path $PSScriptRoot "validate-release-artifacts.ps1") `
        -DistDir $distDir `
        -ExpectedVersion $ver `
        -RequireInstaller:$RequireInstaller `
        -RequireSignature:$RequireSignature
    if ($LASTEXITCODE -ne 0) { throw "Artifact validation gate failed." }

    Write-Host ""
    Write-Host "========================================" -ForegroundColor Green
    Write-Host " Mirra $tag candidate verified in $distDir" -ForegroundColor Green
    Write-Host "========================================" -ForegroundColor Green
} finally {
    Remove-Item Env:MIRRA_EXPORT_ICO_PATH, Env:CARGO_ENCODED_RUSTFLAGS -ErrorAction SilentlyContinue
    if (Test-Path $stageDir) { Remove-Item $stageDir -Recurse -Force -ErrorAction SilentlyContinue }
    if (Test-Path (Join-Path $distDir "compliance-$runId")) {
        Remove-Item (Join-Path $distDir "compliance-$runId") -Recurse -Force -ErrorAction SilentlyContinue
    }
    Pop-Location
}
