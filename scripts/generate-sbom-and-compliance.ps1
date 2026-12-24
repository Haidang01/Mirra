<#
.SYNOPSIS
    Generates CycloneDX SBOM, THIRD-PARTY-NOTICES.txt, and enforces T03 distribution compliance gates.
.DESCRIPTION
    Implements T03 / F24 / F25 / F28 / V15:
    - Extracts exact locked Windows GNU dependency graph via `cargo metadata --locked`.
    - Emits CycloneDX 1.5 SBOM JSON and human-readable THIRD-PARTY-NOTICES.txt.
    - Verifies full Apache-2.0 and MIT license texts exist.
    - When -EnforceReleaseGate is specified, FAILS CLOSED if any restricted/copyleft/provenance-held
      component (such as LGPL-3.0 shairplay / FairPlay / external DDI) lacks an explicit APPROVED
      record in packaging/compliance/distribution-approval.json.
.EXAMPLE
    .\scripts\generate-sbom-and-compliance.ps1 -OutDir target\compliance -WriteNotices
    .\scripts\generate-sbom-and-compliance.ps1 -OutDir target\compliance -EnforceReleaseGate
#>
[CmdletBinding()]
param(
    [string]$Target = "x86_64-pc-windows-gnu",
    [string]$OutDir = "target\compliance",
    [switch]$WriteNotices,
    [switch]$EnforceReleaseGate
)

$ErrorActionPreference = "Stop"

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Push-Location $repoRoot

try {
    New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

    Write-Host "==> Generating locked dependency inventory ($Target)..." -ForegroundColor Cyan
    $metaRaw = & cargo metadata --locked --offline --format-version 1 --filter-platform $Target
    if ($LASTEXITCODE -ne 0) {
        # Fallback without --offline in fresh CI environments where registry index is online
        $metaRaw = & cargo metadata --locked --format-version 1 --filter-platform $Target
        if ($LASTEXITCODE -ne 0) {
            throw "cargo metadata --locked failed with exit code $LASTEXITCODE"
        }
    }
    $meta = $metaRaw | ConvertFrom-Json

    $externalPkgs = @($meta.packages | Where-Object { $_.source -ne $null } | Sort-Object name, version)
    $workspacePkgs = @($meta.packages | Where-Object { $_.source -eq $null } | Sort-Object name)

    $sourceSha = "unknown"
    try {
        $sha = & git rev-parse HEAD 2>$null
        if ($LASTEXITCODE -eq 0 -and $sha) { $sourceSha = $sha.Trim() }
    } catch {}

    # 1. Build CycloneDX 1.5 SBOM JSON
    $components = New-Object System.Collections.Generic.List[object]
    foreach ($p in $externalPkgs) {
        $licList = @()
        if ($p.license) {
            $licList += @{ expression = $p.license }
        }
        $components.Add([ordered]@{
            type       = "library"
            name       = $p.name
            version    = $p.version
            purl       = "pkg:cargo/$($p.name)@$($p.version)"
            licenses   = $licList
            externalReferences = if ($p.repository) {
                @(@{ type = "vcs"; url = $p.repository })
            } else { @() }
        })
    }

    $sbom = [ordered]@{
        bomFormat    = "CycloneDX"
        specVersion  = "1.5"
        version      = 1
        metadata     = [ordered]@{
            timestamp = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
            component = [ordered]@{
                type    = "application"
                name    = "Mirra"
                version = $workspacePkgs[0].version
            }
            properties = @(
                @{ name = "mirra:target"; value = $Target },
                @{ name = "mirra:source_sha"; value = $sourceSha },
                @{ name = "mirra:external_package_count"; value = "$($externalPkgs.Count)" }
            )
        }
        components   = $components
    }

    $sbomPath = Join-Path $OutDir "sbom.cdx.json"
    [System.IO.File]::WriteAllText(
        $sbomPath,
        ($sbom | ConvertTo-Json -Depth 8) + "`n",
        [System.Text.UTF8Encoding]::new($false)
    )
    Write-Host "  [OK] SBOM written -> $sbomPath ($($externalPkgs.Count) external crates)" -ForegroundColor Green

    # 2. Generate THIRD-PARTY-NOTICES.txt
    $noticeLines = New-Object System.Collections.Generic.List[string]
    $noticeLines.Add("Mirra - Third-Party Software Notices & License Inventory")
    $noticeLines.Add("========================================================")
    $noticeLines.Add("")
    $noticeLines.Add("Target Graph : $Target")
    $noticeLines.Add("External Crates Resolved : $($externalPkgs.Count)")
    $noticeLines.Add("Workspace License : MIT OR Apache-2.0 (see LICENSE-MIT and LICENSE-APACHE)")
    $noticeLines.Add("")
    $noticeLines.Add("IMPORTANT DISTRIBUTION & COMPLIANCE NOTICES")
    $noticeLines.Add("-------------------------------------------")
    $noticeLines.Add("1. shairplay 0.13.0 (LGPL-3.0-or-later)")
    $noticeLines.Add("   Repository: https://github.com/metaneutrons/shairplay-rust")
    $noticeLines.Add("   Status: Linked by mirra-video for AirPlay 2 / FairPlay v3 mirroring.")
    $noticeLines.Add("   Compliance Note: Subject to GNU LGPL v3.0+ Section 4 obligations for combined works")
    $noticeLines.Add("   and separate FairPlay provenance review. Public binary distribution is gated by")
    $noticeLines.Add("   packaging/compliance/distribution-approval.json.")
    $noticeLines.Add("")
    $noticeLines.Add("2. Symphonia crates 0.6.1 (MPL-2.0)")
    $noticeLines.Add("   Repository: https://github.com/pdeljanov/Symphonia")
    $noticeLines.Add("   Compliance Note: Mozilla Public License 2.0 (file-level copyleft, unmodified upstream crates).")
    $noticeLines.Add("")
    $noticeLines.Add("3. Bundled Font & Icon Assets")
    $noticeLines.Add("   - epaint_default_fonts 0.31.1: (MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0")
    $noticeLines.Add("   - lucide-icons 1.89.0: MIT AND ISC")
    $noticeLines.Add("")
    $noticeLines.Add("4. Cryptography & Root Certificates")
    $noticeLines.Add("   - ring 0.17.14: Apache-2.0 AND ISC")
    $noticeLines.Add("   - webpki-roots 1.0.12: CDLA-Permissive-2.0")
    $noticeLines.Add("   - Unicode/ICU4X crates: Unicode-3.0")
    $noticeLines.Add("")
    $noticeLines.Add("5. Non-Bundled System & External Components")
    $noticeLines.Add("   Mirra does NOT bundle Microsoft Windows Media Foundation, Microsoft HEVC Video Extensions,")
    $noticeLines.Add("   Apple Devices / AMDS drivers, WebDriverAgent binaries, or Apple Developer Disk Images.")
    $noticeLines.Add("   Users obtain those components exclusively via official OS/vendor channels.")
    $noticeLines.Add("")
    $noticeLines.Add("6. Adapted Source Code")
    $noticeLines.Add("   - IceScreen Touch (MIT, Copyright (c) 2026 Shin-plaster): Bluetooth touch reports and services.")
    $noticeLines.Add("     Repository: https://github.com/shinplaster/IceScreenTouch")
    $noticeLines.Add("     License text: crates/mirra-input/src/bluetooth/LICENSE-IceScreenTouch")
    $noticeLines.Add("")
    $noticeLines.Add("7. FFmpeg 7.1.6 (LGPL-2.1-or-later), as mirra_ffmpeg.dll")
    $noticeLines.Add("   - Only the HEVC and AAC decoders; no GPL or non-free parts.")
    $noticeLines.Add("   - Source: https://ffmpeg.org/releases/ffmpeg-7.1.6.tar.xz")
    $noticeLines.Add("   - Build: scripts/build-ffmpeg-libs.sh and scripts/build-ffmpeg-dll.sh. The file can be replaced")
    $noticeLines.Add("     by one of your own build.")
    $noticeLines.Add("   - License text: FFmpeg-LICENSE-LGPL-2.1.txt next to the app")
    $noticeLines.Add("")
    $noticeLines.Add("COMPLETE RESOLVED CRATE INVENTORY ($Target)")
    $noticeLines.Add("------------------------------------------------------------")
    foreach ($p in $externalPkgs) {
        $lic = if ($p.license) { $p.license } else { "UNSPECIFIED" }
        $repo = if ($p.repository) { $p.repository } else { "crates.io" }
        $noticeLines.Add(("{0} {1} | {2} | {3}" -f $p.name, $p.version, $lic, $repo))
    }

    $noticeText = ($noticeLines -join "`n") + "`n"
    $outNoticePath = Join-Path $OutDir "THIRD-PARTY-NOTICES.txt"
    [System.IO.File]::WriteAllText($outNoticePath, $noticeText, [System.Text.UTF8Encoding]::new($false))
    if ($WriteNotices) {
        $rootNoticePath = Join-Path $repoRoot "THIRD-PARTY-NOTICES.txt"
        [System.IO.File]::WriteAllText($rootNoticePath, $noticeText, [System.Text.UTF8Encoding]::new($false))
        Write-Host "  [OK] Updated root THIRD-PARTY-NOTICES.txt" -ForegroundColor Green
    }

    # 3. License & Distribution Approval Gate Evaluation
    $blockers = New-Object System.Collections.Generic.List[string]

    $apachePath = Join-Path $repoRoot "LICENSE-APACHE"
    if (-not (Test-Path $apachePath)) {
        $blockers.Add("Missing LICENSE-APACHE file.")
    } else {
        $apacheText = Get-Content $apachePath -Raw
        if ($apacheText -notmatch "TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION") {
            $blockers.Add("LICENSE-APACHE does not contain the full Apache License Version 2.0 terms.")
        }
    }

    $mitPath = Join-Path $repoRoot "LICENSE-MIT"
    if (-not (Test-Path $mitPath)) {
        $blockers.Add("Missing LICENSE-MIT file.")
    }

    $approvalPath = Join-Path $repoRoot "packaging\compliance\distribution-approval.json"
    if (-not (Test-Path $approvalPath)) {
        $blockers.Add("Missing packaging/compliance/distribution-approval.json compliance gate record.")
    } else {
        $approval = Get-Content $approvalPath -Raw | ConvertFrom-Json

        # Check every strong-copyleft / LGPL / GPL crate in resolved graph
        $copyleft = @($externalPkgs | Where-Object { $_.license -match "(?i)\b(L?GPL|AGPL)" })
        foreach ($c in $copyleft) {
            Write-Host "  [AUDIT] Copyleft dependency detected in graph: $($c.name) $($c.version) ($($c.license))" -ForegroundColor Yellow
        }

        if ($copyleft | Where-Object { $_.name -eq "shairplay" }) {
            $sh = $approval.distribution_holds.shairplay_lgpl_v3
            $fp = $approval.distribution_holds.fairplay_provenance
            if ($sh.status -ne "APPROVED" -or -not $sh.approved_by -or -not $sh.evidence_ref) {
                $blockers.Add("F25 BLOCKING HOLD: shairplay (LGPL-3.0-or-later) is linked in binary, status=$($sh.status) (requires owner/legal approval & LGPLv3 Sec 4 compliance plan).")
            }
            if ($fp.status -ne "APPROVED" -or -not $fp.approved_by -or -not $fp.evidence_ref) {
                $blockers.Add("F25 BLOCKING HOLD: shairplay FairPlay v3 provenance status=$($fp.status) (requires owner/legal clearance before public binary distribution).")
            }
        }

        $ddi = $approval.distribution_holds.ddi_external_source
        if ($ddi.status -ne "APPROVED" -or -not $ddi.approved_by) {
            $blockers.Add("F14 HOLD: External DDI source provenance status=$($ddi.status) (requires owner approval of official/lawful DDI distribution source).")
        }
    }

    $complianceSummary = [ordered]@{
        schema               = "mirra.compliance_report.v1"
        generated_at_utc     = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
        source_sha           = $sourceSha
        target               = $Target
        external_crate_count = $externalPkgs.Count
        sbom_path            = $sbomPath
        notices_path         = $outNoticePath
        gate_passed          = ($blockers.Count -eq 0)
        blockers             = $blockers
    }
    $summaryPath = Join-Path $OutDir "compliance-report.json"
    [System.IO.File]::WriteAllText(
        $summaryPath,
        ($complianceSummary | ConvertTo-Json -Depth 6) + "`n",
        [System.Text.UTF8Encoding]::new($false)
    )

    if ($blockers.Count -gt 0) {
        Write-Host ""
        Write-Host "=== Distribution Compliance Blockers ($($blockers.Count)) ===" -ForegroundColor Yellow
        foreach ($b in $blockers) {
            Write-Host "  - $b" -ForegroundColor Yellow
        }
        if ($EnforceReleaseGate) {
            throw "Distribution compliance gate FAILED CLOSED ($($blockers.Count) unresolved hold(s)). Public release is BLOCKED until resolved in packaging/compliance/distribution-approval.json."
        } else {
            Write-Host "[INFO] Report generated with active holds (pass -EnforceReleaseGate to fail closed during release)." -ForegroundColor Cyan
        }
    } else {
        Write-Host "[OK] All distribution compliance checks PASSED." -ForegroundColor Green
    }
} finally {
    Pop-Location
}
