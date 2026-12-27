//! Pure-Rust APK & ELF32/ELF64 ABI Compatibility Inspector.
//!
//! Opens `.apk`, `.xapk`, or `.apks` ZIP archives natively in Rust (zero `aapt`/Java),
//! verifies actual ELF32/ELF64 headers inside `lib/<abi>/*.so`, detects game engines
//! (Unity/IL2CPP, Unreal, Godot, Flutter, React Native, Cocos2d) and OpenGL ES/Vulkan usage,
//! and produces a deterministic compatibility recommendation across Android 9–16.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek};
use std::path::Path;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum InspectorError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("zip archive error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("not a valid APK/ZIP archive: {0}")]
    InvalidApk(String),
}

pub type InspectorResult<T> = std::result::Result<T, InspectorError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElfArch {
    Arm32,   // EM_ARM = 40, ELF32
    Arm64,   // EM_AARCH64 = 183, ELF64
    X86,     // EM_386 = 3, ELF32
    X86_64,  // EM_X86_64 = 62, ELF64
    RiscV64, // EM_RISCV = 243, ELF64
    Unknown(u16),
}

impl ElfArch {
    pub fn expected_abi_dir(self) -> &'static str {
        match self {
            ElfArch::Arm32 => "armeabi-v7a",
            ElfArch::Arm64 => "arm64-v8a",
            ElfArch::X86 => "x86",
            ElfArch::X86_64 => "x86_64",
            ElfArch::RiscV64 => "riscv64",
            ElfArch::Unknown(_) => "unknown",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ElfBinaryInfo {
    pub path: String,
    pub declared_abi_dir: String,
    pub actual_arch: ElfArch,
    pub is_64bit: bool,
    pub little_endian: bool,
    pub abi_mismatch: bool,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineHint {
    Unity,
    UnityIl2Cpp,
    UnrealEngine,
    Godot,
    Flutter,
    ReactNative,
    Cocos2d,
    PureDalvikOrCompose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AbiCompatibilityTier {
    /// Pure Dalvik/Kotlin or native `x86_64` slice — runs at 100% native WHPX speed on AetherOS 16.
    NativeOptimal,
    /// `arm64-v8a` present (with or without `armeabi-v7a`) — runs via Digitalis Berberis on AetherOS 16.
    Arm64TranslatedDigitalis,
    /// `armeabi-v7a` ONLY (no `x86_64`, no `x86`, no `arm64-v8a`) — Digitalis CANNOT run it; route to Android 11/13 SDK multilib (`libndk_translation`).
    LegacyArm32RequiresAndroid11To13,
    /// `x86` 32-bit ONLY — route to Android 9/11/13 multilib (32-bit supported).
    LegacyX86RequiresMultilib,
    /// Corrupt/mismatched or unknown architecture.
    IncompatibleOrMalformed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApkAbiReport {
    pub file_name: String,
    pub size_bytes: u64,
    pub sha256_prefix: String,
    pub has_manifest: bool,
    pub dex_count: usize,
    pub declared_abis: Vec<String>,
    pub native_libraries: Vec<ElfBinaryInfo>,
    pub unreadable_native_libs: Vec<String>,
    pub engines: Vec<EngineHint>,
    pub uses_vulkan_hint: bool,
    pub uses_gles_hint: bool,
    pub has_abi_dir_mismatch: bool,
    pub compatibility_tier: AbiCompatibilityTier,
    pub recommended_manifest_id: String,
    pub compatibility_notes: Vec<String>,
}

/// Parse an ELF32/ELF64 binary header (`>= 20` bytes) to verify true CPU architecture & bitness,
/// enforcing strict consistency between ELF class (`ELF32` vs `ELF64`) and `e_machine`.
pub fn parse_elf_header(bytes: &[u8]) -> Option<(ElfArch, bool, bool)> {
    if bytes.len() < 20 || &bytes[0..4] != b"\x7fELF" {
        return None;
    }
    let is_64bit = match bytes[4] {
        1 => false,
        2 => true,
        _ => return None,
    };
    let little_endian = match bytes[5] {
        1 => true,
        2 => false,
        _ => return None,
    };
    let e_machine = if little_endian {
        u16::from_le_bytes([bytes[18], bytes[19]])
    } else {
        u16::from_be_bytes([bytes[18], bytes[19]])
    };
    let arch = match (e_machine, is_64bit) {
        (3, false) => ElfArch::X86,
        (40, false) => ElfArch::Arm32,
        (62, true) => ElfArch::X86_64,
        (183, true) => ElfArch::Arm64,
        (243, true) => ElfArch::RiscV64,
        // Reject impossible ELF class / e_machine combinations (e.g. ELF64 EM_ARM or ELF32 EM_AARCH64)
        (3, true) | (40, true) | (62, false) | (183, false) | (243, false) => return None,
        (other, _) => ElfArch::Unknown(other),
    };
    Some((arch, is_64bit, little_endian))
}

/// Stream-inspect an APK directly from disk without buffering the entire archive in RAM.
pub fn inspect_apk_file(path: &Path) -> InspectorResult<ApkAbiReport> {
    let file_size = std::fs::metadata(path)?.len();
    let mut sha_reader = BufReader::with_capacity(64 * 1024, File::open(path)?);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = sha_reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let sha_full = hex::encode(hasher.finalize());
    let sha_prefix: String = sha_full.chars().take(16).collect();
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown.apk");
    let zip_file = File::open(path)?;
    inspect_apk_reader(name, file_size, sha_prefix, zip_file)
}

pub fn inspect_apk_bytes(file_name: &str, data: &[u8]) -> InspectorResult<ApkAbiReport> {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let sha_full = hex::encode(hasher.finalize());
    let sha_prefix: String = sha_full.chars().take(16).collect();
    inspect_apk_reader(file_name, data.len() as u64, sha_prefix, Cursor::new(data))
}

fn inspect_apk_reader<R: Read + Seek>(
    file_name: &str,
    size_bytes: u64,
    sha_prefix: String,
    reader: R,
) -> InspectorResult<ApkAbiReport> {
    let mut archive = zip::ZipArchive::new(reader)?;
    let mut has_manifest = false;
    let mut dex_count = 0usize;
    let mut declared_abis = BTreeSet::new();
    let mut native_libraries = Vec::new();
    let mut unreadable_native_libs = Vec::new();
    let mut engines = BTreeSet::new();
    let mut uses_vulkan_hint = false;
    let mut uses_gles_hint = false;
    let mut has_abi_dir_mismatch = false;

    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        let entry_size = entry.size();
        let name = entry.name()?.into_owned();
        let lower = name.to_ascii_lowercase();

        if lower == "androidmanifest.xml" {
            // Verify non-empty manifest payload (binary AXML `0x0003` chunk header or XML text)
            let mut buf = Vec::with_capacity(entry_size.min(512 * 1024) as usize);
            entry.take(512 * 1024).read_to_end(&mut buf)?;
            let valid_axml = buf.len() >= 8 && buf[0] == 0x03 && buf[1] == 0x00;
            let valid_text_xml = buf.starts_with(b"<?xml") || buf.starts_with(b"<manifest");
            if valid_axml || valid_text_xml {
                has_manifest = true;
            }
            if contains_ascii_or_utf16le(&buf, "android.hardware.vulkan") {
                uses_vulkan_hint = true;
            }
            if contains_ascii_or_utf16le(&buf, "glEsVersion") {
                uses_gles_hint = true;
            }
            continue;
        }

        if lower.starts_with("classes") && lower.ends_with(".dex") {
            dex_count += 1;
            continue;
        }

        if lower.starts_with("assets/bin/data/") {
            engines.insert(EngineHint::Unity);
        }

        if lower.starts_with("lib/") && lower.ends_with(".so") {
            let parts: Vec<&str> = name.split('/').collect();
            if parts.len() >= 3 {
                let abi_dir = parts[1].to_string();
                let lib_name = parts[parts.len() - 1].to_ascii_lowercase();
                declared_abis.insert(abi_dir.clone());
                detect_engine_from_so(&lib_name, &mut engines);

                let mut hdr_and_scan = Vec::with_capacity(entry_size.min(64 * 1024) as usize);
                entry.take(64 * 1024).read_to_end(&mut hdr_and_scan)?;
                if contains_bytes(&hdr_and_scan, b"libvulkan.so") {
                    uses_vulkan_hint = true;
                }
                if contains_bytes(&hdr_and_scan, b"libGLESv2.so")
                    || contains_bytes(&hdr_and_scan, b"libGLESv3.so")
                {
                    uses_gles_hint = true;
                }

                if let Some((arch, is_64bit, little_endian)) = parse_elf_header(&hdr_and_scan) {
                    let expected = arch.expected_abi_dir();
                    let abi_mismatch =
                        expected != abi_dir && !(arch == ElfArch::Arm32 && abi_dir == "armeabi");
                    if abi_mismatch {
                        has_abi_dir_mismatch = true;
                    }
                    native_libraries.push(ElfBinaryInfo {
                        path: name,
                        declared_abi_dir: abi_dir,
                        actual_arch: arch,
                        is_64bit,
                        little_endian,
                        abi_mismatch,
                        size_bytes: entry_size,
                    });
                } else {
                    unreadable_native_libs.push(name);
                }
            }
        }
    }

    if has_manifest
        && declared_abis.is_empty()
        && native_libraries.is_empty()
        && unreadable_native_libs.is_empty()
        && engines.is_empty()
    {
        engines.insert(EngineHint::PureDalvikOrCompose);
    }

    let (tier, recommended_id, notes) = classify_abi_compatibility(
        has_manifest,
        &declared_abis,
        &native_libraries,
        &unreadable_native_libs,
        has_abi_dir_mismatch,
        uses_gles_hint,
        uses_vulkan_hint,
    );

    Ok(ApkAbiReport {
        file_name: file_name.to_string(),
        size_bytes,
        sha256_prefix: sha_prefix,
        has_manifest,
        dex_count,
        declared_abis: declared_abis.into_iter().collect(),
        native_libraries,
        unreadable_native_libs,
        engines: engines.into_iter().collect(),
        uses_vulkan_hint,
        uses_gles_hint,
        has_abi_dir_mismatch,
        compatibility_tier: tier,
        recommended_manifest_id: recommended_id,
        compatibility_notes: notes,
    })
}

fn detect_engine_from_so(so: &str, engines: &mut BTreeSet<EngineHint>) {
    if so.contains("il2cpp") {
        engines.insert(EngineHint::UnityIl2Cpp);
        engines.insert(EngineHint::Unity);
    } else if so.contains("unity") {
        engines.insert(EngineHint::Unity);
    } else if so.contains("libue4") || so.contains("libunreal") {
        engines.insert(EngineHint::UnrealEngine);
    } else if so.contains("godot") {
        engines.insert(EngineHint::Godot);
    } else if so.contains("flutter") {
        engines.insert(EngineHint::Flutter);
    } else if so.contains("reactnative") || so.contains("hermes") {
        engines.insert(EngineHint::ReactNative);
    } else if so.contains("cocos2d") {
        engines.insert(EngineHint::Cocos2d);
    }
}

fn classify_abi_compatibility(
    has_manifest: bool,
    declared_abis: &BTreeSet<String>,
    libs: &[ElfBinaryInfo],
    unreadable_libs: &[String],
    has_mismatch: bool,
    uses_gles: bool,
    uses_vulkan: bool,
) -> (AbiCompatibilityTier, String, Vec<String>) {
    let mut notes = Vec::new();
    if !has_manifest {
        notes.push(
            "Archive is missing `AndroidManifest.xml` and cannot be classified as a valid APK."
                .into(),
        );
        return (
            AbiCompatibilityTier::IncompatibleOrMalformed,
            "sdk-11-play-legacy-arm32".into(),
            notes,
        );
    }
    if has_mismatch {
        notes.push("One or more .so binaries have an ELF e_machine mismatching their `lib/<abi>/` directory.".into());
    }
    if !unreadable_libs.is_empty() {
        notes.push(format!(
            "{} native `.so` entries failed ELF header verification (corrupt or non-ELF).",
            unreadable_libs.len()
        ));
    }

    // Only count verified ELF slices whose true ELF header matches their declared `lib/<abi>/` directory!
    // Never trust directory names over contradicting or unreadable ELF headers.
    let mut verified_arch_counts: BTreeMap<ElfArch, usize> = BTreeMap::new();
    for lib in libs {
        if !lib.abi_mismatch {
            *verified_arch_counts.entry(lib.actual_arch).or_default() += 1;
        }
    }

    if libs.is_empty() && unreadable_libs.is_empty() && declared_abis.is_empty() {
        notes.push(
            "Pure Dalvik/ART APK with zero native libraries — runs natively across Android 9–16."
                .into(),
        );
        return (
            AbiCompatibilityTier::NativeOptimal,
            "aetheros-16-gaming".into(),
            notes,
        );
    }

    let has_x86_64 = verified_arch_counts.contains_key(&ElfArch::X86_64);
    let has_arm64 = verified_arch_counts.contains_key(&ElfArch::Arm64);
    let has_arm32 = verified_arch_counts.contains_key(&ElfArch::Arm32);
    let has_x86 = verified_arch_counts.contains_key(&ElfArch::X86);

    if has_x86_64 {
        notes.push("Verified native `x86_64` ELF slice present — executes directly under WHPX without binary translation.".into());
        return (
            AbiCompatibilityTier::NativeOptimal,
            "aetheros-16-gaming".into(),
            notes,
        );
    }

    if has_arm64 {
        if has_arm32 {
            notes.push("Mixed verified ARM32 + ARM64 APK: Android ART selects `arm64-v8a`, compatible with Digitalis Berberis on AetherOS 16.".into());
        } else {
            notes.push("Verified ARM64-only (`arm64-v8a`) APK: compatible with Digitalis Berberis (AetherOS 16) and SDK `libndk_translation`.".into());
        }
        if uses_vulkan {
            notes.push("Vulkan dependency detected — enable gfxstream Vulkan backend.".into());
        }
        return (
            AbiCompatibilityTier::Arm64TranslatedDigitalis,
            "aetheros-16-gaming".into(),
            notes,
        );
    }

    if has_arm32 {
        notes.push("Verified ARM32-only (`armeabi-v7a`) APK: NOT supported by Digitalis (ARM64-only). Route to Android 11 (API 30) or Android 13 (API 33) SDK Compatibility with `libndk_translation`.".into());
        if uses_gles {
            notes.push("OpenGL ES hint detected: pass `-feature GLESDynamicVersion` on Android 11 so GLES 3.0 is advertised.".into());
        }
        return (
            AbiCompatibilityTier::LegacyArm32RequiresAndroid11To13,
            "sdk-11-play-legacy-arm32".into(),
            notes,
        );
    }

    if has_x86 {
        notes.push("Verified 32-bit `x86`-only APK: requires a multilib or 32-bit guest (Android 11/13 or Android 9 <= 3072 MB RAM).".into());
        return (
            AbiCompatibilityTier::LegacyX86RequiresMultilib,
            "sdk-11-play-legacy-arm32".into(),
            notes,
        );
    }

    notes.push("No verified ELF native library matches its declared Android ABI directory.".into());
    (
        AbiCompatibilityTier::IncompatibleOrMalformed,
        "sdk-11-play-legacy-arm32".into(),
        notes,
    )
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn contains_ascii_or_utf16le(haystack: &[u8], s: &str) -> bool {
    if contains_bytes(haystack, s.as_bytes()) {
        return true;
    }
    let utf16: Vec<u8> = s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    contains_bytes(haystack, &utf16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn fake_elf(class: u8, machine: u16, extra: &[u8]) -> Vec<u8> {
        let mut hdr = vec![0u8; 64];
        hdr[0..4].copy_from_slice(b"\x7fELF");
        hdr[4] = class; // 1 = ELF32, 2 = ELF64
        hdr[5] = 1; // little endian
        hdr[18..20].copy_from_slice(&machine.to_le_bytes());
        hdr.extend_from_slice(extra);
        hdr
    }

    fn build_test_apk(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default();
            for (name, content) in files {
                zw.start_file(*name, opts).unwrap();
                zw.write_all(content).unwrap();
            }
            zw.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn classifies_arm32_only_arm64_mixed_and_native_x86_64_apks_accurately() {
        // 1. Legacy ARM32-only Cocos2d + GLESv2 game
        let mut axml_gles = vec![0x03, 0x00, 0x08, 0x00, 0x20, 0x00, 0x00, 0x00];
        axml_gles.extend_from_slice(b"glEsVersion");
        let arm32_apk = build_test_apk(&[
            ("AndroidManifest.xml", axml_gles),
            ("classes.dex", b"dex\n035\0".to_vec()),
            (
                "lib/armeabi-v7a/libcocos2dcpp.so",
                fake_elf(1, 40, b"libGLESv2.so"),
            ),
        ]);
        let r32 = inspect_apk_bytes("legacy_arm32.apk", &arm32_apk).unwrap();
        assert_eq!(
            r32.compatibility_tier,
            AbiCompatibilityTier::LegacyArm32RequiresAndroid11To13
        );
        assert_eq!(r32.recommended_manifest_id, "sdk-11-play-legacy-arm32");
        assert!(r32.engines.contains(&EngineHint::Cocos2d));
        assert!(r32.uses_gles_hint);
        assert!(!r32.has_abi_dir_mismatch);

        // 2. Mixed ARM32 + ARM64 Unity IL2CPP Vulkan game -> AetherOS 16 Digitalis
        let mut axml_vk = vec![0x03, 0x00, 0x08, 0x00, 0x20, 0x00, 0x00, 0x00];
        axml_vk.extend_from_slice(b"android.hardware.vulkan");
        let mixed_apk = build_test_apk(&[
            ("AndroidManifest.xml", axml_vk),
            ("classes.dex", b"dex\n039\0".to_vec()),
            ("lib/armeabi-v7a/libil2cpp.so", fake_elf(1, 40, b"")),
            (
                "lib/arm64-v8a/libil2cpp.so",
                fake_elf(2, 183, b"libvulkan.so"),
            ),
        ]);
        let rmixed = inspect_apk_bytes("modern_unity.apk", &mixed_apk).unwrap();
        assert_eq!(
            rmixed.compatibility_tier,
            AbiCompatibilityTier::Arm64TranslatedDigitalis
        );
        assert_eq!(rmixed.recommended_manifest_id, "aetheros-16-gaming");
        assert!(rmixed.engines.contains(&EngineHint::UnityIl2Cpp));
        assert!(rmixed.uses_vulkan_hint);

        // 3. Mismatched ELF inside wrong ABI folder caught loudly and NOT falsely rated compatible
        let axml_min = vec![0x03, 0x00, 0x08, 0x00, 0x08, 0x00, 0x00, 0x00];
        let bad_apk = build_test_apk(&[
            ("AndroidManifest.xml", axml_min.clone()),
            ("lib/arm64-v8a/libwrong.so", fake_elf(1, 40, b"")),
        ]);
        let rbad = inspect_apk_bytes("mismatched.apk", &bad_apk).unwrap();
        assert!(rbad.has_abi_dir_mismatch);
        assert_eq!(
            rbad.compatibility_tier,
            AbiCompatibilityTier::IncompatibleOrMalformed
        );

        // 4. Corrupt non-ELF & inconsistent ELF class/machine (ELF32 with EM_AARCH64) rejected
        assert!(parse_elf_header(&fake_elf(1, 183, b"")).is_none());
        let corrupt_apk = build_test_apk(&[
            ("AndroidManifest.xml", axml_min),
            ("lib/x86_64/libcorrupt.so", b"not-an-elf".to_vec()),
        ]);
        let rcorrupt = inspect_apk_bytes("corrupt.apk", &corrupt_apk).unwrap();
        assert_eq!(rcorrupt.unreadable_native_libs.len(), 1);
        assert_eq!(
            rcorrupt.compatibility_tier,
            AbiCompatibilityTier::IncompatibleOrMalformed
        );

        // 5. ZIP lacking AndroidManifest.xml must NOT falsely pass as NativeOptimal
        let not_apk = build_test_apk(&[("README.txt", b"hello".to_vec())]);
        let rnot = inspect_apk_bytes("not_an_apk.zip", &not_apk).unwrap();
        assert!(!rnot.has_manifest);
        assert_eq!(
            rnot.compatibility_tier,
            AbiCompatibilityTier::IncompatibleOrMalformed
        );
    }
}
