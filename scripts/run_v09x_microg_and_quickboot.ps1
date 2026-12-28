param(
    [string]$InstanceId = "4e92409e-366c-4ac3-b20d-379a01412f95",
    [string]$Serial = "emulator-5562",
    [string]$OutJson = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\benchmarks\v09x_microg_quickboot.json"
)

$ErrorActionPreference = "Continue"
$adb = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\runtime\platform-tools\adb.exe"
$tok = (Get-Content "$env:LOCALAPPDATA\aetherdroid\AetherDroid\data\api.token" -Raw).Trim()
$hdr = @{ Authorization = "Bearer $tok" }
$instAvdDir = Get-ChildItem "$env:LOCALAPPDATA\aetherdroid\AetherDroid\data\instances\$InstanceId\avd" -Filter "*.avd" | Select-Object -First 1 -ExpandProperty FullName

function Wait-Boot {
    param([int]$MaxSec = 70)
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    for ($i = 0; $i -lt ($MaxSec * 4); $i++) {
        $bc = (& $adb -s $Serial shell getprop sys.boot_completed 2>$null | Out-String).Trim()
        if ($bc -eq "1") {
            $sw.Stop()
            return [math]::Round($sw.Elapsed.TotalSeconds, 2)
        }
        Start-Sleep -Milliseconds 250
    }
    $sw.Stop()
    return -1.0
}

function Stop-Clean([int]$TargetPid = 0) {
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    try { Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/stop" -Method Post -Headers $hdr -TimeoutSec 25 | Out-Null } catch {}
    if ($TargetPid -gt 0) {
        for ($i = 0; $i -lt 20; $i++) {
            if (-not (Get-Process -Id $TargetPid -ErrorAction SilentlyContinue)) { break }
            Start-Sleep -Milliseconds 300
        }
        Stop-Process -Id $TargetPid -Force -ErrorAction SilentlyContinue
    }
    $sw.Stop()
    return [math]::Round($sw.Elapsed.TotalSeconds, 2)
}

$report = [ordered]@{
    timestamp_utc = (Get-Date).ToUniversalTime().ToString("o")
    microg = [ordered]@{}
    quickboot = [ordered]@{}
}

Write-Host "================ PART 1: LIVE microG EVALUATION ON AetherOS 16 ================"
# Ensure running
if (-not (Get-Process aether-vm-x86_64 -ErrorAction SilentlyContinue)) {
    $null = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/config" -Method Post -Headers $hdr -ContentType "application/json" -Body '{"graphics":"auto","ram_mb":3072,"vcpus":4,"quickboot_enabled":false}'
    $null = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/start" -Method Post -Headers $hdr
    $null = Wait-Boot -MaxSec 60
}

$gmsApk = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\test-apks\microg\microg-GmsCore.apk"
$fakeApk = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\test-apks\microg\microg-FakeStore.apk"

$rGms = (& $adb -s $Serial install -r -g $gmsApk 2>&1 | Out-String).Trim()
$rFake = (& $adb -s $Serial install -r -g $fakeApk 2>&1 | Out-String).Trim()
Write-Host "Install microG GmsCore: $rGms"
Write-Host "Install microG FakeStore: $rFake"

$spoofPerm = (& $adb -s $Serial shell "pm list permissions | grep -i FAKE_PACKAGE_SIGNATURE" 2>&1 | Out-String).Trim()
$gmsLaunch = (& $adb -s $Serial shell am start -n "com.google.android.gms/org.microg.gms.ui.SettingsActivity" 2>&1 | Out-String).Trim()
Start-Sleep -Seconds 3
$gmsPid = (& $adb -s $Serial shell pidof com.google.android.gms 2>$null | Out-String).Trim()
$gmsInfo = (& $adb -s $Serial shell "dumpsys package com.google.android.gms | grep -E 'versionName|signing|FAKE_PACKAGE_SIGNATURE|granted=' | head -n 15" 2>&1 | Out-String).Trim()

$ssPath = "C:\Users\Zhen Li\.gemini\antigravity\brain\fc340eb5-fbe9-4227-af91-eff391db5b2c\screenshots\v09x_microg_settings.jpg"
try { Invoke-WebRequest -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/screen.jpg" -Headers $hdr -OutFile $ssPath -TimeoutSec 6 } catch {}

# Clean uninstall and verify post-uninstall package absence (never hardcode $true, P1-10)
$uFakeOut = (& $adb -s $Serial uninstall com.android.vending 2>&1 | Out-String).Trim()
$uFakeExit = $LASTEXITCODE
$uGmsOut = (& $adb -s $Serial uninstall com.google.android.gms 2>&1 | Out-String).Trim()
$uGmsExit = $LASTEXITCODE
$postGmsPath = (& $adb -s $Serial shell pm path com.google.android.gms 2>$null | Out-String).Trim()
$postVendPath = (& $adb -s $Serial shell pm path com.android.vending 2>$null | Out-String).Trim()
$cleanUninstalled = ($uFakeExit -eq 0 -and $uGmsExit -eq 0 -and [string]::IsNullOrWhiteSpace($postGmsPath) -and [string]::IsNullOrWhiteSpace($postVendPath))

$report.microg = [ordered]@{
    gmscore_install = $rGms
    fakestore_install = $rFake
    signature_spoofing_permission_present = [bool]($spoofPerm -match "FAKE_PACKAGE_SIGNATURE")
    gmscore_launch_output = $gmsLaunch
    gmscore_running_pid = $gmsPid
    gmscore_package_excerpt = $gmsInfo
    screenshot = $ssPath
    uninstall_fakestore_output = $uFakeOut
    uninstall_gmscore_output = $uGmsOut
    cleanly_uninstalled = $cleanUninstalled
}

Write-Host "`n================ PART 2: SAFE RAM-STATE QUICKBOOT BENCHMARK ================"
$null = Stop-Clean
Start-Sleep -Seconds 1

# Enable Quickboot + clear any prior default_boot so we measure clean cold -> save -> warm1 -> warm2 -> crash-fallback!
Remove-Item (Join-Path $instAvdDir "snapshots\default_boot") -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item (Join-Path $instAvdDir "aether-quickboot-fingerprint.txt"), (Join-Path $instAvdDir ".aether-quickboot-in-progress") -Force -ErrorAction SilentlyContinue

$null = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/config" -Method Post -Headers $hdr -ContentType "application/json" -Body '{"graphics":"auto","ram_mb":3072,"vcpus":4,"quickboot_enabled":true}'

# 1. Cold boot #1 (builds RAM snapshot on clean stop)
Write-Host "1. Cold boot with quickboot_enabled=true..."
$null = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/start" -Method Post -Headers $hdr
$cold1Sec = Wait-Boot -MaxSec 70
Write-Host "  Cold Boot #1: ${cold1Sec}s"
# Write persistence marker to /data/local/tmp/qb_marker.txt
$markerVal = "AETHER_QB_PERSIST_$(Get-Date -Format 'yyyyMMddHHmmss')"
& $adb -s $Serial shell "echo $markerVal > /data/local/tmp/qb_marker.txt && sync"
Start-Sleep -Seconds 2
$stop1Sec = Stop-Clean
$snapExists = Test-Path (Join-Path $instAvdDir "snapshots\default_boot")
$snapFiles = @(Get-ChildItem (Join-Path $instAvdDir "snapshots\default_boot") -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Name)
$snapSizeMb = [math]::Round(((Get-ChildItem (Join-Path $instAvdDir "snapshots\default_boot") -Recurse -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum) / 1MB, 1)
$sentinelCleared = -not (Test-Path (Join-Path $instAvdDir ".aether-quickboot-in-progress"))
Write-Host "  Stop & Save: ${stop1Sec}s | default_boot exists=$snapExists (${snapSizeMb} MB, files=$($snapFiles -join ',')) | sentinel_cleared=$sentinelCleared"

# 2. Warm Resume #1
Write-Host "2. Quickboot Warm Resume #1..."
Start-Sleep -Seconds 1
$null = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/start" -Method Post -Headers $hdr
$warm1Sec = Wait-Boot -MaxSec 60
$markerRead1 = (& $adb -s $Serial shell cat /data/local/tmp/qb_marker.txt 2>$null | Out-String).Trim()
$uptime1 = (& $adb -s $Serial shell cat /proc/uptime 2>$null | Out-String).Trim()
Write-Host "  Warm Resume #1: ${warm1Sec}s | marker_match=$($markerRead1 -eq $markerVal) | guest_uptime=$uptime1"
$stop2Sec = Stop-Clean

# 3. Warm Resume #2
Write-Host "3. Quickboot Warm Resume #2..."
Start-Sleep -Seconds 1
$st3 = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/start" -Method Post -Headers $hdr
$warm2Sec = Wait-Boot -MaxSec 60
$markerRead2 = (& $adb -s $Serial shell cat /data/local/tmp/qb_marker.txt 2>$null | Out-String).Trim()
Write-Host "  Warm Resume #2: ${warm2Sec}s | marker_match=$($markerRead2 -eq $markerVal)"

# 4. Simulated crash-sentinel fallback safety test (kill ONLY our VM PID abruptly -> sentinel remains -> next boot MUST auto-invalidate stale snapshot and cold-boot cleanly!)
Write-Host "4. Testing crash-sentinel invalidation & safe cold-boot fallback..."
if ($st3.pid) { Stop-Process -Id ([int]$st3.pid) -Force -ErrorAction SilentlyContinue }
Start-Sleep -Seconds 2
$sentinelPresentAfterCrash = Test-Path (Join-Path $instAvdDir ".aether-quickboot-in-progress")
$null = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/start" -Method Post -Headers $hdr
$fallbackSec = Wait-Boot -MaxSec 70
$markerRead3 = (& $adb -s $Serial shell cat /data/local/tmp/qb_marker.txt 2>$null | Out-String).Trim()
Write-Host "  Crash sentinel detected=$sentinelPresentAfterCrash | Safe cold-boot recovery=${fallbackSec}s | userdata_preserved=$($markerRead3 -eq $markerVal)"

# Restore quickboot_enabled=false default and clean stop
$null = Stop-Clean
$null = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/config" -Method Post -Headers $hdr -ContentType "application/json" -Body '{"quickboot_enabled":false}'

$report.quickboot = [ordered]@{
    cold_boot_sec = $cold1Sec
    save_stop_sec = $stop1Sec
    snapshot_created = $snapExists
    snapshot_size_mb = $snapSizeMb
    snapshot_files = $snapFiles
    sentinel_cleared_on_clean_stop = $sentinelCleared
    warm_resume_1_sec = $warm1Sec
    warm_resume_1_marker_ok = ($markerRead1 -eq $markerVal)
    warm_resume_1_guest_uptime = $uptime1
    warm_resume_2_sec = $warm2Sec
    warm_resume_2_marker_ok = ($markerRead2 -eq $markerVal)
    crash_sentinel_detected = $sentinelPresentAfterCrash
    crash_fallback_cold_boot_sec = $fallbackSec
    crash_fallback_userdata_ok = ($markerRead3 -eq $markerVal)
}

$report | ConvertTo-Json -Depth 6 | Set-Content -Path $OutJson -Encoding UTF8
Write-Host "`nSaved microG + Quickboot report to $OutJson"
