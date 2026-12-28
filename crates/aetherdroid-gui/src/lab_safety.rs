//! Thin GUI safety adapter strictly backed by the canonical `aetherdroid-lab` machine-wide
//! Aether Lab Coordinator (replaces duplicate GUI-local policy/coordinator logic in v0.9.2).

use aetherdroid_core::GraphicsBackend;
use aetherdroid_lab::{
    sha256_file_hex, verify_binary_not_quarantined, GraphicsPolicyMode, LabCoordinator,
    PRIMARY_GPU_RESOURCE,
};
use std::path::{Path, PathBuf};

pub fn backend_uses_host_gpu(g: GraphicsBackend) -> bool {
    !matches!(g, GraphicsBackend::SwiftShader)
}

pub fn short_sha(sha: Option<&str>) -> String {
    match sha {
        Some(s) if s.len() >= 12 => s[..12].to_string(),
        Some(s) if !s.is_empty() => s.to_string(),
        _ => "n/a".into(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphicsExecutionMode {
    SafeSoftwareQa,
    SingleInstanceHwTest,
    ApprovedMultiInstanceHwTest,
    NormalConsumerGaming,
}

impl GraphicsExecutionMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::SafeSoftwareQa => "Safe Software QA",
            Self::SingleInstanceHwTest => "Single-Instance HW Test",
            Self::ApprovedMultiInstanceHwTest => "Approved Multi-Instance HW Test",
            Self::NormalConsumerGaming => "Normal Consumer Gaming",
        }
    }

    pub fn max_hw_vms_default(self) -> usize {
        match self {
            Self::SafeSoftwareQa => 0,
            Self::SingleInstanceHwTest => 1,
            Self::ApprovedMultiInstanceHwTest => 2,
            Self::NormalConsumerGaming => 1,
        }
    }

    pub fn policy_arg(self) -> &'static str {
        match self {
            Self::SafeSoftwareQa => "safe_software_qa",
            Self::SingleInstanceHwTest => "single_instance_hardware_test",
            Self::ApprovedMultiInstanceHwTest => "approved_multi_instance_hardware_test",
            Self::NormalConsumerGaming => "normal_consumer_gaming",
        }
    }
}

impl From<GraphicsPolicyMode> for GraphicsExecutionMode {
    fn from(m: GraphicsPolicyMode) -> Self {
        match m {
            GraphicsPolicyMode::SafeSoftwareQa => Self::SafeSoftwareQa,
            GraphicsPolicyMode::SingleInstanceHardwareTest => Self::SingleInstanceHwTest,
            GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest => {
                Self::ApprovedMultiInstanceHwTest
            }
            GraphicsPolicyMode::NormalConsumerGaming => Self::NormalConsumerGaming,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoordinatorStatus {
    EmergencyStop,
    FailClosedError(String),
    CoordinatorActive,
    #[allow(dead_code)]
    StandaloneConsumer,
}

impl CoordinatorStatus {
    pub fn label(&self) -> &str {
        match self {
            Self::EmergencyStop => "EMERGENCY STOP ACTIVE",
            Self::FailClosedError(_) => "Fail-Closed Safety Hold",
            Self::CoordinatorActive => "Coordinator Active (v2)",
            Self::StandaloneConsumer => "Standalone Consumer",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct LabPolicySummary {
    pub emergency_stop: bool,
    pub driver_fault_detected: bool,
    pub user_gaming_active: bool,
    pub allow_hw_vulkan: Option<bool>,
    pub max_concurrent_vms: Option<usize>,
    pub max_concurrent_hw_vms: Option<usize>,
    pub gpu_reservation_owner: Option<String>,
    pub emergency_reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LabSafetySnapshot {
    pub status: CoordinatorStatus,
    pub graphics_mode: GraphicsExecutionMode,
    pub coordinator_dir: Option<PathBuf>,
    pub policy: LabPolicySummary,
    pub gui_binary_path: String,
    pub gui_sha256: Option<String>,
    pub gui_checksum_mismatch: bool,
    pub daemon_binary_path: Option<String>,
    pub daemon_sha256: Option<String>,
    pub daemon_checksum_mismatch: bool,
}

impl LabSafetySnapshot {
    /// Inspect canonical `aetherdroid-lab` machine-wide coordinator state, verified manifest,
    /// binary SHA-256 quarantine checks, driver-health hold, and active gaming/GPU reservations.
    pub fn inspect(daemon_bin: Option<&Path>) -> Self {
        let gui_exe = std::env::current_exe().ok();
        let gui_binary_path = gui_exe
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "unknown".into());
        let gui_sha256 = gui_exe.as_deref().and_then(|p| sha256_file_hex(p).ok());
        let daemon_binary_path = daemon_bin.map(|p| p.display().to_string());
        let daemon_sha256 = daemon_bin.and_then(|p| sha256_file_hex(p).ok());

        let resolved_policy_mode = GraphicsPolicyMode::resolve_from_env(None)
            .unwrap_or(GraphicsPolicyMode::SafeSoftwareQa);
        let resolved_mode = GraphicsExecutionMode::from(resolved_policy_mode);

        let coord = match LabCoordinator::open_default() {
            Ok(c) => c,
            Err(e) => {
                let msg = format!("Aether Lab Coordinator unavailable (fail-closed): {e}");
                return Self {
                    status: CoordinatorStatus::FailClosedError(msg.clone()),
                    graphics_mode: resolved_mode,
                    coordinator_dir: None,
                    policy: LabPolicySummary::default(),
                    gui_binary_path,
                    gui_sha256,
                    gui_checksum_mismatch: false,
                    daemon_binary_path,
                    daemon_sha256,
                    daemon_checksum_mismatch: false,
                };
            }
        };

        let coordinator_dir = Some(coord.root_dir().to_path_buf());
        let manifest = match coord.load_manifest() {
            Ok(m) => m,
            Err(e) => {
                let msg = format!("Verified manifest check failed (fail-closed): {e}");
                return Self {
                    status: CoordinatorStatus::FailClosedError(msg.clone()),
                    graphics_mode: resolved_mode,
                    coordinator_dir,
                    policy: LabPolicySummary::default(),
                    gui_binary_path,
                    gui_sha256,
                    gui_checksum_mismatch: false,
                    daemon_binary_path,
                    daemon_sha256,
                    daemon_checksum_mismatch: false,
                };
            }
        };

        let gui_checksum_mismatch = gui_exe
            .as_deref()
            .is_some_and(|p| verify_binary_not_quarantined(p, &manifest).is_err());
        let daemon_checksum_mismatch =
            daemon_bin.is_some_and(|p| verify_binary_not_quarantined(p, &manifest).is_err());

        let report = match coord.status() {
            Ok(r) => r,
            Err(e) => {
                let msg = format!("Lab coordinator status query failed (fail-closed): {e}");
                return Self {
                    status: CoordinatorStatus::FailClosedError(msg.clone()),
                    graphics_mode: resolved_mode,
                    coordinator_dir,
                    policy: LabPolicySummary::default(),
                    gui_binary_path,
                    gui_sha256,
                    gui_checksum_mismatch,
                    daemon_binary_path,
                    daemon_sha256,
                    daemon_checksum_mismatch,
                };
            }
        };

        let emergency_stop = report.emergency_stop_active;
        let driver_fault_detected =
            report.driver_hold_blocks_hw_qa || report.state.driver_health_hold.active;
        let user_gaming_active = !report.active_gaming_processes.is_empty();
        let gpu_reservation_owner = report
            .state
            .hardware_reservations
            .get(PRIMARY_GPU_RESOURCE)
            .map(|r| r.agent_id.clone());

        // Read canonical concurrency ceilings directly from `aetherdroid-lab::CoordinatorState` (P2-2).
        let (canonical_max_total, canonical_max_hw) = report
            .state
            .effective_max_concurrent_vms(resolved_policy_mode);
        let policy = LabPolicySummary {
            emergency_stop,
            driver_fault_detected,
            user_gaming_active,
            allow_hw_vulkan: Some(!driver_fault_detected && !user_gaming_active),
            max_concurrent_vms: Some(canonical_max_total),
            max_concurrent_hw_vms: Some(canonical_max_hw),
            gpu_reservation_owner,
            emergency_reason: report.state.emergency_stop.reason.clone(),
        };

        let status = if emergency_stop {
            CoordinatorStatus::EmergencyStop
        } else if gui_checksum_mismatch || daemon_checksum_mismatch {
            CoordinatorStatus::FailClosedError(
                "Quarantined or unverified executable detected by Aether Lab Coordinator".into(),
            )
        } else {
            CoordinatorStatus::CoordinatorActive
        };

        Self {
            status,
            graphics_mode: resolved_mode,
            coordinator_dir,
            policy,
            gui_binary_path,
            gui_sha256,
            gui_checksum_mismatch,
            daemon_binary_path,
            daemon_sha256,
            daemon_checksum_mismatch,
        }
    }

    pub fn active_banner_message(&self) -> Option<(bool, String)> {
        if self.policy.emergency_stop || matches!(self.status, CoordinatorStatus::EmergencyStop) {
            let reason = self
                .policy
                .emergency_reason
                .as_deref()
                .unwrap_or("machine-wide emergency stop is armed");
            return Some((true, format!("EMERGENCY STOP ACTIVE: {reason}")));
        }
        if let CoordinatorStatus::FailClosedError(ref e) = self.status {
            return Some((true, format!("Fail-closed safety hold: {e}")));
        }
        if self.gui_checksum_mismatch || self.daemon_checksum_mismatch {
            return Some((
                true,
                "Executable blocked by Aether Lab Coordinator quarantine/checksum check.".into(),
            ));
        }
        if self.policy.user_gaming_active {
            return Some((
                true,
                "Active user game detected on host — VM launches and snapshots are paused for RX 9070 XT stability."
                    .into(),
            ));
        }
        if self.policy.driver_fault_detected {
            return Some((
                false,
                "RX 9070 XT driver-health hold active: hardware Vulkan QA is gated; Safe Software QA remains available when idle."
                    .into(),
            ));
        }
        if self.graphics_mode == GraphicsExecutionMode::SafeSoftwareQa {
            return Some((
                false,
                "Safe Software QA mode active (SwiftShader / CPU software rendering enforced)."
                    .into(),
            ));
        }
        None
    }

    pub fn evaluate_autostart_gate(&self) -> Result<(), String> {
        if self.policy.emergency_stop || matches!(self.status, CoordinatorStatus::EmergencyStop) {
            return Err(
                "Daemon autostart blocked: Aether Lab Coordinator EMERGENCY STOP is active.".into(),
            );
        }
        if let CoordinatorStatus::FailClosedError(ref e) = self.status {
            return Err(format!("Daemon autostart blocked (fail-closed): {e}"));
        }
        if self.gui_checksum_mismatch {
            return Err(
                "Daemon autostart blocked: GUI binary failed coordinator verification.".into(),
            );
        }
        if self.daemon_checksum_mismatch {
            return Err(
                "Daemon autostart blocked: aetherdroidd.exe failed coordinator verification."
                    .into(),
            );
        }
        Ok(())
    }

    pub fn evaluate_start_gate(
        &self,
        target_backends: &[GraphicsBackend],
        other_running_total: usize,
        other_running_hw: usize,
    ) -> Result<(), String> {
        if self.policy.emergency_stop || matches!(self.status, CoordinatorStatus::EmergencyStop) {
            return Err("Launch blocked: Aether Lab Coordinator EMERGENCY STOP is active.".into());
        }
        if let CoordinatorStatus::FailClosedError(ref e) = self.status {
            return Err(format!("Launch blocked (fail-closed): {e}"));
        }
        if self.gui_checksum_mismatch || self.daemon_checksum_mismatch {
            return Err(
                "Launch blocked: unverified or quarantined executable checksum mismatch.".into(),
            );
        }
        if self.policy.user_gaming_active {
            return Err(
                "Launch blocked: active host game detected — wait until gaming finishes.".into(),
            );
        }
        let max_total = self.policy.max_concurrent_vms.unwrap_or(2);
        if other_running_total + target_backends.len() > max_total {
            return Err(format!(
                "Launch blocked: concurrent VM limit exceeded ({} + {} > max {max_total}).",
                other_running_total,
                target_backends.len()
            ));
        }
        let new_hw = target_backends
            .iter()
            .filter(|b| backend_uses_host_gpu(**b))
            .count();
        if new_hw > 0 {
            if self.graphics_mode == GraphicsExecutionMode::SafeSoftwareQa {
                return Err(
                    "Launch blocked: Safe Software QA mode prohibits hardware GPU/Vulkan VMs."
                        .into(),
                );
            }
            if self.policy.driver_fault_detected || self.policy.allow_hw_vulkan == Some(false) {
                return Err(
                    "Launch blocked: RX 9070 XT driver-health hold prohibits unapproved hardware Vulkan launches."
                        .into(),
                );
            }
            let max_hw = self
                .policy
                .max_concurrent_hw_vms
                .unwrap_or_else(|| self.graphics_mode.max_hw_vms_default());
            if other_running_hw + new_hw > max_hw {
                return Err(format!(
                    "Launch blocked: hardware GPU VM concurrency limit exceeded ({other_running_hw} + {new_hw} > max {max_hw})."
                ));
            }
        }
        Ok(())
    }

    pub fn evaluate_snapshot_gate(&self) -> Result<(), String> {
        if self.policy.emergency_stop || matches!(self.status, CoordinatorStatus::EmergencyStop) {
            return Err(
                "Snapshot blocked: Aether Lab Coordinator EMERGENCY STOP is active.".into(),
            );
        }
        if let CoordinatorStatus::FailClosedError(ref e) = self.status {
            return Err(format!("Snapshot blocked (fail-closed): {e}"));
        }
        if self.gui_checksum_mismatch || self.daemon_checksum_mismatch {
            return Err(
                "Snapshot blocked: unverified or quarantined executable checksum mismatch.".into(),
            );
        }
        if self.policy.user_gaming_active {
            return Err(
                "Snapshot blocked: active host game detected — snapshots paused for host stability."
                    .into(),
            );
        }
        if self.policy.driver_fault_detected {
            return Err("Snapshot blocked: RX 9070 XT driver-health hold active.".into());
        }
        Ok(())
    }
}
