//! Pinned runtime manifest, immutable integrity floor, full SHA-256 verification, and workspace scanner.

use crate::{LabError, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

const EMBEDDED_MANIFEST_JSON: &str = include_str!("../runtime-manifest.json");
const SUPPORTED_MANIFEST_SCHEMA: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovedFileEntry {
    pub sha256: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeManifest {
    pub schema_version: u32,
    pub updated_utc: String,
    pub aether_runtime_git_rev: String,
    pub aether_runtime_emulator_revision: String,
    pub aether_os_git_rev: String,
    pub min_vulkan_loader_version: [u32; 3],
    pub hw_vulkan_qa_suspended: bool,
    pub approved_runtime_files: BTreeMap<String, ApprovedFileEntry>,
    pub blocked_hw_vulkan_dlls_in_software_mode: Vec<String>,
    pub quarantined_stale_binaries: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeFileCheck {
    pub relative_path: String,
    pub expected_sha256: String,
    pub actual_sha256: Option<String>,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeVerificationReport {
    pub runtime_root: PathBuf,
    pub passed: bool,
    pub emulator_revision: Option<String>,
    pub qt_free_verified: Option<bool>,
    pub verified_vm_exe_path: Option<PathBuf>,
    pub verified_vm_exe_sha256: Option<String>,
    pub file_checks: Vec<RuntimeFileCheck>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BinaryClassification {
    ApprovedRuntime,
    QuarantinedStale,
    RuntimeHashMismatch,
    UnpinnedLocalBuild,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BinaryAuditRecord {
    pub path: PathBuf,
    pub size_bytes: u64,
    pub sha256: String,
    pub classification: BinaryClassification,
    pub reason: String,
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Compute lowercase 64-char SHA-256 hex digest of an in-memory byte slice.
pub fn sha256_bytes_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// Compute lowercase 64-character SHA-256 hex digest of a file using streaming reads.
pub fn sha256_file_hex(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Load the built-in compile-time canonical manifest (`crates/aetherdroid-lab/runtime-manifest.json`).
pub fn default_embedded_manifest() -> Result<RuntimeManifest> {
    let manifest: RuntimeManifest = serde_json::from_str(EMBEDDED_MANIFEST_JSON)?;
    validate_manifest_invariants(&manifest)?;
    Ok(manifest)
}

fn validate_manifest_invariants(m: &RuntimeManifest) -> Result<()> {
    if m.schema_version != SUPPORTED_MANIFEST_SCHEMA {
        return Err(LabError::BinaryVerification(format!(
            "unsupported runtime manifest schema_version {} (expected {SUPPORTED_MANIFEST_SCHEMA})",
            m.schema_version
        )));
    }
    if m.approved_runtime_files.is_empty() {
        return Err(LabError::BinaryVerification(
            "runtime manifest approved_runtime_files must not be empty".into(),
        ));
    }
    if m.aether_runtime_emulator_revision.trim().is_empty() {
        return Err(LabError::BinaryVerification(
            "runtime manifest aether_runtime_emulator_revision must not be empty".into(),
        ));
    }
    for (rel, entry) in &m.approved_runtime_files {
        if !is_valid_sha256_hex(&entry.sha256) {
            return Err(LabError::BinaryVerification(format!(
                "manifest entry `{rel}` has invalid SHA-256 digest `{}`",
                entry.sha256
            )));
        }
    }
    for hash in m.quarantined_stale_binaries.keys() {
        if !is_valid_sha256_hex(hash) {
            return Err(LabError::BinaryVerification(format!(
                "manifest quarantine entry has invalid SHA-256 digest `{hash}`"
            )));
        }
    }
    Ok(())
}

/// Load a synchronized manifest from disk while strictly enforcing the compile-time security floor:
/// - Rejects invalid schema versions, empty approved file maps, or malformed SHA-256 hashes.
/// - Rejects any external manifest that drops ANY required pinned file key from the built-in floor.
/// - Enforces monotonic minimum Vulkan loader version floor (`max(loaded, floor)`).
/// - Unions quarantined stale binary hashes and blocked hardware GPU DLLs so neither can be weakened.
pub fn load_manifest_with_floor(path: Option<&Path>) -> Result<RuntimeManifest> {
    let floor = default_embedded_manifest()?;
    let Some(p) = path else {
        return Ok(floor);
    };
    match fs::symlink_metadata(p) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(LabError::BinaryVerification(format!(
                    "manifest path {} must be a regular non-symlink file",
                    p.display()
                )));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(floor),
        Err(e) => {
            return Err(LabError::BinaryVerification(format!(
                "failed inspecting runtime manifest {}: {e}",
                p.display()
            )));
        }
    }

    let raw = fs::read_to_string(p)?;
    let mut loaded: RuntimeManifest = serde_json::from_str(&raw).map_err(|e| {
        LabError::BinaryVerification(format!(
            "corrupted runtime manifest at {}: {e}",
            p.display()
        ))
    })?;
    validate_manifest_invariants(&loaded)?;

    // Reject any attempt to weaken required approved runtime files, swap mandatory digests, or lower loader floor (P1-6).
    for (required_rel, floor_entry) in &floor.approved_runtime_files {
        let Some(ext_entry) = loaded.approved_runtime_files.get(required_rel) else {
            return Err(LabError::BinaryVerification(format!(
                "external runtime manifest at {} omitted mandatory pinned file `{required_rel}`",
                p.display()
            )));
        };
        if !ext_entry.sha256.eq_ignore_ascii_case(&floor_entry.sha256) {
            return Err(LabError::BinaryVerification(format!(
                "external runtime manifest at {} altered mandatory pinned SHA-256 for `{required_rel}` (got {}, embedded floor requires {})",
                p.display(),
                ext_entry.sha256,
                floor_entry.sha256
            )));
        }
    }
    if loaded.min_vulkan_loader_version < floor.min_vulkan_loader_version {
        return Err(LabError::BinaryVerification(format!(
            "external runtime manifest at {} weakened min_vulkan_loader_version {:?} below floor {:?}",
            p.display(),
            loaded.min_vulkan_loader_version,
            floor.min_vulkan_loader_version
        )));
    }
    // Preserve mandatory suspension default floor.
    loaded.hw_vulkan_qa_suspended |= floor.hw_vulkan_qa_suspended;

    // Normalize hashes to lowercase and union quarantined hashes & blocked DLLs with floor.
    let mut normalized_quarantine = BTreeMap::new();
    for (hash, reason) in loaded.quarantined_stale_binaries {
        normalized_quarantine.insert(hash.to_ascii_lowercase(), reason);
    }
    for (hash, reason) in floor.quarantined_stale_binaries {
        normalized_quarantine
            .entry(hash.to_ascii_lowercase())
            .or_insert(reason);
    }
    loaded.quarantined_stale_binaries = normalized_quarantine;

    for dll in floor.blocked_hw_vulkan_dlls_in_software_mode {
        if !loaded
            .blocked_hw_vulkan_dlls_in_software_mode
            .iter()
            .any(|d| d.eq_ignore_ascii_case(&dll))
        {
            loaded.blocked_hw_vulkan_dlls_in_software_mode.push(dll);
        }
    }

    // Refuse any manifest that tries to approve a quarantined hash.
    for (rel, entry) in &loaded.approved_runtime_files {
        let lower = entry.sha256.to_ascii_lowercase();
        if let Some(qreason) = loaded.quarantined_stale_binaries.get(&lower) {
            return Err(LabError::BinaryVerification(format!(
                "external manifest attempts to approve quarantined file `{rel}` ({lower}: {qreason})"
            )));
        }
    }

    Ok(loaded)
}

/// Fail-closed check ensuring an executable does not match any quarantined binary digest.
pub fn verify_binary_not_quarantined(
    exe_path: &Path,
    manifest: &RuntimeManifest,
) -> Result<String> {
    let meta = fs::symlink_metadata(exe_path).map_err(|e| {
        LabError::BinaryVerification(format!(
            "cannot inspect executable {}: {e}",
            exe_path.display()
        ))
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(LabError::BinaryVerification(format!(
            "executable {} must be a regular non-symlink file",
            exe_path.display()
        )));
    }
    let digest = sha256_file_hex(exe_path)?;
    if let Some(reason) = manifest.quarantined_stale_binaries.get(&digest) {
        return Err(LabError::BinaryVerification(format!(
            "QUARANTINED STALE EXECUTABLE BLOCKED: {} (sha256={}) — {}",
            exe_path.display(),
            digest,
            reason
        )));
    }
    Ok(digest)
}

/// Strictly verify `aether-qemu-img.exe` matches the pinned SHA-256 in the runtime manifest (P1-12).
pub fn verify_qemu_img_binary(qimg_path: &Path, manifest: &RuntimeManifest) -> Result<String> {
    let entry = manifest
        .approved_runtime_files
        .get("aether-qemu-img.exe")
        .ok_or_else(|| {
            LabError::BinaryVerification("manifest missing pinned aether-qemu-img.exe entry".into())
        })?;
    let actual = verify_binary_not_quarantined(qimg_path, manifest)?;
    let expected = entry.sha256.to_ascii_lowercase();
    if actual != expected {
        return Err(LabError::BinaryVerification(format!(
            "aether-qemu-img.exe SHA-256 mismatch at {}: got {actual}, expected {expected}",
            qimg_path.display()
        )));
    }
    Ok(actual)
}

/// Verify an entire `runtime/aether-runtime` installation against pinned SHA-256 digests and
/// `BUILD_METADATA.json` revision / Qt-free assertions. Fails closed on any mismatch, symlink,
/// or missing pinned file.
pub fn verify_runtime_directory(
    runtime_root: &Path,
    manifest: &RuntimeManifest,
) -> RuntimeVerificationReport {
    let mut errors = Vec::new();
    let mut file_checks = Vec::new();
    let mut emulator_revision = None;
    let mut qt_free_verified = None;
    let mut verified_vm_exe_path = None;
    let mut verified_vm_exe_sha256 = None;

    if !runtime_root.is_dir() {
        errors.push(format!(
            "runtime directory does not exist: {}",
            runtime_root.display()
        ));
        return RuntimeVerificationReport {
            runtime_root: runtime_root.to_path_buf(),
            passed: false,
            emulator_revision,
            qt_free_verified,
            verified_vm_exe_path,
            verified_vm_exe_sha256,
            file_checks,
            errors,
        };
    }

    let meta_path = runtime_root.join("BUILD_METADATA.json");
    match fs::read_to_string(&meta_path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
    {
        Some(meta) => {
            let rev = meta
                .get("emulator_revision")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let qt_free = meta.get("qt_free_verified").and_then(|v| v.as_bool());
            if rev.as_deref() != Some(manifest.aether_runtime_emulator_revision.as_str()) {
                errors.push(format!(
                    "BUILD_METADATA.json emulator_revision={:?} does not match pinned '{}'",
                    rev, manifest.aether_runtime_emulator_revision
                ));
            }
            if qt_free != Some(true) {
                errors.push(format!(
                    "BUILD_METADATA.json qt_free_verified={:?} (expected true)",
                    qt_free
                ));
            }
            emulator_revision = rev;
            qt_free_verified = qt_free;
        }
        None => {
            errors.push(format!(
                "missing or unreadable BUILD_METADATA.json at {}",
                meta_path.display()
            ));
        }
    }

    for (rel, entry) in &manifest.approved_runtime_files {
        let full = runtime_root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        let expected = entry.sha256.to_ascii_lowercase();
        let meta = match fs::symlink_metadata(&full) {
            Ok(m) if !m.file_type().is_symlink() && m.is_file() => m,
            Ok(_) => {
                let msg = format!(
                    "pinned runtime path is a symlink or non-file: {}",
                    full.display()
                );
                errors.push(msg.clone());
                file_checks.push(RuntimeFileCheck {
                    relative_path: rel.clone(),
                    expected_sha256: expected,
                    actual_sha256: None,
                    ok: false,
                    detail: msg,
                });
                continue;
            }
            Err(_) => {
                let msg = format!("missing pinned runtime file: {}", full.display());
                errors.push(msg.clone());
                file_checks.push(RuntimeFileCheck {
                    relative_path: rel.clone(),
                    expected_sha256: expected,
                    actual_sha256: None,
                    ok: false,
                    detail: msg,
                });
                continue;
            }
        };
        let _ = meta;
        match sha256_file_hex(&full) {
            Ok(actual) => {
                if let Some(qreason) = manifest.quarantined_stale_binaries.get(&actual) {
                    let msg = format!("quarantined stale runtime file ({actual}): {qreason}");
                    errors.push(msg.clone());
                    file_checks.push(RuntimeFileCheck {
                        relative_path: rel.clone(),
                        expected_sha256: expected,
                        actual_sha256: Some(actual),
                        ok: false,
                        detail: msg,
                    });
                } else if actual != expected {
                    let msg =
                        format!("SHA-256 mismatch for {rel}: got {actual}, expected {expected}");
                    errors.push(msg.clone());
                    file_checks.push(RuntimeFileCheck {
                        relative_path: rel.clone(),
                        expected_sha256: expected,
                        actual_sha256: Some(actual),
                        ok: false,
                        detail: msg,
                    });
                } else {
                    if rel == "qemu/windows-x86_64/aether-vm-x86_64.exe" {
                        verified_vm_exe_path = fs::canonicalize(&full).ok().or(Some(full));
                        verified_vm_exe_sha256 = Some(actual.clone());
                    }
                    file_checks.push(RuntimeFileCheck {
                        relative_path: rel.clone(),
                        expected_sha256: expected,
                        actual_sha256: Some(actual),
                        ok: true,
                        detail: entry.description.clone(),
                    });
                }
            }
            Err(e) => {
                let msg = format!("failed hashing {}: {e}", full.display());
                errors.push(msg.clone());
                file_checks.push(RuntimeFileCheck {
                    relative_path: rel.clone(),
                    expected_sha256: expected,
                    actual_sha256: None,
                    ok: false,
                    detail: msg,
                });
            }
        }
    }

    if verified_vm_exe_sha256.is_none() {
        errors.push("verified aether-vm-x86_64.exe missing from verification results".into());
    }

    RuntimeVerificationReport {
        runtime_root: runtime_root.to_path_buf(),
        passed: errors.is_empty(),
        emulator_revision,
        qt_free_verified,
        verified_vm_exe_path,
        verified_vm_exe_sha256,
        file_checks,
        errors,
    }
}

/// Read-only recursive scan of a workspace root (e.g. `scratch/`) for AetherDroid / gfxstream
/// executables and DLLs, flagging every quarantined or mismatched stale binary without modifying files.
pub fn scan_workspaces_for_binaries(
    root: &Path,
    manifest: &RuntimeManifest,
) -> Vec<BinaryAuditRecord> {
    let target_names = [
        "aether-vm-x86_64.exe",
        "libgfxstream_backend.dll",
        "aether-qemu-img.exe",
        "aetherdroidd.exe",
        "aetherdroid.exe",
    ];
    let mut approved_by_hash: BTreeMap<String, String> = BTreeMap::new();
    for (rel, entry) in &manifest.approved_runtime_files {
        approved_by_hash.insert(entry.sha256.to_ascii_lowercase(), rel.clone());
    }

    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > 6 {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if matches!(
                    name.as_str(),
                    ".git" | "node_modules" | "deps" | "incremental" | ".fingerprint" | "tree"
                ) {
                    continue;
                }
                stack.push((path, depth + 1));
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let fname = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if !target_names.contains(&fname.as_str()) {
                continue;
            }
            let size_bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
            let Ok(sha256) = sha256_file_hex(&path) else {
                continue;
            };
            let (classification, reason) =
                if let Some(qreason) = manifest.quarantined_stale_binaries.get(&sha256) {
                    (BinaryClassification::QuarantinedStale, qreason.clone())
                } else if let Some(rel) = approved_by_hash.get(&sha256) {
                    (
                        BinaryClassification::ApprovedRuntime,
                        format!("Matches pinned runtime file `{rel}`"),
                    )
                } else if matches!(
                    fname.as_str(),
                    "aether-vm-x86_64.exe" | "libgfxstream_backend.dll" | "aether-qemu-img.exe"
                ) {
                    (
                        BinaryClassification::RuntimeHashMismatch,
                        "Runtime binary SHA-256 does not match pinned runtime-manifest.json"
                            .to_string(),
                    )
                } else {
                    (
                        BinaryClassification::UnpinnedLocalBuild,
                        "Non-quarantined local Rust build (daemon/GUI)".to_string(),
                    )
                };
            out.push(BinaryAuditRecord {
                path,
                size_bytes,
                sha256,
                classification,
                reason,
            });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn external_manifest_cannot_drop_pinned_files_or_weaken_loader_floor() {
        let tmp = TempDir::new().unwrap();
        let mut weakened = default_embedded_manifest().unwrap();
        weakened.approved_runtime_files.clear();
        let p = tmp.path().join("weak.json");
        fs::write(&p, serde_json::to_string(&weakened).unwrap()).unwrap();
        assert!(load_manifest_with_floor(Some(&p)).is_err());

        let mut low_loader = default_embedded_manifest().unwrap();
        low_loader.min_vulkan_loader_version = [1, 2, 0];
        let p2 = tmp.path().join("low_loader.json");
        fs::write(&p2, serde_json::to_string(&low_loader).unwrap()).unwrap();
        assert!(load_manifest_with_floor(Some(&p2)).is_err());

        // Swapping a mandatory pinned digest with an arbitrary non-quarantined digest MUST fail (P1-6).
        let mut swapped = default_embedded_manifest().unwrap();
        if let Some(entry) = swapped
            .approved_runtime_files
            .get_mut("qemu/windows-x86_64/aether-vm-x86_64.exe")
        {
            entry.sha256 = "f".repeat(64);
        }
        let p3 = tmp.path().join("swapped.json");
        fs::write(&p3, serde_json::to_string(&swapped).unwrap()).unwrap();
        assert!(load_manifest_with_floor(Some(&p3)).is_err());
    }
}
