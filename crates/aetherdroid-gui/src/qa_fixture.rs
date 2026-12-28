//! Strictly opt-in offline visual QA fixtures (`--qa-fixture <mode>`).
//! Never active during normal consumer launches. Used exclusively to capture
//! real compiled native desktop screenshots across resolutions, DPI scales,
//! themes, and empty/error/running/stopped/modal states without disturbing
//! live Android VMs or parallel agents' daemon ports.

use crate::client::InstanceView;
use aetherdroid_core::{
    BackendKind, GraphicsBackend, InstanceConfig, InstanceMetrics, InstanceState, OperatingMode,
};
use egui::ColorImage;
use serde_json::{json, Value};
use uuid::Uuid;

pub fn load_horizon_preview_image() -> Option<ColorImage> {
    let mut candidates = vec![std::path::PathBuf::from(
        "assets/brand/aether_home_wallpaper.png",
    )];
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(4) {
            candidates.push(ancestor.join("assets/brand/aether_home_wallpaper.png"));
        }
    }
    let path = candidates.into_iter().find(|p| p.exists())?;
    let bytes = std::fs::read(path).ok()?;
    let img = image::load_from_memory(&bytes).ok()?;
    let resized = img.resize_exact(960, 540, image::imageops::FilterType::Triangle);
    let rgba = resized.to_rgba8();
    Some(ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    ))
}

pub fn sample_instances() -> Vec<InstanceView> {
    let mut g1 = InstanceConfig::new("AetherOS-Gaming", "aetheros-16-gaming", 5554);
    g1.id = Uuid::parse_str("11111111-1111-4111-8111-111111111101").unwrap();
    g1.group = Some("Gaming".into());
    g1.backend = BackendKind::AetherRuntime;
    g1.mode = OperatingMode::Performance;
    g1.graphics = GraphicsBackend::Vulkan;

    let mut g2 = InstanceConfig::new("AetherOS-Work", "aetheros-16-dev", 5556);
    g2.id = Uuid::parse_str("11111111-1111-4111-8111-111111111102").unwrap();
    g2.group = Some("Dev".into());
    g2.backend = BackendKind::AetherRuntime;
    g2.graphics = GraphicsBackend::SwiftShader;

    let mut g3 = InstanceConfig::new("AFK-Farm-1", "aetheros-16-lite", 5558);
    g3.id = Uuid::parse_str("11111111-1111-4111-8111-111111111103").unwrap();
    g3.group = Some("AFK".into());
    g3.backend = BackendKind::AetherRuntime;
    g3.mode = OperatingMode::Afk;
    g3.vcpus = 2;
    g3.ram_mb = 2048;
    g3.display.width = 960;
    g3.display.height = 540;
    g3.display.dpi = 160;
    g3.display.fps_limit = 15;

    let mut g4 = InstanceConfig::new("Android15-Dev", "google-15-arm64", 5560);
    g4.id = Uuid::parse_str("11111111-1111-4111-8111-111111111104").unwrap();
    g4.group = Some("Dev".into());
    g4.backend = BackendKind::AospWhpx;
    g4.root_enabled = true;

    vec![
        InstanceView {
            config: g1,
            metrics: InstanceMetrics {
                state: InstanceState::Running,
                cpu_percent: 14.2,
                ram_rss_mb: 3040.0,
                disk_overlay_mb: 412.0,
                current_fps: 60.0,
                ..Default::default()
            },
        },
        InstanceView {
            config: g2,
            metrics: InstanceMetrics {
                state: InstanceState::Stopped,
                disk_overlay_mb: 820.0,
                ..Default::default()
            },
        },
        InstanceView {
            config: g3,
            metrics: InstanceMetrics {
                state: InstanceState::Running,
                cpu_percent: 4.1,
                ram_rss_mb: 1620.0,
                disk_overlay_mb: 290.0,
                current_fps: 15.0,
                ..Default::default()
            },
        },
        InstanceView {
            config: g4,
            metrics: InstanceMetrics {
                state: InstanceState::Stopped,
                disk_overlay_mb: 510.0,
                ..Default::default()
            },
        },
    ]
}

pub fn sample_images() -> Vec<Value> {
    vec![
        json!({
            "id": "aetheros-16-gaming",
            "display_name": "AetherOS 16 · Gaming",
            "android_version": "Android 16",
            "api_level": 36,
            "edition": "Gaming",
            "runtime": "aether_runtime",
            "installed": true,
            "availability": "installed",
            "archs": ["x86_64", "arm64-v8a (Digitalis)"],
            "arm32_supported": false,
            "arm64_translation": true,
            "play_store_enabled": false,
            "root_supported": true,
            "download_size_mb": 2409,
            "installed_size_mb": 2409,
            "security_patch": "2026-12-05",
            "description": "Independent source-built AOSP 16 QPR2 + Digitalis ARM64 + ANGLE/Vulkan + Aether Home."
        }),
        json!({
            "id": "aetheros-16-lite",
            "display_name": "AetherOS 16 · Lite (AFK)",
            "android_version": "Android 16",
            "api_level": 36,
            "edition": "Lite",
            "runtime": "aether_runtime",
            "installed": true,
            "availability": "installed",
            "archs": ["x86_64", "arm64-v8a (Digitalis)"],
            "arm32_supported": false,
            "arm64_translation": true,
            "play_store_enabled": false,
            "root_supported": true,
            "download_size_mb": 2180,
            "installed_size_mb": 2180,
            "security_patch": "2026-12-05",
            "description": "Low-overhead AetherOS 16 profile tuned for multi-instance virtio-balloon AFK runs."
        }),
        json!({
            "id": "aetheros-16-dev",
            "display_name": "AetherOS 16 · Developer (No GMS)",
            "android_version": "Android 16",
            "api_level": 36,
            "edition": "Developer",
            "runtime": "aether_runtime",
            "installed": true,
            "availability": "installed",
            "archs": ["x86_64", "arm64-v8a (Digitalis)"],
            "arm32_supported": false,
            "arm64_translation": true,
            "play_store_enabled": false,
            "root_supported": true,
            "download_size_mb": 2409,
            "installed_size_mb": 2409,
            "security_patch": "2025-11-05",
            "description": "Independent AOSP 16 developer image (64-bit x86_64 + Digitalis ARM64; no Google Play Services)."
        }),
        json!({
            "id": "google-play-15-tablet",
            "display_name": "Android 15 · External SDK Catalog Entry",
            "android_version": "Android 15",
            "api_level": 35,
            "edition": "SDK Catalog",
            "runtime": "sdk_compatibility",
            "installed": false,
            "availability": "catalog_only",
            "archs": ["x86_64", "arm64-v8a"],
            "arm32_supported": false,
            "arm64_translation": true,
            "play_store_enabled": false,
            "root_supported": false,
            "download_size_mb": 1640,
            "installed_size_mb": 3480,
            "security_patch": "2026-11-05",
            "description": "External Android SDK Compatibility image with Google Play Store (release-signed)."
        }),
        json!({
            "id": "google-play-16-tablet",
            "display_name": "Android 16 · Google Play Tablet",
            "android_version": "Android 16",
            "api_level": 36,
            "edition": "SDK Gaming",
            "runtime": "sdk_compatibility",
            "installed": false,
            "availability": "downloadable",
            "archs": ["x86_64", "arm64-v8a"],
            "arm32_supported": false,
            "arm64_translation": true,
            "play_store_enabled": true,
            "root_supported": false,
            "download_size_mb": 1790,
            "installed_size_mb": 0,
            "security_patch": "2026-12-05",
            "description": "Official Android SDK image; download under your own Android SDK license."
        }),
        json!({
            "id": "sdk-11-play-legacy-arm32",
            "display_name": "Android 11 · Legacy Multilib (ARM32 + ARM64)",
            "android_version": "Android 11",
            "api_level": 30,
            "edition": "Legacy Compatibility",
            "runtime": "sdk_compatibility",
            "installed": false,
            "availability": "manual_sdk_download",
            "archs": ["x86_64", "arm64-v8a", "armeabi-v7a"],
            "arm32_supported": true,
            "arm64_translation": true,
            "play_store_enabled": true,
            "root_supported": false,
            "download_size_mb": 1240,
            "installed_size_mb": 0,
            "security_patch": "2024-02-05",
            "description": "Compatibility catalog entry for legacy 32-bit ARM games (manual SDK install required)."
        }),
    ]
}
