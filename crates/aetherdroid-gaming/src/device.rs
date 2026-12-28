//! Device settings, network proxy redaction, Android 12+ SIM `EF_MSISDN` BCD encoding,
//! pre-flight RAM/disk warnings, path-traversal-safe profile ZIP import/export,
//! and early-crash GPU fallback state machine.

use aetherdroid_core::GraphicsBackend;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use thiserror::Error;

pub const MAX_PROFILE_FILES: usize = 512;
pub const MAX_PROFILE_SINGLE_FILE_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_PROFILE_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum DeviceUtilError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("zip error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("invalid profile archive: {0}")]
    InvalidArchive(String),
}

// ============================================================================
// 1. Proxy Parser & Credential Redactor (AndroidBox-inspired, Rust-hardened)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyKind {
    Http,
    Socks5,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedProxy {
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
    pub username: String,
    #[serde(default, skip_serializing)]
    pub password: String,
}

impl fmt::Debug for ParsedProxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ParsedProxy")
            .field("kind", &self.kind)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field(
                "password",
                &if self.password.is_empty() {
                    ""
                } else {
                    "[REDACTED]"
                },
            )
            .finish()
    }
}

/// Parse HTTP or SOCKS5 proxy strings (`host:port`, `http://user:pass@host:port`,
/// `socks5://host:port`, `host:port:user:pass`).
pub fn parse_proxy(raw: &str) -> Option<ParsedProxy> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let (kind, rest) = if let Some((scheme, after)) = trimmed.split_once("://") {
        match scheme.to_ascii_lowercase().as_str() {
            "http" | "https" => (ProxyKind::Http, after),
            "socks" | "socks5" | "socks5h" => (ProxyKind::Socks5, after),
            _ => return None,
        }
    } else {
        (ProxyKind::Http, trimmed)
    };

    let (hostport, username, password) = if let Some((creds, hp)) = rest.rsplit_once('@') {
        let (u, p) = creds.split_once(':').unwrap_or((creds, ""));
        (hp.to_string(), u.to_string(), p.to_string())
    } else {
        let parts: Vec<&str> = rest.split(':').collect();
        if parts.len() >= 4 && parts[1].parse::<u16>().is_ok() {
            (
                format!("{}:{}", parts[0], parts[1]),
                parts[2].to_string(),
                parts[3..].join(":"),
            )
        } else {
            (rest.to_string(), String::new(), String::new())
        }
    };

    let (host_raw, port_str) = hostport.rsplit_once(':')?;
    let host = host_raw.trim_matches(|c| c == '[' || c == ']');
    let port: u16 = port_str.parse().ok()?;
    if host.is_empty() || port == 0 {
        return None;
    }
    Some(ParsedProxy {
        kind,
        host: host.to_string(),
        port,
        username,
        password,
    })
}

/// Safe log/UI label for a proxy string that NEVER leaks embedded credentials.
pub fn proxy_label(raw: &str) -> String {
    if let Some(p) = parse_proxy(raw) {
        let scheme = match p.kind {
            ProxyKind::Http => "http",
            ProxyKind::Socks5 => "socks5",
        };
        let auth = if p.username.is_empty() { "" } else { "***@" };
        format!("{scheme}://{auth}{}:{}", p.host, p.port)
    } else if raw.contains('@') || raw.matches(':').count() >= 3 {
        "(redacted invalid proxy string)".into()
    } else {
        raw.trim().to_string()
    }
}

// ============================================================================
// 2. Android 12+ SIM EF_MSISDN BCD Encoder
// ============================================================================

/// Encode an E.164 phone number (`5..=15` digits) into GSM 11.11 `EF_MSISDN` swapped-nibble BCD
/// record format (`len_byte + 0x91 + 20 hex chars F-padded + FFFF`) for Android 12+ `-icc-profile`.
pub fn encode_sim_profile_msisdn(phone: &str) -> Option<String> {
    if phone
        .chars()
        .any(|c| !(c.is_ascii_digit() || matches!(c, '+' | ' ' | '-' | '(' | ')' | '.')))
    {
        return None;
    }
    let digits: String = phone.chars().filter(|c| c.is_ascii_digit()).collect();
    if !(5..=15).contains(&digits.len()) {
        return None;
    }
    let mut padded = digits.clone();
    if !padded.len().is_multiple_of(2) {
        padded.push('F');
    }
    let bytes = padded.as_bytes();
    let mut bcd = String::with_capacity(padded.len());
    for pair in bytes.chunks_exact(2) {
        bcd.push(pair[1] as char);
        bcd.push(pair[0] as char);
    }
    let bcd_len_bytes = 1 + (bcd.len() / 2);
    let mut body = bcd;
    while body.len() < 20 {
        body.push('F');
    }
    Some(format!("{bcd_len_bytes:02X}91{body}FFFF"))
}

// ============================================================================
// 3. Hardware RAM & Disk Pre-Flight Warnings
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WarningSeverity {
    Advisory,
    Critical,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareWarning {
    pub code: String,
    pub severity: WarningSeverity,
    pub message: String,
}

pub fn evaluate_hardware_warnings(
    instance_ram_mb: u32,
    other_running_ram_mb: u32,
    host_total_ram_mb: u64,
    host_reserved_ram_mb: u64,
    disk_free_gb: f64,
    is_32bit_guest: bool,
) -> Vec<HardwareWarning> {
    let mut out = Vec::new();
    let combined = (instance_ram_mb as u64).saturating_add(other_running_ram_mb as u64);
    let budget = host_total_ram_mb.saturating_sub(host_reserved_ram_mb);
    if combined > budget {
        out.push(HardwareWarning {
            code: "RAM_OVERCOMMIT".into(),
            severity: WarningSeverity::Advisory,
            message: format!(
                "Combined instance RAM ({combined} MB) exceeds host usable budget ({budget} MB after reserving {host_reserved_ram_mb} MB for Windows)."
            ),
        });
    }
    if disk_free_gb < 10.0 {
        out.push(HardwareWarning {
            code: "LOW_DISK_SPACE".into(),
            severity: WarningSeverity::Critical,
            message: format!(
                "Only {disk_free_gb:.1} GB free on instance storage drive; Android requires >= 10 GB headroom."
            ),
        });
    }
    if is_32bit_guest && instance_ram_mb > 3072 {
        out.push(HardwareWarning {
            code: "GUEST_32BIT_RAM_LIMIT".into(),
            severity: WarningSeverity::Critical,
            message: "32-bit Android guests hang at boot above 3072 MB RAM; clamp to <= 3072 MB."
                .into(),
        });
    }
    out
}

// ============================================================================
// 4. GPU Early-Crash Fallback State Machine (Js-Emulator-inspired)
// ============================================================================

/// Tracks early GPU launch crashes (exiting within `early_crash_window_secs`, e.g. 6s)
/// so AetherDroid can prefer hardware `-gpu host` (bypassing stale `-gpu auto` blocklists)
/// while automatically retrying ANGLE and SwiftShader on broken drivers.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpuFallbackTracker {
    pub early_crash_window_secs: u64,
    pub attempts: Vec<GraphicsBackend>,
}

impl Default for GpuFallbackTracker {
    fn default() -> Self {
        Self {
            early_crash_window_secs: 6,
            attempts: Vec::new(),
        }
    }
}

impl GpuFallbackTracker {
    pub fn next_backend(
        &mut self,
        preferred: GraphicsBackend,
        previous_uptime_secs: Option<u64>,
    ) -> Option<GraphicsBackend> {
        if self.attempts.is_empty() {
            let first = match preferred {
                GraphicsBackend::Auto => GraphicsBackend::Vulkan,
                other => other,
            };
            self.attempts.push(first);
            return Some(first);
        }
        // Only fall back when the prior launch crashed inside the early-crash window.
        let uptime = previous_uptime_secs?;
        if uptime > self.early_crash_window_secs {
            return None;
        }
        let chain = [
            GraphicsBackend::Vulkan,
            GraphicsBackend::Angle,
            GraphicsBackend::SwiftShader,
        ];
        for cand in chain {
            if !self.attempts.contains(&cand) {
                self.attempts.push(cand);
                return Some(cand);
            }
        }
        None
    }
}

// ============================================================================
// 5. Path-Traversal-Hardened Profile ZIP Export / Import
// ============================================================================

pub fn export_profile_zip(profile_dir: &Path, out_zip: &Path) -> Result<usize, DeviceUtilError> {
    let f = File::create(out_zip)?;
    let mut zw = zip::ZipWriter::new(f);
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut count = 0usize;

    fn walk(
        root: &Path,
        cur: &Path,
        zw: &mut zip::ZipWriter<File>,
        opts: zip::write::SimpleFileOptions,
        count: &mut usize,
    ) -> Result<(), DeviceUtilError> {
        for entry in fs::read_dir(cur)? {
            let entry = entry?;
            let meta = fs::symlink_metadata(entry.path())?;
            if meta.file_type().is_symlink() {
                continue;
            }
            let p = entry.path();
            if meta.is_dir() {
                walk(root, &p, zw, opts, count)?;
            } else if meta.is_file() {
                let rel = p
                    .strip_prefix(root)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .replace('\\', "/");
                zw.start_file(format!("profile/{rel}"), opts)?;
                let mut src = File::open(&p)?;
                std::io::copy(&mut src, zw)?;
                *count += 1;
            }
        }
        Ok(())
    }

    zw.start_file("profile.json", opts)?;
    zw.write_all(br#"{"format":1,"schema":"aetherdroid-gaming-profile"}"#)?;
    walk(profile_dir, profile_dir, &mut zw, opts, &mut count)?;
    zw.finish()?;
    Ok(count)
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

fn ensure_no_reparse_in_tree(root: &Path, rel: &Path) -> Result<PathBuf, DeviceUtilError> {
    let mut cur = root.to_path_buf();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => {
                cur.push(part);
                if let Ok(meta) = fs::symlink_metadata(&cur) {
                    if is_symlink_or_reparse(&meta) {
                        return Err(DeviceUtilError::InvalidArchive(format!(
                            "refusing to traverse symlink/reparse point: {}",
                            cur.display()
                        )));
                    }
                }
            }
            _ => {
                return Err(DeviceUtilError::InvalidArchive(
                    "archive contains non-normal path component".into(),
                ));
            }
        }
    }
    Ok(cur)
}

pub fn import_profile_zip(zip_path: &Path, dest_dir: &Path) -> Result<usize, DeviceUtilError> {
    if let Ok(meta) = fs::symlink_metadata(dest_dir) {
        if is_symlink_or_reparse(&meta) {
            return Err(DeviceUtilError::InvalidArchive(
                "destination directory is a symlink or reparse point".into(),
            ));
        }
    }
    fs::create_dir_all(dest_dir)?;
    let canonical_dest = fs::canonicalize(dest_dir)?;
    if is_symlink_or_reparse(&fs::symlink_metadata(&canonical_dest)?) {
        return Err(DeviceUtilError::InvalidArchive(
            "canonical destination is a symlink or reparse point".into(),
        ));
    }

    let f = File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(f)?;
    if archive.len() > MAX_PROFILE_FILES + 16 {
        return Err(DeviceUtilError::InvalidArchive(format!(
            "archive exceeds max entry count ({MAX_PROFILE_FILES})"
        )));
    }

    // Extract into an isolated fresh staging directory on the same volume first.
    let stage = tempfile::Builder::new()
        .prefix(".aetherdroid-profile-stage-")
        .tempdir_in(&canonical_dest)?;
    let mut staged_files: Vec<PathBuf> = Vec::new();
    let mut total_bytes = 0u64;

    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        // Reject UNIX symlink entries stored inside ZIP archives.
        if entry.is_symlink()
            || entry
                .unix_mode()
                .is_some_and(|mode| (mode & 0o170000) == 0o120000)
        {
            return Err(DeviceUtilError::InvalidArchive(
                "archive contains a symlink entry".into(),
            ));
        }
        let Some(rel) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            return Err(DeviceUtilError::InvalidArchive(
                "archive contains unsafe traversal path".into(),
            ));
        };
        let Ok(stripped) = rel.strip_prefix("profile") else {
            continue;
        };
        if stripped.as_os_str().is_empty() {
            continue;
        }
        let stripped_buf = stripped.to_path_buf();
        let stage_target = ensure_no_reparse_in_tree(stage.path(), &stripped_buf)?;
        if entry.is_dir() {
            fs::create_dir_all(&stage_target)?;
            continue;
        }
        if staged_files.len() >= MAX_PROFILE_FILES {
            return Err(DeviceUtilError::InvalidArchive(format!(
                "archive exceeds max file count ({MAX_PROFILE_FILES})"
            )));
        }
        if let Some(parent) = stage_target.parent() {
            fs::create_dir_all(parent)?;
        }
        let remaining = MAX_PROFILE_TOTAL_BYTES.saturating_sub(total_bytes);
        let file_limit = remaining.min(MAX_PROFILE_SINGLE_FILE_BYTES);
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&stage_target)?;
        let mut limited = entry.take(file_limit.saturating_add(1));
        let written = std::io::copy(&mut limited, &mut out)?;
        if written > file_limit {
            return Err(DeviceUtilError::InvalidArchive(format!(
                "archive extraction exceeded safety byte cap ({MAX_PROFILE_TOTAL_BYTES} bytes)"
            )));
        }
        total_bytes = total_bytes.saturating_add(written);
        staged_files.push(stripped_buf);
    }

    // Validate every destination component against symlinks/reparse points BEFORE committing.
    let mut final_pairs = Vec::with_capacity(staged_files.len());
    for rel in &staged_files {
        let final_target = ensure_no_reparse_in_tree(&canonical_dest, rel)?;
        if !final_target.starts_with(&canonical_dest) {
            return Err(DeviceUtilError::InvalidArchive(
                "target escaped destination directory".into(),
            ));
        }
        final_pairs.push((stage.path().join(rel), final_target));
    }

    for (src, dst) in final_pairs {
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        if let Ok(meta) = fs::symlink_metadata(&dst) {
            if is_symlink_or_reparse(&meta) {
                return Err(DeviceUtilError::InvalidArchive(
                    "destination file is a symlink or reparse point".into(),
                ));
            }
            if meta.is_file() {
                fs::remove_file(&dst)?;
            }
        }
        fs::rename(&src, &dst)?;
    }

    Ok(staged_files.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn proxy_parser_and_redactor_hide_secrets() {
        let p = parse_proxy("socks5://alice:s3cr3t@10.0.0.5:1080").unwrap();
        assert_eq!(p.kind, ProxyKind::Socks5);
        assert_eq!(p.host, "10.0.0.5");
        assert_eq!(p.port, 1080);
        assert_eq!(p.username, "alice");
        assert_eq!(p.password, "s3cr3t");
        let safe = proxy_label("socks5://alice:s3cr3t@10.0.0.5:1080");
        assert_eq!(safe, "socks5://***@10.0.0.5:1080");
        assert!(!safe.contains("s3cr3t"));
        let dbg = format!("{p:?}");
        assert!(!dbg.contains("s3cr3t"));
        let serialized = serde_json::to_string(&p).unwrap();
        assert!(!serialized.contains("s3cr3t"));
    }

    #[test]
    fn sim_msisdn_bcd_encoding_matches_gsm_spec() {
        let rec = encode_sim_profile_msisdn("+1 (650) 555-0199").unwrap();
        // Digits: 16505550199 (11 digits -> 12 nibbles with trailing F -> 6 BCD bytes + TON byte = 0x07)
        assert!(rec.starts_with("0791"));
        assert!(rec.ends_with("FFFF"));
        assert_eq!(rec.len(), 28);
        assert!(encode_sim_profile_msisdn("123").is_none());
    }

    #[test]
    fn hardware_warnings_catch_32bit_ram_and_low_disk() {
        let warns = evaluate_hardware_warnings(4096, 8192, 16384, 6144, 6.2, true);
        assert_eq!(warns.len(), 3);
        assert!(warns.iter().any(|w| w.code == "GUEST_32BIT_RAM_LIMIT"));
        assert!(warns.iter().any(|w| w.code == "LOW_DISK_SPACE"));
    }

    #[test]
    fn gpu_fallback_steps_down_only_on_early_crash() {
        let mut tracker = GpuFallbackTracker::default();
        assert_eq!(
            tracker.next_backend(GraphicsBackend::Auto, None),
            Some(GraphicsBackend::Vulkan)
        );
        // Crashed after 2 seconds -> falls back to Angle
        assert_eq!(
            tracker.next_backend(GraphicsBackend::Auto, Some(2)),
            Some(GraphicsBackend::Angle)
        );
        // Crashed after 1 second -> falls back to SwiftShader
        assert_eq!(
            tracker.next_backend(GraphicsBackend::Auto, Some(1)),
            Some(GraphicsBackend::SwiftShader)
        );
        // Exhausted
        assert_eq!(tracker.next_backend(GraphicsBackend::Auto, Some(1)), None);
    }

    #[test]
    fn profile_zip_roundtrip_and_traversal_rejection() {
        let tmp = tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(src.join("keymaps")).unwrap();
        fs::write(src.join("keymaps").join("fps.json"), b"{\"ok\":true}").unwrap();
        let zip_file = tmp.path().join("export.zip");
        assert_eq!(export_profile_zip(&src, &zip_file).unwrap(), 1);

        let dst = tmp.path().join("dst");
        assert_eq!(import_profile_zip(&zip_file, &dst).unwrap(), 1);
        assert!(dst.join("keymaps").join("fps.json").is_file());

        // Craft malicious zip with ../ escape
        let bad_zip = tmp.path().join("evil.zip");
        {
            let f = File::create(&bad_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("../escape.txt", zip::write::SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"evil").unwrap();
            zw.finish().unwrap();
        }
        assert!(import_profile_zip(&bad_zip, &tmp.path().join("dst2")).is_err());

        // Reject ZIP containing Unix symlink entry
        let sym_zip = tmp.path().join("symlink.zip");
        {
            let f = File::create(&sym_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.add_symlink(
                "profile/link.json",
                "/etc/passwd",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zw.finish().unwrap();
        }
        assert!(import_profile_zip(&sym_zip, &tmp.path().join("dst3")).is_err());

        // Reject ZIP exceeding single-file byte limit (zip-bomb defense)
        let bomb_zip = tmp.path().join("bomb.zip");
        {
            let f = File::create(&bomb_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file(
                "profile/huge.bin",
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
            let chunk = vec![0u8; 1024 * 1024];
            for _ in 0..17 {
                zw.write_all(&chunk).unwrap();
            }
            zw.finish().unwrap();
        }
        assert!(import_profile_zip(&bomb_zip, &tmp.path().join("dst4")).is_err());
    }
}
