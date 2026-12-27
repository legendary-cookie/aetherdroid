#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::Serialize;
use std::fs;
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{LogicalSize, Manager, Size, WindowEvent};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static MINIMIZE_TO_TRAY: AtomicBool = AtomicBool::new(true);

#[derive(Debug, Clone, Serialize)]
struct DaemonConnection {
    daemon_url: String,
    token: String,
    auto_started: bool,
    data_dir: String,
}

#[derive(Debug, Clone, Serialize)]
struct LocalApkEntry {
    name: String,
    path: String,
    size_mb: f64,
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
                    if let Some(p3) = p2.parent() {
                        candidates.push(p3.join("target").join("release").join("aetherdroidd.exe"));
                    }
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
            let mut cmd = Command::new(bin);
            cmd.args([
                "--data-dir",
                &data_dir.to_string_lossy(),
                "--bind",
                "127.0.0.1",
                "--port",
                &port.to_string(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
            #[cfg(windows)]
            cmd.creation_flags(CREATE_NO_WINDOW);
            let _ = cmd.spawn();
            auto_started = true;
            for _ in 0..25 {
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

#[tauri::command]
fn set_minimize_to_tray(enabled: bool) {
    MINIMIZE_TO_TRAY.store(enabled, Ordering::Relaxed);
}

#[tauri::command]
fn set_always_on_top(window: tauri::Window, enabled: bool) -> Result<(), String> {
    window
        .set_always_on_top(enabled)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn set_fullscreen(window: tauri::Window, enabled: bool) -> Result<(), String> {
    window.set_fullscreen(enabled).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_mini_mode(window: tauri::Window, enabled: bool) -> Result<(), String> {
    let size = if enabled {
        Size::Logical(LogicalSize::new(760.0, 520.0))
    } else {
        Size::Logical(LogicalSize::new(1440.0, 900.0))
    };
    window.set_size(size).map_err(|e| e.to_string())
}

#[tauri::command]
fn list_local_apks() -> Vec<LocalApkEntry> {
    let mut dirs = vec![
        PathBuf::from(r"C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\test-apks"),
        default_data_dir().join("apks"),
    ];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            dirs.push(d.join("companion"));
            dirs.push(d.join("apks"));
        }
    }
    let mut out = Vec::new();
    for dir in dirs {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                    let ext_l = ext.to_ascii_lowercase();
                    if matches!(ext_l.as_str(), "apk" | "xapk" | "apks" | "apkm") {
                        let size_mb = entry
                            .metadata()
                            .map(|m| (m.len() as f64 / (1024.0 * 1024.0) * 100.0).round() / 100.0)
                            .unwrap_or(0.0);
                        out.push(LocalApkEntry {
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

#[tauri::command]
fn open_data_folder() -> Result<(), String> {
    let dir = default_data_dir();
    let _ = fs::create_dir_all(&dir);
    #[cfg(windows)]
    {
        Command::new("explorer")
            .arg(&dir)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let show_item = MenuItem::with_id(app, "show", "Show AetherDroid", true, None::<&str>)?;
            let hide_item = MenuItem::with_id(
                app,
                "hide",
                "Hide to Tray (Keep AFK Running)",
                true,
                None::<&str>,
            )?;
            let quit_item = MenuItem::with_id(
                app,
                "quit",
                "Exit UI (Daemon Stays Active)",
                true,
                None::<&str>,
            )?;
            let menu = Menu::with_items(app, &[&show_item, &hide_item, &quit_item])?;

            let mut tray_builder = TrayIconBuilder::new()
                .menu(&menu)
                .tooltip("AetherDroid — Android Virtualization & AetherLink")
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.unminimize();
                            let _ = w.set_focus();
                        }
                    }
                    "hide" => {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.hide();
                        }
                    }
                    "quit" => {
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.unminimize();
                            let _ = w.set_focus();
                        }
                    }
                });

            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }
            let _ = tray_builder.build(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if MINIMIZE_TO_TRAY.load(Ordering::Relaxed) {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_daemon_connection,
            set_minimize_to_tray,
            set_always_on_top,
            set_fullscreen,
            set_mini_mode,
            list_local_apks,
            open_data_folder,
        ])
        .run(tauri::generate_context!())
        .expect("error while running AetherDroid desktop application");
}
