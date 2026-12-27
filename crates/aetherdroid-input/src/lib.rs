//! Low-latency keyboard/mouse/touch/multi-touch/gamepad input engine, per-game
//! keymapping profiles, swipe/gesture synthesis, and input recording/playback.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum InputError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("profile parse error: {0}")]
    Parse(String),
}

pub type Result<T> = std::result::Result<T, InputError>;

/// Normalized screen coordinate in [0.0, 1.0] so keymaps scale cleanly across resolutions.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct NormPoint {
    pub x: f32,
    pub y: f32,
}

impl NormPoint {
    pub fn to_pixels(self, width: u32, height: u32) -> (i32, i32) {
        let px = (self.x.clamp(0.0, 1.0) * width as f32).round() as i32;
        let py = (self.y.clamp(0.0, 1.0) * height as f32).round() as i32;
        (px, py)
    }
}

/// Multi-touch event synthesized for the Android guest.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TouchEvent {
    Down {
        pointer_id: u8,
        x: i32,
        y: i32,
    },
    Move {
        pointer_id: u8,
        x: i32,
        y: i32,
    },
    Up {
        pointer_id: u8,
        x: i32,
        y: i32,
    },
    Swipe {
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        duration_ms: u32,
    },
}

/// Keymapping control binding.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum KeyBinding {
    Tap {
        key: String,
        pos: NormPoint,
    },
    Dpad {
        up: String,
        down: String,
        left: String,
        right: String,
        center: NormPoint,
        radius: f32,
    },
    MouseLook {
        toggle_key: String,
        anchor: NormPoint,
        sensitivity_x: f32,
        sensitivity_y: f32,
    },
    Swipe {
        key: String,
        from: NormPoint,
        to: NormPoint,
        duration_ms: u32,
    },
    Combo {
        keys: Vec<String>,
        sequence: Vec<NormPoint>,
        interval_ms: u32,
    },
}

/// Per-game input profile with mouse sensitivity, controller dead-zone, and bindings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeymapProfile {
    pub name: String,
    pub package_name: Option<String>,
    pub mouse_sensitivity: f32,
    pub stick_deadzone: f32,
    pub vibration_enabled: bool,
    pub bindings: Vec<KeyBinding>,
    pub gamepad_map: BTreeMap<String, NormPoint>,
}

impl KeymapProfile {
    pub fn default_fps_profile() -> Self {
        let mut gamepad_map = BTreeMap::new();
        gamepad_map.insert("A".into(), NormPoint { x: 0.88, y: 0.78 });
        gamepad_map.insert("B".into(), NormPoint { x: 0.80, y: 0.85 });
        gamepad_map.insert("RT".into(), NormPoint { x: 0.90, y: 0.62 });
        Self {
            name: "Default Shooter / Action".into(),
            package_name: None,
            mouse_sensitivity: 1.0,
            stick_deadzone: 0.12,
            vibration_enabled: true,
            bindings: vec![
                KeyBinding::Dpad {
                    up: "KeyW".into(),
                    down: "KeyS".into(),
                    left: "KeyA".into(),
                    right: "KeyD".into(),
                    center: NormPoint { x: 0.16, y: 0.74 },
                    radius: 0.10,
                },
                KeyBinding::MouseLook {
                    toggle_key: "F1".into(),
                    anchor: NormPoint { x: 0.65, y: 0.50 },
                    sensitivity_x: 1.0,
                    sensitivity_y: 1.0,
                },
                KeyBinding::Tap {
                    key: "Space".into(),
                    pos: NormPoint { x: 0.90, y: 0.78 },
                },
                KeyBinding::Tap {
                    key: "KeyR".into(),
                    pos: NormPoint { x: 0.82, y: 0.72 },
                },
            ],
            gamepad_map,
        }
    }

    pub fn save_json(&self, path: &Path) -> Result<()> {
        let txt =
            serde_json::to_string_pretty(self).map_err(|e| InputError::Parse(e.to_string()))?;
        fs::write(path, txt)?;
        Ok(())
    }

    pub fn load_json(path: &Path) -> Result<Self> {
        let txt = fs::read_to_string(path)?;
        serde_json::from_str(&txt).map_err(|e| InputError::Parse(e.to_string()))
    }

    /// Translate a key press into synthesized Android touch events for the target viewport size.
    pub fn translate_key(&self, key: &str, width: u32, height: u32) -> Vec<TouchEvent> {
        let mut out = Vec::new();
        for b in &self.bindings {
            match b {
                KeyBinding::Tap { key: k, pos } if k == key => {
                    let (x, y) = pos.to_pixels(width, height);
                    out.push(TouchEvent::Down {
                        pointer_id: 0,
                        x,
                        y,
                    });
                    out.push(TouchEvent::Up {
                        pointer_id: 0,
                        x,
                        y,
                    });
                }
                KeyBinding::Swipe {
                    key: k,
                    from,
                    to,
                    duration_ms,
                } if k == key => {
                    let (x1, y1) = from.to_pixels(width, height);
                    let (x2, y2) = to.to_pixels(width, height);
                    out.push(TouchEvent::Swipe {
                        x1,
                        y1,
                        x2,
                        y2,
                        duration_ms: *duration_ms,
                    });
                }
                _ => {}
            }
        }
        out
    }
}

/// Apply radial dead-zone filtering to analog stick input in `[-1.0, 1.0]`.
pub fn apply_deadzone(x: f32, y: f32, deadzone: f32) -> (f32, f32) {
    let mag = (x * x + y * y).sqrt();
    if mag <= deadzone {
        (0.0, 0.0)
    } else {
        let scaled = ((mag - deadzone) / (1.0 - deadzone)).min(1.0);
        (x / mag * scaled, y / mag * scaled)
    }
}

/// Recorded input frame for deterministic input recording and playback.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordedInputStep {
    pub offset_ms: u64,
    pub event: TouchEvent,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InputRecording {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub steps: Vec<RecordedInputStep>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keymap_translates_tap_to_pixels() {
        let prof = KeymapProfile::default_fps_profile();
        let events = prof.translate_key("Space", 1920, 1080);
        assert_eq!(events.len(), 2);
        match events[0] {
            TouchEvent::Down { x, y, .. } => {
                assert_eq!(x, 1728);
                assert_eq!(y, 842);
            }
            _ => panic!("expected Down event"),
        }
    }

    #[test]
    fn analog_deadzone_filters_drift() {
        assert_eq!(apply_deadzone(0.05, 0.05, 0.12), (0.0, 0.0));
        let (x, y) = apply_deadzone(1.0, 0.0, 0.12);
        assert!((x - 1.0).abs() < 1e-4 && y.abs() < 1e-4);
    }

    #[test]
    fn analog_deadzone_clamps_diagonal_magnitude_to_unit_circle() {
        let (x, y) = apply_deadzone(1.0, 1.0, 0.10);
        let mag = (x * x + y * y).sqrt();
        assert!(
            (mag - 1.0).abs() < 1e-4,
            "expected unit magnitude, got {mag}"
        );
        assert!((x - y).abs() < 1e-4);
    }

    #[test]
    fn norm_point_clamps_out_of_bounds_coordinates() {
        assert_eq!(NormPoint { x: -0.5, y: 1.8 }.to_pixels(1280, 720), (0, 720));
        assert_eq!(
            NormPoint { x: 0.5, y: 0.5 }.to_pixels(1280, 720),
            (640, 360)
        );
    }

    #[test]
    fn keymap_swipe_and_json_roundtrip_preserve_bindings() {
        let mut prof = KeymapProfile::default_fps_profile();
        prof.bindings.push(KeyBinding::Swipe {
            key: "KeyQ".into(),
            from: NormPoint { x: 0.2, y: 0.5 },
            to: NormPoint { x: 0.8, y: 0.5 },
            duration_ms: 150,
        });
        let ev = prof.translate_key("KeyQ", 1000, 500);
        assert_eq!(ev.len(), 1);
        match ev[0] {
            TouchEvent::Swipe {
                x1,
                y1,
                x2,
                y2,
                duration_ms,
            } => {
                assert_eq!((x1, y1, x2, y2, duration_ms), (200, 250, 800, 250, 150));
            }
            _ => panic!("expected Swipe"),
        }
        let tmp = std::env::temp_dir().join("aetherdroid_test_keymap.json");
        prof.save_json(&tmp).unwrap();
        let loaded = KeymapProfile::load_json(&tmp).unwrap();
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(loaded.name, prof.name);
        assert_eq!(loaded.bindings.len(), prof.bindings.len());
    }
}
