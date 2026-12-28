//! Security, authentication, loopback enforcement, shared-folder ACLs, and audit logging.

use aetherdroid_core::{NetworkConfig, SharedFolderGrant};
use chrono::Utc;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SecurityError {
    #[error("non-loopback bind address rejected by default policy: {0}")]
    NonLoopbackRejected(String),
    #[error("shared folder path rejected: {0}")]
    UnsafeSharedFolder(String),
    #[error("authentication failed")]
    Unauthorized,
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, SecurityError>;

/// Manages a 256-bit local management API bearer token.
#[derive(Debug, Clone)]
pub struct ApiAuthToken {
    token: String,
}

impl ApiAuthToken {
    /// Load existing token from disk or generate a fresh cryptographically random 256-bit token.
    /// Creates new token files with restrictive owner-only permissions BEFORE writing secret bytes
    /// and fails closed if ACL hardening fails on new or existing files (DEF-SEC-007 / P1-10).
    pub fn load_or_create(path: &Path) -> Result<Self> {
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                #[cfg(windows)]
                let is_reparse = {
                    use std::os::windows::fs::MetadataExt;
                    (meta.file_attributes() & 0x0400) != 0
                };
                #[cfg(not(windows))]
                let is_reparse = false;
                if meta.file_type().is_symlink() || is_reparse || !meta.is_file() {
                    return Err(SecurityError::Io(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!(
                            "refusing to load API token from symlink or non-regular file {}",
                            path.display()
                        ),
                    )));
                }
                // Fail closed if existing token permissions cannot be hardened.
                harden_secret_file_permissions(path)?;
                let t = fs::read_to_string(path)?.trim().to_string();
                if t.len() >= 64 {
                    return Ok(Self { token: t });
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(SecurityError::Io(e)),
        }

        let mut bytes = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut bytes);
        let token = hex::encode(bytes);
        write_owner_only_secret(path, &token)?;
        Ok(Self { token })
    }

    pub fn as_str(&self) -> &str {
        &self.token
    }

    /// Constant-time token verification to prevent timing side-channels.
    pub fn verify(&self, candidate: &str) -> bool {
        let a = self.token.as_bytes();
        let b = candidate.as_bytes();
        if a.len() != b.len() {
            return false;
        }
        let mut diff = 0u8;
        for (x, y) in a.iter().zip(b.iter()) {
            diff |= x ^ y;
        }
        diff == 0
    }
}

/// Atomically write a secret file (`api.token`, `tls/server.key.hex`, etc.) with fail-closed
/// owner-only ACLs applied BEFORE writing secret bytes and symlink/reparse rejection (DEF-SEC-007).
pub fn write_owner_only_secret(path: &Path, secret: &str) -> Result<()> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        #[cfg(windows)]
        let is_reparse = {
            use std::os::windows::fs::MetadataExt;
            (meta.file_attributes() & 0x0400) != 0
        };
        #[cfg(not(windows))]
        let is_reparse = false;
        if meta.file_type().is_symlink() || is_reparse || !meta.is_file() {
            return Err(SecurityError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "refusing to write secret to symlink or non-regular file {}",
                    path.display()
                ),
            )));
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let nonce: [u8; 8] = rand::random();
    let tmp = path.with_extension(format!("secret.{}.tmp", hex::encode(nonce)));
    {
        #[cfg(unix)]
        let mut f = {
            use std::os::unix::fs::OpenOptionsExt;
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?
        };
        #[cfg(not(unix))]
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;

        if let Err(e) = harden_secret_file_permissions(&tmp) {
            drop(f);
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        if let Err(e) = f
            .write_all(secret.as_bytes())
            .and_then(|_| f.flush())
            .and_then(|_| f.sync_all())
        {
            drop(f);
            let _ = fs::remove_file(&tmp);
            return Err(SecurityError::Io(e));
        }
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(SecurityError::Io(e));
    }
    harden_secret_file_permissions(path)?;
    Ok(())
}

#[cfg(windows)]
fn is_reparse_point_attr(attrs: u32) -> bool {
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

/// Handle-pinned directory guard that prevents TOCTOU directory-swap / NTFS junction replacement
/// across subsequent child file operations (P1-03).
/// - On Windows, holds an open directory handle without `FILE_SHARE_DELETE` (preventing rename or
///   deletion while held), verifies the handle is a real non-reparse directory, and records its
///   canonical `GetFinalPathNameByHandleW` prefix so every child file opened inside it is verified
///   to resolve strictly as a direct child of the exact same pinned directory handle.
pub struct ReparseSafeDir {
    path: PathBuf,
    canonical_prefix: String,
    #[cfg(windows)]
    _handle: fs::File,
}

impl ReparseSafeDir {
    pub fn child_path(&self, file_name: &str) -> Result<PathBuf> {
        if file_name.is_empty()
            || file_name.contains('/')
            || file_name.contains('\\')
            || file_name == "."
            || file_name == ".."
        {
            return Err(SecurityError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("invalid direct child file name `{file_name}`"),
            )));
        }
        Ok(self.path.join(file_name))
    }

    pub fn read_reparse_safe_bytes(&self, file_name: &str) -> Result<Vec<u8>> {
        let child = self.child_path(file_name)?;
        read_reparse_safe_bytes_verified(&child, Some(&self.canonical_prefix))
    }

    pub fn read_owner_only_secret(&self, file_name: &str) -> Result<String> {
        let child = self.child_path(file_name)?;
        read_owner_only_secret_verified(&child, Some(&self.canonical_prefix))
    }
}

#[cfg(windows)]
fn final_path_from_handle(handle: *mut std::ffi::c_void) -> Result<String> {
    use std::ffi::c_void;
    const FILE_NAME_NORMALIZED: u32 = 0x0;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFinalPathNameByHandleW(
            h_file: *mut c_void,
            lpsz_file_path: *mut u16,
            cch_file_path: u32,
            dw_flags: u32,
        ) -> u32;
    }
    let needed =
        unsafe { GetFinalPathNameByHandleW(handle, std::ptr::null_mut(), 0, FILE_NAME_NORMALIZED) };
    if needed == 0 {
        return Err(SecurityError::Io(std::io::Error::last_os_error()));
    }
    let mut buf = vec![0u16; (needed as usize) + 1];
    let written = unsafe {
        GetFinalPathNameByHandleW(
            handle,
            buf.as_mut_ptr(),
            buf.len() as u32,
            FILE_NAME_NORMALIZED,
        )
    };
    if written == 0 || (written as usize) >= buf.len() {
        return Err(SecurityError::Io(std::io::Error::last_os_error()));
    }
    Ok(String::from_utf16_lossy(&buf[..written as usize]).to_ascii_lowercase())
}

#[cfg(windows)]
fn verify_child_in_pinned_dir(
    handle: *mut std::ffi::c_void,
    expected_dir_prefix: &str,
    display_path: &Path,
) -> Result<()> {
    let actual = final_path_from_handle(handle)?;
    let prefix = if expected_dir_prefix.ends_with('\\') {
        expected_dir_prefix.to_string()
    } else {
        format!("{expected_dir_prefix}\\")
    };
    let rest = actual.strip_prefix(&prefix).ok_or_else(|| {
        SecurityError::Io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "TOCTOU/symlink escape detected: {} resolved outside pinned directory",
                display_path.display()
            ),
        ))
    })?;
    if rest.is_empty() || rest.contains('\\') {
        return Err(SecurityError::Io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "TOCTOU/symlink escape detected: {} is not a direct child of pinned directory",
                display_path.display()
            ),
        )));
    }
    Ok(())
}

/// Open and pin a real non-reparse directory handle preventing TOCTOU directory swap (P1-03).
pub fn open_reparse_safe_dir(dir: &Path) -> Result<ReparseSafeDir> {
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::io::{FromRawHandle, RawHandle};

        const FILE_LIST_DIRECTORY: u32 = 0x0000_0001;
        const FILE_SHARE_READ: u32 = 0x0000_0001;
        const FILE_SHARE_WRITE: u32 = 0x0000_0002;
        const OPEN_EXISTING: u32 = 3;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0010;
        const INVALID_HANDLE_VALUE: isize = -1;

        #[repr(C)]
        #[derive(Default)]
        struct ByHandleFileInfo {
            file_attributes: u32,
            creation_time: [u32; 2],
            last_access_time: [u32; 2],
            last_write_time: [u32; 2],
            volume_serial_number: u32,
            file_size_high: u32,
            file_size_low: u32,
            number_of_links: u32,
            file_index_high: u32,
            file_index_low: u32,
        }

        #[link(name = "kernel32")]
        extern "system" {
            fn CreateFileW(
                file_name: *const u16,
                desired_access: u32,
                share_mode: u32,
                security_attributes: *mut c_void,
                creation_disposition: u32,
                flags_and_attributes: u32,
                template_file: *mut c_void,
            ) -> *mut c_void;
            fn GetFileInformationByHandle(file: *mut c_void, info: *mut ByHandleFileInfo) -> i32;
        }

        let wide: Vec<u16> = dir
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // Omit FILE_SHARE_DELETE so this directory cannot be renamed or swapped while held.
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_LIST_DIRECTORY,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if handle.is_null() || (handle as isize) == INVALID_HANDLE_VALUE {
            return Err(SecurityError::Io(std::io::Error::last_os_error()));
        }
        let dir_file = unsafe { fs::File::from_raw_handle(handle as RawHandle) };
        let mut info = ByHandleFileInfo::default();
        if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
            return Err(SecurityError::Io(std::io::Error::last_os_error()));
        }
        if is_reparse_point_attr(info.file_attributes)
            || (info.file_attributes & FILE_ATTRIBUTE_DIRECTORY) == 0
        {
            return Err(SecurityError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "refusing symlink, reparse point, or non-directory {}",
                    dir.display()
                ),
            )));
        }
        let canonical_prefix = final_path_from_handle(handle)?;
        Ok(ReparseSafeDir {
            path: dir.to_path_buf(),
            canonical_prefix,
            _handle: dir_file,
        })
    }
    #[cfg(not(windows))]
    {
        let meta = fs::symlink_metadata(dir)?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(SecurityError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("refusing symlink or non-directory {}", dir.display()),
            )));
        }
        let canonical_prefix = fs::canonicalize(dir)?.to_string_lossy().to_string();
        Ok(ReparseSafeDir {
            path: dir.to_path_buf(),
            canonical_prefix,
        })
    }
}

/// Validate that a directory exists, is a real directory, and is NOT a symlink or NTFS reparse point.
pub fn validate_reparse_safe_dir(dir: &Path) -> Result<()> {
    let _guard = open_reparse_safe_dir(dir)?;
    Ok(())
}

/// Read a non-secret file (e.g. public TLS certificate) via a reparse-safe handle, failing closed
/// if the path is a symlink, NTFS junction/reparse point, or non-regular file.
pub fn read_reparse_safe_bytes(path: &Path) -> Result<Vec<u8>> {
    read_reparse_safe_bytes_verified(path, None)
}

fn read_reparse_safe_bytes_verified(
    path: &Path,
    expected_dir_prefix: Option<&str>,
) -> Result<Vec<u8>> {
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        use std::io::Read;
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::io::{FromRawHandle, RawHandle};

        const GENERIC_READ: u32 = 0x8000_0000;
        const FILE_SHARE_READ: u32 = 0x0000_0001;
        const OPEN_EXISTING: u32 = 3;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0010;
        const INVALID_HANDLE_VALUE: isize = -1;

        #[repr(C)]
        #[derive(Default)]
        struct ByHandleFileInfo {
            file_attributes: u32,
            creation_time: [u32; 2],
            last_access_time: [u32; 2],
            last_write_time: [u32; 2],
            volume_serial_number: u32,
            file_size_high: u32,
            file_size_low: u32,
            number_of_links: u32,
            file_index_high: u32,
            file_index_low: u32,
        }

        #[link(name = "kernel32")]
        extern "system" {
            fn CreateFileW(
                file_name: *const u16,
                desired_access: u32,
                share_mode: u32,
                security_attributes: *mut c_void,
                creation_disposition: u32,
                flags_and_attributes: u32,
                template_file: *mut c_void,
            ) -> *mut c_void;
            fn GetFileInformationByHandle(file: *mut c_void, info: *mut ByHandleFileInfo) -> i32;
        }

        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if handle.is_null() || (handle as isize) == INVALID_HANDLE_VALUE {
            return Err(SecurityError::Io(std::io::Error::last_os_error()));
        }
        let mut file = unsafe { fs::File::from_raw_handle(handle as RawHandle) };
        let mut info = ByHandleFileInfo::default();
        let ok = unsafe { GetFileInformationByHandle(handle, &mut info) } != 0;
        if !ok {
            return Err(SecurityError::Io(std::io::Error::last_os_error()));
        }
        if is_reparse_point_attr(info.file_attributes)
            || (info.file_attributes & FILE_ATTRIBUTE_DIRECTORY) != 0
        {
            return Err(SecurityError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "refusing to read reparse point or non-regular file {}",
                    path.display()
                ),
            )));
        }
        if let Some(dir_prefix) = expected_dir_prefix {
            verify_child_in_pinned_dir(handle, dir_prefix, path)?;
        }
        let mut buf = Vec::new();
        file.read_to_end(&mut buf)?;
        Ok(buf)
    }
    #[cfg(not(windows))]
    {
        let _ = expected_dir_prefix;
        let meta = fs::symlink_metadata(path)?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(SecurityError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("refusing symlink or non-regular file {}", path.display()),
            )));
        }
        Ok(fs::read(path)?)
    }
}

/// Read an existing secret file (`tls/server.key.hex`, `api.token`) via a reparse-safe handle,
/// verifying file ownership matches the current user and enforcing the restrictive owner-only
/// protected DACL (`D:P(A;;FA;;;OW)(A;;FA;;;SY)` on Windows; `0600` on Unix) on the open handle
/// BEFORE reading secret bytes (P1-03).
pub fn read_owner_only_secret(path: &Path) -> Result<String> {
    read_owner_only_secret_verified(path, None)
}

fn read_owner_only_secret_verified(
    path: &Path,
    expected_dir_prefix: Option<&str>,
) -> Result<String> {
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        use std::io::Read;
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::io::{FromRawHandle, RawHandle};

        const GENERIC_READ: u32 = 0x8000_0000;
        const READ_CONTROL: u32 = 0x0002_0000;
        const WRITE_DAC: u32 = 0x0004_0000;
        const OPEN_EXISTING: u32 = 3;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0010;
        const INVALID_HANDLE_VALUE: isize = -1;
        const SE_FILE_OBJECT: u32 = 1;
        const OWNER_SECURITY_INFORMATION: u32 = 0x0000_0001;
        const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
        const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x8000_0000;
        const SDDL_REVISION_1: u32 = 1;
        const TOKEN_QUERY: u32 = 0x0008;
        const TOKEN_USER: u32 = 1;

        #[repr(C)]
        #[derive(Default)]
        struct ByHandleFileInfo {
            file_attributes: u32,
            creation_time: [u32; 2],
            last_access_time: [u32; 2],
            last_write_time: [u32; 2],
            volume_serial_number: u32,
            file_size_high: u32,
            file_size_low: u32,
            number_of_links: u32,
            file_index_high: u32,
            file_index_low: u32,
        }

        #[repr(C)]
        struct SidAndAttributes {
            sid: *mut c_void,
            attributes: u32,
        }

        #[link(name = "kernel32")]
        extern "system" {
            fn CreateFileW(
                file_name: *const u16,
                desired_access: u32,
                share_mode: u32,
                security_attributes: *mut c_void,
                creation_disposition: u32,
                flags_and_attributes: u32,
                template_file: *mut c_void,
            ) -> *mut c_void;
            fn GetFileInformationByHandle(file: *mut c_void, info: *mut ByHandleFileInfo) -> i32;
            fn GetCurrentProcess() -> *mut c_void;
            fn CloseHandle(h: *mut c_void) -> i32;
            fn LocalFree(mem: *mut c_void) -> *mut c_void;
        }
        #[link(name = "advapi32")]
        extern "system" {
            fn OpenProcessToken(
                process: *mut c_void,
                desired_access: u32,
                token_handle: *mut *mut c_void,
            ) -> i32;
            fn GetTokenInformation(
                token_handle: *mut c_void,
                info_class: u32,
                info: *mut c_void,
                info_len: u32,
                return_len: *mut u32,
            ) -> i32;
            fn GetSecurityInfo(
                handle: *mut c_void,
                object_type: u32,
                security_info: u32,
                ppsid_owner: *mut *mut c_void,
                ppsid_group: *mut *mut c_void,
                ppdacl: *mut *mut c_void,
                ppsacl: *mut *mut c_void,
                ppsecurity_descriptor: *mut *mut c_void,
            ) -> u32;
            fn SetSecurityInfo(
                handle: *mut c_void,
                object_type: u32,
                security_info: u32,
                psid_owner: *mut c_void,
                psid_group: *mut c_void,
                pdacl: *mut c_void,
                psacl: *mut c_void,
            ) -> u32;
            fn EqualSid(sid1: *mut c_void, sid2: *mut c_void) -> i32;
            fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl: *const u16,
                revision: u32,
                sd: *mut *mut c_void,
                sd_size: *mut u32,
            ) -> i32;
            fn GetSecurityDescriptorDacl(
                sd: *mut c_void,
                dacl_present: *mut i32,
                dacl: *mut *mut c_void,
                dacl_defaulted: *mut i32,
            ) -> i32;
        }

        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | READ_CONTROL | WRITE_DAC,
                0, // exclusive share while validating & hardening secret handle
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if handle.is_null() || (handle as isize) == INVALID_HANDLE_VALUE {
            return Err(SecurityError::Io(std::io::Error::last_os_error()));
        }
        let mut file = unsafe { fs::File::from_raw_handle(handle as RawHandle) };

        let mut info = ByHandleFileInfo::default();
        if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
            return Err(SecurityError::Io(std::io::Error::last_os_error()));
        }
        if is_reparse_point_attr(info.file_attributes)
            || (info.file_attributes & FILE_ATTRIBUTE_DIRECTORY) != 0
        {
            return Err(SecurityError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "refusing to load secret from reparse point or non-regular file {}",
                    path.display()
                ),
            )));
        }
        if let Some(dir_prefix) = expected_dir_prefix {
            verify_child_in_pinned_dir(handle, dir_prefix, path)?;
        }

        // Verify file owner matches current process user SID on the exact open handle (TOCTOU-free).
        let mut token: *mut c_void = std::ptr::null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0
            || token.is_null()
        {
            return Err(SecurityError::Io(std::io::Error::last_os_error()));
        }
        let mut needed: u32 = 0;
        unsafe {
            GetTokenInformation(token, TOKEN_USER, std::ptr::null_mut(), 0, &mut needed);
        }
        if needed == 0 {
            unsafe { CloseHandle(token) };
            return Err(SecurityError::Io(std::io::Error::last_os_error()));
        }
        let mut tok_buf = vec![0u8; needed as usize];
        let tok_ok = unsafe {
            GetTokenInformation(
                token,
                TOKEN_USER,
                tok_buf.as_mut_ptr().cast::<c_void>(),
                needed,
                &mut needed,
            )
        } != 0;
        unsafe { CloseHandle(token) };
        if !tok_ok {
            return Err(SecurityError::Io(std::io::Error::last_os_error()));
        }
        let current_user_sid = unsafe { (*(tok_buf.as_ptr() as *const SidAndAttributes)).sid };

        let mut file_owner_sid: *mut c_void = std::ptr::null_mut();
        let mut file_sd: *mut c_void = std::ptr::null_mut();
        let sec_rc = unsafe {
            GetSecurityInfo(
                handle,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut file_owner_sid,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut file_sd,
            )
        };
        if sec_rc != 0 {
            return Err(SecurityError::Io(std::io::Error::from_raw_os_error(
                sec_rc as i32,
            )));
        }
        let owner_matches = !file_owner_sid.is_null()
            && !current_user_sid.is_null()
            && unsafe { EqualSid(file_owner_sid, current_user_sid) } != 0;
        if !file_sd.is_null() {
            unsafe { LocalFree(file_sd) };
        }
        if !owner_matches {
            return Err(SecurityError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "refusing to load secret {} not owned by current user",
                    path.display()
                ),
            )));
        }

        // Enforce restrictive protected owner+SYSTEM DACL directly on the open handle BEFORE reading!
        let sddl: Vec<u16> = "D:P(A;;FA;;;OW)(A;;FA;;;SY)"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut sd: *mut c_void = std::ptr::null_mut();
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut(),
            )
        } == 0
            || sd.is_null()
        {
            return Err(SecurityError::Io(std::io::Error::last_os_error()));
        }
        let mut dacl_present = 0i32;
        let mut dacl: *mut c_void = std::ptr::null_mut();
        let mut dacl_defaulted = 0i32;
        let got = unsafe {
            GetSecurityDescriptorDacl(sd, &mut dacl_present, &mut dacl, &mut dacl_defaulted)
        };
        if got == 0 || dacl_present == 0 || dacl.is_null() {
            unsafe { LocalFree(sd) };
            return Err(SecurityError::Io(std::io::Error::last_os_error()));
        }
        let set_rc = unsafe {
            SetSecurityInfo(
                handle,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                dacl,
                std::ptr::null_mut(),
            )
        };
        unsafe { LocalFree(sd) };
        if set_rc != 0 {
            return Err(SecurityError::Io(std::io::Error::from_raw_os_error(
                set_rc as i32,
            )));
        }

        let mut content = String::new();
        file.read_to_string(&mut content)?;
        Ok(content)
    }
    #[cfg(not(windows))]
    {
        let _ = expected_dir_prefix;
        let meta = fs::symlink_metadata(path)?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(SecurityError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("refusing symlink or non-regular secret {}", path.display()),
            )));
        }
        harden_secret_file_permissions(path)?;
        Ok(fs::read_to_string(path)?)
    }
}

/// Enforce that management APIs and ADB bind strictly to loopback unless explicitly overridden.
pub fn validate_loopback_bind(addr: &str, allow_non_loopback: bool) -> Result<()> {
    if allow_non_loopback {
        return Ok(());
    }
    if addr == "localhost" {
        return Ok(());
    }
    match addr.parse::<IpAddr>() {
        Ok(ip) if ip.is_loopback() => Ok(()),
        _ => Err(SecurityError::NonLoopbackRejected(addr.to_string())),
    }
}

/// Validate ADB network configuration against loopback-first policy.
pub fn validate_adb_policy(net: &NetworkConfig, allow_remote_adb: bool) -> Result<()> {
    if net.adb_enabled {
        validate_loopback_bind(&net.adb_bind_address, allow_remote_adb)?;
    }
    Ok(())
}

/// Apply explicit owner-only filesystem permissions to sensitive secret files (`api.token`, DEF-SEC-007):
/// - Windows: removes inherited ACEs (`PROTECTED_DACL_SECURITY_INFORMATION`) and grants Full Access
///   strictly to the current file owner + SYSTEM (`D:P(A;;FA;;;OW)(A;;FA;;;SY)`).
/// - Unix: `0600` (`rw-------`).
#[cfg(windows)]
pub fn harden_secret_file_permissions(path: &Path) -> Result<()> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    const SDDL_REVISION_1: u32 = 1;
    const SE_FILE_OBJECT: u32 = 1;
    const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
    const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x8000_0000;

    #[link(name = "advapi32")]
    extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl: *const u16,
            revision: u32,
            sd: *mut *mut c_void,
            sd_size: *mut u32,
        ) -> i32;
        fn GetSecurityDescriptorDacl(
            sd: *mut c_void,
            dacl_present: *mut i32,
            dacl: *mut *mut c_void,
            dacl_defaulted: *mut i32,
        ) -> i32;
        fn SetNamedSecurityInfoW(
            object_name: *mut u16,
            object_type: u32,
            security_info: u32,
            owner: *mut c_void,
            group: *mut c_void,
            dacl: *mut c_void,
            sacl: *mut c_void,
        ) -> u32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(mem: *mut c_void) -> *mut c_void;
    }

    let sddl: Vec<u16> = "D:P(A;;FA;;;OW)(A;;FA;;;SY)"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut sd: *mut c_void = std::ptr::null_mut();
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 || sd.is_null() {
        return Err(SecurityError::Io(std::io::Error::last_os_error()));
    }
    let mut dacl_present = 0i32;
    let mut dacl: *mut c_void = std::ptr::null_mut();
    let mut dacl_defaulted = 0i32;
    let got =
        unsafe { GetSecurityDescriptorDacl(sd, &mut dacl_present, &mut dacl, &mut dacl_defaulted) };
    if got == 0 || dacl_present == 0 || dacl.is_null() {
        unsafe {
            LocalFree(sd);
        }
        return Err(SecurityError::Io(std::io::Error::last_os_error()));
    }
    let mut wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let rc = unsafe {
        SetNamedSecurityInfoW(
            wide_path.as_mut_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            dacl,
            std::ptr::null_mut(),
        )
    };
    unsafe {
        LocalFree(sd);
    }
    if rc != 0 {
        return Err(SecurityError::Io(std::io::Error::from_raw_os_error(
            rc as i32,
        )));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn harden_secret_file_permissions(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn normalize_host_path_for_policy(raw: &str) -> String {
    let trimmed = raw.trim().replace('/', "\\");
    let stripped = trimmed
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .or_else(|| trimmed.strip_prefix(r"\\?\").map(String::from))
        .or_else(|| trimmed.strip_prefix(r"\\.\").map(String::from))
        .unwrap_or(trimmed);
    stripped.trim_end_matches('\\').to_ascii_lowercase()
}

fn check_normalized_host_path(
    norm: &str,
    raw_display: &str,
    extra_blocked_roots: &[PathBuf],
) -> Result<()> {
    if norm.is_empty() {
        return Err(SecurityError::UnsafeSharedFolder(
            "host path cannot be empty".into(),
        ));
    }
    if norm.starts_with(r"\\") {
        return Err(SecurityError::UnsafeSharedFolder(format!(
            "UNC / device path `{raw_display}` cannot be shared with guest"
        )));
    }
    // Reject bare drive root (`c:`, `d:`) or root `/`
    if (norm.len() == 2 && norm.ends_with(':')) || norm == "\\" {
        return Err(SecurityError::UnsafeSharedFolder(format!(
            "root directory `{raw_display}` cannot be shared with guest"
        )));
    }

    let blocked_prefixes = [
        r"c:\windows",
        r"c:\program files",
        r"c:\program files (x86)",
        r"c:\programdata",
        r"c:\$recycle.bin",
        r"c:\system volume information",
        r"\etc",
        r"\usr",
        r"\bin",
        r"\sbin",
        r"\proc",
        r"\sys",
        r"\root",
    ];
    for b in blocked_prefixes {
        if norm == b || norm.starts_with(&format!("{b}\\")) {
            return Err(SecurityError::UnsafeSharedFolder(format!(
                "system directory `{raw_display}` cannot be shared with guest"
            )));
        }
    }

    // Block sensitive user credential stores & AetherDroid's own internal secrets/registry (DEF-SEC-002)
    let sensitive_segments = [
        r"\.ssh",
        r"\.aws",
        r"\.gnupg",
        r"\.kube",
        r"\appdata\local\aetherdroid",
        r"\appdata\roaming\aetherdroid",
        r"\api.token",
        r"\instances.json",
    ];
    for seg in sensitive_segments {
        if norm.ends_with(seg) || norm.contains(&format!("{seg}\\")) {
            return Err(SecurityError::UnsafeSharedFolder(format!(
                "sensitive credential or internal AetherDroid path `{raw_display}` cannot be shared"
            )));
        }
    }

    for extra in extra_blocked_roots {
        let extra_raw = normalize_host_path_for_policy(&extra.to_string_lossy());
        if !extra_raw.is_empty()
            && (norm == extra_raw || norm.starts_with(&format!("{extra_raw}\\")))
        {
            return Err(SecurityError::UnsafeSharedFolder(format!(
                "protected AetherDroid data directory `{raw_display}` cannot be shared"
            )));
        }
        if let Ok(canon_extra) = fs::canonicalize(extra) {
            let extra_c = normalize_host_path_for_policy(&canon_extra.to_string_lossy());
            if !extra_c.is_empty() && (norm == extra_c || norm.starts_with(&format!("{extra_c}\\")))
            {
                return Err(SecurityError::UnsafeSharedFolder(format!(
                    "protected AetherDroid data directory `{raw_display}` cannot be shared"
                )));
            }
        }
    }
    Ok(())
}

/// Validate a single host file for ADB push (P0-2): strictly requires a regular non-symlink file
/// (rejecting directories so recursive `adb push` cannot sweep up blocked descendants like `.ssh`
/// or `api.token`), and enforces full `validate_shared_folder_with_blocked_roots` containment.
pub fn validate_file_push_source(
    host_path: &Path,
    guest_mount: &str,
    extra_blocked_roots: &[PathBuf],
) -> Result<PathBuf> {
    validate_shared_folder_with_blocked_roots(
        &SharedFolderGrant {
            name: "api-push".into(),
            host_path: host_path.to_path_buf(),
            guest_mount: guest_mount.to_string(),
            writable: false,
        },
        extra_blocked_roots,
    )?;
    let meta = fs::symlink_metadata(host_path).map_err(|e| {
        SecurityError::UnsafeSharedFolder(format!(
            "cannot inspect host file `{}`: {e}",
            host_path.display()
        ))
    })?;
    #[cfg(windows)]
    let is_reparse = {
        use std::os::windows::fs::MetadataExt;
        (meta.file_attributes() & 0x0400) != 0
    };
    #[cfg(not(windows))]
    let is_reparse = false;
    if meta.file_type().is_symlink() || is_reparse || !meta.is_file() {
        return Err(SecurityError::UnsafeSharedFolder(format!(
            "file push strictly requires a regular non-symlink file (directories rejected to prevent recursive secret exfiltration): `{}`",
            host_path.display()
        )));
    }
    let canon = fs::canonicalize(host_path).map_err(|e| {
        SecurityError::UnsafeSharedFolder(format!(
            "cannot canonicalize host file `{}`: {e}",
            host_path.display()
        ))
    })?;
    let canon_meta = fs::metadata(&canon)?;
    if !canon_meta.is_file() {
        return Err(SecurityError::UnsafeSharedFolder(format!(
            "canonical push target `{}` is not a regular file",
            canon.display()
        )));
    }
    let canon_norm = normalize_host_path_for_policy(&canon.to_string_lossy());
    check_normalized_host_path(
        &canon_norm,
        &host_path.to_string_lossy(),
        extra_blocked_roots,
    )?;
    Ok(canon)
}

/// Lifetime-held exclusive OS file lock on a daemon's canonical data directory (P0-4).
/// Prevents two `aetherdroidd` processes from opening the same `data_dir` on different ports.
pub struct DataDirLock {
    _file: fs::File,
    pub lock_path: PathBuf,
}

pub fn acquire_exclusive_data_dir_lock(data_dir: &Path) -> Result<DataDirLock> {
    fs::create_dir_all(data_dir)?;
    let canon_dir = fs::canonicalize(data_dir)?;
    let lock_path = canon_dir.join(".aetherdroidd.lock");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)?;

    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        #[repr(C)]
        struct Overlapped {
            internal: usize,
            internal_high: usize,
            offset: u32,
            offset_high: u32,
            h_event: *mut core::ffi::c_void,
        }
        extern "system" {
            fn LockFileEx(
                h_file: *mut core::ffi::c_void,
                dw_flags: u32,
                dw_reserved: u32,
                n_number_of_bytes_to_lock_low: u32,
                n_number_of_bytes_to_lock_high: u32,
                lp_overlapped: *mut Overlapped,
            ) -> i32;
        }
        const LOCKFILE_FAIL_IMMEDIATELY: u32 = 0x0000_0001;
        const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;
        let mut ov = Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            h_event: core::ptr::null_mut(),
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
        if ok == 0 {
            return Err(SecurityError::Io(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                format!(
                    "another aetherdroidd process already holds the exclusive lock on data directory {}",
                    canon_dir.display()
                ),
            )));
        }
    }

    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        extern "C" {
            fn flock(fd: i32, operation: i32) -> i32;
        }
        const LOCK_EX: i32 = 2;
        const LOCK_NB: i32 = 4;
        if unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) } != 0 {
            return Err(SecurityError::Io(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                format!(
                    "another aetherdroidd process already holds the exclusive lock on data directory {}",
                    canon_dir.display()
                ),
            )));
        }
    }

    Ok(DataDirLock {
        _file: file,
        lock_path,
    })
}

/// Validate a shared folder / file-push grant against system roots, device prefixes (`\\?\`),
/// forward-slash bypasses (`C:/Windows`), symlinks/reparse points, credential stores, and
/// protected AetherDroid data directories (DEF-SEC-002).
pub fn validate_shared_folder_with_blocked_roots(
    grant: &SharedFolderGrant,
    extra_blocked_roots: &[PathBuf],
) -> Result<()> {
    let raw = grant.host_path.to_string_lossy();
    if raw.contains("..") || raw.contains('\0') {
        return Err(SecurityError::UnsafeSharedFolder(
            "path traversal (`..`) and NUL bytes are prohibited".into(),
        ));
    }
    for comp in grant.host_path.components() {
        if matches!(comp, std::path::Component::ParentDir) {
            return Err(SecurityError::UnsafeSharedFolder(
                "path traversal (`..`) is prohibited".into(),
            ));
        }
    }

    let norm = normalize_host_path_for_policy(&raw);
    check_normalized_host_path(&norm, &raw, extra_blocked_roots)?;

    // Reject symlinks/reparse points and also validate the canonical target if path exists!
    match fs::symlink_metadata(&grant.host_path) {
        Ok(meta) => {
            #[cfg(windows)]
            let is_reparse = {
                use std::os::windows::fs::MetadataExt;
                (meta.file_attributes() & 0x0400) != 0
            };
            #[cfg(not(windows))]
            let is_reparse = false;
            if meta.file_type().is_symlink() || is_reparse {
                return Err(SecurityError::UnsafeSharedFolder(format!(
                    "symlink/reparse point `{raw}` cannot be shared with guest"
                )));
            }
            let canon = fs::canonicalize(&grant.host_path).map_err(|e| {
                SecurityError::UnsafeSharedFolder(format!(
                    "cannot canonicalize host path `{raw}`: {e}"
                ))
            })?;
            let canon_norm = normalize_host_path_for_policy(&canon.to_string_lossy());
            check_normalized_host_path(&canon_norm, &raw, extra_blocked_roots)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Also inspect nearest existing ancestor to block symlinks pointing into system dirs
            let mut cur = grant.host_path.parent();
            while let Some(anc) = cur {
                if let Ok(meta) = fs::symlink_metadata(anc) {
                    #[cfg(windows)]
                    let is_reparse = {
                        use std::os::windows::fs::MetadataExt;
                        (meta.file_attributes() & 0x0400) != 0
                    };
                    #[cfg(not(windows))]
                    let is_reparse = false;
                    if meta.file_type().is_symlink() || is_reparse {
                        return Err(SecurityError::UnsafeSharedFolder(format!(
                            "parent symlink/reparse point `{}` cannot be shared",
                            anc.display()
                        )));
                    }
                    if let Ok(canon_anc) = fs::canonicalize(anc) {
                        let anc_norm = normalize_host_path_for_policy(&canon_anc.to_string_lossy());
                        check_normalized_host_path(&anc_norm, &raw, extra_blocked_roots)?;
                    }
                    break;
                }
                cur = anc.parent();
            }
        }
        Err(e) => {
            return Err(SecurityError::UnsafeSharedFolder(format!(
                "cannot inspect host path `{raw}`: {e}"
            )));
        }
    }

    if grant.guest_mount.contains("..")
        || grant.guest_mount.contains('\0')
        || !grant.guest_mount.starts_with('/')
    {
        return Err(SecurityError::UnsafeSharedFolder(
            "guest mount must be an absolute path without `..`".into(),
        ));
    }
    Ok(())
}

/// Validate a shared folder grant: rejects root/system directories, device prefixes, symlinks, and path traversal.
pub fn validate_shared_folder(grant: &SharedFolderGrant) -> Result<()> {
    validate_shared_folder_with_blocked_roots(grant, &[])
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEvent {
    pub timestamp: chrono::DateTime<Utc>,
    pub actor: String,
    pub action: String,
    pub target: String,
    pub allowed: bool,
    pub detail: String,
}

/// Local append-only JSONL security audit log (strictly local, zero telemetry).
pub struct AuditLogger {
    path: PathBuf,
}

impl AuditLogger {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn record(&self, actor: &str, action: &str, target: &str, allowed: bool, detail: &str) {
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let ev = AuditEvent {
            timestamp: Utc::now(),
            actor: actor.to_string(),
            action: action.to_string(),
            target: target.to_string(),
            allowed,
            detail: detail.to_string(),
        };
        if let Ok(line) = serde_json::to_string(&ev) {
            if let Ok(mut f) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
            {
                let _ = writeln!(f, "{line}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_enforcement_blocks_wildcard_bind() {
        assert!(validate_loopback_bind("127.0.0.1", false).is_ok());
        assert!(validate_loopback_bind("::1", false).is_ok());
        assert!(validate_loopback_bind("0.0.0.0", false).is_err());
        assert!(validate_loopback_bind("192.168.1.5", false).is_err());
    }

    #[test]
    fn shared_folder_blocks_system_paths_and_traversal() {
        for bad in [
            r"C:\Windows\System32",
            "C:/Windows/win.ini",
            r"\\?\C:\Windows\win.ini",
            r"C:\Users\Alice\.ssh\id_ed25519",
            r"C:\Users\Alice\AppData\Local\aetherdroid\AetherDroid\data\api.token",
            r"\\evilserver\share\payload",
        ] {
            let grant = SharedFolderGrant {
                name: "bad".into(),
                host_path: PathBuf::from(bad),
                guest_mount: "/mnt/shared".into(),
                writable: false,
            };
            assert!(
                validate_shared_folder(&grant).is_err(),
                "expected `{bad}` to be blocked"
            );
        }

        let blocked_data = PathBuf::from(r"C:\Temp\CustomAetherData");
        let token_in_custom = SharedFolderGrant {
            name: "tok".into(),
            host_path: blocked_data.join("api.token"),
            guest_mount: "/sdcard/x".into(),
            writable: false,
        };
        assert!(
            validate_shared_folder_with_blocked_roots(&token_in_custom, &[blocked_data]).is_err()
        );

        let ok = SharedFolderGrant {
            name: "downloads".into(),
            host_path: PathBuf::from(r"C:\Users\Public\AetherShared"),
            guest_mount: "/mnt/shared".into(),
            writable: true,
        };
        assert!(validate_shared_folder(&ok).is_ok());
    }

    #[test]
    fn token_constant_time_verify() {
        let dir = std::env::temp_dir().join(format!("aetherdroid-tok-{}", rand::random::<u64>()));
        let tok_path = dir.join("api.token");
        let tok = ApiAuthToken::load_or_create(&tok_path).unwrap();
        assert!(tok.verify(tok.as_str()));
        assert!(!tok.verify("wrong-token"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn owner_only_secret_reload_enforces_hardening_and_rejects_directories() {
        let dir =
            std::env::temp_dir().join(format!("aetherdroid-sec-reload-{}", rand::random::<u64>()));
        fs::create_dir_all(&dir).unwrap();
        validate_reparse_safe_dir(&dir).unwrap();

        // Reload an existing user-owned file through a pinned ReparseSafeDir handle -> MUST
        // prevent renaming/swapping the directory while held and harden the file handle DACL!
        let key_path = dir.join("server.key.hex");
        fs::write(&key_path, "deadbeef").unwrap();
        let pinned = open_reparse_safe_dir(&dir).unwrap();
        #[cfg(windows)]
        {
            let swapped = dir.with_extension("swapped");
            assert!(
                fs::rename(&dir, &swapped).is_err(),
                "pinned directory handle must block TOCTOU rename/swap while held"
            );
        }
        let reloaded = pinned.read_owner_only_secret("server.key.hex").unwrap();
        assert_eq!(reloaded, "deadbeef");
        assert!(pinned.read_owner_only_secret("../escape").is_err());
        drop(pinned);

        // Non-regular file (directory) must fail closed on both helpers.
        let sub = dir.join("subdir");
        fs::create_dir_all(&sub).unwrap();
        assert!(read_owner_only_secret(&sub).is_err());
        assert!(read_reparse_safe_bytes(&sub).is_err());
        let _ = fs::remove_dir_all(dir);
    }
}
