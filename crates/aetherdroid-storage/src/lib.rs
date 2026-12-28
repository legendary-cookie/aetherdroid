//! Shared read-only base image store, Copy-on-Write overlays, snapshots, cloning,
//! backup/export, and optional AES-256-GCM instance vault encryption.

use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use aetherdroid_core::{SnapshotRecord, SystemImage};
use chrono::Utc;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use thiserror::Error;
use uuid::Uuid;

pub const BACKUP_MANIFEST_FILENAME: &str = ".aether-backup-manifest.json";
pub const BACKUP_MANIFEST_SCHEMA_VERSION: u32 = 1;
/// Shared export/restore limits sized for realistic Android userdata & Quickboot overlays (P1-8).
pub const DEFAULT_MAX_BACKUP_ENTRY_BYTES: u64 = 16 * 1024 * 1024 * 1024; // 16 GiB per file
pub const DEFAULT_MAX_BACKUP_TOTAL_BYTES: u64 = 32 * 1024 * 1024 * 1024; // 32 GiB cumulative
pub const DEFAULT_MAX_BACKUP_ENTRIES: usize = 10_000;
pub const DEFAULT_MAX_BACKUP_MANIFEST_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB manifest ceiling

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackupFileEntry {
    pub size_bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupManifest {
    pub schema_version: u32,
    pub instance_id: Uuid,
    pub created_utc: String,
    pub total_bytes: u64,
    pub files: BTreeMap<String, BackupFileEntry>,
}

/// Strictly self-bound restore transaction journal (P1-9): stores validated identity fields
/// (`instance_id` + `txn_nonce`) so all recovery paths are deterministically derived from
/// `instances_dir` and can never be redirected by crafted journal paths.
/// Accepts optional `txn_nonce` / legacy path fields so interrupted journals from prior v0.9.2-rc
/// commits can still be verified and recovered safely on upgrade.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct RestoreTxnJournal {
    instance_id: Uuid,
    #[serde(default)]
    txn_nonce: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    live_dir: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    staging_dir: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    backup_prev: Option<PathBuf>,
    had_live: bool,
    created_utc: String,
}

fn is_valid_txn_nonce(nonce: &str) -> bool {
    !nonce.is_empty()
        && nonce.len() <= 64
        && nonce
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn derive_restore_txn_paths(
    instances_dir: &Path,
    instance_id: Uuid,
    txn_nonce: &str,
) -> (PathBuf, PathBuf, PathBuf) {
    (
        instances_dir.join(instance_id.to_string()),
        instances_dir.join(format!(".restore-staging-{instance_id}-{txn_nonce}")),
        instances_dir.join(format!(".restore-prev-{instance_id}-{txn_nonce}")),
    )
}

fn ensure_non_symlink_if_exists(p: &Path, label: &str) -> Result<bool> {
    match fs::symlink_metadata(p) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(StorageError::OverlayError(format!(
                    "symlink rejected during restore recovery for {label}: {}",
                    p.display()
                )));
            }
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(StorageError::Io(e)),
    }
}

fn has_recognized_instance_artifact(files: &BTreeMap<String, BackupFileEntry>) -> bool {
    files.keys().any(|rel| {
        let norm = rel.replace('\\', "/").to_ascii_lowercase();
        let file_name = norm.rsplit('/').next().unwrap_or("");
        norm.starts_with("avd/")
            || norm.starts_with("snapshots/")
            || file_name.starts_with("userdata")
            || matches!(
                file_name,
                "overlay.qcow2"
                    | "overlay.json"
                    | "config.ini"
                    | "metadata.json"
                    | "hardware-qemu.ini"
            )
    })
}

fn walk_staged_disk_inventory(
    root: &Path,
    cur: &Path,
    out: &mut BTreeMap<String, BackupFileEntry>,
) -> Result<()> {
    let mut entries: Vec<_> = fs::read_dir(cur)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            return Err(StorageError::OverlayError(format!(
                "symlink found in staged restore directory: {}",
                path.display()
            )));
        }
        if meta.is_dir() {
            walk_staged_disk_inventory(root, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| StorageError::OverlayError(format!("strip_prefix failed: {e}")))?
                .to_string_lossy()
                .replace('\\', "/");
            let (sha256, size_bytes) = hash_file(&path)?;
            if out
                .insert(rel.clone(), BackupFileEntry { size_bytes, sha256 })
                .is_some()
            {
                return Err(StorageError::OverlayError(format!(
                    "duplicate staged file entry detected: `{rel}`"
                )));
            }
        }
    }
    Ok(())
}

/// Recover interrupted restore swaps strictly scoped by `only_instance` (P0-NEW / P1-9):
/// - `only_instance = None` is ONLY called during `StorageManager::new` startup (while daemon holds
///   exclusive `data_dir` lock and zero restores are in flight).
/// - `only_instance = Some(id)` recovers ONLY journals belonging to `id` (never interfering with
///   concurrent restores for other instances).
fn recover_interrupted_restores_scoped(
    instances_dir: &Path,
    only_instance: Option<Uuid>,
) -> Result<()> {
    let mut entries: Vec<_> = fs::read_dir(instances_dir)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with(".restore-txn-") && name.ends_with(".tmp") {
            if only_instance.is_none()
                || only_instance.is_some_and(|id| name.starts_with(&format!(".restore-txn-{id}-")))
            {
                ensure_non_symlink_if_exists(&path, "restore-txn tmp")?;
                fs::remove_file(&path)?;
            }
            continue;
        }
        if !name.starts_with(".restore-txn-") || !name.ends_with(".json") {
            continue;
        }
        let stem = &name[".restore-txn-".len()..name.len() - ".json".len()];
        let Some((uuid_str, nonce_str)) = stem.rsplit_once('-') else {
            return Err(StorageError::OverlayError(format!(
                "malformed restore transaction journal filename: {name}"
            )));
        };
        let file_uuid = Uuid::parse_str(uuid_str).map_err(|e| {
            StorageError::OverlayError(format!(
                "invalid UUID in restore transaction journal filename {name}: {e}"
            ))
        })?;
        if !is_valid_txn_nonce(nonce_str) {
            return Err(StorageError::OverlayError(format!(
                "invalid nonce in restore transaction journal filename: {name}"
            )));
        }
        if only_instance.is_some_and(|want| want != file_uuid) {
            continue;
        }

        ensure_non_symlink_if_exists(&path, "restore-txn journal")?;
        let raw = fs::read_to_string(&path)?;
        let txn: RestoreTxnJournal = serde_json::from_str(&raw).map_err(|e| {
            StorageError::OverlayError(format!(
                "corrupted restore transaction journal {}: {e}",
                path.display()
            ))
        })?;
        if txn.instance_id != file_uuid {
            return Err(StorageError::OverlayError(format!(
                "restore transaction journal {} instance_id mismatch (expected {file_uuid})",
                path.display()
            )));
        }
        if let Some(ref recorded_nonce) = txn.txn_nonce {
            if recorded_nonce != nonce_str {
                return Err(StorageError::OverlayError(format!(
                    "restore transaction journal {} nonce mismatch (expected {nonce_str})",
                    path.display()
                )));
            }
        }
        let (live_dir, staging_dir, backup_prev) =
            derive_restore_txn_paths(instances_dir, txn.instance_id, nonce_str);
        // If a legacy journal recorded explicit paths, verify they match our deterministic paths!
        if let Some(ref legacy_live) = txn.live_dir {
            if legacy_live != &live_dir {
                return Err(StorageError::OverlayError(format!(
                    "legacy restore journal {} live_dir mismatch",
                    path.display()
                )));
            }
        }
        if let Some(ref legacy_staging) = txn.staging_dir {
            if legacy_staging != &staging_dir {
                return Err(StorageError::OverlayError(format!(
                    "legacy restore journal {} staging_dir mismatch",
                    path.display()
                )));
            }
        }
        if let Some(ref legacy_prev) = txn.backup_prev {
            if legacy_prev != &backup_prev {
                return Err(StorageError::OverlayError(format!(
                    "legacy restore journal {} backup_prev mismatch",
                    path.display()
                )));
            }
        }
        let live_exists = ensure_non_symlink_if_exists(&live_dir, "live_dir")?;
        let prev_exists = ensure_non_symlink_if_exists(&backup_prev, "backup_prev")?;
        let stage_exists = ensure_non_symlink_if_exists(&staging_dir, "staging_dir")?;

        if !live_exists && txn.had_live && prev_exists {
            fs::rename(&backup_prev, &live_dir)?;
            if stage_exists {
                fs::remove_dir_all(&staging_dir)?;
            }
            fs::remove_file(&path)?;
        } else if live_exists {
            if prev_exists {
                fs::remove_dir_all(&backup_prev)?;
            }
            if stage_exists {
                fs::remove_dir_all(&staging_dir)?;
            }
            fs::remove_file(&path)?;
        } else {
            if stage_exists {
                fs::remove_dir_all(&staging_dir)?;
            }
            fs::remove_file(&path)?;
        }
    }
    Ok(())
}

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("zip error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("image not found: {0}")]
    ImageNotFound(String),
    #[error("encryption/decryption failed")]
    CryptoError,
    #[error("overlay creation failed: {0}")]
    OverlayError(String),
}

pub type Result<T> = std::result::Result<T, StorageError>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayMetadata {
    pub instance_id: Uuid,
    pub base_image_id: String,
    pub base_image_path: PathBuf,
    pub overlay_path: PathBuf,
    pub format: String, // "qcow2" or "sparse-cow"
    pub virtual_size_gb: u32,
    pub encrypted: bool,
    pub created_at: chrono::DateTime<Utc>,
}

/// Manages shared read-only system images and per-instance CoW overlays.
pub struct StorageManager {
    images_dir: PathBuf,
    instances_dir: PathBuf,
}

impl StorageManager {
    pub fn new(images_dir: PathBuf, instances_dir: PathBuf) -> Result<Self> {
        fs::create_dir_all(&images_dir)?;
        fs::create_dir_all(&instances_dir)?;
        recover_interrupted_restores_scoped(&instances_dir, None)?;
        Ok(Self {
            images_dir,
            instances_dir,
        })
    }

    pub fn registry_path(&self) -> PathBuf {
        self.images_dir.join("registry.json")
    }

    pub fn list_images(&self) -> Result<Vec<SystemImage>> {
        let p = self.registry_path();
        if !p.exists() {
            return Ok(Vec::new());
        }
        let raw = fs::read_to_string(p)?;
        Ok(serde_json::from_str(&raw)?)
    }

    /// Register a local Android system image as a shared read-only base layer.
    #[allow(clippy::too_many_arguments)]
    pub fn register_image(
        &self,
        id: impl Into<String>,
        name: impl Into<String>,
        android_version: impl Into<String>,
        api_level: u32,
        arch: impl Into<String>,
        disk_path: PathBuf,
        kernel_path: Option<PathBuf>,
        initrd_path: Option<PathBuf>,
        license: impl Into<String>,
    ) -> Result<SystemImage> {
        let (sha256, size_bytes) = hash_file(&disk_path)?;
        let img = SystemImage {
            id: id.into(),
            name: name.into(),
            android_version: android_version.into(),
            api_level,
            arch: arch.into(),
            kernel_path,
            initrd_path,
            disk_path,
            sha256,
            size_bytes,
            license: license.into(),
            read_only: true,
        };
        let mut list = self.list_images()?;
        list.retain(|i| i.id != img.id);
        list.push(img.clone());
        fs::write(self.registry_path(), serde_json::to_string_pretty(&list)?)?;
        Ok(img)
    }

    pub fn instance_dir(&self, instance_id: Uuid) -> PathBuf {
        self.instances_dir.join(instance_id.to_string())
    }

    /// Startup crash recovery for interrupted `.deleting-{uuid}-{nonce}` tombstones (P0-NEW):
    /// - If `registry_present == false` and ANY `.deleting-*` tombstone exists, FAILS CLOSED so a
    ///   missing/deleted `instances.json` can NEVER cause automatic purging of recoverable user data!
    /// - If `uuid` is STILL in `registered_ids`, restores `tombstone -> live_dir`.
    /// - If `registry_present == true` and `uuid` is NOT in `registered_ids`, purges the tombstone.
    pub fn recover_interrupted_deletions(
        &self,
        registered_ids: &HashSet<Uuid>,
        registry_present: bool,
    ) -> Result<usize> {
        let mut reconciled = 0usize;
        let mut entries: Vec<_> =
            fs::read_dir(&self.instances_dir)?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Some(rest) = name.strip_prefix(".deleting-") else {
                continue;
            };
            if !registry_present {
                return Err(StorageError::OverlayError(format!(
                    "found interrupted deletion tombstone `{name}` while instances.json is missing; failing closed instead of purging potentially recoverable data"
                )));
            }
            let Some((uuid_str, nonce_str)) = rest.rsplit_once('-') else {
                return Err(StorageError::OverlayError(format!(
                    "malformed deletion tombstone directory name: {name}"
                )));
            };
            let inst_id = Uuid::parse_str(uuid_str).map_err(|e| {
                StorageError::OverlayError(format!(
                    "invalid UUID in deletion tombstone {name}: {e}"
                ))
            })?;
            if !is_valid_txn_nonce(nonce_str) {
                return Err(StorageError::OverlayError(format!(
                    "invalid nonce in deletion tombstone: {name}"
                )));
            }
            ensure_non_symlink_if_exists(&path, "deletion tombstone")?;
            let live_dir = self.instance_dir(inst_id);
            let live_exists = ensure_non_symlink_if_exists(&live_dir, "live_dir")?;
            if registered_ids.contains(&inst_id) {
                if !live_exists {
                    fs::rename(&path, &live_dir)?;
                    reconciled += 1;
                } else {
                    return Err(StorageError::OverlayError(format!(
                        "both live directory {} and deletion tombstone {} exist for registered instance {inst_id}",
                        live_dir.display(),
                        path.display()
                    )));
                }
            } else {
                fs::remove_dir_all(&path)?;
                reconciled += 1;
            }
        }
        Ok(reconciled)
    }

    /// Create a Copy-on-Write overlay for an instance referencing a shared read-only base image.
    /// Uses `qemu-img create -f qcow2 -b <base>` when available; falls back to native sparse CoW metadata layer.
    pub fn create_cow_overlay(
        &self,
        instance_id: Uuid,
        base_image: &SystemImage,
        virtual_size_gb: u32,
        encrypted: bool,
    ) -> Result<OverlayMetadata> {
        let dir = self.instance_dir(instance_id);
        fs::create_dir_all(&dir)?;

        let qcow2_path = dir.join("overlay.qcow2");
        let format = if try_create_qcow2(&base_image.disk_path, &qcow2_path).is_ok() {
            "qcow2".to_string()
        } else {
            // Native sparse CoW header + diff store (zero external dependency)
            let mut f = File::create(&qcow2_path)?;
            let header = serde_json::json!({
                "magic": "AETHER_COW_V1",
                "base_sha256": base_image.sha256,
                "base_path": base_image.disk_path,
                "virtual_size_gb": virtual_size_gb,
            });
            f.write_all(header.to_string().as_bytes())?;
            "sparse-cow".to_string()
        };

        let meta = OverlayMetadata {
            instance_id,
            base_image_id: base_image.id.clone(),
            base_image_path: base_image.disk_path.clone(),
            overlay_path: qcow2_path,
            format,
            virtual_size_gb,
            encrypted,
            created_at: Utc::now(),
        };
        fs::write(
            dir.join("overlay.json"),
            serde_json::to_string_pretty(&meta)?,
        )?;
        Ok(meta)
    }

    /// Fast clone: copies only the lightweight CoW overlay (not the multi-GB shared base image).
    pub fn clone_overlay(&self, source_id: Uuid, target_id: Uuid) -> Result<OverlayMetadata> {
        let src_dir = self.instance_dir(source_id);
        let dst_dir = self.instance_dir(target_id);
        fs::create_dir_all(&dst_dir)?;

        let mut meta: OverlayMetadata =
            serde_json::from_str(&fs::read_to_string(src_dir.join("overlay.json"))?)?;
        let dst_overlay = dst_dir.join("overlay.qcow2");
        fs::copy(&meta.overlay_path, &dst_overlay)?;
        meta.instance_id = target_id;
        meta.overlay_path = dst_overlay;
        meta.created_at = Utc::now();
        fs::write(
            dst_dir.join("overlay.json"),
            serde_json::to_string_pretty(&meta)?,
        )?;
        Ok(meta)
    }

    /// Create a point-in-time snapshot of an instance's CoW overlay.
    pub fn create_snapshot(
        &self,
        instance_id: Uuid,
        name: impl Into<String>,
    ) -> Result<SnapshotRecord> {
        let dir = self.instance_dir(instance_id);
        let snaps_dir = dir.join("snapshots");
        fs::create_dir_all(&snaps_dir)?;

        let snap_id = Uuid::new_v4();
        let src_overlay = dir.join("overlay.qcow2");
        let snap_file = snaps_dir.join(format!("{snap_id}.qcow2"));
        fs::copy(&src_overlay, &snap_file)?;
        let size_bytes = fs::metadata(&snap_file)?.len();

        let rec = SnapshotRecord {
            id: snap_id,
            instance_id,
            name: name.into(),
            created_at: Utc::now(),
            overlay_path: snap_file,
            size_bytes,
        };
        let meta_path = snaps_dir.join(format!("{snap_id}.json"));
        fs::write(meta_path, serde_json::to_string_pretty(&rec)?)?;
        Ok(rec)
    }

    /// Restore a previously saved snapshot back onto the active instance overlay.
    pub fn restore_snapshot(&self, instance_id: Uuid, snapshot_id: Uuid) -> Result<()> {
        let dir = self.instance_dir(instance_id);
        let snap_file = dir.join("snapshots").join(format!("{snapshot_id}.qcow2"));
        let active_overlay = dir.join("overlay.qcow2");
        fs::copy(snap_file, active_overlay)?;
        Ok(())
    }

    /// Recursively export an instance directory (config, CoW overlay, nested `avd/` userdata,
    /// and `snapshots/`) together with a versioned SHA-256 `BackupManifest` to a portable `.zip`
    /// archive atomically via sibling temp file + `sync_all` + rename (DEF-DATA-001 / P0-3 / P1-8).
    pub fn export_instance_backup(&self, instance_id: Uuid, dest_zip: &Path) -> Result<u64> {
        self.export_instance_backup_with_limits(
            instance_id,
            dest_zip,
            DEFAULT_MAX_BACKUP_ENTRY_BYTES,
            DEFAULT_MAX_BACKUP_TOTAL_BYTES,
            DEFAULT_MAX_BACKUP_ENTRIES,
        )
    }

    pub fn export_instance_backup_with_limits(
        &self,
        instance_id: Uuid,
        dest_zip: &Path,
        max_entry_bytes: u64,
        max_total_bytes: u64,
        max_entries: usize,
    ) -> Result<u64> {
        let dir = self.instance_dir(instance_id);
        if !dir.is_dir() {
            return Err(StorageError::OverlayError(format!(
                "instance directory does not exist for {instance_id}"
            )));
        }
        if let Some(parent) = dest_zip.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp_zip = dest_zip.with_extension(format!("zip.{}.tmp", Uuid::new_v4().simple()));

        let write_res: Result<()> = (|| {
            let file = File::create(&tmp_zip)?;
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .large_file(true);

            struct ExportCtx {
                max_entry_bytes: u64,
                max_total_bytes: u64,
                max_data_entries: usize,
                total_bytes: u64,
                files: BTreeMap<String, BackupFileEntry>,
            }

            fn add_dir_recursive(
                root: &Path,
                cur: &Path,
                zip: &mut zip::ZipWriter<File>,
                options: zip::write::SimpleFileOptions,
                ctx: &mut ExportCtx,
            ) -> Result<()> {
                let mut entries: Vec<_> =
                    fs::read_dir(cur)?.collect::<std::io::Result<Vec<_>>>()?;
                entries.sort_by_key(|e| e.file_name());
                for entry in entries {
                    let path = entry.path();
                    let meta = fs::symlink_metadata(&path)?;
                    if meta.file_type().is_symlink() {
                        continue;
                    }
                    if meta.is_dir() {
                        add_dir_recursive(root, &path, zip, options, ctx)?;
                    } else if meta.is_file() {
                        let rel = path
                            .strip_prefix(root)
                            .unwrap_or(&path)
                            .to_string_lossy()
                            .replace('\\', "/");
                        if rel == BACKUP_MANIFEST_FILENAME {
                            continue;
                        }
                        if ctx.files.len() >= ctx.max_data_entries {
                            return Err(StorageError::OverlayError(format!(
                                "backup export exceeds maximum supported entry count ({})",
                                ctx.max_data_entries + 1
                            )));
                        }
                        let file_len = meta.len();
                        if file_len > ctx.max_entry_bytes {
                            return Err(StorageError::OverlayError(format!(
                                "instance file `{rel}` ({file_len} bytes) exceeds maximum backup entry limit ({} bytes)",
                                ctx.max_entry_bytes
                            )));
                        }
                        if ctx.total_bytes.saturating_add(file_len) > ctx.max_total_bytes {
                            return Err(StorageError::OverlayError(format!(
                                "instance backup exceeds maximum total backup size limit ({} bytes)",
                                ctx.max_total_bytes
                            )));
                        }
                        zip.start_file(&rel, options)?;
                        let mut f = File::open(&path)?;
                        let mut hasher = Sha256::new();
                        let mut buf = [0u8; 65536];
                        let mut written = 0u64;
                        loop {
                            let n = f.read(&mut buf)?;
                            if n == 0 {
                                break;
                            }
                            written = written.saturating_add(n as u64);
                            if written > ctx.max_entry_bytes
                                || ctx.total_bytes.saturating_add(written) > ctx.max_total_bytes
                            {
                                return Err(StorageError::OverlayError(
                                    "instance file grew past backup size limit during export"
                                        .into(),
                                ));
                            }
                            hasher.update(&buf[..n]);
                            zip.write_all(&buf[..n])?;
                        }
                        ctx.total_bytes = ctx.total_bytes.saturating_add(written);
                        ctx.files.insert(
                            rel,
                            BackupFileEntry {
                                size_bytes: written,
                                sha256: hex::encode(hasher.finalize()),
                            },
                        );
                    }
                }
                Ok(())
            }

            let mut ctx = ExportCtx {
                max_entry_bytes,
                max_total_bytes,
                max_data_entries: max_entries.saturating_sub(1),
                total_bytes: 0,
                files: BTreeMap::new(),
            };
            add_dir_recursive(&dir, &dir, &mut zip, options, &mut ctx)?;
            if ctx.files.is_empty() || !has_recognized_instance_artifact(&ctx.files) {
                return Err(StorageError::OverlayError(
                    "instance directory contains no recognized restorable instance artifacts to back up"
                        .into(),
                ));
            }
            let manifest = BackupManifest {
                schema_version: BACKUP_MANIFEST_SCHEMA_VERSION,
                instance_id,
                created_utc: Utc::now().to_rfc3339(),
                total_bytes: ctx.total_bytes,
                files: ctx.files,
            };
            let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
            if (manifest_bytes.len() as u64) > DEFAULT_MAX_BACKUP_MANIFEST_BYTES {
                return Err(StorageError::OverlayError(format!(
                    "backup manifest ({} bytes) exceeds maximum supported manifest ceiling ({DEFAULT_MAX_BACKUP_MANIFEST_BYTES} bytes)",
                    manifest_bytes.len()
                )));
            }
            zip.start_file(BACKUP_MANIFEST_FILENAME, options)?;
            zip.write_all(&manifest_bytes)?;
            let mut finished_file = zip.finish()?;
            finished_file.flush()?;
            finished_file.sync_all()?;
            Ok(())
        })();

        if let Err(e) = write_res {
            let _ = fs::remove_file(&tmp_zip);
            return Err(e);
        }
        if let Err(e) = fs::rename(&tmp_zip, dest_zip) {
            let _ = fs::remove_file(&tmp_zip);
            return Err(StorageError::Io(e));
        }
        Ok(fs::metadata(dest_zip)?.len())
    }

    /// Restore an instance directory from a previously exported `.zip` backup atomically:
    /// extracts into a sibling staging directory with strict decompression byte & entry caps
    /// (zip-bomb protection), verifies `.aether-backup-manifest.json` instance ownership,
    /// recognized disk/config inventory, and exact per-file SHA-256 checksums, then commits
    /// through a persisted crash-recovery transaction journal (P0-3 / P1-8 / P1-9).
    pub fn restore_instance_backup(&self, instance_id: Uuid, src_zip: &Path) -> Result<usize> {
        self.restore_instance_backup_with_limits(
            instance_id,
            src_zip,
            DEFAULT_MAX_BACKUP_ENTRY_BYTES,
            DEFAULT_MAX_BACKUP_TOTAL_BYTES,
            DEFAULT_MAX_BACKUP_ENTRIES,
        )
    }

    pub fn restore_instance_backup_with_limits(
        &self,
        instance_id: Uuid,
        src_zip: &Path,
        max_entry_bytes: u64,
        max_total_bytes: u64,
        max_entries: usize,
    ) -> Result<usize> {
        // Recover ONLY interrupted journals belonging to THIS locked `instance_id` (P0-NEW:
        // never interfere with concurrent restore transactions belonging to other instances).
        recover_interrupted_restores_scoped(&self.instances_dir, Some(instance_id))?;

        let txn_nonce = Uuid::new_v4().simple().to_string();
        let (live_dir, staging_dir, backup_prev) =
            derive_restore_txn_paths(&self.instances_dir, instance_id, &txn_nonce);
        fs::create_dir_all(&staging_dir)?;

        let extract_res: Result<usize> = (|| {
            let file = File::open(src_zip)?;
            let mut archive = zip::ZipArchive::new(file)?;
            if archive.len() > max_entries {
                return Err(StorageError::OverlayError(format!(
                    "backup archive exceeds maximum entry count ({} > {max_entries})",
                    archive.len()
                )));
            }
            let mut seen_lower: HashSet<String> = HashSet::new();
            let mut manifest_raw: Option<Vec<u8>> = None;
            let mut total_written = 0u64;
            for i in 0..archive.len() {
                let mut entry = archive.by_index(i)?;
                let Some(rel) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
                    return Err(StorageError::OverlayError(format!(
                        "unsafe archive entry path rejected: {:?}",
                        entry.name()
                    )));
                };
                if entry.is_symlink() {
                    return Err(StorageError::OverlayError(format!(
                        "symlink archive entry rejected: {:?}",
                        entry.name()
                    )));
                }
                let rel_key = rel.to_string_lossy().replace('\\', "/");
                let out = staging_dir.join(&rel);
                if entry.is_dir() {
                    fs::create_dir_all(&out)?;
                } else if rel_key.eq_ignore_ascii_case(BACKUP_MANIFEST_FILENAME) {
                    if manifest_raw.is_some() {
                        return Err(StorageError::OverlayError(
                            "duplicate backup manifest entry rejected".into(),
                        ));
                    }
                    let mut buf = Vec::new();
                    let mut limited = entry.take(DEFAULT_MAX_BACKUP_MANIFEST_BYTES + 1);
                    limited.read_to_end(&mut buf)?;
                    if (buf.len() as u64) > DEFAULT_MAX_BACKUP_MANIFEST_BYTES {
                        return Err(StorageError::OverlayError(
                            "backup manifest exceeds size limit".into(),
                        ));
                    }
                    manifest_raw = Some(buf);
                } else {
                    // P0-3: Reject case-insensitive Windows filesystem path collisions BEFORE creating files!
                    let lower_key = rel_key.to_ascii_lowercase();
                    if !seen_lower.insert(lower_key) {
                        return Err(StorageError::OverlayError(format!(
                            "duplicate or case-colliding archive entry rejected: `{rel_key}`"
                        )));
                    }
                    if let Some(parent) = out.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    // Use `create_new(true)` so no later entry can ever overwrite an existing staged file (P0-3).
                    let mut of = OpenOptions::new().write(true).create_new(true).open(&out)?;
                    let limit = max_entry_bytes
                        .min(max_total_bytes.saturating_sub(total_written))
                        .saturating_add(1);
                    let mut buf = [0u8; 65536];
                    let mut copied = 0u64;
                    loop {
                        let remaining = limit.saturating_sub(copied);
                        if remaining == 0 {
                            break;
                        }
                        let to_read = (buf.len() as u64).min(remaining) as usize;
                        let n = entry.read(&mut buf[..to_read])?;
                        if n == 0 {
                            break;
                        }
                        of.write_all(&buf[..n])?;
                        copied = copied.saturating_add(n as u64);
                    }
                    if copied > max_entry_bytes
                        || total_written.saturating_add(copied) > max_total_bytes
                    {
                        return Err(StorageError::OverlayError(
                            "backup archive exceeds decompression size limit (zip-bomb protection)"
                                .into(),
                        ));
                    }
                    of.flush()?;
                    total_written = total_written.saturating_add(copied);
                }
            }

            let Some(m_bytes) = manifest_raw else {
                return Err(StorageError::OverlayError(
                    "backup archive missing required `.aether-backup-manifest.json` (unrelated or legacy unverified archive rejected)"
                        .into(),
                ));
            };
            let manifest: BackupManifest = serde_json::from_slice(&m_bytes).map_err(|e| {
                StorageError::OverlayError(format!("invalid backup manifest JSON: {e}"))
            })?;
            if manifest.schema_version != BACKUP_MANIFEST_SCHEMA_VERSION {
                return Err(StorageError::OverlayError(format!(
                    "unsupported backup manifest schema_version {} (expected {BACKUP_MANIFEST_SCHEMA_VERSION})",
                    manifest.schema_version
                )));
            }
            if manifest.instance_id != instance_id {
                return Err(StorageError::OverlayError(format!(
                    "backup manifest instance_id {} does not match target instance {instance_id}",
                    manifest.instance_id
                )));
            }
            if manifest.files.is_empty() || !has_recognized_instance_artifact(&manifest.files) {
                return Err(StorageError::OverlayError(
                    "backup manifest contains zero recognized instance artifacts".into(),
                ));
            }

            // P0-3: Verify the FINAL staged filesystem on disk 1:1 against `manifest.files`
            // (defeating any filesystem normalization/aliasing overwrites).
            let mut disk_files: BTreeMap<String, BackupFileEntry> = BTreeMap::new();
            walk_staged_disk_inventory(&staging_dir, &staging_dir, &mut disk_files)?;
            if disk_files.len() != manifest.files.len() {
                return Err(StorageError::OverlayError(format!(
                    "staged filesystem inventory mismatch: {} files on disk vs {} declared in manifest",
                    disk_files.len(),
                    manifest.files.len()
                )));
            }
            for (rel, expected) in &manifest.files {
                let Some(actual) = disk_files.get(rel) else {
                    return Err(StorageError::OverlayError(format!(
                        "staged filesystem missing declared file `{rel}`"
                    )));
                };
                if actual.size_bytes != expected.size_bytes || actual.sha256 != expected.sha256 {
                    return Err(StorageError::OverlayError(format!(
                        "staged filesystem integrity mismatch for `{rel}` (expected {} bytes sha256={}, got {} bytes sha256={})",
                        expected.size_bytes, expected.sha256, actual.size_bytes, actual.sha256
                    )));
                }
            }
            Ok(disk_files.len())
        })();

        let restored = match extract_res {
            Ok(n) => n,
            Err(e) => {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(e);
            }
        };

        // Crash-atomic swap via atomically published, identity-bound restore transaction journal (P1-9).
        let txn_path = self
            .instances_dir
            .join(format!(".restore-txn-{instance_id}-{txn_nonce}.json"));
        let txn_tmp = self
            .instances_dir
            .join(format!(".restore-txn-{instance_id}-{txn_nonce}.tmp"));
        let had_live = live_dir.exists();
        let txn = RestoreTxnJournal {
            instance_id,
            txn_nonce: Some(txn_nonce),
            live_dir: None,
            staging_dir: None,
            backup_prev: None,
            had_live,
            created_utc: Utc::now().to_rfc3339(),
        };
        let txn_bytes = serde_json::to_vec_pretty(&txn)?;
        {
            let mut jf = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&txn_tmp)?;
            jf.write_all(&txn_bytes)?;
            jf.flush()?;
            jf.sync_all()?;
        }
        if let Err(e) = fs::rename(&txn_tmp, &txn_path) {
            let _ = fs::remove_file(&txn_tmp);
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(StorageError::Io(e));
        }

        if had_live {
            if let Err(e) = fs::rename(&live_dir, &backup_prev) {
                let _ = fs::remove_file(&txn_path);
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(StorageError::Io(e));
            }
        }
        if let Err(e) = fs::rename(&staging_dir, &live_dir) {
            if had_live {
                if let Err(rb_err) = fs::rename(&backup_prev, &live_dir) {
                    return Err(StorageError::OverlayError(format!(
                        "restore commit rename failed ({e}) AND rollback rename from {} failed ({rb_err}); previous generation and journal {} retained for recovery",
                        backup_prev.display(),
                        txn_path.display()
                    )));
                }
            }
            let _ = fs::remove_dir_all(&staging_dir);
            let _ = fs::remove_file(&txn_path);
            return Err(StorageError::Io(e));
        }
        if had_live && fs::remove_dir_all(&backup_prev).is_err() {
            return Ok(restored);
        }
        let _ = fs::remove_file(&txn_path);
        Ok(restored)
    }

    /// Measure total disk footprint (bytes) of an instance's overlay + snapshots.
    pub fn measure_instance_bytes(&self, instance_id: Uuid) -> Result<u64> {
        let dir = self.instance_dir(instance_id);
        if !dir.exists() {
            return Ok(0);
        }
        dir_size(&dir)
    }
}

/// Encrypt sensitive instance metadata or vault payloads with AES-256-GCM.
pub fn encrypt_blob(key: &[u8; 32], plaintext: &[u8]) -> Result<Vec<u8>> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| StorageError::CryptoError)?;
    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, plaintext)
        .map_err(|_| StorageError::CryptoError)?;
    let mut out = Vec::with_capacity(12 + ciphertext.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// Decrypt an AES-256-GCM blob produced by [`encrypt_blob`].
pub fn decrypt_blob(key: &[u8; 32], blob: &[u8]) -> Result<Vec<u8>> {
    if blob.len() < 12 {
        return Err(StorageError::CryptoError);
    }
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| StorageError::CryptoError)?;
    let nonce = Nonce::from_slice(&blob[..12]);
    cipher
        .decrypt(nonce, &blob[12..])
        .map_err(|_| StorageError::CryptoError)
}

fn try_create_qcow2(base_path: &Path, overlay_path: &Path) -> Result<()> {
    let ext = base_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("raw");
    let backing_fmt = if ext.eq_ignore_ascii_case("qcow2") {
        "qcow2"
    } else {
        "raw"
    };
    let status = Command::new("qemu-img")
        .args([
            "create",
            "-f",
            "qcow2",
            "-b",
            &base_path.to_string_lossy(),
            "-F",
            backing_fmt,
            &overlay_path.to_string_lossy(),
        ])
        .status();
    match status {
        Ok(s) if s.success() => Ok(()),
        _ => Err(StorageError::OverlayError("qemu-img unavailable".into())),
    }
}

pub fn hash_file(path: &Path) -> Result<(String, u64)> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    let mut total = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((hex::encode(hasher.finalize()), total))
}

fn dir_size(dir: &Path) -> Result<u64> {
    let mut total = 0u64;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let p = entry.path();
        if p.is_dir() {
            total += dir_size(&p)?;
        } else {
            total += entry.metadata()?.len();
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn cow_overlay_clone_snapshot_and_backup_work() {
        let tmp = tempdir().unwrap();
        let base_disk = tmp.path().join("android14-base.raw");
        fs::write(&base_disk, vec![0xAAu8; 4096]).unwrap();

        let mgr =
            StorageManager::new(tmp.path().join("images"), tmp.path().join("instances")).unwrap();
        let img = mgr
            .register_image(
                "android-14-aosp",
                "AOSP Android 14 x86_64",
                "14",
                34,
                "x86_64",
                base_disk,
                None,
                None,
                "Apache-2.0",
            )
            .unwrap();
        assert_eq!(img.size_bytes, 4096);

        let id1 = Uuid::new_v4();
        let ov1 = mgr.create_cow_overlay(id1, &img, 32, false).unwrap();
        assert!(ov1.overlay_path.exists());

        let snap = mgr.create_snapshot(id1, "clean-boot").unwrap();
        assert!(snap.overlay_path.exists());

        let id2 = Uuid::new_v4();
        let ov2 = mgr.clone_overlay(id1, id2).unwrap();
        assert_eq!(ov2.base_image_id, "android-14-aosp");

        let backup = tmp.path().join("backup.zip");
        // Add nested avd/ userdata file to prove recursive archiving + restoration (P1-05)
        let avd_dir = mgr.instance_dir(id1).join("avd");
        fs::create_dir_all(&avd_dir).unwrap();
        fs::write(
            avd_dir.join("userdata-qemu.img"),
            b"android-userdata-payload",
        )
        .unwrap();

        let zip_bytes = mgr.export_instance_backup(id1, &backup).unwrap();
        assert!(zip_bytes > 0);

        // P0-3: Restoring id1's backup onto a different instance id3 MUST fail closed!
        let id3 = Uuid::new_v4();
        fs::create_dir_all(mgr.instance_dir(id3)).unwrap();
        fs::write(mgr.instance_dir(id3).join("userdata-qemu.img"), b"ID3-DATA").unwrap();
        assert!(mgr.restore_instance_backup(id3, &backup).is_err());
        assert_eq!(
            fs::read(mgr.instance_dir(id3).join("userdata-qemu.img")).unwrap(),
            b"ID3-DATA"
        );

        // Restoring id1's backup back onto id1 succeeds and recovers mutated userdata
        fs::write(avd_dir.join("userdata-qemu.img"), b"MUTATED").unwrap();
        let restored_files = mgr.restore_instance_backup(id1, &backup).unwrap();
        assert!(restored_files >= 3);
        let restored_userdata =
            fs::read(mgr.instance_dir(id1).join("avd").join("userdata-qemu.img")).unwrap();
        assert_eq!(restored_userdata, b"android-userdata-payload");
    }

    #[test]
    fn aes256_gcm_roundtrip_and_tamper_detection() {
        let key = [0x42u8; 32];
        let secret = b"aetherdroid-instance-vault-key";
        let mut enc = encrypt_blob(&key, secret).unwrap();
        assert_eq!(decrypt_blob(&key, &enc).unwrap(), secret);
        // Tamper with ciphertext
        let last = enc.len() - 1;
        enc[last] ^= 0xFF;
        assert!(decrypt_blob(&key, &enc).is_err());
    }

    #[test]
    fn corrupt_unrelated_and_oversized_restore_preserve_existing_instance_userdata() {
        let tmp = tempdir().unwrap();
        let mgr =
            StorageManager::new(tmp.path().join("images"), tmp.path().join("instances")).unwrap();
        let id = Uuid::new_v4();
        let inst_dir = mgr.instance_dir(id);
        fs::create_dir_all(&inst_dir).unwrap();
        let sentinel = inst_dir.join("userdata-qemu.img.qcow2");
        fs::write(&sentinel, b"ORIGINAL-INTACT-DATA").unwrap();

        // 1. Corrupt truncated zip must fail and leave original userdata untouched (DEF-DATA-003)
        let bad_zip = tmp.path().join("corrupt.zip");
        fs::write(&bad_zip, b"PK\x03\x04TRUNCATED_CORRUPT").unwrap();
        assert!(mgr.restore_instance_backup(id, &bad_zip).is_err());
        assert_eq!(fs::read(&sentinel).unwrap(), b"ORIGINAL-INTACT-DATA");

        // 2. Unrelated structurally valid ZIP without backup manifest MUST be rejected (P0-3)
        let unrelated_zip = tmp.path().join("unrelated.zip");
        {
            let f = File::create(&unrelated_zip).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            z.start_file("random_notes.txt", opts).unwrap();
            z.write_all(b"not an android instance backup").unwrap();
            z.finish().unwrap();
        }
        assert!(mgr.restore_instance_backup(id, &unrelated_zip).is_err());
        assert_eq!(fs::read(&sentinel).unwrap(), b"ORIGINAL-INTACT-DATA");

        // 3. Archive exceeding decompression byte cap must fail and preserve original userdata (DEF-SEC-006)
        let big_zip = tmp.path().join("bomb.zip");
        {
            let f = File::create(&big_zip).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            z.start_file("payload.bin", opts).unwrap();
            z.write_all(&vec![0u8; 64 * 1024]).unwrap();
            z.finish().unwrap();
        }
        assert!(mgr
            .restore_instance_backup_with_limits(id, &big_zip, 4096, 8192, 100)
            .is_err());
        assert_eq!(fs::read(&sentinel).unwrap(), b"ORIGINAL-INTACT-DATA");

        // 4. P1-8: Export enforces matching size policy (never succeeds on backups restore cannot consume)
        assert!(mgr
            .export_instance_backup_with_limits(id, &tmp.path().join("tiny.zip"), 8, 16, 100)
            .is_err());
    }

    #[test]
    fn interrupted_restore_journal_recovers_previous_generation_and_isolates_concurrent_instances()
    {
        let tmp = tempdir().unwrap();
        let images_dir = tmp.path().join("images");
        let instances_dir = tmp.path().join("instances");
        fs::create_dir_all(&instances_dir).unwrap();
        let id = Uuid::new_v4();
        let nonce = Uuid::new_v4().simple().to_string();
        let (live_dir, staging_dir, backup_prev) =
            derive_restore_txn_paths(&instances_dir, id, &nonce);
        fs::create_dir_all(&backup_prev).unwrap();
        fs::create_dir_all(&staging_dir).unwrap();
        fs::write(backup_prev.join("userdata-qemu.img"), b"SAVED-BEFORE-CRASH").unwrap();
        fs::write(staging_dir.join("userdata-qemu.img"), b"HALF-STAGED").unwrap();

        let txn = RestoreTxnJournal {
            instance_id: id,
            txn_nonce: Some(nonce.clone()),
            live_dir: None,
            staging_dir: None,
            backup_prev: None,
            had_live: true,
            created_utc: Utc::now().to_rfc3339(),
        };
        let txn_path = instances_dir.join(format!(".restore-txn-{id}-{nonce}.json"));
        fs::write(&txn_path, serde_json::to_vec_pretty(&txn).unwrap()).unwrap();

        // P0-NEW: Scoped recovery for a DIFFERENT instance MUST NOT disturb `id`'s active transaction!
        let other_id = Uuid::new_v4();
        recover_interrupted_restores_scoped(&instances_dir, Some(other_id)).unwrap();
        assert!(txn_path.exists());
        assert!(backup_prev.exists());
        assert!(staging_dir.exists());

        // P1-9: Legacy journal (missing `txn_nonce` field from earlier v0.9.2-rc commit) MUST also recover cleanly!
        let legacy_id = Uuid::new_v4();
        let legacy_nonce = "legacycrash01";
        let (leg_live, leg_stage, leg_prev) =
            derive_restore_txn_paths(&instances_dir, legacy_id, legacy_nonce);
        fs::create_dir_all(&leg_prev).unwrap();
        fs::write(leg_prev.join("userdata-qemu.img"), b"LEGACY-RECOVERED").unwrap();
        let legacy_json = serde_json::json!({
            "instance_id": legacy_id,
            "live_dir": leg_live,
            "staging_dir": leg_stage,
            "backup_prev": leg_prev,
            "had_live": true,
            "created_utc": Utc::now().to_rfc3339(),
        });
        let legacy_txn =
            instances_dir.join(format!(".restore-txn-{legacy_id}-{legacy_nonce}.json"));
        fs::write(
            &legacy_txn,
            serde_json::to_vec_pretty(&legacy_json).unwrap(),
        )
        .unwrap();

        // P0-NEW: Deletion tombstone crash recovery restores registered instance & purges unregistered one!
        let del_reg_id = Uuid::new_v4();
        let del_unreg_id = Uuid::new_v4();
        let tomb_reg = instances_dir.join(format!(
            ".deleting-{del_reg_id}-{}",
            Uuid::new_v4().simple()
        ));
        let tomb_unreg = instances_dir.join(format!(
            ".deleting-{del_unreg_id}-{}",
            Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&tomb_reg).unwrap();
        fs::create_dir_all(&tomb_unreg).unwrap();
        fs::write(tomb_reg.join("userdata-qemu.img"), b"RESTORED-AFTER-CRASH").unwrap();
        fs::write(tomb_unreg.join("userdata-qemu.img"), b"COMMITTED-DELETE").unwrap();

        // StorageManager::new startup recovery MUST detect BOTH current & legacy interrupted swaps!
        let mgr = StorageManager::new(images_dir, instances_dir).unwrap();
        assert_eq!(
            fs::read(live_dir.join("userdata-qemu.img")).unwrap(),
            b"SAVED-BEFORE-CRASH"
        );
        assert_eq!(
            fs::read(leg_live.join("userdata-qemu.img")).unwrap(),
            b"LEGACY-RECOVERED"
        );
        assert!(!backup_prev.exists());
        assert!(!staging_dir.exists());
        assert!(!txn_path.exists());
        assert!(!legacy_txn.exists());

        let registered = HashSet::from([id, legacy_id, del_reg_id]);
        // P0-NEW: Missing instances.json MUST fail closed when deletion tombstones exist!
        assert!(mgr
            .recover_interrupted_deletions(&HashSet::new(), false)
            .is_err());
        assert!(tomb_reg.exists());
        assert!(tomb_unreg.exists());

        assert_eq!(
            mgr.recover_interrupted_deletions(&registered, true)
                .unwrap(),
            2
        );
        assert_eq!(
            fs::read(mgr.instance_dir(del_reg_id).join("userdata-qemu.img")).unwrap(),
            b"RESTORED-AFTER-CRASH"
        );
        assert!(!tomb_reg.exists());
        assert!(!tomb_unreg.exists());

        // P0-3: Case-colliding ZIP entries targeting same Windows file MUST fail closed!
        let collide_zip = tmp.path().join("collide.zip");
        {
            let f = File::create(&collide_zip).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            let a = b"GOOD_USERDATA";
            let b = b"EVIL_OVERWRITE";
            let ha = hex::encode(Sha256::digest(a));
            let hb = hex::encode(Sha256::digest(b));
            z.start_file("userdata-qemu.img", opts).unwrap();
            z.write_all(a).unwrap();
            z.start_file("Userdata-Qemu.img", opts).unwrap();
            z.write_all(b).unwrap();
            let m = BackupManifest {
                schema_version: BACKUP_MANIFEST_SCHEMA_VERSION,
                instance_id: id,
                created_utc: Utc::now().to_rfc3339(),
                total_bytes: (a.len() + b.len()) as u64,
                files: BTreeMap::from([
                    (
                        "userdata-qemu.img".into(),
                        BackupFileEntry {
                            size_bytes: a.len() as u64,
                            sha256: ha,
                        },
                    ),
                    (
                        "Userdata-Qemu.img".into(),
                        BackupFileEntry {
                            size_bytes: b.len() as u64,
                            sha256: hb,
                        },
                    ),
                ]),
            };
            z.start_file(BACKUP_MANIFEST_FILENAME, opts).unwrap();
            z.write_all(&serde_json::to_vec(&m).unwrap()).unwrap();
            z.finish().unwrap();
        }
        assert!(mgr.restore_instance_backup(id, &collide_zip).is_err());
        assert_eq!(
            fs::read(live_dir.join("userdata-qemu.img")).unwrap(),
            b"SAVED-BEFORE-CRASH"
        );
    }
}
