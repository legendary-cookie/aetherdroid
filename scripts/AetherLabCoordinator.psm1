<#
.SYNOPSIS
    Shared PowerShell wrapper around the machine-wide `aether-lab.exe` Coordinator CLI.
    Fails closed on any safety violation, stale/legacy daemon, policy mismatch (P0-1),
    active user game, driver hold, missing coordinator executable, or active EMERGENCY_STOP.
#>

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

function Assert-AetherLabQaPreflight {
    <#
    .SYNOPSIS
        Fail-closed preflight check for daemon-driven QA scripts. Defaults to `safe_software_qa`.
        Performs an authenticated daemon policy handshake (`GET /api/v1/lab/status`) when a daemon
        is listening on port 47290, rejecting legacy daemons or mismatched graphics policies (P0-1),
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
        if ([string]::IsNullOrWhiteSpace($DaemonExe)) {
            $cand = Join-Path $RepoRoot "target\release\aetherdroidd.exe"
            if (Test-Path -LiteralPath $cand) { $DaemonExe = $cand }
        }

        # Authenticated daemon policy & identity handshake when port is listening (P0-1 / P1-16).
        $listeningPid = (Get-NetTCPConnection -LocalPort $DaemonPort -State Listen -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty OwningProcess)
        if ($listeningPid) {
            $liveProc = Get-Process -Id $listeningPid -ErrorAction SilentlyContinue
            if (-not $liveProc -or -not $liveProc.Path) {
                throw "[AetherLab FAIL-CLOSED] Listening daemon PID $listeningPid executable path cannot be inspected."
            }
            $DaemonExe = $liveProc.Path

            $tokPath = Join-Path $env:LOCALAPPDATA "aetherdroid\AetherDroid\data\api.token"
            if (-not (Test-Path -LiteralPath $tokPath)) {
                throw "[AetherLab FAIL-CLOSED] Daemon listening on port $DaemonPort but API token missing at $tokPath."
            }
            $tok = (Get-Content -LiteralPath $tokPath -Raw).Trim()
            try {
                $labSt = Invoke-RestMethod -Uri "http://127.0.0.1:$DaemonPort/api/v1/lab/status" -Headers @{ Authorization = "Bearer $tok" } -TimeoutSec 5
            } catch {
                throw "[AetherLab FAIL-CLOSED] Listening daemon on port $DaemonPort failed /api/v1/lab/status handshake (legacy/pre-coordinator daemon): $($_.Exception.Message)"
            }
            if ([int]$labSt.protocol_version -lt 2) {
                throw "[AetherLab FAIL-CLOSED] Listening daemon protocol_version=$($labSt.protocol_version) < 2; upgrade daemon before running QA."
            }
            if ([int]$labSt.daemon_pid -ne [int]$listeningPid) {
                throw "[AetherLab FAIL-CLOSED] Listening daemon PID mismatch (OS=$listeningPid vs API=$($labSt.daemon_pid))."
            }
            $diskSha = (Get-FileHash -LiteralPath $DaemonExe -Algorithm SHA256).Hash.ToLowerInvariant()
            if ([string]$labSt.daemon_sha256 -ne $diskSha) {
                throw "[AetherLab FAIL-CLOSED] Listening daemon SHA-256 mismatch (OS=$diskSha vs API=$($labSt.daemon_sha256))."
            }
            if ($labSt.daemon_graphics_policy -ne $PolicyMode) {
                throw "[AetherLab FAIL-CLOSED] Listening daemon graphics policy '$($labSt.daemon_graphics_policy)' != requested QA policy '$PolicyMode'. Restart daemon with `--graphics-policy $PolicyMode` (never run QA through a consumer daemon)."
            }
        }

        $argsList = @(
            "preflight-qa",
            "--agent", $AgentId,
            "--mode", $PolicyMode,
            "--runtime-root", $RuntimeRoot,
            "--max-vms", $MaxVms.ToString(),
            "--ram-mb-per-vm", $RamMbPerVm.ToString(),
            "--json"
        )
        if (-not [string]::IsNullOrWhiteSpace($DaemonExe)) {
            $argsList += @("--daemon-exe", $DaemonExe)
        }
        if ($UsesSnapshots) {
            $argsList += "--uses-snapshots"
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
        Start an instance through aetherdroidd.exe with explicit server-side `graphics_policy`
        binding (P0-1) so QA workloads can never silently escalate to consumer hardware Vulkan.
    #>
    param(
        [Parameter(Mandatory)][string]$InstanceId,
        [Parameter(Mandatory)][hashtable]$Headers,
        [Parameter(Mandatory)]
        [ValidateSet("safe_software_qa", "single_instance_hardware_test", "approved_multi_instance_hardware_test")]
        [string]$PolicyMode,
        [int]$DaemonPort = 47290
    )
    $body = @{ graphics_policy = $PolicyMode } | ConvertTo-Json -Compress
    $res = Invoke-RestMethod -Uri "http://127.0.0.1:$DaemonPort/api/v1/instances/$InstanceId/start" -Method Post -Headers $Headers -ContentType "application/json" -Body $body
    if ($res.graphics_policy -and $res.graphics_policy -ne $PolicyMode) {
        throw "[AetherLab FAIL-CLOSED] Daemon started instance $InstanceId under unexpected policy '$($res.graphics_policy)' (expected '$PolicyMode')."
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

function Exit-AetherLabHwReservation {
    param(
        [Parameter(Mandatory)][string]$Resource,
        [Parameter(Mandatory)][string]$Token,
        [string]$RepoRoot = (Split-Path $PSScriptRoot -Parent)
    )
    if ([string]::IsNullOrWhiteSpace($Token)) { return }
    try {
        $cli = Resolve-AetherLabCli -RepoRoot $RepoRoot
        & $cli release-hw --resource $Resource --token $Token 2>&1 | Out-Null
    } catch {}
}

function Assert-AetherVmNoHwVulkan {
    param(
        [Parameter(Mandatory)][int]$VmPid,
        [switch]$RequireSwIcdLoaded,
        [string]$RepoRoot = (Split-Path $PSScriptRoot -Parent)
    )
    $cli = Resolve-AetherLabCli -RepoRoot $RepoRoot
    $argsList = @("verify-no-hw-vulkan", "--pid", $VmPid.ToString(), "--json")
    if ($RequireSwIcdLoaded) { $argsList += "--require-sw-icd-loaded" }
    $out = & $cli @argsList 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "[AetherLab FAIL-CLOSED verify-no-hw-vulkan PID=$VmPid]`n$($out -join "`n")"
    }
    return ($out -join "`n" | ConvertFrom-Json)
}

function Invoke-AetherLabEmergencyStop {
    param(
        [Parameter(Mandatory)][string]$Reason,
        [string]$By = "agent-1",
        [string]$RepoRoot = (Split-Path $PSScriptRoot -Parent)
    )
    $cli = Resolve-AetherLabCli -RepoRoot $RepoRoot
    & $cli emergency-stop --reason $Reason --by $By --json
}

Export-ModuleMember -Function Resolve-AetherLabCli, Assert-AetherLabQaPreflight, Invoke-AetherLabStartInstance, Assert-AetherLabStillSafe, Enter-AetherLabHwReservation, Exit-AetherLabHwReservation, Assert-AetherVmNoHwVulkan, Invoke-AetherLabEmergencyStop
