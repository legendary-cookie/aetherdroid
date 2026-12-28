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
        // Pre-validate every entry BEFORE writing any file to `dest_dir` (DEF-SEC-006):
        // fail closed on unsafe paths, symlinks, or unlisted entries when a checksum manifest is supplied!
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
        let mut extracted_files: Vec<PathBuf> = Vec::new();
        for i in 0..archive.len() {
            let entry = archive.by_index(i)?;
            let Some(rel) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
                continue;
            };
            let key = rel.to_string_lossy().replace('\\', "/");
            let out = dest_dir.join(&rel);
            if entry.is_dir() {
                fs::create_dir_all(&out)?;
            } else {
                if let Some(parent) = out.parent() {
                    fs::create_dir_all(parent)?;
                }
                let mut of = File::create(&out)?;
                let limit = MAX_ZIP_ENTRY_BYTES
                    .min(MAX_ZIP_TOTAL_BYTES.saturating_sub(total_written))
                    .saturating_add(1);
                let mut limited = entry.take(limit);
                let copied = std::io::copy(&mut limited, &mut of)?;
                drop(of);
                if copied > MAX_ZIP_ENTRY_BYTES
                    || total_written.saturating_add(copied) > MAX_ZIP_TOTAL_BYTES
                {
                    let _ = fs::remove_file(&out);
                    for p in &extracted_files {
                        let _ = fs::remove_file(p);
                    }
                    bail!("Archive decompression limit exceeded while extracting {key} (zip-bomb protection)");
                }
                total_written = total_written.saturating_add(copied);
                let actual = sha256_file(&out)?;
                if let Some(ref sums) = expected_sums {
                    let Some(exp) = sums.get(&key) else {
                        let _ = fs::remove_file(&out);
                        for p in &extracted_files {
                            let _ = fs::remove_file(p);
                        }
                        bail!("Unlisted archive entry `{key}` rejected");
                    };
                    if *exp != actual {
                        let _ = fs::remove_file(&out);
                        for p in &extracted_files {
                            let _ = fs::remove_file(p);
                        }
                        bail!("Payload checksum mismatch for {key}: expected {exp}, got {actual}");
                    }
                }
                extracted_files.push(out);
                files.insert(key, actual);
            }
        }
    } else if payload.is_dir() {
        for &fname in PAYLOAD_FILES {
            let src = payload.join(fname);
            if src.is_file() {
                let actual_src = sha256_file(&src)?;
                if let Some(ref sums) = expected_sums {
                    if let Some(exp) = sums.get(fname) {
                        if *exp != actual_src {
                            bail!("Payload checksum mismatch for {fname}: expected {exp}, got {actual_src}");
                        }
                    }
                }
                let dst = dest_dir.join(fname);
                fs::copy(&src, &dst)
                    .with_context(|| format!("copy {} -> {}", src.display(), dst.display()))?;
                files.insert(fname.to_string(), actual_src);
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

    if portable {
        let mut marker = File::create(dest_dir.join(".portable"))?;
        writeln!(marker, "AetherDroid Portable {APP_VERSION}")?;
    }

    let manifest = InstallManifest {
        app: APP_NAME.into(),
        version: APP_VERSION.into(),
        install_dir: dest_dir.to_string_lossy().into_owned(),
        portable,
        files,
    };
    fs::write(
        dest_dir.join("install_manifest.json"),
        serde_json::to_string_pretty(&manifest)?,
    )?;
    Ok(manifest)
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
    pub runtime_licensing_note: String,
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
        existing_instances_detected,
        ffmpeg_detected,
        adb_detected,
        whpx_dll_present,
        runtime_licensing_note:
            "Installer distributes only Apache/MIT-cleared AetherDroid desktop/companion binaries; public runtime binary redistribution remains on hold pending GPL-2.0-only/Apache-2.0 licensing resolution."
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
    if let Ok(raw) = fs::read_to_string(&manifest_path) {
        if let Ok(manifest) = serde_json::from_str::<InstallManifest>(&raw) {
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
        }
    }
    let _ = fs::remove_file(&manifest_path);
    let _ = fs::remove_file(install_dir.join(".portable"));
    let rb_dir = install_dir.join(".rollback");
    if ensure_confined_non_symlink(&canon_root, &rb_dir, ".rollback").is_ok() && rb_dir.is_dir() {
        let _ = fs::remove_dir_all(&rb_dir);
    }
    let _ = fs::remove_dir(install_dir);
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
            let mut manifest = install_from_payload_checked(
                &src,
                &dest,
                portable,
                checksums.as_deref(),
                allow_partial,
            )?;
            if let Ok(cur) = std::env::current_exe() {
                let dst_setup = dest.join("AetherDroid-Setup.exe");
                if cur != dst_setup && fs::copy(&cur, &dst_setup).is_ok() {
                    // Record installed setup binary in manifest so uninstall leaves zero leftovers (DEF-PKG-003).
                    if let Ok(sha) = sha256_file(&dst_setup) {
                        manifest
                            .files
                            .insert("AetherDroid-Setup.exe".to_string(), sha);
                        let _ = fs::write(
                            dest.join("install_manifest.json"),
                            serde_json::to_string_pretty(&manifest).unwrap_or_default(),
                        );
                    }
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
        } => {
            let dest = dir.unwrap_or_else(default_install_dir);
            let removed = uninstall_files(&dest)?;
            #[cfg(windows)]
            if !no_registry {
                unregister_windows_uninstall();
                remove_windows_shortcuts();
            }
            if purge_data {
                if let Ok(local) = std::env::var("LOCALAPPDATA") {
                    // Match `directories::ProjectDirs::from("dev", "aetherdroid", "AetherDroid")` (DEF-PKG-004)
                    let proj_root = PathBuf::from(&local).join("aetherdroid").join(APP_NAME);
                    if proj_root.exists() {
                        let _ = fs::remove_dir_all(&proj_root);
                    }
                    let legacy_root = PathBuf::from(&local).join(APP_NAME);
                    if legacy_root.exists() {
                        let _ = fs::remove_dir_all(&legacy_root);
                    }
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
}
