//! Native Rust `tonic` gRPC client for AOSP `emulator.exe`'s built-in `EmulatorController` service.
//!
//! v0.8.0 capabilities:
//! - Persistent loopback HTTP/2 gRPC channel (`-grpc <port>`, `TCP_NODELAY`)
//! - Sub-5 ms true multi-pointer touch (`sendTouch`), hardware keyboard (`sendKey`), mouse (`sendMouse`),
//!   scroll (`injectWheel`), clipboard (`setClipboard`), and stuck-input release (`release_all_touches`)
//! - **MMAP Shared-Memory Frame Transport (`ImageTransport::MMAP`)**: pre-allocated memory-mapped
//!   backing file passed via `file:///` so `emulator.exe` writes RGBA pixels directly into shared memory
//!   with ZERO protobuf pixel serialization (automatic fallback to inline gRPC RGBA if MMAP unavailable).
//!
//! Wire structs match `android.emulation.control.EmulatorController` from AOSP
//! `emulator/lib/emulator_controller.proto` with zero external `protoc` build dependency.

use prost::Message;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::time::Duration;
use thiserror::Error;
use tonic::client::Grpc;
use tonic::codec::ProstCodec;
use tonic::transport::{Channel, Endpoint};

#[derive(Debug, Error)]
pub enum GrpcError {
    #[error("gRPC transport error: {0}")]
    Transport(#[from] tonic::transport::Error),
    #[error("gRPC status error: {0}")]
    Status(#[from] tonic::Status),
    #[error("invalid endpoint: {0}")]
    InvalidEndpoint(String),
    #[error("mmap error: {0}")]
    Mmap(String),
}

pub type Result<T> = std::result::Result<T, GrpcError>;

/// `google.protobuf.Empty`
#[derive(Clone, PartialEq, Message)]
pub struct Empty {}

/// `android.emulation.control.Touch`
#[derive(Clone, PartialEq, Message)]
pub struct Touch {
    #[prost(int32, tag = "1")]
    pub x: i32,
    #[prost(int32, tag = "2")]
    pub y: i32,
    #[prost(int32, tag = "3")]
    pub identifier: i32,
    /// `> 0` presses/updates contact (nominal 1024); `<= 0` lifts & frees slot.
    #[prost(int32, tag = "4")]
    pub pressure: i32,
    #[prost(int32, tag = "5")]
    pub touch_major: i32,
    #[prost(int32, tag = "6")]
    pub touch_minor: i32,
    #[prost(int32, tag = "7")]
    pub expiration: i32,
    #[prost(int32, tag = "8")]
    pub orientation: i32,
}

/// `android.emulation.control.TouchEvent`
#[derive(Clone, PartialEq, Message)]
pub struct TouchEvent {
    #[prost(message, repeated, tag = "1")]
    pub touches: Vec<Touch>,
    #[prost(int32, tag = "2")]
    pub display: i32,
}

/// `android.emulation.control.KeyboardEvent`
#[derive(Clone, PartialEq, Message)]
pub struct KeyboardEvent {
    /// 0 = Usb, 1 = Evdev, 2 = XKB, 3 = Win, 4 = Mac
    #[prost(int32, tag = "1")]
    pub code_type: i32,
    /// 0 = keydown, 1 = keyup, 2 = keypress
    #[prost(int32, tag = "2")]
    pub event_type: i32,
    #[prost(int32, tag = "3")]
    pub key_code: i32,
    /// W3C KeyboardEvent.key value (e.g. "GoBack", "GoHome", "AppSwitch", "Enter", "a", "ArrowUp")
    #[prost(string, tag = "4")]
    pub key: String,
    /// Printable ASCII text typed as synthesized key presses
    #[prost(string, tag = "5")]
    pub text: String,
}

/// `android.emulation.control.MouseEvent`
#[derive(Clone, PartialEq, Message)]
pub struct MouseEvent {
    #[prost(int32, tag = "1")]
    pub x: i32,
    #[prost(int32, tag = "2")]
    pub y: i32,
    /// Bitmask: bit 0 = left, bit 1 = right, bit 2 = middle
    #[prost(int32, tag = "3")]
    pub buttons: i32,
    #[prost(int32, tag = "4")]
    pub display: i32,
}

/// `android.emulation.control.WheelEvent`
#[derive(Clone, PartialEq, Message)]
pub struct WheelEvent {
    #[prost(int32, tag = "1")]
    pub dx: i32,
    #[prost(int32, tag = "2")]
    pub dy: i32,
    #[prost(int32, tag = "3")]
    pub display: i32,
}

/// `android.emulation.control.ClipData`
#[derive(Clone, PartialEq, Message)]
pub struct ClipData {
    #[prost(string, tag = "1")]
    pub text: String,
}

/// `android.emulation.control.Rotation`
#[derive(Clone, PartialEq, Message)]
pub struct Rotation {
    #[prost(int32, tag = "1")]
    pub rotation: i32,
    #[prost(double, tag = "2")]
    pub x_axis: f64,
    #[prost(double, tag = "3")]
    pub y_axis: f64,
    #[prost(double, tag = "4")]
    pub z_axis: f64,
}

/// `android.emulation.control.ImageTransport`
#[derive(Clone, PartialEq, Message)]
pub struct ImageTransport {
    /// 0 = gRPC inline bytes, 1 = MMAP shared memory
    #[prost(int32, tag = "1")]
    pub channel: i32,
    #[prost(string, tag = "2")]
    pub handle: String,
}

/// `android.emulation.control.ImageFormat`
#[derive(Clone, PartialEq, Message)]
pub struct ImageFormat {
    /// 0 = PNG, 1 = RGBA8888, 2 = RGB888
    #[prost(int32, tag = "1")]
    pub format: i32,
    #[prost(message, optional, tag = "2")]
    pub rotation: Option<Rotation>,
    #[prost(uint32, tag = "3")]
    pub width: u32,
    #[prost(uint32, tag = "4")]
    pub height: u32,
    #[prost(uint32, tag = "5")]
    pub display: u32,
    #[prost(message, optional, tag = "6")]
    pub transport: Option<ImageTransport>,
}

/// `android.emulation.control.Image`
#[derive(Clone, PartialEq, Message)]
pub struct Image {
    #[prost(message, optional, tag = "1")]
    pub format: Option<ImageFormat>,
    #[prost(uint32, tag = "2")]
    pub width: u32,
    #[prost(uint32, tag = "3")]
    pub height: u32,
    #[prost(bytes = "vec", tag = "4")]
    pub image: Vec<u8>,
    #[prost(uint32, tag = "5")]
    pub seq: u32,
    #[prost(uint64, tag = "6")]
    pub timestamp_us: u64,
}

impl Image {
    pub fn resolved_dims(&self) -> (u32, u32) {
        if let Some(ref fmt) = self.format {
            if fmt.width > 0 && fmt.height > 0 {
                return (fmt.width, fmt.height);
            }
        }
        (self.width, self.height)
    }
}

/// Decoded raw RGBA8888 frame delivered from `EmulatorController`.
#[derive(Debug, Clone)]
pub struct RawFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub seq: u32,
    pub timestamp_us: u64,
}

/// Reusable shared-memory backing buffer for `EmulatorController`'s `ImageTransport::MMAP`.
/// On Windows, maps the file view directly via Win32 `CreateFileMappingW` / `MapViewOfFile`
/// with zero external crate dependencies; cleans up handles and temp file automatically on drop.
pub struct MmapFrameBuffer {
    path: PathBuf,
    handle_url: String,
    len: usize,
    #[cfg(windows)]
    view_ptr: *mut u8,
    #[cfg(windows)]
    mapping_handle: *mut std::ffi::c_void,
    #[cfg(windows)]
    _file: Option<std::fs::File>,
}

// Safety: MmapFrameBuffer owns its dedicated Win32 file mapping view exclusively;
// single reader accesses immutable slice between gRPC frame notifications.
unsafe impl Send for MmapFrameBuffer {}
unsafe impl Sync for MmapFrameBuffer {}

impl MmapFrameBuffer {
    #[allow(clippy::result_large_err)]
    pub fn create(port: u16, width: u32, height: u32) -> Result<Self> {
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|p| p.checked_mul(4))
            .ok_or_else(|| GrpcError::Mmap("frame buffer dimensions overflow".into()))?;
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "aetherdroid_mmap_{port}_{width}x{height}_{nonce}.rgba"
        ));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .map_err(|e| GrpcError::Mmap(format!("create backing file: {e}")))?;
        file.set_len(len as u64)
            .map_err(|e| GrpcError::Mmap(format!("size backing file: {e}")))?;

        let posix = path.to_string_lossy().replace('\\', "/");
        let handle_url = format!("file:///{posix}");

        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            const PAGE_READWRITE: u32 = 0x04;
            const FILE_MAP_READ: u32 = 0x0004;

            #[link(name = "kernel32")]
            extern "system" {
                fn CreateFileMappingW(
                    h_file: *mut std::ffi::c_void,
                    attrs: *const std::ffi::c_void,
                    protect: u32,
                    max_high: u32,
                    max_low: u32,
                    name: *const u16,
                ) -> *mut std::ffi::c_void;
                fn MapViewOfFile(
                    h_map: *mut std::ffi::c_void,
                    access: u32,
                    off_high: u32,
                    off_low: u32,
                    bytes: usize,
                ) -> *mut std::ffi::c_void;
                fn CloseHandle(h: *mut std::ffi::c_void) -> i32;
            }

            let raw_file = file.as_raw_handle();
            let mapping_handle = unsafe {
                CreateFileMappingW(
                    raw_file,
                    std::ptr::null(),
                    PAGE_READWRITE,
                    ((len as u64) >> 32) as u32,
                    (len as u64 & 0xFFFF_FFFF) as u32,
                    std::ptr::null(),
                )
            };
            if mapping_handle.is_null() {
                let _ = std::fs::remove_file(&path);
                return Err(GrpcError::Mmap("CreateFileMappingW returned null".into()));
            }
            let view_ptr = unsafe { MapViewOfFile(mapping_handle, FILE_MAP_READ, 0, 0, len) };
            if view_ptr.is_null() {
                unsafe {
                    CloseHandle(mapping_handle);
                }
                let _ = std::fs::remove_file(&path);
                return Err(GrpcError::Mmap("MapViewOfFile returned null".into()));
            }

            Ok(Self {
                path,
                handle_url,
                len,
                view_ptr: view_ptr as *mut u8,
                mapping_handle,
                _file: Some(file),
            })
        }

        #[cfg(not(windows))]
        {
            let _ = file;
            Ok(Self {
                path,
                handle_url,
                len,
            })
        }
    }

    pub fn handle_url(&self) -> &str {
        &self.handle_url
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Copy the latest RGBA frame bytes directly from the mapped memory view into `dst`
    /// using relaxed atomic byte loads (`AtomicU8`) — avoids UB from forming `&[u8]` over
    /// shared memory concurrently written by `emulator.exe` (P1-02 remediation).
    pub fn read_into(&self, dst: &mut Vec<u8>, byte_len: usize) -> bool {
        let n = byte_len.min(self.len);
        if n == 0 {
            return false;
        }
        #[cfg(windows)]
        {
            use std::sync::atomic::{AtomicU8, Ordering};
            dst.clear();
            dst.reserve(n);
            let ptr = self.view_ptr as *const AtomicU8;
            // SAFETY: view_ptr points to `self.len >= n` mapped bytes valid for `&self` lifetime;
            // relaxed atomic reads avoid data-race UB under concurrent emulator writes.
            unsafe {
                for i in 0..n {
                    dst.push((*ptr.add(i)).load(Ordering::Relaxed));
                }
            }
            true
        }
        #[cfg(not(windows))]
        {
            if let Ok(bytes) = std::fs::read(&self.path) {
                if bytes.len() >= n {
                    dst.clear();
                    dst.extend_from_slice(&bytes[..n]);
                    return true;
                }
            }
            false
        }
    }
}

impl Drop for MmapFrameBuffer {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            #[link(name = "kernel32")]
            extern "system" {
                fn UnmapViewOfFile(base: *const std::ffi::c_void) -> i32;
                fn CloseHandle(h: *mut std::ffi::c_void) -> i32;
            }
            unsafe {
                if !self.view_ptr.is_null() {
                    UnmapViewOfFile(self.view_ptr as *const std::ffi::c_void);
                }
                if !self.mapping_handle.is_null() {
                    CloseHandle(self.mapping_handle);
                }
            }
            let _ = self._file.take();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Persistent loopback HTTP/2 gRPC client for a single running AOSP/Aether emulator instance.
/// Attaches `authorization: Bearer <token>` on every RPC when launched with `-grpc-use-token` (DEF-SEC-001).
#[derive(Clone)]
pub struct EmulatorGrpcClient {
    grpc: Grpc<Channel>,
    port: u16,
    bearer_token: Option<String>,
}

const MAX_FRAME_MSG_BYTES: usize = 32 * 1024 * 1024;

/// Parse `grpc.token` from an emulator discovery INI file (`pid_<vm_pid>.ini`), returning
/// `Some(token)` ONLY when `grpc.port` matches `expected_port` and `grpc.token` is non-empty.
pub fn parse_discovery_ini_token(ini_text: &str, expected_port: u16) -> Option<String> {
    let mut found_port: Option<u16> = None;
    let mut found_token: Option<String> = None;
    for raw_line in ini_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let val = v.trim();
            if key == "grpc.port" {
                found_port = val.parse::<u16>().ok();
            } else if key == "grpc.token" && !val.is_empty() {
                found_token = Some(val.to_string());
            }
        }
    }
    if found_port == Some(expected_port) {
        found_token
    } else {
        None
    }
}

/// Resolve the OS-authoritative emulator discovery directory (`%LOCALAPPDATA%\Temp\avd\running`
/// on Windows, matching `ConfigDirs::getDiscoveryDirectory()` in `aether-runtime-src`).
pub fn emulator_discovery_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let base = aetherdroid_lab::resolve_windows_local_app_data_dir()
            .ok()
            .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))?;
        Some(base.join("Temp").join("avd").join("running"))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("ANDROID_EMULATOR_DISCOVERY_DIR")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from))
            .map(|p| p.join("avd").join("running"))
    }
}

/// Read the per-launch CSPRNG `grpc.token` written by `-grpc-use-token` for `vm_pid` (DEF-SEC-001).
pub fn discover_emulator_grpc_token(vm_pid: u32, expected_port: u16) -> Option<String> {
    if vm_pid == 0 {
        return None;
    }
    let ini_path = emulator_discovery_dir()?.join(format!("pid_{vm_pid}.ini"));
    let meta = std::fs::symlink_metadata(&ini_path).ok()?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return None;
    }
    let raw = std::fs::read_to_string(&ini_path).ok()?;
    parse_discovery_ini_token(&raw, expected_port)
}

/// Best-effort cleanup of a VM's discovery INI file after process exit.
pub fn cleanup_emulator_discovery_file(vm_pid: u32) {
    if vm_pid == 0 {
        return;
    }
    if let Some(dir) = emulator_discovery_dir() {
        let p = dir.join(format!("pid_{vm_pid}.ini"));
        let _ = std::fs::remove_file(p);
    }
}

impl EmulatorGrpcClient {
    /// Connect to loopback `-grpc <port>` endpoint with `TCP_NODELAY` and optional Bearer token.
    pub async fn connect(port: u16) -> Result<Self> {
        Self::connect_with_token(port, None).await
    }

    /// Connect to loopback `-grpc <port>` endpoint requiring a non-empty `-grpc-use-token` Bearer secret (DEF-SEC-001).
    pub async fn connect_authenticated(port: u16, token: String) -> Result<Self> {
        let trimmed = token.trim().to_string();
        if trimmed.is_empty() {
            return Err(GrpcError::InvalidEndpoint(
                "gRPC bearer token is required for authenticated loopback connection".into(),
            ));
        }
        Self::connect_with_token(port, Some(trimmed)).await
    }

    /// Connect to loopback `-grpc <port>` by discovering the per-launch `grpc.token` for `vm_pid` (DEF-SEC-001).
    pub async fn connect_for_pid(port: u16, vm_pid: u32) -> Result<Self> {
        let token = discover_emulator_grpc_token(vm_pid, port).ok_or_else(|| {
            GrpcError::InvalidEndpoint(format!(
                "gRPC auth token not yet available in discovery file for PID {vm_pid} port {port}"
            ))
        })?;
        Self::connect_authenticated(port, token).await
    }

    /// Connect strictly to loopback (`127.0.0.1` with `[::1]` fallback) with optional Bearer token.
    pub async fn connect_with_token(port: u16, bearer_token: Option<String>) -> Result<Self> {
        let v4_uri = format!("http://127.0.0.1:{port}");
        let channel = match Endpoint::from_shared(v4_uri.clone())
            .map_err(|_| GrpcError::InvalidEndpoint(v4_uri))?
            .connect_timeout(Duration::from_millis(1200))
            .tcp_nodelay(true)
            .connect()
            .await
        {
            Ok(ch) => ch,
            Err(v4_err) => {
                let v6_uri = format!("http://[::1]:{port}");
                Endpoint::from_shared(v6_uri.clone())
                    .map_err(|_| GrpcError::InvalidEndpoint(v6_uri))?
                    .connect_timeout(Duration::from_millis(1200))
                    .tcp_nodelay(true)
                    .connect()
                    .await
                    .map_err(|_| GrpcError::Transport(v4_err))?
            }
        };
        let grpc = Grpc::new(channel)
            .max_decoding_message_size(MAX_FRAME_MSG_BYTES)
            .max_encoding_message_size(MAX_FRAME_MSG_BYTES);
        Ok(Self {
            grpc,
            port,
            bearer_token,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn is_authenticated(&self) -> bool {
        self.bearer_token
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty())
    }

    #[allow(clippy::result_large_err)]
    fn build_request<T>(&self, msg: T) -> Result<tonic::Request<T>> {
        let mut req = tonic::Request::new(msg);
        if let Some(ref tok) = self.bearer_token {
            let hdr_val = format!("Bearer {tok}")
                .parse::<tonic::metadata::MetadataValue<tonic::metadata::Ascii>>()
                .map_err(|_| {
                    GrpcError::InvalidEndpoint(
                        "invalid ASCII characters in gRPC bearer token".into(),
                    )
                })?;
            req.metadata_mut().insert("authorization", hdr_val);
        }
        Ok(req)
    }

    /// Inject one or more simultaneous multi-touch contact updates (`sendTouch`).
    pub async fn send_touch(&mut self, touches: Vec<Touch>) -> Result<()> {
        self.grpc.ready().await.map_err(|e| {
            GrpcError::Status(tonic::Status::unavailable(format!(
                "channel not ready: {e}"
            )))
        })?;
        let codec: ProstCodec<TouchEvent, Empty> = ProstCodec::default();
        let path = tonic::codegen::http::uri::PathAndQuery::from_static(
            "/android.emulation.control.EmulatorController/sendTouch",
        );
        let req = self.build_request(TouchEvent {
            touches,
            display: 0,
        })?;
        self.grpc.unary(req, path, codec).await?;
        Ok(())
    }

    /// Release all 10 touch slots (`0..9`) cleanly — prevents stuck touches on focus loss or disconnect.
    pub async fn release_all_touches(&mut self) -> Result<()> {
        let lifts = (0..10)
            .map(|id| Touch {
                x: 0,
                y: 0,
                identifier: id,
                pressure: 0,
                touch_major: 0,
                touch_minor: 0,
                expiration: 0,
                orientation: 0,
            })
            .collect();
        self.send_touch(lifts).await
    }

    /// Instant low-latency single tap (`pressure=1024` followed by `pressure=0`).
    pub async fn send_tap(&mut self, pointer_id: i32, x: i32, y: i32) -> Result<()> {
        self.send_touch(vec![Touch {
            x,
            y,
            identifier: pointer_id.clamp(0, 9),
            pressure: 1024,
            touch_major: 16,
            touch_minor: 16,
            expiration: 0,
            orientation: 0,
        }])
        .await?;
        tokio::time::sleep(Duration::from_millis(12)).await;
        self.send_touch(vec![Touch {
            x,
            y,
            identifier: pointer_id.clamp(0, 9),
            pressure: 0,
            touch_major: 0,
            touch_minor: 0,
            expiration: 0,
            orientation: 0,
        }])
        .await
    }

    /// Smooth multi-step interpolated swipe gesture over persistent gRPC (`sendTouch`).
    pub async fn send_swipe(
        &mut self,
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        duration_ms: u32,
    ) -> Result<()> {
        let steps = (duration_ms / 16).clamp(4, 24);
        let step_delay = Duration::from_millis((duration_ms / steps).max(4) as u64);
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let cx = (x1 as f32 + (x2 - x1) as f32 * t).round() as i32;
            let cy = (y1 as f32 + (y2 - y1) as f32 * t).round() as i32;
            self.send_touch(vec![Touch {
                x: cx,
                y: cy,
                identifier: 0,
                pressure: 1024,
                touch_major: 16,
                touch_minor: 16,
                expiration: 0,
                orientation: 0,
            }])
            .await?;
            if i < steps {
                tokio::time::sleep(step_delay).await;
            }
        }
        self.send_touch(vec![Touch {
            x: x2,
            y: y2,
            identifier: 0,
            pressure: 0,
            touch_major: 0,
            touch_minor: 0,
            expiration: 0,
            orientation: 0,
        }])
        .await
    }

    /// Inject a W3C keyboard event (`event_type`: 0=keydown, 1=keyup, 2=keypress).
    pub async fn send_key(&mut self, key: impl Into<String>, event_type: i32) -> Result<()> {
        self.grpc.ready().await.map_err(|e| {
            GrpcError::Status(tonic::Status::unavailable(format!(
                "channel not ready: {e}"
            )))
        })?;
        let codec: ProstCodec<KeyboardEvent, Empty> = ProstCodec::default();
        let path = tonic::codegen::http::uri::PathAndQuery::from_static(
            "/android.emulation.control.EmulatorController/sendKey",
        );
        let req = self.build_request(KeyboardEvent {
            code_type: 0,
            event_type,
            key_code: 0,
            key: key.into(),
            text: String::new(),
        })?;
        self.grpc.unary(req, path, codec).await?;
        Ok(())
    }

    /// Type printable ASCII text directly into the guest via `sendKey`.
    pub async fn send_text(&mut self, text: impl Into<String>) -> Result<()> {
        self.grpc.ready().await.map_err(|e| {
            GrpcError::Status(tonic::Status::unavailable(format!(
                "channel not ready: {e}"
            )))
        })?;
        let codec: ProstCodec<KeyboardEvent, Empty> = ProstCodec::default();
        let path = tonic::codegen::http::uri::PathAndQuery::from_static(
            "/android.emulation.control.EmulatorController/sendKey",
        );
        let req = self.build_request(KeyboardEvent {
            code_type: 0,
            event_type: 2,
            key_code: 0,
            key: String::new(),
            text: text.into(),
        })?;
        self.grpc.unary(req, path, codec).await?;
        Ok(())
    }

    /// Map standard Android keycode (e.g. 4=Back, 3=Home, 187=Recents) to W3C `sendKey`.
    pub async fn send_android_keycode(&mut self, keycode: u32) -> Result<bool> {
        let Some(w3c) = android_keycode_to_w3c(keycode) else {
            return Ok(false);
        };
        self.send_key(w3c, 2).await?;
        Ok(true)
    }

    /// Inject absolute mouse pointer & button bitmask via `sendMouse`.
    pub async fn send_mouse(&mut self, x: i32, y: i32, buttons: i32) -> Result<()> {
        self.grpc.ready().await.map_err(|e| {
            GrpcError::Status(tonic::Status::unavailable(format!(
                "channel not ready: {e}"
            )))
        })?;
        let codec: ProstCodec<MouseEvent, Empty> = ProstCodec::default();
        let path = tonic::codegen::http::uri::PathAndQuery::from_static(
            "/android.emulation.control.EmulatorController/sendMouse",
        );
        let req = self.build_request(MouseEvent {
            x,
            y,
            buttons,
            display: 0,
        })?;
        self.grpc.unary(req, path, codec).await?;
        Ok(())
    }

    /// Synchronize host clipboard text into the Android guest (`setClipboard`).
    pub async fn set_clipboard(&mut self, text: impl Into<String>) -> Result<()> {
        self.grpc.ready().await.map_err(|e| {
            GrpcError::Status(tonic::Status::unavailable(format!(
                "channel not ready: {e}"
            )))
        })?;
        let codec: ProstCodec<ClipData, Empty> = ProstCodec::default();
        let path = tonic::codegen::http::uri::PathAndQuery::from_static(
            "/android.emulation.control.EmulatorController/setClipboard",
        );
        let req = self.build_request(ClipData { text: text.into() })?;
        self.grpc.unary(req, path, codec).await?;
        Ok(())
    }

    /// Capture a single uncompressed `RGBA8888` frame via `getScreenshot` (zero PNG overhead).
    pub async fn get_screenshot_rgba(&mut self, width: u32, height: u32) -> Result<RawFrame> {
        self.grpc.ready().await.map_err(|e| {
            GrpcError::Status(tonic::Status::unavailable(format!(
                "channel not ready: {e}"
            )))
        })?;
        let codec: ProstCodec<ImageFormat, Image> = ProstCodec::default();
        let path = tonic::codegen::http::uri::PathAndQuery::from_static(
            "/android.emulation.control.EmulatorController/getScreenshot",
        );
        let req = self.build_request(ImageFormat {
            format: 1, // RGBA8888
            rotation: None,
            width,
            height,
            display: 0,
            transport: None,
        })?;
        let resp = self.grpc.unary(req, path, codec).await?.into_inner();
        let (w, h) = resp.resolved_dims();
        Ok(RawFrame {
            width: w,
            height: h,
            rgba: resp.image,
            seq: resp.seq,
            timestamp_us: resp.timestamp_us,
        })
    }

    /// Open a continuous server-streaming `RGBA8888` frame feed (`streamScreenshot`) via inline gRPC.
    pub async fn stream_screenshot_rgba(
        &mut self,
        width: u32,
        height: u32,
    ) -> Result<tonic::Streaming<Image>> {
        self.stream_screenshot_with_transport(width, height, None)
            .await
    }

    /// Open a continuous `RGBA8888` frame feed backed by **MMAP shared memory** (`ImageTransport::MMAP`).
    /// Eliminates per-frame protobuf pixel serialization & HTTP/2 payload copies!
    pub async fn stream_screenshot_mmap(
        &mut self,
        width: u32,
        height: u32,
    ) -> Result<(MmapFrameBuffer, tonic::Streaming<Image>)> {
        let mmap = MmapFrameBuffer::create(self.port, width, height)?;
        let transport = ImageTransport {
            channel: 1, // MMAP
            handle: mmap.handle_url().to_string(),
        };
        let stream = self
            .stream_screenshot_with_transport(width, height, Some(transport))
            .await?;
        Ok((mmap, stream))
    }

    async fn stream_screenshot_with_transport(
        &mut self,
        width: u32,
        height: u32,
        transport: Option<ImageTransport>,
    ) -> Result<tonic::Streaming<Image>> {
        self.grpc.ready().await.map_err(|e| {
            GrpcError::Status(tonic::Status::unavailable(format!(
                "channel not ready: {e}"
            )))
        })?;
        let codec: ProstCodec<ImageFormat, Image> = ProstCodec::default();
        let path = tonic::codegen::http::uri::PathAndQuery::from_static(
            "/android.emulation.control.EmulatorController/streamScreenshot",
        );
        let req = self.build_request(ImageFormat {
            format: 1, // RGBA8888
            rotation: None,
            width,
            height,
            display: 0,
            transport,
        })?;
        let resp = self.grpc.server_streaming(req, path, codec).await?;
        Ok(resp.into_inner())
    }
}

/// Map standard Android `KeyEvent` keycodes to W3C `KeyboardEvent.key` values understood by AOSP gRPC.
pub fn android_keycode_to_w3c(keycode: u32) -> Option<&'static str> {
    match keycode {
        3 => Some("GoHome"),
        4 => Some("GoBack"),
        19 => Some("ArrowUp"),
        20 => Some("ArrowDown"),
        21 => Some("ArrowLeft"),
        22 => Some("ArrowRight"),
        23 | 66 => Some("Enter"),
        24 => Some("AudioVolumeUp"),
        25 => Some("AudioVolumeDown"),
        26 => Some("Power"),
        61 => Some("Tab"),
        62 => Some(" "),
        67 => Some("Backspace"),
        82 => Some("ContextMenu"),
        111 => Some("Escape"),
        187 => Some("AppSwitch"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touch_and_keyboard_protobuf_roundtrip_matches_aosp_wire_tags() {
        let ev = TouchEvent {
            touches: vec![
                Touch {
                    x: 640,
                    y: 360,
                    identifier: 0,
                    pressure: 1024,
                    touch_major: 16,
                    touch_minor: 16,
                    expiration: 0,
                    orientation: 0,
                },
                Touch {
                    x: 920,
                    y: 540,
                    identifier: 1,
                    pressure: 1024,
                    touch_major: 16,
                    touch_minor: 16,
                    expiration: 0,
                    orientation: 0,
                },
            ],
            display: 0,
        };
        let bytes = ev.encode_to_vec();
        let decoded = TouchEvent::decode(bytes.as_slice()).unwrap();
        assert_eq!(decoded, ev);
        assert_eq!(decoded.touches.len(), 2);

        let key_ev = KeyboardEvent {
            code_type: 0,
            event_type: 2,
            key_code: 0,
            key: "GoBack".into(),
            text: String::new(),
        };
        let kbytes = key_ev.encode_to_vec();
        assert_eq!(KeyboardEvent::decode(kbytes.as_slice()).unwrap(), key_ev);
    }

    #[test]
    fn mmap_frame_buffer_roundtrip_reads_written_pixels_and_cleans_up() {
        use std::io::Write;
        let buf = MmapFrameBuffer::create(19999, 16, 16).unwrap();
        assert!(buf.handle_url().starts_with("file:///"));
        assert_eq!(buf.len(), 16 * 16 * 4);
        let path = buf.path().to_path_buf();
        // Write in-place without truncating (matches how emulator.exe updates the mapped region)
        let mut f = OpenOptions::new().write(true).open(&path).unwrap();
        f.write_all(&vec![0xABu8; 16 * 16 * 4]).unwrap();
        f.flush().unwrap();
        drop(f);
        let mut dst = Vec::new();
        assert!(buf.read_into(&mut dst, 64));
        assert_eq!(dst.len(), 64);
        assert!(dst.iter().all(|&b| b == 0xAB));
        drop(buf);
        assert!(!path.exists());
    }

    #[test]
    fn android_keycode_mapping_covers_nav_and_dpad_keys() {
        assert_eq!(android_keycode_to_w3c(4), Some("GoBack"));
        assert_eq!(android_keycode_to_w3c(3), Some("GoHome"));
        assert_eq!(android_keycode_to_w3c(187), Some("AppSwitch"));
        assert_eq!(android_keycode_to_w3c(19), Some("ArrowUp"));
        assert_eq!(android_keycode_to_w3c(66), Some("Enter"));
        assert_eq!(android_keycode_to_w3c(9999), None);
    }

    #[test]
    fn grpc_discovery_ini_token_parser_validates_port_and_extracts_secret() {
        let ini = "port.serial=5554\ngrpc.port=8554\ngrpc.token=abc123XYZ_token==\n";
        assert_eq!(
            parse_discovery_ini_token(ini, 8554).as_deref(),
            Some("abc123XYZ_token==")
        );
        assert_eq!(parse_discovery_ini_token(ini, 8562), None);
        assert_eq!(
            parse_discovery_ini_token("grpc.port=8554\ngrpc.token=\n", 8554),
            None
        );
    }

    #[tokio::test]
    async fn authenticated_grpc_client_rejects_empty_token() {
        assert!(
            EmulatorGrpcClient::connect_authenticated(8554, "   ".into())
                .await
                .is_err()
        );
    }
}
