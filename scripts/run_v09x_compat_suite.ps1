param(
    [string]$InstanceId = "4e92409e-366c-4ac3-b20d-379a01412f95",
    [string]$Serial = "",
    [string]$ApkDir = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\test-apks",
    [string]$OutJson = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\benchmarks\v09x_compat_results.json",
    [string]$ShotsDir = "C:\Users\Zhen Li\.gemini\antigravity\brain\fc340eb5-fbe9-4227-af91-eff391db5b2c\screenshots\v09x_compat",
    [int]$MaxApps = 100,
    [ValidateSet("safe_software_qa", "single_instance_hardware_test")]
    [string]$PolicyMode = "safe_software_qa"
)

$ErrorActionPreference = "Stop"
Import-Module (Join-Path $PSScriptRoot "AetherLabCoordinator.psm1") -Force
# Handshake + live safety check first so adopting an existing VM isn't blocked by an extra preflight lease (R4-P1-08).
$null = Invoke-AetherLabDaemonHandshake -PolicyMode $PolicyMode
$null = Assert-AetherLabStillSafe
$ErrorActionPreference = "Continue"
Add-Type -AssemblyName System.IO.Compression.FileSystem

$adb = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\runtime\platform-tools\adb.exe"
$aapt = Get-ChildItem "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\runtime\android-sdk\build-tools" -Recurse -Filter "aapt2.exe" -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty FullName
$tok = (Get-Content "$env:LOCALAPPDATA\aetherdroid\AetherDroid\data\api.token" -Raw).Trim()
$hdr = @{ Authorization = "Bearer $tok" }

# Authoritatively bind `$Serial` and `$TargetAdbPort` from daemon `InstanceView` response
# (`config.id` / `config.network.adb_host_port`) by explicitly enumerating the REST JSON array
# via `ForEach-Object` (avoiding PowerShell single-collection wrapping) and requiring EXACTLY 1 match (R3-P1-02).
$rawInsts = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances" -Headers $hdr -TimeoutSec 8
$allInsts = New-Object System.Collections.ArrayList
foreach ($item in $rawInsts) {
    if ($item -is [System.Collections.IEnumerable] -and -not ($item -is [string]) -and -not ($item -is [System.Collections.IDictionary])) {
        foreach ($sub in $item) { [void]$allInsts.Add($sub) }
    } elseif ($null -ne $item) {
        [void]$allInsts.Add($item)
    }
}
$matchingInsts = @($allInsts | Where-Object { $null -ne $_.config -and $_.config.id -eq $InstanceId })
if ($matchingInsts.Count -ne 1) {
    throw "Expected exactly 1 daemon instance matching $InstanceId (found $($matchingInsts.Count)); refusing to target unverified serial '$Serial'."
}
$targetInst = $matchingInsts[0]
if (-not $targetInst.config.network -or -not $targetInst.config.network.adb_host_port) {
    throw "Instance $InstanceId lacks network.adb_host_port in daemon configuration; refusing to target unverified serial '$Serial'."
}
$TargetAdbPort = [int]$targetInst.config.network.adb_host_port
$DerivedSerial = "emulator-$TargetAdbPort"
if (-not [string]::IsNullOrWhiteSpace($Serial) -and $Serial -ne $DerivedSerial) {
    throw "Supplied -Serial '$Serial' does not match daemon-configured serial '$DerivedSerial' for instance $InstanceId."
}
$Serial = $DerivedSerial

New-Item -ItemType Directory -Force -Path (Split-Path $OutJson), $ShotsDir | Out-Null

# Keep core gaming showcase apps installed; uninstall other test APKs after validation to preserve userdata space
$keepInstalled = @(
    "io.anuke.mindustry", "com.agateau.tinywheels.android", "org.supertuxkart.stk",
    "com.shatteredpixel.shatteredpixeldungeon", "com.unciv.app", "org.ppsspp.ppsspp",
    "com.uberspot.a2048", "com.artifex.mupdf.viewer.app", "org.koreader.launcher.fdroid"
)
$captureShots = @(
    "PPSSPP", "Luanti", "Anuto", "Kodi", "Mindustry", "SuperTuxKart", "Godot4",
    "PixelWheels", "2048-OpenSource", "MuPDF-Native", "Fennec", "VectorPinball",
    "LibreOffice", "AndorsTrail", "Lemuroid", "ShatteredPixelDungeon"
)
# Skip legacy GitHub-signed Termux.apk / TermuxAPI-Dev.apk mismatch pair when matching F-Droid pair exists
$skipNames = @("Termux.apk", "TermuxAPI-Dev.apk")

function Get-ApkMeta {
    param([string]$Path)
    $abis = New-Object System.Collections.Generic.HashSet[string]
    $hasNative = $false
    try {
        $z = [System.IO.Compression.ZipFile]::OpenRead($Path)
        foreach ($e in $z.Entries) {
            if ($e.FullName -match '^lib/([^/]+)/.+\.so$') {
                $null = $abis.Add($Matches[1])
                $hasNative = $true
            }
        }
        $z.Dispose()
    } catch {}

    $abiList = @($abis | Sort-Object)
    $abiClass = if (-not $hasNative) {
        "DEX-Only"
    } elseif ($abiList -contains "x86_64") {
        "x86_64-Native"
    } elseif (($abiList -contains "arm64-v8a") -and ($abiList -contains "armeabi-v7a")) {
        "ARM-Mixed"
    } elseif ($abiList -contains "arm64-v8a") {
        "ARM64-Only"
    } elseif ($abiList -contains "armeabi-v7a" -or $abiList -contains "armeabi") {
        "ARM32-Only"
    } elseif ($abiList -contains "x86") {
        "x86-32bit"
    } else {
        ($abiList -join ",")
    }

    $pkg = ""
    if ($aapt -and (Test-Path $aapt)) {
        $dump = & $aapt dump packagename $Path 2>$null
        $pkg = ($dump | Out-String).Trim()
    }
    return [pscustomobject]@{
        Package = $pkg
        Abis = $abiList
        AbiClass = $abiClass
    }
}

function Invoke-AdbBounded {
    param([string[]]$ArgList, [int]$TimeoutSec = 15)
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $adb
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    foreach ($a in $ArgList) { $psi.ArgumentList.Add($a) }
    $p = [System.Diagnostics.Process]::Start($psi)
    $outT = $p.StandardOutput.ReadToEndAsync()
    $errT = $p.StandardError.ReadToEndAsync()
    if (-not $p.WaitForExit($TimeoutSec * 1000)) {
        try { $p.Kill() } catch {}
        return [pscustomobject]@{ TimedOut=$true; ExitCode=-1; Stdout=""; Stderr="TIMEOUT" }
    }
    return [pscustomobject]@{
        TimedOut = $false
        ExitCode = $p.ExitCode
        Stdout = $outT.GetAwaiter().GetResult()
        Stderr = $errT.GetAwaiter().GetResult()
    }
}

function Stop-TargetInstanceOnly {
    # Stop ONLY the daemon-owned target instance via daemon HTTP API (never raw Stop-Process, P2-23).
    try { Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/stop" -Method Post -Headers $hdr -TimeoutSec 20 | Out-Null } catch {}
    Start-Sleep -Seconds 2
    $portToken = "-port $TargetAdbPort"
    $stillRunning = @(Get-CimInstance Win32_Process -Filter "Name='aether-vm-x86_64.exe'" -ErrorAction SilentlyContinue | Where-Object {
        $_.CommandLine -and
        $_.CommandLine.IndexOf($InstanceId, [StringComparison]::OrdinalIgnoreCase) -ge 0 -and
        ($_.CommandLine -match "(?:^|\s)$([regex]::Escape($portToken))(?:\s|$)")
    })
    if ($stillRunning.Count -gt 0) {
        throw "[AetherLab FAIL-CLOSED] Target VM for $InstanceId did not exit cleanly after daemon /stop; refusing raw Stop-Process."
    }
}

# Explicit 3-state package inventory helper ("present" | "absent" | "indeterminate") so failed
# ADB/pm queries NEVER authorize destructive uninstallation (R3-P1-03).
function Get-PackagePresence([string]$PkgName) {
    $chkState = Invoke-AdbBounded -ArgList @("-s",$Serial,"get-state") -TimeoutSec 5
    if ($chkState.TimedOut -or $chkState.ExitCode -ne 0 -or $chkState.Stdout.Trim() -ne "device") {
        return "indeterminate"
    }
    $chkPkg = Invoke-AdbBounded -ArgList @("-s",$Serial,"shell","pm","path",$PkgName) -TimeoutSec 6
    if ($chkPkg.TimedOut) { return "indeterminate" }
    $out = $chkPkg.Stdout.Trim()
    $err = $chkPkg.Stderr.Trim()
    if ($chkPkg.ExitCode -eq 0 -and $out -match '(?m)^package:') { return "present" }
    if ($chkPkg.ExitCode -eq 1 -and [string]::IsNullOrWhiteSpace($out) -and [string]::IsNullOrWhiteSpace($err)) { return "absent" }
    return "indeterminate"
}

function Ensure-VmRunning {
    $adopted = Assert-AetherLabExistingVmPolicy -InstanceId $InstanceId -PolicyMode $PolicyMode -Headers $hdr -ExpectedSerial $Serial -ErrorAction Stop
    if ($null -ne $adopted -and $adopted.adopted) {
        $chk = Invoke-AdbBounded -ArgList @("-s",$Serial,"shell","getprop","sys.boot_completed") -TimeoutSec 6
        if (-not $chk.TimedOut -and $chk.ExitCode -eq 0 -and $chk.Stdout.Trim() -eq "1") { return $true }
    }
    $null = Assert-AetherLabStillSafe -ErrorAction Stop
    Write-Host "[Harness] (Re)starting target test instance $InstanceId ($Serial, policy=$PolicyMode)..."
    Stop-TargetInstanceOnly
    Start-Sleep -Seconds 1
    $null = Assert-AetherLabQaPreflight -AgentId "agent-1" -PolicyMode $PolicyMode -MaxVms 1 -RamMbPerVm 3072 -ErrorAction Stop
    $null = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/config" -Method Post -Headers $hdr -ContentType "application/json" -Body '{"graphics":"auto","ram_mb":3072,"vcpus":4,"quickboot_enabled":false}' -ErrorAction Stop
    $stC = Invoke-AetherLabStartInstance -InstanceId $InstanceId -Headers $hdr -PolicyMode $PolicyMode -ExpectedSerial $Serial -ErrorAction Stop
    $script:Serial = [string]$stC.adb_serial
    for ($i = 0; $i -lt 55; $i++) {
        $chk = Invoke-AdbBounded -ArgList @("-s",$Serial,"shell","getprop","sys.boot_completed") -TimeoutSec 5
        if (-not $chk.TimedOut -and $chk.ExitCode -eq 0 -and $chk.Stdout.Trim() -eq "1") {
            Invoke-AdbBounded -ArgList @("-s",$Serial,"shell","wm","dismiss-keyguard") -TimeoutSec 5 | Out-Null
            Start-Sleep -Seconds 2
            return $true
        }
        Start-Sleep -Seconds 1
    }
    return $false
}

if (-not (Ensure-VmRunning)) {
    Write-Error "Failed to boot AetherOS-16-Live!"
    exit 1
}

# Capture system baseline metadata
$uname = (Invoke-AdbBounded -ArgList @("-s",$Serial,"shell","uname","-r") -TimeoutSec 5).Stdout.Trim()
$berb = (Invoke-AdbBounded -ArgList @("-s",$Serial,"shell","getprop","ro.berberis.flags") -TimeoutSec 5).Stdout.Trim()
$selinux = (Invoke-AdbBounded -ArgList @("-s",$Serial,"shell","getenforce") -TimeoutSec 5).Stdout.Trim()
Write-Host "=== Baseline: kernel=$uname | ro.berberis.flags=[$berb] | selinux=$selinux ==="

# Never unconditionally uninstall pre-existing user packages (such as com.termux / com.termux.api) before inventory (R3-P1-03).

$apkFiles = Get-ChildItem $ApkDir -Filter "*.apk" | Where-Object { $skipNames -notcontains $_.Name } | Sort-Object Name
if ($MaxApps -gt 0 -and $apkFiles.Count -gt $MaxApps) {
    $apkFiles = $apkFiles | Select-Object -First $MaxApps
}

# Put Termux-FDroid before TermuxAPI-FDroid so sharedUserId base installs first
$ordered = @()
$termuxMain = $apkFiles | Where-Object { $_.Name -eq "Termux-FDroid.apk" }
$termuxApi = $apkFiles | Where-Object { $_.Name -eq "TermuxAPI-FDroid.apk" }
$rest = $apkFiles | Where-Object { $_.Name -ne "Termux-FDroid.apk" -and $_.Name -ne "TermuxAPI-FDroid.apk" }
if ($termuxMain) { $ordered += $termuxMain }
if ($termuxApi) { $ordered += $termuxApi }
$ordered += $rest

$results = New-Object System.Collections.ArrayList
$idx = 0
$total = $ordered.Count

foreach ($apk in $ordered) {
    $idx++
    $appName = [IO.Path]::GetFileNameWithoutExtension($apk.Name)
    $meta = Get-ApkMeta -Path $apk.FullName
    $pkg = $meta.Package
    $sizeMb = [math]::Round($apk.Length / 1MB, 2)

    $rec = [ordered]@{
        index = $idx
        app = $appName
        apk = $apk.Name
        size_mb = $sizeMb
        package = $pkg
        abi_class = $meta.AbiClass
        abis = $meta.Abis
        install_ok = $false
        install_note = ""
        launch_attempts = 0
        launch_ok = $false
        interacted = $false
        alive_after_input = $false
        app_pid = ""
        digitalis_memfd = 0
        gfx_frames = 0
        gfx_p50_ms = $null
        gfx_p95_ms = $null
        status = "FAIL"
        reason = ""
        screenshot = ""
    }

    if (-not (Ensure-VmRunning)) {
        $rec.reason = "VM unavailable"
        [void]$results.Add([pscustomobject]$rec)
        continue
    }

    # Check if already installed via explicit 3-state probe ("present" | "absent" | "indeterminate"):
    # fail closed on indeterminate queries so pre-existing packages are NEVER destructively removed (R3-P1-03).
    $already = $true
    $safeToUninstall = $false
    if ($pkg) {
        $presence = Get-PackagePresence -PkgName $pkg
        if ($presence -eq "indeterminate") {
            $rec.status = "PROBE_FAILED"
            $rec.reason = "Package preinstall check indeterminate (ADB/pm error or timeout); preserving existing device state"
            Write-Host ("[{0}/{1}] {2} ({3}) -> PROBE_FAILED" -f $idx, $total, $appName, $meta.AbiClass)
            [void]$results.Add([pscustomobject]$rec)
            continue
        }
        if ($presence -eq "present") {
            $already = $true
            $safeToUninstall = $false
        } else {
            $already = $false
            $safeToUninstall = $true
        }
    }

    if ($already) {
        $rec.install_ok = $true
        $rec.install_note = "preinstalled"
    } else {
        $inst = Invoke-AdbBounded -ArgList @("-s",$Serial,"install","-r","-g",$apk.FullName) -TimeoutSec 40
        $combined = ($inst.Stdout + " " + $inst.Stderr).Trim()
        if (-not $inst.TimedOut -and $inst.ExitCode -eq 0 -and $combined -match "Success") {
            $rec.install_ok = $true
            $rec.install_note = "installed"
        } else {
            $rec.install_ok = $false
            if ($combined -match "INSTALL_FAILED_NO_MATCHING_ABIS") {
                $rec.status = "UNSUPPORTED_ABI"
                $rec.reason = "INSTALL_FAILED_NO_MATCHING_ABIS (ARM32-only; AetherOS 16 is 64-bit x86_64+ARM64)"
            } elseif ($combined -match "INSTALL_FAILED_[A-Z0-9_]+") {
                $rec.reason = $Matches[0]
            } else {
                $rec.reason = ($combined -replace "\s+", " ").Substring(0, [Math]::Min(120, ($combined -replace "\s+", " ").Length))
            }
            Write-Host ("[{0}/{1}] {2} ({3}) -> {4}: {5}" -f $idx, $total, $appName, $meta.AbiClass, $rec.status, $rec.reason)
            [void]$results.Add([pscustomobject]$rec)
            continue
        }
    }

    if (-not $pkg) {
        $rec.status = "INSTALL_ONLY"
        $rec.reason = "package name unresolved"
        [void]$results.Add([pscustomobject]$rec)
        continue
    }

    # Reset gfxinfo & launch (2 launches for self-restarting IME HeliBoard, P1-09)
    Invoke-AdbBounded -ArgList @("-s",$Serial,"shell","dumpsys","gfxinfo",$pkg,"reset") -TimeoutSec 5 | Out-Null
    $launches = if ($pkg -eq "helium314.keyboard" -or $pkg -eq "helium314.keyboard.debug") { 2 } else { 1 }
    $rec.launch_attempts = $launches
    $launchCmd = $null
    for ($l = 1; $l -le $launches; $l++) {
        $launchCmd = Invoke-AdbBounded -ArgList @("-s",$Serial,"shell","monkey","-p",$pkg,"-c","android.intent.category.LAUNCHER","1") -TimeoutSec 12
        Start-Sleep -Milliseconds 2500
    }

    if ($launchCmd.Stdout -match "No activities found to run") {
        # Background/service/plugin package (no launcher activity; install verified only, service not exercised, P1-09)
        $rec.launch_ok = $false
        $rec.status = "INSTALLED_NO_LAUNCHER_ACTIVITY"
        $rec.reason = "No launcher activity (install verified only; background service not exercised)"
        Write-Host ("[{0}/{1}] {2} ({3}) -> INSTALLED_NO_LAUNCHER_ACTIVITY" -f $idx, $total, $appName, $meta.AbiClass)
        if ($safeToUninstall -and -not $already -and $keepInstalled -notcontains $pkg -and $pkg -ne "com.termux" -and $pkg -ne "com.termux.api") {
            Invoke-AdbBounded -ArgList @("-s",$Serial,"uninstall",$pkg) -TimeoutSec 12 | Out-Null
        }
        [void]$results.Add([pscustomobject]$rec)
        continue
    }

    # Interact with running app (tap center + swipe) and require zero exit codes (P1-09)
    $tap = Invoke-AdbBounded -ArgList @("-s",$Serial,"shell","input","tap","640","360") -TimeoutSec 6
    Start-Sleep -Milliseconds 400
    $swp = Invoke-AdbBounded -ArgList @("-s",$Serial,"shell","input","swipe","320","360","920","360","150") -TimeoutSec 6
    $rec.interacted = (-not $tap.TimedOut -and $tap.ExitCode -eq 0 -and -not $swp.TimedOut -and $swp.ExitCode -eq 0)
    Start-Sleep -Milliseconds 1200

    # Check VM & app process liveness
    $vmNow = Get-Process aether-vm-x86_64 -ErrorAction SilentlyContinue | Select-Object -First 1
    $pidRes = Invoke-AdbBounded -ArgList @("-s",$Serial,"shell","pidof",$pkg) -TimeoutSec 6
    if (-not $vmNow -or $pidRes.TimedOut) {
        $rec.status = "VM_FAULT"
        $rec.reason = "VM exited or ADB hung after launching $appName"
        Write-Host ("[{0}/{1}] {2} ({3}) -> VM_FAULT!" -f $idx, $total, $appName, $meta.AbiClass)
        [void]$results.Add([pscustomobject]$rec)
        continue
    }

    $appPid = ($pidRes.Stdout.Trim() -split "\s+")[0]
    $rec.app_pid = $appPid
    if ($appPid) {
        $rec.launch_ok = $true
        $rec.alive_after_input = $true
        if ($rec.interacted) {
            $rec.status = "PASS"
        } else {
            $rec.status = "INPUT_FAILED"
            $rec.reason = "App stayed running but touch/swipe input command failed (non-zero exit or timeout)"
        }

        # Check Digitalis translation (memfd:exec)
        $mRes = Invoke-AdbBounded -ArgList @("-s",$Serial,"shell","su 0 grep -c 'memfd:exec' /proc/$appPid/maps 2>/dev/null || grep -c 'memfd:exec' /proc/$appPid/maps 2>/dev/null || echo 0") -TimeoutSec 5
        $mVal = 0
        [int]::TryParse(($mRes.Stdout.Trim() -split "`n")[-1].Trim(), [ref]$mVal) | Out-Null
        $rec.digitalis_memfd = $mVal

        # Sample gfxinfo frame stats
        $gRes = Invoke-AdbBounded -ArgList @("-s",$Serial,"shell","dumpsys","gfxinfo",$pkg) -TimeoutSec 6
        if ($gRes.Stdout -match "Total frames rendered:\s*(\d+)") { $rec.gfx_frames = [int]$Matches[1] }
        if ($gRes.Stdout -match "50th percentile:\s*(\d+)ms") { $rec.gfx_p50_ms = [int]$Matches[1] }
        if ($gRes.Stdout -match "95th percentile:\s*(\d+)ms") { $rec.gfx_p95_ms = [int]$Matches[1] }

        # Capture screenshot for featured games/apps
        $matchShot = $captureShots | Where-Object { $appName -like "*$_*" } | Select-Object -First 1
        if ($matchShot) {
            $shotPath = Join-Path $ShotsDir "$appName.jpg"
            try {
                Invoke-WebRequest -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/screen.jpg" -Headers $hdr -OutFile $shotPath -TimeoutSec 6
                $rec.screenshot = $shotPath
            } catch {}
        }
    } else {
        $rec.status = "CRASH"
        $rec.reason = "Process exited after launch/interaction"
    }

    Write-Host ("[{0}/{1}] {2} ({3}) -> {4} (pid={5}, memfd={6}, frames={7}, p50={8}ms)" -f $idx, $total, $appName, $meta.AbiClass, $rec.status, $rec.app_pid, $rec.digitalis_memfd, $rec.gfx_frames, $rec.gfx_p50_ms)

    # Force-stop & uninstall non-core newly-installed apps to keep userdata clean
    Invoke-AdbBounded -ArgList @("-s",$Serial,"shell","am","force-stop",$pkg) -TimeoutSec 6 | Out-Null
    if ($safeToUninstall -and -not $already -and $keepInstalled -notcontains $pkg -and $pkg -ne "com.termux" -and $pkg -ne "com.termux.api") {
        Invoke-AdbBounded -ArgList @("-s",$Serial,"uninstall",$pkg) -TimeoutSec 12 | Out-Null
    }
    [void]$results.Add([pscustomobject]$rec)
}

$summary = [ordered]@{
    timestamp_utc = (Get-Date).ToUniversalTime().ToString("o")
    kernel = $uname
    ro_berberis_flags = $berb
    selinux = $selinux
    graphics_policy_mode = $PolicyMode
    gpu_mode = if ($PolicyMode -eq "safe_software_qa") { "lavapipe software QA (pinned lvp_icd.json, zero host Vulkan)" } else { "host (-GuestAngle, VK_LOADER_LAYERS_DISABLE=~implicit~)" }
    total_tested = $results.Count
    passed = @($results | Where-Object { $_.status -eq "PASS" }).Count
    installed_no_launcher_activity = @($results | Where-Object { $_.status -eq "INSTALLED_NO_LAUNCHER_ACTIVITY" }).Count
    unsupported_abi = @($results | Where-Object { $_.status -eq "UNSUPPORTED_ABI" }).Count
    crashed = @($results | Where-Object { $_.status -eq "CRASH" }).Count
    vm_fault = @($results | Where-Object { $_.status -eq "VM_FAULT" }).Count
    other_fail = @($results | Where-Object { $_.status -notin @("PASS","INSTALLED_NO_LAUNCHER_ACTIVITY","UNSUPPORTED_ABI","CRASH","VM_FAULT") }).Count
    by_abi = @($results | Group-Object abi_class | ForEach-Object {
        [ordered]@{
            abi_class = $_.Name
            total = $_.Count
            passed = @($_.Group | Where-Object { $_.status -eq "PASS" }).Count
            installed_no_launcher_activity = @($_.Group | Where-Object { $_.status -eq "INSTALLED_NO_LAUNCHER_ACTIVITY" }).Count
            unsupported_abi = @($_.Group | Where-Object { $_.status -eq "UNSUPPORTED_ABI" }).Count
            failed = @($_.Group | Where-Object { $_.status -notin @("PASS","INSTALLED_NO_LAUNCHER_ACTIVITY","UNSUPPORTED_ABI") }).Count
        }
    })
    apps = $results
}

$summary | ConvertTo-Json -Depth 6 | Set-Content -Path $OutJson -Encoding UTF8
Write-Host "`n================ COMPATIBILITY SUITE SUMMARY ================"
Write-Host ("Total Tested: {0} | Passed: {1} | Installed (No Launcher): {2} | Unsupported ARM32 ABI: {3} | Crashed: {4} | VM Fault: {5} | Other Fail: {6}" -f $summary.total_tested, $summary.passed, $summary.installed_no_launcher_activity, $summary.unsupported_abi, $summary.crashed, $summary.vm_fault, $summary.other_fail)
Write-Host "Saved JSON: $OutJson"
