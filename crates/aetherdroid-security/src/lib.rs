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
    pub fn load_or_create(path: &Path) -> Result<Self> {
        if path.exists() {
            // DEF-SEC-007 / P1-02: fail closed if ACL hardening fails on an existing token.
            harden_token_acl(path)?;
            let t = fs::read_to_string(path)?.trim().to_string();
            if t.len() >= 64 {
                return Ok(Self { token: t });
            }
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

/// Write a secret file atomically with fail-closed owner-only permissions (DEF-SEC-007).
pub fn write_owner_only_secret(path: &Path, secret: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp.{}", rand::random::<u64>()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(secret.as_bytes())?;
        f.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        drop(OpenOptions::new().write(true).create_new(true).open(&tmp)?);
        if let Err(e) = harden_token_acl(&tmp) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        let write_res = (|| -> std::io::Result<()> {
            let mut f = OpenOptions::new().write(true).truncate(true).open(&tmp)?;
            f.write_all(secret.as_bytes())?;
            f.sync_all()
        })();
        if let Err(e) = write_res {
            let _ = fs::remove_file(&tmp);
            return Err(SecurityError::Io(e));
        }
    }
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

fn harden_token_acl(path: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        let user = std::env::var("USERNAME").map_err(|_| {
            SecurityError::Io(std::io::Error::other(
                "USERNAME env var missing; refusing to write unprotected token",
            ))
        })?;
        let path_s = path.to_string_lossy();
        // P1-02: First `/reset` clears any pre-existing explicit grants for other principals,
        // then `/inheritance:r /grant:r` establishes an exclusively owner-only protected DACL.
        let reset = std::process::Command::new("icacls")
            .args([path_s.as_ref(), "/reset"])
            .output()?;
        if !reset.status.success() {
            return Err(SecurityError::Io(std::io::Error::other(format!(
                "icacls /reset failed on token ACL: {}",
                String::from_utf8_lossy(&reset.stderr).trim()
            ))));
        }
        let out = std::process::Command::new("icacls")
            .args([
                path_s.as_ref(),
                "/inheritance:r",
                "/grant:r",
                &format!("{user}:(R,W)"),
            ])
            .output()?;
        if !out.status.success() {
            return Err(SecurityError::Io(std::io::Error::other(format!(
                "icacls failed hardening token ACL: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ))));
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn normalize_host_path_str(raw: &str) -> String {
    let mut s = raw.trim().replace('/', "\\");
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        s = format!(r"\\{rest}");
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        s = rest.to_string();
    } else if let Some(rest) = s.strip_prefix(r"\\.\") {
        s = rest.to_string();
    }
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    s.to_ascii_lowercase()
}

/// UTF-8 safe helper returning the substring starting at `:` for an ASCII drive-letter prefix
/// (`"c:\..."` -> `Some(":\...")`), never panicking on multibyte Unicode paths (P1-11).
fn ascii_drive_tail(norm: &str) -> Option<&str> {
    let b = norm.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        norm.get(1..)
    } else {
        None
    }
}

/// Validate a shared folder grant: rejects traversal, symlinks, UNC/ADS paths, system roots,
/// user-profile/credential directories, and sensitive token files (DEF-SEC-002).
pub fn validate_shared_folder(grant: &SharedFolderGrant) -> Result<()> {
    validate_shared_folder_with_blocked_roots(grant, &[])
}

/// Validate a host file-push request (DEF-SEC-002 / P1-01): enforces all blocked-root rules AND
/// requires the source to be a regular file (never a directory or symlink that `adb push` would
/// copy recursively).
pub fn validate_push_file_with_blocked_roots(
    grant: &SharedFolderGrant,
    extra_blocked_roots: &[&Path],
) -> Result<()> {
    validate_shared_folder_with_blocked_roots(grant, extra_blocked_roots)?;
    let raw = grant.host_path.to_string_lossy();
    if raw.ends_with('\\') || raw.ends_with('/') {
        return Err(SecurityError::UnsafeSharedFolder(
            "file push target must be a regular file, not a directory".into(),
        ));
    }
    if let Ok(meta) = fs::symlink_metadata(&grant.host_path) {
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(SecurityError::UnsafeSharedFolder(
                "file push target must be a regular non-symlink file".into(),
            ));
        }
    }
    Ok(())
}

/// Validate a shared folder or file-push path, additionally blocking caller-supplied sensitive
/// roots such as the daemon `data_dir` and their ancestors (DEF-SEC-002 / P1-01 / P1-11).
pub fn validate_shared_folder_with_blocked_roots(
    grant: &SharedFolderGrant,
    extra_blocked_roots: &[&Path],
) -> Result<()> {
    let raw = grant.host_path.to_string_lossy();
    if raw.trim().is_empty() || raw.contains('\0') {
        return Err(SecurityError::UnsafeSharedFolder(
            "empty or NUL-containing host path is prohibited".into(),
        ));
    }
    if raw.contains("..") {
        return Err(SecurityError::UnsafeSharedFolder(
            "path traversal (`..`) is prohibited".into(),
        ));
    }

    // Reject symlinks/reparse points directly when present on disk.
    if let Ok(meta) = fs::symlink_metadata(&grant.host_path) {
        if meta.file_type().is_symlink() {
            return Err(SecurityError::UnsafeSharedFolder(
                "symlinks and reparse points are prohibited".into(),
            ));
        }
    }

    let mut candidates = vec![normalize_host_path_str(&raw)];
    if let Ok(canon) = fs::canonicalize(&grant.host_path) {
        candidates.push(normalize_host_path_str(&canon.to_string_lossy()));
    }

    let mut blocked_extras: Vec<String> = Vec::new();
    for root in extra_blocked_roots {
        blocked_extras.push(normalize_host_path_str(&root.to_string_lossy()));
        if let Ok(c) = fs::canonicalize(root) {
            blocked_extras.push(normalize_host_path_str(&c.to_string_lossy()));
        }
    }

    let blocked_windows_suffixes = [
        r":\windows",
        r":\program files",
        r":\program files (x86)",
        r":\programdata",
        r":\system volume information",
        r":\$recycle.bin",
        r":\recovery",
        r":\boot",
    ];
    let blocked_unix_prefixes = ["/etc", "/usr", "/bin", "/sbin", "/proc", "/sys", "/root"];
    let blocked_filenames = [
        "api.token",
        "agent.token",
        "server.key.hex",
        "server.key.pem",
        "ntuser.dat",
        "sam",
        "security",
        "auth.json",
        "id_rsa",
        "id_ed25519",
    ];

    for norm in &candidates {
        if norm.starts_with(r"\\") {
            return Err(SecurityError::UnsafeSharedFolder(
                "UNC network/device paths are prohibited".into(),
            ));
        }
        // Reject bare drive roots (`c:` or `c:\`) and Unix root `/` (P1-01).
        if norm == "/" || (ascii_drive_tail(norm).is_some() && norm.len() <= 3) {
            return Err(SecurityError::UnsafeSharedFolder(
                "sharing or pushing a filesystem root is prohibited".into(),
            ));
        }
        // Reject NTFS Alternate Data Streams (colon beyond ASCII drive prefix `x:`, UTF-8 safe P1-11).
        let after_drive = if ascii_drive_tail(norm).is_some() {
            norm.get(2..).unwrap_or("")
        } else {
            norm.as_str()
        };
        if after_drive.contains(':') {
            return Err(SecurityError::UnsafeSharedFolder(
                "alternate data streams are prohibited".into(),
            ));
        }
        if let Some(drive_tail) = ascii_drive_tail(norm) {
            for suf in blocked_windows_suffixes {
                if let Some(rest) = drive_tail.strip_prefix(suf) {
                    if rest.is_empty() || rest.starts_with('\\') {
                        return Err(SecurityError::UnsafeSharedFolder(format!(
                            "system directory `{raw}` cannot be shared with guest"
                        )));
                    }
                }
            }
            // Block `:\users` itself and `:\users\*` except explicitly `:\users\public`
            if drive_tail == r":\users" || drive_tail.starts_with(r":\users\") {
                let under_public =
                    drive_tail == r":\users\public" || drive_tail.starts_with(r":\users\public\");
                if !under_public {
                    return Err(SecurityError::UnsafeSharedFolder(format!(
                        "user profile path `{raw}` cannot be shared with guest"
                    )));
                }
            }
        }
        for b in blocked_unix_prefixes {
            let unix_norm = norm.replace('\\', "/");
            if unix_norm == b || unix_norm.starts_with(&format!("{b}/")) {
                return Err(SecurityError::UnsafeSharedFolder(format!(
                    "system directory `{raw}` cannot be shared with guest"
                )));
            }
        }
        if let Some(fname) = norm.rsplit('\\').next() {
            if blocked_filenames.contains(&fname) {
                return Err(SecurityError::UnsafeSharedFolder(format!(
                    "sensitive credential file `{raw}` cannot be shared with guest"
                )));
            }
        }
        for extra in &blocked_extras {
            if !extra.is_empty() {
                // Reject both descendants AND ancestors of protected daemon data directories (P1-01).
                let is_descendant = norm == extra || norm.starts_with(&format!("{extra}\\"));
                let is_ancestor = extra.starts_with(&format!("{norm}\\"));
                if is_descendant || is_ancestor {
                    return Err(SecurityError::UnsafeSharedFolder(format!(
                        "daemon data directory path `{raw}` cannot be shared with guest"
                    )));
                }
            }
        }
    }

    if grant.guest_mount.contains("..") || !grant.guest_mount.starts_with('/') {
        return Err(SecurityError::UnsafeSharedFolder(
            "guest mount must be an absolute path without `..`".into(),
        ));
    }
    Ok(())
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
            r"C:\Users\Alice\Documents\secret.txt",
            r"D:\safe\api.token",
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

        let blocked_data = PathBuf::from(r"D:\AetherData");
        let token_in_data = SharedFolderGrant {
            name: "data".into(),
            host_path: blocked_data.join("instances.json"),
            guest_mount: "/mnt/shared".into(),
            writable: false,
        };
        assert!(validate_shared_folder_with_blocked_roots(
            &token_in_data,
            &[blocked_data.as_path()]
        )
        .is_err());

        let ok = SharedFolderGrant {
            name: "downloads".into(),
            host_path: PathBuf::from(r"C:\Users\Public\AetherShared"),
            guest_mount: "/mnt/shared".into(),
            writable: true,
        };
        assert!(validate_shared_folder(&ok).is_ok());

        // P1-11: Multibyte Unicode path must never panic
        let unicode_ok = SharedFolderGrant {
            name: "uni".into(),
            host_path: PathBuf::from("测试\\文档.txt"),
            guest_mount: "/sdcard/doc.txt".into(),
            writable: false,
        };
        assert!(validate_shared_folder(&unicode_ok).is_ok());

        // P1-01: Drive root & ancestor of blocked data_dir & directory push must be rejected
        for ancestor in [r"C:\", r"D:\", r"D:\AetherData", r"D:\"] {
            let g = SharedFolderGrant {
                name: "anc".into(),
                host_path: PathBuf::from(ancestor),
                guest_mount: "/sdcard/x".into(),
                writable: false,
            };
            assert!(
                validate_push_file_with_blocked_roots(&g, &[blocked_data.as_path()]).is_err(),
                "expected ancestor/root `{ancestor}` blocked"
            );
        }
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
}
