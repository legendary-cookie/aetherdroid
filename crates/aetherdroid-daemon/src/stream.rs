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
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, Notify};
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::StreamExt;

static FFMPEG_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
static HW_ENCODER: OnceLock<String> = OnceLock::new();
static MONITORS_CACHE: OnceLock<Vec<MonitorInfo>> = OnceLock::new();
static ACTIVE_STREAMS: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();

const MAX_STREAMS_PER_TARGET: usize = 2;
const MAX_STREAMS_TOTAL: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamStartError {
    TooManySessions,
}

pub struct H264StreamResult {
    pub body: Body,
    pub transport: &'static str,
    pub encoder: &'static str,
}

#[derive(Debug, Clone, Copy)]
struct StreamDeadlines {
    startup: Duration,
    send: Duration,
    stdin_write: Duration,
    encoder_stall: Duration,
    auth_poll: Duration,
    keepalive_idle: Duration,
}

impl Default for StreamDeadlines {
    fn default() -> Self {
        Self {
            startup: Duration::from_millis(3_000),
            send: Duration::from_millis(3_000),
            stdin_write: Duration::from_millis(2_000),
            encoder_stall: Duration::from_millis(8_000),
            auth_poll: Duration::from_millis(200),
            keepalive_idle: Duration::from_millis(50),
        }
    }
}

struct StreamSessionGuard {
    key: String,
}

impl StreamSessionGuard {
    fn acquire(key: &str) -> Result<Self, StreamStartError> {
        let map = ACTIVE_STREAMS.get_or_init(|| Mutex::new(HashMap::new()));
        let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
        let total: usize = guard.values().sum();
        let per_key = guard.get(key).copied().unwrap_or(0);
        if per_key >= MAX_STREAMS_PER_TARGET || total >= MAX_STREAMS_TOTAL {
            return Err(StreamStartError::TooManySessions);
        }
        *guard.entry(key.to_string()).or_insert(0) += 1;
        Ok(Self {
            key: key.to_string(),
        })
    }
}

impl Drop for StreamSessionGuard {
    fn drop(&mut self) {
        if let Some(map) = ACTIVE_STREAMS.get() {
            let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cnt) = guard.get_mut(&self.key) {
                if *cnt <= 1 {
                    guard.remove(&self.key);
                } else {
                    *cnt -= 1;
                }
            }
        }
    }
}

#[cfg(test)]
fn active_stream_sessions(key: &str) -> usize {
    ACTIVE_STREAMS
        .get()
        .and_then(|m| m.lock().ok())
        .and_then(|g| g.get(key).copied())
        .unwrap_or(0)
}

/// Bounded channel send that independently observes cancellation, authorization revocation,
/// receiver closure, and backpressure send deadlines (P0-02).
async fn send_chunk_bounded(
    tx: &mpsc::Sender<Result<Bytes, std::io::Error>>,
    chunk: Bytes,
    deadlines: StreamDeadlines,
    is_still_authorized: &(dyn Fn() -> bool + Send + Sync),
    cancel: &AtomicBool,
) -> bool {
    let deadline = tokio::time::Instant::now() + deadlines.send;
    let mut auth_tick = tokio::time::interval(deadlines.auth_poll);
    auth_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let reserve_fut = tx.reserve();
    tokio::pin!(reserve_fut);
    loop {
        if cancel.load(Ordering::Acquire) || !is_still_authorized() || tx.is_closed() {
            return false;
        }
        tokio::select! {
            res = &mut reserve_fut => {
                return match res {
                    Ok(permit) => {
                        permit.send(Ok(chunk));
                        true
                    }
                    Err(_) => false,
                };
            }
            _ = auth_tick.tick() => {
                if cancel.load(Ordering::Acquire) || !is_still_authorized() || tx.is_closed() {
                    return false;
                }
            }
            _ = tokio::time::sleep_until(deadline) => {
                return false;
            }
        }
    }
}

/// Replaceable latest-frame buffer slot with buffer reuse (drop-oldest semantics, P2-02).
#[cfg(windows)]
struct LatestFrameState {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    ready: bool,
    closed: bool,
}

#[cfg(windows)]
struct LatestFrameSlot {
    state: Mutex<LatestFrameState>,
    notify: Notify,
}

#[cfg(windows)]
impl LatestFrameSlot {
    fn new() -> Self {
        Self {
            state: Mutex::new(LatestFrameState {
                width: 0,
                height: 0,
                pixels: Vec::new(),
                ready: false,
                closed: false,
            }),
            notify: Notify::new(),
        }
    }

    fn publish_from(&self, width: u32, height: u32, src: &[u8]) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.closed {
            return;
        }
        st.width = width;
        st.height = height;
        st.pixels.clear();
        st.pixels.extend_from_slice(src);
        st.ready = true;
        drop(st);
        self.notify.notify_one();
    }

    fn mark_closed(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.closed = true;
        drop(st);
        self.notify.notify_waiters();
    }

    /// Take the latest frame into `dst` (swapping buffers to avoid repeated allocations).
    /// Returns `Some((w, h))` if a fresh frame was taken, or `None` if no new frame / closed.
    fn take_if_ready(&self, dst: &mut Vec<u8>) -> Option<Result<(u32, u32), ()>> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.ready {
            std::mem::swap(&mut st.pixels, dst);
            st.ready = false;
            return Some(Ok((st.width, st.height)));
        }
        if st.closed {
            return Some(Err(()));
        }
        None
    }

    /// Put a dimension-changed frame back into the slot so the freshly restarted encoder consumes it.
    fn restore_unconsumed(&self, width: u32, height: u32, frame: &mut Vec<u8>) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.ready && !st.closed {
            st.width = width;
            st.height = height;
            std::mem::swap(&mut st.pixels, frame);
            st.ready = true;
            drop(st);
            self.notify.notify_one();
        }
    }
}

/// Check whether a buffer contains an H.264 Annex-B NAL start code (`00 00 00 01` or `00 00 01`, P1-07).
fn has_annexb_start_code(data: &[u8]) -> bool {
    if data.len() < 4 {
        return false;
    }
    data.windows(4).any(|w| w == [0, 0, 0, 1]) || data.windows(3).any(|w| w == [0, 0, 1])
}

/// Run a short probe command with an explicit wall-clock timeout, 64 KiB stdout cap, and
/// guaranteed child kill+reap without blocking indefinitely on reader threads even if a
/// descendant retains the stdout pipe after the immediate child exits (P2-03 / R3-P2-01).
fn run_probe_bounded(mut cmd: Command, timeout: Duration) -> Option<(bool, Vec<u8>)> {
    const MAX_PROBE_BYTES: u64 = 64 * 1024;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().ok()?;
    let stdout_handle = child.stdout.take();
    let (out_tx, out_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(1);
    std::thread::spawn(move || {
        let mut data = Vec::new();
        if let Some(out) = stdout_handle {
            let mut limited = std::io::Read::take(out, MAX_PROBE_BYTES);
            let _ = std::io::Read::read_to_end(&mut limited, &mut data);
        }
        let _ = out_tx.send(data);
    });
    let deadline = Instant::now() + timeout;
    let reap_bounded = |ch: &mut std::process::Child| {
        let reap_end = Instant::now() + Duration::from_millis(200);
        while Instant::now() < reap_end {
            match ch.try_wait() {
                Ok(Some(_)) | Err(_) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    };
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    reap_bounded(&mut child);
                    break None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                reap_bounded(&mut child);
                break None;
            }
        }
    };
    let st = status?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    let bytes = out_rx.recv_timeout(remaining).ok()?;
    Some((st.success(), bytes))
}

pub fn find_ffmpeg() -> Option<PathBuf> {
    FFMPEG_PATH
        .get_or_init(|| {
            // 1. Explicit configured override (`AETHER_FFMPEG_PATH`, P2-03)
            if let Some(env_p) = std::env::var_os("AETHER_FFMPEG_PATH") {
                let p = PathBuf::from(env_p);
                if p.is_file() {
                    return Some(p);
                }
            }
            // 2. Bundled alongside daemon executable or runtime directory
            if let Ok(exe) = std::env::current_exe() {
                if let Some(dir) = exe.parent() {
                    for rel in ["ffmpeg.exe", "runtime/ffmpeg/ffmpeg.exe"] {
                        let cand = dir.join(rel);
                        if cand.is_file() {
                            return Some(cand);
                        }
                    }
                }
            }
            // 3. Direct PATH scan (no shell subprocesses or hardcoded developer usernames)
            if let Some(path_var) = std::env::var_os("PATH") {
                for dir in std::env::split_paths(&path_var) {
                    let cand = dir.join("ffmpeg.exe");
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
            // 4. Standard generic Windows installation roots
            if let Some(local_app) = std::env::var_os("LOCALAPPDATA") {
                let winget_link = PathBuf::from(local_app)
                    .join("Microsoft")
                    .join("WinGet")
                    .join("Links")
                    .join("ffmpeg.exe");
                if winget_link.is_file() {
                    return Some(winget_link);
                }
            }
            let pf = PathBuf::from(r"C:\Program Files\ffmpeg\bin\ffmpeg.exe");
            if pf.is_file() {
                return Some(pf);
            }
            None
        })
        .clone()
}

/// Pre-warm hardware encoder detection on a background thread at daemon startup so
/// `/api/v1/ping` and async request handlers NEVER block on FFmpeg probing.
pub fn warm_hw_encoder_async() {
    std::thread::spawn(|| {
        let _ = detect_hw_encoder();
    });
}

/// Non-blocking read of the cached hardware encoder for sub-millisecond `/api/v1/ping` responses.
pub fn cached_hw_encoder() -> &'static str {
    HW_ENCODER.get().map(String::as_str).unwrap_or("probing")
}

/// Async-safe encoder lookup: returns cached value immediately or runs bounded probing off-thread (P2-03).
pub async fn detect_hw_encoder_async() -> &'static str {
    if let Some(cached) = HW_ENCODER.get() {
        return cached.as_str();
    }
    tokio::task::spawn_blocking(detect_hw_encoder)
        .await
        .unwrap_or("none")
}

pub fn detect_hw_encoder() -> &'static str {
    HW_ENCODER
        .get_or_init(|| {
            let Some(ff) = find_ffmpeg() else {
                return "none".into();
            };
            let mut list_cmd = Command::new(&ff);
            list_cmd.args(["-hide_banner", "-encoders"]);
            let txt = run_probe_bounded(list_cmd, Duration::from_secs(4))
                .map(|(_, out)| String::from_utf8_lossy(&out).to_string())
                .unwrap_or_default();
            for enc in ["h264_amf", "h264_nvenc", "h264_qsv"] {
                if txt.contains(enc) {
                    let mut test_cmd = Command::new(&ff);
                    test_cmd.args([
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
                    ]);
                    if run_probe_bounded(test_cmd, Duration::from_secs(4)).is_some_and(|(ok, _)| ok)
                    {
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
/// Enforces the same per-target/global concurrency session cap and bounded auxiliary nudge cleanup (P0-02).
pub fn stream_android_h264(
    session_key: String,
    adb_bin: PathBuf,
    serial: String,
    bitrate: u32,
    size: Option<String>,
    is_still_authorized: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<Body, StreamStartError> {
    let session_guard = StreamSessionGuard::acquire(&session_key)?;
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    let safe_bitrate = bitrate.clamp(500_000, 20_000_000);
    let safe_size = size.filter(|s| {
        s.len() <= 12 && s.chars().all(|c| c.is_ascii_digit() || c == 'x') && s.contains('x')
    });
    let deadlines = StreamDeadlines::default();

    tokio::spawn(async move {
        let _session_guard = session_guard;
        let cancel = AtomicBool::new(false);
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
            #[cfg(windows)]
            cmd.creation_flags(0x0800_0000);

            let Ok(mut child) = cmd.spawn() else {
                break;
            };
            let Some(mut stdout) = child.stdout.take() else {
                let _ = child.kill().await;
                let _ = child.wait().await;
                break;
            };

            let adb_nudge = adb_bin.clone();
            let ser_nudge = serial.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let mut ncmd = tokio::process::Command::new(&adb_nudge);
                ncmd.args(["-s", &ser_nudge, "shell", "input", "keyevent", "0"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .kill_on_drop(true);
                #[cfg(windows)]
                ncmd.creation_flags(0x0800_0000);
                if let Ok(mut nchild) = ncmd.spawn() {
                    if tokio::time::timeout(Duration::from_secs(2), nchild.wait())
                        .await
                        .is_err()
                    {
                        let _ = nchild.kill().await;
                        let _ = nchild.wait().await;
                    }
                }
            });

            let mut buf = vec![0u8; 32 * 1024];
            let mut client_closed = false;
            let mut any_bytes = false;
            let mut last_progress = tokio::time::Instant::now();
            loop {
                if !is_still_authorized() || tx.is_closed() {
                    client_closed = true;
                    break;
                }
                match tokio::time::timeout(deadlines.auth_poll, stdout.read(&mut buf)).await {
                    Ok(Ok(0)) => break,
                    Ok(Ok(n)) => {
                        any_bytes = true;
                        last_progress = tokio::time::Instant::now();
                        if !send_chunk_bounded(
                            &tx,
                            Bytes::copy_from_slice(&buf[..n]),
                            deadlines,
                            is_still_authorized.as_ref(),
                            &cancel,
                        )
                        .await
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
                        if tx.is_closed()
                            || !is_still_authorized()
                            || last_progress.elapsed() >= deadlines.encoder_stall
                        {
                            client_closed = true;
                            break;
                        }
                    }
                }
            }
            let _ = child.kill().await;
            let _ = child.wait().await;
            if client_closed || !any_bytes {
                break;
            }
        }
    });

    Ok(Body::from_stream(ReceiverStream::new(rx)))
}

/// Stream continuous uncompressed `RGBA8888` frames directly from `emulator.exe`'s built-in
/// gRPC `EmulatorController::streamScreenshot`, preferring **MMAP Shared Memory** (`ImageTransport::MMAP`)
/// with automatic fallback to inline gRPC bytes.
/// Uses a bounded queue (`capacity = 2`) with `try_send` so stale frames are dropped instead of piling up latency.
/// Wire framing per frame: `[u32 LE width][u32 LE height][u32 LE seq][u32 LE payload_len][RGBA bytes]`.
pub fn stream_android_rgba_grpc(
    grpc_port: u16,
    vm_pid: Option<u32>,
    width: u32,
    height: u32,
    is_still_authorized: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
) -> Body {
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(2);
    let req_w = width.clamp(240, 2560) & !1;
    let req_h = height.clamp(240, 2560) & !1;

    tokio::spawn(async move {
        let client_res = match vm_pid {
            Some(pid) => EmulatorGrpcClient::connect_for_pid(grpc_port, pid).await,
            None => EmulatorGrpcClient::connect(grpc_port).await,
        };
        let Ok(mut client) = client_res else {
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

#[cfg(windows)]
fn build_shm_ffmpeg_command(
    ff: &Path,
    enc: &str,
    src_w: u32,
    src_h: u32,
    safe_w: u32,
    safe_h: u32,
    safe_br: &str,
) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(ff);
    let vf = if src_w == safe_w && src_h == safe_h {
        "format=nv12".to_string()
    } else {
        format!("scale={safe_w}:{safe_h}:flags=fast_bilinear,format=nv12")
    };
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
        &format!("{src_w}x{src_h}"),
        "-framerate",
        "60",
        "-i",
        "pipe:0",
        "-vf",
        &vf,
        "-c:v",
        enc,
    ]);
    push_low_latency_enc_args(&mut cmd, enc, 60);
    cmd.args([
        "-b:v",
        safe_br,
        "-maxrate",
        safe_br,
        "-bufsize",
        safe_br,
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
    cmd.creation_flags(0x0800_0000);
    cmd
}

#[cfg(windows)]
#[derive(Clone, Default)]
struct ShmStreamHooks {
    encoder_restarts: Option<Arc<AtomicUsize>>,
    post_restart_annexb_chunks: Option<Arc<AtomicUsize>>,
    channel_saturated: Option<Arc<AtomicBool>>,
    cleaned_up: Option<Arc<AtomicBool>>,
}

/// Stream hitch-free ultra-low-latency hardware-encoded Annex-B H.264 for AetherLink directly from
/// our source-built `aether-vm-x86_64.exe` Win32 SHM v2 quad-buffered framebuffer (`AetherShmReader`)
/// into `h264_amf`/`h264_nvenc`/`h264_qsv` (`async_depth=1`, `bf=0`, `nobuffer`, `low_delay`,
/// `flush_packets=1`):
/// - Awaits bounded startup handshake confirming first SHM frame AND first encoded Annex-B output
///   before returning `Ok(Some(..))`, so startup failures cleanly fall back to gRPC/ADB (P1-07).
/// - Uses a replaceable latest-frame buffer (drop-oldest) with true idle-only keepalive (P2-02).
/// - Cleanly restarts FFmpeg in-band on guest resolution/orientation flips (P1-06).
/// - Bounds backpressure sends, stdin writes, encoder stalls, and polls authorization revocation
///   independently, guaranteeing child kill+reap and SHM reader teardown on every exit path (P0-02).
#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
pub async fn stream_android_h264_from_shm(
    session_key: String,
    shm_map: String,
    shm_evt: String,
    expected_pid: u32,
    out_width: u32,
    out_height: u32,
    bitrate_bps: u32,
    is_still_authorized: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<Option<H264StreamResult>, StreamStartError> {
    let Some(ff) = find_ffmpeg() else {
        return Ok(None);
    };
    let enc = detect_hw_encoder_async().await;
    if enc == "none" {
        return Ok(None);
    }
    stream_android_h264_from_shm_with_options(
        session_key,
        ff,
        enc,
        shm_map,
        shm_evt,
        expected_pid,
        out_width,
        out_height,
        bitrate_bps,
        is_still_authorized,
        StreamDeadlines::default(),
        ShmStreamHooks::default(),
    )
    .await
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
async fn stream_android_h264_from_shm_with_options(
    session_key: String,
    ff: PathBuf,
    enc: &'static str,
    shm_map: String,
    shm_evt: String,
    expected_pid: u32,
    out_width: u32,
    out_height: u32,
    bitrate_bps: u32,
    is_still_authorized: Arc<dyn Fn() -> bool + Send + Sync>,
    deadlines: StreamDeadlines,
    hooks: ShmStreamHooks,
) -> Result<Option<H264StreamResult>, StreamStartError> {
    let session_guard = StreamSessionGuard::acquire(&session_key)?;

    let mut reader = match aetherdroid_core::shm_fb::AetherShmReader::open_for_pid(
        &shm_map,
        &shm_evt,
        Some(expected_pid),
    ) {
        Ok(r) if r.is_producer_alive() => r,
        _ => return Ok(None),
    };

    let safe_w = out_width.clamp(64, 1920) & !1;
    let safe_h = out_height.clamp(64, 1920) & !1;
    let safe_br = format!("{}k", (bitrate_bps / 1000).clamp(500, 20_000));

    // Step 1 (Startup handshake): acquire first valid SHM frame within bounded startup timeout (P1-07).
    let startup_timeout = deadlines.startup;
    let auth_init = is_still_authorized.clone();
    let first_frame = tokio::task::spawn_blocking(move || {
        let mut buf = Vec::new();
        let start = Instant::now();
        while start.elapsed() < startup_timeout && auth_init() {
            let rem = startup_timeout.saturating_sub(start.elapsed());
            let poll = rem.min(Duration::from_millis(40));
            match reader.wait_and_read_outcome(&mut buf, poll) {
                aetherdroid_core::shm_fb::ShmReadOutcome::Frame(m)
                    if m.width > 0 && m.height > 0 =>
                {
                    let expected = (m.width as usize) * (m.height as usize) * 4;
                    if buf.len() >= expected {
                        buf.truncate(expected);
                        return Some((reader, m.width, m.height, buf));
                    }
                }
                aetherdroid_core::shm_fb::ShmReadOutcome::Closed => return None,
                _ => {}
            }
        }
        None
    })
    .await;

    let (mut reader, mut cur_w, mut cur_h, mut initial_rgba) = match first_frame {
        Ok(Some(v)) => v,
        _ => return Ok(None),
    };

    // Step 2 (Startup handshake): spawn FFmpeg, feed initial frames in a separate task (never
    // suspending stdout polling), and verify actual Annex-B start codes BEFORE committing HTTP 200 (P1-07).
    let mut cmd = build_shm_ffmpeg_command(&ff, enc, cur_w, cur_h, safe_w, safe_h, &safe_br);
    let Ok(mut child) = cmd.spawn() else {
        return Ok(None);
    };
    let (Some(mut stdin), Some(mut stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill().await;
        let _ = child.wait().await;
        return Ok(None);
    };

    let (stop_feed_tx, mut stop_feed_rx) = oneshot::channel::<()>();
    let (feed_err_tx, mut feed_err_rx) = oneshot::channel::<()>();
    let init_copy = initial_rgba.clone();
    let stdin_to = deadlines.stdin_write;
    let feed_task = tokio::spawn(async move {
        let mut err_tx = Some(feed_err_tx);
        if !matches!(
            tokio::time::timeout(stdin_to, stdin.write_all(&init_copy)).await,
            Ok(Ok(()))
        ) {
            if let Some(t) = err_tx.take() {
                let _ = t.send(());
            }
            return None;
        }
        let mut kick = tokio::time::interval(Duration::from_millis(25));
        kick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        kick.tick().await;
        loop {
            tokio::select! {
                _ = &mut stop_feed_rx => return Some(stdin),
                _ = kick.tick() => {
                    if !matches!(
                        tokio::time::timeout(stdin_to, stdin.write_all(&init_copy)).await,
                        Ok(Ok(()))
                    ) {
                        if let Some(t) = err_tx.take() {
                            let _ = t.send(());
                        }
                        return None;
                    }
                }
            }
        }
    });

    let mut first_buf = vec![0u8; 32 * 1024];
    let mut startup_accum = Vec::with_capacity(32 * 1024);
    let read_deadline = tokio::time::Instant::now() + deadlines.startup;
    let startup_ok = loop {
        if !is_still_authorized() {
            break false;
        }
        tokio::select! {
            res = stdout.read(&mut first_buf) => {
                match res {
                    Ok(n) if n > 0 => {
                        startup_accum.extend_from_slice(&first_buf[..n]);
                        if has_annexb_start_code(&startup_accum) {
                            break true;
                        }
                        if startup_accum.len() >= 256 * 1024 {
                            break false;
                        }
                    }
                    _ => break false,
                }
            }
            _ = &mut feed_err_rx => {
                break false;
            }
            _ = tokio::time::sleep_until(read_deadline) => break false,
        }
    };

    let _ = stop_feed_tx.send(());
    let mut feed_task = feed_task;
    let recovered_stdin = if startup_ok {
        match tokio::time::timeout(Duration::from_millis(500), &mut feed_task).await {
            Ok(Ok(opt)) => opt,
            Ok(Err(_join_err)) => {
                // Handle already completed with JoinError; NEVER repoll it (R4-P2-01).
                let _ = child.kill().await;
                None
            }
            Err(_elapsed) => {
                // Task still running: abort, kill child to unblock pipe, then bounded-await (P1-07).
                feed_task.abort();
                let _ = child.kill().await;
                let _ = tokio::time::timeout(Duration::from_millis(500), &mut feed_task).await;
                None
            }
        }
    } else {
        feed_task.abort();
        let _ = child.kill().await;
        let _ = tokio::time::timeout(Duration::from_millis(500), &mut feed_task).await;
        None
    };

    let Some(stdin) = recovered_stdin else {
        let _ = child.kill().await;
        let _ = child.wait().await;
        return Ok(None);
    };
    let first_chunk = Bytes::from(startup_accum);

    // Startup succeeded! Commit stream channel and pre-enqueue the verified first Annex-B chunk.
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    if tx.try_send(Ok(first_chunk)).is_err() {
        let _ = child.kill().await;
        let _ = child.wait().await;
        return Ok(None);
    }

    let cancel = Arc::new(AtomicBool::new(false));
    let slot = Arc::new(LatestFrameSlot::new());

    // Dedicated blocking SHM reader thread writes into replaceable latest-frame slot (P2-02).
    let cancel_r = cancel.clone();
    let slot_r = slot.clone();
    let auth_r = is_still_authorized.clone();
    let init_cap = initial_rgba.len();
    let shm_thread = std::thread::spawn(move || {
        let mut scratch = Vec::with_capacity(init_cap);
        while !cancel_r.load(Ordering::Acquire) && auth_r() {
            match reader.wait_and_read_outcome(&mut scratch, Duration::from_millis(25)) {
                aetherdroid_core::shm_fb::ShmReadOutcome::Frame(m)
                    if m.width > 0 && m.height > 0 =>
                {
                    let expected = (m.width as usize) * (m.height as usize) * 4;
                    if scratch.len() >= expected {
                        slot_r.publish_from(m.width, m.height, &scratch[..expected]);
                    }
                }
                aetherdroid_core::shm_fb::ShmReadOutcome::Closed => break,
                aetherdroid_core::shm_fb::ShmReadOutcome::NoNewFrame => {}
                aetherdroid_core::shm_fb::ShmReadOutcome::Frame(_) => {}
            }
        }
        slot_r.mark_closed();
        drop(reader);
    });

    // Spawn monitored supervisor task owning FFmpeg, writer, SHM thread, and StreamSessionGuard.
    tokio::spawn(async move {
        let _session_guard = session_guard;
        let mut gen_index: usize = 0;
        let mut cur_child = child;
        let mut cur_stdin = Some(stdin);
        let mut cur_stdout = Some(stdout);
        let mut buf = vec![0u8; 32 * 1024];

        'encoder_loop: loop {
            if gen_index > 0 {
                // Respawn FFmpeg at the newly detected SHM dimensions (P1-06).
                let mut next_cmd =
                    build_shm_ffmpeg_command(&ff, enc, cur_w, cur_h, safe_w, safe_h, &safe_br);
                let Ok(mut next_child) = next_cmd.spawn() else {
                    break 'encoder_loop;
                };
                let (Some(ns_in), Some(ns_out)) =
                    (next_child.stdin.take(), next_child.stdout.take())
                else {
                    let _ = next_child.kill().await;
                    let _ = next_child.wait().await;
                    break 'encoder_loop;
                };
                cur_child = next_child;
                cur_stdin = Some(ns_in);
                cur_stdout = Some(ns_out);
                if let Some(ref cnt) = hooks.encoder_restarts {
                    cnt.fetch_add(1, Ordering::Release);
                }
            }

            let mut w_stdin = cur_stdin.take().unwrap();
            let mut r_stdout = cur_stdout.take().unwrap();
            let (dim_tx, mut dim_rx) = oneshot::channel::<(u32, u32)>();

            let slot_w = slot.clone();
            let cancel_w = cancel.clone();
            let auth_w = is_still_authorized.clone();
            let expect_w = cur_w;
            let expect_h = cur_h;
            let mut last_frame = std::mem::take(&mut initial_rgba);

            // Writer task: feeds fresh SHM frames immediately, emits idle-only keepalive (P2-02),
            // and signals `dim_tx` cleanly on resolution flips (P1-06).
            let writer = tokio::spawn(async move {
                let mut dim_tx = Some(dim_tx);
                let mut scratch = Vec::with_capacity(last_frame.len());
                if !last_frame.is_empty()
                    && !matches!(
                        tokio::time::timeout(deadlines.stdin_write, w_stdin.write_all(&last_frame))
                            .await,
                        Ok(Ok(()))
                    )
                {
                    return;
                }
                loop {
                    if cancel_w.load(Ordering::Acquire) || !auth_w() {
                        break;
                    }
                    // Register notified BEFORE checking slot to avoid missed wakeups.
                    let notified = slot_w.notify.notified();
                    tokio::pin!(notified);
                    if let Some(res) = slot_w.take_if_ready(&mut scratch) {
                        match res {
                            Ok((fw, fh)) => {
                                if fw != expect_w || fh != expect_h {
                                    // Preserve new-dimension frame for next encoder generation!
                                    slot_w.restore_unconsumed(fw, fh, &mut scratch);
                                    if let Some(tx_d) = dim_tx.take() {
                                        let _ = tx_d.send((fw, fh));
                                    }
                                    break;
                                }
                                std::mem::swap(&mut last_frame, &mut scratch);
                                if !matches!(
                                    tokio::time::timeout(
                                        deadlines.stdin_write,
                                        w_stdin.write_all(&last_frame),
                                    )
                                    .await,
                                    Ok(Ok(()))
                                ) {
                                    break;
                                }
                                continue;
                            }
                            Err(()) => break,
                        }
                    }

                    // Wait up to `keepalive_idle` for a fresh frame; ONLY send keepalive on true idle!
                    match tokio::time::timeout(deadlines.keepalive_idle, notified).await {
                        Ok(()) => continue,
                        Err(_) => {
                            if cancel_w.load(Ordering::Acquire) || !auth_w() {
                                break;
                            }
                            if !last_frame.is_empty()
                                && !matches!(
                                    tokio::time::timeout(
                                        deadlines.stdin_write,
                                        w_stdin.write_all(&last_frame),
                                    )
                                    .await,
                                    Ok(Ok(()))
                                )
                            {
                                break;
                            }
                        }
                    }
                }
                drop(w_stdin);
            });

            // Monitored stdout pump: independently watches authorization, receiver closure,
            // encoder stall deadline, backpressure send deadline, and dimension flips (P0-02/P1-06).
            // Handles BOTH `Ok` and `Err` on `dim_rx` and breaks immediately on either so a
            // completed oneshot::Receiver is NEVER repolled (eliminates Tokio `called after complete` panic!).
            let mut next_dims: Option<(u32, u32)> = None;
            let mut last_progress = tokio::time::Instant::now();
            let mut auth_tick = tokio::time::interval(deadlines.auth_poll);
            auth_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

            loop {
                if cancel.load(Ordering::Acquire) || !is_still_authorized() || tx.is_closed() {
                    break;
                }
                let stall_at = last_progress + deadlines.encoder_stall;
                tokio::select! {
                    res = r_stdout.read(&mut buf) => {
                        match res {
                            Ok(0) => {
                                if let Ok(dims) = dim_rx.try_recv() {
                                    next_dims = Some(dims);
                                }
                                break;
                            }
                            Ok(n) => {
                                last_progress = tokio::time::Instant::now();
                                let slice = &buf[..n];
                                if gen_index > 0 && has_annexb_start_code(slice) {
                                    if let Some(ref cnt) = hooks.post_restart_annexb_chunks {
                                        cnt.fetch_add(1, Ordering::Release);
                                    }
                                }
                                if tx.capacity() == 0 {
                                    if let Some(ref sat) = hooks.channel_saturated {
                                        sat.store(true, Ordering::Release);
                                    }
                                }
                                if !send_chunk_bounded(
                                    &tx,
                                    Bytes::copy_from_slice(slice),
                                    deadlines,
                                    is_still_authorized.as_ref(),
                                    &cancel,
                                )
                                .await
                                {
                                    cancel.store(true, Ordering::Release);
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    dim_res = &mut dim_rx => {
                        match dim_res {
                            Ok(dims) => {
                                next_dims = Some(dims);
                                break;
                            }
                            Err(_) => {
                                // Writer exited without dimension flip; shut down cleanly without repolling.
                                break;
                            }
                        }
                    }
                    _ = auth_tick.tick() => {
                        if cancel.load(Ordering::Acquire) || !is_still_authorized() || tx.is_closed() {
                            cancel.store(true, Ordering::Release);
                            break;
                        }
                    }
                    _ = tokio::time::sleep_until(stall_at) => {
                        tracing::warn!(encoder = enc, "H.264 encoder stalled with no output; aborting stream");
                        cancel.store(true, Ordering::Release);
                        break;
                    }
                }
            }

            writer.abort();
            let _ = writer.await;
            let _ = cur_child.kill().await;
            let _ = cur_child.wait().await;

            if let Some((nw, nh)) = next_dims {
                if !cancel.load(Ordering::Acquire) && is_still_authorized() && !tx.is_closed() {
                    cur_w = nw;
                    cur_h = nh;
                    let mut tmp = Vec::new();
                    if let Some(Ok((fw, fh))) = slot.take_if_ready(&mut tmp) {
                        cur_w = fw;
                        cur_h = fh;
                        initial_rgba = tmp;
                    }
                    gen_index += 1;
                    tracing::info!(
                        w = cur_w,
                        h = cur_h,
                        gen = gen_index,
                        "SHM resolution changed; restarting H.264 encoder"
                    );
                    continue 'encoder_loop;
                }
            }
            break 'encoder_loop;
        }

        // Guaranteed teardown on EVERY exit path: stop SHM thread, join, release handles & session guard.
        cancel.store(true, Ordering::Release);
        slot.mark_closed();
        let _ = tokio::task::spawn_blocking(move || {
            let _ = shm_thread.join();
        })
        .await;
        if let Some(flag) = hooks.cleaned_up {
            flag.store(true, Ordering::Release);
        }
    });

    Ok(Some(H264StreamResult {
        body: Body::from_stream(ReceiverStream::new(rx)),
        transport: "shm_v2",
        encoder: enc,
    }))
}

/// Stream hitch-free ultra-low-latency hardware-encoded Annex-B H.264 for AetherLink by piping
/// `EmulatorController` MMAP/gRPC `RGBA8888` frames directly into `h264_amf`/`h264_nvenc`/`h264_qsv`
/// with startup handshake, bounded sends, encoder stall timeouts, and guaranteed child reaping.
#[allow(clippy::too_many_arguments)]
pub async fn stream_android_h264_from_grpc(
    session_key: String,
    grpc_port: u16,
    vm_pid: Option<u32>,
    width: u32,
    height: u32,
    bitrate_bps: u32,
    is_still_authorized: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<Option<H264StreamResult>, StreamStartError> {
    let Some(ff) = find_ffmpeg() else {
        return Ok(None);
    };
    let enc = detect_hw_encoder_async().await;
    if enc == "none" {
        return Ok(None);
    }
    let session_guard = StreamSessionGuard::acquire(&session_key)?;
    let deadlines = StreamDeadlines::default();

    let safe_w = width.clamp(360, 1920) & !1;
    let safe_h = height.clamp(360, 1920) & !1;
    let safe_br = format!("{}k", (bitrate_bps / 1000).clamp(500, 20_000));

    let client_res = match vm_pid {
        Some(pid) => EmulatorGrpcClient::connect_for_pid(grpc_port, pid).await,
        None => EmulatorGrpcClient::connect(grpc_port).await,
    };
    let Ok(mut client) = client_res else {
        return Ok(None);
    };
    let (mmap_opt, mut stream) = match client.stream_screenshot_mmap(safe_w, safe_h).await {
        Ok((m, s)) => (Some(m), s),
        Err(_) => match client.stream_screenshot_rgba(safe_w, safe_h).await {
            Ok(s) => (None, s),
            Err(_) => return Ok(None),
        },
    };
    let first = match tokio::time::timeout(deadlines.startup, stream.next()).await {
        Ok(Some(Ok(f))) => f,
        _ => return Ok(None),
    };
    let (fw, fh) = first.resolved_dims();
    let frame_bytes = (fw as usize) * (fh as usize) * 4;
    if fw == 0 || fh == 0 || frame_bytes == 0 {
        return Ok(None);
    }
    let mut last_rgba = Vec::with_capacity(frame_bytes);
    if first.image.len() >= frame_bytes {
        last_rgba.extend_from_slice(&first.image[..frame_bytes]);
    } else if let Some(ref m) = mmap_opt {
        if !m.read_into(&mut last_rgba, frame_bytes) || last_rgba.len() < frame_bytes {
            return Ok(None);
        }
    } else {
        return Ok(None);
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
        return Ok(None);
    };
    let (Some(mut stdin), Some(mut stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill().await;
        let _ = child.wait().await;
        return Ok(None);
    };

    let (stop_feed_tx, mut stop_feed_rx) = oneshot::channel::<()>();
    let (feed_err_tx, mut feed_err_rx) = oneshot::channel::<()>();
    let init_copy = last_rgba.clone();
    let stdin_to = deadlines.stdin_write;
    let mut feed_task = tokio::spawn(async move {
        let mut err_tx = Some(feed_err_tx);
        if !matches!(
            tokio::time::timeout(stdin_to, stdin.write_all(&init_copy)).await,
            Ok(Ok(()))
        ) {
            if let Some(t) = err_tx.take() {
                let _ = t.send(());
            }
            return None;
        }
        let mut kick = tokio::time::interval(Duration::from_millis(25));
        kick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        kick.tick().await;
        loop {
            tokio::select! {
                _ = &mut stop_feed_rx => return Some(stdin),
                _ = kick.tick() => {
                    if !matches!(
                        tokio::time::timeout(stdin_to, stdin.write_all(&init_copy)).await,
                        Ok(Ok(()))
                    ) {
                        if let Some(t) = err_tx.take() {
                            let _ = t.send(());
                        }
                        return None;
                    }
                }
            }
        }
    });

    let mut first_buf = vec![0u8; 32 * 1024];
    let mut startup_accum = Vec::with_capacity(32 * 1024);
    let read_deadline = tokio::time::Instant::now() + deadlines.startup;
    let startup_ok = loop {
        if !is_still_authorized() {
            break false;
        }
        tokio::select! {
            res = stdout.read(&mut first_buf) => {
                match res {
                    Ok(n) if n > 0 => {
                        startup_accum.extend_from_slice(&first_buf[..n]);
                        if has_annexb_start_code(&startup_accum) {
                            break true;
                        }
                        if startup_accum.len() >= 256 * 1024 {
                            break false;
                        }
                    }
                    _ => break false,
                }
            }
            _ = &mut feed_err_rx => {
                break false;
            }
            _ = tokio::time::sleep_until(read_deadline) => break false,
        }
    };

    let _ = stop_feed_tx.send(());
    let recovered_stdin = if startup_ok {
        match tokio::time::timeout(Duration::from_millis(500), &mut feed_task).await {
            Ok(Ok(opt)) => opt,
            Ok(Err(_join_err)) => {
                // Handle already completed with JoinError; NEVER repoll it (R4-P2-01).
                let _ = child.kill().await;
                None
            }
            Err(_elapsed) => {
                feed_task.abort();
                let _ = child.kill().await;
                let _ = tokio::time::timeout(Duration::from_millis(500), &mut feed_task).await;
                None
            }
        }
    } else {
        feed_task.abort();
        let _ = child.kill().await;
        let _ = tokio::time::timeout(Duration::from_millis(500), &mut feed_task).await;
        None
    };

    let Some(mut stdin) = recovered_stdin else {
        let _ = child.kill().await;
        let _ = child.wait().await;
        return Ok(None);
    };
    let first_chunk = Bytes::from(startup_accum);

    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    if tx.try_send(Ok(first_chunk)).is_err() {
        let _ = child.kill().await;
        let _ = child.wait().await;
        return Ok(None);
    }

    tokio::spawn(async move {
        let _session_guard = session_guard;
        let cancel = Arc::new(AtomicBool::new(false));
        let auth_w = is_still_authorized.clone();
        let cancel_w = cancel.clone();
        let writer = tokio::spawn(async move {
            loop {
                if cancel_w.load(Ordering::Acquire) || !auth_w() {
                    break;
                }
                match tokio::time::timeout(deadlines.keepalive_idle, stream.next()).await {
                    Ok(Some(Ok(f))) => {
                        if f.image.len() >= frame_bytes {
                            last_rgba.clear();
                            last_rgba.extend_from_slice(&f.image[..frame_bytes]);
                        } else if let Some(ref m) = mmap_opt {
                            if !m.read_into(&mut last_rgba, frame_bytes)
                                || last_rgba.len() < frame_bytes
                            {
                                continue;
                            }
                        } else {
                            continue;
                        }
                        if !matches!(
                            tokio::time::timeout(
                                deadlines.stdin_write,
                                stdin.write_all(&last_rgba)
                            )
                            .await,
                            Ok(Ok(()))
                        ) {
                            break;
                        }
                    }
                    Ok(_) => break,
                    Err(_) => {
                        if !matches!(
                            tokio::time::timeout(
                                deadlines.stdin_write,
                                stdin.write_all(&last_rgba)
                            )
                            .await,
                            Ok(Ok(()))
                        ) {
                            break;
                        }
                    }
                }
            }
        });

        let mut buf = vec![0u8; 32 * 1024];
        let mut last_progress = tokio::time::Instant::now();
        let mut auth_tick = tokio::time::interval(deadlines.auth_poll);
        auth_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            if cancel.load(Ordering::Acquire) || !is_still_authorized() || tx.is_closed() {
                break;
            }
            let stall_at = last_progress + deadlines.encoder_stall;
            tokio::select! {
                res = stdout.read(&mut buf) => {
                    match res {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            last_progress = tokio::time::Instant::now();
                            if !send_chunk_bounded(
                                &tx,
                                Bytes::copy_from_slice(&buf[..n]),
                                deadlines,
                                is_still_authorized.as_ref(),
                                &cancel,
                            )
                            .await
                            {
                                break;
                            }
                        }
                    }
                }
                _ = auth_tick.tick() => {
                    if !is_still_authorized() || tx.is_closed() {
                        break;
                    }
                }
                _ = tokio::time::sleep_until(stall_at) => break,
            }
        }
        cancel.store(true, Ordering::Release);
        writer.abort();
        let _ = writer.await;
        let _ = child.kill().await;
        let _ = child.wait().await;
    });

    Ok(Some(H264StreamResult {
        body: Body::from_stream(ReceiverStream::new(rx)),
        transport: "grpc",
        encoder: enc,
    }))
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
pub async fn stream_desktop_h264(
    width: u32,
    height: u32,
    fps: u32,
    bitrate_mbps: u32,
    offset_x: i32,
    offset_y: i32,
    src_size: Option<(u32, u32)>,
    is_still_authorized: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<Option<H264StreamResult>, StreamStartError> {
    let Some(ff) = find_ffmpeg() else {
        return Ok(None);
    };
    let enc = detect_hw_encoder_async().await;
    if enc == "none" {
        return Ok(None);
    }
    let session_guard = StreamSessionGuard::acquire("desktop")?;
    let deadlines = StreamDeadlines::default();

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
        let _session_guard = session_guard;
        let cancel = AtomicBool::new(false);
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
                let mut last_progress = tokio::time::Instant::now();
                loop {
                    if !is_still_authorized() || tx.is_closed() {
                        break;
                    }
                    let wait_dur = if got_bytes {
                        deadlines.auth_poll
                    } else {
                        Duration::from_millis(1500)
                    };
                    match tokio::time::timeout(wait_dur, stdout.read(&mut buf)).await {
                        Ok(Ok(0)) | Ok(Err(_)) => break,
                        Ok(Ok(n)) => {
                            got_bytes = true;
                            last_progress = tokio::time::Instant::now();
                            if !send_chunk_bounded(
                                &tx,
                                Bytes::copy_from_slice(&buf[..n]),
                                deadlines,
                                is_still_authorized.as_ref(),
                                &cancel,
                            )
                            .await
                            {
                                break;
                            }
                        }
                        Err(_) => {
                            if !got_bytes || last_progress.elapsed() >= deadlines.encoder_stall {
                                break;
                            }
                        }
                    }
                }
            }
            let _ = child.kill().await;
            let _ = child.wait().await;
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
            let _ = child.wait().await;
            return;
        };
        let mut buf = vec![0u8; 32 * 1024];
        let mut last_progress = tokio::time::Instant::now();
        loop {
            if !is_still_authorized() || tx.is_closed() {
                break;
            }
            match tokio::time::timeout(deadlines.auth_poll, stdout.read(&mut buf)).await {
                Ok(Ok(0)) | Ok(Err(_)) => break,
                Ok(Ok(n)) => {
                    last_progress = tokio::time::Instant::now();
                    if !send_chunk_bounded(
                        &tx,
                        Bytes::copy_from_slice(&buf[..n]),
                        deadlines,
                        is_still_authorized.as_ref(),
                        &cancel,
                    )
                    .await
                    {
                        break;
                    }
                }
                Err(_) => {
                    if last_progress.elapsed() >= deadlines.encoder_stall {
                        break;
                    }
                }
            }
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
    });

    Ok(Some(H264StreamResult {
        body: Body::from_stream(ReceiverStream::new(rx)),
        transport: "desktop_ddagrab",
        encoder: enc,
    }))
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

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use aetherdroid_core::shm_fb::{AetherShmWriter, AETHER_SHM_FORMAT_RGBA8888};

    fn test_shm_names(tag: &str) -> (String, String) {
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        (
            format!("Local\\AetherStreamT_{tag}_{nonce}"),
            format!("Local\\AetherStreamTEvt_{tag}_{nonce}"),
        )
    }

    fn require_test_ffmpeg_and_encoder() -> (PathBuf, &'static str) {
        let ff = find_ffmpeg().expect("ffmpeg.exe is required for Windows H.264 stream tests");
        let enc = detect_hw_encoder();
        assert_ne!(enc, "none", "a usable FFmpeg H.264 encoder is required");
        (ff, enc)
    }

    /// Deterministic pure-Tokio P0-02 regression (no external binary required):
    /// Proves `send_chunk_bounded` with a genuinely FULL channel unblocks promptly upon
    /// session revocation instead of hanging indefinitely on backpressure.
    #[tokio::test]
    async fn send_chunk_bounded_unblocks_full_channel_on_revocation() {
        let (tx, _rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(1);
        tx.try_send(Ok(Bytes::from_static(b"prefill"))).unwrap();
        assert_eq!(tx.capacity(), 0);

        let authorized = Arc::new(AtomicBool::new(true));
        let auth_chk = authorized.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_c = cancel.clone();
        let deadlines = StreamDeadlines {
            send: Duration::from_secs(10),
            auth_poll: Duration::from_millis(25),
            ..StreamDeadlines::default()
        };

        let handle = tokio::spawn(async move {
            send_chunk_bounded(
                &tx,
                Bytes::from_static(b"blocked-chunk"),
                deadlines,
                &move || auth_chk.load(Ordering::Acquire),
                &cancel_c,
            )
            .await
        });

        tokio::time::sleep(Duration::from_millis(40)).await;
        let t0 = Instant::now();
        authorized.store(false, Ordering::Release);
        let ok = tokio::time::timeout(Duration::from_millis(500), handle)
            .await
            .expect("send_chunk_bounded must not hang on full channel after revocation")
            .unwrap();
        assert!(!ok);
        assert!(t0.elapsed() < Duration::from_millis(400));
    }

    #[test]
    fn annexb_start_code_validator_distinguishes_valid_and_garbage_bytes() {
        assert!(has_annexb_start_code(&[0x00, 0x00, 0x00, 0x01, 0x67]));
        assert!(has_annexb_start_code(&[0xAA, 0x00, 0x00, 0x01, 0x65]));
        assert!(!has_annexb_start_code(&[]));
        assert!(!has_annexb_start_code(&[0x11, 0x22, 0x33, 0x44, 0x55]));
    }

    #[tokio::test]
    async fn shm_startup_failure_returns_none_for_fallback() {
        let (ff, enc) = require_test_ffmpeg_and_encoder();
        let (m, e) = test_shm_names("startup_fail");
        let _writer = AetherShmWriter::create(&m, &e, 128 * 128 * 4).unwrap();
        let key = format!("test-startup-{}", uuid::Uuid::new_v4().simple());
        let res = stream_android_h264_from_shm_with_options(
            key.clone(),
            ff,
            enc,
            m,
            e,
            std::process::id(),
            128,
            64,
            1_000_000,
            Arc::new(|| true),
            StreamDeadlines {
                startup: Duration::from_millis(250),
                ..StreamDeadlines::default()
            },
            ShmStreamHooks::default(),
        )
        .await
        .unwrap();
        assert!(
            res.is_none(),
            "missing initial SHM frame must return None for gRPC/ADB fallback"
        );
        assert_eq!(
            active_stream_sessions(&key),
            0,
            "session guard must be released on startup failure"
        );
    }

    /// Regression for Round 2 P0-02 `oneshot::Receiver` panic path:
    /// Shutting down the SHM producer causes `writer` to exit normally without sending on `dim_tx`
    /// (`dim_rx` completes with `Err(RecvError)`). Supervisor MUST exit cleanly without panicking.
    #[tokio::test]
    async fn writer_exit_without_dim_change_never_panics_and_cleans_up() {
        let (ff, enc) = require_test_ffmpeg_and_encoder();
        let (m, e) = test_shm_names("writer_exit_nopanic");
        let mut writer = AetherShmWriter::create(&m, &e, 256 * 256 * 4).unwrap();
        let px = [0x33, 0x66, 0x99, 0xFF].repeat(128 * 64);
        assert!(writer.publish_frame(128, 64, AETHER_SHM_FORMAT_RGBA8888, &px, 1));

        let cleaned_up = Arc::new(AtomicBool::new(false));
        let key = format!("test-wexit-{}", uuid::Uuid::new_v4().simple());
        let stream_res = stream_android_h264_from_shm_with_options(
            key.clone(),
            ff,
            enc,
            m,
            e,
            std::process::id(),
            128,
            64,
            2_000_000,
            Arc::new(|| true),
            StreamDeadlines {
                startup: Duration::from_secs(4),
                auth_poll: Duration::from_millis(25),
                keepalive_idle: Duration::from_millis(30),
                ..StreamDeadlines::default()
            },
            ShmStreamHooks {
                cleaned_up: Some(cleaned_up.clone()),
                ..ShmStreamHooks::default()
            },
        )
        .await
        .unwrap()
        .expect("SHM stream should start cleanly");

        let mut data_stream = stream_res.body.into_data_stream();
        let first = tokio::time::timeout(Duration::from_secs(2), data_stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(has_annexb_start_code(&first));

        // Signal SHM producer shutdown -> SHM thread closes slot -> writer drops dim_tx with no dim flip!
        writer.signal_shutdown();
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(3) {
            if cleaned_up.load(Ordering::Acquire) && active_stream_sessions(&key) == 0 {
                break;
            }
            let _ = tokio::time::timeout(Duration::from_millis(50), data_stream.next()).await;
        }
        assert!(
            cleaned_up.load(Ordering::Acquire) && active_stream_sessions(&key) == 0,
            "supervisor must exit cleanly without panicking when writer drops dim_tx"
        );
    }

    #[tokio::test]
    async fn stalled_consumer_and_auth_revocation_release_stream_resources_bounded() {
        let (ff, enc) = require_test_ffmpeg_and_encoder();
        let (m, e) = test_shm_names("stall_revoke");
        let mut writer = AetherShmWriter::create(&m, &e, 256 * 256 * 4).unwrap();
        let stop_prod = Arc::new(AtomicBool::new(false));
        let stop_prod_t = stop_prod.clone();
        let prod = std::thread::spawn(move || {
            let mut i = 1u8;
            while !stop_prod_t.load(Ordering::Acquire) {
                let px = [i, i.wrapping_mul(3), 0x40, 0xFF].repeat(128 * 64);
                let _ = writer.publish_frame(128, 64, AETHER_SHM_FORMAT_RGBA8888, &px, i as u64);
                i = i.wrapping_add(1).max(1);
                std::thread::sleep(Duration::from_millis(8));
            }
            writer
        });

        let authorized = Arc::new(AtomicBool::new(true));
        let auth_chk = authorized.clone();
        let channel_saturated = Arc::new(AtomicBool::new(false));
        let cleaned_up = Arc::new(AtomicBool::new(false));
        let key = format!("test-stall-{}", uuid::Uuid::new_v4().simple());
        let stream_res = stream_android_h264_from_shm_with_options(
            key.clone(),
            ff,
            enc,
            m,
            e,
            std::process::id(),
            128,
            64,
            2_000_000,
            Arc::new(move || auth_chk.load(Ordering::Acquire)),
            StreamDeadlines {
                startup: Duration::from_secs(4),
                send: Duration::from_secs(5),
                stdin_write: Duration::from_millis(500),
                encoder_stall: Duration::from_secs(4),
                auth_poll: Duration::from_millis(40),
                keepalive_idle: Duration::from_millis(30),
            },
            ShmStreamHooks {
                channel_saturated: Some(channel_saturated.clone()),
                cleaned_up: Some(cleaned_up.clone()),
                ..ShmStreamHooks::default()
            },
        )
        .await
        .unwrap()
        .expect("SHM stream should start cleanly");

        assert_eq!(stream_res.transport, "shm_v2");
        assert_eq!(active_stream_sessions(&key), 1);

        // Keep `body` alive WITHOUT reading from it and WAIT until bounded channel is genuinely FULL
        // (`tx.capacity() == 0`) BEFORE revoking authorization (proves P0-02 backpressure exit!).
        let _stalled_body = stream_res.body;
        let sat_t0 = Instant::now();
        while !channel_saturated.load(Ordering::Acquire)
            && sat_t0.elapsed() < Duration::from_secs(3)
        {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(
            channel_saturated.load(Ordering::Acquire),
            "bounded stream channel must saturate under stalled consumer before revocation"
        );

        let revoke_t0 = Instant::now();
        authorized.store(false, Ordering::Release);

        // All resources (FFmpeg child, writer task, SHM reader thread, session guard) MUST tear down
        // within 2 seconds even while `_stalled_body` is still held open and channel is full!
        let mut released = false;
        while revoke_t0.elapsed() < Duration::from_secs(2) {
            if cleaned_up.load(Ordering::Acquire) && active_stream_sessions(&key) == 0 {
                released = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        stop_prod.store(true, Ordering::Release);
        let _writer = prod.join().unwrap();
        assert!(
            released,
            "stalled full-channel consumer + auth revocation must release FFmpeg, SHM thread & session guard within 2s"
        );
    }

    #[tokio::test]
    async fn shm_resolution_change_restarts_encoder_without_freezing() {
        let (ff, enc) = require_test_ffmpeg_and_encoder();
        let (m, e) = test_shm_names("res_flip");
        let mut writer = AetherShmWriter::create(&m, &e, 256 * 256 * 4).unwrap();
        let flipped = Arc::new(AtomicBool::new(false));
        let stop_prod = Arc::new(AtomicBool::new(false));
        let flipped_t = flipped.clone();
        let stop_prod_t = stop_prod.clone();
        let prod = std::thread::spawn(move || {
            let mut i = 1u8;
            while !stop_prod_t.load(Ordering::Acquire) {
                let (w, h) = if flipped_t.load(Ordering::Acquire) {
                    (64u32, 128u32)
                } else {
                    (128u32, 64u32)
                };
                let px = [i, 0x20, 0xC0, 0xFF].repeat((w * h) as usize);
                let _ = writer.publish_frame(w, h, AETHER_SHM_FORMAT_RGBA8888, &px, i as u64);
                i = i.wrapping_add(1).max(1);
                std::thread::sleep(Duration::from_millis(12));
            }
            writer
        });

        let restarts = Arc::new(AtomicUsize::new(0));
        let post_restart_annexb = Arc::new(AtomicUsize::new(0));
        let cleaned_up = Arc::new(AtomicBool::new(false));
        let key = format!("test-flip-{}", uuid::Uuid::new_v4().simple());
        let stream_res = stream_android_h264_from_shm_with_options(
            key.clone(),
            ff,
            enc,
            m,
            e,
            std::process::id(),
            128,
            64,
            2_000_000,
            Arc::new(|| true),
            StreamDeadlines {
                startup: Duration::from_secs(4),
                send: Duration::from_secs(2),
                stdin_write: Duration::from_secs(1),
                encoder_stall: Duration::from_secs(4),
                auth_poll: Duration::from_millis(50),
                keepalive_idle: Duration::from_millis(40),
            },
            ShmStreamHooks {
                encoder_restarts: Some(restarts.clone()),
                post_restart_annexb_chunks: Some(post_restart_annexb.clone()),
                cleaned_up: Some(cleaned_up.clone()),
                ..ShmStreamHooks::default()
            },
        )
        .await
        .unwrap()
        .expect("SHM stream should start cleanly");

        let mut data_stream = stream_res.body.into_data_stream();
        let first = tokio::time::timeout(Duration::from_secs(2), data_stream.next())
            .await
            .expect("initial frame timeout")
            .expect("initial frame exists")
            .unwrap();
        assert!(has_annexb_start_code(&first));

        // Trigger persistent portrait resolution flip (128x64 -> 64x128)
        flipped.store(true, Ordering::Release);

        // Drain until the REPLACEMENT encoder generation emits verified Annex-B H.264 chunks (P1-06).
        let deadline = Instant::now() + Duration::from_secs(6);
        while Instant::now() < deadline && post_restart_annexb.load(Ordering::Acquire) == 0 {
            let _ = tokio::time::timeout(Duration::from_millis(300), data_stream.next()).await;
        }
        drop(data_stream);
        stop_prod.store(true, Ordering::Release);
        let _writer = prod.join().unwrap();

        assert!(
            restarts.load(Ordering::Acquire) >= 1
                && post_restart_annexb.load(Ordering::Acquire) >= 1,
            "resolution flip must restart FFmpeg (restarts={}) and emit Annex-B output from replacement encoder (post_annexb={})",
            restarts.load(Ordering::Acquire),
            post_restart_annexb.load(Ordering::Acquire)
        );
    }
}
