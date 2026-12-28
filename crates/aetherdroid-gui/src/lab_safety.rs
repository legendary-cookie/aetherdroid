//! Fail-closed Aether Lab Coordinator safety client, stale-binary checksum verification,
//! and centralized 4-mode Runtime Graphics Policy for `aetherdroid-gui`.
//!
//! Aligns with Agent 1's machine-wide Aether Lab Coordinator without inventing a
//! competing backend architecture:
//! - Reads coordinator state/policy (`policy.json` / `state.json` / `EMERGENCY_STOP`)
//!   from `AETHER_LAB_COORDINATOR_DIR`, `%ProgramData%\AetherDroid\lab-coordinator`,
//!   or `%LOCALAPPDATA%\AetherDroid\lab-coordinator`.
//! - Computes exact SHA-256 checksums for the running GUI executable and any resolved
//!   `aetherdroidd.exe` binary to prevent stale/cached daemon launches.
//! - Enforces fail-closed gates on daemon autostart, VM start/batch start, and snapshot
//!   operations whenever emergency stop, driver faults, checksum mismatches, or GPU
//!   concurrency limits are triggered.
//! - Preserves normal consumer hardware acceleration when no lab restriction is active.

use aetherdroid_core::GraphicsBackend;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Four distinct graphics execution modes mandated by the Runtime Graphics Policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphicsExecutionMode {
    /// Validated software rendering (default for automated QA; never assumes a flag alone
    /// guarantees avoiding hardware Vulkan without runtime verification).
    SafeSoftwareQa,
    /// Single-instance hardware-accelerated testing with exclusive coordinator GPU lease.
    SingleInstanceHwTest,
    /// Multi-instance hardware-accelerated testing only after explicit coordinator approval.
    ApprovedMultiInstanceHwTest,
    /// Standard consumer workstation mode (centralized `-GuestAngle` + process-local
    /// `VK_LOADER_LAYERS_DISABLE=~implicit~` where supported by the active runtime).
    NormalConsumerGaming,
}

impl GraphicsExecutionMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::SafeSoftwareQa => "Safe software QA",
            Self::SingleInstanceHwTest => "Single-instance hardware testing",
            Self::ApprovedMultiInstanceHwTest => "Approved multi-instance hardware testing",
            Self::NormalConsumerGaming => "Normal consumer gaming",
        }
    }

    pub fn from_env_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "safe_software_qa" | "software_qa" | "safe" => Some(Self::SafeSoftwareQa),
            "single_hw_test" | "single_instance_hw_test" | "single_hw" => {
                Some(Self::SingleInstanceHwTest)
            }
            "approved_multi_hw" | "approved_multi_instance_hw_test" | "multi_hw" => {
                Some(Self::ApprovedMultiInstanceHwTest)
            }
            "consumer_gaming" | "normal_consumer_gaming" | "consumer" => {
                Some(Self::NormalConsumerGaming)
            }
            _ => None,
        }
    }

    pub fn max_hw_vms_default(self) -> usize {
        match self {
            Self::SafeSoftwareQa => 0,
            Self::SingleInstanceHwTest => 1,
            Self::ApprovedMultiInstanceHwTest => 4,
            Self::NormalConsumerGaming => 8,
        }
    }
}

/// Shared JSON contract written by Agent 1's machine-wide Aether Lab Coordinator.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LabCoordinatorPolicy {
    #[serde(default)]
    pub emergency_stop: bool,
    #[serde(default)]
    pub emergency_reason: Option<String>,
    #[serde(default)]
    pub graphics_mode: Option<GraphicsExecutionMode>,
    #[serde(default)]
    pub max_concurrent_vms: Option<usize>,
    #[serde(default)]
    pub max_concurrent_hw_vms: Option<usize>,
    #[serde(default)]
    pub allow_hw_vulkan: Option<bool>,
    #[serde(default)]
    pub allow_snapshots: Option<bool>,
    #[serde(default)]
    pub user_gaming_active: bool,
    #[serde(default)]
    pub driver_fault_detected: bool,
    #[serde(default)]
    pub driver_fault_detail: Option<String>,
    #[serde(default)]
    pub gpu_reservation_owner: Option<String>,
    #[serde(default)]
    pub runtime_revision: Option<String>,
    #[serde(default)]
    pub expected_daemon_sha256: Option<String>,
    #[serde(default)]
    pub expected_gui_sha256: Option<String>,
    #[serde(default)]
    pub quarantined_binaries: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoordinatorStatus {
    StandaloneConsumer,
    CoordinatorActive,
    EmergencyStop,
    FailClosedError(String),
}

impl CoordinatorStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::StandaloneConsumer => "Standalone consumer mode",
            Self::CoordinatorActive => "Aether Lab Coordinator active",
            Self::EmergencyStop => "EMERGENCY STOP ACTIVE",
            Self::FailClosedError(_) => "Fail-closed safety block",
        }
    }
}

#[derive(Debug, Clone)]
pub struct LabSafetySnapshot {
    pub coordinator_dir: Option<PathBuf>,
    pub status: CoordinatorStatus,
    pub graphics_mode: GraphicsExecutionMode,
    pub policy: LabCoordinatorPolicy,
    pub gui_binary_path: String,
    pub gui_sha256: Option<String>,
    pub daemon_binary_path: Option<String>,
    pub daemon_sha256: Option<String>,
    pub daemon_checksum_mismatch: bool,
    pub gui_checksum_mismatch: bool,
}

impl LabSafetySnapshot {
    /// Collect live machine-wide coordinator state and exact binary checksums (read-only).
    pub fn inspect(daemon_bin: Option<&Path>) -> Self {
        let require_coordinator = env_bool("AETHERDROID_REQUIRE_COORDINATOR");
        let coordinator_dir = find_coordinator_dir();
        let mut status = CoordinatorStatus::StandaloneConsumer;
        let mut policy = LabCoordinatorPolicy::default();

        if let Some(ref dir) = coordinator_dir {
            let stop_file = dir.join("EMERGENCY_STOP").exists()
                || dir.join("emergency_stop").exists()
                || dir.join("emergency_stop.flag").exists();
            let policy_file = ["policy.json", "state.json", "coordinator.json"]
                .iter()
                .map(|n| dir.join(n))
                .find(|p| p.exists());

            if let Some(pf) = policy_file {
                let approved_txt = fs::read_to_string(dir.join("approved_runtimes.json")).ok();
                match fs::read_to_string(&pf)
                    .map_err(|e| format!("Failed reading {}: {e}", pf.display()))
                    .and_then(|txt| {
                        parse_coordinator_policy(&txt, approved_txt.as_deref())
                            .map_err(|e| format!("Invalid coordinator JSON {}: {e}", pf.display()))
                    }) {
                    Ok(parsed) => {
                        policy = parsed;
                        status = CoordinatorStatus::CoordinatorActive;
                    }
                    Err(err) => {
                        // Fail-closed: malformed/unreadable coordinator policy blocks unsafe launches.
                        policy.emergency_stop = true;
                        policy.allow_hw_vulkan = Some(false);
                        policy.allow_snapshots = Some(false);
                        policy.max_concurrent_hw_vms = Some(0);
                        status = CoordinatorStatus::FailClosedError(err);
                    }
                }
            } else if require_coordinator {
                policy.emergency_stop = true;
                policy.allow_hw_vulkan = Some(false);
                policy.allow_snapshots = Some(false);
                status = CoordinatorStatus::FailClosedError(format!(
                    "AETHERDROID_REQUIRE_COORDINATOR=1 but no policy.json/state.json found in {}",
                    dir.display()
                ));
            }

            if stop_file {
                policy.emergency_stop = true;
                if policy.emergency_reason.is_none() {
                    policy.emergency_reason =
                        Some("Machine-wide EMERGENCY_STOP flag present".into());
                }
            }
        } else if require_coordinator {
            policy.emergency_stop = true;
            policy.allow_hw_vulkan = Some(false);
            policy.allow_snapshots = Some(false);
            status = CoordinatorStatus::FailClosedError(
                "AETHERDROID_REQUIRE_COORDINATOR=1 but no Aether Lab Coordinator directory exists"
                    .into(),
            );
        }

        if env_bool("AETHER_LAB_EMERGENCY_STOP") {
            policy.emergency_stop = true;
            if policy.emergency_reason.is_none() {
                policy.emergency_reason = Some("AETHER_LAB_EMERGENCY_STOP=1 set".into());
            }
        }

        if policy.emergency_stop && !matches!(status, CoordinatorStatus::FailClosedError(_)) {
            status = CoordinatorStatus::EmergencyStop;
        }

        if let Ok(exp) = std::env::var("AETHERDROID_EXPECTED_DAEMON_SHA256") {
            let trimmed = exp.trim();
            if !trimmed.is_empty() {
                policy.expected_daemon_sha256 = Some(trimmed.to_ascii_uppercase());
            }
        }

        let graphics_mode = std::env::var("AETHER_LAB_MODE")
            .ok()
            .and_then(|v| GraphicsExecutionMode::from_env_str(&v))
            .or(policy.graphics_mode)
            .unwrap_or(if matches!(status, CoordinatorStatus::StandaloneConsumer) {
                GraphicsExecutionMode::NormalConsumerGaming
            } else {
                GraphicsExecutionMode::SafeSoftwareQa
            });

        let gui_path = std::env::current_exe().ok();
        let gui_sha256 = gui_path.as_deref().and_then(sha256_file_hex);
        let daemon_sha256 = daemon_bin.and_then(sha256_file_hex);

        let daemon_quarantined = daemon_sha256
            .as_deref()
            .is_some_and(|h| is_quarantined(&policy.quarantined_binaries, h));
        let gui_quarantined = gui_sha256
            .as_deref()
            .is_some_and(|h| is_quarantined(&policy.quarantined_binaries, h));

        let daemon_checksum_mismatch = daemon_quarantined
            || match (&policy.expected_daemon_sha256, &daemon_sha256) {
                (Some(exp), Some(actual)) => !exp.trim().eq_ignore_ascii_case(actual.trim()),
                (Some(_), None) => true, // Fail-closed when expected hash cannot be verified
                (None, _) => false,
            };
        let gui_checksum_mismatch = gui_quarantined
            || match (&policy.expected_gui_sha256, &gui_sha256) {
                (Some(exp), Some(actual)) => !exp.trim().eq_ignore_ascii_case(actual.trim()),
                (Some(_), None) => true,
                (None, _) => false,
            };

        Self {
            coordinator_dir,
            status,
            graphics_mode,
            policy,
            gui_binary_path: gui_path
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "Unknown".into()),
            gui_sha256,
            daemon_binary_path: daemon_bin.map(|p| p.display().to_string()),
            daemon_sha256,
            daemon_checksum_mismatch,
            gui_checksum_mismatch,
        }
    }

    /// Evaluate whether `DaemonClient::connect_or_autostart` is permitted to spawn `aetherdroidd.exe`.
    pub fn evaluate_autostart_gate(&self) -> Result<(), String> {
        if let CoordinatorStatus::FailClosedError(ref err) = self.status {
            return Err(format!("Daemon autostart blocked (fail-closed): {err}"));
        }
        if self.policy.emergency_stop {
            let reason = self
                .policy
                .emergency_reason
                .as_deref()
                .unwrap_or("Machine-wide safety hold active");
            return Err(format!(
                "Daemon autostart blocked by Aether Lab Coordinator Emergency Stop: {reason}"
            ));
        }
        if self.daemon_checksum_mismatch {
            return Err(
                "Daemon autostart blocked: resolved aetherdroidd.exe SHA-256 does not match coordinator expected checksum (stale binary detected)."
                    .into(),
            );
        }
        if self.gui_checksum_mismatch {
            return Err(
                "Daemon autostart blocked: running AetherDroid.exe SHA-256 does not match coordinator expected checksum."
                    .into(),
            );
        }
        Ok(())
    }

    /// Evaluate whether starting one or more instances is permitted under current safety policy.
    pub fn evaluate_start_gate(
        &self,
        target_backends: &[GraphicsBackend],
        already_running_total: usize,
        already_running_hw: usize,
    ) -> Result<(), String> {
        if let CoordinatorStatus::FailClosedError(ref err) = self.status {
            return Err(format!("Launch blocked (fail-closed): {err}"));
        }
        if self.policy.emergency_stop {
            let reason = self
                .policy
                .emergency_reason
                .as_deref()
                .unwrap_or("Emergency stop active");
            return Err(format!(
                "Launch blocked by Aether Lab Coordinator Emergency Stop: {reason}"
            ));
        }
        if self.daemon_checksum_mismatch || self.gui_checksum_mismatch {
            return Err(
                "Launch blocked: stale or unverified AetherDroid binary detected by coordinator checksum check."
                    .into(),
            );
        }

        let new_total = target_backends.len();
        let new_hw = target_backends
            .iter()
            .filter(|b| backend_uses_host_gpu(**b))
            .count();

        if new_hw > 0 {
            if self.policy.driver_fault_detected {
                let detail = self
                    .policy
                    .driver_fault_detail
                    .as_deref()
                    .unwrap_or("GPU driver fault recorded");
                return Err(format!(
                    "Hardware-accelerated launch blocked (driver fault active): {detail}. Switch device renderer to Software (SwiftShader) for safe QA."
                ));
            }
            if self.policy.user_gaming_active {
                return Err(
                    "Hardware-accelerated QA launch blocked while workstation gaming session is active."
                        .into(),
                );
            }
            if self.policy.allow_hw_vulkan == Some(false)
                || self.graphics_mode == GraphicsExecutionMode::SafeSoftwareQa
            {
                return Err(
                    "Launch blocked: Safe software QA mode forbids host-GPU/Vulkan VMs. Switch renderer to Software (SwiftShader) or request a hardware testing lease."
                        .into(),
                );
            }
            let max_hw = self
                .policy
                .max_concurrent_hw_vms
                .unwrap_or_else(|| self.graphics_mode.max_hw_vms_default());
            if already_running_hw + new_hw > max_hw {
                return Err(format!(
                    "Concurrent host-GPU VM limit reached ({}/{} allowed in {}). Stop an active GPU VM or use Software (SwiftShader).",
                    already_running_hw + new_hw,
                    max_hw,
                    self.graphics_mode.label()
                ));
            }
        }

        if let Some(max_vms) = self.policy.max_concurrent_vms {
            if already_running_total + new_total > max_vms {
                return Err(format!(
                    "Concurrent VM budget exceeded ({}/{} max allowed by Aether Lab Coordinator).",
                    already_running_total + new_total,
                    max_vms
                ));
            }
        }

        Ok(())
    }

    /// Evaluate whether snapshot operations are currently safe (blocked during gaming/driver faults/emergency stop).
    pub fn evaluate_snapshot_gate(&self) -> Result<(), String> {
        if let CoordinatorStatus::FailClosedError(ref err) = self.status {
            return Err(format!("Snapshot blocked (fail-closed): {err}"));
        }
        if self.policy.emergency_stop {
            return Err(
                "Snapshot creation blocked: Aether Lab Coordinator Emergency Stop is active."
                    .into(),
            );
        }
        if self.policy.user_gaming_active {
            return Err(
                "Snapshot creation blocked while a desktop gaming session is active on this workstation."
                    .into(),
            );
        }
        if self.policy.driver_fault_detected {
            return Err(
                "Snapshot creation blocked: recent GPU driver fault requires coordinator clearance."
                    .into(),
            );
        }
        if self.policy.allow_snapshots == Some(false) {
            return Err(
                "Snapshot creation disabled by active Aether Lab Coordinator policy.".into(),
            );
        }
        Ok(())
    }

    /// Concise banner message when any safety hold or restriction is active.
    pub fn active_banner_message(&self) -> Option<(bool, String)> {
        match &self.status {
            CoordinatorStatus::FailClosedError(err) => {
                Some((true, format!("Fail-closed safety hold: {err}")))
            }
            CoordinatorStatus::EmergencyStop => {
                let reason = self
                    .policy
                    .emergency_reason
                    .as_deref()
                    .unwrap_or("All VM starts and snapshots paused");
                Some((true, format!("Aether Lab Emergency Stop active — {reason}")))
            }
            CoordinatorStatus::CoordinatorActive => {
                if self.daemon_checksum_mismatch || self.gui_checksum_mismatch {
                    return Some((
                        true,
                        "Stale binary detected: executable SHA-256 mismatch with Aether Lab Coordinator policy.".into(),
                    ));
                }
                if self.policy.driver_fault_detected {
                    return Some((
                        true,
                        "Host GPU driver fault flag active — hardware Vulkan launches paused; Software (SwiftShader) only.".into(),
                    ));
                }
                if self.policy.user_gaming_active {
                    return Some((
                        false,
                        "Workstation gaming active — hardware VM tests & snapshots paused by coordinator.".into(),
                    ));
                }
                if self.graphics_mode == GraphicsExecutionMode::SafeSoftwareQa {
                    let owner = self
                        .policy
                        .gpu_reservation_owner
                        .as_deref()
                        .map(|o| format!(" · GPU lease: {o}"))
                        .unwrap_or_default();
                    return Some((
                        false,
                        format!(
                            "Lab Safety Policy: Safe software QA (host-Vulkan VMs paused{owner})"
                        ),
                    ));
                }
                None
            }
            CoordinatorStatus::StandaloneConsumer => {
                if self.daemon_checksum_mismatch {
                    Some((
                        true,
                        "Stale daemon binary detected: SHA-256 mismatch against AETHERDROID_EXPECTED_DAEMON_SHA256.".into(),
                    ))
                } else {
                    None
                }
            }
        }
    }
}

/// Returns true if the configured `GraphicsBackend` maps to host GPU acceleration (`-gpu host` or `angle_indirect`).
pub fn backend_uses_host_gpu(backend: GraphicsBackend) -> bool {
    !matches!(backend, GraphicsBackend::SwiftShader)
}

pub fn short_sha(hash: Option<&str>) -> String {
    match hash {
        Some(h) if h.len() >= 12 => format!("{}…{}", &h[..8], &h[h.len() - 4..]),
        Some(h) => h.to_string(),
        None => "Unavailable".into(),
    }
}

fn env_bool(name: &str) -> bool {
    std::env::var(name)
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn is_quarantined(map: &std::collections::BTreeMap<String, String>, sha_hex: &str) -> bool {
    let needle = sha_hex.trim();
    map.keys().any(|k| k.trim().eq_ignore_ascii_case(needle))
}

/// Parse both Agent 1's live `schema_version: 1` `state.json` (+ companion `approved_runtimes.json`)
/// and the flat `policy.json` format seamlessly.
pub fn parse_coordinator_policy(
    raw_json: &str,
    approved_runtimes_json: Option<&str>,
) -> Result<LabCoordinatorPolicy, String> {
    let v: serde_json::Value = serde_json::from_str(raw_json).map_err(|e| e.to_string())?;
    let obj = v
        .as_object()
        .ok_or_else(|| "Coordinator JSON root must be an object".to_string())?;

    let mut p = LabCoordinatorPolicy::default();

    // Emergency stop: supports flat bool OR Agent 1 nested `{ active, reason }`
    if let Some(es) = obj.get("emergency_stop") {
        if let Some(b) = es.as_bool() {
            p.emergency_stop = b;
        } else if let Some(eo) = es.as_object() {
            p.emergency_stop = eo.get("active").and_then(|x| x.as_bool()).unwrap_or(false);
            p.emergency_reason = eo
                .get("reason")
                .and_then(|x| x.as_str())
                .map(|s| s.to_string());
        }
    }
    if p.emergency_reason.is_none() {
        p.emergency_reason = obj
            .get("emergency_reason")
            .and_then(|x| x.as_str())
            .map(|s| s.to_string());
    }

    // Driver health hold: Agent 1 nested `{ active, reason }` OR flat `driver_fault_detected`
    if let Some(dh) = obj.get("driver_health_hold").and_then(|x| x.as_object()) {
        if dh.get("active").and_then(|x| x.as_bool()).unwrap_or(false) {
            p.driver_fault_detected = true;
            p.driver_fault_detail = dh
                .get("reason")
                .and_then(|x| x.as_str())
                .map(|s| s.to_string());
        }
    }
    if obj
        .get("driver_fault_detected")
        .and_then(|x| x.as_bool())
        .unwrap_or(false)
    {
        p.driver_fault_detected = true;
    }
    if p.driver_fault_detail.is_none() {
        p.driver_fault_detail = obj
            .get("driver_fault_detail")
            .and_then(|x| x.as_str())
            .map(|s| s.to_string());
    }

    p.user_gaming_active = obj
        .get("user_gaming_active")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);

    if let Some(gm) = obj.get("graphics_mode").and_then(|x| x.as_str()) {
        p.graphics_mode = GraphicsExecutionMode::from_env_str(gm);
    }

    p.max_concurrent_vms = obj
        .get("max_concurrent_vms")
        .or_else(|| obj.get("max_concurrent_software_vms"))
        .and_then(|x| x.as_u64())
        .map(|n| n as usize);
    p.max_concurrent_hw_vms = obj
        .get("max_concurrent_hw_vms")
        .or_else(|| obj.get("max_concurrent_hw_vms_default"))
        .and_then(|x| x.as_u64())
        .map(|n| n as usize);
    p.allow_hw_vulkan = obj.get("allow_hw_vulkan").and_then(|x| x.as_bool());
    p.allow_snapshots = obj.get("allow_snapshots").and_then(|x| x.as_bool());
    p.gpu_reservation_owner = obj
        .get("gpu_reservation_owner")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());
    p.runtime_revision = obj
        .get("runtime_revision")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());
    p.expected_daemon_sha256 = obj
        .get("expected_daemon_sha256")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());
    p.expected_gui_sha256 = obj
        .get("expected_gui_sha256")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());

    // Merge Agent 1's companion `approved_runtimes.json` (quarantined stale binaries + HW Vulkan hold)
    let hw_window_active = obj.get("hw_approval_window").is_some_and(|w| !w.is_null());
    if let Some(ar_raw) = approved_runtimes_json {
        if let Ok(ar) = serde_json::from_str::<serde_json::Value>(ar_raw) {
            if ar
                .get("hw_vulkan_qa_suspended")
                .and_then(|x| x.as_bool())
                .unwrap_or(false)
                && !hw_window_active
            {
                p.allow_hw_vulkan = Some(false);
                if p.graphics_mode.is_none() {
                    p.graphics_mode = Some(GraphicsExecutionMode::SafeSoftwareQa);
                }
            }
            if p.runtime_revision.is_none() {
                let emu_rev = ar
                    .get("aether_runtime_emulator_revision")
                    .and_then(|x| x.as_str());
                let git_rev = ar
                    .get("aether_runtime_git_rev")
                    .and_then(|x| x.as_str())
                    .map(|s| &s[..s.len().min(8)]);
                p.runtime_revision = match (emu_rev, git_rev) {
                    (Some(e), Some(g)) => Some(format!("{e} ({g})")),
                    (Some(e), None) => Some(e.to_string()),
                    (None, Some(g)) => Some(g.to_string()),
                    (None, None) => None,
                };
            }
            if let Some(qmap) = ar
                .get("quarantined_stale_binaries")
                .and_then(|x| x.as_object())
            {
                for (hash, reason) in qmap {
                    p.quarantined_binaries.insert(
                        hash.to_ascii_uppercase(),
                        reason.as_str().unwrap_or("Quarantined binary").to_string(),
                    );
                }
            }
        }
    }

    Ok(p)
}

fn find_coordinator_dir() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("AETHER_LAB_COORDINATOR_DIR") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let mut candidates = Vec::new();
    if let Ok(la) = std::env::var("LOCALAPPDATA") {
        candidates.push(
            PathBuf::from(&la)
                .join("AetherDroid")
                .join("lab-coordinator"),
        );
        candidates.push(
            PathBuf::from(la)
                .join("aetherdroid")
                .join("lab-coordinator"),
        );
    }
    if let Ok(pd) = std::env::var("ProgramData") {
        candidates.push(
            PathBuf::from(pd)
                .join("AetherDroid")
                .join("lab-coordinator"),
        );
    }
    // Prefer a coordinator directory that actually contains state.json / policy.json
    candidates
        .iter()
        .find(|p| {
            p.join("state.json").exists()
                || p.join("policy.json").exists()
                || p.join("coordinator.json").exists()
        })
        .cloned()
        .or_else(|| candidates.into_iter().find(|p| p.exists()))
}

/// Compute lowercase-independent uppercase SHA-256 hex digest of a file without external crates.
pub fn sha256_file_hex(path: &Path) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(hasher.finalize_hex())
}

/// Minimal, zero-dependency FIPS 180-4 SHA-256 implementation for binary checksum auditing.
struct Sha256 {
    h: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_bits: u64,
}

impl Sha256 {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    fn new() -> Self {
        Self {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_bits: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_bits = self.total_bits.wrapping_add((data.len() as u64) * 8);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.h;
        for (&wi, &ki) in w.iter().zip(Self::K.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(ki)
                .wrapping_add(wi);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, val) in self.h.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(val);
        }
    }

    fn finalize_hex(mut self) -> String {
        let bits = self.total_bits;
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            for b in &mut self.buf[self.buf_len..] {
                *b = 0;
            }
            let block = self.buf;
            self.compress(&block);
            self.buf = [0u8; 64];
            self.buf_len = 0;
        }
        for b in &mut self.buf[self.buf_len..56] {
            *b = 0;
        }
        self.buf[56..64].copy_from_slice(&bits.to_be_bytes());
        let block = self.buf;
        self.compress(&block);

        let mut out = String::with_capacity(64);
        for word in self.h {
            out.push_str(&format!("{word:08X}"));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_nist_vectors() {
        let mut h_empty = Sha256::new();
        h_empty.update(b"");
        assert_eq!(
            h_empty.finalize_hex(),
            "E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855"
        );
        let mut h_abc = Sha256::new();
        h_abc.update(b"abc");
        assert_eq!(
            h_abc.finalize_hex(),
            "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"
        );
    }

    #[test]
    fn fail_closed_blocks_concurrent_hw_vulkan_and_emergency_stop() {
        let mut snap = LabSafetySnapshot {
            coordinator_dir: None,
            status: CoordinatorStatus::CoordinatorActive,
            graphics_mode: GraphicsExecutionMode::SingleInstanceHwTest,
            policy: LabCoordinatorPolicy {
                max_concurrent_hw_vms: Some(1),
                ..Default::default()
            },
            gui_binary_path: "AetherDroid.exe".into(),
            gui_sha256: Some("AAAA".into()),
            daemon_binary_path: None,
            daemon_sha256: None,
            daemon_checksum_mismatch: false,
            gui_checksum_mismatch: false,
        };

        // 1 hardware VM allowed when 0 running
        assert!(snap
            .evaluate_start_gate(&[GraphicsBackend::Vulkan], 0, 0)
            .is_ok());
        // 2nd concurrent hardware VM MUST fail closed
        assert!(snap
            .evaluate_start_gate(&[GraphicsBackend::Auto], 1, 1)
            .is_err());
        // Software QA VM still permitted when hardware limit is reached
        assert!(snap
            .evaluate_start_gate(&[GraphicsBackend::SwiftShader], 1, 1)
            .is_ok());

        // Safe software QA blocks hardware VMs entirely
        snap.graphics_mode = GraphicsExecutionMode::SafeSoftwareQa;
        assert!(snap
            .evaluate_start_gate(&[GraphicsBackend::Vulkan], 0, 0)
            .is_err());
        assert!(snap
            .evaluate_start_gate(&[GraphicsBackend::SwiftShader], 0, 0)
            .is_ok());

        // Emergency stop blocks everything including software VMs, snapshots & autostart
        snap.policy.emergency_stop = true;
        snap.status = CoordinatorStatus::EmergencyStop;
        assert!(snap.evaluate_autostart_gate().is_err());
        assert!(snap
            .evaluate_start_gate(&[GraphicsBackend::SwiftShader], 0, 0)
            .is_err());
        assert!(snap.evaluate_snapshot_gate().is_err());
    }

    #[test]
    fn stale_daemon_checksum_blocks_autostart_fail_closed() {
        let snap = LabSafetySnapshot {
            coordinator_dir: None,
            status: CoordinatorStatus::CoordinatorActive,
            graphics_mode: GraphicsExecutionMode::SafeSoftwareQa,
            policy: LabCoordinatorPolicy {
                expected_daemon_sha256: Some("1111".into()),
                ..Default::default()
            },
            gui_binary_path: "AetherDroid.exe".into(),
            gui_sha256: Some("AAAA".into()),
            daemon_binary_path: Some("aetherdroidd.exe".into()),
            daemon_sha256: Some("2222".into()),
            daemon_checksum_mismatch: true,
            gui_checksum_mismatch: false,
        };
        assert!(snap.evaluate_autostart_gate().is_err());
        assert!(snap
            .evaluate_start_gate(&[GraphicsBackend::SwiftShader], 0, 0)
            .is_err());
    }

    #[test]
    fn parses_agent1_live_schema_v1_state_and_quarantined_binaries() {
        let state_json = r#"{
            "schema_version": 1,
            "emergency_stop": { "active": false, "reason": null },
            "driver_health_hold": {
                "active": true,
                "reason": "Detected 7 host GPU/crash events"
            },
            "hw_approval_window": null,
            "max_concurrent_software_vms": 1,
            "max_concurrent_hw_vms_default": 1
        }"#;
        let approved_json = r#"{
            "schema_version": 1,
            "aether_runtime_git_rev": "8164c2113b635f74",
            "aether_runtime_emulator_revision": "37.2.10",
            "hw_vulkan_qa_suspended": true,
            "quarantined_stale_binaries": {
                "fa9a36c004197d2d2e5b9401f9b6aab1f6d886a25cc65a655252cf625dbea0fe": "Superseded v0.9.1 AetherDroid.exe"
            }
        }"#;
        let policy = parse_coordinator_policy(state_json, Some(approved_json)).unwrap();
        assert!(!policy.emergency_stop);
        assert!(policy.driver_fault_detected);
        assert_eq!(policy.allow_hw_vulkan, Some(false));
        assert_eq!(
            policy.graphics_mode,
            Some(GraphicsExecutionMode::SafeSoftwareQa)
        );
        assert_eq!(
            policy.runtime_revision.as_deref(),
            Some("37.2.10 (8164c211)")
        );
        assert!(is_quarantined(
            &policy.quarantined_binaries,
            "FA9A36C004197D2D2E5B9401F9B6AAB1F6D886A25CC65A655252CF625DBEA0FE"
        ));
    }
}
