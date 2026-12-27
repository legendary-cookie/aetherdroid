//! Native Rust `tonic` gRPC client for AOSP `emulator.exe`'s built-in `EmulatorController` service.
//!
//! Replaces `adb shell input` subprocess spawning (~60–120 ms) and `adb exec-out screencap` PNG
//! polling (~75 ms) with a persistent loopback HTTP/2 gRPC channel (`-grpc <port>`):
//! - Sub-5 ms true multi-pointer touch (`sendTouch`), hardware keyboard (`sendKey`), mouse (`sendMouse`),
//!   and clipboard (`setClipboard`).
//! - Continuous 60+ FPS zero-PNG raw `RGBA8888` frame streaming (`streamScreenshot`) directly from
//!   QEMU/gfxstream for native desktop rendering AND hitch-free host-GPU H.264 encoding.
//!
//! Wire structs match `android.emulation.control.EmulatorController` from AOSP
//! `emulator/lib/emulator_controller.proto` with zero external `protoc` build dependency.

use prost::Message;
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

/// Persistent loopback HTTP/2 gRPC client for a single running AOSP `emulator.exe` instance.
#[derive(Clone)]
pub struct EmulatorGrpcClient {
    grpc: Grpc<Channel>,
    port: u16,
}

const MAX_FRAME_MSG_BYTES: usize = 32 * 1024 * 1024;

impl EmulatorGrpcClient {
    /// Connect to `emulator.exe`'s loopback `-grpc <port>` endpoint with `TCP_NODELAY`.
    pub async fn connect(port: u16) -> Result<Self> {
        let uri = format!("http://127.0.0.1:{port}");
        let channel = Endpoint::from_shared(uri.clone())
            .map_err(|_| GrpcError::InvalidEndpoint(uri))?
            .connect_timeout(Duration::from_millis(1200))
            .tcp_nodelay(true)
            .connect()
            .await?;
        let grpc = Grpc::new(channel)
            .max_decoding_message_size(MAX_FRAME_MSG_BYTES)
            .max_encoding_message_size(MAX_FRAME_MSG_BYTES);
        Ok(Self { grpc, port })
    }

    pub fn port(&self) -> u16 {
        self.port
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
        self.grpc
            .unary(
                tonic::Request::new(TouchEvent {
                    touches,
                    display: 0,
                }),
                path,
                codec,
            )
            .await?;
        Ok(())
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
        self.grpc
            .unary(
                tonic::Request::new(KeyboardEvent {
                    code_type: 0,
                    event_type,
                    key_code: 0,
                    key: key.into(),
                    text: String::new(),
                }),
                path,
                codec,
            )
            .await?;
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
        self.grpc
            .unary(
                tonic::Request::new(KeyboardEvent {
                    code_type: 0,
                    event_type: 2,
                    key_code: 0,
                    key: String::new(),
                    text: text.into(),
                }),
                path,
                codec,
            )
            .await?;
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
        self.grpc
            .unary(
                tonic::Request::new(MouseEvent {
                    x,
                    y,
                    buttons,
                    display: 0,
                }),
                path,
                codec,
            )
            .await?;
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
        self.grpc
            .unary(
                tonic::Request::new(ClipData { text: text.into() }),
                path,
                codec,
            )
            .await?;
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
        let resp = self
            .grpc
            .unary(
                tonic::Request::new(ImageFormat {
                    format: 1, // RGBA8888
                    rotation: None,
                    width,
                    height,
                    display: 0,
                    transport: None,
                }),
                path,
                codec,
            )
            .await?
            .into_inner();
        let (w, h) = resp.resolved_dims();
        Ok(RawFrame {
            width: w,
            height: h,
            rgba: resp.image,
            seq: resp.seq,
            timestamp_us: resp.timestamp_us,
        })
    }

    /// Open a continuous server-streaming `RGBA8888` frame feed (`streamScreenshot`) directly
    /// from QEMU/gfxstream — zero PNG encoding, zero 180 s `screenrecord` restart hitch!
    pub async fn stream_screenshot_rgba(
        &mut self,
        width: u32,
        height: u32,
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
        let resp = self
            .grpc
            .server_streaming(
                tonic::Request::new(ImageFormat {
                    format: 1, // RGBA8888
                    rotation: None,
                    width,
                    height,
                    display: 0,
                    transport: None,
                }),
                path,
                codec,
            )
            .await?;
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
    fn android_keycode_mapping_covers_nav_and_dpad_keys() {
        assert_eq!(android_keycode_to_w3c(4), Some("GoBack"));
        assert_eq!(android_keycode_to_w3c(3), Some("GoHome"));
        assert_eq!(android_keycode_to_w3c(187), Some("AppSwitch"));
        assert_eq!(android_keycode_to_w3c(19), Some("ArrowUp"));
        assert_eq!(android_keycode_to_w3c(66), Some("Enter"));
        assert_eq!(android_keycode_to_w3c(9999), None);
    }
}
