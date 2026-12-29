//! AetherDroid CLI (`aetherdroid`) for headless control, diagnostics, and benchmarking.

use aetherdroid_backend::{
    aether_os_image_catalog, install_sdk_image, official_sdk_image_catalog, BackendProbe,
    EmulatorGrpcClient,
};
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
    /// Measure true end-to-end gRPC input-to-visible-SHM-v2-display latency against a running VM.
    BenchLatency {
        #[arg(long)]
        grpc_port: u16,
        #[arg(long)]
        shm_map: String,
        #[arg(long)]
        shm_evt: String,
        #[arg(long, default_value_t = 12)]
        trials: usize,
        /// Input stimulus mode: `touch` (scroll drag on active UI) or `key` (volume HUD toggle).
        #[arg(long, default_value = "touch")]
        mode: String,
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
    /// Inspect an APK's native ELF32/ELF64 libraries and report Android 9–16 & Digitalis ABI compatibility.
    AbiAudit {
        /// Path to `.apk` file
        apk: PathBuf,
    },
    /// Display the unified Android 9–16 image catalog with honest local availability status.
    Catalog,
    /// Interact with the opt-in Aether Agent subsystem (`/agent/v1/*`).
    Agent {
        /// Path to `agent.token` file (defaults to data_dir/agent.token)
        #[arg(long)]
        agent_token_file: Option<PathBuf>,
        #[command(subcommand)]
        action: AgentAction,
    },
}

#[derive(Subcommand)]
enum AgentAction {
    /// Query Aether Agent status & emergency-stop state.
    Status,
    /// List running instances visible to the agent token.
    Instances,
    /// Dump structured UI accessibility tree for a running instance.
    Tree { instance_id: uuid::Uuid },
    /// Send a single tap via Aether Agent.
    Tap {
        instance_id: uuid::Uuid,
        x: i32,
        y: i32,
    },
    /// Check foreground/background/stopped health of an Android package.
    Health {
        instance_id: uuid::Uuid,
        package: String,
    },
    /// Trigger Aether Agent emergency stop (global or single instance).
    EmergencyStop {
        #[arg(long)]
        instance_id: Option<uuid::Uuid>,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    match cli.cmd {
        Commands::Doctor => {
            let host = HostResources::probe();
            let probe = BackendProbe::detect();
            let aether_os = aether_os_image_catalog(
                probe.aether_runtime.as_ref().map(|r| r.root_dir.as_path()),
            );
            let whpx_caps = aetherdroid_whpx::query_capabilities().ok();
            let out = serde_json::json!({
                "host": host,
                "whpx": whpx_caps,
                "independent_engine": {
                    "aether_runtime": probe.aether_runtime,
                    "aether_os_installed": probe.aether_os_installed,
                    "aether_os_editions": aether_os,
                },
                "sdk_compatibility_backend": {
                    "aosp_sdk_root": probe.aosp_sdk_root,
                    "aosp_emulator_path": probe.aosp_emulator_path,
                    "note": "Optional Google SDK prebuilt compatibility layer; not required for AetherRuntime.",
                },
                "recommended_backend": probe.recommended_backend,
                "estimated_multi_instance_2gb": host.estimate_max_instances(2048, 4096, OperatingMode::MultiInstance),
            });
            println!("{}", serde_json::to_string_pretty(&out)?);
        }
        Commands::WhpxTest { iterations } => {
            #[cfg(windows)]
            {
                let coord = aetherdroid_lab::LabCoordinator::open_default()?;
                let _whpx_guard = coord.acquire_whpx_execution_guard()?;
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
            {
                let coord = aetherdroid_lab::LabCoordinator::open_default()?;
                let _whpx_guard = coord.acquire_whpx_execution_guard()?;
                for _ in 0..runs {
                    let t0 = Instant::now();
                    let mut vm = aetherdroid_whpx::WhpxVm::create(1, 4)?;
                    vm.memory_mut().write_slice(0x1000, &[0xF4])?;
                    vm.setup_real_mode_vcpu0(0x1000)?;
                    let _ = vm.run_vcpu0(16)?;
                    whpx_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
                }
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
        Commands::BenchLatency {
            grpc_port,
            shm_map,
            shm_evt,
            trials,
            mode,
        } => {
            #[cfg(windows)]
            {
                use aetherdroid_backend::GrpcTouch;
                use aetherdroid_core::shm_fb::{shm_qpc_now_us, AetherShmReader, ShmReadOutcome};
                use std::time::Duration;

                let mut grpc = EmulatorGrpcClient::connect(grpc_port).await?;
                let mut reader = AetherShmReader::open(&shm_map, &shm_evt)?;
                let mut baseline = Vec::new();
                let mut current = Vec::new();
                let _ = reader.wait_and_read_outcome(&mut baseline, Duration::from_millis(200));

                let mut grpc_rtt_ms = Vec::new();
                let mut e2e_ms = Vec::new();
                let mut shm_handoff_ms = Vec::new();

                for i in 0..trials {
                    for _ in 0..6 {
                        match reader.wait_and_read_outcome(&mut baseline, Duration::from_millis(50))
                        {
                            ShmReadOutcome::Frame(_) => {}
                            _ => break,
                        }
                    }
                    let t_input = Instant::now();
                    if mode == "key" {
                        let key_name = if i % 2 == 0 {
                            "AudioVolumeUp"
                        } else {
                            "AudioVolumeDown"
                        };
                        grpc.send_key(key_name, 2).await?;
                    } else {
                        let y0 = if i % 2 == 0 { 520 } else { 220 };
                        let y1 = if i % 2 == 0 { 220 } else { 520 };
                        grpc.send_touch(vec![GrpcTouch {
                            x: 640,
                            y: y0,
                            identifier: 0,
                            pressure: 1024,
                            touch_major: 16,
                            touch_minor: 16,
                            expiration: 0,
                            orientation: 0,
                        }])
                        .await?;
                        grpc.send_touch(vec![GrpcTouch {
                            x: 640,
                            y: y1,
                            identifier: 0,
                            pressure: 1024,
                            touch_major: 16,
                            touch_minor: 16,
                            expiration: 0,
                            orientation: 0,
                        }])
                        .await?;
                    }
                    grpc_rtt_ms.push(t_input.elapsed().as_secs_f64() * 1000.0);

                    let deadline = Instant::now() + Duration::from_millis(800);
                    let mut detected = false;
                    while Instant::now() < deadline {
                        match reader.wait_and_read_outcome(&mut current, Duration::from_millis(16))
                        {
                            ShmReadOutcome::Frame(meta) => {
                                let now_us = shm_qpc_now_us();
                                if now_us >= meta.timestamp_us {
                                    shm_handoff_ms
                                        .push((now_us - meta.timestamp_us) as f64 / 1000.0);
                                }
                                if current.len() == baseline.len() && !baseline.is_empty() {
                                    let mut changed_px = 0usize;
                                    for idx in (0..current.len()).step_by(64) {
                                        let dr = current[idx].abs_diff(baseline[idx]);
                                        let dg = current[idx + 1].abs_diff(baseline[idx + 1]);
                                        let db = current[idx + 2].abs_diff(baseline[idx + 2]);
                                        if dr > 10 || dg > 10 || db > 10 {
                                            changed_px += 1;
                                        }
                                    }
                                    if changed_px >= 16 {
                                        e2e_ms.push(t_input.elapsed().as_secs_f64() * 1000.0);
                                        baseline.clone_from(&current);
                                        detected = true;
                                        break;
                                    }
                                }
                            }
                            ShmReadOutcome::Closed => break,
                            ShmReadOutcome::NoNewFrame => {}
                        }
                    }
                    if mode != "key" {
                        let _ = grpc
                            .send_touch(vec![GrpcTouch {
                                x: 640,
                                y: 360,
                                identifier: 0,
                                pressure: 0,
                                touch_major: 0,
                                touch_minor: 0,
                                expiration: 0,
                                orientation: 0,
                            }])
                            .await;
                    }
                    if !detected && !current.is_empty() {
                        baseline.clone_from(&current);
                    }
                    tokio::time::sleep(Duration::from_millis(220)).await;
                }

                let stats = |mut v: Vec<f64>| -> serde_json::Value {
                    if v.is_empty() {
                        return serde_json::json!({ "count": 0 });
                    }
                    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
                    let r = |x: f64| (x * 1000.0).round() / 1000.0;
                    let p95_idx = ((v.len() as f64 * 0.95).ceil() as usize)
                        .saturating_sub(1)
                        .min(v.len() - 1);
                    serde_json::json!({
                        "count": v.len(),
                        "min_ms": r(v[0]),
                        "median_ms": r(v[v.len() / 2]),
                        "p95_ms": r(v[p95_idx]),
                        "max_ms": r(*v.last().unwrap()),
                    })
                };

                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "mode": mode,
                        "trials": trials,
                        "grpc_input_rtt": stats(grpc_rtt_ms),
                        "shm_v2_handoff": stats(shm_handoff_ms),
                        "end_to_end_input_to_visible_display": stats(e2e_ms),
                    }))?
                );
            }
            #[cfg(not(windows))]
            {
                let _ = (grpc_port, shm_map, shm_evt, trials, mode);
                anyhow::bail!("SHM v2 latency benchmark requires Windows");
            }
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
        Commands::AbiAudit { apk } => {
            let report = aetherdroid_catalog::inspect_apk_file(&apk)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Commands::Catalog => {
            let probe = BackendProbe::detect();
            let installed_aetheros: Vec<String> = aether_os_image_catalog(
                probe.aether_runtime.as_ref().map(|r| r.root_dir.as_path()),
            )
            .into_iter()
            .filter(|i| i.installed)
            .map(|i| i.id)
            .collect();
            let sdk_cat = official_sdk_image_catalog(probe.aosp_sdk_root.as_deref());
            let installed_sdk: Vec<String> = sdk_cat
                .iter()
                .filter(|i| i.installed)
                .map(|i| i.sdk_package.clone())
                .collect();
            let downloadable_sdk: Vec<String> =
                sdk_cat.iter().map(|i| i.sdk_package.clone()).collect();
            let store_dir = directories::ProjectDirs::from("dev", "aetherdroid", "AetherDroid")
                .map(|d| d.data_local_dir().join("catalog"))
                .unwrap_or_else(|| PathBuf::from(".aetherdroid-data/catalog"));
            let mgr = aetherdroid_catalog::ImageCatalogManager::new(store_dir)?;
            let views =
                mgr.live_catalog_views(&installed_aetheros, &installed_sdk, &downloadable_sdk)?;
            println!("{}", serde_json::to_string_pretty(&views)?);
        }
        Commands::Agent {
            agent_token_file,
            action,
        } => {
            let client = reqwest::Client::new();
            match action {
                AgentAction::Status => {
                    let res: serde_json::Value = client
                        .get(format!("{}/agent/v1/status", cli.daemon))
                        .send()
                        .await?
                        .json()
                        .await?;
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
                other => {
                    let tok = load_agent_token(agent_token_file)?;
                    let res: serde_json::Value = match other {
                        AgentAction::Instances => {
                            client
                                .get(format!("{}/agent/v1/instances", cli.daemon))
                                .bearer_auth(tok)
                                .send()
                                .await?
                                .json()
                                .await?
                        }
                        AgentAction::Tree { instance_id } => {
                            client
                                .get(format!(
                                    "{}/agent/v1/instances/{instance_id}/accessibility",
                                    cli.daemon
                                ))
                                .bearer_auth(tok)
                                .send()
                                .await?
                                .json()
                                .await?
                        }
                        AgentAction::Tap { instance_id, x, y } => {
                            client
                                .post(format!(
                                    "{}/agent/v1/instances/{instance_id}/input",
                                    cli.daemon
                                ))
                                .bearer_auth(tok)
                                .json(&serde_json::json!({
                                    "kind": "touch_batch",
                                    "points": [
                                        { "pointer_id": 0, "x": x, "y": y, "pressure": 1024, "phase": "down" },
                                        { "pointer_id": 0, "x": x, "y": y, "pressure": 0, "phase": "up" }
                                    ]
                                }))
                                .send()
                                .await?
                                .json()
                                .await?
                        }
                        AgentAction::Health {
                            instance_id,
                            package,
                        } => {
                            client
                                .get(format!(
                                    "{}/agent/v1/instances/{instance_id}/health",
                                    cli.daemon
                                ))
                                .query(&[("package_name", package)])
                                .bearer_auth(tok)
                                .send()
                                .await?
                                .json()
                                .await?
                        }
                        AgentAction::EmergencyStop { instance_id } => {
                            client
                                .post(format!("{}/agent/v1/emergency-stop", cli.daemon))
                                .bearer_auth(tok)
                                .json(&serde_json::json!({ "instance_id": instance_id }))
                                .send()
                                .await?
                                .json()
                                .await?
                        }
                        AgentAction::Status => unreachable!(),
                    };
                    println!("{}", serde_json::to_string_pretty(&res)?);
                }
            }
        }
    }
    Ok(())
}

fn load_agent_token(override_path: Option<PathBuf>) -> anyhow::Result<String> {
    let p = override_path.unwrap_or_else(|| {
        directories::ProjectDirs::from("dev", "aetherdroid", "AetherDroid")
            .map(|d| d.data_local_dir().join("agent.token"))
            .unwrap_or_else(|| PathBuf::from(".aetherdroid-data/agent.token"))
    });
    Ok(std::fs::read_to_string(p)?.trim().to_string())
}

fn load_token(override_path: Option<PathBuf>) -> anyhow::Result<String> {
    let p = override_path.unwrap_or_else(|| {
        directories::ProjectDirs::from("dev", "aetherdroid", "AetherDroid")
            .map(|d| d.data_local_dir().join("api.token"))
            .unwrap_or_else(|| PathBuf::from(".aetherdroid-data/api.token"))
    });
    Ok(std::fs::read_to_string(p)?.trim().to_string())
}
