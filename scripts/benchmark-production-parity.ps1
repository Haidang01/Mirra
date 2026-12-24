<#
.SYNOPSIS
    Production-parity live benchmark harness for Mirra (USB / Wi-Fi CoreDevice, physical iPhone).
.DESCRIPTION
    Prevents the "debug build + external ffmpeg.exe" benchmarking mistake. Before and during a run it:
      1. Records git branch / SHA, binary path / size / SHA-256, build-profile evidence and relevant env vars.
      2. Proves whether the binary embeds a static libavcodec (FFmpeg AAC decoder strings + PE import check;
         release builds are symbol-stripped so `nm` cannot be used).
      3. Runs `mirra probe-stream --prod-audio` DIRECTLY from the supplied binary (never `cargo run`),
         capturing the full report to a log file.
      4. Asserts the ACTIVE audio backend reported at runtime matches -ExpectBackend
         (static = `libavcodec-static`, external = `AAC-ELD (FFmpeg)`); aborts (exit 3) on mismatch.
      5. Samples process CPU %, working set / private bytes / handles and (best effort) GPU engine
         utilisation of the mirra process every -SampleSecs seconds into a CSV.
    Output goes to -OutDir\<Label>-<timestamp>\ : report.txt, probe.log, samples.csv, meta.json.
.PARAMETER AudioAudible
    Leaves WASAPI output unmuted for an operator listening check. The default is muted.
.EXAMPLE
    # Production parity (embedded libavcodec, release):
    .\scripts\benchmark-production-parity.ps1 -BinaryPath target\x86_64-pc-windows-gnu\release\mirra-prod-embedded.exe `
        -Label rel-embedded -ExpectBackend static -Seconds 300
.EXAMPLE
    # Control run (release + external ffmpeg.exe):
    .\scripts\benchmark-production-parity.ps1 -BinaryPath target\x86_64-pc-windows-gnu\release\mirra-mit-extffmpeg.exe `
        -Label rel-extffmpeg -ExpectBackend external -Seconds 300
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)] [string]$BinaryPath,
    [Parameter(Mandatory = $true)] [string]$Label,
    [ValidateSet("probe", "connect")] [string]$Mode = "probe",
    [ValidateSet("static", "external", "any")] [string]$ExpectBackend = "static",
    [ValidateSet("usb", "wifi")] [string]$Transport = "usb",
    [ValidateSet("auto", "2", "5", "7", "9")] [string]$NegotiatorMode = "9",
    [int]$Seconds = 60,
    [int]$ProgressSecs = 30,
    [int]$SampleSecs = 5,
    [switch]$AudioAudible,
    [string]$OutDir = "target\production-benchmarks",
    [string]$BranchGuard = "exp/coredevice-hq-modes"
)

$ErrorActionPreference = "Stop"
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Push-Location $repoRoot
try {
    $branch = (& git branch --show-current).Trim()
    if ($BranchGuard -and $branch -ne $BranchGuard) { throw "Wrong git branch '$branch' (expected '$BranchGuard')." }
    $sha = (& git rev-parse HEAD).Trim()
    $bin = (Resolve-Path $BinaryPath).Path
    $item = Get-Item $bin
    $binSha = (Get-FileHash $bin -Algorithm SHA256).Hash.ToLowerInvariant()

    # --- Build-profile / backend evidence --------------------------------------------------------
    $isDebugPath = $bin -match '\\debug\\'
    $isReleasePath = $bin -match '\\release\\'
    if ($isDebugPath) { Write-Warning "Binary is under a \debug\ directory: NOT production-parity (unoptimised)." }
    $strings = & strings.exe -n 8 $bin 2>$null
    $ffmpegAacStrings = @($strings | Select-String -SimpleMatch "AAC data resilience", "Audio object type", "AAC LD is only defined").Count
    $embedsLibavcodec = $ffmpegAacStrings -ge 2
    $dllImports = @(& objdump.exe -p $bin | Select-String "DLL Name:" | ForEach-Object { ($_ -split ":")[1].Trim() })
    $badDll = @($dllImports | Where-Object { $_ -match "avcodec|avutil|mirra_eld|^mfplat\.dll$" })
    $sidecar = Test-Path (Join-Path (Split-Path $bin) "mirra_eld_libavcodec.dll")
    $envVars = [ordered]@{}
    foreach ($v in "MIRRA_AUDIO_BACKEND", "MIRRA_LIBAVCODEC_STATIC_DIR", "MIRRA_LIBAVCODEC_DIR", "MIRRA_FFMPEG_PATH", "RUST_LOG") {
        $envVars[$v] = [Environment]::GetEnvironmentVariable($v)
    }
    if ($ExpectBackend -eq "static" -and -not $embedsLibavcodec) { throw "Binary does not embed libavcodec (no FFmpeg AAC strings). Rebuild with --features experimental-libavcodec-static." }
    if ($ExpectBackend -eq "static" -and $sidecar) { throw "mirra_eld_libavcodec.dll sidecar present next to binary; static-embedded benchmark must not use it." }
    if ($ExpectBackend -eq "static" -and $badDll.Count -gt 0) { throw "Forbidden PE imports for static backend: $($badDll -join ', ')." }
    if ($ExpectBackend -eq "static" -and $envVars["MIRRA_AUDIO_BACKEND"]) { throw "MIRRA_AUDIO_BACKEND is set ('$($envVars["MIRRA_AUDIO_BACKEND"])'); clear it for a static-backend run." }
    if ($badDll | Where-Object { $_ -match "mfplat" }) { throw "PE import contract violated: eager mfplat.dll import." }

    $stamp = Get-Date -Format "yyyyMMdd-HHmmss"
    $outRoot = if ([IO.Path]::IsPathRooted($OutDir)) { $OutDir } else { Join-Path $repoRoot $OutDir }
    $runDir = Join-Path $outRoot "$Label-$stamp"
    New-Item -ItemType Directory -Force -Path $runDir | Out-Null

    $meta = [ordered]@{
        label = $Label; started_local = (Get-Date).ToString("o"); git_branch = $branch; git_sha = $sha
        binary = $bin; binary_bytes = $item.Length; binary_sha256 = $binSha
        profile_hint = if ($isReleasePath) { "release" } elseif ($isDebugPath) { "debug" } else { "unknown" }
        embeds_libavcodec_evidence = $embedsLibavcodec; ffmpeg_aac_string_hits = $ffmpegAacStrings
        sidecar_dll_present = $sidecar; pe_import_count = $dllImports.Count; pe_bad_imports = $badDll
        env = $envVars; mode = $Mode; expect_backend = $ExpectBackend; transport = $Transport
        negotiator_mode = $NegotiatorMode; seconds = $Seconds
        audio_muted = if ($Mode -eq "connect") { $false } else { -not $AudioAudible.IsPresent }
        host_cpu = (Get-CimInstance Win32_Processor | Select-Object -First 1).Name
        host_os = (Get-CimInstance Win32_OperatingSystem).Caption
    }
    $meta | ConvertTo-Json -Depth 5 | Set-Content (Join-Path $runDir "meta.json") -Encoding UTF8
    Write-Host "==> [$Label] branch=$branch sha=$($sha.Substring(0,8)) profile=$($meta.profile_hint) embedsLibavcodec=$embedsLibavcodec size=$($item.Length)" -ForegroundColor Cyan

    # --- Run the benchmark directly from the supplied binary ---------------------------------------
    $outFile = Join-Path $runDir "report.txt"
    $errFile = Join-Path $runDir "probe.log"
    if ($Mode -eq "connect") {
        $argList = @("connect", "--negotiator-mode", $NegotiatorMode)
        if ($Transport -eq "wifi") { $argList += "--wifi" }
        $proc = Start-Process -FilePath $bin -ArgumentList $argList -PassThru -RedirectStandardOutput $outFile -RedirectStandardError $errFile
    } else {
        $argList = @("probe-stream", "--seconds", "$Seconds", "--progress-secs", "$ProgressSecs", "--prod-audio", "--negotiator-mode", $NegotiatorMode)
        if (-not $AudioAudible) { $argList += "--audio-muted" }
        if ($Transport -eq "wifi") { $argList += "--wifi" }
        $proc = Start-Process -FilePath $bin -ArgumentList $argList -WindowStyle Hidden -PassThru -RedirectStandardOutput $outFile -RedirectStandardError $errFile
    }
    $null = $proc.Handle
    $csv = Join-Path $runDir "samples.csv"
    "t_s,cpu_pct,working_set_mb,private_mb,handles,threads,gpu_pct,child_ffmpeg_count,child_ffmpeg_ws_mb" | Set-Content $csv
    $cores = [Environment]::ProcessorCount
    $lastCpu = $null; $lastT = Get-Date; $t0 = $lastT; $backendChecked = $false
    while (-not $proc.HasExited) {
        if ($Mode -eq "connect" -and ((Get-Date) - $t0).TotalSeconds -ge $Seconds) {
            $null = $proc.CloseMainWindow()
            if (-not $proc.WaitForExit(3000)) { $proc.Kill() }
            break
        }
        Start-Sleep -Seconds $SampleSecs
        try { $proc.Refresh() } catch { break }
        if ($proc.HasExited) { break }
        $now = Get-Date
        $cpuNow = $proc.TotalProcessorTime.TotalSeconds
        $cpuPct = if ($null -ne $lastCpu) { [math]::Round((($cpuNow - $lastCpu) / (($now - $lastT).TotalSeconds * $cores)) * 100, 2) } else { 0 }
        $lastCpu = $cpuNow; $lastT = $now
        $gpu = ""
        try {
            $c = Get-Counter -Counter "\GPU Engine(pid_$($proc.Id)*)\Utilization Percentage" -ErrorAction Stop
            $gpu = [math]::Round((($c.CounterSamples | Measure-Object CookedValue -Sum).Sum), 2)
        } catch {}
        $children = @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$($proc.Id) AND Name='ffmpeg.exe'" -ErrorAction SilentlyContinue)
        $childCount = $children.Count
        $childWsMb = [math]::Round((($children | Measure-Object WorkingSetSize -Sum).Sum) / 1MB, 1)
        if ($ExpectBackend -eq "static" -and $childCount -gt 0) {
            $proc.Kill()
            throw "Unexpected child ffmpeg.exe spawned (count=$childCount) during static backend run!"
        }
        "{0},{1},{2},{3},{4},{5},{6},{7},{8}" -f [math]::Round(($now - $t0).TotalSeconds, 0), $cpuPct,
            [math]::Round($proc.WorkingSet64 / 1MB, 1), [math]::Round($proc.PrivateMemorySize64 / 1MB, 1),
            $proc.HandleCount, $proc.Threads.Count, $gpu, $childCount, $childWsMb | Add-Content $csv

        # Early backend assertion from the live log (abort before burning 5/30 minutes on a wrong backend)
        if (-not $backendChecked -and ((Get-Date) - $t0).TotalSeconds -ge 12 -and (Test-Path $errFile)) {
            $log = Get-Content $errFile -Raw -ErrorAction SilentlyContinue
            if ($log -match "Experimental direct in-process AAC-ELD pipeline active: AAC-ELD \(([^)]+)\)") {
                $backendChecked = $true
                $backendMode = $Matches[1]
                Write-Host "    active backend: DirectLibavcodecPipeline ($backendMode)" -ForegroundColor Green
                if ($ExpectBackend -eq "external") { $proc.Kill(); throw "Expected external ffmpeg but in-process libavcodec ($backendMode) is active." }
                if ($ExpectBackend -eq "static" -and $backendMode -ne "libavcodec-static") { $proc.Kill(); throw "Expected libavcodec-static but got '$backendMode'." }
            } elseif ($log -match "falling back to external FFmpeg|neither experimental libavcodec nor external|AAC-ELD \(FFmpeg\)") {
                $backendChecked = $true
                Write-Host "    active backend: external ffmpeg.exe subprocess" -ForegroundColor Yellow
                if ($ExpectBackend -eq "static") { $proc.Kill(); throw "FALLBACK to external ffmpeg.exe detected; static backend not active. Benchmark aborted." }
            }
        }
    }
    $proc.WaitForExit()
    $errLog = if (Test-Path $errFile) { Get-Content $errFile -Raw } else { "" }
    if ($Mode -eq "connect") {
        $isStatic = $errLog -match "Experimental direct in-process AAC-ELD pipeline active: AAC-ELD \(libavcodec-static\)"
        $isExternal = $errLog -match "AAC-ELD \(FFmpeg\)"
        Write-Host "    GUI log lines: $((@($errLog -split "`n" | Where-Object { $_ -match 'PhoneWindow perf:' })).Count)"
    } else {
        $report = Get-Content $outFile -Raw
        $backendLine = ($report -split "`n" | Where-Object { $_ -match "Audio RTP \(P08\)" } | Select-Object -First 1)
        Write-Host "    $backendLine"
        $isStatic = $backendLine -match "libavcodec-static"
        $isExternal = $backendLine -match "AAC-ELD \(FFmpeg\)"
    }
    if ($ExpectBackend -eq "static" -and (Select-String -Path $errFile -Pattern 'falling back to external FFmpeg|neither experimental libavcodec nor external|AAC-ELD \(FFmpeg\)' -Quiet)) {
        throw "External FFmpeg fallback reported during the static backend run. See $errFile."
    }
    if ($ExpectBackend -eq "static" -and -not $isStatic) { Write-Error "Final report backend is not libavcodec-static"; exit 3 }
    if ($ExpectBackend -eq "external" -and -not $isExternal) { Write-Error "Final report backend is not external FFmpeg"; exit 3 }
    Write-Host "==> [$Label] done (exit=$($proc.ExitCode)). Results: $runDir" -ForegroundColor Green
    exit $proc.ExitCode
} finally {
    Pop-Location
}
