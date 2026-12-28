//! Backend-agnostic gaming features ported and improved in native Rust.
//!
//! Inspired by MIT-licensed `Wolklaw/AndroidBox` (`e01b828`), Apache-2.0 `barry-ran/QtScrcpy`
//! (`b018bec`), and MIT-licensed `hyperdrive13/Js-Emulator` (`1c5f4c1`), re-engineered cleanly
//! in pure Rust over `aetherdroid-contracts::{InputProvider, DisplayProvider}` with zero
//! dependency on Google's prebuilt `emulator.exe`.

pub mod device;
pub mod gamepad;
pub mod keymap;
pub mod macros;
pub mod sync;

pub use device::{
    encode_sim_profile_msisdn, evaluate_hardware_warnings, export_profile_zip, import_profile_zip,
    parse_proxy, proxy_label, GpuFallbackTracker, HardwareWarning, ParsedProxy, ProxyKind,
};
pub use gamepad::{
    apply_radial_deadzone, merge_gamepad_states, GamepadSnapshot, XInputGamepadPoller,
};
pub use keymap::{Control, ControlId, ControlKind, GenreTemplate, KeymapEngine, KeymapLayout};
pub use macros::{
    region_difference, sample_region_grid, MacroAction, MacroExecutionReport, MacroPlayer,
    MacroRecorder, MacroRunConfig, VisualMacro,
};
pub use sync::{FollowerTarget, SyncInputBroadcaster, SyncReport};
