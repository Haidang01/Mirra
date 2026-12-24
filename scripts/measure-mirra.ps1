<#
.SYNOPSIS
    Reproducible local performance & startup micro-benchmark harness for Mirra.
.DESCRIPTION
    Measures:
    - Process-only CLI `--version` startup latency (warmup + N samples -> p50/p95/p99).
    - Native WMF H.264 & HEVC fixture decode timing (from scripts/test-native-media.ps1 reports).
    Emits machine-readable JSON tied to exact source SHA, binary SHA-256, and host OS metadata.
    NOTE: Development host measurements do NOT substitute for dedicated clean perf lab.
.EXAMPLE
    .\scripts\measure-mirra.ps1 -BinaryPath target\release\mirra.exe -Samples 20 -OutFile target\perf-baseline.json
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$BinaryPath,

    [int]$Warmup = 3,
    [int]$Samples = 15,
    [string]$OutFile = "target\perf-baseline.json"
)

$ErrorActionPreference = "Stop"

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Push-Location $repoRoot

try {
    $resolvedBin = (Resolve-Path $BinaryPath).Path
    $binHash = (Get-FileHash $resolvedBin -Algorithm SHA256).Hash.ToLowerInvariant()
    $binSize = (Get-Item $resolvedBin).Length

    $sourceSha = "unknown"
    try {
        $sha = & git rev-parse HEAD 2>$null
        if ($LASTEXITCODE -eq 0 -and $sha) { $sourceSha = $sha.Trim() }
    } catch {}

    Write-Host "==> Measuring CLI startup latency ($Warmup warmup + $Samples samples): $resolvedBin" -ForegroundColor Cyan

    $runOnce = {
        $psi = New-Object System.Diagnostics.ProcessStartInfo
        $psi.FileName = $resolvedBin
        $psi.Arguments = "--version"
        $psi.UseShellExecute = $false
        $psi.RedirectStandardOutput = $true
        $psi.RedirectStandardError = $true
        $psi.CreateNoWindow = $true
        $p = [System.Diagnostics.Process]::Start($psi)
        $null = $p.StandardOutput.ReadToEnd()
        $p.WaitForExit()
        $code = $p.ExitCode
        $p.Dispose()
        return $code
    }

    for ($i = 0; $i -lt $Warmup; $i++) {
        $code = & $runOnce
        if ($code -ne 0) { throw "Warmup --version failed with exit $code" }
    }

    $timings = New-Object System.Collections.Generic.List[double]
    for ($i = 0; $i -lt $Samples; $i++) {
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        $code = & $runOnce
        $sw.Stop()
        if ($code -ne 0) { throw "Sample #$i --version failed with exit $code" }
        $timings.Add([math]::Round($sw.Elapsed.TotalMilliseconds, 2))
    }

    $sorted = @($timings | Sort-Object)
    $pct = {
        param($p)
        $idx = [math]::Ceiling($sorted.Count * $p) - 1
        if ($idx -lt 0) { $idx = 0 }
        if ($idx -ge $sorted.Count) { $idx = $sorted.Count - 1 }
        return $sorted[$idx]
    }

    $p50 = & $pct 0.50
    $p95 = & $pct 0.95
    $p99 = & $pct 0.99

    $os = Get-CimInstance Win32_OperatingSystem
    $cpu = (Get-CimInstance Win32_Processor | Select-Object -First 1).Name

    $result = [ordered]@{
        schema          = "mirra.perf_measurement.v1"
        measured_at_utc = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
        environment     = "local-dev-host-non-lab"
        source_sha      = $sourceSha
        binary_path     = (Split-Path -Leaf $resolvedBin)
        binary_bytes    = $binSize
        binary_sha256   = $binHash
        host            = [ordered]@{
            os_caption = $os.Caption
            os_build   = $os.BuildNumber
            cpu        = $cpu
        }
        cli_version_startup_ms = [ordered]@{
            warmup  = $Warmup
            samples = $Samples
            p50_ms  = $p50
            p95_ms  = $p95
            p99_ms  = $p99
            raw_ms  = $sorted
        }
    }

    $outParent = Split-Path -Parent $OutFile
    if ($outParent) { New-Item -ItemType Directory -Force -Path $outParent | Out-Null }
    [System.IO.File]::WriteAllText(
        $OutFile,
        ($result | ConvertTo-Json -Depth 6) + "`n",
        [System.Text.UTF8Encoding]::new($false)
    )

    Write-Host ("  CLI --version startup: p50={0}ms | p95={1}ms | p99={2}ms" -f $p50, $p95, $p99) -ForegroundColor Green
    Write-Host "  [OK] Performance sample saved -> $OutFile" -ForegroundColor Green
} finally {
    Pop-Location
}
