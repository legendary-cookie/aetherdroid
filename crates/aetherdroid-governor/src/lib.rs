//! Intelligent Operating Modes, CPU P/E-core & CCD affinity, Windows working-set
//! memory reclamation, multi-instance capacity planning, and AFK health watchdog.

use aetherdroid_core::{AfkPolicy, CpuAffinityPolicy, OperatingMode};
use serde::{Deserialize, Serialize};
use sysinfo::System;

/// Snapshot of host CPU and RAM resources for resource-aware scheduling.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostResources {
    pub logical_cpus: usize,
    pub total_ram_mb: u64,
    pub available_ram_mb: u64,
    pub cpu_brand: String,
}

impl HostResources {
    pub fn probe() -> Self {
        let mut sys = System::new_all();
        sys.refresh_memory();
        sys.refresh_cpu_all();
        let cpu_brand = sys
            .cpus()
            .first()
            .map(|c| c.brand().to_string())
            .unwrap_or_else(|| "Unknown CPU".to_string());
        Self {
            logical_cpus: sys.cpus().len().max(1),
            total_ram_mb: sys.total_memory() / (1024 * 1024),
            available_ram_mb: sys.available_memory() / (1024 * 1024),
            cpu_brand,
        }
    }

    /// Estimate sustainable simultaneous instance count while honoring host reservations.
    pub fn estimate_max_instances(
        &self,
        per_instance_ram_mb: u32,
        reserved_ram_mb: u32,
        mode: OperatingMode,
    ) -> usize {
        let usable_ram = self.total_ram_mb.saturating_sub(reserved_ram_mb as u64);
        // Eco/AFK/MultiInstance modes reclaim ~25% working set via trimming/ballooning.
        let effective_ram_mb = match mode {
            OperatingMode::Afk | OperatingMode::Eco | OperatingMode::MultiInstance => {
                ((per_instance_ram_mb as f64) * 0.75).max(512.0) as u64
            }
            _ => per_instance_ram_mb.max(512) as u64,
        };
        (usable_ram / effective_ram_mb).max(1) as usize
    }
}

/// Compute a 64-bit Windows process affinity mask for the requested CPU affinity policy.
pub fn compute_affinity_mask(policy: CpuAffinityPolicy, logical_cpus: usize) -> u64 {
    let cpus = logical_cpus.clamp(1, 64);
    let full_mask: u64 = if cpus == 64 {
        u64::MAX
    } else {
        (1u64 << cpus) - 1
    };
    match policy {
        CpuAffinityPolicy::Auto => full_mask,
        CpuAffinityPolicy::ExplicitMask(m) => {
            let masked = m & full_mask;
            if masked == 0 {
                full_mask
            } else {
                masked
            }
        }
        CpuAffinityPolicy::PerformanceCoresOnly => {
            // Lower half of logical CPUs (P-cores on hybrid Intel, CCD0 on dual-CCD AMD)
            let p_count = (cpus / 2).clamp(2.min(cpus), cpus);
            (1u64 << p_count) - 1
        }
        CpuAffinityPolicy::EfficiencyCoresOnly => {
            // Upper half of logical CPUs for background/AFK/Eco workloads
            let half = cpus / 2;
            if half == 0 {
                full_mask
            } else {
                full_mask & !((1u64 << half) - 1)
            }
        }
        CpuAffinityPolicy::SingleCcd => {
            // Keep within first 8 logical threads (or first CCD) to avoid cross-CCD latency
            let ccd = cpus.min(8);
            (1u64 << ccd) - 1
        }
    }
}

#[cfg(windows)]
#[allow(dead_code)]
mod win32 {
    use std::ffi::c_void;

    pub const PROCESS_SET_INFORMATION: u32 = 0x0200;
    pub const PROCESS_SET_QUOTA: u32 = 0x0100;
    pub const PROCESS_QUERY_INFORMATION: u32 = 0x0400;

    pub const HIGH_PRIORITY_CLASS: u32 = 0x0000_0080;
    pub const ABOVE_NORMAL_PRIORITY_CLASS: u32 = 0x0000_8000;
    pub const NORMAL_PRIORITY_CLASS: u32 = 0x0000_0020;
    pub const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
    pub const IDLE_PRIORITY_CLASS: u32 = 0x0000_0040;

    #[link(name = "kernel32")]
    extern "system" {
        pub fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        pub fn CloseHandle(handle: *mut c_void) -> i32;
        pub fn SetPriorityClass(process: *mut c_void, priority_class: u32) -> i32;
        pub fn SetProcessAffinityMask(process: *mut c_void, mask: usize) -> i32;
        pub fn K32EmptyWorkingSet(process: *mut c_void) -> i32;
    }
}

/// Result of applying a governor policy to a live OS process.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GovernorApplyResult {
    pub pid: u32,
    pub priority_applied: bool,
    pub affinity_mask: u64,
    pub affinity_applied: bool,
    pub working_set_trimmed: bool,
}

/// Apply operating mode priority, CPU affinity, and optional working-set RAM trimming to a live PID.
pub fn apply_to_process(
    pid: u32,
    mode: OperatingMode,
    affinity_policy: CpuAffinityPolicy,
    trim_memory: bool,
) -> GovernorApplyResult {
    let host = HostResources::probe();
    let mask = compute_affinity_mask(affinity_policy, host.logical_cpus);

    #[cfg(windows)]
    unsafe {
        let handle = win32::OpenProcess(
            win32::PROCESS_SET_INFORMATION
                | win32::PROCESS_SET_QUOTA
                | win32::PROCESS_QUERY_INFORMATION,
            0,
            pid,
        );
        if handle.is_null() {
            return GovernorApplyResult {
                pid,
                priority_applied: false,
                affinity_mask: mask,
                affinity_applied: false,
                working_set_trimmed: false,
            };
        }

        let prio_class = match mode {
            OperatingMode::Performance => win32::HIGH_PRIORITY_CLASS,
            OperatingMode::Balanced | OperatingMode::Custom => win32::NORMAL_PRIORITY_CLASS,
            OperatingMode::MultiInstance => win32::BELOW_NORMAL_PRIORITY_CLASS,
            OperatingMode::Eco | OperatingMode::Afk => win32::IDLE_PRIORITY_CLASS,
        };
        let priority_applied = win32::SetPriorityClass(handle, prio_class) != 0;
        let affinity_applied = win32::SetProcessAffinityMask(handle, mask as usize) != 0;
        let working_set_trimmed = if trim_memory {
            win32::K32EmptyWorkingSet(handle) != 0
        } else {
            false
        };
        win32::CloseHandle(handle);

        GovernorApplyResult {
            pid,
            priority_applied,
            affinity_mask: mask,
            affinity_applied,
            working_set_trimmed,
        }
    }

    #[cfg(not(windows))]
    {
        let _ = (mode, trim_memory);
        GovernorApplyResult {
            pid,
            priority_applied: false,
            affinity_mask: mask,
            affinity_applied: false,
            working_set_trimmed: false,
        }
    }
}

/// Tracks crash-recovery attempts and exponential backoff for AFK & long-duration workloads.
#[derive(Debug, Clone, Default)]
pub struct RecoveryWatchdog {
    pub attempts: u32,
}

impl RecoveryWatchdog {
    /// Returns `Some(delay_secs)` if another recovery attempt is allowed, or `None` if exhausted.
    pub fn next_backoff(&mut self, policy: &AfkPolicy) -> Option<u64> {
        if !policy.auto_recover_on_crash || self.attempts >= policy.max_recovery_attempts {
            return None;
        }
        let exp = 1u64.checked_shl(self.attempts.min(5)).unwrap_or(32);
        let delay = policy.recovery_backoff_secs.saturating_mul(exp).min(300);
        self.attempts += 1;
        Some(delay)
    }

    pub fn reset(&mut self) {
        self.attempts = 0;
    }
}

/// Scheduling optimization target for automatic multi-instance resource allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SchedulingGoal {
    /// Prioritize high FPS and low latency per instance (4 vCPU, 4 GB RAM).
    MaxPerformance,
    /// Balance gaming & multi-instance headroom (2–4 vCPU, 2–3 GB RAM).
    #[default]
    Balanced,
    /// Maximize sustainable simultaneous instance count (1–2 vCPU, 1.5–2 GB RAM, headless AFK).
    MaxDensity,
}

/// Separated multi-process resource profile (Daemon vs VM vs Host, distinguishing RSS & virtual/commit).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessSample {
    pub label: String,
    pub pid: u32,
    pub rss_mb: f64,
    pub virtual_commit_mb: f64,
    pub cpu_percent: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemProfileSnapshot {
    pub daemon: ProcessSample,
    pub emulator_vms: Vec<ProcessSample>,
    pub total_vm_rss_mb: f64,
    pub total_vm_commit_mb: f64,
    pub host_total_ram_mb: u64,
    pub host_used_ram_mb: u64,
    pub host_available_ram_mb: u64,
    pub scheduling_goal: SchedulingGoal,
    pub recommended_per_instance_ram_mb: u32,
    pub recommended_per_instance_vcpus: u32,
    pub estimated_max_sustainable_instances: usize,
}

/// Sample separated Daemon, Android VM (`qemu-system-*` / `emulator*`), and Host resource metrics.
pub fn sample_system_profile(daemon_pid: u32, target_instances: usize) -> SystemProfileSnapshot {
    sample_system_profile_with_goal(daemon_pid, target_instances, SchedulingGoal::Balanced)
}

pub fn sample_system_profile_with_goal(
    daemon_pid: u32,
    target_instances: usize,
    goal: SchedulingGoal,
) -> SystemProfileSnapshot {
    let mut sys = System::new_all();
    sys.refresh_memory();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);

    let daemon = sys
        .process(sysinfo::Pid::from_u32(daemon_pid))
        .map(|p| ProcessSample {
            label: "aetherdroidd".into(),
            pid: daemon_pid,
            rss_mb: (p.memory() as f64 / (1024.0 * 1024.0) * 100.0).round() / 100.0,
            virtual_commit_mb: (p.virtual_memory() as f64 / (1024.0 * 1024.0) * 100.0).round()
                / 100.0,
            cpu_percent: p.cpu_usage(),
        })
        .unwrap_or(ProcessSample {
            label: "aetherdroidd".into(),
            pid: daemon_pid,
            rss_mb: 0.0,
            virtual_commit_mb: 0.0,
            cpu_percent: 0.0,
        });

    let mut emulator_vms = Vec::new();
    let mut total_vm_rss_mb = 0.0;
    let mut total_vm_commit_mb = 0.0;
    for (pid, p) in sys.processes() {
        let name = p.name().to_string_lossy().to_ascii_lowercase();
        if name.contains("aether-vm") || name.contains("qemu-system") || name.contains("emulator") {
            let rss = (p.memory() as f64 / (1024.0 * 1024.0) * 100.0).round() / 100.0;
            let vmem = (p.virtual_memory() as f64 / (1024.0 * 1024.0) * 100.0).round() / 100.0;
            total_vm_rss_mb += rss;
            total_vm_commit_mb += vmem;
            emulator_vms.push(ProcessSample {
                label: p.name().to_string_lossy().to_string(),
                pid: pid.as_u32(),
                rss_mb: rss,
                virtual_commit_mb: vmem,
                cpu_percent: p.cpu_usage(),
            });
        }
    }

    let total_mb = sys.total_memory() / (1024 * 1024);
    let avail_mb = sys.available_memory() / (1024 * 1024);
    let used_mb = total_mb.saturating_sub(avail_mb);
    let count = target_instances.max(1) as u64;
    let usable_for_vms = total_mb.saturating_sub(6144);
    let logical = sys.cpus().len().max(2) as u32;

    let (rec_ram, rec_vcpus, est_per_vm_host_mb) = match goal {
        SchedulingGoal::MaxPerformance => (
            (usable_for_vms / count).clamp(3072, 6144) as u32,
            ((logical.saturating_sub(2)) / count as u32).clamp(2, 6),
            4800u64,
        ),
        SchedulingGoal::Balanced => (
            (usable_for_vms / count).clamp(2048, 4096) as u32,
            ((logical.saturating_sub(2)) / count as u32).clamp(1, 4),
            3200u64,
        ),
        SchedulingGoal::MaxDensity => (
            (usable_for_vms / count).clamp(1536, 2048) as u32,
            ((logical.saturating_sub(2)) / count as u32).clamp(1, 2),
            2400u64,
        ),
    };
    let max_sustainable = (usable_for_vms / est_per_vm_host_mb).max(1) as usize;

    SystemProfileSnapshot {
        daemon,
        emulator_vms,
        total_vm_rss_mb: (total_vm_rss_mb * 100.0).round() / 100.0,
        total_vm_commit_mb: (total_vm_commit_mb * 100.0).round() / 100.0,
        host_total_ram_mb: total_mb,
        host_used_ram_mb: used_mb,
        host_available_ram_mb: avail_mb,
        scheduling_goal: goal,
        recommended_per_instance_ram_mb: rec_ram,
        recommended_per_instance_vcpus: rec_vcpus,
        estimated_max_sustainable_instances: max_sustainable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn affinity_masks_partition_cores_correctly() {
        assert_eq!(compute_affinity_mask(CpuAffinityPolicy::Auto, 16), 0xFFFF);
        assert_eq!(
            compute_affinity_mask(CpuAffinityPolicy::PerformanceCoresOnly, 16),
            0x00FF
        );
        assert_eq!(
            compute_affinity_mask(CpuAffinityPolicy::EfficiencyCoresOnly, 16),
            0xFF00
        );
        assert_eq!(
            compute_affinity_mask(CpuAffinityPolicy::SingleCcd, 16),
            0x00FF
        );
    }

    #[test]
    fn watchdog_respects_max_attempts_and_backoff() {
        let mut wd = RecoveryWatchdog::default();
        let policy = AfkPolicy {
            max_recovery_attempts: 3,
            recovery_backoff_secs: 5,
            ..Default::default()
        };

        assert_eq!(wd.next_backoff(&policy), Some(5));
        assert_eq!(wd.next_backoff(&policy), Some(10));
        assert_eq!(wd.next_backoff(&policy), Some(20));
        assert_eq!(wd.next_backoff(&policy), None);
        wd.reset();
        assert_eq!(wd.next_backoff(&policy), Some(5));
    }

    #[cfg(windows)]
    #[test]
    fn governor_can_apply_to_current_process() {
        let pid = std::process::id();
        let res = apply_to_process(pid, OperatingMode::Balanced, CpuAffinityPolicy::Auto, false);
        assert!(res.priority_applied);
        assert!(res.affinity_applied);
    }
}
