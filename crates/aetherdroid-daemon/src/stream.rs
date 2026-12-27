//! Low-latency H.264 video streaming (Android `screenrecord` & Windows Desktop AMF/NVENC/QSV),
//! compact JPEG thumbnail encoding, monitor enumeration, and real Win32 window arrangement.

use aetherdroid_backend::EmulatorGrpcClient;
use axum::body::Body;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::StreamExt;

static FFMPEG_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
static HW_ENCODER: OnceLock<String> = OnceLock::new();

pub fn find_ffmpeg() -> Option<PathBuf> {
    FFMPEG_PATH
        .get_or_init(|| {
            if let Ok(out) = Command::new("where").arg("ffmpeg.exe").output() {
                if out.status.success() {
                    if let Some(line) = String::from_utf8_lossy(&out.stdout).lines().next() {
                        let p = PathBuf::from(line.trim());
                        if p.exists() {
                            return Some(p);
                        }
                    }
                }
            }
            let fallbacks = [
                r"C:\Users\Zhen Li\AppData\Local\Microsoft\WinGet\Links\ffmpeg.exe",
                r"C:\Program Files\ffmpeg\bin\ffmpeg.exe",
            ];
            fallbacks.iter().map(PathBuf::from).find(|p| p.exists())
        })
        .clone()
}

pub fn detect_hw_encoder() -> &'static str {
    HW_ENCODER
        .get_or_init(|| {
            let Some(ff) = find_ffmpeg() else {
                return "none".into();
            };
            let out = Command::new(&ff)
                .args(["-hide_banner", "-encoders"])
                .output();
            let txt = out
                .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
                .unwrap_or_default();
            // Probe actual GPU vendor via DXGI/sysinfo or test AMF/NVENC/QSV availability
            for enc in ["h264_amf", "h264_nvenc", "h264_qsv"] {
                if txt.contains(enc) {
                    let test = Command::new(&ff)
                        .args([
                            "-hide_banner",
                            "-f",
                            "lavfi",
                            "-i",
                            "color=c=black:s=256x256:d=0.05",
                            "-vf",
                            "format=nv12",
                            "-c:v",
                            enc,
                            "-f",
                            "null",
                            "-",
                        ])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                    if test.is_ok_and(|s| s.success()) {
                        return enc.into();
                    }
                }
            }
            if txt.contains("libx264") {
                "libx264".into()
            } else {
                "none".into()
            }
        })
        .as_str()
}

/// Stream continuous Annex-B H.264 directly from an Android 14+ guest via `adb exec-out screenrecord`.
/// Automatically chains 180s segments seamlessly and terminates immediately on client disconnect OR
/// session revocation / AetherLink disablement (`is_still_authorized`).
pub fn stream_android_h264(
    adb_bin: PathBuf,
    serial: String,
    bitrate: u32,
    size: Option<String>,
    is_still_authorized: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
) -> Body {
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
    let safe_bitrate = bitrate.clamp(500_000, 20_000_000);
    let safe_size = size.filter(|s| {
        s.len() <= 12 && s.chars().all(|c| c.is_ascii_digit() || c == 'x') && s.contains('x')
    });

    tokio::spawn(async move {
        loop {
            let mut cmd = tokio::process::Command::new(&adb_bin);
            cmd.arg("-s")
                .arg(&serial)
                .arg("exec-out")
                .arg("screenrecord")
                .arg("--output-format=h264")
                .arg("--bit-rate")
                .arg(safe_bitrate.to_string())
                .arg("--time-limit")
                .arg("180");
            if let Some(ref sz) = safe_size {
                cmd.arg("--size").arg(sz);
            }
            cmd.arg("-")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true);

            let Ok(mut child) = cmd.spawn() else {
                break;
            };
            let Some(mut stdout) = child.stdout.take() else {
                let _ = child.kill().await;
                break;
            };

            // Prompt SurfaceFlinger once so static home screens immediately emit SPS/PPS + initial IDR frame
            let adb_nudge = adb_bin.clone();
            let ser_nudge = serial.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                let _ = tokio::process::Command::new(&adb_nudge)
                    .args(["-s", &ser_nudge, "shell", "input", "keyevent", "0"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .await;
            });

            let mut buf = vec![0u8; 32 * 1024];
            let mut client_closed = false;
            let mut any_bytes = false;
            loop {
                if !is_still_authorized() {
                    client_closed = true;
                    break;
                }
                match tokio::time::timeout(
                    std::time::Duration::from_millis(500),
                    stdout.read(&mut buf),
                )
                .await
                {
                    Ok(Ok(0)) => break,
                    Ok(Ok(n)) => {
                        any_bytes = true;
                        if tx
                            .send(Ok(Bytes::copy_from_slice(&buf[..n])))
                            .await
                            .is_err()
                        {
                            client_closed = true;
                            break;
                        }
                    }
                    Ok(Err(_)) => {
                        client_closed = true;
                        break;
                    }
                    Err(_) => {
                        // Read idle timeout -> loop immediately re-checks authorization & client liveness
                        if tx.is_closed() {
                            client_closed = true;
                            break;
                        }
                    }
                }
            }
            let _ = child.kill().await;
            if client_closed || !any_bytes {
                break;
            }
        }
    });

    Body::from_stream(ReceiverStream::new(rx))
}

/// Stream continuous uncompressed `RGBA8888` frames directly from `emulator.exe`'s built-in
/// gRPC `EmulatorController::streamScreenshot` (60+ FPS, zero PNG overhead, zero FFmpeg!).
/// Wire framing per frame: `[u32 LE width][u32 LE height][u32 LE seq][u32 LE payload_len][RGBA bytes]`.
pub fn stream_android_rgba_grpc(
    grpc_port: u16,
    width: u32,
    height: u32,
    is_still_authorized: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
) -> Body {
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(8);
    let req_w = width.clamp(240, 1920) & !1;
    let req_h = height.clamp(240, 1920) & !1;

    tokio::spawn(async move {
        let Ok(mut client) = EmulatorGrpcClient::connect(grpc_port).await else {
            return;
        };
        let Ok(mut stream) = client.stream_screenshot_rgba(req_w, req_h).await else {
            return;
        };
        while is_still_authorized() && !tx.is_closed() {
            match tokio::time::timeout(std::time::Duration::from_millis(500), stream.next()).await {
                Ok(Some(Ok(frame))) => {
                    let (w, h) = frame.resolved_dims();
                    let expected = (w as usize) * (h as usize) * 4;
                    if w == 0 || h == 0 || frame.image.len() < expected {
                        continue;
                    }
                    let mut packet = Vec::with_capacity(16 + expected);
                    packet.extend_from_slice(&w.to_le_bytes());
                    packet.extend_from_slice(&h.to_le_bytes());
                    packet.extend_from_slice(&frame.seq.to_le_bytes());
                    packet.extend_from_slice(&(expected as u32).to_le_bytes());
                    packet.extend_from_slice(&frame.image[..expected]);
                    if tx.send(Ok(Bytes::from(packet))).await.is_err() {
                        break;
                    }
                }
                Ok(Some(Err(_))) | Ok(None) => break,
                Err(_) => continue,
            }
        }
    });

    Body::from_stream(ReceiverStream::new(rx))
}

/// Stream hitch-free hardware-encoded Annex-B H.264 for AetherLink by piping `EmulatorController`
/// gRPC `RGBA8888` frames directly into the host GPU encoder (`h264_amf` / `h264_nvenc` / `h264_qsv`).
/// Completely eliminates the 180-second `adb screenrecord` restart hitch!
pub fn stream_android_h264_from_grpc(
    grpc_port: u16,
    width: u32,
    height: u32,
    bitrate_bps: u32,
    is_still_authorized: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
) -> Option<Body> {
    let ff = find_ffmpeg()?;
    let enc = detect_hw_encoder();
    if enc == "none" {
        return None;
    }

    let safe_w = width.clamp(360, 1920) & !1;
    let safe_h = height.clamp(360, 1920) & !1;
    let safe_br = format!("{}k", (bitrate_bps / 1000).clamp(500, 20_000));
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);

    tokio::spawn(async move {
        let Ok(mut client) = EmulatorGrpcClient::connect(grpc_port).await else {
            return;
        };
        let Ok(mut stream) = client.stream_screenshot_rgba(safe_w, safe_h).await else {
            return;
        };
        let first =
            match tokio::time::timeout(std::time::Duration::from_secs(3), stream.next()).await {
                Ok(Some(Ok(f))) => f,
                _ => return,
            };
        let (fw, fh) = first.resolved_dims();
        let frame_bytes = (fw as usize) * (fh as usize) * 4;
        if fw == 0 || fh == 0 || first.image.len() < frame_bytes {
            return;
        }

        let mut cmd = tokio::process::Command::new(&ff);
        cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-video_size",
            &format!("{fw}x{fh}"),
            "-framerate",
            "60",
            "-i",
            "pipe:0",
            "-vf",
            "format=nv12",
            "-c:v",
            enc,
        ]);
        match enc {
            "h264_amf" => {
                cmd.args(["-usage", "ultralowlatency", "-quality", "speed", "-g", "60"]);
            }
            "h264_nvenc" => {
                cmd.args(["-preset", "p1", "-tune", "ull", "-g", "60"]);
            }
            "h264_qsv" => {
                cmd.args(["-preset", "veryfast", "-low_power", "1", "-g", "60"]);
            }
            _ => {
                cmd.args(["-preset", "ultrafast", "-tune", "zerolatency", "-g", "60"]);
            }
        }
        cmd.args(["-b:v", &safe_br, "-f", "h264", "pipe:1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);

        let Ok(mut child) = cmd.spawn() else {
            return;
        };
        let Some(mut stdin) = child.stdin.take() else {
            let _ = child.kill().await;
            return;
        };
        let Some(mut stdout) = child.stdout.take() else {
            let _ = child.kill().await;
            return;
        };

        let auth_w = is_still_authorized.clone();
        let writer = tokio::spawn(async move {
            let mut last_rgba = first.image[..frame_bytes].to_vec();
            if stdin.write_all(&last_rgba).await.is_err() {
                return;
            }
            let mut keepalive = tokio::time::interval(std::time::Duration::from_millis(33));
            loop {
                if !auth_w() {
                    break;
                }
                tokio::select! {
                    next = stream.next() => {
                        match next {
                            Some(Ok(f)) if f.image.len() >= frame_bytes => {
                                last_rgba.copy_from_slice(&f.image[..frame_bytes]);
                                if stdin.write_all(&last_rgba).await.is_err() {
                                    break;
                                }
                            }
                            Some(Ok(_)) => continue,
                            _ => break,
                        }
                    }
                    _ = keepalive.tick() => {
                        if stdin.write_all(&last_rgba).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });

        let mut buf = vec![0u8; 32 * 1024];
        loop {
            if !is_still_authorized() || tx.is_closed() {
                break;
            }
            match tokio::time::timeout(std::time::Duration::from_millis(500), stdout.read(&mut buf))
                .await
            {
                Ok(Ok(0)) | Ok(Err(_)) => break,
                Ok(Ok(n)) => {
                    if tx
                        .send(Ok(Bytes::copy_from_slice(&buf[..n])))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Err(_) => continue,
            }
        }
        writer.abort();
        let _ = child.kill().await;
    });

    Some(Body::from_stream(ReceiverStream::new(rx)))
}

/// Encode raw RGBA8888 pixels directly into compact JPEG (bypasses `adb screencap` PNG!).
pub fn rgba_to_jpeg(rgba: &[u8], width: u32, height: u32, quality: u8) -> Option<Vec<u8>> {
    let img = image::RgbaImage::from_raw(width, height, rgba.to_vec())?;
    let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
    let mut out = Vec::with_capacity((width * height) as usize / 6);
    let mut enc =
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(35, 95));
    enc.encode_image(&rgb).ok()?;
    Some(out)
}

/// Stream continuous hardware-encoded Annex-B H.264 of the Windows desktop using AMF/NVENC/QSV/x264.
/// Terminates capture immediately when `is_still_authorized()` returns false (revocation / desktop disable).
#[allow(clippy::too_many_arguments)]
pub fn stream_desktop_h264(
    width: u32,
    height: u32,
    fps: u32,
    bitrate_mbps: u32,
    offset_x: i32,
    offset_y: i32,
    src_size: Option<(u32, u32)>,
    is_still_authorized: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
) -> Option<Body> {
    let ff = find_ffmpeg()?;
    let enc = detect_hw_encoder();
    if enc == "none" {
        return None;
    }

    let safe_w = width.clamp(640, 2560) & !1;
    let safe_h = height.clamp(360, 1440) & !1;
    let safe_fps = fps.clamp(10, 60);
    let safe_br = format!("{}M", bitrate_mbps.clamp(1, 20));
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);

    tokio::spawn(async move {
        let mut cmd = tokio::process::Command::new(&ff);
        cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "gdigrab",
            "-framerate",
            &safe_fps.to_string(),
            "-offset_x",
            &offset_x.to_string(),
            "-offset_y",
            &offset_y.to_string(),
        ]);
        if let Some((sw, sh)) = src_size {
            cmd.args(["-video_size", &format!("{sw}x{sh}")]);
        }
        cmd.args([
            "-i",
            "desktop",
            "-vf",
            &format!("scale={safe_w}:{safe_h},format=nv12"),
            "-c:v",
            enc,
        ]);
        match enc {
            "h264_amf" => {
                cmd.args(["-usage", "ultralowlatency", "-quality", "speed", "-g", "30"]);
            }
            "h264_nvenc" => {
                cmd.args(["-preset", "p1", "-tune", "ull", "-g", "30"]);
            }
            "h264_qsv" => {
                cmd.args(["-preset", "veryfast", "-low_power", "1", "-g", "30"]);
            }
            _ => {
                cmd.args(["-preset", "ultrafast", "-tune", "zerolatency", "-g", "30"]);
            }
        }
        cmd.args(["-b:v", &safe_br, "-f", "h264", "pipe:1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        let Ok(mut child) = cmd.spawn() else {
            return;
        };
        let Some(mut stdout) = child.stdout.take() else {
            let _ = child.kill().await;
            return;
        };
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            if !is_still_authorized() || tx.is_closed() {
                break;
            }
            match tokio::time::timeout(std::time::Duration::from_millis(500), stdout.read(&mut buf))
                .await
            {
                Ok(Ok(0)) | Ok(Err(_)) => break,
                Ok(Ok(n)) => {
                    if tx
                        .send(Ok(Bytes::copy_from_slice(&buf[..n])))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Err(_) => continue,
            }
        }
        let _ = child.kill().await;
    });

    Some(Body::from_stream(ReceiverStream::new(rx)))
}

/// Convert PNG bytes to compact JPEG for low-bandwidth thumbnails.
pub fn png_to_jpeg(png_bytes: &[u8], quality: u8) -> Option<Vec<u8>> {
    let img = image::load_from_memory(png_bytes).ok()?;
    let rgb = img.to_rgb8();
    let mut out = Vec::with_capacity(png_bytes.len() / 4);
    let mut enc =
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(30, 95));
    enc.encode_image(&rgb).ok()?;
    Some(out)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub index: usize,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
}

/// Enumerate real host monitors via Windows Forms Screen API (fallback to 1920x1080 primary).
pub fn list_monitors() -> Vec<MonitorInfo> {
    #[cfg(target_os = "windows")]
    {
        let script = r#"
Add-Type -AssemblyName System.Windows.Forms
$i = 0
$list = [System.Windows.Forms.Screen]::AllScreens | ForEach-Object {
    [PSCustomObject]@{
        index = $i++
        name = $_.DeviceName
        x = $_.Bounds.X
        y = $_.Bounds.Y
        width = $_.Bounds.Width
        height = $_.Bounds.Height
        primary = $_.Primary
    }
}
ConvertTo-Json @($list) -Compress
"#;
        if let Ok(out) = Command::new("powershell")
            .args(["-NoProfile", "-Command", script])
            .output()
        {
            if out.status.success() {
                if let Ok(parsed) = serde_json::from_slice::<Vec<MonitorInfo>>(&out.stdout) {
                    if !parsed.is_empty() {
                        return parsed;
                    }
                }
            }
        }
    }
    vec![MonitorInfo {
        index: 0,
        name: "Primary monitor".into(),
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
        primary: true,
    }]
}

#[derive(Debug, Clone, Deserialize)]
pub struct ArrangeReq {
    pub layout: String, // "grid" | "cascade"
    pub per_row: Option<u32>,
    pub auto_resize: Option<bool>,
    pub keep_in_bounds: Option<bool>,
    pub monitor: Option<usize>,
    pub spacing: Option<i32>,
}

/// Real Win32 window tiling for all running AetherDroid emulator windows (`AetherDroid — <name>`).
pub fn arrange_windows(req: &ArrangeReq) -> usize {
    #[cfg(target_os = "windows")]
    {
        let monitors = list_monitors();
        let mon = monitors
            .get(req.monitor.unwrap_or(0))
            .or_else(|| monitors.first())
            .cloned()
            .unwrap_or(MonitorInfo {
                index: 0,
                name: "Primary".into(),
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                primary: true,
            });
        let per_row = req.per_row.unwrap_or(3).clamp(1, 6);
        let auto_resize = if req.auto_resize.unwrap_or(true) {
            "$true"
        } else {
            "$false"
        };
        let keep_in_bounds = if req.keep_in_bounds.unwrap_or(true) {
            "$true"
        } else {
            "$false"
        };
        let is_cascade = if req.layout.eq_ignore_ascii_case("cascade") {
            "$true"
        } else {
            "$false"
        };
        let gap = req.spacing.unwrap_or(8).clamp(0, 40);
        let script = format!(
            r#"
Add-Type @"
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public class WinArranger {{
    public delegate bool EnumProc(IntPtr hWnd, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc lpEnumFunc, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern int GetWindowText(IntPtr hWnd, StringBuilder lpString, int nMaxCount);
    [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr hWnd, int X, int Y, int nWidth, int nHeight, bool bRepaint);
    public static List<IntPtr> FindEmulatorWindows() {{
        var res = new List<IntPtr>();
        EnumWindows((h, l) => {{
            if (!IsWindowVisible(h)) return true;
            var sb = new StringBuilder(256);
            GetWindowText(h, sb, 256);
            var t = sb.ToString();
            if (t.StartsWith("AetherDroid — ") || t.StartsWith("Android Emulator - ")) res.Add(h);
            return true;
        }}, IntPtr.Zero);
        return res;
    }}
}}
"@
$wins = [WinArranger]::FindEmulatorWindows()
$mx = {mx}; $my = {my}; $mw = {mw}; $mh = {mh} - 48
$perRow = {per_row}; $gap = {gap}; $cascade = {is_cascade}; $autoResize = {auto_resize}; $keepInBounds = {keep_in_bounds}
$n = $wins.Count
if ($n -gt 0) {{
    $rows = [Math]::Max(1, [Math]::Ceiling($n / [double]$perRow))
    $cw = [int](($mw - ($perRow + 1) * $gap) / $perRow)
    $ch = [int](($mh - ($rows + 1) * $gap) / $rows)
    for ($i = 0; $i -lt $n; $i++) {{
        if ($cascade) {{
            $w = if ($autoResize) {{ [int]($mw * 0.55) }} else {{ 960 }}
            $h = if ($autoResize) {{ [int]($mh * 0.60) }} else {{ 580 }}
            $x = $mx + 32 + ($i * 42)
            $y = $my + 32 + ($i * 36)
            if ($keepInBounds) {{
                $x = [Math]::Min($x, $mx + $mw - $w)
                $y = [Math]::Min($y, $my + $mh - $h)
            }}
            [WinArranger]::MoveWindow($wins[$i], $x, $y, $w, $h, $true) | Out-Null
        }} else {{
            $r = [int][Math]::Floor($i / $perRow)
            $c = $i % $perRow
            $x = $mx + $gap + $c * ($cw + $gap)
            $y = $my + $gap + $r * ($ch + $gap)
            [WinArranger]::MoveWindow($wins[$i], $x, $y, $cw, $ch, $true) | Out-Null
        }}
    }}
}}
Write-Output $n
"#,
            mx = mon.x,
            my = mon.y,
            mw = mon.width,
            mh = mon.height,
        );
        if let Ok(out) = Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .output()
        {
            if out.status.success() {
                if let Ok(count) = String::from_utf8_lossy(&out.stdout).trim().parse::<usize>() {
                    return count;
                }
            }
        }
    }
    0
}

/// Simulate accelerometer shake on an Android guest via ADB key/broadcast.
pub fn adb_shake_device(adb_bin: &Path, serial: &str) -> bool {
    Command::new(adb_bin)
        .args([
            "-s",
            serial,
            "shell",
            "am",
            "broadcast",
            "-a",
            "dev.aetherdroid.ACTION_SHAKE",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Inject real Windows mouse & keyboard input (only when Full Desktop Mode is explicitly authorized).
pub fn desktop_left_click(x: i32, y: i32) -> bool {
    desktop_mouse_action("left_click", x, y, 0, 0, 0)
}

pub fn desktop_mouse_action(
    action: &str,
    x: i32,
    y: i32,
    x2: i32,
    y2: i32,
    wheel_delta: i32,
) -> bool {
    #[cfg(target_os = "windows")]
    {
        let body = match action {
            "right_click" => format!(
                "[DeskInput]::SetCursorPos({x}, {y}) | Out-Null; [DeskInput]::mouse_event(0x0008, 0, 0, 0, 0); [DeskInput]::mouse_event(0x0010, 0, 0, 0, 0)"
            ),
            "double_click" => format!(
                "[DeskInput]::SetCursorPos({x}, {y}) | Out-Null; [DeskInput]::mouse_event(0x0002, 0, 0, 0, 0); [DeskInput]::mouse_event(0x0004, 0, 0, 0, 0); Start-Sleep -Milliseconds 60; [DeskInput]::mouse_event(0x0002, 0, 0, 0, 0); [DeskInput]::mouse_event(0x0004, 0, 0, 0, 0)"
            ),
            "scroll" => {
                let d = wheel_delta.clamp(-1200, 1200);
                format!(
                    "[DeskInput]::SetCursorPos({x}, {y}) | Out-Null; [DeskInput]::mouse_event(0x0800, 0, 0, {d}, 0)"
                )
            }
            "drag" => format!(
                "[DeskInput]::SetCursorPos({x}, {y}) | Out-Null; [DeskInput]::mouse_event(0x0002, 0, 0, 0, 0); Start-Sleep -Milliseconds 40; [DeskInput]::SetCursorPos({x2}, {y2}) | Out-Null; Start-Sleep -Milliseconds 40; [DeskInput]::mouse_event(0x0004, 0, 0, 0, 0)"
            ),
            "left_click" => format!(
                "[DeskInput]::SetCursorPos({x}, {y}) | Out-Null; [DeskInput]::mouse_event(0x0002, 0, 0, 0, 0); [DeskInput]::mouse_event(0x0004, 0, 0, 0, 0)"
            ),
            _ => return false,
        };
        let script = format!(
            r#"
Add-Type @"
using System.Runtime.InteropServices;
public class DeskInput {{
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint dwFlags, uint dx, uint dy, int cButtons, uint dwExtraInfo);
}}
"@
{body}
"#
        );
        Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (action, x, y, x2, y2, wheel_delta);
        false
    }
}

/// Send safe sanitized ASCII text or named shortcut to Windows desktop (strictly allowlisted).
pub fn desktop_send_keys(text: Option<&str>, hotkey: Option<&str>) -> bool {
    #[cfg(target_os = "windows")]
    {
        let seq = if let Some(hk) = hotkey {
            match hk {
                "enter" => "{ENTER}".to_string(),
                "backspace" => "{BACKSPACE}".to_string(),
                "esc" => "{ESC}".to_string(),
                "tab" => "{TAB}".to_string(),
                "alt_tab" => "%{TAB}".to_string(),
                "ctrl_c" => "^c".to_string(),
                "ctrl_v" => "^v".to_string(),
                "win" => "^{ESC}".to_string(),
                _ => return false,
            }
        } else if let Some(t) = text {
            // Allow only printable ASCII without SendKeys meta-characters
            let clean: String = t
                .chars()
                .take(128)
                .filter(|c| c.is_ascii_graphic() || *c == ' ')
                .map(|c| match c {
                    '+' | '^' | '%' | '~' | '(' | ')' | '{' | '}' | '[' | ']' => ' ',
                    other => other,
                })
                .collect();
            if clean.is_empty() {
                return false;
            }
            clean
        } else {
            return false;
        };
        let escaped = seq.replace('\'', "''");
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.SendKeys]::SendWait('{escaped}')"
        );
        Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (text, hotkey);
        false
    }
}
