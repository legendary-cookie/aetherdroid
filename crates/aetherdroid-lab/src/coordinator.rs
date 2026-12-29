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
    detect_active_gaming_processes, detect_running_emulator_vms,
    detect_running_emulator_vms_strict, is_approved_vm_executable_name, normalize_win_path_string,
    query_exact_process_identity, query_process_liveness, query_process_parent_pid,
    resolve_windows_local_app_data_dir, resolve_windows_program_data_dir, resume_suspended_process,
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
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use uuid::Uuid;

const STATE_SCHEMA_VERSION: u32 = 2;
const LOCK_TIMEOUT: Duration = Duration::from_secs(10);
const DRIVER_SCAN_FRESHNESS_MINS: i64 = 15;
pub const AUTHORITATIVE_DRIVER_SCAN_HOURS: u32 = 24;
pub const PRIMARY_GPU_RESOURCE: &str = "primary-rx9070xt";
pub const DEFAULT_GPU_LIFECYCLE_COOLDOWN_MS: u64 = 3_000;

/// In-process fail-closed latch for unresolved GPU device-loss incidents whose drop-time
/// persistence failed (`R9-P0-01`). Flushed into `state.json` BEFORE dead-lease reconciliation
/// upon storage recovery, and never cleared until durable persistence succeeds.
#[derive(Debug, Clone)]
struct PendingUnresolvedDeviceLoss {
    lease_id: Uuid,
    owner_token_sha256: String,
    instance_id: String,
    vm_pid: u32,
    mode: GraphicsPolicyMode,
    reason: String,
    persist_error: String,
    wrote_any_sentinel: bool,
    sentinel_errors: Vec<String>,
    recorded_utc: String,
}

static PENDING_UNRESOLVED_DEVICE_LOSS: OnceLock<
    Mutex<BTreeMap<String, Vec<PendingUnresolvedDeviceLoss>>>,
> = OnceLock::new();

fn pending_device_loss_store() -> &'static Mutex<BTreeMap<String, Vec<PendingUnresolvedDeviceLoss>>>
{
    PENDING_UNRESOLVED_DEVICE_LOSS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Pure lexicographical coordinator-root key (zero filesystem I/O so keys remain identical
/// across temporary storage unavailability and subsequent recovery, `R9-P0-01`).
fn coordinator_root_key(root_dir: &Path) -> String {
    let raw = root_dir.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    stripped
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn default_gpu_lifecycle_cooldown_ms() -> u64 {
    DEFAULT_GPU_LIFECYCLE_COOLDOWN_MS
}

/// Inspect VM stderr/stdout runtime logs for Vulkan, gfxstream, or DXGI device-loss signatures.
/// Uses strict same-line and ASCII-token matching so benign success/nonfatal lines never trigger
/// false positives (`R7-P2-01` / `R8-P2-01`).
/// Returns a canonical machine-readable signature label when matched, or `None` on normal logs.
pub fn detect_gpu_device_loss_signature(log_text: &str) -> Option<&'static str> {
    for raw_line in log_text.lines() {
        let line = raw_line.to_ascii_lowercase();
        if line.contains("vk_error_device_lost") {
            return Some("VK_ERROR_DEVICE_LOST");
        }
        if line.contains("dxgi_error_device_removed") {
            return Some("DXGI_ERROR_DEVICE_REMOVED");
        }
        if line.contains("dxgi_error_device_reset") {
            return Some("DXGI_ERROR_DEVICE_RESET");
        }
        if line.contains("aborting: vulkan") || line.contains("vulkan device lost") {
            return Some("vulkan_device_lost");
        }
        if line.contains("gfxstream") && line.contains("device lost") {
            return Some("gfxstream_device_lost");
        }
        let has_fatal_token = line
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|tok| tok == "fatal");
        if line.contains("vkqueuesubmit")
            && !line.contains("vk_success")
            && !line.contains("returned success")
            && (line.contains("vkqueuesubmit failed")
                || line.contains("vkqueuesubmit error")
                || line.contains("vkqueuesubmit returned -")
                || line.contains("vkqueuesubmit returned error")
                || line.contains("vk_error_")
                || has_fatal_token)
        {
            return Some("vkQueueSubmit_failure");
        }
        if line.contains("vkcreatedevice")
            && !line.contains("vk_success")
            && !line.contains("returned success")
            && (line.contains("vkcreatedevice failed")
                || line.contains("vkcreatedevice error")
                || line.contains("vkcreatedevice returned -")
                || line.contains("vkcreatedevice returned error")
                || line.contains("vk_error_")
                || has_fatal_token)
        {
            return Some("vkCreateDevice_failure");
        }
        if has_fatal_token && line.contains("vulkan") {
            return Some("fatal_vulkan_error");
        }
    }
    None
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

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
    /// Mandatory runtime GPU device-loss interlock enforced across ALL host-GPU launch modes,
    /// including `NormalConsumerGaming` (R7-P0-03), tracked separately from Event Log `last_scan_utc` (R7-P1-04).
    #[serde(default)]
    pub runtime_device_loss_active: bool,
    #[serde(default)]
    pub runtime_device_loss_count: usize,
    #[serde(default)]
    pub runtime_device_loss_utc: Option<String>,
    #[serde(default)]
    pub runtime_device_loss_reason: Option<String>,
}

impl DriverHealthHold {
    /// Returns true if hardware-Vulkan QA must be blocked based on active hold, expired ack,
    /// or a newer unacknowledged incident (P1-10).
    pub fn blocks_hw_qa_now(&self) -> Option<String> {
        if self.runtime_device_loss_active {
            return Some(
                self.runtime_device_loss_reason
                    .clone()
                    .or_else(|| self.reason.clone())
                    .unwrap_or_else(|| "runtime GPU device-loss interlock is active".into()),
            );
        }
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
    #[serde(default)]
    pub quickboot_enabled: bool,
    #[serde(default)]
    pub hw_reservation_token_sha256: Option<String>,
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
    #[serde(default = "default_gpu_lifecycle_cooldown_ms")]
    pub gpu_lifecycle_cooldown_ms: u64,
    #[serde(default)]
    pub last_gpu_lifecycle_utc: Option<String>,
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
            gpu_lifecycle_cooldown_ms: DEFAULT_GPU_LIFECYCLE_COOLDOWN_MS,
            last_gpu_lifecycle_utc: None,
        }
    }
}

impl CoordinatorState {
    /// Canonical coordinator concurrency ceilings `(max_total_vms, max_hw_vms)` for `mode` (P2-2).
    pub fn effective_max_concurrent_vms(&self, mode: GraphicsPolicyMode) -> (usize, usize) {
        match mode {
            GraphicsPolicyMode::SafeSoftwareQa => (self.max_concurrent_software_vms.max(1), 0),
            GraphicsPolicyMode::SingleInstanceHardwareTest => (1, 1),
            GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest => {
                let max_approved = self
                    .hw_approval_window
                    .as_ref()
                    .filter(|w| w.is_valid_now())
                    .map(|w| w.max_vms.max(1))
                    .unwrap_or(1);
                (max_approved, max_approved)
            }
            GraphicsPolicyMode::NormalConsumerGaming => {
                let max_hw = self.max_concurrent_hw_vms_default.max(1);
                (max_hw, max_hw)
            }
        }
    }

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
        if self.gpu_lifecycle_cooldown_ms > 60_000 {
            return Err(LabError::InvalidState(format!(
                "invalid gpu_lifecycle_cooldown_ms {} (max 60000 ms)",
                self.gpu_lifecycle_cooldown_ms
            )));
        }
        if let Some(ref ts) = self.last_gpu_lifecycle_utc {
            DateTime::parse_from_rfc3339(ts).map_err(|e| {
                LabError::InvalidState(format!("invalid last_gpu_lifecycle_utc `{ts}`: {e}"))
            })?;
        }
        if let Some(ref win) = self.hw_approval_window {
            if win.max_vms == 0 || win.max_vms > 8 {
                return Err(LabError::InvalidState(format!(
                    "invalid hw_approval_window.max_vms {}",
                    win.max_vms
                )));
            }
            if win.mode == GraphicsPolicyMode::SingleInstanceHardwareTest && win.max_vms != 1 {
                return Err(LabError::InvalidState(
                    "single_instance_hardware_test approval window must have max_vms == 1".into(),
                ));
            }
        }
        for (key_id, lease) in &self.vm_leases {
            if *key_id != lease.lease_id {
                return Err(LabError::InvalidState(format!(
                    "vm_leases map key {key_id} != lease.lease_id {}",
                    lease.lease_id
                )));
            }
            if !is_valid_sha256_hex(&lease.owner_token_sha256)
                || lease.owner_pid == 0
                || lease.owner_creation_filetime == 0
                || lease.vcpus == 0
                || lease.ram_mb == 0
                || lease.instance_id.trim().is_empty()
            {
                return Err(LabError::InvalidState(format!(
                    "vm_lease {} has invalid owner/token/resource metadata",
                    lease.lease_id
                )));
            }
            match lease.phase {
                VmLeasePhase::Pending => {
                    if lease.vm_pid.is_some()
                        || lease.vm_creation_filetime.is_some()
                        || lease.vm_image_path.is_some()
                    {
                        return Err(LabError::InvalidState(format!(
                            "Pending vm_lease {} must not carry attached VM identity fields",
                            lease.lease_id
                        )));
                    }
                }
                VmLeasePhase::Committed | VmLeasePhase::CleanupRequired => {
                    let valid_ident = lease.vm_pid.is_some_and(|p| p > 0)
                        && lease.vm_creation_filetime.is_some_and(|ft| ft > 0)
                        && lease
                            .vm_image_path
                            .as_deref()
                            .is_some_and(|s| !s.trim().is_empty());
                    if !valid_ident {
                        return Err(LabError::InvalidState(format!(
                            "{:?} vm_lease {} is missing complete nonzero VM identity (pid/filetime/image_path)",
                            lease.phase, lease.lease_id
                        )));
                    }
                }
            }
        }
        for (key_id, op) in &self.active_snapshot_ops {
            if *key_id != op.op_id
                || !is_valid_sha256_hex(&op.owner_token_sha256)
                || op.owner_pid == 0
                || op.owner_creation_filetime == 0
                || op.instance_id.trim().is_empty()
            {
                return Err(LabError::InvalidState(format!(
                    "active_snapshot_ops entry {key_id} failed invariant validation"
                )));
            }
        }
        for (key_res, res) in &self.hardware_reservations {
            if key_res != &res.resource.to_ascii_lowercase()
                || !is_valid_sha256_hex(&res.reservation_token_sha256)
                || res.owner_pid == 0
                || res.owner_creation_filetime == 0
            {
                return Err(LabError::InvalidState(format!(
                    "hardware_reservations entry `{key_res}` failed invariant validation"
                )));
            }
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

#[cfg(test)]
#[derive(Debug, Clone)]
pub struct SyntheticHostProbe {
    pub active_games: Vec<ObservedProcess>,
    pub running_aether_vms: Vec<ObservedProcess>,
    pub third_party_emulators: Vec<ObservedProcess>,
    pub host_cpu_pct: f32,
    pub host_available_ram_mb: u64,
    pub host_total_ram_mb: u64,
    pub driver_events_24h: Vec<DriverEventRecord>,
    pub skip_runtime_checksums: bool,
    pub hw_vulkan_env_approved: bool,
}

#[cfg(test)]
impl Default for SyntheticHostProbe {
    fn default() -> Self {
        Self {
            active_games: Vec::new(),
            running_aether_vms: Vec::new(),
            third_party_emulators: Vec::new(),
            host_cpu_pct: 12.0,
            host_available_ram_mb: 24576,
            host_total_ram_mb: 32768,
            driver_events_24h: Vec::new(),
            skip_runtime_checksums: true,
            hw_vulkan_env_approved: false,
        }
    }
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
    /// Optional pre-verified exact parent `WinProcessIdentity` (avoids PID-reuse gap, R4-P2-03).
    pub owner_identity_override: Option<crate::win_probe::WinProcessIdentity>,
    /// Optional hardware reservation token authenticating authorized GPU reuse (P1-15).
    pub hw_reservation_token: Option<Uuid>,
    #[cfg(test)]
    pub synthetic_probe: Option<SyntheticHostProbe>,
    #[cfg(test)]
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
    /// Required when `is_quickboot_save == true` to authenticate shutdown save against the owning VM lease (P1-12).
    pub owning_vm_lease_id: Option<Uuid>,
    pub owning_vm_owner_token: Option<Uuid>,
}

/// RAII guard for an active disk snapshot create/restore transaction (P1-12).
pub struct SnapshotLeaseGuard {
    coordinator: LabCoordinator,
    pub op_id: Uuid,
    owner_token: Uuid,
    released: bool,
}

/// Lifetime-held exclusive coordinator guard for native WHPX hypervisor partition execution (P1-4).
pub struct WhpxExecutionGuard {
    _lock: ExclusiveFileLock,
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
    hw_reservation_token: Option<Uuid>,
    unresolved_device_loss_reason: Option<String>,
    released: bool,
}

impl VmLeaseGuard {
    /// Synchronized final pre-resume gate (`Pending -> Committed` + thread resume under ONE
    /// `coordinator.lock` critical section, P0-2 / P1-4): revalidates `EMERGENCY_STOP`, gaming guard,
    /// driver health hold, approval window + concurrency ceiling, symmetric compatibility, GPU
    /// reservation token, snapshot exclusion, parent-child ownership, duplicate PID rejection, and
    /// exact binary SHA-256, persists `Committed`, and resumes the suspended child while STILL locked.
    pub fn commit_attach_and_resume_vm(&mut self, pid: u32) -> Result<()> {
        let updated = self.coordinator.commit_attach_and_resume_vm_pid(
            self.lease.lease_id,
            self.owner_token,
            pid,
            self.hw_reservation_token,
            true,
        )?;
        self.lease = updated;
        Ok(())
    }

    /// Synchronized commit without thread resume (for detached CLI callers).
    pub fn commit_and_attach_vm(&mut self, pid: u32) -> Result<()> {
        let updated = self.coordinator.commit_attach_and_resume_vm_pid(
            self.lease.lease_id,
            self.owner_token,
            pid,
            self.hw_reservation_token,
            false,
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

    /// Mark that a GPU device-loss event could not be durably persisted while handling VM exit
    /// (`R8-P0-01`). Prevents ordinary `release()` AND ordinary `Drop` release from clearing this
    /// lease; `Drop` instead enforces `CleanupRequired` + runtime interlock or writes a fail-closed
    /// `EMERGENCY_STOP` sentinel if coordinator storage remains unavailable.
    pub fn mark_unresolved_device_loss(&mut self, reason: String) {
        self.unresolved_device_loss_reason = Some(reason);
    }

    /// Explicitly release the VM lease ONLY after confirming the VM process has exited (or was never committed).
    /// Marks `released = true` ONLY AFTER persistence succeeds so failed releases never bypass `Drop` cleanup (P1-14).
    pub fn release(mut self) -> Result<()> {
        if let Some(ref reason) = self.unresolved_device_loss_reason {
            return Err(LabError::SafetyBlocked(format!(
                "refusing ordinary release of lease {} with unresolved GPU device-loss incident: {reason}",
                self.lease.lease_id
            )));
        }
        if !self.released {
            self.coordinator
                .release_vm_lease(self.lease.lease_id, self.owner_token)?;
            self.released = true;
        }
        Ok(())
    }
}

impl Drop for VmLeaseGuard {
    fn drop(&mut self) {
        if !self.released {
            self.released = true;
            if let Some(reason) = self.unresolved_device_loss_reason.take() {
                self.coordinator.retain_unresolved_device_loss_on_drop(
                    self.lease.lease_id,
                    self.owner_token,
                    &self.lease.instance_id,
                    self.lease.vm_pid.unwrap_or(0),
                    self.lease.mode,
                    &reason,
                );
                return;
            }
            let _ = self
                .coordinator
                .release_or_mark_cleanup_on_drop(self.lease.lease_id, self.owner_token);
        }
    }
}

/// Verified live runtime identity returned by `LabCoordinator::verify_committed_vm_lease` (R3-P0-01).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdoptedVmIdentity {
    pub lease_id: Uuid,
    pub instance_id: String,
    pub mode: GraphicsPolicyMode,
    pub owner_pid: u32,
    pub vm_pid: u32,
    pub vm_creation_filetime: u64,
    pub vm_image_path: String,
}

/// Handle to the single machine-wide Aether Lab Coordinator directory.
#[derive(Debug, Clone)]
pub struct LabCoordinator {
    root_dir: PathBuf,
    check_global_sentinels: bool,
    #[cfg(test)]
    fail_local_appdata_probe: bool,
}

impl LabCoordinator {
    /// Open the single OS-authoritative machine-wide coordinator directory via Win32
    /// `SHGetKnownFolderPath(FOLDERID_ProgramData)` (`C:\ProgramData\aetherdroid\lab-coordinator`).
    /// Completely immune to spoofed `PROGRAMDATA` environment variables and reparse points (P1-3).
    pub fn open_default() -> Result<Self> {
        let prog_data = resolve_windows_program_data_dir()?;
        let aether_dir = prog_data.join("aetherdroid");
        let root_dir = aether_dir.join("lab-coordinator");
        fs::create_dir_all(&root_dir).map_err(|e| {
            LabError::LockFailed(format!(
                "cannot create/access canonical machine-wide coordinator directory {}: {e}",
                root_dir.display()
            ))
        })?;
        for check_dir in [&aether_dir, &root_dir] {
            let meta = fs::symlink_metadata(check_dir).map_err(|e| {
                LabError::LockFailed(format!(
                    "cannot inspect coordinator directory {}: {e}",
                    check_dir.display()
                ))
            })?;
            #[cfg(windows)]
            let is_reparse = {
                use std::os::windows::fs::MetadataExt;
                (meta.file_attributes() & 0x0400) != 0
            };
            #[cfg(not(windows))]
            let is_reparse = false;
            if !meta.is_dir() || meta.file_type().is_symlink() || is_reparse {
                return Err(LabError::LockFailed(format!(
                    "coordinator directory {} is a symlink/reparse point (refusing redirected root)",
                    check_dir.display()
                )));
            }
        }
        Ok(Self {
            root_dir,
            check_global_sentinels: true,
            #[cfg(test)]
            fail_local_appdata_probe: false,
        })
    }

    /// Isolated coordinator directory restricted strictly to unit tests (P1-3).
    #[cfg(test)]
    pub fn open_isolated(root_dir: PathBuf) -> Self {
        Self {
            root_dir,
            check_global_sentinels: false,
            fail_local_appdata_probe: false,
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

    fn sentinel_paths(&self) -> Result<Vec<PathBuf>> {
        let mut paths = vec![
            self.root_dir.join("EMERGENCY_STOP"),
            self.root_dir.join("EMERGENCY_STOP.incident"),
        ];
        if self.check_global_sentinels {
            let prog = resolve_windows_program_data_dir()?;
            let prog_aether = prog.join("aetherdroid");
            ensure_not_reparse_if_exists(&prog_aether)?;
            paths.push(prog_aether.join("EMERGENCY_STOP"));

            #[cfg(test)]
            if self.fail_local_appdata_probe {
                return Err(LabError::LockFailed(
                    "simulated FOLDERID_LocalAppData resolution failure".into(),
                ));
            }
            let local = resolve_windows_local_app_data_dir()?;
            let local_aether = local.join("aetherdroid");
            ensure_not_reparse_if_exists(&local_aether)?;
            paths.push(local_aether.join("EMERGENCY_STOP"));
        }
        Ok(paths)
    }

    /// Explicitly write durable `EMERGENCY_STOP` sentinels across all local and (when enabled)
    /// global sentinel paths, returning `(written_paths, error_messages)` without silently
    /// discarding I/O failures (`R9-P0-01`).
    fn write_emergency_stop_sentinels(&self, body: &str) -> (Vec<PathBuf>, Vec<String>) {
        let mut written = Vec::new();
        let mut errors = Vec::new();
        let mut candidates = vec![
            self.root_dir.join("EMERGENCY_STOP"),
            self.root_dir.join("EMERGENCY_STOP.incident"),
        ];
        if self.check_global_sentinels {
            match resolve_windows_program_data_dir() {
                Ok(prog) => candidates.push(prog.join("aetherdroid").join("EMERGENCY_STOP")),
                Err(e) => errors.push(format!("ProgramData resolution failed: {e}")),
            }
            match resolve_windows_local_app_data_dir() {
                Ok(local) => candidates.push(local.join("aetherdroid").join("EMERGENCY_STOP")),
                Err(e) => errors.push(format!("LocalAppData resolution failed: {e}")),
            }
        }
        for path in candidates {
            if let Some(parent) = path.parent() {
                if let Err(e) = ensure_not_reparse_if_exists(parent) {
                    errors.push(format!("parent {} unsafe: {e}", parent.display()));
                    continue;
                }
                if let Err(e) = fs::create_dir_all(parent) {
                    errors.push(format!("mkdir {} failed: {e}", parent.display()));
                    continue;
                }
                if let Err(e) = ensure_not_reparse_if_exists(parent) {
                    errors.push(format!(
                        "parent {} became unsafe after mkdir: {e}",
                        parent.display()
                    ));
                    continue;
                }
            }
            if let Ok(meta) = fs::symlink_metadata(&path) {
                #[cfg(windows)]
                let is_reparse = {
                    use std::os::windows::fs::MetadataExt;
                    (meta.file_attributes() & 0x0400) != 0
                };
                #[cfg(not(windows))]
                let is_reparse = false;
                if meta.file_type().is_symlink() || is_reparse || !meta.is_file() {
                    errors.push(format!(
                        "sentinel {} is a symlink/reparse point or non-regular file",
                        path.display()
                    ));
                    continue;
                }
            }
            match fs::write(&path, body) {
                Ok(()) => written.push(path),
                Err(e) => errors.push(format!("write {} failed: {e}", path.display())),
            }
        }
        (written, errors)
    }

    fn pending_unresolved_device_loss_entries(&self) -> Vec<PendingUnresolvedDeviceLoss> {
        let key = coordinator_root_key(&self.root_dir);
        let guard = pending_device_loss_store()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        guard.get(&key).cloned().unwrap_or_default()
    }

    fn record_pending_unresolved_device_loss(&self, entry: PendingUnresolvedDeviceLoss) {
        let key = coordinator_root_key(&self.root_dir);
        let mut guard = pending_device_loss_store()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        guard.entry(key).or_default().push(entry);
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_unresolved_device_loss_to_state(
        state: &mut CoordinatorState,
        lease_id: Uuid,
        token_hash: &str,
        instance_id: &str,
        vm_pid: u32,
        mode: GraphicsPolicyMode,
        reason: &str,
        arm_emergency_stop: bool,
        emergency_detail: Option<&str>,
        now: &str,
    ) {
        if let Some(lease) = state.vm_leases.get_mut(&lease_id) {
            if lease.owner_token_sha256 == token_hash {
                let has_full_vm_ident = lease.vm_pid.is_some_and(|p| p > 0)
                    && lease.vm_creation_filetime.is_some_and(|ft| ft > 0)
                    && lease
                        .vm_image_path
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty());
                if has_full_vm_ident {
                    lease.phase = VmLeasePhase::CleanupRequired;
                }
            }
        }
        let detail = format!(
            "Unresolved GPU device-loss incident retained on guard drop (instance={instance_id}, pid={vm_pid}, mode={}): {reason}",
            mode.as_str()
        );
        state.driver_health_hold.active = true;
        state.driver_health_hold.runtime_device_loss_active = true;
        state.driver_health_hold.runtime_device_loss_count = state
            .driver_health_hold
            .runtime_device_loss_count
            .saturating_add(1);
        state.driver_health_hold.runtime_device_loss_utc = Some(now.to_string());
        state.driver_health_hold.runtime_device_loss_reason = Some(detail.clone());
        state.driver_health_hold.events_detected =
            state.driver_health_hold.events_detected.saturating_add(1);
        state.driver_health_hold.latest_event_utc = Some(now.to_string());
        state.driver_health_hold.acknowledged_event_utc = None;
        state.driver_health_hold.acknowledged_until_utc = None;
        state.driver_health_hold.reason = Some(detail.clone());
        state.last_gpu_lifecycle_utc = Some(now.to_string());
        if arm_emergency_stop {
            state.emergency_stop = EmergencyStopState {
                active: true,
                reason: Some(emergency_detail.unwrap_or(&detail).to_string()),
                triggered_by: Some("aetherdroid-lab-drop-failsafe-recovery".into()),
                triggered_utc: Some(now.to_string()),
            };
        }
    }

    /// Flush any latched unresolved GPU device-loss incidents into `state.json` BEFORE dead-lease
    /// reconciliation runs (`R9-P0-01`). Retains the in-process latch if `save_state_locked` fails.
    fn flush_pending_unresolved_device_loss_locked(
        &self,
        state: &mut CoordinatorState,
    ) -> Result<bool> {
        let pending = self.pending_unresolved_device_loss_entries();
        if pending.is_empty() {
            return Ok(false);
        }
        let now = Utc::now().to_rfc3339();
        let mut need_sentinel_backfill = false;
        let mut backfill_summary = String::new();
        for entry in &pending {
            let arm_estop = !entry.wrote_any_sentinel;
            let estop_detail = if arm_estop {
                need_sentinel_backfill = true;
                let msg = format!(
                    "Recovered unresolved GPU device-loss incident after storage/sentinel outage (instance={}, lease={}, original_utc={}, persist_err={}, sentinel_errs={}): {}",
                    entry.instance_id,
                    entry.lease_id,
                    entry.recorded_utc,
                    entry.persist_error,
                    entry.sentinel_errors.join("; "),
                    entry.reason
                );
                backfill_summary = msg.clone();
                Some(msg)
            } else {
                None
            };
            Self::apply_unresolved_device_loss_to_state(
                state,
                entry.lease_id,
                &entry.owner_token_sha256,
                &entry.instance_id,
                entry.vm_pid,
                entry.mode,
                &entry.reason,
                arm_estop,
                estop_detail.as_deref(),
                &now,
            );
        }
        // Durably persist state FIRST; only release the in-memory latch after commit succeeds.
        self.save_state_locked(state)?;
        let (backfilled_sentinels, backfill_errors) = if need_sentinel_backfill {
            let body = format!(
                "reason={backfill_summary}\ntriggered_by=aetherdroid-lab-drop-failsafe-recovery\nutc={now}\n"
            );
            self.write_emergency_stop_sentinels(&body)
        } else {
            (Vec::new(), Vec::new())
        };
        let key = coordinator_root_key(&self.root_dir);
        let mut guard = pending_device_loss_store()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Some(entries) = guard.get_mut(&key) {
            let drain_n = pending.len().min(entries.len());
            entries.drain(0..drain_n);
            if entries.is_empty() {
                guard.remove(&key);
            }
        }
        drop(guard);
        self.append_session_event(
            "unresolved_gpu_device_loss_flushed_on_recovery",
            serde_json::json!({
                "flushed_count": pending.len(),
                "sentinel_backfilled": need_sentinel_backfill,
                "backfilled_sentinels": backfilled_sentinels,
                "backfill_errors": backfill_errors,
            }),
        );
        Ok(true)
    }

    /// Fallible inspection of ALL emergency-stop sentinel files using OS-authoritative Known Folders (P1-3 / P2-19).
    fn active_sentinel_files(&self) -> Result<Vec<PathBuf>> {
        let mut found = Vec::new();
        for p in self.sentinel_paths()? {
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

    /// Reap ONLY non-`CleanupRequired` leases whose owner AND attached VM (if any) are BOTH
    /// `ConfirmedDead` (P1-13 / P1-14 / R8-P0-01). Uncertain/mismatched identities and
    /// `CleanupRequired` safety-retained leases are NEVER silently reaped.
    /// Returns `true` if ANY state mutation occurred (VM lease, snapshot op, HW reservation, or window, R8-P1-03).
    fn reconcile_dead_leases_locked(&self, state: &mut CoordinatorState) -> bool {
        let mut mutated = false;
        let mut expired = Vec::new();
        for (&id, lease) in &state.vm_leases {
            // Never silently reap a CleanupRequired lease (R8-P0-01): operator action is required.
            if lease.phase == VmLeasePhase::CleanupRequired {
                continue;
            }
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
            mutated = true;
            if let Some(removed) = state.vm_leases.remove(id) {
                if removed.uses_host_gpu && removed.phase != VmLeasePhase::Pending {
                    state.last_gpu_lifecycle_utc = Some(Utc::now().to_rfc3339());
                }
            }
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
            mutated = true;
            if let Some(removed_snap) = state.active_snapshot_ops.remove(&id) {
                if removed_snap.policy_mode.uses_host_vulkan() {
                    state.last_gpu_lifecycle_utc = Some(Utc::now().to_rfc3339());
                }
            }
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
            mutated = true;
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
            mutated = true;
            state.hw_approval_window = None;
        }
        mutated
    }

    /// Reconcile dead leases/snapshots/reservations/windows and durably persist state immediately
    /// whenever ANY entry was reaped, independent of subsequent gate failures (R8-P1-03).
    /// Flushes any latched unresolved GPU device-loss incidents FIRST so storage recovery can NEVER
    /// expose an incident lease to ordinary dead-owner reconciliation (`R9-P0-01`).
    fn reconcile_and_persist_dead_leases_locked(
        &self,
        state: &mut CoordinatorState,
    ) -> Result<bool> {
        let flushed = self.flush_pending_unresolved_device_loss_locked(state)?;
        let mutated = self.reconcile_dead_leases_locked(state);
        if mutated {
            self.save_state_locked(state)?;
        }
        Ok(flushed || mutated)
    }

    /// Inspect full machine-wide status.
    pub fn status(&self) -> Result<CoordinatorStatusReport> {
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        let mutated = self.reconcile_and_persist_dead_leases_locked(&mut state)?;
        if !mutated && !self.state_path().exists() {
            self.save_state_locked(&mut state)?;
        }
        let sentinels = self.active_sentinel_files()?;
        let active_games = detect_active_gaming_processes();
        let (running_aether_strict, running_third_party) = detect_running_emulator_vms_strict()?;
        let running_aether: Vec<ObservedProcess> = running_aether_strict
            .iter()
            .map(|p| ObservedProcess {
                pid: p.pid,
                name: p.executable_name.clone(),
                memory_mb: 0,
                start_time_unix: p.creation_filetime,
            })
            .collect();
        // Match tracked leases strictly by exact (pid, creation_filetime, image_path) so a recycled PID
        // running an unrelated VM can never be masked as tracked in status() (P2-1).
        let untracked_aether: Vec<ObservedProcess> = running_aether_strict
            .iter()
            .filter(|proc_| {
                !state.vm_leases.values().any(|l| {
                    l.vm_pid == Some(proc_.pid)
                        && l.vm_creation_filetime == Some(proc_.creation_filetime)
                        && l.vm_image_path
                            .as_deref()
                            .is_some_and(|p| p.eq_ignore_ascii_case(&proc_.image_path))
                })
            })
            .map(|p| ObservedProcess {
                pid: p.pid,
                name: p.executable_name.clone(),
                memory_mb: 0,
                start_time_unix: p.creation_filetime,
            })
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
        let (written_sentinels, sentinel_errors) =
            self.write_emergency_stop_sentinels(&sentinel_body);
        self.append_session_event(
            "emergency_stop_armed",
            serde_json::json!({
                "reason": reason,
                "triggered_by": triggered_by,
                "written_sentinels": written_sentinels,
                "sentinel_errors": sentinel_errors,
            }),
        );
        Ok(state.emergency_stop)
    }

    /// Atomically verify that `lease_id` is STILL `Committed` with the exact expected VM
    /// `(pid, creation_filetime)` and arm `EMERGENCY_STOP` within ONE `coordinator.lock`
    /// critical section — eliminates stale-watchdog emergency-stop races (R3-P2-01).
    pub fn trigger_emergency_stop_if_committed_lease(
        &self,
        lease_id: Uuid,
        expected_vm_pid: u32,
        expected_vm_filetime: u64,
        reason: &str,
        triggered_by: &str,
    ) -> Result<Option<EmergencyStopState>> {
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        let still_matches = state.vm_leases.get(&lease_id).is_some_and(|l| {
            l.phase == VmLeasePhase::Committed
                && l.vm_pid == Some(expected_vm_pid)
                && l.vm_creation_filetime == Some(expected_vm_filetime)
        });
        if !still_matches {
            return Ok(None);
        }
        let now = Utc::now().to_rfc3339();
        state.emergency_stop = EmergencyStopState {
            active: true,
            reason: Some(reason.to_string()),
            triggered_by: Some(triggered_by.to_string()),
            triggered_utc: Some(now.clone()),
        };
        self.save_state_locked(&mut state)?;
        let sentinel_body = format!("reason={reason}\ntriggered_by={triggered_by}\nutc={now}\n");
        let (written_sentinels, sentinel_errors) =
            self.write_emergency_stop_sentinels(&sentinel_body);
        self.append_session_event(
            "emergency_stop_armed_for_lease",
            serde_json::json!({
                "lease_id": lease_id,
                "vm_pid": expected_vm_pid,
                "reason": reason,
                "triggered_by": triggered_by,
                "written_sentinels": written_sentinels,
                "sentinel_errors": sentinel_errors,
            }),
        );
        Ok(Some(state.emergency_stop))
    }

    /// Atomically verify an existing VM lease before a QA harness adopts it (R3-P0-01):
    /// requires zero EMERGENCY_STOP, zero untracked Aether VMs, exact `Committed` lease UUID,
    /// canonical `instance_id`, `mode == expected_policy`, `owner_pid == expected_owner_pid`,
    /// `vm_pid == expected_vm_pid`, and live OS `AliveExactMatch` on `(pid, filetime, image_path)`.
    pub fn verify_committed_vm_lease(
        &self,
        lease_id: Uuid,
        instance_id: &str,
        expected_vm_pid: u32,
        expected_policy: GraphicsPolicyMode,
        expected_owner_pid: u32,
    ) -> Result<AdoptedVmIdentity> {
        self.verify_committed_vm_lease_inner(
            lease_id,
            instance_id,
            expected_vm_pid,
            expected_policy,
            expected_owner_pid,
            #[cfg(test)]
            None,
        )
    }

    fn verify_committed_vm_lease_inner(
        &self,
        lease_id: Uuid,
        instance_id: &str,
        expected_vm_pid: u32,
        expected_policy: GraphicsPolicyMode,
        expected_owner_pid: u32,
        #[cfg(test)] synthetic_alive: Option<bool>,
    ) -> Result<AdoptedVmIdentity> {
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        self.reconcile_and_persist_dead_leases_locked(&mut state)?;
        self.check_emergency_stop_locked(&state)?;

        #[cfg(test)]
        let check_untracked = synthetic_alive.is_none();
        #[cfg(not(test))]
        let check_untracked = true;
        if check_untracked {
            let (running_aether, _) = detect_running_emulator_vms_strict()?;
            let untracked = find_untracked_aether_vms_exact(&state, &running_aether, None);
            if !untracked.is_empty() {
                return Err(LabError::ReservationConflict(format!(
                    "untracked Aether VM process(es) detected ({}); refusing existing-VM adoption",
                    untracked.join(", ")
                )));
            }
        }

        let lease = state.vm_leases.get(&lease_id).ok_or_else(|| {
            LabError::SafetyBlocked(format!(
                "cannot adopt instance `{instance_id}`: lease {lease_id} is not active"
            ))
        })?;
        if lease.phase != VmLeasePhase::Committed {
            return Err(LabError::SafetyBlocked(format!(
                "cannot adopt lease {lease_id}: phase is {:?} (Committed required)",
                lease.phase
            )));
        }
        if lease.instance_id != instance_id {
            return Err(LabError::SafetyBlocked(format!(
                "cannot adopt lease {lease_id}: instance_id `{}` != `{instance_id}`",
                lease.instance_id
            )));
        }
        if lease.mode != expected_policy {
            return Err(LabError::SafetyBlocked(format!(
                "cannot adopt lease {lease_id}: policy `{}` != expected `{}`",
                lease.mode.as_str(),
                expected_policy.as_str()
            )));
        }
        if lease.owner_pid != expected_owner_pid {
            return Err(LabError::SafetyBlocked(format!(
                "cannot adopt lease {lease_id}: owner PID {} != verified daemon PID {expected_owner_pid}",
                lease.owner_pid
            )));
        }
        let (Some(pid), Some(ft), Some(ref img)) = (
            lease.vm_pid,
            lease.vm_creation_filetime,
            &lease.vm_image_path,
        ) else {
            return Err(LabError::SafetyBlocked(format!(
                "cannot adopt lease {lease_id}: incomplete VM process identity"
            )));
        };
        if pid != expected_vm_pid {
            return Err(LabError::SafetyBlocked(format!(
                "cannot adopt lease {lease_id}: lease VM PID {pid} != daemon runtime PID {expected_vm_pid}"
            )));
        }
        #[cfg(test)]
        let alive_ok = match synthetic_alive {
            Some(v) => v,
            None => matches!(
                query_process_liveness(pid, ft, img),
                ProcessLiveness::AliveExactMatch
            ),
        };
        #[cfg(not(test))]
        let alive_ok = matches!(
            query_process_liveness(pid, ft, img),
            ProcessLiveness::AliveExactMatch
        );
        if !alive_ok {
            return Err(LabError::SafetyBlocked(format!(
                "cannot adopt lease {lease_id}: live OS process identity check failed for PID {pid} ({img})"
            )));
        }
        Ok(AdoptedVmIdentity {
            lease_id: lease.lease_id,
            instance_id: lease.instance_id.clone(),
            mode: lease.mode,
            owner_pid: lease.owner_pid,
            vm_pid: pid,
            vm_creation_filetime: ft,
            vm_image_path: img.clone(),
        })
    }

    pub fn clear_emergency_stop(&self, cleared_by: &str) -> Result<Vec<PathBuf>> {
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        self.flush_pending_unresolved_device_loss_locked(&mut state)?;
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

    /// Update driver health state from scanned events (P1-10):
    /// - ONLY authoritative scans (`lookback_hours >= AUTHORITATIVE_DRIVER_SCAN_HOURS`, 24h) may
    ///   refresh `last_scan_utc` or clear an inactive/empty hold.
    /// - Shorter diagnostic scans (`< 24h`) may escalate/arm a hold on newly discovered events,
    ///   NEVER clear an active hold, NEVER reduce `events_detected`, and NEVER refresh `last_scan_utc`.
    /// - Any event newer than `acknowledged_event_utc` immediately invalidates prior acknowledgements.
    fn apply_driver_events_to_state(
        state: &mut CoordinatorState,
        events: &[DriverEventRecord],
        lookback_hours: u32,
        arm_hold_on_findings: bool,
    ) -> bool {
        let now = Utc::now();
        let is_authoritative = lookback_hours >= AUTHORITATIVE_DRIVER_SCAN_HOURS;
        if is_authoritative {
            state.driver_health_hold.last_scan_utc = Some(now.to_rfc3339());
        }

        if events.is_empty() {
            if is_authoritative && !state.driver_health_hold.active {
                state.driver_health_hold.events_detected = 0;
                state.driver_health_hold.latest_event_utc = None;
                state.driver_health_hold.reason = None;
            }
            return false;
        }

        let latest_ts = events.first().map(|e| e.time_created_utc.clone());
        let is_newer_than_recorded = match (&state.driver_health_hold.latest_event_utc, &latest_ts)
        {
            (Some(prev), Some(curr)) => curr > prev,
            (None, Some(_)) => true,
            _ => false,
        };
        if is_authoritative {
            state.driver_health_hold.events_detected = events.len();
            state.driver_health_hold.latest_event_utc = latest_ts.clone();
        } else {
            state.driver_health_hold.events_detected =
                state.driver_health_hold.events_detected.max(events.len());
            if is_newer_than_recorded {
                state.driver_health_hold.latest_event_utc = latest_ts.clone();
            }
        }

        let effective_latest = state.driver_health_hold.latest_event_utc.clone();
        let ack_valid_time = state
            .driver_health_hold
            .acknowledged_until_utc
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .is_some_and(|dt| dt.with_timezone(&Utc) > now);
        let same_latest_event = state.driver_health_hold.acknowledged_event_utc == effective_latest;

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
        self.flush_pending_unresolved_device_loss_locked(&mut state)?;
        let until = Utc::now() + ChronoDuration::hours(ttl_hours.clamp(1, 72) as i64);
        state.driver_health_hold.active = false;
        state.driver_health_hold.runtime_device_loss_active = false;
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
        self.reserve_hardware_inner(
            resource,
            agent_id,
            reason,
            ttl_mins,
            owner_pid_override,
            None,
            #[cfg(test)]
            None,
        )
    }

    /// Reserve hardware preserving the exact pre-verified parent `WinProcessIdentity` (R4-P2-03).
    pub fn reserve_hardware_with_identity(
        &self,
        resource: &str,
        agent_id: &str,
        reason: &str,
        ttl_mins: u32,
        owner_identity: Option<crate::win_probe::WinProcessIdentity>,
    ) -> Result<(HardwareReservation, Uuid)> {
        self.reserve_hardware_inner(
            resource,
            agent_id,
            reason,
            ttl_mins,
            owner_identity.as_ref().map(|i| i.pid),
            owner_identity,
            #[cfg(test)]
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn reserve_hardware_inner(
        &self,
        resource: &str,
        agent_id: &str,
        reason: &str,
        ttl_mins: u32,
        owner_pid_override: Option<u32>,
        owner_identity_override: Option<crate::win_probe::WinProcessIdentity>,
        #[cfg(test)] synthetic_probe: Option<&SyntheticHostProbe>,
    ) -> Result<(HardwareReservation, Uuid)> {
        let key = resource.trim().to_ascii_lowercase();
        if key.is_empty() {
            return Err(LabError::InvalidState(
                "resource name must not be empty".into(),
            ));
        }
        let owner_ident = resolve_and_verify_owner_identity(
            owner_pid_override,
            owner_identity_override.as_ref(),
        )?;

        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        self.reconcile_and_persist_dead_leases_locked(&mut state)?;
        self.check_emergency_stop_locked(&state)?;

        if let Some(existing) = state.hardware_reservations.get(&key) {
            return Err(LabError::ReservationConflict(format!(
                "hardware resource `{key}` is already reserved by `{}` (owner PID {}) until {} ({})",
                existing.agent_id, existing.owner_pid, existing.expires_utc, existing.reason
            )));
        }

        // Primary GPU reservation must be strictly mutually exclusive with ALL active VM leases,
        // active snapshot operations, active user games, untracked/third-party emulators,
        // driver health holds, and unapproved HW windows (P1-15).
        if key == PRIMARY_GPU_RESOURCE {
            if !state.vm_leases.is_empty() {
                return Err(LabError::ReservationConflict(format!(
                    "cannot reserve primary GPU `{PRIMARY_GPU_RESOURCE}` while {} VM lease(s) are active",
                    state.vm_leases.len()
                )));
            }
            if !state.active_snapshot_ops.is_empty() {
                return Err(LabError::ReservationConflict(format!(
                    "cannot reserve primary GPU `{PRIMARY_GPU_RESOURCE}` while {} snapshot operation(s) are active",
                    state.active_snapshot_ops.len()
                )));
            }
            self.validate_policy_gates_locked(
                &mut state,
                GraphicsPolicyMode::SingleInstanceHardwareTest,
                true,
                false,
                #[cfg(test)]
                synthetic_probe,
            )?;
            #[cfg(test)]
            let (running_aether, running_third_party) = match synthetic_probe {
                Some(p) => (
                    p.running_aether_vms.clone(),
                    p.third_party_emulators.clone(),
                ),
                None => detect_running_emulator_vms(),
            };
            #[cfg(not(test))]
            let (running_aether, running_third_party) = detect_running_emulator_vms();
            if !running_aether.is_empty() || !running_third_party.is_empty() {
                return Err(LabError::ReservationConflict(format!(
                    "cannot reserve primary GPU `{PRIMARY_GPU_RESOURCE}` while emulator process(es) are running (aether={}, third_party={})",
                    running_aether.len(),
                    running_third_party.len()
                )));
            }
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

    /// Revalidate an existing hardware reservation token plus full host GPU readiness immediately
    /// before launching each competitor benchmark step (P1-15 / R3-P1-07).
    pub fn verify_hardware_reservation_and_hw_ready(
        &self,
        resource: &str,
        reservation_token: Uuid,
        mode: GraphicsPolicyMode,
    ) -> Result<()> {
        self.verify_hardware_reservation_and_hw_ready_inner(
            resource,
            reservation_token,
            mode,
            #[cfg(test)]
            None,
        )
    }

    fn verify_hardware_reservation_and_hw_ready_inner(
        &self,
        resource: &str,
        reservation_token: Uuid,
        mode: GraphicsPolicyMode,
        #[cfg(test)] synthetic_probe: Option<&SyntheticHostProbe>,
    ) -> Result<()> {
        let key = resource.trim().to_ascii_lowercase();
        let expected_hash = sha256_bytes_hex(reservation_token.as_bytes());
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        self.reconcile_and_persist_dead_leases_locked(&mut state)?;
        self.check_emergency_stop_locked(&state)?;

        let res = state.hardware_reservations.get(&key).ok_or_else(|| {
            LabError::ReservationConflict(format!(
                "hardware reservation `{key}` is missing or expired"
            ))
        })?;
        if res.is_expired() {
            return Err(LabError::ReservationConflict(format!(
                "hardware reservation `{key}` expired at {}",
                res.expires_utc
            )));
        }
        if res.reservation_token_sha256 != expected_hash {
            return Err(LabError::ReservationConflict(format!(
                "reservation token mismatch verifying `{key}` (owned by `{}` PID {})",
                res.agent_id, res.owner_pid
            )));
        }

        if key == PRIMARY_GPU_RESOURCE {
            // Restrict primary GPU readiness verification strictly to permitted HW QA modes (R3-P1-07):
            // callers cannot pass `normal_consumer_gaming` or `safe_software_qa` to bypass QA holds/windows.
            if !matches!(
                mode,
                GraphicsPolicyMode::SingleInstanceHardwareTest
                    | GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest
            ) {
                return Err(LabError::SafetyBlocked(format!(
                    "primary GPU reservation readiness verification requires a hardware QA policy (`single_instance_hardware_test` or `approved_multi_instance_hardware_test`), got `{}`",
                    mode.as_str()
                )));
            }
            if !state.vm_leases.is_empty() {
                return Err(LabError::ReservationConflict(format!(
                    "{} AetherDroid VM lease(s) remain active; refusing competitor launch",
                    state.vm_leases.len()
                )));
            }
            if !state.active_snapshot_ops.is_empty() {
                return Err(LabError::ReservationConflict(format!(
                    "{} snapshot operation(s) remain active; refusing competitor launch",
                    state.active_snapshot_ops.len()
                )));
            }
            self.validate_policy_gates_locked(
                &mut state,
                mode,
                true,
                false,
                #[cfg(test)]
                synthetic_probe,
            )?;
            #[cfg(test)]
            let (running_aether, running_third_party) = match synthetic_probe {
                Some(p) => (
                    p.running_aether_vms.clone(),
                    p.third_party_emulators.clone(),
                ),
                None => detect_running_emulator_vms(),
            };
            #[cfg(not(test))]
            let (running_aether, running_third_party) = detect_running_emulator_vms();
            if !running_aether.is_empty() {
                return Err(LabError::ReservationConflict(format!(
                    "{} live AetherDroid VM process(es) still running; refusing competitor launch",
                    running_aether.len()
                )));
            }
            if !running_third_party.is_empty() {
                return Err(LabError::ReservationConflict(format!(
                    "{} pre-existing third-party emulator process(es) running; refusing overlapping launch",
                    running_third_party.len()
                )));
            }
        }
        Ok(())
    }

    /// Check whether a VM lease UUID is still present and active in `state.json` (P2-21A).
    pub fn is_lease_still_active(&self, lease_id: Uuid) -> Result<bool> {
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let state = self.load_state_locked()?;
        Ok(state.vm_leases.contains_key(&lease_id))
    }

    /// Return the current persisted phase of `lease_id`, if present (P1-6).
    pub fn lease_phase(&self, lease_id: Uuid) -> Result<Option<VmLeasePhase>> {
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let state = self.load_state_locked()?;
        Ok(state.vm_leases.get(&lease_id).map(|l| l.phase))
    }

    /// Lifetime-held exclusive coordinator guard for native WHPX hypervisor partition execution (P1-4).
    /// Holds the exclusive coordinator lock across `WhpxVm::create` and `run_vcpu0` so neither
    /// EMERGENCY_STOP nor a `primary-rx9070xt` reservation can race partition execution.
    pub fn acquire_whpx_execution_guard(&self) -> Result<WhpxExecutionGuard> {
        fs::create_dir_all(&self.root_dir)?;
        let lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        self.reconcile_and_persist_dead_leases_locked(&mut state)?;
        self.check_emergency_stop_locked(&state)?;
        if let Some(res) = state.hardware_reservations.get(PRIMARY_GPU_RESOURCE) {
            return Err(LabError::ReservationConflict(format!(
                "native WHPX execution blocked while primary GPU `{PRIMARY_GPU_RESOURCE}` is exclusively reserved by `{}` until {}",
                res.agent_id, res.expires_utc
            )));
        }
        Ok(WhpxExecutionGuard { _lock: lock })
    }

    /// Fail-closed gate for native WHPX hypervisor partition creation/execution (NEW-P1-03 / R4-P1-05).
    pub fn check_emergency_stop_and_whpx_gate(&self) -> Result<()> {
        let _guard = self.acquire_whpx_execution_guard()?;
        Ok(())
    }

    /// Fail-closed EMERGENCY_STOP check for destructive daemon lifecycle operations (restore/delete, P1-14).
    /// Also flushes or fails closed on any latched in-process unresolved device-loss incident (`R9-P0-01`).
    pub fn check_emergency_stop_only(&self) -> Result<()> {
        let pending = self.pending_unresolved_device_loss_entries();
        let storage_res = (|| -> Result<CoordinatorState> {
            fs::create_dir_all(&self.root_dir)?;
            let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
            let mut state = self.load_state_locked()?;
            self.flush_pending_unresolved_device_loss_locked(&mut state)?;
            Ok(state)
        })();
        match storage_res {
            Ok(state) => self.check_emergency_stop_locked(&state),
            Err(e) => {
                if !pending.is_empty() {
                    return Err(LabError::EmergencyStop(format!(
                        "unresolved GPU device-loss incident latched in memory ({} pending) while coordinator storage is unavailable ({e})",
                        pending.len()
                    )));
                }
                Err(e)
            }
        }
    }

    /// Record a detected Vulkan/gfxstream/DXGI GPU device-loss event or unexpected hardware-GPU VM crash.
    /// Atomically arms BOTH `runtime_device_loss_active` (blocking ALL host-GPU modes including
    /// `NormalConsumerGaming`, R7-P0-03) and `driver_health_hold.active`, WITHOUT mutating Windows
    /// Event Log `last_scan_utc` (R7-P1-04), invalidates prior acknowledgements, and stamps
    /// `last_gpu_lifecycle_utc`.
    pub fn record_gpu_device_loss(
        &self,
        instance_id: &str,
        vm_pid: u32,
        mode: GraphicsPolicyMode,
        signature: &str,
        exit_code: Option<i32>,
    ) -> Result<DriverHealthHold> {
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        let now = Utc::now().to_rfc3339();
        let confirmed_gpu_sig = signature != "unexpected_hw_gpu_vm_exit";
        let detail = format!(
            "{} ({signature}; instance={instance_id}, pid={vm_pid}, mode={}, exit_code={exit_code:?}); all hardware-Vulkan launches paused until operator inspects display health and acknowledges (safe_software_qa fallback remains available when host is idle)",
            if confirmed_gpu_sig {
                "Confirmed GPU device-loss signature detected"
            } else {
                "Unexpected non-zero hardware-GPU VM termination detected"
            },
            mode.as_str()
        );
        state.driver_health_hold.active = true;
        state.driver_health_hold.runtime_device_loss_active = true;
        state.driver_health_hold.runtime_device_loss_count = state
            .driver_health_hold
            .runtime_device_loss_count
            .saturating_add(1);
        state.driver_health_hold.runtime_device_loss_utc = Some(now.clone());
        state.driver_health_hold.runtime_device_loss_reason = Some(detail.clone());
        state.driver_health_hold.events_detected =
            state.driver_health_hold.events_detected.saturating_add(1);
        state.driver_health_hold.latest_event_utc = Some(now.clone());
        // Preserve authoritative Windows Event Log `last_scan_utc` untouched (R7-P1-04).
        state.driver_health_hold.acknowledged_event_utc = None;
        state.driver_health_hold.acknowledged_until_utc = None;
        state.driver_health_hold.reason = Some(detail);
        state.last_gpu_lifecycle_utc = Some(now.clone());
        let hold = state.driver_health_hold.clone();
        self.save_state_locked(&mut state)?;
        self.append_session_event(
            "gpu_device_loss",
            serde_json::json!({
                "instance_id": instance_id,
                "vm_pid": vm_pid,
                "mode": mode.as_str(),
                "signature": signature,
                "confirmed_gpu_device_loss": confirmed_gpu_sig,
                "exit_code": exit_code,
                "timestamp_utc": now,
            }),
        );
        Ok(hold)
    }

    /// Enforce bounded serialization cooldown between consecutive hardware GPU lifecycle transitions
    /// (VkDevice creation, teardown, and hardware snapshots). Fails closed on malformed or future
    /// timestamps caused by state corruption or host clock rollback (R7-P2-02).
    fn check_gpu_lifecycle_cooldown_locked(state: &CoordinatorState) -> Result<()> {
        if state.gpu_lifecycle_cooldown_ms == 0 {
            return Ok(());
        }
        let Some(ref last_raw) = state.last_gpu_lifecycle_utc else {
            return Ok(());
        };
        let last_dt = DateTime::parse_from_rfc3339(last_raw).map_err(|e| {
            LabError::InvalidState(format!(
                "corrupted last_gpu_lifecycle_utc `{last_raw}` (failing closed): {e}"
            ))
        })?;
        let elapsed_ms = (Utc::now() - last_dt.with_timezone(&Utc)).num_milliseconds();
        if elapsed_ms < 0 {
            return Err(LabError::ReservationConflict(format!(
                "GPU lifecycle cooldown failed closed: last_gpu_lifecycle_utc `{last_raw}` is {} ms in the future (clock skew / discontinuity)",
                -elapsed_ms
            )));
        }
        if (elapsed_ms as u64) < state.gpu_lifecycle_cooldown_ms {
            let remaining = state.gpu_lifecycle_cooldown_ms - (elapsed_ms as u64);
            return Err(LabError::ReservationConflict(format!(
                "GPU lifecycle cooldown active ({remaining} ms remaining of {} ms serialization window since {last_raw}); retry once hardware VkDevice teardown settles",
                state.gpu_lifecycle_cooldown_ms
            )));
        }
        Ok(())
    }

    fn check_emergency_stop_locked(&self, state: &CoordinatorState) -> Result<()> {
        let pending = self.pending_unresolved_device_loss_entries();
        if !pending.is_empty() {
            return Err(LabError::EmergencyStop(format!(
                "unflushed unresolved GPU device-loss incident latched in process ({} pending; failing closed)",
                pending.len()
            )));
        }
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

    /// Acquire a persistent fail-closed operation lease for disk snapshot create/restore OR Quickboot
    /// mode transition/shutdown save (P1-11 / P1-12). Enforces bidirectional exclusion against active
    /// VM leases (with a narrowly scoped authenticated exception for Quickboot shutdown save).
    pub fn acquire_snapshot_lease(
        &self,
        req: &SnapshotPreflightRequest,
    ) -> Result<SnapshotLeaseGuard> {
        self.acquire_snapshot_lease_inner(
            req,
            #[cfg(test)]
            None,
        )
    }

    fn acquire_snapshot_lease_inner(
        &self,
        req: &SnapshotPreflightRequest,
        #[cfg(test)] synthetic_probe: Option<&SyntheticHostProbe>,
    ) -> Result<SnapshotLeaseGuard> {
        if req.instance_id.trim().is_empty() {
            return Err(LabError::InvalidState(
                "snapshot operation requires non-empty canonical instance_id".into(),
            ));
        }
        let manifest = self.load_manifest()?;
        #[cfg(test)]
        let skip_qimg_check = synthetic_probe.is_some_and(|p| p.skip_runtime_checksums);
        #[cfg(not(test))]
        let skip_qimg_check = false;

        let qimg_sha = if req.is_quickboot_save {
            "quickboot_internal".to_string()
        } else if req.qemu_img_path.is_none()
            && matches!(
                req.operation.as_str(),
                "quickboot_metadata_transition" | "quickboot_reset"
            )
        {
            "metadata_only".to_string()
        } else if skip_qimg_check {
            "0".repeat(64)
        } else {
            let qimg = req.qemu_img_path.as_deref().ok_or_else(|| {
                LabError::BinaryVerification(
                    "aether-qemu-img.exe path is required and must match pinned manifest for disk snapshot/Quickboot flatten operations"
                        .into(),
                )
            })?;
            verify_qemu_img_binary(qimg, &manifest)?
        };

        let owner_ident = query_exact_process_identity(std::process::id())?;
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        self.reconcile_and_persist_dead_leases_locked(&mut state)?;
        self.check_emergency_stop_locked(&state)?;

        #[cfg(test)]
        let games = synthetic_probe
            .map(|p| p.active_games.clone())
            .unwrap_or_else(detect_active_gaming_processes);
        #[cfg(not(test))]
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

        // Bidirectional exclusion against active VM leases & primary GPU reservation (P1-12 / R3-P1-06 / R3-P1-07):
        // - Quickboot shutdown saves MUST authenticate against an exact `Committed` owning VM lease with
        //   complete live VM identity, matching `policy_mode`, `quickboot_enabled == true`, matching
        //   `owner_token` and canonical `instance_id`, and zero OTHER VM leases for that instance.
        // - Non-Quickboot pre-launch flatten operations with authenticated owning `Pending` VM lease
        //   MUST verify `phase == Pending`, matching token & canonical `instance_id`, and zero OTHER VM leases.
        // - All other offline snapshot / Quickboot transition operations MUST NOT overlap ANY active VM lease
        //   for `instance_id` OR any active primary GPU reservation.
        let mut owning_vm_hw_res_hash: Option<String> = None;
        if req.is_quickboot_save {
            let (own_id, own_tok) = match (req.owning_vm_lease_id, req.owning_vm_owner_token) {
                (Some(id), Some(tok)) => (id, tok),
                _ => {
                    return Err(LabError::SafetyBlocked(
                        "Quickboot shutdown save requires authenticated owning_vm_lease_id and owning_vm_owner_token"
                            .into(),
                    ));
                }
            };
            let own_hash = sha256_bytes_hex(own_tok.as_bytes());
            let own_lease = state.vm_leases.get(&own_id).ok_or_else(|| {
                LabError::SafetyBlocked(format!(
                    "Quickboot shutdown save owning VM lease {own_id} is not active"
                ))
            })?;
            if own_lease.phase != VmLeasePhase::Committed {
                return Err(LabError::SafetyBlocked(format!(
                    "Quickboot shutdown save requires Committed owning VM lease (got {:?})",
                    own_lease.phase
                )));
            }
            if !own_lease.quickboot_enabled {
                return Err(LabError::SafetyBlocked(format!(
                    "Quickboot shutdown save denied: owning VM lease {own_id} was not launched with quickboot_enabled"
                )));
            }
            if own_lease.mode != req.policy_mode {
                return Err(LabError::SafetyBlocked(format!(
                    "Quickboot shutdown save policy mismatch: lease `{}` != request `{}`",
                    own_lease.mode.as_str(),
                    req.policy_mode.as_str()
                )));
            }
            if own_lease.owner_token_sha256 != own_hash || own_lease.instance_id != req.instance_id
            {
                return Err(LabError::SafetyBlocked(format!(
                    "Quickboot shutdown save lease authentication or canonical instance_id mismatch for `{}`",
                    req.instance_id
                )));
            }
            let (Some(vm_pid), Some(vm_ft), Some(ref vm_img)) = (
                own_lease.vm_pid,
                own_lease.vm_creation_filetime,
                &own_lease.vm_image_path,
            ) else {
                return Err(LabError::SafetyBlocked(format!(
                    "Quickboot shutdown save denied: owning Committed lease {own_id} lacks complete VM process identity"
                )));
            };
            #[cfg(test)]
            let skip_live_check = synthetic_probe.is_some();
            #[cfg(not(test))]
            let skip_live_check = false;
            if !skip_live_check
                && !matches!(
                    query_process_liveness(vm_pid, vm_ft, vm_img),
                    ProcessLiveness::AliveExactMatch
                )
            {
                return Err(LabError::SafetyBlocked(format!(
                    "Quickboot shutdown save denied: owning VM PID {vm_pid} is not a live exact process match"
                )));
            }
            if state
                .vm_leases
                .values()
                .any(|l| l.lease_id != own_id && l.instance_id == req.instance_id)
            {
                return Err(LabError::ReservationConflict(format!(
                    "another active VM lease exists for instance `{}`",
                    req.instance_id
                )));
            }
            owning_vm_hw_res_hash = own_lease.hw_reservation_token_sha256.clone();
        } else if let (Some(own_id), Some(own_tok)) =
            (req.owning_vm_lease_id, req.owning_vm_owner_token)
        {
            if req.operation != "quickboot_flatten_qcow2"
                && req.operation != "quickboot_metadata_transition"
            {
                return Err(LabError::SafetyBlocked(format!(
                    "Pending-lease authentication is restricted strictly to pre-launch Quickboot flatten/transition (got `{}`)",
                    req.operation
                )));
            }
            let own_hash = sha256_bytes_hex(own_tok.as_bytes());
            let own_lease = state.vm_leases.get(&own_id).ok_or_else(|| {
                LabError::SafetyBlocked(format!(
                    "authenticated owning Pending VM lease {own_id} is not active"
                ))
            })?;
            if own_lease.phase != VmLeasePhase::Pending
                || own_lease.owner_token_sha256 != own_hash
                || own_lease.instance_id != req.instance_id
            {
                return Err(LabError::SafetyBlocked(format!(
                    "pre-launch storage transition requires Pending owning VM lease matching instance `{}`",
                    req.instance_id
                )));
            }
            if state
                .vm_leases
                .values()
                .any(|l| l.lease_id != own_id && l.instance_id == req.instance_id)
            {
                return Err(LabError::ReservationConflict(format!(
                    "another active VM lease exists for instance `{}`",
                    req.instance_id
                )));
            }
            owning_vm_hw_res_hash = own_lease.hw_reservation_token_sha256.clone();
        } else if state
            .vm_leases
            .values()
            .any(|l| l.instance_id == req.instance_id)
        {
            return Err(LabError::ReservationConflict(format!(
                "cannot run snapshot/storage operation `{}` while an active VM lease holds instance `{}`",
                req.operation, req.instance_id
            )));
        }

        // Reciprocal primary GPU reservation exclusion for snapshot operations (R3-P1-07):
        // blocks ALL unauthenticated snapshot ops while `primary-rx9070xt` is exclusively reserved.
        if let Some(res) = state.hardware_reservations.get(PRIMARY_GPU_RESOURCE) {
            let authorized = owning_vm_hw_res_hash
                .as_deref()
                .is_some_and(|h| h == res.reservation_token_sha256);
            if !authorized {
                return Err(LabError::ReservationConflict(format!(
                    "primary GPU `{PRIMARY_GPU_RESOURCE}` is exclusively reserved by `{}` until {}; refusing concurrent snapshot operation `{}`",
                    res.agent_id, res.expires_utc, req.operation
                )));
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

        // Serialize offline hardware-mode snapshot ops with bounded GPU lifecycle cooldown.
        if req.policy_mode.uses_host_vulkan()
            && !req.is_quickboot_save
            && req.owning_vm_lease_id.is_none()
        {
            Self::check_gpu_lifecycle_cooldown_locked(&state)?;
        }

        let op_id = Uuid::new_v4();
        let owner_token = Uuid::new_v4();
        let now_snap = Utc::now().to_rfc3339();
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
            created_utc: now_snap.clone(),
        };
        // Stamp GPU lifecycle timestamp ONLY for operations touching host GPU state (live Quickboot
        // save or offline hardware snapshot — NOT pre-launch qemu-img disk flattening for a Pending lease).
        let touches_gpu_lifecycle = req.policy_mode.uses_host_vulkan()
            && (req.is_quickboot_save || req.owning_vm_lease_id.is_none());
        if touches_gpu_lifecycle {
            state.last_gpu_lifecycle_utc = Some(now_snap);
        }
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
            let used_hw_gpu = existing.policy_mode.uses_host_vulkan()
                && existing.operation != "quickboot_flatten_qcow2"
                && existing.operation != "quickboot_metadata_transition";
            state.active_snapshot_ops.remove(&op_id);
            if used_hw_gpu {
                state.last_gpu_lifecycle_utc = Some(Utc::now().to_rfc3339());
            }
            self.save_state_locked(&mut state)?;
            self.append_session_event(
                "snapshot_lease_released",
                serde_json::json!({ "op_id": op_id }),
            );
            return Ok(true);
        }
        Ok(false)
    }

    /// Symmetric compatibility check between EVERY existing VM lease, active snapshot ops,
    /// primary GPU reservations, and a candidate launch (P1-4 / P1-9 / P1-12 / P1-15).
    fn check_symmetric_lease_compatibility(
        state: &CoordinatorState,
        candidate_instance_id: &str,
        candidate_mode: GraphicsPolicyMode,
        candidate_uses_gpu: bool,
        hw_reservation_token: Option<Uuid>,
        candidate_count: usize,
        exclude_lease_id: Option<Uuid>,
    ) -> Result<()> {
        // Any CleanupRequired lease blocks new launches until operator cleans it up.
        if let Some(dirty) = state.vm_leases.values().find(|l| {
            Some(l.lease_id) != exclude_lease_id && l.phase == VmLeasePhase::CleanupRequired
        }) {
            return Err(LabError::ReservationConflict(format!(
                "lease {} (PID {:?}) is in CleanupRequired state; resolve before launching new VMs",
                dirty.lease_id, dirty.vm_pid
            )));
        }

        // Bidirectional exclusion against active snapshot/Quickboot-flatten operations (P1-12).
        if let Some(op) = state
            .active_snapshot_ops
            .values()
            .find(|op| op.instance_id == candidate_instance_id || candidate_uses_gpu)
        {
            return Err(LabError::ReservationConflict(format!(
                "snapshot operation `{}` ({}) is active for instance `{}`; refusing VM launch",
                op.operation, op.op_id, op.instance_id
            )));
        }

        // Reciprocal primary GPU reservation exclusion across ALL VM modes (hardware AND software, R3-P1-07):
        // requires EXACT cryptographic token authentication — never `agent_id` string matching (P1-15).
        if let Some(res) = state.hardware_reservations.get(PRIMARY_GPU_RESOURCE) {
            let authorized = hw_reservation_token.is_some_and(|tok| {
                sha256_bytes_hex(tok.as_bytes()) == res.reservation_token_sha256
            });
            if !authorized {
                return Err(LabError::ReservationConflict(format!(
                    "primary GPU `{PRIMARY_GPU_RESOURCE}` is exclusively reserved by `{}` until {} (valid reservation token required for all concurrent VMs)",
                    res.agent_id, res.expires_utc
                )));
            }
        }

        let mut other_leases = 0usize;
        for existing in state.vm_leases.values() {
            if Some(existing.lease_id) == exclude_lease_id {
                continue;
            }
            other_leases += 1;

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

        // 4. Enforce mode-specific concurrency ceiling across other existing + candidate count.
        let total_after = other_leases + candidate_count.max(1);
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
    /// `AETHER_HW_VULKAN_APPROVED=1`, snapshot approval). Used during Phase-1 acquire, Phase-2 commit,
    /// AND primary GPU reservation!
    fn validate_policy_gates_locked(
        &self,
        state: &mut CoordinatorState,
        mode: GraphicsPolicyMode,
        uses_host_gpu: bool,
        uses_snapshots: bool,
        #[cfg(test)] synthetic_probe: Option<&SyntheticHostProbe>,
    ) -> Result<()> {
        self.check_emergency_stop_locked(state)?;

        // Enforce active-gaming exclusion across ALL QA modes, snapshot ops, AND host-GPU launches
        // including NormalConsumerGaming (P1-3).
        if mode.is_qa_mode() || uses_snapshots || uses_host_gpu {
            #[cfg(test)]
            let games = synthetic_probe
                .map(|p| p.active_games.clone())
                .unwrap_or_else(detect_active_gaming_processes);
            #[cfg(not(test))]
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

        // Mandatory runtime GPU device-loss interlock across ALL host-GPU launch modes,
        // including NormalConsumerGaming (R7-P0-03).
        if uses_host_gpu && state.driver_health_hold.runtime_device_loss_active {
            let reason = state
                .driver_health_hold
                .runtime_device_loss_reason
                .clone()
                .or_else(|| state.driver_health_hold.reason.clone())
                .unwrap_or_else(|| "runtime GPU device-loss interlock is active".into());
            return Err(LabError::SafetyBlocked(format!(
                "runtime GPU device-loss interlock blocks {} hardware launch: {reason}",
                mode.as_str()
            )));
        }

        if uses_host_gpu && mode.is_qa_mode() {
            // Auto-refresh authoritative 24h Event Log scan if missing or stale (>15 min) (P1-10).
            if !state.driver_health_hold.is_scan_fresh() {
                #[cfg(test)]
                let events = match synthetic_probe {
                    Some(p) => p.driver_events_24h.clone(),
                    None => scan_recent_driver_events(AUTHORITATIVE_DRIVER_SCAN_HOURS)?,
                };
                #[cfg(not(test))]
                let events = scan_recent_driver_events(AUTHORITATIVE_DRIVER_SCAN_HOURS)?;

                Self::apply_driver_events_to_state(
                    state,
                    &events,
                    AUTHORITATIVE_DRIVER_SCAN_HOURS,
                    true,
                );
                self.save_state_locked(state)?;
            }
            if let Some(reason) = state.driver_health_hold.blocks_hw_qa_now() {
                return Err(LabError::SafetyBlocked(format!(
                    "driver_health_hold blocks hardware-Vulkan QA: {reason}"
                )));
            }

            #[cfg(test)]
            let env_approved = synthetic_probe
                .map(|p| p.hw_vulkan_env_approved)
                .unwrap_or_else(|| {
                    std::env::var("AETHER_HW_VULKAN_APPROVED")
                        .map(|v| v.trim() == "1")
                        .unwrap_or(false)
                });
            #[cfg(not(test))]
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
        let synthetic_probe = req.synthetic_probe.as_ref();
        #[cfg(test)]
        let skip_runtime_checksums = synthetic_probe.is_some_and(|p| p.skip_runtime_checksums);
        #[cfg(not(test))]
        let skip_runtime_checksums = false;

        let effective_uses_snapshots = req.uses_snapshots || req.quickboot_enabled;

        let owner_ident = resolve_and_verify_owner_identity(
            req.owner_pid_override,
            req.owner_identity_override.as_ref(),
        )?;

        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        self.reconcile_and_persist_dead_leases_locked(&mut state)?;

        // 1. Validate runtime & backend integrity (P1-5 / P1-6)
        let manifest = self.load_manifest()?;
        let mut expected_vm_exe_path = None;
        let mut expected_vm_exe_sha256 = None;
        let mut daemon_sha256 = None;

        match req.backend {
            BackendRuntimeKind::AetherRuntime => {
                if !skip_runtime_checksums {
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
            }
            BackendRuntimeKind::AospSdkCompatibility | BackendRuntimeKind::QemuWhpx => {
                // Fallback backends lack pinned manifests; ALWAYS disallow in all QA modes (even in synthetic tests, P1-5).
                if req.mode.is_qa_mode() {
                    return Err(LabError::BinaryVerification(format!(
                        "fallback backend {:?} lacks a pinned trusted manifest and is disabled in automated QA mode `{}`",
                        req.backend,
                        req.mode.as_str()
                    )));
                }
                if !skip_runtime_checksums {
                    let exe = req.executable_override.as_deref().ok_or_else(|| {
                        LabError::BinaryVerification(
                            "fallback backend must supply exact executable path for quarantine verification"
                                .into(),
                        )
                    })?;
                    let canon_exe = fs::canonicalize(exe).map_err(|e| {
                        LabError::BinaryVerification(format!(
                            "cannot canonicalize fallback executable {}: {e}",
                            exe.display()
                        ))
                    })?;
                    let exe_sha = verify_binary_not_quarantined(&canon_exe, &manifest)?;
                    // Derive sibling DLL candidates STRICTLY from the canonical fallback executable's own layout
                    // (never from `runtime_root` which may belong to another installation, P1-5).
                    let mut candidate_roots = Vec::new();
                    if let Some(p1) = canon_exe.parent() {
                        candidate_roots.push(p1.to_path_buf());
                        if let Some(p2) = p1.parent() {
                            candidate_roots.push(p2.to_path_buf());
                            if let Some(p3) = p2.parent() {
                                candidate_roots.push(p3.to_path_buf());
                            }
                        }
                    }
                    for root in candidate_roots {
                        for rel in ["libgfxstream_backend.dll", "lib64/libgfxstream_backend.dll"] {
                            let cand = root.join(rel);
                            match fs::symlink_metadata(&cand) {
                                Ok(_) => {
                                    let _ = verify_binary_not_quarantined(&cand, &manifest)?;
                                }
                                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                                Err(e) => {
                                    return Err(LabError::BinaryVerification(format!(
                                        "failed inspecting fallback graphics library {}: {e}",
                                        cand.display()
                                    )));
                                }
                            }
                        }
                    }
                    expected_vm_exe_path = Some(normalize_win_path_string(&canon_exe));
                    expected_vm_exe_sha256 = Some(exe_sha);
                }
            }
        }

        if !skip_runtime_checksums {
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
                #[cfg(test)]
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
            #[cfg(test)]
            synthetic_probe,
        ) {
            self.append_session_event(
                "acquire_vm_denied",
                serde_json::json!({ "agent": req.agent_id, "reason": e.to_string() }),
            );
            return Err(e);
        }

        // 3b. Enforce bounded GPU lifecycle serialization cooldown before admitting a new host-GPU VM
        if plan.uses_host_gpu {
            if let Err(e) = Self::check_gpu_lifecycle_cooldown_locked(&state) {
                self.append_session_event(
                    "acquire_vm_denied",
                    serde_json::json!({ "agent": req.agent_id, "reason": e.to_string() }),
                );
                return Err(e);
            }
        }

        // 4. Exact-identity untracked live Aether/QEMU VMs + third-party emulator check (R4-P0-01 / R4-P1-01)
        #[cfg(test)]
        let (untracked, running_third_party) = match synthetic_probe {
            Some(p) => {
                let tracked_pids: Vec<u32> =
                    state.vm_leases.values().filter_map(|l| l.vm_pid).collect();
                let u: Vec<String> = p
                    .running_aether_vms
                    .iter()
                    .filter(|proc_| !tracked_pids.contains(&proc_.pid))
                    .map(|proc_| format!("{}(PID {})", proc_.name, proc_.pid))
                    .collect();
                (u, p.third_party_emulators.clone())
            }
            None => {
                let (ra, tp) = detect_running_emulator_vms_strict()?;
                (find_untracked_aether_vms_exact(&state, &ra, None), tp)
            }
        };
        #[cfg(not(test))]
        let (untracked, running_third_party) = {
            let (ra, tp) = detect_running_emulator_vms_strict()?;
            (find_untracked_aether_vms_exact(&state, &ra, None), tp)
        };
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

        // 5. Symmetric compatibility matrix, snapshot exclusion, GPU reservation token, & concurrency cap
        if let Err(e) = Self::check_symmetric_lease_compatibility(
            &state,
            &req.instance_id,
            req.mode,
            plan.uses_host_gpu,
            req.hw_reservation_token,
            requested_batch_vms,
            None,
        ) {
            self.append_session_event(
                "acquire_vm_denied",
                serde_json::json!({ "agent": req.agent_id, "reason": e.to_string() }),
            );
            return Err(e);
        }

        // 6. Host CPU & RAM budgets accounting for pending uncommitted RAM reservations (P2-20)
        #[cfg(test)]
        let (host_cpu_pct, avail_mb, _total_mb) = match synthetic_probe {
            Some(p) => (p.host_cpu_pct, p.host_available_ram_mb, p.host_total_ram_mb),
            None => sample_host_compute_headroom(),
        };
        #[cfg(not(test))]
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
            quickboot_enabled: req.quickboot_enabled,
            hw_reservation_token_sha256: req
                .hw_reservation_token
                .map(|t| sha256_bytes_hex(t.as_bytes())),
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
            hw_reservation_token: req.hw_reservation_token,
            unresolved_device_loss_reason: None,
            released: false,
        })
    }

    /// Phase-2 authenticated, immutable VM attachment, full pre-resume gate revalidation, AND
    /// optional thread resume within ONE `coordinator.lock` critical section (P0-2 / P1-4 / R3-P1-02 / R3-P1-03).
    pub fn commit_attach_and_resume_vm_pid(
        &self,
        lease_id: Uuid,
        owner_token: Uuid,
        vm_pid: u32,
        hw_reservation_token: Option<Uuid>,
        resume_now: bool,
    ) -> Result<VmLease> {
        self.commit_attach_and_resume_vm_pid_inner(
            lease_id,
            owner_token,
            vm_pid,
            hw_reservation_token,
            resume_now,
            #[cfg(test)]
            None,
        )
    }

    fn commit_attach_and_resume_vm_pid_inner(
        &self,
        lease_id: Uuid,
        owner_token: Uuid,
        vm_pid: u32,
        hw_reservation_token: Option<Uuid>,
        resume_now: bool,
        #[cfg(test)] test_hooks: Option<CommitTestHooks>,
    ) -> Result<VmLease> {
        #[cfg(test)]
        let (vm_ident, actual_parent_pid) = if let Some(ref h) = test_hooks {
            (h.vm_ident.clone(), h.actual_parent_pid)
        } else {
            if vm_pid == 0 || vm_pid == std::process::id() {
                return Err(LabError::SafetyBlocked(format!(
                    "refusing to attach invalid/self PID {vm_pid}"
                )));
            }
            let ident = query_exact_process_identity(vm_pid)?;
            let ppid = query_process_parent_pid(vm_pid)?;
            (ident, ppid)
        };
        #[cfg(not(test))]
        let (vm_ident, actual_parent_pid) = {
            if vm_pid == 0 || vm_pid == std::process::id() {
                return Err(LabError::SafetyBlocked(format!(
                    "refusing to attach invalid/self PID {vm_pid}"
                )));
            }
            let ident = query_exact_process_identity(vm_pid)?;
            let ppid = query_process_parent_pid(vm_pid)?;
            (ident, ppid)
        };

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
        self.reconcile_and_persist_dead_leases_locked(&mut state)?;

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

        // Prove exact parent-child provenance AND reject duplicate attachment across leases (P0-2).
        if actual_parent_pid != lease_snapshot.owner_pid
            || vm_ident.creation_filetime < lease_snapshot.owner_creation_filetime
        {
            return Err(LabError::SafetyBlocked(format!(
                "ownership provenance check failed attaching PID {vm_pid} to lease {lease_id}: parent_pid={actual_parent_pid} != lease owner_pid={} (or child predates owner)",
                lease_snapshot.owner_pid
            )));
        }
        if let Some(dup) = state.vm_leases.values().find(|other| {
            other.lease_id != lease_id
                && (other.vm_pid == Some(vm_ident.pid)
                    || (other.vm_pid == Some(vm_ident.pid)
                        && other.vm_creation_filetime == Some(vm_ident.creation_filetime)))
        }) {
            return Err(LabError::SafetyBlocked(format!(
                "PID {} is already attached to another lease {} (refusing duplicate ownership)",
                vm_ident.pid, dup.lease_id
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

        // Synchronized final revalidation of ALL mutable gates under coordinator lock BEFORE resume (P1-4 / R3-P1-03).
        #[cfg(test)]
        let syn_probe = test_hooks.as_ref().and_then(|h| h.synthetic_probe.as_ref());
        self.validate_policy_gates_locked(
            &mut state,
            lease_snapshot.mode,
            lease_snapshot.uses_host_gpu,
            lease_snapshot.uses_snapshots,
            #[cfg(test)]
            syn_probe,
        )?;
        Self::check_symmetric_lease_compatibility(
            &state,
            &lease_snapshot.instance_id,
            lease_snapshot.mode,
            lease_snapshot.uses_host_gpu,
            hw_reservation_token,
            1,
            Some(lease_id),
        )?;

        // Revalidate candidate exact identity + live untracked Aether VMs (by exact PID+FILETIME+image)
        // AND third-party emulators under `coordinator.lock` immediately before resume (R4-P1-01).
        #[cfg(test)]
        let (untracked_aether, running_third_party) = match syn_probe {
            Some(p) => {
                let tracked_pids: Vec<u32> =
                    state.vm_leases.values().filter_map(|l| l.vm_pid).collect();
                let u: Vec<String> = p
                    .running_aether_vms
                    .iter()
                    .filter(|proc_| proc_.pid != vm_ident.pid && !tracked_pids.contains(&proc_.pid))
                    .map(|proc_| format!("{}(PID {})", proc_.name, proc_.pid))
                    .collect();
                (u, p.third_party_emulators.clone())
            }
            None => {
                let recheck = query_exact_process_identity(vm_ident.pid)?;
                if recheck.creation_filetime != vm_ident.creation_filetime
                    || !recheck
                        .image_path
                        .eq_ignore_ascii_case(&vm_ident.image_path)
                {
                    return Err(LabError::SafetyBlocked(format!(
                        "candidate VM PID {} identity changed before commit",
                        vm_ident.pid
                    )));
                }
                let (ra, tp) = detect_running_emulator_vms_strict()?;
                (
                    find_untracked_aether_vms_exact(&state, &ra, Some(&vm_ident)),
                    tp,
                )
            }
        };
        #[cfg(not(test))]
        let (untracked_aether, running_third_party) = {
            let recheck = query_exact_process_identity(vm_ident.pid)?;
            if recheck.creation_filetime != vm_ident.creation_filetime
                || !recheck
                    .image_path
                    .eq_ignore_ascii_case(&vm_ident.image_path)
            {
                return Err(LabError::SafetyBlocked(format!(
                    "candidate VM PID {} identity changed before commit",
                    vm_ident.pid
                )));
            }
            let (ra, tp) = detect_running_emulator_vms_strict()?;
            (
                find_untracked_aether_vms_exact(&state, &ra, Some(&vm_ident)),
                tp,
            )
        };
        if !untracked_aether.is_empty() {
            return Err(LabError::ReservationConflict(format!(
                "untracked live emulator VM process(es) appeared before commit ({}); refusing resume",
                untracked_aether.join(", ")
            )));
        }
        if lease_snapshot.uses_host_gpu
            && lease_snapshot.mode.is_qa_mode()
            && !running_third_party.is_empty()
        {
            return Err(LabError::ReservationConflict(format!(
                "third-party emulator(s) started before commit ({} active); refusing resume",
                running_third_party.len()
            )));
        }

        // Revalidate GPU lifecycle serialization cooldown under exclusive coordinator.lock immediately
        // before hardware VM commit/resume so two concurrent Pending leases cannot both commit within
        // the serialization window (R7-P0-01).
        if lease_snapshot.uses_host_gpu {
            Self::check_gpu_lifecycle_cooldown_locked(&state)?;
        }

        let now_commit = Utc::now().to_rfc3339();
        let lease = state.vm_leases.get_mut(&lease_id).unwrap();
        lease.vm_pid = Some(vm_ident.pid);
        lease.vm_creation_filetime = Some(vm_ident.creation_filetime);
        lease.vm_image_path = Some(vm_ident.image_path);
        lease.phase = VmLeasePhase::Committed;
        lease.heartbeat_utc = now_commit.clone();
        let out = lease.clone();
        if out.uses_host_gpu {
            state.last_gpu_lifecycle_utc = Some(now_commit);
        }
        self.save_state_locked(&mut state)?;

        if resume_now {
            #[cfg(test)]
            let resume_res = match test_hooks.as_ref().and_then(|h| h.resume_result.as_ref()) {
                Some(Ok(())) => Ok(()),
                Some(Err(msg)) => Err(LabError::InvalidState(msg.clone())),
                None => resume_suspended_process(vm_pid),
            };
            #[cfg(not(test))]
            let resume_res = resume_suspended_process(vm_pid);

            if let Err(e) = resume_res {
                if let Some(l) = state.vm_leases.get_mut(&lease_id) {
                    l.phase = VmLeasePhase::CleanupRequired;
                }
                if let Err(persist_err) = self.save_state_locked(&mut state) {
                    return Err(LabError::SafetyBlocked(format!(
                        "failed resuming suspended VM PID {vm_pid} ({e}) AND failed persisting CleanupRequired state ({persist_err})"
                    )));
                }
                return Err(LabError::SafetyBlocked(format!(
                    "failed resuming suspended VM PID {vm_pid} under coordinator lock (marked CleanupRequired): {e}"
                )));
            }
        }

        self.append_session_event(
            "commit_vm_lease",
            serde_json::json!({
                "lease_id": lease_id,
                "vm_pid": out.vm_pid,
                "vm_creation_filetime": out.vm_creation_filetime,
                "vm_image_path": out.vm_image_path,
                "resumed_under_lock": resume_now,
            }),
        );
        Ok(out)
    }

    pub fn commit_and_attach_vm_pid(
        &self,
        lease_id: Uuid,
        owner_token: Uuid,
        vm_pid: u32,
    ) -> Result<VmLease> {
        self.commit_attach_and_resume_vm_pid(lease_id, owner_token, vm_pid, None, false)
    }

    /// Release a VM lease ONLY if unattached (`Pending`) or attached VM is `ConfirmedDead` (P1-14).
    /// Refuses ordinary release of `CleanupRequired` leases (forcing explicit `cleanup_owned_lease`).
    pub fn release_vm_lease(&self, lease_id: Uuid, owner_token: Uuid) -> Result<bool> {
        let token_hash = sha256_bytes_hex(owner_token.as_bytes());
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        self.flush_pending_unresolved_device_loss_locked(&mut state)?;
        let Some(existing) = state.vm_leases.get(&lease_id).cloned() else {
            return Ok(false);
        };
        if existing.owner_token_sha256 != token_hash {
            return Err(LabError::SafetyBlocked(format!(
                "owner token mismatch releasing lease {lease_id}"
            )));
        }
        if existing.phase == VmLeasePhase::CleanupRequired
            && state.driver_health_hold.runtime_device_loss_active
        {
            return Err(LabError::SafetyBlocked(format!(
                "refusing ordinary release of CleanupRequired lease {lease_id} while runtime GPU device-loss hold is active (operator inspection / cleanup_owned_lease required)"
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
        if existing.uses_host_gpu && existing.phase != VmLeasePhase::Pending {
            state.last_gpu_lifecycle_utc = Some(Utc::now().to_rfc3339());
        }
        self.save_state_locked(&mut state)?;
        self.append_session_event("release_vm", serde_json::json!({ "lease_id": lease_id }));
        Ok(true)
    }

    /// Fail-closed handler invoked by `VmLeaseGuard::drop` when an unresolved GPU device-loss
    /// incident could not be recorded earlier (`R8-P0-01` / `R9-P0-01`). NEVER performs ordinary lease
    /// release: attempts to mark the lease `CleanupRequired` AND arm `runtime_device_loss_active = true`;
    /// if coordinator state remains inaccessible/corrupted, explicitly writes durable `EMERGENCY_STOP`
    /// sentinels (including `EMERGENCY_STOP.incident` secondary fallback) without discarding write
    /// errors AND latches `PendingUnresolvedDeviceLoss` in-process so complete storage unavailability
    /// followed by recovery ALWAYS flushes `CleanupRequired` + `runtime_device_loss_active` +
    /// `emergency_stop` BEFORE dead-owner reconciliation can run.
    fn retain_unresolved_device_loss_on_drop(
        &self,
        lease_id: Uuid,
        owner_token: Uuid,
        instance_id: &str,
        vm_pid: u32,
        mode: GraphicsPolicyMode,
        reason: &str,
    ) {
        let token_hash = sha256_bytes_hex(owner_token.as_bytes());
        let persist_attempt = (|| -> Result<()> {
            fs::create_dir_all(&self.root_dir)?;
            let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
            let mut state = self.load_state_locked()?;
            let now = Utc::now().to_rfc3339();
            Self::apply_unresolved_device_loss_to_state(
                &mut state,
                lease_id,
                &token_hash,
                instance_id,
                vm_pid,
                mode,
                reason,
                false,
                None,
                &now,
            );
            self.save_state_locked(&mut state)?;
            self.append_session_event(
                "unresolved_gpu_device_loss_retained",
                serde_json::json!({
                    "lease_id": lease_id,
                    "instance_id": instance_id,
                    "vm_pid": vm_pid,
                    "reason": reason,
                }),
            );
            Ok(())
        })();

        if let Err(e) = persist_attempt {
            let now = Utc::now().to_rfc3339();
            let body = format!(
                "reason=unresolved GPU device-loss retention failed ({e}): {reason}\ntriggered_by=aetherdroid-lab-drop-failsafe\nlease_id={lease_id}\ninstance_id={instance_id}\nutc={now}\n"
            );
            let (written_sentinels, sentinel_errors) = self.write_emergency_stop_sentinels(&body);
            let wrote_any_sentinel = !written_sentinels.is_empty();
            if !wrote_any_sentinel {
                eprintln!(
                    "[AETHER-LAB CRITICAL] unresolved GPU device-loss retention AND all EMERGENCY_STOP sentinel writes failed (lease={lease_id}, instance={instance_id}, persist_err={e}, sentinel_errs={}); armed in-process fail-closed recovery latch",
                    sentinel_errors.join("; ")
                );
            }
            self.record_pending_unresolved_device_loss(PendingUnresolvedDeviceLoss {
                lease_id,
                owner_token_sha256: token_hash,
                instance_id: instance_id.to_string(),
                vm_pid,
                mode,
                reason: reason.to_string(),
                persist_error: e.to_string(),
                wrote_any_sentinel,
                sentinel_errors,
                recorded_utc: now,
            });
        }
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
        self.flush_pending_unresolved_device_loss_locked(&mut state)?;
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
        if lease.uses_host_gpu && lease.phase != VmLeasePhase::Pending {
            state.last_gpu_lifecycle_utc = Some(Utc::now().to_rfc3339());
        }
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

    /// Operator-only resolution for a `CleanupRequired` lease whose owner AND attached VM
    /// processes are both `ConfirmedDead` (so the original `owner_token` is lost).
    /// Preserves `driver_health_hold` and `runtime_device_loss_active` untouched.
    pub fn resolve_dead_cleanup_required_lease(
        &self,
        lease_id: Uuid,
        by: &str,
        reason: &str,
    ) -> Result<bool> {
        if by.trim().is_empty() || reason.trim().is_empty() {
            return Err(LabError::SafetyBlocked(
                "resolve-dead-lease requires non-empty --by and --reason".into(),
            ));
        }
        fs::create_dir_all(&self.root_dir)?;
        let _lock = ExclusiveFileLock::acquire(&self.lock_path(), LOCK_TIMEOUT)?;
        let mut state = self.load_state_locked()?;
        self.flush_pending_unresolved_device_loss_locked(&mut state)?;
        let Some(lease) = state.vm_leases.get(&lease_id).cloned() else {
            return Ok(false);
        };
        if lease.phase != VmLeasePhase::CleanupRequired {
            return Err(LabError::SafetyBlocked(format!(
                "lease {lease_id} is in phase {:?}, not CleanupRequired",
                lease.phase
            )));
        }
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
        if owner_state != ProcessLiveness::ConfirmedDead
            || vm_state != ProcessLiveness::ConfirmedDead
        {
            return Err(LabError::SafetyBlocked(
                "refusing to resolve CleanupRequired lease while owner or VM process is still alive or identity uncertain".into(),
            ));
        }
        state.vm_leases.remove(&lease_id);
        if lease.uses_host_gpu {
            state.last_gpu_lifecycle_utc = Some(Utc::now().to_rfc3339());
        }
        self.save_state_locked(&mut state)?;
        self.append_session_event(
            "resolve_dead_cleanup_required_lease",
            serde_json::json!({
                "lease_id": lease_id,
                "owner_pid": lease.owner_pid,
                "vm_pid": lease.vm_pid,
                "by": by.trim(),
                "reason": reason.trim(),
            }),
        );
        Ok(true)
    }
}

/// Match live Aether VMs against recorded leases strictly by exact `(pid, creation_filetime, image_path)`
/// so a stale retained lease can NEVER mask a recycled PID running an unrelated VM (R4-P0-01 / R4-P1-01).
fn find_untracked_aether_vms_exact(
    state: &CoordinatorState,
    running: &[crate::win_probe::WinProcessIdentity],
    exclude_candidate: Option<&crate::win_probe::WinProcessIdentity>,
) -> Vec<String> {
    running
        .iter()
        .filter(|proc_| {
            if let Some(cand) = exclude_candidate {
                if proc_.pid == cand.pid
                    && proc_.creation_filetime == cand.creation_filetime
                    && proc_.image_path.eq_ignore_ascii_case(&cand.image_path)
                {
                    return false;
                }
            }
            let matched_lease = state.vm_leases.values().any(|l| {
                l.vm_pid == Some(proc_.pid)
                    && l.vm_creation_filetime == Some(proc_.creation_filetime)
                    && l.vm_image_path
                        .as_deref()
                        .is_some_and(|p| p.eq_ignore_ascii_case(&proc_.image_path))
            });
            !matched_lease
        })
        .map(|p| format!("{}(PID {})", p.executable_name, p.pid))
        .collect()
}

/// Resolve and verify full `(pid, creation_filetime, image_path)` owner identity, comparing against
/// any pre-verified CLI parent identity to eliminate PID-reuse gaps between verification and persist (R4-P2-03).
fn resolve_and_verify_owner_identity(
    owner_pid_override: Option<u32>,
    expected_identity: Option<&crate::win_probe::WinProcessIdentity>,
) -> Result<crate::win_probe::WinProcessIdentity> {
    let owner_pid = expected_identity
        .map(|i| i.pid)
        .or(owner_pid_override)
        .unwrap_or_else(std::process::id);
    let live = query_exact_process_identity(owner_pid)?;
    if let Some(exp) = expected_identity {
        if live.creation_filetime != exp.creation_filetime
            || !live.image_path.eq_ignore_ascii_case(&exp.image_path)
        {
            return Err(LabError::SafetyBlocked(format!(
                "owner process PID {owner_pid} identity changed before lease persistence (possible PID reuse)"
            )));
        }
    }
    Ok(live)
}

/// Validate that an existing intermediate directory is NOT a symlink or Windows reparse point (R3-P1-01).
fn ensure_not_reparse_if_exists(dir: &Path) -> Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            #[cfg(windows)]
            let is_reparse = {
                use std::os::windows::fs::MetadataExt;
                (meta.file_attributes() & 0x0400) != 0
            };
            #[cfg(not(windows))]
            let is_reparse = false;
            if !meta.is_dir() || meta.file_type().is_symlink() || is_reparse {
                return Err(LabError::LockFailed(format!(
                    "sentinel directory {} is a symlink/reparse point or non-directory (failing closed)",
                    dir.display()
                )));
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(LabError::LockFailed(format!(
            "cannot inspect sentinel directory {} (failing closed): {e}",
            dir.display()
        ))),
    }
}

#[cfg(test)]
#[derive(Debug, Clone)]
struct CommitTestHooks {
    vm_ident: crate::win_probe::WinProcessIdentity,
    actual_parent_pid: u32,
    synthetic_probe: Option<SyntheticHostProbe>,
    resume_result: Option<std::result::Result<(), String>>,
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
    use crate::win_probe::WinProcessIdentity;
    use tempfile::TempDir;

    fn make_fake_runtime(dir: &Path) {
        let vk = dir.join("lib64").join("vulkan");
        fs::create_dir_all(&vk).unwrap();
        fs::write(vk.join("lvp_icd.json"), "{}").unwrap();
        fs::write(vk.join("libvulkan_lvp.dll"), "fake").unwrap();
    }

    fn base_req(rt: &Path, mode: GraphicsPolicyMode, probe: SyntheticHostProbe) -> VmLeaseRequest {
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
            owner_identity_override: None,
            hw_reservation_token: None,
            synthetic_probe: Some(probe),
            vulkan_loader_version_override: Some("1.4.363.0".into()),
        }
    }

    #[test]
    fn symmetric_gpu_exclusion_covers_all_four_modes_both_orders() {
        let tmp = TempDir::new().unwrap();
        let rt = tmp.path().join("rt");
        make_fake_runtime(&rt);
        let coord = LabCoordinator::open_isolated(tmp.path().join("coord"));
        let hw_probe = SyntheticHostProbe {
            hw_vulkan_env_approved: true,
            ..Default::default()
        };

        // Enable multi-instance approval window so we can test all 4 mode pairs symmetrically!
        coord
            .grant_hw_approval_window(
                GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest,
                4,
                30,
                "user",
                "matrix test",
                false,
            )
            .unwrap();

        let incompatible_pairs = [
            (
                GraphicsPolicyMode::SafeSoftwareQa,
                GraphicsPolicyMode::NormalConsumerGaming,
            ),
            (
                GraphicsPolicyMode::SafeSoftwareQa,
                GraphicsPolicyMode::SingleInstanceHardwareTest,
            ),
            (
                GraphicsPolicyMode::SafeSoftwareQa,
                GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest,
            ),
            (
                GraphicsPolicyMode::SingleInstanceHardwareTest,
                GraphicsPolicyMode::SingleInstanceHardwareTest,
            ),
            (
                GraphicsPolicyMode::SingleInstanceHardwareTest,
                GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest,
            ),
            (
                GraphicsPolicyMode::SingleInstanceHardwareTest,
                GraphicsPolicyMode::NormalConsumerGaming,
            ),
            (
                GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest,
                GraphicsPolicyMode::NormalConsumerGaming,
            ),
        ];

        for (a, b) in incompatible_pairs {
            // Order A -> B
            let g1 = coord
                .preflight_and_acquire_vm(&base_req(&rt, a, hw_probe.clone()))
                .unwrap();
            let err = coord
                .preflight_and_acquire_vm(&base_req(&rt, b, hw_probe.clone()))
                .err()
                .unwrap_or_else(|| panic!("expected {a:?} to block {b:?}"));
            assert!(matches!(err, LabError::ReservationConflict(_)));
            g1.release().unwrap();

            // Reverse order B -> A
            let g2 = coord
                .preflight_and_acquire_vm(&base_req(&rt, b, hw_probe.clone()))
                .unwrap();
            let err2 = coord
                .preflight_and_acquire_vm(&base_req(&rt, a, hw_probe.clone()))
                .err()
                .unwrap_or_else(|| panic!("expected {b:?} to block {a:?}"));
            assert!(matches!(err2, LabError::ReservationConflict(_)));
            g2.release().unwrap();
        }

        // Verify ALL permitted pairs in the 4x4 matrix explicitly (R3-P2-02):
        // - ApprovedMultiInstanceHardwareTest + ApprovedMultiInstanceHardwareTest (under max_vms=4)
        let m1 = coord
            .preflight_and_acquire_vm(&base_req(
                &rt,
                GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest,
                hw_probe.clone(),
            ))
            .unwrap();
        let mut req_m2 = base_req(
            &rt,
            GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest,
            hw_probe.clone(),
        );
        req_m2.instance_id = "inst-2".into();
        let m2 = coord.preflight_and_acquire_vm(&req_m2).unwrap();
        m2.release().unwrap();
        m1.release().unwrap();

        // - NormalConsumerGaming + NormalConsumerGaming enforces `max_concurrent_hw_vms_default` (default 1 -> blocks 2nd; cap=2 -> permits 2nd)
        let c1 = coord
            .preflight_and_acquire_vm(&base_req(
                &rt,
                GraphicsPolicyMode::NormalConsumerGaming,
                hw_probe.clone(),
            ))
            .unwrap();
        let mut req_c2 = base_req(
            &rt,
            GraphicsPolicyMode::NormalConsumerGaming,
            hw_probe.clone(),
        );
        req_c2.instance_id = "inst-2".into();
        assert!(matches!(
            coord.preflight_and_acquire_vm(&req_c2).err().unwrap(),
            LabError::ReservationConflict(_)
        ));
        c1.release().unwrap();

        // Raise caps to 2 in isolated test state and confirm BOTH NormalConsumerGaming+NormalConsumerGaming
        // AND SafeSoftwareQa+SafeSoftwareQa are permitted when capacity allows!
        {
            let _lock = ExclusiveFileLock::acquire(&coord.lock_path(), LOCK_TIMEOUT).unwrap();
            let mut st = coord.load_state_locked().unwrap();
            st.max_concurrent_hw_vms_default = 2;
            st.max_concurrent_software_vms = 2;
            coord.save_state_locked(&mut st).unwrap();
        }
        let c1_ok = coord
            .preflight_and_acquire_vm(&base_req(
                &rt,
                GraphicsPolicyMode::NormalConsumerGaming,
                hw_probe.clone(),
            ))
            .unwrap();
        let c2_ok = coord.preflight_and_acquire_vm(&req_c2).unwrap();
        c2_ok.release().unwrap();
        c1_ok.release().unwrap();

        let sw1 = coord
            .preflight_and_acquire_vm(&base_req(
                &rt,
                GraphicsPolicyMode::SafeSoftwareQa,
                hw_probe.clone(),
            ))
            .unwrap();
        let mut req_sw2 = base_req(&rt, GraphicsPolicyMode::SafeSoftwareQa, hw_probe);
        req_sw2.instance_id = "inst-2".into();
        let sw2 = coord.preflight_and_acquire_vm(&req_sw2).unwrap();
        sw2.release().unwrap();
        sw1.release().unwrap();
    }

    #[test]
    fn cpu_and_pending_ram_budgets_enforce_host_headroom() {
        let tmp = TempDir::new().unwrap();
        let rt = tmp.path().join("rt");
        make_fake_runtime(&rt);
        let coord = LabCoordinator::open_isolated(tmp.path().join("coord"));

        // High CPU blocks QA
        let hot_cpu = SyntheticHostProbe {
            host_cpu_pct: 85.0,
            ..Default::default()
        };
        assert!(matches!(
            coord
                .preflight_and_acquire_vm(&base_req(
                    &rt,
                    GraphicsPolicyMode::SafeSoftwareQa,
                    hot_cpu
                ))
                .err()
                .unwrap(),
            LabError::SafetyBlocked(_)
        ));

        // Tight RAM + pending uncommitted RAM accumulation blocks second launch (P2-20)
        coord
            .grant_hw_approval_window(
                GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest,
                4,
                30,
                "user",
                "ram budget test",
                false,
            )
            .unwrap();
        let tight_ram = SyntheticHostProbe {
            host_available_ram_mb: 9000, // QA floor = 6144 -> 2856 MB headroom
            hw_vulkan_env_approved: true,
            ..Default::default()
        };
        let first = coord
            .preflight_and_acquire_vm(&base_req(
                &rt,
                GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest,
                tight_ram.clone(),
            ))
            .unwrap();
        // Second 2048 MB launch sees 9000 - 2048 (pending) - 2048 (req) = 4904 < 6144 -> blocked!
        assert!(matches!(
            coord
                .preflight_and_acquire_vm(&base_req(
                    &rt,
                    GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest,
                    tight_ram
                ))
                .err()
                .unwrap(),
            LabError::SafetyBlocked(_)
        ));
        first.release().unwrap();
    }

    #[test]
    fn short_driver_scan_cannot_clear_or_refresh_authoritative_24h_hold() {
        let mut state = CoordinatorState::default();
        let ev = DriverEventRecord {
            log_name: "System".into(),
            provider: "Kernel-Power".into(),
            event_id: 41,
            level: "Critical".into(),
            time_created_utc: "2026-12-28T09:06:39Z".into(),
            summary: "Unexpected reboot".into(),
        };
        assert!(LabCoordinator::apply_driver_events_to_state(
            &mut state,
            &[ev],
            24,
            true
        ));
        let original_scan = state.driver_health_hold.last_scan_utc.clone();
        assert!(state.driver_health_hold.active);
        assert_eq!(state.driver_health_hold.events_detected, 1);

        // A 1-hour empty diagnostic scan MUST NOT clear the hold, clear event count, or refresh last_scan_utc (P1-10)
        assert!(!LabCoordinator::apply_driver_events_to_state(
            &mut state,
            &[],
            1,
            true
        ));
        assert!(state.driver_health_hold.active);
        assert_eq!(state.driver_health_hold.events_detected, 1);
        assert_eq!(state.driver_health_hold.last_scan_utc, original_scan);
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
            ..Default::default()
        };
        assert!(hold.blocks_hw_qa_now().is_none());

        hold.latest_event_utc = Some("2026-12-28T10:15:00Z".into());
        assert!(hold.blocks_hw_qa_now().is_some());

        hold.acknowledged_event_utc = hold.latest_event_utc.clone();
        hold.acknowledged_until_utc = Some((Utc::now() - ChronoDuration::minutes(1)).to_rfc3339());
        assert!(hold.blocks_hw_qa_now().is_some());
    }

    #[test]
    fn hardware_reservation_tokens_prevent_clobbering_and_authenticate_gpu_reuse() {
        let tmp = TempDir::new().unwrap();
        let rt = tmp.path().join("rt");
        make_fake_runtime(&rt);
        let coord = LabCoordinator::open_isolated(tmp.path().join("coord"));
        let hw_probe = SyntheticHostProbe {
            hw_vulkan_env_approved: true,
            ..Default::default()
        };
        coord
            .grant_hw_approval_window(
                GraphicsPolicyMode::SingleInstanceHardwareTest,
                1,
                30,
                "user",
                "primary gpu reservation matrix",
                true,
            )
            .unwrap();

        // Non-GPU named resource reservation & token ownership
        let (_rec, tok1) = coord
            .reserve_hardware("s22-ultra", "agent-1", "script A", 15, None)
            .unwrap();
        let err = coord
            .reserve_hardware("s22-ultra", "agent-1", "script B", 15, None)
            .unwrap_err();
        assert!(matches!(err, LabError::ReservationConflict(_)));
        let bad = coord
            .release_hardware("s22-ultra", Uuid::new_v4())
            .unwrap_err();
        assert!(matches!(bad, LabError::ReservationConflict(_)));
        assert!(coord.release_hardware("s22-ultra", tok1).unwrap());

        // Primary GPU reservation (`primary-rx9070xt`): reciprocal exclusion + token auth (R3-P1-07 / R3-P2-02)
        let (_gpu_rec, gpu_tok) = coord
            .reserve_hardware_inner(
                PRIMARY_GPU_RESOURCE,
                "agent-1",
                "competitor bench",
                15,
                None,
                None,
                Some(&hw_probe),
            )
            .unwrap();
        // Native WHPX execution gate MUST also reject active primary GPU reservation (R4-P1-05)
        assert!(matches!(
            coord.check_emergency_stop_and_whpx_gate(),
            Err(LabError::ReservationConflict(_))
        ));

        // 1. Readiness verification MUST reject NormalConsumerGaming & SafeSoftwareQa (R3-P1-07)
        assert!(matches!(
            coord.verify_hardware_reservation_and_hw_ready_inner(
                PRIMARY_GPU_RESOURCE,
                gpu_tok,
                GraphicsPolicyMode::NormalConsumerGaming,
                Some(&hw_probe),
            ),
            Err(LabError::SafetyBlocked(_))
        ));
        assert!(matches!(
            coord.verify_hardware_reservation_and_hw_ready_inner(
                PRIMARY_GPU_RESOURCE,
                gpu_tok,
                GraphicsPolicyMode::SafeSoftwareQa,
                Some(&hw_probe),
            ),
            Err(LabError::SafetyBlocked(_))
        ));
        // Valid HW QA mode passes
        assert!(coord
            .verify_hardware_reservation_and_hw_ready_inner(
                PRIMARY_GPU_RESOURCE,
                gpu_tok,
                GraphicsPolicyMode::SingleInstanceHardwareTest,
                Some(&hw_probe),
            )
            .is_ok());

        // 2. Unauthenticated HW VM, wrong-token HW VM, unauthenticated SW VM, and unauthenticated snapshot ALL blocked!
        assert!(matches!(
            coord
                .preflight_and_acquire_vm(&base_req(
                    &rt,
                    GraphicsPolicyMode::SingleInstanceHardwareTest,
                    hw_probe.clone()
                ))
                .err()
                .unwrap(),
            LabError::ReservationConflict(_)
        ));
        let mut wrong_tok_req = base_req(
            &rt,
            GraphicsPolicyMode::SingleInstanceHardwareTest,
            hw_probe.clone(),
        );
        wrong_tok_req.hw_reservation_token = Some(Uuid::new_v4());
        assert!(matches!(
            coord
                .preflight_and_acquire_vm(&wrong_tok_req)
                .err()
                .unwrap(),
            LabError::ReservationConflict(_)
        ));
        assert!(matches!(
            coord
                .preflight_and_acquire_vm(&base_req(
                    &rt,
                    GraphicsPolicyMode::SafeSoftwareQa,
                    hw_probe.clone()
                ))
                .err()
                .unwrap(),
            LabError::ReservationConflict(_)
        ));
        let unauth_snap = SnapshotPreflightRequest {
            agent_id: "agent-2".into(),
            instance_id: "inst-1".into(),
            policy_mode: GraphicsPolicyMode::SafeSoftwareQa,
            operation: "create".into(),
            qemu_img_path: None,
            is_quickboot_save: false,
            owning_vm_lease_id: None,
            owning_vm_owner_token: None,
        };
        assert!(matches!(
            coord
                .acquire_snapshot_lease_inner(&unauth_snap, Some(&hw_probe))
                .err()
                .unwrap(),
            LabError::ReservationConflict(_)
        ));

        // 3. Exact matching `hw_reservation_token` authorizes primary GPU VM reuse!
        let mut auth_req = base_req(
            &rt,
            GraphicsPolicyMode::SingleInstanceHardwareTest,
            hw_probe.clone(),
        );
        auth_req.hw_reservation_token = Some(gpu_tok);
        let gpu_vm = coord.preflight_and_acquire_vm(&auth_req).unwrap();
        gpu_vm.release().unwrap();

        assert!(coord
            .release_hardware(PRIMARY_GPU_RESOURCE, gpu_tok)
            .unwrap());
    }

    #[test]
    fn bidirectional_vm_and_snapshot_exclusion_enforces_committed_quickboot_only() {
        let tmp = TempDir::new().unwrap();
        let rt = tmp.path().join("rt");
        make_fake_runtime(&rt);
        let coord = LabCoordinator::open_isolated(tmp.path().join("coord"));
        coord
            .grant_hw_approval_window(
                GraphicsPolicyMode::SingleInstanceHardwareTest,
                1,
                30,
                "user",
                "snap exclusion test",
                true,
            )
            .unwrap();
        let probe = SyntheticHostProbe::default();

        // 1. Acquire Pending VM with quickboot_enabled=true
        let mut req = base_req(&rt, GraphicsPolicyMode::SafeSoftwareQa, probe.clone());
        req.quickboot_enabled = true;
        req.uses_snapshots = true;
        let vm = coord.preflight_and_acquire_vm(&req).unwrap();

        let disk_snap = SnapshotPreflightRequest {
            agent_id: "agent-1".into(),
            instance_id: "inst-1".into(),
            policy_mode: GraphicsPolicyMode::SafeSoftwareQa,
            operation: "create".into(),
            qemu_img_path: None,
            is_quickboot_save: false,
            owning_vm_lease_id: None,
            owning_vm_owner_token: None,
        };
        // Non-Quickboot disk snapshot blocked by active VM
        assert!(matches!(
            coord
                .acquire_snapshot_lease_inner(&disk_snap, Some(&probe))
                .err()
                .unwrap(),
            LabError::ReservationConflict(_)
        ));
        // Unauthenticated Quickboot shutdown save (missing token) blocked
        let unauth_qb = SnapshotPreflightRequest {
            agent_id: "agent-1".into(),
            instance_id: "inst-1".into(),
            policy_mode: GraphicsPolicyMode::SafeSoftwareQa,
            operation: "quickboot_shutdown_save".into(),
            qemu_img_path: None,
            is_quickboot_save: true,
            owning_vm_lease_id: None,
            owning_vm_owner_token: None,
        };
        assert!(matches!(
            coord
                .acquire_snapshot_lease_inner(&unauth_qb, Some(&probe))
                .err()
                .unwrap(),
            LabError::SafetyBlocked(_)
        ));
        // Quickboot shutdown save against a PENDING lease MUST BE REJECTED (R3-P1-06)!
        let qb_snap = SnapshotPreflightRequest {
            agent_id: "agent-1".into(),
            instance_id: "inst-1".into(),
            policy_mode: GraphicsPolicyMode::SafeSoftwareQa,
            operation: "quickboot_shutdown_save".into(),
            qemu_img_path: None,
            is_quickboot_save: true,
            owning_vm_lease_id: Some(vm.lease.lease_id),
            owning_vm_owner_token: Some(vm.owner_token),
        };
        assert!(matches!(
            coord
                .acquire_snapshot_lease_inner(&qb_snap, Some(&probe))
                .err()
                .unwrap(),
            LabError::SafetyBlocked(_)
        ));
        // Pre-launch flatten IS permitted on Pending lease with matching token!
        let flatten_snap = SnapshotPreflightRequest {
            agent_id: "agent-1".into(),
            instance_id: "inst-1".into(),
            policy_mode: GraphicsPolicyMode::SafeSoftwareQa,
            operation: "quickboot_flatten_qcow2".into(),
            qemu_img_path: None,
            is_quickboot_save: false,
            owning_vm_lease_id: Some(vm.lease.lease_id),
            owning_vm_owner_token: Some(vm.owner_token),
        };
        let fl_guard = coord
            .acquire_snapshot_lease_inner(&flatten_snap, Some(&probe))
            .unwrap();
        fl_guard.release().unwrap();

        // Commit the VM lease via synthetic hooks -> NOW Committed Quickboot shutdown save succeeds!
        let vm_pid = 42424u32;
        let vm_ft = vm.lease.owner_creation_filetime.saturating_add(10);
        let committed = coord
            .commit_attach_and_resume_vm_pid_inner(
                vm.lease.lease_id,
                vm.owner_token,
                vm_pid,
                None,
                true,
                Some(CommitTestHooks {
                    vm_ident: WinProcessIdentity {
                        pid: vm_pid,
                        creation_filetime: vm_ft,
                        image_path: r"C:\test\aether-vm-x86_64.exe".into(),
                        executable_name: "aether-vm-x86_64.exe".into(),
                    },
                    actual_parent_pid: vm.lease.owner_pid,
                    synthetic_probe: Some(probe.clone()),
                    resume_result: Some(Ok(())),
                }),
            )
            .unwrap();
        assert_eq!(committed.phase, VmLeasePhase::Committed);

        // Wrong token / wrong instance / wrong policy MUST fail
        let mut bad_tok = qb_snap.clone();
        bad_tok.owning_vm_owner_token = Some(Uuid::new_v4());
        assert!(matches!(
            coord
                .acquire_snapshot_lease_inner(&bad_tok, Some(&probe))
                .err()
                .unwrap(),
            LabError::SafetyBlocked(_)
        ));
        let mut bad_inst = qb_snap.clone();
        bad_inst.instance_id = "other-inst".into();
        assert!(matches!(
            coord
                .acquire_snapshot_lease_inner(&bad_inst, Some(&probe))
                .err()
                .unwrap(),
            LabError::SafetyBlocked(_)
        ));
        let mut bad_pol = qb_snap.clone();
        bad_pol.policy_mode = GraphicsPolicyMode::SingleInstanceHardwareTest;
        assert!(matches!(
            coord
                .acquire_snapshot_lease_inner(&bad_pol, Some(&probe))
                .err()
                .unwrap(),
            LabError::SafetyBlocked(_)
        ));
        // Pre-launch flatten is REJECTED once Committed!
        assert!(matches!(
            coord
                .acquire_snapshot_lease_inner(&flatten_snap, Some(&probe))
                .err()
                .unwrap(),
            LabError::SafetyBlocked(_)
        ));

        // Exact matching Committed lease succeeds!
        let qb_guard = coord
            .acquire_snapshot_lease_inner(&qb_snap, Some(&probe))
            .unwrap();
        qb_guard.release().unwrap();

        // Also verify adoption check + atomic conditional emergency stop on Committed lease (R3-P0-01 / R3-P2-01)
        let adopted = coord
            .verify_committed_vm_lease_inner(
                vm.lease.lease_id,
                "inst-1",
                vm_pid,
                GraphicsPolicyMode::SafeSoftwareQa,
                vm.lease.owner_pid,
                Some(true),
            )
            .unwrap();
        assert_eq!(adopted.vm_pid, vm_pid);
        // Dead / mismatched PID adoption MUST fail
        assert!(coord
            .verify_committed_vm_lease_inner(
                vm.lease.lease_id,
                "inst-1",
                vm_pid,
                GraphicsPolicyMode::SafeSoftwareQa,
                vm.lease.owner_pid,
                Some(false),
            )
            .is_err());
        assert!(coord
            .verify_committed_vm_lease_inner(
                vm.lease.lease_id,
                "inst-1",
                99999,
                GraphicsPolicyMode::SafeSoftwareQa,
                vm.lease.owner_pid,
                Some(true),
            )
            .is_err());

        // Atomic conditional EStop with wrong PID is a no-op; with exact Committed PID arms EStop
        assert!(coord
            .trigger_emergency_stop_if_committed_lease(
                vm.lease.lease_id,
                99999,
                vm_ft,
                "stale",
                "test"
            )
            .unwrap()
            .is_none());
        assert!(coord
            .trigger_emergency_stop_if_committed_lease(
                vm.lease.lease_id,
                vm_pid,
                vm_ft,
                "real violation",
                "test"
            )
            .unwrap()
            .is_some());
        coord.clear_emergency_stop("test").unwrap();

        // Clean up committed synthetic lease (non-existent PID 42424 is ConfirmedDead)
        vm.release().unwrap();

        // Stale watchdog after lease release is a no-op (R3-P2-01)!
        assert!(coord
            .trigger_emergency_stop_if_committed_lease(
                committed.lease_id,
                vm_pid,
                vm_ft,
                "post-release stale",
                "test"
            )
            .unwrap()
            .is_none());

        // 2. Active disk snapshot blocks incoming VM launch on same instance!
        let snap_guard = coord
            .acquire_snapshot_lease_inner(&disk_snap, Some(&probe))
            .unwrap();
        assert!(matches!(
            coord
                .preflight_and_acquire_vm(&base_req(&rt, GraphicsPolicyMode::SafeSoftwareQa, probe))
                .err()
                .unwrap(),
            LabError::ReservationConflict(_)
        ));
        snap_guard.release().unwrap();
    }

    #[test]
    fn commit_rejects_untracked_aether_vm_and_marks_cleanup_on_resume_failure() {
        let tmp = TempDir::new().unwrap();
        let rt = tmp.path().join("rt");
        make_fake_runtime(&rt);
        let coord = LabCoordinator::open_isolated(tmp.path().join("coord"));
        let probe = SyntheticHostProbe::default();

        // 1. Untracked Aether VM appearing between Pending & Commit MUST block resume (R3-P1-03)
        let vm1 = coord
            .preflight_and_acquire_vm(&base_req(
                &rt,
                GraphicsPolicyMode::SafeSoftwareQa,
                probe.clone(),
            ))
            .unwrap();
        let mut rogue_probe = probe.clone();
        rogue_probe.running_aether_vms.push(ObservedProcess {
            pid: 77777,
            name: "aether-vm-x86_64.exe".into(),
            memory_mb: 512,
            start_time_unix: 1,
        });
        let err = coord
            .commit_attach_and_resume_vm_pid_inner(
                vm1.lease.lease_id,
                vm1.owner_token,
                41001,
                None,
                true,
                Some(CommitTestHooks {
                    vm_ident: WinProcessIdentity {
                        pid: 41001,
                        creation_filetime: vm1.lease.owner_creation_filetime.saturating_add(5),
                        image_path: r"C:\test\aether-vm-x86_64.exe".into(),
                        executable_name: "aether-vm-x86_64.exe".into(),
                    },
                    actual_parent_pid: vm1.lease.owner_pid,
                    synthetic_probe: Some(rogue_probe),
                    resume_result: Some(Ok(())),
                }),
            )
            .unwrap_err();
        assert!(matches!(err, LabError::ReservationConflict(_)));
        vm1.release().unwrap();

        // 2. Simulated ResumeThread failure MUST return Err AND persist CleanupRequired (R3-P1-02)
        let vm2 = coord
            .preflight_and_acquire_vm(&base_req(
                &rt,
                GraphicsPolicyMode::SafeSoftwareQa,
                probe.clone(),
            ))
            .unwrap();
        let err2 = coord
            .commit_attach_and_resume_vm_pid_inner(
                vm2.lease.lease_id,
                vm2.owner_token,
                41002,
                None,
                true,
                Some(CommitTestHooks {
                    vm_ident: WinProcessIdentity {
                        pid: 41002,
                        creation_filetime: vm2.lease.owner_creation_filetime.saturating_add(5),
                        image_path: r"C:\test\aether-vm-x86_64.exe".into(),
                        executable_name: "aether-vm-x86_64.exe".into(),
                    },
                    actual_parent_pid: vm2.lease.owner_pid,
                    synthetic_probe: Some(probe),
                    resume_result: Some(Err("simulated ResumeThread DWORD(-1)".into())),
                }),
            )
            .unwrap_err();
        assert!(matches!(err2, LabError::SafetyBlocked(_)));
        let st = coord.status().unwrap();
        assert_eq!(
            st.state.vm_leases.get(&vm2.lease.lease_id).unwrap().phase,
            VmLeasePhase::CleanupRequired
        );
        vm2.release().unwrap();
    }

    #[test]
    fn local_appdata_sentinel_resolution_failure_fails_closed() {
        let tmp = TempDir::new().unwrap();
        let mut coord = LabCoordinator::open_isolated(tmp.path().join("coord"));
        coord.check_global_sentinels = true;
        coord.fail_local_appdata_probe = true;
        assert!(matches!(
            coord.check_emergency_stop_and_whpx_gate(),
            Err(LabError::LockFailed(_))
        ));
    }

    #[test]
    fn fallback_backends_disabled_in_qa_and_quickboot_requires_snapshot_approval() {
        let tmp = TempDir::new().unwrap();
        let rt = tmp.path().join("rt");
        make_fake_runtime(&rt);
        let coord = LabCoordinator::open_isolated(tmp.path().join("coord"));

        // Actual fallback backend rejection tests (AospSdkCompatibility + QemuWhpx) in QA mode (P1-5)
        for fallback in [
            BackendRuntimeKind::AospSdkCompatibility,
            BackendRuntimeKind::QemuWhpx,
        ] {
            let mut req = base_req(
                &rt,
                GraphicsPolicyMode::SafeSoftwareQa,
                SyntheticHostProbe::default(),
            );
            req.backend = fallback;
            assert!(matches!(
                coord.preflight_and_acquire_vm(&req).err().unwrap(),
                LabError::BinaryVerification(_)
            ));
        }

        let mut qb_req = base_req(
            &rt,
            GraphicsPolicyMode::SafeSoftwareQa,
            SyntheticHostProbe::default(),
        );
        qb_req.quickboot_enabled = true;
        qb_req.uses_snapshots = false;
        assert!(matches!(
            coord.preflight_and_acquire_vm(&qb_req).err().unwrap(),
            LabError::SafetyBlocked(_)
        ));
    }

    #[test]
    fn state_invariants_reject_incomplete_committed_lease_identity() {
        let mut st = CoordinatorState::default();
        let lid = Uuid::new_v4();
        st.vm_leases.insert(
            lid,
            VmLease {
                lease_id: lid,
                owner_token_sha256: "a".repeat(64),
                phase: VmLeasePhase::Committed,
                backend: BackendRuntimeKind::AetherRuntime,
                agent_id: "agent-1".into(),
                workspace_path: "ws".into(),
                instance_id: "inst-1".into(),
                mode: GraphicsPolicyMode::SafeSoftwareQa,
                uses_host_gpu: false,
                uses_snapshots: false,
                quickboot_enabled: false,
                hw_reservation_token_sha256: None,
                vcpus: 2,
                ram_mb: 2048,
                owner_pid: 1234,
                owner_creation_filetime: 99999,
                owner_image_path: "aetherdroidd.exe".into(),
                expected_vm_exe_path: None,
                expected_vm_exe_sha256: None,
                vm_pid: Some(5555),
                vm_creation_filetime: None, // Incomplete -> MUST FAIL (P2-19)!
                vm_image_path: Some("aether-vm-x86_64.exe".into()),
                daemon_sha256: None,
                created_utc: Utc::now().to_rfc3339(),
                heartbeat_utc: Utc::now().to_rfc3339(),
            },
        );
        assert!(st.validate_invariants().is_err());
    }

    #[test]
    fn emergency_stop_blocks_all_launches_and_whpx_gate_fail_closed() {
        let tmp = TempDir::new().unwrap();
        let rt = tmp.path().join("rt");
        make_fake_runtime(&rt);
        let coord = LabCoordinator::open_isolated(tmp.path().join("coord"));

        coord
            .trigger_emergency_stop("desktop freeze triage", "agent-1")
            .unwrap();

        assert!(matches!(
            coord
                .preflight_and_acquire_vm(&base_req(
                    &rt,
                    GraphicsPolicyMode::SafeSoftwareQa,
                    SyntheticHostProbe::default()
                ))
                .err()
                .unwrap(),
            LabError::EmergencyStop(_)
        ));
        assert!(matches!(
            coord.check_emergency_stop_and_whpx_gate().unwrap_err(),
            LabError::EmergencyStop(_)
        ));

        coord.clear_emergency_stop("user").unwrap();
        assert!(coord.check_emergency_stop_and_whpx_gate().is_ok());
        let guard = coord
            .preflight_and_acquire_vm(&base_req(
                &rt,
                GraphicsPolicyMode::SafeSoftwareQa,
                SyntheticHostProbe::default(),
            ))
            .unwrap();
        guard.release().unwrap();
    }

    #[test]
    fn same_handle_termination_refuses_self_pid_and_pid_zero() {
        assert!(terminate_verified_process_handle(0, 123, "aether-vm-x86_64.exe").is_err());
        assert!(
            terminate_verified_process_handle(std::process::id(), 123, "aether-vm-x86_64.exe")
                .is_err()
        );
    }

    #[test]
    fn consumer_hardware_launch_is_blocked_while_active_game_runs_and_whpx_guard_enforces_exclusivity(
    ) {
        let tmp = TempDir::new().unwrap();
        let rt = tmp.path().join("rt");
        make_fake_runtime(&rt);
        let coord = LabCoordinator::open_isolated(tmp.path().join("coord"));

        // P1-3: NormalConsumerGaming cold boot with host GPU MUST be blocked when active games are running
        let mut gaming_probe = SyntheticHostProbe::default();
        gaming_probe.active_games.push(ObservedProcess {
            pid: 9991,
            name: "RobloxPlayerBeta.exe".into(),
            memory_mb: 1024,
            start_time_unix: 100,
        });
        let mut consumer_req =
            base_req(&rt, GraphicsPolicyMode::NormalConsumerGaming, gaming_probe);
        consumer_req.requested_backend = GraphicsBackend::Vulkan;
        consumer_req.quickboot_enabled = false;
        consumer_req.uses_snapshots = false;
        assert!(matches!(
            coord.preflight_and_acquire_vm(&consumer_req).err().unwrap(),
            LabError::SafetyBlocked(_)
        ));

        // P1-4: acquire_whpx_execution_guard blocks when EMERGENCY_STOP is active
        let whpx_guard = coord.acquire_whpx_execution_guard().unwrap();
        drop(whpx_guard);
        coord.trigger_emergency_stop("test-estop", "test").unwrap();
        assert!(matches!(
            coord.acquire_whpx_execution_guard().err().unwrap(),
            LabError::EmergencyStop(_)
        ));
        assert!(matches!(
            coord.check_emergency_stop_only().err().unwrap(),
            LabError::EmergencyStop(_)
        ));
        coord.clear_emergency_stop("test").unwrap();
        assert!(coord.check_emergency_stop_only().is_ok());
    }

    #[test]
    fn gpu_device_loss_detection_arms_driver_hold_and_cooldown_serializes_hw_launches() {
        assert_eq!(
            detect_gpu_device_loss_signature("E gfxstream: VK_ERROR_DEVICE_LOST on queue 0"),
            Some("VK_ERROR_DEVICE_LOST")
        );
        assert_eq!(
            detect_gpu_device_loss_signature("Fatal: vkQueueSubmit failed with -4"),
            Some("vkQueueSubmit_failure")
        );
        assert_eq!(
            detect_gpu_device_loss_signature("DXGI_ERROR_DEVICE_REMOVED during present"),
            Some("DXGI_ERROR_DEVICE_REMOVED")
        );
        assert_eq!(
            detect_gpu_device_loss_signature("Normal boot completed: boot_completed=1"),
            None
        );
        // R7-P2-01 / R8-P2-01 false-positive resistance checks:
        assert_eq!(
            detect_gpu_device_loss_signature("info: nonfatal vulkan extension skipped"),
            None
        );
        assert_eq!(
            detect_gpu_device_loss_signature("nonfatal error initializing Vulkan diagnostics"),
            None
        );
        assert_eq!(
            detect_gpu_device_loss_signature("vkQueueSubmit returned VK_SUCCESS"),
            None
        );
        assert_eq!(
            detect_gpu_device_loss_signature("vkCreateDevice returned success"),
            None
        );
        assert_eq!(
            detect_gpu_device_loss_signature("gfxstream init ok\nusb input device lost"),
            None
        );
        assert_eq!(
            detect_gpu_device_loss_signature("vkCreateDevice: error checking layers enabled"),
            None
        );

        let tmp = TempDir::new().unwrap();
        let rt = tmp.path().join("rt");
        make_fake_runtime(&rt);
        let coord = LabCoordinator::open_isolated(tmp.path().join("coord"));

        // Grant a clean HW approval window and confirm device-loss arms BOTH QA & consumer holds
        // WITHOUT corrupting authoritative Event Log `last_scan_utc` (R7-P0-03 / R7-P1-04).
        coord
            .grant_hw_approval_window(
                GraphicsPolicyMode::SingleInstanceHardwareTest,
                1,
                30,
                "user",
                "device-loss unit test",
                false,
            )
            .unwrap();

        let hold = coord
            .record_gpu_device_loss(
                "inst-gpu-1",
                4242,
                GraphicsPolicyMode::SingleInstanceHardwareTest,
                "VK_ERROR_DEVICE_LOST",
                Some(-1073741819),
            )
            .unwrap();
        assert!(hold.active);
        assert!(hold.runtime_device_loss_active);
        assert_eq!(hold.events_detected, 1);
        assert!(
            hold.last_scan_utc.is_none(),
            "runtime device-loss must NOT fabricate Event Log last_scan_utc (R7-P1-04)"
        );

        // Hardware QA launch MUST be blocked fail-closed by driver_health_hold.
        let hw_probe = SyntheticHostProbe {
            hw_vulkan_env_approved: true,
            ..Default::default()
        };
        let hw_req = base_req(
            &rt,
            GraphicsPolicyMode::SingleInstanceHardwareTest,
            hw_probe,
        );
        assert!(matches!(
            coord.preflight_and_acquire_vm(&hw_req).err().unwrap(),
            LabError::SafetyBlocked(_)
        ));

        // R7-P0-03: NormalConsumerGaming hardware launch MUST ALSO be blocked by runtime device-loss!
        let mut consumer_hw = base_req(
            &rt,
            GraphicsPolicyMode::NormalConsumerGaming,
            SyntheticHostProbe::default(),
        );
        consumer_hw.requested_backend = GraphicsBackend::Vulkan;
        assert!(matches!(
            coord.preflight_and_acquire_vm(&consumer_hw).err().unwrap(),
            LabError::SafetyBlocked(_)
        ));

        // SafeSoftwareQa remains allowed while host is idle (software fallback works!).
        let sw_guard = coord
            .preflight_and_acquire_vm(&base_req(
                &rt,
                GraphicsPolicyMode::SafeSoftwareQa,
                SyntheticHostProbe::default(),
            ))
            .unwrap();
        sw_guard.release().unwrap();

        // Acknowledge driver hold -> immediate back-to-back HW launch MUST hit bounded GPU lifecycle cooldown!
        coord.acknowledge_driver_hold("user", 30).unwrap();
        let cooldown_err = coord.preflight_and_acquire_vm(&hw_req).err().unwrap();
        assert!(
            matches!(cooldown_err, LabError::ReservationConflict(_)),
            "expected GPU lifecycle cooldown ReservationConflict, got: {cooldown_err:?}"
        );
    }

    #[test]
    fn concurrent_pending_hw_leases_enforce_cooldown_at_phase2_commit_and_reject_future_timestamps()
    {
        let tmp = TempDir::new().unwrap();
        let rt = tmp.path().join("rt");
        make_fake_runtime(&rt);
        let coord = LabCoordinator::open_isolated(tmp.path().join("coord"));

        // Grant approved 2-VM HW window.
        coord
            .grant_hw_approval_window(
                GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest,
                2,
                30,
                "user",
                "two-pending cooldown test",
                false,
            )
            .unwrap();

        let hw_probe = SyntheticHostProbe {
            hw_vulkan_env_approved: true,
            ..Default::default()
        };
        let mut req_a = base_req(
            &rt,
            GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest,
            hw_probe.clone(),
        );
        req_a.instance_id = "inst-a".into();
        let mut req_b = base_req(
            &rt,
            GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest,
            hw_probe.clone(),
        );
        req_b.instance_id = "inst-b".into();

        // Both VM A and VM B acquire Pending leases before either commits.
        let mut guard_a = coord.preflight_and_acquire_vm(&req_a).unwrap();
        let mut guard_b = coord.preflight_and_acquire_vm(&req_b).unwrap();

        let owner_pid = std::process::id();
        let now_ft = guard_a.lease.owner_creation_filetime.saturating_add(10);

        // VM A commits and updates last_gpu_lifecycle_utc.
        let hooks_a = CommitTestHooks {
            vm_ident: crate::win_probe::WinProcessIdentity {
                pid: 41001,
                creation_filetime: now_ft,
                image_path: r"C:\aether\aether-vm-x86_64.exe".into(),
                executable_name: "aether-vm-x86_64.exe".into(),
            },
            actual_parent_pid: owner_pid,
            synthetic_probe: Some(hw_probe.clone()),
            resume_result: Some(Ok(())),
        };
        coord
            .commit_attach_and_resume_vm_pid_inner(
                guard_a.lease.lease_id,
                guard_a.owner_token,
                41001,
                None,
                true,
                Some(hooks_a),
            )
            .unwrap();

        // R7-P0-01: Immediate Phase-2 commit for VM B MUST be rejected by cooldown!
        let hooks_b = CommitTestHooks {
            vm_ident: crate::win_probe::WinProcessIdentity {
                pid: 41002,
                creation_filetime: now_ft + 1,
                image_path: r"C:\aether\aether-vm-x86_64.exe".into(),
                executable_name: "aether-vm-x86_64.exe".into(),
            },
            actual_parent_pid: owner_pid,
            synthetic_probe: Some(hw_probe),
            resume_result: Some(Ok(())),
        };
        let err_b = coord
            .commit_attach_and_resume_vm_pid_inner(
                guard_b.lease.lease_id,
                guard_b.owner_token,
                41002,
                None,
                true,
                Some(hooks_b),
            )
            .unwrap_err();
        assert!(
            matches!(err_b, LabError::ReservationConflict(_)),
            "expected Phase-2 cooldown ReservationConflict for concurrent Pending lease B, got: {err_b:?}"
        );

        guard_a.released = true;
        guard_b.released = true;

        // R7-P2-02: Future or malformed `last_gpu_lifecycle_utc` MUST fail closed!
        let st_future = CoordinatorState {
            last_gpu_lifecycle_utc: Some((Utc::now() + ChronoDuration::seconds(60)).to_rfc3339()),
            ..Default::default()
        };
        assert!(matches!(
            LabCoordinator::check_gpu_lifecycle_cooldown_locked(&st_future).unwrap_err(),
            LabError::ReservationConflict(_)
        ));
        let st_bad = CoordinatorState {
            last_gpu_lifecycle_utc: Some("not-a-timestamp".into()),
            ..Default::default()
        };
        assert!(st_bad.validate_invariants().is_err());

        // R7-P2-03 / R8-P2-02: Legacy schema-v2 JSON missing new fields deserializes cleanly AND
        // survives a full serialize -> deserialize round trip with invariants intact!
        let legacy_json = serde_json::json!({
            "schema_version": 2,
            "updated_utc": Utc::now().to_rfc3339(),
            "emergency_stop": { "active": false },
            "driver_health_hold": { "active": false, "events_detected": 0 },
            "hw_approval_window": null,
            "vm_leases": {},
            "active_snapshot_ops": {},
            "hardware_reservations": {},
            "cpu_budget_max_host_pct": 70.0,
            "ram_budget_min_free_mb_qa": 6144,
            "ram_budget_min_free_mb_consumer": 2048,
            "max_concurrent_software_vms": 1,
            "max_concurrent_hw_vms_default": 1
        });
        let parsed: CoordinatorState = serde_json::from_value(legacy_json).unwrap();
        assert_eq!(
            parsed.gpu_lifecycle_cooldown_ms,
            DEFAULT_GPU_LIFECYCLE_COOLDOWN_MS
        );
        assert!(!parsed.driver_health_hold.runtime_device_loss_active);
        assert!(parsed.validate_invariants().is_ok());
        let roundtrip_str = serde_json::to_string(&parsed).unwrap();
        let reloaded: CoordinatorState = serde_json::from_str(&roundtrip_str).unwrap();
        assert_eq!(
            reloaded.gpu_lifecycle_cooldown_ms,
            DEFAULT_GPU_LIFECYCLE_COOLDOWN_MS
        );
        assert!(!reloaded.driver_health_hold.runtime_device_loss_active);
        assert_eq!(reloaded.last_gpu_lifecycle_utc, None);
        assert!(reloaded.validate_invariants().is_ok());
    }

    #[test]
    fn unresolved_device_loss_guard_drop_survives_storage_failure_and_recovery_and_dead_snapshot_reap_persists(
    ) {
        let tmp = TempDir::new().unwrap();
        let rt = tmp.path().join("rt");
        make_fake_runtime(&rt);
        let coord_dir = tmp.path().join("coord");
        let coord = LabCoordinator::open_isolated(coord_dir.clone());

        coord
            .grant_hw_approval_window(
                GraphicsPolicyMode::SingleInstanceHardwareTest,
                1,
                30,
                "user",
                "r8-p0-01 test",
                false,
            )
            .unwrap();
        let hw_probe = SyntheticHostProbe {
            hw_vulkan_env_approved: true,
            ..Default::default()
        };
        let hw_req = base_req(
            &rt,
            GraphicsPolicyMode::SingleInstanceHardwareTest,
            hw_probe,
        );

        // Case A (R8-P0-01): Coordinator state.json is corrupted during drop -> Drop writes
        // EMERGENCY_STOP sentinel -> even after state.json is restored to clean default, HW admission
        // remains strictly blocked!
        let mut guard = coord.preflight_and_acquire_vm(&hw_req).unwrap();
        let clean_backup = fs::read_to_string(coord_dir.join("state.json")).unwrap();
        fs::write(coord_dir.join("state.json"), "{corrupt-during-exit").unwrap();
        guard.mark_unresolved_device_loss("VK_ERROR_DEVICE_LOST persist failed".into());
        drop(guard);
        assert!(
            coord_dir.join("EMERGENCY_STOP").is_file(),
            "Drop must write fail-closed EMERGENCY_STOP sentinel when state.json is unreadable"
        );
        // Simulate coordinator state.json recovery without clearing incident:
        fs::write(coord_dir.join("state.json"), &clean_backup).unwrap();
        assert!(matches!(
            coord.preflight_and_acquire_vm(&hw_req).err().unwrap(),
            LabError::EmergencyStop(_)
        ));
        coord.clear_emergency_stop("user").unwrap();
        // Recovery flush ALSO armed runtime_device_loss_active in state.json:
        let st_after_clear = coord.status().unwrap().state;
        assert!(st_after_clear.driver_health_hold.runtime_device_loss_active);
        coord.acknowledge_driver_hold("user", 1).unwrap();
        // Clean the previous pending lease left in restored backup before Case B
        let mut st_clean = coord.status().unwrap().state;
        st_clean.vm_leases.clear();
        st_clean.last_gpu_lifecycle_utc = None;
        atomic_write_json(&coord_dir.join("state.json"), &st_clean).unwrap();

        // Case B (R8-P0-01): Committed HW VM lease where coordinator recovers BEFORE guard drop ->
        // Drop MUST NOT perform ordinary release; it marks lease CleanupRequired + arms
        // runtime_device_loss_active, AND dead-lease reconciliation does not erase CleanupRequired.
        let mut guard2 = coord.preflight_and_acquire_vm(&hw_req).unwrap();
        let owner_pid = std::process::id();
        let hooks2 = CommitTestHooks {
            vm_ident: crate::win_probe::WinProcessIdentity {
                pid: 4_194_111, // confirmed-dead nonexistent PID
                creation_filetime: guard2.lease.owner_creation_filetime.saturating_add(10),
                image_path: r"C:\aether\aether-vm-x86_64.exe".into(),
                executable_name: "aether-vm-x86_64.exe".into(),
            },
            actual_parent_pid: owner_pid,
            synthetic_probe: Some(SyntheticHostProbe {
                hw_vulkan_env_approved: true,
                ..Default::default()
            }),
            resume_result: Some(Ok(())),
        };
        guard2.lease = coord
            .commit_attach_and_resume_vm_pid_inner(
                guard2.lease.lease_id,
                guard2.owner_token,
                4_194_111,
                None,
                true,
                Some(hooks2),
            )
            .unwrap();
        guard2.mark_unresolved_device_loss("VK_ERROR_DEVICE_LOST".into());
        drop(guard2);
        let st_after = coord.status().unwrap().state;
        assert!(st_after.driver_health_hold.runtime_device_loss_active);
        assert_eq!(st_after.vm_leases.len(), 1);
        assert_eq!(
            st_after.vm_leases.values().next().unwrap().phase,
            VmLeasePhase::CleanupRequired
        );
        assert!(matches!(
            coord.preflight_and_acquire_vm(&hw_req).err().unwrap(),
            LabError::SafetyBlocked(_)
        ));

        // Case C (R8-P1-03): Snapshot-only dead-owner reap MUST persist state.json & cooldown timestamp
        // so reloading coordinator observes empty active_snapshot_ops, and once cooldown expires, HW admission succeeds.
        let coord2_dir = tmp.path().join("coord-snap-reap");
        let coord2 = LabCoordinator::open_isolated(coord2_dir.clone());
        coord2
            .grant_hw_approval_window(
                GraphicsPolicyMode::SingleInstanceHardwareTest,
                1,
                30,
                "user",
                "r8-p1-03 test",
                true,
            )
            .unwrap();
        let mut st_snap = coord2.status().unwrap().state;
        let dead_op_id = Uuid::new_v4();
        st_snap.active_snapshot_ops.insert(
            dead_op_id,
            SnapshotOperationLease {
                op_id: dead_op_id,
                owner_token_sha256: "b".repeat(64),
                agent_id: "dead-agent".into(),
                instance_id: "inst-snap".into(),
                policy_mode: GraphicsPolicyMode::SingleInstanceHardwareTest,
                operation: "offline_snapshot".into(),
                qemu_img_sha256: "0".repeat(64),
                owner_pid: 4_194_000, // nonexistent dead PID
                owner_creation_filetime: 12345,
                owner_image_path: r"C:\nonexistent\dead.exe".into(),
                created_utc: Utc::now().to_rfc3339(),
            },
        );
        atomic_write_json(&coord2_dir.join("state.json"), &st_snap).unwrap();

        // First admission hits cooldown (reap persisted!) instead of leaving dead_op_id on disk:
        let err = coord2.preflight_and_acquire_vm(&hw_req).err().unwrap();
        assert!(matches!(err, LabError::ReservationConflict(_)));
        let persisted_raw = fs::read_to_string(coord2_dir.join("state.json")).unwrap();
        let persisted_st: CoordinatorState = serde_json::from_str(&persisted_raw).unwrap();
        assert!(
            persisted_st.active_snapshot_ops.is_empty(),
            "dead snapshot MUST be removed from persisted state.json even when cooldown rejects launch"
        );
        assert!(persisted_st.last_gpu_lifecycle_utc.is_some());

        // Backdate persisted last_gpu_lifecycle_utc past 3000 ms cooldown -> HW admission now succeeds!
        let mut st_aged = persisted_st;
        st_aged.last_gpu_lifecycle_utc =
            Some((Utc::now() - ChronoDuration::seconds(10)).to_rfc3339());
        atomic_write_json(&coord2_dir.join("state.json"), &st_aged).unwrap();
        let ok_guard = coord2.preflight_and_acquire_vm(&hw_req).unwrap();
        ok_guard.release().unwrap();

        // Case D (R9-P0-01): Simultaneous coordinator persistence AND ALL sentinel write failures
        // (complete storage unavailability — root_dir replaced by regular file) followed by storage
        // recovery MUST flush CleanupRequired + runtime_device_loss_active + emergency_stop BEFORE
        // dead-owner reconciliation can reap the committed lease, and MUST stay fail-closed!
        let coord3_dir = tmp.path().join("coord-total-outage");
        let coord3 = LabCoordinator::open_isolated(coord3_dir.clone());
        coord3
            .grant_hw_approval_window(
                GraphicsPolicyMode::SingleInstanceHardwareTest,
                1,
                30,
                "user",
                "r9-p0-01 total outage test",
                false,
            )
            .unwrap();
        let mut guard3 = coord3.preflight_and_acquire_vm(&hw_req).unwrap();
        let lease3_id = guard3.lease.lease_id;
        let lease3_token = guard3.owner_token;
        let hooks3 = CommitTestHooks {
            vm_ident: crate::win_probe::WinProcessIdentity {
                pid: 4_194_112, // confirmed-dead nonexistent PID
                creation_filetime: guard3.lease.owner_creation_filetime.saturating_add(10),
                image_path: r"C:\aether\aether-vm-x86_64.exe".into(),
                executable_name: "aether-vm-x86_64.exe".into(),
            },
            actual_parent_pid: owner_pid,
            synthetic_probe: Some(SyntheticHostProbe {
                hw_vulkan_env_approved: true,
                ..Default::default()
            }),
            resume_result: Some(Ok(())),
        };
        guard3.lease = coord3
            .commit_attach_and_resume_vm_pid_inner(
                lease3_id,
                lease3_token,
                4_194_112,
                None,
                true,
                Some(hooks3),
            )
            .unwrap();
        // Snapshot the committed state.json with expired cooldown so ONLY the recovery latch
        // prevents ordinary dead-owner reap + HW admission after storage returns!
        let mut committed_backup: CoordinatorState =
            serde_json::from_str(&fs::read_to_string(coord3_dir.join("state.json")).unwrap())
                .unwrap();
        committed_backup.last_gpu_lifecycle_utc =
            Some((Utc::now() - ChronoDuration::seconds(10)).to_rfc3339());
        let committed_backup_json = serde_json::to_string_pretty(&committed_backup).unwrap();

        // Simulate complete storage unavailability: remove coord3_dir and block it with a regular file
        // so create_dir_all, state.json, EMERGENCY_STOP, and EMERGENCY_STOP.incident ALL fail!
        fs::remove_dir_all(&coord3_dir).unwrap();
        fs::write(&coord3_dir, "storage-unavailable-blocker").unwrap();

        guard3.mark_unresolved_device_loss("VK_ERROR_DEVICE_LOST total storage outage".into());
        drop(guard3);

        // While storage remains unavailable, emergency-stop gate fails closed immediately:
        assert!(matches!(
            coord3.check_emergency_stop_only().unwrap_err(),
            LabError::EmergencyStop(_)
        ));

        // Simulate subsequent storage recovery with original committed lease & zero sentinels on disk:
        fs::remove_file(&coord3_dir).unwrap();
        fs::create_dir_all(&coord3_dir).unwrap();
        fs::write(coord3_dir.join("state.json"), &committed_backup_json).unwrap();
        assert!(!coord3_dir.join("EMERGENCY_STOP").exists());

        // First admission after storage recovery MUST flush CleanupRequired + runtime_device_loss_active
        // + emergency_stop BEFORE dead-owner reconciliation, backfill sentinel, and fail closed:
        assert!(matches!(
            coord3.preflight_and_acquire_vm(&hw_req).err().unwrap(),
            LabError::EmergencyStop(_)
        ));
        assert!(
            coord3_dir.join("EMERGENCY_STOP").is_file(),
            "recovery flush must backfill durable EMERGENCY_STOP sentinel"
        );
        let recovered_st: CoordinatorState =
            serde_json::from_str(&fs::read_to_string(coord3_dir.join("state.json")).unwrap())
                .unwrap();
        assert!(recovered_st.emergency_stop.active);
        assert!(recovered_st.driver_health_hold.runtime_device_loss_active);
        assert_eq!(
            recovered_st.vm_leases.len(),
            1,
            "committed incident lease must NOT be silently reaped on recovery"
        );
        assert_eq!(
            recovered_st.vm_leases.get(&lease3_id).unwrap().phase,
            VmLeasePhase::CleanupRequired
        );

        // Even after clearing EMERGENCY_STOP and opening a fresh LabCoordinator handle,
        // ordinary release is refused AND HW admission stays blocked by persisted runtime_device_loss_active!
        coord3.clear_emergency_stop("user").unwrap();
        let coord3_fresh = LabCoordinator::open_isolated(coord3_dir.clone());
        assert!(matches!(
            coord3_fresh
                .release_vm_lease(lease3_id, lease3_token)
                .unwrap_err(),
            LabError::SafetyBlocked(_)
        ));
        assert!(matches!(
            coord3_fresh
                .preflight_and_acquire_vm(&hw_req)
                .err()
                .unwrap(),
            LabError::SafetyBlocked(_)
        ));

        // Case E (R9-P0-01): When primary EMERGENCY_STOP path is blocked (occupied by a directory)
        // while root_dir is writable, Drop explicitly falls back to EMERGENCY_STOP.incident!
        let coord4_dir = tmp.path().join("coord-secondary-sentinel");
        let coord4 = LabCoordinator::open_isolated(coord4_dir.clone());
        coord4
            .grant_hw_approval_window(
                GraphicsPolicyMode::SingleInstanceHardwareTest,
                1,
                30,
                "user",
                "r9-p0-01 secondary sentinel test",
                false,
            )
            .unwrap();
        let mut guard4 = coord4.preflight_and_acquire_vm(&hw_req).unwrap();
        fs::write(coord4_dir.join("state.json"), "{corrupt").unwrap();
        fs::create_dir_all(coord4_dir.join("EMERGENCY_STOP")).unwrap();
        guard4.mark_unresolved_device_loss("VK_ERROR_DEVICE_LOST blocked primary sentinel".into());
        drop(guard4);
        assert!(
            coord4_dir.join("EMERGENCY_STOP.incident").is_file(),
            "Drop must fall back to durable EMERGENCY_STOP.incident when primary EMERGENCY_STOP fails"
        );
    }

    #[test]
    fn resolve_dead_cleanup_required_lease_preserves_driver_hold_and_rejects_live_owner() {
        let tmp = tempfile::tempdir().unwrap();
        let coord = LabCoordinator::open_isolated(tmp.path().join("coord-resolve-dead"));
        let exe = std::env::current_exe().unwrap();
        let dead_id = Uuid::new_v4();
        let live_id = Uuid::new_v4();
        let mut st = CoordinatorState::default();
        st.driver_health_hold.active = true;
        st.driver_health_hold.runtime_device_loss_active = true;
        st.vm_leases.insert(
            dead_id,
            VmLease {
                lease_id: dead_id,
                owner_token_sha256: "0".repeat(64),
                phase: VmLeasePhase::CleanupRequired,
                backend: BackendRuntimeKind::AetherRuntime,
                agent_id: "test".into(),
                workspace_path: "test".into(),
                instance_id: "inst-1".into(),
                mode: GraphicsPolicyMode::SingleInstanceHardwareTest,
                uses_host_gpu: true,
                uses_snapshots: false,
                quickboot_enabled: false,
                hw_reservation_token_sha256: None,
                vcpus: 2,
                ram_mb: 2048,
                owner_pid: 999_999,
                owner_creation_filetime: 1,
                owner_image_path: exe.display().to_string(),
                expected_vm_exe_path: Some(exe.display().to_string()),
                expected_vm_exe_sha256: Some("0".repeat(64)),
                vm_pid: Some(999_998),
                vm_creation_filetime: Some(1),
                vm_image_path: Some(exe.display().to_string()),
                daemon_sha256: Some("0".repeat(64)),
                created_utc: Utc::now().to_rfc3339(),
                heartbeat_utc: Utc::now().to_rfc3339(),
            },
        );
        st.vm_leases.insert(
            live_id,
            VmLease {
                lease_id: live_id,
                owner_token_sha256: "1".repeat(64),
                phase: VmLeasePhase::Committed,
                backend: BackendRuntimeKind::AetherRuntime,
                agent_id: "test".into(),
                workspace_path: "test".into(),
                instance_id: "inst-2".into(),
                mode: GraphicsPolicyMode::SafeSoftwareQa,
                uses_host_gpu: false,
                uses_snapshots: false,
                quickboot_enabled: false,
                hw_reservation_token_sha256: None,
                vcpus: 2,
                ram_mb: 2048,
                owner_pid: std::process::id(),
                owner_creation_filetime: 1,
                owner_image_path: exe.display().to_string(),
                expected_vm_exe_path: Some(exe.display().to_string()),
                expected_vm_exe_sha256: Some("0".repeat(64)),
                vm_pid: Some(std::process::id()),
                vm_creation_filetime: Some(1),
                vm_image_path: Some(exe.display().to_string()),
                daemon_sha256: Some("0".repeat(64)),
                created_utc: Utc::now().to_rfc3339(),
                heartbeat_utc: Utc::now().to_rfc3339(),
            },
        );
        coord.save_state_locked(&mut st).unwrap();

        assert!(coord
            .resolve_dead_cleanup_required_lease(dead_id, "operator", "confirmed dead")
            .unwrap());
        let after = coord.status().unwrap();
        assert!(after.driver_hold_blocks_hw_qa);
        assert!(after.state.driver_health_hold.active);
        assert!(after.state.driver_health_hold.runtime_device_loss_active);
        assert!(!after.state.vm_leases.contains_key(&dead_id));

        assert!(!coord
            .resolve_dead_cleanup_required_lease(Uuid::new_v4(), "operator", "missing")
            .unwrap());
        assert!(matches!(
            coord
                .resolve_dead_cleanup_required_lease(dead_id, "", "empty by")
                .unwrap_err(),
            LabError::SafetyBlocked(_)
        ));
    }
}
