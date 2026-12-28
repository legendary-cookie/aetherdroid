<#
.SYNOPSIS
    Isolated end-to-end live integration test harness for AetherDroid v0.9.0 parallel integration.
.DESCRIPTION
    Spawns an isolated `aetherdroidd.exe` on a non-default port with disposable runtime data,
    boots a real AetherOS 16 VM via `aether-runtime`, and verifies:
      1. Capabilities & honest Android 9-16 image catalog availability (P1-08)
      2. Pure-Rust APK/ELF ABI audit & AndroidBox keymap import
      3. Anti-SSRF relay guard & unknown-instance AIMD guard (P2-01)
      4. Live AetherOS 16 boot + SHM v2 display transport + JPEG snapshot
      5. Persistent gRPC 3-finger multi-touch, L/R-stick + LT/RT gamepad (slots 6..=9), sync batch, & Visual Macro
      6. Opt-in Aether Agent + Python SDK (accessibility dump, SHM v2 screen capture, TOCTOU-hardened APK install,
         emergency stop, and immediate token revocation/rotation on disable/re-enable)
    Always stops ONLY its own instance and daemon process in `finally`.
#>
param(
    [string]$BinDir = "$PSScriptRoot\..\target\debug",
    [string]$WorkRoot = "$env:TEMP\aetherdroid-v090-live-e2e",
    [int]$Port = 47492,
    [int]$ConsolePortMin = 5610,
    [ValidateSet("safe_software_qa", "single_hw")]
    [string]$GraphicsPolicy = "safe_software_qa",
    [string]$RuntimeRoot = $env:AETHERDROID_RUNTIME_ROOT,
    [string]$OsImagesDir = $env:AETHERDROID_OS_IMAGES_DIR,
    [string]$AdbBin = "C:\Android\Sdk\platform-tools\adb.exe",
    [string]$TestApk = "$PSScriptRoot\..\aether-home\app\build\outputs\apk\debug\app-debug.apk"
)

$ErrorActionPreference = "Stop"

# Fail-closed machine-wide Aether Lab Coordinator safety pre-check (all canonical sentinels)
$progData = [Environment]::GetFolderPath('CommonApplicationData')
if (-not $progData) { throw "Could not resolve OS CommonApplicationData (ProgramData) path" }
$coordDir = Join-Path $progData "AetherDroid\lab-coordinator"
New-Item -ItemType Directory -Force -Path $coordDir | Out-Null
$stopFlags = @(
    (Join-Path $coordDir "emergency_stop.flag"),
    (Join-Path $progData "aetherdroid\EMERGENCY_STOP"),
    (Join-Path $env:LOCALAPPDATA "aetherdroid\EMERGENCY_STOP"),
    (Join-Path $env:LOCALAPPDATA "aetherdroid\lab-coordinator\EMERGENCY_STOP")
)
foreach ($sf in $stopFlags) {
    if (Test-Path $sf) {
        throw "Aether Lab Coordinator EMERGENCY STOP active ($sf): $((Get-Content $sf -Raw -ErrorAction SilentlyContinue).Trim())"
    }
}
if ($GraphicsPolicy -eq "single_hw" -and $env:AETHERDROID_ALLOW_HW_VULKAN -ne "1") {
    throw "single_hw requires exact AETHERDROID_ALLOW_HW_VULKAN=1; default automated QA must use safe_software_qa"
}
$qaStartTime = Get-Date

$DaemonBin = Join-Path $BinDir "aetherdroidd.exe"
$CliBin = Join-Path $BinDir "aetherdroid-cli.exe"
if (-not (Test-Path $DaemonBin)) { throw "Missing daemon binary: $DaemonBin" }
if (-not (Test-Path $TestApk)) { throw "Missing test APK: $TestApk" }
if (-not $RuntimeRoot -or -not (Test-Path $RuntimeRoot)) { throw "Set -RuntimeRoot or AETHERDROID_RUNTIME_ROOT" }
if (-not $OsImagesDir -or -not (Test-Path $OsImagesDir)) { throw "Set -OsImagesDir or AETHERDROID_OS_IMAGES_DIR" }

$DataDir = Join-Path $WorkRoot "runtime-data"
$TmpDir = Join-Path $WorkRoot "tmp"
$AvdDir = Join-Path $WorkRoot "avd"
$LogDir = Join-Path $WorkRoot "logs"
$StagedApk = Join-Path $TmpDir "AetherHome-v090.apk"
$BaseUrl = "http://127.0.0.1:$Port"

New-Item -ItemType Directory -Force -Path $DataDir, $TmpDir, $AvdDir, $LogDir | Out-Null
Copy-Item -Force $TestApk $StagedApk
Remove-Item -Force -ErrorAction SilentlyContinue (Join-Path $DataDir "instances.json")

$env:AETHERDROID_RUNTIME_ROOT = $RuntimeRoot
$env:AETHERDROID_OS_IMAGES_DIR = $OsImagesDir
$env:ANDROID_AVD_HOME = $AvdDir
$env:AETHERDROID_CONSOLE_PORT_MIN = "$ConsolePortMin"
$env:AETHERDROID_CONSOLE_PORT_MAX = "$($ConsolePortMin + 20)"
$env:AETHERDROID_QA_MODE = "1"
$env:AETHERDROID_GRAPHICS_POLICY = $GraphicsPolicy

function Invoke-Api {
    param([string]$Method, [string]$Path, [object]$Body = $null, [string]$Token)
    $headers = @{ Authorization = "Bearer $Token" }
    $uri = "$BaseUrl$Path"
    if ($null -ne $Body) {
        $json = if ($Body -is [string]) { $Body } else { $Body | ConvertTo-Json -Depth 10 -Compress }
        return Invoke-RestMethod -Method $Method -Uri $uri -Headers $headers -ContentType "application/json" -Body $json -TimeoutSec 60
    }
    return Invoke-RestMethod -Method $Method -Uri $uri -Headers $headers -TimeoutSec 60
}

$daemonProc = $null
$instanceId = $null

try {
    Write-Host "=== 1. Start Isolated Daemon (port $Port) ==="
    $daemonProc = Start-Process -FilePath $DaemonBin -ArgumentList @(
        "--data-dir", "`"$DataDir`"",
        "--bind", "127.0.0.1",
        "--port", "$Port",
        "--enable-agent",
        "--approved-apk-root", "`"$TmpDir`""
    ) -RedirectStandardOutput (Join-Path $LogDir "daemon_stdout.log") -RedirectStandardError (Join-Path $LogDir "daemon_stderr.log") -PassThru -WindowStyle Hidden

    $ready = $false
    for ($i = 0; $i -lt 40; $i++) {
        Start-Sleep -Milliseconds 250
        try {
            if ((Invoke-RestMethod "$BaseUrl/api/v1/health" -TimeoutSec 2).status -eq "ok") { $ready = $true; break }
        } catch {}
    }
    if (-not $ready) { throw "Daemon failed to become healthy on port $Port" }

    $apiToken = (Get-Content (Join-Path $DataDir "api.token") -Raw).Trim()
    $agentToken = (Get-Content (Join-Path $DataDir "agent.token") -Raw).Trim()

    Write-Host "=== 2. Capabilities, Honest Catalog (P1-08), ABI Audit, Relay & AIMD Guards ==="
    $caps = Invoke-Api GET "/api/v1/capabilities" $null $apiToken
    if ($caps.aether_runtime.capabilities.shm_version -ne 2) { throw "Expected SHM v2 capability" }

    $cat = Invoke-Api GET "/api/v1/catalog" $null $apiToken
    $a16Avail = ($cat.entries | Where-Object { $_.manifest.id -eq "aetheros-16-gaming" }).availability
    $a11Avail = ($cat.entries | Where-Object { $_.manifest.id -eq "sdk-11-play-legacy-arm32" }).availability
    if ($a16Avail -ne "installed") { throw "Expected aetheros-16-gaming=installed, got $a16Avail" }
    if ($a11Avail -ne "manual_sdk_download") { throw "Expected sdk-11=manual_sdk_download, got $a11Avail" }
    Write-Host "Catalog OK: aetheros-16-gaming=$a16Avail, sdk-11=$a11Avail"

    $abiRep = Invoke-Api POST "/api/v1/apks/inspect" @{ path = $StagedApk } $apiToken
    if ($abiRep.compatibility_tier -ne "native_optimal") { throw "Unexpected ABI tier: $($abiRep.compatibility_tier)" }
    if (Test-Path $CliBin) {
        $cliAbi = & $CliBin abi-audit $StagedApk | ConvertFrom-Json
        if ($cliAbi.compatibility_tier -ne "native_optimal") { throw "CLI abi-audit mismatch" }
    }

    $ssrfBlocked = $false
    try { Invoke-Api POST "/api/v1/link/relay" @{ endpoint = "127.0.0.1:21117" } $apiToken | Out-Null } catch { $ssrfBlocked = $true }
    if (-not $ssrfBlocked) { throw "Anti-SSRF relay guard failed!" }

    $unknownBlocked = $false
    try { Invoke-Api POST "/api/v1/link/quality" @{ instance_id = "00000000-0000-0000-0000-000000000000"; rtt_ms = 50; packet_loss = 0.0 } $apiToken | Out-Null } catch { $unknownBlocked = $true }
    if (-not $unknownBlocked) { throw "Unknown instance AIMD guard failed!" }

    Write-Host "=== 3. Boot Real AetherOS 16 Instance (policy=$GraphicsPolicy) ==="
    $gfxReq = if ($GraphicsPolicy -eq "safe_software_qa") { "swift_shader" } else { "auto" }
    $inst = Invoke-Api POST "/api/v1/instances" @{
        name = "AetherOS-LiveE2E"
        backend = "aether_runtime"
        image_id = "aetheros-16-gaming"
        vcpus = 4
        ram_mb = 4096
        width = 1280
        height = 720
        dpi = 240
        fps_limit = 60
        graphics = $gfxReq
        mode = "balanced"
    } $apiToken
    $instanceId = $inst.id
    $serial = "emulator-$($inst.network.adb_host_port)"

    $sw = [Diagnostics.Stopwatch]::StartNew()
    $startRes = Invoke-Api POST "/api/v1/instances/$instanceId/start" $null $apiToken
    if ($GraphicsPolicy -eq "safe_software_qa") {
        Start-Sleep -Seconds 4
        $vmPid = $startRes.pid
        if (-not $vmPid) {
            $childVm = Get-CimInstance Win32_Process -Filter "ParentProcessId = $($daemonProc.Id) AND Name = 'aether-vm-x86_64.exe'" | Select-Object -First 1
            if ($childVm) { $vmPid = $childVm.ProcessId }
        }
        if (-not $vmPid) {
            throw "SAFETY VERIFICATION FAILED: could not resolve spawned aether-vm-x86_64.exe PID for module audit"
        }
        $vmProc = Get-Process -Id $vmPid -ErrorAction Stop
        $mods = @($vmProc.Modules | Select-Object -ExpandProperty ModuleName)
        if ($mods.Count -eq 0) {
            throw "SAFETY VERIFICATION FAILED: loaded module list for pid=$vmPid was empty/unreadable"
        }
        if ($mods -contains "amdvlk64.dll") {
            throw "SAFETY VIOLATION: SafeSoftwareQa VM pid=$vmPid loaded host amdvlk64.dll!"
        }
        if (-not (($mods -contains "libvulkan_lvp.dll") -or ($mods -contains "vk_swiftshader.dll"))) {
            throw "SAFETY VERIFICATION FAILED: neither libvulkan_lvp.dll nor vk_swiftshader.dll loaded in pid=$vmPid"
        }
        Write-Host "Software Vulkan isolation VERIFIED: pid=$vmPid has NO amdvlk64.dll and uses bundled software ICD"
    }
    $booted = $false
    for ($i = 0; $i -lt 90; $i++) {
        Start-Sleep -Seconds 2
        $prop = & $AdbBin -s $serial shell getprop sys.boot_completed 2>$null
        if ($prop -and $prop.Trim() -eq "1") { $booted = $true; break }
    }
    $sw.Stop()
    if (-not $booted) { throw "AetherOS 16 failed to boot within 180s" }
    Write-Host "AetherOS 16 BOOTED in $([Math]::Round($sw.Elapsed.TotalSeconds, 1))s (grpc=$($startRes.grpc_port))"
    Start-Sleep -Seconds 3

    Write-Host "=== 4. Live SHM v2, 3-Slot Multi-Touch, Disjoint Gamepad (6..=9), Sync, Visual Macro ==="
    Invoke-WebRequest -Uri "$BaseUrl/api/v1/instances/$instanceId/screen.jpg?q=85" -Headers @{ Authorization = "Bearer $apiToken" } -OutFile (Join-Path $TmpDir "shm_frame.jpg") -TimeoutSec 15
    Write-Host "SHM v2 snapshot: $((Get-Item (Join-Path $TmpDir 'shm_frame.jpg')).Length) bytes"

    # Verify direct HTTP multi-touch same-pointer Down+Up ordering + 3-slot simultaneous multi-touch
    $mtSeq = Invoke-Api POST "/api/v1/instances/$instanceId/touch" @{
        touches = @(
            @{ pointer_id = 1; x = 220; y = 520; action = "down"; pressure = 1024 },
            @{ pointer_id = 2; x = 980; y = 520; action = "down"; pressure = 1024 },
            @{ pointer_id = 3; x = 1080; y = 440; action = "down"; pressure = 1024 },
            @{ pointer_id = 1; x = 220; y = 520; action = "up"; pressure = 0 },
            @{ pointer_id = 2; x = 980; y = 520; action = "up"; pressure = 0 },
            @{ pointer_id = 3; x = 1080; y = 440; action = "up"; pressure = 0 }
        )
    } $apiToken
    $mtRel = Invoke-Api POST "/api/v1/instances/$instanceId/release-inputs" $null $apiToken
    if ($mtSeq.transport -ne "grpc" -or -not $mtRel.released) {
        throw "Multi-touch gRPC assertion failed: transport=$($mtSeq.transport), released=$($mtRel.released)"
    }
    Write-Host "Multi-touch gRPC (3-slot + same-ptr Down/Up split): transport=$($mtSeq.transport), released=$($mtRel.released)"

    $gp1 = Invoke-Api POST "/api/v1/instances/$instanceId/gamepad" @{
        sequence = 1; controller_id = 0; buttons = 4096; lx = 18000; ly = 0; rx = -16000; ry = 4000; lt = 0; rt = 45; client_ts_ms = 10
    } $apiToken
    $gp2 = Invoke-Api POST "/api/v1/instances/$instanceId/gamepad" @{
        sequence = 2; controller_id = 0; buttons = 0; lx = 0; ly = 0; rx = 0; ry = 0; lt = 0; rt = 35; client_ts_ms = 25
    } $apiToken
    if (-not $gp1.ok -or -not $gp2.ok) { throw "Gamepad assertion failed: gp1=$($gp1.ok), gp2=$($gp2.ok)" }
    Write-Host "Gamepad press+release (slots 6..=9): seq1_ok=$($gp1.ok), seq2_ok=$($gp2.ok)"

    $syncRes = Invoke-Api POST "/api/v1/instances/sync/batch" @{
        leader_id = $instanceId
        follower_ids = @()
        command = @{ kind = "touch_batch"; points = @(
            @{ pointer_id = 1; x = 640; y = 360; pressure = 1024; phase = "down" },
            @{ pointer_id = 1; x = 640; y = 360; pressure = 0; phase = "up" }
        )}
    } $apiToken
    if ($syncRes.delivered -ne 1) { throw "Sync TouchBatch assertion failed: delivered=$($syncRes.delivered)" }
    Write-Host "Sync TouchBatch split: delivered=$($syncRes.delivered)"

    Invoke-Api POST "/api/v1/visual-macros" @{
        name = "LiveE2EMacro"
        speed = 1.0
        loops = 1
        gap_ms = 0
        actions = @(
            @{ op = "tap"; x_norm = 0.5; y_norm = 0.5 },
            @{ op = "wait_ms"; ms = 50 },
            @{ op = "key"; keycode = 3 }
        )
    } $apiToken | Out-Null
    $macRun = Invoke-Api POST "/api/v1/visual-macros/LiveE2EMacro/run" @{ instance_id = $instanceId } $apiToken
    if ($macRun.aborted -or -not $macRun.cleaned_up_inputs) { throw "Visual macro failed: $($macRun | ConvertTo-Json -Compress)" }
    Write-Host "Visual Macro OK: actions=$($macRun.actions_executed), cleaned_up=$($macRun.cleaned_up_inputs)"

    Write-Host "=== 5. Live Aether Agent + Python SDK + Disable/Rotation Revocation ==="
    $SdkPath = (Resolve-Path (Join-Path $PSScriptRoot "..\sdk\python")).Path
    $pyCode = @"
import sys
sys.path.insert(0, r'$SdkPath')
from aetherdroid_agent import AetherAgentClient
c = AetherAgentClient('$BaseUrl', '$agentToken')
scr = c.capture_screen('$instanceId')
assert scr['width'] == 1280 and scr['height'] == 720, scr
tree = c.read_accessibility_tree('$instanceId')
res = c.install_apk('$instanceId', r'$StagedApk')
assert res.get('ok') is True, res
c.emergency_stop()
blocked = False
try:
    c.tap('$instanceId', 100, 100)
except Exception:
    blocked = True
assert blocked, 'emergency stop did not block tap'
c.reset_emergency_stop()
print(f'PYTHON_SDK_OK: screen={scr["width"]}x{scr["height"]} transport={scr["transport"]} nodes={len(tree)} apk_ok={res["ok"]}')
"@
    $pyOut = & uv run python -c $pyCode
    if ($LASTEXITCODE -ne 0) { throw "Python SDK live E2E failed with exit code $LASTEXITCODE" }
    $pyOut | ForEach-Object { Write-Host $_ }

    Invoke-Api POST "/api/v1/agent/config" @{ enabled = $false } $apiToken | Out-Null
    $revoked = $false
    try { Invoke-Api GET "/agent/v1/instances" $null $agentToken | Out-Null } catch { $revoked = $true }
    if (-not $revoked) { throw "Agent token still worked after disable!" }
    Invoke-Api POST "/api/v1/agent/config" @{ enabled = $true } $apiToken | Out-Null
    $newTok = (Get-Content (Join-Path $DataDir "agent.token") -Raw).Trim()
    if ($newTok -eq $agentToken) { throw "Agent token did not rotate on re-enable!" }
    $okNew = Invoke-Api GET "/agent/v1/instances" $null $newTok
    if (-not $okNew.ok) { throw "Rotated agent token failed!" }
    Write-Host "Agent disable revocation + token rotation OK!"

    # Mandatory post-run Windows GPU/Display driver TDR check BEFORE declaring pass (fail-closed)
    $tdrEvents = Get-WinEvent -FilterHashtable @{ LogName = 'System'; StartTime = $qaStartTime } -ErrorAction Stop |
        Where-Object { $_.ProviderName -match 'Display|amdwddmg|amdkmdag|DxgKrnl' -and $_.Id -in @(4101, 141, 117) }
    $firstTdr = $tdrEvents | Select-Object -First 1
    if ($firstTdr) {
        New-Item -ItemType Directory -Force -Path $coordDir | Out-Null
        Set-Content -Path $stopFlag -Value "emergency_stop_utc=$((Get-Date).ToUniversalTime().ToString('o'))`nreason=Display/TDR driver error detected during QA: $($firstTdr.ProviderName) id=$($firstTdr.Id)" -Encoding UTF8
        throw "GPU DRIVER ERROR DETECTED ($($firstTdr.ProviderName) id=$($firstTdr.Id)): tripped emergency stop at $stopFlag"
    }

    Write-Host "=== ALL V0.9.0 LIVE E2E CHECKS PASSED (0 GPU TDR EVENTS) ==="
}
finally {
    if ($null -ne $instanceId -and $null -ne $daemonProc -and -not $daemonProc.HasExited) {
        try {
            $tok = (Get-Content (Join-Path $DataDir "api.token") -Raw).Trim()
            Invoke-Api POST "/api/v1/instances/$instanceId/stop" $null $tok | Out-Null
            Start-Sleep -Seconds 2
        } catch {}
    }
    if ($null -ne $daemonProc -and -not $daemonProc.HasExited) {
        Stop-Process -Id $daemonProc.Id -Force -ErrorAction SilentlyContinue
    }
}
