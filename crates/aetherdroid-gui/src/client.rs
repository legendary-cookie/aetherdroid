//! Native Rust HTTP client & auto-daemon launcher for AetherDroid GUI.

use aetherdroid_core::{InstanceConfig, InstanceMetrics};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const CREATE_SUSPENDED: u32 = 0x0000_0004;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceView {
    pub config: InstanceConfig,
    pub metrics: InstanceMetrics,
}

#[derive(Debug, Clone)]
pub struct LocalApk {
    pub name: String,
    pub path: String,
    #[allow(dead_code)]
    pub size_mb: f64,
}

pub type ApiClient = DaemonClient;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedDaemonIdentity {
    pub pid: u32,
    pub creation_filetime: u64,
    pub image_path: String,
    pub sha256: String,
}

#[derive(Clone)]
pub struct DaemonClient {
    pub base_url: String,
    pub port: u16,
    pub token: String,
    pub data_dir: PathBuf,
    pub autostart_block_reason: Option<String>,
    verified_daemon: std::sync::Arc<parking_lot::Mutex<Option<VerifiedDaemonIdentity>>>,
    http: reqwest::blocking::Client,
}

/// Positively verify that the loopback listener on `port` is our exact trusted `aetherdroidd.exe`
/// executable (matching both executable filename and SHA-256 digest of the local trusted daemon
/// binary, not merely absent from the quarantine denylist, P0-1).
pub fn verify_listening_daemon_identity(port: u16) -> Result<VerifiedDaemonIdentity, String> {
    let coord = aetherdroid_lab::LabCoordinator::open_default().map_err(|e| e.to_string())?;
    let manifest = coord.load_manifest().map_err(|e| e.to_string())?;
    let expected_bin = find_daemon_binary().ok_or_else(|| {
        "trusted local aetherdroidd.exe binary not found; refusing unverified loopback listener"
            .to_string()
    })?;
    let expected_sha = aetherdroid_lab::verify_binary_not_quarantined(&expected_bin, &manifest)
        .map_err(|e| {
            format!(
                "trusted local daemon {} blocked: {e}",
                expected_bin.display()
            )
        })?;

    let pid = aetherdroid_lab::query_listening_pid_for_port(port)
        .map_err(|e| format!("failed inspecting listening daemon on port {port}: {e}"))?
        .ok_or_else(|| format!("no listening daemon PID found on port {port}"))?;
    let ident = aetherdroid_lab::query_exact_process_identity(pid)
        .map_err(|e| format!("failed verifying listening daemon PID {pid}: {e}"))?;
    if !ident
        .executable_name
        .eq_ignore_ascii_case("aetherdroidd.exe")
    {
        return Err(format!(
            "port {port} is occupied by unexpected process `{}` (PID {pid}); refusing to transmit HostAdmin credentials",
            ident.executable_name
        ));
    }
    let live_sha = aetherdroid_lab::verify_binary_not_quarantined(
        std::path::Path::new(&ident.image_path),
        &manifest,
    )
    .map_err(|e| format!("running daemon PID {pid} blocked: {e}"))?;
    if live_sha != expected_sha {
        return Err(format!(
            "listening daemon PID {pid} ({}) SHA-256 mismatch ({live_sha} != expected {expected_sha}); refusing to transmit HostAdmin credentials",
            ident.image_path
        ));
    }
    Ok(VerifiedDaemonIdentity {
        pid,
        creation_filetime: ident.creation_filetime,
        image_path: ident.image_path,
        sha256: live_sha,
    })
}

impl DaemonClient {
    pub fn connect_or_autostart() -> Self {
        let port: u16 = std::env::var("AETHERDROID_DAEMON_PORT")
            .ok()
            .and_then(|v| v.parse::<u16>().ok())
            .unwrap_or(47290);
        let no_autostart = std::env::var("AETHERDROID_NO_AUTOSTART")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        let addr = format!("127.0.0.1:{port}");
        let data_dir = default_data_dir();
        let mut startup_trust_error = None;
        let mut verified_identity: Option<VerifiedDaemonIdentity> = None;

        if !no_autostart
            && TcpStream::connect_timeout(&addr.parse().unwrap(), Duration::from_millis(200))
                .is_err()
        {
            if let Some(bin) = find_daemon_binary() {
                let safety = crate::lab_safety::LabSafetySnapshot::inspect(Some(&bin));
                if let Err(reason) = safety.evaluate_autostart_gate() {
                    startup_trust_error = Some(reason);
                } else {
                    match aetherdroid_lab::LabCoordinator::open_default()
                        .and_then(|c| c.load_manifest())
                        .and_then(|m| aetherdroid_lab::verify_binary_not_quarantined(&bin, &m))
                    {
                        Ok(expected_sha) => {
                            let policy_arg = std::env::var("AETHER_GRAPHICS_POLICY")
                                .ok()
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or_else(|| safety.graphics_mode.policy_arg().into());
                            let mut cmd = Command::new(&bin);
                            cmd.args([
                                "--data-dir",
                                &data_dir.to_string_lossy(),
                                "--bind",
                                "127.0.0.1",
                                "--port",
                                &port.to_string(),
                                "--graphics-policy",
                                &policy_arg,
                            ])
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null());
                            #[cfg(windows)]
                            cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
                            match cmd.spawn() {
                                Err(e) => {
                                    startup_trust_error = Some(format!(
                                        "Failed to start daemon {}: {e}",
                                        bin.display()
                                    ));
                                }
                                Ok(mut child) => {
                                    let child_pid = child.id();
                                    // Verify the exact suspended spawned binary identity BEFORE resuming (P1-16).
                                    let pre_resume_check =
                                        aetherdroid_lab::query_exact_process_identity(child_pid)
                                            .and_then(|ident| {
                                                let coord =
                                                    aetherdroid_lab::LabCoordinator::open_default()?;
                                                let manifest = coord.load_manifest()?;
                                                let spawned_sha =
                                                    aetherdroid_lab::verify_binary_not_quarantined(
                                                        std::path::Path::new(&ident.image_path),
                                                        &manifest,
                                                    )?;
                                                if spawned_sha != expected_sha {
                                                    return Err(aetherdroid_lab::LabError::BinaryVerification(format!(
                                                        "spawned daemon binary changed before resume ({spawned_sha} != {expected_sha})"
                                                    )));
                                                }
                                                aetherdroid_lab::resume_suspended_process(child_pid)?;
                                                Ok(())
                                            });
                                    if let Err(e) = pre_resume_check {
                                        let _ = child.kill();
                                        let _ = child.wait();
                                        startup_trust_error = Some(format!(
                                            "Aborted unverified spawned daemon PID {child_pid}: {e}"
                                        ));
                                    } else {
                                        for _ in 0..25 {
                                            if TcpStream::connect_timeout(
                                                &addr.parse().unwrap(),
                                                Duration::from_millis(150),
                                            )
                                            .is_ok()
                                            {
                                                break;
                                            }
                                            std::thread::sleep(Duration::from_millis(150));
                                        }
                                        match verify_listening_daemon_identity(port) {
                                            Ok(live)
                                                if live.pid != child_pid
                                                    || live.sha256 != expected_sha =>
                                            {
                                                startup_trust_error = Some(format!(
                                                    "Listening daemon identity mismatch (pid={} expected={child_pid}, sha={})",
                                                    live.pid, live.sha256
                                                ));
                                            }
                                            Ok(live) => verified_identity = Some(live),
                                            Err(e) => startup_trust_error = Some(e),
                                        }
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            startup_trust_error = Some(format!(
                                "Refused to start unverified/quarantined daemon {}: {e}",
                                bin.display()
                            ));
                        }
                    }
                }
            } else {
                startup_trust_error = Some("aetherdroidd.exe binary not found".into());
            }
        } else {
            // Always positively verify an existing listener BEFORE loading or transmitting credentials (P0-1).
            match verify_listening_daemon_identity(port) {
                Ok(live) => verified_identity = Some(live),
                Err(e) => {
                    if TcpStream::connect_timeout(
                        &addr.parse().unwrap(),
                        Duration::from_millis(200),
                    )
                    .is_ok()
                        || !no_autostart
                    {
                        startup_trust_error = Some(e);
                    }
                }
            }
        }

        // Never load HostAdmin token into memory if listener trust verification failed (P0-1).
        let token = if startup_trust_error.is_none() && verified_identity.is_some() {
            fs::read_to_string(data_dir.join("api.token"))
                .map(|s| s.trim().to_string())
                .unwrap_or_default()
        } else {
            String::new()
        };

        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(120))
            .build()
            .expect("reqwest client");

        Self {
            base_url: format!("http://{addr}"),
            port,
            token,
            data_dir,
            autostart_block_reason: startup_trust_error,
            verified_daemon: std::sync::Arc::new(parking_lot::Mutex::new(verified_identity)),
            http,
        }
    }

    /// Sealed offline client used exclusively in `--qa-fixture` mode: never reads `api.token`,
    /// never autospawns `aetherdroidd.exe`, and fails closed on every HTTP/stream call.
    pub fn offline_stub() -> Self {
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .expect("reqwest client");
        Self {
            base_url: "http://127.0.0.1:0".into(),
            port: 0,
            token: String::new(),
            data_dir: default_data_dir(),
            autostart_block_reason: Some("Offline QA fixture mode — live daemon disabled".into()),
            verified_daemon: std::sync::Arc::new(parking_lot::Mutex::new(None)),
            http,
        }
    }

    /// Re-verify that the current IPv4 loopback TCP listener on `self.port` matches our positively
    /// verified `aetherdroidd.exe` `(pid, creation_filetime, image_path, sha256)` BEFORE transmitting
    /// the HostAdmin bearer token on any HTTP or streaming request (P0-1).
    pub fn ensure_verified_listener(&self) -> Result<(), String> {
        if let Some(ref reason) = self.autostart_block_reason {
            return Err(format!("Blocked unverified daemon request: {reason}"));
        }
        if self.token.is_empty() {
            return Err("Daemon HostAdmin token unavailable (daemon unverified)".into());
        }
        let pid = aetherdroid_lab::query_listening_pid_for_port(self.port)
            .map_err(|e| format!("failed inspecting listener on port {}: {e}", self.port))?
            .ok_or_else(|| format!("no verified daemon listening on port {}", self.port))?;
        let live_ident = aetherdroid_lab::query_exact_process_identity(pid)
            .map_err(|e| format!("failed inspecting listener PID {pid}: {e}"))?;
        {
            let pinned = self.verified_daemon.lock();
            if let Some(ref v) = *pinned {
                if v.pid == live_ident.pid
                    && v.creation_filetime == live_ident.creation_filetime
                    && v.image_path == live_ident.image_path
                {
                    return Ok(());
                }
            }
        }
        // Listener changed or not yet pinned -> require full positive executable digest verification!
        match verify_listening_daemon_identity(self.port) {
            Ok(new_verified) => {
                *self.verified_daemon.lock() = Some(new_verified);
                Ok(())
            }
            Err(e) => {
                *self.verified_daemon.lock() = None;
                Err(e)
            }
        }
    }

    /// Open a long-lived streaming GET response (e.g. `/stream.rgba` or `/stream.h264`) AFTER
    /// verifying exact daemon listener identity (P0-1: no unverified streaming requests and no
    /// bearer tokens passed through child-process command-line arguments).
    pub fn open_verified_stream(&self, path: &str) -> Result<reqwest::blocking::Response, String> {
        self.ensure_verified_listener()?;
        let stream_http = reqwest::blocking::Client::builder()
            .timeout(None)
            .connect_timeout(Duration::from_secs(3))
            .build()
            .map_err(|e| e.to_string())?;
        let res = stream_http
            .get(format!("{}{path}", self.base_url))
            .bearer_auth(&self.token)
            .send()
            .map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("HTTP {}", res.status()));
        }
        Ok(res)
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn fetch_image(&self, path: &str) -> Result<egui::ColorImage, String> {
        self.ensure_verified_listener()?;
        let res = self
            .http
            .get(format!("{}{path}", self.base_url))
            .bearer_auth(&self.token)
            .send()
            .map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("HTTP {}", res.status()));
        }
        let bytes = res.bytes().map_err(|e| e.to_string())?;
        let img = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
        let rgba = img.to_rgba8();
        let size = [rgba.width() as usize, rgba.height() as usize];
        Ok(egui::ColorImage::from_rgba_unmultiplied(
            size,
            rgba.as_raw(),
        ))
    }

    pub fn reload_token(&mut self) {
        if self.autostart_block_reason.is_some() {
            self.token.clear();
            return;
        }
        match verify_listening_daemon_identity(self.port) {
            Ok(v) => {
                *self.verified_daemon.lock() = Some(v);
                if let Ok(tok) = fs::read_to_string(self.data_dir.join("api.token")) {
                    let trimmed = tok.trim().to_string();
                    if !trimmed.is_empty() {
                        self.token = trimmed;
                    }
                }
            }
            Err(_) => {
                *self.verified_daemon.lock() = None;
                self.token.clear();
            }
        }
    }

    pub fn get_json(&self, path: &str) -> Result<Value, String> {
        self.ensure_verified_listener()?;
        let res = self
            .http
            .get(format!("{}{path}", self.base_url))
            .bearer_auth(&self.token)
            .send()
            .map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!(
                "HTTP {}: {}",
                res.status(),
                res.text().unwrap_or_default()
            ));
        }
        res.json::<Value>().map_err(|e| e.to_string())
    }

    pub fn get_instances(&self) -> Result<Vec<InstanceView>, String> {
        self.ensure_verified_listener()?;
        let res = self
            .http
            .get(format!("{}/api/v1/instances", self.base_url))
            .bearer_auth(&self.token)
            .send()
            .map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("HTTP {}", res.status()));
        }
        res.json::<Vec<InstanceView>>().map_err(|e| e.to_string())
    }

    pub fn post_json(&self, path: &str, body: Option<Value>) -> Result<Value, String> {
        self.ensure_verified_listener()?;
        let mut req = self
            .http
            .post(format!("{}{path}", self.base_url))
            .bearer_auth(&self.token);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let res = req.send().map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!(
                "HTTP {}: {}",
                res.status(),
                res.text().unwrap_or_default()
            ));
        }
        res.json::<Value>()
            .or_else(|_| Ok(serde_json::json!({ "ok": true })))
    }

    pub fn delete(&self, path: &str) -> Result<(), String> {
        self.ensure_verified_listener()?;
        let res = self
            .http
            .delete(format!("{}{path}", self.base_url))
            .bearer_auth(&self.token)
            .send()
            .map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("HTTP {}", res.status()));
        }
        Ok(())
    }

    #[allow(dead_code)]
    pub fn fetch_png(&self, path: &str) -> Result<egui::ColorImage, String> {
        self.ensure_verified_listener()?;
        let res = self
            .http
            .get(format!("{}{path}", self.base_url))
            .bearer_auth(&self.token)
            .timeout(Duration::from_secs(4))
            .send()
            .map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("HTTP {}", res.status()));
        }
        let bytes = res.bytes().map_err(|e| e.to_string())?;
        let img = image::load_from_memory(&bytes)
            .map_err(|e| e.to_string())?
            .to_rgba8();
        let size = [img.width() as usize, img.height() as usize];
        Ok(egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()))
    }
}

pub fn default_data_dir() -> PathBuf {
    if let Ok(explicit) = std::env::var("AETHERDROID_DATA_DIR") {
        if !explicit.trim().is_empty() {
            return PathBuf::from(explicit);
        }
    }
    directories::ProjectDirs::from("dev", "aetherdroid", "AetherDroid")
        .map(|d| d.data_local_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from(".aetherdroid-data"))
}

pub fn find_daemon_binary() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(env_bin) = std::env::var("AETHERDROID_DAEMON_BIN") {
        candidates.push(PathBuf::from(env_bin));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("aetherdroidd.exe"));
            if let Some(p1) = dir.parent() {
                candidates.push(p1.join("aetherdroidd.exe"));
                candidates.push(p1.join("bin").join("aetherdroidd.exe"));
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("target").join("release").join("aetherdroidd.exe"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

pub fn list_local_apks() -> Vec<LocalApk> {
    let mut dirs = vec![default_data_dir().join("apks")];
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd.join("test-apks"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            dirs.push(d.join("companion"));
            dirs.push(d.join("apks"));
            if let Some(p1) = d.parent() {
                if let Some(p2) = p1.parent() {
                    dirs.push(p2.join("test-apks"));
                }
            }
        }
    }
    let mut out = Vec::new();
    for dir in dirs {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                    if matches!(
                        ext.to_ascii_lowercase().as_str(),
                        "apk" | "xapk" | "apks" | "apkm"
                    ) {
                        let size_mb = entry
                            .metadata()
                            .map(|m| m.len() as f64 / (1024.0 * 1024.0))
                            .unwrap_or(0.0);
                        out.push(LocalApk {
                            name: entry.file_name().to_string_lossy().to_string(),
                            path: p.to_string_lossy().to_string(),
                            size_mb,
                        });
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

#[allow(dead_code)]
pub fn open_data_folder() {
    let dir = default_data_dir();
    let _ = fs::create_dir_all(&dir);
    #[cfg(windows)]
    {
        let _ = Command::new("explorer").arg(&dir).spawn();
    }
}
