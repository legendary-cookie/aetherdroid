//! AetherDroid-Setup — Pure-Rust Windows Installer, Verifier, Repair & Uninstaller (v0.6.0).
//! User-level installation (`%LOCALAPPDATA%\Programs\AetherDroid`) with SHA-256 manifest verification,
//! Start Menu & Desktop shortcuts, HKCU Add/Remove Programs registration, and Portable mode.

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

const APP_NAME: &str = "AetherDroid";
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const PAYLOAD_FILES: &[&str] = &[
    "AetherDroid.exe",
    "aetherdroidd.exe",
    "aetherdroid-cli.exe",
    "aether-lab.exe",
    "AetherLink.apk",
    "AetherHome.apk",
];

#[derive(Parser)]
#[command(
    name = "AetherDroid-Setup",
    version = APP_VERSION,
    about = "Native Windows installer, verifier, and uninstaller for AetherDroid"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Install AetherDroid (default user-level install or --portable)
    Install {
        #[arg(long)]
        dir: Option<PathBuf>,
        #[arg(long)]
        payload: Option<PathBuf>,
        #[arg(long)]
        portable: bool,
        #[arg(long)]
        checksums: Option<PathBuf>,
        #[arg(long)]
        allow_partial: bool,
        /// Explicit local development opt-in allowing installation without a SHA256SUMS.txt manifest (P1-11).
        #[arg(long)]
        allow_unverified_dev: bool,
        #[arg(long)]
        no_shortcuts: bool,
        #[arg(long)]
        no_registry: bool,
    },
    /// Repair an existing installation from an independent verified payload source
    Repair {
        #[arg(long)]
        dir: Option<PathBuf>,
        #[arg(long)]
        payload: PathBuf,
        #[arg(long)]
        checksums: Option<PathBuf>,
        /// Explicit local development opt-in allowing repair without a SHA256SUMS.txt manifest (P1-11).
        #[arg(long)]
        allow_unverified_dev: bool,
    },
    /// Verify SHA-256 checksums of all installed components against install_manifest.json
    Verify {
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Roll back to the previous verified installation snapshot saved before upgrade/repair
    Rollback {
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Check host hardware/virtualization readiness, storage location, and existing instance migration
    Preflight {
        #[arg(long)]
        dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Cleanly uninstall binaries, shortcuts, and Add/Remove Programs registration
    Uninstall {
        #[arg(long)]
        dir: Option<PathBuf>,
        #[arg(long)]
        no_registry: bool,
        #[arg(long)]
        purge_data: bool,
        /// Internal: when relaunched from %TEMP% during self-uninstall, wait for parent PID exit.
        #[arg(long, hide = true)]
        wait_parent_pid: Option<u32>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstallManifest {
    pub app: String,
    pub version: String,
    pub install_dir: String,
    pub portable: bool,
    pub files: BTreeMap<String, String>,
}

pub fn default_install_dir() -> PathBuf {
    std::env::var("LOCALAPPDATA")
        .map(|p| PathBuf::from(p).join("Programs").join(APP_NAME))
        .unwrap_or_else(|_| PathBuf::from(".").join(APP_NAME))
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut f = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn parse_checksum_manifest(path: &Path) -> Result<BTreeMap<String, String>> {
    let raw =
        fs::read_to_string(path).with_context(|| format!("read checksums {}", path.display()))?;
    let mut map = BTreeMap::new();
    let mut seen_lower = std::collections::HashSet::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() != 2 {
            bail!(
                "Malformed checksum manifest line {} in {}: expected `<sha256> <relative_path>`",
                idx + 1,
                path.display()
            );
        }
        let hash = parts[0];
        let name = parts[1].trim_start_matches('*').replace('\\', "/");
        if hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
            bail!(
                "Invalid SHA-256 digest on line {} of {}",
                idx + 1,
                path.display()
            );
        }
        if !is_safe_relative_path(&name) {
            bail!(
                "Unsafe relative path `{name}` on line {} of {}",
                idx + 1,
                path.display()
            );
        }
        if !seen_lower.insert(name.to_ascii_lowercase()) {
            bail!(
                "Duplicate or case-colliding checksum manifest entry `{name}` on line {} of {}",
                idx + 1,
                path.display()
            );
        }
        map.insert(name, hash.to_ascii_lowercase());
    }
    Ok(map)
}

fn collect_dir_files_strict(
    root: &Path,
    cur: &Path,
    skip_exact: Option<&Path>,
    out: &mut BTreeMap<String, PathBuf>,
) -> Result<()> {
    for entry in fs::read_dir(cur)? {
        let entry = entry?;
        let p = entry.path();
        if let Some(skip) = skip_exact {
            if fs::canonicalize(&p).ok() == fs::canonicalize(skip).ok() {
                continue;
            }
        }
        let meta = fs::symlink_metadata(&p)?;
        if meta.file_type().is_symlink() {
            bail!("Symlink rejected in payload directory: {}", p.display());
        }
        if meta.is_dir() {
            collect_dir_files_strict(root, &p, skip_exact, out)?;
        } else if meta.is_file() {
            let rel = p
                .strip_prefix(root)
                .with_context(|| format!("strip prefix {}", p.display()))?
                .to_string_lossy()
                .replace('\\', "/");
            if !is_safe_relative_path(&rel) {
                bail!("Unsafe payload relative path rejected: {rel}");
            }
            out.insert(rel, p);
        }
    }
    Ok(())
}

fn is_safe_relative_path(rel: &str) -> bool {
    let p = Path::new(rel);
    if p.is_absolute() {
        return false;
    }
    for comp in p.components() {
        match comp {
            std::path::Component::ParentDir
            | std::path::Component::RootDir
            | std::path::Component::Prefix(_) => return false,
            _ => {}
        }
    }
    !rel.is_empty()
}

pub fn install_from_payload(
    payload: &Path,
    dest_dir: &Path,
    portable: bool,
) -> Result<InstallManifest> {
    install_from_payload_with_policy(payload, dest_dir, portable, None, true, false)
}

pub fn install_from_payload_checked(
    payload: &Path,
    dest_dir: &Path,
    portable: bool,
    checksums_path: Option<&Path>,
    allow_partial: bool,
) -> Result<InstallManifest> {
    install_from_payload_with_policy(
        payload,
        dest_dir,
        portable,
        checksums_path,
        allow_partial,
        false,
    )
}

/// Verified transactional installer (P1-11 / P1-12):
/// 1. Requires a trusted checksum manifest when `require_checksums == true` (default for CLI install/repair).
/// 2. Stages and verifies the ENTIRE payload (ZIP or directory) in an isolated sibling staging directory
///    with complete 1:1 manifest membership enforcement BEFORE touching any file in `dest_dir`.
/// 3. Enforces destination containment (`ensure_confined_non_symlink`), snapshots any prior verified install
///    into `.rollback/`, commits verified files, and automatically rolls back if mid-commit copy fails.
pub fn install_from_payload_with_policy(
    payload: &Path,
    dest_dir: &Path,
    portable: bool,
    checksums_path: Option<&Path>,
    allow_partial: bool,
    require_checksums: bool,
) -> Result<InstallManifest> {
    install_from_payload_transaction(
        payload,
        dest_dir,
        portable,
        checksums_path,
        allow_partial,
        require_checksums,
        None,
        false,
    )
}

/// Verified transactional installer (P1-11 / P1-12):
/// 1. When `require_checksums == true`, requires an EXPLICIT external `--checksums SHA256SUMS.txt`
///    (never accepting a self-supplied manifest from inside an untrusted payload directory).
/// 2. Stages and verifies 100% of the payload (ZIP or complete recursive directory walk) PLUS any
///    bundled setup executable in an isolated sibling staging directory BEFORE touching `dest_dir`.
/// 3. Enforces destination confinement (`ensure_confined_non_symlink`), snapshots any prior verified
///    install into `.rollback/` (refusing unverified overwrite on non-repair installs), commits, and
///    automatically rolls back (including removing newly added files) on any commit failure.
#[allow(clippy::too_many_arguments)]
pub fn install_from_payload_transaction(
    payload: &Path,
    dest_dir: &Path,
    portable: bool,
    checksums_path: Option<&Path>,
    allow_partial: bool,
    require_checksums: bool,
    include_setup_exe: Option<&Path>,
    is_repair: bool,
) -> Result<InstallManifest> {
    // Reject self-repair / self-install where payload and destination are the same directory (P1-06)
    if payload.exists() && dest_dir.exists() {
        if let (Ok(cp), Ok(cd)) = (fs::canonicalize(payload), fs::canonicalize(dest_dir)) {
            if cp == cd {
                bail!("Payload source cannot be the same directory as the installation target");
            }
        }
    }

    // P1-11: Strict external checksum manifest enforcement when `require_checksums == true`!
    // Never auto-trust a `SHA256SUMS.txt` embedded inside an untrusted payload directory.
    let (resolved_sums_path, used_auto_sums) = if require_checksums {
        let Some(ext_sums) = checksums_path else {
            bail!(
                "FAIL-CLOSED: explicit external checksum manifest (--checksums SHA256SUMS.txt) is required for verified install/repair (pass --allow-unverified-dev only for local development)"
            );
        };
        if payload.is_dir() {
            let canon_payload = fs::canonicalize(payload)
                .with_context(|| format!("canonicalize payload {}", payload.display()))?;
            let canon_sums = fs::canonicalize(ext_sums)
                .with_context(|| format!("canonicalize checksums {}", ext_sums.display()))?;
            if canon_sums.starts_with(&canon_payload) {
                bail!(
                    "FAIL-CLOSED: checksum manifest {} cannot reside inside the untrusted payload directory {} (provide an external trusted --checksums path)",
                    ext_sums.display(),
                    payload.display()
                );
            }
        }
        (Some(ext_sums.to_path_buf()), false)
    } else if let Some(p) = checksums_path {
        (Some(p.to_path_buf()), false)
    } else {
        let auto = payload
            .is_dir()
            .then(|| payload.join("SHA256SUMS.txt"))
            .filter(|p| p.is_file());
        (auto, true)
    };

    let expected_sums = match resolved_sums_path.as_deref() {
        Some(p) => {
            let parsed = parse_checksum_manifest(p)?;
            if parsed.is_empty() {
                bail!(
                    "Checksum manifest {} contains zero valid SHA-256 entries",
                    p.display()
                );
            }
            Some(parsed)
        }
        None => None,
    };

    // Create isolated sibling staging directory BEFORE touching `dest_dir` (P1-12).
    let stage_parent = dest_dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    fs::create_dir_all(&stage_parent)?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let staging_dir = stage_parent.join(format!(
        ".aetherdroid-install-staging-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir_all(&staging_dir)?;

    let stage_res: Result<BTreeMap<String, String>> = (|| {
        let mut files = BTreeMap::new();
        if payload.is_file()
            && payload
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
        {
            const MAX_ZIP_ENTRY_BYTES: u64 = 256 * 1024 * 1024;
            const MAX_ZIP_TOTAL_BYTES: u64 = 1024 * 1024 * 1024;
            let f = File::open(payload)?;
            let mut archive = zip::ZipArchive::new(f)?;
            let mut seen_lower = std::collections::HashSet::new();
            // Pre-validate every entry BEFORE extracting into staging (DEF-SEC-006 / P1-11)
            for i in 0..archive.len() {
                let entry = archive.by_index(i)?;
                let Some(rel) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
                    bail!("Unsafe archive entry path rejected: {:?}", entry.name());
                };
                let key = rel.to_string_lossy().replace('\\', "/");
                if !is_safe_relative_path(&key) {
                    bail!("Unsafe archive entry rejected: {key}");
                }
                if entry.is_symlink() {
                    bail!("Symlink archive entry rejected: {key}");
                }
                if !entry.is_dir() {
                    if !seen_lower.insert(key.to_ascii_lowercase()) {
                        bail!("Duplicate or case-colliding archive entry rejected: `{key}`");
                    }
                    if let Some(ref sums) = expected_sums {
                        if !sums.contains_key(&key) {
                            bail!(
                                "Unlisted archive entry `{key}` rejected: not present in verified checksum manifest (DEF-SEC-006)"
                            );
                        }
                    }
                }
            }

            let mut total_written = 0u64;
            for i in 0..archive.len() {
                let entry = archive.by_index(i)?;
                let Some(rel) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
                    continue;
                };
                let key = rel.to_string_lossy().replace('\\', "/");
                let out = staging_dir.join(&rel);
                if entry.is_dir() {
                    fs::create_dir_all(&out)?;
                } else {
                    if let Some(parent) = out.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    let mut of = fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&out)?;
                    let limit = MAX_ZIP_ENTRY_BYTES
                        .min(MAX_ZIP_TOTAL_BYTES.saturating_sub(total_written))
                        .saturating_add(1);
                    let mut limited = entry.take(limit);
                    let copied = std::io::copy(&mut limited, &mut of)?;
                    of.flush()?;
                    drop(of);
                    if copied > MAX_ZIP_ENTRY_BYTES
                        || total_written.saturating_add(copied) > MAX_ZIP_TOTAL_BYTES
                    {
                        bail!(
                            "Archive decompression limit exceeded while extracting {key} (zip-bomb protection)"
                        );
                    }
                    total_written = total_written.saturating_add(copied);
                    let actual = sha256_file(&out)?;
                    if let Some(ref sums) = expected_sums {
                        let Some(exp) = sums.get(&key) else {
                            bail!("Unlisted archive entry `{key}` rejected");
                        };
                        if *exp != actual {
                            bail!(
                                "Payload checksum mismatch for {key}: expected {exp}, got {actual}"
                            );
                        }
                    }
                    files.insert(key, actual);
                }
            }
            if let Some(ref sums) = expected_sums {
                for expected_key in sums.keys() {
                    if !files.contains_key(expected_key) {
                        bail!(
                            "Incomplete payload: manifest entry `{expected_key}` missing from archive"
                        );
                    }
                }
            }
        } else if payload.is_dir() {
            if let Some(ref sums) = expected_sums {
                // P1-11: Complete 1:1 recursive directory membership check — rejects ANY unlisted file
                // anywhere inside `payload`, not merely `PAYLOAD_FILES`!
                let skip_manifest = if used_auto_sums {
                    resolved_sums_path.as_deref()
                } else {
                    None
                };
                let mut dir_files = BTreeMap::new();
                collect_dir_files_strict(payload, payload, skip_manifest, &mut dir_files)?;
                for rel in dir_files.keys() {
                    if !sums.contains_key(rel) {
                        bail!(
                            "Unlisted payload file `{rel}` rejected: not present in verified checksum manifest (P1-11)"
                        );
                    }
                }
                for (rel, expected_sha) in sums {
                    let Some(src) = dir_files.get(rel) else {
                        bail!("Incomplete payload: manifest entry `{rel}` missing from payload directory");
                    };
                    let dst = staging_dir.join(rel);
                    if let Some(parent) = dst.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::copy(src, &dst)
                        .with_context(|| format!("stage {} -> {}", src.display(), dst.display()))?;
                    let actual = sha256_file(&dst)?;
                    if actual != *expected_sha {
                        bail!("Payload checksum mismatch for {rel}: expected {expected_sha}, got {actual}");
                    }
                    files.insert(rel.clone(), actual);
                }
            } else {
                for &fname in PAYLOAD_FILES {
                    let src = payload.join(fname);
                    if src.is_file() {
                        let meta = fs::symlink_metadata(&src)?;
                        if meta.file_type().is_symlink() {
                            bail!("Symlink payload file rejected: {fname}");
                        }
                        let dst = staging_dir.join(fname);
                        fs::copy(&src, &dst).with_context(|| {
                            format!("stage {} -> {}", src.display(), dst.display())
                        })?;
                        let actual = sha256_file(&dst)?;
                        files.insert(fname.to_string(), actual);
                    }
                }
            }
            if files.is_empty() {
                bail!(
                    "No AetherDroid binaries found in payload directory {}",
                    payload.display()
                );
            }
        } else {
            bail!("Payload path does not exist: {}", payload.display());
        }

        if !allow_partial
            && (!files.contains_key("AetherDroid.exe") || !files.contains_key("aetherdroidd.exe"))
        {
            bail!("Incomplete payload: both AetherDroid.exe and aetherdroidd.exe are required");
        }

        // P1-12: Stage `AetherDroid-Setup.exe` INSIDE the same transactional staging/commit boundary!
        if let Some(setup_src) = include_setup_exe {
            if setup_src.is_file() && !files.contains_key("AetherDroid-Setup.exe") {
                let staged_setup = staging_dir.join("AetherDroid-Setup.exe");
                fs::copy(setup_src, &staged_setup).with_context(|| {
                    format!(
                        "stage setup binary {} -> {}",
                        setup_src.display(),
                        staged_setup.display()
                    )
                })?;
                let sha = sha256_file(&staged_setup)?;
                files.insert("AetherDroid-Setup.exe".to_string(), sha);
            }
        }
        Ok(files)
    })();

    let files = match stage_res {
        Ok(f) => f,
        Err(e) => {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(e);
        }
    };

    // Now prepare destination with strict non-symlink containment checks (P1-12).
    if let Ok(meta) = fs::symlink_metadata(dest_dir) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            let _ = fs::remove_dir_all(&staging_dir);
            bail!(
                "Installation target {} must be a real non-symlink directory",
                dest_dir.display()
            );
        }
    }
    if let Err(e) = fs::create_dir_all(dest_dir) {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(e).with_context(|| format!("create {}", dest_dir.display()));
    }
    let canon_dest = match fs::canonicalize(dest_dir) {
        Ok(c) => c,
        Err(e) => {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(e).with_context(|| format!("canonicalize {}", dest_dir.display()));
        }
    };
    for rel in files.keys() {
        let target = dest_dir.join(rel);
        if let Err(e) = ensure_confined_non_symlink(&canon_dest, &target, rel) {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(e);
        }
    }

    // Snapshot any existing verified installation into `.rollback/` BEFORE mutating live files (P1-12).
    let manifest_path = dest_dir.join("install_manifest.json");
    let had_existing_manifest = match fs::symlink_metadata(&manifest_path) {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(e).with_context(|| format!("inspect {}", manifest_path.display()));
        }
    };
    // P1-12: Refuse to overwrite pre-existing unmanaged target binaries OR `.portable` marker when
    // no manifest exists (unless explicit `repair` was requested), because no rollback snapshot protects them.
    let marker_path = dest_dir.join(".portable");
    if !had_existing_manifest && !is_repair {
        for rel in files.keys() {
            let dst = dest_dir.join(rel);
            match fs::symlink_metadata(&dst) {
                Ok(_) => {
                    let _ = fs::remove_dir_all(&staging_dir);
                    bail!(
                        "Destination {} already contains unmanaged file `{rel}` without install_manifest.json; refusing unbacked overwrite (run `AetherDroid-Setup repair` explicitly or install into a clean directory, P1-12)",
                        dest_dir.display()
                    );
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    let _ = fs::remove_dir_all(&staging_dir);
                    return Err(e)
                        .with_context(|| format!("inspect existing target {}", dst.display()));
                }
            }
        }
        if portable {
            match fs::symlink_metadata(&marker_path) {
                Ok(_) => {
                    let _ = fs::remove_dir_all(&staging_dir);
                    bail!(
                        "Destination {} already contains unmanaged `.portable` marker without install_manifest.json; refusing unbacked overwrite (P1-12)",
                        dest_dir.display()
                    );
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    let _ = fs::remove_dir_all(&staging_dir);
                    return Err(e).with_context(|| format!("inspect {}", marker_path.display()));
                }
            }
        }
    }

    let prior_manifest_files: std::collections::BTreeSet<String> =
        fs::read_to_string(&manifest_path)
            .ok()
            .and_then(|r| serde_json::from_str::<InstallManifest>(&r).ok())
            .map(|m| m.files.into_keys().collect())
            .unwrap_or_default();

    let snapshot_taken = match snapshot_for_rollback(dest_dir) {
        Ok(b) => b,
        Err(e) => {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(e);
        }
    };
    let has_valid_rollback_dir = dest_dir
        .join(".rollback")
        .join("install_manifest.json")
        .is_file();
    if had_existing_manifest && !snapshot_taken && !is_repair {
        let _ = fs::remove_dir_all(&staging_dir);
        bail!(
            "Existing installation at {} failed integrity verification so a fresh rollback snapshot could not be taken; run `AetherDroid-Setup repair` or `rollback` explicitly (P1-12)",
            dest_dir.display()
        );
    }

    let prior_portable_bytes: Option<Vec<u8>> = match fs::symlink_metadata(&marker_path) {
        Ok(_) => {
            if let Err(e) = ensure_confined_non_symlink(&canon_dest, &marker_path, ".portable") {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(e);
            }
            match fs::read(&marker_path) {
                Ok(b) => Some(b),
                Err(e) => {
                    let _ = fs::remove_dir_all(&staging_dir);
                    return Err(e).with_context(|| format!("read {}", marker_path.display()));
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(e).with_context(|| format!("inspect {}", marker_path.display()));
        }
    };
    let mut touched_portable_marker = false;
    let mut written_new_files: Vec<String> = Vec::new();
    let commit_res: Result<InstallManifest> = (|| {
        for (rel, expected_sha) in &files {
            let staged_src = staging_dir.join(rel);
            let dst = dest_dir.join(rel);
            if let Some(parent) = dst.parent() {
                ensure_confined_non_symlink(&canon_dest, parent, rel)?;
                fs::create_dir_all(parent)?;
            }
            ensure_confined_non_symlink(&canon_dest, &dst, rel)?;
            let was_new = !dst.exists() && !prior_manifest_files.contains(rel);
            let same_file_running = include_setup_exe.is_some_and(|cur| {
                rel == "AetherDroid-Setup.exe"
                    && fs::canonicalize(cur).ok() == fs::canonicalize(&dst).ok()
            });
            // P1-12: Record newly introduced file BEFORE `fs::copy` so partial files from mid-copy
            // failures are ALWAYS tracked and cleaned up on rollback!
            if was_new {
                written_new_files.push(rel.clone());
            }
            if !same_file_running {
                fs::copy(&staged_src, &dst).with_context(|| {
                    format!("commit {} -> {}", staged_src.display(), dst.display())
                })?;
            }
            let committed_sha = sha256_file(&dst)?;
            if committed_sha != *expected_sha {
                bail!("Committed file checksum mismatch for {rel}");
            }
        }
        if portable {
            ensure_confined_non_symlink(&canon_dest, &marker_path, ".portable")?;
            touched_portable_marker = true;
            let mut marker = File::create(&marker_path)?;
            writeln!(marker, "AetherDroid Portable {APP_VERSION}")?;
        }
        let manifest = InstallManifest {
            app: APP_NAME.into(),
            version: APP_VERSION.into(),
            install_dir: dest_dir.to_string_lossy().into_owned(),
            portable,
            files,
        };
        ensure_confined_non_symlink(&canon_dest, &manifest_path, "install_manifest.json")?;
        fs::write(&manifest_path, serde_json::to_string_pretty(&manifest)?)?;
        Ok(manifest)
    })();

    let _ = fs::remove_dir_all(&staging_dir);
    match commit_res {
        Ok(m) => Ok(m),
        Err(commit_err) => {
            let mut cleanup_errors: Vec<String> = Vec::new();
            for rel in &written_new_files {
                let p = dest_dir.join(rel);
                match fs::symlink_metadata(&p) {
                    Ok(meta) if !meta.file_type().is_symlink() && meta.is_file() => {
                        if let Err(e) = ensure_confined_non_symlink(&canon_dest, &p, rel)
                            .and_then(|()| fs::remove_file(&p).map_err(Into::into))
                        {
                            cleanup_errors.push(format!("{rel}: {e}"));
                        }
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => cleanup_errors.push(format!("{rel}: {e}")),
                }
            }
            if touched_portable_marker {
                match prior_portable_bytes {
                    Some(ref orig) => {
                        if let Err(e) =
                            ensure_confined_non_symlink(&canon_dest, &marker_path, ".portable")
                                .and_then(|()| fs::write(&marker_path, orig).map_err(Into::into))
                        {
                            cleanup_errors.push(format!(".portable restore: {e}"));
                        }
                    }
                    None => match fs::symlink_metadata(&marker_path) {
                        Ok(_) => {
                            if let Err(e) =
                                ensure_confined_non_symlink(&canon_dest, &marker_path, ".portable")
                                    .and_then(|()| {
                                        fs::remove_file(&marker_path).map_err(Into::into)
                                    })
                            {
                                cleanup_errors.push(format!(".portable: {e}"));
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => cleanup_errors.push(format!(".portable: {e}")),
                    },
                }
            }
            if snapshot_taken || has_valid_rollback_dir {
                if let Err(rb_err) = rollback_installation(dest_dir) {
                    bail!(
                        "Installation commit failed ({commit_err}); cleanup_errors={cleanup_errors:?}; AND automatic rollback failed ({rb_err})"
                    );
                }
                if !cleanup_errors.is_empty() {
                    bail!(
                        "Installation commit failed ({commit_err}); rolled back previous snapshot, but partial-file cleanup errors occurred: {}",
                        cleanup_errors.join(", ")
                    );
                }
                bail!(
                    "Installation commit failed ({commit_err}); automatically rolled back to previous verified snapshot"
                );
            }
            if !cleanup_errors.is_empty() {
                bail!(
                    "Installation commit failed ({commit_err}) AND partial-file cleanup failed: {}",
                    cleanup_errors.join(", ")
                );
            }
            Err(commit_err)
        }
    }
}

fn ensure_confined_non_symlink(root_canon: &Path, candidate: &Path, label: &str) -> Result<()> {
    let mut reached_root = false;
    match fs::symlink_metadata(candidate) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!("Symlink rejected for {label}: {}", candidate.display());
            }
            let canon = fs::canonicalize(candidate)
                .with_context(|| format!("canonicalize {label} {}", candidate.display()))?;
            if !canon.starts_with(root_canon) {
                bail!(
                    "Path escapes containment root for {label}: {}",
                    candidate.display()
                );
            }
            if canon == root_canon {
                reached_root = true;
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(e).with_context(|| format!("stat {label} {}", candidate.display()));
        }
    }

    if !reached_root {
        let mut cur = candidate.parent();
        while let Some(anc) = cur {
            match fs::symlink_metadata(anc) {
                Ok(ameta) => {
                    if ameta.file_type().is_symlink() {
                        bail!("Symlink ancestor rejected for {label}: {}", anc.display());
                    }
                    let acanon = fs::canonicalize(anc).with_context(|| {
                        format!("canonicalize ancestor of {label} {}", anc.display())
                    })?;
                    if !acanon.starts_with(root_canon) {
                        bail!(
                            "Ancestor escapes containment root for {label}: {}",
                            anc.display()
                        );
                    }
                    if acanon == root_canon {
                        reached_root = true;
                        break;
                    }
                    cur = anc.parent();
                }
                Err(ae) if ae.kind() == std::io::ErrorKind::NotFound => {
                    cur = anc.parent();
                }
                Err(ae) => {
                    return Err(ae)
                        .with_context(|| format!("stat ancestor of {label} {}", anc.display()));
                }
            }
        }
    }
    if !reached_root {
        bail!(
            "Path is outside containment root for {label}: {}",
            candidate.display()
        );
    }
    Ok(())
}

pub fn snapshot_for_rollback(install_dir: &Path) -> Result<bool> {
    let manifest_path = install_dir.join("install_manifest.json");
    if fs::symlink_metadata(&manifest_path).is_err() {
        return Ok(false);
    }
    let canon_root = fs::canonicalize(install_dir)
        .with_context(|| format!("canonicalize {}", install_dir.display()))?;
    ensure_confined_non_symlink(&canon_root, &manifest_path, "install_manifest.json")?;
    if !manifest_path.is_file() {
        return Ok(false);
    }
    let raw = fs::read_to_string(&manifest_path)?;
    let manifest: InstallManifest = serde_json::from_str(&raw)?;
    if manifest.files.is_empty() {
        return Ok(false);
    }

    let rb_dir = install_dir.join(".rollback");
    let rb_tmp = install_dir.join(".rollback.tmp");
    let rb_prev = install_dir.join(".rollback.prev");
    ensure_confined_non_symlink(&canon_root, &rb_dir, ".rollback")?;
    ensure_confined_non_symlink(&canon_root, &rb_tmp, ".rollback.tmp")?;
    ensure_confined_non_symlink(&canon_root, &rb_prev, ".rollback.prev")?;
    if fs::symlink_metadata(&rb_tmp).is_ok() {
        fs::remove_dir_all(&rb_tmp)?;
    }
    fs::create_dir_all(&rb_tmp)?;
    let canon_tmp = fs::canonicalize(&rb_tmp)?;

    for (rel, expected_sha) in &manifest.files {
        if !is_safe_relative_path(rel) {
            let _ = fs::remove_dir_all(&rb_tmp);
            bail!("Unsafe manifest path blocked during snapshot: {rel}");
        }
        let src = install_dir.join(rel);
        ensure_confined_non_symlink(&canon_root, &src, rel)?;
        if !src.is_file() {
            let _ = fs::remove_dir_all(&rb_tmp);
            return Ok(false);
        }
        let dst = rb_tmp.join(rel);
        if let Some(parent) = dst.parent() {
            ensure_confined_non_symlink(&canon_tmp, parent, rel)?;
            fs::create_dir_all(parent)?;
        }
        ensure_confined_non_symlink(&canon_tmp, &dst, rel)?;
        fs::copy(&src, &dst)?;
        let staged_sha = sha256_file(&dst)?;
        if staged_sha != *expected_sha {
            let _ = fs::remove_dir_all(&rb_tmp);
            return Ok(false);
        }
    }
    let tmp_manifest = rb_tmp.join("install_manifest.json");
    ensure_confined_non_symlink(&canon_tmp, &tmp_manifest, "staged install_manifest.json")?;
    fs::write(&tmp_manifest, &raw)?;

    if fs::symlink_metadata(&rb_prev).is_ok() {
        fs::remove_dir_all(&rb_prev)?;
    }
    let moved_prev = if fs::symlink_metadata(&rb_dir).is_ok() {
        fs::rename(&rb_dir, &rb_prev)?;
        true
    } else {
        false
    };
    if let Err(e) = fs::rename(&rb_tmp, &rb_dir) {
        let _ = fs::remove_dir_all(&rb_tmp);
        if moved_prev {
            if let Err(restore_err) = fs::rename(&rb_prev, &rb_dir) {
                bail!(
                    "atomic swap of .rollback.tmp into .rollback failed: {e}; \
                     additionally failed to restore previous snapshot from .rollback.prev: {restore_err}"
                );
            }
        }
        return Err(e).context("atomic swap of .rollback.tmp into .rollback failed");
    }
    if moved_prev {
        let _ = fs::remove_dir_all(&rb_prev);
    }
    Ok(true)
}

fn prune_empty_ancestor_dirs(canon_root: &Path, removed_file: &Path) {
    let mut cur = removed_file.parent();
    while let Some(dir) = cur {
        let Ok(canon_dir) = fs::canonicalize(dir) else {
            break;
        };
        if canon_dir == canon_root || !canon_dir.starts_with(canon_root) {
            break;
        }
        if ensure_confined_non_symlink(canon_root, dir, "empty parent directory").is_err() {
            break;
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        cur = dir.parent();
    }
}

pub fn rollback_installation(install_dir: &Path) -> Result<usize> {
    let canon_root = fs::canonicalize(install_dir)
        .with_context(|| format!("canonicalize {}", install_dir.display()))?;
    let rb_dir = install_dir.join(".rollback");
    ensure_confined_non_symlink(&canon_root, &rb_dir, ".rollback")?;
    let canon_rb = fs::canonicalize(&rb_dir)
        .with_context(|| format!("No rollback snapshot found in {}", rb_dir.display()))?;
    let rb_manifest = rb_dir.join("install_manifest.json");
    ensure_confined_non_symlink(&canon_rb, &rb_manifest, "rollback manifest")?;
    if !rb_manifest.is_file() {
        bail!("No rollback snapshot found in {}", rb_dir.display());
    }
    let raw = fs::read_to_string(&rb_manifest)?;
    let manifest: InstallManifest = serde_json::from_str(&raw)?;

    let dst_manifest = install_dir.join("install_manifest.json");
    ensure_confined_non_symlink(&canon_root, &dst_manifest, "install_manifest.json")?;
    // P1-12: Identify files introduced after the rollback snapshot so rollback removes them cleanly!
    let extra_introduced: Vec<String> = fs::read_to_string(&dst_manifest)
        .ok()
        .and_then(|r| serde_json::from_str::<InstallManifest>(&r).ok())
        .map(|cur| {
            cur.files
                .into_keys()
                .filter(|k| !manifest.files.contains_key(k))
                .collect()
        })
        .unwrap_or_default();
    let mut verified_pairs: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(manifest.files.len());
    for (rel, expected) in &manifest.files {
        if !is_safe_relative_path(rel) {
            bail!("Unsafe rollback manifest path rejected: {rel}");
        }
        let src = rb_dir.join(rel);
        ensure_confined_non_symlink(&canon_rb, &src, rel)?;
        if !src.is_file() {
            bail!("Rollback file missing: {}", src.display());
        }
        let actual = sha256_file(&src)?;
        if actual != *expected {
            bail!("Rollback checksum mismatch for {rel}");
        }
        let dst = install_dir.join(rel);
        ensure_confined_non_symlink(&canon_root, &dst, rel)?;
        verified_pairs.push((src, dst));
    }

    let mut restored = 0usize;
    for (src, dst) in verified_pairs {
        if let Some(parent) = dst.parent() {
            ensure_confined_non_symlink(&canon_root, parent, "rollback parent")?;
            fs::create_dir_all(parent)?;
        }
        ensure_confined_non_symlink(&canon_root, &dst, "rollback target")?;
        fs::copy(&src, &dst)?;
        restored += 1;
    }
    for rel in &extra_introduced {
        if is_safe_relative_path(rel) {
            let extra = install_dir.join(rel);
            if ensure_confined_non_symlink(&canon_root, &extra, rel).is_ok() && extra.is_file() {
                fs::remove_file(&extra).with_context(|| {
                    format!("remove newly introduced file during rollback: {rel}")
                })?;
                prune_empty_ancestor_dirs(&canon_root, &extra);
            }
        }
    }
    let marker_path = install_dir.join(".portable");
    if manifest.portable {
        ensure_confined_non_symlink(&canon_root, &marker_path, ".portable")?;
        if !marker_path.is_file() {
            let mut marker = File::create(&marker_path)?;
            writeln!(marker, "AetherDroid Portable {}", manifest.version)?;
        }
    } else if fs::symlink_metadata(&marker_path).is_ok() {
        ensure_confined_non_symlink(&canon_root, &marker_path, ".portable")?;
        fs::remove_file(&marker_path)?;
    }
    ensure_confined_non_symlink(&canon_root, &dst_manifest, "install_manifest.json")?;
    fs::write(&dst_manifest, raw)?;
    Ok(restored)
}

#[derive(Debug, Clone, Serialize)]
pub struct PreflightReport {
    pub install_dir: String,
    pub data_dir: String,
    pub os_arch: String,
    pub existing_instances_detected: usize,
    pub ffmpeg_detected: bool,
    pub adb_detected: bool,
    pub whpx_dll_present: bool,
    pub vc_runtime_present: bool,
    pub crosvm_exe_present: bool,
    pub gfxstream_dll_present: bool,
    pub aetheros_image_sha256_verified: bool,
    pub runtime_licensing_note: String,
}

pub fn verify_aetheros_image_sha256(image_dir: &Path) -> bool {
    let manifest_path = image_dir.join("SHA256SUMS.txt");
    if !manifest_path.is_file() {
        return false;
    }
    let Ok(entries) = parse_checksum_manifest(&manifest_path) else {
        return false;
    };
    if entries.is_empty() {
        return false;
    }
    for (rel, expected) in entries {
        let target = image_dir.join(&rel);
        if !target.is_file() {
            return false;
        }
        let Ok(actual) = sha256_file(&target) else {
            return false;
        };
        if actual != expected {
            return false;
        }
    }
    true
}

/// Resolve a Windows system binary strictly inside `%SystemRoot%\System32` so a planted
/// `reg.exe`, `where.exe`, or `powershell.exe` next to `AetherDroid-Setup.exe` can never run (P2-09).
fn system32_exe(rel: &str) -> PathBuf {
    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    PathBuf::from(sys_root).join("System32").join(rel)
}

#[cfg(windows)]
#[allow(clippy::upper_case_acronyms)]
mod win_self_uninst {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::time::Duration;

    type HANDLE = *mut c_void;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const MOVEFILE_DELAY_UNTIL_REBOOT: u32 = 0x0000_0004;

    extern "system" {
        fn OpenProcess(desired_access: u32, inherit_handles: i32, process_id: u32) -> HANDLE;
        fn WaitForSingleObject(handle: HANDLE, milliseconds: u32) -> u32;
        fn CloseHandle(handle: HANDLE) -> i32;
        fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
    }

    pub fn wait_for_pid_exit(pid: u32, timeout: Duration) {
        if pid == 0 {
            return;
        }
        unsafe {
            let h = OpenProcess(SYNCHRONIZE, 0, pid);
            if !h.is_null() {
                let ms = timeout.as_millis().min((u32::MAX - 1) as u128) as u32;
                let _ = WaitForSingleObject(h, ms);
                CloseHandle(h);
            }
        }
    }

    pub fn schedule_delete_on_reboot(path: &Path) {
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        wide.push(0);
        unsafe {
            let _ = MoveFileExW(wide.as_ptr(), std::ptr::null(), MOVEFILE_DELAY_UNTIL_REBOOT);
        }
    }
}

pub fn run_preflight(install_dir: &Path, data_dir: &Path) -> PreflightReport {
    let existing_instances_detected = data_dir
        .join("instances.json")
        .is_file()
        .then(|| fs::read_to_string(data_dir.join("instances.json")).ok())
        .flatten()
        .and_then(|raw| serde_json::from_str::<Vec<serde_json::Value>>(&raw).ok())
        .map(|v| v.len())
        .unwrap_or(0);
    let where_bin = system32_exe("where.exe");
    let ffmpeg_detected = Command::new(&where_bin)
        .arg("ffmpeg.exe")
        .output()
        .is_ok_and(|o| o.status.success());
    let adb_detected = Command::new(&where_bin)
        .arg("adb.exe")
        .output()
        .is_ok_and(|o| o.status.success())
        || Path::new(r"C:\Android\Sdk\platform-tools\adb.exe").is_file();
    let whpx_dll_present = system32_exe("WinHvPlatform.dll").is_file();
    let vc_runtime_present =
        system32_exe("vcruntime140.dll").is_file() && system32_exe("vcruntime140_1.dll").is_file();
    let crosvm_exe_present = install_dir.join("runtime").join("crosvm.exe").is_file()
        || install_dir.join("crosvm.exe").is_file();
    let gfxstream_dll_present = install_dir
        .join("runtime")
        .join("libgfxstream_backend.dll")
        .is_file()
        || install_dir.join("libgfxstream_backend.dll").is_file();
    let aetheros_image_sha256_verified =
        verify_aetheros_image_sha256(&data_dir.join("images").join("aetheros-16-crosvm"))
            || verify_aetheros_image_sha256(&install_dir.join("images").join("aetheros-16-crosvm"));
    PreflightReport {
        install_dir: install_dir.to_string_lossy().into_owned(),
        data_dir: data_dir.to_string_lossy().into_owned(),
        os_arch: format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH),
        existing_instances_detected,
        ffmpeg_detected,
        adb_detected,
        whpx_dll_present,
        vc_runtime_present,
        crosvm_exe_present,
        gfxstream_dll_present,
        aetheros_image_sha256_verified,
        runtime_licensing_note:
            "Installer stages only permissive/MPL-2.0/OFL-1.1/CDLA-Permissive-2.0 AetherDroid desktop/companion binaries (see THIRD_PARTY_LICENSES.md). SHA-256 verification detects corruption/tampering against install_manifest.json; Authenticode signing and public runtime binary redistribution remain on hold pending legal clearance."
                .into(),
    }
}

pub fn verify_installation(install_dir: &Path) -> Result<usize> {
    let canon_root = fs::canonicalize(install_dir)
        .with_context(|| format!("canonicalize {}", install_dir.display()))?;
    let manifest_path = install_dir.join("install_manifest.json");
    ensure_confined_non_symlink(&canon_root, &manifest_path, "install_manifest.json")?;
    let raw = fs::read_to_string(&manifest_path)
        .with_context(|| format!("read {}", manifest_path.display()))?;
    let manifest: InstallManifest = serde_json::from_str(&raw)?;
    let mut tracked_lower = std::collections::BTreeSet::new();
    for (rel, expected) in &manifest.files {
        if !is_safe_relative_path(rel) {
            bail!("Unsafe manifest path blocked during verify: {rel}");
        }
        let target = install_dir.join(rel);
        ensure_confined_non_symlink(&canon_root, &target, rel)?;
        let canon_target = fs::canonicalize(&target)
            .with_context(|| format!("Missing installed file: {}", target.display()))?;
        if !canon_target.starts_with(&canon_root) {
            bail!("Manifest path escapes install directory: {rel}");
        }
        if !canon_target.is_file() {
            bail!("Missing installed file: {}", target.display());
        }
        let actual = sha256_file(&canon_target)?;
        if actual != *expected {
            bail!(
                "Checksum mismatch for {}: expected {}, got {}",
                rel,
                expected,
                actual
            );
        }
        tracked_lower.insert(rel.replace('\\', "/").to_ascii_lowercase());
    }
    // P2-15: Detect sideloaded/planted executable binaries (*.dll, *.exe, *.sys) inside install_dir.
    fn scan_unlisted_binaries(
        root: &Path,
        dir: &Path,
        tracked_lower: &std::collections::BTreeSet<String>,
    ) -> Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if dir == root && name.starts_with(".rollback") {
                continue;
            }
            let meta = fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                scan_unlisted_binaries(root, &path, tracked_lower)?;
            } else if meta.is_file() {
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
                    .unwrap_or_default();
                if matches!(ext.as_str(), "dll" | "exe" | "sys") {
                    let rel = path
                        .strip_prefix(root)
                        .unwrap_or(&path)
                        .to_string_lossy()
                        .replace('\\', "/")
                        .to_ascii_lowercase();
                    if !tracked_lower.contains(&rel) {
                        bail!("Unlisted executable/DLL detected in install directory: {rel}");
                    }
                }
            }
        }
        Ok(())
    }
    scan_unlisted_binaries(&canon_root, &canon_root, &tracked_lower)?;
    Ok(manifest.files.len())
}

/// Detect whether an installation directory is portable by checking `install_manifest.json`
/// BEFORE uninstall removes it (falling back to `.portable` / `portable.flag` markers).
pub fn detect_installed_portable(install_dir: &Path) -> bool {
    let manifest_path = install_dir.join("install_manifest.json");
    if let Ok(raw) = fs::read_to_string(&manifest_path) {
        if let Ok(m) = serde_json::from_str::<InstallManifest>(&raw) {
            return m.portable;
        }
    }
    install_dir.join(".portable").is_file() || install_dir.join("portable.flag").is_file()
}

pub fn uninstall_files(install_dir: &Path) -> Result<usize> {
    let manifest_path = install_dir.join("install_manifest.json");
    let canon_root = fs::canonicalize(install_dir)
        .with_context(|| format!("canonicalize {}", install_dir.display()))?;
    let mut removed = 0usize;
    let mut undeleted: Vec<String> = Vec::new();
    // P2-9: Fail closed on ANY metadata inspection, read, or JSON parse failure on `install_manifest.json`
    // (only `ErrorKind::NotFound` means absent — never treat permission/I/O errors as absent).
    match fs::symlink_metadata(&manifest_path) {
        Ok(_) => {
            ensure_confined_non_symlink(&canon_root, &manifest_path, "install_manifest.json")?;
            let raw = fs::read_to_string(&manifest_path)
                .with_context(|| format!("read {}", manifest_path.display()))?;
            let manifest: InstallManifest = serde_json::from_str(&raw)
                .with_context(|| format!("parse {}", manifest_path.display()))?;

            // P2-12: Validate EVERY manifest key and path up front BEFORE deleting any file so
            // an invalid/escaping entry never leaves a half-uninstalled tree.
            type ValidatedUninstallTarget = (String, String, Option<(PathBuf, PathBuf)>);
            let mut validated_targets: Vec<ValidatedUninstallTarget> =
                Vec::with_capacity(manifest.files.len());
            for (rel, expected_sha) in &manifest.files {
                if !is_safe_relative_path(rel) {
                    bail!("Unsafe manifest path blocked during uninstall: {rel}");
                }
                let p = install_dir.join(rel);
                match fs::symlink_metadata(&p) {
                    Ok(meta) => {
                        ensure_confined_non_symlink(&canon_root, &p, rel)?;
                        let canon_target = fs::canonicalize(&p)?;
                        if !canon_target.starts_with(&canon_root) {
                            bail!("Manifest path escapes install directory: {rel}");
                        }
                        if !meta.is_file() {
                            bail!("Manifest path is not a regular file: {rel}");
                        }
                        validated_targets.push((
                            rel.clone(),
                            expected_sha.clone(),
                            Some((p, canon_target)),
                        ));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        validated_targets.push((rel.clone(), expected_sha.clone(), None));
                    }
                    Err(e) => {
                        return Err(e)
                            .with_context(|| format!("inspect {rel} during uninstall preflight"));
                    }
                }
            }

            let mut surviving_files = BTreeMap::new();
            for (rel, expected_sha, target_opt) in validated_targets {
                if let Some((p, canon_target)) = target_opt {
                    match fs::remove_file(&canon_target) {
                        Ok(()) => {
                            removed += 1;
                            prune_empty_ancestor_dirs(&canon_root, &p);
                        }
                        Err(e) => {
                            undeleted.push(format!("{rel} ({e})"));
                            surviving_files.insert(rel, expected_sha);
                        }
                    }
                }
            }

            // P1-03 / P2-12: Delete `install_manifest.json` ONLY when all tracked files were
            // deleted; otherwise rewrite it with ONLY the surviving files so recovery/re-uninstall
            // remains tracked instead of turning into an unmanaged tree.
            if surviving_files.is_empty() {
                if let Err(e) = fs::remove_file(&manifest_path) {
                    undeleted.push(format!("install_manifest.json ({e})"));
                }
            } else {
                let mut partial_manifest = manifest.clone();
                partial_manifest.files = surviving_files;
                if let Ok(json) = serde_json::to_string_pretty(&partial_manifest) {
                    let _ = fs::write(&manifest_path, json);
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(e).with_context(|| format!("inspect {}", manifest_path.display()));
        }
    }
    let portable_marker = install_dir.join(".portable");
    match fs::symlink_metadata(&portable_marker) {
        Ok(_) => {
            ensure_confined_non_symlink(&canon_root, &portable_marker, ".portable")?;
            if let Err(e) = fs::remove_file(&portable_marker) {
                undeleted.push(format!(".portable ({e})"));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => undeleted.push(format!(".portable (metadata error: {e})")),
    }
    let rb_dir = install_dir.join(".rollback");
    match fs::symlink_metadata(&rb_dir) {
        Ok(meta) => {
            ensure_confined_non_symlink(&canon_root, &rb_dir, ".rollback")?;
            if meta.is_dir() {
                if let Err(e) = fs::remove_dir_all(&rb_dir) {
                    undeleted.push(format!(".rollback ({e})"));
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => undeleted.push(format!(".rollback (metadata error: {e})")),
    }
    if !undeleted.is_empty() {
        bail!(
            "Uninstall incomplete; failed to remove {} artifact(s): {}",
            undeleted.len(),
            undeleted.join(", ")
        );
    }
    let _ = fs::remove_dir(install_dir);
    Ok(removed)
}

#[cfg(windows)]
fn register_windows_uninstall(install_dir: &Path) {
    let dir_clean = install_dir
        .to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_string();
    let exe = install_dir.join("AetherDroid.exe");
    let setup = install_dir.join("AetherDroid-Setup.exe");
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\AetherDroid";
    let uninst = format!("\"{}\" uninstall --dir \"{}\"", setup.display(), dir_clean);
    let pairs = [
        ("DisplayName", APP_NAME),
        ("DisplayVersion", APP_VERSION),
        ("Publisher", "AetherDroid"),
        ("InstallLocation", dir_clean.as_str()),
        ("DisplayIcon", exe.to_str().unwrap_or("")),
        ("UninstallString", &uninst),
    ];
    let reg_bin = system32_exe("reg.exe");
    for (name, val) in pairs {
        let _ = Command::new(&reg_bin)
            .args(["add", key, "/v", name, "/t", "REG_SZ", "/d", val, "/f"])
            .status();
    }
}

#[cfg(windows)]
fn unregister_windows_uninstall() {
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\AetherDroid";
    let _ = Command::new(system32_exe("reg.exe"))
        .args(["delete", key, "/f"])
        .status();
}

#[cfg(windows)]
fn create_windows_shortcuts(install_dir: &Path) {
    let exe = install_dir.join("AetherDroid.exe");
    if !exe.is_file() {
        return;
    }
    // P2-09 / P2-10: Use System32 PowerShell and pass paths via environment variables (zero
    // string interpolation -> immune to ASCII or Unicode smart-quote injection).
    let script = r#"$ws = New-Object -ComObject WScript.Shell
$desk = [Environment]::GetFolderPath('Desktop')
$sm = Join-Path ([Environment]::GetFolderPath('Programs')) 'AetherDroid'
New-Item -ItemType Directory -Force -Path $sm | Out-Null
foreach ($lnk in @((Join-Path $desk 'AetherDroid.lnk'), (Join-Path $sm 'AetherDroid.lnk'))) {
    $s = $ws.CreateShortcut($lnk)
    $s.TargetPath = $env:AD_SHORTCUT_TARGET
    $s.WorkingDirectory = $env:AD_SHORTCUT_WORKDIR
    $s.Description = 'AetherDroid Android Emulator'
    $s.Save()
}"#;
    let _ = Command::new(system32_exe(r"WindowsPowerShell\v1.0\powershell.exe"))
        .env("AD_SHORTCUT_TARGET", exe.as_os_str())
        .env("AD_SHORTCUT_WORKDIR", install_dir.as_os_str())
        .args(["-NoProfile", "-Command", script])
        .status();
}

#[cfg(windows)]
fn remove_windows_shortcuts() {
    let script = r#"$desk = Join-Path ([Environment]::GetFolderPath('Desktop')) 'AetherDroid.lnk'
$sm = Join-Path ([Environment]::GetFolderPath('Programs')) 'AetherDroid'
if (Test-Path $desk) { Remove-Item $desk -Force }
if (Test-Path $sm) { Remove-Item $sm -Recurse -Force }"#;
    let _ = Command::new(system32_exe(r"WindowsPowerShell\v1.0\powershell.exe"))
        .args(["-NoProfile", "-Command", script])
        .status();
}

/// Purge user data safely respecting portable vs standard installation mode (P1-04).
pub fn purge_user_data_for_mode(
    install_dir: &Path,
    is_portable: bool,
    local_app_data: Option<&Path>,
) -> Result<()> {
    if is_portable {
        let portable_data = install_dir.join("data");
        match fs::symlink_metadata(&portable_data) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    bail!(
                        "Refusing to purge symlinked portable data directory {}",
                        portable_data.display()
                    );
                }
                if let Ok(canon_root) = fs::canonicalize(install_dir) {
                    ensure_confined_non_symlink(&canon_root, &portable_data, "data")?;
                }
                fs::remove_dir_all(&portable_data).with_context(|| {
                    format!(
                        "failed to purge portable data directory {}",
                        portable_data.display()
                    )
                })?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(e).with_context(|| {
                    format!(
                        "failed inspecting portable data directory {}",
                        portable_data.display()
                    )
                });
            }
        }
        return Ok(());
    }

    let local = local_app_data.context(
        "LOCALAPPDATA is not set; cannot verify/purge standard install user data directories",
    )?;
    for target_dir in [
        local.join("aetherdroid").join(APP_NAME),
        local.join(APP_NAME),
    ] {
        match fs::symlink_metadata(&target_dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    bail!(
                        "Refusing to purge symlinked data directory {}",
                        target_dir.display()
                    );
                }
                fs::remove_dir_all(&target_dir).with_context(|| {
                    format!("failed to purge data directory {}", target_dir.display())
                })?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(e).with_context(|| {
                    format!("failed inspecting data directory {}", target_dir.display())
                });
            }
        }
    }
    Ok(())
}

fn resolve_default_payload() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let cmd = cli.cmd.unwrap_or(Cmd::Install {
        dir: None,
        payload: None,
        portable: false,
        checksums: None,
        allow_partial: false,
        allow_unverified_dev: false,
        no_shortcuts: false,
        no_registry: false,
    });

    match cmd {
        Cmd::Install {
            dir,
            payload,
            portable,
            checksums,
            allow_partial,
            allow_unverified_dev,
            no_shortcuts,
            no_registry,
        } => {
            let dest = dir.unwrap_or_else(default_install_dir);
            let src = payload.unwrap_or_else(resolve_default_payload);
            let cur_exe = std::env::current_exe().ok();
            let manifest = install_from_payload_transaction(
                &src,
                &dest,
                portable,
                checksums.as_deref(),
                allow_partial,
                !allow_unverified_dev,
                cur_exe.as_deref(),
                false,
            )?;
            #[cfg(windows)]
            if !portable {
                if !no_registry {
                    register_windows_uninstall(&dest);
                }
                if !no_shortcuts {
                    create_windows_shortcuts(&dest);
                }
            }
            println!(
                "Installed {} v{} ({} files) -> {}",
                manifest.app,
                manifest.version,
                manifest.files.len(),
                dest.display()
            );
        }
        Cmd::Repair {
            dir,
            payload,
            checksums,
            allow_unverified_dev,
        } => {
            let dest = dir.unwrap_or_else(default_install_dir);
            let portable = dest.join(".portable").exists() || dest.join("portable.flag").exists();
            let cur_exe = std::env::current_exe().ok();
            let manifest = install_from_payload_transaction(
                &payload,
                &dest,
                portable,
                checksums.as_deref(),
                false,
                !allow_unverified_dev,
                cur_exe.as_deref(),
                true,
            )?;
            println!(
                "Repaired {} v{} ({} files verified) in {}",
                manifest.app,
                manifest.version,
                manifest.files.len(),
                dest.display()
            );
        }
        Cmd::Verify { dir } => {
            let dest = dir.unwrap_or_else(default_install_dir);
            let count = verify_installation(&dest)?;
            println!(
                "Verified {count} installed files in {} (SHA-256 OK)",
                dest.display()
            );
        }
        Cmd::Rollback { dir } => {
            let dest = dir.unwrap_or_else(default_install_dir);
            let restored = rollback_installation(&dest)?;
            println!(
                "Rolled back {restored} verified files in {}",
                dest.display()
            );
        }
        Cmd::Preflight { dir, data_dir } => {
            let dest = dir.unwrap_or_else(default_install_dir);
            let data = data_dir.unwrap_or_else(|| {
                std::env::var("LOCALAPPDATA")
                    .map(|p| PathBuf::from(p).join("aetherdroid").join(APP_NAME))
                    .unwrap_or_else(|_| PathBuf::from(".").join("data"))
            });
            let report = run_preflight(&dest, &data);
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Cmd::Uninstall {
            dir,
            no_registry,
            purge_data,
            wait_parent_pid,
        } => {
            let dest = dir.unwrap_or_else(default_install_dir);
            #[cfg(windows)]
            if let Some(ppid) = wait_parent_pid {
                win_self_uninst::wait_for_pid_exit(ppid, std::time::Duration::from_secs(5));
            } else if let (Ok(cur_exe), Ok(canon_dest)) = (
                std::env::current_exe().and_then(fs::canonicalize),
                fs::canonicalize(&dest),
            ) {
                // P1-03: Windows cannot delete a running image, so when invoked from inside
                // `install_dir` (e.g. Add/Remove Programs UninstallString), copy to %TEMP%,
                // schedule temp cleanup on reboot, and relaunch with `--wait-parent-pid`.
                if cur_exe.starts_with(&canon_dest) {
                    let nanos = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_nanos())
                        .unwrap_or(0);
                    let my_pid = std::process::id();
                    let temp_exe = std::env::temp_dir()
                        .join(format!("AetherDroid-Uninstall-{my_pid}-{nanos}.exe"));
                    fs::copy(&cur_exe, &temp_exe).with_context(|| {
                        format!(
                            "failed to stage self-uninstall helper {}",
                            temp_exe.display()
                        )
                    })?;
                    win_self_uninst::schedule_delete_on_reboot(&temp_exe);
                    let mut child_cmd = Command::new(&temp_exe);
                    child_cmd
                        .arg("uninstall")
                        .arg("--dir")
                        .arg(&dest)
                        .arg("--wait-parent-pid")
                        .arg(my_pid.to_string());
                    if no_registry {
                        child_cmd.arg("--no-registry");
                    }
                    if purge_data {
                        child_cmd.arg("--purge-data");
                    }
                    child_cmd.spawn().with_context(|| {
                        format!(
                            "failed to spawn self-uninstall helper {}",
                            temp_exe.display()
                        )
                    })?;
                    println!(
                        "Launched self-uninstall helper for {} (waiting for PID {my_pid})",
                        dest.display()
                    );
                    return Ok(());
                }
            }
            // P1-04 / P2-11: Capture portable mode BEFORE `uninstall_files` deletes the manifest.
            let is_portable = detect_installed_portable(&dest);
            let uninstall_res = uninstall_files(&dest);
            #[cfg(windows)]
            if !is_portable && !no_registry {
                unregister_windows_uninstall();
                remove_windows_shortcuts();
            }
            let removed = uninstall_res?;
            if purge_data {
                let local_env = std::env::var("LOCALAPPDATA").ok().map(PathBuf::from);
                purge_user_data_for_mode(&dest, is_portable, local_env.as_deref())?;
            }
            println!("Uninstalled {removed} files from {}", dest.display());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn install_verify_repair_and_uninstall_lifecycle() {
        let payload_dir = tempdir().unwrap();
        let dest_dir = tempdir().unwrap();

        fs::write(payload_dir.path().join("AetherDroid.exe"), b"fake-gui-v060").unwrap();
        fs::write(
            payload_dir.path().join("aetherdroidd.exe"),
            b"fake-daemon-v060",
        )
        .unwrap();
        fs::write(payload_dir.path().join("AetherLink.apk"), b"fake-apk-v060").unwrap();

        let manifest = install_from_payload(payload_dir.path(), dest_dir.path(), true).unwrap();
        assert_eq!(manifest.files.len(), 3);
        assert!(dest_dir.path().join(".portable").exists());
        assert_eq!(verify_installation(dest_dir.path()).unwrap(), 3);

        // Corrupt one installed file and ensure verification catches it
        fs::write(dest_dir.path().join("AetherDroid.exe"), b"corrupted").unwrap();
        assert!(verify_installation(dest_dir.path()).is_err());

        // Repair restores clean checksum (explicit `is_repair = true` after corruption, P1-12)
        install_from_payload_transaction(
            payload_dir.path(),
            dest_dir.path(),
            true,
            None,
            true,
            false,
            None,
            true,
        )
        .unwrap();
        assert_eq!(verify_installation(dest_dir.path()).unwrap(), 3);

        // Uninstall cleanly removes all manifest files and portable marker
        let removed = uninstall_files(dest_dir.path()).unwrap();
        assert_eq!(removed, 3);
        assert!(!dest_dir.path().join("AetherDroid.exe").exists());
        assert!(!dest_dir.path().join(".portable").exists());
    }

    #[test]
    fn install_from_zip_archive_extracts_and_verifies() {
        let src = tempdir().unwrap();
        let dest = tempdir().unwrap();
        let zip_path = src.path().join("bundle.zip");
        {
            let f = File::create(&zip_path).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            z.start_file("AetherDroid.exe", opts).unwrap();
            z.write_all(b"zip-gui-payload").unwrap();
            z.start_file("aetherdroidd.exe", opts).unwrap();
            z.write_all(b"zip-daemon-payload").unwrap();
            z.finish().unwrap();
        }

        let m = install_from_payload(&zip_path, dest.path(), false).unwrap();
        assert_eq!(m.files.len(), 2);
        assert!(!dest.path().join(".portable").exists());
        assert_eq!(verify_installation(dest.path()).unwrap(), 2);
    }

    #[test]
    fn empty_payload_directory_is_rejected() {
        let empty = tempdir().unwrap();
        let dest = tempdir().unwrap();
        assert!(install_from_payload(empty.path(), dest.path(), false).is_err());
    }

    #[test]
    fn installer_enforces_preinstall_checksums_self_repair_block_and_uninstall_containment() {
        let payload_dir = tempdir().unwrap();
        let dest_dir = tempdir().unwrap();
        let victim = tempdir().unwrap();
        let victim_file = victim.path().join("important.txt");
        fs::write(&victim_file, b"keep-me").unwrap();

        fs::write(payload_dir.path().join("AetherDroid.exe"), b"gui-bin").unwrap();
        fs::write(payload_dir.path().join("aetherdroidd.exe"), b"daemon-bin").unwrap();
        fs::write(
            payload_dir.path().join("SHA256SUMS.txt"),
            "0000000000000000000000000000000000000000000000000000000000000000  AetherDroid.exe\n",
        )
        .unwrap();
        assert!(install_from_payload_checked(
            payload_dir.path(),
            dest_dir.path(),
            true,
            None,
            false
        )
        .is_err());

        let _ = fs::remove_file(payload_dir.path().join("SHA256SUMS.txt"));
        assert!(install_from_payload_checked(
            payload_dir.path(),
            payload_dir.path(),
            true,
            None,
            false
        )
        .is_err());

        install_from_payload_checked(payload_dir.path(), dest_dir.path(), true, None, false)
            .unwrap();
        let malicious = InstallManifest {
            app: APP_NAME.into(),
            version: APP_VERSION.into(),
            install_dir: dest_dir.path().to_string_lossy().into_owned(),
            portable: true,
            files: BTreeMap::from([(
                format!("../{}", victim_file.file_name().unwrap().to_string_lossy()),
                "deadbeef".into(),
            )]),
        };
        fs::write(
            dest_dir.path().join("install_manifest.json"),
            serde_json::to_string_pretty(&malicious).unwrap(),
        )
        .unwrap();
        assert!(uninstall_files(dest_dir.path()).is_err());
        assert!(victim_file.exists());
    }

    #[test]
    fn zip_install_rejects_unlisted_sideload_entry_and_leaves_no_extracted_files() {
        let src = tempdir().unwrap();
        let dest = tempdir().unwrap();
        let zip_path = src.path().join("sideload.zip");
        let legit_bytes = b"legit-gui-binary";
        let legit_hash = {
            let mut h = Sha256::new();
            h.update(legit_bytes);
            hex::encode(h.finalize())
        };
        let sums_path = src.path().join("SHA256SUMS.txt");
        fs::write(&sums_path, format!("{legit_hash}  AetherDroid.exe\n")).unwrap();

        {
            let f = File::create(&zip_path).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            z.start_file("AetherDroid.exe", opts).unwrap();
            z.write_all(legit_bytes).unwrap();
            z.start_file("unlisted_sideload_test.dll", opts).unwrap();
            z.write_all(b"evil-dll").unwrap();
            z.finish().unwrap();
        }

        let err =
            install_from_payload_checked(&zip_path, dest.path(), true, Some(&sums_path), false)
                .expect_err("unlisted entry must fail closed (DEF-SEC-006)");
        assert!(err.to_string().contains("Unlisted archive entry"));
        assert!(!dest.path().join("unlisted_sideload_test.dll").exists());
        assert!(!dest.path().join("AetherDroid.exe").exists());
    }

    #[test]
    fn install_upgrade_and_rollback_restores_previous_verified_release() {
        let v1_dir = tempdir().unwrap();
        let v2_dir = tempdir().unwrap();
        let dest_dir = tempdir().unwrap();

        fs::write(v1_dir.path().join("AetherDroid.exe"), b"gui-v1").unwrap();
        fs::write(v1_dir.path().join("aetherdroidd.exe"), b"daemon-v1").unwrap();
        fs::write(v2_dir.path().join("AetherDroid.exe"), b"gui-v2").unwrap();
        fs::write(v2_dir.path().join("aetherdroidd.exe"), b"daemon-v2").unwrap();

        install_from_payload(v1_dir.path(), dest_dir.path(), true).unwrap();
        assert_eq!(
            fs::read(dest_dir.path().join("AetherDroid.exe")).unwrap(),
            b"gui-v1"
        );

        install_from_payload(v2_dir.path(), dest_dir.path(), true).unwrap();
        assert_eq!(
            fs::read(dest_dir.path().join("AetherDroid.exe")).unwrap(),
            b"gui-v2"
        );

        fs::write(dest_dir.path().join("AetherDroid.exe"), b"corrupt-v2").unwrap();
        assert!(!snapshot_for_rollback(dest_dir.path()).unwrap());
        assert!(!dest_dir.path().join(".rollback.tmp").exists());

        let restored = rollback_installation(dest_dir.path()).unwrap();
        assert_eq!(restored, 2);
        assert_eq!(
            fs::read(dest_dir.path().join("AetherDroid.exe")).unwrap(),
            b"gui-v1"
        );
        assert_eq!(verify_installation(dest_dir.path()).unwrap(), 2);

        let pf = run_preflight(dest_dir.path(), dest_dir.path());
        assert_eq!(pf.existing_instances_detected, 0);
    }

    #[test]
    fn strict_install_requires_checksums_enforces_dir_membership_and_preserves_live_files_on_failure(
    ) {
        let payload_dir = tempdir().unwrap();
        let meta_dir = tempdir().unwrap();
        let dest_dir = tempdir().unwrap();

        fs::write(payload_dir.path().join("AetherDroid.exe"), b"gui-v1").unwrap();
        fs::write(payload_dir.path().join("aetherdroidd.exe"), b"daemon-v1").unwrap();

        let gui_sha = sha256_file(&payload_dir.path().join("AetherDroid.exe")).unwrap();
        let daemon_sha = sha256_file(&payload_dir.path().join("aetherdroidd.exe")).unwrap();

        // P1-11: Strict policy MUST reject missing checksum manifest
        assert!(install_from_payload_with_policy(
            payload_dir.path(),
            dest_dir.path(),
            true,
            None,
            false,
            true
        )
        .is_err());

        // P1-11: Strict policy MUST reject self-supplied manifest inside payload_dir!
        let self_sums = payload_dir.path().join("SHA256SUMS.txt");
        fs::write(
            &self_sums,
            format!("{gui_sha}  AetherDroid.exe\n{daemon_sha}  aetherdroidd.exe\n"),
        )
        .unwrap();
        assert!(install_from_payload_with_policy(
            payload_dir.path(),
            dest_dir.path(),
            true,
            Some(&self_sums),
            false,
            true
        )
        .is_err());
        fs::remove_file(&self_sums).unwrap();

        // P1-11: External manifest parser rejects malformed lines and duplicate entries
        let dup_sums = meta_dir.path().join("dup.sums");
        fs::write(
            &dup_sums,
            format!("{gui_sha}  AetherDroid.exe\n{gui_sha}  aetherdroid.exe\n"),
        )
        .unwrap();
        assert!(parse_checksum_manifest(&dup_sums).is_err());
        let bad_line = meta_dir.path().join("bad.sums");
        fs::write(&bad_line, "not-a-valid-line\n").unwrap();
        assert!(parse_checksum_manifest(&bad_line).is_err());

        // P1-11: Directory payload containing ANY unlisted arbitrary file (even non-PAYLOAD_FILES) MUST fail closed
        let full_sums = meta_dir.path().join("SHA256SUMS.txt");
        fs::write(
            &full_sums,
            format!("{gui_sha}  AetherDroid.exe\n{daemon_sha}  aetherdroidd.exe\n"),
        )
        .unwrap();
        fs::write(payload_dir.path().join("sneaky_extra.dll"), b"evil").unwrap();
        assert!(install_from_payload_with_policy(
            payload_dir.path(),
            dest_dir.path(),
            true,
            Some(&full_sums),
            false,
            true
        )
        .is_err());
        fs::remove_file(payload_dir.path().join("sneaky_extra.dll")).unwrap();

        // Full valid install succeeds with external manifest
        install_from_payload_with_policy(
            payload_dir.path(),
            dest_dir.path(),
            true,
            Some(&full_sums),
            false,
            true,
        )
        .unwrap();

        // P1-12: Corrupt ZIP upgrade fails in isolated staging WITHOUT truncating live AetherDroid.exe!
        let bad_zip = meta_dir.path().join("bad-upgrade.zip");
        {
            let f = File::create(&bad_zip).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            z.start_file("AetherDroid.exe", opts).unwrap();
            z.write_all(b"corrupt-upgrade-gui").unwrap();
            z.start_file("aetherdroidd.exe", opts).unwrap();
            z.write_all(b"daemon-v1").unwrap();
            z.finish().unwrap();
        }
        assert!(install_from_payload_with_policy(
            &bad_zip,
            dest_dir.path(),
            true,
            Some(&full_sums),
            false,
            true
        )
        .is_err());
        assert_eq!(
            fs::read(dest_dir.path().join("AetherDroid.exe")).unwrap(),
            b"gui-v1"
        );

        // P1-12: Upgrade introducing a new file (AetherLink.apk) + rollback removes that new file cleanly!
        let v2_dir = tempdir().unwrap();
        fs::write(v2_dir.path().join("AetherDroid.exe"), b"gui-v2").unwrap();
        fs::write(v2_dir.path().join("aetherdroidd.exe"), b"daemon-v2").unwrap();
        fs::write(v2_dir.path().join("AetherLink.apk"), b"apk-v2").unwrap();
        let v2_sums = meta_dir.path().join("v2.sums");
        fs::write(
            &v2_sums,
            format!(
                "{}  AetherDroid.exe\n{}  aetherdroidd.exe\n{}  AetherLink.apk\n",
                sha256_file(&v2_dir.path().join("AetherDroid.exe")).unwrap(),
                sha256_file(&v2_dir.path().join("aetherdroidd.exe")).unwrap(),
                sha256_file(&v2_dir.path().join("AetherLink.apk")).unwrap(),
            ),
        )
        .unwrap();
        install_from_payload_with_policy(
            v2_dir.path(),
            dest_dir.path(),
            true,
            Some(&v2_sums),
            false,
            true,
        )
        .unwrap();
        assert!(dest_dir.path().join("AetherLink.apk").exists());
        rollback_installation(dest_dir.path()).unwrap();
        assert!(!dest_dir.path().join("AetherLink.apk").exists());
        assert_eq!(
            fs::read(dest_dir.path().join("AetherDroid.exe")).unwrap(),
            b"gui-v1"
        );

        // P1-12: Mid-commit failure (second file blocked by read-only directory obstacle) MUST
        // automatically roll back first file (`AetherDroid.exe`) to v1 AND remove newly introduced files!
        let v3_dir = tempdir().unwrap();
        fs::write(v3_dir.path().join("AetherDroid.exe"), b"gui-v3").unwrap();
        fs::write(v3_dir.path().join("AetherLink.apk"), b"apk-v3-new").unwrap();
        fs::write(v3_dir.path().join("aetherdroidd.exe"), b"daemon-v3").unwrap();
        // Inject an existing directory at a NEW target `z_obstacle.bin` so `AetherDroid.exe` and
        // `AetherLink.apk` are committed FIRST (sorted BTreeMap order), then `z_obstacle.bin` fails `fs::copy`!
        fs::write(v3_dir.path().join("z_obstacle.bin"), b"payload").unwrap();
        fs::create_dir_all(dest_dir.path().join("z_obstacle.bin")).unwrap();
        let v3_sums = meta_dir.path().join("v3.sums");
        fs::write(
            &v3_sums,
            format!(
                "{}  AetherDroid.exe\n{}  AetherLink.apk\n{}  aetherdroidd.exe\n{}  z_obstacle.bin\n",
                sha256_file(&v3_dir.path().join("AetherDroid.exe")).unwrap(),
                sha256_file(&v3_dir.path().join("AetherLink.apk")).unwrap(),
                sha256_file(&v3_dir.path().join("aetherdroidd.exe")).unwrap(),
                sha256_file(&v3_dir.path().join("z_obstacle.bin")).unwrap(),
            ),
        )
        .unwrap();
        let mid_err = install_from_payload_with_policy(
            v3_dir.path(),
            dest_dir.path(),
            true,
            Some(&v3_sums),
            false,
            true,
        )
        .expect_err("mid-commit copy onto directory obstacle must fail and auto-rollback");
        assert!(mid_err.to_string().contains("automatically rolled back"));
        assert_eq!(
            fs::read(dest_dir.path().join("AetherDroid.exe")).unwrap(),
            b"gui-v1"
        );
        assert!(
            !dest_dir.path().join("AetherLink.apk").exists(),
            "newly added file from failed commit must be removed"
        );
        fs::remove_dir(dest_dir.path().join("z_obstacle.bin")).unwrap();

        // P1-12: Unmanaged binaries without manifest MUST refuse silent overwrite on non-repair install
        let unmanaged_dir = tempdir().unwrap();
        fs::write(
            unmanaged_dir.path().join("AetherDroid.exe"),
            b"preexisting-unmanaged",
        )
        .unwrap();
        assert!(install_from_payload_with_policy(
            payload_dir.path(),
            unmanaged_dir.path(),
            true,
            Some(&full_sums),
            false,
            true
        )
        .is_err());
        assert_eq!(
            fs::read(unmanaged_dir.path().join("AetherDroid.exe")).unwrap(),
            b"preexisting-unmanaged"
        );

        // P2-9: Malformed install_manifest.json MUST cause uninstall_files to fail closed!
        fs::write(dest_dir.path().join("install_manifest.json"), b"{corrupt").unwrap();
        assert!(uninstall_files(dest_dir.path()).is_err());
    }

    #[test]
    fn portable_install_repair_and_nested_dir_uninstall_cleanly_removes_tree() {
        let payload_dir = tempdir().unwrap();
        let meta_dir = tempdir().unwrap();
        let install_parent = tempdir().unwrap();
        let dest_dir = install_parent.path().join("AetherDroid-Portable");

        fs::create_dir_all(payload_dir.path().join("docs")).unwrap();
        fs::write(payload_dir.path().join("AetherDroid.exe"), b"gui-v1").unwrap();
        fs::write(payload_dir.path().join("aetherdroidd.exe"), b"daemon-v1").unwrap();
        fs::write(payload_dir.path().join("aether-lab.exe"), b"lab-v1").unwrap();
        fs::write(
            payload_dir.path().join("docs").join("INSTALLATION.md"),
            b"# Install Guide",
        )
        .unwrap();
        fs::write(payload_dir.path().join("portable.flag"), b"portable=1\n").unwrap();

        let sums = meta_dir.path().join("SHA256SUMS.txt");
        fs::write(
            &sums,
            format!(
                "{}  AetherDroid.exe\n{}  aetherdroidd.exe\n{}  aether-lab.exe\n{}  docs/INSTALLATION.md\n{}  portable.flag\n",
                sha256_file(&payload_dir.path().join("AetherDroid.exe")).unwrap(),
                sha256_file(&payload_dir.path().join("aetherdroidd.exe")).unwrap(),
                sha256_file(&payload_dir.path().join("aether-lab.exe")).unwrap(),
                sha256_file(&payload_dir.path().join("docs").join("INSTALLATION.md")).unwrap(),
                sha256_file(&payload_dir.path().join("portable.flag")).unwrap(),
            ),
        )
        .unwrap();

        let m = install_from_payload_transaction(
            payload_dir.path(),
            &dest_dir,
            true,
            Some(&sums),
            false,
            true,
            None,
            false,
        )
        .unwrap();
        assert_eq!(m.files.len(), 5);
        assert!(m.portable);
        assert!(dest_dir.join(".portable").is_file());
        assert!(dest_dir.join("portable.flag").is_file());
        assert_eq!(verify_installation(&dest_dir).unwrap(), 5);

        // Delete a tracked binary and corrupt a nested doc; repair restores both and preserves portable mode
        fs::remove_file(dest_dir.join("aether-lab.exe")).unwrap();
        fs::write(dest_dir.join("docs").join("INSTALLATION.md"), b"tampered").unwrap();
        assert!(verify_installation(&dest_dir).is_err());

        let repaired = install_from_payload_transaction(
            payload_dir.path(),
            &dest_dir,
            true,
            Some(&sums),
            false,
            true,
            None,
            true,
        )
        .unwrap();
        assert_eq!(repaired.files.len(), 5);
        assert!(dest_dir.join(".portable").is_file());
        assert_eq!(verify_installation(&dest_dir).unwrap(), 5);

        // Clean uninstall removes files, nested empty `docs/`, `.portable`, and root install dir
        let removed = uninstall_files(&dest_dir).unwrap();
        assert_eq!(removed, 5);
        assert!(!dest_dir.exists());
    }

    #[test]
    fn rollback_reconciles_portable_marker_prunes_nested_dirs_and_rejects_tampered_snapshot() {
        let v1_dir = tempdir().unwrap();
        let v2_dir = tempdir().unwrap();
        let meta_dir = tempdir().unwrap();
        let dest_dir = tempdir().unwrap();

        // Rollback without snapshot fails cleanly
        assert!(rollback_installation(dest_dir.path()).is_err());

        fs::write(v1_dir.path().join("AetherDroid.exe"), b"gui-v1").unwrap();
        fs::write(v1_dir.path().join("aetherdroidd.exe"), b"daemon-v1").unwrap();
        let v1_sums = meta_dir.path().join("v1.sums");
        fs::write(
            &v1_sums,
            format!(
                "{}  AetherDroid.exe\n{}  aetherdroidd.exe\n",
                sha256_file(&v1_dir.path().join("AetherDroid.exe")).unwrap(),
                sha256_file(&v1_dir.path().join("aetherdroidd.exe")).unwrap(),
            ),
        )
        .unwrap();

        install_from_payload_with_policy(
            v1_dir.path(),
            dest_dir.path(),
            false,
            Some(&v1_sums),
            false,
            true,
        )
        .unwrap();
        assert!(!dest_dir.path().join(".portable").exists());

        // Upgrade to v2 with portable=true + nested docs/UPGRADE.md
        fs::create_dir_all(v2_dir.path().join("docs")).unwrap();
        fs::write(v2_dir.path().join("AetherDroid.exe"), b"gui-v2").unwrap();
        fs::write(v2_dir.path().join("aetherdroidd.exe"), b"daemon-v2").unwrap();
        fs::write(v2_dir.path().join("docs").join("UPGRADE.md"), b"v2-doc").unwrap();
        let v2_sums = meta_dir.path().join("v2.sums");
        fs::write(
            &v2_sums,
            format!(
                "{}  AetherDroid.exe\n{}  aetherdroidd.exe\n{}  docs/UPGRADE.md\n",
                sha256_file(&v2_dir.path().join("AetherDroid.exe")).unwrap(),
                sha256_file(&v2_dir.path().join("aetherdroidd.exe")).unwrap(),
                sha256_file(&v2_dir.path().join("docs").join("UPGRADE.md")).unwrap(),
            ),
        )
        .unwrap();

        install_from_payload_with_policy(
            v2_dir.path(),
            dest_dir.path(),
            true,
            Some(&v2_sums),
            false,
            true,
        )
        .unwrap();
        assert!(dest_dir.path().join(".portable").is_file());
        assert!(dest_dir.path().join("docs").join("UPGRADE.md").is_file());

        // Tampered rollback snapshot must fail closed before mutating live v2 files
        let rb_gui = dest_dir.path().join(".rollback").join("AetherDroid.exe");
        let orig_rb = fs::read(&rb_gui).unwrap();
        fs::write(&rb_gui, b"tampered-rollback").unwrap();
        assert!(rollback_installation(dest_dir.path()).is_err());
        assert_eq!(
            fs::read(dest_dir.path().join("AetherDroid.exe")).unwrap(),
            b"gui-v2"
        );
        fs::write(&rb_gui, orig_rb).unwrap();

        // Valid rollback restores v1, removes `.portable`, removes `docs/UPGRADE.md`, and prunes `docs/`
        let restored = rollback_installation(dest_dir.path()).unwrap();
        assert_eq!(restored, 2);
        assert_eq!(
            fs::read(dest_dir.path().join("AetherDroid.exe")).unwrap(),
            b"gui-v1"
        );
        assert!(!dest_dir.path().join(".portable").exists());
        assert!(!dest_dir.path().join("docs").exists());
        assert_eq!(verify_installation(dest_dir.path()).unwrap(), 2);
    }

    #[test]
    fn verify_aetheros_image_sha256_validates_and_rejects_corruption() {
        let img_dir = tempdir().unwrap();
        assert!(!verify_aetheros_image_sha256(img_dir.path()));

        let os_disk = img_dir.path().join("os_disk.img");
        fs::write(&os_disk, b"synthetic-aetheros-gpt-image").unwrap();
        let sha = sha256_file(&os_disk).unwrap();
        fs::write(
            img_dir.path().join("SHA256SUMS.txt"),
            format!("{sha}  os_disk.img\n"),
        )
        .unwrap();
        assert!(verify_aetheros_image_sha256(img_dir.path()));

        fs::write(&os_disk, b"corrupted-image").unwrap();
        assert!(!verify_aetheros_image_sha256(img_dir.path()));
    }

    #[test]
    fn portable_purge_never_touches_standard_localappdata_and_verify_blocks_sideloaded_dll() {
        let payload_dir = tempdir().unwrap();
        let sums_dir = tempdir().unwrap();
        let install_dir = tempdir().unwrap();
        let fake_local = tempdir().unwrap();

        let gui = payload_dir.path().join("AetherDroid.exe");
        fs::write(&gui, b"gui-v1").unwrap();
        let sums = sums_dir.path().join("SHA256SUMS.txt");
        fs::write(
            &sums,
            format!("{}  AetherDroid.exe\n", sha256_file(&gui).unwrap()),
        )
        .unwrap();

        install_from_payload_checked(
            payload_dir.path(),
            install_dir.path(),
            true,
            Some(&sums),
            true,
        )
        .unwrap();
        assert!(detect_installed_portable(install_dir.path()));

        // P2-15: Planted sideloaded DLL must fail verification!
        let planted_dll = install_dir.path().join("version.dll");
        fs::write(&planted_dll, b"evil-sideload").unwrap();
        assert!(verify_installation(install_dir.path()).is_err());
        fs::remove_file(&planted_dll).unwrap();
        assert_eq!(verify_installation(install_dir.path()).unwrap(), 1);

        // P1-04: Portable purge deletes ONLY `<install_dir>\data` and NEVER touches fake LOCALAPPDATA!
        let std_data = fake_local.path().join("aetherdroid").join(APP_NAME);
        fs::create_dir_all(&std_data).unwrap();
        let std_vm = std_data.join("instances.json");
        fs::write(&std_vm, b"precious-standard-vm").unwrap();
        let portable_data = install_dir.path().join("data");
        fs::create_dir_all(&portable_data).unwrap();
        fs::write(portable_data.join("portable.db"), b"portable-only").unwrap();

        purge_user_data_for_mode(install_dir.path(), true, Some(fake_local.path())).unwrap();
        assert!(
            !portable_data.exists(),
            "portable data dir should be purged"
        );
        assert!(
            std_vm.is_file(),
            "standard LOCALAPPDATA VM data must NEVER be touched by portable uninstall"
        );
    }
}
