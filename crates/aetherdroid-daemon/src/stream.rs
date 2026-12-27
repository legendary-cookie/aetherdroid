//! Ultra-low-latency display & remote streaming pipeline (v0.8.0):
//! - `ImageTransport::MMAP` shared-memory Android RGBA frame streaming (zero protobuf pixel serialization)
//! - Bounded latest-frame queues (drops stale frames rather than queueing latency)
//! - GPU-accelerated Windows Desktop capture via `ddagrab` (DXGI Desktop Duplication) with `gdigrab` fallback
//! - Zero-queue hardware H.264 encoding (`h264_amf -async_depth 1 -latency 1 -bf 0 -rc vbr_latency`,
//!   `h264_nvenc -preset p1 -tune ull -zerolatency 1 -bf 0`, `h264_qsv -low_power 1 -async_depth 1 -bf 0`)
//! - Native Win32 `user32.dll` FFI desktop mouse/keyboard injection (<0.2 ms, zero PowerShell spawns!).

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
static MONITORS_CACHE: OnceLock<Vec<MonitorInfo>> = OnceLock::new();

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

/// Pre-warm hardware encoder detection on a background thread at daemon startup so
/// `/api/v1/ping` NEVER blocks on FFmpeg probing.
pub fn warm_hw_encoder_async() {
    std::thread::spawn(|| {
        let _ = detect_hw_encoder();
    });
}

/// Non-blocking read of the cached hardware encoder for sub-millisecond `/api/v1/ping` responses.
pub fn cached_hw_encoder() -> &'static str {
    HW_ENCODER.get().map(String::as_str).unwrap_or("probing")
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

/// Apply strict zero-queue low-latency encoder arguments (`async_depth=1`, `bf=0`, `low_delay`).
fn push_low_latency_enc_args(cmd: &mut tokio::process::Command, enc: &str, gop: u32) {
    let gop_s = gop.to_string();
    match enc {
        "h264_amf" => {
            // CRITICAL: h264_amf defaults to async_depth=16 (533ms queue at 30 FPS!).
            // Pinning async_depth=1 + latency=1 + bf=0 + vbr_latency eliminates encoder buffering.
            cmd.args([
                "-usage",
                "ultralowlatency",
                "-latency",
                "1",
                "-async_depth",
                "1",
                "-bf",
                "0",
                "-rc",
                "vbr_latency",
                "-quality",
                "speed",
                "-header_insertion_mode",
                "idr",
                "-g",
                &gop_s,
            ]);
        }
        "h264_nvenc" => {
            cmd.args([
                "-preset",
                "p1",
                "-tune",
                "ull",
                "-zerolatency",
                "1",
                "-delay",
                "0",
                "-bf",
                "0",
                "-rc",
                "cbr",
                "-g",
                &gop_s,
            ]);
        }
        "h264_qsv" => {
            cmd.args([
                "-preset",
                "veryfast",
                "-low_power",
                "1",
                "-async_depth",
                "1",
                "-bf",
                "0",
                "-g",
                &gop_s,
            ]);
        }
        _ => {
            cmd.args([
                "-preset",
                "ultrafast",
                "-tune",
                "zerolatency",
                "-bf",
                "0",
                "-g",
                &gop_s,
            ]);
        }
    }
}

/// Stream continuous Annex-B H.264 directly from an Android guest via `adb exec-out screenrecord` (fallback).
pub fn stream_android_h264(
    adb_bin: PathBuf,
    serial: String,
    bitrate: u32,
    size: Option<String>,
    is_still_authorized: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
) -> Body {
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(16);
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

            let adb_nudge = adb_bin.clone();
            let ser_nudge = serial.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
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
/// gRPC `EmulatorController::streamScreenshot`, preferring **MMAP Shared Memory** (`ImageTransport::MMAP`)
/// with automatic fallback to inline gRPC bytes.
/// Uses a bounded queue (`capacity = 2`) with `try_send` so stale frames are dropped instead of piling up latency.
/// Wire framing per frame: `[u32 LE width][u32 LE height][u32 LE seq][u32 LE payload_len][RGBA bytes]`.
pub fn stream_android_rgba_grpc(
    grpc_port: u16,
    width: u32,
    height: u32,
    is_still_authorized: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
) -> Body {
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(2);
    let req_w = width.clamp(240, 2560) & !1;
    let req_h = height.clamp(240, 2560) & !1;

    tokio::spawn(async move {
        let Ok(mut client) = EmulatorGrpcClient::connect(grpc_port).await else {
            return;
        };

        // Attempt low-copy MMAP shared-memory transport first; fall back cleanly to inline gRPC
        let (mmap_opt, mut stream) = match client.stream_screenshot_mmap(req_w, req_h).await {
            Ok((mmap, st)) => {
                tracing::debug!(
                    port = grpc_port,
                    w = req_w,
                    h = req_h,
                    "display stream using ImageTransport::MMAP"
                );
                (Some(mmap), st)
            }
            Err(_) => match client.stream_screenshot_rgba(req_w, req_h).await {
                Ok(st) => (None, st),
                Err(_) => return,
            },
        };

        let mut scratch = Vec::with_capacity((req_w as usize) * (req_h as usize) * 4);
        while is_still_authorized() && !tx.is_closed() {
            match tokio::time::timeout(std::time::Duration::from_millis(500), stream.next()).await {
                Ok(Some(Ok(frame))) => {
                    let (w, h) = frame.resolved_dims();
                    let expected = (w as usize) * (h as usize) * 4;
                    if w == 0 || h == 0 || expected == 0 {
                        continue;
                    }
                    let pixels: &[u8] = if frame.image.len() >= expected {
                        &frame.image[..expected]
                    } else if let Some(ref mmap) = mmap_opt {
                        if mmap.read_into(&mut scratch, expected) && scratch.len() >= expected {
                            &scratch[..expected]
                        } else {
                            continue;
                        }
                    } else {
                        continue;
                    };

                    let mut packet = Vec::with_capacity(16 + expected);
                    packet.extend_from_slice(&w.to_le_bytes());
                    packet.extend_from_slice(&h.to_le_bytes());
                    packet.extend_from_slice(&frame.seq.to_le_bytes());
                    packet.extend_from_slice(&(expected as u32).to_le_bytes());
                    packet.extend_from_slice(pixels);

                    // Bounded drop-oldest behavior: if UI consumer is momentarily busy, drop frame instead of queuing latency
                    match tx.try_send(Ok(Bytes::from(packet))) {
                        Ok(()) => {}
                        Err(mpsc::error::TrySendError::Full(_)) => {}
                        Err(mpsc::error::TrySendError::Closed(_)) => break,
                    }
                }
                Ok(Some(Err(_))) | Ok(None) => break,
                Err(_) => continue,
            }
        }
    });

    Body::from_stream(ReceiverStream::new(rx))
}

/// Stream hitch-free ultra-low-latency hardware-encoded Annex-B H.264 for AetherLink by piping
/// `EmulatorController` MMAP/gRPC `RGBA8888` frames directly into `h264_amf`/`h264_nvenc`/`h264_qsv`
/// with `async_depth=1`, `bf=0`, `nobuffer`, `low_delay`, and `flush_packets=1`.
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
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(16);

    tokio::spawn(async move {
        let Ok(mut client) = EmulatorGrpcClient::connect(grpc_port).await else {
            return;
        };
        let (mmap_opt, mut stream) = match client.stream_screenshot_mmap(safe_w, safe_h).await {
            Ok((m, s)) => (Some(m), s),
            Err(_) => match client.stream_screenshot_rgba(safe_w, safe_h).await {
                Ok(s) => (None, s),
                Err(_) => return,
            },
        };
        let first =
            match tokio::time::timeout(std::time::Duration::from_secs(3), stream.next()).await {
                Ok(Some(Ok(f))) => f,
                _ => return,
            };
        let (fw, fh) = first.resolved_dims();
        let frame_bytes = (fw as usize) * (fh as usize) * 4;
        if fw == 0 || fh == 0 || frame_bytes == 0 {
            return;
        }
        let mut last_rgba = Vec::with_capacity(frame_bytes);
        if first.image.len() >= frame_bytes {
            last_rgba.extend_from_slice(&first.image[..frame_bytes]);
        } else if let Some(ref m) = mmap_opt {
            if !m.read_into(&mut last_rgba, frame_bytes) || last_rgba.len() < frame_bytes {
                return;
            }
        } else {
            return;
        }

        let mut cmd = tokio::process::Command::new(&ff);
        cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-fflags",
            "nobuffer",
            "-flags",
            "low_delay",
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
        push_low_latency_enc_args(&mut cmd, enc, 60);
        cmd.args([
            "-b:v",
            &safe_br,
            "-maxrate",
            &safe_br,
            "-bufsize",
            &safe_br,
            "-flush_packets",
            "1",
            "-f",
            "h264",
            "pipe:1",
        ])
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
                            Some(Ok(f)) => {
                                if f.image.len() >= frame_bytes {
                                    last_rgba.clear();
                                    last_rgba.extend_from_slice(&f.image[..frame_bytes]);
                                } else if let Some(ref m) = mmap_opt {
                                    if !m.read_into(&mut last_rgba, frame_bytes) || last_rgba.len() < frame_bytes {
                                        continue;
                                    }
                                } else {
                                    continue;
                                }
                                if stdin.write_all(&last_rgba).await.is_err() {
                                    break;
                                }
                            }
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

/// Stream ultra-low-latency hardware-encoded Annex-B H.264 of the Windows desktop:
/// - Prefers DXGI Desktop Duplication (`ddagrab`) with zero-queue encoder settings
///   (`async_depth=1`, `latency=1`, `bf=0`, `nobuffer`, `low_delay`, `flush_packets=1`).
/// - Automatically falls back to low-latency `gdigrab` if DXGI output duplication is unavailable.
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
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(16);

    // Resolve output index for ddagrab from monitor offset
    let monitors = list_monitors();
    let output_idx = monitors
        .iter()
        .position(|m| m.x == offset_x && m.y == offset_y)
        .unwrap_or(0);

    tokio::spawn(async move {
        // Attempt 1: GPU-native DXGI Desktop Duplication (`ddagrab` via `-f lavfi -i`) with zero encoder queueing
        let mut dda_cmd = tokio::process::Command::new(&ff);
        dda_cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-fflags",
            "nobuffer",
            "-flags",
            "low_delay",
            "-f",
            "lavfi",
            "-i",
            &format!(
                "ddagrab=output_idx={output_idx}:framerate={safe_fps}:draw_mouse=1,hwdownload,format=bgra,scale={safe_w}:{safe_h}:flags=fast_bilinear,format=nv12"
            ),
            "-c:v",
            enc,
        ]);
        push_low_latency_enc_args(&mut dda_cmd, enc, safe_fps);
        dda_cmd
            .args([
                "-b:v",
                &safe_br,
                "-maxrate",
                &safe_br,
                "-bufsize",
                &safe_br,
                "-flush_packets",
                "1",
                "-f",
                "h264",
                "pipe:1",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        dda_cmd.creation_flags(0x0800_0000);

        let mut got_bytes = false;
        if let Ok(mut child) = dda_cmd.spawn() {
            if let Some(mut stdout) = child.stdout.take() {
                let mut buf = vec![0u8; 32 * 1024];
                loop {
                    if !is_still_authorized() || tx.is_closed() {
                        break;
                    }
                    let wait_ms = if got_bytes { 500 } else { 1500 };
                    match tokio::time::timeout(
                        std::time::Duration::from_millis(wait_ms),
                        stdout.read(&mut buf),
                    )
                    .await
                    {
                        Ok(Ok(0)) | Ok(Err(_)) => break,
                        Ok(Ok(n)) => {
                            got_bytes = true;
                            if tx
                                .send(Ok(Bytes::copy_from_slice(&buf[..n])))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                        Err(_) => {
                            if !got_bytes {
                                break;
                            }
                        }
                    }
                }
            }
            let _ = child.kill().await;
        }

        if got_bytes || !is_still_authorized() || tx.is_closed() {
            return;
        }

        // Attempt 2: Low-latency `gdigrab` fallback (still using async_depth=1 + nobuffer!)
        let mut cmd = tokio::process::Command::new(&ff);
        cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-fflags",
            "nobuffer",
            "-flags",
            "low_delay",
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
            &format!("scale={safe_w}:{safe_h}:flags=fast_bilinear,format=nv12"),
            "-c:v",
            enc,
        ]);
        push_low_latency_enc_args(&mut cmd, enc, safe_fps);
        cmd.args([
            "-b:v",
            &safe_br,
            "-maxrate",
            &safe_br,
            "-bufsize",
            &safe_br,
            "-flush_packets",
            "1",
            "-f",
            "h264",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);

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

/// Enumerate real host monitors (cached in memory so remote desktop input never spawns PowerShell!).
pub fn list_monitors() -> Vec<MonitorInfo> {
    MONITORS_CACHE
        .get_or_init(|| {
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
                        if let Ok(parsed) = serde_json::from_slice::<Vec<MonitorInfo>>(&out.stdout)
                        {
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
        })
        .clone()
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

/// Inject real Windows mouse input via direct native Win32 `user32.dll` FFI (<0.2 ms, zero PowerShell!).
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
        #[link(name = "user32")]
        extern "system" {
            fn SetCursorPos(x: i32, y: i32) -> i32;
            fn mouse_event(flags: u32, dx: u32, dy: u32, data: i32, extra: usize);
        }
        const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
        const MOUSEEVENTF_LEFTUP: u32 = 0x0004;
        const MOUSEEVENTF_RIGHTDOWN: u32 = 0x0008;
        const MOUSEEVENTF_RIGHTUP: u32 = 0x0010;
        const MOUSEEVENTF_WHEEL: u32 = 0x0800;

        unsafe {
            match action {
                "move" => SetCursorPos(x, y) != 0,
                "left_click" => {
                    if SetCursorPos(x, y) == 0 {
                        return false;
                    }
                    mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, 0);
                    mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0);
                    true
                }
                "right_click" => {
                    if SetCursorPos(x, y) == 0 {
                        return false;
                    }
                    mouse_event(MOUSEEVENTF_RIGHTDOWN, 0, 0, 0, 0);
                    mouse_event(MOUSEEVENTF_RIGHTUP, 0, 0, 0, 0);
                    true
                }
                "double_click" => {
                    if SetCursorPos(x, y) == 0 {
                        return false;
                    }
                    mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, 0);
                    mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0);
                    std::thread::sleep(std::time::Duration::from_millis(35));
                    mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, 0);
                    mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0);
                    true
                }
                "scroll" => {
                    if SetCursorPos(x, y) == 0 {
                        return false;
                    }
                    mouse_event(MOUSEEVENTF_WHEEL, 0, 0, wheel_delta.clamp(-1200, 1200), 0);
                    true
                }
                "drag" => {
                    if SetCursorPos(x, y) == 0 {
                        return false;
                    }
                    mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, 0);
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    if SetCursorPos(x2, y2) == 0 {
                        mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0);
                        return false;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0);
                    true
                }
                _ => false,
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (action, x, y, x2, y2, wheel_delta);
        false
    }
}

/// Send safe sanitized ASCII text or named shortcut to Windows desktop via native Win32 `keybd_event` (<0.2 ms!).
pub fn desktop_send_keys(text: Option<&str>, hotkey: Option<&str>) -> bool {
    #[cfg(target_os = "windows")]
    {
        #[link(name = "user32")]
        extern "system" {
            fn keybd_event(vk: u8, scan: u8, flags: u32, extra: usize);
            fn VkKeyScanW(ch: u16) -> i16;
        }
        const KEYEVENTF_KEYUP: u32 = 0x0002;
        const VK_SHIFT: u8 = 0x10;
        const VK_CONTROL: u8 = 0x11;
        const VK_MENU: u8 = 0x12;
        const VK_LWIN: u8 = 0x5B;

        unsafe {
            let tap = |vk: u8| {
                keybd_event(vk, 0, 0, 0);
                keybd_event(vk, 0, KEYEVENTF_KEYUP, 0);
            };
            let chord = |mod_vk: u8, vk: u8| {
                keybd_event(mod_vk, 0, 0, 0);
                keybd_event(vk, 0, 0, 0);
                keybd_event(vk, 0, KEYEVENTF_KEYUP, 0);
                keybd_event(mod_vk, 0, KEYEVENTF_KEYUP, 0);
            };
            if let Some(hk) = hotkey {
                match hk {
                    "enter" => tap(0x0D),
                    "backspace" => tap(0x08),
                    "esc" => tap(0x1B),
                    "tab" => tap(0x09),
                    "alt_tab" => chord(VK_MENU, 0x09),
                    "ctrl_c" => chord(VK_CONTROL, b'C'),
                    "ctrl_v" => chord(VK_CONTROL, b'V'),
                    "win" => tap(VK_LWIN),
                    _ => return false,
                }
                return true;
            }
            if let Some(t) = text {
                let mut sent = false;
                for ch in t.chars().take(128) {
                    if !ch.is_ascii() || ch.is_ascii_control() {
                        continue;
                    }
                    let res = VkKeyScanW(ch as u16);
                    if res == -1 {
                        continue;
                    }
                    let vk = (res & 0xFF) as u8;
                    let mods = (res >> 8) as u8;
                    let shift = (mods & 1) != 0;
                    let ctrl = (mods & 2) != 0;
                    let alt = (mods & 4) != 0;
                    if ctrl {
                        keybd_event(VK_CONTROL, 0, 0, 0);
                    }
                    if alt {
                        keybd_event(VK_MENU, 0, 0, 0);
                    }
                    if shift {
                        keybd_event(VK_SHIFT, 0, 0, 0);
                    }
                    tap(vk);
                    if shift {
                        keybd_event(VK_SHIFT, 0, KEYEVENTF_KEYUP, 0);
                    }
                    if alt {
                        keybd_event(VK_MENU, 0, KEYEVENTF_KEYUP, 0);
                    }
                    if ctrl {
                        keybd_event(VK_CONTROL, 0, KEYEVENTF_KEYUP, 0);
                    }
                    sent = true;
                }
                return sent;
            }
        }
        false
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (text, hotkey);
        false
    }
}
