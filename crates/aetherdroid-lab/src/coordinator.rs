//! Machine-Wide **Aether Lab Coordinator** implementation.
//!
//! Coordinates GPU reservations, cross-workspace VM leases, runtime binary validation,
//! CPU/RAM budgets, shared hardware locks, active gaming guards, Windows Event Log driver
//! health holds, owned-process cleanup, persistent JSONL session logs, and `EMERGENCY_STOP`
//! across all Git worktrees and agents on the workstation.

use crate::graphics_policy::{
    resolve_graphics_launch_plan, GraphicsLaunchPlan, GraphicsPolicyMode, GraphicsPolicyRequest,
};
use crate::manifest::{
    load_manifest_with_floor, verify_binary_not_quarantined, verify_runtime_directory,
    RuntimeManifest,
};
use crate::win_probe::{
    detect_active_gaming_processes, detect_running_emulator_vms, is_same_live_process,
    query_process_identity, sample_host_compute_headroom, scan_recent_driver_events,
    terminate_owned_process, verify_process_no_hw_vulkan, DriverEventRecord, ExclusiveFileLock,
    ObservedProcess, ProcessDllAudit,
};
use crate::{LabError, Result};
use aetherdroid_core::GraphicsBackend;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

const STATE_SCHEMA_VERSION: u32 = 1;
const LOCK_TIMEOUT: Duration = Duration::from_secs(10);
pub const PRIMARY_GPU_RESOURCE: &str = "primary-rx9070xt";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EmergencyStopState {
    pub active: bool,
    pub reason: Option<String>,
    pub triggered_by: Option<String>,
    pub triggered_utc: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DriverHealthHold {
    pub active: bool,
    pub reason: Option<String>,
    pub events_detected: usize,
    pub latest_event_utc: Option<String>,
    pub acknowledged_by: Option<String>,
    pub acknowledged_until_utc: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HwApprovalWindow {
    pub mode: GraphicsPolicyMode,
    pub max_vms: usize,
    pub allow_snapshots: bool,
    pub approved_by: String,
    pub reason: String,
    pub granted_utc: String,
    pub expires_utc: String,
}

impl HwApprovalWindow {
    pub fn is_valid_now(&self) -> bool {
        DateTime::parse_from_rfc3339(&self.expires_utc)
            .map(|dt| dt.with_timezone(&Utc) > Utc::now())
            .unwrap_or(false)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VmLease {
    pub lease_id: Uuid,
    pub agent_id: String,
    pub workspace_path: String,
    pub instance_id: String,
    pub mode: GraphicsPolicyMode,
    pub uses_host_gpu: bool,
    pub uses_snapshots: bool,
    pub vcpus: u32,
    pub ram_mb: u32,
    pub owner_pid: u32,
    pub owner_start_time_unix: u64,
    pub vm_pid: Option<u32>,
    pub vm_start_time_unix: Option<u64>,
    pub runtime_vm_sha256: Option<String>,
    pub daemon_sha256: Option<String>,
    pub created_utc: String,
    pub heartbeat_utc: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareReservation {
    pub resource: String,
    pub agent_id: String,
    pub reason: String,
    pub owner_pid: u32,
    pub owner_start_time_unix: u64,
    pub reserved_utc: String,
    pub expires_utc: String,
}

impl HardwareReservation {
    pub fn is_expired(&self) -> bool {
        DateTime::parse_from_rfc3339(&self.expires_utc)
            .map(|dt| dt.with_timezone(&Utc) <= Utc::now())
            .unwrap_or(true)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoordinatorState {
    pub schema_version: u32,
    pub updated_utc: String,
    pub emergency_stop: EmergencyStopState,
    pub driver_health_hold: DriverHealthHold,
    pub hw_approval_window: Option<HwApprovalWindow>,
    pub vm_leases: BTreeMap<Uuid, VmLease>,
    pub hardware_reservations: BTreeMap<String, HardwareReservation>,
    pub cpu_budget_max_host_pct: f32,
    pub ram_budget_min_free_mb_qa: u64,
    pub ram_budget_min_free_mb_consumer: u64,
    pub max_concurrent_software_vms: usize,
    pub max_concurrent_hw_vms_default: usize,
}

impl Default for CoordinatorState {
    fn default() -> Self {
        Self {
            schema_version: STATE_SCHEMA_VERSION,
            updated_utc: Utc::now().to_rfc3339(),
            emergency_stop: EmergencyStopState::default(),
            driver_health_hold: DriverHealthHold::default(),
            hw_approval_window: None,
            vm_leases: BTreeMap::new(),
            hardware_reservations: BTreeMap::new(),
            cpu_budget_max_host_pct: 70.0,
            ram_budget_min_free_mb_qa: 6144,
            ram_budget_min_free_mb_consumer: 2048,
            max_concurrent_software_vms: 1,
            max_concurrent_hw_vms_default: 1,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoordinatorStatusReport {
    pub coordinator_dir: PathBuf,
    pub emergency_stop_active: bool,
    pub emergency_stop_sentinels_found: Vec<PathBuf>,
    pub active_gaming_processes: Vec<ObservedProcess>,
    pub running_aether_vms: Vec<ObservedProcess>,
    pub running_third_party_emulators: Vec<ObservedProcess>,
    pub untracked_aether_vms: Vec<ObservedProcess>,
    pub host_cpu_pct: f32,
    pub host_available_ram_mb: u64,
    pub host_total_ram_mb: u64,
    pub reserved_vcpus: u32,
    pub reserved_ram_mb: u64,
    pub state: CoordinatorState,
}

#[derive(Debug, Clone)]
pub struct VmLeaseRequest {
    pub agent_id: String,
    pub workspace_path: String,
    pub instance_id: String,
    pub mode: GraphicsPolicyMode,
    pub requested_backend: GraphicsBackend,
    pub vcpus: u32,
    pub ram_mb: u32,
    pub quickboot_enabled: bool,
    pub encrypt_userdata: bool,
    pub uses_snapshots: bool,
    pub extra_features: Vec<String>,
    pub runtime_root: PathBuf,
    pub daemon_exe: Option<PathBuf>,
    /// Verify pinned Aether Runtime SHA-256 files (`true` for AetherRuntime; `false` for SDK/QEMU fallback backends).
    pub verify_aether_runtime_checksums: bool,
    /// Optional explicit owner PID (for CLI callers passing the calling script's PID).
    pub owner_pid_override: Option<u32>,
    /// Skip checking live host processes / runtime checksums ONLY inside isolated unit tests.
    pub synthetic_test_bypass_host_probes: bool,
    pub vulkan_loader_version_override: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SnapshotPreflightRequest {
    pub agent_id: String,
    pub instance_id: String,
    pub policy_mode: GraphicsPolicyMode,
}

/// RAII lease guard that automatically releases the VM reservation when dropped.
pub struct VmLeaseGuard {
    coordinator: LabCoordinator,
    pub lease: VmLease,
    pub graphics_plan: GraphicsLaunchPlan,
    released: bool,
}

impl VmLeaseGuard {
    /// Record the spawned VM child PID & process start time into machine-wide coordinator state.
    pub fn attach_vm_pid(&mut self, pid: u32) -> Result<()> {
        let start = query_process_identity(pid)
            .map(|p| p.start_time_unix)
            .unwrap_or(0);
        self.coordinator
            .attach_vm_pid(self.lease.lease_id, pid, start)?;
        self.lease.vm_pid = Some(pid);
        self.lease.vm_start_time_unix = Some(start);
        Ok(())
    }

    /// Perform post-spawn loaded-module audit when required by `SafeSoftwareQa`.
    pub fn verify_post_spawn_software_isolation(&self, pid: u32) -> Result<ProcessDllAudit> {
        let manifest = self.coordinator.load_manifest()?;
        let audit =
            verify_process_no_hw_vulkan(pid, &manifest.blocked_hw_vulkan_dlls_in_software_mode);
        self.coordinator.append_session_event(
            "post_spawn_dll_audit",
            serde_json::json!({
                "lease_id": self.lease.lease_id,
                "pid": pid,
                "passed": audit.passed,
                "software_vulkan_dlls": audit.software_vulkan_dlls_loaded,
                "blocked_hw_vulkan_dlls": audit.blocked_hw_vulkan_dlls_loaded,
                "modules_inspected": audit.total_modules_inspected,
            }),
        );
        if !audit.passed {
            return Err(LabError::SafetyBlocked(format!(
                "SafeSoftwareQa isolation violation for PID {pid}: blocked hardware GPU DLLs loaded: {:?}",
                audit.blocked_hw_vulkan_dlls_loaded
            )));
        }
        Ok(audit)
    }

    /// Explicitly release the VM lease in the coordinator.
    pub fn release(mut self) -> Result<()> {
        if !self.released {
            self.released = true;
            self.coordinator.release_vm_lease(self.lease.lease_id)?;
        }
        Ok(())
    }
}

impl Drop for VmLeaseGuard {
    fn drop(&mut self) {
        if !self.released {
            self.released = true;
            let _ = self.coordinator.release_vm_lease(self.lease.lease_id);
        }
    }
}

/// Handle to the machine-wide Aether Lab Coordinator directory.
#[derive(Debug, Clone)]
pub struct LabCoordinator {
    root_dir: PathBuf,
    check_global_sentinels: bool,
}

impl LabCoordinator {
    /// Open the canonical machine-wide coordinator (`%LOCALAPPDATA%\aetherdroid\lab-coordinator`,
    /// or `AETHER_LAB_COORDINATOR_DIR` if explicitly overridden).
    pub fn open_default() -> Self {
        if let Ok(custom) = std::env::var("AETHER_LAB_COORDINATOR_DIR") {
            let trimmed = custom.trim();
            if !trimmed.is_empty() {
                return Self {
                    root_dir: PathBuf::from(trimmed),
                    check_global_sentinels: false,
                };
            }
        }
        let base = std::env::var("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("."));
        Self {
            root_dir: base.join("aetherdroid").join("lab-coordinator"),
            check_global_sentinels: true,
        }
    }

    /// Open an isolated coordinator directory (primarily for deterministic integration tests).
    pub fn open_isolated(root_dir: PathBuf) -> Self {
        Self {
            root_dir,
            check_global_sentinels: false,
        }
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    fn lock_path(&self) -> PathBuf {
        self.root_dir.join("coordinator.lock")
    }

    fn state_path(&self) -> PathBuf {
        self.root_dir.join("state.json")
    }

    fn sessions_log_path(&self) -> PathBuf {
        self.root_dir.join("sessions.jsonl")
    }

    fn manifest_path(&self) -> PathBuf {
        self.root_dir.join("approved_runtimes.json")
    }

    fn sentinel_paths(&self) -> Vec<PathBuf> {
        let mut paths = vec![self.root_dir.join("EMERGENCY_STOP")];
        if self.check_global_sentinels {
            if let Ok(local) = std::env::var("LOCALAPPDATA") {
                paths.push(
                    PathBuf::from(local)
                        .join("aetherdroid")
                        .join("EMERGENCY_STOP"),
                );
            }
            if let Ok(prog) = std::env::var("PROGRAMDATA") {
                paths.push(
                    PathBuf::from(prog)
                        .join("aetherdroid")
                        .join("EMERGENCY_STOP"),
                );
            }
        }
        paths
    }

    fn active_sentinel_files(&self) -> Vec<PathBuf> {
        self.sentinel_paths()
            .into_iter()
            .filter(|p| p.exists())
            .collect()
    }

    pub fn load_manifest(&self) -> Result<RuntimeManifest> {
        let p = self.manifest_path();
        load_manifest_with_floor(if p.is_file() { Some(p.as_path()) } else { None })
    }

    /// Sync a canonical `runtime-manifest.json` into the machine-wide coordinator directory.
    pub fn sync_manifest_from(&self, source: &Path) -> Result<PathBuf> {
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let manifest = load_manifest_with_floor(Some(source))?;
        let dest = self.manifest_path();
        atomic_write_json(&dest, &manifest)?;
        self.append_session_event(
            "sync_manifest",
            serde_json::json!({
                "source": source.display().to_string(),
                "dest": dest.display().to_string(),
                "runtime_rev": manifest.aether_runtime_git_rev,
            }),
        );
        Ok(dest)
    }

    fn load_state_locked(&self) -> Result<CoordinatorState> {
        let p = self.state_path();
        if !p.exists() {
            return Ok(CoordinatorState::default());
        }
        let raw = fs::read_to_string(&p)?;
        serde_json::from_str::<CoordinatorState>(&raw).map_err(|e| {
            LabError::InvalidState(format!(
                "corrupted coordinator state at {} (failing closed, never silently wiping leases): {e}",
                p.display()
            ))
        })
    }

    fn save_state_locked(&self, state: &mut CoordinatorState) -> Result<()> {
        fs::create_dir_all(&self.root_dir)?;
        state.updated_utc = Utc::now().to_rfc3339();
        atomic_write_json(&self.state_path(), state)
    }

    fn append_session_event(&self, event: &str, detail: serde_json::Value) {
        let _ = fs::create_dir_all(&self.root_dir);
        let line = serde_json::json!({
            "timestamp_utc": Utc::now().to_rfc3339(),
            "event": event,
            "pid": std::process::id(),
            "detail": detail,
        });
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.sessions_log_path())
        {
            let _ = writeln!(f, "{}", line);
        }
    }

    /// Reap ONLY leases whose owner PID AND VM PID are both confirmed dead (never touches live processes).
    fn reconcile_dead_leases_locked(&self, state: &mut CoordinatorState) -> Vec<Uuid> {
        let mut expired = Vec::new();
        for (&id, lease) in &state.vm_leases {
            let owner_alive = is_same_live_process(lease.owner_pid, lease.owner_start_time_unix);
            let vm_alive = lease
                .vm_pid
                .zip(lease.vm_start_time_unix)
                .is_some_and(|(p, st)| is_same_live_process(p, st));
            if !owner_alive && !vm_alive {
                expired.push(id);
            }
        }
        for id in &expired {
            state.vm_leases.remove(id);
            self.append_session_event("reap_dead_lease", serde_json::json!({ "lease_id": id }));
        }
        // Expire stale hardware reservations whose TTL lapsed or owner died.
        let dead_hw: Vec<String> = state
            .hardware_reservations
            .iter()
            .filter(|(_, r)| {
                r.is_expired() || !is_same_live_process(r.owner_pid, r.owner_start_time_unix)
            })
            .map(|(k, _)| k.clone())
            .collect();
        for k in dead_hw {
            state.hardware_reservations.remove(&k);
            self.append_session_event(
                "reap_expired_hw_reservation",
                serde_json::json!({ "resource": k }),
            );
        }
        // Clear expired HW approval window.
        if state
            .hw_approval_window
            .as_ref()
            .is_some_and(|w| !w.is_valid_now())
        {
            state.hw_approval_window = None;
        }
        expired
    }

    /// Inspect full machine-wide status (read-only except reaping dead leases).
    pub fn status(&self) -> Result<CoordinatorStatusReport> {
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        let reaped = self.reconcile_dead_leases_locked(&mut state);
        if !reaped.is_empty() || !self.state_path().exists() {
            self.save_state_locked(&mut state)?;
        }
        let sentinels = self.active_sentinel_files();
        let active_games = detect_active_gaming_processes();
        let (running_aether, running_third_party) = detect_running_emulator_vms();
        let tracked_pids: Vec<u32> = state.vm_leases.values().filter_map(|l| l.vm_pid).collect();
        let untracked_aether: Vec<ObservedProcess> = running_aether
            .iter()
            .filter(|p| !tracked_pids.contains(&p.pid))
            .cloned()
            .collect();
        let (host_cpu_pct, host_avail_mb, host_total_mb) = sample_host_compute_headroom();
        let reserved_vcpus: u32 = state.vm_leases.values().map(|l| l.vcpus).sum();
        let reserved_ram_mb: u64 = state.vm_leases.values().map(|l| l.ram_mb as u64).sum();
        let emergency_stop_active = state.emergency_stop.active || !sentinels.is_empty();

        Ok(CoordinatorStatusReport {
            coordinator_dir: self.root_dir.clone(),
            emergency_stop_active,
            emergency_stop_sentinels_found: sentinels,
            active_gaming_processes: active_games,
            running_aether_vms: running_aether,
            running_third_party_emulators: running_third_party,
            untracked_aether_vms: untracked_aether,
            host_cpu_pct,
            host_available_ram_mb: host_avail_mb,
            host_total_ram_mb: host_total_mb,
            reserved_vcpus,
            reserved_ram_mb,
            state,
        })
    }

    /// Arm machine-wide `EMERGENCY_STOP` (writes sentinel file + state flag + session log).
    pub fn trigger_emergency_stop(
        &self,
        reason: &str,
        triggered_by: &str,
    ) -> Result<EmergencyStopState> {
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        let now = Utc::now().to_rfc3339();
        state.emergency_stop = EmergencyStopState {
            active: true,
            reason: Some(reason.to_string()),
            triggered_by: Some(triggered_by.to_string()),
            triggered_utc: Some(now.clone()),
        };
        self.save_state_locked(&mut state)?;
        let sentinel_body = format!("reason={reason}\ntriggered_by={triggered_by}\nutc={now}\n");
        let _ = fs::write(self.root_dir.join("EMERGENCY_STOP"), &sentinel_body);
        if self.check_global_sentinels {
            if let Ok(local) = std::env::var("LOCALAPPDATA") {
                let p = PathBuf::from(local)
                    .join("aetherdroid")
                    .join("EMERGENCY_STOP");
                if let Some(parent) = p.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let _ = fs::write(p, &sentinel_body);
            }
        }
        self.append_session_event(
            "emergency_stop_armed",
            serde_json::json!({ "reason": reason, "triggered_by": triggered_by }),
        );
        Ok(state.emergency_stop)
    }

    /// Clear machine-wide `EMERGENCY_STOP` (clears state flag and user-writable sentinels).
    pub fn clear_emergency_stop(&self, cleared_by: &str) -> Result<Vec<PathBuf>> {
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        state.emergency_stop = EmergencyStopState::default();
        self.save_state_locked(&mut state)?;

        let mut remaining_unremovable = Vec::new();
        for p in self.active_sentinel_files() {
            if fs::remove_file(&p).is_err() && p.exists() {
                remaining_unremovable.push(p);
            }
        }
        self.append_session_event(
            "emergency_stop_cleared",
            serde_json::json!({
                "cleared_by": cleared_by,
                "remaining_sentinels": remaining_unremovable,
            }),
        );
        Ok(remaining_unremovable)
    }

    /// Scan Windows Event Logs for GPU TDR / unexpected shutdowns and optionally arm `driver_health_hold`.
    pub fn check_and_record_driver_events(
        &self,
        lookback_hours: u32,
        arm_hold_on_findings: bool,
    ) -> Result<(Vec<DriverEventRecord>, DriverHealthHold)> {
        let events = scan_recent_driver_events(lookback_hours)?;
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;

        let ack_still_valid = state
            .driver_health_hold
            .acknowledged_until_utc
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .is_some_and(|dt| dt.with_timezone(&Utc) > Utc::now());

        if !events.is_empty() && arm_hold_on_findings && !ack_still_valid {
            state.driver_health_hold = DriverHealthHold {
                active: true,
                reason: Some(format!(
                    "Detected {} host GPU/crash/unexpected-shutdown event(s) in last {}h (latest: {})",
                    events.len(),
                    lookback_hours,
                    events[0].summary
                )),
                events_detected: events.len(),
                latest_event_utc: Some(events[0].time_created_utc.clone()),
                acknowledged_by: None,
                acknowledged_until_utc: None,
            };
            self.save_state_locked(&mut state)?;
            self.append_session_event(
                "driver_health_hold_armed",
                serde_json::json!({
                    "events_detected": events.len(),
                    "latest": events[0],
                }),
            );
        }
        Ok((events, state.driver_health_hold))
    }

    /// Explicitly acknowledge a `driver_health_hold` for a bounded TTL (user-authorized only).
    pub fn acknowledge_driver_hold(&self, by: &str, ttl_hours: u32) -> Result<DriverHealthHold> {
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        let until = Utc::now() + ChronoDuration::hours(ttl_hours.clamp(1, 72) as i64);
        state.driver_health_hold.active = false;
        state.driver_health_hold.acknowledged_by = Some(by.to_string());
        state.driver_health_hold.acknowledged_until_utc = Some(until.to_rfc3339());
        self.save_state_locked(&mut state)?;
        self.append_session_event(
            "driver_health_hold_acknowledged",
            serde_json::json!({ "by": by, "until_utc": until.to_rfc3339() }),
        );
        Ok(state.driver_health_hold)
    }

    /// Grant a bounded hardware-Vulkan validation window (strictly requires explicit user approval).
    pub fn grant_hw_approval_window(
        &self,
        mode: GraphicsPolicyMode,
        max_vms: usize,
        ttl_mins: u32,
        approved_by: &str,
        reason: &str,
        allow_snapshots: bool,
    ) -> Result<HwApprovalWindow> {
        if !matches!(
            mode,
            GraphicsPolicyMode::SingleInstanceHardwareTest
                | GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest
        ) {
            return Err(LabError::InvalidState(
                "approval window mode must be single_instance_hardware_test or approved_multi_instance_hardware_test"
                    .into(),
            ));
        }
        let capped_vms = match mode {
            GraphicsPolicyMode::SingleInstanceHardwareTest => 1,
            GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest => max_vms.clamp(1, 8),
            _ => 1,
        };
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        let now = Utc::now();
        let expires = now + ChronoDuration::minutes(ttl_mins.clamp(5, 240) as i64);
        let win = HwApprovalWindow {
            mode,
            max_vms: capped_vms,
            allow_snapshots,
            approved_by: approved_by.to_string(),
            reason: reason.to_string(),
            granted_utc: now.to_rfc3339(),
            expires_utc: expires.to_rfc3339(),
        };
        state.hw_approval_window = Some(win.clone());
        self.save_state_locked(&mut state)?;
        self.append_session_event("hw_window_granted", serde_json::to_value(&win)?);
        Ok(win)
    }

    pub fn revoke_hw_approval_window(&self) -> Result<()> {
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        state.hw_approval_window = None;
        self.save_state_locked(&mut state)?;
        self.append_session_event("hw_window_revoked", serde_json::json!({}));
        Ok(())
    }

    /// Reserve a named shared hardware resource (`primary-rx9070xt`, `s22-ultra`, `asus-tp3407s`, `gigabyte-g5`).
    pub fn reserve_hardware(
        &self,
        resource: &str,
        agent_id: &str,
        reason: &str,
        ttl_mins: u32,
        owner_pid_override: Option<u32>,
    ) -> Result<HardwareReservation> {
        let key = resource.trim().to_ascii_lowercase();
        if key.is_empty() {
            return Err(LabError::InvalidState(
                "resource name must not be empty".into(),
            ));
        }
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        self.reconcile_dead_leases_locked(&mut state);
        self.check_emergency_stop_locked(&state)?;

        if let Some(existing) = state.hardware_reservations.get(&key) {
            if existing.agent_id != agent_id {
                return Err(LabError::ReservationConflict(format!(
                    "hardware resource `{key}` is already reserved by `{}` until {} ({})",
                    existing.agent_id, existing.expires_utc, existing.reason
                )));
            }
        }
        let pid = owner_pid_override.unwrap_or_else(std::process::id);
        let start = query_process_identity(pid)
            .map(|p| p.start_time_unix)
            .unwrap_or(0);
        if owner_pid_override.is_some() && start == 0 {
            return Err(LabError::InvalidState(format!(
                "specified owner PID {pid} is not a live process"
            )));
        }
        let now = Utc::now();
        let exp = now + ChronoDuration::minutes(ttl_mins.clamp(1, 240) as i64);
        let rec = HardwareReservation {
            resource: key.clone(),
            agent_id: agent_id.to_string(),
            reason: reason.to_string(),
            owner_pid: pid,
            owner_start_time_unix: start,
            reserved_utc: now.to_rfc3339(),
            expires_utc: exp.to_rfc3339(),
        };
        state.hardware_reservations.insert(key, rec.clone());
        self.save_state_locked(&mut state)?;
        self.append_session_event("reserve_hw", serde_json::to_value(&rec)?);
        Ok(rec)
    }

    pub fn release_hardware(&self, resource: &str, agent_id: &str) -> Result<bool> {
        let key = resource.trim().to_ascii_lowercase();
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        if let Some(existing) = state.hardware_reservations.get(&key) {
            if existing.agent_id != agent_id {
                return Err(LabError::ReservationConflict(format!(
                    "cannot release `{key}` owned by `{}` from `{agent_id}`",
                    existing.agent_id
                )));
            }
            state.hardware_reservations.remove(&key);
            self.save_state_locked(&mut state)?;
            self.append_session_event(
                "release_hw",
                serde_json::json!({ "resource": key, "agent_id": agent_id }),
            );
            return Ok(true);
        }
        Ok(false)
    }

    fn check_emergency_stop_locked(&self, state: &CoordinatorState) -> Result<()> {
        let sentinels = self.active_sentinel_files();
        if state.emergency_stop.active || !sentinels.is_empty() {
            let reason = state
                .emergency_stop
                .reason
                .clone()
                .unwrap_or_else(|| "EMERGENCY_STOP sentinel present".into());
            return Err(LabError::EmergencyStop(format!(
                "{reason} (sentinels: {:?})",
                sentinels
            )));
        }
        Ok(())
    }

    /// Fail-closed preflight gate for disk snapshot create/restore operations.
    /// Enforces Immediate Safety Rule #3 (no snapshot creation while user is gaming) and `EMERGENCY_STOP`.
    pub fn preflight_snapshot_op(&self, req: &SnapshotPreflightRequest) -> Result<()> {
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        self.reconcile_dead_leases_locked(&mut state);
        self.check_emergency_stop_locked(&state)?;

        let games = detect_active_gaming_processes();
        if !games.is_empty() {
            let names: Vec<String> = games
                .iter()
                .map(|g| format!("{}(PID {})", g.name, g.pid))
                .collect();
            self.append_session_event(
                "snapshot_blocked_gaming",
                serde_json::json!({ "agent": req.agent_id, "instance": req.instance_id, "games": names }),
            );
            return Err(LabError::SafetyBlocked(format!(
                "snapshot operations are blocked while user is gaming ({})",
                names.join(", ")
            )));
        }

        if req.policy_mode.is_qa_mode() {
            let allowed = state
                .hw_approval_window
                .as_ref()
                .is_some_and(|w| w.is_valid_now() && w.allow_snapshots);
            if !allowed {
                return Err(LabError::SafetyBlocked(
                    "automated QA snapshot operations are suspended without an explicit coordinator approval window (--allow-snapshots)"
                        .into(),
                ));
            }
        }

        self.append_session_event(
            "snapshot_preflight_allowed",
            serde_json::json!({
                "agent": req.agent_id,
                "instance": req.instance_id,
                "mode": req.policy_mode.as_str(),
            }),
        );
        Ok(())
    }

    /// Master fail-closed admission gate for EVERY VM launch across Agents 1–4, daemon, GUI, and scripts.
    pub fn preflight_and_acquire_vm(&self, req: &VmLeaseRequest) -> Result<VmLeaseGuard> {
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        self.reconcile_dead_leases_locked(&mut state);

        // 1. Emergency stop (ABSOLUTE)
        self.check_emergency_stop_locked(&state)?;

        // 2. Load manifest & validate runtime + daemon binaries (stale executable detection)
        let manifest = self.load_manifest()?;
        let mut runtime_vm_sha256 = None;
        let mut daemon_sha256 = None;
        if !req.synthetic_test_bypass_host_probes {
            if req.verify_aether_runtime_checksums {
                let report = verify_runtime_directory(&req.runtime_root, &manifest);
                if !report.passed {
                    let msg = format!(
                        "runtime binary integrity failed for {}: {}",
                        req.runtime_root.display(),
                        report.errors.join("; ")
                    );
                    self.append_session_event(
                        "acquire_vm_denied",
                        serde_json::json!({ "agent": req.agent_id, "reason": msg }),
                    );
                    return Err(LabError::BinaryVerification(msg));
                }
                runtime_vm_sha256 = report
                    .file_checks
                    .iter()
                    .find(|c| c.relative_path.ends_with("aether-vm-x86_64.exe"))
                    .and_then(|c| c.actual_sha256.clone());
            }

            if let Some(ref daemon_exe) = req.daemon_exe {
                daemon_sha256 = Some(verify_binary_not_quarantined(daemon_exe, &manifest)?);
            }
        }

        // 3. Resolve & validate centralized Graphics Launch Plan
        let plan = resolve_graphics_launch_plan(
            &GraphicsPolicyRequest {
                policy_mode: req.mode,
                requested_backend: req.requested_backend,
                runtime_root: req.runtime_root.clone(),
                quickboot_enabled: req.quickboot_enabled,
                encrypt_userdata: req.encrypt_userdata,
                extra_features: req.extra_features.clone(),
                vulkan_loader_version_override: req.vulkan_loader_version_override.clone(),
            },
            &manifest,
        )?;

        // 4. Active user gaming guard (blocks ALL QA modes & snapshot workloads while user is gaming)
        if !req.synthetic_test_bypass_host_probes && (req.mode.is_qa_mode() || req.uses_snapshots) {
            let games = detect_active_gaming_processes();
            if !games.is_empty() {
                let names: Vec<String> = games
                    .iter()
                    .map(|g| format!("{}(PID {})", g.name, g.pid))
                    .collect();
                let msg = format!(
                    "active user gaming process detected ({}); refusing {} launch to protect desktop stability",
                    names.join(", "),
                    req.mode.as_str()
                );
                self.append_session_event(
                    "acquire_vm_denied",
                    serde_json::json!({ "agent": req.agent_id, "reason": msg }),
                );
                return Err(LabError::SafetyBlocked(msg));
            }
        }

        // 5. Driver health hold & Hardware-Vulkan approval window enforcement
        if plan.uses_host_gpu && req.mode.is_qa_mode() {
            if state.driver_health_hold.active {
                let msg = format!(
                    "driver_health_hold active: {} (acknowledge after review before HW-Vulkan QA)",
                    state
                        .driver_health_hold
                        .reason
                        .as_deref()
                        .unwrap_or("recent GPU/freeze event detected")
                );
                self.append_session_event(
                    "acquire_vm_denied",
                    serde_json::json!({ "agent": req.agent_id, "reason": msg }),
                );
                return Err(LabError::SafetyBlocked(msg));
            }

            let env_approved = std::env::var("AETHER_HW_VULKAN_APPROVED")
                .map(|v| v.trim() == "1")
                .unwrap_or(false);
            let win = state
                .hw_approval_window
                .as_ref()
                .filter(|w| w.is_valid_now());
            let mode_matches = match (req.mode, win) {
                (GraphicsPolicyMode::SingleInstanceHardwareTest, Some(w)) => matches!(
                    w.mode,
                    GraphicsPolicyMode::SingleInstanceHardwareTest
                        | GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest
                ),
                (GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest, Some(w)) => {
                    w.mode == GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest
                }
                _ => false,
            };
            if !env_approved || !mode_matches {
                let msg = format!(
                    "hardware-Vulkan QA mode `{}` is SUSPENDED unless BOTH an active coordinator approval window (`aether-lab grant-hw-window`) AND `AETHER_HW_VULKAN_APPROVED=1` are present",
                    req.mode.as_str()
                );
                self.append_session_event(
                    "acquire_vm_denied",
                    serde_json::json!({ "agent": req.agent_id, "reason": msg }),
                );
                return Err(LabError::SafetyBlocked(msg));
            }
        }

        if req.uses_snapshots && req.mode.is_qa_mode() {
            let snap_ok = state
                .hw_approval_window
                .as_ref()
                .is_some_and(|w| w.is_valid_now() && w.allow_snapshots);
            if !snap_ok {
                let msg = "QA snapshot/Quickboot testing is SUSPENDED without explicit coordinator approval window (--allow-snapshots)".to_string();
                self.append_session_event(
                    "acquire_vm_denied",
                    serde_json::json!({ "agent": req.agent_id, "reason": msg }),
                );
                return Err(LabError::SafetyBlocked(msg));
            }
        }

        // 6. Untracked live emulator VM detection (blocks stale branches/daemons bypassing coordinator!)
        if !req.synthetic_test_bypass_host_probes {
            let (running_aether, _) = detect_running_emulator_vms();
            let tracked_pids: Vec<u32> =
                state.vm_leases.values().filter_map(|l| l.vm_pid).collect();
            let untracked: Vec<String> = running_aether
                .iter()
                .filter(|p| !tracked_pids.contains(&p.pid))
                .map(|p| format!("{}(PID {})", p.name, p.pid))
                .collect();
            if !untracked.is_empty() {
                let msg = format!(
                    "untracked live emulator VM process(es) detected outside coordinator ({}); failing closed to prevent uncoordinated concurrent GPU contention",
                    untracked.join(", ")
                );
                self.append_session_event(
                    "acquire_vm_denied",
                    serde_json::json!({ "agent": req.agent_id, "reason": msg }),
                );
                return Err(LabError::ReservationConflict(msg));
            }
        }

        // 7. Concurrent VM limits & GPU workload ownership
        let active_hw_leases = state.vm_leases.values().filter(|l| l.uses_host_gpu).count();
        let active_sw_leases = state
            .vm_leases
            .values()
            .filter(|l| !l.uses_host_gpu)
            .count();

        if plan.uses_host_gpu {
            if let Some(res) = state.hardware_reservations.get(PRIMARY_GPU_RESOURCE) {
                if res.agent_id != req.agent_id {
                    return Err(LabError::ReservationConflict(format!(
                        "primary GPU `{PRIMARY_GPU_RESOURCE}` is exclusively reserved by `{}` until {}",
                        res.agent_id, res.expires_utc
                    )));
                }
            }
            let max_hw = match req.mode {
                GraphicsPolicyMode::SingleInstanceHardwareTest => 1,
                GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest => state
                    .hw_approval_window
                    .as_ref()
                    .filter(|w| w.is_valid_now())
                    .map(|w| w.max_vms)
                    .unwrap_or(1),
                GraphicsPolicyMode::NormalConsumerGaming => {
                    // Never allow consumer gaming to overlap with active QA HW-Vulkan leases.
                    if state
                        .vm_leases
                        .values()
                        .any(|l| l.mode.is_qa_mode() && l.uses_host_gpu)
                    {
                        return Err(LabError::ReservationConflict(
                            "an active hardware-Vulkan QA lease currently owns the GPU".into(),
                        ));
                    }
                    state.max_concurrent_hw_vms_default.max(1)
                }
                GraphicsPolicyMode::SafeSoftwareQa => 0,
            };
            if active_hw_leases >= max_hw {
                let msg = format!(
                    "concurrent hardware-Vulkan VM limit reached ({active_hw_leases}/{max_hw} active for mode `{}`)",
                    req.mode.as_str()
                );
                self.append_session_event(
                    "acquire_vm_denied",
                    serde_json::json!({ "agent": req.agent_id, "reason": msg }),
                );
                return Err(LabError::ReservationConflict(msg));
            }
        } else {
            if active_hw_leases > 0 && req.mode.is_qa_mode() {
                return Err(LabError::ReservationConflict(
                    "refusing to start SafeSoftwareQa VM while a hardware-Vulkan lease is active"
                        .into(),
                ));
            }
            let max_sw = state.max_concurrent_software_vms.max(1);
            if active_sw_leases >= max_sw {
                let msg = format!(
                    "concurrent SafeSoftwareQa VM limit reached ({active_sw_leases}/{max_sw})"
                );
                self.append_session_event(
                    "acquire_vm_denied",
                    serde_json::json!({ "agent": req.agent_id, "reason": msg }),
                );
                return Err(LabError::ReservationConflict(msg));
            }
        }

        // 8. Host CPU & RAM budgets
        if !req.synthetic_test_bypass_host_probes {
            let (host_cpu_pct, avail_mb, _total_mb) = sample_host_compute_headroom();
            let already_reserved_ram: u64 = state.vm_leases.values().map(|l| l.ram_mb as u64).sum();
            let min_free = if req.mode.is_qa_mode() {
                state.ram_budget_min_free_mb_qa
            } else {
                state.ram_budget_min_free_mb_consumer
            };
            let projected_free = avail_mb.saturating_sub(req.ram_mb as u64);
            if projected_free < min_free {
                let msg = format!(
                    "host RAM budget exceeded: available={} MB, requested={} MB, already_reserved={} MB, min_free_floor={} MB",
                    avail_mb, req.ram_mb, already_reserved_ram, min_free
                );
                self.append_session_event(
                    "acquire_vm_denied",
                    serde_json::json!({ "agent": req.agent_id, "reason": msg }),
                );
                return Err(LabError::SafetyBlocked(msg));
            }
            if req.mode.is_qa_mode() && host_cpu_pct > state.cpu_budget_max_host_pct {
                let msg = format!(
                    "host CPU budget exceeded for QA: {:.1}% > {:.1}%",
                    host_cpu_pct, state.cpu_budget_max_host_pct
                );
                self.append_session_event(
                    "acquire_vm_denied",
                    serde_json::json!({ "agent": req.agent_id, "reason": msg }),
                );
                return Err(LabError::SafetyBlocked(msg));
            }
        }

        // 9. Commit lease atomically
        let owner_pid = req.owner_pid_override.unwrap_or_else(std::process::id);
        let owner_start = query_process_identity(owner_pid)
            .map(|p| p.start_time_unix)
            .unwrap_or(0);
        if req.owner_pid_override.is_some() && owner_start == 0 {
            return Err(LabError::InvalidState(format!(
                "specified owner PID {owner_pid} is not a live process"
            )));
        }
        let now = Utc::now().to_rfc3339();
        let lease = VmLease {
            lease_id: Uuid::new_v4(),
            agent_id: req.agent_id.clone(),
            workspace_path: req.workspace_path.clone(),
            instance_id: req.instance_id.clone(),
            mode: req.mode,
            uses_host_gpu: plan.uses_host_gpu,
            uses_snapshots: req.uses_snapshots,
            vcpus: req.vcpus,
            ram_mb: req.ram_mb,
            owner_pid,
            owner_start_time_unix: owner_start,
            vm_pid: None,
            vm_start_time_unix: None,
            runtime_vm_sha256,
            daemon_sha256,
            created_utc: now.clone(),
            heartbeat_utc: now,
        };
        state.vm_leases.insert(lease.lease_id, lease.clone());
        self.save_state_locked(&mut state)?;
        self.append_session_event(
            "acquire_vm_granted",
            serde_json::json!({
                "lease_id": lease.lease_id,
                "agent_id": lease.agent_id,
                "instance_id": lease.instance_id,
                "mode": lease.mode.as_str(),
                "gpu_arg": plan.gpu_arg,
                "uses_host_gpu": plan.uses_host_gpu,
                "ram_mb": lease.ram_mb,
                "vcpus": lease.vcpus,
            }),
        );

        Ok(VmLeaseGuard {
            coordinator: self.clone(),
            lease,
            graphics_plan: plan,
            released: false,
        })
    }

    /// Attach a spawned child VM's PID and process creation time to an active lease.
    pub fn attach_vm_pid(
        &self,
        lease_id: Uuid,
        vm_pid: u32,
        vm_start_time_unix: u64,
    ) -> Result<()> {
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        let lease = state
            .vm_leases
            .get_mut(&lease_id)
            .ok_or_else(|| LabError::InvalidState(format!("VM lease {lease_id} not found")))?;
        lease.vm_pid = Some(vm_pid);
        lease.vm_start_time_unix = Some(vm_start_time_unix);
        lease.heartbeat_utc = Utc::now().to_rfc3339();
        self.save_state_locked(&mut state)?;
        self.append_session_event(
            "attach_vm_pid",
            serde_json::json!({
                "lease_id": lease_id,
                "vm_pid": vm_pid,
                "vm_start_time_unix": vm_start_time_unix,
            }),
        );
        Ok(())
    }

    /// Release a VM lease cleanly.
    pub fn release_vm_lease(&self, lease_id: Uuid) -> Result<bool> {
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        let removed = state.vm_leases.remove(&lease_id).is_some();
        if removed {
            self.save_state_locked(&mut state)?;
            self.append_session_event("release_vm", serde_json::json!({ "lease_id": lease_id }));
        }
        Ok(removed)
    }

    /// Terminate ONLY the VM process owned by `lease_id` (verifying both PID and process start time)
    /// and release the lease. Never touches unrelated apps, games, browsers, or other agents' processes.
    pub fn cleanup_owned_lease(&self, lease_id: Uuid) -> Result<bool> {
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        let Some(lease) = state.vm_leases.get(&lease_id).cloned() else {
            return Ok(false);
        };
        let mut terminated = false;
        if let (Some(pid), Some(start_ts)) = (lease.vm_pid, lease.vm_start_time_unix) {
            terminated = terminate_owned_process(pid, start_ts)?;
        }
        state.vm_leases.remove(&lease_id);
        self.save_state_locked(&mut state)?;
        self.append_session_event(
            "cleanup_owned_lease",
            serde_json::json!({
                "lease_id": lease_id,
                "vm_pid": lease.vm_pid,
                "terminated": terminated,
            }),
        );
        Ok(terminated)
    }
}

fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let body = serde_json::to_string_pretty(value)?;
    let tmp = path.with_extension(format!("json.{}.tmp", Uuid::new_v4().simple()));
    fs::write(&tmp, body)?;
    #[cfg(windows)]
    {
        if path.exists() {
            use std::ffi::c_void;
            use std::os::windows::ffi::OsStrExt;
            #[link(name = "kernel32")]
            extern "system" {
                fn ReplaceFileW(
                    replaced: *const u16,
                    replacement: *const u16,
                    backup: *const u16,
                    flags: u32,
                    exclude: *mut c_void,
                    reserved: *mut c_void,
                ) -> i32;
            }
            let wide = |p: &Path| -> Vec<u16> {
                p.as_os_str()
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect()
            };
            let t = wide(path);
            let r = wide(&tmp);
            let ok = unsafe {
                ReplaceFileW(
                    t.as_ptr(),
                    r.as_ptr(),
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if ok != 0 {
                return Ok(());
            }
        }
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn make_fake_runtime(dir: &Path) {
        let vk = dir.join("lib64").join("vulkan");
        fs::create_dir_all(&vk).unwrap();
        fs::write(vk.join("lvp_icd.json"), "{}").unwrap();
        fs::write(vk.join("libvulkan_lvp.dll"), "fake").unwrap();
    }

    fn base_req(rt: &Path, mode: GraphicsPolicyMode) -> VmLeaseRequest {
        VmLeaseRequest {
            agent_id: "agent-1".into(),
            workspace_path: "test-ws".into(),
            instance_id: "inst-1".into(),
            mode,
            requested_backend: GraphicsBackend::Auto,
            vcpus: 2,
            ram_mb: 2048,
            quickboot_enabled: false,
            encrypt_userdata: false,
            uses_snapshots: false,
            extra_features: Vec::new(),
            runtime_root: rt.to_path_buf(),
            daemon_exe: None,
            verify_aether_runtime_checksums: true,
            owner_pid_override: None,
            synthetic_test_bypass_host_probes: true,
            vulkan_loader_version_override: Some("1.4.363.0".into()),
        }
    }

    #[test]
    fn safe_software_qa_pins_lavapipe_icd_and_implicit_layer_shield() {
        let tmp = TempDir::new().unwrap();
        let rt = tmp.path().join("rt");
        make_fake_runtime(&rt);
        let coord = LabCoordinator::open_isolated(tmp.path().join("coord"));

        let guard = coord
            .preflight_and_acquire_vm(&base_req(&rt, GraphicsPolicyMode::SafeSoftwareQa))
            .expect("safe software qa lease must succeed");

        assert_eq!(guard.graphics_plan.gpu_arg, "lavapipe");
        assert!(!guard.graphics_plan.uses_host_gpu);
        assert!(guard.graphics_plan.requires_post_spawn_dll_audit);
        assert_eq!(
            guard
                .graphics_plan
                .env_set
                .get("VK_LOADER_LAYERS_DISABLE")
                .map(String::as_str),
            Some("~implicit~")
        );
        assert_eq!(
            guard
                .graphics_plan
                .env_set
                .get("ANDROID_EMU_VK_ICD")
                .map(String::as_str),
            Some("lavapipe")
        );
        assert!(guard
            .graphics_plan
            .env_set
            .get("VK_DRIVER_FILES")
            .unwrap()
            .ends_with("lvp_icd.json"));
        assert!(guard
            .graphics_plan
            .features
            .contains(&"-GuestAngle".to_string()));
        assert!(guard
            .graphics_plan
            .features
            .contains(&"-VulkanSnapshots".to_string()));
        guard.release().unwrap();
    }

    #[test]
    fn emergency_stop_blocks_all_launches_and_snapshots_fail_closed() {
        let tmp = TempDir::new().unwrap();
        let rt = tmp.path().join("rt");
        make_fake_runtime(&rt);
        let coord = LabCoordinator::open_isolated(tmp.path().join("coord"));

        coord
            .trigger_emergency_stop("desktop freeze triage", "agent-1")
            .unwrap();

        let err = coord
            .preflight_and_acquire_vm(&base_req(&rt, GraphicsPolicyMode::SafeSoftwareQa))
            .err()
            .expect("must fail closed during emergency stop");
        assert!(matches!(err, LabError::EmergencyStop(_)));

        let err_cons = coord
            .preflight_and_acquire_vm(&base_req(&rt, GraphicsPolicyMode::NormalConsumerGaming))
            .err()
            .expect("consumer mode must also fail closed during emergency stop");
        assert!(matches!(err_cons, LabError::EmergencyStop(_)));

        coord.clear_emergency_stop("user").unwrap();
        let guard = coord
            .preflight_and_acquire_vm(&base_req(&rt, GraphicsPolicyMode::SafeSoftwareQa))
            .expect("launch succeeds after clearing emergency stop");
        guard.release().unwrap();
    }

    #[test]
    fn hw_vulkan_qa_blocked_without_approval_window_and_env_token() {
        let tmp = TempDir::new().unwrap();
        let rt = tmp.path().join("rt");
        make_fake_runtime(&rt);
        let coord = LabCoordinator::open_isolated(tmp.path().join("coord"));

        let err = coord
            .preflight_and_acquire_vm(&base_req(
                &rt,
                GraphicsPolicyMode::SingleInstanceHardwareTest,
            ))
            .err()
            .expect("HW-Vulkan QA must fail closed without approval window");
        assert!(matches!(err, LabError::SafetyBlocked(_)));
    }

    #[test]
    fn concurrent_software_leases_respect_max_concurrent_limit_and_release_on_drop() {
        let tmp = TempDir::new().unwrap();
        let rt = tmp.path().join("rt");
        make_fake_runtime(&rt);
        let coord = LabCoordinator::open_isolated(tmp.path().join("coord"));

        let g1 = coord
            .preflight_and_acquire_vm(&base_req(&rt, GraphicsPolicyMode::SafeSoftwareQa))
            .expect("first SW lease granted");

        let err2 = coord
            .preflight_and_acquire_vm(&base_req(&rt, GraphicsPolicyMode::SafeSoftwareQa))
            .err()
            .expect("second concurrent SW lease must fail closed when cap=1");
        assert!(matches!(err2, LabError::ReservationConflict(_)));

        drop(g1); // RAII release
        let g3 = coord
            .preflight_and_acquire_vm(&base_req(&rt, GraphicsPolicyMode::SafeSoftwareQa))
            .expect("lease granted again after drop");
        g3.release().unwrap();
    }

    #[test]
    fn angle_backend_never_emits_invalid_angle_indirect_and_consumer_keeps_hw_accel() {
        let tmp = TempDir::new().unwrap();
        let rt = tmp.path().join("rt");
        make_fake_runtime(&rt);
        let manifest = crate::default_embedded_manifest().unwrap();

        let plan = resolve_graphics_launch_plan(
            &GraphicsPolicyRequest {
                policy_mode: GraphicsPolicyMode::NormalConsumerGaming,
                requested_backend: GraphicsBackend::Angle,
                runtime_root: rt,
                quickboot_enabled: false,
                encrypt_userdata: false,
                extra_features: vec![],
                vulkan_loader_version_override: Some("1.4.363.0".into()),
            },
            &manifest,
        )
        .unwrap();
        assert_eq!(plan.gpu_arg, "host");
        assert!(plan.uses_host_gpu);
        assert!(plan.features.contains(&"-GuestAngle".to_string()));
        assert!(plan.env_remove.contains(&"VK_DRIVER_FILES".to_string()));
    }

    #[test]
    fn old_vulkan_loader_blocks_hardware_vulkan_launch_fail_closed() {
        let tmp = TempDir::new().unwrap();
        let rt = tmp.path().join("rt");
        make_fake_runtime(&rt);
        let manifest = crate::default_embedded_manifest().unwrap();

        let err = resolve_graphics_launch_plan(
            &GraphicsPolicyRequest {
                policy_mode: GraphicsPolicyMode::NormalConsumerGaming,
                requested_backend: GraphicsBackend::Vulkan,
                runtime_root: rt,
                quickboot_enabled: false,
                encrypt_userdata: false,
                extra_features: vec![],
                vulkan_loader_version_override: Some("1.2.198.0".into()),
            },
            &manifest,
        )
        .unwrap_err();
        assert!(matches!(err, LabError::GraphicsPolicy(_)));
    }

    #[test]
    fn hardware_reservation_enforces_exclusive_agent_ownership() {
        let tmp = TempDir::new().unwrap();
        let coord = LabCoordinator::open_isolated(tmp.path().join("coord"));

        coord
            .reserve_hardware("s22-ultra", "agent-2", "stream test", 15, None)
            .unwrap();
        let err = coord
            .reserve_hardware("s22-ultra", "agent-4", "conflict test", 15, None)
            .unwrap_err();
        assert!(matches!(err, LabError::ReservationConflict(_)));

        let bad_rel = coord.release_hardware("s22-ultra", "agent-4").unwrap_err();
        assert!(matches!(bad_rel, LabError::ReservationConflict(_)));

        assert!(coord.release_hardware("s22-ultra", "agent-2").unwrap());
    }

    #[test]
    fn quarantined_binary_hash_is_blocked_fail_closed() {
        let manifest = crate::default_embedded_manifest().unwrap();
        assert!(manifest
            .quarantined_stale_binaries
            .contains_key("30642b709f9a3c8019448ac82965b1f7a0fa2a1d2e514115df73a60e5c322ecc"));
        assert!(manifest
            .quarantined_stale_binaries
            .contains_key("4680f9db6a376e06ff07f27fa5d8f73c25469a5e90fe6351f20198647b0ea94c"));
    }

    #[test]
    fn owned_process_cleanup_refuses_self_pid_and_pid_zero() {
        assert!(terminate_owned_process(0, 123).is_err());
        assert!(terminate_owned_process(std::process::id(), 123).is_err());
    }
}
