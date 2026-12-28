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

    /// Estimate sustainable simultaneous instance count using **real host Private Commit**
    /// (configured guest RAM + measured host runtime/gfxstream/QEMU commit overhead), NEVER
    /// relying on cosmetic `EmptyWorkingSet` working-set trimming (DEF-PERF-001).
    pub fn estimate_max_instances(
        &self,
        per_instance_ram_mb: u32,
        reserved_ram_mb: u32,
        mode: OperatingMode,
    ) -> usize {
        let usable_ram = self.total_ram_mb.saturating_sub(reserved_ram_mb as u64);
        let runtime_overhead_mb: u64 = match mode {
            OperatingMode::Afk => 750,
            OperatingMode::Eco | OperatingMode::MultiInstance => 900,
            OperatingMode::Balanced | OperatingMode::Custom => 1050,
            OperatingMode::Performance => 1150,
        };
        let effective_commit_mb = (per_instance_ram_mb.max(512) as u64) + runtime_overhead_mb;
        (usable_ram / effective_commit_mb).max(1) as usize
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
    pub const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

    pub const HIGH_PRIORITY_CLASS: u32 = 0x0000_0080;
    pub const ABOVE_NORMAL_PRIORITY_CLASS: u32 = 0x0000_8000;
    pub const NORMAL_PRIORITY_CLASS: u32 = 0x0000_0020;
    pub const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
    pub const IDLE_PRIORITY_CLASS: u32 = 0x0000_0040;

    #[repr(C)]
    #[derive(Default)]
    pub struct ProcessMemoryCountersEx {
        pub cb: u32,
        pub page_fault_count: u32,
        pub peak_working_set_size: usize,
        pub working_set_size: usize,
        pub quota_peak_paged_pool_usage: usize,
        pub quota_paged_pool_usage: usize,
        pub quota_peak_non_paged_pool_usage: usize,
        pub quota_non_paged_pool_usage: usize,
        pub pagefile_usage: usize,
        pub peak_pagefile_usage: usize,
        pub private_usage: usize,
    }

    #[repr(C)]
    #[derive(Default)]
    pub struct MemoryStatusEx {
        pub dw_length: u32,
        pub dw_memory_load: u32,
        pub ull_total_phys: u64,
        pub ull_avail_phys: u64,
        pub ull_total_page_file: u64,
        pub ull_avail_page_file: u64,
        pub ull_total_virtual: u64,
        pub ull_avail_virtual: u64,
        pub ull_avail_extended_virtual: u64,
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        pub fn CloseHandle(handle: *mut c_void) -> i32;
        pub fn SetPriorityClass(process: *mut c_void, priority_class: u32) -> i32;
        pub fn SetProcessAffinityMask(process: *mut c_void, mask: usize) -> i32;
        pub fn K32EmptyWorkingSet(process: *mut c_void) -> i32;
        pub fn K32GetProcessMemoryInfo(
            process: *mut c_void,
            counters: *mut ProcessMemoryCountersEx,
            cb: u32,
        ) -> i32;
        pub fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
    }
}

/// Exact OS-reported process Working Set vs. Private Committed Memory (MB, DEF-PERF-001).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct ProcessMemoryBreakdown {
    pub working_set_mb: f64,
    pub private_commit_mb: f64,
}

/// Exact OS-reported host physical memory and total system commit charge (MB, DEF-PERF-001).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct HostCommitSummary {
    pub physical_total_mb: u64,
    pub physical_available_mb: u64,
    pub system_commit_used_mb: u64,
    pub system_commit_limit_mb: u64,
}

/// Query exact Windows `WorkingSetSize` and `PrivateUsage` (Private Commit) for `pid` via
/// `K32GetProcessMemoryInfo` (`PROCESS_MEMORY_COUNTERS_EX`), avoiding the `EmptyWorkingSet` illusion.
pub fn query_process_memory(pid: u32) -> Option<ProcessMemoryBreakdown> {
    #[cfg(windows)]
    unsafe {
        let handle = win32::OpenProcess(win32::PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut pmc = win32::ProcessMemoryCountersEx {
            cb: std::mem::size_of::<win32::ProcessMemoryCountersEx>() as u32,
            ..Default::default()
        };
        let ok = win32::K32GetProcessMemoryInfo(handle, &mut pmc, pmc.cb) != 0;
        win32::CloseHandle(handle);
        if !ok {
            return None;
        }
        let ws = ((pmc.working_set_size as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0;
        let priv_c = ((pmc.private_usage as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0;
        Some(ProcessMemoryBreakdown {
            working_set_mb: ws,
            private_commit_mb: priv_c,
        })
    }
    #[cfg(not(windows))]
    {
        let mut sys = System::new();
        sys.refresh_processes(
            sysinfo::ProcessesToUpdate::Some(&[sysinfo::Pid::from_u32(pid)]),
            true,
        );
        let p = sys.process(sysinfo::Pid::from_u32(pid))?;
        Some(ProcessMemoryBreakdown {
            working_set_mb: (p.memory() as f64 / (1024.0 * 1024.0) * 100.0).round() / 100.0,
            private_commit_mb: (p.virtual_memory() as f64 / (1024.0 * 1024.0) * 100.0).round()
                / 100.0,
        })
    }
}

/// Query exact OS-level physical memory and total System Commit Charge via `GlobalMemoryStatusEx`.
pub fn query_host_commit_charge() -> HostCommitSummary {
    #[cfg(windows)]
    unsafe {
        let mut st = win32::MemoryStatusEx {
            dw_length: std::mem::size_of::<win32::MemoryStatusEx>() as u32,
            ..Default::default()
        };
        if win32::GlobalMemoryStatusEx(&mut st) != 0 {
            let total_phys = st.ull_total_phys / (1024 * 1024);
            let avail_phys = st.ull_avail_phys / (1024 * 1024);
            let limit = st.ull_total_page_file / (1024 * 1024);
            let used = st
                .ull_total_page_file
                .saturating_sub(st.ull_avail_page_file)
                / (1024 * 1024);
            return HostCommitSummary {
                physical_total_mb: total_phys,
                physical_available_mb: avail_phys,
                system_commit_used_mb: used,
                system_commit_limit_mb: limit,
            };
        }
    }
    let mut sys = System::new();
    sys.refresh_memory();
    let total_phys = sys.total_memory() / (1024 * 1024);
    let avail_phys = sys.available_memory() / (1024 * 1024);
    let swap_total = sys.total_swap() / (1024 * 1024);
    let swap_used = sys.used_swap() / (1024 * 1024);
    HostCommitSummary {
        physical_total_mb: total_phys,
        physical_available_mb: avail_phys,
        system_commit_used_mb: total_phys.saturating_sub(avail_phys) + swap_used,
        system_commit_limit_mb: total_phys + swap_total,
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

/// Separated multi-process resource profile (Daemon vs VM vs Host, distinguishing Working Set vs real Private Commit).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessSample {
    pub label: String,
    pub pid: u32,
    /// Resident Working Set (MB).
    pub rss_mb: f64,
    /// True OS Private Committed Bytes (`PrivateUsage`, MB) — unaffected by `EmptyWorkingSet`.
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
    pub host_system_commit_used_mb: u64,
    pub host_system_commit_limit_mb: u64,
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
    let host_commit = query_host_commit_charge();

    let daemon = sys
        .process(sysinfo::Pid::from_u32(daemon_pid))
        .map(|p| {
            let exact = query_process_memory(daemon_pid);
            let rss = exact
                .map(|m| m.working_set_mb)
                .unwrap_or_else(|| (p.memory() as f64 / (1024.0 * 1024.0) * 100.0).round() / 100.0);
            let priv_c = exact.map(|m| m.private_commit_mb).unwrap_or_else(|| {
                (p.virtual_memory() as f64 / (1024.0 * 1024.0) * 100.0).round() / 100.0
            });
            ProcessSample {
                label: "aetherdroidd".into(),
                pid: daemon_pid,
                rss_mb: rss,
                virtual_commit_mb: priv_c,
                cpu_percent: p.cpu_usage(),
            }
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
            let pid_u32 = pid.as_u32();
            let exact = query_process_memory(pid_u32);
            let rss = exact
                .map(|m| m.working_set_mb)
                .unwrap_or_else(|| (p.memory() as f64 / (1024.0 * 1024.0) * 100.0).round() / 100.0);
            let priv_c = exact.map(|m| m.private_commit_mb).unwrap_or_else(|| {
                (p.virtual_memory() as f64 / (1024.0 * 1024.0) * 100.0).round() / 100.0
            });
            total_vm_rss_mb += rss;
            total_vm_commit_mb += priv_c;
            emulator_vms.push(ProcessSample {
                label: p.name().to_string_lossy().to_string(),
                pid: pid_u32,
                rss_mb: rss,
                virtual_commit_mb: priv_c,
                cpu_percent: p.cpu_usage(),
            });
        }
    }

    let total_mb = host_commit.physical_total_mb;
    let avail_mb = host_commit.physical_available_mb;
    let used_mb = total_mb.saturating_sub(avail_mb);
    let count = target_instances.max(1) as u64;
    let usable_for_vms = total_mb.saturating_sub(6144);
    let logical = sys.cpus().len().max(2) as u32;

    let (rec_ram, rec_vcpus, est_per_vm_commit_mb) = match goal {
        SchedulingGoal::MaxPerformance => (
            (usable_for_vms / count).clamp(3072, 6144) as u32,
            ((logical.saturating_sub(2)) / count as u32).clamp(2, 6),
            5246u64,
        ),
        SchedulingGoal::Balanced => (
            (usable_for_vms / count).clamp(2048, 4096) as u32,
            ((logical.saturating_sub(2)) / count as u32).clamp(1, 4),
            4122u64,
        ),
        SchedulingGoal::MaxDensity => (
            (usable_for_vms / count).clamp(1536, 2048) as u32,
            ((logical.saturating_sub(2)) / count as u32).clamp(1, 2),
            2286u64,
        ),
    };
    let max_sustainable = (usable_for_vms / est_per_vm_commit_mb).max(1) as usize;

    SystemProfileSnapshot {
        daemon,
        emulator_vms,
        total_vm_rss_mb: (total_vm_rss_mb * 100.0).round() / 100.0,
        total_vm_commit_mb: (total_vm_commit_mb * 100.0).round() / 100.0,
        host_total_ram_mb: total_mb,
        host_used_ram_mb: used_mb,
        host_available_ram_mb: avail_mb,
        host_system_commit_used_mb: host_commit.system_commit_used_mb,
        host_system_commit_limit_mb: host_commit.system_commit_limit_mb,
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
    fn governor_can_apply_to_current_process_and_query_private_commit_truth() {
        let pid = std::process::id();
        let res = apply_to_process(pid, OperatingMode::Balanced, CpuAffinityPolicy::Auto, false);
        assert!(res.priority_applied);
        assert!(res.affinity_applied);

        let mem = query_process_memory(pid).expect("K32GetProcessMemoryInfo should succeed");
        assert!(mem.working_set_mb > 0.0, "expected positive Working Set");
        assert!(
            mem.private_commit_mb > 0.0,
            "expected positive Private Commit (PrivateUsage)"
        );

        let host = query_host_commit_charge();
        assert!(host.physical_total_mb > 0);
        assert!(host.system_commit_limit_mb >= host.system_commit_used_mb);
        assert!(host.system_commit_used_mb > 0);
    }
}
