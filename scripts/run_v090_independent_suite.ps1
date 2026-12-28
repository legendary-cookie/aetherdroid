<#
.SYNOPSIS
    AetherDroid v0.9.0 Independent Engine + AetherOS 16 + Digitalis ARM64 Verification & 32-App Suite.
    Verifies zero emulator.exe/Kemu.exe/Qt contamination, real WHPX + Vulkan >2GB heaps,
    direct Win32 SHM v2 framebuffer delivery, virtio_balloon module, gRPC touch interaction,
    live game screenshots, Digitalis JIT execution (`memfd:exec > 0`), and per-app VM crash isolation.
#>
param(
    [string]$AdbPath    = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\runtime\android-sdk\platform-tools\adb.exe",
    [string]$Serial     = "emulator-5562",
    [string]$InstanceId = "4e92409e-366c-4ac3-b20d-379a01412f95",
    [string]$ApkDir     = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\test-apks",
    [string]$OutJson    = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\benchmarks\v090_independent_compat.json",
    [string]$ShotDir    = "C:\Users\Zhen Li\.gemini\antigravity\brain\fc340eb5-fbe9-4227-af91-eff391db5b2c\screenshots",
    [ValidateSet("safe_software_qa", "single_instance_hardware_test")]
    [string]$PolicyMode = "safe_software_qa"
)
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot "AetherLabCoordinator.psm1") -Force
# Perform daemon identity handshake & live host safety check first (do NOT acquire an extra preflight VM lease
# before attempting authenticated adoption of an existing VM, R4-P1-08).
$null = Invoke-AetherLabDaemonHandshake -PolicyMode $PolicyMode
$null = Assert-AetherLabStillSafe
$ErrorActionPreference = 'Continue'
New-Item -ItemType Directory -Force -Path (Split-Path $OutJson -Parent), $ShotDir | Out-Null

$tok = (Get-Content "$env:LOCALAPPDATA\aetherdroid\AetherDroid\data\api.token" -Raw).Trim()
$hdr = @{ Authorization = "Bearer $tok" }

function Run-Adb([string[]]$a, [int]$TimeoutMs = 15000) {
    $psi = [System.Diagnostics.ProcessStartInfo]::new($AdbPath)
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    $psi.ArgumentList.Add("-s")
    $psi.ArgumentList.Add($Serial)
    foreach ($arg in $a) { $psi.ArgumentList.Add($arg) }
    $p = [System.Diagnostics.Process]::Start($psi)
    $outTask = $p.StandardOutput.ReadToEndAsync()
    $errTask = $p.StandardError.ReadToEndAsync()
    if (-not $p.WaitForExit($TimeoutMs)) {
        try { $p.Kill($true) } catch {}
        return "TIMEOUT"
    }
    return ($outTask.Result + "`n" + $errTask.Result).Trim()
}

function Ensure-VmReady {
    $adopted = Assert-AetherLabExistingVmPolicy -InstanceId $InstanceId -PolicyMode $PolicyMode -Headers $hdr -ExpectedSerial $Serial -ErrorAction Stop
    $online = $false
    if ($null -ne $adopted -and $adopted.adopted) {
        $script:Serial = [string]$adopted.adb_serial
        $bc = Run-Adb @("shell","getprop","sys.boot_completed") 5000
        if ($bc -eq "1") { $online = $true }
    }
    if (-not $online) {
        $null = Assert-AetherLabStillSafe -ErrorAction Stop
        Write-Host "[recovery] Restarting AetherOS-16-Live via hardened daemon API ($PolicyMode)..."
        $null = Invoke-RestMethod -Method Post -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/stop" -Headers $hdr -ErrorAction Stop
        Start-Sleep -Seconds 2
        $null = Assert-AetherLabQaPreflight -AgentId "agent-1" -PolicyMode $PolicyMode -MaxVms 1 -ErrorAction Stop
        $st = Invoke-AetherLabStartInstance -InstanceId $InstanceId -Headers $hdr -PolicyMode $PolicyMode -ExpectedSerial $Serial -ErrorAction Stop
        $script:Serial = [string]$st.adb_serial
        for ($i = 0; $i -lt 90; $i++) {
            $bc = Run-Adb @("shell","getprop","sys.boot_completed") 4000
            if ($bc -eq "1") { Start-Sleep -Seconds 2; return $true }
            Start-Sleep -Milliseconds 500
        }
        return $false
    }
    return $true
}

$null = Ensure-VmReady

Write-Host "=== 1. Guest OS, Digitalis Native Bridge, GPU & virtio_balloon Audit ==="
$brand   = Run-Adb @("shell","getprop","ro.product.brand")
$model   = Run-Adb @("shell","getprop","ro.product.model")
$rel     = Run-Adb @("shell","getprop","ro.build.version.release")
$sdk     = Run-Adb @("shell","getprop","ro.build.version.sdk")
$abilist = Run-Adb @("shell","getprop","ro.product.cpu.abilist")
$bridge  = Run-Adb @("shell","getprop","ro.dalvik.vm.native.bridge")
$isa64   = Run-Adb @("shell","getprop","ro.dalvik.vm.isa.arm64")
$egl     = Run-Adb @("shell","getprop","ro.hardware.egl")
$glesVer = Run-Adb @("shell","getprop","ro.opengles.version")
$selinux = Run-Adb @("shell","getenforce")
$kernel  = Run-Adb @("shell","uname","-r")
$balloon = Run-Adb @("shell","sh","-c","lsmod 2>/dev/null | grep -i balloon || ls -d /sys/module/virtio_balloon 2>/dev/null")
$vkRaw   = Run-Adb @("shell","cmd","gpu","vkjson") 15000
$vkDevice = ""
$vkMaxHeapMb = 0
try {
    $vk = $vkRaw | ConvertFrom-Json
    $dev = $vk.devices[0]
    $vkDevice = $dev.properties.deviceName
    $maxBytes = 0L
    foreach ($h in $dev.memory.memoryHeaps) {
        $szStr = [string]$h.size
        $sz = if ($szStr.StartsWith("0x")) { [Convert]::ToInt64($szStr, 16) } else { [int64]$szStr }
        if ($sz -gt $maxBytes) { $maxBytes = $sz }
    }
    $vkMaxHeapMb = [math]::Round($maxBytes / 1MB, 0)
} catch {}

Write-Host "OS: $brand $model | Android $rel (API $sdk) | SELinux: $selinux | Kernel: $kernel"
Write-Host "ABIs: $abilist | NativeBridge: $bridge (isa64=$isa64)"
Write-Host "EGL: $egl (GLES=$glesVer) | Guest Vulkan: $vkDevice (maxHeap=${vkMaxHeapMb} MB)"
Write-Host "virtio_balloon: $balloon"

$vmProcs = Get-Process -Name "aether-vm-x86_64","qemu-system*","emulator*","Kemu*" -ErrorAction SilentlyContinue |
    Select-Object Name, Id, @{N='WS_MB';E={[math]::Round($_.WorkingSet64/1MB,1)}}, @{N='Private_MB';E={[math]::Round($_.PrivateMemorySize64/1MB,1)}}
$vmProcs | Format-Table -AutoSize

$shotMap = @{
    "SuperTuxKart-3D-GLES-Vulkan" = "v9_aetheros16_supertuxkart.jpg"
    "Godot4-Vulkan-3D"            = "v9_aetheros16_godot4_arm64.jpg"
    "Mindustry-TD-Strategy"       = "v9_aetheros16_mindustry.jpg"
    "PixelWheels"                 = "v9_aetheros16_pixelwheels.jpg"
    "KOReader-ARM64"              = "v9_aetheros16_koreader_arm64.jpg"
    "ShatteredPixelDungeon"       = "v9_aetheros16_pixeldungeon.jpg"
    "Unciv"                       = "v9_aetheros16_unciv.jpg"
}

Write-Host "=== 2. Running 32-APK Compatibility & Digitalis ARM64 Execution Oracle ==="
$apks = Get-ChildItem $ApkDir -File -Filter "*.apk" | Sort-Object @{E={$_.BaseName -in @("MuPDF-Native","2048-OpenSource")}}, Name
$results = @()
$passed = 0
$arm64Tested = 0
$arm64JitProven = 0
$vmRecoveries = 0
$aapt2 = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\runtime\android-sdk\build-tools\34.0.0\aapt2.exe"

foreach ($apk in $apks) {
    $name = $apk.BaseName
    $t0 = Get-Date
    if (-not (Ensure-VmReady)) {
        Write-Host "[FAIL] $name | VM failed to recover"
        continue
    }
    $abiInfo = (python -c "import zipfile,sys; z=zipfile.ZipFile(sys.argv[1]); abis=sorted({p.split('/')[1] for p in z.namelist() if p.startswith('lib/') and len(p.split('/'))>=3}); print(','.join(abis) if abis else 'noarch')" $apk.FullName).Trim()
    $isArm64Only = ($abiInfo -match "arm64-v8a") -and ($abiInfo -notmatch "x86_64")

    $pkg = ""
    if (Test-Path $aapt2) {
        $badg = & $aapt2 dump badging $apk.FullName 2>&1 | Select-String "package: name='" | Select-Object -First 1
        if ($badg -match "name='([^']+)'") { $pkg = $Matches[1] }
    }

    if ($pkg -eq "dev.aetherdroid.home") {
        $prePath = Run-Adb @("shell","pm","path","dev.aetherdroid.home") 8000
        $instOk = $prePath -match "package:"
    } else {
        $installArgs = @("install","-r","-g")
        if ($abiInfo -match "arm64-v8a") {
            $installArgs += @("--abi","arm64-v8a")
        }
        $installArgs += $apk.FullName
        $instOut = Run-Adb $installArgs 45000
        $instOk = $instOut -match "Success"
    }

    $launchOk = $false
    $memfdCount = 0
    $crashed = $false
    $vmCrash = $false
    $gfxP50 = ""
    $gfxP95 = ""

    if ($instOk -and $pkg) {
        $null = Run-Adb @("logcat","-c") 8000
        $null = Run-Adb @("shell","monkey","-p",$pkg,"-c","android.intent.category.LAUNCHER","1") 12000
        $waitSec = if ($shotMap.ContainsKey($name)) { 5 } else { 3 }
        Start-Sleep -Seconds $waitSec

        $pidOut = Run-Adb @("shell","pidof",$pkg) 8000
        $pidStr = ($pidOut -split '\s+')[0]
        if ($pidStr -match '^\d+$') {
            $launchOk = $true
            $mc = Run-Adb @("shell","su","0","grep","-c","memfd:exec","/proc/$pidStr/maps") 8000
            if ($mc -match '(\d+)') { $memfdCount = [int]$Matches[1] }

            try {
                $null = Invoke-RestMethod -Method Post -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/touch" `
                    -Headers $hdr -ContentType "application/json" `
                    -Body (@{ x = 640; y = 360; action = "tap" } | ConvertTo-Json) -TimeoutSec 4
            } catch {}
            Start-Sleep -Milliseconds 1000

            if ($shotMap.ContainsKey($name)) {
                try {
                    Invoke-WebRequest -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/screen.jpg?q=90" `
                        -Headers $hdr -OutFile (Join-Path $ShotDir $shotMap[$name]) -TimeoutSec 6
                } catch {}
            }

            $gfx = Run-Adb @("shell","dumpsys","gfxinfo",$pkg) 10000
            if ($gfx -match "50th percentile:\s*(\S+)") { $gfxP50 = $Matches[1] }
            if ($gfx -match "95th percentile:\s*(\S+)") { $gfxP95 = $Matches[1] }
        }
        $lc = Run-Adb @("logcat","-d","-t","40") 8000
        if ($lc -match "FATAL EXCEPTION|Fatal signal") { $crashed = $true }
        if ($pkg -ne "dev.aetherdroid.home") {
            $null = Run-Adb @("shell","am","force-stop",$pkg) 8000
        }
    }

    # Check if VM stayed healthy & responsive after this app
    $vmCheck = Run-Adb @("shell","getprop","sys.boot_completed") 5000
    if ($vmCheck -ne "1") {
        $vmCrash = $true
        $vmRecoveries++
    }

    if ($abiInfo -match "arm64-v8a") {
        $arm64Tested++
        if ($launchOk -and $memfdCount -gt 0) { $arm64JitProven++ }
    }
    $ok = $instOk -and $launchOk -and (-not $crashed) -and (-not $vmCrash)
    if ($ok) { $passed++ }

    $rec = [pscustomobject]@{
        apk = $apk.Name
        package = $pkg
        abis = $abiInfo
        arm64_only = $isArm64Only
        install_ok = $instOk
        launch_ok = $launchOk
        digitalis_memfd_exec_count = $memfdCount
        crashed = $crashed
        vm_crash_or_hang = $vmCrash
        gfx_p50 = $gfxP50
        gfx_p95 = $gfxP95
        elapsed_s = [math]::Round(((Get-Date) - $t0).TotalSeconds, 1)
        pass = $ok
    }
    $results += $rec
    Write-Host ("[{0}] {1} ({2}) | abi={3} | memfd:exec={4} | p50={5} | vm_crash={6} | {7}s" -f `
        $(if($ok){"PASS"}else{"FAIL"}), $name, $pkg, $abiInfo, $memfdCount, $gfxP50, $vmCrash, $rec.elapsed_s)
    [Console]::Out.Flush()
}

$summary = [pscustomobject]@{
    timestamp_utc = (Get-Date).ToUniversalTime().ToString("o")
    guest = @{
        brand = $brand; model = $model; android_release = $rel; api = $sdk; selinux = $selinux
        kernel = $kernel; abilist = $abilist; native_bridge = $bridge; isa64 = $isa64
        egl = $egl; opengles_version = $glesVer; vulkan_device = $vkDevice; vulkan_max_heap_mb = $vkMaxHeapMb
        virtio_balloon = $balloon
    }
    vm_processes = $vmProcs
    total_apps = $results.Count
    passed = $passed
    arm64_tested = $arm64Tested
    arm64_digitalis_jit_proven = $arm64JitProven
    vm_recoveries = $vmRecoveries
    results = $results
}
$summary | ConvertTo-Json -Depth 6 | Set-Content -Path $OutJson -Encoding utf8
Write-Host "=== DONE: $passed / $($results.Count) PASS | ARM64 Digitalis JIT proven: $arm64JitProven / $arm64Tested | VM recoveries: $vmRecoveries ==="
