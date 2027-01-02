//! Independent source-built **Aether Runtime** (`aether-vm-x86_64.exe`) and **AetherOS** image manager.
//!
//! Security, lifecycle, and integrity guarantees (hardened against Codex v0.9.0 risk-gate review):
//! - Launches our Qt-free, source-built `aether-vm-x86_64.exe` directly (zero `emulator.exe`,
//!   zero `Kemu.exe`, zero Qt 6.5.3 / WebEngine DLLs).
//! - Generates unpredictable 128-bit CSPRNG Win32 SHM object names (`Local\AetherDroidFB_<port>_<nonce>`)
//!   with negotiated per-slot sizing (`AETHER_SHM_SLOT_BYTES`, up to 4K UHD) matching SHM v2.
//! - Attaches every VM child process to a Windows Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`)
//!   so daemon crash/exit never leaves orphaned VMs.
//! - Enforces strict INI field validation (rejects `\r`, `\n`, `\0`, `=`, `[`, `]`) before writing `config.ini`.
//! - Fails closed on disk snapshot creation and transactional snapshot restoration using registered
//!   UUID manifests, canonical path containment, non-symlink verification, `qemu-img check`, and rollback.
//! - Resolves AetherOS editions strictly by exact per-edition manifest or exact directory without
//!   fabricating capability booleans or silently substituting unrelated images.
//! - Uses enforcing SELinux by default (permissive only for explicit Developer edition / dev profile).

use crate::shm_fb::{required_shm_slot_size, shm_event_name, shm_mapping_name};
use crate::{BackendError, Result};
use aetherdroid_core::{InstanceConfig, OperatingMode};
use aetherdroid_lab::{
    BackendRuntimeKind, GraphicsPolicyMode, LabCoordinator, ProcessDllAudit, SnapshotLeaseGuard,
    SnapshotPreflightRequest, VmLeaseGuard, VmLeaseRequest,
};
use aetherdroid_security::validate_adb_policy;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const CREATE_SUSPENDED: u32 = 0x0000_0004;

/// Minimum and maximum even console ports supported by QEMU/ADB (`5554..=5682`, 65 slots).
pub const CONSOLE_PORT_MIN: u16 = 5554;
pub const CONSOLE_PORT_MAX: u16 = 5682;

#[cfg(windows)]
#[allow(clippy::upper_case_acronyms)]
pub mod win_job {
    use std::ffi::c_void;

    pub type HANDLE = *mut c_void;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: u32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;

    #[repr(C)]
    #[derive(Default)]
    struct JOBOBJECT_BASIC_LIMIT_INFORMATION {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IO_COUNTERS {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
        basic_limit_information: JOBOBJECT_BASIC_LIMIT_INFORMATION,
        io_info: IO_COUNTERS,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attrs: *const c_void, name: *const u16) -> HANDLE;
        fn SetInformationJobObject(job: HANDLE, class: u32, info: *const c_void, len: u32) -> i32;
        fn AssignProcessToJobObject(job: HANDLE, process: HANDLE) -> i32;
        fn TerminateJobObject(job: HANDLE, exit_code: u32) -> i32;
        fn CloseHandle(h: HANDLE) -> i32;
        fn ReplaceFileW(
            replaced: *const u16,
            replacement: *const u16,
            backup: *const u16,
            flags: u32,
            exclude: *mut c_void,
            reserved: *mut c_void,
        ) -> i32;
        fn DeviceIoControl(
            hdevice: HANDLE,
            dw_io_control_code: u32,
            lp_in_buffer: *const c_void,
            n_in_buffer_size: u32,
            lp_out_buffer: *mut c_void,
            n_out_buffer_size: u32,
            lp_bytes_returned: *mut u32,
            lp_overlapped: *mut c_void,
        ) -> i32;
    }

    /// Scoped Windows Job Object with `KILL_ON_JOB_CLOSE` so daemon crashes never leak VMs (P1-03).
    pub struct ProcessJobObject(HANDLE);

    unsafe impl Send for ProcessJobObject {}
    unsafe impl Sync for ProcessJobObject {}

    impl ProcessJobObject {
        pub fn new() -> std::io::Result<Self> {
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return Err(std::io::Error::last_os_error());
                }
                let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok_set = SetInformationJobObject(
                    job,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                    &info as *const _ as *const c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok_set == 0 {
                    let err = std::io::Error::last_os_error();
                    CloseHandle(job);
                    return Err(err);
                }
                Ok(Self(job))
            }
        }

        pub(crate) fn assign(&self, proc_handle: HANDLE) -> std::io::Result<()> {
            if self.0.is_null() {
                return Err(std::io::Error::other("job object handle is null"));
            }
            unsafe {
                if AssignProcessToJobObject(self.0, proc_handle) == 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        }

        pub fn terminate(&self) -> std::io::Result<()> {
            if self.0.is_null() {
                return Err(std::io::Error::other("job object handle is null"));
            }
            unsafe {
                if TerminateJobObject(self.0, 1) == 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        }
    }

    impl Drop for ProcessJobObject {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    CloseHandle(self.0);
                }
                self.0 = std::ptr::null_mut();
            }
        }
    }

    /// Resume all threads of a process spawned with `CREATE_SUSPENDED` (delegates to shared `aetherdroid_lab` helper).
    #[cfg(test)]
    pub fn resume_process_threads(pid: u32) -> std::io::Result<()> {
        aetherdroid_lab::resume_suspended_process(pid)
            .map_err(|e| std::io::Error::other(e.to_string()))
    }

    /// Mark an open Windows file as NTFS sparse (`FSCTL_SET_SPARSE`); fails closed on error (P1-06).
    pub(crate) fn set_file_sparse(handle: HANDLE) -> std::io::Result<()> {
        const FSCTL_SET_SPARSE: u32 = 0x0009_00C4;
        let mut returned: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                FSCTL_SET_SPARSE,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    /// Crash-safe atomic file replacement with backup retention via Win32 `ReplaceFileW` (P0-01).
    pub fn replace_file_atomic(
        target: &std::path::Path,
        replacement: &std::path::Path,
        backup: &std::path::Path,
    ) -> std::io::Result<()> {
        use std::os::windows::ffi::OsStrExt;
        let to_wide = |p: &std::path::Path| -> Vec<u16> {
            p.as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        };
        let t = to_wide(target);
        let r = to_wide(replacement);
        let b = to_wide(backup);
        let ok = unsafe {
            ReplaceFileW(
                t.as_ptr(),
                r.as_ptr(),
                b.as_ptr(),
                0, // Microsoft docs mark REPLACEFILE_WRITE_THROUGH as unsupported (P0-01)
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
}

/// Discovered source-built `aether-runtime` installation paths.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AetherRuntimePaths {
    pub root_dir: PathBuf,
    pub vm_executable: PathBuf,
    pub qemu_img: Option<PathBuf>,
    pub gfxstream_dll: Option<PathBuf>,
    pub adb_bin: Option<PathBuf>,
}

/// Discovered source-built **AetherOS** Android system image edition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AetherOsImageSpec {
    pub id: String,
    pub display_name: String,
    pub edition: String, // "gaming" | "lite" | "developer"
    pub android_version: String,
    pub api_level: u32,
    pub abi: String,
    pub native_bridge: String,
    pub arm64_digitalis: bool,
    pub virtio_balloon: bool,
    pub gms_included: bool,
    pub image_dir: PathBuf,
    pub installed: bool,
    pub size_mb: u64,
    pub description: String,
}

/// Registered snapshot entry stored in `<instance_dir>/snapshots/manifest.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotRecord {
    pub id: Uuid,
    pub name: String,
    pub filename: String,
    pub format: String,
    pub size_bytes: u64,
    pub created_utc: String,
}

/// Validate a string before writing it into an Android AVD `.ini` value (prevents INI injection).
pub fn validate_ini_value(field: &str, value: &str) -> Result<()> {
    if value.trim().is_empty() {
        return Err(BackendError::Unavailable(format!(
            "INI field `{field}` must not be empty"
        )));
    }
    if value.len() > 128
        || value
            .chars()
            .any(|c| c.is_control() || matches!(c, '\r' | '\n' | '\0' | '=' | '[' | ']'))
    {
        return Err(BackendError::Unavailable(format!(
            "INI field `{field}` contains forbidden control or INI syntax characters"
        )));
    }
    Ok(())
}

/// Locate our source-built Qt-free `aether-runtime` installation using portable relative search paths
/// first (`AETHERDROID_RUNTIME_ROOT`, next to executable, workspace `runtime/aether-runtime`).
pub fn find_aether_runtime() -> Option<AetherRuntimePaths> {
    let mut candidates = Vec::new();
    if let Ok(env_rt) = std::env::var("AETHERDROID_RUNTIME_ROOT") {
        candidates.push(PathBuf::from(env_rt));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("aether-runtime"));
            candidates.push(dir.join("runtime").join("aether-runtime"));
            if let Some(p1) = dir.parent() {
                candidates.push(p1.join("aether-runtime"));
                candidates.push(p1.join("runtime").join("aether-runtime"));
                if let Some(p2) = p1.parent() {
                    candidates.push(p2.join("dist").join("aether-runtime"));
                    candidates.push(p2.join("runtime").join("aether-runtime"));
                }
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("runtime").join("aether-runtime"));
    }

    for root in candidates {
        let vm_candidates = [
            root.join("qemu")
                .join("windows-x86_64")
                .join("aether-vm-x86_64.exe"),
            root.join("qemu")
                .join("windows-x86_64")
                .join("qemu-system-x86_64-headless.exe"),
            root.join("aether-vm-x86_64.exe"),
        ];
        if let Some(vm_exe) = vm_candidates.into_iter().find(|p| p.is_file()) {
            let qemu_img = [root.join("aether-qemu-img.exe"), root.join("qemu-img.exe")]
                .into_iter()
                .find(|p| p.is_file());
            let gfxstream_dll = [
                root.join("lib64").join("libgfxstream_backend.dll"),
                root.join("lib64").join("libOpenglRender.dll"),
            ]
            .into_iter()
            .find(|p| p.is_file());

            // Prefer bundled runtime platform-tools, then sibling android-sdk platform-tools, then PATH.
            let mut adb_candidates = vec![root.join("platform-tools").join("adb.exe")];
            if let Some(parent) = root.parent() {
                adb_candidates.push(
                    parent
                        .join("android-sdk")
                        .join("platform-tools")
                        .join("adb.exe"),
                );
            }
            if let Ok(sdk_env) = std::env::var("ANDROID_SDK_ROOT") {
                adb_candidates.push(
                    PathBuf::from(sdk_env)
                        .join("platform-tools")
                        .join("adb.exe"),
                );
            }
            let adb_bin = adb_candidates.into_iter().find(|p| p.is_file());

            return Some(AetherRuntimePaths {
                root_dir: root,
                vm_executable: vm_exe,
                qemu_img,
                gfxstream_dll,
                adb_bin,
            });
        }
    }
    None
}

/// Candidate directories containing source-built AetherOS system images.
pub fn aether_os_search_roots(runtime_root: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(env_os) = std::env::var("AETHERDROID_OS_IMAGES_DIR") {
        roots.push(PathBuf::from(env_os));
    }
    if let Some(rt) = runtime_root {
        roots.push(rt.join("aether-os"));
        if let Some(parent) = rt.parent() {
            roots.push(parent.join("aether-os"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd.join("runtime").join("aether-os"));
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent();
        for _ in 0..4 {
            if let Some(d) = cur {
                roots.push(d.join("runtime").join("aether-os"));
                roots.push(d.join("aether-os"));
                cur = d.parent();
            }
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        roots.push(
            PathBuf::from(local)
                .join("aetherdroid")
                .join("AetherDroid")
                .join("data")
                .join("aether-os"),
        );
    }
    roots
}

/// Validate that a directory holds a complete bootable AetherOS / emu64xa image set.
pub fn validate_aether_os_dir(dir: &Path) -> bool {
    let required = [
        "system.img",
        "ramdisk.img",
        "kernel-ranchu",
        "userdata.img",
        "build.prop",
        "advancedFeatures.ini",
    ];
    required.iter().all(|f| dir.join(f).is_file())
}

/// Validate that a directory holds a bootable Cuttlefish-native `crosvm` GPT image set (`aetheros-16-crosvm`).
pub fn validate_aether_os_crosvm_dir(dir: &Path) -> bool {
    dir.join("os_disk.img").is_file()
        && dir.join("kernel").is_file()
        && dir.join("build.prop").is_file()
}

/// Parse key=value properties from an Android `build.prop` or `advancedFeatures.ini`.
pub fn parse_ini_props(path: &Path) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if let Ok(raw) = fs::read_to_string(path) {
        for line in raw.lines() {
            let trimmed = line.trim().trim_start_matches('\u{feff}');
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once('=') {
                map.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
    }
    map
}

/// Inspect an installed AetherOS directory honestly from its actual `build.prop` and files.
fn inspect_installed_aether_os(
    id: &str,
    name: &str,
    edition: &str,
    desc: &str,
    dir: PathBuf,
) -> AetherOsImageSpec {
    let props = parse_ini_props(&dir.join("build.prop"));
    let release = props
        .get("ro.build.version.release")
        .cloned()
        .unwrap_or_else(|| "unknown".into());
    let api = props
        .get("ro.build.version.sdk")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    // Never default a missing native bridge property to Berberis!
    let nb = props
        .get("ro.dalvik.vm.native.bridge")
        .cloned()
        .unwrap_or_else(|| "none".into());
    let digitalis = nb.contains("berberis");
    let abi = props
        .get("ro.product.cpu.abilist")
        .cloned()
        .unwrap_or_else(|| {
            if digitalis {
                "x86_64,arm64-v8a".into()
            } else {
                "x86_64".into()
            }
        });
    // Only claim virtio_balloon & GMS absence from verified build metadata / props
    let virtio_balloon = props
        .get("ro.aetheros.virtio_balloon")
        .is_some_and(|v| v == "true" || v == "1")
        || dir
            .join("legal")
            .join("android")
            .join("system.txt")
            .is_file();
    let gms_included = props
        .get("ro.com.google.gmsversion")
        .is_some_and(|v| !v.is_empty());

    let size_bytes: u64 = fs::read_dir(&dir)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .filter_map(|e| e.metadata().ok())
        .map(|m| m.len())
        .sum();

    AetherOsImageSpec {
        id: id.into(),
        display_name: name.into(),
        edition: edition.into(),
        android_version: release,
        api_level: api,
        abi,
        native_bridge: nb,
        arm64_digitalis: digitalis,
        virtio_balloon,
        gms_included,
        image_dir: dir,
        installed: true,
        size_mb: size_bytes / (1024 * 1024),
        description: desc.into(),
    }
}

/// Catalog of AetherOS independent source-built image editions.
/// Never maps one single directory to multiple installed editions (P1-07):
/// `aetheros-16` (the default Gaming build) maps ONLY to `aetheros-16-gaming` unless separate
/// edition directories (`aetheros-16-lite`, `aetheros-16-dev`) are genuinely built and staged.
pub fn aether_os_image_catalog(runtime_root: Option<&Path>) -> Vec<AetherOsImageSpec> {
    let roots = aether_os_search_roots(runtime_root);
    let defs: &[(&str, &str, &str, &str, bool, bool, &str)] = &[
        (
            "aetheros-16-crosvm",
            "AetherOS 16 · Native crosvm WHPX (Cuttlefish GPT)",
            "crosvm",
            "aetheros-16-crosvm",
            false,
            true,
            "Cuttlefish-native AOSP 16 QPR2 GPT image for our BSD-3-Clause Windows WHPX crosvm VMM (SHM v2 display transport, Lavapipe/2D software fallback, loopback ADB, zero proprietary Google binaries).",
        ),
        (
            "aetheros-16-gaming",
            "AetherOS 16 · Gaming Edition (Digitalis ARM64)",
            "gaming",
            "aetheros-16-gaming",
            true, // may match canonical `aetheros-16` directory if edition matches gaming
            false,
            "Source-built AOSP 16 QPR2 with Digitalis ARM64 native bridge, ANGLE-on-Vulkan, virtio-balloon reclamation, and Aether Home. Zero proprietary Google binaries redistributed.",
        ),
        (
            "aetheros-16-lite",
            "AetherOS 16 · Lite Edition (AFK / Multi-Instance)",
            "lite",
            "aetheros-16-lite",
            false,
            false,
            "Minimal source-built AOSP 16 QPR2 with Digitalis ARM64 and virtio-balloon free-page reclamation tuned for lowest RAM and multi-instance AFK density.",
        ),
        (
            "aetheros-16-dev",
            "AetherOS 16 · Developer Edition (ADB + Debug)",
            "developer",
            "aetheros-16-dev",
            false,
            false,
            "Source-built AOSP 16 QPR2 userdebug image with Digitalis ARM64, full ADB root/debugging, and developer profiling tools.",
        ),
    ];

    defs.iter()
        .map(
            |&(id, name, edition, subdir, allow_canonical, is_crosvm, desc)| {
                let found_dir = roots.iter().find_map(|r| {
                    let direct = r.join(subdir);
                    if is_crosvm {
                        if validate_aether_os_crosvm_dir(&direct) {
                            return Some(direct);
                        }
                        return None;
                    }
                    if validate_aether_os_dir(&direct) {
                        return Some(direct);
                    }
                    if allow_canonical {
                        let canonical = r.join("aetheros-16");
                        if validate_aether_os_dir(&canonical) {
                            let props = parse_ini_props(&canonical.join("build.prop"));
                            let prop_ed = props
                                .get("ro.aetheros.edition")
                                .map(String::as_str)
                                .unwrap_or("gaming");
                            if prop_ed == edition {
                                return Some(canonical);
                            }
                        }
                    }
                    None
                });

                if let Some(dir) = found_dir {
                    inspect_installed_aether_os(id, name, edition, desc, dir)
                } else {
                    AetherOsImageSpec {
                        id: id.into(),
                        display_name: name.into(),
                        edition: edition.into(),
                        android_version: "16".into(),
                        api_level: 36,
                        abi: "x86_64,arm64-v8a".into(),
                        native_bridge: "uninstalled".into(),
                        arm64_digitalis: false,
                        virtio_balloon: false,
                        gms_included: false,
                        image_dir: roots
                            .first()
                            .cloned()
                            .unwrap_or_else(|| PathBuf::from("runtime/aether-os"))
                            .join(subdir),
                        installed: false,
                        size_mb: 0,
                        description: desc.into(),
                    }
                }
            },
        )
        .collect()
}

/// Strictly resolve an `image_id` to its exact installed AetherOS edition (fail closed on unknown/uninstalled IDs).
pub fn resolve_aether_os_image(
    runtime_root: Option<&Path>,
    image_id: &str,
) -> Result<AetherOsImageSpec> {
    let catalog = aether_os_image_catalog(runtime_root);
    let normalized = if image_id == "aetheros-16" {
        "aetheros-16-gaming"
    } else {
        image_id
    };
    catalog
        .into_iter()
        .find(|s| s.id == normalized && s.installed)
        .ok_or_else(|| {
            BackendError::Unavailable(format!(
                "Requested AetherOS edition `{image_id}` is not installed. Build/install that edition via `aether-os` or explicitly select an installed image."
            ))
        })
}

/// Check `advancedFeatures.ini` inside an image directory to determine whether `EncryptUserData=on`.
fn image_encrypt_userdata(image_dir: &Path) -> bool {
    let props = parse_ini_props(&image_dir.join("advancedFeatures.ini"));
    props
        .get("EncryptUserData")
        .is_some_and(|v| v.eq_ignore_ascii_case("on"))
}

const QUICKBOOT_FINGERPRINT_FILE: &str = "aether-quickboot-fingerprint.txt";
const QUICKBOOT_SENTINEL_FILE: &str = ".aether-quickboot-in-progress";
const USERDATA_GEN_FILE: &str = "aether-userdata-gen.txt";
const MAX_EXTRA_FEATURES_LEN: usize = 128;

/// Approved developer-only feature toggles accepted via `AETHER_EMU_EXTRA_FEATURES` (P1-04 / P2-17).
/// Safety-controlled policy features (`GuestAngle`, `VulkanSnapshots`, `EncryptUserData`,
/// `ForceLavapipe`, `ForceSwiftshader`) are reserved exclusively for `aetherdroid_lab::GraphicsPolicy`
/// so inherited environment variables can never contradict centralized graphics policy.
const ALLOWED_EXTRA_FEATURES: &[&str] = &[
    "VulkanNullOptionalStrings",
    "-VulkanNullOptionalStrings",
    "VulkanIgnoredHandles",
    "-VulkanIgnoredHandles",
];

/// Validate optional `AETHER_EMU_EXTRA_FEATURES` against a strict allowlist and length cap (P1-04 / P2-17).
pub fn parse_validated_extra_features(raw: &str) -> Result<Vec<String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    if trimmed.len() > MAX_EXTRA_FEATURES_LEN {
        return Err(BackendError::Unavailable(format!(
            "AETHER_EMU_EXTRA_FEATURES exceeds maximum length ({MAX_EXTRA_FEATURES_LEN} bytes)"
        )));
    }
    let mut out = Vec::new();
    for part in trimmed.split(',') {
        let tok = part.trim();
        if tok.is_empty() {
            return Err(BackendError::Unavailable(
                "AETHER_EMU_EXTRA_FEATURES contains an empty feature token".into(),
            ));
        }
        if !ALLOWED_EXTRA_FEATURES.contains(&tok) {
            return Err(BackendError::Unavailable(format!(
                "AETHER_EMU_EXTRA_FEATURES contains disallowed or conflicting feature `{tok}`"
            )));
        }
        out.push(tok.to_string());
    }
    aetherdroid_lab::validate_extra_feature_tokens(&out).map_err(|e| {
        BackendError::Unavailable(format!("AETHER_EMU_EXTRA_FEATURES rejected: {e}"))
    })?;
    Ok(out)
}

fn sha256_file_hex(path: &Path) -> Result<String> {
    let mut f = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn sha256_optional_file_hex(path: &Path) -> Result<String> {
    if !path.is_file() {
        return Ok("missing".into());
    }
    sha256_file_hex(path)
}

/// Read or initialize the per-AVD userdata disk generation token (bumped on restore or mode toggle).
pub fn read_or_init_userdata_generation(avd_dir: &Path) -> Result<String> {
    let gen_path = avd_dir.join(USERDATA_GEN_FILE);
    if let Ok(existing) = fs::read_to_string(&gen_path) {
        let s = existing.trim();
        if !s.is_empty() {
            return Ok(s.to_string());
        }
    }
    let initial = "gen-1".to_string();
    fs::create_dir_all(avd_dir)?;
    fs::write(&gen_path, &initial)?;
    Ok(initial)
}

/// Atomically advance the per-AVD userdata generation so any prior Quickboot RAM snapshot
/// can never match after disk restoration or Quickboot mode changes (P1-02 / P1-03).
pub fn bump_userdata_generation(avd_dir: &Path) -> Result<String> {
    fs::create_dir_all(avd_dir)?;
    let next = format!("gen-{}", Uuid::new_v4().simple());
    fs::write(avd_dir.join(USERDATA_GEN_FILE), &next)?;
    Ok(next)
}

fn remove_or_quarantine_dir(dir: &Path) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    match fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(rm_err) => {
            let parent = dir.parent().unwrap_or_else(|| Path::new("."));
            let qname = format!("default_boot.quarantine.{}", Uuid::new_v4().simple());
            let qpath = parent.join(qname);
            fs::rename(dir, &qpath).map_err(|ren_err| {
                BackendError::Unavailable(format!(
                    "failed to remove ({rm_err}) or quarantine ({ren_err}) stale Quickboot snapshot at {}",
                    dir.display()
                ))
            })
        }
    }
}

/// Fail-closed invalidation of all Quickboot RAM snapshot state and userdata generation bump (P1-02 / P1-03).
pub fn invalidate_quickboot_snapshots(avd_dir: &Path) -> Result<()> {
    let default_snap_dir = avd_dir.join("snapshots").join("default_boot");
    remove_or_quarantine_dir(&default_snap_dir)?;
    let fp_path = avd_dir.join(QUICKBOOT_FINGERPRINT_FILE);
    if fp_path.exists() {
        fs::remove_file(&fp_path)?;
    }
    let sentinel_path = avd_dir.join(QUICKBOOT_SENTINEL_FILE);
    if sentinel_path.exists() {
        fs::remove_file(&sentinel_path)?;
    }
    let _ = bump_userdata_generation(avd_dir)?;
    Ok(())
}

fn file_has_qcow2_magic(path: &Path) -> bool {
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).is_ok() && magic == *b"QFI\xfb"
}

const QUICKBOOT_RECOVERY_MARKER: &str = ".aether-quickboot-recovery-needed";

/// Transactional guard for offline Quickboot mode transitions (P1-03 / P2-04).
/// Preserves ALL prior disk artifacts (raw userdata backup, retiring QCOW2 overlay, retiring
/// snapshot dir, fingerprint, sentinel, and previous userdata generation) via reversible renames
/// until `commit()` is called AFTER daemon config persistence succeeds; on `rollback()` or
/// uncommitted `Drop`, restores all prior disk artifacts and reports any restoration errors.
pub struct QuickbootTransitionTxn {
    avd_dir: Option<PathBuf>,
    raw_target: Option<PathBuf>,
    bak_raw: Option<PathBuf>,
    created_raw_target: bool,
    qcow2_overlay: Option<PathBuf>,
    retiring_qcow2: Option<PathBuf>,
    default_boot_dir: Option<PathBuf>,
    retiring_default_boot: Option<PathBuf>,
    fp_file: Option<PathBuf>,
    retiring_fp: Option<PathBuf>,
    sentinel_file: Option<PathBuf>,
    retiring_sentinel: Option<PathBuf>,
    prev_userdata_gen: Option<String>,
    gen_modified: bool,
    finalized: bool,
    /// Persistent coordinator snapshot operation lease held from BEFORE the first
    /// mutating rename/recovery until AFTER `commit()` or `rollback()`/`Drop` completes (R3-P1-05).
    snapshot_lease: Option<SnapshotLeaseGuard>,
}

impl QuickbootTransitionTxn {
    fn noop() -> Self {
        Self {
            avd_dir: None,
            raw_target: None,
            bak_raw: None,
            created_raw_target: false,
            qcow2_overlay: None,
            retiring_qcow2: None,
            default_boot_dir: None,
            retiring_default_boot: None,
            fp_file: None,
            retiring_fp: None,
            sentinel_file: None,
            retiring_sentinel: None,
            prev_userdata_gen: None,
            gen_modified: false,
            finalized: true,
            snapshot_lease: None,
        }
    }

    /// Finalize the transition after config persistence succeeds by deleting temporary backup files,
    /// releasing the coordinator snapshot lease ONLY AFTER all disk cleanup completes (R3-P1-05).
    pub fn commit(mut self) {
        self.finalized = true;
        if let Some(ref bak) = self.bak_raw {
            let _ = fs::remove_file(bak);
        }
        if let Some(ref ret) = self.retiring_qcow2 {
            let _ = fs::remove_file(ret);
        }
        if let Some(ref ret) = self.retiring_default_boot {
            let _ = remove_or_quarantine_dir(ret);
        }
        if let Some(ref ret) = self.retiring_fp {
            let _ = fs::remove_file(ret);
        }
        if let Some(ref ret) = self.retiring_sentinel {
            let _ = fs::remove_file(ret);
        }
        if let Some(lease) = self.snapshot_lease.take() {
            if let Err(e) = lease.release() {
                tracing::warn!(error = %e, "failed releasing Quickboot transition snapshot lease after commit");
            }
        }
    }

    /// Roll back disk replacement, overlay retirement, snapshot staging, and userdata generation
    /// on persistence failure. Releases the coordinator snapshot lease ONLY AFTER rollback completes (R3-P1-05).
    pub fn rollback(mut self) -> Result<()> {
        self.finalized = true;
        let res = self.rollback_inner();
        if let Some(lease) = self.snapshot_lease.take() {
            if let Err(e) = lease.release() {
                tracing::warn!(error = %e, "failed releasing Quickboot transition snapshot lease after rollback");
            }
        }
        res
    }

    fn rollback_inner(&mut self) -> Result<()> {
        let mut errs: Vec<String> = Vec::new();

        if let Some(ref raw_target) = self.raw_target {
            if let Some(ref bak) = self.bak_raw {
                if bak.is_file() {
                    if raw_target.is_file() {
                        #[cfg(windows)]
                        {
                            let scratch = raw_target.with_extension("rollback_discard");
                            match win_job::replace_file_atomic(raw_target, bak, &scratch) {
                                Ok(()) => {
                                    let _ = fs::remove_file(&scratch);
                                }
                                Err(e) => errs.push(format!(
                                    "restore raw userdata {} from {}: {e}",
                                    raw_target.display(),
                                    bak.display()
                                )),
                            }
                        }
                        #[cfg(not(windows))]
                        {
                            if let Err(e) = fs::rename(bak, raw_target) {
                                errs.push(format!(
                                    "restore raw userdata {} from {}: {e}",
                                    raw_target.display(),
                                    bak.display()
                                ));
                            }
                        }
                    } else if let Err(e) = fs::rename(bak, raw_target) {
                        errs.push(format!(
                            "rename raw backup {} -> {}: {e}",
                            bak.display(),
                            raw_target.display()
                        ));
                    }
                } else {
                    errs.push(format!(
                        "expected raw userdata backup missing: {}",
                        bak.display()
                    ));
                }
            } else if self.created_raw_target && raw_target.is_file() {
                if let Err(e) = fs::remove_file(raw_target) {
                    errs.push(format!(
                        "remove newly created raw userdata {}: {e}",
                        raw_target.display()
                    ));
                }
            }
        }

        if let (Some(ref qcow2), Some(ref ret)) = (&self.qcow2_overlay, &self.retiring_qcow2) {
            if ret.is_file() {
                if let Err(e) = fs::rename(ret, qcow2) {
                    errs.push(format!(
                        "restore retired QCOW2 {} -> {}: {e}",
                        ret.display(),
                        qcow2.display()
                    ));
                }
            } else if !qcow2.is_file() {
                errs.push(format!("retired QCOW2 overlay missing: {}", ret.display()));
            }
        }

        if let (Some(ref snap), Some(ref ret)) =
            (&self.default_boot_dir, &self.retiring_default_boot)
        {
            if ret.exists() {
                if let Err(e) = fs::rename(ret, snap) {
                    errs.push(format!(
                        "restore retired default_boot {} -> {}: {e}",
                        ret.display(),
                        snap.display()
                    ));
                }
            } else if !snap.exists() {
                errs.push(format!(
                    "retired default_boot snapshot missing during rollback: {}",
                    ret.display()
                ));
            }
        }

        if let (Some(ref fp), Some(ref ret)) = (&self.fp_file, &self.retiring_fp) {
            if ret.is_file() {
                if let Err(e) = fs::rename(ret, fp) {
                    errs.push(format!(
                        "restore retired fingerprint {} -> {}: {e}",
                        ret.display(),
                        fp.display()
                    ));
                }
            } else if !fp.is_file() {
                errs.push(format!(
                    "retired fingerprint file missing during rollback: {}",
                    ret.display()
                ));
            }
        }

        if let (Some(ref sent), Some(ref ret)) = (&self.sentinel_file, &self.retiring_sentinel) {
            if ret.is_file() {
                if let Err(e) = fs::rename(ret, sent) {
                    errs.push(format!(
                        "restore retired sentinel {} -> {}: {e}",
                        ret.display(),
                        sent.display()
                    ));
                }
            } else if !sent.is_file() {
                errs.push(format!(
                    "retired sentinel file missing during rollback: {}",
                    ret.display()
                ));
            }
        }

        if self.gen_modified {
            if let Some(ref avd_dir) = self.avd_dir {
                let gen_path = avd_dir.join(USERDATA_GEN_FILE);
                match &self.prev_userdata_gen {
                    Some(prev_gen) => {
                        if let Err(e) = fs::write(&gen_path, prev_gen) {
                            errs.push(format!(
                                "restore previous userdata generation {}: {e}",
                                gen_path.display()
                            ));
                        }
                    }
                    None => {
                        if gen_path.exists() {
                            if let Err(e) = fs::remove_file(&gen_path) {
                                errs.push(format!(
                                    "remove newly created userdata generation {}: {e}",
                                    gen_path.display()
                                ));
                            }
                        }
                    }
                }
            }
        }

        if errs.is_empty() {
            Ok(())
        } else {
            let mut msg = format!("Quickboot rollback incomplete: {}", errs.join("; "));
            if let Some(ref avd_dir) = self.avd_dir {
                if let Err(me) = fs::write(avd_dir.join(QUICKBOOT_RECOVERY_MARKER), &msg) {
                    msg.push_str(&format!("; ALSO failed to write recovery marker: {me}"));
                }
            }
            Err(BackendError::Unavailable(msg))
        }
    }
}

impl Drop for QuickbootTransitionTxn {
    fn drop(&mut self) {
        if !self.finalized {
            self.finalized = true;
            if let Err(e) = self.rollback_inner() {
                tracing::error!(error = %e, "uncommitted QuickbootTransitionTxn drop rollback failed");
            }
        }
        if let Some(lease) = self.snapshot_lease.take() {
            if let Err(e) = lease.release() {
                tracing::warn!(error = %e, "failed releasing Quickboot transition snapshot lease in Drop");
            }
        }
    }
}

/// Begin a recoverable offline Quickboot mode transition (P1-03 / P1-11 / P2-04).
/// Stages existing RAM snapshots/eligibility files via reversible renames, prepares atomic
/// QCOW2 -> sparse raw flattening when disabling Quickboot (protected by coordinator snapshot lease
/// + verified `aether-qemu-img.exe` SHA-256), and advances userdata generation.
pub fn begin_quickboot_mode_transition(
    instance_dir: &Path,
    enable_quickboot: bool,
    qemu_img: Option<&Path>,
) -> Result<QuickbootTransitionTxn> {
    let policy_mode = GraphicsPolicyMode::resolve_from_env(None)?;
    begin_quickboot_mode_transition_with_policy(
        instance_dir,
        enable_quickboot,
        qemu_img,
        policy_mode,
        None,
    )
}

pub fn begin_quickboot_mode_transition_with_policy(
    instance_dir: &Path,
    enable_quickboot: bool,
    qemu_img: Option<&Path>,
    policy_mode: GraphicsPolicyMode,
    owning_pending_lease: Option<(Uuid, Uuid)>,
) -> Result<QuickbootTransitionTxn> {
    begin_quickboot_mode_transition_inner(
        instance_dir,
        enable_quickboot,
        qemu_img,
        policy_mode,
        owning_pending_lease,
        true,
    )
}

fn begin_quickboot_mode_transition_inner(
    instance_dir: &Path,
    enable_quickboot: bool,
    qemu_img: Option<&Path>,
    policy_mode: GraphicsPolicyMode,
    owning_pending_lease: Option<(Uuid, Uuid)>,
    acquire_coordinator_lease: bool,
) -> Result<QuickbootTransitionTxn> {
    let avd_root = instance_dir.join("avd");
    let Some(avd_dir) = find_avd_dir(&avd_root) else {
        return Ok(QuickbootTransitionTxn::noop());
    };

    // Determine whether QCOW2 flattening is required BEFORE performing any mutating recovery or rename,
    // and acquire the coordinator snapshot lease FIRST so the ENTIRE transaction (recovery, renames,
    // conversion, generation update, commit, and rollback) executes inside one protected lease (R3-P1-05).
    let qcow2_overlay_check = avd_dir.join("userdata-qemu.img.qcow2");
    let raw_target_check = avd_dir.join("userdata-qemu.img");
    let needs_qcow2_flatten = !enable_quickboot
        && (qcow2_overlay_check.is_file()
            || (raw_target_check.is_file() && file_has_qcow2_magic(&raw_target_check)));

    let validated_qimg = if needs_qcow2_flatten {
        Some(qemu_img.filter(|p| p.is_file()).ok_or_else(|| {
            BackendError::Unavailable(
                "cannot disable Quickboot while QCOW2 userdata exists without aether-qemu-img to flatten the backing chain".into(),
            )
        })?)
    } else {
        qemu_img.filter(|p| p.is_file())
    };

    let snapshot_lease = if acquire_coordinator_lease {
        let canonical_inst_id = instance_dir
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "unknown".into());
        let op_name = if needs_qcow2_flatten {
            "quickboot_flatten_qcow2"
        } else {
            "quickboot_metadata_transition"
        };
        Some(
            LabCoordinator::open_default()?.acquire_snapshot_lease(&SnapshotPreflightRequest {
                agent_id: std::env::var("AETHER_AGENT_ID")
                    .unwrap_or_else(|_| "aetherdroid-backend".into()),
                instance_id: canonical_inst_id,
                policy_mode,
                operation: op_name.into(),
                qemu_img_path: validated_qimg.map(|p| p.to_path_buf()),
                is_quickboot_save: false,
                owning_vm_lease_id: owning_pending_lease.map(|(id, _)| id),
                owning_vm_owner_token: owning_pending_lease.map(|(_, tok)| tok),
            })?,
        )
    } else {
        None
    };

    recover_interrupted_userdata_restore(&avd_dir)?;
    // Distinguish absent generation file from real I/O read errors (R4-P1-03).
    let gen_path = avd_dir.join(USERDATA_GEN_FILE);
    let prev_gen = match fs::read_to_string(&gen_path) {
        Ok(s) => Some(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(BackendError::Io(e)),
    };

    let mut txn = QuickbootTransitionTxn {
        avd_dir: Some(avd_dir.clone()),
        raw_target: None,
        bak_raw: None,
        created_raw_target: false,
        qcow2_overlay: None,
        retiring_qcow2: None,
        default_boot_dir: None,
        retiring_default_boot: None,
        fp_file: None,
        retiring_fp: None,
        sentinel_file: None,
        retiring_sentinel: None,
        prev_userdata_gen: prev_gen,
        gen_modified: false,
        finalized: false,
        snapshot_lease,
    };

    // Reversibly retire prior RAM snapshots & eligibility markers (deleted ONLY on commit(), P2-04).
    let default_boot = avd_dir.join("snapshots").join("default_boot");
    if default_boot.exists() {
        let ret = avd_dir.join("snapshots").join(format!(
            ".default_boot.retiring.{}",
            Uuid::new_v4().simple()
        ));
        fs::rename(&default_boot, &ret)?;
        txn.default_boot_dir = Some(default_boot);
        txn.retiring_default_boot = Some(ret);
    }
    let fp_path = avd_dir.join(QUICKBOOT_FINGERPRINT_FILE);
    if fp_path.is_file() {
        let ret = avd_dir.join(format!(
            ".quickboot-fp.retiring.{}",
            Uuid::new_v4().simple()
        ));
        fs::rename(&fp_path, &ret)?;
        txn.fp_file = Some(fp_path);
        txn.retiring_fp = Some(ret);
    }
    let sentinel_path = avd_dir.join(QUICKBOOT_SENTINEL_FILE);
    if sentinel_path.is_file() {
        let ret = avd_dir.join(format!(
            ".quickboot-sentinel.retiring.{}",
            Uuid::new_v4().simple()
        ));
        fs::rename(&sentinel_path, &ret)?;
        txn.sentinel_file = Some(sentinel_path);
        txn.retiring_sentinel = Some(ret);
    }

    if !enable_quickboot {
        let qcow2_overlay = avd_dir.join("userdata-qemu.img.qcow2");
        let raw_target = avd_dir.join("userdata-qemu.img");
        let src_qcow2 = if qcow2_overlay.is_file() {
            Some(qcow2_overlay.clone())
        } else if raw_target.is_file() && file_has_qcow2_magic(&raw_target) {
            Some(raw_target.clone())
        } else {
            None
        };

        if let Some(src_qcow2) = src_qcow2 {
            let qimg = validated_qimg.ok_or_else(|| {
                BackendError::Unavailable(
                    "cannot disable Quickboot while QCOW2 userdata exists without aether-qemu-img to flatten the backing chain".into(),
                )
            })?;

            let src_str = src_qcow2.to_string_lossy();
            let src_clean = src_str.strip_prefix(r"\\?\").unwrap_or(&src_str);
            let info_out = Command::new(qimg)
                .args(["info", "--output=json", src_clean])
                .stdin(Stdio::null())
                .output()?;
            if !info_out.status.success() {
                return Err(BackendError::Unavailable(format!(
                    "qemu-img info failed while flattening QCOW2 userdata: {}",
                    String::from_utf8_lossy(&info_out.stderr).trim()
                )));
            }
            let virt_size = serde_json::from_slice::<serde_json::Value>(&info_out.stdout)
                .ok()
                .and_then(|v| v.get("virtual-size").and_then(|n| n.as_u64()))
                .filter(|&sz| sz > 0)
                .ok_or_else(|| {
                    BackendError::Unavailable(
                        "qemu-img info did not report a positive virtual-size for QCOW2 userdata"
                            .into(),
                    )
                })?;

            let tmp_raw =
                avd_dir.join(format!(".userdata.flatten.{}.tmp", Uuid::new_v4().simple()));
            let bak_raw = avd_dir.join(format!(".userdata.backup.{}.bak", Uuid::new_v4().simple()));
            let f = fs::File::create(&tmp_raw)?;
            #[cfg(windows)]
            if let Err(e) = win_job::set_file_sparse(f.as_raw_handle()) {
                drop(f);
                let _ = fs::remove_file(&tmp_raw);
                return Err(BackendError::Unavailable(format!(
                    "failed to enable NTFS sparse attribute on flattened raw userdata: {e}"
                )));
            }
            if let Err(e) = f.set_len(virt_size) {
                drop(f);
                let _ = fs::remove_file(&tmp_raw);
                return Err(BackendError::Io(e));
            }
            drop(f);

            let tmp_str = tmp_raw.to_string_lossy();
            let tmp_clean = tmp_str.strip_prefix(r"\\?\").unwrap_or(&tmp_str);
            let conv = Command::new(qimg)
                .args([
                    "convert", "-n", "-f", "qcow2", "-O", "raw", src_clean, tmp_clean,
                ])
                .stdin(Stdio::null())
                .output()?;
            if !conv.status.success() || !tmp_raw.is_file() {
                let _ = fs::remove_file(&tmp_raw);
                return Err(BackendError::Unavailable(format!(
                    "qemu-img convert failed while flattening QCOW2 userdata: {}",
                    String::from_utf8_lossy(&conv.stderr).trim()
                )));
            }

            // Atomically swap raw target while PRESERVING `bak_raw` until `txn.commit()`.
            if raw_target.is_file() {
                #[cfg(windows)]
                {
                    if let Err(e) = win_job::replace_file_atomic(&raw_target, &tmp_raw, &bak_raw) {
                        let mut detail = format!(
                            "atomic ReplaceFileW failed while flattening QCOW2 userdata: {e}"
                        );
                        if !raw_target.is_file() && bak_raw.is_file() {
                            if let Err(re) = fs::rename(&bak_raw, &raw_target) {
                                detail.push_str(&format!(
                                    "; ALSO failed to restore {} from {}: {re}",
                                    raw_target.display(),
                                    bak_raw.display()
                                ));
                            }
                        }
                        let _ = fs::remove_file(&tmp_raw);
                        return Err(BackendError::Unavailable(detail));
                    }
                }
                #[cfg(not(windows))]
                {
                    fs::rename(&raw_target, &bak_raw)?;
                    if let Err(e) = fs::rename(&tmp_raw, &raw_target) {
                        let mut detail = format!("rename flattened raw userdata failed: {e}");
                        if let Err(re) = fs::rename(&bak_raw, &raw_target) {
                            detail.push_str(&format!(
                                "; ALSO failed to restore {} from {}: {re}",
                                raw_target.display(),
                                bak_raw.display()
                            ));
                        }
                        let _ = fs::remove_file(&tmp_raw);
                        return Err(BackendError::Unavailable(detail));
                    }
                }
                txn.raw_target = Some(raw_target.clone());
                txn.bak_raw = Some(bak_raw);
            } else {
                fs::rename(&tmp_raw, &raw_target)?;
                txn.raw_target = Some(raw_target.clone());
                txn.created_raw_target = true;
            }

            // Retire QCOW2 overlay via reversible rename rather than immediate delete!
            if qcow2_overlay.is_file() {
                let retiring = avd_dir.join(format!(
                    ".userdata.qcow2.retiring.{}",
                    Uuid::new_v4().simple()
                ));
                fs::rename(&qcow2_overlay, &retiring)?;
                txn.qcow2_overlay = Some(qcow2_overlay);
                txn.retiring_qcow2 = Some(retiring);
            }
        }
    }

    // Mark gen_modified BEFORE writing so partial-write failures still trigger rollback cleanup (R4-P1-03).
    txn.gen_modified = true;
    let _ = bump_userdata_generation(&avd_dir)?;
    Ok(txn)
}

/// Convenience helper for standalone offline Quickboot mode transitions (flattens & commits).
pub fn transition_quickboot_mode(
    instance_dir: &Path,
    enable_quickboot: bool,
    qemu_img: Option<&Path>,
) -> Result<()> {
    let txn = begin_quickboot_mode_transition(instance_dir, enable_quickboot, qemu_img)?;
    txn.commit();
    Ok(())
}

/// Protected Quickboot snapshot reset (clears `snapshots/default_boot` and eligibility markers
/// strictly inside a coordinator snapshot operation lease, using fallible metadata/directory checks
/// and post-delete absence verification, R3-P1-05 / R4-P2-02).
pub fn reset_quickboot_snapshots_with_policy(
    instance_dir: &Path,
    policy_mode: GraphicsPolicyMode,
) -> Result<bool> {
    let avd_root = instance_dir.join("avd");
    let entries = match fs::read_dir(&avd_root) {
        Ok(it) => it,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(BackendError::Io(e)),
    };
    let mut avd_dir: Option<PathBuf> = None;
    for entry in entries {
        let entry = entry?;
        let p = entry.path();
        if p.extension().is_some_and(|ext| ext == "avd") {
            let meta = fs::symlink_metadata(&p)?;
            if meta.is_dir() && !meta.file_type().is_symlink() {
                avd_dir = Some(p);
                break;
            }
        }
    }
    let Some(avd_dir) = avd_dir else {
        return Ok(false);
    };
    let canonical_inst_id = instance_dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "unknown".into());
    let lease =
        LabCoordinator::open_default()?.acquire_snapshot_lease(&SnapshotPreflightRequest {
            agent_id: std::env::var("AETHER_AGENT_ID")
                .unwrap_or_else(|_| "aetherdroid-backend".into()),
            instance_id: canonical_inst_id,
            policy_mode,
            operation: "quickboot_reset".into(),
            qemu_img_path: None,
            is_quickboot_save: false,
            owning_vm_lease_id: None,
            owning_vm_owner_token: None,
        })?;
    let res = (|| -> Result<bool> {
        let mut removed_any = false;
        let default_boot = avd_dir.join("snapshots").join("default_boot");
        match fs::symlink_metadata(&default_boot) {
            Ok(_) => {
                remove_or_quarantine_dir(&default_boot)?;
                removed_any = true;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(BackendError::Io(e)),
        }
        for marker in [QUICKBOOT_FINGERPRINT_FILE, QUICKBOOT_SENTINEL_FILE] {
            let p = avd_dir.join(marker);
            match fs::symlink_metadata(&p) {
                Ok(_) => {
                    fs::remove_file(&p)?;
                    removed_any = true;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(BackendError::Io(e)),
            }
        }
        for check in [
            default_boot,
            avd_dir.join(QUICKBOOT_FINGERPRINT_FILE),
            avd_dir.join(QUICKBOOT_SENTINEL_FILE),
        ] {
            match fs::symlink_metadata(&check) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Ok(_) => {
                    return Err(BackendError::Unavailable(format!(
                        "Quickboot artifact still present after reset: {}",
                        check.display()
                    )));
                }
                Err(e) => return Err(BackendError::Io(e)),
            }
        }
        Ok(removed_any)
    })();
    if let Err(e) = lease.release() {
        tracing::warn!(error = %e, "failed releasing quickboot_reset snapshot lease");
    }
    res
}

/// Cryptographic compatibility fingerprint (v2) for opt-in RAM-state Quickboot snapshots (P1-02).
/// Hashes `aether-vm-x86_64.exe`, `libgfxstream_backend.dll`, `kernel-ranchu`, `ramdisk.img`,
/// `system.img`, and `VerifiedBootParams.textproto` using SHA-256, and includes encryption mode,
/// effective feature flags, edition, hardware geometry, and per-AVD userdata generation.
#[allow(clippy::too_many_arguments)]
pub fn compute_quickboot_fingerprint(
    rt: &AetherRuntimePaths,
    image_dir: &Path,
    avd_dir: &Path,
    cfg: &InstanceConfig,
    edition: &str,
    gpu_mode: &str,
    encrypt_userdata: bool,
    effective_features: &str,
) -> Result<String> {
    let vm_sha = sha256_file_hex(&rt.vm_executable)?;
    let gfx_sha = match rt.gfxstream_dll.as_deref() {
        Some(p) => sha256_optional_file_hex(p)?,
        None => "none".into(),
    };
    let kern_sha = sha256_file_hex(&image_dir.join("kernel-ranchu"))?;
    let ramdisk_sha = sha256_file_hex(&image_dir.join("ramdisk.img"))?;
    let sys_sha = sha256_file_hex(&image_dir.join("system.img"))?;
    let vbmeta_sha = sha256_optional_file_hex(&image_dir.join("VerifiedBootParams.textproto"))?;
    let userdata_gen = read_or_init_userdata_generation(avd_dir)?;

    let mut canonical = Sha256::new();
    let payload = format!(
        "v2|vm={vm_sha}|gfx={gfx_sha}|kern={kern_sha}|ramdisk={ramdisk_sha}|sys={sys_sha}|vb={vbmeta_sha}|enc={encrypt_userdata}|feat={effective_features}|ed={edition}|ram={}|vcpu={}|gpu={gpu_mode}|disp={}x{}x{}|lowram={}|ugen={userdata_gen}",
        cfg.ram_mb.clamp(1024, 16384),
        cfg.vcpus.clamp(1, 16),
        cfg.display.width,
        cfg.display.height,
        cfg.display.dpi,
        cfg.ram_mb < 2560,
    );
    canonical.update(payload.as_bytes());
    Ok(format!("v2:{:x}", canonical.finalize()))
}

/// Distinct Quickboot lifecycle outcome recorded at VM stop (P1-01).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickbootStopOutcome {
    ColdShutdown,
    QuickbootSaved,
    QuickbootInvalidated,
}

/// Validate or invalidate `<avd_dir>/snapshots/default_boot` before a Quickboot launch (P1-02).
/// Fails closed if invalidation/quarantine fails. Does NOT commit fingerprint eligibility before
/// launch — eligibility is written ONLY after a verified clean snapshot save in `stop()`.
/// Returns `true` if a compatible Quickboot RAM snapshot was preserved for load, or `false` if
/// stale/crashed Quickboot state was cleared (forcing `-no-snapshot-load` cold boot).
pub fn prepare_quickboot_state(avd_dir: &Path, expected_fp: &str) -> Result<bool> {
    let default_snap_dir = avd_dir.join("snapshots").join("default_boot");
    let snap_pb = default_snap_dir.join("snapshot.pb");
    let fp_path = avd_dir.join(QUICKBOOT_FINGERPRINT_FILE);
    let sentinel_path = avd_dir.join(QUICKBOOT_SENTINEL_FILE);

    let prev_crashed = sentinel_path.is_file();
    let stored_fp = fs::read_to_string(&fp_path).unwrap_or_default();
    let fp_matches = !stored_fp.is_empty() && stored_fp.trim() == expected_fp;
    let has_valid_pb = snap_pb.is_file() && fs::metadata(&snap_pb).is_ok_and(|m| m.len() > 0);

    let preserved = if !prev_crashed && fp_matches && has_valid_pb {
        // Consume eligibility until THIS session cleanly saves a new snapshot.
        fs::remove_file(&fp_path)?;
        true
    } else {
        remove_or_quarantine_dir(&default_snap_dir)?;
        if fp_path.exists() {
            fs::remove_file(&fp_path)?;
        }
        if sentinel_path.exists() {
            fs::remove_file(&sentinel_path)?;
        }
        false
    };

    fs::write(&sentinel_path, expected_fp)?;
    Ok(preserved)
}

/// Capture the pre-launch SHA-256 of a preserved `snapshots/default_boot/snapshot.pb` (P1-01).
/// Never downgrades hashing failures to `None` while keeping `preserved == true`: on missing,
/// empty, or unreadable `snapshot.pb`, invalidates `default_boot` and forces a clean cold boot.
fn capture_prelaunch_quickboot_digest(
    avd_dir: &Path,
    preserved: bool,
) -> Result<(bool, Option<String>)> {
    if !preserved {
        return Ok((false, None));
    }
    let default_snap_dir = avd_dir.join("snapshots").join("default_boot");
    let snap_pb = default_snap_dir.join("snapshot.pb");
    let non_empty = snap_pb.is_file() && fs::metadata(&snap_pb).is_ok_and(|m| m.len() > 0);
    if non_empty {
        match sha256_file_hex(&snap_pb) {
            Ok(sha) => return Ok((true, Some(sha))),
            Err(e) => {
                tracing::warn!(
                    path = %snap_pb.display(),
                    error = %e,
                    "pre-launch Quickboot snapshot.pb hashing failed; invalidating snapshot and forcing cold boot"
                );
            }
        }
    }
    remove_or_quarantine_dir(&default_snap_dir)?;
    let fp_path = avd_dir.join(QUICKBOOT_FINGERPRINT_FILE);
    if fp_path.exists() {
        fs::remove_file(&fp_path)?;
    }
    Ok((false, None))
}

/// Evaluate shutdown evidence and either commit Quickboot snapshot eligibility or invalidate/clean
/// partial snapshot artifacts while keeping the crash sentinel armed (P1-01).
/// Fails closed if:
/// - graceful shutdown was not cleanly confirmed (`!graceful_requested`),
/// - the VM exited abnormally or non-zero,
/// - `log_path` is unreadable, invalid UTF-8, or contains snapshot save failure messages, or
/// - `snapshots/default_boot/snapshot.pb` is missing, empty, or identical to the pre-launch digest
///   (proving no fresh RAM snapshot was written during this session).
pub fn finalize_quickboot_on_stop(
    avd_dir: &Path,
    log_path: &Path,
    expected_fp: Option<&str>,
    pre_launch_pb_sha256: Option<&str>,
    exit_status: Option<std::process::ExitStatus>,
    graceful_requested: bool,
) -> Result<QuickbootStopOutcome> {
    let Some(fp) = expected_fp else {
        return Ok(QuickbootStopOutcome::ColdShutdown);
    };

    let default_snap_dir = avd_dir.join("snapshots").join("default_boot");
    let snap_pb = default_snap_dir.join("snapshot.pb");
    let fp_path = avd_dir.join(QUICKBOOT_FINGERPRINT_FILE);
    let sentinel_path = avd_dir.join(QUICKBOOT_SENTINEL_FILE);

    // Require readable UTF-8 current-session log with zero snapshot save errors AND zero GPU
    // device-loss signatures (P1-01 / R7-P1-03).
    let log_readable_and_clean = fs::read(log_path)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .is_some_and(|log_txt| {
            !log_txt.contains("unable to save default_boot")
                && !log_txt.contains("Quickboot save failed")
                && !log_txt.contains("Unable to save snapshot")
                && aetherdroid_lab::detect_gpu_device_loss_signature(&log_txt).is_none()
        });

    // Require fresh, non-empty snapshot.pb whose digest differs from any preserved pre-launch copy (P1-01).
    let pb_fresh = snap_pb.is_file()
        && fs::metadata(&snap_pb).is_ok_and(|m| m.len() > 0)
        && sha256_file_hex(&snap_pb)
            .ok()
            .is_some_and(|cur_sha| pre_launch_pb_sha256 != Some(cur_sha.as_str()));

    let clean_exit = graceful_requested && exit_status.is_some_and(|s| s.success());

    if clean_exit && pb_fresh && log_readable_and_clean {
        fs::write(&fp_path, fp)?;
        if sentinel_path.exists() {
            fs::remove_file(&sentinel_path)?;
        }
        return Ok(QuickbootStopOutcome::QuickbootSaved);
    }

    // Abnormal exit, failed ADB shutdown, timeout, forced kill, unreadable log, or stale/failed snapshot:
    // fail-closed erase/quarantine partial snapshot directory, remove eligibility, and keep sentinel armed.
    remove_or_quarantine_dir(&default_snap_dir)?;
    if fp_path.exists() {
        fs::remove_file(&fp_path)?;
    }
    fs::write(&sentinel_path, "invalidated_unclean_or_save_failed")?;
    Ok(QuickbootStopOutcome::QuickbootInvalidated)
}

/// Live handle to a running source-built `aether-vm-x86_64.exe` instance.
pub struct RunningAetherInstance {
    pub child: Child,
    #[cfg(windows)]
    job: Arc<win_job::ProcessJobObject>,
    pub lease_guard: Option<VmLeaseGuard>,
    pub instance_id: String,
    watchdog_stop: Arc<AtomicBool>,
    pub effective_graphics_policy: GraphicsPolicyMode,
    pub effective_uses_host_gpu: bool,
    pub effective_gpu_arg: String,
    pub console_port: u16,
    pub grpc_port: u16,
    pub adb_serial: String,
    pub adb_bin: PathBuf,
    pub avd_name: String,
    pub avd_dir: PathBuf,
    pub shm_mapping_name: String,
    pub shm_event_name: String,
    pub runtime_root: PathBuf,
    pub qemu_img: Option<PathBuf>,
    pub log_path: PathBuf,
    pub quickboot_enabled: bool,
    pub quickboot_fingerprint: Option<String>,
    pub pre_launch_snapshot_pb_sha256: Option<String>,
    pub last_stop_outcome: QuickbootStopOutcome,
    exited_status: Option<std::process::ExitStatus>,
    device_loss_reported: bool,
    quickboot_finalized: bool,
    exit_finalized: bool,
}

/// Inspect the trailing 256 KiB of a VM runtime log for Vulkan/DXGI/gfxstream device-loss signatures.
pub fn inspect_log_for_device_loss(log_path: &Path) -> Option<&'static str> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = fs::File::open(log_path).ok()?;
    let len = file.metadata().ok()?.len();
    const MAX_TAIL_BYTES: u64 = 256 * 1024;
    if len > MAX_TAIL_BYTES {
        let _ = file.seek(SeekFrom::End(-(MAX_TAIL_BYTES as i64)));
    }
    let mut buf = Vec::with_capacity(len.min(MAX_TAIL_BYTES) as usize);
    file.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    aetherdroid_lab::detect_gpu_device_loss_signature(&text)
}

/// Exact non-blocking liveness state distinguishing confirmed process exit from uncertain poll errors (R7-P1-01).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmPollState {
    Running,
    ConfirmedExited(std::process::ExitStatus),
    Uncertain,
}

impl VmPollState {
    /// Returns `true` for both `Running` and `Uncertain` so callers NEVER run exit cleanup,
    /// disarm watchdogs, or release leases without confirmed process exit (R7-P1-01).
    pub fn should_treat_as_alive(self) -> bool {
        !matches!(self, Self::ConfirmedExited(_))
    }
}

/// Core GPU device-loss inspection & fail-closed recorder callback (R7-P0-02).
/// Only returns `Ok(Some(signature))` after `record_fn` confirms durable persistence.
#[allow(clippy::too_many_arguments)]
pub fn record_device_loss_with_recorder<F>(
    uses_host_gpu: bool,
    log_path: &Path,
    exit_status: Option<std::process::ExitStatus>,
    unexpected_pre_stop_crash: bool,
    record_fn: F,
) -> std::result::Result<Option<&'static str>, String>
where
    F: FnOnce(&'static str, Option<i32>) -> std::result::Result<(), String>,
{
    if !uses_host_gpu {
        return Ok(None);
    }
    let detected_sig = inspect_log_for_device_loss(log_path);
    let signature = match detected_sig {
        Some(sig) => sig,
        None if unexpected_pre_stop_crash && exit_status.is_some_and(|st| !st.success()) => {
            "unexpected_hw_gpu_vm_exit"
        }
        None => return Ok(None),
    };
    let exit_code = exit_status.and_then(|s| s.code());
    record_fn(signature, exit_code)?;
    Ok(Some(signature))
}

/// Persist a GPU device-loss event via `coord` and ONLY return `Ok(Some(signature))` after
/// persistence is confirmed (R7-P0-02). Never marks protection armed when recording fails.
#[allow(clippy::too_many_arguments)]
pub fn record_device_loss_via_coordinator(
    coord: &LabCoordinator,
    instance_id: &str,
    vm_pid: u32,
    mode: GraphicsPolicyMode,
    uses_host_gpu: bool,
    log_path: &Path,
    exit_status: Option<std::process::ExitStatus>,
    unexpected_pre_stop_crash: bool,
) -> std::result::Result<Option<&'static str>, String> {
    record_device_loss_with_recorder(
        uses_host_gpu,
        log_path,
        exit_status,
        unexpected_pre_stop_crash,
        |signature, exit_code| {
            coord
                .record_gpu_device_loss(instance_id, vm_pid, mode, signature, exit_code)
                .map(|_| ())
                .map_err(|e| format!("failed persisting GPU device-loss hold for {signature}: {e}"))
        },
    )
}

impl RunningAetherInstance {
    /// Launch a source-built, Qt-free `aether-vm-x86_64.exe` instance using the centralized
    /// `Aether Lab Coordinator` and `GraphicsPolicyMode` resolved from environment (`SafeSoftwareQa` default).
    pub fn spawn(
        rt: &AetherRuntimePaths,
        image_dir: &Path,
        api_level: u32,
        edition: &str,
        instance_dir: &Path,
        cfg: &InstanceConfig,
    ) -> Result<Self> {
        Self::spawn_with_policy_and_token(
            rt,
            image_dir,
            api_level,
            edition,
            instance_dir,
            cfg,
            None,
            None,
        )
    }

    pub fn spawn_with_policy(
        rt: &AetherRuntimePaths,
        image_dir: &Path,
        api_level: u32,
        edition: &str,
        instance_dir: &Path,
        cfg: &InstanceConfig,
        policy_override: Option<GraphicsPolicyMode>,
    ) -> Result<Self> {
        Self::spawn_with_policy_and_token(
            rt,
            image_dir,
            api_level,
            edition,
            instance_dir,
            cfg,
            policy_override,
            None,
        )
    }

    /// Launch a source-built, Qt-free `aether-vm-x86_64.exe` instance directly with WHPX,
    /// centralized `Aether Lab Coordinator` reservation, runtime SHA-256 verification,
    /// centralized `GraphicsPolicyMode`, Windows Job Object containment, atomic single-lock
    /// commit + resume, independent 45-second hard-deadline software isolation watchdog,
    /// and unpredictable Win32 SHM v2 framebuffers.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_with_policy_and_token(
        rt: &AetherRuntimePaths,
        image_dir: &Path,
        api_level: u32,
        edition: &str,
        instance_dir: &Path,
        cfg: &InstanceConfig,
        policy_override: Option<GraphicsPolicyMode>,
        hw_reservation_token: Option<Uuid>,
    ) -> Result<Self> {
        validate_adb_policy(&cfg.network, false)?;
        validate_ini_value("instance.name", &cfg.name)?;
        validate_ini_value("device.manufacturer", &cfg.device.manufacturer)?;
        validate_ini_value("device.model", &cfg.device.model)?;

        if !rt.vm_executable.is_file() {
            return Err(BackendError::Unavailable(format!(
                "source-built Aether Runtime executable not found at {}",
                rt.vm_executable.display()
            )));
        }
        if !validate_aether_os_dir(image_dir) {
            return Err(BackendError::Unavailable(format!(
                "incomplete AetherOS system image directory at {}",
                image_dir.display()
            )));
        }

        // Reject out-of-range console ports instead of silently clamping into collisions (P0-03).
        let console_port = cfg.network.adb_host_port;
        if !(CONSOLE_PORT_MIN..=CONSOLE_PORT_MAX).contains(&console_port)
            || !console_port.is_multiple_of(2)
        {
            return Err(BackendError::Unavailable(format!(
                "console port {console_port} must be an even port in {CONSOLE_PORT_MIN}..={CONSOLE_PORT_MAX}"
            )));
        }
        let grpc_port = 8554 + (console_port - CONSOLE_PORT_MIN);

        let policy_mode = GraphicsPolicyMode::resolve_from_env(policy_override)?;
        let encrypt_userdata = image_encrypt_userdata(image_dir);
        let extra_raw = std::env::var("AETHER_EMU_EXTRA_FEATURES").unwrap_or_default();
        let validated_extras = parse_validated_extra_features(&extra_raw)?;

        // Fail-closed machine-wide Aether Lab Coordinator admission & graphics policy resolution:
        // verifies EMERGENCY_STOP, runtime binary SHA-256 integrity, calling daemon non-quarantine,
        // active user gaming guard, driver health hold, hardware approval windows, untracked VMs,
        // concurrent VM limits, CPU/RAM budgets, and Vulkan loader >= 1.3.234.
        let coordinator = LabCoordinator::open_default()?;
        let mut lease_guard = coordinator.preflight_and_acquire_vm(&VmLeaseRequest {
            backend: BackendRuntimeKind::AetherRuntime,
            agent_id: std::env::var("AETHER_AGENT_ID").unwrap_or_else(|_| "aetherdroidd".into()),
            workspace_path: std::env::current_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            instance_id: cfg.id.to_string(),
            mode: policy_mode,
            requested_backend: cfg.graphics,
            vcpus: cfg.vcpus.clamp(1, 16),
            ram_mb: cfg.ram_mb.clamp(1024, 16384),
            quickboot_enabled: cfg.quickboot_enabled,
            encrypt_userdata,
            uses_snapshots: cfg.quickboot_enabled,
            extra_features: validated_extras,
            runtime_root: rt.root_dir.clone(),
            executable_override: Some(rt.vm_executable.clone()),
            daemon_exe: std::env::current_exe().ok(),
            owner_pid_override: None,
            owner_identity_override: None,
            hw_reservation_token,
        })?;
        let graphics_plan = lease_guard.graphics_plan.clone();
        let gpu_mode = graphics_plan.gpu_arg.as_str();
        let features = graphics_plan.feature_flag_csv();

        // Unpredictable 128-bit CSPRNG launch nonce prevents same-session SHM spoofing & collision.
        let launch_nonce = Uuid::new_v4().simple().to_string();
        let shm_name = shm_mapping_name(console_port, &launch_nonce);
        let evt_name = shm_event_name(console_port, &launch_nonce);
        let shm_slot_bytes = required_shm_slot_size(cfg.display.width, cfg.display.height);

        let avd_name = format!(
            "aether_{}",
            cfg.id
                .to_string()
                .replace('-', "")
                .chars()
                .take(12)
                .collect::<String>()
        );
        let avd_home = instance_dir.join("avd");
        let avd_dir = avd_home.join(format!("{avd_name}.avd"));
        let emu_home = instance_dir.join("emulator-home");
        let logs_dir = instance_dir.join("logs");
        fs::create_dir_all(&avd_dir)?;
        fs::create_dir_all(&emu_home)?;
        fs::create_dir_all(&logs_dir)?;

        // Recover any interrupted snapshot restore BEFORE allowing VM launch (P0-01).
        recover_interrupted_userdata_restore(&avd_dir)?;

        let sdk_shim = if rt.root_dir.join("platform-tools").is_dir() {
            rt.root_dir.clone()
        } else {
            let shim = emu_home.join("sdk");
            fs::create_dir_all(shim.join("platform-tools"))?;
            shim
        };

        let ini_content = format!(
            "avd.ini.encoding=UTF-8\npath={}\npath.rel=avd/{}.avd\ntarget=android-{}\n",
            avd_dir.display(),
            avd_name,
            api_level.max(34)
        );
        fs::write(avd_home.join(format!("{avd_name}.ini")), ini_content)?;

        let orientation = if cfg.display.width < cfg.display.height {
            "portrait"
        } else {
            "landscape"
        };
        let vm_heap = match cfg.mode {
            OperatingMode::Afk => 192,
            OperatingMode::Eco | OperatingMode::MultiInstance => 256,
            OperatingMode::Balanced | OperatingMode::Custom => 384,
            OperatingMode::Performance => 512,
        };
        let sdcard_mb = match cfg.mode {
            OperatingMode::Afk => 128,
            OperatingMode::Eco | OperatingMode::MultiInstance => 256,
            _ => 512,
        };
        let camera_val = if cfg.camera_passthrough {
            "emulated"
        } else {
            "none"
        };
        let audio_in = if cfg.microphone_passthrough {
            "yes"
        } else {
            "no"
        };
        let size_str = format!("{}x{}", cfg.display.width, cfg.display.height);

        let config_ini = format!(
            "AvdId={avd_name}\n\
             PlayStore.enabled=false\n\
             abi.type=x86_64\n\
             avd.ini.displayname={name}\n\
             avd.ini.encoding=UTF-8\n\
             disk.dataPartition.size={disk}G\n\
             fastboot.forceColdBoot={force_cold}\n\
             fastboot.forceFastBoot={force_fast}\n\
             hw.accelerometer=yes\n\
             hw.audioInput={audio_in}\n\
             hw.audioOutput={audio}\n\
             hw.battery=yes\n\
             hw.camera.back={camera_val}\n\
             hw.camera.front={camera_val}\n\
             hw.cpu.arch=x86_64\n\
             hw.cpu.ncore={vcpus}\n\
             hw.dPad=no\n\
             hw.device.manufacturer={mfg}\n\
             hw.device.name={model}\n\
             hw.gps=yes\n\
             hw.gpu.enabled=yes\n\
             hw.gpu.mode=auto\n\
             hw.initialOrientation={orientation}\n\
             hw.keyboard=yes\n\
             hw.lcd.density={dpi}\n\
             hw.lcd.height={height}\n\
             hw.lcd.width={width}\n\
             hw.lcd.vsync={fps}\n\
             hw.mainKeys=no\n\
             hw.ramSize={ram}\n\
             hw.sensors.orientation=yes\n\
             hw.sensors.proximity=yes\n\
             image.sysdir.1={sysdir}\n\
             runtime.network.latency=none\n\
             runtime.network.speed=full\n\
             sdcard.size={sdcard_mb}M\n\
             showDeviceFrame=no\n\
             skin.dynamic=no\n\
             skin.name={size_str}\n\
             skin.path={size_str}\n\
             tag.display=AetherOS\n\
             tag.id=default\n\
             userdata.useQcow2=yes\n\
             vm.heapSize={vm_heap}\n",
            name = cfg.name,
            disk = cfg.disk_size_gb.clamp(4, 128),
            force_cold = if cfg.quickboot_enabled { "no" } else { "yes" },
            force_fast = if cfg.quickboot_enabled { "yes" } else { "no" },
            audio = if cfg.audio_enabled { "yes" } else { "no" },
            vcpus = cfg.vcpus.clamp(1, 16),
            mfg = cfg.device.manufacturer,
            model = cfg.device.model,
            dpi = cfg.display.dpi,
            height = cfg.display.height,
            width = cfg.display.width,
            fps = cfg.display.fps_limit.clamp(15, 240),
            ram = cfg.ram_mb.clamp(1024, 16384),
            sysdir = image_dir.display(),
        );
        fs::write(avd_dir.join("config.ini"), config_ini)?;

        let (quickboot_preserved, quickboot_fingerprint, pre_launch_snapshot_pb_sha256) =
            if cfg.quickboot_enabled {
                let fp = compute_quickboot_fingerprint(
                    rt,
                    image_dir,
                    &avd_dir,
                    cfg,
                    edition,
                    gpu_mode,
                    encrypt_userdata,
                    &features,
                )?;
                let preserved_raw = prepare_quickboot_state(&avd_dir, &fp)?;
                let (preserved, pre_pb_sha) =
                    capture_prelaunch_quickboot_digest(&avd_dir, preserved_raw)?;
                (preserved, Some(fp), pre_pb_sha)
            } else {
                // Cold-boot mode: invalidate any prior Quickboot RAM snapshots and transactionally
                // flatten any leftover QCOW2 userdata overlay back to raw so cold boot succeeds cleanly (P1-03).
                let has_qb_state = avd_dir.join("snapshots").join("default_boot").exists()
                    || avd_dir.join(QUICKBOOT_FINGERPRINT_FILE).exists()
                    || avd_dir.join(QUICKBOOT_SENTINEL_FILE).exists()
                    || avd_dir.join("userdata-qemu.img.qcow2").is_file()
                    || file_has_qcow2_magic(&avd_dir.join("userdata-qemu.img"));
                if has_qb_state {
                    let txn = begin_quickboot_mode_transition_with_policy(
                        instance_dir,
                        false,
                        rt.qemu_img.as_deref(),
                        policy_mode,
                        Some((lease_guard.lease.lease_id, lease_guard.owner_token)),
                    )?;
                    txn.commit();
                }
                (false, None, None)
            };

        let mut args: Vec<String> = vec![
            "-avd".into(),
            avd_name.clone(),
            "-sysdir".into(),
            image_dir.display().to_string(),
            "-port".into(),
            console_port.to_string(),
            "-grpc".into(),
            grpc_port.to_string(),
            // DEF-SEC-001: enforce loopback-only binding (127.0.0.1 / [::1]) + StaticTokenAuth
            // using a fresh 64-byte CSPRNG Bearer token written to the user's discovery file.
            "-grpc-use-token".into(),
            "-gpu".into(),
            gpu_mode.into(),
            "-cores".into(),
            cfg.vcpus.clamp(1, 16).to_string(),
            "-memory".into(),
            cfg.ram_mb.clamp(1024, 16384).to_string(),
            "-no-window".into(),
            "-no-boot-anim".into(),
            "-no-metrics".into(),
            "-crash-report-mode".into(),
            "never".into(),
            "-feature".into(),
            features,
        ];

        if !cfg.quickboot_enabled {
            args.push("-no-snapshot".into());
        } else if !quickboot_preserved {
            // Safe cold boot that still saves a fresh Quickboot RAM snapshot on clean stop.
            args.push("-no-snapshot-load".into());
        }

        // Honor sub-2560 MB guest RAM targets (e.g., 1024-2048 MB AFK/Eco/MultiInstance profiles):
        // Android API >= 34 enforces a 2560 MB CDD floor in main-common.c unless `-lowram` is passed.
        if cfg.ram_mb < 2560 {
            args.push("-lowram".into());
        }

        // Android defaults to enforcing SELinux when `-selinux` is omitted; only pass
        // `-selinux permissive` for explicit Developer edition (P1-08).
        if edition == "developer" {
            args.push("-selinux".into());
            args.push("permissive".into());
        }

        if !cfg.audio_enabled {
            args.push("-no-audio".into());
        }

        let cur_path = std::env::var("PATH").unwrap_or_default();
        let rt_path_prefix = if graphics_plan.uses_host_gpu {
            format!(
                "{};{};{};{};{};{}",
                rt.root_dir.join("lib64").display(),
                rt.root_dir.join("lib64").join("gles_angle").display(),
                rt.root_dir.join("lib64").join("gles_swiftshader").display(),
                rt.root_dir.join("lib64").join("vulkan").display(),
                rt.root_dir.display(),
                cur_path
            )
        } else {
            format!(
                "{};{};{};{};{}",
                rt.root_dir.join("lib64").display(),
                rt.root_dir.join("lib64").join("gles_swiftshader").display(),
                rt.root_dir.join("lib64").join("vulkan").display(),
                rt.root_dir.display(),
                cur_path
            )
        };

        let log_path = logs_dir.join(format!("aether-vm-{console_port}.log"));
        let log_file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&log_path)?;
        let log_err = log_file.try_clone()?;

        let mut cmd = Command::new(&rt.vm_executable);
        cmd.args(&args)
            .current_dir(&rt.root_dir)
            .env("PATH", rt_path_prefix)
            .env("ANDROID_AVD_HOME", &avd_home)
            .env("ANDROID_EMULATOR_HOME", &emu_home)
            .env("ANDROID_EMULATOR_LAUNCHER_DIR", &rt.root_dir)
            .env("ANDROID_HOME", &sdk_shim)
            .env("ANDROID_SDK_ROOT", &sdk_shim)
            .env("AETHER_SHM_FB_NAME", &shm_name)
            .env("AETHER_SHM_FB_EVT", &evt_name)
            .env("AETHER_SHM_SLOT_BYTES", shm_slot_bytes.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::from(log_file))
            .stderr(Stdio::from(log_err));
        for rm_key in &graphics_plan.env_remove {
            cmd.env_remove(rm_key);
        }
        for (k, v) in &graphics_plan.env_set {
            cmd.env(k, v);
        }
        if cfg.quickboot_enabled {
            cmd.env("AETHER_ENABLE_QUICKBOOT", "1");
        } else {
            // Explicitly scrub inherited AETHER_ENABLE_QUICKBOOT so Rust and native VM never disagree (P1-04).
            cmd.env_remove("AETHER_ENABLE_QUICKBOOT");
        }

        #[cfg(windows)]
        let job = Arc::new(win_job::ProcessJobObject::new().map_err(|e| {
            BackendError::Unavailable(format!("failed to create Windows Job Object: {e}"))
        })?);

        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);

        let mut child = cmd.spawn()?;
        let pid = child.id();
        #[cfg(windows)]
        {
            if let Err(e) = job.assign(child.as_raw_handle()) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(BackendError::Unavailable(format!(
                    "failed to assign VM process {pid} to Job Object before execution: {e}"
                )));
            }
        }

        // Synchronized Phase-2 commit + pre-resume revalidation + thread resume inside ONE
        // coordinator-locked critical section (P0-2 / P1-4).
        if let Err(e) = lease_guard.commit_attach_and_resume_vm(pid) {
            #[cfg(windows)]
            let _ = job.terminate();
            let _ = child.kill();
            let _ = child.wait();
            return Err(BackendError::Lab(e));
        }

        // Establish the absolute 45-second watchdog deadline IMMEDIATELY at resume and spawn
        // an independent non-blocking deadline-enforcer thread BEFORE any sleep or module audit (R4-P1-03).
        let watchdog_deadline = Instant::now() + Duration::from_secs(45);
        let watchdog_stop = Arc::new(AtomicBool::new(false));
        let initial_verified = Arc::new(AtomicBool::new(false));
        if graphics_plan.requires_post_spawn_dll_audit {
            let timer_stop = watchdog_stop.clone();
            let timer_verified = initial_verified.clone();
            let timer_coord = coordinator.clone();
            let timer_lease_id = lease_guard.lease.lease_id;
            let timer_ft = lease_guard.lease.vm_creation_filetime.unwrap_or(0);
            let timer_img = lease_guard.lease.vm_image_path.clone().unwrap_or_default();
            #[cfg(windows)]
            let timer_job = Arc::clone(&job);
            std::thread::spawn(move || {
                // Pure deadline timer: performs ZERO blocking manifest/DLL I/O so stalled
                // module inspection can NEVER delay hard 45-second Job Object termination (R4-P1-03).
                while Instant::now() < watchdog_deadline {
                    if timer_stop.load(Ordering::SeqCst) || timer_verified.load(Ordering::SeqCst) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
                if !timer_stop.load(Ordering::SeqCst) && !timer_verified.load(Ordering::SeqCst) {
                    #[cfg(windows)]
                    let _ = timer_job.terminate();
                    let _ = aetherdroid_lab::terminate_verified_process_handle(
                        pid, timer_ft, &timer_img,
                    );
                    let _ = timer_coord.trigger_emergency_stop_if_committed_lease(
                        timer_lease_id,
                        pid,
                        timer_ft,
                        &format!(
                            "SafeSoftwareQa hard 45s timer expired without confirmed SW ICD for PID {pid}"
                        ),
                        "aether-backend-sw-deadline-timer",
                    );
                }
            });
        }

        // Early post-spawn process-tree DLL check: verifies >0 modules inspected and zero blocked
        // hardware GPU ICDs loaded.
        if graphics_plan.requires_post_spawn_dll_audit {
            std::thread::sleep(Duration::from_millis(350));
            if let Err(e) = lease_guard.verify_post_spawn_software_isolation(pid, false) {
                #[cfg(windows)]
                let _ = job.terminate();
                let _ = child.kill();
                let _ = child.wait();
                watchdog_stop.store(true, Ordering::SeqCst);
                return Err(BackendError::Lab(e));
            }
        }

        // Separate polling thread checks for positive SW ICD confirmation & blocked HW ICDs;
        // disarms ONLY the 45s deadline timer when `Instant::now() < watchdog_deadline && audit.passed`,
        // then continues monitoring the owned process tree for the entire VM lifetime (R4-P1-03).
        if graphics_plan.requires_post_spawn_dll_audit {
            let stop_flag = watchdog_stop.clone();
            let verified_flag = initial_verified.clone();
            let coord_bg = coordinator.clone();
            let lease_id = lease_guard.lease.lease_id;
            let expected_ft = lease_guard.lease.vm_creation_filetime.unwrap_or(0);
            let expected_img = lease_guard.lease.vm_image_path.clone().unwrap_or_default();
            #[cfg(windows)]
            let job_bg = Arc::clone(&job);
            std::thread::spawn(move || {
                let terminate_owned = || {
                    #[cfg(windows)]
                    let _ = job_bg.terminate();
                    let _ = aetherdroid_lab::terminate_verified_process_handle(
                        pid,
                        expected_ft,
                        &expected_img,
                    );
                };
                let arm_estop_atomically = |reason: &str| {
                    let _ = coord_bg.trigger_emergency_stop_if_committed_lease(
                        lease_id,
                        pid,
                        expected_ft,
                        reason,
                        "aether-backend-sw-watchdog",
                    );
                };
                let mut verified = false;
                loop {
                    if stop_flag.load(Ordering::SeqCst) {
                        return;
                    }
                    if matches!(
                        aetherdroid_lab::query_process_liveness(pid, expected_ft, &expected_img),
                        aetherdroid_lab::ProcessLiveness::ConfirmedDead
                    ) {
                        stop_flag.store(true, Ordering::SeqCst);
                        return;
                    }
                    let manifest_res = coord_bg.load_manifest().map_err(|e| e.to_string());
                    let audit_res = manifest_res.map(|m| {
                        aetherdroid_lab::verify_process_tree_no_hw_vulkan(
                            pid,
                            &m.blocked_hw_vulkan_dlls_in_software_mode,
                            !verified,
                        )
                    });
                    let step = evaluate_backend_sw_watchdog_step(
                        verified,
                        Instant::now(),
                        watchdog_deadline,
                        audit_res,
                    );
                    match step {
                        BackendSwWatchdogDecision::InitialVerified => {
                            verified = true;
                            verified_flag.store(true, Ordering::SeqCst);
                        }
                        BackendSwWatchdogDecision::Continue => {}
                        BackendSwWatchdogDecision::DeadlineExpired => {
                            return;
                        }
                        BackendSwWatchdogDecision::Violation { reason } => {
                            if !stop_flag.load(Ordering::SeqCst) {
                                terminate_owned();
                                arm_estop_atomically(&format!("PID {pid}: {reason}"));
                                stop_flag.store(true, Ordering::SeqCst);
                            }
                            return;
                        }
                    }
                    let sleep_ms = if verified { 5000 } else { 500 };
                    let mut slept = 0u64;
                    while slept < sleep_ms {
                        if stop_flag.load(Ordering::SeqCst) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(200));
                        slept += 200;
                    }
                }
            });
        }

        let _ = aetherdroid_governor::apply_to_process(pid, cfg.mode, cfg.cpu_affinity, false);

        let adb_bin = rt
            .adb_bin
            .clone()
            .unwrap_or_else(|| PathBuf::from("adb.exe"));

        Ok(Self {
            child,
            #[cfg(windows)]
            job,
            lease_guard: Some(lease_guard),
            instance_id: cfg.id.to_string(),
            watchdog_stop,
            effective_graphics_policy: graphics_plan.policy_mode,
            effective_uses_host_gpu: graphics_plan.uses_host_gpu,
            effective_gpu_arg: graphics_plan.gpu_arg,
            console_port,
            grpc_port,
            adb_serial: format!("emulator-{console_port}"),
            adb_bin,
            avd_name,
            avd_dir,
            shm_mapping_name: shm_name,
            shm_event_name: evt_name,
            runtime_root: rt.root_dir.clone(),
            qemu_img: rt.qemu_img.clone(),
            log_path,
            quickboot_enabled: cfg.quickboot_enabled,
            quickboot_fingerprint,
            pre_launch_snapshot_pb_sha256,
            last_stop_outcome: QuickbootStopOutcome::ColdShutdown,
            exited_status: None,
            device_loss_reported: false,
            quickboot_finalized: false,
            exit_finalized: false,
        })
    }

    pub fn lease_id(&self) -> Option<Uuid> {
        self.lease_guard.as_ref().map(|g| g.lease.lease_id)
    }

    /// Re-run loaded-DLL software isolation audit after full Android/gfxstream initialization.
    pub fn verify_software_isolation(
        &self,
        require_sw_icd_loaded: bool,
    ) -> Result<Option<ProcessDllAudit>> {
        if self.effective_graphics_policy != GraphicsPolicyMode::SafeSoftwareQa {
            return Ok(None);
        }
        let Some(ref guard) = self.lease_guard else {
            return Ok(None);
        };
        Ok(Some(guard.verify_post_spawn_software_isolation(
            self.pid(),
            require_sw_icd_loaded,
        )?))
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Non-blocking liveness poll so daemon reconciles exited VMs cleanly.
    /// Non-blocking exact poll distinguishing confirmed exit from uncertain OS poll errors (R7-P1-01).
    pub fn poll_liveness(&mut self) -> VmPollState {
        if let Some(status) = self.exited_status {
            return VmPollState::ConfirmedExited(status);
        }
        match self.child.try_wait() {
            Ok(None) => VmPollState::Running,
            Ok(Some(status)) => {
                self.exited_status = Some(status);
                VmPollState::ConfirmedExited(status)
            }
            Err(_) => VmPollState::Uncertain,
        }
    }

    /// Non-blocking liveness poll: treats `Uncertain` conservatively as STILL ALIVE so callers
    /// NEVER disarm watchdogs, release leases, or invalidate Quickboot without confirmed exit (R7-P1-01).
    pub fn is_alive(&mut self) -> bool {
        self.poll_liveness().should_treat_as_alive()
    }

    /// Inspect an exited hardware-GPU VM's log and exit status for Vulkan/DXGI device-loss signatures
    /// or unexpected non-zero crashes, arming the machine-wide `driver_health_hold` fail-closed.
    /// Marks `device_loss_reported = true` ONLY AFTER coordinator persistence succeeds (R7-P0-02).
    pub fn report_gpu_device_loss_if_needed(
        &mut self,
        exit_status: Option<std::process::ExitStatus>,
        unexpected_pre_stop_crash: bool,
    ) -> std::result::Result<Option<String>, String> {
        if self.device_loss_reported || !self.effective_uses_host_gpu {
            return Ok(None);
        }
        let detected_sig = inspect_log_for_device_loss(&self.log_path);
        let signature = match detected_sig {
            Some(sig) => sig,
            None if unexpected_pre_stop_crash && exit_status.is_some_and(|st| !st.success()) => {
                "unexpected_hw_gpu_vm_exit"
            }
            None => return Ok(None),
        };
        let coord = LabCoordinator::open_default().map_err(|e| {
            format!("failed opening LabCoordinator for GPU device-loss ({signature}): {e}")
        })?;
        let persisted = record_device_loss_via_coordinator(
            &coord,
            &self.instance_id,
            self.pid(),
            self.effective_graphics_policy,
            self.effective_uses_host_gpu,
            &self.log_path,
            exit_status,
            unexpected_pre_stop_crash,
        )?;
        if let Some(sig) = persisted {
            self.device_loss_reported = true;
            tracing::error!(
                instance_id = %self.instance_id,
                vm_pid = self.pid(),
                mode = %self.effective_graphics_policy.as_str(),
                signature = sig,
                exit_code = ?exit_status.and_then(|s| s.code()),
                "GPU device-loss / abnormal hardware VM exit persisted in LabCoordinator; runtime device-loss interlock armed"
            );
            return Ok(Some(sig.to_string()));
        }
        Ok(None)
    }

    /// Centralized, idempotent confirmed-exit cleanup across ALL exit paths (`stop`, emergency Quickboot stop,
    /// reconciliation, adoption-time cleanup, and `Drop`, R7-P1-02 / R7-P1-03 / R7-P0-02 / R8-P0-01 / R8-P1-01).
    /// - Preserves completed outcomes: subsequent `Drop` after a completed graceful stop NEVER re-runs
    ///   Quickboot invalidation or reclassifies intentional stops (`R8-P1-01`).
    /// - On coordinator device-loss persistence failure: marks `lease_guard` with `mark_unresolved_device_loss`
    ///   so neither `release()` nor `Drop` can ever silently clear the lease (`R8-P0-01`).
    fn finalize_confirmed_exit(
        &mut self,
        exit_status: Option<std::process::ExitStatus>,
        graceful_requested: bool,
        unexpected_pre_stop: bool,
    ) -> Result<Option<String>> {
        if self.exit_finalized {
            return Ok(None);
        }
        crate::grpc::cleanup_emulator_discovery_file(self.pid());
        self.watchdog_stop.store(true, Ordering::SeqCst);

        let dl_res = self.report_gpu_device_loss_if_needed(exit_status, unexpected_pre_stop);
        let effective_graceful = graceful_requested && matches!(&dl_res, Ok(None));

        let qb_res = if self.quickboot_finalized {
            Ok(self.last_stop_outcome)
        } else {
            let res = finalize_quickboot_on_stop(
                &self.avd_dir,
                &self.log_path,
                self.quickboot_fingerprint.as_deref(),
                self.pre_launch_snapshot_pb_sha256.as_deref(),
                exit_status,
                effective_graceful,
            );
            if let Ok(outcome) = res {
                self.last_stop_outcome = outcome;
                self.quickboot_finalized = true;
            }
            res
        };

        match dl_res {
            Ok(sig) => {
                if let Some(g) = self.lease_guard.take() {
                    g.release()?;
                }
                qb_res?;
                self.exit_finalized = true;
                Ok(sig)
            }
            Err(dl_err) => {
                // Fail closed (R8-P0-01): mark lease_guard with unresolved device-loss so Drop will
                // enforce CleanupRequired + interlock / EMERGENCY_STOP sentinel instead of ordinary release!
                if let Some(ref mut g) = self.lease_guard {
                    g.mark_unresolved_device_loss(dl_err.clone());
                }
                tracing::error!(
                    instance_id = %self.instance_id,
                    vm_pid = self.pid(),
                    error = %dl_err,
                    "CRITICAL: failed persisting GPU device-loss interlock; marked lease guard unresolved fail-closed"
                );
                Err(BackendError::Unavailable(dl_err))
            }
        }
    }

    /// Reconcile a confirmed unexpected VM exit observed during daemon health polling or adoption.
    /// Returns `Ok(Some(sig))` ONLY when a GPU device-loss interlock was actually persisted (R7-P0-02).
    pub fn handle_unexpected_exit(&mut self) -> Result<Option<String>> {
        let status = match self.poll_liveness() {
            VmPollState::ConfirmedExited(st) => st,
            VmPollState::Running | VmPollState::Uncertain => {
                return Err(BackendError::Unavailable(format!(
                    "refusing unexpected-exit cleanup for PID {}: process exit is not confirmed",
                    self.pid()
                )));
            }
        };
        self.finalize_confirmed_exit(Some(status), false, true)
    }

    /// Bounded graceful shutdown (3s ADB emu kill -> wait up to 4s/14s -> hard Job Object / kill termination).
    /// Requires confirmed ADB shutdown success, `status.success()`, fresh `snapshot.pb`, and readable clean
    /// VM log (with zero GPU device-loss signatures) before committing Quickboot eligibility (P1-01 / R7-P1-03).
    /// Keeps the software-isolation watchdog active until process exit is positively confirmed (R3-P1-04).
    pub fn stop(&mut self) -> Result<()> {
        // Check whether VM already exited/crashed BEFORE graceful shutdown was even requested (P1-01).
        if let VmPollState::ConfirmedExited(pre_status) = self.poll_liveness() {
            let _ = self.finalize_confirmed_exit(Some(pre_status), false, true)?;
            return Ok(());
        }

        // Revalidate shutdown-time Quickboot snapshot admission using canonical `instance_id` AND
        // owning VM lease credentials before sending `adb emu kill` (P1-11 / P1-12):
        let _qb_snap_lease = if self.quickboot_enabled {
            let own_creds = self
                .lease_guard
                .as_ref()
                .map(|g| (g.lease.lease_id, g.owner_token));
            match LabCoordinator::open_default().and_then(|c| {
                c.acquire_snapshot_lease(&SnapshotPreflightRequest {
                    agent_id: "aetherdroid-runtime".into(),
                    instance_id: self.instance_id.clone(),
                    policy_mode: self.effective_graphics_policy,
                    operation: "quickboot_shutdown_save".into(),
                    qemu_img_path: None,
                    is_quickboot_save: true,
                    owning_vm_lease_id: own_creds.map(|(id, _)| id),
                    owning_vm_owner_token: own_creds.map(|(_, tok)| tok),
                })
            }) {
                Ok(lease) => Some(lease),
                Err(_) => {
                    // Emergency/gaming shutdown path: skip Quickboot save cleanly!
                    #[cfg(windows)]
                    let _ = self.job.terminate();
                    let _ = self.child.kill();
                    let term_deadline = Instant::now() + Duration::from_secs(5);
                    while Instant::now() < term_deadline {
                        if let Ok(Some(status)) = self.child.try_wait() {
                            self.exited_status = Some(status);
                            let _ = self.finalize_confirmed_exit(Some(status), false, false)?;
                            return Ok(());
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    return Err(BackendError::Unavailable(format!(
                        "VM process {} did not terminate during emergency non-Quickboot stop",
                        self.pid()
                    )));
                }
            }
        } else {
            None
        };

        // Flush guest ext4 dirty buffers to userdata-qemu.img before signaling shutdown.
        if let Ok(mut sync_child) = Command::new(&self.adb_bin)
            .args(["-s", &self.adb_serial, "shell", "sync"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            let sync_deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < sync_deadline {
                if let Ok(Some(_)) = sync_child.try_wait() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = sync_child.kill();
            let _ = sync_child.wait();
        }

        let mut adb_kill_ok = false;
        if let Ok(mut adb_child) = Command::new(&self.adb_bin)
            .args(["-s", &self.adb_serial, "emu", "kill"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                if let Ok(Some(st)) = adb_child.try_wait() {
                    adb_kill_ok = st.success();
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            if !adb_kill_ok {
                let _ = adb_child.kill();
            }
            let _ = adb_child.wait();
        }

        // Wait up to 6s (or 14s when Quickboot is saving RAM state) for clean VM flush & exit.
        let graceful_secs = if self.quickboot_enabled { 14 } else { 6 };
        let wait_deadline = Instant::now() + Duration::from_secs(graceful_secs);
        while Instant::now() < wait_deadline {
            if let Ok(Some(status)) = self.child.try_wait() {
                self.exited_status = Some(status);
                let _ = self.finalize_confirmed_exit(Some(status), adb_kill_ok, false)?;
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        #[cfg(windows)]
        let job_term_err = self.job.terminate().err();
        let kill_err = self.child.kill().err();

        // Confirm child process actually exited before disarming watchdog or reporting stopped (P1-03 / P1-14 / R3-P1-04).
        let term_deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < term_deadline {
            if let Ok(Some(status)) = self.child.try_wait() {
                self.exited_status = Some(status);
                let _ = self.finalize_confirmed_exit(Some(status), false, false)?;
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        match self.child.try_wait() {
            Ok(Some(status)) => {
                self.exited_status = Some(status);
                let _ = self.finalize_confirmed_exit(Some(status), false, false)?;
                Ok(())
            }
            Ok(None) => {
                #[cfg(windows)]
                let detail = format!(
                    "VM process {} did not terminate within 5s (job_err={:?}, kill_err={:?})",
                    self.pid(),
                    job_term_err,
                    kill_err
                );
                #[cfg(not(windows))]
                let detail = format!(
                    "VM process {} did not terminate within 5s (kill_err={:?})",
                    self.pid(),
                    kill_err
                );
                Err(BackendError::Unavailable(detail))
            }
            Err(e) => Err(BackendError::Io(e)),
        }
    }
}

impl Drop for RunningAetherInstance {
    fn drop(&mut self) {
        if self.exit_finalized {
            return;
        }
        // Treat BOTH running (`Ok(None)`) AND uncertain (`Err(_)`) liveness as requiring owned-job
        // termination, and route ALL confirmed exits through centralized idempotent cleanup (R7-P1-02 / R8-P1-01).
        if let VmPollState::ConfirmedExited(status) = self.poll_liveness() {
            let _ = self.finalize_confirmed_exit(Some(status), false, true);
            return;
        }
        #[cfg(windows)]
        let _ = self.job.terminate();
        let _ = self.child.kill();
        if let Ok(status) = self.child.wait() {
            self.exited_status = Some(status);
            let _ = self.finalize_confirmed_exit(Some(status), false, false);
        }
    }
}

/// Recover from an interrupted userdata snapshot restore before any VM launch or snapshot op (P0-01).
/// Tracks QCOW2 (`.qcow2.bak`) and raw (`.bak`) backups independently so a surviving raw base image
/// NEVER causes a stranded QCOW2 overlay backup to be deleted!
/// Uses fallible `symlink_metadata` checks (never `Path::exists()` / `Path::is_dir()`) so any
/// metadata inspection error fails closed and NEVER proceeds to automatic backup deletion (R4-P1-02 / R5-P1-01).
pub fn recover_interrupted_userdata_restore(avd_dir: &Path) -> Result<()> {
    recover_interrupted_userdata_restore_inner(avd_dir, |marker| {
        match fs::symlink_metadata(marker) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    })
}

fn recover_interrupted_userdata_restore_inner<F>(avd_dir: &Path, probe_marker: F) -> Result<()>
where
    F: FnOnce(&Path) -> std::io::Result<bool>,
{
    match fs::symlink_metadata(avd_dir) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            return Err(BackendError::Unavailable(format!(
                "AVD path {} exists but is not a directory; refusing userdata recovery",
                avd_dir.display()
            )));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            return Err(BackendError::Unavailable(format!(
                "failed to inspect AVD directory {} before userdata recovery: {e}",
                avd_dir.display()
            )));
        }
    }

    let recovery_marker = avd_dir.join(QUICKBOOT_RECOVERY_MARKER);
    match probe_marker(&recovery_marker) {
        Ok(true) => {
            let detail = fs::read_to_string(&recovery_marker)
                .unwrap_or_else(|_| "incomplete Quickboot rollback marker present".into());
            return Err(BackendError::Unavailable(format!(
                "AVD at {} requires explicit Quickboot recovery before startup or backup cleanup ({detail})",
                avd_dir.display()
            )));
        }
        Ok(false) => {}
        Err(e) => {
            return Err(BackendError::Unavailable(format!(
                "cannot inspect Quickboot recovery marker {}: {e}; refusing automatic backup cleanup",
                recovery_marker.display()
            )));
        }
    }
    let qcow2_live = avd_dir.join("userdata-qemu.img.qcow2");
    let raw_live = avd_dir.join("userdata-qemu.img");
    let mut has_qcow2 = qcow2_live.is_file();
    let mut has_raw = raw_live.is_file();

    let mut qcow2_backups: Vec<PathBuf> = Vec::new();
    let mut raw_backups: Vec<PathBuf> = Vec::new();
    let mut temps: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(avd_dir)?.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(".userdata.backup.") && name.ends_with(".qcow2.bak") {
            qcow2_backups.push(p);
        } else if name.starts_with(".userdata.backup.") && name.ends_with(".bak") {
            raw_backups.push(p);
        } else if name.starts_with(".userdata.restore.") && name.ends_with(".tmp") {
            temps.push(p);
        }
    }

    let sort_by_mtime = |list: &mut Vec<PathBuf>| {
        list.sort_by_key(|p| {
            fs::metadata(p)
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
        });
    };

    if !has_qcow2 && !qcow2_backups.is_empty() {
        sort_by_mtime(&mut qcow2_backups);
        let newest = qcow2_backups.pop().unwrap();
        fs::rename(&newest, &qcow2_live).map_err(|e| {
            BackendError::Unavailable(format!(
                "interrupted QCOW2 snapshot restore detected and backup recovery failed ({} -> {}): {e}",
                newest.display(),
                qcow2_live.display()
            ))
        })?;
        has_qcow2 = true;
    }

    if !has_raw && !raw_backups.is_empty() {
        sort_by_mtime(&mut raw_backups);
        let newest = raw_backups.pop().unwrap();
        fs::rename(&newest, &raw_live).map_err(|e| {
            BackendError::Unavailable(format!(
                "interrupted raw snapshot restore detected and backup recovery failed ({} -> {}): {e}",
                newest.display(),
                raw_live.display()
            ))
        })?;
        has_raw = true;
    }

    if has_qcow2 {
        for b in qcow2_backups {
            let _ = fs::remove_file(b);
        }
    }
    if has_raw {
        for b in raw_backups {
            let _ = fs::remove_file(b);
        }
    }
    if has_qcow2 || has_raw {
        for t in temps {
            let _ = fs::remove_file(t);
        }
    }
    Ok(())
}

fn load_snapshot_manifest(snaps_dir: &Path) -> Result<Vec<SnapshotRecord>> {
    let manifest_path = snaps_dir.join("manifest.json");
    match fs::read_to_string(&manifest_path) {
        Ok(raw) => serde_json::from_str::<Vec<SnapshotRecord>>(&raw).map_err(|e| {
            BackendError::Unavailable(format!(
                "corrupted snapshot manifest at {}: {e}",
                manifest_path.display()
            ))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(BackendError::Io(e)),
    }
}

fn save_snapshot_manifest(snaps_dir: &Path, records: &[SnapshotRecord]) -> Result<()> {
    let manifest_path = snaps_dir.join("manifest.json");
    let tmp = snaps_dir.join(format!("manifest.{}.tmp", Uuid::new_v4().simple()));
    let body = serde_json::to_string_pretty(records)
        .map_err(|e| BackendError::Unavailable(format!("serialize snapshot manifest: {e}")))?;
    fs::write(&tmp, body)?;
    #[cfg(windows)]
    if manifest_path.is_file() {
        let bak = snaps_dir.join(format!("manifest.{}.bak", Uuid::new_v4().simple()));
        win_job::replace_file_atomic(&manifest_path, &tmp, &bak)?;
        let _ = fs::remove_file(&bak);
        return Ok(());
    }
    fs::rename(&tmp, &manifest_path)?;
    Ok(())
}

/// Fail-closed QCOW2 disk snapshot creation on an OFFLINE userdata disk using verified `aether-qemu-img.exe`.
/// Enforces machine-wide `LabCoordinator` snapshot operation lease (checking EMERGENCY_STOP,
/// active user gaming, QA snapshot approval, and pinned `aether-qemu-img.exe` SHA-256) for the
/// entire duration of conversion & integrity verification (P0-05 / P1-12).
pub fn create_avd_userdata_snapshot(
    instance_dir: &Path,
    snap_name: &str,
    qemu_img_bin: Option<&Path>,
) -> Result<SnapshotRecord> {
    let policy_mode = GraphicsPolicyMode::resolve_from_env(None)?;
    create_avd_userdata_snapshot_with_policy(instance_dir, snap_name, qemu_img_bin, policy_mode)
}

pub fn create_avd_userdata_snapshot_with_policy(
    instance_dir: &Path,
    snap_name: &str,
    qemu_img_bin: Option<&Path>,
    policy_mode: GraphicsPolicyMode,
) -> Result<SnapshotRecord> {
    let qimg = qemu_img_bin.filter(|p| p.is_file()).ok_or_else(|| {
        BackendError::Unavailable(
            "source-built aether-qemu-img.exe is required for verified QCOW2 snapshots".into(),
        )
    })?;
    let _snap_lease =
        LabCoordinator::open_default()?.acquire_snapshot_lease(&SnapshotPreflightRequest {
            agent_id: std::env::var("AETHER_AGENT_ID")
                .unwrap_or_else(|_| "aetherdroid-backend".into()),
            instance_id: instance_dir
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "unknown".into()),
            policy_mode,
            operation: "create_avd_userdata_snapshot".into(),
            qemu_img_path: Some(qimg.to_path_buf()),
            is_quickboot_save: false,
            owning_vm_lease_id: None,
            owning_vm_owner_token: None,
        })?;
    let avd_root = instance_dir.join("avd");
    if let Some(avd_dir) = find_avd_dir(&avd_root) {
        recover_interrupted_userdata_restore(&avd_dir)?;
    }
    let userdata_disk = find_avd_userdata_disk(&avd_root).ok_or_else(|| {
        BackendError::Unavailable(format!(
            "no userdata disk found under {}",
            avd_root.display()
        ))
    })?;
    let snaps_dir = instance_dir.join("snapshots");
    fs::create_dir_all(&snaps_dir)?;

    let snap_id = Uuid::new_v4();
    let safe_name: String = snap_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(40)
        .collect();
    let filename = format!("{safe_name}_{}.qcow2", snap_id.simple());
    let snap_tmp = snaps_dir.join(format!(".{filename}.tmp"));
    let snap_final = snaps_dir.join(&filename);

    let convert_out = Command::new(qimg)
        .args([
            "convert",
            "-O",
            "qcow2",
            &userdata_disk.to_string_lossy(),
            &snap_tmp.to_string_lossy(),
        ])
        .stdin(Stdio::null())
        .output()?;
    if !convert_out.status.success() || !snap_tmp.is_file() {
        let _ = fs::remove_file(&snap_tmp);
        return Err(BackendError::Unavailable(format!(
            "qemu-img convert failed: {}",
            String::from_utf8_lossy(&convert_out.stderr).trim()
        )));
    }

    // Verify converted QCOW2 integrity before publishing!
    let check_out = Command::new(qimg)
        .args(["check", &snap_tmp.to_string_lossy()])
        .stdin(Stdio::null())
        .output()?;
    if !check_out.status.success() {
        let _ = fs::remove_file(&snap_tmp);
        return Err(BackendError::Unavailable(format!(
            "qemu-img check failed on snapshot: {}",
            String::from_utf8_lossy(&check_out.stderr).trim()
        )));
    }

    let mut records = load_snapshot_manifest(&snaps_dir)?;
    fs::rename(&snap_tmp, &snap_final)?;
    let size_bytes = fs::metadata(&snap_final)?.len();
    let rec = SnapshotRecord {
        id: snap_id,
        name: snap_name.to_string(),
        filename,
        format: "qcow2".into(),
        size_bytes,
        created_utc: chrono::Utc::now().to_rfc3339(),
    };

    records.push(rec.clone());
    save_snapshot_manifest(&snaps_dir, &records)?;
    Ok(rec)
}

/// Fail-closed crash-safe snapshot restore by registered snapshot UUID (or registered filename).
/// Enforces canonical containment inside `instance_dir`, rejects symlinks/reparse points on both
/// snapshot root and target disk, holds a read-only no-write lock across check/info/convert,
/// requires exact `qemu-img info` virtual-size and NTFS `FSCTL_SET_SPARSE`, and swaps atomically
/// via Win32 `ReplaceFileW` with verified backup recovery (resolves P0-01 & P1-06).
pub fn restore_avd_userdata_snapshot(
    instance_dir: &Path,
    snapshot_id_or_name: &str,
    qemu_img_bin: Option<&Path>,
) -> Result<SnapshotRecord> {
    let policy_mode = GraphicsPolicyMode::resolve_from_env(None)?;
    restore_avd_userdata_snapshot_with_policy(
        instance_dir,
        snapshot_id_or_name,
        qemu_img_bin,
        policy_mode,
    )
}

pub fn restore_avd_userdata_snapshot_with_policy(
    instance_dir: &Path,
    snapshot_id_or_name: &str,
    qemu_img_bin: Option<&Path>,
    policy_mode: GraphicsPolicyMode,
) -> Result<SnapshotRecord> {
    let qimg = qemu_img_bin.filter(|p| p.is_file()).ok_or_else(|| {
        BackendError::Unavailable(
            "source-built aether-qemu-img.exe is required for verified snapshot restoration".into(),
        )
    })?;
    let _snap_lease =
        LabCoordinator::open_default()?.acquire_snapshot_lease(&SnapshotPreflightRequest {
            agent_id: std::env::var("AETHER_AGENT_ID")
                .unwrap_or_else(|_| "aetherdroid-backend".into()),
            instance_id: instance_dir
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "unknown".into()),
            policy_mode,
            operation: "restore_avd_userdata_snapshot".into(),
            qemu_img_path: Some(qimg.to_path_buf()),
            is_quickboot_save: false,
            owning_vm_lease_id: None,
            owning_vm_owner_token: None,
        })?;
    let canon_inst = fs::canonicalize(instance_dir)?;
    let snaps_dir = instance_dir.join("snapshots");
    let snaps_sym = fs::symlink_metadata(&snaps_dir)?;
    if !snaps_sym.file_type().is_dir() {
        return Err(BackendError::Unavailable(
            "snapshots root must be a regular non-symlink directory".into(),
        ));
    }
    let canon_snaps = fs::canonicalize(&snaps_dir)?;
    if !canon_snaps.starts_with(&canon_inst) {
        return Err(BackendError::Unavailable(
            "snapshots directory resolved outside instance root".into(),
        ));
    }

    let records = load_snapshot_manifest(&canon_snaps)?;
    let rec = records
        .into_iter()
        .find(|r| {
            r.id.to_string() == snapshot_id_or_name
                || r.filename == snapshot_id_or_name
                || r.name == snapshot_id_or_name
        })
        .ok_or_else(|| {
            BackendError::Unavailable(format!(
                "snapshot `{snapshot_id_or_name}` is not registered in this instance's snapshot manifest"
            ))
        })?;

    // Reject path separators in manifest filename and verify non-symlink containment.
    if rec.filename.contains('/') || rec.filename.contains('\\') || rec.filename.contains("..") {
        return Err(BackendError::Unavailable(
            "invalid snapshot filename in manifest".into(),
        ));
    }
    let cand_path = canon_snaps.join(&rec.filename);
    let sym_meta = fs::symlink_metadata(&cand_path)?;
    if !sym_meta.file_type().is_file() {
        return Err(BackendError::Unavailable(
            "snapshot path must be a regular non-symlink file".into(),
        ));
    }
    let canon_snap = fs::canonicalize(&cand_path)?;
    if !canon_snap.starts_with(&canon_snaps) {
        return Err(BackendError::Unavailable(
            "snapshot resolved outside instance snapshots directory".into(),
        ));
    }

    // Hold a read-only handle prohibiting write/delete sharing across check, info, and convert (P1-06).
    let mut snap_opts = fs::OpenOptions::new();
    snap_opts.read(true);
    #[cfg(windows)]
    snap_opts.share_mode(1 /* FILE_SHARE_READ */);
    let _snap_guard = snap_opts.open(&canon_snap)?;

    let snap_arg = canon_snap.to_string_lossy();
    let snap_arg_clean = snap_arg.strip_prefix(r"\\?\").unwrap_or(&snap_arg);

    // Verify source snapshot QCOW2 integrity BEFORE touching live userdata.
    let check_out = Command::new(qimg)
        .args(["check", snap_arg_clean])
        .stdin(Stdio::null())
        .output()?;
    if !check_out.status.success() {
        return Err(BackendError::Unavailable(format!(
            "refusing to restore corrupted QCOW2 snapshot: {}",
            String::from_utf8_lossy(&check_out.stderr).trim()
        )));
    }

    let avd_root = instance_dir.join("avd");
    let avd_sym = fs::symlink_metadata(&avd_root)?;
    if !avd_sym.file_type().is_dir() {
        return Err(BackendError::Unavailable(
            "AVD directory must be a regular non-symlink directory".into(),
        ));
    }
    let canon_avd_root = fs::canonicalize(&avd_root)?;
    if !canon_avd_root.starts_with(&canon_inst) {
        return Err(BackendError::Unavailable(
            "AVD root resolved outside instance root".into(),
        ));
    }
    // Validate non-symlink AVD directory containment BEFORE running recovery (P1-06).
    let avd_dir = find_avd_dir(&canon_avd_root).ok_or_else(|| {
        BackendError::Unavailable(format!(
            "no AVD directory under {}",
            canon_avd_root.display()
        ))
    })?;
    let avd_dir_sym = fs::symlink_metadata(&avd_dir)?;
    if !avd_dir_sym.file_type().is_dir() {
        return Err(BackendError::Unavailable(
            "AVD instance folder must be a regular non-symlink directory".into(),
        ));
    }
    let canon_avd_dir = fs::canonicalize(&avd_dir)?;
    if !canon_avd_dir.starts_with(&canon_avd_root) {
        return Err(BackendError::Unavailable(
            "AVD instance folder resolved outside instance AVD root".into(),
        ));
    }
    recover_interrupted_userdata_restore(&canon_avd_dir)?;
    // Always invalidate Quickboot RAM snapshots & advance userdata generation BEFORE replacing disk (P1-03).
    invalidate_quickboot_snapshots(&canon_avd_dir)?;

    let target = ["userdata-qemu.img.qcow2", "userdata-qemu.img"]
        .into_iter()
        .map(|f| canon_avd_dir.join(f))
        .find(|p| p.is_file())
        .ok_or_else(|| {
            BackendError::Unavailable(format!(
                "no target AVD userdata disk under {}",
                canon_avd_dir.display()
            ))
        })?;
    let target_sym = fs::symlink_metadata(&target)?;
    if !target_sym.file_type().is_file() {
        return Err(BackendError::Unavailable(
            "target userdata disk must be a regular non-symlink file".into(),
        ));
    }
    let canon_target = fs::canonicalize(&target)?;
    if !canon_target.starts_with(&canon_avd_dir) {
        return Err(BackendError::Unavailable(
            "target userdata disk resolved outside instance AVD directory".into(),
        ));
    }
    let parent = canon_avd_dir.as_path();
    let target_is_qcow2 = target
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("qcow2"));
    let tmp_restore = parent.join(format!(".userdata.restore.{}.tmp", Uuid::new_v4().simple()));
    let bak_orig = parent.join(if target_is_qcow2 {
        format!(".userdata.backup.{}.qcow2.bak", Uuid::new_v4().simple())
    } else {
        format!(".userdata.backup.{}.bak", Uuid::new_v4().simple())
    });

    // Require authoritative positive virtual-size from `qemu-img info` on BOTH QCOW2 and raw paths (P1-06).
    let info_out = Command::new(qimg)
        .args(["info", "--output=json", snap_arg_clean])
        .stdin(Stdio::null())
        .output()?;
    if !info_out.status.success() {
        return Err(BackendError::Unavailable(format!(
            "qemu-img info failed on snapshot: {}",
            String::from_utf8_lossy(&info_out.stderr).trim()
        )));
    }
    let virt_size = serde_json::from_slice::<serde_json::Value>(&info_out.stdout)
        .ok()
        .and_then(|v| v.get("virtual-size").and_then(|n| n.as_u64()))
        .filter(|&sz| sz > 0)
        .ok_or_else(|| {
            BackendError::Unavailable(
                "qemu-img info JSON did not report a positive virtual-size".into(),
            )
        })?;

    let tmp_arg = tmp_restore.to_string_lossy();
    let tmp_arg_clean = tmp_arg.strip_prefix(r"\\?\").unwrap_or(&tmp_arg);

    let conv = if target_is_qcow2 {
        Command::new(qimg)
            .args([
                "convert",
                "-f",
                "qcow2",
                "-O",
                "qcow2",
                snap_arg_clean,
                tmp_arg_clean,
            ])
            .stdin(Stdio::null())
            .output()?
    } else {
        let f = fs::File::create(&tmp_restore)?;
        #[cfg(windows)]
        if let Err(e) = win_job::set_file_sparse(f.as_raw_handle()) {
            drop(f);
            let _ = fs::remove_file(&tmp_restore);
            return Err(BackendError::Unavailable(format!(
                "failed to enable NTFS sparse attribute on restore target: {e}"
            )));
        }
        if let Err(e) = f.set_len(virt_size) {
            drop(f);
            let _ = fs::remove_file(&tmp_restore);
            return Err(BackendError::Io(e));
        }
        drop(f);

        Command::new(qimg)
            .args([
                "convert",
                "-n",
                "-f",
                "qcow2",
                "-O",
                "raw",
                snap_arg_clean,
                tmp_arg_clean,
            ])
            .stdin(Stdio::null())
            .output()?
    };
    if !conv.status.success() || !tmp_restore.is_file() {
        let _ = fs::remove_file(&tmp_restore);
        return Err(BackendError::Unavailable(format!(
            "qemu-img restore conversion failed: {}",
            String::from_utf8_lossy(&conv.stderr).trim()
        )));
    }

    // Crash-safe atomic swap via Win32 ReplaceFileW with verified rollback check (P0-01).
    #[cfg(windows)]
    {
        if let Err(replace_err) = win_job::replace_file_atomic(&target, &tmp_restore, &bak_orig) {
            let mut rollback_note = String::new();
            if !target.is_file() && bak_orig.is_file() {
                if let Err(rb_err) = fs::rename(&bak_orig, &target) {
                    rollback_note = format!("; CRITICAL rollback failed: {rb_err}");
                }
            }
            let _ = fs::remove_file(&tmp_restore);
            return Err(BackendError::Unavailable(format!(
                "atomic ReplaceFileW userdata swap failed: {replace_err}{rollback_note}"
            )));
        }
        let _ = fs::remove_file(&bak_orig);
    }
    #[cfg(not(windows))]
    {
        fs::rename(&target, &bak_orig)?;
        if let Err(e) = fs::rename(&tmp_restore, &target) {
            let rb = fs::rename(&bak_orig, &target);
            let _ = fs::remove_file(&tmp_restore);
            return Err(match rb {
                Ok(()) => BackendError::Io(e),
                Err(rb_err) => BackendError::Unavailable(format!(
                    "swap failed ({e}) AND rollback failed ({rb_err})"
                )),
            });
        }
        let _ = fs::remove_file(&bak_orig);
    }
    Ok(rec)
}

/// Verified offline clone of an AetherOS/AVD userdata disk into a destination instance (P1-05).
/// Preserves NTFS sparseness via chunked zero-skipping writes so 16 GiB sparse raw images clone
/// quickly without allocating full zero blocks.
pub fn clone_avd_userdata(
    src_instance_dir: &Path,
    dst_instance_dir: &Path,
    dst_instance_id: Uuid,
) -> Result<()> {
    let src_avd_root = src_instance_dir.join("avd");
    let Some(src_avd_dir) = find_avd_dir(&src_avd_root) else {
        // Source instance has not been booted yet; fresh empty destination is valid.
        return Ok(());
    };
    recover_interrupted_userdata_restore(&src_avd_dir)?;
    let Some(src_disk) = find_avd_userdata_disk(&src_avd_root) else {
        return Ok(());
    };

    let dst_avd_name = format!(
        "aether_{}",
        dst_instance_id
            .to_string()
            .replace('-', "")
            .chars()
            .take(12)
            .collect::<String>()
    );
    let dst_avd_root = dst_instance_dir.join("avd");
    let dst_avd_dir = dst_avd_root.join(format!("{dst_avd_name}.avd"));
    fs::create_dir_all(&dst_avd_dir)?;

    let disk_fname = src_disk
        .file_name()
        .ok_or_else(|| BackendError::Unavailable("invalid source userdata disk filename".into()))?;
    let dst_disk = dst_avd_dir.join(disk_fname);
    sparse_copy_file(&src_disk, &dst_disk)?;

    // Also copy non-empty sdcard.img if present so cloned instance preserves user files.
    let src_sd = src_avd_dir.join("sdcard.img");
    if src_sd.is_file() {
        sparse_copy_file(&src_sd, &dst_avd_dir.join("sdcard.img"))?;
    }
    Ok(())
}

/// Sparse-preserving file copy (skips all-zero 1 MiB blocks inside an NTFS sparse file).
fn sparse_copy_file(src: &Path, dst: &Path) -> Result<()> {
    let mut reader = fs::File::open(src)?;
    let total_len = reader.metadata()?.len();
    let mut writer = fs::File::create(dst)?;
    #[cfg(windows)]
    win_job::set_file_sparse(writer.as_raw_handle()).map_err(|e| {
        BackendError::Unavailable(format!("failed to enable NTFS sparse mode for clone: {e}"))
    })?;
    writer.set_len(total_len)?;

    let mut buf = vec![0u8; 1024 * 1024];
    let mut offset: u64 = 0;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let chunk = &buf[..n];
        if chunk.iter().any(|&b| b != 0) {
            writer.seek(SeekFrom::Start(offset))?;
            writer.write_all(chunk)?;
        }
        offset += n as u64;
    }
    writer.sync_all()?;
    if fs::metadata(dst)?.len() != total_len {
        return Err(BackendError::Unavailable(
            "cloned userdata length mismatch after sparse copy".into(),
        ));
    }
    Ok(())
}

/// List registered snapshots for an instance (fails closed if manifest is corrupted).
pub fn list_avd_snapshots(instance_dir: &Path) -> Result<Vec<SnapshotRecord>> {
    load_snapshot_manifest(&instance_dir.join("snapshots"))
}

fn find_avd_dir(avd_root: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(avd_root).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() && p.extension().is_some_and(|e| e == "avd") {
            return Some(p);
        }
    }
    None
}

fn find_avd_userdata_disk(avd_root: &Path) -> Option<PathBuf> {
    let avd_dir = find_avd_dir(avd_root)?;
    for fname in ["userdata-qemu.img.qcow2", "userdata-qemu.img"] {
        let cand = avd_dir.join(fname);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BackendSwWatchdogDecision {
    Continue,
    InitialVerified,
    DeadlineExpired,
    Violation { reason: String },
}

pub(crate) fn evaluate_backend_sw_watchdog_step(
    verified: bool,
    now: Instant,
    watchdog_deadline: Instant,
    audit_res: std::result::Result<aetherdroid_lab::ProcessDllAudit, String>,
) -> BackendSwWatchdogDecision {
    let audit = match audit_res {
        Ok(a) => a,
        Err(e) => {
            return BackendSwWatchdogDecision::Violation {
                reason: format!("SafeSoftwareQa watchdog manifest failure: {e}"),
            };
        }
    };
    if !audit.blocked_hw_vulkan_dlls_loaded.is_empty() {
        return BackendSwWatchdogDecision::Violation {
            reason: format!(
                "SafeSoftwareQa VM loaded blocked HW GPU DLLs: {:?}",
                audit.blocked_hw_vulkan_dlls_loaded
            ),
        };
    }
    if !verified {
        if now >= watchdog_deadline {
            return BackendSwWatchdogDecision::DeadlineExpired;
        }
        if audit.passed {
            return BackendSwWatchdogDecision::InitialVerified;
        }
    } else if (audit.alive && (audit.total_modules_inspected == 0 || !audit.errors.is_empty()))
        || (!audit.alive && !audit.errors.is_empty())
    {
        return BackendSwWatchdogDecision::Violation {
            reason: format!(
                "SafeSoftwareQa post-verify DLL enumeration failed (alive={}, modules={}, errors={:?})",
                audit.alive, audit.total_modules_inspected, audit.errors
            ),
        };
    }
    BackendSwWatchdogDecision::Continue
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_audit(passed: bool, blocked: Vec<&str>) -> aetherdroid_lab::ProcessDllAudit {
        aetherdroid_lab::ProcessDllAudit {
            root_pid: 1234,
            alive: true,
            inspected_pids: vec![1234],
            total_modules_inspected: 10,
            require_sw_icd_loaded: true,
            software_vulkan_dlls_loaded: if passed {
                vec!["libvulkan_lvp.dll".into()]
            } else {
                vec![]
            },
            blocked_hw_vulkan_dlls_loaded: blocked.into_iter().map(str::to_string).collect(),
            passed,
            errors: vec![],
        }
    }

    #[test]
    fn backend_sw_watchdog_continues_after_45s_and_catches_late_hw_dll_and_manifest_err() {
        let start = Instant::now();
        let deadline = start + Duration::from_secs(45);
        let after_45s = deadline + Duration::from_secs(10);

        assert_eq!(
            evaluate_backend_sw_watchdog_step(
                false,
                start,
                deadline,
                Ok(sample_audit(true, vec![]))
            ),
            BackendSwWatchdogDecision::InitialVerified
        );
        // After initial verification, >45s audits MUST continue cleanly
        assert_eq!(
            evaluate_backend_sw_watchdog_step(
                true,
                after_45s,
                deadline,
                Ok(sample_audit(true, vec![]))
            ),
            BackendSwWatchdogDecision::Continue
        );
        // Delayed prohibited HW DLL after 45s MUST trigger Violation
        assert!(matches!(
            evaluate_backend_sw_watchdog_step(
                true,
                after_45s,
                deadline,
                Ok(sample_audit(true, vec!["amdvlk64.dll"]))
            ),
            BackendSwWatchdogDecision::Violation { .. }
        ));
        // Manifest failure after 45s MUST fail closed
        assert!(matches!(
            evaluate_backend_sw_watchdog_step(true, after_45s, deadline, Err("io error".into())),
            BackendSwWatchdogDecision::Violation { .. }
        ));
        // Unverified past 45s MUST return DeadlineExpired
        assert_eq!(
            evaluate_backend_sw_watchdog_step(
                false,
                after_45s,
                deadline,
                Ok(sample_audit(false, vec![]))
            ),
            BackendSwWatchdogDecision::DeadlineExpired
        );
    }

    #[test]
    fn ini_validation_rejects_control_chars_and_delimiters() {
        assert!(validate_ini_value("instance.name", "AetherPad Pro 16").is_ok());
        assert!(validate_ini_value("instance.name", "bad\nInjected=1").is_err());
        assert!(validate_ini_value("instance.name", "bad\rLine").is_err());
        assert!(validate_ini_value("instance.name", "bad=value").is_err());
        assert!(validate_ini_value("instance.name", "[section]").is_err());
        assert!(validate_ini_value("instance.name", "   ").is_err());
    }

    #[test]
    fn snapshot_create_and_restore_fail_closed() {
        let tmp = std::env::temp_dir().join(format!("aether-snap-test-{}", Uuid::new_v4()));
        fs::create_dir_all(tmp.join("snapshots")).unwrap();
        // Missing qemu-img must fail closed (P0-05)
        assert!(create_avd_userdata_snapshot(&tmp, "s1", None).is_err());
        // Unregistered / traversal restore must fail closed (P0-04)
        let fake_qimg = tmp.join("fake-qemu-img.exe");
        fs::write(&fake_qimg, b"stub").unwrap();
        assert!(
            restore_avd_userdata_snapshot(&tmp, "../../Windows/win.ini", Some(&fake_qimg)).is_err()
        );
        assert!(
            restore_avd_userdata_snapshot(&tmp, &Uuid::new_v4().to_string(), Some(&fake_qimg))
                .is_err()
        );
        // Corrupted manifest must return Err instead of empty list (P2)
        fs::write(tmp.join("snapshots").join("manifest.json"), b"{bad json").unwrap();
        assert!(list_avd_snapshots(&tmp).is_err());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn interrupted_restore_recovery_and_clone_userdata_work() {
        let tmp = std::env::temp_dir().join(format!("aether-rec-test-{}", Uuid::new_v4()));
        let src_inst = tmp.join("src");
        let avd = src_inst.join("avd").join("aether_111111111111.avd");
        fs::create_dir_all(&avd).unwrap();

        // Simulate interrupted restore: live userdata missing, backup present (P0-01)
        let bak = avd.join(".userdata.backup.abc123.bak");
        let payload = b"AETHER_USERDATA_MAGIC_PAYLOAD_42";
        fs::write(&bak, payload).unwrap();
        recover_interrupted_userdata_restore(&avd).unwrap();
        let live = avd.join("userdata-qemu.img");
        assert!(live.is_file());
        assert_eq!(fs::read(&live).unwrap(), payload);

        // Atomic ReplaceFileW test on Windows (P0-01)
        #[cfg(windows)]
        {
            let repl = avd.join(".userdata.restore.new.tmp");
            let bak2 = avd.join(".userdata.backup.new.bak");
            fs::write(&repl, b"NEW_RESTORED_IMAGE").unwrap();
            win_job::replace_file_atomic(&live, &repl, &bak2).unwrap();
            assert_eq!(fs::read(&live).unwrap(), b"NEW_RESTORED_IMAGE");
            assert_eq!(fs::read(&bak2).unwrap(), payload);
            let _ = fs::remove_file(&bak2);
        }

        // Simulate interrupted QCOW2 restore while raw base still exists (P0-01):
        // surviving raw base must NOT delete stranded QCOW2 backup!
        let qcow2_bak = avd.join(".userdata.backup.overlay99.qcow2.bak");
        let qcow2_payload = b"AETHER_QCOW2_OVERLAY_BACKUP_77";
        fs::write(&qcow2_bak, qcow2_payload).unwrap();
        recover_interrupted_userdata_restore(&avd).unwrap();
        let qcow2_live = avd.join("userdata-qemu.img.qcow2");
        assert!(qcow2_live.is_file());
        assert_eq!(fs::read(&qcow2_live).unwrap(), qcow2_payload);
        let _ = fs::remove_file(&qcow2_live);

        // Offline AVD userdata cloning test (P1-05)
        let dst_inst = tmp.join("dst");
        let dst_id = Uuid::new_v4();
        clone_avd_userdata(&src_inst, &dst_inst, dst_id).unwrap();
        let cloned_disk = find_avd_userdata_disk(&dst_inst.join("avd")).unwrap();
        assert_eq!(fs::read(&cloned_disk).unwrap(), fs::read(&live).unwrap());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(windows)]
    #[test]
    fn suspended_job_object_containment_and_resume_work() {
        let job = win_job::ProcessJobObject::new().unwrap();
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/C", "exit", "0"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
        let mut child = cmd.spawn().unwrap();
        job.assign(child.as_raw_handle()).unwrap();
        win_job::resume_process_threads(child.id()).unwrap();
        let status = child.wait().unwrap();
        assert!(status.success());
    }

    #[test]
    fn resolve_aether_os_image_fails_closed_on_unknown_edition() {
        let tmp = std::env::temp_dir().join(format!("aether-img-test-{}", Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        assert!(resolve_aether_os_image(Some(&tmp), "nonexistent-edition-99").is_err());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn extra_features_allowlist_rejects_disallowed_and_oversized_overrides() {
        assert!(parse_validated_extra_features("").unwrap().is_empty());
        assert_eq!(
            parse_validated_extra_features("VulkanNullOptionalStrings,VulkanIgnoredHandles")
                .unwrap(),
            vec!["VulkanNullOptionalStrings", "VulkanIgnoredHandles"]
        );
        // Reject policy-reserved, security-sensitive, contradictory, or unknown feature toggles (P1-04 / P2-17)
        assert!(parse_validated_extra_features("GuestAngle").is_err());
        assert!(parse_validated_extra_features("-GuestAngle").is_err());
        assert!(parse_validated_extra_features("VulkanSnapshots").is_err());
        assert!(parse_validated_extra_features("-VulkanSnapshots").is_err());
        assert!(parse_validated_extra_features("ForceLavapipe").is_err());
        assert!(parse_validated_extra_features("-EncryptUserData").is_err());
        assert!(parse_validated_extra_features("EncryptUserData").is_err());
        assert!(parse_validated_extra_features("FastSnapshotV1").is_err());
        assert!(
            parse_validated_extra_features("VulkanNullOptionalStrings,,VulkanIgnoredHandles")
                .is_err()
        );
        assert!(parse_validated_extra_features(
            "VulkanNullOptionalStrings,-VulkanNullOptionalStrings"
        )
        .is_err());
        assert!(parse_validated_extra_features(&"A".repeat(200)).is_err());
    }

    #[test]
    fn quickboot_fingerprint_hashes_artifacts_and_covers_all_inputs() {
        let tmp = std::env::temp_dir().join(format!("aether-qbfp-test-{}", Uuid::new_v4()));
        let rt_dir = tmp.join("rt");
        let img_dir = tmp.join("img");
        let avd_dir = tmp.join("avd");
        fs::create_dir_all(&rt_dir).unwrap();
        fs::create_dir_all(&img_dir).unwrap();
        fs::create_dir_all(&avd_dir).unwrap();

        let vm_exe = rt_dir.join("aether-vm-x86_64.exe");
        let gfx_dll = rt_dir.join("libgfxstream_backend.dll");
        fs::write(&vm_exe, b"vm-bytes-v1").unwrap();
        fs::write(&gfx_dll, b"gfx-bytes-v1").unwrap();
        fs::write(img_dir.join("kernel-ranchu"), b"kernel-v1").unwrap();
        fs::write(img_dir.join("ramdisk.img"), b"ramdisk-v1").unwrap();
        fs::write(img_dir.join("system.img"), b"system-v1").unwrap();
        fs::write(img_dir.join("VerifiedBootParams.textproto"), b"vb-v1").unwrap();

        let rt = AetherRuntimePaths {
            root_dir: rt_dir.clone(),
            vm_executable: vm_exe,
            qemu_img: None,
            gfxstream_dll: Some(gfx_dll),
            adb_bin: None,
        };
        let cfg = InstanceConfig::new("qb-fp-test", "aetheros-16-gaming", 5554);
        let base = compute_quickboot_fingerprint(
            &rt,
            &img_dir,
            &avd_dir,
            &cfg,
            "gaming",
            "host",
            false,
            "-GuestAngle,VulkanSnapshots,-EncryptUserData",
        )
        .unwrap();
        assert!(base.starts_with("v2:"));

        // Same-length byte edit in ramdisk.img MUST change SHA-256 fingerprint (P1-02)
        fs::write(img_dir.join("ramdisk.img"), b"ramdisk-v2").unwrap();
        let after_ramdisk = compute_quickboot_fingerprint(
            &rt,
            &img_dir,
            &avd_dir,
            &cfg,
            "gaming",
            "host",
            false,
            "-GuestAngle,VulkanSnapshots,-EncryptUserData",
        )
        .unwrap();
        assert_ne!(base, after_ramdisk);

        // EncryptUserData flag change MUST change fingerprint
        let after_enc = compute_quickboot_fingerprint(
            &rt,
            &img_dir,
            &avd_dir,
            &cfg,
            "gaming",
            "host",
            true,
            "-GuestAngle,VulkanSnapshots,EncryptUserData",
        )
        .unwrap();
        assert_ne!(after_ramdisk, after_enc);

        // Userdata generation bump MUST change fingerprint (P1-03)
        bump_userdata_generation(&avd_dir).unwrap();
        let after_gen = compute_quickboot_fingerprint(
            &rt,
            &img_dir,
            &avd_dir,
            &cfg,
            "gaming",
            "host",
            false,
            "-GuestAngle,VulkanSnapshots,-EncryptUserData",
        )
        .unwrap();
        assert_ne!(after_ramdisk, after_gen);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn quickboot_lifecycle_requires_positive_save_and_handles_mode_transitions() {
        let tmp = std::env::temp_dir().join(format!("aether-qb-test-{}", Uuid::new_v4()));
        let avd = tmp.join("avd").join("aether_qb.avd");
        let snap = avd.join("snapshots").join("default_boot");
        let log_path = tmp.join("vm.log");
        fs::create_dir_all(&snap).unwrap();
        fs::write(snap.join("ram.img"), b"stale-ram").unwrap();

        // First boot with no committed fingerprint must invalidate any pre-existing default_boot
        // and MUST NOT write eligibility fingerprint before clean save (P1-02).
        assert!(!prepare_quickboot_state(&avd, "v2:fp1").unwrap());
        assert!(!snap.exists());
        assert!(avd.join(QUICKBOOT_SENTINEL_FILE).is_file());
        assert!(!avd.join(QUICKBOOT_FINGERPRINT_FILE).exists());

        // Simulate WHPX Vulkan save failure: VM exits 0, leaves orphaned ram.img, NO snapshot.pb,
        // and logs "unable to save default_boot" (P1-01).
        fs::create_dir_all(&snap).unwrap();
        fs::write(snap.join("ram.img"), b"partial-ram").unwrap();
        fs::write(&log_path, "The emulator was unable to save default_boot").unwrap();
        let ok_status = Command::new("cmd.exe")
            .args(["/C", "exit", "0"])
            .status()
            .unwrap();
        assert_eq!(
            finalize_quickboot_on_stop(
                &avd,
                &log_path,
                Some("v2:fp1"),
                None,
                Some(ok_status),
                true
            )
            .unwrap(),
            QuickbootStopOutcome::QuickbootInvalidated
        );
        assert!(
            !snap.exists(),
            "partial default_boot + orphaned ram.img must be erased"
        );
        assert!(
            avd.join(QUICKBOOT_SENTINEL_FILE).is_file(),
            "sentinel must stay armed"
        );
        assert!(!avd.join(QUICKBOOT_FINGERPRINT_FILE).exists());

        // Missing/unreadable log MUST fail closed even with fresh snapshot.pb and exit 0 (P1-01).
        fs::create_dir_all(&snap).unwrap();
        fs::write(snap.join("snapshot.pb"), b"fresh-pb").unwrap();
        let missing_log = tmp.join("nonexistent-vm.log");
        assert_eq!(
            finalize_quickboot_on_stop(
                &avd,
                &missing_log,
                Some("v2:fp1"),
                None,
                Some(ok_status),
                true
            )
            .unwrap(),
            QuickbootStopOutcome::QuickbootInvalidated
        );
        assert!(!snap.exists());

        // Unchanged/stale snapshot.pb digest matching pre-launch digest MUST fail closed (P1-01).
        fs::create_dir_all(&snap).unwrap();
        fs::write(snap.join("snapshot.pb"), b"stale-prev-session-pb").unwrap();
        fs::write(&log_path, "clean log").unwrap();
        let stale_sha = sha256_file_hex(&snap.join("snapshot.pb")).unwrap();
        assert_eq!(
            finalize_quickboot_on_stop(
                &avd,
                &log_path,
                Some("v2:fp1"),
                Some(&stale_sha),
                Some(ok_status),
                true
            )
            .unwrap(),
            QuickbootStopOutcome::QuickbootInvalidated
        );
        assert!(!snap.exists());

        // Failed graceful ADB shutdown (`graceful_requested = false`) MUST fail closed even with exit 0 (P1-01).
        fs::create_dir_all(&snap).unwrap();
        fs::write(snap.join("snapshot.pb"), b"new-pb-unconfirmed").unwrap();
        assert_eq!(
            finalize_quickboot_on_stop(
                &avd,
                &log_path,
                Some("v2:fp1"),
                None,
                Some(ok_status),
                false
            )
            .unwrap(),
            QuickbootStopOutcome::QuickbootInvalidated
        );
        assert!(!snap.exists());

        // Simulate abnormal/non-zero VM exit EVEN if snapshot.pb happened to exist -> invalidated (P1-01)
        fs::create_dir_all(&snap).unwrap();
        fs::write(snap.join("snapshot.pb"), b"pb-bytes").unwrap();
        let err_status = Command::new("cmd.exe")
            .args(["/C", "exit", "1"])
            .status()
            .unwrap();
        assert_eq!(
            finalize_quickboot_on_stop(
                &avd,
                &log_path,
                Some("v2:fp1"),
                None,
                Some(err_status),
                true
            )
            .unwrap(),
            QuickbootStopOutcome::QuickbootInvalidated
        );
        assert!(!snap.exists());
        assert!(avd.join(QUICKBOOT_SENTINEL_FILE).is_file());

        // Simulate genuinely successful graceful save (exit 0 + fresh snapshot.pb + readable clean log + confirmed ADB kill)
        fs::create_dir_all(&snap).unwrap();
        fs::write(snap.join("snapshot.pb"), b"valid-snapshot-proto-v2").unwrap();
        fs::write(snap.join("ram.img"), b"valid-ram").unwrap();
        assert_eq!(
            finalize_quickboot_on_stop(
                &avd,
                &log_path,
                Some("v2:fp1"),
                Some(&stale_sha),
                Some(ok_status),
                true
            )
            .unwrap(),
            QuickbootStopOutcome::QuickbootSaved
        );
        assert!(!avd.join(QUICKBOOT_SENTINEL_FILE).exists());
        assert!(avd.join(QUICKBOOT_FINGERPRINT_FILE).is_file());

        // Next boot with matching fingerprint preserves snapshot and consumes eligibility pre-launch
        assert!(prepare_quickboot_state(&avd, "v2:fp1").unwrap());
        assert!(snap.join("snapshot.pb").is_file());
        assert!(!avd.join(QUICKBOOT_FINGERPRINT_FILE).exists());
        assert!(avd.join(QUICKBOOT_SENTINEL_FILE).is_file());

        // Pre-launch snapshot digest capture fails closed if snapshot.pb cannot be read (P1-01)
        fs::remove_file(snap.join("snapshot.pb")).unwrap();
        let (still_preserved, pre_sha) = capture_prelaunch_quickboot_digest(&avd, true).unwrap();
        assert!(!still_preserved);
        assert!(pre_sha.is_none());
        assert!(!snap.exists());

        // Mode toggle off with QCOW2 overlay present and no qemu-img MUST fail closed (P1-03)
        fs::create_dir_all(&snap).unwrap();
        fs::write(snap.join("snapshot.pb"), b"preserved-snap-bytes").unwrap();
        fs::write(avd.join(QUICKBOOT_FINGERPRINT_FILE), "v2:fp1").unwrap();
        fs::write(avd.join(QUICKBOOT_SENTINEL_FILE), "armed").unwrap();
        fs::write(avd.join("userdata-qemu.img.qcow2"), b"QFI\xfbplaceholder").unwrap();
        assert!(begin_quickboot_mode_transition_inner(
            &tmp,
            false,
            None,
            GraphicsPolicyMode::SafeSoftwareQa,
            None,
            false
        )
        .is_err());
        // Failed transition rolled back via Drop: snapshot, fingerprint, sentinel & QCOW2 must all remain intact!
        assert!(snap.join("snapshot.pb").is_file());
        assert!(avd.join(QUICKBOOT_FINGERPRINT_FILE).is_file());
        assert!(avd.join(QUICKBOOT_SENTINEL_FILE).is_file());
        assert!(avd.join("userdata-qemu.img.qcow2").is_file());

        // Exercise transactional rollback with NO prior userdata generation, real retired artifacts, and uncommitted Drop (P2-04)
        fs::remove_file(avd.join("userdata-qemu.img.qcow2")).unwrap();
        let _ = fs::remove_file(avd.join(USERDATA_GEN_FILE));
        {
            let txn = begin_quickboot_mode_transition_inner(
                &tmp,
                false,
                None,
                GraphicsPolicyMode::SafeSoftwareQa,
                None,
                false,
            )
            .unwrap();
            assert!(!snap.exists());
            assert!(avd.join(USERDATA_GEN_FILE).is_file());
            // Explicit rollback restores snapshot, fingerprint, sentinel, and deletes newly created generation file
            txn.rollback().unwrap();
        }
        assert!(snap.join("snapshot.pb").is_file());
        assert!(avd.join(QUICKBOOT_FINGERPRINT_FILE).is_file());
        assert!(avd.join(QUICKBOOT_SENTINEL_FILE).is_file());
        assert!(!avd.join(USERDATA_GEN_FILE).exists());

        // Exercise uncommitted Drop rollback of simulated raw-target creation without prior backup + observable rollback failure (P2-04)
        let new_raw = avd.join("userdata-qemu.img");
        let _ = fs::remove_file(&new_raw);
        {
            let mut txn = begin_quickboot_mode_transition_inner(
                &tmp,
                false,
                None,
                GraphicsPolicyMode::SafeSoftwareQa,
                None,
                false,
            )
            .unwrap();
            fs::write(&new_raw, b"newly-created-raw").unwrap();
            txn.raw_target = Some(new_raw.clone());
            txn.created_raw_target = true;
            // Drop without commit() must remove newly created raw target & restore staged artifacts
        }
        assert!(!new_raw.exists());
        assert!(snap.join("snapshot.pb").is_file());

        // Verify rollback surfaces errors instead of silently succeeding when restoration is obstructed (P2-04),
        // AND verify recover_interrupted_userdata_restore refuses startup & preserves retained backups while recovery marker exists (R4-P1-02)!
        {
            let txn = begin_quickboot_mode_transition_inner(
                &tmp,
                false,
                None,
                GraphicsPolicyMode::SafeSoftwareQa,
                None,
                false,
            )
            .unwrap();
            // Place a non-empty directory at the fingerprint file path so rename back fails!
            fs::create_dir_all(avd.join(QUICKBOOT_FINGERPRINT_FILE)).unwrap();
            fs::write(avd.join(QUICKBOOT_FINGERPRINT_FILE).join("blocker"), b"x").unwrap();
            let retained_bak = avd.join(".userdata.backup.retained.bak");
            fs::write(&retained_bak, b"original-userdata-backup").unwrap();
            fs::write(&new_raw, b"replacement-raw").unwrap();
            assert!(txn.rollback().is_err());
            assert!(avd.join(QUICKBOOT_RECOVERY_MARKER).is_file());
            // Startup recovery MUST fail closed and NEVER delete retained raw backup while recovery marker exists (R4-P1-02)!
            assert!(recover_interrupted_userdata_restore(&avd).is_err());
            assert!(retained_bak.is_file());
            // Fault-injection: when marker metadata inspection fails with PermissionDenied, recovery MUST fail closed and preserve retained backup (R5-P1-01)!
            assert!(recover_interrupted_userdata_restore_inner(&avd, |_| Err(
                std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "simulated marker metadata error"
                )
            ))
            .is_err());
            assert!(retained_bak.is_file());
            fs::remove_dir_all(avd.join(QUICKBOOT_FINGERPRINT_FILE)).unwrap();
            let _ = fs::remove_file(&retained_bak);
            let _ = fs::remove_file(&new_raw);
            let _ = fs::remove_file(avd.join(QUICKBOOT_RECOVERY_MARKER));
        }

        // Verify rollback reports error when a retired snapshot artifact goes missing before rollback (R4-P1-03)
        {
            let txn = begin_quickboot_mode_transition_inner(
                &tmp,
                false,
                None,
                GraphicsPolicyMode::SafeSoftwareQa,
                None,
                false,
            )
            .unwrap();
            if let Some(ref ret) = txn.retiring_default_boot {
                fs::remove_dir_all(ret).unwrap();
            }
            assert!(txn.rollback().is_err());
            let _ = fs::remove_file(avd.join(QUICKBOOT_RECOVERY_MARKER));
            // Restore snapshot dir for clean final commit check
            fs::create_dir_all(&snap).unwrap();
            fs::write(snap.join("snapshot.pb"), b"preserved-snap-bytes").unwrap();
        }

        // Verify rollback of real raw-backup replacement + retired QCOW2 overlay restores original disk contents (P2-04 / R4-P1-03)
        {
            let orig_raw = avd.join("userdata-qemu.img");
            let orig_qcow2 = avd.join("userdata-qemu.img.qcow2");
            let bak_file = avd.join(".userdata.backup.txtest.bak");
            let ret_qcow2 = avd.join(".userdata.qcow2.retiring.txtest");
            fs::write(&orig_raw, b"flattened-replacement-raw").unwrap();
            fs::write(&bak_file, b"original-raw-contents").unwrap();
            fs::write(&ret_qcow2, b"QFI\xfboriginal-qcow2-overlay").unwrap();
            let txn = QuickbootTransitionTxn {
                avd_dir: Some(avd.clone()),
                raw_target: Some(orig_raw.clone()),
                bak_raw: Some(bak_file.clone()),
                created_raw_target: false,
                qcow2_overlay: Some(orig_qcow2.clone()),
                retiring_qcow2: Some(ret_qcow2.clone()),
                default_boot_dir: None,
                retiring_default_boot: None,
                fp_file: None,
                retiring_fp: None,
                sentinel_file: None,
                retiring_sentinel: None,
                prev_userdata_gen: None,
                gen_modified: false,
                finalized: false,
                snapshot_lease: None,
            };
            txn.rollback().unwrap();
            assert_eq!(fs::read(&orig_raw).unwrap(), b"original-raw-contents");
            assert_eq!(
                fs::read(&orig_qcow2).unwrap(),
                b"QFI\xfboriginal-qcow2-overlay"
            );
            assert!(!bak_file.exists());
            assert!(!ret_qcow2.exists());
            let _ = fs::remove_file(&orig_qcow2);
        }

        // Finally verify clean commit removes retiring backups and snapshots
        let final_txn = begin_quickboot_mode_transition_inner(
            &tmp,
            false,
            None,
            GraphicsPolicyMode::SafeSoftwareQa,
            None,
            false,
        )
        .unwrap();
        final_txn.commit();
        assert!(!snap.exists());
        assert!(!avd.join(QUICKBOOT_SENTINEL_FILE).exists());
        assert!(!avd.join(QUICKBOOT_FINGERPRINT_FILE).exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn device_loss_invalidates_quickboot_propagates_persistence_failure_and_uncertain_liveness_stays_alive(
    ) {
        // R7-P1-01: Uncertain liveness MUST be treated as alive (never triggering cleanup).
        assert!(VmPollState::Running.should_treat_as_alive());
        assert!(VmPollState::Uncertain.should_treat_as_alive());

        let tmp = std::env::temp_dir().join(format!("aether-r7-dl-{}", uuid::Uuid::new_v4()));
        let avd = tmp.join("avd");
        let snap = avd.join("snapshots").join("default_boot");
        fs::create_dir_all(&snap).unwrap();
        fs::write(snap.join("snapshot.pb"), b"fresh-quickboot-bytes").unwrap();
        let log_path = tmp.join("vm.log");
        fs::write(&log_path, "E gfxstream: VK_ERROR_DEVICE_LOST on queue 0\n").unwrap();

        // R7-P1-03: Even on clean exit status + graceful_requested=true + fresh snapshot.pb,
        // a GPU device-loss signature in vm.log MUST invalidate Quickboot eligibility!
        #[cfg(windows)]
        let ok_status = std::process::Command::new("cmd")
            .args(["/C", "exit 0"])
            .status()
            .unwrap();
        #[cfg(not(windows))]
        let ok_status = std::process::Command::new("true").status().unwrap();

        let outcome = finalize_quickboot_on_stop(
            &avd,
            &log_path,
            Some("v2:expected_fp"),
            Some("old_digest"),
            Some(ok_status),
            true,
        )
        .unwrap();
        assert_eq!(outcome, QuickbootStopOutcome::QuickbootInvalidated);
        assert!(!avd.join(QUICKBOOT_FINGERPRINT_FILE).exists());
        assert!(avd.join(QUICKBOOT_SENTINEL_FILE).is_file());

        // R7-P0-02: Coordinator persistence failure MUST propagate Err, never Ok(Some)!
        let mut reported = false;
        let err =
            record_device_loss_with_recorder(true, &log_path, Some(ok_status), false, |sig, _| {
                Err(format!("simulated coordinator write failure for {sig}"))
            })
            .unwrap_err();
        assert!(err.contains("simulated coordinator write failure"));
        assert!(!reported);

        // Successful persistence marks reported and returns Ok(Some("VK_ERROR_DEVICE_LOST")).
        let sig =
            record_device_loss_with_recorder(true, &log_path, Some(ok_status), false, |sig, _| {
                assert_eq!(sig, "VK_ERROR_DEVICE_LOST");
                reported = true;
                Ok(())
            })
            .unwrap();
        assert_eq!(sig, Some("VK_ERROR_DEVICE_LOST"));
        assert!(reported);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn graceful_quickboot_save_followed_by_drop_preserves_saved_snapshot_idempotently() {
        // R8-P1-01: Verify that Dropping a RunningAetherInstance after a completed graceful Quickboot
        // save NEVER re-finalizes or destroys the saved snapshot, fingerprint, or outcome!
        let tmp = std::env::temp_dir().join(format!("aether-r8-qb-drop-{}", uuid::Uuid::new_v4()));
        let avd = tmp.join("avd");
        let snap = avd.join("snapshots").join("default_boot");
        fs::create_dir_all(&snap).unwrap();
        fs::write(snap.join("snapshot.pb"), b"fresh-saved-ram-snapshot").unwrap();
        let log_path = tmp.join("vm.log");
        fs::write(&log_path, "Normal graceful Quickboot save completed\n").unwrap();
        fs::write(avd.join(QUICKBOOT_SENTINEL_FILE), "v2:expected_fp").unwrap();

        #[cfg(windows)]
        let child = Command::new("cmd").args(["/C", "exit 0"]).spawn().unwrap();
        #[cfg(not(windows))]
        let child = Command::new("true").spawn().unwrap();

        let mut rt = RunningAetherInstance {
            child,
            #[cfg(windows)]
            job: Arc::new(win_job::ProcessJobObject::new().unwrap()),
            lease_guard: None,
            instance_id: "inst-qb-drop".into(),
            watchdog_stop: Arc::new(AtomicBool::new(false)),
            effective_graphics_policy: GraphicsPolicyMode::SafeSoftwareQa,
            effective_uses_host_gpu: false,
            effective_gpu_arg: "lavapipe".into(),
            console_port: 5554,
            grpc_port: 8554,
            adb_serial: "emulator-5554".into(),
            adb_bin: PathBuf::from("adb.exe"),
            avd_name: "avd-qb-drop".into(),
            avd_dir: avd.clone(),
            shm_mapping_name: "Local\\test".into(),
            shm_event_name: "Local\\test_evt".into(),
            runtime_root: tmp.clone(),
            qemu_img: None,
            log_path: log_path.clone(),
            quickboot_enabled: true,
            quickboot_fingerprint: Some("v2:expected_fp".into()),
            pre_launch_snapshot_pb_sha256: Some("older-digest".into()),
            last_stop_outcome: QuickbootStopOutcome::ColdShutdown,
            exited_status: None,
            device_loss_reported: false,
            quickboot_finalized: false,
            exit_finalized: false,
        };

        let status = rt.child.wait().unwrap();
        rt.exited_status = Some(status);
        rt.finalize_confirmed_exit(Some(status), true, false)
            .unwrap();
        assert_eq!(rt.last_stop_outcome, QuickbootStopOutcome::QuickbootSaved);
        assert!(rt.exit_finalized);
        assert!(avd.join(QUICKBOOT_FINGERPRINT_FILE).is_file());
        assert!(!avd.join(QUICKBOOT_SENTINEL_FILE).exists());

        // Drop runtime handle -> MUST remain idempotent and preserve snapshot.pb & fingerprint!
        drop(rt);
        assert!(
            snap.join("snapshot.pb").is_file(),
            "Drop must NOT delete a successfully saved Quickboot snapshot (R8-P1-01)"
        );
        assert!(
            avd.join(QUICKBOOT_FINGERPRINT_FILE).is_file(),
            "Drop must NOT remove Quickboot fingerprint after completed graceful stop"
        );
        assert!(
            !avd.join(QUICKBOOT_SENTINEL_FILE).exists(),
            "Drop must NOT rearm crash sentinel after completed graceful stop"
        );

        let _ = fs::remove_dir_all(&tmp);
    }
}
