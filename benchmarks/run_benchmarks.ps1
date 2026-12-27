# AetherDroid Reproducible Competitive Benchmark Harness
# Compares AetherDroid against local installed baselines (MuMuPlayer) on identical host hardware.
param(
    [int]$Runs = 5,
    [string]$BinDir = "$PSScriptRoot\..\target\release",
    [string]$OutJson = "$PSScriptRoot\results\latest.json"
)

$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force -Path (Split-Path $OutJson) | Out-Null

$cli = Join-Path $BinDir "aetherdroid.exe"
$daemon = Join-Path $BinDir "aetherdroidd.exe"
if (-not (Test-Path $cli) -or -not (Test-Path $daemon)) {
    throw "Release binaries not found in $BinDir. Run `cargo build --release --workspace` first."
}

Write-Host "=== 1. HOST HARDWARE SNAPSHOT ==="
$cpu = (Get-CimInstance Win32_Processor).Name.Trim()
$cores = (Get-CimInstance Win32_Processor).NumberOfCores
$logical = (Get-CimInstance Win32_Processor).NumberOfLogicalProcessors
$ramGb = [math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB, 2)
$gpu = (Get-CimInstance Win32_VideoController | Where-Object { $_.Name -notmatch 'Virtual|Basic' } | Select-Object -First 1).Name
Write-Host "CPU: $cpu ($cores C / $logical T) | RAM: $ramGb GB | GPU: $gpu"

Write-Host "`n=== 2. INSTALL FOOTPRINT COMPARISON ==="
$aetherSizeBytes = (Get-Item $cli, $daemon, "$PSScriptRoot\..\ui\dist\index.html" | Measure-Object -Property Length -Sum).Sum
$aetherSizeMb = [math]::Round($aetherSizeBytes / 1MB, 2)
$mumuDir = "C:\Program Files\Netease\MuMuPlayer"
$mumuSizeMb = $null
if (Test-Path $mumuDir) {
    $mumuBytes = (Get-ChildItem $mumuDir -Recurse -File -ErrorAction SilentlyContinue | Measure-Object -Property Length -Sum).Sum
    $mumuSizeMb = [math]::Round($mumuBytes / 1MB, 2)
}
Write-Host "AetherDroid core footprint: $aetherSizeMb MB | MuMuPlayer install footprint: $mumuSizeMb MB"

Write-Host "`n=== 3. AETHERDROID NATIVE MICROBENCHMARKS ($Runs runs) ==="
$benchRaw = & $cli bench --runs $Runs | ConvertFrom-Json
$whpxRaw = & $cli whpx-test --iterations $Runs | ConvertFrom-Json

Write-Host "`n=== 4. LIVE DAEMON RSS & API LATENCY (EPHEMERAL PORT) ==="
$tmpData = Join-Path $env:TEMP ("aetherdroid-bench-" + [guid]::NewGuid().ToString("N"))
$port = 47399
$proc = Start-Process -FilePath $daemon -ArgumentList "--data-dir `"$tmpData`" --bind 127.0.0.1 --port $port --ui-dir `"$PSScriptRoot\..\ui\dist`"" -PassThru -WindowStyle Hidden
try {
    Start-Sleep -Milliseconds 600
    $token = (Get-Content (Join-Path $tmpData "api.token") -Raw).Trim()
    $headers = @{ Authorization = "Bearer $token" }

    $health = Invoke-RestMethod "http://127.0.0.1:$port/api/v1/health"
    $hostInfo = Invoke-RestMethod "http://127.0.0.1:$port/api/v1/host" -Headers $headers
    $selftest = Invoke-RestMethod -Method Post "http://127.0.0.1:$port/api/v1/whpx/selftest" -Headers $headers

    # Measure daemon idle RSS & unauthorized rejection
    $unauthStatus = 0
    try { Invoke-WebRequest "http://127.0.0.1:$port/api/v1/host" -ErrorAction Stop | Out-Null } catch { $unauthStatus = [int]$_.Exception.Response.StatusCode }

    $daemonRssMb = [math]::Round((Get-Process -Id $proc.Id).WorkingSet64 / 1MB, 2)
    Write-Host "Daemon idle RSS: $daemonRssMb MB | Unauth HTTP status: $unauthStatus | WHPX API serial: $($selftest.serial_output.Trim())"

    $report = [ordered]@{
        timestamp_utc = (Get-Date).ToUniversalTime().ToString("o")
        host = [ordered]@{
            cpu = $cpu; cores = $cores; logical_cpus = $logical; ram_gb = $ramGb; gpu = $gpu
        }
        footprint_mb = [ordered]@{
            aetherdroid_core = $aetherSizeMb
            mumuplayer_installed = $mumuSizeMb
        }
        aetherdroid_daemon = [ordered]@{
            idle_rss_mb = $daemonRssMb
            unauth_rejected_http = $unauthStatus
            health_status = $health.status
            whpx_selftest_exits = $selftest.vm_exits
            whpx_selftest_halted = $selftest.halted_cleanly
        }
        microbenchmarks = $benchRaw
        whpx_live_test = $whpxRaw
    }
    $report | ConvertTo-Json -Depth 6 | Set-Content -Path $OutJson -Encoding UTF8
    Write-Host "`nSaved benchmark report to $OutJson"
} finally {
    if (-not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Start-Sleep -Milliseconds 150
    try { if ([IO.Directory]::Exists($tmpData)) { [IO.Directory]::Delete($tmpData, $true) } } catch {}
}
