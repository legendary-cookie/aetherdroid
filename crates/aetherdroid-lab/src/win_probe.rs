//! Pure-Rust Windows host probes, exact Win32 process identity (`FILETIME` + canonical image path),
//! same-handle verified process termination, fail-closed Toolhelp32 process-tree DLL auditing,
//! OS-level exclusive locking (`LockFileEx`), and read-only Windows Event Log scanning.

use crate::{LabError, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObservedProcess {
    pub pid: u32,
    pub name: String,
    pub start_time_unix: u64,
    pub memory_mb: u64,
}

/// Exact Win32 process identity combining PID, exact 100-ns `FILETIME` creation timestamp,
/// and canonical full executable path. Never uses zero wildcards or multi-second tolerances.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WinProcessIdentity {
    pub pid: u32,
    pub creation_filetime: u64,
    pub image_path: String,
    pub executable_name: String,
}

/// Three-state liveness result distinguishing confirmed death from lookup/permission uncertainty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessLiveness {
    AliveExactMatch,
    ConfirmedDead,
    UncertainOrMismatched(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessDllAudit {
    pub root_pid: u32,
    pub inspected_pids: Vec<u32>,
    pub alive: bool,
    pub software_vulkan_dlls_loaded: Vec<String>,
    pub blocked_hw_vulkan_dlls_loaded: Vec<String>,
    pub total_modules_inspected: usize,
    pub require_sw_icd_loaded: bool,
    pub errors: Vec<String>,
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

/// Emulator VM process stems permitted to attach as managed VM leases.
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

pub fn is_approved_vm_executable_name(exe_name: &str) -> bool {
    let stem = normalize_proc_stem(exe_name);
    AETHER_VM_PROCESS_STEMS.contains(&stem.as_str())
}

/// Fallible active-game detection using Win32 `TH32CS_SNAPPROCESS` on Windows.
/// Never conflates process enumeration failure with an empty active-game list.
#[cfg(windows)]
pub fn try_detect_active_gaming_processes() -> Result<Vec<ObservedProcess>> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    let snap = unsafe {
        win32_snap_proc::CreateToolhelp32Snapshot(win32_snap_proc::TH32CS_SNAPPROCESS, 0)
    };
    if snap.is_null() || snap == win32_snap_proc::INVALID_HANDLE_VALUE {
        return Err(LabError::SafetyBlocked(format!(
            "CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS) failed: {}",
            std::io::Error::last_os_error()
        )));
    }
    struct HandleGuard(*mut std::ffi::c_void);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            unsafe {
                win32_snap_proc::CloseHandle(self.0);
            }
        }
    }
    let _guard = HandleGuard(snap);

    let mut entry: win32_snap_proc::ProcessEntry32W = unsafe { std::mem::zeroed() };
    entry.dw_size = std::mem::size_of::<win32_snap_proc::ProcessEntry32W>() as u32;
    if unsafe { win32_snap_proc::Process32FirstW(snap, &mut entry) } == 0 {
        return Err(LabError::SafetyBlocked(format!(
            "Process32FirstW failed: {}",
            std::io::Error::last_os_error()
        )));
    }

    let mut out = Vec::new();
    loop {
        let len = entry
            .sz_exe_file
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.sz_exe_file.len());
        let raw_name = OsString::from_wide(&entry.sz_exe_file[..len])
            .to_string_lossy()
            .to_string();
        let stem = normalize_proc_stem(&raw_name);
        if GAMING_PROCESS_STEMS.contains(&stem.as_str()) {
            out.push(ObservedProcess {
                pid: entry.th32_process_id,
                name: raw_name,
                start_time_unix: 0,
                memory_mb: 0,
            });
        }
        if unsafe { win32_snap_proc::Process32NextW(snap, &mut entry) } == 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() != Some(18) {
                return Err(LabError::SafetyBlocked(format!(
                    "Process32NextW failed: {err}"
                )));
            }
            break;
        }
    }
    out.sort_by_key(|p| p.pid);
    Ok(out)
}

#[cfg(not(windows))]
pub fn try_detect_active_gaming_processes() -> Result<Vec<ObservedProcess>> {
    Ok(detect_active_gaming_processes())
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

/// Fallible, exact-identity live emulator inventory via Win32 `TH32CS_SNAPPROCESS` +
/// `query_exact_process_identity` (R4-P0-01 / R4-P1-01).
/// Never conflates enumeration/inspection errors with an empty process list.
#[cfg(windows)]
pub fn detect_running_emulator_vms_strict(
) -> Result<(Vec<WinProcessIdentity>, Vec<ObservedProcess>)> {
    let snap = unsafe {
        win32_snap_proc::CreateToolhelp32Snapshot(win32_snap_proc::TH32CS_SNAPPROCESS, 0)
    };
    if snap.is_null() || snap == win32_snap_proc::INVALID_HANDLE_VALUE {
        return Err(LabError::SafetyBlocked(format!(
            "CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS) failed: {}",
            std::io::Error::last_os_error()
        )));
    }
    let mut entry = win32_snap_proc::ProcessEntry32W {
        dw_size: std::mem::size_of::<win32_snap_proc::ProcessEntry32W>() as u32,
        cnt_usage: 0,
        th32_process_id: 0,
        th32_default_heap_id: 0,
        th32_module_id: 0,
        cnt_threads: 0,
        th32_parent_process_id: 0,
        pc_pri_class_base: 0,
        dw_flags: 0,
        sz_exe_file: [0u16; win32_snap_proc::MAX_PATH],
    };
    let mut aether_pids = Vec::new();
    let mut third_party = Vec::new();
    let mut ok = unsafe { win32_snap_proc::Process32FirstW(snap, &mut entry) };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        unsafe {
            win32_snap_proc::CloseHandle(snap);
        }
        return Err(LabError::SafetyBlocked(format!(
            "Process32FirstW failed enumerating live VMs: {err}"
        )));
    }
    while ok != 0 {
        let end = entry
            .sz_exe_file
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.sz_exe_file.len());
        let raw_name = String::from_utf16_lossy(&entry.sz_exe_file[..end]);
        let stem = normalize_proc_stem(&raw_name);
        if AETHER_VM_PROCESS_STEMS.contains(&stem.as_str()) {
            aether_pids.push((entry.th32_process_id, raw_name));
        } else if THIRD_PARTY_EMULATOR_STEMS.contains(&stem.as_str()) {
            third_party.push(ObservedProcess {
                pid: entry.th32_process_id,
                name: raw_name,
                start_time_unix: 0,
                memory_mb: 0,
            });
        }
        entry.dw_size = std::mem::size_of::<win32_snap_proc::ProcessEntry32W>() as u32;
        ok = unsafe { win32_snap_proc::Process32NextW(snap, &mut entry) };
    }
    let last_err = std::io::Error::last_os_error();
    unsafe {
        win32_snap_proc::CloseHandle(snap);
    }
    if last_err.raw_os_error() != Some(win32_proc::ERROR_NO_MORE_FILES) {
        return Err(LabError::SafetyBlocked(format!(
            "Process32NextW ended abnormally while enumerating live VMs: {last_err}"
        )));
    }

    let mut aether_idents = Vec::new();
    for (pid, raw_name) in aether_pids {
        match win32_proc::OwnedHandle::open(win32_proc::PROCESS_QUERY_LIMITED_INFORMATION, pid) {
            Ok(h) => match win32_proc::read_identity_from_handle(pid, h.raw()) {
                Ok((false, _)) => {
                    // Exited concurrently during scan
                }
                Ok((true, ident)) => aether_idents.push(ident),
                Err(e) => {
                    return Err(LabError::SafetyBlocked(format!(
                        "cannot inspect exact identity of live Aether VM `{raw_name}` (PID {pid}): {e}"
                    )));
                }
            },
            Err(e) if e.raw_os_error() == Some(win32_proc::ERROR_INVALID_PARAMETER) => {
                // Exited concurrently during scan
            }
            Err(e) => {
                return Err(LabError::SafetyBlocked(format!(
                    "cannot open live Aether VM `{raw_name}` (PID {pid}) for identity verification: {e}"
                )));
            }
        }
    }
    aether_idents.sort_by_key(|p| p.pid);
    third_party.sort_by_key(|p| p.pid);
    Ok((aether_idents, third_party))
}

#[cfg(not(windows))]
pub fn detect_running_emulator_vms_strict(
) -> Result<(Vec<WinProcessIdentity>, Vec<ObservedProcess>)> {
    Err(LabError::SafetyBlocked(
        "exact-identity emulator inventory unsupported on non-Windows".into(),
    ))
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

#[cfg(windows)]
mod win32_proc {
    use super::*;
    use std::ffi::c_void;

    pub const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    pub const PROCESS_TERMINATE: u32 = 0x0001;
    pub const SYNCHRONIZE: u32 = 0x0010_0000;
    pub const STILL_ACTIVE: u32 = 259;
    pub const WAIT_OBJECT_0: u32 = 0;
    pub const ERROR_INVALID_PARAMETER: i32 = 87;
    pub const ERROR_NO_MORE_FILES: i32 = 18;

    #[repr(C)]
    #[derive(Default)]
    pub struct FileTime {
        pub dw_low_date_time: u32,
        pub dw_high_date_time: u32,
    }

    impl FileTime {
        pub fn as_u64(&self) -> u64 {
            ((self.dw_high_date_time as u64) << 32) | (self.dw_low_date_time as u64)
        }
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        pub fn GetExitCodeProcess(handle: *mut c_void, exit_code: *mut u32) -> i32;
        pub fn GetProcessTimes(
            handle: *mut c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        pub fn QueryFullProcessImageNameW(
            handle: *mut c_void,
            flags: u32,
            exe_name: *mut u16,
            size: *mut u32,
        ) -> i32;
        pub fn TerminateProcess(handle: *mut c_void, exit_code: u32) -> i32;
        pub fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
        pub fn CloseHandle(handle: *mut c_void) -> i32;
    }

    pub struct OwnedHandle(*mut c_void);

    impl OwnedHandle {
        pub fn open(access: u32, pid: u32) -> std::io::Result<Self> {
            let h = unsafe { OpenProcess(access, 0, pid) };
            if h.is_null() {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(Self(h))
            }
        }
        pub fn raw(&self) -> *mut c_void {
            self.0
        }
    }

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    CloseHandle(self.0);
                }
                self.0 = std::ptr::null_mut();
            }
        }
    }

    pub fn read_identity_from_handle(
        pid: u32,
        handle: *mut c_void,
    ) -> Result<(bool, WinProcessIdentity)> {
        let mut exit_code: u32 = 0;
        if unsafe { GetExitCodeProcess(handle, &mut exit_code) } == 0 {
            return Err(LabError::Io(std::io::Error::last_os_error()));
        }
        let still_running = exit_code == STILL_ACTIVE;
        if !still_running {
            return Ok((
                false,
                WinProcessIdentity {
                    pid,
                    creation_filetime: 0,
                    image_path: String::new(),
                    executable_name: String::new(),
                },
            ));
        }

        let mut creation = FileTime::default();
        let mut exit_ft = FileTime::default();
        let mut kernel = FileTime::default();
        let mut user = FileTime::default();
        if unsafe { GetProcessTimes(handle, &mut creation, &mut exit_ft, &mut kernel, &mut user) }
            == 0
        {
            return Err(LabError::Io(std::io::Error::last_os_error()));
        }
        let creation_filetime = creation.as_u64();
        if creation_filetime == 0 {
            return Err(LabError::InvalidState(format!(
                "Win32 GetProcessTimes returned zero creation FILETIME for PID {pid}"
            )));
        }

        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        if unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) } == 0 {
            return Err(LabError::Io(std::io::Error::last_os_error()));
        }
        let image_path = String::from_utf16_lossy(&buf[..len as usize]);
        let executable_name = Path::new(&image_path)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();

        Ok((
            still_running,
            WinProcessIdentity {
                pid,
                creation_filetime,
                image_path,
                executable_name,
            },
        ))
    }
}

/// Query exact Win32 process identity (`creation_filetime` + canonical full `image_path`) via
/// `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)`. Returns error if PID is dead or unreadable.
#[cfg(windows)]
pub fn query_exact_process_identity(pid: u32) -> Result<WinProcessIdentity> {
    if pid == 0 {
        return Err(LabError::InvalidState(
            "PID 0 is not a valid user process".into(),
        ));
    }
    let handle = win32_proc::OwnedHandle::open(win32_proc::PROCESS_QUERY_LIMITED_INFORMATION, pid)
        .map_err(|e| {
            LabError::InvalidState(format!("cannot open PID {pid} for identity query: {e}"))
        })?;
    let (alive, ident) = win32_proc::read_identity_from_handle(pid, handle.raw())?;
    if !alive {
        return Err(LabError::InvalidState(format!(
            "PID {pid} has already exited"
        )));
    }
    Ok(ident)
}

#[cfg(not(windows))]
pub fn query_exact_process_identity(pid: u32) -> Result<WinProcessIdentity> {
    Err(LabError::SafetyBlocked(format!(
        "exact Win32 process identity verification unsupported on non-Windows for PID {pid}"
    )))
}

/// Three-state liveness verification using exact 100-ns `FILETIME` and exact image path.
/// Never conflates `ACCESS_DENIED` or lookup errors with `ConfirmedDead` (P1-13).
#[cfg(windows)]
pub fn query_process_liveness(
    pid: u32,
    expected_creation_filetime: u64,
    expected_image_path: &str,
) -> ProcessLiveness {
    if pid == 0 || expected_creation_filetime == 0 || expected_image_path.is_empty() {
        return ProcessLiveness::UncertainOrMismatched(
            "missing exact PID/FILETIME/image_path identity".into(),
        );
    }
    let handle =
        match win32_proc::OwnedHandle::open(win32_proc::PROCESS_QUERY_LIMITED_INFORMATION, pid) {
            Ok(h) => h,
            Err(e) => {
                if e.raw_os_error() == Some(win32_proc::ERROR_INVALID_PARAMETER) {
                    return ProcessLiveness::ConfirmedDead;
                }
                return ProcessLiveness::UncertainOrMismatched(format!(
                    "OpenProcess({pid}) failed without confirmed death: {e}"
                ));
            }
        };
    match win32_proc::read_identity_from_handle(pid, handle.raw()) {
        Ok((false, _)) => ProcessLiveness::ConfirmedDead,
        Ok((true, ident)) => {
            if ident.creation_filetime != expected_creation_filetime {
                // PID was recycled to a DIFFERENT process -> original owned process is confirmed dead!
                return ProcessLiveness::ConfirmedDead;
            }
            if !ident.image_path.eq_ignore_ascii_case(expected_image_path) {
                return ProcessLiveness::UncertainOrMismatched(format!(
                    "PID {pid} image mismatch: got `{}` expected `{expected_image_path}`",
                    ident.image_path
                ));
            }
            ProcessLiveness::AliveExactMatch
        }
        Err(e) => ProcessLiveness::UncertainOrMismatched(format!(
            "failed reading identity for live PID {pid}: {e}"
        )),
    }
}

#[cfg(not(windows))]
pub fn query_process_liveness(
    _pid: u32,
    _expected_creation_filetime: u64,
    _expected_image_path: &str,
) -> ProcessLiveness {
    ProcessLiveness::UncertainOrMismatched("unsupported platform".into())
}

/// Same-handle verified termination of ONLY an owned approved VM process (P0-2 / P1-14).
///
/// Opens ONE Win32 handle (`PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | SYNCHRONIZE`),
/// verifies on THAT EXACT HANDLE:
/// 1. Process is still alive,
/// 2. `creation_filetime` equals `expected_creation_filetime` to the exact 100-ns tick,
/// 3. `image_path` matches `expected_image_path` case-insensitively,
/// 4. Executable basename is an approved emulator VM binary (never a game/browser/shell),
///
/// and ONLY THEN calls `TerminateProcess` + `WaitForSingleObject(5000)` on THAT SAME HANDLE.
#[cfg(windows)]
pub fn terminate_verified_process_handle(
    pid: u32,
    expected_creation_filetime: u64,
    expected_image_path: &str,
) -> Result<bool> {
    if pid == 0 || pid == std::process::id() {
        return Err(LabError::SafetyBlocked(format!(
            "refusing to terminate protected/self PID {pid}"
        )));
    }
    if expected_creation_filetime == 0 || expected_image_path.is_empty() {
        return Err(LabError::SafetyBlocked(
            "refusing termination without exact creation FILETIME and canonical image path".into(),
        ));
    }

    let handle = match win32_proc::OwnedHandle::open(
        win32_proc::PROCESS_QUERY_LIMITED_INFORMATION
            | win32_proc::PROCESS_TERMINATE
            | win32_proc::SYNCHRONIZE,
        pid,
    ) {
        Ok(h) => h,
        Err(e) => {
            if e.raw_os_error() == Some(win32_proc::ERROR_INVALID_PARAMETER) {
                return Ok(false); // Confirmed already exited
            }
            return Err(LabError::SafetyBlocked(format!(
                "cannot open owned PID {pid} for verified termination: {e}"
            )));
        }
    };

    let (alive, ident) = win32_proc::read_identity_from_handle(pid, handle.raw())?;
    if !alive {
        return Ok(false);
    }
    if ident.creation_filetime != expected_creation_filetime {
        return Err(LabError::SafetyBlocked(format!(
            "refusing termination of PID {pid} ({}): exact creation FILETIME {} != owned {} (PID recycled)",
            ident.executable_name, ident.creation_filetime, expected_creation_filetime
        )));
    }
    if !ident.image_path.eq_ignore_ascii_case(expected_image_path) {
        return Err(LabError::SafetyBlocked(format!(
            "refusing termination of PID {pid}: image path `{}` != owned `{expected_image_path}`",
            ident.image_path
        )));
    }
    if !is_approved_vm_executable_name(&ident.executable_name) {
        return Err(LabError::SafetyBlocked(format!(
            "refusing termination of non-VM executable `{}` (PID {pid})",
            ident.executable_name
        )));
    }
    let stem = normalize_proc_stem(&ident.executable_name);
    if GAMING_PROCESS_STEMS.contains(&stem.as_str()) {
        return Err(LabError::SafetyBlocked(format!(
            "refusing termination of user game process `{}` (PID {pid})",
            ident.executable_name
        )));
    }

    let ok = unsafe { win32_proc::TerminateProcess(handle.raw(), 1) };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        let (still_alive, _) = win32_proc::read_identity_from_handle(pid, handle.raw())?;
        if !still_alive {
            return Ok(false);
        }
        return Err(LabError::SafetyBlocked(format!(
            "TerminateProcess failed for verified PID {pid}: {err}"
        )));
    }

    let wait_res = unsafe { win32_proc::WaitForSingleObject(handle.raw(), 5000) };
    if wait_res != win32_proc::WAIT_OBJECT_0 {
        return Err(LabError::SafetyBlocked(format!(
            "verified VM PID {pid} did not exit within 5s after TerminateProcess (wait={wait_res})"
        )));
    }
    Ok(true)
}

#[cfg(not(windows))]
pub fn terminate_verified_process_handle(
    pid: u32,
    _expected_creation_filetime: u64,
    _expected_image_path: &str,
) -> Result<bool> {
    Err(LabError::SafetyBlocked(format!(
        "same-handle verified termination unsupported on non-Windows for PID {pid}"
    )))
}

/// Find the unique IPv4 loopback-routable listening PID on a local TCP port (e.g., 47290)
/// for GUI/script daemon identity verification (P0-1 / P1-16).
/// Ignores unrelated IPv6-only listeners (clients connect strictly to IPv4 `127.0.0.1`) and
/// FAILS CLOSED if multiple distinct PIDs listen on IPv4 `127.0.0.1:{port}` / `0.0.0.0:{port}`.
#[cfg(windows)]
pub fn query_listening_pid_for_port(port: u16) -> Result<Option<u32>> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = Command::new("netstat")
        .args(["-ano", "-p", "TCP"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    if !out.status.success() {
        return Err(LabError::InvalidState("netstat -ano failed".into()));
    }
    let loopback_v4 = format!("127.0.0.1:{port}");
    let wildcard_v4 = format!("0.0.0.0:{port}");
    let mut loopback_pids: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
    let mut wildcard_pids: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 5
            && cols[0].eq_ignore_ascii_case("TCP")
            && cols[3].eq_ignore_ascii_case("LISTENING")
        {
            if let Ok(pid) = cols[4].parse::<u32>() {
                if cols[1].eq_ignore_ascii_case(&loopback_v4) {
                    loopback_pids.insert(pid);
                } else if cols[1].eq_ignore_ascii_case(&wildcard_v4) {
                    wildcard_pids.insert(pid);
                }
            }
        }
    }
    let mut all_v4_pids = loopback_pids.clone();
    all_v4_pids.extend(wildcard_pids.iter().copied());
    if all_v4_pids.len() > 1 {
        return Err(LabError::SafetyBlocked(format!(
            "ambiguous multiple IPv4 listeners on port {port} (PIDs: {:?}); refusing unverified credential transmission",
            all_v4_pids
        )));
    }
    Ok(all_v4_pids.into_iter().next())
}

#[cfg(not(windows))]
pub fn query_listening_pid_for_port(_port: u16) -> Result<Option<u32>> {
    Ok(None)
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

/// Query a DLL's numeric `VS_FIXEDFILEINFO` FileVersion in pure Rust.
#[cfg(windows)]
pub fn query_vulkan_loader_version(path: &Path) -> Option<String> {
    query_file_version_win32(path)
}

#[cfg(not(windows))]
pub fn query_vulkan_loader_version(_path: &Path) -> Option<String> {
    None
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

/// Resume all threads of a suspended child process (used after `CREATE_SUSPENDED` identity checks).
#[cfg(windows)]
pub fn resume_suspended_process(pid: u32) -> Result<()> {
    use std::ffi::c_void;

    const TH32CS_SNAPTHREAD: u32 = 0x0000_0004;
    const THREAD_SUSPEND_RESUME: u32 = 0x0002;
    const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;

    #[repr(C)]
    struct ThreadEntry32 {
        dw_size: u32,
        cnt_usage: u32,
        th32_thread_id: u32,
        th32_owner_process_id: u32,
        tp_base_pri: i32,
        tp_delta_pri: i32,
        dw_flags: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
        fn Thread32First(snapshot: *mut c_void, lpte: *mut ThreadEntry32) -> i32;
        fn Thread32Next(snapshot: *mut c_void, lpte: *mut ThreadEntry32) -> i32;
        fn OpenThread(desired_access: u32, inherit: i32, thread_id: u32) -> *mut c_void;
        fn ResumeThread(h_thread: *mut c_void) -> u32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snap.is_null() || snap == INVALID_HANDLE_VALUE {
        return Err(LabError::Io(std::io::Error::last_os_error()));
    }
    let mut entry = ThreadEntry32 {
        dw_size: std::mem::size_of::<ThreadEntry32>() as u32,
        cnt_usage: 0,
        th32_thread_id: 0,
        th32_owner_process_id: 0,
        tp_base_pri: 0,
        tp_delta_pri: 0,
        dw_flags: 0,
    };
    let mut transitioned = 0u32;
    let mut matched_threads = 0u32;
    let mut ok = unsafe { Thread32First(snap, &mut entry) };
    if ok == 0 {
        let os_err = std::io::Error::last_os_error();
        unsafe {
            CloseHandle(snap);
        }
        return Err(LabError::InvalidState(format!(
            "Thread32First failed enumerating suspended PID {pid}: {os_err}"
        )));
    }
    while ok != 0 {
        if entry.th32_owner_process_id == pid {
            matched_threads += 1;
            let th = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32_thread_id) };
            if th.is_null() {
                let os_err = std::io::Error::last_os_error();
                unsafe {
                    CloseHandle(snap);
                }
                return Err(LabError::InvalidState(format!(
                    "OpenThread failed for suspended PID {pid} TID {}: {os_err}",
                    entry.th32_thread_id
                )));
            }
            // Freshly CREATE_SUSPENDED processes must transition cleanly `1 -> 0` on EVERY thread (R4-P1-02):
            // reject already-running threads (`prev == 0`) or externally nested suspensions (`prev > 1`).
            let prev = unsafe { ResumeThread(th) };
            let os_err = std::io::Error::last_os_error();
            unsafe {
                CloseHandle(th);
            }
            if prev == u32::MAX {
                unsafe {
                    CloseHandle(snap);
                }
                return Err(LabError::InvalidState(format!(
                    "ResumeThread failed for PID {pid} TID {}: {os_err}",
                    entry.th32_thread_id
                )));
            }
            if prev != 1 {
                unsafe {
                    CloseHandle(snap);
                }
                return Err(LabError::InvalidState(format!(
                    "unexpected suspension count {prev} on PID {pid} TID {} (expected exact 1 -> 0 transition)",
                    entry.th32_thread_id
                )));
            }
            transitioned += 1;
        }
        entry.dw_size = std::mem::size_of::<ThreadEntry32>() as u32;
        ok = unsafe { Thread32Next(snap, &mut entry) };
    }
    let enum_err = std::io::Error::last_os_error();
    unsafe {
        CloseHandle(snap);
    }
    if enum_err.raw_os_error() != Some(win32_proc::ERROR_NO_MORE_FILES) {
        return Err(LabError::InvalidState(format!(
            "Thread32Next ended abnormally resuming PID {pid}: {enum_err}"
        )));
    }
    if matched_threads == 0 || transitioned != matched_threads {
        return Err(LabError::InvalidState(format!(
            "incomplete thread resume for PID {pid}: matched={matched_threads}, transitioned={transitioned}"
        )));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn resume_suspended_process(_pid: u32) -> Result<()> {
    Ok(())
}

/// Resolve OS-authoritative Windows Known Folder (`SHGetKnownFolderPath`), completely immune
/// to process environment variable spoofing (`PROGRAMDATA` / `LOCALAPPDATA`, P1-03).
#[cfg(windows)]
fn resolve_known_folder_win32(rfid: &[u8; 16], label: &str) -> Result<PathBuf> {
    use std::ffi::c_void;

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[link(name = "shell32")]
    extern "system" {
        fn SHGetKnownFolderPath(
            rfid: *const Guid,
            dw_flags: u32,
            h_token: *mut c_void,
            ppsz_path: *mut *mut u16,
        ) -> i32;
    }
    #[link(name = "ole32")]
    extern "system" {
        fn CoTaskMemFree(pv: *mut c_void);
    }

    let guid = Guid {
        data1: u32::from_le_bytes([rfid[0], rfid[1], rfid[2], rfid[3]]),
        data2: u16::from_le_bytes([rfid[4], rfid[5]]),
        data3: u16::from_le_bytes([rfid[6], rfid[7]]),
        data4: [
            rfid[8], rfid[9], rfid[10], rfid[11], rfid[12], rfid[13], rfid[14], rfid[15],
        ],
    };
    let mut ptr: *mut u16 = std::ptr::null_mut();
    let hr = unsafe { SHGetKnownFolderPath(&guid, 0, std::ptr::null_mut(), &mut ptr) };
    if hr < 0 || ptr.is_null() {
        return Err(LabError::LockFailed(format!(
            "SHGetKnownFolderPath({label}) failed with HRESULT 0x{:08x}",
            hr as u32
        )));
    }
    let mut len = 0usize;
    unsafe {
        while *ptr.add(len) != 0 {
            len += 1;
        }
    }
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    let path_str = String::from_utf16_lossy(slice);
    unsafe {
        CoTaskMemFree(ptr as *mut c_void);
    }
    let p = PathBuf::from(&path_str);
    if !p.is_absolute() {
        return Err(LabError::LockFailed(format!(
            "resolved {label} path `{}` is not absolute",
            p.display()
        )));
    }
    let meta = std::fs::symlink_metadata(&p).map_err(|e| {
        LabError::LockFailed(format!(
            "cannot inspect resolved {label} directory `{}`: {e}",
            p.display()
        ))
    })?;
    use std::os::windows::fs::MetadataExt;
    if !meta.is_dir()
        || meta.file_type().is_symlink()
        || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    {
        return Err(LabError::LockFailed(format!(
            "resolved {label} directory `{}` is a reparse point or non-directory (refusing redirected root)",
            p.display()
        )));
    }
    Ok(p)
}

/// Resolve OS-authoritative Windows `ProgramData` directory (`FOLDERID_ProgramData`) ignoring env vars (P1-03).
#[cfg(windows)]
pub fn resolve_windows_program_data_dir() -> Result<PathBuf> {
    // FOLDERID_ProgramData = {62AB5D82-FDC1-4DC3-A9DD-070D1D495D97}
    const FOLDERID_PROGRAM_DATA: [u8; 16] = [
        0x82, 0x5D, 0xAB, 0x62, 0xC1, 0xFD, 0xC3, 0x4D, 0xA9, 0xDD, 0x07, 0x0D, 0x1D, 0x49, 0x5D,
        0x97,
    ];
    resolve_known_folder_win32(&FOLDERID_PROGRAM_DATA, "FOLDERID_ProgramData")
}

#[cfg(not(windows))]
pub fn resolve_windows_program_data_dir() -> Result<PathBuf> {
    Err(LabError::LockFailed(
        "machine-wide Windows ProgramData resolution is unsupported on this OS".into(),
    ))
}

/// Resolve OS-authoritative Windows `LocalAppData` directory (`FOLDERID_LocalAppData`) ignoring env vars (P1-03).
#[cfg(windows)]
pub fn resolve_windows_local_app_data_dir() -> Result<PathBuf> {
    // FOLDERID_LocalAppData = {F1B32785-6FBA-4FCF-9D55-7B8E7F157091}
    const FOLDERID_LOCAL_APP_DATA: [u8; 16] = [
        0x85, 0x27, 0xB3, 0xF1, 0xBA, 0x6F, 0xCF, 0x4F, 0x9D, 0x55, 0x7B, 0x8E, 0x7F, 0x15, 0x70,
        0x91,
    ];
    resolve_known_folder_win32(&FOLDERID_LOCAL_APP_DATA, "FOLDERID_LocalAppData")
}

#[cfg(not(windows))]
pub fn resolve_windows_local_app_data_dir() -> Result<PathBuf> {
    Err(LabError::LockFailed(
        "Windows LocalAppData resolution is unsupported on this OS".into(),
    ))
}

#[cfg(windows)]
mod win32_snap_proc {
    use std::ffi::c_void;

    pub const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    pub const MAX_PATH: usize = 260;
    pub const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;

    #[repr(C)]
    pub struct ProcessEntry32W {
        pub dw_size: u32,
        pub cnt_usage: u32,
        pub th32_process_id: u32,
        pub th32_default_heap_id: usize,
        pub th32_module_id: u32,
        pub cnt_threads: u32,
        pub th32_parent_process_id: u32,
        pub pc_pri_class_base: i32,
        pub dw_flags: u32,
        pub sz_exe_file: [u16; MAX_PATH],
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
        pub fn Process32FirstW(snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
        pub fn Process32NextW(snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
        pub fn CloseHandle(handle: *mut c_void) -> i32;
    }
}

/// Query the exact Win32 parent PID (`th32ParentProcessID`) for a live process via `TH32CS_SNAPPROCESS` (P0-02).
#[cfg(windows)]
pub fn query_process_parent_pid(pid: u32) -> Result<u32> {
    if pid == 0 {
        return Err(LabError::InvalidState(
            "PID 0 has no valid parent process".into(),
        ));
    }
    let snap = unsafe {
        win32_snap_proc::CreateToolhelp32Snapshot(win32_snap_proc::TH32CS_SNAPPROCESS, 0)
    };
    if snap.is_null() || snap == win32_snap_proc::INVALID_HANDLE_VALUE {
        return Err(LabError::Io(std::io::Error::last_os_error()));
    }
    let mut entry = win32_snap_proc::ProcessEntry32W {
        dw_size: std::mem::size_of::<win32_snap_proc::ProcessEntry32W>() as u32,
        cnt_usage: 0,
        th32_process_id: 0,
        th32_default_heap_id: 0,
        th32_module_id: 0,
        cnt_threads: 0,
        th32_parent_process_id: 0,
        pc_pri_class_base: 0,
        dw_flags: 0,
        sz_exe_file: [0u16; win32_snap_proc::MAX_PATH],
    };
    let mut found: Option<u32> = None;
    let mut ok = unsafe { win32_snap_proc::Process32FirstW(snap, &mut entry) };
    while ok != 0 {
        if entry.th32_process_id == pid {
            found = Some(entry.th32_parent_process_id);
            break;
        }
        entry.dw_size = std::mem::size_of::<win32_snap_proc::ProcessEntry32W>() as u32;
        ok = unsafe { win32_snap_proc::Process32NextW(snap, &mut entry) };
    }
    unsafe {
        win32_snap_proc::CloseHandle(snap);
    }
    found.ok_or_else(|| {
        LabError::InvalidState(format!(
            "PID {pid} not found in Win32 process snapshot when verifying parent ownership"
        ))
    })
}

#[cfg(not(windows))]
pub fn query_process_parent_pid(_pid: u32) -> Result<u32> {
    Err(LabError::InvalidState(
        "process parent ownership verification is unsupported on this OS".into(),
    ))
}

/// Authenticate that `candidate_owner_pid` is the EXACT direct live parent of `child_pid`
/// with monotonic creation-time ordering (`parent_ft <= child_ft`), preventing detached CLI
/// callers from nominating arbitrary unrelated processes or long-lived shell ancestors like
/// `explorer.exe` as lease owners (R3-P0-02).
pub fn verify_direct_parent_process(
    candidate_owner_pid: u32,
    child_pid: u32,
) -> Result<WinProcessIdentity> {
    if candidate_owner_pid == 0 || child_pid == 0 || candidate_owner_pid == child_pid {
        return Err(LabError::SafetyBlocked(format!(
            "invalid parent relationship: owner PID {candidate_owner_pid} for caller PID {child_pid}"
        )));
    }
    let child_ident = query_exact_process_identity(child_pid)?;
    let actual_parent_pid = query_process_parent_pid(child_pid)?;
    if actual_parent_pid == 0 || actual_parent_pid != candidate_owner_pid {
        return Err(LabError::SafetyBlocked(format!(
            "owner PID {candidate_owner_pid} is not the direct parent of calling process PID {child_pid} (actual direct parent PID={actual_parent_pid})"
        )));
    }
    let parent_ident = query_exact_process_identity(actual_parent_pid)?;
    if parent_ident.creation_filetime > child_ident.creation_filetime {
        return Err(LabError::SafetyBlocked(format!(
            "direct parent PID {actual_parent_pid} creation time postdates child PID {child_pid}"
        )));
    }
    Ok(parent_ident)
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

/// Enumerate root PID plus all live descendant PIDs via Win32 `TH32CS_SNAPPROCESS` (P1-8).
#[cfg(windows)]
pub fn list_process_tree_pids(root_pid: u32) -> Result<Vec<u32>> {
    let snap = unsafe {
        win32_snap_proc::CreateToolhelp32Snapshot(win32_snap_proc::TH32CS_SNAPPROCESS, 0)
    };
    if snap.is_null() || snap == win32_snap_proc::INVALID_HANDLE_VALUE {
        return Err(LabError::Io(std::io::Error::last_os_error()));
    }

    let mut edges: Vec<(u32, u32)> = Vec::new();
    let mut entry = win32_snap_proc::ProcessEntry32W {
        dw_size: std::mem::size_of::<win32_snap_proc::ProcessEntry32W>() as u32,
        cnt_usage: 0,
        th32_process_id: 0,
        th32_default_heap_id: 0,
        th32_module_id: 0,
        cnt_threads: 0,
        th32_parent_process_id: 0,
        pc_pri_class_base: 0,
        dw_flags: 0,
        sz_exe_file: [0u16; win32_snap_proc::MAX_PATH],
    };

    let first_ok = unsafe { win32_snap_proc::Process32FirstW(snap, &mut entry) };
    if first_ok == 0 {
        let err = std::io::Error::last_os_error();
        unsafe { win32_snap_proc::CloseHandle(snap) };
        return Err(LabError::Io(err));
    }
    loop {
        edges.push((entry.th32_parent_process_id, entry.th32_process_id));
        entry.dw_size = std::mem::size_of::<win32_snap_proc::ProcessEntry32W>() as u32;
        if unsafe { win32_snap_proc::Process32NextW(snap, &mut entry) } == 0 {
            let err = std::io::Error::last_os_error();
            unsafe { win32_snap_proc::CloseHandle(snap) };
            if err.raw_os_error() != Some(win32_proc::ERROR_NO_MORE_FILES) {
                return Err(LabError::Io(err));
            }
            break;
        }
    }

    let mut tree = BTreeSet::new();
    tree.insert(root_pid);
    loop {
        let before = tree.len();
        for &(ppid, pid) in &edges {
            if tree.contains(&ppid) {
                tree.insert(pid);
            }
        }
        if tree.len() == before {
            break;
        }
    }
    Ok(tree.into_iter().collect())
}

#[cfg(not(windows))]
pub fn list_process_tree_pids(root_pid: u32) -> Result<Vec<u32>> {
    Err(LabError::SafetyBlocked(format!(
        "process-tree enumeration unsupported on non-Windows for PID {root_pid}"
    )))
}

/// Enumerate all loaded DLL module basenames of a live Windows process using pure Win32 Toolhelp32.
/// Strictly fails closed on `Module32FirstW` failure, non-`ERROR_NO_MORE_FILES` `Module32NextW`
/// failure, empty module lists, or non-Windows platforms (P1-7).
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

    let first_ok = unsafe { Module32FirstW(snap, &mut entry) };
    if first_ok == 0 {
        let err = std::io::Error::last_os_error();
        unsafe { CloseHandle(snap) };
        return Err(LabError::Io(err));
    }
    loop {
        let end = entry
            .sz_module
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.sz_module.len());
        modules.push(String::from_utf16_lossy(&entry.sz_module[..end]));
        entry.dw_size = std::mem::size_of::<ModuleEntry32W>() as u32;
        if unsafe { Module32NextW(snap, &mut entry) } == 0 {
            let err = std::io::Error::last_os_error();
            unsafe { CloseHandle(snap) };
            if err.raw_os_error() != Some(win32_proc::ERROR_NO_MORE_FILES) {
                return Err(LabError::Io(err));
            }
            break;
        }
    }

    if modules.is_empty() {
        return Err(LabError::SafetyBlocked(format!(
            "module enumeration returned zero modules for PID {pid}"
        )));
    }
    Ok(modules)
}

#[cfg(not(windows))]
pub fn list_process_loaded_modules(_pid: u32) -> Result<Vec<String>> {
    Err(LabError::SafetyBlocked(
        "loaded-module DLL auditing is only implemented on Windows".into(),
    ))
}

/// Inspect a VM process AND all of its descendant processes to prove:
/// 1. Enumeration succeeded with >0 modules inspected,
/// 2. ZERO blocked hardware GPU Vulkan/OpenGL ICD DLLs are loaded anywhere in the tree,
/// 3. When `require_sw_icd_loaded == true` (post-initialization audit), at least one expected
///    software Vulkan ICD (`libvulkan_lvp.dll` or `vk_swiftshader.dll`) is positively loaded.
pub fn verify_process_tree_no_hw_vulkan(
    root_pid: u32,
    blocked_dlls: &[String],
    require_sw_icd_loaded: bool,
) -> ProcessDllAudit {
    let alive = query_exact_process_identity(root_pid).is_ok();
    if !alive {
        return ProcessDllAudit {
            root_pid,
            inspected_pids: Vec::new(),
            alive: false,
            software_vulkan_dlls_loaded: Vec::new(),
            blocked_hw_vulkan_dlls_loaded: Vec::new(),
            total_modules_inspected: 0,
            require_sw_icd_loaded,
            errors: vec![format!(
                "root VM PID {root_pid} is not running or unreadable"
            )],
            passed: false,
        };
    }

    let pids = match list_process_tree_pids(root_pid) {
        Ok(list) => list,
        Err(e) => {
            return ProcessDllAudit {
                root_pid,
                inspected_pids: Vec::new(),
                alive: true,
                software_vulkan_dlls_loaded: Vec::new(),
                blocked_hw_vulkan_dlls_loaded: Vec::new(),
                total_modules_inspected: 0,
                require_sw_icd_loaded,
                errors: vec![format!(
                    "failed enumerating process tree for PID {root_pid}: {e}"
                )],
                passed: false,
            };
        }
    };

    let sw_vk_names = ["libvulkan_lvp.dll", "vk_swiftshader.dll"];
    let mut sw_loaded = BTreeSet::new();
    let mut blocked_loaded = BTreeSet::new();
    let mut errors = Vec::new();
    let mut total_modules = 0usize;

    for &pid in &pids {
        match list_process_loaded_modules(pid) {
            Ok(mods) => {
                total_modules += mods.len();
                for m in &mods {
                    let low = m.to_ascii_lowercase();
                    if sw_vk_names.contains(&low.as_str()) {
                        sw_loaded.insert(format!("{m} (pid={pid})"));
                    }
                    if blocked_dlls.iter().any(|b| b.eq_ignore_ascii_case(&low)) {
                        blocked_loaded.insert(format!("{m} (pid={pid})"));
                    }
                }
            }
            Err(e) => {
                errors.push(format!("PID {pid} module enumeration failed: {e}"));
            }
        }
    }

    if total_modules == 0 {
        errors.push("zero modules inspected across process tree".into());
    }
    if require_sw_icd_loaded && sw_loaded.is_empty() {
        errors.push(
            "no expected software Vulkan ICD (libvulkan_lvp.dll / vk_swiftshader.dll) observed yet"
                .into(),
        );
    }

    let passed = errors.is_empty() && blocked_loaded.is_empty() && total_modules > 0;
    ProcessDllAudit {
        root_pid,
        inspected_pids: pids,
        alive: true,
        software_vulkan_dlls_loaded: sw_loaded.into_iter().collect(),
        blocked_hw_vulkan_dlls_loaded: blocked_loaded.into_iter().collect(),
        total_modules_inspected: total_modules,
        require_sw_icd_loaded,
        errors,
        passed,
    }
}

/// Read-only Windows Event Log scan for recent GPU TDR, unexpected shutdown (`Kernel-Power 41` /
/// `EventLog 6008`), BugCheck `1001`, AMD service timeout (`SCM 7009`), or emulator crash faults.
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
    Err(LabError::SafetyBlocked(
        "Windows Event Log driver scanning unsupported on non-Windows".into(),
    ))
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

/// Fail closed on non-Windows platforms rather than pretending mutual exclusion succeeded (P2-19).
#[cfg(not(windows))]
fn try_lock_exclusive(_file: &File) -> Result<bool> {
    Err(LabError::LockFailed(
        "cross-process OS file locking is not implemented for non-Windows hosts".into(),
    ))
}

#[cfg(not(windows))]
fn unlock_exclusive(_file: &File) -> Result<()> {
    Ok(())
}

/// Canonicalize an optional PathBuf for case-insensitive Win32 image-path comparison.
pub fn normalize_win_path_string(p: &Path) -> String {
    let raw = std::fs::canonicalize(p)
        .unwrap_or_else(|_| p.to_path_buf())
        .to_string_lossy()
        .into_owned();
    raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string()
}

/// Return path of the current process image via Win32 `QueryFullProcessImageNameW`.
pub fn current_process_identity() -> Result<WinProcessIdentity> {
    query_exact_process_identity(std::process::id())
}

pub fn normalize_path_buf(p: &Path) -> PathBuf {
    PathBuf::from(normalize_win_path_string(p))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;

    #[test]
    fn zombie_handle_reports_confirmed_dead_without_os_error_31() {
        let mut child = std::process::Command::new("cmd")
            .args(["/c", "exit", "0"])
            .creation_flags(0x0800_0000)
            .spawn()
            .unwrap();
        let pid = child.id();
        let _ = child.wait();
        let handle =
            win32_proc::OwnedHandle::open(win32_proc::PROCESS_QUERY_LIMITED_INFORMATION, pid);
        if let Ok(h) = handle {
            let (alive, _) = win32_proc::read_identity_from_handle(pid, h.raw()).unwrap();
            assert!(!alive);
        }
        assert_eq!(
            query_process_liveness(pid, 1, r"C:\Windows\System32\cmd.exe"),
            ProcessLiveness::ConfirmedDead
        );
    }
}
