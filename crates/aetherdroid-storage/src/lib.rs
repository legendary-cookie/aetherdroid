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
    /// and `snapshots/`) to a portable `.zip` archive atomically via sibling temp file + `sync_all` + rename (DEF-DATA-001 / DEF-DATA-003).
    pub fn export_instance_backup(&self, instance_id: Uuid, dest_zip: &Path) -> Result<u64> {
        let dir = self.instance_dir(instance_id);
        if let Some(parent) = dest_zip.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp_zip = dest_zip.with_extension(format!("zip.{}.tmp", Uuid::new_v4().simple()));

        let write_res: Result<()> = (|| {
            let file = File::create(&tmp_zip)?;
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);

            fn add_dir_recursive(
                root: &Path,
                cur: &Path,
                zip: &mut zip::ZipWriter<File>,
                options: zip::write::SimpleFileOptions,
            ) -> Result<()> {
                for entry in fs::read_dir(cur)? {
                    let entry = entry?;
                    let meta = fs::symlink_metadata(entry.path())?;
                    if meta.file_type().is_symlink() {
                        continue;
                    }
                    let path = entry.path();
                    if meta.is_dir() {
                        add_dir_recursive(root, &path, zip, options)?;
                    } else if meta.is_file() {
                        let rel = path
                            .strip_prefix(root)
                            .unwrap_or(&path)
                            .to_string_lossy()
                            .replace('\\', "/");
                        zip.start_file(rel, options)?;
                        let mut f = File::open(&path)?;
                        std::io::copy(&mut f, zip)?;
                    }
                }
                Ok(())
            }

            add_dir_recursive(&dir, &dir, &mut zip, options)?;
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
    /// (zip-bomb protection) and swaps into place with automatic rollback on failure (DEF-DATA-003 / DEF-SEC-006).
    pub fn restore_instance_backup(&self, instance_id: Uuid, src_zip: &Path) -> Result<usize> {
        const DEFAULT_MAX_ENTRY_BYTES: u64 = 1024 * 1024 * 1024; // 1 GiB per file
        const DEFAULT_MAX_TOTAL_BYTES: u64 = 4 * 1024 * 1024 * 1024; // 4 GiB total
        const DEFAULT_MAX_ENTRIES: usize = 10_000;
        self.restore_instance_backup_with_limits(
            instance_id,
            src_zip,
            DEFAULT_MAX_ENTRY_BYTES,
            DEFAULT_MAX_TOTAL_BYTES,
            DEFAULT_MAX_ENTRIES,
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
        let live_dir = self.instance_dir(instance_id);
        let staging_dir = self.instances_dir.join(format!(
            ".restore-staging-{instance_id}-{}",
            Uuid::new_v4().simple()
        ));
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
            let mut restored = 0usize;
            let mut total_written = 0u64;
            for i in 0..archive.len() {
                let entry = archive.by_index(i)?;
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
                let out = staging_dir.join(&rel);
                if entry.is_dir() {
                    fs::create_dir_all(&out)?;
                } else {
                    if let Some(parent) = out.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    let mut of = File::create(&out)?;
                    let limit = max_entry_bytes
                        .min(max_total_bytes.saturating_sub(total_written))
                        .saturating_add(1);
                    let mut limited = entry.take(limit);
                    let copied = std::io::copy(&mut limited, &mut of)?;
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
                    restored += 1;
                }
            }
            if restored == 0 {
                return Err(StorageError::OverlayError(
                    "backup archive contains zero restorable files".into(),
                ));
            }
            Ok(restored)
        })();

        let restored = match extract_res {
            Ok(n) => n,
            Err(e) => {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(e);
            }
        };

        // Atomic swap with rollback preserving live instance directory on error (DEF-DATA-003).
        let backup_prev = self.instances_dir.join(format!(
            ".restore-prev-{instance_id}-{}",
            Uuid::new_v4().simple()
        ));
        let had_live = live_dir.exists();
        if had_live {
            if let Err(e) = fs::rename(&live_dir, &backup_prev) {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(StorageError::Io(e));
            }
        }
        if let Err(e) = fs::rename(&staging_dir, &live_dir) {
            if had_live {
                let _ = fs::rename(&backup_prev, &live_dir);
            }
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(StorageError::Io(e));
        }
        if had_live {
            let _ = fs::remove_dir_all(&backup_prev);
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
    fn corrupt_and_oversized_restore_preserve_existing_instance_userdata() {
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

        // 2. Archive exceeding decompression byte cap must fail and preserve original userdata (DEF-SEC-006)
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
    }
}
