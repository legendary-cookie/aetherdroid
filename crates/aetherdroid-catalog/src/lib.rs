//! Unified multi-version Android image catalog (Android 9 – 16) and pure-Rust APK/ELF
//! ABI compatibility test suite.

pub mod abi_inspector;
pub mod catalog;

pub use abi_inspector::{
    inspect_apk_bytes, inspect_apk_file, parse_elf_header, AbiCompatibilityTier, ApkAbiReport,
    ElfArch, ElfBinaryInfo, EngineHint,
};
pub use catalog::{
    builtin_android_manifests, CatalogEntryView, CatalogError, ImageAvailability,
    ImageCatalogManager, InstalledImageRecord, LaunchValidation, WorkloadKind,
};
