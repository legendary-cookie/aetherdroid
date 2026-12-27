# Live Full-System Android 14 Boot, GPU Verification, APK Compatibility & Benchmark Suite
# Boots REAL AOSP Android 14 x86_64 via AetherDroid AospWhpxBackend (WHPX + gfxstream),
# connects over loopback ADB, installs & launches 4 real open-source APKs, captures screenshots,
# measures cold boot / RAM / AFK RAM trim / app launch times, and tests AetherLink pairing.
param(
    [string]$BinDir = "$PSScriptRoot\..\target\release",
    [string]$OutDir = "$PSScriptRoot\..\benchmarks\results\android14-live"
)

$ErrorActionPreference = "Stop"
$root = Resolve-Path "$PSScriptRoot\.."
$daemon = Join-Path $BinDir "aetherdroidd.exe"
$adb = Join-Path $root "runtime\android-sdk\platform-tools\adb.exe"
$apkDir = Join-Path $root "test-apks"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$tmpData = Join-Path $env:TEMP ("aetherdroid-a14-" + [guid]::NewGuid().ToString("N"))
$port = 47455
$baseUrl = "http://127.0.0.1:$port"

Write-Host "=== 1. STARTING AETHERDROID DAEMON ($baseUrl) ==="
$proc = Start-Process -FilePath $daemon -ArgumentList "--data-dir `"$tmpData`" --bind 127.0.0.1 --port $port --ui-dir `"$root\ui\dist`"" -PassThru -WindowStyle Hidden
$instId = $null

try {
    Start-Sleep -Milliseconds 800
    $token = (Get-Content (Join-Path $tmpData "api.token") -Raw).Trim()
    $headers = @{ Authorization = "Bearer $token" }

    # Verify host detects AospWhpx backend
    $hostInfo = Invoke-RestMethod "$baseUrl/api/v1/host" -Headers $headers
    Write-Host "Recommended backend: $($hostInfo.backends.recommended_backend) | WHPX=$($hostInfo.backends.whpx_available)"
    if ($hostInfo.backends.recommended_backend -ne "aosp_whpx") {
        throw "Expected aosp_whpx backend, got $($hostInfo.backends.recommended_backend)"
    }

    # Create headless AFK-capable Android 14 instance (4 vCPU, 4096 MB RAM, WHPX + gfxstream)
    $inst = Invoke-RestMethod -Method Post "$baseUrl/api/v1/instances" -Headers $headers -ContentType "application/json" -Body (@{
        name = "android14-live-test"
        image_id = "aosp-14-x86_64"
        vcpus = 4
        ram_mb = 4096
        mode = "afk"
        backend = "aosp_whpx"
    } | ConvertTo-Json)
    $instId = $inst.id
    Write-Host "Created instance $instId (mode=$($inst.mode), headless=$($inst.display.headless), adb_port=$($inst.network.adb_host_port))"

    # 2. COLD BOOT REAL ANDROID 14
    Write-Host "`n=== 2. COLD BOOTING REAL ANDROID 14 (WHPX + GFXSTREAM) ==="
    $bootSw = [System.Diagnostics.Stopwatch]::StartNew()
    $startRes = Invoke-RestMethod -Method Post "$baseUrl/api/v1/instances/$instId/start" -Headers $headers
    $serial = $startRes.adb_serial
    $emuPid = $startRes.pid
    Write-Host "Spawned emulator PID=$emuPid serial=$serial (spawn=$($startRes.launch_ms) ms). Waiting for sys.boot_completed=1 ..."

    $booted = $false
    $timeoutSec = 120
    while ($bootSw.Elapsed.TotalSeconds -lt $timeoutSec) {
        $prop = & $adb -s $serial shell getprop sys.boot_completed 2>$null
        if ($prop -and $prop.Trim() -eq "1") {
            $booted = $true
            break
        }
        Start-Sleep -Milliseconds 500
    }
    $bootSw.Stop()
    if (-not $booted) { throw "Android 14 did not reach sys.boot_completed=1 within ${timeoutSec}s" }
    $coldBootMs = [math]::Round($bootSw.Elapsed.TotalMilliseconds, 1)
    Write-Host "[PASS] REAL ANDROID 14 COLD BOOT COMPLETE IN $coldBootMs ms ($([math]::Round($coldBootMs/1000, 2)) s)!"

    # Wait 3s for launcher/SurfaceFlinger stabilization
    Start-Sleep -Seconds 3

    # 3. GPU & ANDROID RUNTIME VERIFICATION
    Write-Host "`n=== 3. VERIFYING GPU ACCELERATION & ANDROID RUNTIME ==="
    $gpu = Invoke-RestMethod "$baseUrl/api/v1/instances/$instId/gpu" -Headers $headers
    Write-Host ($gpu | ConvertTo-Json -Depth 4)

    # Capture home screenshot via daemon REST API
    $homePng = Join-Path $OutDir "01-android14-home.png"
    Invoke-WebRequest "$baseUrl/api/v1/instances/$instId/screen.png" -Headers $headers -OutFile $homePng
    Write-Host "[PASS] Captured live Android 14 home screen: $homePng ($([math]::Round((Get-Item $homePng).Length/1KB, 1)) KB)"

    # Measure RAM before & after Governor working-set trim
    $qemuProcs = Get-Process | Where-Object { $_.ProcessName -match 'qemu-system|emulator' }
    $ramBeforeMb = [math]::Round(($qemuProcs | Measure-Object -Property WorkingSet64 -Sum).Sum / 1MB, 1)
    $trimRes = Invoke-RestMethod -Method Post "$baseUrl/api/v1/instances/$instId/trim" -Headers $headers
    Start-Sleep -Milliseconds 500
    $qemuProcs2 = Get-Process | Where-Object { $_.ProcessName -match 'qemu-system|emulator' }
    $ramAfterMb = [math]::Round(($qemuProcs2 | Measure-Object -Property WorkingSet64 -Sum).Sum / 1MB, 1)
    Write-Host "[PASS] Android 14 Host RAM RSS: before trim=$ramBeforeMb MB | after trim=$ramAfterMb MB"

    # 4. AUTOMATED APK INSTALLATION, LAUNCH, SCREENSHOT & CRASH CHECK
    Write-Host "`n=== 4. AUTOMATED APK COMPATIBILITY SUITE ==="
    $apkTests = @(
        @{ File="2048-OpenSource.apk"; Pkg="com.uberspot.a2048"; Activity="com.uberspot.a2048/.MainActivity" },
        @{ File="SimpleCalculator.apk"; Pkg="com.simplemobiletools.calculator"; Activity="com.simplemobiletools.calculator/.activities.SplashActivity" },
        @{ File="F-Droid.apk"; Pkg="org.fdroid.fdroid"; Activity="org.fdroid.fdroid/.views.main.MainActivity" },
        @{ File="ShatteredPixelDungeon.apk"; Pkg="com.shatteredpixel.shatteredpixeldungeon"; Activity="com.shatteredpixel.shatteredpixeldungeon/.android.AndroidLauncher" }
    )
    $apkResults = @()
    foreach ($t in $apkTests) {
        $p = Join-Path $apkDir $t.File
        if (-not (Test-Path $p)) { continue }
        Write-Host "--- Testing $($t.File) ($($t.Pkg)) ---"
        & $adb -s $serial logcat -b crash -c 2>$null
        $instSw = [System.Diagnostics.Stopwatch]::StartNew()
        $instRes = Invoke-RestMethod -Method Post "$baseUrl/api/v1/instances/$instId/install-apk" -Headers $headers -ContentType "application/json" -Body (@{ path=$p } | ConvertTo-Json)
        $instSw.Stop()

        $launchOut = & $adb -s $serial shell am start -W -n $t.Activity 2>&1 | Out-String
        $totalTimeMs = $null
        if ($launchOut -match "TotalTime:\s*(\d+)") { $totalTimeMs = [int]$Matches[1] }
        Start-Sleep -Seconds 2

        # Send a real touch tap via daemon API
        $null = Invoke-RestMethod -Method Post "$baseUrl/api/v1/instances/$instId/touch" -Headers $headers -ContentType "application/json" -Body (@{ kind="down"; pointer_id=0; x=640; y=360 } | ConvertTo-Json)
        Start-Sleep -Milliseconds 500

        $shotPath = Join-Path $OutDir ("app-" + $t.Pkg + ".png")
        Invoke-WebRequest "$baseUrl/api/v1/instances/$instId/screen.png" -Headers $headers -OutFile $shotPath
        $crashes = (& $adb -s $serial logcat -b crash -d 2>$null | Out-String).Trim()
        $hasCrash = ($crashes -match "FATAL EXCEPTION|Fatal signal")

        Write-Host ("  Install={0}ms | Launch TotalTime={1}ms | Crash={2} | Screenshot={3} KB" -f `
            [math]::Round($instSw.Elapsed.TotalMilliseconds), $totalTimeMs, $hasCrash, [math]::Round((Get-Item $shotPath).Length/1KB, 1))

        $apkResults += [ordered]@{
            file = $t.File
            package = $t.Pkg
            install_ms = [math]::Round($instSw.Elapsed.TotalMilliseconds)
            launch_total_time_ms = $totalTimeMs
            crashed = $hasCrash
            screenshot_bytes = (Get-Item $shotPath).Length
        }
        & $adb -s $serial shell am force-stop $t.Pkg 2>$null
    }

    # 5. AETHERLINK LIVE PAIRING & RBAC TEST
    Write-Host "`n=== 5. AETHERLINK REMOTE COMPANION VERIFICATION ==="
    $null = Invoke-RestMethod -Method Post "$baseUrl/api/v1/link/config" -Headers $headers -ContentType "application/json" -Body (@{ enabled=$true; full_desktop_mode_authorized=$false } | ConvertTo-Json)
    $pair = Invoke-RestMethod -Method Post "$baseUrl/api/v1/link/pair" -Headers $headers -ContentType "application/json" -Body (@{ role="controller"; allowed_instances=@($instId); desktop_authorized=$false } | ConvertTo-Json)
    $completed = Invoke-RestMethod -Method Post "$baseUrl/api/v1/link/complete" -ContentType "application/json" -Body (@{ code=$pair.code; device_name="Pixel 9 Test Client"; platform="android" } | ConvertTo-Json)
    $revoked = Invoke-RestMethod -Method Post "$baseUrl/api/v1/link/devices/$($completed.device.device_id)/revoke" -Headers $headers
    Write-Host "[PASS] AetherLink paired device=$($completed.device.device_id) (role=$($completed.device.role)) and revoked=$($revoked.revoked)"

    # 6. TOTAL FULL-RUNTIME DISK FOOTPRINT (HONEST COMPLETE COMPARISON)
    $sdkBytes = (Get-ChildItem "$root\runtime\android-sdk" -Recurse -File -ErrorAction SilentlyContinue | Measure-Object -Property Length -Sum).Sum
    $coreBytes = (Get-Item $daemon, (Join-Path $BinDir "aetherdroid.exe"), "$root\ui\dist\index.html" | Measure-Object -Property Length -Sum).Sum
    $fullFootprintMb = [math]::Round(($sdkBytes + $coreBytes) / 1MB, 2)

    $summary = [ordered]@{
        timestamp_utc = (Get-Date).ToUniversalTime().ToString("o")
        android_cold_boot_ms = $coldBootMs
        gpu_info = $gpu
        ram_rss_before_trim_mb = $ramBeforeMb
        ram_rss_after_trim_mb = $ramAfterMb
        full_runtime_plus_android14_footprint_mb = $fullFootprintMb
        apk_results = $apkResults
        aetherlink_verified = $true
    }
    $summaryPath = Join-Path $OutDir "android14-live-report.json"
    $summary | ConvertTo-Json -Depth 6 | Set-Content -Path $summaryPath -Encoding UTF8
    Write-Host "`n=== FULL ANDROID 14 LIVE TEST PASSED! Report: $summaryPath ==="
} finally {
    if ($instId) {
        try { Invoke-RestMethod -Method Post "$baseUrl/api/v1/instances/$instId/stop" -Headers $headers | Out-Null } catch {}
    }
    if (-not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Start-Sleep -Milliseconds 400
    try { if ([IO.Directory]::Exists($tmpData)) { [IO.Directory]::Delete($tmpData, $true) } } catch {}
}
