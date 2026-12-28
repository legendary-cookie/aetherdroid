//! Pinned runtime manifest, full SHA-256 verification, and cross-workspace stale binary scanner.

use crate::{LabError, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

const EMBEDDED_MANIFEST_JSON: &str = include_str!("../runtime-manifest.json");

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

/// Load the built-in compile-time canonical manifest (`runtime/runtime-manifest.json`).
pub fn default_embedded_manifest() -> Result<RuntimeManifest> {
    let manifest: RuntimeManifest = serde_json::from_str(EMBEDDED_MANIFEST_JSON)?;
    Ok(manifest)
}

/// Load a manifest from disk and union its quarantined denylist & blocked hardware DLLs with the
/// compile-time baseline so an external file can never silently un-quarantine known stale binaries.
pub fn load_manifest_with_floor(path: Option<&Path>) -> Result<RuntimeManifest> {
    let floor = default_embedded_manifest()?;
    let Some(p) = path else {
        return Ok(floor);
    };
    if !p.is_file() {
        return Ok(floor);
    }
    let raw = fs::read_to_string(p)?;
    let mut loaded: RuntimeManifest = serde_json::from_str(&raw).map_err(|e| {
        LabError::BinaryVerification(format!(
            "corrupted runtime manifest at {}: {e}",
            p.display()
        ))
    })?;
    for (hash, reason) in floor.quarantined_stale_binaries {
        loaded
            .quarantined_stale_binaries
            .entry(hash.to_ascii_lowercase())
            .or_insert(reason);
    }
    for dll in floor.blocked_hw_vulkan_dlls_in_software_mode {
        if !loaded
            .blocked_hw_vulkan_dlls_in_software_mode
            .iter()
            .any(|d| d.eq_ignore_ascii_case(&dll))
        {
            loaded.blocked_hw_vulkan_dlls_in_software_mode.push(dll);
        }
    }
    Ok(loaded)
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

/// Fail-closed check ensuring an executable (e.g. `aetherdroidd.exe` or `AetherDroid.exe`)
/// does not match any quarantined pre-mitigation or superseded binary digest.
pub fn verify_binary_not_quarantined(
    exe_path: &Path,
    manifest: &RuntimeManifest,
) -> Result<String> {
    if !exe_path.is_file() {
        return Err(LabError::BinaryVerification(format!(
            "executable does not exist: {}",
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

/// Verify an entire `runtime/aether-runtime` installation against pinned SHA-256 digests and
/// `BUILD_METADATA.json` revision / Qt-free assertions. Fails closed on any mismatch or missing file.
pub fn verify_runtime_directory(
    runtime_root: &Path,
    manifest: &RuntimeManifest,
) -> RuntimeVerificationReport {
    let mut errors = Vec::new();
    let mut file_checks = Vec::new();
    let mut emulator_revision = None;
    let mut qt_free_verified = None;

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
        if !full.is_file() {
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

    RuntimeVerificationReport {
        runtime_root: runtime_root.to_path_buf(),
        passed: errors.is_empty(),
        emulator_revision,
        qt_free_verified,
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
