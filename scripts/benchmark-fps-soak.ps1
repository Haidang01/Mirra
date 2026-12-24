<#
.SYNOPSIS
    Automated CoreDevice 60 FPS vs Experimental 90 FPS fallback & 5/15/30-minute soak benchmark harness for Mirra.
.DESCRIPTION
    Runs live `mirra probe-stream` benchmarks against a physical iPhone over USB and/or Wi-Fi,
    capturing Phase 05 Advanced FPS Telemetry JSON snapshots (`requested_fps`, `negotiated_fps`,
    `source_fps`, `received_fps`, `fps`, `decode_p50/p95/p99`, `cpu_usage_pct`, `audio_underruns`,
    `audio_overruns`, `av_offset_ms`, `av_drift_ppm`) and periodic progress rows.
    Uses the default Cargo development profile. Use benchmark-production-parity.ps1 for production runs.
.EXAMPLE
    .\scripts\benchmark-fps-soak.ps1 -DurationsMinutes 5,15,30 -Transports usb,wifi -RequestedFps 60,90
    .\scripts\benchmark-fps-soak.ps1 -DurationsSeconds 15 -Transports usb,wifi -RequestedFps 60,90
#>
[CmdletBinding()]
param(
    [int[]]$DurationsMinutes = @(),
    [int[]]$DurationsSeconds = @(15),
    [ValidateSet("usb", "wifi")]
    [string[]]$Transports = @("usb", "wifi"),
    [int[]]$RequestedFps = @(60, 90),
    [int]$ProgressSecs = 60,
    [string]$OutDir = "target\fps-benchmarks"
)

$ErrorActionPreference = "Stop"
Write-Warning "Development benchmark only. cargo run uses the Debug profile by default. For production measurements, use scripts/benchmark-production-parity.ps1 with a verified Release executable."
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Push-Location $repoRoot

try {
    $resolvedOut = if ([System.IO.Path]::IsPathRooted($OutDir)) { $OutDir } else { Join-Path $repoRoot $OutDir }
    New-Item -ItemType Directory -Force -Path $resolvedOut | Out-Null

    $durations = @()
    if ($DurationsMinutes.Count -gt 0) {
        foreach ($m in $DurationsMinutes) { $durations += ($m * 60) }
    } else {
        $durations = $DurationsSeconds
    }

    Write-Host "==> Mirra Native FPS & Soak Benchmark Harness" -ForegroundColor Cyan
    Write-Host "    Transports   : $($Transports -join ', ')"
    Write-Host "    RequestedFPS : $($RequestedFps -join ', ')"
    Write-Host "    Durations (s): $($durations -join ', ')"
    Write-Host "    Output Dir   : $resolvedOut"
    Write-Host "    NOTE: Keep active motion on the iPhone screen (scroll/video/game) during each run!" -ForegroundColor Yellow

    $summary = @()
    foreach ($sec in $durations) {
        foreach ($tr in $Transports) {
            foreach ($fps in $RequestedFps) {
                $stamp = Get-Date -Format "yyyyMMdd-HHmmss"
                $jsonPath = Join-Path $resolvedOut "bench-${tr}-${fps}fps-${sec}s-${stamp}.json"
                Write-Host "`n---> Running: transport=$tr requested_fps=$fps duration=${sec}s" -ForegroundColor Green

                $argsList = @(
                    "run", "--quiet", "--",
                    "probe-stream",
                    "--seconds", "$sec",
                    "--fps", "$fps",
                    "--prod-audio",
                    "--audio-muted",
                    "--json"
                )
                if ($tr -eq "wifi") { $argsList += "--wifi" }
                if ($sec -ge 60 -and $ProgressSecs -gt 0) {
                    $argsList += @("--progress-secs", "$ProgressSecs")
                }

                $prevEap = $ErrorActionPreference
                $ErrorActionPreference = "Continue"
                $rawOut = & cargo @argsList 2>$null
                $exitCode = $LASTEXITCODE
                $ErrorActionPreference = $prevEap
                if ($exitCode -ne 0) {
                    Write-Warning "Benchmark failed for transport=$tr fps=$fps duration=${sec}s (exit=$exitCode)"
                    continue
                }
                $jsonText = ($rawOut -join "`n").Trim()
                $jsonStart = $jsonText.IndexOf('{')
                if ($jsonStart -ge 0) {
                    $jsonText = $jsonText.Substring($jsonStart)
                }
                Set-Content -Path $jsonPath -Value $jsonText -Encoding UTF8
                $obj = $jsonText | ConvertFrom-Json
                $row = [PSCustomObject]@{
                    Transport      = $tr
                    DurationSec    = $sec
                    RequestedFPS   = $obj.requested_fps
                    NegotiatedFPS  = $obj.negotiated_fps
                    SourceFPS      = [math]::Round($obj.source_fps, 1)
                    ReceivedFPS    = [math]::Round($obj.received_fps, 1)
                    DecodedFPS     = [math]::Round($obj.fps, 1)
                    DecodeP50Ms    = [math]::Round($obj.decode_p50_ms, 2)
                    DecodeP95Ms    = [math]::Round($obj.decode_p95_ms, 2)
                    DecodeP99Ms    = [math]::Round($obj.decode_p99_ms, 2)
                    Drops          = $obj.frames_dropped
                    AudioUnderrun  = $obj.audio_underruns
                    AudioOverrun   = $obj.audio_overruns
                    AvSync         = $obj.av_sync_state
                    AvOffsetMs     = if ($null -ne $obj.av_offset_ms) { [math]::Round($obj.av_offset_ms, 2) } else { $null }
                    CpuPct         = if ($null -ne $obj.cpu_usage_pct) { [math]::Round($obj.cpu_usage_pct, 1) } else { $null }
                    FallbackReason = $obj.fps_fallback_reason
                    JsonReport     = $jsonPath
                }
                $summary += $row
                Write-Host ("     req={0} neg={1} src={2} recv={3} dec={4} | dec_p95={5}ms | drops={6} | aud(u/o)={7}/{8} | av={9}({10}ms) | cpu={11}%" -f `
                    $row.RequestedFPS, $row.NegotiatedFPS, $row.SourceFPS, $row.ReceivedFPS, $row.DecodedFPS, `
                    $row.DecodeP95Ms, $row.Drops, $row.AudioUnderrun, $row.AudioOverrun, $row.AvSync, $row.AvOffsetMs, $row.CpuPct)
            }
        }
    }

    $summaryPath = Join-Path $resolvedOut "summary.json"
    $summary | ConvertTo-Json -Depth 4 | Set-Content -Path $summaryPath -Encoding UTF8
    Write-Host "`n==> Benchmark Summary ($summaryPath):" -ForegroundColor Cyan
    $summary | Format-Table Transport, DurationSec, RequestedFPS, NegotiatedFPS, SourceFPS, DecodedFPS, DecodeP95Ms, Drops, AudioUnderrun, AudioOverrun, AvSync, CpuPct -AutoSize
} finally {
    Pop-Location
}
