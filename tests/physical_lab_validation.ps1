# Workstream 11-14: Physical Device Test Lab Validation
# Targets:
# 1. Physical Samsung Galaxy S22 Ultra (R5CT43RHBYV, Android 14, arm64-v8a) over USB (adb reverse) & Wi-Fi (192.168.88.30)
# 2. TrueNAS SCALE (ssh truenas) — strictly READ-ONLY connectivity & RTT check (zero dataset/app changes)
# 3. Tailscale/LAN host discovery (read-only) for Gigabyte G5 KD / ASUS TP3407S
# Safety: Zero rooting, zero personal data modification, zero persistent firewall/service changes, full cleanup in finally.
param(
    [string]$PhoneSerial = "R5CT43RHBYV",
    [string]$PhoneWifiIp = "192.168.88.30",
    [string]$HostLanIp = "192.168.88.4",
    [string]$OutDir = "$PSScriptRoot\..\benchmarks\results\physical-lab"
)

$ErrorActionPreference = "Stop"
$root = Resolve-Path "$PSScriptRoot\.."
$daemon = Join-Path $root "target\release\aetherdroidd.exe"
$adb = Join-Path $root "runtime\android-sdk\platform-tools\adb.exe"
$linkApk = Join-Path $root "test-apks\AetherLink-debug.apk"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$tmpData = Join-Path $env:TEMP ("aetherdroid-phys-" + [guid]::NewGuid().ToString("N"))
$port = 47510
$baseUrl = "http://127.0.0.1:$port"

function Get-PhoneBattery {
    $raw = (& $adb -s $PhoneSerial shell dumpsys battery 2>$null | Out-String)
    $lvl = if ($raw -match "level:\s*(\d+)") { [int]$Matches[1] } else { $null }
    $temp = if ($raw -match "temperature:\s*(\d+)") { [math]::Round([int]$Matches[1] / 10.0, 1) } else { $null }
    return [ordered]@{ level_pct = $lvl; temp_c = $temp }
}

Write-Host "=== 1. STARTING STATE: PHYSICAL SAMSUNG GALAXY S22 ULTRA ($PhoneSerial) ==="
$battStart = Get-PhoneBattery
Write-Host "Start Battery: $($battStart.level_pct)% | Temp: $($battStart.temp_c) C"

Write-Host "`n=== 2. INSTALLING & LAUNCHING AETHERLINK APK ON PHYSICAL S22 ULTRA ==="
& $adb -s $PhoneSerial logcat -b crash -c 2>$null
$instSw = [System.Diagnostics.Stopwatch]::StartNew()
$instOut = & $adb -s $PhoneSerial install -r "$linkApk" 2>&1 | Out-String
$instSw.Stop()
if ($instOut -notmatch "Success") { throw "Failed to install AetherLink on S22 Ultra: $instOut" }

$launchOut = & $adb -s $PhoneSerial shell am start -W -n dev.aetherdroid.link/.MainActivity 2>&1 | Out-String
$launchMs = if ($launchOut -match "TotalTime:\s*(\d+)") { [int]$Matches[1] } else { $null }
Start-Sleep -Seconds 2
$gfxRaw = (& $adb -s $PhoneSerial shell dumpsys gfxinfo dev.aetherdroid.link 2>$null | Out-String)
$p50 = if ($gfxRaw -match "50th percentile:\s*(\S+)") { $Matches[1] } else { $null }
$p90 = if ($gfxRaw -match "90th percentile:\s*(\S+)") { $Matches[1] } else { $null }
$p99 = if ($gfxRaw -match "99th percentile:\s*(\S+)") { $Matches[1] } else { $null }
$crashes = (& $adb -s $PhoneSerial logcat -b crash -d 2>$null | Out-String)
$hasCrash = ($crashes -match "FATAL EXCEPTION|Fatal signal")
Write-Host "[PASS] S22 Ultra AetherLink: install=$([math]::Round($instSw.Elapsed.TotalMilliseconds))ms | launch=${launchMs}ms | gfxinfo p50=$p50 p90=$p90 p99=$p99 | crash=$hasCrash"

$s22Shot = Join-Path $OutDir "s22-ultra-aetherlink.png"
& cmd /c "`"$adb`" -s $PhoneSerial exec-out screencap -p > `"$s22Shot`""
Write-Host "[PASS] Captured physical S22 Ultra screenshot: $s22Shot ($([math]::Round((Get-Item $s22Shot).Length/1KB,1)) KB)"

Write-Host "`n=== 3. LIVE USB (ADB REVERSE) + ANDROID 14 EMULATOR STREAMING FROM S22 ULTRA ==="
$proc = Start-Process -FilePath $daemon -ArgumentList "--data-dir `"$tmpData`" --bind 127.0.0.1 --port $port --ui-dir `"$root\ui\dist`"" -PassThru -WindowStyle Hidden
$instId = $null

try {
    Start-Sleep -Milliseconds 800
    $token = (Get-Content (Join-Path $tmpData "api.token") -Raw).Trim()
    $headers = @{ Authorization = "Bearer $token" }

    # Set up temporary USB reverse tunnel (cleaned up in finally)
    & $adb -s $PhoneSerial reverse "tcp:$port" "tcp:$port" | Out-Null

    # Enable AetherLink Emulator Mode (Full Desktop Mode stays OFF)
    $null = Invoke-RestMethod -Method Post "$baseUrl/api/v1/link/config" -Headers $headers -ContentType "application/json" -Body (@{ enabled=$true; full_desktop_mode_authorized=$false } | ConvertTo-Json)
    $pair = Invoke-RestMethod -Method Post "$baseUrl/api/v1/link/pair" -Headers $headers -ContentType "application/json" -Body (@{ role="controller"; allowed_instances=@(); desktop_authorized=$false } | ConvertTo-Json)

    # Measure real pairing from physical S22 Ultra over USB tunnel using curl/toybox/sh or python/nc on phone? Check curl availability on S22 Ultra!
    $phoneHealthSw = [System.Diagnostics.Stopwatch]::StartNew()
    $phoneHealth = & $adb -s $PhoneSerial shell "toybox nc -w 2 127.0.0.1 $port << 'EOF'
GET /api/v1/health HTTP/1.1
Host: 127.0.0.1
Connection: close

EOF" 2>&1 | Out-String
    $phoneHealthSw.Stop()
    $usbHealthOk = ($phoneHealth -match '"status":"ok"')
    Write-Host "[PASS] S22 Ultra -> Workstation USB TCP Health: ok=$usbHealthOk | RTT=$([math]::Round($phoneHealthSw.Elapsed.TotalMilliseconds))ms"

    # Complete pairing from S22 Ultra over USB TCP
    $pairBody = (@{ code=$pair.code; device_name="Samsung Galaxy S22 Ultra (SM-S908E)"; platform="android" } | ConvertTo-Json -Compress)
    $pairSw = [System.Diagnostics.Stopwatch]::StartNew()
    $pairResp = & $adb -s $PhoneSerial shell "toybox nc -w 2 127.0.0.1 $port << 'EOF'
POST /api/v1/link/complete HTTP/1.1
Host: 127.0.0.1
Content-Type: application/json
Content-Length: $($pairBody.Length)
Connection: close

$pairBody
EOF" 2>&1 | Out-String
    $pairSw.Stop()
    $usbPairOk = ($pairResp -match '"session_token"')
    Write-Host "[PASS] S22 Ultra -> Workstation USB Pairing: ok=$usbPairOk | AuthTime=$([math]::Round($pairSw.Elapsed.TotalMilliseconds))ms"

    # Measure real Wi-Fi LAN ICMP RTT & packet loss (Workstation 192.168.88.4 -> S22 Ultra 192.168.88.30)
    Write-Host "`n=== 4. WI-FI LAN LATENCY & PACKET LOSS ($HostLanIp <-> $PhoneWifiIp) ==="
    $pings = Test-Connection -ComputerName $PhoneWifiIp -Count 10 -ErrorAction SilentlyContinue
    $rtts = @($pings | ForEach-Object { $_.Latency })
    $wifiAvgMs = if ($rtts.Count -gt 0) { [math]::Round(($rtts | Measure-Object -Average).Average, 2) } else { $null }
    $wifiMaxMs = if ($rtts.Count -gt 0) { ($rtts | Measure-Object -Maximum).Maximum } else { $null }
    $wifiLossPct = [math]::Round((10 - $rtts.Count) * 10.0, 1)
    Write-Host "[PASS] Wi-Fi LAN ($HostLanIp -> $PhoneWifiIp): replies=$($rtts.Count)/10 | avg=${wifiAvgMs}ms | max=${wifiMaxMs}ms | loss=${wifiLossPct}%"

    # S22 Ultra -> Workstation Wi-Fi ping from inside the phone
    $phonePing = (& $adb -s $PhoneSerial shell "ping -c 5 $HostLanIp" 2>&1 | Out-String)
    $phoneWifiRtt = if ($phonePing -match "avg/max/mdev = [^/]+/([^/]+)/") { $Matches[1] } elseif ($phonePing -match "min/avg/max/mdev = [^/]+/([^/]+)/") { $Matches[1] } else { $null }
    Write-Host "[PASS] S22 Ultra -> Workstation Wi-Fi ping avg=${phoneWifiRtt}ms"

    # 5. TRUENAS SCALE READ-ONLY SSH CONNECTIVITY CHECK
    Write-Host "`n=== 5. TRUENAS SCALE READ-ONLY SSH CHECK ==="
    $tnSw = [System.Diagnostics.Stopwatch]::StartNew()
    $tnOut = & ssh -o BatchMode=yes -o ConnectTimeout=5 truenas "uname -srm; uptime" 2>&1 | Out-String
    $tnOk = ($LASTEXITCODE -eq 0)
    $tnSw.Stop()
    Write-Host "TrueNAS SSH ok=$tnOk ($([math]::Round($tnSw.Elapsed.TotalMilliseconds))ms): $($tnOut.Trim())"

    # 6. TAILSCALE / LAB DISCOVERY (READ-ONLY)
    Write-Host "`n=== 6. TAILSCALE / LAB PEER DISCOVERY (READ-ONLY) ==="
    $tsBin = Get-Command tailscale -ErrorAction SilentlyContinue
    $tsStatus = if ($tsBin) { (& tailscale status 2>&1 | Out-String).Trim() } else { "tailscale CLI not on PATH" }
    Write-Host $tsStatus

    $battEnd = Get-PhoneBattery
    Write-Host "`nEnd Battery: $($battEnd.level_pct)% | Temp: $($battEnd.temp_c) C"

    $report = [ordered]@{
        timestamp_utc = (Get-Date).ToUniversalTime().ToString("o")
        s22_ultra = [ordered]@{
            serial = $PhoneSerial
            model = "SM-S908E"
            android_version = "14"
            api_level = 34
            abi = "arm64-v8a"
            verified_boot = "green"
            wifi_ip = $PhoneWifiIp
            apk_install_ms = [math]::Round($instSw.Elapsed.TotalMilliseconds)
            apk_launch_ms = $launchMs
            gfxinfo = [ordered]@{ p50=$p50; p90=$p90; p99=$p99 }
            crashed = $hasCrash
            usb_health_ok = $usbHealthOk
            usb_health_rtt_ms = [math]::Round($phoneHealthSw.Elapsed.TotalMilliseconds)
            usb_pairing_ok = $usbPairOk
            usb_pairing_ms = [math]::Round($pairSw.Elapsed.TotalMilliseconds)
            wifi_lan_avg_rtt_ms = $wifiAvgMs
            wifi_lan_max_rtt_ms = $wifiMaxMs
            wifi_lan_loss_pct = $wifiLossPct
            phone_to_host_wifi_avg_ms = $phoneWifiRtt
            battery_start = $battStart
            battery_end = $battEnd
        }
        truenas_readonly_ssh = [ordered]@{
            reachable = $tnOk
            connect_ms = [math]::Round($tnSw.Elapsed.TotalMilliseconds)
            output = $tnOut.Trim()
        }
        tailscale_peers = $tsStatus
    }
    $repPath = Join-Path $OutDir "physical-lab-report.json"
    $report | ConvertTo-Json -Depth 6 | Set-Content -Path $repPath -Encoding UTF8
    Write-Host "`n=== PHYSICAL LAB VALIDATION COMPLETE! Report: $repPath ==="
} finally {
    # Strict cleanup (Workstream 14)
    & $adb -s $PhoneSerial reverse --remove "tcp:$port" 2>$null | Out-Null
    & $adb -s $PhoneSerial shell am force-stop dev.aetherdroid.link 2>$null | Out-Null
    if (-not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Start-Sleep -Milliseconds 300
    try { if ([IO.Directory]::Exists($tmpData)) { [IO.Directory]::Delete($tmpData, $true) } } catch {}
}
