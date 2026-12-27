//! AetherDroid CLI (`aetherdroid`) for headless control, diagnostics, and benchmarking.

use aetherdroid_backend::{install_sdk_image, official_sdk_image_catalog, BackendProbe};
use aetherdroid_core::OperatingMode;
use aetherdroid_governor::HostResources;
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::time::Instant;

#[derive(Parser)]
#[command(
    name = "aetherdroid",
    version,
    about = "AetherDroid — Next-generation modular Android emulator CLI"
)]
struct Cli {
    /// Daemon URL (default http://127.0.0.1:47290)
    #[arg(long, default_value = "http://127.0.0.1:47290")]
    daemon: String,
    /// Path to daemon bearer token file
    #[arg(long)]
    token_file: Option<PathBuf>,

    #[command(subcommand)]
    cmd: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Inspect host CPU, RAM, WHPX hardware virtualization, and backend readiness.
    Doctor,
    /// Execute a live hardware WHPX x86_64 guest VM and print serial output & timing.
    WhpxTest {
        #[arg(long, default_value_t = 1)]
        iterations: usize,
    },
    /// Run reproducible AetherDroid microbenchmarks (WHPX boot, CoW clone, template match).
    Bench {
        #[arg(long, default_value_t = 5)]
        runs: usize,
    },
    /// Query daemon health & host status.
    Status,
    /// List instances managed by the daemon.
    List,
    /// Create a new Android instance via the daemon.
    Create {
        name: String,
        #[arg(long, default_value = "google-15-arm64")]
        image: String,
        #[arg(long, default_value_t = 4)]
        vcpus: u32,
        #[arg(long, default_value_t = 4096)]
        ram_mb: u32,
    },
    /// List or install official AOSP / Google ARM64 (`libndk_translation`) Android 14–16 images.
    Bootstrap {
        /// Official image ID to install (e.g. `google-15-arm64`, `google-play-15-arm64`, `google-14-arm64`, `aosp-14-x86_64`)
        #[arg(long)]
        image: Option<String>,
        /// List available and installed official Android SDK system images
        #[arg(long)]
        list: bool,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    match cli.cmd {
        Commands::Doctor => {
            let host = HostResources::probe();
            let probe = BackendProbe::detect();
            let whpx_caps = aetherdroid_whpx::query_capabilities().ok();
            let out = serde_json::json!({
                "host": host,
                "whpx": whpx_caps,
                "backends": probe,
                "estimated_multi_instance_2gb": host.estimate_max_instances(2048, 4096, OperatingMode::MultiInstance),
            });
            println!("{}", serde_json::to_string_pretty(&out)?);
        }
        Commands::WhpxTest { iterations } => {
            #[cfg(windows)]
            {
                let mut times_ms = Vec::with_capacity(iterations);
                let mut last_serial = String::new();
                let mut last_exits = 0u64;
                for _ in 0..iterations {
                    let t0 = Instant::now();
                    let msg = b"AetherDroid WHPX Live OK\n";
                    let mut code = Vec::new();
                    code.extend_from_slice(&[0xBA, 0xF8, 0x03]);
                    for &b in msg {
                        code.push(0xB0);
                        code.push(b);
                        code.push(0xEE);
                    }
                    code.push(0xF4);

                    let mut vm = aetherdroid_whpx::WhpxVm::create(1, 4)?;
                    vm.memory_mut().write_slice(0x1000, &code)?;
                    vm.setup_real_mode_vcpu0(0x1000)?;
                    let rep = vm.run_vcpu0(256)?;
                    times_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
                    last_serial = rep.serial_output;
                    last_exits = rep.vm_exits;
                }
                times_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
                let median = times_ms[times_ms.len() / 2];
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "iterations": iterations,
                        "median_create_boot_halt_ms": (median * 100.0).round() / 100.0,
                        "vm_exits": last_exits,
                        "serial_output": last_serial.trim(),
                    }))?
                );
            }
            #[cfg(not(windows))]
            {
                anyhow::bail!("WHPX requires Windows");
            }
        }
        Commands::Bench { runs } => {
            let mut whpx_ms = Vec::new();
            #[cfg(windows)]
            for _ in 0..runs {
                let t0 = Instant::now();
                let mut vm = aetherdroid_whpx::WhpxVm::create(1, 4)?;
                vm.memory_mut().write_slice(0x1000, &[0xF4])?;
                vm.setup_real_mode_vcpu0(0x1000)?;
                let _ = vm.run_vcpu0(16)?;
                whpx_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            }

            // CoW overlay creation & clone benchmark
            let tmp = tempfile::tempdir()?;
            let base_file = tmp.path().join("base.raw");
            std::fs::write(&base_file, vec![0u8; 1024 * 1024])?; // 1 MiB synthetic base
            let sm = aetherdroid_storage::StorageManager::new(
                tmp.path().join("images"),
                tmp.path().join("instances"),
            )?;
            let img = sm.register_image(
                "bench-img",
                "Bench",
                "14",
                34,
                "x86_64",
                base_file,
                None,
                None,
                "Apache-2.0",
            )?;
            let id_src = uuid::Uuid::new_v4();
            let _ = sm.create_cow_overlay(id_src, &img, 32, false)?;
            let mut clone_ms = Vec::new();
            for _ in 0..runs {
                let t0 = Instant::now();
                let _ = sm.clone_overlay(id_src, uuid::Uuid::new_v4())?;
                clone_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            }

            // Pure-Rust AFK template matching benchmark (1280x720 frame, 32x32 button template)
            let mut frame = image::GrayImage::from_pixel(1280, 720, image::Luma([30]));
            let tpl = image::GrayImage::from_pixel(32, 32, image::Luma([220]));
            for y in 0..32 {
                for x in 0..32 {
                    frame.put_pixel(900 + x, 500 + y, image::Luma([220]));
                }
            }
            let mut match_ms = Vec::new();
            for _ in 0..runs {
                let t0 = Instant::now();
                let found = aetherdroid_automation::find_template(&frame, &tpl, 0.95);
                assert!(found.is_some());
                match_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            }

            let median = |mut v: Vec<f64>| -> f64 {
                if v.is_empty() {
                    return 0.0;
                }
                v.sort_by(|a, b| a.partial_cmp(b).unwrap());
                (v[v.len() / 2] * 100.0).round() / 100.0
            };

            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "runs": runs,
                    "whpx_vm_create_boot_halt_median_ms": median(whpx_ms),
                    "cow_overlay_clone_median_ms": median(clone_ms),
                    "afk_template_match_720p_median_ms": median(match_ms),
                }))?
            );
        }
        Commands::Status => {
            let client = reqwest::Client::new();
            let res: serde_json::Value = client
                .get(format!("{}/api/v1/health", cli.daemon))
                .send()
                .await?
                .json()
                .await?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Commands::List => {
            let token = load_token(cli.token_file)?;
            let client = reqwest::Client::new();
            let res: serde_json::Value = client
                .get(format!("{}/api/v1/instances", cli.daemon))
                .bearer_auth(token)
                .send()
                .await?
                .json()
                .await?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Commands::Create {
            name,
            image,
            vcpus,
            ram_mb,
        } => {
            let token = load_token(cli.token_file)?;
            let client = reqwest::Client::new();
            let res: serde_json::Value = client
                .post(format!("{}/api/v1/instances", cli.daemon))
                .bearer_auth(token)
                .json(&serde_json::json!({
                    "name": name,
                    "image_id": image,
                    "vcpus": vcpus,
                    "ram_mb": ram_mb,
                }))
                .send()
                .await?
                .json()
                .await?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Commands::Bootstrap { image, list } => {
            let probe = BackendProbe::detect();
            let sdk_root = probe.aosp_sdk_root.as_deref();
            if list || image.is_none() {
                let catalog = official_sdk_image_catalog(sdk_root);
                println!("{}", serde_json::to_string_pretty(&catalog)?);
            } else if let Some(img_id) = image {
                let root = sdk_root.ok_or_else(|| {
                    anyhow::anyhow!("Android SDK root not found. Set AETHERDROID_SDK_ROOT or install runtime/android-sdk.")
                })?;
                println!("Installing official Android system image `{img_id}` via Android SDK...");
                let installed = install_sdk_image(root, &img_id)?;
                println!("{}", serde_json::to_string_pretty(&installed)?);
            }
        }
    }
    Ok(())
}

fn load_token(override_path: Option<PathBuf>) -> anyhow::Result<String> {
    let p = override_path.unwrap_or_else(|| {
        directories::ProjectDirs::from("dev", "aetherdroid", "AetherDroid")
            .map(|d| d.data_local_dir().join("api.token"))
            .unwrap_or_else(|| PathBuf::from(".aetherdroid-data/api.token"))
    });
    Ok(std::fs::read_to_string(p)?.trim().to_string())
}
