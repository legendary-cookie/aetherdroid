#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::Serialize;
use std::fs;
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

#[derive(Debug, Clone, Serialize)]
struct DaemonConnection {
    daemon_url: String,
    token: String,
    auto_started: bool,
    data_dir: String,
}

fn default_data_dir() -> PathBuf {
    directories::ProjectDirs::from("dev", "aetherdroid", "AetherDroid")
        .map(|d| d.data_local_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from(".aetherdroid-data"))
}

fn find_daemon_binary() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("aetherdroidd.exe"));
            if let Some(p1) = dir.parent() {
                candidates.push(p1.join("aetherdroidd.exe"));
                if let Some(p2) = p1.parent() {
                    candidates.push(p2.join("target").join("release").join("aetherdroidd.exe"));
                }
            }
        }
    }
    candidates.push(PathBuf::from(
        r"C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\target\release\aetherdroidd.exe",
    ));
    candidates.into_iter().find(|p| p.exists())
}

#[tauri::command]
fn get_daemon_connection() -> Result<DaemonConnection, String> {
    let port: u16 = 47290;
    let addr = format!("127.0.0.1:{port}");
    let data_dir = default_data_dir();
    let mut auto_started = false;

    if TcpStream::connect_timeout(&addr.parse().unwrap(), Duration::from_millis(250)).is_err() {
        if let Some(bin) = find_daemon_binary() {
            let _ = Command::new(bin)
                .args([
                    "--data-dir",
                    &data_dir.to_string_lossy(),
                    "--bind",
                    "127.0.0.1",
                    "--port",
                    &port.to_string(),
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            auto_started = true;
            for _ in 0..20 {
                if TcpStream::connect_timeout(&addr.parse().unwrap(), Duration::from_millis(150))
                    .is_ok()
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(150));
            }
        }
    }

    let token_path = data_dir.join("api.token");
    let token = fs::read_to_string(&token_path)
        .map(|s| s.trim().to_string())
        .unwrap_or_default();

    Ok(DaemonConnection {
        daemon_url: format!("http://{addr}"),
        token,
        auto_started,
        data_dir: data_dir.to_string_lossy().to_string(),
    })
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![get_daemon_connection])
        .run(tauri::generate_context!())
        .expect("error while running AetherDroid desktop application");
}
