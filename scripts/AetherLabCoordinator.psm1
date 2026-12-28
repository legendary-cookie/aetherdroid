<#
.SYNOPSIS
    Shared PowerShell wrapper around the machine-wide `aether-lab.exe` Coordinator CLI
    and protocol-v2 daemon `/api/v1/lab/*` endpoints.
    Fails closed on any safety violation, missing/legacy/replaced daemon, policy mismatch (P0-1),
    active user game, driver hold, missing coordinator executable, or active EMERGENCY_STOP.
#>

$script:AetherLabVerifiedSession = $null

function Resolve-AetherLabCli {
    param([string]$RepoRoot = (Split-Path $PSScriptRoot -Parent))
    $candidates = @(
        (Join-Path $RepoRoot "target\release\aether-lab.exe"),
        (Join-Path $RepoRoot "target\debug\aether-lab.exe"),
        (Join-Path $env:ProgramData "aetherdroid\lab-coordinator\bin\aether-lab.exe")
    )
    foreach ($c in $candidates) {
        if (Test-Path -LiteralPath $c) { return $c }
    }
    throw "[AetherLab FAIL-CLOSED] Required aether-lab.exe not found in release/debug/coordinator paths. Build with `cargo build --release -p aetherdroid-lab` before running QA scripts."
}

function Invoke-AetherLabDaemonHandshake {
    <#
    .SYNOPSIS
        Mandatory authenticated daemon identity & policy handshake (P0-1 / P1-16).
        Fails closed if listener inspection fails, no verified protocol-v2 daemon is listening,
        PID/SHA-256 do not match OS process state, or daemon graphics policy mismatches.
    #>
    param(
        [Parameter(Mandatory)]
        [ValidateSet("safe_software_qa", "single_instance_hardware_test", "approved_multi_instance_hardware_test")]
        [string]$PolicyMode,
        [int]$DaemonPort = 47290,
        [string]$TokenPath = "",
        [string]$RepoRoot = (Split-Path $PSScriptRoot -Parent),
        [string]$ExpectedDaemonExe = ""
    )
    # P0-1: Filter specifically to IPv4 loopback-routable bindings (127.0.0.1 / 0.0.0.0) matching
    # our `http://127.0.0.1:$DaemonPort` target and fail closed on ambiguous multiple listeners.
    $conns = @(Get-NetTCPConnection -LocalPort $DaemonPort -State Listen -ErrorAction Stop |
        Where-Object { $_.LocalAddress -eq "127.0.0.1" -or $_.LocalAddress -eq "0.0.0.0" })
    if ($conns.Count -eq 0) {
        throw "[AetherLab FAIL-CLOSED] No verified IPv4 AetherDroid daemon listening on 127.0.0.1:$DaemonPort (start with `aetherdroidd.exe --graphics-policy $PolicyMode` before running QA)."
    }
    $uniquePids = @($conns | Select-Object -ExpandProperty OwningProcess -Unique)
    if ($uniquePids.Count -gt 1) {
        throw "[AetherLab FAIL-CLOSED] Ambiguous multiple IPv4 listeners on port $DaemonPort (PIDs: $($uniquePids -join ', ')); refusing to transmit HostAdmin bearer token."
    }
    $listeningPid = [int]$uniquePids[0]
    $liveProc = Get-Process -Id $listeningPid -ErrorAction Stop
    if (-not $liveProc.Path) {
        throw "[AetherLab FAIL-CLOSED] Listening daemon PID $listeningPid executable path cannot be inspected."
    }
    $creationFiletime = $liveProc.StartTime.ToFileTimeUtc()
    $daemonExe = $liveProc.Path
    # P0-1: Positively verify listening executable filename AND SHA-256 against trusted local
    # `aetherdroidd.exe` BEFORE reading or transmitting the HostAdmin bearer token!
    if ([System.IO.Path]::GetFileName($daemonExe) -ine "aetherdroidd.exe") {
        throw "[AetherLab FAIL-CLOSED] Port $DaemonPort is occupied by unexpected process '$([System.IO.Path]::GetFileName($daemonExe))' (PID $listeningPid); refusing to transmit HostAdmin bearer token."
    }
    if ([string]::IsNullOrWhiteSpace($ExpectedDaemonExe)) {
        $candBins = @(
            (Join-Path $RepoRoot "target\release\aetherdroidd.exe"),
            (Join-Path $RepoRoot "target\debug\aetherdroidd.exe")
        )
        $ExpectedDaemonExe = $candBins | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    }
    if ([string]::IsNullOrWhiteSpace($ExpectedDaemonExe) -or -not (Test-Path -LiteralPath $ExpectedDaemonExe)) {
        throw "[AetherLab FAIL-CLOSED] Trusted local aetherdroidd.exe binary not found under $RepoRoot; refusing to transmit HostAdmin token to unverified listener PID $listeningPid."
    }
    $expectedSha = (Get-FileHash -LiteralPath $ExpectedDaemonExe -Algorithm SHA256 -ErrorAction Stop).Hash.ToLowerInvariant()
    $diskSha = (Get-FileHash -LiteralPath $daemonExe -Algorithm SHA256 -ErrorAction Stop).Hash.ToLowerInvariant()
    if ($diskSha -ne $expectedSha) {
        throw "[AetherLab FAIL-CLOSED] Listening daemon PID $listeningPid ($daemonExe) SHA-256 ($diskSha) != trusted local daemon SHA-256 ($expectedSha); refusing to transmit HostAdmin bearer token."
    }

    if ([string]::IsNullOrWhiteSpace($TokenPath)) {
        $TokenPath = Join-Path $env:LOCALAPPDATA "aetherdroid\AetherDroid\data\api.token"
    }
    if (-not (Test-Path -LiteralPath $TokenPath)) {
        throw "[AetherLab FAIL-CLOSED] Daemon listening on port $DaemonPort (PID $listeningPid) but API token missing at $TokenPath."
    }
    # Re-confirm BOTH current IPv4 TCP port ownership AND exact (pid, creation_filetime, path)
    # immediately before sending the HostAdmin Bearer token (P0-1).
    $recheckConns = @(Get-NetTCPConnection -LocalPort $DaemonPort -State Listen -ErrorAction Stop |
        Where-Object { $_.LocalAddress -eq "127.0.0.1" -or $_.LocalAddress -eq "0.0.0.0" })
    $recheckPids = @($recheckConns | Select-Object -ExpandProperty OwningProcess -Unique)
    if ($recheckPids.Count -ne 1 -or [int]$recheckPids[0] -ne $listeningPid) {
        throw "[AetherLab FAIL-CLOSED] Port $DaemonPort ownership changed prior to handshake (expected PID $listeningPid, found: $($recheckPids -join ', ')); refusing credential transmission."
    }
    $recheckProc = Get-Process -Id $listeningPid -ErrorAction Stop
    if ($recheckProc.StartTime.ToFileTimeUtc() -ne $creationFiletime -or $recheckProc.Path -ine $daemonExe) {
        throw "[AetherLab FAIL-CLOSED] Listening daemon PID $listeningPid identity changed prior to handshake; refusing credential transmission."
    }
    $tok = (Get-Content -LiteralPath $TokenPath -Raw -ErrorAction Stop).Trim()
    try {
        $labSt = Invoke-RestMethod -Uri "http://127.0.0.1:$DaemonPort/api/v1/lab/status" -Headers @{ Authorization = "Bearer $tok" } -TimeoutSec 5 -ErrorAction Stop
    } catch {
        throw "[AetherLab FAIL-CLOSED] Listening daemon on port $DaemonPort (PID $listeningPid) failed /api/v1/lab/status handshake (legacy/pre-coordinator daemon): $($_.Exception.Message)"
    }
    if ([int]$labSt.protocol_version -lt 2) {
        throw "[AetherLab FAIL-CLOSED] Listening daemon protocol_version=$($labSt.protocol_version) < 2; upgrade daemon before running QA."
    }
    if ([int]$labSt.daemon_pid -ne $listeningPid) {
        throw "[AetherLab FAIL-CLOSED] Listening daemon PID mismatch (OS=$listeningPid vs API=$($labSt.daemon_pid))."
    }
    if ([string]$labSt.daemon_sha256 -ne $diskSha) {
        throw "[AetherLab FAIL-CLOSED] Listening daemon SHA-256 mismatch (OS=$diskSha vs API=$($labSt.daemon_sha256))."
    }
    if ([string]$labSt.daemon_graphics_policy -ne $PolicyMode) {
        throw "[AetherLab FAIL-CLOSED] Listening daemon graphics policy '$($labSt.daemon_graphics_policy)' != requested QA policy '$PolicyMode'. Restart daemon with `--graphics-policy $PolicyMode` (never run QA through a consumer daemon)."
    }

    $session = [pscustomobject]@{
        Port             = $DaemonPort
        Pid              = $listeningPid
        CreationFiletime = $creationFiletime
        DaemonExe        = $daemonExe
        Sha256           = $diskSha
        Policy           = $PolicyMode
        Status           = $labSt
    }
    $script:AetherLabVerifiedSession = $session
    return $session
}

function Assert-AetherLabQaPreflight {
    <#
    .SYNOPSIS
        Fail-closed preflight check for daemon-driven QA scripts. Defaults to `safe_software_qa`.
        Requires a mandatory authenticated daemon policy/PID/SHA handshake on `$DaemonPort`
        and validates runtime/daemon SHA-256 checksums, EMERGENCY_STOP, active user games,
        driver health holds, untracked VMs, batch RAM budgets, and approved hardware windows.
    #>
    param(
        [string]$AgentId = "agent-1",
        [ValidateSet("safe_software_qa", "single_instance_hardware_test", "approved_multi_instance_hardware_test")]
        [string]$PolicyMode = "safe_software_qa",
        [int]$MaxVms = 1,
        [int]$RamMbPerVm = 2048,
        [switch]$UsesSnapshots,
        [int]$DaemonPort = 47290,
        [string]$TokenPath = "",
        [string]$HwReservationToken = "",
        [string]$RepoRoot = (Split-Path $PSScriptRoot -Parent),
        [string]$RuntimeRoot = "",
        [string]$DaemonExe = ""
    )
    $prevPref = $ErrorActionPreference
    $ErrorActionPreference = "Stop"
    try {
        $cli = Resolve-AetherLabCli -RepoRoot $RepoRoot
        if ([string]::IsNullOrWhiteSpace($RuntimeRoot)) {
            $RuntimeRoot = Join-Path $RepoRoot "runtime\aether-runtime"
        }

        # Mandatory authenticated daemon handshake (fails closed on missing/legacy/mismatched daemon, P0-1).
        $session = Invoke-AetherLabDaemonHandshake -PolicyMode $PolicyMode -DaemonPort $DaemonPort -TokenPath $TokenPath
        $DaemonExe = $session.DaemonExe

        $argsList = @(
            "preflight-qa",
            "--agent", $AgentId,
            "--mode", $PolicyMode,
            "--runtime-root", $RuntimeRoot,
            "--daemon-exe", $DaemonExe,
            "--max-vms", $MaxVms.ToString(),
            "--ram-mb-per-vm", $RamMbPerVm.ToString(),
            "--json"
        )
        if ($UsesSnapshots) {
            $argsList += "--uses-snapshots"
        }
        if (-not [string]::IsNullOrWhiteSpace($HwReservationToken)) {
            $argsList += @("--hw-reservation-token", $HwReservationToken)
        }

        $output = & $cli @argsList 2>&1
        if ($LASTEXITCODE -ne 0) {
            throw "[AetherLab FAIL-CLOSED exit=$LASTEXITCODE]`n$($output -join "`n")"
        }
        $env:AETHER_GRAPHICS_POLICY = $PolicyMode
        return ($output -join "`n" | ConvertFrom-Json)
    } finally {
        $ErrorActionPreference = $prevPref
    }
}

function Invoke-AetherLabStartInstance {
    <#
    .SYNOPSIS
        Start an instance through the dedicated protocol-v2 `/api/v1/lab/instances/{id}/start`
        endpoint (returns HTTP 404 on legacy daemons, P0-1), re-verifying daemon identity and
        requiring explicit `graphics_policy`, `daemon_pid`, `daemon_sha256`, and `lease_id`.
    #>
    param(
        [Parameter(Mandatory)][string]$InstanceId,
        [Parameter(Mandatory)][hashtable]$Headers,
        [Parameter(Mandatory)]
        [ValidateSet("safe_software_qa", "single_instance_hardware_test", "approved_multi_instance_hardware_test")]
        [string]$PolicyMode,
        [string]$ExpectedSerial = "",
        [string]$HwReservationToken = "",
        [int]$DaemonPort = 47290,
        [string]$TokenPath = ""
    )
    $session = Invoke-AetherLabDaemonHandshake -PolicyMode $PolicyMode -DaemonPort $DaemonPort -TokenPath $TokenPath
    $payload = @{ graphics_policy = $PolicyMode }
    if (-not [string]::IsNullOrWhiteSpace($HwReservationToken)) {
        $payload["hw_reservation_token"] = $HwReservationToken
    }
    $body = $payload | ConvertTo-Json -Compress
    $res = Invoke-AetherLabVerifiedRestMethod -Uri "http://127.0.0.1:$DaemonPort/api/v1/lab/instances/$InstanceId/start" -Method Post -Headers $Headers -ContentType "application/json" -Body $body -TimeoutSec 60 -DaemonPort $DaemonPort -PolicyMode $PolicyMode -TokenPath $TokenPath
    if ([string]$res.graphics_policy -ne $PolicyMode) {
        throw "[AetherLab FAIL-CLOSED] Daemon start response graphics_policy='$($res.graphics_policy)' != expected '$PolicyMode'."
    }
    if ([int]$res.daemon_pid -ne $session.Pid -or [string]$res.daemon_sha256 -ne $session.Sha256) {
        throw "[AetherLab FAIL-CLOSED] Daemon start response identity mismatch (pid=$($res.daemon_pid) expected=$($session.Pid))."
    }
    if ([string]::IsNullOrWhiteSpace([string]$res.lease_id)) {
        throw "[AetherLab FAIL-CLOSED] Daemon start response missing mandatory coordinator lease_id."
    }
    if ([string]::IsNullOrWhiteSpace([string]$res.adb_serial)) {
        throw "[AetherLab FAIL-CLOSED] Daemon start response missing authoritative adb_serial (R4-P1-09)."
    }
    if (-not [string]::IsNullOrWhiteSpace($ExpectedSerial) -and [string]$res.adb_serial -ne $ExpectedSerial) {
        throw "[AetherLab FAIL-CLOSED] Daemon start response adb_serial='$($res.adb_serial)' != caller-supplied ExpectedSerial='$ExpectedSerial' (refusing wrong-guest targeting, R4-P1-09)."
    }
    return $res
}

function Assert-AetherLabExistingVmPolicy {
    <#
    .SYNOPSIS
        Daemon-backed atomic existing-VM adoption verifier (P0-1 / R3-P0-01):
        calls `POST /api/v1/lab/instances/{id}/adopt` after verifying the listening daemon's
        OS `(pid, sha256)` and asserts `adopted == true`, exact `lease_id`, `vm_pid`,
        `vm_creation_filetime`, `adb_serial`, and `graphics_policy`.
        Returns the verified adoption object if adoptable, `$null` ONLY when the daemon reports
        HTTP 409 (instance stopped/not running), and throws fail-closed on any policy/identity mismatch.
    #>
    param(
        [Parameter(Mandatory)][string]$InstanceId,
        [Parameter(Mandatory)]
        [ValidateSet("safe_software_qa", "single_instance_hardware_test", "approved_multi_instance_hardware_test")]
        [string]$PolicyMode,
        [Parameter(Mandatory)][hashtable]$Headers,
        [string]$ExpectedSerial = "",
        [int]$DaemonPort = 47290,
        [string]$TokenPath = "",
        [string]$RepoRoot = (Split-Path $PSScriptRoot -Parent)
    )
    $session = Invoke-AetherLabDaemonHandshake -PolicyMode $PolicyMode -DaemonPort $DaemonPort -TokenPath $TokenPath
    $payload = @{ expected_policy = $PolicyMode }
    if (-not [string]::IsNullOrWhiteSpace($ExpectedSerial)) {
        $payload["expected_serial"] = $ExpectedSerial
    }
    $body = $payload | ConvertTo-Json -Compress
    try {
        $res = Invoke-AetherLabVerifiedRestMethod -Uri "http://127.0.0.1:$DaemonPort/api/v1/lab/instances/$InstanceId/adopt" -Method Post -Headers $Headers -ContentType "application/json" -Body $body -TimeoutSec 10 -DaemonPort $DaemonPort -PolicyMode $PolicyMode -TokenPath $TokenPath -RepoRoot $RepoRoot
    } catch {
        $statusCode = $null
        if ($_.Exception.Response -and $_.Exception.Response.StatusCode) {
            $statusCode = [int]$_.Exception.Response.StatusCode
        }
        if ($statusCode -eq 409) {
            return $null
        }
        throw "[AetherLab FAIL-CLOSED] Existing-VM adoption rejected for $InstanceId (HTTP $statusCode): $($_.Exception.Message)"
    }
    if (-not $res.adopted) {
        throw "[AetherLab FAIL-CLOSED] Existing-VM adoption returned adopted=false for $InstanceId."
    }
    if ([int]$res.daemon_pid -ne $session.Pid -or [string]$res.daemon_sha256 -ne $session.Sha256) {
        throw "[AetherLab FAIL-CLOSED] Existing-VM adoption daemon identity mismatch."
    }
    if ([string]$res.graphics_policy -ne $PolicyMode) {
        throw "[AetherLab FAIL-CLOSED] Existing-VM adoption policy '$($res.graphics_policy)' != expected '$PolicyMode'."
    }
    if ([string]::IsNullOrWhiteSpace([string]$res.lease_id) -or [int]$res.vm_pid -le 0 -or [uint64]$res.vm_creation_filetime -eq 0) {
        throw "[AetherLab FAIL-CLOSED] Existing-VM adoption missing verified lease/PID/creation_filetime."
    }
    if ([string]::IsNullOrWhiteSpace([string]$res.adb_serial)) {
        throw "[AetherLab FAIL-CLOSED] Existing-VM adoption missing authoritative adb_serial."
    }
    if (-not [string]::IsNullOrWhiteSpace($ExpectedSerial) -and [string]$res.adb_serial -ne $ExpectedSerial) {
        throw "[AetherLab FAIL-CLOSED] Existing-VM adoption serial '$($res.adb_serial)' != expected '$ExpectedSerial'."
    }
    return $res
}

function Assert-AetherLabStillSafe {
    <#
    .SYNOPSIS
        Fast live recheck of EMERGENCY_STOP and active user gaming immediately before launching
        each step or competitor emulator (P1-15).
    #>
    param(
        [string]$RepoRoot = (Split-Path $PSScriptRoot -Parent),
        [switch]$DisallowThirdPartyEmulators
    )
    $cli = Resolve-AetherLabCli -RepoRoot $RepoRoot
    $raw = & $cli status --json 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "[AetherLab FAIL-CLOSED] Coordinator status check failed: $($raw -join "`n")"
    }
    $st = $raw -join "`n" | ConvertFrom-Json
    if ($st.emergency_stop_active) {
        throw "[AetherLab FAIL-CLOSED] EMERGENCY_STOP is active."
    }
    if ($st.active_gaming_processes -and $st.active_gaming_processes.Count -gt 0) {
        $names = ($st.active_gaming_processes | ForEach-Object { "$($_.name)(PID $($_.pid))" }) -join ", "
        throw "[AetherLab FAIL-CLOSED] Active user game detected ($names); halting QA step."
    }
    if ($DisallowThirdPartyEmulators -and $st.running_third_party_emulators -and $st.running_third_party_emulators.Count -gt 0) {
        $names = ($st.running_third_party_emulators | ForEach-Object { "$($_.name)(PID $($_.pid))" }) -join ", "
        throw "[AetherLab FAIL-CLOSED] Pre-existing third-party emulator running ($names); refusing to touch or overlap unrelated instances."
    }
    return $st
}

function Enter-AetherLabHwReservation {
    param(
        [Parameter(Mandatory)][string]$Resource,
        [string]$AgentId = "agent-1",
        [string]$Reason = "QA hardware test",
        [int]$TtlMins = 30,
        [string]$RepoRoot = (Split-Path $PSScriptRoot -Parent)
    )
    $cli = Resolve-AetherLabCli -RepoRoot $RepoRoot
    $out = & $cli reserve-hw --resource $Resource --agent $AgentId --reason $Reason --ttl-mins $TtlMins --owner-pid $PID --json 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "[AetherLab FAIL-CLOSED reserve-hw '$Resource']`n$($out -join "`n")"
    }
    return ($out -join "`n" | ConvertFrom-Json)
}

function Assert-AetherLabHwReservationReady {
    <#
    .SYNOPSIS
        Revalidate reservation token, TTL, EMERGENCY_STOP, gaming guard, driver health hold,
        approval window, zero active Aether VMs, and zero third-party emulators immediately
        before each competitor benchmark launch (P1-15).
    #>
    param(
        [Parameter(Mandatory)][string]$Resource,
        [Parameter(Mandatory)][string]$Token,
        [ValidateSet("single_instance_hardware_test", "approved_multi_instance_hardware_test")]
        [string]$PolicyMode = "single_instance_hardware_test",
        [string]$RepoRoot = (Split-Path $PSScriptRoot -Parent)
    )
    $cli = Resolve-AetherLabCli -RepoRoot $RepoRoot
    $out = & $cli verify-hw-reservation --resource $Resource --token $Token --mode $PolicyMode --json 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "[AetherLab FAIL-CLOSED verify-hw-reservation '$Resource']`n$($out -join "`n")"
    }
    return ($out -join "`n" | ConvertFrom-Json)
}

function Exit-AetherLabHwReservation {
    param(
        [Parameter(Mandatory)][string]$Resource,
        [Parameter(Mandatory)][string]$Token,
        [string]$RepoRoot = (Split-Path $PSScriptRoot -Parent)
    )
    if ([string]::IsNullOrWhiteSpace($Token)) { return }
    try {
        $cli = Resolve-AetherLabCli -RepoRoot $RepoRoot
        $out = & $cli release-hw --resource $Resource --token $Token --json 2>&1
        if ($LASTEXITCODE -ne 0) {
            Write-Warning "[AetherLab WARNING] Failed releasing hardware reservation '$Resource' (exit=$LASTEXITCODE): $($out -join ' ')"
        }
    } catch {
        Write-Warning "[AetherLab WARNING] Exception releasing hardware reservation '$Resource': $($_.Exception.Message)"
    }
}

function Assert-AetherVmNoHwVulkan {
    param(
        [Parameter(Mandatory)][int]$VmPid,
        [switch]$AllowUninitialized,
        [string]$RepoRoot = (Split-Path $PSScriptRoot -Parent)
    )
    $cli = Resolve-AetherLabCli -RepoRoot $RepoRoot
    $argsList = @("verify-no-hw-vulkan", "--pid", $VmPid.ToString(), "--json")
    if ($AllowUninitialized) { $argsList += "--allow-uninitialized" }
    $out = & $cli @argsList 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "[AetherLab FAIL-CLOSED verify-no-hw-vulkan PID=$VmPid]`n$($out -join "`n")"
    }
    return ($out -join "`n" | ConvertFrom-Json)
}

function Invoke-AetherLabVerifiedRestMethod {
    <#
    .SYNOPSIS
        Authenticated daemon HTTP helper that re-verifies unique IPv4 loopback port ownership AND
        exact `(pid, creation_filetime, executable_path)` against the pinned verified session
        IMMEDIATELY before every REST request carrying HostAdmin credentials (P0-1).
    #>
    param(
        [Parameter(Mandatory)][string]$Uri,
        [string]$Method = "Get",
        [Parameter(Mandatory)][hashtable]$Headers,
        [string]$ContentType = "",
        [string]$Body = "",
        [int]$TimeoutSec = 15,
        [int]$DaemonPort = 47290,
        [string]$PolicyMode = "safe_software_qa",
        [string]$TokenPath = "",
        [string]$RepoRoot = (Split-Path $PSScriptRoot -Parent)
    )
    if (-not $script:AetherLabVerifiedSession -or [int]$script:AetherLabVerifiedSession.Port -ne $DaemonPort) {
        $null = Invoke-AetherLabDaemonHandshake -PolicyMode $PolicyMode -DaemonPort $DaemonPort -TokenPath $TokenPath -RepoRoot $RepoRoot
    }
    $s = $script:AetherLabVerifiedSession
    $conns = @(Get-NetTCPConnection -LocalPort $DaemonPort -State Listen -ErrorAction Stop |
        Where-Object { $_.LocalAddress -eq "127.0.0.1" -or $_.LocalAddress -eq "0.0.0.0" })
    $pids = @($conns | Select-Object -ExpandProperty OwningProcess -Unique)
    if ($pids.Count -ne 1 -or [int]$pids[0] -ne [int]$s.Pid) {
        throw "[AetherLab FAIL-CLOSED] Port $DaemonPort listener changed before authenticated request (expected PID $($s.Pid), found: $($pids -join ', ')); refusing to send HostAdmin token."
    }
    $proc = Get-Process -Id ([int]$s.Pid) -ErrorAction Stop
    if ($proc.StartTime.ToFileTimeUtc() -ne [int64]$s.CreationFiletime -or $proc.Path -ine [string]$s.DaemonExe) {
        throw "[AetherLab FAIL-CLOSED] Listening daemon PID $($s.Pid) identity changed before authenticated request; refusing to send HostAdmin token."
    }
    $invokeParams = @{
        Uri         = $Uri
        Method      = $Method
        Headers     = $Headers
        TimeoutSec  = $TimeoutSec
        ErrorAction = "Stop"
    }
    if (-not [string]::IsNullOrEmpty($ContentType)) { $invokeParams["ContentType"] = $ContentType }
    if (-not [string]::IsNullOrEmpty($Body)) { $invokeParams["Body"] = $Body }
    return (Invoke-RestMethod @invokeParams)
}

function Invoke-AetherLabEmergencyStop {
    param(
        [Parameter(Mandatory)][string]$Reason,
        [string]$By = "agent-1",
        [string]$RepoRoot = (Split-Path $PSScriptRoot -Parent)
    )
    # P1-13: Wrap CLI resolution AND invocation in try/catch so ANY failure always writes the
    # durable machine-wide `EMERGENCY_STOP` sentinel on disk (which persists across process exit).
    $cliErr = $null
    try {
        $cli = Resolve-AetherLabCli -RepoRoot $RepoRoot
        $out = & $cli emergency-stop --reason $Reason --by $By --json 2>&1
        if ($LASTEXITCODE -eq 0) {
            return $out
        }
        $cliErr = "exit=$($LASTEXITCODE): $($out -join ' ')"
    } catch {
        $cliErr = $_.Exception.Message
    }

    $progData = [Environment]::GetFolderPath('CommonApplicationData')
    $sentinel = Join-Path $progData "aetherdroid\lab-coordinator\EMERGENCY_STOP"
    try {
        New-Item -ItemType Directory -Force -Path (Split-Path $sentinel) | Out-Null
        Set-Content -LiteralPath $sentinel -Value "$By : $Reason" -Encoding UTF8 -ErrorAction Stop
    } catch {
        throw "[AetherLab FAIL-CLOSED] emergency-stop CLI failed ($cliErr) AND durable fallback sentinel write failed: $($_.Exception.Message)"
    }
    Write-Warning "[AetherLab FAIL-CLOSED] emergency-stop CLI failed ($cliErr); wrote durable machine-wide EMERGENCY_STOP sentinel at $sentinel"
    return [pscustomobject]@{ emergency_stop = $true; fallback_sentinel = $sentinel }
}

Export-ModuleMember -Function Resolve-AetherLabCli, Invoke-AetherLabDaemonHandshake, Invoke-AetherLabVerifiedRestMethod, Assert-AetherLabQaPreflight, Invoke-AetherLabStartInstance, Assert-AetherLabExistingVmPolicy, Assert-AetherLabStillSafe, Enter-AetherLabHwReservation, Assert-AetherLabHwReservationReady, Exit-AetherLabHwReservation, Assert-AetherVmNoHwVulkan, Invoke-AetherLabEmergencyStop
