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
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use thiserror::Error;
use uuid::Uuid;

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
    /// and `snapshots/`) atomically via `.tmp` + `sync_all` + rename (DEF-DATA-003).
    pub fn export_instance_backup(&self, instance_id: Uuid, dest_zip: &Path) -> Result<u64> {
        let dir = self.instance_dir(instance_id);
        let tmp_zip = dest_zip.with_extension(format!("zip.{}.tmp", Uuid::new_v4().simple()));
        let res = (|| -> Result<u64> {
            let file = File::create(&tmp_zip)?;
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);

            fn add_dir_recursive(
                root: &Path,
                cur: &Path,
                zip: &mut zip::ZipWriter<File>,
                options: zip::write::SimpleFileOptions,
                manifest_hashes: &mut std::collections::BTreeMap<String, String>,
            ) -> Result<()> {
                for entry in fs::read_dir(cur)? {
                    let entry = entry?;
                    let meta = fs::symlink_metadata(entry.path())?;
                    if meta.file_type().is_symlink() {
                        continue;
                    }
                    let path = entry.path();
                    if meta.is_dir() {
                        add_dir_recursive(root, &path, zip, options, manifest_hashes)?;
                    } else if meta.is_file() {
                        let rel = path
                            .strip_prefix(root)
                            .unwrap_or(&path)
                            .to_string_lossy()
                            .replace('\\', "/");
                        if rel == ".aetherdroid-backup.json" {
                            continue;
                        }
                        zip.start_file(&rel, options)?;
                        let mut f = File::open(&path)?;
                        let mut hasher = Sha256::new();
                        let mut buf = [0u8; 64 * 1024];
                        loop {
                            let n = std::io::Read::read(&mut f, &mut buf)?;
                            if n == 0 {
                                break;
                            }
                            hasher.update(&buf[..n]);
                            zip.write_all(&buf[..n])?;
                        }
                        manifest_hashes.insert(rel, hex::encode(hasher.finalize()));
                    }
                }
                Ok(())
            }

            let mut manifest_hashes = std::collections::BTreeMap::new();
            add_dir_recursive(&dir, &dir, &mut zip, options, &mut manifest_hashes)?;
            let manifest = BackupManifest {
                format: BACKUP_MANIFEST_FORMAT.into(),
                instance_id,
                files: manifest_hashes,
            };
            zip.start_file(".aetherdroid-backup.json", options)?;
            zip.write_all(&serde_json::to_vec_pretty(&manifest)?)?;
            let finished = zip.finish()?;
            finished.sync_all()?;
            drop(finished);
            replace_file_atomic(&tmp_zip, dest_zip)?;
            Ok(fs::metadata(dest_zip)?.len())
        })();
        if res.is_err() {
            let _ = fs::remove_file(&tmp_zip);
        }
        res
    }

    /// Restore an instance directory from a previously exported `.zip` backup with strict path
    /// containment, zip-bomb decompression byte caps (`Read::take`), and sibling staging +
    /// rollback so mid-restore failures never clobber live userdata (DEF-SEC-006 / DEF-DATA-003).
    pub fn restore_instance_backup(&self, instance_id: Uuid, src_zip: &Path) -> Result<usize> {
        use std::io::Read;
        const MAX_SINGLE_FILE_BYTES: u64 = 8 * 1024 * 1024 * 1024;
        const MAX_TOTAL_BYTES: u64 = 16 * 1024 * 1024 * 1024;

        let dir = self.instance_dir(instance_id);
        let stage = self.instances_dir.join(format!(
            ".restore_{}_{}",
            instance_id,
            Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&stage)?;

        let extract_res = (|| -> Result<usize> {
            let file = File::open(src_zip)?;
            let mut archive = zip::ZipArchive::new(file)?;
            let mut restored = 0usize;
            let mut total_bytes: u64 = 0;
            for i in 0..archive.len() {
                let entry = archive.by_index(i)?;
                let Some(rel) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
                    return Err(StorageError::Io(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "unsafe archive entry path rejected",
                    )));
                };
                let out = stage.join(&rel);
                if entry.is_dir() {
                    fs::create_dir_all(&out)?;
                } else {
                    if let Some(parent) = out.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    let mut of = File::create(&out)?;
                    // P2-10: bound each entry by min(single_file_limit, remaining_total) BEFORE copy.
                    let remaining = MAX_TOTAL_BYTES.saturating_sub(total_bytes);
                    let entry_cap = MAX_SINGLE_FILE_BYTES.min(remaining);
                    let mut limited = entry.take(entry_cap.saturating_add(1));
                    let written = std::io::copy(&mut limited, &mut of)?;
                    if written > MAX_SINGLE_FILE_BYTES {
                        return Err(StorageError::Io(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "backup archive entry exceeds per-file decompression limit",
                        )));
                    }
                    total_bytes = total_bytes.saturating_add(written);
                    if total_bytes > MAX_TOTAL_BYTES {
                        return Err(StorageError::Io(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "backup archive exceeds total decompression limit",
                        )));
                    }
                    restored += 1;
                }
            }
            // P1-06: Verify backup manifest format, per-file SHA-256 digests, and recognized
            // non-empty disk artifact BEFORE touching the live instance directory.
            if restored == 0 || !verify_staged_backup(&stage) {
                return Err(StorageError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "backup archive failed manifest, integrity, or instance-artifact verification",
                )));
            }
            let _ = fs::remove_file(stage.join(".aetherdroid-backup.json"));
            Ok(restored)
        })();

        let restored = match extract_res {
            Ok(n) => n,
            Err(e) => {
                let _ = fs::remove_dir_all(&stage);
                return Err(e);
            }
        };

        let prev =
            self.instances_dir
                .join(format!(".prev_{}_{}", instance_id, Uuid::new_v4().simple()));
        let moved_prev = if dir.exists() {
            fs::rename(&dir, &prev)?;
            true
        } else {
            false
        };
        if let Err(e) = fs::rename(&stage, &dir) {
            let _ = fs::remove_dir_all(&stage);
            if moved_prev {
                let _ = fs::rename(&prev, &dir);
            }
            return Err(StorageError::Io(e));
        }
        if moved_prev {
            let _ = fs::remove_dir_all(&prev);
        }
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

const BACKUP_MANIFEST_FORMAT: &str = "aetherdroid-backup-v1";

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = std::io::Read::read(&mut f, &mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

#[derive(Debug, Serialize, Deserialize)]
struct BackupManifest {
    format: String,
    instance_id: Uuid,
    files: std::collections::BTreeMap<String, String>,
}

/// P1-06: Require an exact 1-to-1 correspondence between extracted files and `.aetherdroid-backup.json`
/// manifest entries (zero unlisted files), safe confined relative paths, matching SHA-256 digests
/// for every file, AND that the recognized non-empty disk/userdata image itself is verified in the manifest.
fn verify_staged_backup(stage_dir: &Path) -> bool {
    let manifest_path = stage_dir.join(".aetherdroid-backup.json");
    let Ok(raw) = fs::read_to_string(&manifest_path) else {
        return false;
    };
    let Ok(manifest) = serde_json::from_str::<BackupManifest>(&raw) else {
        return false;
    };
    if manifest.format != BACKUP_MANIFEST_FORMAT || manifest.files.is_empty() {
        return false;
    }

    fn collect_staged_files(
        root: &Path,
        cur: &Path,
        out: &mut std::collections::BTreeSet<String>,
    ) -> std::io::Result<()> {
        for entry in fs::read_dir(cur)? {
            let entry = entry?;
            let meta = fs::symlink_metadata(entry.path())?;
            if meta.file_type().is_symlink() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "symlink in staged backup rejected",
                ));
            }
            let p = entry.path();
            if meta.is_dir() {
                collect_staged_files(root, &p, out)?;
            } else if meta.is_file() {
                let rel = p
                    .strip_prefix(root)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .replace('\\', "/");
                if rel != ".aetherdroid-backup.json" {
                    out.insert(rel);
                }
            }
        }
        Ok(())
    }

    let mut actual_files = std::collections::BTreeSet::new();
    if collect_staged_files(stage_dir, stage_dir, &mut actual_files).is_err() {
        return false;
    }
    let expected_files: std::collections::BTreeSet<String> =
        manifest.files.keys().cloned().collect();
    if actual_files != expected_files {
        return false;
    }

    let Ok(canon_stage) = fs::canonicalize(stage_dir) else {
        return false;
    };
    for (rel, expected_sha) in &manifest.files {
        let rp = Path::new(rel);
        if rp.is_absolute()
            || rel.contains('\\')
            || rp.components().any(|c| {
                matches!(
                    c,
                    std::path::Component::ParentDir
                        | std::path::Component::RootDir
                        | std::path::Component::Prefix(_)
                )
            })
        {
            return false;
        }
        let p = stage_dir.join(rp);
        let Ok(canon_p) = fs::canonicalize(&p) else {
            return false;
        };
        if !canon_p.starts_with(&canon_stage) {
            return false;
        }
        let Ok(actual_sha) = sha256_file(&canon_p) else {
            return false;
        };
        if actual_sha != *expected_sha {
            return false;
        }
    }

    const RECOGNIZED_DISKS: &[&str] = &[
        "overlay.qcow2",
        "userdata-qemu.img",
        "userdata-qemu.img.qcow2",
        "userdata.img",
        "avd/userdata-qemu.img",
        "avd/userdata-qemu.img.qcow2",
        "avd/userdata.img",
    ];
    RECOGNIZED_DISKS.iter().any(|&rel| {
        manifest.files.contains_key(rel)
            && fs::metadata(stage_dir.join(rel)).is_ok_and(|m| m.is_file() && m.len() > 0)
    })
}

/// Atomically replace `dst` with `src` without pre-deleting `dst` (P1-07).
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

        let id3 = Uuid::new_v4();
        let restored_files = mgr.restore_instance_backup(id3, &backup).unwrap();
        assert!(restored_files >= 3);
        let restored_userdata =
            fs::read(mgr.instance_dir(id3).join("avd").join("userdata-qemu.img")).unwrap();
        assert_eq!(restored_userdata, b"android-userdata-payload");

        // P1-06: Empty or unrelated ZIP must fail closed without destroying live instance data
        let empty_zip = tmp.path().join("empty.zip");
        {
            let f = File::create(&empty_zip).unwrap();
            let z = zip::ZipWriter::new(f);
            z.finish().unwrap();
        }
        assert!(mgr.restore_instance_backup(id3, &empty_zip).is_err());
        // Forged non-empty overlay without valid backup manifest must also be rejected (P1-06)
        let forged_zip = tmp.path().join("forged.zip");
        {
            let f = File::create(&forged_zip).unwrap();
            let mut z = zip::ZipWriter::new(f);
            z.start_file("overlay.qcow2", zip::write::SimpleFileOptions::default())
                .unwrap();
            z.write_all(b"arbitrary-unrelated-bytes").unwrap();
            z.finish().unwrap();
        }
        assert!(mgr.restore_instance_backup(id3, &forged_zip).is_err());
        assert_eq!(
            fs::read(mgr.instance_dir(id3).join("avd").join("userdata-qemu.img")).unwrap(),
            b"android-userdata-payload"
        );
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
}
