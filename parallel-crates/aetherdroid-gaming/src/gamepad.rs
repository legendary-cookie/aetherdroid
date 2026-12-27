//! Native zero-dependency Windows XInput gamepad poller with throttled disconnected-slot
//! scanning (avoiding Windows XInput polling stalls), radial deadzone filtering, trigger
//! thresholds, and multi-controller state merging.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

pub const DEFAULT_DEADZONE: f32 = 0.22;
pub const DEFAULT_TRIGGER_THRESHOLD: f32 = 0.25;
pub const DISCONNECTED_RESCAN_INTERVAL: Duration = Duration::from_secs(1);

pub const XINPUT_BUTTON_NAMES: [(u16, &str); 14] = [
    (0x0001, "Pad Up"),
    (0x0002, "Pad Down"),
    (0x0004, "Pad Left"),
    (0x0008, "Pad Right"),
    (0x0010, "Pad Start"),
    (0x0020, "Pad Back"),
    (0x0040, "Pad LS"),
    (0x0080, "Pad RS"),
    (0x0100, "Pad LB"),
    (0x0200, "Pad RB"),
    (0x1000, "Pad A"),
    (0x2000, "Pad B"),
    (0x4000, "Pad X"),
    (0x8000, "Pad Y"),
];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GamepadSnapshot {
    pub pressed_buttons: BTreeSet<String>,
    pub left_stick: (f32, f32),
    pub right_stick: (f32, f32),
    pub left_trigger: f32,
    pub right_trigger: f32,
}

/// Apply radial deadzone to raw `i16` stick readings in `[-32768, 32767]`.
pub fn apply_radial_deadzone(raw_x: i16, raw_y: i16, deadzone: f32) -> (f32, f32) {
    let fx = (raw_x as f32 / 32767.0).clamp(-1.0, 1.0);
    let fy = (raw_y as f32 / 32767.0).clamp(-1.0, 1.0);
    let mag = fx.hypot(fy);
    let dz = deadzone.clamp(0.0, 0.95);
    if mag < dz || mag == 0.0 {
        return (0.0, 0.0);
    }
    let scaled = ((mag.min(1.0) - dz) / (1.0 - dz)) / mag;
    (fx * scaled, fy * scaled)
}

/// Merge multiple connected controllers: pressed buttons union, furthest-pushed stick wins.
pub fn merge_gamepad_states(states: &[GamepadSnapshot]) -> GamepadSnapshot {
    let mut out = GamepadSnapshot::default();
    let mut best_l = 0.0f32;
    let mut best_r = 0.0f32;
    for s in states {
        out.pressed_buttons
            .extend(s.pressed_buttons.iter().cloned());
        let lm = s.left_stick.0 * s.left_stick.0 + s.left_stick.1 * s.left_stick.1;
        if lm > best_l {
            best_l = lm;
            out.left_stick = s.left_stick;
        }
        let rm = s.right_stick.0 * s.right_stick.0 + s.right_stick.1 * s.right_stick.1;
        if rm > best_r {
            best_r = rm;
            out.right_stick = s.right_stick;
        }
        out.left_trigger = out.left_trigger.max(s.left_trigger);
        out.right_trigger = out.right_trigger.max(s.right_trigger);
    }
    out
}

/// Decode a raw XInput packet into a normalized [`GamepadSnapshot`].
#[allow(clippy::too_many_arguments)]
pub fn decode_raw_xinput(
    buttons: u16,
    lt: u8,
    rt: u8,
    lx: i16,
    ly: i16,
    rx: i16,
    ry: i16,
    deadzone: f32,
    trigger_threshold: f32,
) -> GamepadSnapshot {
    let mut pressed = BTreeSet::new();
    for (mask, name) in XINPUT_BUTTON_NAMES {
        if buttons & mask != 0 {
            pressed.insert(name.to_string());
        }
    }
    let ltf = lt as f32 / 255.0;
    let rtf = rt as f32 / 255.0;
    if ltf > trigger_threshold {
        pressed.insert("Pad LT".into());
    }
    if rtf > trigger_threshold {
        pressed.insert("Pad RT".into());
    }
    GamepadSnapshot {
        pressed_buttons: pressed,
        // Invert Y to screen coordinates (up = -1.0)
        left_stick: apply_radial_deadzone(lx, ly.saturating_neg(), deadzone),
        right_stick: apply_radial_deadzone(rx, ry.saturating_neg(), deadzone),
        left_trigger: ltf,
        right_trigger: rtf,
    }
}

#[cfg(windows)]
mod win_xinput {
    use std::ffi::c_void;
    use std::sync::OnceLock;

    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;

    #[repr(C)]
    #[derive(Default)]
    pub struct XInputGamepad {
        pub w_buttons: u16,
        pub b_left_trigger: u8,
        pub b_right_trigger: u8,
        pub s_thumb_lx: i16,
        pub s_thumb_ly: i16,
        pub s_thumb_rx: i16,
        pub s_thumb_ry: i16,
    }

    #[repr(C)]
    #[derive(Default)]
    pub struct XInputState {
        pub dw_packet_number: u32,
        pub gamepad: XInputGamepad,
    }

    pub type XInputGetStateFn = unsafe extern "system" fn(u32, *mut XInputState) -> u32;

    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryExA(name: *const u8, file: *mut c_void, flags: u32) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, proc_name: *const u8) -> *mut c_void;
        fn FreeLibrary(module: *mut c_void) -> i32;
    }

    static CACHED_XINPUT_GET_STATE: OnceLock<Option<XInputGetStateFn>> = OnceLock::new();

    /// Dynamically resolves `XInputGetState` strictly from Windows `System32`
    /// (`LOAD_LIBRARY_SEARCH_SYSTEM32`) once per process so DLL hijacking from
    /// CWD/PATH is prevented and module handles are never leaked on repeated init.
    pub fn load_xinput_get_state() -> Option<XInputGetStateFn> {
        *CACHED_XINPUT_GET_STATE.get_or_init(|| {
            for dll in [c"xinput1_4.dll", c"xinput1_3.dll", c"xinput9_1_0.dll"] {
                unsafe {
                    let h = LoadLibraryExA(
                        dll.as_ptr() as *const u8,
                        std::ptr::null_mut(),
                        LOAD_LIBRARY_SEARCH_SYSTEM32,
                    );
                    if !h.is_null() {
                        let sym = GetProcAddress(h, c"XInputGetState".as_ptr() as *const u8);
                        if !sym.is_null() {
                            return Some(std::mem::transmute::<*mut c_void, XInputGetStateFn>(sym));
                        }
                        FreeLibrary(h);
                    }
                }
            }
            None
        })
    }
}

/// Windows XInput controller poller that dynamically loads `xinput1_4`/`1_3`/`9_1_0`
/// and throttles disconnected-slot scans to 1 Hz to avoid kernel polling stalls.
pub struct XInputGamepadPoller {
    #[cfg(windows)]
    get_state: Option<win_xinput::XInputGetStateFn>,
    connected_slots: BTreeSet<u32>,
    last_rescan: Option<Instant>,
    pub deadzone: f32,
    pub trigger_threshold: f32,
}

impl Default for XInputGamepadPoller {
    fn default() -> Self {
        Self::new()
    }
}

impl XInputGamepadPoller {
    pub fn new() -> Self {
        Self {
            #[cfg(windows)]
            get_state: win_xinput::load_xinput_get_state(),
            connected_slots: BTreeSet::new(),
            last_rescan: None,
            deadzone: DEFAULT_DEADZONE,
            trigger_threshold: DEFAULT_TRIGGER_THRESHOLD,
        }
    }

    pub fn is_supported(&self) -> bool {
        #[cfg(windows)]
        {
            self.get_state.is_some()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    pub fn poll(&mut self) -> Option<GamepadSnapshot> {
        #[cfg(windows)]
        {
            let get_state = self.get_state?;
            let now = Instant::now();
            if self
                .last_rescan
                .is_none_or(|t| now.duration_since(t) >= DISCONNECTED_RESCAN_INTERVAL)
            {
                self.last_rescan = Some(now);
                let mut st = win_xinput::XInputState::default();
                for idx in 0..4u32 {
                    if unsafe { get_state(idx, &mut st) } == 0 {
                        self.connected_slots.insert(idx);
                    }
                }
            }

            let mut snapshots = Vec::new();
            let mut disconnected = Vec::new();
            let mut st = win_xinput::XInputState::default();
            for &idx in &self.connected_slots {
                if unsafe { get_state(idx, &mut st) } == 0 {
                    let g = &st.gamepad;
                    snapshots.push(decode_raw_xinput(
                        g.w_buttons,
                        g.b_left_trigger,
                        g.b_right_trigger,
                        g.s_thumb_lx,
                        g.s_thumb_ly,
                        g.s_thumb_rx,
                        g.s_thumb_ry,
                        self.deadzone,
                        self.trigger_threshold,
                    ));
                } else {
                    disconnected.push(idx);
                }
            }
            for idx in disconnected {
                self.connected_slots.remove(&idx);
            }
            if snapshots.is_empty() {
                None
            } else {
                Some(merge_gamepad_states(&snapshots))
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (&self.connected_slots, &self.last_rescan);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radial_deadzone_filters_drift_and_normalizes_full_tilt() {
        assert_eq!(apply_radial_deadzone(2000, -1500, 0.22), (0.0, 0.0));
        let (x, y) = apply_radial_deadzone(32767, 0, 0.22);
        assert!((x - 1.0).abs() < 1e-4 && y.abs() < 1e-4);
    }

    #[test]
    fn raw_xinput_decodes_buttons_triggers_and_inverts_stick_y() {
        let snap = decode_raw_xinput(0x1001, 200, 10, 0, 32767, 0, 0, 0.22, 0.25);
        assert!(snap.pressed_buttons.contains("Pad Up"));
        assert!(snap.pressed_buttons.contains("Pad A"));
        assert!(snap.pressed_buttons.contains("Pad LT"));
        assert!(!snap.pressed_buttons.contains("Pad RT"));
        // Stick up (+32767 in XInput) maps to -1.0 in screen Y
        assert!((snap.left_stick.1 + 1.0).abs() < 1e-3);
    }

    #[test]
    fn merge_combines_buttons_and_picks_stronger_stick() {
        let a = decode_raw_xinput(0x1000, 0, 0, 10000, 0, 0, 0, 0.22, 0.25);
        let b = decode_raw_xinput(0x2000, 0, 255, 32767, 0, 0, 0, 0.22, 0.25);
        let m = merge_gamepad_states(&[a, b]);
        assert!(m.pressed_buttons.contains("Pad A"));
        assert!(m.pressed_buttons.contains("Pad B"));
        assert!(m.pressed_buttons.contains("Pad RT"));
        assert!((m.left_stick.0 - 1.0).abs() < 1e-3);
    }

    #[test]
    fn windows_xinput_poller_initializes_without_crashing() {
        let mut poller = XInputGamepadPoller::new();
        let _ = poller.poll();
    }
}
