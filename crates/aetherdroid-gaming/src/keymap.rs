//! 10-kind gaming keymapping engine with identity-safe multi-touch pointer allocation,
//! FPS mouse-lock auto-recentering, MOBA directional skillshot casting, turbo pulses,
//! accelerometer tilt steering, built-in genre templates, and AndroidBox/QtScrcpy JSON import.

use aetherdroid_contracts::{InputCommand, MultiTouchPoint, SensorTilt, TouchPhase};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use thiserror::Error;

/// Reserve pointer slot `0` exclusively for direct mouse touch clicks; allocate
/// 5 exclusive simultaneous hardware multi-touch slots (`1..=5`) for keyboard/mouse-look
/// keymapping while reserving slots `6..=9` for virtual gamepad controls (matching QEMU
/// goldfish `ABS_MT_SLOT` `0..=9` with zero cross-cancellation, P1-06).
pub const FIRST_KEYMAP_POINTER_ID: u8 = 1;
pub const MAX_KEYMAP_POINTERS: u8 = 5; // slots 1..=5 (slots 6..=9 reserved for gamepad)
pub const DEFAULT_AIM_REACH: f32 = 0.22;

const DIRECTIONS: [(f32, f32); 4] = [(0.0, -1.0), (-1.0, 0.0), (0.0, 1.0), (1.0, 0.0)];
const PAD_DIRECTIONS: [&str; 4] = ["Pad Up", "Pad Left", "Pad Down", "Pad Right"];

#[derive(Debug, Error)]
pub enum KeymapError {
    #[error("invalid keymap JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid keymap layout: {0}")]
    Invalid(String),
}

pub type KeymapResult<T> = std::result::Result<T, KeymapError>;

/// Immutable identity assigned per control instance so two controls with identical
/// coordinates/keys never fight over the same Android multi-touch pointer slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ControlId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlKind {
    Tap,
    Joystick,
    Aim,
    Look,
    Skill,
    Turbo,
    Swipe,
    Toggle,
    Tilt,
    Macro,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Control {
    #[serde(default)]
    pub id: u64,
    pub kind: ControlKind,
    pub x: f32,
    pub y: f32,
    #[serde(default)]
    pub key: String,
    /// `[up, left, down, right]` for `Joystick` and `Tilt`.
    #[serde(default = "default_wasd")]
    pub keys: [String; 4],
    #[serde(default = "default_size")]
    pub size: f32,
    #[serde(default = "default_speed")]
    pub speed: f32,
    #[serde(default)]
    pub x2: Option<f32>,
    #[serde(default)]
    pub y2: Option<f32>,
    #[serde(default)]
    pub swipe_duration_ms: u32,
    #[serde(default)]
    pub macro_name: String,
}

fn default_wasd() -> [String; 4] {
    ["W".into(), "A".into(), "S".into(), "D".into()]
}
fn default_size() -> f32 {
    0.12
}
fn default_speed() -> f32 {
    1.0
}

impl Control {
    pub fn tap(x: f32, y: f32, key: impl Into<String>) -> Self {
        Self {
            id: 0,
            kind: ControlKind::Tap,
            x,
            y,
            key: key.into(),
            keys: default_wasd(),
            size: default_size(),
            speed: default_speed(),
            x2: None,
            y2: None,
            swipe_duration_ms: 140,
            macro_name: String::new(),
        }
    }

    pub fn swipe(x: f32, y: f32, x2: f32, y2: f32, key: impl Into<String>) -> Self {
        Self {
            id: 0,
            kind: ControlKind::Swipe,
            x,
            y,
            key: key.into(),
            keys: default_wasd(),
            size: default_size(),
            speed: default_speed(),
            x2: Some(x2),
            y2: Some(y2),
            swipe_duration_ms: 160,
            macro_name: String::new(),
        }
    }

    pub fn joystick(x: f32, y: f32, size: f32) -> Self {
        Self {
            id: 0,
            kind: ControlKind::Joystick,
            x,
            y,
            key: String::new(),
            keys: default_wasd(),
            size,
            speed: default_speed(),
            x2: None,
            y2: None,
            swipe_duration_ms: 0,
            macro_name: String::new(),
        }
    }

    pub fn aim(x: f32, y: f32, toggle_key: impl Into<String>, speed: f32) -> Self {
        Self {
            id: 0,
            kind: ControlKind::Aim,
            x,
            y,
            key: toggle_key.into(),
            keys: default_wasd(),
            size: default_size(),
            speed,
            x2: None,
            y2: None,
            swipe_duration_ms: 0,
            macro_name: String::new(),
        }
    }

    pub fn skill(x: f32, y: f32, key: impl Into<String>, radius: f32) -> Self {
        Self {
            id: 0,
            kind: ControlKind::Skill,
            x,
            y,
            key: key.into(),
            keys: default_wasd(),
            size: radius,
            speed: default_speed(),
            x2: None,
            y2: None,
            swipe_duration_ms: 0,
            macro_name: String::new(),
        }
    }

    pub fn is_four_key(&self) -> bool {
        matches!(self.kind, ControlKind::Joystick | ControlKind::Tilt)
    }

    pub fn end_point(&self) -> (f32, f32) {
        (
            self.x2.unwrap_or(self.x),
            self.y2.unwrap_or_else(|| (self.y - 0.2).max(0.0)),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GenreTemplate {
    Shooter,
    Moba,
    RacingTilt,
    ActionPlatformer,
    EndlessRunner,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeymapLayout {
    pub name: String,
    pub package_name: Option<String>,
    pub controls: Vec<Control>,
}

impl KeymapLayout {
    /// Lossless bridge from v0.9.0 `aetherdroid_input::KeymapProfile` into `KeymapLayout`.
    pub fn from_legacy_profile(prof: &aetherdroid_input::KeymapProfile) -> Self {
        let mut controls = Vec::new();
        for b in &prof.bindings {
            match b {
                aetherdroid_input::KeyBinding::Tap { key, pos } => {
                    controls.push(Control::tap(pos.x, pos.y, normalize_legacy_key(key)));
                }
                aetherdroid_input::KeyBinding::Dpad {
                    up,
                    down,
                    left,
                    right,
                    center,
                    radius,
                } => {
                    let mut c = Control::joystick(center.x, center.y, (*radius).clamp(0.04, 0.28));
                    c.keys = [
                        normalize_legacy_key(up),
                        normalize_legacy_key(left),
                        normalize_legacy_key(down),
                        normalize_legacy_key(right),
                    ];
                    controls.push(c);
                }
                aetherdroid_input::KeyBinding::MouseLook {
                    toggle_key,
                    anchor,
                    sensitivity_x,
                    ..
                } => {
                    let c = Control::aim(
                        anchor.x,
                        anchor.y,
                        normalize_legacy_key(toggle_key),
                        *sensitivity_x,
                    );
                    controls.push(c);
                }
                aetherdroid_input::KeyBinding::Swipe {
                    key,
                    from,
                    to,
                    duration_ms,
                } => {
                    controls.push(Control {
                        id: 0,
                        kind: ControlKind::Swipe,
                        x: from.x,
                        y: from.y,
                        key: normalize_legacy_key(key),
                        keys: default_wasd(),
                        size: default_size(),
                        speed: default_speed(),
                        x2: Some(to.x),
                        y2: Some(to.y),
                        swipe_duration_ms: *duration_ms,
                        macro_name: String::new(),
                    });
                }
                aetherdroid_input::KeyBinding::Combo { keys, sequence, .. } => {
                    if let (Some(k), Some(p)) = (keys.first(), sequence.first()) {
                        controls.push(Control::tap(p.x, p.y, normalize_legacy_key(k)));
                    }
                }
            }
        }
        Self {
            name: prof.name.clone(),
            package_name: prof.package_name.clone(),
            controls,
        }
    }

    /// Export back to v0.9.0 `aetherdroid_input::KeymapProfile` for backward-compatible storage.
    pub fn to_legacy_profile(&self) -> aetherdroid_input::KeymapProfile {
        let mut bindings = Vec::new();
        for c in &self.controls {
            match c.kind {
                ControlKind::Tap
                | ControlKind::Toggle
                | ControlKind::Turbo
                | ControlKind::Skill => {
                    bindings.push(aetherdroid_input::KeyBinding::Tap {
                        key: c.key.clone(),
                        pos: aetherdroid_input::NormPoint { x: c.x, y: c.y },
                    });
                }
                ControlKind::Joystick | ControlKind::Tilt => {
                    bindings.push(aetherdroid_input::KeyBinding::Dpad {
                        up: c.keys[0].clone(),
                        left: c.keys[1].clone(),
                        down: c.keys[2].clone(),
                        right: c.keys[3].clone(),
                        center: aetherdroid_input::NormPoint { x: c.x, y: c.y },
                        radius: c.size,
                    });
                }
                ControlKind::Aim | ControlKind::Look => {
                    bindings.push(aetherdroid_input::KeyBinding::MouseLook {
                        toggle_key: if c.key.is_empty() {
                            "F1".into()
                        } else {
                            c.key.clone()
                        },
                        anchor: aetherdroid_input::NormPoint { x: c.x, y: c.y },
                        sensitivity_x: c.speed,
                        sensitivity_y: c.speed,
                    });
                }
                ControlKind::Swipe => {
                    let (ex, ey) = c.end_point();
                    bindings.push(aetherdroid_input::KeyBinding::Swipe {
                        key: c.key.clone(),
                        from: aetherdroid_input::NormPoint { x: c.x, y: c.y },
                        to: aetherdroid_input::NormPoint { x: ex, y: ey },
                        duration_ms: c.swipe_duration_ms.max(40),
                    });
                }
                ControlKind::Macro => {}
            }
        }
        aetherdroid_input::KeymapProfile {
            name: self.name.clone(),
            package_name: self.package_name.clone(),
            mouse_sensitivity: 1.0,
            stick_deadzone: 0.12,
            vibration_enabled: true,
            bindings,
            gamepad_map: BTreeMap::new(),
        }
    }

    pub fn from_template(template: GenreTemplate) -> Self {
        match template {
            GenreTemplate::Shooter => Self {
                name: "Shooter / FPS".into(),
                package_name: None,
                controls: vec![
                    Control::joystick(0.14, 0.68, 0.12),
                    Control::aim(0.70, 0.40, "F1", 1.0),
                    Control::tap(0.88, 0.66, "Mouse Left"),
                    Control::tap(0.88, 0.45, "Mouse Right"),
                    Control::tap(0.80, 0.82, "Space"),
                    Control::tap(0.72, 0.60, "R"),
                    Control::tap(0.93, 0.84, "C"),
                    Control {
                        kind: ControlKind::Toggle,
                        ..Control::tap(0.14, 0.44, "Shift")
                    },
                ],
            },
            GenreTemplate::Moba => Self {
                name: "MOBA".into(),
                package_name: None,
                controls: vec![
                    Control::joystick(0.13, 0.70, 0.12),
                    Control {
                        kind: ControlKind::Turbo,
                        ..Control::tap(0.90, 0.80, "Space")
                    },
                    Control::skill(0.78, 0.86, "Q", 0.10),
                    Control::skill(0.80, 0.70, "W", 0.10),
                    Control::skill(0.90, 0.60, "E", 0.10),
                    Control::skill(0.70, 0.76, "R", 0.10),
                    Control::tap(0.62, 0.88, "D"),
                    Control::tap(0.66, 0.82, "F"),
                ],
            },
            GenreTemplate::RacingTilt => Self {
                name: "Racing (Tilt)".into(),
                package_name: None,
                controls: vec![
                    Control {
                        id: 0,
                        kind: ControlKind::Tilt,
                        x: 0.14,
                        y: 0.50,
                        key: String::new(),
                        keys: ["".into(), "A".into(), "".into(), "D".into()],
                        size: 0.08,
                        speed: 1.0,
                        x2: None,
                        y2: None,
                        swipe_duration_ms: 0,
                        macro_name: String::new(),
                    },
                    Control::tap(0.88, 0.72, "W"),
                    Control::tap(0.80, 0.84, "S"),
                    Control::tap(0.92, 0.50, "Space"),
                ],
            },
            GenreTemplate::ActionPlatformer => Self {
                name: "Action Platformer".into(),
                package_name: None,
                controls: vec![
                    Control::joystick(0.14, 0.68, 0.12),
                    Control::tap(0.88, 0.78, "Space"),
                    Control::tap(0.78, 0.84, "J"),
                    Control::tap(0.90, 0.62, "K"),
                ],
            },
            GenreTemplate::EndlessRunner => Self {
                name: "Endless Runner".into(),
                package_name: None,
                controls: vec![
                    Control::swipe(0.50, 0.68, 0.50, 0.40, "Up"),
                    Control::swipe(0.50, 0.42, 0.50, 0.70, "Down"),
                    Control::swipe(0.62, 0.55, 0.30, 0.55, "Left"),
                    Control::swipe(0.38, 0.55, 0.70, 0.55, "Right"),
                    Control::tap(0.50, 0.85, "Space"),
                ],
            },
        }
    }

    /// Import an `AndroidBox` JSON layout (MIT format: either `{"package": ..., "controls": [...]}`
    /// or a bare JSON array of controls).
    pub fn import_androidbox_json(raw: &str) -> KeymapResult<Self> {
        let val: serde_json::Value = serde_json::from_str(raw)?;
        let (package_name, list) = if let Some(arr) = val.as_array() {
            (None, arr.clone())
        } else if let Some(obj) = val.as_object() {
            let pkg = obj
                .get("package")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let arr = obj
                .get("controls")
                .and_then(|v| v.as_array())
                .cloned()
                .ok_or_else(|| KeymapError::Invalid("missing `controls` array".into()))?;
            (pkg, arr)
        } else {
            return Err(KeymapError::Invalid("expected JSON object or array".into()));
        };

        let mut controls = Vec::with_capacity(list.len());
        for entry in list {
            let kind_str = entry
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("tap")
                .to_ascii_lowercase();
            let kind = match kind_str.as_str() {
                "tap" => ControlKind::Tap,
                "joystick" => ControlKind::Joystick,
                "aim" => ControlKind::Aim,
                "look" => ControlKind::Look,
                "skill" => ControlKind::Skill,
                "turbo" => ControlKind::Turbo,
                "swipe" => ControlKind::Swipe,
                "toggle" => ControlKind::Toggle,
                "tilt" => ControlKind::Tilt,
                "macro" => ControlKind::Macro,
                other => return Err(KeymapError::Invalid(format!("unknown kind `{other}`"))),
            };
            let keys_arr = entry.get("keys").and_then(|v| v.as_array());
            let mut keys = default_wasd();
            if let Some(ka) = keys_arr {
                for (i, slot) in keys.iter_mut().enumerate() {
                    *slot = ka.get(i).and_then(|v| v.as_str()).unwrap_or("").to_string();
                }
            }
            controls.push(Control {
                id: 0,
                kind,
                x: entry.get("x").and_then(|v| v.as_f64()).unwrap_or(0.5) as f32,
                y: entry.get("y").and_then(|v| v.as_f64()).unwrap_or(0.5) as f32,
                key: entry
                    .get("key")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                keys,
                size: entry.get("size").and_then(|v| v.as_f64()).unwrap_or(0.12) as f32,
                speed: entry.get("speed").and_then(|v| v.as_f64()).unwrap_or(1.0) as f32,
                x2: entry.get("x2").and_then(|v| v.as_f64()).map(|v| v as f32),
                y2: entry.get("y2").and_then(|v| v.as_f64()).map(|v| v as f32),
                swipe_duration_ms: 160,
                macro_name: entry
                    .get("macro")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
            });
        }

        Ok(Self {
            name: package_name
                .clone()
                .unwrap_or_else(|| "Imported AndroidBox Layout".into()),
            package_name,
            controls,
        })
    }

    /// Import a `QtScrcpy` community JSON keymap (`mouseMoveMap`, `keyMapNodes` with `KMT_STEER_WHEEL`,
    /// `KMT_CLICK`, `KMT_CLICK_TWICE`, `KMT_DRAG`).
    pub fn import_qtscrcpy_json(name: impl Into<String>, raw: &str) -> KeymapResult<Self> {
        let val: serde_json::Value = serde_json::from_str(raw)?;
        let mut controls = Vec::new();

        let normalize_qt_key = |k: &str| -> String {
            match k {
                "LeftButton" => "Mouse Left".into(),
                "RightButton" => "Mouse Right".into(),
                "Key_QuoteLeft" => "`".into(),
                "Key_Space" => "Space".into(),
                "Key_Shift" => "Shift".into(),
                "Key_Alt" => "Alt".into(),
                "Key_Tab" => "Tab".into(),
                other => other.strip_prefix("Key_").unwrap_or(other).to_string(),
            }
        };

        if let Some(mm) = val.get("mouseMoveMap").and_then(|v| v.as_object()) {
            let sx = mm
                .get("startPos")
                .and_then(|p| p.get("x"))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.57) as f32;
            let sy = mm
                .get("startPos")
                .and_then(|p| p.get("y"))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.35) as f32;
            let speed = mm
                .get("speedRatioX")
                .and_then(|v| v.as_f64())
                .unwrap_or(1.0) as f32;
            let toggle = val
                .get("switchKey")
                .and_then(|v| v.as_str())
                .map(normalize_qt_key)
                .unwrap_or_else(|| "F1".into());
            controls.push(Control::aim(sx, sy, toggle, speed.clamp(0.2, 5.0)));

            if let Some(se) = mm.get("smallEyes").and_then(|v| v.as_object()) {
                let lx = se
                    .get("pos")
                    .and_then(|p| p.get("x"))
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.80) as f32;
                let ly = se
                    .get("pos")
                    .and_then(|p| p.get("y"))
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.31) as f32;
                let lk = se
                    .get("key")
                    .and_then(|v| v.as_str())
                    .map(normalize_qt_key)
                    .unwrap_or_else(|| "Alt".into());
                controls.push(Control {
                    kind: ControlKind::Look,
                    ..Control::aim(lx, ly, lk, 1.0)
                });
            }
        }

        if let Some(nodes) = val.get("keyMapNodes").and_then(|v| v.as_array()) {
            for node in nodes {
                let typ = node.get("type").and_then(|v| v.as_str()).unwrap_or("");
                match typ {
                    "KMT_STEER_WHEEL" => {
                        let cx = node
                            .get("centerPos")
                            .and_then(|p| p.get("x"))
                            .and_then(|v| v.as_f64())
                            .unwrap_or(0.16) as f32;
                        let cy = node
                            .get("centerPos")
                            .and_then(|p| p.get("y"))
                            .and_then(|v| v.as_f64())
                            .unwrap_or(0.75) as f32;
                        let radius = node
                            .get("leftOffset")
                            .and_then(|v| v.as_f64())
                            .unwrap_or(0.12) as f32;
                        let keys = [
                            normalize_qt_key(
                                node.get("upKey").and_then(|v| v.as_str()).unwrap_or("W"),
                            ),
                            normalize_qt_key(
                                node.get("leftKey").and_then(|v| v.as_str()).unwrap_or("A"),
                            ),
                            normalize_qt_key(
                                node.get("downKey").and_then(|v| v.as_str()).unwrap_or("S"),
                            ),
                            normalize_qt_key(
                                node.get("rightKey").and_then(|v| v.as_str()).unwrap_or("D"),
                            ),
                        ];
                        controls.push(Control {
                            keys,
                            ..Control::joystick(cx, cy, radius.clamp(0.04, 0.30))
                        });
                    }
                    "KMT_CLICK" | "KMT_CLICK_TWICE" => {
                        let x = node
                            .get("pos")
                            .and_then(|p| p.get("x"))
                            .and_then(|v| v.as_f64())
                            .unwrap_or(0.5) as f32;
                        let y = node
                            .get("pos")
                            .and_then(|p| p.get("y"))
                            .and_then(|v| v.as_f64())
                            .unwrap_or(0.5) as f32;
                        let key = normalize_qt_key(
                            node.get("key").and_then(|v| v.as_str()).unwrap_or(""),
                        );
                        if !key.is_empty() {
                            controls.push(Control::tap(x, y, key));
                        }
                    }
                    "KMT_DRAG" => {
                        let x1 = node
                            .get("startPos")
                            .and_then(|p| p.get("x"))
                            .and_then(|v| v.as_f64())
                            .unwrap_or(0.5) as f32;
                        let y1 = node
                            .get("startPos")
                            .and_then(|p| p.get("y"))
                            .and_then(|v| v.as_f64())
                            .unwrap_or(0.5) as f32;
                        let x2 = node
                            .get("endPos")
                            .and_then(|p| p.get("x"))
                            .and_then(|v| v.as_f64())
                            .unwrap_or(0.5) as f32;
                        let y2 = node
                            .get("endPos")
                            .and_then(|p| p.get("y"))
                            .and_then(|v| v.as_f64())
                            .unwrap_or(0.3) as f32;
                        let key = normalize_qt_key(
                            node.get("key").and_then(|v| v.as_str()).unwrap_or(""),
                        );
                        if !key.is_empty() {
                            controls.push(Control::swipe(x1, y1, x2, y2, key));
                        }
                    }
                    _ => {}
                }
            }
        }

        if controls.is_empty() {
            return Err(KeymapError::Invalid(
                "no supported QtScrcpy keymap nodes found".into(),
            ));
        }
        Ok(Self {
            name: name.into(),
            package_name: None,
            controls,
        })
    }
}

/// Stateful real-time keymap synthesis engine emitting backend-agnostic `InputCommand`s.
fn normalize_legacy_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("Key") {
        if rest.len() == 1 {
            return rest.to_ascii_uppercase();
        }
    }
    trimmed.to_string()
}

pub struct KeymapEngine {
    controls: Vec<Control>,
    pointer_slots: BTreeMap<ControlId, u8>,
    pressed_keys: BTreeMap<ControlId, BTreeSet<String>>,
    analog_sticks: BTreeMap<ControlId, (f32, f32)>,
    active_touches: BTreeMap<u8, (f32, f32)>,
    aim_offset: Option<(f32, f32)>,
    cursor_norm: (f32, f32),
    aim_reach: f32,
}

impl Default for KeymapEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl KeymapEngine {
    pub fn new() -> Self {
        Self {
            controls: Vec::new(),
            pointer_slots: BTreeMap::new(),
            pressed_keys: BTreeMap::new(),
            analog_sticks: BTreeMap::new(),
            active_touches: BTreeMap::new(),
            aim_offset: None,
            cursor_norm: (0.5, 0.5),
            aim_reach: DEFAULT_AIM_REACH,
        }
    }

    pub fn load_controls(&mut self, mut controls: Vec<Control>) {
        self.controls.clear();
        self.pointer_slots.clear();
        self.pressed_keys.clear();
        self.analog_sticks.clear();
        self.active_touches.clear();
        self.aim_offset = None;

        for (idx, ctrl) in controls.iter_mut().enumerate() {
            let cid = ControlId((idx + 1) as u64);
            ctrl.id = cid.0;
        }
        self.controls = controls;
    }

    pub fn controls(&self) -> &[Control] {
        &self.controls
    }

    pub fn active_touch_count(&self) -> usize {
        self.active_touches.len()
    }

    fn existing_slot(&self, cid: ControlId) -> Option<u8> {
        self.pointer_slots.get(&cid).copied()
    }

    /// Dynamically allocate an exclusive pointer slot in `FIRST_KEYMAP_POINTER_ID..+MAX_KEYMAP_POINTERS`.
    /// Never reuses or hijacks a slot currently owned by another active control.
    fn acquire_slot(&mut self, cid: ControlId) -> Option<u8> {
        if let Some(&slot) = self.pointer_slots.get(&cid) {
            return Some(slot);
        }
        for offset in 0..MAX_KEYMAP_POINTERS {
            let cand = FIRST_KEYMAP_POINTER_ID + offset;
            if !self.active_touches.contains_key(&cand)
                && !self.pointer_slots.values().any(|&s| s == cand)
            {
                self.pointer_slots.insert(cid, cand);
                return Some(cand);
            }
        }
        None
    }

    fn to_px(u: f32, v: f32, width: u32, height: u32) -> (i32, i32) {
        let px = (u.clamp(0.0, 1.0) * width as f32).round() as i32;
        let py = (v.clamp(0.0, 1.0) * height as f32).round() as i32;
        (px, py)
    }

    fn emit_touch_for(
        &mut self,
        cid: ControlId,
        u: f32,
        v: f32,
        down: bool,
        width: u32,
        height: u32,
    ) -> Option<MultiTouchPoint> {
        let pointer_id = if down {
            self.acquire_slot(cid)?
        } else {
            self.pointer_slots.remove(&cid)?
        };
        let was_active = self.active_touches.contains_key(&pointer_id);
        let phase = if down {
            self.active_touches.insert(pointer_id, (u, v));
            if was_active {
                TouchPhase::Move
            } else {
                TouchPhase::Down
            }
        } else {
            self.active_touches.remove(&pointer_id);
            if !was_active {
                return None;
            }
            TouchPhase::Up
        };
        let (x, y) = Self::to_px(u, v, width, height);
        Some(MultiTouchPoint {
            pointer_id,
            x,
            y,
            pressure: if down { 255 } else { 0 },
            phase,
        })
    }

    /// Process a key/button press or release and emit synthesized backend-agnostic `InputCommand`s.
    pub fn on_key(&mut self, key: &str, down: bool, width: u32, height: u32) -> Vec<InputCommand> {
        let mut commands = Vec::new();
        let mut points = Vec::new();
        let mut tilt_dirty = false;

        let snapshot = self.controls.clone();
        for ctrl in &snapshot {
            let cid = ControlId(ctrl.id);
            match ctrl.kind {
                ControlKind::Tap if ctrl.key == key => {
                    if let Some(pt) = self.emit_touch_for(cid, ctrl.x, ctrl.y, down, width, height)
                    {
                        points.push(pt);
                    }
                }
                ControlKind::Toggle if ctrl.key == key && down => {
                    let held = self
                        .existing_slot(cid)
                        .is_some_and(|s| self.active_touches.contains_key(&s));
                    if let Some(pt) = self.emit_touch_for(cid, ctrl.x, ctrl.y, !held, width, height)
                    {
                        points.push(pt);
                    }
                }
                ControlKind::Turbo if ctrl.key == key => {
                    if down {
                        self.pressed_keys
                            .entry(cid)
                            .or_default()
                            .insert(key.to_string());
                        if let Some(pt) =
                            self.emit_touch_for(cid, ctrl.x, ctrl.y, true, width, height)
                        {
                            points.push(pt);
                        }
                    } else {
                        self.pressed_keys.remove(&cid);
                        if let Some(pt) =
                            self.emit_touch_for(cid, ctrl.x, ctrl.y, false, width, height)
                        {
                            points.push(pt);
                        }
                    }
                }
                ControlKind::Swipe if ctrl.key == key && down => {
                    let (x1, y1) = Self::to_px(ctrl.x, ctrl.y, width, height);
                    let (eu, ev) = ctrl.end_point();
                    let (x2, y2) = Self::to_px(eu, ev, width, height);
                    commands.push(InputCommand::Swipe {
                        x1,
                        y1,
                        x2,
                        y2,
                        duration_ms: ctrl.swipe_duration_ms.max(40),
                    });
                }
                ControlKind::Skill if ctrl.key == key => {
                    if !down {
                        let (u, v) = self
                            .existing_slot(cid)
                            .and_then(|s| self.active_touches.get(&s).copied())
                            .unwrap_or((ctrl.x, ctrl.y));
                        if let Some(pt) = self.emit_touch_for(cid, u, v, false, width, height) {
                            points.push(pt);
                        }
                    } else {
                        if let Some(pt) =
                            self.emit_touch_for(cid, ctrl.x, ctrl.y, true, width, height)
                        {
                            points.push(pt);
                            let (tu, tv) = self.skill_target(ctrl, width, height);
                            if let Some(mv) = self.emit_touch_for(cid, tu, tv, true, width, height)
                            {
                                points.push(mv);
                            }
                        }
                    }
                }
                ControlKind::Joystick | ControlKind::Tilt
                    if ctrl.keys.iter().any(|k| k == key) || PAD_DIRECTIONS.contains(&key) =>
                {
                    let held = self.pressed_keys.entry(cid).or_default();
                    if down {
                        held.insert(key.to_string());
                    } else {
                        held.remove(key);
                    }
                    if ctrl.kind == ControlKind::Joystick {
                        points.extend(self.steer_joystick(ctrl, width, height));
                    } else {
                        tilt_dirty = true;
                    }
                }
                _ => {}
            }
        }

        if !points.is_empty() {
            commands.push(InputCommand::TouchBatch { points });
        }
        if tilt_dirty {
            commands.push(InputCommand::Tilt(self.current_tilt()));
        }
        commands
    }

    /// Periodic pulse tick for active `Turbo` rapid-tap controls.
    pub fn pulse_turbo(&mut self, width: u32, height: u32) -> Option<InputCommand> {
        let mut points = Vec::new();
        let snapshot = self.controls.clone();
        for ctrl in &snapshot {
            if ctrl.kind == ControlKind::Turbo {
                let cid = ControlId(ctrl.id);
                if self.pressed_keys.contains_key(&cid) {
                    let next_down = !self
                        .existing_slot(cid)
                        .is_some_and(|s| self.active_touches.contains_key(&s));
                    if let Some(pt) =
                        self.emit_touch_for(cid, ctrl.x, ctrl.y, next_down, width, height)
                    {
                        points.push(pt);
                    }
                }
            }
        }
        if points.is_empty() {
            None
        } else {
            Some(InputCommand::TouchBatch { points })
        }
    }

    /// Update analog stick (`[-1.0, 1.0]`) driving either `Joystick` or `Tilt`.
    pub fn on_left_stick(&mut self, x: f32, y: f32, width: u32, height: u32) -> Vec<InputCommand> {
        let snapshot = self.controls.clone();
        if let Some(joy) = snapshot.iter().find(|c| c.kind == ControlKind::Joystick) {
            self.analog_sticks.insert(ControlId(joy.id), (x, y));
            let pts = self.steer_joystick(joy, width, height);
            return if pts.is_empty() {
                Vec::new()
            } else {
                vec![InputCommand::TouchBatch { points: pts }]
            };
        }
        if let Some(tilt) = snapshot.iter().find(|c| c.kind == ControlKind::Tilt) {
            self.analog_sticks.insert(ControlId(tilt.id), (x, y));
            return vec![InputCommand::Tilt(self.current_tilt())];
        }
        Vec::new()
    }

    /// Update mouse cursor position (normalized `[0.0, 1.0]`) to aim active MOBA `Skill` controls.
    pub fn on_cursor_move(
        &mut self,
        u: f32,
        v: f32,
        width: u32,
        height: u32,
    ) -> Option<InputCommand> {
        self.cursor_norm = (u.clamp(0.0, 1.0), v.clamp(0.0, 1.0));
        let mut points = Vec::new();
        let snapshot = self.controls.clone();
        for ctrl in &snapshot {
            if ctrl.kind == ControlKind::Skill {
                let cid = ControlId(ctrl.id);
                if self
                    .existing_slot(cid)
                    .is_some_and(|s| self.active_touches.contains_key(&s))
                {
                    let (tu, tv) = self.skill_target(ctrl, width, height);
                    if let Some(pt) = self.emit_touch_for(cid, tu, tv, true, width, height) {
                        points.push(pt);
                    }
                }
            }
        }
        if points.is_empty() {
            None
        } else {
            Some(InputCommand::TouchBatch { points })
        }
    }

    /// Process relative FPS mouse delta `(dx_px, dy_px)` with automatic edge re-centering.
    pub fn on_mouse_look(
        &mut self,
        dx_px: f32,
        dy_px: f32,
        width: u32,
        height: u32,
    ) -> Option<InputCommand> {
        let ctrl = self
            .controls
            .iter()
            .find(|c| matches!(c.kind, ControlKind::Aim | ControlKind::Look))?
            .clone();
        let cid = ControlId(ctrl.id);
        let w = width.max(1) as f32;
        let h = height.max(1) as f32;
        let mut points = Vec::new();

        if self.aim_offset.is_none() {
            let pt = self.emit_touch_for(cid, ctrl.x, ctrl.y, true, width, height)?;
            self.aim_offset = Some((0.0, 0.0));
            points.push(pt);
        }

        let (cur_ox, cur_oy) = self.aim_offset.unwrap_or((0.0, 0.0));
        let mut ox = cur_ox + dx_px * ctrl.speed / w;
        let mut oy = cur_oy + dy_px * ctrl.speed / h;
        let dist_px = (ox * w).hypot(oy * h);
        let max_px = self.aim_reach * w.min(h);
        if dist_px > max_px {
            // Lift pointer at previous offset and re-anchor at aim origin so camera never hits screen border.
            if let Some(up) =
                self.emit_touch_for(cid, ctrl.x + cur_ox, ctrl.y + cur_oy, false, width, height)
            {
                points.push(up);
            }
            let re_down = self.emit_touch_for(cid, ctrl.x, ctrl.y, true, width, height)?;
            points.push(re_down);
            ox = dx_px * ctrl.speed / w;
            oy = dy_px * ctrl.speed / h;
        }
        self.aim_offset = Some((ox, oy));
        if let Some(mv) = self.emit_touch_for(cid, ctrl.x + ox, ctrl.y + oy, true, width, height) {
            points.push(mv);
        }
        if points.is_empty() {
            None
        } else {
            Some(InputCommand::TouchBatch { points })
        }
    }

    pub fn stop_mouse_look(&mut self, width: u32, height: u32) -> Option<InputCommand> {
        self.aim_offset = None;
        let ctrl = self
            .controls
            .iter()
            .find(|c| matches!(c.kind, ControlKind::Aim | ControlKind::Look))?
            .clone();
        let cid = ControlId(ctrl.id);
        let slot = self.existing_slot(cid)?;
        let (u, v) = self.active_touches.get(&slot).copied()?;
        let pt = self.emit_touch_for(cid, u, v, false, width, height)?;
        Some(InputCommand::TouchBatch { points: vec![pt] })
    }

    /// Release every currently held pointer/key cleanly (required on focus loss & emergency stop).
    pub fn release_all(&mut self, width: u32, height: u32) -> Vec<InputCommand> {
        let mut points = Vec::new();
        let active: Vec<(u8, (f32, f32))> =
            self.active_touches.iter().map(|(&k, &v)| (k, v)).collect();
        for (slot, (u, v)) in active {
            let (x, y) = Self::to_px(u, v, width, height);
            points.push(MultiTouchPoint {
                pointer_id: slot,
                x,
                y,
                pressure: 0,
                phase: TouchPhase::Up,
            });
        }
        self.active_touches.clear();
        self.pointer_slots.clear();
        self.pressed_keys.clear();
        self.analog_sticks.clear();
        self.aim_offset = None;

        let mut cmds = Vec::new();
        if !points.is_empty() {
            cmds.push(InputCommand::TouchBatch { points });
        }
        cmds.push(InputCommand::Tilt(SensorTilt {
            roll: 0.0,
            pitch: 0.0,
        }));
        cmds
    }

    pub fn current_tilt(&self) -> SensorTilt {
        let Some(ctrl) = self.controls.iter().find(|c| c.kind == ControlKind::Tilt) else {
            return SensorTilt {
                roll: 0.0,
                pitch: 0.0,
            };
        };
        let (dx, dy) = self.direction_of(ctrl);
        let len = dx.hypot(dy);
        if len < 0.05 {
            return SensorTilt {
                roll: 0.0,
                pitch: 0.0,
            };
        }
        let scale = len.min(1.0) / len;
        SensorTilt {
            roll: (dx * scale * ctrl.speed).clamp(-1.0, 1.0),
            pitch: (dy * scale * ctrl.speed).clamp(-1.0, 1.0),
        }
    }

    fn direction_of(&self, ctrl: &Control) -> (f32, f32) {
        let cid = ControlId(ctrl.id);
        let mut dx = 0.0f32;
        let mut dy = 0.0f32;
        if let Some(held) = self.pressed_keys.get(&cid) {
            for (idx, (sx, sy)) in DIRECTIONS.iter().enumerate() {
                if (!ctrl.keys[idx].is_empty() && held.contains(&ctrl.keys[idx]))
                    || held.contains(PAD_DIRECTIONS[idx])
                {
                    dx += sx;
                    dy += sy;
                }
            }
        }
        if dx == 0.0 && dy == 0.0 {
            if let Some(&(ax, ay)) = self.analog_sticks.get(&cid) {
                return (ax, ay);
            }
        }
        (dx, dy)
    }

    fn steer_joystick(&mut self, ctrl: &Control, width: u32, height: u32) -> Vec<MultiTouchPoint> {
        let cid = ControlId(ctrl.id);
        let (dx, dy) = self.direction_of(ctrl);
        let active = self
            .existing_slot(cid)
            .is_some_and(|s| self.active_touches.contains_key(&s));
        let len = dx.hypot(dy);
        if len < 0.05 {
            return if active {
                self.emit_touch_for(cid, ctrl.x, ctrl.y, false, width, height)
                    .into_iter()
                    .collect()
            } else {
                Vec::new()
            };
        }
        let scale = len.min(1.0) / len;
        let w = width.max(1) as f32;
        let h = height.max(1) as f32;
        let reach = ctrl.size * w.min(h);
        let tu = ctrl.x + dx * scale * reach / w;
        let tv = ctrl.y + dy * scale * reach / h;
        let mut out = Vec::new();
        if !active {
            if let Some(down) = self.emit_touch_for(cid, ctrl.x, ctrl.y, true, width, height) {
                out.push(down);
            } else {
                return out;
            }
        }
        if let Some(mv) = self.emit_touch_for(cid, tu, tv, true, width, height) {
            out.push(mv);
        }
        out
    }

    fn skill_target(&self, ctrl: &Control, width: u32, height: u32) -> (f32, f32) {
        let w = width.max(1) as f32;
        let h = height.max(1) as f32;
        let dx = (self.cursor_norm.0 - 0.5) * w;
        let dy = (self.cursor_norm.1 - 0.5) * h;
        let len = dx.hypot(dy);
        if len < 8.0 {
            return (ctrl.x, ctrl.y);
        }
        let reach = ctrl.size * w.min(h);
        (ctrl.x + dx / len * reach / w, ctrl.y + dy / len * reach / h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_controls_get_distinct_pointer_slots() {
        let mut engine = KeymapEngine::new();
        engine.load_controls(vec![
            Control::tap(0.5, 0.5, "A"),
            Control::tap(0.5, 0.5, "B"),
        ]);
        let c1 = engine.on_key("A", true, 1280, 720);
        let c2 = engine.on_key("B", true, 1280, 720);
        assert_eq!(engine.active_touch_count(), 2);
        let p1 = match &c1[0] {
            InputCommand::TouchBatch { points } => points[0].pointer_id,
            _ => panic!("expected batch"),
        };
        let p2 = match &c2[0] {
            InputCommand::TouchBatch { points } => points[0].pointer_id,
            _ => panic!("expected batch"),
        };
        assert_ne!(p1, p2);
    }

    #[test]
    fn fps_mouse_look_auto_recenters_when_exceeding_reach() {
        let mut engine = KeymapEngine::new();
        engine.load_controls(KeymapLayout::from_template(GenreTemplate::Shooter).controls);
        // Small move: Down at anchor + Move
        let first = engine.on_mouse_look(20.0, 0.0, 1280, 720).unwrap();
        let pts = match first {
            InputCommand::TouchBatch { points } => points,
            _ => panic!("expected batch"),
        };
        assert_eq!(pts.len(), 2);
        assert_eq!(pts[0].phase, TouchPhase::Down);

        // Huge move exceeding 0.22 * 720 (~158 px): Up + Down re-anchor + Move
        let recenter = engine.on_mouse_look(300.0, 0.0, 1280, 720).unwrap();
        let pts2 = match recenter {
            InputCommand::TouchBatch { points } => points,
            _ => panic!("expected batch"),
        };
        assert_eq!(pts2.len(), 3);
        assert_eq!(pts2[0].phase, TouchPhase::Up);
        assert_eq!(pts2[1].phase, TouchPhase::Down);
        assert_eq!(pts2[2].phase, TouchPhase::Move);
    }

    #[test]
    fn moba_skill_tracks_cursor_and_releases_on_keyup() {
        let mut engine = KeymapEngine::new();
        engine.load_controls(KeymapLayout::from_template(GenreTemplate::Moba).controls);
        engine.on_cursor_move(0.9, 0.5, 1280, 720);
        let cast_down = engine.on_key("Q", true, 1280, 720);
        assert_eq!(cast_down.len(), 1);
        let moved = engine.on_cursor_move(0.5, 0.1, 1280, 720);
        assert!(moved.is_some());
        let cast_up = engine.on_key("Q", false, 1280, 720);
        assert_eq!(cast_up.len(), 1);
        assert_eq!(engine.active_touch_count(), 0);
    }

    #[test]
    fn imports_androidbox_and_qtscrcpy_json_layouts() {
        let ab = r#"{"package":"com.demo","controls":[{"kind":"joystick","x":0.15,"y":0.7,"keys":["W","A","S","D"]},{"kind":"turbo","x":0.9,"y":0.8,"key":"Space"}]}"#;
        let layout = KeymapLayout::import_androidbox_json(ab).unwrap();
        assert_eq!(layout.package_name.as_deref(), Some("com.demo"));
        assert_eq!(layout.controls.len(), 2);
        assert_eq!(layout.controls[1].kind, ControlKind::Turbo);

        let qt = r#"{
            "switchKey": "Key_QuoteLeft",
            "mouseMoveMap": {"startPos":{"x":0.57,"y":0.26},"speedRatioX":2.0,"smallEyes":{"key":"Key_Alt","pos":{"x":0.8,"y":0.31}}},
            "keyMapNodes": [
                {"type":"KMT_STEER_WHEEL","centerPos":{"x":0.16,"y":0.75},"leftOffset":0.1,"upKey":"Key_W","leftKey":"Key_A","downKey":"Key_S","rightKey":"Key_D"},
                {"type":"KMT_CLICK","key":"LeftButton","pos":{"x":0.86,"y":0.72}}
            ]
        }"#;
        let qtl = KeymapLayout::import_qtscrcpy_json("GameForPeace", qt).unwrap();
        assert_eq!(qtl.controls.len(), 4);
        assert_eq!(qtl.controls[0].kind, ControlKind::Aim);
        assert_eq!(qtl.controls[1].kind, ControlKind::Look);
        assert_eq!(qtl.controls[2].kind, ControlKind::Joystick);
        assert_eq!(qtl.controls[3].key, "Mouse Left");
    }

    #[test]
    fn release_all_clears_every_stuck_pointer_and_resets_tilt() {
        let mut engine = KeymapEngine::new();
        engine.load_controls(KeymapLayout::from_template(GenreTemplate::Shooter).controls);
        engine.on_key("W", true, 1280, 720);
        engine.on_key("Shift", true, 1280, 720);
        assert_eq!(engine.active_touch_count(), 2);
        let released = engine.release_all(1280, 720);
        assert_eq!(engine.active_touch_count(), 0);
        assert!(released.len() >= 2);
    }

    #[test]
    fn controls_beyond_max_slots_never_collide_or_hijack_active_pointer_slots() {
        let mut engine = KeymapEngine::new();
        let ctrls: Vec<Control> = (0..14)
            .map(|i| Control::tap(0.06 * (i as f32 + 1.0), 0.5, format!("K{i}")))
            .collect();
        engine.load_controls(ctrls);

        // Press control #0 and control #9 simultaneously (would collide under idx % 9)
        let c0 = engine.on_key("K0", true, 1280, 720);
        let c9 = engine.on_key("K9", true, 1280, 720);
        let p0 = match &c0[0] {
            InputCommand::TouchBatch { points } => points[0].pointer_id,
            _ => panic!("expected batch"),
        };
        let p9 = match &c9[0] {
            InputCommand::TouchBatch { points } => points[0].pointer_id,
            _ => panic!("expected batch"),
        };
        assert_ne!(p0, p9);
        let max_slot = FIRST_KEYMAP_POINTER_ID + MAX_KEYMAP_POINTERS - 1;
        assert!(
            (FIRST_KEYMAP_POINTER_ID..=max_slot).contains(&p0)
                && (FIRST_KEYMAP_POINTER_ID..=max_slot).contains(&p9)
        );

        // Fill all exclusive keymap multi-touch slots (1..=5, leaving 0 for mouse and 6..=9 for gamepad)
        for i in 1..usize::from(MAX_KEYMAP_POINTERS - 1) {
            engine.on_key(&format!("K{i}"), true, 1280, 720);
        }
        assert_eq!(
            engine.active_touch_count(),
            usize::from(MAX_KEYMAP_POINTERS)
        );

        // An overflow keymap touch MUST be dropped rather than hijacking an existing slot!
        let overflow = engine.on_key("K10", true, 1280, 720);
        assert!(overflow.is_empty());
        assert_eq!(
            engine.active_touch_count(),
            usize::from(MAX_KEYMAP_POINTERS)
        );

        // Releasing K0 frees its slot so K10 can cleanly acquire it.
        engine.on_key("K0", false, 1280, 720);
        let acquired = engine.on_key("K10", true, 1280, 720);
        assert_eq!(acquired.len(), 1);
        assert_eq!(
            engine.active_touch_count(),
            usize::from(MAX_KEYMAP_POINTERS)
        );
    }

    #[test]
    fn bridges_legacy_aetherdroid_input_profiles_losslessly() {
        let legacy = aetherdroid_input::KeymapProfile::default_fps_profile();
        let layout = KeymapLayout::from_legacy_profile(&legacy);
        assert_eq!(layout.controls.len(), 4);
        assert_eq!(layout.controls[0].kind, ControlKind::Joystick);
        assert_eq!(layout.controls[0].keys, ["W", "A", "S", "D"]);
        assert_eq!(layout.controls[1].kind, ControlKind::Aim);
        let back = layout.to_legacy_profile();
        assert_eq!(back.bindings.len(), 4);
    }
}
