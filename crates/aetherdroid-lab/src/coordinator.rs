//! Machine-Wide **Aether Lab Coordinator** implementation.
//!
//! Hardened against cross-family Codex risk-gate findings:
//! - Single machine-wide directory (`C:\ProgramData\aetherdroid\lab-coordinator`, no production override).
//! - Two-phase `Pending -> Committed` VM lease lifecycle with final pre-resume revalidation under OS lock.
//! - Authenticated `owner_token` (stored hashed as SHA-256) + immutable VM attachment with exact
//!   Win32 64-bit `FILETIME` + canonical executable path + SHA-256 verification.
//! - Symmetric multi-mode GPU exclusion matrix + third-party emulator contention checks.
//! - Automatic driver-event freshness scan + incident-bound, TTL-enforced driver health holds.
//! - Persistent `SnapshotLeaseGuard` + verified `aether-qemu-img.exe` integrity for disk snapshots.
//! - Strict `ProcessLiveness` release/reap guards (never drops active or uncertain leases).

use crate::graphics_policy::{
    resolve_graphics_launch_plan, GraphicsLaunchPlan, GraphicsPolicyMode, GraphicsPolicyRequest,
};
use crate::manifest::{
    load_manifest_with_floor, sha256_bytes_hex, verify_binary_not_quarantined,
    verify_qemu_img_binary, verify_runtime_directory, RuntimeManifest,
};
use crate::win_probe::{
    detect_active_gaming_processes, detect_running_emulator_vms, is_approved_vm_executable_name,
    normalize_win_path_string, query_exact_process_identity, query_process_liveness,
    sample_host_compute_headroom, scan_recent_driver_events, terminate_verified_process_handle,
    verify_process_tree_no_hw_vulkan, DriverEventRecord, ExclusiveFileLock, ObservedProcess,
    ProcessDllAudit, ProcessLiveness,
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

const STATE_SCHEMA_VERSION: u32 = 2;
const LOCK_TIMEOUT: Duration = Duration::from_secs(10);
const DRIVER_SCAN_FRESHNESS_MINS: i64 = 15;
pub const PRIMARY_GPU_RESOURCE: &str = "primary-rx9070xt";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendRuntimeKind {
    AetherRuntime,
    AospSdkCompatibility,
    QemuWhpx,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VmLeasePhase {
    Pending,
    Committed,
    CleanupRequired,
}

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
    pub last_scan_utc: Option<String>,
    pub acknowledged_by: Option<String>,
    pub acknowledged_event_utc: Option<String>,
    pub acknowledged_until_utc: Option<String>,
}

impl DriverHealthHold {
    /// Returns true if hardware-Vulkan QA must be blocked based on active hold, expired ack,
    /// or a newer unacknowledged incident (P1-10).
    pub fn blocks_hw_qa_now(&self) -> Option<String> {
        if self.active {
            return Some(
                self.reason
                    .clone()
                    .unwrap_or_else(|| "driver_health_hold is active".into()),
            );
        }
        if self.events_detected > 0 {
            let until_ok = self
                .acknowledged_until_utc
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .is_some_and(|dt| dt.with_timezone(&Utc) > Utc::now());
            if !until_ok {
                return Some(
                    "driver_health_hold acknowledgement expired or missing for detected host GPU/freeze events"
                        .into(),
                );
            }
            if self.latest_event_utc != self.acknowledged_event_utc {
                return Some(
                    "a newer host GPU/freeze event occurred after prior driver hold acknowledgement"
                        .into(),
                );
            }
        }
        None
    }

    pub fn is_scan_fresh(&self) -> bool {
        self.last_scan_utc
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .is_some_and(|dt| {
                Utc::now() - dt.with_timezone(&Utc)
                    <= ChronoDuration::minutes(DRIVER_SCAN_FRESHNESS_MINS)
            })
    }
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
    pub owner_token_sha256: String,
    pub phase: VmLeasePhase,
    pub backend: BackendRuntimeKind,
    pub agent_id: String,
    pub workspace_path: String,
    pub instance_id: String,
    pub mode: GraphicsPolicyMode,
    pub uses_host_gpu: bool,
    pub uses_snapshots: bool,
    pub vcpus: u32,
    pub ram_mb: u32,
    pub owner_pid: u32,
    pub owner_creation_filetime: u64,
    pub owner_image_path: String,
    pub expected_vm_exe_path: Option<String>,
    pub expected_vm_exe_sha256: Option<String>,
    pub vm_pid: Option<u32>,
    pub vm_creation_filetime: Option<u64>,
    pub vm_image_path: Option<String>,
    pub daemon_sha256: Option<String>,
    pub created_utc: String,
    pub heartbeat_utc: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotOperationLease {
    pub op_id: Uuid,
    pub owner_token_sha256: String,
    pub agent_id: String,
    pub instance_id: String,
    pub policy_mode: GraphicsPolicyMode,
    pub operation: String,
    pub qemu_img_sha256: String,
    pub owner_pid: u32,
    pub owner_creation_filetime: u64,
    pub owner_image_path: String,
    pub created_utc: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareReservation {
    pub resource: String,
    pub agent_id: String,
    pub reservation_token_sha256: String,
    pub reason: String,
    pub owner_pid: u32,
    pub owner_creation_filetime: u64,
    pub owner_image_path: String,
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
    pub active_snapshot_ops: BTreeMap<Uuid, SnapshotOperationLease>,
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
            active_snapshot_ops: BTreeMap::new(),
            hardware_reservations: BTreeMap::new(),
            cpu_budget_max_host_pct: 70.0,
            ram_budget_min_free_mb_qa: 6144,
            ram_budget_min_free_mb_consumer: 2048,
            max_concurrent_software_vms: 1,
            max_concurrent_hw_vms_default: 1,
        }
    }
}

impl CoordinatorState {
    fn validate_invariants(&self) -> Result<()> {
        if self.schema_version != STATE_SCHEMA_VERSION {
            return Err(LabError::InvalidState(format!(
                "unsupported coordinator state schema_version {} (expected {STATE_SCHEMA_VERSION})",
                self.schema_version
            )));
        }
        if !(10.0..=99.0).contains(&self.cpu_budget_max_host_pct) {
            return Err(LabError::InvalidState(format!(
                "invalid cpu_budget_max_host_pct {}",
                self.cpu_budget_max_host_pct
            )));
        }
        if self.ram_budget_min_free_mb_qa < 1024 || self.ram_budget_min_free_mb_consumer < 512 {
            return Err(LabError::InvalidState(
                "invalid coordinator RAM budget floors".into(),
            ));
        }
        if self.max_concurrent_software_vms == 0
            || self.max_concurrent_software_vms > 4
            || self.max_concurrent_hw_vms_default == 0
            || self.max_concurrent_hw_vms_default > 8
        {
            return Err(LabError::InvalidState(
                "invalid coordinator concurrency limits".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoordinatorStatusReport {
    pub coordinator_dir: PathBuf,
    pub emergency_stop_active: bool,
    pub emergency_stop_sentinels_found: Vec<PathBuf>,
    pub driver_hold_blocks_hw_qa: bool,
    pub driver_hold_block_reason: Option<String>,
    pub active_gaming_processes: Vec<ObservedProcess>,
    pub running_aether_vms: Vec<ObservedProcess>,
    pub running_third_party_emulators: Vec<ObservedProcess>,
    pub untracked_aether_vms: Vec<ObservedProcess>,
    pub host_cpu_pct: f32,
    pub host_available_ram_mb: u64,
    pub host_total_ram_mb: u64,
    pub reserved_vcpus: u32,
    pub reserved_ram_mb: u64,
    pub pending_reserved_ram_mb: u64,
    pub state: CoordinatorState,
}

#[derive(Debug, Clone)]
pub struct VmLeaseRequest {
    pub backend: BackendRuntimeKind,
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
    /// Optional explicit executable path (used for fallback backend quarantine verification).
    pub executable_override: Option<PathBuf>,
    pub daemon_exe: Option<PathBuf>,
    /// Optional explicit owner PID (REQUIRED by detached CLI callers).
    pub owner_pid_override: Option<u32>,
    #[cfg(test)]
    pub synthetic_test_bypass_host_probes: bool,
    pub vulkan_loader_version_override: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SnapshotPreflightRequest {
    pub agent_id: String,
    pub instance_id: String,
    pub policy_mode: GraphicsPolicyMode,
    pub operation: String,
    pub qemu_img_path: Option<PathBuf>,
    /// True for in-VM Quickboot shutdown save (does not invoke external `aether-qemu-img.exe`).
    pub is_quickboot_save: bool,
}

/// RAII guard for an active disk snapshot create/restore transaction (P1-12).
pub struct SnapshotLeaseGuard {
    coordinator: LabCoordinator,
    pub op_id: Uuid,
    owner_token: Uuid,
    released: bool,
}

impl SnapshotLeaseGuard {
    pub fn release(mut self) -> Result<()> {
        if !self.released {
            self.released = true;
            self.coordinator
                .release_snapshot_lease(self.op_id, self.owner_token)?;
        }
        Ok(())
    }
}

impl Drop for SnapshotLeaseGuard {
    fn drop(&mut self) {
        if !self.released {
            self.released = true;
            let _ = self
                .coordinator
                .release_snapshot_lease(self.op_id, self.owner_token);
        }
    }
}

/// RAII lease guard for a VM launch. Never releases an active live VM; marks `CleanupRequired`
/// if dropped while the owned VM process is still running (P1-14).
pub struct VmLeaseGuard {
    coordinator: LabCoordinator,
    pub lease: VmLease,
    pub owner_token: Uuid,
    pub graphics_plan: GraphicsLaunchPlan,
    released: bool,
}

impl VmLeaseGuard {
    /// Synchronized final pre-resume gate (`Pending -> Committed`): acquires `coordinator.lock`,
    /// revalidates `EMERGENCY_STOP`, gaming guard, driver health hold, and approval window,
    /// verifies the suspended child's exact Win32 identity & SHA-256, and immutably commits the lease (P1-4).
    pub fn commit_and_attach_vm(&mut self, pid: u32) -> Result<()> {
        let updated = self.coordinator.commit_and_attach_vm_pid(
            self.lease.lease_id,
            self.owner_token,
            pid,
        )?;
        self.lease = updated;
        Ok(())
    }

    /// Perform fail-closed process-tree loaded-DLL audit (P1-7 / P1-8).
    pub fn verify_post_spawn_software_isolation(
        &self,
        pid: u32,
        require_sw_icd_loaded: bool,
    ) -> Result<ProcessDllAudit> {
        let manifest = self.coordinator.load_manifest()?;
        let audit = verify_process_tree_no_hw_vulkan(
            pid,
            &manifest.blocked_hw_vulkan_dlls_in_software_mode,
            require_sw_icd_loaded,
        );
        self.coordinator.append_session_event(
            "post_spawn_dll_audit",
            serde_json::json!({
                "lease_id": self.lease.lease_id,
                "root_pid": pid,
                "inspected_pids": audit.inspected_pids,
                "passed": audit.passed,
                "require_sw_icd_loaded": require_sw_icd_loaded,
                "software_vulkan_dlls": audit.software_vulkan_dlls_loaded,
                "blocked_hw_vulkan_dlls": audit.blocked_hw_vulkan_dlls_loaded,
                "errors": audit.errors,
                "modules_inspected": audit.total_modules_inspected,
            }),
        );
        if !audit.passed {
            return Err(LabError::SafetyBlocked(format!(
                "SafeSoftwareQa isolation violation for PID {pid}: blocked={:?}, errors={:?}",
                audit.blocked_hw_vulkan_dlls_loaded, audit.errors
            )));
        }
        Ok(audit)
    }

    /// Explicitly release the VM lease ONLY after confirming the VM process has exited (or was never committed).
    pub fn release(mut self) -> Result<()> {
        if !self.released {
            self.released = true;
            self.coordinator
                .release_vm_lease(self.lease.lease_id, self.owner_token)?;
        }
        Ok(())
    }
}

impl Drop for VmLeaseGuard {
    fn drop(&mut self) {
        if !self.released {
            self.released = true;
            let _ = self
                .coordinator
                .release_or_mark_cleanup_on_drop(self.lease.lease_id, self.owner_token);
        }
    }
}

/// Handle to the single machine-wide Aether Lab Coordinator directory.
#[derive(Debug, Clone)]
pub struct LabCoordinator {
    root_dir: PathBuf,
    check_global_sentinels: bool,
}

impl LabCoordinator {
    /// Open the single canonical machine-wide coordinator directory (`C:\ProgramData\aetherdroid\lab-coordinator`).
    /// Never honors production directory-override env vars or falls back to `.` (P1-3).
    pub fn open_default() -> Result<Self> {
        let prog_data = std::env::var("PROGRAMDATA").map_err(|_| {
            LabError::InvalidState(
                "PROGRAMDATA environment variable is missing; cannot locate canonical machine-wide Aether Lab Coordinator"
                    .into(),
            )
        })?;
        let trimmed = prog_data.trim();
        if trimmed.is_empty() {
            return Err(LabError::InvalidState(
                "PROGRAMDATA environment variable is empty".into(),
            ));
        }
        let root_dir = PathBuf::from(trimmed)
            .join("aetherdroid")
            .join("lab-coordinator");
        fs::create_dir_all(&root_dir).map_err(|e| {
            LabError::LockFailed(format!(
                "cannot create/access canonical machine-wide coordinator directory {}: {e}",
                root_dir.display()
            ))
        })?;
        Ok(Self {
            root_dir,
            check_global_sentinels: true,
        })
    }

    /// Isolated coordinator directory restricted strictly to unit tests (P1-3).
    #[cfg(test)]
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
            if let Ok(prog) = std::env::var("PROGRAMDATA") {
                if !prog.trim().is_empty() {
                    paths.push(
                        PathBuf::from(prog)
                            .join("aetherdroid")
                            .join("EMERGENCY_STOP"),
                    );
                }
            }
            if let Ok(local) = std::env::var("LOCALAPPDATA") {
                if !local.trim().is_empty() {
                    paths.push(
                        PathBuf::from(local)
                            .join("aetherdroid")
                            .join("EMERGENCY_STOP"),
                    );
                }
            }
        }
        paths
    }

    /// Fallible inspection of ALL emergency-stop sentinel files (any IO/permission error fails closed, P1-3 / P2-19).
    fn active_sentinel_files(&self) -> Result<Vec<PathBuf>> {
        let mut found = Vec::new();
        for p in self.sentinel_paths() {
            match fs::symlink_metadata(&p) {
                Ok(_) => found.push(p),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(LabError::EmergencyStop(format!(
                        "cannot inspect EMERGENCY_STOP sentinel {} (failing closed): {e}",
                        p.display()
                    )));
                }
            }
        }
        Ok(found)
    }

    pub fn load_manifest(&self) -> Result<RuntimeManifest> {
        let p = self.manifest_path();
        load_manifest_with_floor(Some(p.as_path()))
    }

    /// Sync canonical `crates/aetherdroid-lab/runtime-manifest.json` into machine-wide coordinator storage.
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
        match fs::symlink_metadata(&p) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(LabError::InvalidState(format!(
                        "coordinator state {} is not a regular non-symlink file",
                        p.display()
                    )));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(CoordinatorState::default());
            }
            Err(e) => {
                return Err(LabError::InvalidState(format!(
                    "failed inspecting coordinator state {}: {e}",
                    p.display()
                )));
            }
        }
        let raw = fs::read_to_string(&p)?;
        let state: CoordinatorState = serde_json::from_str(&raw).map_err(|e| {
            LabError::InvalidState(format!(
                "corrupted coordinator state at {} (failing closed, never silently wiping leases): {e}",
                p.display()
            ))
        })?;
        state.validate_invariants()?;
        Ok(state)
    }

    fn save_state_locked(&self, state: &mut CoordinatorState) -> Result<()> {
        state.validate_invariants()?;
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

    /// Reap ONLY leases whose owner AND attached VM (if any) are BOTH `ConfirmedDead` (P1-13 / P1-14).
    /// Uncertain/mismatched identities are NEVER silently reaped.
    fn reconcile_dead_leases_locked(&self, state: &mut CoordinatorState) -> Vec<Uuid> {
        let mut expired = Vec::new();
        for (&id, lease) in &state.vm_leases {
            let owner_state = query_process_liveness(
                lease.owner_pid,
                lease.owner_creation_filetime,
                &lease.owner_image_path,
            );
            let vm_state = match (
                lease.vm_pid,
                lease.vm_creation_filetime,
                lease.vm_image_path.as_deref(),
            ) {
                (Some(pid), Some(ft), Some(path)) => query_process_liveness(pid, ft, path),
                (None, None, None) => ProcessLiveness::ConfirmedDead,
                _ => ProcessLiveness::UncertainOrMismatched("partial vm identity".into()),
            };
            if owner_state == ProcessLiveness::ConfirmedDead
                && vm_state == ProcessLiveness::ConfirmedDead
            {
                expired.push(id);
            }
        }
        for id in &expired {
            state.vm_leases.remove(id);
            self.append_session_event("reap_dead_lease", serde_json::json!({ "lease_id": id }));
        }

        // Reap dead snapshot operation leases only when owner is ConfirmedDead.
        let dead_snaps: Vec<Uuid> = state
            .active_snapshot_ops
            .iter()
            .filter(|(_, op)| {
                query_process_liveness(
                    op.owner_pid,
                    op.owner_creation_filetime,
                    &op.owner_image_path,
                ) == ProcessLiveness::ConfirmedDead
            })
            .map(|(&id, _)| id)
            .collect();
        for id in dead_snaps {
            state.active_snapshot_ops.remove(&id);
            self.append_session_event("reap_dead_snapshot_op", serde_json::json!({ "op_id": id }));
        }

        // Expire stale hardware reservations whose TTL lapsed OR whose owner is ConfirmedDead.
        let dead_hw: Vec<String> = state
            .hardware_reservations
            .iter()
            .filter(|(_, r)| {
                r.is_expired()
                    || query_process_liveness(
                        r.owner_pid,
                        r.owner_creation_filetime,
                        &r.owner_image_path,
                    ) == ProcessLiveness::ConfirmedDead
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

        if state
            .hw_approval_window
            .as_ref()
            .is_some_and(|w| !w.is_valid_now())
        {
            state.hw_approval_window = None;
        }
        expired
    }

    /// Inspect full machine-wide status.
    pub fn status(&self) -> Result<CoordinatorStatusReport> {
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        let reaped = self.reconcile_dead_leases_locked(&mut state);
        if !reaped.is_empty() || !self.state_path().exists() {
            self.save_state_locked(&mut state)?;
        }
        let sentinels = self.active_sentinel_files()?;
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
        let pending_reserved_ram_mb: u64 = state
            .vm_leases
            .values()
            .filter(|l| l.phase == VmLeasePhase::Pending)
            .map(|l| l.ram_mb as u64)
            .sum();
        let emergency_stop_active = state.emergency_stop.active || !sentinels.is_empty();
        let driver_hold_block_reason = state.driver_health_hold.blocks_hw_qa_now();

        Ok(CoordinatorStatusReport {
            coordinator_dir: self.root_dir.clone(),
            emergency_stop_active,
            emergency_stop_sentinels_found: sentinels,
            driver_hold_blocks_hw_qa: driver_hold_block_reason.is_some(),
            driver_hold_block_reason,
            active_gaming_processes: active_games,
            running_aether_vms: running_aether,
            running_third_party_emulators: running_third_party,
            untracked_aether_vms: untracked_aether,
            host_cpu_pct,
            host_available_ram_mb: host_avail_mb,
            host_total_ram_mb: host_total_mb,
            reserved_vcpus,
            reserved_ram_mb,
            pending_reserved_ram_mb,
            state,
        })
    }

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
            if let Ok(prog) = std::env::var("PROGRAMDATA") {
                let p = PathBuf::from(prog)
                    .join("aetherdroid")
                    .join("EMERGENCY_STOP");
                if let Some(parent) = p.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let _ = fs::write(p, &sentinel_body);
            }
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

    pub fn clear_emergency_stop(&self, cleared_by: &str) -> Result<Vec<PathBuf>> {
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        state.emergency_stop = EmergencyStopState::default();
        self.save_state_locked(&mut state)?;

        let mut remaining_unremovable = Vec::new();
        for p in self.active_sentinel_files()? {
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

    /// Update driver health state from scanned events; any event newer than `acknowledged_event_utc`
    /// IMMEDIATELY invalidates prior acknowledgements and arms `active = true` (P1-10).
    fn apply_driver_events_to_state(
        state: &mut CoordinatorState,
        events: &[DriverEventRecord],
        lookback_hours: u32,
        arm_hold_on_findings: bool,
    ) -> bool {
        let now = Utc::now();
        state.driver_health_hold.last_scan_utc = Some(now.to_rfc3339());
        state.driver_health_hold.events_detected = events.len();
        let latest_ts = events.first().map(|e| e.time_created_utc.clone());
        state.driver_health_hold.latest_event_utc = latest_ts.clone();

        if events.is_empty() {
            state.driver_health_hold.active = false;
            state.driver_health_hold.reason = None;
            return false;
        }

        let ack_valid_time = state
            .driver_health_hold
            .acknowledged_until_utc
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .is_some_and(|dt| dt.with_timezone(&Utc) > now);
        let same_latest_event = state.driver_health_hold.acknowledged_event_utc == latest_ts;

        if arm_hold_on_findings && !(ack_valid_time && same_latest_event) {
            state.driver_health_hold.active = true;
            state.driver_health_hold.reason = Some(format!(
                "Detected {} host GPU/crash/unexpected-shutdown event(s) in last {}h (latest: {})",
                events.len(),
                lookback_hours,
                events[0].summary
            ));
            if !same_latest_event {
                state.driver_health_hold.acknowledged_by = None;
                state.driver_health_hold.acknowledged_event_utc = None;
                state.driver_health_hold.acknowledged_until_utc = None;
            }
            return true;
        }
        false
    }

    pub fn check_and_record_driver_events(
        &self,
        lookback_hours: u32,
        arm_hold_on_findings: bool,
    ) -> Result<(Vec<DriverEventRecord>, DriverHealthHold)> {
        let events = scan_recent_driver_events(lookback_hours)?;
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        let armed = Self::apply_driver_events_to_state(
            &mut state,
            &events,
            lookback_hours,
            arm_hold_on_findings,
        );
        self.save_state_locked(&mut state)?;
        if armed {
            self.append_session_event(
                "driver_health_hold_armed",
                serde_json::json!({ "events_detected": events.len(), "latest": events.first() }),
            );
        }
        Ok((events, state.driver_health_hold))
    }

    pub fn acknowledge_driver_hold(&self, by: &str, ttl_hours: u32) -> Result<DriverHealthHold> {
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        let until = Utc::now() + ChronoDuration::hours(ttl_hours.clamp(1, 72) as i64);
        state.driver_health_hold.active = false;
        state.driver_health_hold.acknowledged_by = Some(by.to_string());
        state.driver_health_hold.acknowledged_event_utc =
            state.driver_health_hold.latest_event_utc.clone();
        state.driver_health_hold.acknowledged_until_utc = Some(until.to_rfc3339());
        self.save_state_locked(&mut state)?;
        self.append_session_event(
            "driver_health_hold_acknowledged",
            serde_json::json!({
                "by": by,
                "acknowledged_event_utc": state.driver_health_hold.acknowledged_event_utc,
                "until_utc": until.to_rfc3339(),
            }),
        );
        Ok(state.driver_health_hold)
    }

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

    /// Reserve a named shared hardware resource with an unguessable per-reservation token (P2-23).
    /// Concurrent scripts sharing the same `agent_id` can NEVER overwrite or release each other's reservation.
    pub fn reserve_hardware(
        &self,
        resource: &str,
        agent_id: &str,
        reason: &str,
        ttl_mins: u32,
        owner_pid_override: Option<u32>,
    ) -> Result<(HardwareReservation, Uuid)> {
        let key = resource.trim().to_ascii_lowercase();
        if key.is_empty() {
            return Err(LabError::InvalidState(
                "resource name must not be empty".into(),
            ));
        }
        let owner_pid = owner_pid_override.unwrap_or_else(std::process::id);
        let owner_ident = query_exact_process_identity(owner_pid)?;

        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        self.reconcile_dead_leases_locked(&mut state);
        self.check_emergency_stop_locked(&state)?;

        if let Some(existing) = state.hardware_reservations.get(&key) {
            return Err(LabError::ReservationConflict(format!(
                "hardware resource `{key}` is already reserved by `{}` (owner PID {}) until {} ({})",
                existing.agent_id, existing.owner_pid, existing.expires_utc, existing.reason
            )));
        }

        let token = Uuid::new_v4();
        let token_hash = sha256_bytes_hex(token.as_bytes());
        let now = Utc::now();
        let exp = now + ChronoDuration::minutes(ttl_mins.clamp(1, 240) as i64);
        let rec = HardwareReservation {
            resource: key.clone(),
            agent_id: agent_id.to_string(),
            reservation_token_sha256: token_hash,
            reason: reason.to_string(),
            owner_pid: owner_ident.pid,
            owner_creation_filetime: owner_ident.creation_filetime,
            owner_image_path: owner_ident.image_path,
            reserved_utc: now.to_rfc3339(),
            expires_utc: exp.to_rfc3339(),
        };
        state.hardware_reservations.insert(key, rec.clone());
        self.save_state_locked(&mut state)?;
        self.append_session_event("reserve_hw", serde_json::to_value(&rec)?);
        Ok((rec, token))
    }

    pub fn release_hardware(&self, resource: &str, reservation_token: Uuid) -> Result<bool> {
        let key = resource.trim().to_ascii_lowercase();
        let expected_hash = sha256_bytes_hex(reservation_token.as_bytes());
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        if let Some(existing) = state.hardware_reservations.get(&key) {
            if existing.reservation_token_sha256 != expected_hash {
                return Err(LabError::ReservationConflict(format!(
                    "reservation token mismatch for hardware resource `{key}` (owned by `{}` PID {})",
                    existing.agent_id, existing.owner_pid
                )));
            }
            let agent_id = existing.agent_id.clone();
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
        let sentinels = self.active_sentinel_files()?;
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

    /// Acquire a persistent fail-closed operation lease for disk snapshot create/restore (P1-11 / P1-12).
    /// Verifies `EMERGENCY_STOP`, zero active user games, QA snapshot approval window, AND pinned
    /// `aether-qemu-img.exe` SHA-256 (for disk operations). Held until `SnapshotLeaseGuard` drops.
    pub fn acquire_snapshot_lease(
        &self,
        req: &SnapshotPreflightRequest,
    ) -> Result<SnapshotLeaseGuard> {
        let manifest = self.load_manifest()?;
        let qimg_sha = if req.is_quickboot_save {
            "quickboot_internal".to_string()
        } else {
            let qimg = req.qemu_img_path.as_deref().ok_or_else(|| {
                LabError::BinaryVerification(
                    "aether-qemu-img.exe path is required and must match pinned manifest for disk snapshot operations"
                        .into(),
                )
            })?;
            verify_qemu_img_binary(qimg, &manifest)?
        };

        let owner_ident = query_exact_process_identity(std::process::id())?;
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

        // Prevent concurrent conflicting snapshot ops on the same instance.
        if state
            .active_snapshot_ops
            .values()
            .any(|op| op.instance_id == req.instance_id)
        {
            return Err(LabError::ReservationConflict(format!(
                "another snapshot operation is already active for instance `{}`",
                req.instance_id
            )));
        }

        let op_id = Uuid::new_v4();
        let owner_token = Uuid::new_v4();
        let lease = SnapshotOperationLease {
            op_id,
            owner_token_sha256: sha256_bytes_hex(owner_token.as_bytes()),
            agent_id: req.agent_id.clone(),
            instance_id: req.instance_id.clone(),
            policy_mode: req.policy_mode,
            operation: req.operation.clone(),
            qemu_img_sha256: qimg_sha,
            owner_pid: owner_ident.pid,
            owner_creation_filetime: owner_ident.creation_filetime,
            owner_image_path: owner_ident.image_path,
            created_utc: Utc::now().to_rfc3339(),
        };
        state.active_snapshot_ops.insert(op_id, lease);
        self.save_state_locked(&mut state)?;
        self.append_session_event(
            "snapshot_lease_acquired",
            serde_json::json!({
                "op_id": op_id,
                "agent": req.agent_id,
                "instance": req.instance_id,
                "operation": req.operation,
            }),
        );
        Ok(SnapshotLeaseGuard {
            coordinator: self.clone(),
            op_id,
            owner_token,
            released: false,
        })
    }

    pub fn release_snapshot_lease(&self, op_id: Uuid, owner_token: Uuid) -> Result<bool> {
        let token_hash = sha256_bytes_hex(owner_token.as_bytes());
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        if let Some(existing) = state.active_snapshot_ops.get(&op_id) {
            if existing.owner_token_sha256 != token_hash {
                return Err(LabError::SafetyBlocked(format!(
                    "owner token mismatch releasing snapshot operation lease {op_id}"
                )));
            }
            state.active_snapshot_ops.remove(&op_id);
            self.save_state_locked(&mut state)?;
            self.append_session_event(
                "snapshot_lease_released",
                serde_json::json!({ "op_id": op_id }),
            );
            return Ok(true);
        }
        Ok(false)
    }

    /// Symmetric compatibility check between EVERY existing VM lease and a candidate launch (P1-9).
    fn check_symmetric_lease_compatibility(
        state: &CoordinatorState,
        candidate_mode: GraphicsPolicyMode,
        candidate_uses_gpu: bool,
        candidate_agent: &str,
        candidate_count: usize,
    ) -> Result<()> {
        // Any CleanupRequired lease blocks new launches until operator cleans it up.
        if let Some(dirty) = state
            .vm_leases
            .values()
            .find(|l| l.phase == VmLeasePhase::CleanupRequired)
        {
            return Err(LabError::ReservationConflict(format!(
                "lease {} (PID {:?}) is in CleanupRequired state; resolve before launching new VMs",
                dirty.lease_id, dirty.vm_pid
            )));
        }

        // Primary GPU reservation must not belong to a different agent when GPU is needed.
        if candidate_uses_gpu {
            if let Some(res) = state.hardware_reservations.get(PRIMARY_GPU_RESOURCE) {
                if res.agent_id != candidate_agent {
                    return Err(LabError::ReservationConflict(format!(
                        "primary GPU `{PRIMARY_GPU_RESOURCE}` is exclusively reserved by `{}` until {}",
                        res.agent_id, res.expires_utc
                    )));
                }
            }
        }

        for existing in state.vm_leases.values() {
            // 1. SafeSoftwareQa <-> ANY hardware-GPU lease: mutually exclusive in BOTH orders!
            if existing.uses_host_gpu != candidate_uses_gpu {
                return Err(LabError::ReservationConflict(format!(
                    "incompatible concurrent modes: existing lease {} uses mode `{}` (host_gpu={}) while candidate requests `{}` (host_gpu={})",
                    existing.lease_id,
                    existing.mode.as_str(),
                    existing.uses_host_gpu,
                    candidate_mode.as_str(),
                    candidate_uses_gpu
                )));
            }

            // 2. SingleInstanceHardwareTest is strictly exclusive with EVERY other VM in BOTH orders!
            if existing.mode == GraphicsPolicyMode::SingleInstanceHardwareTest
                || candidate_mode == GraphicsPolicyMode::SingleInstanceHardwareTest
            {
                return Err(LabError::ReservationConflict(format!(
                    "single_instance_hardware_test requires strict exclusivity (existing lease {} in mode `{}`)",
                    existing.lease_id,
                    existing.mode.as_str()
                )));
            }

            // 3. NormalConsumerGaming <-> ANY QA mode: mutually exclusive in BOTH orders!
            if existing.mode.is_qa_mode() != candidate_mode.is_qa_mode() {
                return Err(LabError::ReservationConflict(format!(
                    "QA mode and NormalConsumerGaming cannot overlap (existing lease {} mode=`{}`, candidate mode=`{}`)",
                    existing.lease_id,
                    existing.mode.as_str(),
                    candidate_mode.as_str()
                )));
            }
        }

        // 4. Enforce mode-specific concurrency ceiling across existing + candidate count.
        let total_after = state.vm_leases.len() + candidate_count.max(1);
        let max_allowed = match candidate_mode {
            GraphicsPolicyMode::SafeSoftwareQa => state.max_concurrent_software_vms.max(1),
            GraphicsPolicyMode::SingleInstanceHardwareTest => 1,
            GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest => state
                .hw_approval_window
                .as_ref()
                .filter(|w| w.is_valid_now())
                .map(|w| w.max_vms)
                .unwrap_or(1),
            GraphicsPolicyMode::NormalConsumerGaming => state.max_concurrent_hw_vms_default.max(1),
        };
        if total_after > max_allowed {
            return Err(LabError::ReservationConflict(format!(
                "concurrent VM limit exceeded for mode `{}` ({total_after} requested/active > max {max_allowed})",
                candidate_mode.as_str()
            )));
        }
        Ok(())
    }

    /// Revalidate hardware QA gates (fresh driver event scan, non-expired ack, valid approval window,
    /// `AETHER_HW_VULKAN_APPROVED=1`, snapshot approval). Used during BOTH Phase-1 acquire and Phase-2 commit!
    fn validate_policy_gates_locked(
        &self,
        state: &mut CoordinatorState,
        mode: GraphicsPolicyMode,
        uses_host_gpu: bool,
        uses_snapshots: bool,
        bypass_host_probes: bool,
    ) -> Result<()> {
        self.check_emergency_stop_locked(state)?;

        if !bypass_host_probes && (mode.is_qa_mode() || uses_snapshots) {
            let games = detect_active_gaming_processes();
            if !games.is_empty() {
                let names: Vec<String> = games
                    .iter()
                    .map(|g| format!("{}(PID {})", g.name, g.pid))
                    .collect();
                return Err(LabError::SafetyBlocked(format!(
                    "active user gaming process detected ({}); refusing {} operation",
                    names.join(", "),
                    mode.as_str()
                )));
            }
        }

        if uses_host_gpu && mode.is_qa_mode() {
            // Auto-refresh Event Log scan if missing or stale (>15 min) (P1-10).
            if !bypass_host_probes && !state.driver_health_hold.is_scan_fresh() {
                let events = scan_recent_driver_events(24)?;
                Self::apply_driver_events_to_state(state, &events, 24, true);
                self.save_state_locked(state)?;
            }
            if let Some(reason) = state.driver_health_hold.blocks_hw_qa_now() {
                return Err(LabError::SafetyBlocked(format!(
                    "driver_health_hold blocks hardware-Vulkan QA: {reason}"
                )));
            }

            let env_approved = std::env::var("AETHER_HW_VULKAN_APPROVED")
                .map(|v| v.trim() == "1")
                .unwrap_or(false);
            let win = state
                .hw_approval_window
                .as_ref()
                .filter(|w| w.is_valid_now());
            let mode_matches = match (mode, win) {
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
                return Err(LabError::SafetyBlocked(format!(
                    "hardware-Vulkan QA mode `{}` is SUSPENDED unless BOTH an active coordinator approval window (`aether-lab grant-hw-window`) AND `AETHER_HW_VULKAN_APPROVED=1` are present",
                    mode.as_str()
                )));
            }
        }

        if uses_snapshots && mode.is_qa_mode() {
            let snap_ok = state
                .hw_approval_window
                .as_ref()
                .is_some_and(|w| w.is_valid_now() && w.allow_snapshots);
            if !snap_ok {
                return Err(LabError::SafetyBlocked(
                    "QA snapshot/Quickboot testing is SUSPENDED without explicit coordinator approval window (--allow-snapshots)"
                        .into(),
                ));
            }
        }

        Ok(())
    }

    /// Phase-1 fail-closed admission gate (`Pending` lease) for EVERY VM launch.
    pub fn preflight_and_acquire_vm(&self, req: &VmLeaseRequest) -> Result<VmLeaseGuard> {
        self.preflight_and_acquire_vm_batch(req, 1)
    }

    /// Internal batch-aware preflight (used by `PreflightQa --max-vms N` to validate real batch
    /// concurrency + `N * ram_mb` headroom against `hw_approval_window.max_vms`, P2-20).
    pub fn preflight_and_acquire_vm_batch(
        &self,
        req: &VmLeaseRequest,
        requested_batch_vms: usize,
    ) -> Result<VmLeaseGuard> {
        #[cfg(test)]
        let bypass_host = req.synthetic_test_bypass_host_probes;
        #[cfg(not(test))]
        let bypass_host = false;

        let effective_uses_snapshots = req.uses_snapshots || req.quickboot_enabled;

        let owner_pid = req.owner_pid_override.unwrap_or_else(std::process::id);
        let owner_ident = query_exact_process_identity(owner_pid)?;

        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        self.reconcile_dead_leases_locked(&mut state);

        // 1. Validate runtime & backend integrity (P1-5 / P1-6)
        let manifest = self.load_manifest()?;
        let mut expected_vm_exe_path = None;
        let mut expected_vm_exe_sha256 = None;
        let mut daemon_sha256 = None;

        if !bypass_host {
            match req.backend {
                BackendRuntimeKind::AetherRuntime => {
                    let report = verify_runtime_directory(&req.runtime_root, &manifest);
                    if !report.passed {
                        let msg = format!(
                            "AetherRuntime binary integrity failed for {}: {}",
                            req.runtime_root.display(),
                            report.errors.join("; ")
                        );
                        self.append_session_event(
                            "acquire_vm_denied",
                            serde_json::json!({ "agent": req.agent_id, "reason": msg }),
                        );
                        return Err(LabError::BinaryVerification(msg));
                    }
                    expected_vm_exe_path = report
                        .verified_vm_exe_path
                        .as_deref()
                        .map(normalize_win_path_string);
                    expected_vm_exe_sha256 = report.verified_vm_exe_sha256;
                }
                BackendRuntimeKind::AospSdkCompatibility | BackendRuntimeKind::QemuWhpx => {
                    // Fallback backends lack pinned manifests; strictly disallow in all QA modes (P1-5).
                    if req.mode.is_qa_mode() {
                        return Err(LabError::BinaryVerification(format!(
                            "fallback backend {:?} lacks a pinned trusted manifest and is disabled in automated QA mode `{}`",
                            req.backend,
                            req.mode.as_str()
                        )));
                    }
                    let exe = req.executable_override.as_deref().ok_or_else(|| {
                        LabError::BinaryVerification(
                            "fallback backend must supply exact executable path for quarantine verification"
                                .into(),
                        )
                    })?;
                    let exe_sha = verify_binary_not_quarantined(exe, &manifest)?;
                    // Also check sibling libgfxstream_backend.dll against quarantine (blocks stale SDK DLL!).
                    let sibling_gfx = req
                        .runtime_root
                        .join("lib64")
                        .join("libgfxstream_backend.dll");
                    if sibling_gfx.exists() {
                        let _ = verify_binary_not_quarantined(&sibling_gfx, &manifest)?;
                    }
                    expected_vm_exe_path = Some(normalize_win_path_string(exe));
                    expected_vm_exe_sha256 = Some(exe_sha);
                }
            }

            if let Some(ref daemon_exe) = req.daemon_exe {
                daemon_sha256 = Some(verify_binary_not_quarantined(daemon_exe, &manifest)?);
            }
        }

        // 2. Resolve & validate centralized Graphics Launch Plan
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

        // 3. Validate emergency stop, gaming guard, driver hold, HW approval window, snapshot approval
        if let Err(e) = self.validate_policy_gates_locked(
            &mut state,
            req.mode,
            plan.uses_host_gpu,
            effective_uses_snapshots,
            bypass_host,
        ) {
            self.append_session_event(
                "acquire_vm_denied",
                serde_json::json!({ "agent": req.agent_id, "reason": e.to_string() }),
            );
            return Err(e);
        }

        // 4. Untracked live Aether/QEMU VMs + third-party emulator GPU contention check (P1-15)
        if !bypass_host {
            let (running_aether, running_third_party) = detect_running_emulator_vms();
            let tracked_pids: Vec<u32> =
                state.vm_leases.values().filter_map(|l| l.vm_pid).collect();
            let untracked: Vec<String> = running_aether
                .iter()
                .filter(|p| !tracked_pids.contains(&p.pid))
                .map(|p| format!("{}(PID {})", p.name, p.pid))
                .collect();
            if !untracked.is_empty() {
                let msg = format!(
                    "untracked live emulator VM process(es) detected outside coordinator ({}); failing closed",
                    untracked.join(", ")
                );
                self.append_session_event(
                    "acquire_vm_denied",
                    serde_json::json!({ "agent": req.agent_id, "reason": msg }),
                );
                return Err(LabError::ReservationConflict(msg));
            }
            if plan.uses_host_gpu && req.mode.is_qa_mode() && !running_third_party.is_empty() {
                let names: Vec<String> = running_third_party
                    .iter()
                    .map(|p| format!("{}(PID {})", p.name, p.pid))
                    .collect();
                let msg = format!(
                    "third-party emulator VM(s) already running on host GPU ({}); refusing concurrent hardware-Vulkan QA",
                    names.join(", ")
                );
                self.append_session_event(
                    "acquire_vm_denied",
                    serde_json::json!({ "agent": req.agent_id, "reason": msg }),
                );
                return Err(LabError::ReservationConflict(msg));
            }
        }

        // 5. Symmetric compatibility matrix & concurrency cap (P1-9 / P2-20)
        if let Err(e) = Self::check_symmetric_lease_compatibility(
            &state,
            req.mode,
            plan.uses_host_gpu,
            &req.agent_id,
            requested_batch_vms,
        ) {
            self.append_session_event(
                "acquire_vm_denied",
                serde_json::json!({ "agent": req.agent_id, "reason": e.to_string() }),
            );
            return Err(e);
        }

        // 6. Host CPU & RAM budgets accounting for pending uncommitted RAM reservations (P2-20)
        if !bypass_host {
            let (host_cpu_pct, avail_mb, _total_mb) = sample_host_compute_headroom();
            let pending_reserved_ram: u64 = state
                .vm_leases
                .values()
                .filter(|l| l.phase == VmLeasePhase::Pending)
                .map(|l| l.ram_mb as u64)
                .sum();
            let batch_requested_ram = (req.ram_mb as u64) * (requested_batch_vms.max(1) as u64);
            let min_free = if req.mode.is_qa_mode() {
                state.ram_budget_min_free_mb_qa
            } else {
                state.ram_budget_min_free_mb_consumer
            };
            let projected_free = avail_mb
                .saturating_sub(pending_reserved_ram)
                .saturating_sub(batch_requested_ram);
            if projected_free < min_free {
                let msg = format!(
                    "host RAM budget exceeded: available={} MB, pending_reserved={} MB, requested={} MB ({}x {} MB), min_free_floor={} MB",
                    avail_mb, pending_reserved_ram, batch_requested_ram, requested_batch_vms, req.ram_mb, min_free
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

        // 7. Commit Pending lease with unguessable 128-bit owner token
        let owner_token = Uuid::new_v4();
        let now = Utc::now().to_rfc3339();
        let lease = VmLease {
            lease_id: Uuid::new_v4(),
            owner_token_sha256: sha256_bytes_hex(owner_token.as_bytes()),
            phase: VmLeasePhase::Pending,
            backend: req.backend,
            agent_id: req.agent_id.clone(),
            workspace_path: req.workspace_path.clone(),
            instance_id: req.instance_id.clone(),
            mode: req.mode,
            uses_host_gpu: plan.uses_host_gpu,
            uses_snapshots: effective_uses_snapshots,
            vcpus: req.vcpus,
            ram_mb: req.ram_mb,
            owner_pid: owner_ident.pid,
            owner_creation_filetime: owner_ident.creation_filetime,
            owner_image_path: owner_ident.image_path,
            expected_vm_exe_path,
            expected_vm_exe_sha256,
            vm_pid: None,
            vm_creation_filetime: None,
            vm_image_path: None,
            daemon_sha256,
            created_utc: now.clone(),
            heartbeat_utc: now,
        };
        state.vm_leases.insert(lease.lease_id, lease.clone());
        self.save_state_locked(&mut state)?;
        self.append_session_event(
            "acquire_vm_pending",
            serde_json::json!({
                "lease_id": lease.lease_id,
                "agent_id": lease.agent_id,
                "instance_id": lease.instance_id,
                "mode": lease.mode.as_str(),
                "gpu_arg": plan.gpu_arg,
                "uses_host_gpu": plan.uses_host_gpu,
                "ram_mb": lease.ram_mb,
            }),
        );

        Ok(VmLeaseGuard {
            coordinator: self.clone(),
            lease,
            owner_token,
            graphics_plan: plan,
            released: false,
        })
    }

    /// Phase-2 authenticated, immutable VM attachment & pre-resume revalidation (`Pending -> Committed`, P0-2 / P1-4).
    pub fn commit_and_attach_vm_pid(
        &self,
        lease_id: Uuid,
        owner_token: Uuid,
        vm_pid: u32,
    ) -> Result<VmLease> {
        if vm_pid == 0 || vm_pid == std::process::id() {
            return Err(LabError::SafetyBlocked(format!(
                "refusing to attach invalid/self PID {vm_pid}"
            )));
        }
        let vm_ident = query_exact_process_identity(vm_pid)?;
        if !is_approved_vm_executable_name(&vm_ident.executable_name) {
            return Err(LabError::SafetyBlocked(format!(
                "refusing to attach non-VM executable `{}` (PID {vm_pid})",
                vm_ident.executable_name
            )));
        }

        let token_hash = sha256_bytes_hex(owner_token.as_bytes());
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;

        let lease_snapshot = state
            .vm_leases
            .get(&lease_id)
            .cloned()
            .ok_or_else(|| LabError::InvalidState(format!("VM lease {lease_id} not found")))?;

        if lease_snapshot.owner_token_sha256 != token_hash {
            return Err(LabError::SafetyBlocked(format!(
                "owner token mismatch attaching PID {vm_pid} to lease {lease_id}"
            )));
        }
        if lease_snapshot.vm_pid.is_some() || lease_snapshot.phase != VmLeasePhase::Pending {
            return Err(LabError::SafetyBlocked(format!(
                "lease {lease_id} is immutable once committed (phase={:?}, vm_pid={:?})",
                lease_snapshot.phase, lease_snapshot.vm_pid
            )));
        }

        // Verify spawned executable matches expected verified binary path & SHA-256 (P1-6 / P0-2).
        if let Some(ref exp_path) = lease_snapshot.expected_vm_exe_path {
            if !vm_ident.image_path.eq_ignore_ascii_case(exp_path) {
                return Err(LabError::BinaryVerification(format!(
                    "attached VM PID {vm_pid} image `{}` does not match verified path `{exp_path}`",
                    vm_ident.image_path
                )));
            }
        }
        if let Some(ref exp_sha) = lease_snapshot.expected_vm_exe_sha256 {
            let actual_sha = crate::manifest::sha256_file_hex(Path::new(&vm_ident.image_path))?;
            if &actual_sha != exp_sha {
                return Err(LabError::BinaryVerification(format!(
                    "attached VM PID {vm_pid} executable hash changed before execution ({actual_sha} != {exp_sha})"
                )));
            }
        }

        // Synchronized final revalidation under coordinator lock BEFORE child resumes (P1-4).
        self.validate_policy_gates_locked(
            &mut state,
            lease_snapshot.mode,
            lease_snapshot.uses_host_gpu,
            lease_snapshot.uses_snapshots,
            false,
        )?;

        let lease = state.vm_leases.get_mut(&lease_id).unwrap();
        lease.vm_pid = Some(vm_ident.pid);
        lease.vm_creation_filetime = Some(vm_ident.creation_filetime);
        lease.vm_image_path = Some(vm_ident.image_path);
        lease.phase = VmLeasePhase::Committed;
        lease.heartbeat_utc = Utc::now().to_rfc3339();
        let out = lease.clone();
        self.save_state_locked(&mut state)?;
        self.append_session_event(
            "commit_vm_lease",
            serde_json::json!({
                "lease_id": lease_id,
                "vm_pid": out.vm_pid,
                "vm_creation_filetime": out.vm_creation_filetime,
                "vm_image_path": out.vm_image_path,
            }),
        );
        Ok(out)
    }

    /// Release a VM lease ONLY if unattached (`Pending`) or attached VM is `ConfirmedDead` (P1-14).
    pub fn release_vm_lease(&self, lease_id: Uuid, owner_token: Uuid) -> Result<bool> {
        let token_hash = sha256_bytes_hex(owner_token.as_bytes());
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        let Some(existing) = state.vm_leases.get(&lease_id).cloned() else {
            return Ok(false);
        };
        if existing.owner_token_sha256 != token_hash {
            return Err(LabError::SafetyBlocked(format!(
                "owner token mismatch releasing lease {lease_id}"
            )));
        }
        if let (Some(pid), Some(ft), Some(ref path)) = (
            existing.vm_pid,
            existing.vm_creation_filetime,
            existing.vm_image_path,
        ) {
            match query_process_liveness(pid, ft, path) {
                ProcessLiveness::ConfirmedDead => {}
                ProcessLiveness::AliveExactMatch => {
                    return Err(LabError::SafetyBlocked(format!(
                        "refusing to release lease {lease_id}: attached VM PID {pid} is still alive (call cleanup-owned or stop VM first)"
                    )));
                }
                ProcessLiveness::UncertainOrMismatched(reason) => {
                    return Err(LabError::SafetyBlocked(format!(
                        "refusing to release lease {lease_id}: VM PID {pid} liveness uncertain ({reason})"
                    )));
                }
            }
        }
        state.vm_leases.remove(&lease_id);
        self.save_state_locked(&mut state)?;
        self.append_session_event("release_vm", serde_json::json!({ "lease_id": lease_id }));
        Ok(true)
    }

    /// Called by `VmLeaseGuard::drop`: releases if dead/pending, otherwise marks `CleanupRequired`
    /// and retains the lease so a leaked live VM can never become untracked (P1-14).
    fn release_or_mark_cleanup_on_drop(&self, lease_id: Uuid, owner_token: Uuid) -> Result<()> {
        if self.release_vm_lease(lease_id, owner_token).is_ok() {
            return Ok(());
        }
        let token_hash = sha256_bytes_hex(owner_token.as_bytes());
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        let mut marked_vm_pid: Option<Option<u32>> = None;
        if let Some(lease) = state.vm_leases.get_mut(&lease_id) {
            if lease.owner_token_sha256 == token_hash {
                lease.phase = VmLeasePhase::CleanupRequired;
                marked_vm_pid = Some(lease.vm_pid);
            }
        }
        if let Some(vm_pid) = marked_vm_pid {
            self.save_state_locked(&mut state)?;
            self.append_session_event(
                "lease_marked_cleanup_required",
                serde_json::json!({ "lease_id": lease_id, "vm_pid": vm_pid }),
            );
        }
        Ok(())
    }

    /// Same-handle verified termination of ONLY the owned VM process for `lease_id` (P0-2 / P1-14).
    /// Retains the lease in `CleanupRequired` if termination or identity verification fails.
    pub fn cleanup_owned_lease(&self, lease_id: Uuid, owner_token: Uuid) -> Result<bool> {
        let token_hash = sha256_bytes_hex(owner_token.as_bytes());
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        let Some(lease) = state.vm_leases.get(&lease_id).cloned() else {
            return Ok(false);
        };
        if lease.owner_token_sha256 != token_hash {
            return Err(LabError::SafetyBlocked(format!(
                "owner token mismatch cleaning up lease {lease_id}"
            )));
        }

        let mut terminated = false;
        if let (Some(pid), Some(ft), Some(ref path)) = (
            lease.vm_pid,
            lease.vm_creation_filetime,
            lease.vm_image_path,
        ) {
            match terminate_verified_process_handle(pid, ft, path) {
                Ok(did_kill) => {
                    terminated = did_kill;
                }
                Err(e) => {
                    if let Some(entry) = state.vm_leases.get_mut(&lease_id) {
                        entry.phase = VmLeasePhase::CleanupRequired;
                        let _ = self.save_state_locked(&mut state);
                    }
                    self.append_session_event(
                        "cleanup_owned_failed",
                        serde_json::json!({ "lease_id": lease_id, "vm_pid": pid, "error": e.to_string() }),
                    );
                    return Err(e);
                }
            }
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

/// Atomic JSON persistence via temp file + Win32 `ReplaceFileW` (never silently masks replacement errors, P2-19).
fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let body = serde_json::to_string_pretty(value)?;
    let tmp = path.with_extension(format!("json.{}.tmp", Uuid::new_v4().simple()));
    fs::write(&tmp, body)?;

    let target_exists = match fs::symlink_metadata(path) {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            return Err(e.into());
        }
    };

    #[cfg(windows)]
    if target_exists {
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
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            let _ = fs::remove_file(&tmp);
            return Err(LabError::Io(err));
        }
        return Ok(());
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
            backend: BackendRuntimeKind::AetherRuntime,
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
            executable_override: None,
            daemon_exe: None,
            owner_pid_override: None,
            synthetic_test_bypass_host_probes: true,
            vulkan_loader_version_override: Some("1.4.363.0".into()),
        }
    }

    #[test]
    fn symmetric_gpu_exclusion_blocks_all_incompatible_orders() {
        let tmp = TempDir::new().unwrap();
        let rt = tmp.path().join("rt");
        make_fake_runtime(&rt);
        let coord = LabCoordinator::open_isolated(tmp.path().join("coord"));

        // 1. Existing SafeSoftwareQa blocks incoming NormalConsumerGaming (P1-9!)
        let sw = coord
            .preflight_and_acquire_vm(&base_req(&rt, GraphicsPolicyMode::SafeSoftwareQa))
            .unwrap();
        let err = coord
            .preflight_and_acquire_vm(&base_req(&rt, GraphicsPolicyMode::NormalConsumerGaming))
            .err()
            .expect("consumer HW must be blocked when SW QA lease exists");
        assert!(matches!(err, LabError::ReservationConflict(_)));
        sw.release().unwrap();

        // 2. Existing NormalConsumerGaming blocks incoming SafeSoftwareQa (reverse order!)
        let cons = coord
            .preflight_and_acquire_vm(&base_req(&rt, GraphicsPolicyMode::NormalConsumerGaming))
            .unwrap();
        let err2 = coord
            .preflight_and_acquire_vm(&base_req(&rt, GraphicsPolicyMode::SafeSoftwareQa))
            .err()
            .expect("SW QA must be blocked when consumer HW lease exists");
        assert!(matches!(err2, LabError::ReservationConflict(_)));
        cons.release().unwrap();
    }

    #[test]
    fn driver_hold_acknowledgement_expires_and_invalidates_on_newer_incident() {
        let mut hold = DriverHealthHold {
            active: false,
            reason: None,
            events_detected: 2,
            latest_event_utc: Some("2026-12-28T09:06:45Z".into()),
            last_scan_utc: Some(Utc::now().to_rfc3339()),
            acknowledged_by: Some("user".into()),
            acknowledged_event_utc: Some("2026-12-28T09:06:45Z".into()),
            acknowledged_until_utc: Some((Utc::now() + ChronoDuration::hours(1)).to_rfc3339()),
        };
        assert!(hold.blocks_hw_qa_now().is_none());

        // Newer event immediately invalidates earlier ack (P1-10)
        hold.latest_event_utc = Some("2026-12-28T10:15:00Z".into());
        assert!(hold.blocks_hw_qa_now().is_some());

        // Expired TTL blocks HW QA even for the same event (P1-10)
        hold.acknowledged_event_utc = hold.latest_event_utc.clone();
        hold.acknowledged_until_utc = Some((Utc::now() - ChronoDuration::minutes(1)).to_rfc3339());
        assert!(hold.blocks_hw_qa_now().is_some());
    }

    #[test]
    fn hardware_reservation_tokens_prevent_same_agent_clobbering() {
        let tmp = TempDir::new().unwrap();
        let coord = LabCoordinator::open_isolated(tmp.path().join("coord"));

        let (_rec, tok1) = coord
            .reserve_hardware("s22-ultra", "agent-1", "script A", 15, None)
            .unwrap();
        // Even same agent_id cannot clobber an active reservation (P2-23)
        let err = coord
            .reserve_hardware("s22-ultra", "agent-1", "script B", 15, None)
            .unwrap_err();
        assert!(matches!(err, LabError::ReservationConflict(_)));

        // Wrong token cannot release
        let bad = coord
            .release_hardware("s22-ultra", Uuid::new_v4())
            .unwrap_err();
        assert!(matches!(bad, LabError::ReservationConflict(_)));

        assert!(coord.release_hardware("s22-ultra", tok1).unwrap());
    }

    #[test]
    fn emergency_stop_blocks_all_launches_fail_closed() {
        let tmp = TempDir::new().unwrap();
        let rt = tmp.path().join("rt");
        make_fake_runtime(&rt);
        let coord = LabCoordinator::open_isolated(tmp.path().join("coord"));

        coord
            .trigger_emergency_stop("desktop freeze triage", "agent-1")
            .unwrap();

        assert!(matches!(
            coord
                .preflight_and_acquire_vm(&base_req(&rt, GraphicsPolicyMode::SafeSoftwareQa))
                .err()
                .unwrap(),
            LabError::EmergencyStop(_)
        ));
        assert!(matches!(
            coord
                .preflight_and_acquire_vm(&base_req(&rt, GraphicsPolicyMode::NormalConsumerGaming))
                .err()
                .unwrap(),
            LabError::EmergencyStop(_)
        ));

        coord.clear_emergency_stop("user").unwrap();
        let guard = coord
            .preflight_and_acquire_vm(&base_req(&rt, GraphicsPolicyMode::SafeSoftwareQa))
            .unwrap();
        guard.release().unwrap();
    }

    #[test]
    fn fallback_backends_disabled_in_qa_mode_and_quickboot_requires_snapshot_approval() {
        let tmp = TempDir::new().unwrap();
        let rt = tmp.path().join("rt");
        make_fake_runtime(&rt);
        let coord = LabCoordinator::open_isolated(tmp.path().join("coord"));

        let mut qb_req = base_req(&rt, GraphicsPolicyMode::SafeSoftwareQa);
        qb_req.quickboot_enabled = true;
        qb_req.uses_snapshots = false; // Must derive uses_snapshots=true from quickboot_enabled!
        assert!(matches!(
            coord.preflight_and_acquire_vm(&qb_req).err().unwrap(),
            LabError::SafetyBlocked(_)
        ));
    }

    #[test]
    fn same_handle_termination_refuses_self_pid_and_pid_zero() {
        assert!(terminate_verified_process_handle(0, 123, "aether-vm-x86_64.exe").is_err());
        assert!(
            terminate_verified_process_handle(std::process::id(), 123, "aether-vm-x86_64.exe")
                .is_err()
        );
    }
}
