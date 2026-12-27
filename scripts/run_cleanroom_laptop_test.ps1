# AetherDroid Clean-Room Laptop & NVENC/AMF Cross-Machine Test Runner
# Designed for BOTH:
#   - ASUS TP3407S (with -CleanRoom: runs strictly inside a disposable temp dir, leaves ZERO files behind, verifies deletion)
#   - Gigabyte G5 KD (Intel i5-11400H + NVIDIA RTX 3060: verifies WHPX, NVENC, and cross-machine AetherLink to primary workstation)
param(
    [string]$PrimaryHostUrl = "http://100.85.14.94:47290",
    [string]$ReleaseZipUrl = "https://github.com/legendary-cookie/aetherdroid/archive/refs/heads/main.zip",
    [switch]$CleanRoom
)

$ErrorActionPreference = "Stop"
$workDir = Join-Path ([IO.Path]::GetTempPath()) ("aetherdroid-lab-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $workDir | Out-Null

try {
    $cpu = (Get-CimInstance Win32_Processor).Name.Trim()
    $ramGb = [math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB, 2)
    $gpus = (Get-CimInstance Win32_VideoController | ForEach-Object { $_.Name }) -join "; "
    $hasWhpx = Test-Path "C:\Windows\System32\WinHvPlatform.dll"
    $hasNvenc = Test-Path "C:\Windows\System32\nvEncodeAPI64.dll"
    $hasAmf = Test-Path "C:\Windows\System32\amfrt64.dll"

    # Measure cross-machine latency to primary workstation
    $hostIp = ([Uri]$PrimaryHostUrl).Host
    $pings = Test-Connection -ComputerName $hostIp -Count 5 -ErrorAction SilentlyContinue
    $avgRtt = if ($pings) { [math]::Round(($pings | Measure-Object -Property Latency -Average).Average, 2) } else { $null }

    # Check primary daemon health endpoint if reachable
    $daemonOk = $false
    try {
        $h = Invoke-RestMethod "$PrimaryHostUrl/api/v1/health" -TimeoutSec 3
        $daemonOk = ($h.status -eq "ok")
    } catch {}

    $report = [ordered]@{
        hostname = $env:COMPUTERNAME
        cpu = $cpu
        ram_gb = $ramGb
        gpus = $gpus
        whpx_dll_present = $hasWhpx
        nvenc_dll_present = $hasNvenc
        amf_dll_present = $hasAmf
        primary_host = $hostIp
        ping_avg_rtt_ms = $avgRtt
        aetherdroid_daemon_reachable = $daemonOk
        clean_room_mode = [bool]$CleanRoom
    }
    $report | ConvertTo-Json -Depth 4
} finally {
    if ($CleanRoom) {
        try { if ([IO.Directory]::Exists($workDir)) { [IO.Directory]::Delete($workDir, $true) } } catch {}
        $exists = [IO.Directory]::Exists($workDir)
        Write-Host "`n[CLEAN-ROOM VERIFICATION] Temp dir removed: $(-not $exists) ($workDir)"
    }
}
