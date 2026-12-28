//! Live production adapter implementing `aetherdroid-contracts` (`RuntimeBackend`,
//! `InputProvider`, `DisplayProvider`, `AutomationProvider`, `GuestIntegrationProvider`)
//! directly against `aetherdroidd`'s running Aether Runtime / SDK Compatibility instances:
//! - Frame capture: Win32 SHM v2 (`AetherShmReader::open_for_pid`) -> gRPC RGBA -> ADB PNG
//! - Input delivery: persistent loopback gRPC `EmulatorController` -> ADB fallback
//! - Guest inspection/control: real ADB (`uiautomator dump`, `pidof`, `dumpsys`, `am`, `pm`)

use crate::DaemonState;
use aetherdroid_backend::{
    adb_launch_package, adb_list_packages, adb_screencap_png, adb_send_key, adb_send_touch,
    adb_set_clipboard, adb_swipe, install_android_package, BackendProbe, GrpcTouch,
};
use aetherdroid_contracts::{
    AppHealthReport, AppHealthStatus, AutomationProvider, BackendHealth, BackendInstanceHandle,
    BackendLaunchSpec, ContractError, ContractResult, DisplayFrame, DisplayProvider,
    FrameTransportKind, GuestIntegrationProvider, GuestNotification, InputCommand, InputProvider,
    InstalledAppInfo, MouseButtonKind, PixelFormat, RuntimeBackend, RuntimeCapabilities,
    TouchPhase,
};
use aetherdroid_input::TouchEvent;
use chrono::Utc;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Production `AgentBackend` + gaming/sync/macro bridge bound to `Arc<DaemonState>`.
pub struct DaemonRuntimeAdapter {
    state: Arc<DaemonState>,
    rt_handle: tokio::runtime::Handle,
}

impl DaemonRuntimeAdapter {
    pub fn new(state: Arc<DaemonState>, rt_handle: tokio::runtime::Handle) -> Self {
        Self { state, rt_handle }
    }

    fn adb_pair(&self, instance_id: Uuid) -> ContractResult<(PathBuf, String)> {
        self.state.reconcile_dead_runtimes();
        self.state
            .runtimes
            .read()
            .get(&instance_id)
            .and_then(|rt| rt.adb_pair())
            .ok_or(ContractError::InstanceNotFound(instance_id))
    }

    fn run_adb_stdout(adb_bin: &Path, serial: &str, args: &[&str]) -> ContractResult<String> {
        let mut cmd = Command::new(adb_bin);
        cmd.arg("-s").arg(serial).args(args);
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);
        let out = cmd.output()?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(ContractError::Internal(format!(
                "adb {} failed: {}",
                args.join(" "),
                stderr.trim()
            )));
        }
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    }
}

impl RuntimeBackend for DaemonRuntimeAdapter {
    fn id(&self) -> &'static str {
        "aether_runtime"
    }

    fn capabilities(&self) -> RuntimeCapabilities {
        RuntimeCapabilities::aether_runtime_default()
    }

    fn is_available(&self) -> bool {
        let probe = BackendProbe::detect();
        probe.aether_runtime.is_some() || probe.aosp_emulator_path.is_some()
    }

    fn launch(&self, _spec: &BackendLaunchSpec) -> ContractResult<BackendInstanceHandle> {
        Err(ContractError::Unsupported(
            "use daemon POST /api/v1/instances/{id}/start for full lifecycle orchestration".into(),
        ))
    }

    fn stop(&self, instance_id: Uuid) -> ContractResult<()> {
        let _guard = self
            .state
            .try_lock_instance(instance_id)
            .map_err(|(_, body)| ContractError::Unavailable(body.0.to_string()))?;
        self.rt_handle
            .block_on(self.state.drop_grpc_client(instance_id));
        let rt = self.state.runtimes.write().remove(&instance_id);
        if let Some(mut rt) = rt {
            rt.stop()
                .map_err(|e| ContractError::Internal(e.to_string()))?;
        }
        Ok(())
    }

    fn health(&self, instance_id: Uuid) -> ContractResult<BackendHealth> {
        self.state.reconcile_dead_runtimes();
        let (state_val, uptime_secs, pid, adb_port, adb_pair) = {
            let rts = self.state.runtimes.read();
            let rt = rts
                .get(&instance_id)
                .ok_or(ContractError::InstanceNotFound(instance_id))?;
            let adb_port = self
                .state
                .instances
                .read()
                .get(&instance_id)
                .map(|c| c.network.adb_host_port)
                .unwrap_or(5554);
            (
                rt.state,
                rt.started_at.elapsed().as_secs(),
                rt.pid(),
                adb_port,
                rt.adb_pair(),
            )
        };

        let (cpu_percent, ram_rss_mb) = if let Some(p) = pid {
            let mut sys = self.state.sys.lock();
            sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
            crate::measure_process_tree(&sys, p, adb_port)
        } else {
            (0.0, 0.0)
        };

        let boot_completed = if let Some((adb_bin, serial)) = adb_pair {
            Self::run_adb_stdout(
                &adb_bin,
                &serial,
                &["shell", "getprop", "sys.boot_completed"],
            )
            .map(|s| s.trim() == "1")
            .unwrap_or(false)
        } else {
            false
        };

        Ok(BackendHealth {
            instance_id,
            state: state_val,
            boot_completed,
            cpu_percent,
            ram_rss_mb,
            uptime_secs,
            detail: if boot_completed {
                "running (Android boot completed)".into()
            } else {
                "running (booting)".into()
            },
        })
    }

    fn list_running(&self) -> Vec<BackendInstanceHandle> {
        self.state.reconcile_dead_runtimes();
        let rts = self.state.runtimes.read();
        rts.iter()
            .map(|(&id, rt)| {
                let elapsed = rt.started_at.elapsed();
                let started_at = Utc::now()
                    - chrono::Duration::from_std(elapsed)
                        .unwrap_or_else(|_| chrono::Duration::zero());
                BackendInstanceHandle {
                    instance_id: id,
                    backend_id: rt.backend_label().to_string(),
                    runtime_ref: rt
                        .pid()
                        .map(|p| format!("pid:{p}"))
                        .unwrap_or_else(|| "live".into()),
                    adb_serial: rt.adb_pair().map(|(_, s)| s),
                    grpc_port: rt.grpc_port(),
                    shm_mapping: rt.shm_names().map(|(m, _)| m),
                    state: rt.state,
                    started_at,
                }
            })
            .collect()
    }
}

impl InputProvider for DaemonRuntimeAdapter {
    fn send_input(&self, instance_id: Uuid, cmd: InputCommand) -> ContractResult<()> {
        self.state.reconcile_dead_runtimes();
        if !self.state.runtimes.read().contains_key(&instance_id) {
            return Err(ContractError::InstanceNotFound(instance_id));
        }

        // Primary fast path: persistent loopback gRPC (<5 ms, true 10-slot multi-touch)
        let grpc_opt = self
            .rt_handle
            .block_on(self.state.get_or_connect_grpc(instance_id));
        if let Some(mut grpc) = grpc_opt {
            let grpc_res: Result<(), String> = self.rt_handle.block_on(async {
                match &cmd {
                    InputCommand::TouchBatch { points } => {
                        // Split same-pointer Down+Up tap pairs into ordered gRPC calls so Android
                        // always registers deterministic press-then-release taps (P2-03).
                        let has_same_ptr_down_up = points.iter().any(|p| {
                            p.phase == TouchPhase::Down
                                && points.iter().any(|q| {
                                    q.pointer_id == p.pointer_id && q.phase == TouchPhase::Up
                                })
                        });
                        if has_same_ptr_down_up {
                            let downs: Vec<GrpcTouch> = points
                                .iter()
                                .filter(|p| p.phase != TouchPhase::Up)
                                .map(|p| GrpcTouch {
                                    x: p.x,
                                    y: p.y,
                                    identifier: (p.pointer_id as i32).clamp(0, 9),
                                    pressure: (p.pressure as i32).max(1),
                                    touch_major: 16,
                                    touch_minor: 16,
                                    expiration: 0,
                                    orientation: 0,
                                })
                                .collect();
                            let ups: Vec<GrpcTouch> = points
                                .iter()
                                .filter(|p| p.phase == TouchPhase::Up)
                                .map(|p| GrpcTouch {
                                    x: p.x,
                                    y: p.y,
                                    identifier: (p.pointer_id as i32).clamp(0, 9),
                                    pressure: 0,
                                    touch_major: 0,
                                    touch_minor: 0,
                                    expiration: 0,
                                    orientation: 0,
                                })
                                .collect();
                            if !downs.is_empty() {
                                grpc.send_touch(downs).await.map_err(|e| e.to_string())?;
                                tokio::time::sleep(Duration::from_millis(12)).await;
                            }
                            if !ups.is_empty() {
                                grpc.send_touch(ups).await.map_err(|e| e.to_string())?;
                            }
                            Ok(())
                        } else {
                            let list: Vec<GrpcTouch> = points
                                .iter()
                                .map(|p| {
                                    let is_up = p.phase == TouchPhase::Up;
                                    GrpcTouch {
                                        x: p.x,
                                        y: p.y,
                                        identifier: (p.pointer_id as i32).clamp(0, 9),
                                        pressure: if is_up {
                                            0
                                        } else {
                                            (p.pressure as i32).max(1)
                                        },
                                        touch_major: if is_up { 0 } else { 16 },
                                        touch_minor: if is_up { 0 } else { 16 },
                                        expiration: 0,
                                        orientation: 0,
                                    }
                                })
                                .collect();
                            grpc.send_touch(list).await.map_err(|e| e.to_string())
                        }
                    }
                    InputCommand::Swipe {
                        x1,
                        y1,
                        x2,
                        y2,
                        duration_ms,
                    } => grpc
                        .send_swipe(*x1, *y1, *x2, *y2, *duration_ms)
                        .await
                        .map_err(|e| e.to_string()),
                    InputCommand::Key { keycode, down } => {
                        if let Some(w3c) = android_keycode_to_w3c(*keycode) {
                            let ev_type = if *down { 0 } else { 1 };
                            grpc.send_key(w3c, ev_type).await.map_err(|e| e.to_string())
                        } else if *down {
                            // Fall through to ADB for uncommon Android keycodes on keydown
                            Err("fallback-adb".into())
                        } else {
                            Ok(())
                        }
                    }
                    InputCommand::TypeText { text } => grpc
                        .send_text(text.clone())
                        .await
                        .map_err(|e| e.to_string()),
                    InputCommand::MouseMove { x, y } => {
                        grpc.send_mouse(*x, *y, 0).await.map_err(|e| e.to_string())
                    }
                    InputCommand::MouseClick { x, y, button, down } => {
                        let bit = match button {
                            MouseButtonKind::Left => 1,
                            MouseButtonKind::Right => 2,
                            MouseButtonKind::Middle => 4,
                        };
                        grpc.send_mouse(*x, *y, if *down { bit } else { 0 })
                            .await
                            .map_err(|e| e.to_string())
                    }
                    InputCommand::MouseScroll {
                        x,
                        y,
                        delta_x,
                        delta_y,
                    } => {
                        let x2 = x.saturating_add(*delta_x * 40);
                        let y2 = y.saturating_add(*delta_y * 40);
                        grpc.send_swipe(*x, *y, x2, y2, 120)
                            .await
                            .map_err(|e| e.to_string())
                    }
                    InputCommand::Tilt(_) => Ok(()),
                    InputCommand::ReleaseAll => {
                        grpc.release_all_touches().await.map_err(|e| e.to_string())
                    }
                }
            });

            if grpc_res.is_ok() {
                return Ok(());
            }
            if grpc_res.as_ref().err().map(String::as_str) != Some("fallback-adb") {
                self.rt_handle
                    .block_on(self.state.drop_grpc_client(instance_id));
            }
        }

        // Secondary fallback: ADB input
        let (adb_bin, serial) = self.adb_pair(instance_id)?;
        match cmd {
            InputCommand::TouchBatch { points } => {
                if let Some(p) = points.iter().find(|p| p.phase != TouchPhase::Up) {
                    let ev = TouchEvent::Down {
                        pointer_id: p.pointer_id,
                        x: p.x,
                        y: p.y,
                    };
                    adb_send_touch(&adb_bin, &serial, &ev)
                        .map_err(|e| ContractError::Internal(e.to_string()))?;
                }
                Ok(())
            }
            InputCommand::Swipe {
                x1,
                y1,
                x2,
                y2,
                duration_ms,
            } => adb_swipe(&adb_bin, &serial, x1, y1, x2, y2, duration_ms)
                .map_err(|e| ContractError::Internal(e.to_string())),
            InputCommand::Key { keycode, down } => {
                if down {
                    adb_send_key(&adb_bin, &serial, keycode)
                        .map_err(|e| ContractError::Internal(e.to_string()))?;
                }
                Ok(())
            }
            InputCommand::TypeText { text } => {
                // Fail-closed guest-shell injection guard (P0-02): `adb shell` concatenates argv
                // into a remote shell string, so ONLY strictly safe ASCII characters are permitted.
                let encoded = encode_adb_safe_input_text(&text)?;
                Self::run_adb_stdout(&adb_bin, &serial, &["shell", "input", "text", &encoded])?;
                Ok(())
            }
            InputCommand::MouseClick { x, y, down, .. } => {
                if down {
                    let ev = TouchEvent::Down {
                        pointer_id: 0,
                        x,
                        y,
                    };
                    adb_send_touch(&adb_bin, &serial, &ev)
                        .map_err(|e| ContractError::Internal(e.to_string()))?;
                }
                Ok(())
            }
            InputCommand::ReleaseAll => Err(ContractError::Unavailable(
                "gRPC EmulatorController unavailable; cannot guarantee full input release over ADB fallback".into(),
            )),
            InputCommand::MouseMove { .. }
            | InputCommand::MouseScroll { .. }
            | InputCommand::Tilt(_) => Ok(()),
        }
    }
}

impl DisplayProvider for DaemonRuntimeAdapter {
    fn capture_frame(&self, instance_id: Uuid) -> ContractResult<DisplayFrame> {
        self.state.reconcile_dead_runtimes();
        let (shm_pair, pid, dims) = {
            let rts = self.state.runtimes.read();
            let rt = rts
                .get(&instance_id)
                .ok_or(ContractError::InstanceNotFound(instance_id))?;
            let dims = self
                .state
                .instances
                .read()
                .get(&instance_id)
                .map(|c| (c.display.width, c.display.height))
                .unwrap_or((1280, 720));
            (rt.shm_names(), rt.pid(), dims)
        };

        // 0. Zero-copy Win32 SHM v2 direct framebuffer read (verified producer PID!)
        #[cfg(windows)]
        if let Some((shm_map, shm_evt)) = shm_pair {
            if let Ok(mut reader) =
                aetherdroid_core::shm_fb::AetherShmReader::open_for_pid(&shm_map, &shm_evt, pid)
            {
                if reader.is_producer_alive() {
                    let mut rgba = Vec::new();
                    if let aetherdroid_core::shm_fb::ShmReadOutcome::Frame(meta) =
                        reader.wait_and_read_outcome(&mut rgba, Duration::from_millis(60))
                    {
                        return Ok(DisplayFrame {
                            width: meta.width,
                            height: meta.height,
                            format: PixelFormat::Rgba8888,
                            sequence: meta.seq,
                            timestamp_us: meta.timestamp_us,
                            transport: FrameTransportKind::Win32ShmRing,
                            data: rgba,
                        });
                    }
                }
            }
        }
        #[cfg(not(windows))]
        let _ = (shm_pair, pid);

        // 1. Persistent gRPC uncompressed RGBA8888 screenshot
        if let Some(mut grpc) = self
            .rt_handle
            .block_on(self.state.get_or_connect_grpc(instance_id))
        {
            if let Ok(frame) = self
                .rt_handle
                .block_on(grpc.get_screenshot_rgba(dims.0, dims.1))
            {
                return Ok(DisplayFrame {
                    width: frame.width,
                    height: frame.height,
                    format: PixelFormat::Rgba8888,
                    sequence: frame.seq as u64,
                    timestamp_us: frame.timestamp_us,
                    transport: FrameTransportKind::GrpcMmap,
                    data: frame.rgba,
                });
            }
        }

        // 2. Fallback: ADB screencap PNG decoded to RGBA8888 (so visual macro sampling works!)
        let (adb_bin, serial) = self.adb_pair(instance_id)?;
        let png = adb_screencap_png(&adb_bin, &serial)
            .map_err(|e| ContractError::Internal(e.to_string()))?;
        if let Ok(img) = image::load_from_memory(&png) {
            let rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            return Ok(DisplayFrame {
                width: w,
                height: h,
                format: PixelFormat::Rgba8888,
                sequence: 0,
                timestamp_us: Utc::now().timestamp_micros().max(0) as u64,
                transport: FrameTransportKind::AdbScreencap,
                data: rgba.into_raw(),
            });
        }
        Ok(DisplayFrame {
            width: dims.0,
            height: dims.1,
            format: PixelFormat::PngEncoded,
            sequence: 0,
            timestamp_us: Utc::now().timestamp_micros().max(0) as u64,
            transport: FrameTransportKind::AdbScreencap,
            data: png,
        })
    }

    fn viewport_dimensions(&self, instance_id: Uuid) -> ContractResult<(u32, u32)> {
        self.state
            .instances
            .read()
            .get(&instance_id)
            .map(|c| (c.display.width, c.display.height))
            .ok_or(ContractError::InstanceNotFound(instance_id))
    }
}

impl AutomationProvider for DaemonRuntimeAdapter {
    fn dump_accessibility_xml(&self, instance_id: Uuid) -> ContractResult<String> {
        let (adb_bin, serial) = self.adb_pair(instance_id)?;
        // Fast path: direct stdout dump via `/dev/tty`
        if let Ok(raw) = Self::run_adb_stdout(
            &adb_bin,
            &serial,
            &["exec-out", "uiautomator", "dump", "/dev/tty"],
        ) {
            if let Some(start) = raw.find("<?xml") {
                let end = raw.rfind("</hierarchy>").map(|i| i + "</hierarchy>".len());
                if let Some(end_idx) = end {
                    return Ok(raw[start..end_idx].to_string());
                }
            }
        }
        // Fallback: dump to guest `/data/local/tmp/aether_ui.xml` and read back
        Self::run_adb_stdout(
            &adb_bin,
            &serial,
            &[
                "shell",
                "uiautomator",
                "dump",
                "/data/local/tmp/aether_ui.xml",
            ],
        )?;
        let xml = Self::run_adb_stdout(
            &adb_bin,
            &serial,
            &["exec-out", "cat", "/data/local/tmp/aether_ui.xml"],
        )?;
        let _ = Self::run_adb_stdout(
            &adb_bin,
            &serial,
            &["shell", "rm", "-f", "/data/local/tmp/aether_ui.xml"],
        );
        Ok(xml)
    }

    fn check_app_health(
        &self,
        instance_id: Uuid,
        package_name: &str,
    ) -> ContractResult<AppHealthReport> {
        let (adb_bin, serial) = self.adb_pair(instance_id)?;
        let pid_out = Self::run_adb_stdout(&adb_bin, &serial, &["shell", "pidof", package_name])
            .unwrap_or_default();
        let pid = pid_out
            .split_whitespace()
            .next()
            .and_then(|s| s.parse::<u32>().ok());
        let fg = self.foreground_app(instance_id).ok().flatten();
        let status = match pid {
            Some(_) if fg.as_deref() == Some(package_name) => AppHealthStatus::RunningForeground,
            Some(_) => AppHealthStatus::RunningBackground,
            None => AppHealthStatus::Stopped,
        };
        Ok(AppHealthReport {
            package_name: package_name.to_string(),
            status,
            pid,
            crash_signal: None,
            checked_at: Utc::now(),
        })
    }

    fn restart_app(&self, instance_id: Uuid, package_name: &str) -> ContractResult<()> {
        let _ = self.stop_app(instance_id, package_name);
        std::thread::sleep(Duration::from_millis(250));
        self.launch_app(instance_id, package_name)
    }
}

impl GuestIntegrationProvider for DaemonRuntimeAdapter {
    fn list_apps(&self, instance_id: Uuid) -> ContractResult<Vec<InstalledAppInfo>> {
        let (adb_bin, serial) = self.adb_pair(instance_id)?;
        let pkgs = adb_list_packages(&adb_bin, &serial)
            .map_err(|e| ContractError::Internal(e.to_string()))?;
        Ok(pkgs
            .into_iter()
            .map(|p| InstalledAppInfo {
                is_system: p.starts_with("com.android.") || p.starts_with("android"),
                package_name: p,
                label: None,
                version_name: None,
            })
            .collect())
    }

    fn install_apk(&self, instance_id: Uuid, apk_path: &Path) -> ContractResult<String> {
        let (adb_bin, serial) = self.adb_pair(instance_id)?;
        install_android_package(&adb_bin, &serial, apk_path)
            .map_err(|e| ContractError::Internal(e.to_string()))
    }

    fn launch_app(&self, instance_id: Uuid, package_name: &str) -> ContractResult<()> {
        let (adb_bin, serial) = self.adb_pair(instance_id)?;
        adb_launch_package(&adb_bin, &serial, package_name)
            .map_err(|e| ContractError::Internal(e.to_string()))?;
        Ok(())
    }

    fn stop_app(&self, instance_id: Uuid, package_name: &str) -> ContractResult<()> {
        let (adb_bin, serial) = self.adb_pair(instance_id)?;
        Self::run_adb_stdout(
            &adb_bin,
            &serial,
            &["shell", "am", "force-stop", package_name],
        )?;
        Ok(())
    }

    fn foreground_app(&self, instance_id: Uuid) -> ContractResult<Option<String>> {
        let (adb_bin, serial) = self.adb_pair(instance_id)?;
        let out = Self::run_adb_stdout(
            &adb_bin,
            &serial,
            &["shell", "dumpsys", "activity", "activities"],
        )
        .unwrap_or_default();
        for line in out.lines() {
            let trimmed = line.trim();
            if trimmed.contains("topResumedActivity=") || trimmed.contains("mResumedActivity:") {
                if let Some(tok) = trimmed
                    .split_whitespace()
                    .find(|t| t.contains('/') && t.contains('.'))
                {
                    let pkg = tok
                        .split('/')
                        .next()
                        .unwrap_or("")
                        .trim_matches(|c| c == '{' || c == '}');
                    if !pkg.is_empty() {
                        return Ok(Some(pkg.to_string()));
                    }
                }
            }
        }
        Ok(None)
    }

    fn set_clipboard(&self, instance_id: Uuid, text: &str) -> ContractResult<()> {
        if let Some(mut grpc) = self
            .rt_handle
            .block_on(self.state.get_or_connect_grpc(instance_id))
        {
            if self
                .rt_handle
                .block_on(grpc.set_clipboard(text.to_string()))
                .is_ok()
            {
                return Ok(());
            }
        }
        let (adb_bin, serial) = self.adb_pair(instance_id)?;
        adb_set_clipboard(&adb_bin, &serial, text)
            .map_err(|e| ContractError::Internal(e.to_string()))
    }

    fn poll_notifications(&self, instance_id: Uuid) -> ContractResult<Vec<GuestNotification>> {
        let (adb_bin, serial) = self.adb_pair(instance_id)?;
        let out = Self::run_adb_stdout(
            &adb_bin,
            &serial,
            &["shell", "dumpsys", "notification", "--noredact"],
        )
        .unwrap_or_default();
        let mut results = Vec::new();
        for line in out.lines() {
            if let Some(rest) = line.trim().strip_prefix("NotificationRecord(") {
                if let Some(pkg_part) = rest.split("pkg=").nth(1) {
                    let pkg = pkg_part.split_whitespace().next().unwrap_or("").to_string();
                    if !pkg.is_empty() && results.len() < 20 {
                        results.push(GuestNotification {
                            app_label: pkg.clone(),
                            package_name: pkg,
                            title: String::new(),
                            text: String::new(),
                            posted_at_ms: Utc::now().timestamp_millis(),
                        });
                    }
                }
            }
        }
        Ok(results)
    }
}

fn android_keycode_to_w3c(keycode: u32) -> Option<&'static str> {
    Some(match keycode {
        3 => "GoHome",
        4 => "GoBack",
        19 => "ArrowUp",
        20 => "ArrowDown",
        21 => "ArrowLeft",
        22 => "ArrowRight",
        24 => "AudioVolumeUp",
        25 => "AudioVolumeDown",
        26 => "Power",
        61 => "Tab",
        62 => " ",
        66 => "Enter",
        67 => "Backspace",
        111 => "Escape",
        187 => "AppSwitch",
        _ => return None,
    })
}

/// Strictly validate and encode `TypeText` for `adb shell input text` fallback (P0-02).
pub(crate) fn encode_adb_safe_input_text(text: &str) -> ContractResult<String> {
    if text.is_empty() || text.len() > 512 {
        return Err(ContractError::InvalidArgument(
            "ADB TypeText length must be 1..=512 characters".into(),
        ));
    }
    let mut out = String::with_capacity(text.len() + 16);
    for ch in text.chars() {
        if ch == ' ' {
            out.push_str("%s");
        } else if ch.is_ascii_alphanumeric()
            || matches!(ch, '.' | '_' | '-' | ':' | '@' | '/' | '+' | ',' | '=')
        {
            out.push(ch);
        } else {
            return Err(ContractError::InvalidArgument(format!(
                "ADB TypeText fallback rejected unsafe character `{ch}`; use persistent gRPC transport"
            )));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::encode_adb_safe_input_text;

    #[test]
    fn adb_safe_text_blocks_shell_injection_metacharacters() {
        assert_eq!(
            encode_adb_safe_input_text("Hello World_123").unwrap(),
            "Hello%sWorld_123"
        );
        for evil in [
            "ok; id",
            "$(whoami)",
            "`uname -a`",
            "a|b",
            "a&&reboot",
            "a\nb",
            "\"quote\"",
            "'single'",
            "a>out",
        ] {
            assert!(
                encode_adb_safe_input_text(evil).is_err(),
                "must reject shell metacharacter payload: {evil}"
            );
        }
    }
}
