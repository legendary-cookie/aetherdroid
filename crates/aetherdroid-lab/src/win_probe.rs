//! Pure-Rust Windows host probes, OS-level cross-process file locking (`LockFileEx`),
//! Vulkan loader version verification, active gaming guard, loaded-DLL software isolation audit,
//! and read-only Windows Event Log driver/freeze health scanning.

use crate::{LabError, Result};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObservedProcess {
    pub pid: u32,
    pub name: String,
    pub start_time_unix: u64,
    pub memory_mb: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessDllAudit {
    pub pid: u32,
    pub alive: bool,
    pub software_vulkan_dlls_loaded: Vec<String>,
    pub blocked_hw_vulkan_dlls_loaded: Vec<String>,
    pub total_modules_inspected: usize,
    pub passed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriverEventRecord {
    pub log_name: String,
    pub provider: String,
    pub event_id: u32,
    pub level: String,
    pub time_created_utc: String,
    pub summary: String,
}

/// Known active user game process stems (case-insensitive, without `.exe`).
const GAMING_PROCESS_STEMS: &[&str] = &[
    "robloxplayerbeta",
    "genshinimpact",
    "starrail",
    "zenlesszonezero",
    "wutheringwaves",
    "client-win64-shipping",
    "valorant-win64-shipping",
    "cs2",
    "dota2",
    "league of legends",
    "eldenring",
    "cyberpunk2077",
    "helldivers2",
    "monsterhunterworld",
    "monsterhunterwilds",
    "fortniteclient-win64-shipping",
    "minecraft.windows",
    "overwatch",
    "r5apex",
    "bg3",
    "bg3_dx11",
    "destiny2",
    "warframe.x64",
    "tslgame",
    "palworld-win64-shipping",
    "b1-win64-shipping",
    "honkai",
    "nikke",
    "bluearchive",
];

/// Emulator VM process stems managed or monitored for concurrent host-GPU contention.
const AETHER_VM_PROCESS_STEMS: &[&str] = &[
    "aether-vm-x86_64",
    "qemu-system-x86_64",
    "qemu-system-x86_64-headless",
    "emulator",
];

const THIRD_PARTY_EMULATOR_STEMS: &[&str] =
    &["mumunxdevice", "ld9boxheadless", "hd-player", "noxvmhandle"];

fn normalize_proc_stem(name: &str) -> String {
    let lower = name.trim().to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
}

/// Detect currently running user games so automated QA, snapshots, GPU teardowns, and
/// multi-instance benchmarks never interrupt the user's gameplay.
pub fn detect_active_gaming_processes() -> Vec<ObservedProcess> {
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_memory(),
    );
    let mut out = Vec::new();
    for (pid, proc_) in sys.processes() {
        let raw_name = proc_.name().to_string_lossy().to_string();
        let stem = normalize_proc_stem(&raw_name);
        if GAMING_PROCESS_STEMS.contains(&stem.as_str()) {
            out.push(ObservedProcess {
                pid: pid.as_u32(),
                name: raw_name,
                start_time_unix: proc_.start_time(),
                memory_mb: proc_.memory() / (1024 * 1024),
            });
        }
    }
    out.sort_by_key(|p| p.pid);
    out
}

/// Detect running Aether/QEMU emulator VMs and (separately) third-party emulator VMs.
pub fn detect_running_emulator_vms() -> (Vec<ObservedProcess>, Vec<ObservedProcess>) {
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_memory(),
    );
    let mut aether_vms = Vec::new();
    let mut third_party = Vec::new();
    for (pid, proc_) in sys.processes() {
        let raw_name = proc_.name().to_string_lossy().to_string();
        let stem = normalize_proc_stem(&raw_name);
        let item = ObservedProcess {
            pid: pid.as_u32(),
            name: raw_name,
            start_time_unix: proc_.start_time(),
            memory_mb: proc_.memory() / (1024 * 1024),
        };
        if AETHER_VM_PROCESS_STEMS.contains(&stem.as_str()) {
            aether_vms.push(item);
        } else if THIRD_PARTY_EMULATOR_STEMS.contains(&stem.as_str()) {
            third_party.push(item);
        }
    }
    aether_vms.sort_by_key(|p| p.pid);
    third_party.sort_by_key(|p| p.pid);
    (aether_vms, third_party)
}

/// Return `(alive, start_time_unix)` for a specific PID without touching any other process.
pub fn query_process_identity(pid: u32) -> Option<ObservedProcess> {
    if pid == 0 {
        return None;
    }
    let mut sys = System::new();
    let target = Pid::from_u32(pid);
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[target]),
        true,
        ProcessRefreshKind::nothing()
            .with_memory()
            .with_exe(UpdateKind::OnlyIfNotSet),
    );
    let p = sys.process(target)?;
    Some(ObservedProcess {
        pid,
        name: p.name().to_string_lossy().to_string(),
        start_time_unix: p.start_time(),
        memory_mb: p.memory() / (1024 * 1024),
    })
}

/// Verify whether a previously recorded `(pid, start_time_unix)` is still the SAME live process.
pub fn is_same_live_process(pid: u32, expected_start_time_unix: u64) -> bool {
    match query_process_identity(pid) {
        Some(obs) => {
            if expected_start_time_unix == 0 {
                true
            } else {
                obs.start_time_unix.abs_diff(expected_start_time_unix) <= 2
            }
        }
        None => false,
    }
}

/// Terminate ONLY a process whose PID AND creation timestamp match the caller's owned lease record.
/// Refuses to terminate PID 0, the current process, or any recycled PID with a mismatched start time.
pub fn terminate_owned_process(pid: u32, expected_start_time_unix: u64) -> Result<bool> {
    if pid == 0 || pid == std::process::id() {
        return Err(LabError::SafetyBlocked(format!(
            "refusing to terminate protected/self PID {pid}"
        )));
    }
    let Some(obs) = query_process_identity(pid) else {
        return Ok(false); // Already exited cleanly
    };
    if expected_start_time_unix == 0 || obs.start_time_unix.abs_diff(expected_start_time_unix) > 2 {
        return Err(LabError::SafetyBlocked(format!(
            "refusing to terminate PID {pid} ({}): start_time {} != owned lease start_time {} (possible PID reuse)",
            obs.name, obs.start_time_unix, expected_start_time_unix
        )));
    }
    let stem = normalize_proc_stem(&obs.name);
    if GAMING_PROCESS_STEMS.contains(&stem.as_str()) {
        return Err(LabError::SafetyBlocked(format!(
            "refusing to terminate user game process {} (PID {pid})",
            obs.name
        )));
    }

    let mut sys = System::new();
    let target = Pid::from_u32(pid);
    sys.refresh_processes(ProcessesToUpdate::Some(&[target]), true);
    if let Some(proc_) = sys.process(target) {
        let killed = proc_.kill();
        return Ok(killed);
    }
    Ok(false)
}

/// Sample real host CPU percentage and physical memory availability via `sysinfo`.
pub fn sample_host_compute_headroom() -> (f32, u64, u64) {
    let mut sys = System::new();
    sys.refresh_memory();
    sys.refresh_cpu_usage();
    std::thread::sleep(Duration::from_millis(120));
    sys.refresh_cpu_usage();
    let cpu_pct = sys.global_cpu_usage();
    let avail_mb = sys.available_memory() / (1024 * 1024);
    let total_mb = sys.total_memory() / (1024 * 1024);
    (cpu_pct, avail_mb, total_mb)
}

/// Parse a dotted version string like `"1.4.363.0"` into `(major, minor, patch)`.
pub fn parse_version_tuple(version: &str) -> Option<[u32; 3]> {
    let nums: Vec<u32> = version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<u32>().ok())
        .collect();
    if nums.len() >= 3 {
        Some([nums[0], nums[1], nums[2]])
    } else {
        None
    }
}

/// Query the host Vulkan loader (`C:\Windows\System32\vulkan-1.dll`) FileVersion in pure Rust.
#[cfg(windows)]
pub fn query_host_vulkan_loader_version() -> Option<String> {
    query_file_version_win32(Path::new(r"C:\Windows\System32\vulkan-1.dll"))
}

#[cfg(not(windows))]
pub fn query_host_vulkan_loader_version() -> Option<String> {
    None
}

#[cfg(windows)]
fn query_file_version_win32(path: &Path) -> Option<String> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    #[repr(C)]
    struct VsFixedFileInfo {
        dw_signature: u32,
        dw_struc_version: u32,
        dw_file_version_ms: u32,
        dw_file_version_ls: u32,
        dw_product_version_ms: u32,
        dw_product_version_ls: u32,
        dw_file_flags_mask: u32,
        dw_file_flags: u32,
        dw_file_os: u32,
        dw_file_type: u32,
        dw_file_subtype: u32,
        dw_file_date_ms: u32,
        dw_file_date_ls: u32,
    }

    #[link(name = "version")]
    extern "system" {
        fn GetFileVersionInfoSizeW(lptstr_filename: *const u16, lpdw_handle: *mut u32) -> u32;
        fn GetFileVersionInfoW(
            lptstr_filename: *const u16,
            dw_handle: u32,
            dw_len: u32,
            lp_data: *mut c_void,
        ) -> i32;
        fn VerQueryValueW(
            p_block: *const c_void,
            lp_sub_block: *const u16,
            lplp_buffer: *mut *const c_void,
            pu_len: *mut u32,
        ) -> i32;
    }

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut handle = 0u32;
    let size = unsafe { GetFileVersionInfoSizeW(wide.as_ptr(), &mut handle) };
    if size == 0 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    let ok = unsafe {
        GetFileVersionInfoW(wide.as_ptr(), handle, size, buf.as_mut_ptr() as *mut c_void)
    };
    if ok == 0 {
        return None;
    }
    let root_sub: [u16; 2] = [b'\\' as u16, 0];
    let mut info_ptr: *const c_void = std::ptr::null();
    let mut info_len = 0u32;
    let qok = unsafe {
        VerQueryValueW(
            buf.as_ptr() as *const c_void,
            root_sub.as_ptr(),
            &mut info_ptr,
            &mut info_len,
        )
    };
    if qok == 0
        || info_ptr.is_null()
        || (info_len as usize) < std::mem::size_of::<VsFixedFileInfo>()
    {
        return None;
    }
    let info = unsafe { &*(info_ptr as *const VsFixedFileInfo) };
    let major = (info.dw_file_version_ms >> 16) & 0xFFFF;
    let minor = info.dw_file_version_ms & 0xFFFF;
    let patch = (info.dw_file_version_ls >> 16) & 0xFFFF;
    let build = info.dw_file_version_ls & 0xFFFF;
    Some(format!("{major}.{minor}.{patch}.{build}"))
}

/// Enumerate all loaded DLL module basenames of a live Windows process using pure Win32 Toolhelp32.
#[cfg(windows)]
pub fn list_process_loaded_modules(pid: u32) -> Result<Vec<String>> {
    use std::ffi::c_void;

    const TH32CS_SNAPMODULE: u32 = 0x0000_0008;
    const TH32CS_SNAPMODULE32: u32 = 0x0000_0010;
    const MAX_MODULE_NAME32: usize = 255;
    const MAX_PATH: usize = 260;
    const INVALID_HANDLE_VALUE: *mut c_void = (-1isize) as *mut c_void;

    #[repr(C)]
    struct ModuleEntry32W {
        dw_size: u32,
        th32_module_id: u32,
        th32_process_id: u32,
        glblcnt_usage: u32,
        proccnt_usage: u32,
        mod_base_addr: *mut u8,
        mod_base_size: u32,
        h_module: *mut c_void,
        sz_module: [u16; MAX_MODULE_NAME32 + 1],
        sz_exe_path: [u16; MAX_PATH],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
        fn Module32FirstW(snapshot: *mut c_void, entry: *mut ModuleEntry32W) -> i32;
        fn Module32NextW(snapshot: *mut c_void, entry: *mut ModuleEntry32W) -> i32;
        fn CloseHandle(h: *mut c_void) -> i32;
    }

    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) };
    if snap.is_null() || snap == INVALID_HANDLE_VALUE {
        return Err(LabError::Io(std::io::Error::last_os_error()));
    }

    let mut modules = Vec::new();
    let mut entry = ModuleEntry32W {
        dw_size: std::mem::size_of::<ModuleEntry32W>() as u32,
        th32_module_id: 0,
        th32_process_id: 0,
        glblcnt_usage: 0,
        proccnt_usage: 0,
        mod_base_addr: std::ptr::null_mut(),
        mod_base_size: 0,
        h_module: std::ptr::null_mut(),
        sz_module: [0u16; MAX_MODULE_NAME32 + 1],
        sz_exe_path: [0u16; MAX_PATH],
    };

    unsafe {
        if Module32FirstW(snap, &mut entry) != 0 {
            loop {
                let end = entry
                    .sz_module
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.sz_module.len());
                modules.push(String::from_utf16_lossy(&entry.sz_module[..end]));
                entry.dw_size = std::mem::size_of::<ModuleEntry32W>() as u32;
                if Module32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    Ok(modules)
}

#[cfg(not(windows))]
pub fn list_process_loaded_modules(_pid: u32) -> Result<Vec<String>> {
    Ok(Vec::new())
}

/// Inspect a running process's actually loaded DLLs to PROVE no hardware GPU Vulkan/OpenGL ICD
/// (`amdvlk64.dll`, `nvoglv64.dll`, `igvk64.dll`, etc.) was loaded in `SafeSoftwareQa` mode.
pub fn verify_process_no_hw_vulkan(pid: u32, blocked_dlls: &[String]) -> ProcessDllAudit {
    let alive = query_process_identity(pid).is_some();
    if !alive {
        return ProcessDllAudit {
            pid,
            alive: false,
            software_vulkan_dlls_loaded: Vec::new(),
            blocked_hw_vulkan_dlls_loaded: Vec::new(),
            total_modules_inspected: 0,
            passed: false,
        };
    }
    match list_process_loaded_modules(pid) {
        Ok(mods) => {
            let sw_names = [
                "libvulkan_lvp.dll",
                "vk_swiftshader.dll",
                "libglesv2.dll",
                "libegl.dll",
            ];
            let mut sw_loaded = Vec::new();
            let mut blocked_loaded = Vec::new();
            for m in &mods {
                let low = m.to_ascii_lowercase();
                if sw_names.contains(&low.as_str()) {
                    sw_loaded.push(m.clone());
                }
                if blocked_dlls.iter().any(|b| b.eq_ignore_ascii_case(&low)) {
                    blocked_loaded.push(m.clone());
                }
            }
            let passed = blocked_loaded.is_empty();
            ProcessDllAudit {
                pid,
                alive: true,
                software_vulkan_dlls_loaded: sw_loaded,
                blocked_hw_vulkan_dlls_loaded: blocked_loaded,
                total_modules_inspected: mods.len(),
                passed,
            }
        }
        Err(_) => ProcessDllAudit {
            pid,
            alive: true,
            software_vulkan_dlls_loaded: Vec::new(),
            blocked_hw_vulkan_dlls_loaded: vec!["<module_enumeration_failed>".into()],
            total_modules_inspected: 0,
            passed: false,
        },
    }
}

/// Read-only Windows Event Log scan for recent GPU TDR, unexpected shutdown (`Kernel-Power 41` /
/// `EventLog 6008`), BugCheck `1001`, AMD service timeout (`SCM 7009`), or emulator crash faults.
/// Never alters Windows event logs, registry, drivers, or settings.
#[cfg(windows)]
pub fn scan_recent_driver_events(lookback_hours: u32) -> Result<Vec<DriverEventRecord>> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let window_ms: u64 = (lookback_hours.clamp(1, 168) as u64) * 3_600_000;
    let mut records = Vec::new();

    let sys_query = format!(
        "/q:*[System[((Provider[@Name='Microsoft-Windows-Kernel-Power'] and EventID=41) or \
         (Provider[@Name='EventLog'] and EventID=6008) or \
         (Provider[@Name='Display'] and EventID=4101) or \
         (Provider[@Name='Microsoft-Windows-WER-SystemErrorReporting'] and EventID=1001) or \
         (Provider[@Name='Service Control Manager'] and (EventID=7009 or EventID=7000))) \
         and TimeCreated[timediff(@SystemTime) <= {window_ms}]]]"
    );
    let sys_out = Command::new("wevtutil")
        .args(["qe", "System", &sys_query, "/f:xml", "/rd:true", "/c:30"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    if !sys_out.status.success() {
        return Err(LabError::InvalidState(format!(
            "wevtutil System event log query failed (exit {:?}): {}",
            sys_out.status.code(),
            String::from_utf8_lossy(&sys_out.stderr).trim()
        )));
    }
    let sys_xml = String::from_utf8_lossy(&sys_out.stdout);
    for rec in parse_wevtutil_xml("System", &sys_xml) {
        // Keep all Kernel-Power 41 / EventLog 6008 / Display 4101 / BugCheck 1001,
        // and SCM 7009/7000 only when related to AMD / display / Radeon services.
        if rec.event_id == 7009 || rec.event_id == 7000 {
            let low = rec.summary.to_ascii_lowercase();
            if low.contains("amd") || low.contains("radeon") || low.contains("display") {
                records.push(rec);
            }
        } else {
            records.push(rec);
        }
    }

    let app_query = format!(
        "/q:*[System[Provider[@Name='Application Error'] and EventID=1000 \
         and TimeCreated[timediff(@SystemTime) <= {window_ms}]]]"
    );
    let app_out = Command::new("wevtutil")
        .args([
            "qe",
            "Application",
            &app_query,
            "/f:xml",
            "/rd:true",
            "/c:30",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    if !app_out.status.success() {
        return Err(LabError::InvalidState(format!(
            "wevtutil Application event log query failed (exit {:?}): {}",
            app_out.status.code(),
            String::from_utf8_lossy(&app_out.stderr).trim()
        )));
    }
    let app_xml = String::from_utf8_lossy(&app_out.stdout);
    for rec in parse_wevtutil_xml("Application", &app_xml) {
        let low = rec.summary.to_ascii_lowercase();
        if low.contains("aether-vm")
            || low.contains("aetherdroid")
            || low.contains("crashpad_handler")
            || low.contains("radeonsoftware")
            || low.contains("amdvlk")
        {
            records.push(rec);
        }
    }

    records.sort_by(|a, b| b.time_created_utc.cmp(&a.time_created_utc));
    Ok(records)
}

#[cfg(not(windows))]
pub fn scan_recent_driver_events(_lookback_hours: u32) -> Result<Vec<DriverEventRecord>> {
    Ok(Vec::new())
}

fn extract_xml_attr(fragment: &str, tag_prefix: &str, attr: &str) -> String {
    let Some(t_idx) = fragment.find(tag_prefix) else {
        return String::new();
    };
    let rest = &fragment[t_idx..];
    let pat = format!("{attr}='");
    let pat_dq = format!("{attr}=\"");
    if let Some(a_idx) = rest.find(&pat) {
        let val = &rest[a_idx + pat.len()..];
        if let Some(end) = val.find('\'') {
            return val[..end].to_string();
        }
    } else if let Some(a_idx) = rest.find(&pat_dq) {
        let val = &rest[a_idx + pat_dq.len()..];
        if let Some(end) = val.find('"') {
            return val[..end].to_string();
        }
    }
    String::new()
}

fn extract_xml_tag_text(fragment: &str, tag: &str) -> String {
    let open = format!("<{tag}");
    let Some(start) = fragment.find(&open) else {
        return String::new();
    };
    let rest = &fragment[start..];
    let Some(gt) = rest.find('>') else {
        return String::new();
    };
    let after = &rest[gt + 1..];
    let close = format!("</{tag}>");
    let Some(end) = after.find(&close) else {
        return String::new();
    };
    after[..end].trim().to_string()
}

fn parse_wevtutil_xml(log_name: &str, xml: &str) -> Vec<DriverEventRecord> {
    let mut out = Vec::new();
    for chunk in xml.split("<Event ").skip(1) {
        let provider = extract_xml_attr(chunk, "<Provider", "Name");
        let event_id = extract_xml_tag_text(chunk, "EventID")
            .parse::<u32>()
            .unwrap_or(0);
        let level_num = extract_xml_tag_text(chunk, "Level");
        let level = match level_num.as_str() {
            "1" => "Critical",
            "2" => "Error",
            "3" => "Warning",
            _ => "Information",
        }
        .to_string();
        let time_created_utc = extract_xml_attr(chunk, "<TimeCreated", "SystemTime");

        let mut data_vals = Vec::new();
        for d in chunk.split("<Data").skip(1).take(6) {
            if let Some(gt) = d.find('>') {
                let after = &d[gt + 1..];
                if let Some(end) = after.find("</Data>") {
                    let txt = after[..end].trim();
                    if !txt.is_empty() {
                        data_vals.push(txt.to_string());
                    }
                }
            }
        }
        let summary = if data_vals.is_empty() {
            format!("{provider} EventID {event_id}")
        } else {
            format!("{provider} EventID {event_id}: {}", data_vals.join(" | "))
        };
        if event_id != 0 {
            out.push(DriverEventRecord {
                log_name: log_name.to_string(),
                provider,
                event_id,
                level,
                time_created_utc,
                summary,
            });
        }
    }
    out
}

/// Exclusive OS-level cross-process file lock guarding `<coordinator_dir>\coordinator.lock`.
pub struct ExclusiveFileLock {
    file: File,
}

impl ExclusiveFileLock {
    pub fn acquire(path: &Path, timeout: Duration) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(path)?;

        let deadline = Instant::now() + timeout;
        loop {
            if try_lock_exclusive(&file)? {
                return Ok(Self { file });
            }
            if Instant::now() >= deadline {
                return Err(LabError::LockFailed(format!(
                    "timed out waiting {}ms for exclusive coordinator lock {}",
                    timeout.as_millis(),
                    path.display()
                )));
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

impl Drop for ExclusiveFileLock {
    fn drop(&mut self) {
        let _ = unlock_exclusive(&self.file);
    }
}

#[cfg(windows)]
fn try_lock_exclusive(file: &File) -> Result<bool> {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    const LOCKFILE_FAIL_IMMEDIATELY: u32 = 0x0000_0001;
    const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;
    const ERROR_LOCK_VIOLATION: i32 = 33;

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        h_event: *mut c_void,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LockFileEx(
            h_file: *mut c_void,
            dw_flags: u32,
            dw_reserved: u32,
            n_number_of_bytes_to_lock_low: u32,
            n_number_of_bytes_to_lock_high: u32,
            lp_overlapped: *mut Overlapped,
        ) -> i32;
    }

    let mut ov = Overlapped {
        internal: 0,
        internal_high: 0,
        offset: 0,
        offset_high: 0,
        h_event: std::ptr::null_mut(),
    };
    let ok = unsafe {
        LockFileEx(
            file.as_raw_handle(),
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut ov,
        )
    };
    if ok != 0 {
        return Ok(true);
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(ERROR_LOCK_VIOLATION) {
        return Ok(false);
    }
    Err(LabError::LockFailed(format!("LockFileEx failed: {err}")))
}

#[cfg(windows)]
fn unlock_exclusive(file: &File) -> Result<()> {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        h_event: *mut c_void,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn UnlockFileEx(
            h_file: *mut c_void,
            dw_reserved: u32,
            n_number_of_bytes_to_unlock_low: u32,
            n_number_of_bytes_to_unlock_high: u32,
            lp_overlapped: *mut Overlapped,
        ) -> i32;
    }

    let mut ov = Overlapped {
        internal: 0,
        internal_high: 0,
        offset: 0,
        offset_high: 0,
        h_event: std::ptr::null_mut(),
    };
    unsafe {
        UnlockFileEx(file.as_raw_handle(), 0, 1, 0, &mut ov);
    }
    Ok(())
}

#[cfg(not(windows))]
fn try_lock_exclusive(_file: &File) -> Result<bool> {
    Ok(true)
}

#[cfg(not(windows))]
fn unlock_exclusive(_file: &File) -> Result<()> {
    Ok(())
}
