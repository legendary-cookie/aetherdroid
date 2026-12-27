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
            let t = fs::read_to_string(path)?.trim().to_string();
            if t.len() >= 64 {
                return Ok(Self { token: t });
            }
        }
        let mut bytes = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut bytes);
        let token = hex::encode(bytes);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, &token)?;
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

/// Validate a shared folder grant: rejects root/system directories and path traversal.
pub fn validate_shared_folder(grant: &SharedFolderGrant) -> Result<()> {
    let raw = grant.host_path.to_string_lossy();
    if raw.contains("..") {
        return Err(SecurityError::UnsafeSharedFolder(
            "path traversal (`..`) is prohibited".into(),
        ));
    }
    let lower = raw.to_ascii_lowercase();
    let blocked_prefixes = [
        "c:\\windows",
        "c:\\program files",
        "c:\\programdata",
        "/etc",
        "/usr",
        "/bin",
        "/sbin",
    ];
    for b in blocked_prefixes {
        if lower.starts_with(b) {
            return Err(SecurityError::UnsafeSharedFolder(format!(
                "system directory `{}` cannot be shared with guest",
                raw
            )));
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
        let bad_sys = SharedFolderGrant {
            name: "win".into(),
            host_path: PathBuf::from(r"C:\Windows\System32"),
            guest_mount: "/mnt/shared".into(),
            writable: false,
        };
        assert!(validate_shared_folder(&bad_sys).is_err());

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
}
