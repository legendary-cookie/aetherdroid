//! `aether-lab` — Machine-Wide Aether Lab Coordinator CLI for Agents 1–4, scripts, and operators.

use aetherdroid_core::GraphicsBackend;
use aetherdroid_lab::{
    resolve_graphics_launch_plan, scan_workspaces_for_binaries, verify_binary_not_quarantined,
    verify_process_no_hw_vulkan, verify_runtime_directory, BinaryClassification,
    GraphicsPolicyMode, GraphicsPolicyRequest, LabCoordinator, SnapshotPreflightRequest,
    VmLeaseRequest,
};
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;
use uuid::Uuid;

#[derive(Parser, Debug)]
#[command(
    name = "aether-lab",
    about = "Machine-wide Aether Lab Coordinator, binary validator, and graphics policy CLI"
)]
struct Cli {
    /// Emit compact machine-readable JSON output.
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Show machine-wide coordinator status, active leases, gaming guard, and host headroom.
    Status,
    /// Verify runtime directory SHA-256 checksums and optional daemon binary against manifest.
    CheckBinaries {
        #[arg(long)]
        runtime_root: PathBuf,
        #[arg(long)]
        daemon_exe: Option<PathBuf>,
    },
    /// Read-only scan of workspaces (e.g. scratch/) for stale/quarantined executables.
    ScanWorkspaces {
        #[arg(long)]
        root: PathBuf,
    },
    /// Read-only Windows Event Log scan for GPU TDR / unexpected shutdowns / crash faults.
    CheckDriverEvents {
        #[arg(long, default_value_t = 24)]
        hours: u32,
        #[arg(long, default_value_t = false)]
        arm_hold: bool,
    },
    /// Resolve & validate effective runtime graphics arguments and env vars for a policy mode.
    ResolveGraphics {
        #[arg(long, default_value = "safe_software_qa")]
        mode: String,
        #[arg(long)]
        runtime_root: PathBuf,
        #[arg(long, default_value_t = false)]
        quickboot: bool,
    },
    /// Acquire a fail-closed machine-wide VM lease (prints lease_id; call release-vm in finally!).
    AcquireVm {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        workspace: String,
        #[arg(long)]
        instance: String,
        #[arg(long, default_value = "safe_software_qa")]
        mode: String,
        #[arg(long)]
        runtime_root: PathBuf,
        #[arg(long)]
        daemon_exe: Option<PathBuf>,
        #[arg(long, default_value_t = 2)]
        vcpus: u32,
        #[arg(long, default_value_t = 2048)]
        ram_mb: u32,
        #[arg(long, default_value_t = false)]
        quickboot: bool,
        #[arg(long, default_value_t = false)]
        uses_snapshots: bool,
        /// Optional live owner PID (pass caller script PID such as PowerShell `$PID`).
        #[arg(long)]
        owner_pid: Option<u32>,
    },
    /// Non-acquiring fail-closed preflight check for daemon-driven QA scripts.
    PreflightQa {
        #[arg(long)]
        agent: String,
        #[arg(long, default_value = "safe_software_qa")]
        mode: String,
        #[arg(long)]
        runtime_root: PathBuf,
        #[arg(long)]
        daemon_exe: Option<PathBuf>,
        #[arg(long, default_value_t = 1)]
        max_vms: usize,
        #[arg(long, default_value_t = false)]
        uses_snapshots: bool,
    },
    /// Attach a spawned child VM PID to an existing lease (optionally verify software DLL isolation).
    AttachVmPid {
        #[arg(long)]
        lease_id: Uuid,
        #[arg(long)]
        pid: u32,
        #[arg(long, default_value_t = false)]
        verify_software_dlls: bool,
    },
    /// Release a VM lease by UUID.
    ReleaseVm {
        #[arg(long)]
        lease_id: Uuid,
    },
    /// Check a live VM PID's loaded modules to prove zero hardware GPU Vulkan/GL ICDs are loaded.
    VerifyNoHwVulkan {
        #[arg(long)]
        pid: u32,
    },
    /// Preflight check for snapshot create/restore operations (fails closed while gaming).
    PreflightSnapshot {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        instance: String,
        #[arg(long, default_value = "safe_software_qa")]
        mode: String,
    },
    /// Reserve a named shared hardware target (e.g. primary-rx9070xt, s22-ultra, asus-tp3407s).
    ReserveHw {
        #[arg(long)]
        resource: String,
        #[arg(long)]
        agent: String,
        #[arg(long)]
        reason: String,
        #[arg(long, default_value_t = 30)]
        ttl_mins: u32,
        #[arg(long)]
        owner_pid: Option<u32>,
    },
    /// Release a named hardware reservation.
    ReleaseHw {
        #[arg(long)]
        resource: String,
        #[arg(long)]
        agent: String,
    },
    /// Terminate ONLY the verified owned VM process for a lease and release the lease.
    CleanupOwned {
        #[arg(long)]
        lease_id: Uuid,
    },
    /// Arm machine-wide EMERGENCY_STOP immediately across all workspaces.
    EmergencyStop {
        #[arg(long)]
        reason: String,
        #[arg(long, default_value = "operator")]
        by: String,
    },
    /// Clear machine-wide EMERGENCY_STOP.
    ClearEmergencyStop {
        #[arg(long, default_value = "operator")]
        by: String,
    },
    /// Grant a time-bounded user-approved hardware-Vulkan testing window.
    GrantHwWindow {
        #[arg(long)]
        mode: String,
        #[arg(long, default_value_t = 1)]
        max_vms: usize,
        #[arg(long, default_value_t = 30)]
        ttl_mins: u32,
        #[arg(long)]
        approved_by: String,
        #[arg(long)]
        reason: String,
        #[arg(long, default_value_t = false)]
        allow_snapshots: bool,
    },
    /// Revoke any active hardware-Vulkan testing window.
    RevokeHwWindow,
    /// Acknowledge driver health hold for a bounded duration after review.
    AckDriverHold {
        #[arg(long)]
        by: String,
        #[arg(long, default_value_t = 12)]
        ttl_hours: u32,
    },
    /// Sync canonical runtime/runtime-manifest.json into machine-wide coordinator storage.
    SyncManifest {
        #[arg(long)]
        source: PathBuf,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("[aether-lab FAIL-CLOSED] {err}");
            ExitCode::from(90)
        }
    }
}

fn print_out<T: serde::Serialize>(json_mode: bool, val: &T, human: &str) {
    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(val).unwrap_or_else(|_| "{}".into())
        );
    } else {
        println!("{human}");
    }
}

fn run(cli: Cli) -> aetherdroid_lab::Result<ExitCode> {
    let coord = LabCoordinator::open_default();
    match cli.cmd {
        Cmd::Status => {
            let st = coord.status()?;
            let human = format!(
                "Coordinator Dir : {}\nEmergency Stop  : {}\nDriver Hold     : {}\nActive Games    : {}\nActive Leases   : {} (reserved {} vCPU, {} MB RAM)\nUntracked VMs   : {}\nHost Headroom   : CPU {:.1}%, Free RAM {} MB / {} MB",
                st.coordinator_dir.display(),
                st.emergency_stop_active,
                st.state.driver_health_hold.active,
                st.active_gaming_processes.len(),
                st.state.vm_leases.len(),
                st.reserved_vcpus,
                st.reserved_ram_mb,
                st.untracked_aether_vms.len(),
                st.host_cpu_pct,
                st.host_available_ram_mb,
                st.host_total_ram_mb,
            );
            print_out(cli.json, &st, &human);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::CheckBinaries {
            runtime_root,
            daemon_exe,
        } => {
            let manifest = coord.load_manifest()?;
            let rt_report = verify_runtime_directory(&runtime_root, &manifest);
            let daemon_check = daemon_exe
                .as_deref()
                .map(|p| verify_binary_not_quarantined(p, &manifest));
            let daemon_ok = daemon_check.as_ref().map(|r| r.is_ok()).unwrap_or(true);
            let payload = serde_json::json!({
                "passed": rt_report.passed && daemon_ok,
                "runtime": rt_report,
                "daemon_sha256": daemon_check.as_ref().and_then(|r| r.as_ref().ok()),
                "daemon_error": daemon_check.as_ref().and_then(|r| r.as_ref().err().map(|e| e.to_string())),
            });
            print_out(
                cli.json,
                &payload,
                &format!(
                    "Runtime check: {} | Daemon check: {}",
                    if rt_report.passed { "PASS" } else { "FAIL" },
                    if daemon_ok { "PASS" } else { "FAIL" }
                ),
            );
            if rt_report.passed && daemon_ok {
                Ok(ExitCode::SUCCESS)
            } else {
                Ok(ExitCode::from(91))
            }
        }
        Cmd::ScanWorkspaces { root } => {
            let manifest = coord.load_manifest()?;
            let records = scan_workspaces_for_binaries(&root, &manifest);
            let quarantined = records
                .iter()
                .filter(|r| {
                    matches!(
                        r.classification,
                        BinaryClassification::QuarantinedStale
                            | BinaryClassification::RuntimeHashMismatch
                    )
                })
                .count();
            let payload = serde_json::json!({
                "root": root,
                "total_binaries_scanned": records.len(),
                "stale_or_mismatched_count": quarantined,
                "records": records,
            });
            print_out(
                cli.json,
                &payload,
                &format!(
                    "Scanned {} binaries under {}: {} stale/mismatched flagged",
                    records.len(),
                    root.display(),
                    quarantined
                ),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::CheckDriverEvents { hours, arm_hold } => {
            let (events, hold) = coord.check_and_record_driver_events(hours, arm_hold)?;
            let payload = serde_json::json!({
                "lookback_hours": hours,
                "events_count": events.len(),
                "driver_health_hold": hold,
                "events": events,
            });
            print_out(
                cli.json,
                &payload,
                &format!(
                    "Driver/freeze events in last {hours}h: {} | driver_health_hold.active={}",
                    events.len(),
                    hold.active
                ),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::ResolveGraphics {
            mode,
            runtime_root,
            quickboot,
        } => {
            let parsed = GraphicsPolicyMode::parse_str(&mode)?;
            let manifest = coord.load_manifest()?;
            let plan = resolve_graphics_launch_plan(
                &GraphicsPolicyRequest {
                    policy_mode: parsed,
                    requested_backend: GraphicsBackend::Auto,
                    runtime_root,
                    quickboot_enabled: quickboot,
                    encrypt_userdata: false,
                    extra_features: vec![],
                    vulkan_loader_version_override: None,
                },
                &manifest,
            )?;
            print_out(
                cli.json,
                &plan,
                &format!(
                    "Mode={} -> -gpu {} -feature {} (uses_host_gpu={}, sw_dll_audit={})",
                    plan.policy_mode.as_str(),
                    plan.gpu_arg,
                    plan.feature_flag_csv(),
                    plan.uses_host_gpu,
                    plan.requires_post_spawn_dll_audit
                ),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::AcquireVm {
            agent,
            workspace,
            instance,
            mode,
            runtime_root,
            daemon_exe,
            vcpus,
            ram_mb,
            quickboot,
            uses_snapshots,
            owner_pid,
        } => {
            let parsed = GraphicsPolicyMode::parse_str(&mode)?;
            let guard = coord.preflight_and_acquire_vm(&VmLeaseRequest {
                agent_id: agent,
                workspace_path: workspace,
                instance_id: instance,
                mode: parsed,
                requested_backend: GraphicsBackend::Auto,
                vcpus,
                ram_mb,
                quickboot_enabled: quickboot,
                encrypt_userdata: false,
                uses_snapshots,
                extra_features: vec![],
                runtime_root,
                daemon_exe,
                verify_aether_runtime_checksums: true,
                owner_pid_override: owner_pid,
                synthetic_test_bypass_host_probes: false,
                vulkan_loader_version_override: None,
            })?;
            // Keep the lease persisted after CLI process exits (caller MUST call `release-vm` in finally!).
            let lease = guard.lease.clone();
            let plan = guard.graphics_plan.clone();
            std::mem::forget(guard);
            let payload = serde_json::json!({
                "lease": lease,
                "graphics_plan": plan,
            });
            print_out(
                cli.json,
                &payload,
                &format!("Granted VM lease {}", lease.lease_id),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::PreflightQa {
            agent,
            mode,
            runtime_root,
            daemon_exe,
            max_vms,
            uses_snapshots,
        } => {
            let parsed = GraphicsPolicyMode::parse_str(&mode)?;
            if max_vms > 1 && parsed != GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest {
                return Err(aetherdroid_lab::LabError::SafetyBlocked(format!(
                    "multi-instance QA ({max_vms} VMs) requires mode=approved_multi_instance_hardware_test with an explicit coordinator approval window (requested mode `{}`)",
                    parsed.as_str()
                )));
            }
            // Acquire and immediately release a transient lease to execute EVERY fail-closed
            // coordinator check (emergency stop, binaries, gaming guard, driver hold, approval window,
            // untracked VMs, CPU/RAM budgets, graphics policy) without double-booking the daemon!
            let guard = coord.preflight_and_acquire_vm(&VmLeaseRequest {
                agent_id: agent,
                workspace_path: std::env::current_dir()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                instance_id: "preflight-check".into(),
                mode: parsed,
                requested_backend: GraphicsBackend::Auto,
                vcpus: 2,
                ram_mb: 2048,
                quickboot_enabled: false,
                encrypt_userdata: false,
                uses_snapshots,
                extra_features: vec![],
                runtime_root,
                daemon_exe,
                verify_aether_runtime_checksums: true,
                owner_pid_override: None,
                synthetic_test_bypass_host_probes: false,
                vulkan_loader_version_override: None,
            })?;
            let plan = guard.graphics_plan.clone();
            guard.release()?;
            let payload = serde_json::json!({
                "allowed": true,
                "mode": parsed.as_str(),
                "graphics_plan": plan,
            });
            print_out(
                cli.json,
                &payload,
                &format!(
                    "Preflight QA passed for mode={} (-gpu {})",
                    parsed.as_str(),
                    plan.gpu_arg
                ),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::AttachVmPid {
            lease_id,
            pid,
            verify_software_dlls,
        } => {
            let start = aetherdroid_lab::win_probe::query_process_identity(pid)
                .map(|p| p.start_time_unix)
                .unwrap_or(0);
            coord.attach_vm_pid(lease_id, pid, start)?;
            if verify_software_dlls {
                let manifest = coord.load_manifest()?;
                let audit = verify_process_no_hw_vulkan(
                    pid,
                    &manifest.blocked_hw_vulkan_dlls_in_software_mode,
                );
                print_out(
                    cli.json,
                    &audit,
                    &format!(
                        "Attached PID {pid} to {lease_id} | SW DLL audit passed={}",
                        audit.passed
                    ),
                );
                if !audit.passed {
                    return Ok(ExitCode::from(92));
                }
            } else {
                let payload = serde_json::json!({ "lease_id": lease_id, "vm_pid": pid, "vm_start_time_unix": start });
                print_out(
                    cli.json,
                    &payload,
                    &format!("Attached PID {pid} to lease {lease_id}"),
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::ReleaseVm { lease_id } => {
            let removed = coord.release_vm_lease(lease_id)?;
            let payload = serde_json::json!({ "lease_id": lease_id, "released": removed });
            print_out(
                cli.json,
                &payload,
                &format!("Release lease {lease_id}: removed={removed}"),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::VerifyNoHwVulkan { pid } => {
            let manifest = coord.load_manifest()?;
            let audit =
                verify_process_no_hw_vulkan(pid, &manifest.blocked_hw_vulkan_dlls_in_software_mode);
            print_out(
                cli.json,
                &audit,
                &format!(
                    "PID {pid} alive={} modules={} blocked_hw={:?} passed={}",
                    audit.alive,
                    audit.total_modules_inspected,
                    audit.blocked_hw_vulkan_dlls_loaded,
                    audit.passed
                ),
            );
            if audit.passed {
                Ok(ExitCode::SUCCESS)
            } else {
                Ok(ExitCode::from(92))
            }
        }
        Cmd::PreflightSnapshot {
            agent,
            instance,
            mode,
        } => {
            let parsed = GraphicsPolicyMode::parse_str(&mode)?;
            coord.preflight_snapshot_op(&SnapshotPreflightRequest {
                agent_id: agent,
                instance_id: instance,
                policy_mode: parsed,
            })?;
            let payload = serde_json::json!({ "allowed": true });
            print_out(cli.json, &payload, "Snapshot preflight allowed");
            Ok(ExitCode::SUCCESS)
        }
        Cmd::ReserveHw {
            resource,
            agent,
            reason,
            ttl_mins,
            owner_pid,
        } => {
            let res = coord.reserve_hardware(&resource, &agent, &reason, ttl_mins, owner_pid)?;
            print_out(
                cli.json,
                &res,
                &format!(
                    "Reserved {} for {} until {}",
                    res.resource, res.agent_id, res.expires_utc
                ),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::ReleaseHw { resource, agent } => {
            let ok = coord.release_hardware(&resource, &agent)?;
            let payload = serde_json::json!({ "resource": resource, "released": ok });
            print_out(cli.json, &payload, &format!("Released {resource}: {ok}"));
            Ok(ExitCode::SUCCESS)
        }
        Cmd::CleanupOwned { lease_id } => {
            let killed = coord.cleanup_owned_lease(lease_id)?;
            let payload = serde_json::json!({ "lease_id": lease_id, "terminated": killed });
            print_out(
                cli.json,
                &payload,
                &format!("Cleanup owned lease {lease_id}: terminated={killed}"),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::EmergencyStop { reason, by } => {
            let st = coord.trigger_emergency_stop(&reason, &by)?;
            print_out(
                cli.json,
                &st,
                &format!("EMERGENCY_STOP ARMED by {by}: {reason}"),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::ClearEmergencyStop { by } => {
            let rem = coord.clear_emergency_stop(&by)?;
            let payload = serde_json::json!({ "cleared_by": by, "remaining_sentinels": rem });
            print_out(
                cli.json,
                &payload,
                &format!(
                    "EMERGENCY_STOP cleared by {by} (remaining sentinels: {})",
                    rem.len()
                ),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::GrantHwWindow {
            mode,
            max_vms,
            ttl_mins,
            approved_by,
            reason,
            allow_snapshots,
        } => {
            let parsed = GraphicsPolicyMode::parse_str(&mode)?;
            let win = coord.grant_hw_approval_window(
                parsed,
                max_vms,
                ttl_mins,
                &approved_by,
                &reason,
                allow_snapshots,
            )?;
            print_out(
                cli.json,
                &win,
                &format!(
                    "Granted HW window mode={} max_vms={} snapshots={} until {}",
                    win.mode.as_str(),
                    win.max_vms,
                    win.allow_snapshots,
                    win.expires_utc
                ),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::RevokeHwWindow => {
            coord.revoke_hw_approval_window()?;
            let payload = serde_json::json!({ "revoked": true });
            print_out(cli.json, &payload, "Hardware approval window revoked");
            Ok(ExitCode::SUCCESS)
        }
        Cmd::AckDriverHold { by, ttl_hours } => {
            let hold = coord.acknowledge_driver_hold(&by, ttl_hours)?;
            print_out(
                cli.json,
                &hold,
                &format!(
                    "Driver health hold acknowledged by {by} until {:?}",
                    hold.acknowledged_until_utc
                ),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::SyncManifest { source } => {
            let dest = coord.sync_manifest_from(&source)?;
            let payload = serde_json::json!({ "synced_to": dest });
            print_out(
                cli.json,
                &payload,
                &format!("Manifest synced to {}", dest.display()),
            );
            Ok(ExitCode::SUCCESS)
        }
    }
}
