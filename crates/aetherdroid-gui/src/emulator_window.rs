//! Independent Native OS Emulator Window (`show_viewport_immediate`) — v1.0 Direction C.
//! Features:
//! - Single clean 34px frameless Windows 11 rounded OS window per running Android instance
//! - Dominant Android display canvas (>=94% area) with exact aspect-ratio preservation
//! - Zero duplicated Android navigation bars by default (opt-in sidebar nav toggle in More Tools)
//! - Event-driven SHM v2 / gRPC / H.264 stream rendering (zero idle 60Hz CPU busy-loop)
//! - Collapsible, repositionable, customizable & auto-hiding side toolbar + 2-column More Tools flyout
//! - Progressive-disclosure Visual Keymapping Editor (Tap, WASD D-Pad, Aim/Mouse-Look, Opacity).

use crate::client::{ApiClient, InstanceView};
use crate::components::{fluent_dropdown, fluent_slider_f32, toggle_switch};
use crate::icons::{paint_icon, Icon};
use crate::theme::{semibold_font, Palette};
use crate::widgets::{
    accent_btn, handle_frameless_resize, icon_ghost_btn, secondary_btn, win_control_btn,
};
use crate::win32_dwm::apply_windows11_chrome;
use aetherdroid_contracts::TouchPhase;
use aetherdroid_gaming::{MacroRecorder, VisualMacro};
use egui::{
    Color32, ColorImage, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, StrokeKind,
    TextureHandle, Vec2,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Standard XInput / USB gamepad buttons and sensible default normalized touch coordinates.
pub const STANDARD_GAMEPAD_BUTTONS: &[(&str, f32, f32)] = &[
    ("A", 0.86, 0.78),
    ("B", 0.92, 0.68),
    ("X", 0.79, 0.68),
    ("Y", 0.86, 0.58),
    ("LB", 0.16, 0.24),
    ("RB", 0.84, 0.24),
    ("LT", 0.12, 0.36),
    ("RT", 0.88, 0.36),
    ("Start", 0.58, 0.14),
    ("Back", 0.42, 0.14),
    ("LS", 0.18, 0.74),
    ("RS", 0.68, 0.52),
];

/// Parsed representation of a daemon `KeymapProfile` JSON payload.
#[derive(Debug, Clone)]
pub struct ParsedKeymapProfile {
    pub name: String,
    pub package_name: String,
    pub mouse_sensitivity: f32,
    pub stick_deadzone: f32,
    pub vibration_enabled: bool,
    pub pins: Vec<KeyPin>,
    pub gamepad_bindings: BTreeMap<String, (f32, f32)>,
}

/// Normalize a display key label into a canonical W3C `KeyboardEvent.code` so daemon profiles
/// survive load->edit->save round-trips cleanly (`"Q"` <-> `"KeyQ"`, `"1"` <-> `"Digit1"`).
fn normalize_keymap_code(label: &str) -> String {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return "Space".to_string();
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() == 1 {
        let ch = bytes[0] as char;
        if ch.is_ascii_alphabetic() {
            return format!("Key{}", ch.to_ascii_uppercase());
        }
        if ch.is_ascii_digit() {
            return format!("Digit{ch}");
        }
    }
    trimmed.to_string()
}

/// Sanitize a keymap profile name against URL/path traversal characters (P2-20).
fn sanitize_profile_name(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | '?' | '#' | '%'))
        .take(64)
        .collect();
    let cleaned = cleaned.replace("..", "");
    if cleaned.trim().is_empty() {
        "Custom Profile".to_string()
    } else {
        cleaned.trim().to_string()
    }
}

/// Serialize overlay pins + gamepad settings into a strictly valid daemon `KeymapProfile` payload
/// accepted by `POST /api/v1/keymaps` (`aetherdroid_input::KeymapProfile`).
pub fn build_keymap_profile_payload(
    name: &str,
    package_name: &str,
    mouse_sensitivity: f32,
    stick_deadzone: f32,
    vibration_enabled: bool,
    pins: &[KeyPin],
    gamepad_bindings: &BTreeMap<String, (f32, f32)>,
) -> Value {
    let sens = mouse_sensitivity.clamp(0.1, 5.0);
    let dz = stick_deadzone.clamp(0.02, 0.50);
    let bindings: Vec<Value> = pins
        .iter()
        .map(|kp| match kp.kind {
            PinKind::Dpad => json!({
                "type": "dpad",
                "up": "KeyW",
                "down": "KeyS",
                "left": "KeyA",
                "right": "KeyD",
                "center": { "x": kp.x.clamp(0.0, 1.0), "y": kp.y.clamp(0.0, 1.0) },
                "radius": 0.12
            }),
            PinKind::Aim => json!({
                "type": "mouse_look",
                "toggle_key": if kp.label.trim().is_empty() || kp.label == "Aim" { "F1".to_string() } else { normalize_keymap_code(&kp.label) },
                "anchor": { "x": kp.x.clamp(0.0, 1.0), "y": kp.y.clamp(0.0, 1.0) },
                "sensitivity_x": sens,
                "sensitivity_y": sens
            }),
            PinKind::SkillSwipe => json!({
                "type": "swipe",
                "key": normalize_keymap_code(&kp.label),
                "from": { "x": kp.x.clamp(0.0, 1.0), "y": kp.y.clamp(0.0, 1.0) },
                "to": {
                    "x": (kp.x + 0.10).clamp(0.02, 0.98),
                    "y": (kp.y - 0.12).clamp(0.02, 0.98)
                },
                "duration_ms": 140
            }),
            PinKind::Tap => json!({
                "type": "tap",
                "key": normalize_keymap_code(&kp.label),
                "pos": { "x": kp.x.clamp(0.0, 1.0), "y": kp.y.clamp(0.0, 1.0) }
            }),
        })
        .collect();

    let mut gamepad_map = serde_json::Map::new();
    for (btn, &(gx, gy)) in gamepad_bindings {
        if !btn.trim().is_empty() {
            gamepad_map.insert(
                btn.trim().to_string(),
                json!({ "x": gx.clamp(0.0, 1.0), "y": gy.clamp(0.0, 1.0) }),
            );
        }
    }

    let pkg_val = if package_name.trim().is_empty() {
        Value::Null
    } else {
        json!(package_name.trim())
    };
    let profile_name = sanitize_profile_name(name);

    json!({
        "name": profile_name,
        "package_name": pkg_val,
        "mouse_sensitivity": sens,
        "stick_deadzone": dz,
        "vibration_enabled": vibration_enabled,
        "bindings": bindings,
        "gamepad_map": Value::Object(gamepad_map)
    })
}

/// Parse a daemon `/api/v1/keymaps` JSON object into editable pins and gamepad bindings.
pub fn parse_keymap_profile_json(val: &Value) -> ParsedKeymapProfile {
    let name = val
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("Custom Profile")
        .to_string();
    let package_name = val
        .get("package_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mouse_sensitivity = val
        .get("mouse_sensitivity")
        .and_then(|v| v.as_f64())
        .map(|v| (v as f32).clamp(0.1, 5.0))
        .unwrap_or(1.0);
    let stick_deadzone = val
        .get("stick_deadzone")
        .and_then(|v| v.as_f64())
        .map(|v| (v as f32).clamp(0.02, 0.50))
        .unwrap_or(0.15);
    let vibration_enabled = val
        .get("vibration_enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let mut pins = Vec::new();
    if let Some(arr) = val.get("bindings").and_then(|v| v.as_array()) {
        for b in arr {
            let kind_str = b.get("type").and_then(|v| v.as_str()).unwrap_or("");
            match kind_str {
                "tap" => {
                    let key = b.get("key").and_then(|v| v.as_str()).unwrap_or("Space");
                    let x = b.pointer("/pos/x").and_then(|v| v.as_f64()).unwrap_or(0.5) as f32;
                    let y = b.pointer("/pos/y").and_then(|v| v.as_f64()).unwrap_or(0.5) as f32;
                    pins.push(KeyPin {
                        label: key.strip_prefix("Key").unwrap_or(key).to_string(),
                        kind: PinKind::Tap,
                        x: x.clamp(0.02, 0.98),
                        y: y.clamp(0.02, 0.98),
                    });
                }
                "dpad" => {
                    let x = b
                        .pointer("/center/x")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.16) as f32;
                    let y = b
                        .pointer("/center/y")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.72) as f32;
                    pins.push(KeyPin {
                        label: "WASD".into(),
                        kind: PinKind::Dpad,
                        x: x.clamp(0.02, 0.98),
                        y: y.clamp(0.02, 0.98),
                    });
                }
                "mouse_look" | "aim" => {
                    let toggle = b.get("toggle_key").and_then(|v| v.as_str()).unwrap_or("F1");
                    let x = b
                        .pointer("/anchor/x")
                        .or_else(|| b.pointer("/center/x"))
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.65) as f32;
                    let y = b
                        .pointer("/anchor/y")
                        .or_else(|| b.pointer("/center/y"))
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.45) as f32;
                    pins.push(KeyPin {
                        label: toggle.to_string(),
                        kind: PinKind::Aim,
                        x: x.clamp(0.02, 0.98),
                        y: y.clamp(0.02, 0.98),
                    });
                }
                "swipe" | "skill_swipe" => {
                    let key = b.get("key").and_then(|v| v.as_str()).unwrap_or("Q");
                    let x = b
                        .pointer("/from/x")
                        .or_else(|| b.pointer("/pos/x"))
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.75) as f32;
                    let y = b
                        .pointer("/from/y")
                        .or_else(|| b.pointer("/pos/y"))
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.75) as f32;
                    pins.push(KeyPin {
                        label: key.strip_prefix("Key").unwrap_or(key).to_string(),
                        kind: PinKind::SkillSwipe,
                        x: x.clamp(0.02, 0.98),
                        y: y.clamp(0.02, 0.98),
                    });
                }
                _ => {}
            }
        }
    }

    let mut gamepad_bindings = BTreeMap::new();
    if let Some(map) = val.get("gamepad_map").and_then(|v| v.as_object()) {
        for (btn, pt) in map {
            let x = pt.get("x").and_then(|v| v.as_f64()).unwrap_or(0.5) as f32;
            let y = pt.get("y").and_then(|v| v.as_f64()).unwrap_or(0.5) as f32;
            gamepad_bindings.insert(btn.clone(), (x.clamp(0.02, 0.98), y.clamp(0.02, 0.98)));
        }
    }

    ParsedKeymapProfile {
        name,
        package_name,
        mouse_sensitivity,
        stick_deadzone,
        vibration_enabled,
        pins,
        gamepad_bindings,
    }
}

/// Map an `egui::Key` to its standard Android `KEYCODE_*` for macro recording and sync key dispatch.
pub fn egui_key_to_android_keycode(key: egui::Key) -> Option<u32> {
    Some(match key {
        egui::Key::A => 29,
        egui::Key::B => 30,
        egui::Key::C => 31,
        egui::Key::D => 32,
        egui::Key::E => 33,
        egui::Key::F => 34,
        egui::Key::G => 35,
        egui::Key::H => 36,
        egui::Key::I => 37,
        egui::Key::J => 38,
        egui::Key::K => 39,
        egui::Key::L => 40,
        egui::Key::M => 41,
        egui::Key::N => 42,
        egui::Key::O => 43,
        egui::Key::P => 44,
        egui::Key::Q => 45,
        egui::Key::R => 46,
        egui::Key::S => 47,
        egui::Key::T => 48,
        egui::Key::U => 49,
        egui::Key::V => 50,
        egui::Key::W => 51,
        egui::Key::X => 52,
        egui::Key::Y => 53,
        egui::Key::Z => 54,
        egui::Key::Num0 => 7,
        egui::Key::Num1 => 8,
        egui::Key::Num2 => 9,
        egui::Key::Num3 => 10,
        egui::Key::Num4 => 11,
        egui::Key::Num5 => 12,
        egui::Key::Num6 => 13,
        egui::Key::Num7 => 14,
        egui::Key::Num8 => 15,
        egui::Key::Num9 => 16,
        egui::Key::Space => 62,
        egui::Key::Enter => 66,
        egui::Key::Backspace => 67,
        egui::Key::Tab => 61,
        egui::Key::ArrowUp => 19,
        egui::Key::ArrowDown => 20,
        egui::Key::ArrowLeft => 21,
        egui::Key::ArrowRight => 22,
        _ => return None,
    })
}

/// Map an `egui::Key` to its W3C key string for daemon `/api/v1/instances/{id}/key`.
pub fn egui_key_to_w3c(key: egui::Key) -> Option<&'static str> {
    Some(match key {
        egui::Key::A => "a",
        egui::Key::B => "b",
        egui::Key::C => "c",
        egui::Key::D => "d",
        egui::Key::E => "e",
        egui::Key::F => "f",
        egui::Key::G => "g",
        egui::Key::H => "h",
        egui::Key::I => "i",
        egui::Key::J => "j",
        egui::Key::K => "k",
        egui::Key::L => "l",
        egui::Key::M => "m",
        egui::Key::N => "n",
        egui::Key::O => "o",
        egui::Key::P => "p",
        egui::Key::Q => "q",
        egui::Key::R => "r",
        egui::Key::S => "s",
        egui::Key::T => "t",
        egui::Key::U => "u",
        egui::Key::V => "v",
        egui::Key::W => "w",
        egui::Key::X => "x",
        egui::Key::Y => "y",
        egui::Key::Z => "z",
        egui::Key::Num0 => "0",
        egui::Key::Num1 => "1",
        egui::Key::Num2 => "2",
        egui::Key::Num3 => "3",
        egui::Key::Num4 => "4",
        egui::Key::Num5 => "5",
        egui::Key::Num6 => "6",
        egui::Key::Num7 => "7",
        egui::Key::Num8 => "8",
        egui::Key::Num9 => "9",
        egui::Key::Space => " ",
        egui::Key::Enter => "Enter",
        egui::Key::Backspace => "Backspace",
        egui::Key::Tab => "Tab",
        egui::Key::ArrowUp => "ArrowUp",
        egui::Key::ArrowDown => "ArrowDown",
        egui::Key::ArrowLeft => "ArrowLeft",
        egui::Key::ArrowRight => "ArrowRight",
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinKind {
    Tap,
    Dpad,
    Aim,
    SkillSwipe,
}

#[derive(Debug, Clone)]
pub struct KeyPin {
    pub label: String,
    pub kind: PinKind,
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarSide {
    Right,
    Left,
    AutoHideRight,
    Hidden,
}

impl ToolbarSide {
    pub fn next(self) -> Self {
        match self {
            ToolbarSide::Right => ToolbarSide::Left,
            ToolbarSide::Left => ToolbarSide::AutoHideRight,
            ToolbarSide::AutoHideRight => ToolbarSide::Hidden,
            ToolbarSide::Hidden => ToolbarSide::Right,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ToolbarSide::Right => "Toolbar: Right",
            ToolbarSide::Left => "Toolbar: Left",
            ToolbarSide::AutoHideRight => "Toolbar: Auto-hide",
            ToolbarSide::Hidden => "Toolbar: Hidden",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ToolbarTool {
    Keymap,
    Gamepad,
    Macros,
    Sync,
    Screenshot,
    Record,
    Volume,
    Rotate,
    Fullscreen,
    Apk,
    Folder,
    Remote,
    Settings,
}

impl ToolbarTool {
    pub fn default_order() -> Vec<Self> {
        vec![
            Self::Keymap,
            Self::Gamepad,
            Self::Macros,
            Self::Sync,
            Self::Screenshot,
            Self::Record,
            Self::Volume,
            Self::Rotate,
            Self::Fullscreen,
            Self::Apk,
            Self::Folder,
            Self::Remote,
            Self::Settings,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Keymap => "Keymapping",
            Self::Gamepad => "Gamepad overlay",
            Self::Macros => "Macros",
            Self::Sync => "Multi-instance sync",
            Self::Screenshot => "Screenshot",
            Self::Record => "Record macro",
            Self::Volume => "Volume / Mute",
            Self::Rotate => "Rotate display",
            Self::Fullscreen => "Fullscreen",
            Self::Apk => "Install APK",
            Self::Folder => "Shared folder",
            Self::Remote => "AetherLink remote",
            Self::Settings => "Device settings",
        }
    }

    pub fn icon(self, muted: bool) -> Icon {
        match self {
            Self::Keymap => Icon::Keyboard,
            Self::Gamepad => Icon::Gamepad,
            Self::Macros => Icon::Macro,
            Self::Sync => Icon::Sync,
            Self::Screenshot => Icon::Camera,
            Self::Record => Icon::Video,
            Self::Volume => {
                if muted {
                    Icon::VolumeOff
                } else {
                    Icon::Volume
                }
            }
            Self::Rotate => Icon::Rotate,
            Self::Fullscreen => Icon::Fullscreen,
            Self::Apk => Icon::Apk,
            Self::Folder => Icon::Folder,
            Self::Remote => Icon::Remote,
            Self::Settings => Icon::Settings,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScaleMode {
    Fit,
    Native,
    Integer,
    Fill,
}

impl ScaleMode {
    pub fn label(self) -> &'static str {
        match self {
            ScaleMode::Fit => "Fit",
            ScaleMode::Native => "1:1",
            ScaleMode::Integer => "Int",
            ScaleMode::Fill => "Fill",
        }
    }

    pub fn next(self) -> Self {
        match self {
            ScaleMode::Fit => ScaleMode::Native,
            ScaleMode::Native => ScaleMode::Integer,
            ScaleMode::Integer => ScaleMode::Fill,
            ScaleMode::Fill => ScaleMode::Fit,
        }
    }
}

/// Exact aspect-preserving display rect computation for Fit / Native / Integer / Fill modes.
pub fn compute_display_rect(avail: Rect, tex_size: Vec2, mode: ScaleMode) -> Rect {
    let tw = tex_size.x.max(1.0);
    let th = tex_size.y.max(1.0);
    let scale = match mode {
        ScaleMode::Fit => (avail.width() / tw).min(avail.height() / th),
        ScaleMode::Native => 1.0_f32.min(avail.width() / tw).min(avail.height() / th),
        ScaleMode::Integer => {
            let s = (avail.width() / tw).min(avail.height() / th);
            if s >= 1.0 {
                s.floor().max(1.0)
            } else {
                s
            }
        }
        ScaleMode::Fill => (avail.width() / tw).max(avail.height() / th),
    };
    Rect::from_center_size(avail.center(), Vec2::new(tw * scale, th * scale))
}

pub struct LiveStreamBuffer {
    pub latest_frame: Option<ColorImage>,
    pub fps: f32,
    pub stream_mode: String, // "H.264" | "JPEG"
    pub dirty: bool,
}

pub struct EmulatorWindowState {
    pub instance_id: String,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub toolbar_side: ToolbarSide,
    pub toolbar_order: Vec<ToolbarTool>,
    pub hidden_tools: BTreeSet<ToolbarTool>,
    pub show_customize_toolbar: bool,
    pub show_sidebar_nav: bool, // Off by default to avoid duplicating Android gesture nav
    pub show_fps_badge: bool,
    pub scale_mode: ScaleMode,
    pub always_on_top: bool,
    pub show_more_tools: bool,
    pub keymap_mode: bool,
    pub keymap_advanced: bool,
    pub fullscreen: bool,
    pub sync_all: bool,
    pub sync_follower: bool,
    pub sync_follower_count: usize,
    pub muted: bool,
    pub overlay_opacity: f32,
    pub mouse_sensitivity: f32,
    pub gamepad_deadzone: f32,
    pub gamepad_vibration: bool,
    pub pins: Vec<KeyPin>,
    pub selected_pin: Option<usize>,
    pub rebinding_pin: Option<usize>,
    pub gamepad_bindings: BTreeMap<String, (f32, f32)>,
    pub selected_gamepad_btn: Option<String>,
    pub keymap_profile_name: String,
    pub keymap_package: String,
    pub available_profiles: Vec<Value>,
    pub active_profile_name: Option<String>,
    pub macro_recorder: MacroRecorder,
    pub macro_record_name: String,
    pub macro_record_started: Option<Instant>,
    pub macro_drag_origin: Option<(f32, f32, Instant)>,
    pub macro_bar_open: bool,
    pub fg_fps: u32,
    pub bg_fps: u32,
    pub target_fps: Arc<std::sync::atomic::AtomicU32>,
    pub drag_start: Option<(i32, i32, Instant)>,
    pub tex: Option<TextureHandle>,
    pub stream_buf: Arc<Mutex<LiveStreamBuffer>>,
    pub stop_flag: Arc<AtomicBool>,
    pub was_focused: bool,
    pub dwm_applied: bool,
}

impl Drop for EmulatorWindowState {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
    }
}

pub enum EmulatorAction {
    None,
    CloseWindow,
    OpenSettings(String),
    OpenApksTab,
    OpenRemoteTab,
    OpenMacrosTab,
    SaveScreenshot(String, String),
    OpenSharedFolder(String),
    ApiPost(String, Option<Value>, String),
    MacroRecorded(VisualMacro),
    MacroRecordStarted(String),
    MacroRecordDiscarded,
    SelectKeymapProfile(String),
    DeleteKeymapProfile(String),
    ToggleSyncMaster(String),
    SyncTouch { x: i32, y: i32, phase: TouchPhase },
    SyncTap { x: i32, y: i32 },
    SyncKey { keycode: u32 },
}

impl EmulatorWindowState {
    pub fn open(inst: &InstanceView, client: ApiClient, ctx: egui::Context) -> Self {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stream_buf = Arc::new(Mutex::new(LiveStreamBuffer {
            latest_frame: None,
            fps: 0.0,
            stream_mode: "Connecting".into(),
            dirty: false,
        }));

        let id = inst.config.id.to_string();
        let vp_id = egui::ViewportId::from_hash_of(("aether_emu_win", &id));
        let w = inst.config.display.width.clamp(360, 1280);
        let h = inst.config.display.height.clamp(360, 1280);
        let buf_bg = stream_buf.clone();
        let stop_bg = stop_flag.clone();
        let id_bg = id.clone();

        let fg_fps = inst.config.display.fps_limit.max(1);
        let bg_fps = inst.config.display.background_fps_limit.max(1);
        let target_fps = Arc::new(std::sync::atomic::AtomicU32::new(fg_fps));
        let target_fps_bg = target_fps.clone();
        std::thread::spawn(move || {
            run_stream_worker(
                client,
                id_bg,
                w,
                h,
                buf_bg,
                stop_bg,
                target_fps_bg,
                ctx,
                vp_id,
            );
        });

        let mut win = Self::with_defaults(
            id,
            inst.config.name.clone(),
            inst.config.display.width,
            inst.config.display.height,
            stream_buf,
            stop_flag,
        );
        win.fg_fps = fg_fps;
        win.bg_fps = bg_fps;
        win.target_fps = target_fps;
        win
    }

    /// Offline visual QA preview window using an explicit fixture frame (NEVER used in normal launch).
    pub fn open_qa_preview(inst: &InstanceView, preview_frame: ColorImage) -> Self {
        let stop_flag = Arc::new(AtomicBool::new(true));
        let stream_buf = Arc::new(Mutex::new(LiveStreamBuffer {
            latest_frame: Some(preview_frame),
            fps: 60.0,
            stream_mode: "SHM · 0.4ms".into(),
            dirty: true,
        }));
        Self::with_defaults(
            inst.config.id.to_string(),
            inst.config.name.clone(),
            inst.config.display.width,
            inst.config.display.height,
            stream_buf,
            stop_flag,
        )
    }

    fn with_defaults(
        id: String,
        title: String,
        width: u32,
        height: u32,
        stream_buf: Arc<Mutex<LiveStreamBuffer>>,
        stop_flag: Arc<AtomicBool>,
    ) -> Self {
        let mut default_gamepad = BTreeMap::new();
        default_gamepad.insert("A".into(), (0.86, 0.78));
        default_gamepad.insert("B".into(), (0.92, 0.68));
        default_gamepad.insert("RT".into(), (0.88, 0.36));
        Self {
            instance_id: id,
            keymap_profile_name: format!("{title} Profile"),
            macro_record_name: format!("{title} Macro"),
            title,
            width,
            height,
            toolbar_side: ToolbarSide::Right,
            toolbar_order: ToolbarTool::default_order(),
            hidden_tools: BTreeSet::new(),
            show_customize_toolbar: false,
            show_sidebar_nav: false,
            show_fps_badge: true,
            scale_mode: ScaleMode::Fit,
            always_on_top: false,
            show_more_tools: false,
            keymap_mode: false,
            keymap_advanced: false,
            fullscreen: false,
            sync_all: false,
            sync_follower: false,
            sync_follower_count: 0,
            muted: false,
            overlay_opacity: 0.72,
            mouse_sensitivity: 1.0,
            gamepad_deadzone: 0.15,
            gamepad_vibration: true,
            pins: vec![
                KeyPin {
                    label: "WASD".into(),
                    kind: PinKind::Dpad,
                    x: 0.16,
                    y: 0.72,
                },
                KeyPin {
                    label: "Space".into(),
                    kind: PinKind::Tap,
                    x: 0.85,
                    y: 0.78,
                },
                KeyPin {
                    label: "E".into(),
                    kind: PinKind::Tap,
                    x: 0.79,
                    y: 0.58,
                },
            ],
            selected_pin: None,
            rebinding_pin: None,
            gamepad_bindings: default_gamepad,
            selected_gamepad_btn: None,
            keymap_package: String::new(),
            available_profiles: Vec::new(),
            active_profile_name: None,
            macro_recorder: MacroRecorder::new(),
            macro_record_started: None,
            macro_drag_origin: None,
            macro_bar_open: false,
            fg_fps: 60,
            bg_fps: 15,
            target_fps: Arc::new(std::sync::atomic::AtomicU32::new(60)),
            drag_start: None,
            tex: None,
            stream_buf,
            stop_flag,
            was_focused: true,
            dwm_applied: false,
        }
    }

    /// Apply a daemon `/api/v1/keymaps` profile directly onto this emulator window's overlay state.
    pub fn apply_keymap_profile(&mut self, val: &Value) {
        let parsed = parse_keymap_profile_json(val);
        self.keymap_profile_name = parsed.name.clone();
        self.active_profile_name = Some(parsed.name);
        self.keymap_package = parsed.package_name;
        self.mouse_sensitivity = parsed.mouse_sensitivity;
        self.gamepad_deadzone = parsed.stick_deadzone;
        self.gamepad_vibration = parsed.vibration_enabled;
        self.pins = parsed.pins;
        self.gamepad_bindings = parsed.gamepad_bindings;
        self.selected_pin = None;
        self.rebinding_pin = None;
        self.selected_gamepad_btn = None;
    }

    /// Begin live timestamped macro capture of taps, swipes, and keypresses on this window.
    pub fn start_macro_recording(&mut self, name: Option<&str>) {
        if let Some(n) = name {
            if !n.trim().is_empty() {
                self.macro_record_name = n.trim().to_string();
            }
        }
        self.macro_recorder.start();
        self.macro_record_started = Some(Instant::now());
        self.macro_drag_origin = None;
        self.macro_bar_open = true;
        self.keymap_mode = false;
        self.show_more_tools = false;
    }

    /// Stop live recording and return the captured `VisualMacro` if at least one step was captured.
    pub fn stop_macro_recording(&mut self) -> Option<VisualMacro> {
        if !self.macro_recorder.is_recording() {
            return None;
        }
        self.macro_record_started = None;
        self.macro_drag_origin = None;
        let name = if self.macro_record_name.trim().is_empty() {
            format!("{} Macro", self.title)
        } else {
            self.macro_record_name.trim().to_string()
        };
        let recorded = self.macro_recorder.finish(name);
        if recorded.actions.is_empty() {
            None
        } else {
            Some(recorded)
        }
    }

    pub fn discard_macro_recording(&mut self) {
        if self.macro_recorder.is_recording() {
            let _ = self.macro_recorder.finish("discarded");
        }
        self.macro_record_started = None;
        self.macro_drag_origin = None;
    }

    pub fn is_recording_macro(&self) -> bool {
        self.macro_recorder.is_recording()
    }

    pub fn recorded_macro_steps(&self) -> usize {
        self.macro_recorder.recorded_count()
    }

    /// Render this instance as a TRUE separate native Win32 OS window!
    pub fn show_viewport(&mut self, ctx: &egui::Context, p: &Palette) -> EmulatorAction {
        let vp_id = egui::ViewportId::from_hash_of(("aether_emu_win", &self.instance_id));
        let (win_w, win_h) = if self.width >= self.height {
            (1000.0, 574.0) // 960x540 exact 16:9 canvas + 40px toolbar + 34px titlebar
        } else {
            (472.0, 802.0)
        };
        let builder = egui::ViewportBuilder::default()
            .with_title(format!("AetherDroid — {}", self.title))
            .with_decorations(false)
            .with_inner_size([win_w, win_h])
            .with_min_inner_size([420.0, 300.0]);

        let mut action = EmulatorAction::None;
        ctx.show_viewport_immediate(vp_id, builder, |vctx, _class| {
            action = self.render_viewport_ui(vctx, p);
        });
        action
    }

    /// Core emulator player UI shared by secondary Win32 viewports and QA root-viewport capture.
    pub fn render_viewport_ui(&mut self, vctx: &egui::Context, p: &Palette) -> EmulatorAction {
        let mut action = EmulatorAction::None;
        handle_frameless_resize(vctx);
        if !self.dwm_applied {
            apply_windows11_chrome(!p.is_light, p.border);
            self.dwm_applied = true;
        }
        if vctx.input(|i| i.viewport().close_requested()) {
            return EmulatorAction::CloseWindow;
        }
        let is_focused = vctx.input(|i| i.viewport().focused.unwrap_or(true));
        self.target_fps.store(
            if is_focused { self.fg_fps } else { self.bg_fps },
            Ordering::Relaxed,
        );
        if self.was_focused && !is_focused {
            self.drag_start = None;
            action = EmulatorAction::ApiPost(
                format!("/api/v1/instances/{}/release-inputs", self.instance_id),
                None,
                String::new(),
            );
        }
        self.was_focused = is_focused;
        if vctx.input(|i| i.key_pressed(egui::Key::F11)) {
            self.fullscreen = !self.fullscreen;
            vctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
        }
        if vctx.input(|i| i.key_pressed(egui::Key::F9)) {
            action = EmulatorAction::SaveScreenshot(self.instance_id.clone(), self.title.clone());
        }
        if vctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::K)) {
            self.keymap_mode = !self.keymap_mode;
            self.show_more_tools = false;
        }
        if vctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::T)) {
            self.toolbar_side = self.toolbar_side.next();
        }
        if vctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::H)) {
            action = self.key_action(3, "Home");
        }
        if vctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.show_customize_toolbar {
                self.show_customize_toolbar = false;
            } else if self.show_more_tools {
                self.show_more_tools = false;
            } else if self.keymap_mode {
                self.keymap_mode = false;
            } else if self.macro_bar_open && !self.macro_recorder.is_recording() {
                self.macro_bar_open = false;
            }
        }
        if self.macro_recorder.is_recording() {
            vctx.request_repaint_after(Duration::from_millis(250));
        }

        // Pull latest decoded frame from SHM v2 / gRPC / H.264 / JPEG worker
        let (fps, mode) = {
            let mut g = self.stream_buf.lock();
            if g.dirty {
                if let Some(img) = g.latest_frame.take() {
                    match &mut self.tex {
                        Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                        None => {
                            self.tex = Some(vctx.load_texture(
                                format!("emu_live_{}", self.instance_id),
                                img,
                                egui::TextureOptions::LINEAR,
                            ));
                        }
                    }
                }
                g.dirty = false;
            }
            (g.fps, g.stream_mode.clone())
        };

        // 1. Single Clean 34px Frameless Title Bar (NO raw gRPC/SHM jargon in visible UI!)
        egui::TopBottomPanel::top("emu_top")
            .exact_height(34.0)
            .frame(
                egui::Frame::new()
                    .fill(p.rail)
                    .inner_margin(egui::Margin::symmetric(10, 2)),
            )
            .show(vctx, |ui| {
                let tr = ui.max_rect();
                ui.painter().line_segment(
                    [
                        Pos2::new(tr.left() - 10.0, tr.bottom() + 2.0),
                        Pos2::new(tr.right() + 10.0, tr.bottom() + 2.0),
                    ],
                    Stroke::new(1.0, p.divider),
                );
                ui.horizontal_centered(|ui| {
                    let (ir, _) = ui.allocate_exact_size(Vec2::splat(15.0), Sense::hover());
                    paint_icon(ui.painter(), ir, Icon::BrandA, p.accent);
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(&self.title)
                            .font(semibold_font(12.5))
                            .color(p.text),
                    );
                    if self.show_fps_badge && fps > 0.5 {
                        ui.add_space(6.0);
                        let fps_label = format!("{fps:.0} FPS");
                        let (fr, fresp) =
                            ui.allocate_exact_size(Vec2::new(48.0, 18.0), Sense::hover());
                        ui.painter()
                            .rect_filled(fr, CornerRadius::same(4), p.tag_bg);
                        ui.painter().text(
                            fr.center(),
                            egui::Align2::CENTER_CENTER,
                            fps_label,
                            egui::FontId::monospace(10.5),
                            p.online,
                        );
                        fresp.on_hover_text(format!("Display transport: {mode}"));
                    }
                    if self.macro_recorder.is_recording() {
                        ui.add_space(6.0);
                        let secs = self
                            .macro_record_started
                            .map(|t| t.elapsed().as_secs())
                            .unwrap_or(0);
                        let rec_txt =
                            format!("REC {secs}s · {}", self.macro_recorder.recorded_count());
                        let (rr, _) = ui.allocate_exact_size(Vec2::new(82.0, 18.0), Sense::hover());
                        ui.painter()
                            .rect_filled(rr, CornerRadius::same(4), p.danger_soft);
                        ui.painter().text(
                            rr.center(),
                            egui::Align2::CENTER_CENTER,
                            rec_txt,
                            semibold_font(10.0),
                            p.danger,
                        );
                    }

                    // Native frameless drag-to-move & double-click maximize spacer
                    let drag_w = (ui.available_width() - 255.0).max(24.0);
                    let (_dr, drag_resp) =
                        ui.allocate_exact_size(Vec2::new(drag_w, 28.0), Sense::click_and_drag());
                    if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                        vctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                    }
                    if drag_resp.double_clicked() {
                        let is_max = vctx.input(|i| i.viewport().maximized.unwrap_or(false));
                        vctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                    }

                    let is_max = vctx.input(|i| i.viewport().maximized.unwrap_or(false));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if win_control_btn(ui, p, Icon::Close, true, "Close window").clicked() {
                            action = EmulatorAction::CloseWindow;
                        }
                        if win_control_btn(
                            ui,
                            p,
                            if is_max {
                                Icon::Restore
                            } else {
                                Icon::Maximize
                            },
                            false,
                            if is_max { "Restore" } else { "Maximize" },
                        )
                        .clicked()
                        {
                            vctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                        }
                        if win_control_btn(ui, p, Icon::Minimize, false, "Minimize").clicked() {
                            vctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                        }
                        ui.add_space(4.0);
                        if self.sync_all || self.sync_follower {
                            let badge = if self.sync_all {
                                if self.sync_follower_count > 0 {
                                    format!("SYNC: MASTER ({})", self.sync_follower_count)
                                } else {
                                    "SYNC: MASTER".to_string()
                                }
                            } else {
                                "SYNC: FOLLOWER".to_string()
                            };
                            let (br, _) =
                                ui.allocate_exact_size(Vec2::new(112.0, 20.0), Sense::hover());
                            ui.painter().rect_filled(
                                br,
                                CornerRadius::same(5),
                                p.accent.gamma_multiply(0.22),
                            );
                            ui.painter().text(
                                br.center(),
                                egui::Align2::CENTER_CENTER,
                                badge,
                                semibold_font(10.0),
                                p.accent,
                            );
                        }
                        if icon_ghost_btn(ui, p, Icon::Pin, self.always_on_top, "Always on top")
                            .clicked()
                        {
                            self.always_on_top = !self.always_on_top;
                            vctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                                if self.always_on_top {
                                    egui::WindowLevel::AlwaysOnTop
                                } else {
                                    egui::WindowLevel::Normal
                                },
                            ));
                        }
                        let (sr, sresp) =
                            ui.allocate_exact_size(Vec2::new(34.0, 22.0), Sense::click());
                        ui.painter().rect_filled(
                            sr,
                            CornerRadius::same(5),
                            if sresp.hovered() {
                                p.surface_hover
                            } else {
                                p.surface
                            },
                        );
                        ui.painter().text(
                            sr.center(),
                            egui::Align2::CENTER_CENTER,
                            self.scale_mode.label(),
                            egui::FontId::proportional(11.0),
                            p.text_sec,
                        );
                        if sresp
                            .on_hover_text("Cycle display scaling (Fit / 1:1 / Integer / Fill)")
                            .clicked()
                        {
                            self.scale_mode = self.scale_mode.next();
                        }
                        if icon_ghost_btn(
                            ui,
                            p,
                            Icon::Sliders,
                            self.toolbar_side != ToolbarSide::Right,
                            self.toolbar_side.label(),
                        )
                        .clicked()
                        {
                            self.toolbar_side = self.toolbar_side.next();
                        }
                    });
                });
            });

        // 2. Collapsible, Repositionable, Customizable & Auto-Hiding 40px Side Toolbar
        let pointer_near_right = vctx.input(|i| {
            i.pointer
                .hover_pos()
                .is_some_and(|pos| pos.x >= vctx.screen_rect().right() - 48.0)
        });
        let show_toolbar_panel = match self.toolbar_side {
            ToolbarSide::Right | ToolbarSide::Left => true,
            ToolbarSide::AutoHideRight => {
                pointer_near_right || self.show_more_tools || self.show_customize_toolbar
            }
            ToolbarSide::Hidden => false,
        };

        if show_toolbar_panel {
            let side_panel = if self.toolbar_side == ToolbarSide::Left {
                egui::SidePanel::left("emu_tools")
            } else {
                egui::SidePanel::right("emu_tools")
            };
            side_panel
                    .exact_width(40.0)
                    .resizable(false)
                    .frame(
                        egui::Frame::new()
                            .fill(p.rail)
                            .inner_margin(egui::Margin::symmetric(5, 8)),
                    )
                    .show(vctx, |ui| {
                        let r = ui.max_rect();
                        let line_x = if self.toolbar_side == ToolbarSide::Left {
                            r.right() + 5.0
                        } else {
                            r.left() - 5.0
                        };
                        ui.painter().line_segment(
                            [Pos2::new(line_x, r.top() - 8.0), Pos2::new(line_x, r.bottom() + 8.0)],
                            Stroke::new(1.0, p.divider),
                        );

                        let bottom_reserved = if self.show_sidebar_nav { 132.0 } else { 36.0 };
                        let tools_h = (ui.available_height() - bottom_reserved).max(40.0);

                        ui.vertical_centered(|ui| {
                            ui.spacing_mut().item_spacing.y = 3.0;
                            egui::ScrollArea::vertical()
                                .id_salt(("emu_tb_scroll", &self.instance_id))
                                .max_height(tools_h)
                                .scroll_bar_visibility(
                                    egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                                )
                                .show(ui, |ui| {
                                    ui.vertical_centered(|ui| {
                                        ui.spacing_mut().item_spacing.y = 3.0;
                                        let tools: Vec<ToolbarTool> = self
                                            .toolbar_order
                                            .iter()
                                            .copied()
                                            .filter(|t| !self.hidden_tools.contains(t))
                                            .collect();
                                        for (idx, tool) in tools.iter().copied().enumerate() {
                                            if idx == 4 || idx == 9 {
                                                ui.add_space(3.0);
                                                let (dr, _) = ui.allocate_exact_size(
                                                    Vec2::new(22.0, 1.0),
                                                    Sense::hover(),
                                                );
                                                ui.painter().rect_filled(
                                                    dr,
                                                    CornerRadius::ZERO,
                                                    p.divider,
                                                );
                                                ui.add_space(3.0);
                                            }
                                            let active = match tool {
                                                ToolbarTool::Keymap => self.keymap_mode,
                                                ToolbarTool::Gamepad => {
                                                    self.overlay_opacity > 0.05 && self.keymap_mode
                                                }
                                                ToolbarTool::Macros => self.macro_bar_open,
                                                ToolbarTool::Record => {
                                                    self.macro_recorder.is_recording()
                                                }
                                                ToolbarTool::Sync => self.sync_all,
                                                ToolbarTool::Volume => self.muted,
                                                ToolbarTool::Fullscreen => self.fullscreen,
                                                _ => false,
                                            };
                                            let tip = if tool == ToolbarTool::Record
                                                && self.macro_recorder.is_recording()
                                            {
                                                "Stop & save macro recording"
                                            } else {
                                                tool.label()
                                            };
                                            if icon_ghost_btn(
                                                ui,
                                                p,
                                                tool.icon(self.muted),
                                                active,
                                                tip,
                                            )
                                            .clicked()
                                            {
                                                match tool {
                                                    ToolbarTool::Keymap => {
                                                        self.keymap_mode = !self.keymap_mode
                                                    }
                                                    ToolbarTool::Gamepad => {
                                                        if !self.keymap_mode {
                                                            self.keymap_mode = true;
                                                            self.keymap_advanced = true;
                                                        } else {
                                                            self.overlay_opacity =
                                                                if self.overlay_opacity > 0.05 {
                                                                    0.0
                                                                } else {
                                                                    0.72
                                                                };
                                                        }
                                                    }
                                                    ToolbarTool::Macros => {
                                                        self.macro_bar_open = !self.macro_bar_open;
                                                    }
                                                    ToolbarTool::Sync => {
                                                        action = EmulatorAction::ToggleSyncMaster(
                                                            self.instance_id.clone(),
                                                        );
                                                    }
                                                    ToolbarTool::Screenshot => {
                                                        action = EmulatorAction::SaveScreenshot(
                                                            self.instance_id.clone(),
                                                            self.title.clone(),
                                                        );
                                                    }
                                                    ToolbarTool::Record => {
                                                        if self.macro_recorder.is_recording() {
                                                            if let Some(mac) =
                                                                self.stop_macro_recording()
                                                            {
                                                                action =
                                                                    EmulatorAction::MacroRecorded(
                                                                        mac,
                                                                    );
                                                            } else {
                                                                action = EmulatorAction::MacroRecordDiscarded;
                                                            }
                                                        } else {
                                                            self.start_macro_recording(None);
                                                            action =
                                                                EmulatorAction::MacroRecordStarted(
                                                                    self.title.clone(),
                                                                );
                                                        }
                                                    }
                                                    ToolbarTool::Volume => {
                                                        self.muted = !self.muted;
                                                        action = EmulatorAction::ApiPost(
                                                            format!(
                                                                "/api/v1/instances/{}/config",
                                                                self.instance_id
                                                            ),
                                                            Some(json!({
                                                                "audio_enabled": !self.muted
                                                            })),
                                                            if self.muted {
                                                                "Audio muted".into()
                                                            } else {
                                                                "Audio enabled".into()
                                                            },
                                                        );
                                                    }
                                                    ToolbarTool::Rotate => {
                                                        // Do not mutate local touch-mapping dimensions until guest restarts.
                                                        action = EmulatorAction::ApiPost(
                                                            format!(
                                                                "/api/v1/instances/{}/config",
                                                                self.instance_id
                                                            ),
                                                            Some(json!({
                                                                "width": self.height,
                                                                "height": self.width
                                                            })),
                                                            "Orientation saved — restart device to apply"
                                                                .into(),
                                                        );
                                                    }
                                                    ToolbarTool::Fullscreen => {
                                                        self.fullscreen = !self.fullscreen;
                                                        vctx.send_viewport_cmd(
                                                            egui::ViewportCommand::Fullscreen(
                                                                self.fullscreen,
                                                            ),
                                                        );
                                                    }
                                                    ToolbarTool::Apk => {
                                                        action = EmulatorAction::OpenApksTab
                                                    }
                                                    ToolbarTool::Folder => {
                                                        action = EmulatorAction::OpenSharedFolder(
                                                            self.instance_id.clone(),
                                                        );
                                                    }
                                                    ToolbarTool::Remote => {
                                                        action = EmulatorAction::OpenRemoteTab
                                                    }
                                                    ToolbarTool::Settings => {
                                                        action = EmulatorAction::OpenSettings(
                                                            self.instance_id.clone(),
                                                        );
                                                    }
                                                }
                                            }
                                        }
                                    });
                                });

                            ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                                if icon_ghost_btn(
                                    ui,
                                    p,
                                    Icon::More,
                                    self.show_more_tools,
                                    "More tools & customize",
                                )
                                .clicked()
                                {
                                    self.show_more_tools = !self.show_more_tools;
                                    self.show_customize_toolbar = false;
                                }
                                if self.show_sidebar_nav {
                                    ui.add_space(4.0);
                                    if icon_ghost_btn(ui, p, Icon::Recents, false, "Android Recents")
                                        .clicked()
                                    {
                                        action = self.key_action(187, "Recents");
                                    }
                                    if icon_ghost_btn(
                                        ui,
                                        p,
                                        Icon::Home,
                                        false,
                                        "Android Home (Ctrl+H)",
                                    )
                                    .clicked()
                                    {
                                        action = self.key_action(3, "Home");
                                    }
                                    if icon_ghost_btn(ui, p, Icon::Back, false, "Android Back")
                                        .clicked()
                                    {
                                        action = self.key_action(4, "Back");
                                    }
                                }
                            });
                        });
                    });
        }

        // 3. Dominant Hardware-Rendered Android Display Canvas (~95% of window!)
        egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(Color32::BLACK).inner_margin(0))
                .show(vctx, |ui| {
                    let avail = ui.available_size();
                    let (rect, resp) = ui.allocate_exact_size(avail, Sense::click_and_drag());
                    let painter = ui.painter_at(rect);

                    if let Some(tex) = &self.tex {
                        let sz = tex.size_vec2();
                        let draw_rect = compute_display_rect(rect, sz, self.scale_mode);
                        painter.image(
                            tex.id(),
                            draw_rect,
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            Color32::WHITE,
                        );

                        // Real-time low-latency touch Down/Move/Up + Keyboard/WASD injection over gRPC (<5ms!)
                        if !self.keymap_mode && !self.show_more_tools {
                            let gw = self.width.max(1) as f32;
                            let gh = self.height.max(1) as f32;
                            let to_guest = |pos: Pos2| -> Option<(i32, i32)> {
                                if !draw_rect.contains(pos) {
                                    return None;
                                }
                                let nx = (pos.x - draw_rect.left()) / draw_rect.width();
                                let ny = (pos.y - draw_rect.top()) / draw_rect.height();
                                Some((
                                    (nx * gw).clamp(0.0, gw - 1.0) as i32,
                                    (ny * gh).clamp(0.0, gh - 1.0) as i32,
                                ))
                            };

                            if resp.drag_started() {
                                if let Some((x, y)) = resp.interact_pointer_pos().and_then(to_guest)
                                {
                                    self.drag_start = Some((x, y, Instant::now()));
                                    if self.macro_recorder.is_recording() {
                                        self.macro_drag_origin = Some((
                                            x as f32 / gw,
                                            y as f32 / gh,
                                            Instant::now(),
                                        ));
                                    }
                                    action = if self.sync_all {
                                        EmulatorAction::SyncTouch {
                                            x,
                                            y,
                                            phase: TouchPhase::Down,
                                        }
                                    } else {
                                        EmulatorAction::ApiPost(
                                            format!("/api/v1/instances/{}/touch", self.instance_id),
                                            Some(json!({ "pointer_id": 0, "x": x, "y": y, "action": "down" })),
                                            "TouchDown".into(),
                                        )
                                    };
                                }
                            } else if resp.dragged() {
                                if let Some((x, y)) = resp.interact_pointer_pos().and_then(to_guest)
                                {
                                    if self
                                        .drag_start
                                        .as_ref()
                                        .is_some_and(|(_, _, t)| t.elapsed().as_millis() >= 16)
                                    {
                                        self.drag_start = Some((x, y, Instant::now()));
                                        action = if self.sync_all {
                                            EmulatorAction::SyncTouch {
                                                x,
                                                y,
                                                phase: TouchPhase::Move,
                                            }
                                        } else {
                                            EmulatorAction::ApiPost(
                                                format!(
                                                    "/api/v1/instances/{}/touch",
                                                    self.instance_id
                                                ),
                                                Some(json!({ "pointer_id": 0, "x": x, "y": y, "action": "move" })),
                                                "TouchMove".into(),
                                            )
                                        };
                                    }
                                }
                            } else if resp.drag_stopped() {
                                if let Some((lx, ly, _)) = self.drag_start.take() {
                                    let (x, y) = resp
                                        .interact_pointer_pos()
                                        .and_then(to_guest)
                                        .unwrap_or((lx, ly));
                                    if let Some((ox, oy, t0)) = self.macro_drag_origin.take() {
                                        if self.macro_recorder.is_recording() {
                                            let nx = x as f32 / gw;
                                            let ny = y as f32 / gh;
                                            let dur = t0.elapsed().as_millis() as u32;
                                            if (nx - ox).hypot(ny - oy) < 0.015 && dur < 250 {
                                                self.macro_recorder.record_tap(nx, ny);
                                            } else {
                                                self.macro_recorder
                                                    .record_swipe(ox, oy, nx, ny, dur.max(60));
                                            }
                                        }
                                    }
                                    action = if self.sync_all {
                                        EmulatorAction::SyncTouch {
                                            x,
                                            y,
                                            phase: TouchPhase::Up,
                                        }
                                    } else {
                                        EmulatorAction::ApiPost(
                                            format!("/api/v1/instances/{}/touch", self.instance_id),
                                            Some(json!({ "pointer_id": 0, "x": x, "y": y, "action": "up" })),
                                            "TouchUp".into(),
                                        )
                                    };
                                }
                            } else if resp.clicked() {
                                if let Some((x, y)) = resp.interact_pointer_pos().and_then(to_guest)
                                {
                                    if self.macro_recorder.is_recording() {
                                        self.macro_recorder.record_tap(x as f32 / gw, y as f32 / gh);
                                    }
                                    action = if self.sync_all {
                                        EmulatorAction::SyncTap { x, y }
                                    } else {
                                        EmulatorAction::ApiPost(
                                            format!("/api/v1/instances/{}/touch", self.instance_id),
                                            Some(json!({ "pointer_id": 0, "x": x, "y": y, "action": "tap" })),
                                            "Tap".into(),
                                        )
                                    };
                                }
                            }

                            // Direct physical keyboard -> gRPC key / macro capture / sync dispatch!
                            // Skip while typing inside the floating macro name text box.
                            let typing_in_ui = vctx.wants_keyboard_input();
                            if !typing_in_ui {
                                let pressed_keys: Vec<egui::Key> = vctx.input(|i| {
                                    if i.modifiers.ctrl || i.modifiers.alt {
                                        return Vec::new();
                                    }
                                    i.events
                                        .iter()
                                        .filter_map(|ev| match ev {
                                            egui::Event::Key {
                                                key,
                                                pressed: true,
                                                repeat: false,
                                                ..
                                            } => Some(*key),
                                            _ => None,
                                        })
                                        .collect()
                                });
                                if let Some(&k) = pressed_keys.first() {
                                    let android_kc = egui_key_to_android_keycode(k);
                                    if self.macro_recorder.is_recording() {
                                        if let Some(kc) = android_kc {
                                            self.macro_recorder.record_key(kc);
                                        }
                                    }
                                    if self.sync_all {
                                        if let Some(kc) = android_kc {
                                            action = EmulatorAction::SyncKey { keycode: kc };
                                        }
                                    } else if let Some(w3c) = egui_key_to_w3c(k) {
                                        action = EmulatorAction::ApiPost(
                                            format!("/api/v1/instances/{}/key", self.instance_id),
                                            Some(json!({ "key": w3c, "event_type": "keypress" })),
                                            format!("Key {w3c}"),
                                        );
                                    }
                                }
                            }
                        }

                        // Progressive-Disclosure Drag-and-Drop Visual Keymapping Overlay
                        if self.keymap_mode {
                            if let Some(rebind_idx) = self.rebinding_pin {
                                let captured = vctx.input(|i| {
                                    i.events.iter().find_map(|ev| match ev {
                                        egui::Event::Key {
                                            key,
                                            pressed: true,
                                            ..
                                        } => Some(format!("{:?}", key)),
                                        _ => None,
                                    })
                                });
                                if let Some(new_key) = captured {
                                    if let Some(pin) = self.pins.get_mut(rebind_idx) {
                                        pin.label = new_key;
                                    }
                                    self.rebinding_pin = None;
                                }
                            }
                            let fill_alpha = (self.overlay_opacity * 115.0).clamp(24.0, 140.0) as u8;
                            let stroke_alpha = (self.overlay_opacity * 255.0).clamp(90.0, 255.0) as u8;
                            for (idx, pin) in self.pins.iter_mut().enumerate() {
                                let center = Pos2::new(
                                    draw_rect.left() + pin.x * draw_rect.width(),
                                    draw_rect.top() + pin.y * draw_rect.height(),
                                );
                                let radius = match pin.kind {
                                    PinKind::Dpad => 38.0,
                                    PinKind::Aim => 26.0,
                                    PinKind::SkillSwipe => 24.0,
                                    PinKind::Tap => 19.0,
                                };
                                let is_sel = self.selected_pin == Some(idx);
                                let is_rebind = self.rebinding_pin == Some(idx);
                                let ring_col = if is_rebind {
                                    Color32::WHITE
                                } else {
                                    match pin.kind {
                                        PinKind::Aim => Color32::from_rgba_unmultiplied(
                                            p.warn.r(),
                                            p.warn.g(),
                                            p.warn.b(),
                                            stroke_alpha,
                                        ),
                                        PinKind::SkillSwipe => Color32::from_rgba_unmultiplied(
                                            76,
                                            175,
                                            80,
                                            stroke_alpha,
                                        ),
                                        _ => Color32::from_rgba_unmultiplied(
                                            p.accent.r(),
                                            p.accent.g(),
                                            p.accent.b(),
                                            stroke_alpha,
                                        ),
                                    }
                                };
                                painter.circle(
                                    center,
                                    radius,
                                    Color32::from_rgba_unmultiplied(14, 17, 22, fill_alpha),
                                    Stroke::new(if is_sel { 2.6 } else { 1.8 }, ring_col),
                                );
                                if pin.kind == PinKind::Aim {
                                    painter.line_segment(
                                        [
                                            Pos2::new(center.x - 10.0, center.y),
                                            Pos2::new(center.x + 10.0, center.y),
                                        ],
                                        Stroke::new(1.2, ring_col),
                                    );
                                    painter.line_segment(
                                        [
                                            Pos2::new(center.x, center.y - 10.0),
                                            Pos2::new(center.x, center.y + 10.0),
                                        ],
                                        Stroke::new(1.2, ring_col),
                                    );
                                }
                                let display_lbl = if is_rebind { "..." } else { &pin.label };
                                painter.text(
                                    center,
                                    egui::Align2::CENTER_CENTER,
                                    display_lbl,
                                    semibold_font(11.5),
                                    Color32::WHITE,
                                );
                                let pr = Rect::from_center_size(center, Vec2::splat(radius * 2.0));
                                let resp = ui.interact(pr, egui::Id::new(("ekp", idx)), Sense::click_and_drag());
                                if resp.clicked() {
                                    self.selected_pin = Some(idx);
                                    self.selected_gamepad_btn = None;
                                    self.rebinding_pin = Some(idx);
                                }
                                if resp.dragged() {
                                    self.selected_pin = Some(idx);
                                    self.selected_gamepad_btn = None;
                                    if let Some(ptr) = ui.ctx().pointer_interact_pos() {
                                        pin.x = ((ptr.x - draw_rect.left()) / draw_rect.width()).clamp(0.04, 0.96);
                                        pin.y = ((ptr.y - draw_rect.top()) / draw_rect.height()).clamp(0.04, 0.96);
                                    }
                                }
                            }

                            // Draggable Gamepad Button Overlay Pins (persisted via `gamepad_map`)
                            let gp_keys: Vec<String> =
                                self.gamepad_bindings.keys().cloned().collect();
                            for btn in gp_keys {
                                if let Some((gx, gy)) = self.gamepad_bindings.get_mut(&btn) {
                                    let center = Pos2::new(
                                        draw_rect.left() + *gx * draw_rect.width(),
                                        draw_rect.top() + *gy * draw_rect.height(),
                                    );
                                    let is_sel =
                                        self.selected_gamepad_btn.as_deref() == Some(btn.as_str());
                                    let gp_col = Color32::from_rgba_unmultiplied(
                                        168,
                                        85,
                                        247,
                                        stroke_alpha,
                                    );
                                    let pill =
                                        Rect::from_center_size(center, Vec2::new(42.0, 24.0));
                                    painter.rect_filled(
                                        pill,
                                        CornerRadius::same(12),
                                        Color32::from_rgba_unmultiplied(28, 18, 42, fill_alpha.max(120)),
                                    );
                                    painter.rect_stroke(
                                        pill,
                                        CornerRadius::same(12),
                                        Stroke::new(if is_sel { 2.4 } else { 1.6 }, gp_col),
                                        StrokeKind::Inside,
                                    );
                                    painter.text(
                                        center,
                                        egui::Align2::CENTER_CENTER,
                                        format!("GP:{btn}"),
                                        semibold_font(10.0),
                                        Color32::WHITE,
                                    );
                                    let resp = ui.interact(
                                        pill,
                                        egui::Id::new(("egp", &self.instance_id, &btn)),
                                        Sense::click_and_drag(),
                                    );
                                    if resp.clicked() {
                                        self.selected_gamepad_btn = Some(btn.clone());
                                        self.selected_pin = None;
                                        self.rebinding_pin = None;
                                    }
                                    if resp.dragged() {
                                        self.selected_gamepad_btn = Some(btn.clone());
                                        self.selected_pin = None;
                                        if let Some(ptr) = ui.ctx().pointer_interact_pos() {
                                            *gx = ((ptr.x - draw_rect.left()) / draw_rect.width())
                                                .clamp(0.04, 0.96);
                                            *gy = ((ptr.y - draw_rect.top()) / draw_rect.height())
                                                .clamp(0.04, 0.96);
                                        }
                                    }
                                }
                            }
                        }
                    } else {
                        painter.text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            "Connecting to Android display stream…",
                            egui::FontId::proportional(14.0),
                            p.muted,
                        );
                    }
                });

        // 5. Keymapping & Gamepad Profile Floating Editor Bar (Per-Game Switching + Full Persistence)
        if self.keymap_mode {
            egui::Area::new(egui::Id::new(("km_bar", &self.instance_id)))
                .anchor(egui::Align2::CENTER_TOP, [0.0, 42.0])
                .show(vctx, |ui| {
                    egui::Frame::new()
                        .fill(p.surface_elevated)
                        .stroke(Stroke::new(1.0, p.border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 6.0;
                                // Row 1: Profile Switcher + Profile Name + Package + Save/Delete/Done
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new("Profile")
                                            .font(semibold_font(12.0))
                                            .color(p.text),
                                    );
                                    if !self.available_profiles.is_empty() {
                                        let mut chosen = self
                                            .active_profile_name
                                            .clone()
                                            .unwrap_or_else(|| self.keymap_profile_name.clone());
                                        let labels: Vec<(String, String)> = self
                                            .available_profiles
                                            .iter()
                                            .filter_map(|v| {
                                                let nm = v.get("name")?.as_str()?.to_string();
                                                let pkg = v
                                                    .get("package_name")
                                                    .and_then(|x| x.as_str())
                                                    .filter(|s| !s.is_empty());
                                                let disp = match pkg {
                                                    Some(pk) => format!("{nm} ({pk})"),
                                                    None => nm.clone(),
                                                };
                                                Some((nm, disp))
                                            })
                                            .collect();
                                        let opts: Vec<(String, &str)> = labels
                                            .iter()
                                            .map(|(k, d)| (k.clone(), d.as_str()))
                                            .collect();
                                        if fluent_dropdown(
                                            ui,
                                            p,
                                            ("km_prof_dd", &self.instance_id),
                                            &mut chosen,
                                            &opts,
                                            175.0,
                                        ) {
                                            if let Some(found) = self
                                                .available_profiles
                                                .iter()
                                                .find(|v| {
                                                    v.get("name").and_then(|x| x.as_str())
                                                        == Some(chosen.as_str())
                                                })
                                                .cloned()
                                            {
                                                self.apply_keymap_profile(&found);
                                                action =
                                                    EmulatorAction::SelectKeymapProfile(chosen);
                                            }
                                        }
                                    }
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.keymap_profile_name)
                                            .desired_width(112.0)
                                            .hint_text("Profile name"),
                                    );
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.keymap_package)
                                            .desired_width(120.0)
                                            .hint_text("com.game.pkg"),
                                    );
                                    if accent_btn(ui, p, None, "Save").clicked() {
                                        let payload = build_keymap_profile_payload(
                                            &self.keymap_profile_name,
                                            &self.keymap_package,
                                            self.mouse_sensitivity,
                                            self.gamepad_deadzone,
                                            self.gamepad_vibration,
                                            &self.pins,
                                            &self.gamepad_bindings,
                                        );
                                        let saved_name = payload
                                            .get("name")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("Profile")
                                            .to_string();
                                        self.active_profile_name = Some(saved_name.clone());
                                        action = EmulatorAction::ApiPost(
                                            "/api/v1/keymaps".into(),
                                            Some(payload),
                                            format!(
                                                "Saved keymap '{saved_name}' (deadzone {:.0}%, {} pad bindings)",
                                                self.gamepad_deadzone * 100.0,
                                                self.gamepad_bindings.len()
                                            ),
                                        );
                                    }
                                    if let Some(ref active_name) = self.active_profile_name.clone()
                                    {
                                        if secondary_btn(ui, p, Some(Icon::Trash), "Delete Profile")
                                            .clicked()
                                        {
                                            action = EmulatorAction::DeleteKeymapProfile(
                                                active_name.clone(),
                                            );
                                            self.active_profile_name = None;
                                        }
                                    }
                                    if secondary_btn(ui, p, None, "Done").clicked() {
                                        self.keymap_mode = false;
                                    }
                                });

                                // Row 2: Pin creation + Gamepad binding + Deadzone / Sensitivity / Opacity
                                ui.horizontal(|ui| {
                                    if secondary_btn(ui, p, None, "+ Tap").clicked() {
                                        self.pins.push(KeyPin {
                                            label: "F".into(),
                                            kind: PinKind::Tap,
                                            x: 0.5,
                                            y: 0.5,
                                        });
                                    }
                                    if secondary_btn(ui, p, None, "+ WASD").clicked() {
                                        self.pins.push(KeyPin {
                                            label: "WASD".into(),
                                            kind: PinKind::Dpad,
                                            x: 0.2,
                                            y: 0.7,
                                        });
                                    }
                                    if secondary_btn(ui, p, None, "+ Skill").clicked() {
                                        self.pins.push(KeyPin {
                                            label: "Q".into(),
                                            kind: PinKind::SkillSwipe,
                                            x: 0.75,
                                            y: 0.75,
                                        });
                                    }
                                    if secondary_btn(ui, p, None, "+ Aim").clicked() {
                                        self.pins.push(KeyPin {
                                            label: "F1".into(),
                                            kind: PinKind::Aim,
                                            x: 0.62,
                                            y: 0.45,
                                        });
                                    }
                                    if secondary_btn(ui, p, Some(Icon::Gamepad), "+ Pad").clicked()
                                    {
                                        if let Some(&(btn, dx, dy)) = STANDARD_GAMEPAD_BUTTONS
                                            .iter()
                                            .find(|&&(b, _, _)| {
                                                !self.gamepad_bindings.contains_key(b)
                                            })
                                        {
                                            self.gamepad_bindings.insert(btn.to_string(), (dx, dy));
                                            self.selected_gamepad_btn = Some(btn.to_string());
                                            self.selected_pin = None;
                                        }
                                    }
                                    if let Some(sel) = self.selected_pin {
                                        if sel < self.pins.len()
                                            && secondary_btn(ui, p, None, "Remove pin").clicked()
                                        {
                                            self.pins.remove(sel);
                                            self.selected_pin = None;
                                            self.rebinding_pin = None;
                                        }
                                    } else if let Some(ref gbtn) =
                                        self.selected_gamepad_btn.clone()
                                    {
                                        if secondary_btn(
                                            ui,
                                            p,
                                            None,
                                            &format!("Remove GP:{gbtn}"),
                                        )
                                        .clicked()
                                        {
                                            self.gamepad_bindings.remove(gbtn);
                                            self.selected_gamepad_btn = None;
                                        }
                                    }
                                    if secondary_btn(
                                        ui,
                                        p,
                                        None,
                                        if self.keymap_advanced {
                                            "Hide tuning"
                                        } else {
                                            "Tuning"
                                        },
                                    )
                                    .clicked()
                                    {
                                        self.keymap_advanced = !self.keymap_advanced;
                                    }
                                });

                                if self.keymap_advanced {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new("Opacity").size(11.5).color(p.muted),
                                        );
                                        fluent_slider_f32(
                                            ui,
                                            p,
                                            ("km_op", &self.instance_id),
                                            &mut self.overlay_opacity,
                                            0.2..=1.0,
                                            68.0,
                                        );
                                        ui.label(
                                            RichText::new(format!(
                                                "Deadzone {:.0}%",
                                                self.gamepad_deadzone * 100.0
                                            ))
                                            .size(11.5)
                                            .color(p.muted),
                                        );
                                        fluent_slider_f32(
                                            ui,
                                            p,
                                            ("km_dz", &self.instance_id),
                                            &mut self.gamepad_deadzone,
                                            0.05..=0.40,
                                            74.0,
                                        );
                                        ui.label(
                                            RichText::new(format!(
                                                "Sens {:.1}×",
                                                self.mouse_sensitivity
                                            ))
                                            .size(11.5)
                                            .color(p.muted),
                                        );
                                        fluent_slider_f32(
                                            ui,
                                            p,
                                            ("km_sens", &self.instance_id),
                                            &mut self.mouse_sensitivity,
                                            0.2..=3.0,
                                            68.0,
                                        );
                                        ui.label(
                                            RichText::new("Vibrate").size(11.5).color(p.muted),
                                        );
                                        toggle_switch(ui, p, &mut self.gamepad_vibration);
                                    });
                                }
                            });
                        });
                });
        }

        // 5b. Live Macro Recorder Floating Pill (in-window timestamped tap/swipe/key capture)
        if !self.keymap_mode && (self.macro_bar_open || self.macro_recorder.is_recording()) {
            egui::Area::new(egui::Id::new(("macro_rec_bar", &self.instance_id)))
                .anchor(egui::Align2::CENTER_TOP, [0.0, 42.0])
                .show(vctx, |ui| {
                    egui::Frame::new()
                        .fill(p.surface_elevated)
                        .stroke(Stroke::new(
                            1.0,
                            if self.macro_recorder.is_recording() {
                                p.danger
                            } else {
                                p.border
                            },
                        ))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(egui::Margin::symmetric(12, 7))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                if self.macro_recorder.is_recording() {
                                    let secs = self
                                        .macro_record_started
                                        .map(|t| t.elapsed().as_secs())
                                        .unwrap_or(0);
                                    ui.label(
                                        RichText::new(format!(
                                            "REC {secs}s · {} steps",
                                            self.macro_recorder.recorded_count()
                                        ))
                                        .font(semibold_font(12.0))
                                        .color(p.danger),
                                    );
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.macro_record_name)
                                            .desired_width(135.0)
                                            .hint_text("Macro name"),
                                    );
                                    if accent_btn(ui, p, Some(Icon::Stop), "Stop & Save").clicked()
                                    {
                                        if let Some(mac) = self.stop_macro_recording() {
                                            action = EmulatorAction::MacroRecorded(mac);
                                        } else {
                                            action = EmulatorAction::MacroRecordDiscarded;
                                        }
                                    }
                                    if secondary_btn(ui, p, None, "Discard").clicked() {
                                        self.discard_macro_recording();
                                        action = EmulatorAction::MacroRecordDiscarded;
                                    }
                                } else {
                                    ui.label(
                                        RichText::new("Macro recorder")
                                            .font(semibold_font(12.0))
                                            .color(p.text),
                                    );
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.macro_record_name)
                                            .desired_width(145.0)
                                            .hint_text("Macro name"),
                                    );
                                    if accent_btn(ui, p, Some(Icon::Play), "Record").clicked() {
                                        self.start_macro_recording(None);
                                        action =
                                            EmulatorAction::MacroRecordStarted(self.title.clone());
                                    }
                                    if secondary_btn(ui, p, Some(Icon::Macro), "Macro Studio")
                                        .clicked()
                                    {
                                        action = EmulatorAction::OpenMacrosTab;
                                        self.macro_bar_open = false;
                                    }
                                    if secondary_btn(ui, p, None, "Close").clicked() {
                                        self.macro_bar_open = false;
                                    }
                                }
                            });
                        });
                });
        }

        // 6. Clean Two-Column More Tools Flyout + Toolbar Customization Toggle
        if self.show_more_tools {
            egui::Area::new(egui::Id::new(("more_tools_flyout", &self.instance_id)))
                .anchor(egui::Align2::RIGHT_BOTTOM, [-48.0, -14.0])
                .show(vctx, |ui| {
                    egui::Frame::new()
                        .fill(p.surface_elevated)
                        .stroke(Stroke::new(1.0, p.border))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.horizontal_top(|ui| {
                                ui.vertical(|ui| {
                                    ui.set_width(196.0);
                                    if flyout_item(
                                        ui,
                                        p,
                                        Icon::Keyboard,
                                        "Keyboard & gamepad",
                                        Some("Ctrl+K"),
                                    ) {
                                        self.keymap_mode = true;
                                        self.show_more_tools = false;
                                    }
                                    if flyout_item(ui, p, Icon::Macro, "Macro Studio", None) {
                                        action = EmulatorAction::OpenMacrosTab;
                                        self.show_more_tools = false;
                                    }
                                    if flyout_item(
                                        ui,
                                        p,
                                        Icon::Sync,
                                        if self.sync_all {
                                            "Synchronizer (Master)"
                                        } else {
                                            "Synchronizer"
                                        },
                                        None,
                                    ) {
                                        action = EmulatorAction::ToggleSyncMaster(
                                            self.instance_id.clone(),
                                        );
                                        self.show_more_tools = false;
                                    }
                                    if flyout_item(ui, p, Icon::Remote, "AetherLink remote", None) {
                                        action = EmulatorAction::OpenRemoteTab;
                                        self.show_more_tools = false;
                                    }
                                    ui.separator();
                                    if flyout_item(ui, p, Icon::Settings, "Device settings", None) {
                                        action =
                                            EmulatorAction::OpenSettings(self.instance_id.clone());
                                        self.show_more_tools = false;
                                    }
                                    if flyout_item(ui, p, Icon::Restart, "Restart device", None) {
                                        action = EmulatorAction::ApiPost(
                                            format!(
                                                "/api/v1/instances/{}/restart",
                                                self.instance_id
                                            ),
                                            None,
                                            format!("Restarting {}…", self.title),
                                        );
                                        self.show_more_tools = false;
                                    }
                                });
                                ui.separator();
                                ui.vertical(|ui| {
                                    ui.set_width(196.0);
                                    if flyout_item(ui, p, Icon::Camera, "Screenshot", Some("F9")) {
                                        action = EmulatorAction::SaveScreenshot(
                                            self.instance_id.clone(),
                                            self.title.clone(),
                                        );
                                        self.show_more_tools = false;
                                    }
                                    if flyout_item(
                                        ui,
                                        p,
                                        Icon::Video,
                                        if self.macro_recorder.is_recording() {
                                            "Stop macro recording"
                                        } else {
                                            "Record macro"
                                        },
                                        None,
                                    ) {
                                        if self.macro_recorder.is_recording() {
                                            if let Some(mac) = self.stop_macro_recording() {
                                                action = EmulatorAction::MacroRecorded(mac);
                                            } else {
                                                action = EmulatorAction::MacroRecordDiscarded;
                                            }
                                        } else {
                                            self.start_macro_recording(None);
                                            action = EmulatorAction::MacroRecordStarted(
                                                self.title.clone(),
                                            );
                                        }
                                        self.show_more_tools = false;
                                    }
                                    if flyout_item(ui, p, Icon::Apk, "Install APK", None) {
                                        action = EmulatorAction::OpenApksTab;
                                        self.show_more_tools = false;
                                    }
                                    if flyout_item(ui, p, Icon::Shake, "Shake device", None) {
                                        action = EmulatorAction::ApiPost(
                                            format!("/api/v1/instances/{}/shake", self.instance_id),
                                            None,
                                            "Shake event sent".into(),
                                        );
                                        self.show_more_tools = false;
                                    }
                                    if flyout_item(ui, p, Icon::Folder, "Shared folder", None) {
                                        action = EmulatorAction::OpenSharedFolder(
                                            self.instance_id.clone(),
                                        );
                                        self.show_more_tools = false;
                                    }
                                    ui.separator();
                                    if flyout_item(ui, p, Icon::Sliders, "Customize toolbar…", None)
                                    {
                                        self.show_customize_toolbar = true;
                                        self.show_more_tools = false;
                                    }
                                });
                            });
                        });
                });
        }

        // 7. Toolbar Customization Popover (visibility, reordering, FPS badge, optional sidebar nav)
        if self.show_customize_toolbar {
            egui::Area::new(egui::Id::new(("cust_tb", &self.instance_id)))
                .anchor(egui::Align2::RIGHT_BOTTOM, [-48.0, -14.0])
                .show(vctx, |ui| {
                    egui::Frame::new()
                        .fill(p.surface_elevated)
                        .stroke(Stroke::new(1.0, p.border))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(egui::Margin::same(12))
                        .show(ui, |ui| {
                            ui.set_width(248.0);
                            ui.label(
                                RichText::new("Customize toolbar")
                                    .font(semibold_font(13.5))
                                    .color(p.text),
                            );
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("Show FPS indicator")
                                        .size(12.0)
                                        .color(p.text_sec),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        toggle_switch(ui, p, &mut self.show_fps_badge);
                                    },
                                );
                            });
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("Sidebar Android nav")
                                        .size(12.0)
                                        .color(p.text_sec),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        toggle_switch(ui, p, &mut self.show_sidebar_nav);
                                    },
                                );
                            });
                            ui.separator();
                            egui::ScrollArea::vertical()
                                .max_height(210.0)
                                .show(ui, |ui| {
                                    let len = self.toolbar_order.len();
                                    let mut swap_idx: Option<(usize, usize)> = None;
                                    for i in 0..len {
                                        let t = self.toolbar_order[i];
                                        let mut visible = !self.hidden_tools.contains(&t);
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(t.label()).size(12.0).color(p.text),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if toggle_switch(ui, p, &mut visible).clicked()
                                                    {
                                                        if visible {
                                                            self.hidden_tools.remove(&t);
                                                        } else {
                                                            self.hidden_tools.insert(t);
                                                        }
                                                    }
                                                    if i + 1 < len
                                                        && icon_ghost_btn(
                                                            ui,
                                                            p,
                                                            Icon::ChevronDown,
                                                            false,
                                                            "Move down",
                                                        )
                                                        .clicked()
                                                    {
                                                        swap_idx = Some((i, i + 1));
                                                    }
                                                    if i > 0
                                                        && icon_ghost_btn(
                                                            ui,
                                                            p,
                                                            Icon::ChevronUp,
                                                            false,
                                                            "Move up",
                                                        )
                                                        .clicked()
                                                    {
                                                        swap_idx = Some((i, i - 1));
                                                    }
                                                },
                                            );
                                        });
                                    }
                                    if let Some((a, b)) = swap_idx {
                                        self.toolbar_order.swap(a, b);
                                    }
                                });
                            ui.add_space(6.0);
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if secondary_btn(ui, p, None, "Done").clicked() {
                                        self.show_customize_toolbar = false;
                                    }
                                },
                            );
                        });
                });
        }
        let _ = StrokeKind::Inside;
        action
    }

    fn key_action(&mut self, keycode: u32, label: &str) -> EmulatorAction {
        if self.macro_recorder.is_recording() {
            self.macro_recorder.record_key(keycode);
        }
        if self.sync_all {
            EmulatorAction::SyncKey { keycode }
        } else {
            EmulatorAction::ApiPost(
                format!("/api/v1/instances/{}/key", self.instance_id),
                Some(json!({ "keycode": keycode })),
                label.into(),
            )
        }
    }
}

fn flyout_item(
    ui: &mut egui::Ui,
    p: &Palette,
    icon: Icon,
    label: &str,
    shortcut: Option<&str>,
) -> bool {
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::click());
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), p.surface_hover);
    }
    paint_icon(
        ui.painter(),
        Rect::from_center_size(
            Pos2::new(rect.left() + 16.0, rect.center().y),
            Vec2::splat(15.0),
        ),
        icon,
        p.text_sec,
    );
    ui.painter().text(
        Pos2::new(rect.left() + 34.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(13.0),
        p.text,
    );
    if let Some(sc) = shortcut {
        ui.painter().text(
            Pos2::new(rect.right() - 10.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            sc,
            egui::FontId::monospace(11.5),
            p.muted,
        );
    }
    resp.clicked()
}

/// Background worker that streams raw uncompressed RGBA8888 frames directly from
/// `/api/v1/instances/{id}/stream.rgba` (backed by `emulator.exe`'s native gRPC
/// `EmulatorController::streamScreenshot` — 60+ FPS, zero FFmpeg, zero encode/decode latency!).
/// Gracefully falls back to H.264 / JPEG if the gRPC stream is unavailable.
#[allow(clippy::too_many_arguments)]
fn run_stream_worker(
    client: ApiClient,
    id: String,
    w: u32,
    h: u32,
    buf: Arc<Mutex<LiveStreamBuffer>>,
    stop: Arc<AtomicBool>,
    target_fps: Arc<std::sync::atomic::AtomicU32>,
    ctx: egui::Context,
    vp_id: egui::ViewportId,
) {
    let (dec_w, dec_h) = if w >= h && w > 960 {
        (960u32, ((h * 960) / w.max(1)).max(2) & !1)
    } else if h > w && h > 960 {
        (((w * 960) / h.max(1)).max(2) & !1, 960u32)
    } else {
        (w.max(2) & !1, h.max(2) & !1)
    };

    if let Ok(img) = client.fetch_image(&format!("/api/v1/instances/{id}/screen.jpg?q=78")) {
        let mut g = buf.lock();
        g.latest_frame = Some(img);
        g.stream_mode = "Live".into();
        g.dirty = true;
        ctx.request_repaint_of(vp_id);
    }

    // 0. Primary zero-HTTP direct Win32 Named Shared Memory framebuffer (AetherRuntime <1 ms path!)
    #[cfg(windows)]
    {
        if let Ok(info) = client.get_json(&format!("/api/v1/instances/{id}/display-transport")) {
            if let (Some(shm_map), Some(shm_evt)) = (
                info.get("shm_mapping").and_then(|v| v.as_str()),
                info.get("shm_event").and_then(|v| v.as_str()),
            ) {
                let expected_pid = info.get("pid").and_then(|v| v.as_u64()).map(|v| v as u32);
                // Retry briefly while aether-vm-x86_64.exe initializes gfxstream post callback
                let mut reader = None;
                for _ in 0..25 {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    if let Ok(r) = aetherdroid_core::shm_fb::AetherShmReader::open_for_pid(
                        shm_map,
                        shm_evt,
                        expected_pid,
                    ) {
                        reader = Some(r);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(80));
                }
                if let Some(mut shm) = reader {
                    let mut raw = Vec::new();
                    let mut frames = 0u32;
                    let mut fps_t0 = Instant::now();
                    let mut last_frame_t = Instant::now();
                    let mut shm_closed = false;
                    while !stop.load(Ordering::Relaxed) {
                        match shm.wait_and_read_outcome(&mut raw, Duration::from_millis(50)) {
                            aetherdroid_core::shm_fb::ShmReadOutcome::Frame(meta) => {
                                let fps_cap = target_fps.load(Ordering::Relaxed);
                                if fps_cap > 0 {
                                    let min_interval =
                                        Duration::from_secs_f64(1.0 / fps_cap as f64);
                                    let since_last = last_frame_t.elapsed();
                                    if since_last < min_interval {
                                        std::thread::sleep(min_interval - since_last);
                                    }
                                }
                                last_frame_t = Instant::now();
                                frames += 1;
                                let elapsed = fps_t0.elapsed().as_secs_f32();
                                let cur_fps = if elapsed >= 0.8 {
                                    let f = frames as f32 / elapsed;
                                    frames = 0;
                                    fps_t0 = Instant::now();
                                    Some(f)
                                } else {
                                    None
                                };
                                let handoff_ms = if meta.timestamp_us > 0 {
                                    aetherdroid_core::shm_fb::shm_qpc_now_us()
                                        .saturating_sub(meta.timestamp_us)
                                        as f32
                                        / 1000.0
                                } else {
                                    0.0
                                };
                                let img = ColorImage::from_rgba_unmultiplied(
                                    [meta.width as usize, meta.height as usize],
                                    &raw,
                                );
                                let mut g = buf.lock();
                                g.latest_frame = Some(img);
                                g.stream_mode = if handoff_ms > 0.0 && handoff_ms < 250.0 {
                                    format!("SHM · {handoff_ms:.1}ms")
                                } else {
                                    "SHM".into()
                                };
                                if let Some(f) = cur_fps {
                                    g.fps = f;
                                }
                                g.dirty = true;
                                ctx.request_repaint_of(vp_id);
                            }
                            aetherdroid_core::shm_fb::ShmReadOutcome::NoNewFrame => {}
                            aetherdroid_core::shm_fb::ShmReadOutcome::Closed => {
                                shm_closed = true;
                                break;
                            }
                        }
                    }
                    if !shm_closed {
                        return;
                    }
                    // Producer exited or restarted: fall through cleanly to gRPC/H.264/JPEG fallback.
                    let mut g = buf.lock();
                    g.stream_mode = "Reconnecting".into();
                }
            }
        }
    }

    // 1. Secondary zero-FFmpeg 60+ FPS native gRPC RGBA stream (SDK Compatibility / fallback)
    // Always routes through `client.open_verified_stream` so daemon listener identity is verified
    // BEFORE transmitting HostAdmin credentials (P0-1).
    let rgba_path = format!("/api/v1/instances/{id}/stream.rgba?width={dec_w}&height={dec_h}");

    while !stop.load(Ordering::Relaxed) {
        if let Ok(mut r) = client.open_verified_stream(&rgba_path) {
            let mut hdr = [0u8; 16];
            let mut raw = Vec::new();
            let mut frames = 0u32;
            let mut fps_t0 = Instant::now();
            let mut got_any = false;
            while !stop.load(Ordering::Relaxed) {
                if r.read_exact(&mut hdr).is_err() {
                    break;
                }
                let fw = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
                let fh = u32::from_le_bytes(hdr[4..8].try_into().unwrap());
                let _seq = u32::from_le_bytes(hdr[8..12].try_into().unwrap());
                let len = u32::from_le_bytes(hdr[12..16].try_into().unwrap()) as usize;
                let expected = (fw as usize).saturating_mul(fh as usize).saturating_mul(4);
                if fw == 0 || fh == 0 || len == 0 || len != expected || len > 32 * 1024 * 1024 {
                    break;
                }
                if raw.len() != len {
                    raw.resize(len, 0);
                }
                if r.read_exact(&mut raw).is_err() {
                    break;
                }
                got_any = true;
                frames += 1;
                let elapsed = fps_t0.elapsed().as_secs_f32();
                let cur_fps = if elapsed >= 0.8 {
                    let f = frames as f32 / elapsed;
                    frames = 0;
                    fps_t0 = Instant::now();
                    Some(f)
                } else {
                    None
                };
                let img = ColorImage::from_rgba_unmultiplied([fw as usize, fh as usize], &raw);
                let mut g = buf.lock();
                g.latest_frame = Some(img);
                g.stream_mode = "gRPC".into();
                if let Some(f) = cur_fps {
                    g.fps = f;
                }
                g.dirty = true;
                ctx.request_repaint_of(vp_id);
            }
            if got_any {
                std::thread::sleep(Duration::from_millis(120));
                continue;
            }
        }
        // If gRPC stream didn't deliver frames, break out to H.264/JPEG fallback
        break;
    }

    let h264_path = format!("/api/v1/instances/{id}/stream.h264?bitrate=6000000");

    // 2. Fallback: low-latency H.264 pipe via portable ffmpeg discovery.
    // Opens the verified authenticated HTTP stream in Rust and pipes H.264 bytes to ffmpeg `pipe:0`
    // so FFmpeg NEVER receives the HostAdmin bearer token in argv AND listener identity is verified first (P0-1).
    let mut ffmpeg_candidates: Vec<std::path::PathBuf> = vec![std::path::PathBuf::from("ffmpeg")];
    #[cfg(windows)]
    {
        ffmpeg_candidates.insert(0, std::path::PathBuf::from("ffmpeg.exe"));
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
            ffmpeg_candidates.push(
                std::path::PathBuf::from(local_app_data)
                    .join("Microsoft")
                    .join("WinGet")
                    .join("Links")
                    .join("ffmpeg.exe"),
            );
        }
    }
    let ffmpeg = ffmpeg_candidates.into_iter().find(|p| {
        let mut cmd = Command::new(p);
        cmd.arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.status().is_ok()
    });

    if let Some(ff) = ffmpeg {
        while !stop.load(Ordering::Relaxed) {
            let Ok(mut http_resp) = client.open_verified_stream(&h264_path) else {
                std::thread::sleep(Duration::from_millis(400));
                continue;
            };
            let mut cmd = Command::new(&ff);
            cmd.args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-fflags",
                "nobuffer",
                "-flags",
                "low_delay",
                "-probesize",
                "32768",
                "-analyzeduration",
                "0",
                "-f",
                "h264",
                "-i",
                "pipe:0",
                "-vf",
                &format!("scale={dec_w}:{dec_h}"),
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
            #[cfg(windows)]
            cmd.creation_flags(CREATE_NO_WINDOW);
            let child = cmd.spawn();

            if let Ok(mut proc_h) = child {
                let pump_stop = Arc::clone(&stop);
                let _pump_handle = proc_h.stdin.take().map(|mut stdin_pipe| {
                    std::thread::spawn(move || {
                        use std::io::Write;
                        let mut chunk = [0u8; 16 * 1024];
                        while !pump_stop.load(Ordering::Relaxed) {
                            match http_resp.read(&mut chunk) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => {
                                    if stdin_pipe.write_all(&chunk[..n]).is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                    })
                });
                if let Some(mut stdout) = proc_h.stdout.take() {
                    let frame_bytes = (dec_w * dec_h * 4) as usize;
                    let mut raw = vec![0u8; frame_bytes];
                    let mut frames = 0u32;
                    let mut fps_t0 = Instant::now();
                    let mut got_any = false;
                    while !stop.load(Ordering::Relaxed) {
                        if stdout.read_exact(&mut raw).is_err() {
                            break;
                        }
                        got_any = true;
                        frames += 1;
                        let elapsed = fps_t0.elapsed().as_secs_f32();
                        let cur_fps = if elapsed >= 0.8 {
                            let f = frames as f32 / elapsed;
                            frames = 0;
                            fps_t0 = Instant::now();
                            Some(f)
                        } else {
                            None
                        };
                        let img = ColorImage::from_rgba_unmultiplied(
                            [dec_w as usize, dec_h as usize],
                            &raw,
                        );
                        let mut g = buf.lock();
                        g.latest_frame = Some(img);
                        g.stream_mode = "H.264".into();
                        if let Some(f) = cur_fps {
                            g.fps = f;
                        }
                        g.dirty = true;
                        ctx.request_repaint_of(vp_id);
                    }
                    let _ = proc_h.kill();
                    let _ = proc_h.wait();
                    if got_any {
                        continue;
                    }
                }
            }
            // Fallback to fast JPEG preview if H.264 stream not ready yet
            if let Ok(img) = client.fetch_image(&format!("/api/v1/instances/{id}/screen.jpg?q=72"))
            {
                let mut g = buf.lock();
                g.latest_frame = Some(img);
                g.stream_mode = "JPEG".into();
                g.fps = 8.0;
                g.dirty = true;
                ctx.request_repaint_of(vp_id);
            }
            std::thread::sleep(Duration::from_millis(180));
        }
    } else {
        while !stop.load(Ordering::Relaxed) {
            if let Ok(img) = client.fetch_image(&format!("/api/v1/instances/{id}/screen.jpg?q=72"))
            {
                let mut g = buf.lock();
                g.latest_frame = Some(img);
                g.stream_mode = "JPEG".into();
                g.dirty = true;
                ctx.request_repaint_of(vp_id);
            }
            std::thread::sleep(Duration::from_millis(120));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_mode_never_crops_on_ultrawide_or_tall_viewports() {
        // 19.3:9 phone viewport displaying 16:9 game (1280x720)
        let ultrawide = Rect::from_min_size(Pos2::ZERO, Vec2::new(1930.0, 900.0));
        let fit = compute_display_rect(ultrawide, Vec2::new(1280.0, 720.0), ScaleMode::Fit);
        assert!(fit.top() >= ultrawide.top() - 0.01);
        assert!(fit.bottom() <= ultrawide.bottom() + 0.01);
        assert!(fit.left() >= ultrawide.left() - 0.01);
        assert!(fit.right() <= ultrawide.right() + 0.01);
        assert!((fit.width() / fit.height() - (16.0 / 9.0)).abs() < 0.01);

        // Tall portrait viewport displaying 16:9 game
        let tall = Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 1000.0));
        let fit_tall = compute_display_rect(tall, Vec2::new(1280.0, 720.0), ScaleMode::Fit);
        assert!(fit_tall.width() <= tall.width() + 0.01);
        assert!(fit_tall.height() <= tall.height() + 0.01);
    }

    #[test]
    fn fill_and_integer_modes_behave_accurately() {
        let avail = Rect::from_min_size(Pos2::ZERO, Vec2::new(2000.0, 1100.0));
        let tex = Vec2::new(640.0, 360.0);
        let int_r = compute_display_rect(avail, tex, ScaleMode::Integer);
        assert!((int_r.width() - 1920.0).abs() < 0.01);
        assert!((int_r.height() - 1080.0).abs() < 0.01);

        let fill_r = compute_display_rect(avail, tex, ScaleMode::Fill);
        assert!(fill_r.width() >= avail.width() - 0.01);
        assert!(fill_r.height() >= avail.height() - 0.01);
    }

    #[test]
    fn keymap_profile_payload_roundtrip_preserves_deadzone_gamepad_and_bindings() {
        let pins = vec![
            KeyPin {
                label: "WASD".into(),
                kind: PinKind::Dpad,
                x: 0.16,
                y: 0.72,
            },
            KeyPin {
                label: "Space".into(),
                kind: PinKind::Tap,
                x: 0.85,
                y: 0.78,
            },
            KeyPin {
                label: "F1".into(),
                kind: PinKind::Aim,
                x: 0.62,
                y: 0.45,
            },
            KeyPin {
                label: "Q".into(),
                kind: PinKind::SkillSwipe,
                x: 0.75,
                y: 0.75,
            },
        ];
        let mut gp = BTreeMap::new();
        gp.insert("A".into(), (0.86, 0.78));
        gp.insert("RT".into(), (0.90, 0.34));

        let payload = build_keymap_profile_payload(
            "Wild Rift Pro",
            "com.riotgames.league.wildrift",
            1.6,
            0.22,
            false,
            &pins,
            &gp,
        );
        assert_eq!(payload["name"], "Wild Rift Pro");
        assert_eq!(payload["package_name"], "com.riotgames.league.wildrift");
        assert!((payload["stick_deadzone"].as_f64().unwrap() - 0.22).abs() < 1e-4);
        assert!((payload["mouse_sensitivity"].as_f64().unwrap() - 1.6).abs() < 1e-4);
        assert_eq!(payload["vibration_enabled"], false);
        assert_eq!(payload["bindings"][2]["type"], "mouse_look");
        assert_eq!(payload["bindings"][3]["type"], "swipe");
        assert!((payload["gamepad_map"]["RT"]["x"].as_f64().unwrap() - 0.90).abs() < 1e-4);

        let parsed = parse_keymap_profile_json(&payload);
        assert_eq!(parsed.name, "Wild Rift Pro");
        assert_eq!(parsed.package_name, "com.riotgames.league.wildrift");
        assert!((parsed.stick_deadzone - 0.22).abs() < 1e-4);
        assert!((parsed.mouse_sensitivity - 1.6).abs() < 1e-4);
        assert!(!parsed.vibration_enabled);
        assert_eq!(parsed.pins.len(), 4);
        assert_eq!(parsed.gamepad_bindings.len(), 2);
        assert!((parsed.gamepad_bindings["A"].0 - 0.86).abs() < 1e-4);
    }

    #[test]
    fn macro_recorder_captures_taps_swipes_and_keys_with_timestamps() {
        let mut rec = MacroRecorder::new();
        assert!(!rec.is_recording());
        rec.start();
        assert!(rec.is_recording());
        rec.record_tap(0.25, 0.75);
        std::thread::sleep(Duration::from_millis(65));
        rec.record_key(egui_key_to_android_keycode(egui::Key::Space).unwrap());
        rec.record_swipe(0.2, 0.5, 0.8, 0.5, 140);
        let mac = rec.finish("Combo Capture");
        assert!(!rec.is_recording());
        assert_eq!(mac.name, "Combo Capture");
        assert!(
            mac.actions.len() >= 4,
            "expected tap + wait_ms + key + swipe, got {:?}",
            mac.actions
        );
        assert!(mac
            .actions
            .iter()
            .any(|a| matches!(a, aetherdroid_gaming::MacroAction::WaitMs { ms } if *ms >= 50)));
        assert!(mac
            .actions
            .iter()
            .any(|a| matches!(a, aetherdroid_gaming::MacroAction::Key { keycode: 62 })));
    }

    #[test]
    fn egui_key_mapping_covers_gaming_and_nav_keys() {
        assert_eq!(egui_key_to_android_keycode(egui::Key::W), Some(51));
        assert_eq!(egui_key_to_android_keycode(egui::Key::Space), Some(62));
        assert_eq!(egui_key_to_android_keycode(egui::Key::Enter), Some(66));
        assert_eq!(egui_key_to_w3c(egui::Key::ArrowUp), Some("ArrowUp"));
        assert_eq!(egui_key_to_w3c(egui::Key::Space), Some(" "));
    }
}
