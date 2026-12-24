<#
.SYNOPSIS
    Explicit Native Windows Media Foundation (H.264 / HEVC) verification lane for Mirra.
.DESCRIPTION
    Implements ADR-05 & T01:
    - Runs real Windows Media Foundation MFT probe, initialization, and synthetic Annex-B fixture decoding.
    - Emits machine-readable JSON reports (schema: mirra.native_media_test.v1) with public-safe runner context.
    - Asserts exact executed test count (never allows 0 tests to pass silently).
    - In -Policy strict: FAILS on absent codec, init failure, decode failure, or unknown/inconclusive state.
    - In -Policy advisory: records SkipAbsent for proven absence, InconclusiveAdvisory for unknown (never PASS),
      and FAILS if a candidate exists but initialization or decoding fails.
.EXAMPLE
    .\scripts\test-native-media.ps1 -Policy strict -Codecs h264,hevc
    .\scripts\test-native-media.ps1 -Policy advisory -Codecs h264,hevc -ReportDir target\native-reports
#>
[CmdletBinding()]
param(
    [ValidateSet("strict", "advisory")]
    [string]$Policy = "strict",

    [string[]]$Codecs = @("h264", "hevc"),

    [string]$Target = "",

    [switch]$Release,

    [string]$ReportDir = ""
)

$ErrorActionPreference = "Stop"

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Push-Location $repoRoot

try {
    $normalizedCodecs = @()
    foreach ($c in $Codecs) {
        foreach ($part in ($c -split ",")) {
            $trimmed = $part.Trim().ToLowerInvariant()
            if ($trimmed) {
                if ($trimmed -notin @("h264", "hevc")) {
                    throw "Unsupported codec '$trimmed'. Supported codecs: h264, hevc."
                }
                if ($trimmed -notin $normalizedCodecs) {
                    $normalizedCodecs += $trimmed
                }
            }
        }
    }
    if ($normalizedCodecs.Count -eq 0) {
        throw "At least one codec (h264, hevc) must be specified."
    }

    if (-not $ReportDir) {
        $ReportDir = Join-Path $repoRoot "target\native-media-reports"
    } elseif (-not [System.IO.Path]::IsPathRooted($ReportDir)) {
        $ReportDir = Join-Path $repoRoot $ReportDir
    }
    New-Item -ItemType Directory -Force -Path $ReportDir | Out-Null
    $ReportDir = (Resolve-Path -LiteralPath $ReportDir).Path

    $sourceSha = "unknown"
    try {
        $shaOut = & git rev-parse HEAD 2>$null
        if ($LASTEXITCODE -eq 0 -and $shaOut) {
            $sourceSha = $shaOut.Trim()
        }
    } catch {}

    $env:MIRRA_NATIVE_MEDIA_POLICY = $Policy
    $env:MIRRA_NATIVE_MEDIA_REPORT_DIR = $ReportDir
    $env:MIRRA_SOURCE_SHA = $sourceSha

    $baseArgs = @("test", "--locked", "-p", "mirra-video", "--test", "native_media")
    if ($Release) { $baseArgs += "--release" }
    if ($Target) { $baseArgs += @("--target", $Target) }

    $failed = $false
    $executedCount = 0

    foreach ($codec in $normalizedCodecs) {
        $testName = "initializes_real_windows_media_foundation_${codec}_mft"
        $reportPath = Join-Path $ReportDir "native-$codec.json"
        if (Test-Path $reportPath) {
            Remove-Item $reportPath -Force
        }

        Write-Host "==> Running native WMF lane: codec=$codec policy=$Policy test=$testName" -ForegroundColor Cyan
        $cmdArgs = $baseArgs + @("--", "--ignored", "--exact", $testName, "--nocapture")
        & cargo @cmdArgs
        $exitCode = $LASTEXITCODE
        $executedCount += 1

        if (-not (Test-Path $reportPath)) {
            Write-Host "[FAIL] Expected native test report not produced at $reportPath (exit=$exitCode)" -ForegroundColor Red
            $failed = $true
            continue
        }

        $report = Get-Content $reportPath -Raw | ConvertFrom-Json
        Write-Host ("    outcome={0} stage={1} reason={2} candidates={3} frames={4} ({5}x{6}) elapsed={7}ms" -f `
            $report.outcome, $report.stage, $report.reason_code, $report.candidate_count, `
            $report.frames_decoded, $report.width, $report.height, $report.elapsed_ms)

        if ($exitCode -ne 0) {
            $failed = $true
        }
        if ($Policy -eq "strict" -and $report.outcome -ne "pass") {
            Write-Host "[FAIL] Strict lane requires outcome=pass, got outcome=$($report.outcome)" -ForegroundColor Red
            $failed = $true
        }
        if ($report.outcome -in @("fail_missing_required", "fail_init", "fail_decode", "fail_inconclusive")) {
            $failed = $true
        }
    }

    if ($executedCount -ne $normalizedCodecs.Count) {
        throw "Test count gate failed: expected $($normalizedCodecs.Count), executed $executedCount"
    }

    if ($failed) {
        throw "Native media verification lane FAILED (policy=$Policy, reports=$ReportDir)."
    }

    Write-Host "[OK] Native media lane completed cleanly ($executedCount codec(s) verified, policy=$Policy, reports=$ReportDir)." -ForegroundColor Green
} finally {
    Pop-Location
}
