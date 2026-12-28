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
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        if let (Some(hash), Some(name)) = (parts.next(), parts.next()) {
            if hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
                map.insert(
                    name.trim_start_matches('*').to_string(),
                    hash.to_ascii_lowercase(),
                );
            }
        }
    }
    Ok(map)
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
    install_from_payload_checked(payload, dest_dir, portable, None, true)
}

pub fn install_from_payload_checked(
    payload: &Path,
    dest_dir: &Path,
    portable: bool,
    checksums_path: Option<&Path>,
    allow_partial: bool,
) -> Result<InstallManifest> {
    // Reject self-repair / self-install where payload and destination are the same directory (P1-06)
    if payload.exists() && dest_dir.exists() {
        if let (Ok(cp), Ok(cd)) = (fs::canonicalize(payload), fs::canonicalize(dest_dir)) {
            if cp == cd {
                bail!("Payload source cannot be the same directory as the installation target");
            }
        }
    }

    let auto_sums = payload
        .is_dir()
        .then(|| payload.join("SHA256SUMS.txt"))
        .filter(|p| p.is_file());
    let expected_sums = match checksums_path.or(auto_sums.as_deref()) {
        Some(p) => Some(parse_checksum_manifest(p)?),
        None => None,
    };

    fs::create_dir_all(dest_dir).with_context(|| format!("create {}", dest_dir.display()))?;
    // Snapshot any existing verified installation into `.rollback/` atomically before mutating
    // files; propagate errors fail-closed instead of silently dropping rollback safety.
    snapshot_for_rollback(dest_dir)?;

    // P1-09: Extract/copy and SHA-256 verify ALL payload files inside an isolated staging
    // directory BEFORE modifying any live binary in `dest_dir`.
    let stage_dir = dest_dir.join(format!(".stage-{}", std::process::id()));
    if stage_dir.exists() {
        let _ = fs::remove_dir_all(&stage_dir);
    }
    fs::create_dir_all(&stage_dir)?;

    let stage_res = (|| -> Result<BTreeMap<String, String>> {
        let mut files = BTreeMap::new();
        if payload.is_file()
            && payload
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
        {
            const MAX_SINGLE_FILE_BYTES: u64 = 512 * 1024 * 1024;
            const MAX_TOTAL_EXTRACT_BYTES: u64 = 2 * 1024 * 1024 * 1024;
            let f = File::open(payload)?;
            let mut archive = zip::ZipArchive::new(f)?;
            let mut total_extracted: u64 = 0;
            for i in 0..archive.len() {
                let entry = archive.by_index(i)?;
                let Some(rel) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
                    bail!("Unsafe archive entry path rejected");
                };
                let key = rel.to_string_lossy().replace('\\', "/");
                if !is_safe_relative_path(&key) {
                    bail!("Unsafe archive entry rejected: {key}");
                }
                let out = stage_dir.join(&rel);
                if entry.is_dir() {
                    fs::create_dir_all(&out)?;
                } else {
                    // Fail closed on unlisted archive entries when a checksum manifest is supplied (DEF-SEC-006).
                    let expected_hash = if let Some(ref sums) = expected_sums {
                        let Some(exp) = sums.get(&key) else {
                            bail!("Unlisted archive entry blocked by checksum manifest: {key}");
                        };
                        Some(exp.as_str())
                    } else {
                        None
                    };
                    if let Some(parent) = out.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    let mut of = File::create(&out)?;
                    // P2-10: Cap each entry by min(single_file_limit, remaining_total) before copy.
                    let remaining = MAX_TOTAL_EXTRACT_BYTES.saturating_sub(total_extracted);
                    let entry_cap = MAX_SINGLE_FILE_BYTES.min(remaining);
                    let mut limited = entry.take(entry_cap.saturating_add(1));
                    let written = std::io::copy(&mut limited, &mut of)?;
                    if written > MAX_SINGLE_FILE_BYTES {
                        bail!("Archive entry `{key}` exceeds maximum single-file extraction limit");
                    }
                    total_extracted = total_extracted.saturating_add(written);
                    if total_extracted > MAX_TOTAL_EXTRACT_BYTES {
                        bail!("Archive exceeds maximum total decompression size limit");
                    }
                    let actual = sha256_file(&out)?;
                    if let Some(exp) = expected_hash {
                        if exp != actual {
                            bail!(
                                "Payload checksum mismatch for {key}: expected {exp}, got {actual}"
                            );
                        }
                    }
                    files.insert(key, actual);
                }
            }
        } else if payload.is_dir() {
            for &fname in PAYLOAD_FILES {
                let src = payload.join(fname);
                if src.is_file() {
                    // P1-08: Fail closed on unlisted directory payload binaries when checksums exist.
                    let expected_hash = if let Some(ref sums) = expected_sums {
                        let Some(exp) = sums.get(fname) else {
                            bail!("Unlisted payload file blocked by checksum manifest: {fname}");
                        };
                        Some(exp.as_str())
                    } else {
                        None
                    };
                    let dst = stage_dir.join(fname);
                    fs::copy(&src, &dst)
                        .with_context(|| format!("copy {} -> {}", src.display(), dst.display()))?;
                    let actual_staged = sha256_file(&dst)?;
                    if let Some(exp) = expected_hash {
                        if exp != actual_staged {
                            bail!("Payload checksum mismatch for {fname}: expected {exp}, got {actual_staged}");
                        }
                    }
                    files.insert(fname.to_string(), actual_staged);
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
        Ok(files)
    })();

    let files = match stage_res {
        Ok(f) => f,
        Err(e) => {
            let _ = fs::remove_dir_all(&stage_dir);
            return Err(e);
        }
    };

    // P1-09: Transactional commit with immediate pre-commit preservation for EVERY overwritten
    // file (including repair paths where `.rollback/` was not refreshed) + atomic manifest replace.
    let precommit_dir = dest_dir.join(format!(".precommit-{}", std::process::id()));
    if precommit_dir.exists() {
        let _ = fs::remove_dir_all(&precommit_dir);
    }
    fs::create_dir_all(&precommit_dir)?;

    let mut newly_created: Vec<PathBuf> = Vec::new();
    let mut backed_up: Vec<(PathBuf, PathBuf)> = Vec::new();
    let manifest = InstallManifest {
        app: APP_NAME.into(),
        version: APP_VERSION.into(),
        install_dir: dest_dir.to_string_lossy().into_owned(),
        portable,
        files: files.clone(),
    };
    let manifest_json = serde_json::to_string_pretty(&manifest)?;

    let commit_res: Result<()> = (|| {
        for rel in files.keys() {
            let src = stage_dir.join(rel);
            let dst = dest_dir.join(rel);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            if dst.exists() {
                let bak = precommit_dir.join(rel);
                if let Some(bp) = bak.parent() {
                    fs::create_dir_all(bp)?;
                }
                fs::copy(&dst, &bak)
                    .with_context(|| format!("preserve pre-commit backup for {rel}"))?;
                backed_up.push((bak, dst.clone()));
            } else {
                newly_created.push(dst.clone());
            }
            fs::copy(&src, &dst).with_context(|| format!("commit staged payload {rel}"))?;
        }
        if portable {
            let marker_path = dest_dir.join(".portable");
            if marker_path.exists() {
                let bak = precommit_dir.join(".portable");
                fs::copy(&marker_path, &bak)?;
                backed_up.push((bak, marker_path.clone()));
            } else {
                newly_created.push(marker_path.clone());
            }
            let mut marker = File::create(&marker_path)?;
            writeln!(marker, "AetherDroid Portable {APP_VERSION}")?;
        }
        let manifest_tmp = dest_dir.join(format!(".install_manifest.{}.tmp", std::process::id()));
        fs::write(&manifest_tmp, &manifest_json)?;
        let manifest_dst = dest_dir.join("install_manifest.json");
        replace_file_atomic(&manifest_tmp, &manifest_dst)?;
        Ok(())
    })();

    let _ = fs::remove_dir_all(&stage_dir);
    if let Err(commit_err) = commit_res {
        let mut restore_errs = Vec::new();
        for (bak, dst) in backed_up.iter().rev() {
            if let Err(e) = fs::copy(bak, dst) {
                restore_errs.push(format!("{}: {e}", dst.display()));
            }
        }
        let mut orphan_errs = Vec::new();
        for orphan in &newly_created {
            if let Err(e) = fs::remove_file(orphan) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    orphan_errs.push(format!("{}: {e}", orphan.display()));
                }
            }
        }
        // P1-09: Only remove `.precommit-<pid>` when every overwritten file was restored cleanly;
        // retain recovery copies and report their exact path if restoration failed.
        if !restore_errs.is_empty() || !orphan_errs.is_empty() {
            let retention_note = if restore_errs.is_empty() {
                let _ = fs::remove_dir_all(&precommit_dir);
                String::new()
            } else {
                format!("; recovery backups retained at {}", precommit_dir.display())
            };
            bail!(
                "Install commit failed ({commit_err}); rollback errors: [{}]; orphan cleanup errors: [{}]{retention_note}",
                restore_errs.join("; "),
                orphan_errs.join("; "),
            );
        }
        let _ = fs::remove_dir_all(&precommit_dir);
        return Err(commit_err);
    }
    let _ = fs::remove_dir_all(&precommit_dir);
    Ok(manifest)
}

fn replace_file_atomic(src: &Path, dst: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
        const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
        #[link(name = "kernel32")]
        extern "system" {
            fn MoveFileExW(src: *const u16, dst: *const u16, flags: u32) -> i32;
        }
        let s: Vec<u16> = src
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let d: Vec<u16> = dst
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let ok = unsafe {
            MoveFileExW(
                s.as_ptr(),
                d.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        fs::rename(src, dst)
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

    // Walk EVERY ancestor component up to `root_canon` using symlink_metadata so neither dangling
    // symlinks nor higher-level internal/external symlinks in the path chain can slip past.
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
        // Never overwrite an existing verified rollback snapshot with an empty manifest.
        return Ok(false);
    }

    // Stage into `.rollback.tmp` first, verify every manifest entry & SHA-256 checksum, then swap
    // via `.rollback.prev` so an existing `.rollback` is NEVER destroyed before the replacement
    // snapshot is completely staged, verified, and renamed into place.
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
            // Current installation is incomplete/damaged (e.g. during repair): preserve any
            // existing verified `.rollback/` untouched instead of replacing it with a broken copy.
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
            // Current installation fails integrity (repair path): never overwrite a good
            // `.rollback/` with corrupted binaries; leave previous snapshot intact.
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

    // Phase 1: Validate containment (including destination manifest), reject live & dangling
    // symlinks/junctions, and verify ALL SHA-256 checksums BEFORE modifying a single target file.
    let dst_manifest = install_dir.join("install_manifest.json");
    ensure_confined_non_symlink(&canon_root, &dst_manifest, "install_manifest.json")?;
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

    // Phase 2: All files verified -> copy into installation directory and restore manifest.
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
    ensure_confined_non_symlink(&canon_root, &dst_manifest, "install_manifest.json")?;
    fs::write(&dst_manifest, raw)?;
    Ok(restored)
}

#[derive(Debug, Clone, Serialize)]
pub struct PreflightReport {
    pub install_dir: String,
    pub data_dir: String,
    pub os_arch: String,
    pub free_disk_mb: Option<u64>,
    pub existing_instances_detected: usize,
    pub ffmpeg_detected: bool,
    pub adb_detected: bool,
    pub whpx_dll_present: bool,
    pub runtime_licensing_note: String,
}

fn probe_free_disk_mb(path: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn GetDiskFreeSpaceExW(
                lp_directory_name: *const u16,
                lp_free_bytes_available_to_caller: *mut u64,
                lp_total_number_of_bytes: *mut u64,
                lp_total_number_of_free_bytes: *mut u64,
            ) -> i32;
        }
        let mut target = path.to_path_buf();
        while !target.exists() {
            if !target.pop() {
                break;
            }
        }
        let wide: Vec<u16> = target
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut avail: u64 = 0;
        let mut total: u64 = 0;
        let mut free: u64 = 0;
        let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) };
        if ok != 0 {
            return Some(avail / (1024 * 1024));
        }
        None
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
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
    let ffmpeg_detected = Command::new("where")
        .arg("ffmpeg.exe")
        .output()
        .is_ok_and(|o| o.status.success());
    let adb_detected = Command::new("where")
        .arg("adb.exe")
        .output()
        .is_ok_and(|o| o.status.success())
        || Path::new(r"C:\Android\Sdk\platform-tools\adb.exe").is_file();
    let whpx_dll_present = Path::new(r"C:\Windows\System32\WinHvPlatform.dll").is_file();
    PreflightReport {
        install_dir: install_dir.to_string_lossy().into_owned(),
        data_dir: data_dir.to_string_lossy().into_owned(),
        os_arch: format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH),
        free_disk_mb: probe_free_disk_mb(data_dir).or_else(|| probe_free_disk_mb(install_dir)),
        existing_instances_detected,
        ffmpeg_detected,
        adb_detected,
        whpx_dll_present,
        runtime_licensing_note:
            "Installer distributes only Apache/MIT-cleared AetherDroid desktop/companion binaries; runtime binary bundling remains gated on Agent 1 provenance sign-off."
                .into(),
    }
}

pub fn verify_installation(install_dir: &Path) -> Result<usize> {
    let manifest_path = install_dir.join("install_manifest.json");
    let raw = fs::read_to_string(&manifest_path)
        .with_context(|| format!("read {}", manifest_path.display()))?;
    let manifest: InstallManifest = serde_json::from_str(&raw)?;
    for (rel, expected) in &manifest.files {
        let target = install_dir.join(rel);
        if !target.is_file() {
            bail!("Missing installed file: {}", target.display());
        }
        let actual = sha256_file(&target)?;
        if actual != *expected {
            bail!(
                "Checksum mismatch for {}: expected {}, got {}",
                rel,
                expected,
                actual
            );
        }
    }
    Ok(manifest.files.len())
}

pub fn uninstall_files(install_dir: &Path) -> Result<usize> {
    let manifest_path = install_dir.join("install_manifest.json");
    let canon_root = fs::canonicalize(install_dir)
        .with_context(|| format!("canonicalize {}", install_dir.display()))?;
    let mut removed = 0usize;
    let raw = fs::read_to_string(&manifest_path).with_context(|| {
        format!(
            "Refusing to uninstall without valid install_manifest.json in {}",
            install_dir.display()
        )
    })?;
    let manifest: InstallManifest = serde_json::from_str(&raw)
        .context("Refusing to uninstall: install_manifest.json is malformed")?;
    if manifest.app != APP_NAME {
        bail!(
            "Refusing to uninstall: manifest belongs to `{}` rather than `{APP_NAME}`",
            manifest.app
        );
    }
    for rel in manifest.files.keys() {
        if !is_safe_relative_path(rel) {
            bail!("Unsafe manifest path blocked during uninstall: {rel}");
        }
        let p = install_dir.join(rel);
        if p.exists() {
            let canon_target = fs::canonicalize(&p)?;
            if !canon_target.starts_with(&canon_root) {
                bail!("Manifest path escapes install directory: {rel}");
            }
            if canon_target.is_file() && fs::remove_file(&canon_target).is_ok() {
                removed += 1;
            }
        }
    }
    let _ = fs::remove_file(&manifest_path);
    let _ = fs::remove_file(install_dir.join(".portable"));
    let rb_dir = install_dir.join(".rollback");
    // P2-11: Verify `.rollback/install_manifest.json` parses as an AetherDroid manifest before deleting `.rollback`.
    if rb_dir.is_dir() {
        let rb_m = rb_dir.join("install_manifest.json");
        let is_ours = fs::read_to_string(&rb_m)
            .ok()
            .and_then(|s| serde_json::from_str::<InstallManifest>(&s).ok())
            .is_some_and(|m| m.app == APP_NAME);
        if is_ours {
            let _ = fs::remove_dir_all(&rb_dir);
        }
    }
    let _ = fs::remove_dir(install_dir);
    #[cfg(windows)]
    {
        // DEF-PKG-003: if AetherDroid-Setup.exe is running from inside `install_dir`, Windows
        // locks the running EXE; schedule a strictly scoped deferred self-delete + empty rmdir.
        if let Ok(cur_exe) = std::env::current_exe() {
            if let Ok(canon_exe) = fs::canonicalize(&cur_exe) {
                if canon_exe.starts_with(&canon_root) {
                    let exe_s = cur_exe.to_string_lossy().replace('"', "");
                    let dir_s = install_dir.to_string_lossy().replace('"', "");
                    let _ = Command::new("cmd.exe")
                        .args([
                            "/C",
                            &format!(
                                "ping 127.0.0.1 -n 2 >nul & del /f /q \"{exe_s}\" >nul 2>&1 & rmdir \"{dir_s}\" >nul 2>&1"
                            ),
                        ])
                        .spawn();
                }
            }
        }
    }
    Ok(removed)
}

#[cfg(windows)]
fn register_windows_uninstall(install_dir: &Path) {
    let exe = install_dir.join("AetherDroid.exe");
    let setup = install_dir.join("AetherDroid-Setup.exe");
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\AetherDroid";
    let uninst = format!(
        "\"{}\" uninstall --dir \"{}\"",
        setup.display(),
        install_dir.display()
    );
    let pairs = [
        ("DisplayName", APP_NAME),
        ("DisplayVersion", APP_VERSION),
        ("Publisher", "AetherDroid"),
        ("InstallLocation", install_dir.to_str().unwrap_or("")),
        ("DisplayIcon", exe.to_str().unwrap_or("")),
        ("UninstallString", &uninst),
    ];
    for (name, val) in pairs {
        let _ = Command::new("reg.exe")
            .args(["add", key, "/v", name, "/t", "REG_SZ", "/d", val, "/f"])
            .status();
    }
}

#[cfg(windows)]
fn unregister_windows_uninstall() {
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\AetherDroid";
    let _ = Command::new("reg.exe").args(["delete", key, "/f"]).status();
}

#[cfg(windows)]
fn create_windows_shortcuts(install_dir: &Path) {
    let exe = install_dir.join("AetherDroid.exe");
    if !exe.is_file() {
        return;
    }
    let script = format!(
        r#"$ws = New-Object -ComObject WScript.Shell
$desk = [Environment]::GetFolderPath('Desktop')
$sm = Join-Path ([Environment]::GetFolderPath('Programs')) 'AetherDroid'
New-Item -ItemType Directory -Force -Path $sm | Out-Null
foreach ($lnk in @((Join-Path $desk 'AetherDroid.lnk'), (Join-Path $sm 'AetherDroid.lnk'))) {{
    $s = $ws.CreateShortcut($lnk)
    $s.TargetPath = '{}'
    $s.WorkingDirectory = '{}'
    $s.Description = 'AetherDroid Android Emulator'
    $s.Save()
}}"#,
        exe.display().to_string().replace('\'', "''"),
        install_dir.display().to_string().replace('\'', "''"),
    );
    let _ = Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", &script])
        .status();
}

#[cfg(windows)]
fn remove_windows_shortcuts() {
    let script = r#"$desk = Join-Path ([Environment]::GetFolderPath('Desktop')) 'AetherDroid.lnk'
$sm = Join-Path ([Environment]::GetFolderPath('Programs')) 'AetherDroid'
if (Test-Path $desk) { Remove-Item $desk -Force }
if (Test-Path $sm) { Remove-Item $sm -Recurse -Force }"#;
    let _ = Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", script])
        .status();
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
            no_shortcuts,
            no_registry,
        } => {
            let dest = dir.unwrap_or_else(default_install_dir);
            let src = payload.unwrap_or_else(resolve_default_payload);
            let manifest = install_from_payload_checked(
                &src,
                &dest,
                portable,
                checksums.as_deref(),
                allow_partial,
            )?;
            if let Ok(cur) = std::env::current_exe() {
                let dst_setup = dest.join("AetherDroid-Setup.exe");
                if cur != dst_setup {
                    let _ = fs::copy(&cur, &dst_setup);
                }
            }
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
        } => {
            let dest = dir.unwrap_or_else(default_install_dir);
            let portable = dest.join(".portable").exists();
            let manifest = install_from_payload_checked(
                &payload,
                &dest,
                portable,
                checksums.as_deref(),
                false,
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
            // P2-12: Match daemon canonical ProjectDirs store (`%LOCALAPPDATA%\aetherdroid\AetherDroid\data`)
            // while falling back to legacy `%LOCALAPPDATA%\AetherDroid` if present.
            let data = data_dir.unwrap_or_else(|| {
                let local = std::env::var("LOCALAPPDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(|_| PathBuf::from("."));
                let canonical = local.join("aetherdroid").join(APP_NAME).join("data");
                let canonical_alt = local.join("aetherdroid").join(APP_NAME);
                let legacy = local.join(APP_NAME);
                if canonical.join("instances.json").is_file() {
                    canonical
                } else if canonical_alt.join("instances.json").is_file() {
                    canonical_alt
                } else if legacy.join("instances.json").is_file() {
                    legacy
                } else {
                    canonical
                }
            });
            let report = run_preflight(&dest, &data);
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Cmd::Uninstall {
            dir,
            no_registry,
            purge_data,
        } => {
            let dest = dir.unwrap_or_else(default_install_dir);
            let removed = uninstall_files(&dest)?;
            #[cfg(windows)]
            if !no_registry {
                unregister_windows_uninstall();
                remove_windows_shortcuts();
            }
            if purge_data {
                // DEF-PKG-004: purge BOTH canonical ProjectDirs (`%LOCALAPPDATA%\aetherdroid\AetherDroid`)
                // and legacy/UI-state (`%LOCALAPPDATA%\AetherDroid`) data directories.
                if let Ok(local) = std::env::var("LOCALAPPDATA") {
                    let local_path = PathBuf::from(local);
                    let _ = fs::remove_dir_all(local_path.join(APP_NAME));
                    let _ = fs::remove_dir_all(local_path.join("aetherdroid").join(APP_NAME));
                }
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

        // Repair restores clean checksum
        install_from_payload(payload_dir.path(), dest_dir.path(), true).unwrap();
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

        // Upgrade to v2 automatically snapshots v1 into `.rollback/`
        install_from_payload(v2_dir.path(), dest_dir.path(), true).unwrap();
        assert_eq!(
            fs::read(dest_dir.path().join("AetherDroid.exe")).unwrap(),
            b"gui-v2"
        );

        // If v2 is corrupted on disk, a snapshot attempt must return Ok(false) and preserve the
        // last verified v1 `.rollback/` untouched.
        fs::write(dest_dir.path().join("AetherDroid.exe"), b"corrupt-v2").unwrap();
        assert!(!snapshot_for_rollback(dest_dir.path()).unwrap());
        assert!(!dest_dir.path().join(".rollback.tmp").exists());

        // Rollback still restores verified v1 binaries & manifest
        let restored = rollback_installation(dest_dir.path()).unwrap();
        assert_eq!(restored, 2);
        assert_eq!(
            fs::read(dest_dir.path().join("AetherDroid.exe")).unwrap(),
            b"gui-v1"
        );
        assert_eq!(verify_installation(dest_dir.path()).unwrap(), 2);

        let pf = run_preflight(dest_dir.path(), dest_dir.path());
        assert_eq!(pf.existing_instances_detected, 0);
        #[cfg(windows)]
        assert!(pf.free_disk_mb.is_some());
    }

    #[test]
    fn reject_unlisted_zip_entry_when_checksums_provided() {
        let src = tempdir().unwrap();
        let dest = tempdir().unwrap();
        let zip_path = src.path().join("bundle.zip");
        let gui_bytes = b"verified-gui-bin";
        {
            let f = File::create(&zip_path).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            z.start_file("AetherDroid.exe", opts).unwrap();
            z.write_all(gui_bytes).unwrap();
            z.start_file("evil_unlisted.dll", opts).unwrap();
            z.write_all(b"tampered-unlisted-dll").unwrap();
            z.finish().unwrap();
        }
        let gui_hash = hex::encode(Sha256::digest(gui_bytes));
        let sums = src.path().join("SHA256SUMS.txt");
        fs::write(&sums, format!("{gui_hash}  AetherDroid.exe\n")).unwrap();

        let err = install_from_payload_checked(&zip_path, dest.path(), true, Some(&sums), true)
            .unwrap_err();
        assert!(
            err.to_string().contains("Unlisted archive entry blocked"),
            "unexpected error: {err}"
        );
        assert!(!dest.path().join("evil_unlisted.dll").exists());

        // P1-08 & P1-09: Directory payload with unlisted binary fails closed AND preserves live install
        let live_src = tempdir().unwrap();
        fs::write(live_src.path().join("AetherDroid.exe"), b"good-v1").unwrap();
        fs::write(live_src.path().join("aetherdroidd.exe"), b"good-d-v1").unwrap();
        install_from_payload(live_src.path(), dest.path(), true).unwrap();

        let bad_dir = tempdir().unwrap();
        fs::write(bad_dir.path().join("AetherDroid.exe"), b"v2-listed").unwrap();
        fs::write(
            bad_dir.path().join("aetherdroidd.exe"),
            b"v2-unlisted-tamper",
        )
        .unwrap();
        let listed_hash = hex::encode(Sha256::digest(b"v2-listed"));
        fs::write(
            bad_dir.path().join("SHA256SUMS.txt"),
            format!("{listed_hash}  AetherDroid.exe\n"),
        )
        .unwrap();
        assert!(
            install_from_payload_checked(bad_dir.path(), dest.path(), true, None, true).is_err()
        );
        // Existing live v1 binary MUST still be intact because verification ran in staging dir!
        assert_eq!(
            fs::read(dest.path().join("AetherDroid.exe")).unwrap(),
            b"good-v1"
        );
    }
}
