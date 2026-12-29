//! Deterministic structured visual macro engine with `IfAreaMatches`, `RepeatUntil`,
//! `WaitForStill`, `FindAndTap`, speed multiplier, loop/gap controls, and guaranteed
//! `let_go()` cleanup releasing every active touch/key on completion or abort.

use aetherdroid_contracts::{
    ContractResult, DisplayFrame, DisplayProvider, InputCommand, InputProvider, MultiTouchPoint,
    PixelFormat, TouchPhase,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use uuid::Uuid;

pub const DEFAULT_REGION_GRID: usize = 16;
pub const STILLNESS_GRID: usize = 24;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct NormRegion {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

impl NormRegion {
    pub fn whole_screen() -> Self {
        Self {
            left: 0.0,
            top: 0.0,
            width: 1.0,
            height: 1.0,
        }
    }

    pub fn clamped(self) -> Self {
        let left = self.left.clamp(0.0, 1.0);
        let top = self.top.clamp(0.0, 1.0);
        Self {
            left,
            top,
            width: self.width.clamp(0.01, (1.0 - left).max(0.01)),
            height: self.height.clamp(0.01, (1.0 - top).max(0.01)),
        }
    }
}

/// Sample an average `grid x grid` RGB fingerprint across a normalized region of an RGBA/RGB frame.
pub fn sample_region_grid(frame: &DisplayFrame, region: NormRegion, grid: usize) -> Vec<u8> {
    let bpp = match frame.format {
        PixelFormat::Rgba8888 | PixelFormat::Bgra8888 => 4usize,
        PixelFormat::Rgb888 => 3usize,
        PixelFormat::PngEncoded => return Vec::new(),
    };
    let w = frame.width as usize;
    let h = frame.height as usize;
    if w == 0 || h == 0 || grid == 0 || frame.data.len() < w * h * bpp {
        return Vec::new();
    }
    let reg = region.clamped();
    let mut out = Vec::with_capacity(grid * grid * 3);
    for row in 0..grid {
        for col in 0..grid {
            let mut sum = [0u32; 3];
            for dy in [0.25f32, 0.75f32] {
                for dx in [0.25f32, 0.75f32] {
                    let x = ((reg.left + (col as f32 + dx) / grid as f32 * reg.width) * w as f32)
                        .floor()
                        .clamp(0.0, (w - 1) as f32) as usize;
                    let y = ((reg.top + (row as f32 + dy) / grid as f32 * reg.height) * h as f32)
                        .floor()
                        .clamp(0.0, (h - 1) as f32) as usize;
                    let base = (y * w + x) * bpp;
                    if frame.format == PixelFormat::Bgra8888 {
                        sum[0] += frame.data[base + 2] as u32;
                        sum[1] += frame.data[base + 1] as u32;
                        sum[2] += frame.data[base] as u32;
                    } else {
                        sum[0] += frame.data[base] as u32;
                        sum[1] += frame.data[base + 1] as u32;
                        sum[2] += frame.data[base + 2] as u32;
                    }
                }
            }
            out.push((sum[0] / 4) as u8);
            out.push((sum[1] / 4) as u8);
            out.push((sum[2] / 4) as u8);
        }
    }
    out
}

/// Normalized mean absolute difference in `[0.0, 1.0]` (`0.0` = identical, `1.0` = max contrast).
pub fn region_difference(a: &[u8], b: &[u8]) -> f32 {
    if a.is_empty() || a.len() != b.len() {
        return 1.0;
    }
    let sum: u64 = a
        .iter()
        .zip(b.iter())
        .map(|(&x, &y)| x.abs_diff(y) as u64)
        .sum();
    sum as f32 / (255.0 * a.len() as f32)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum MacroAction {
    Tap {
        x_norm: f32,
        y_norm: f32,
    },
    Hold {
        x_norm: f32,
        y_norm: f32,
        duration_ms: u64,
    },
    Swipe {
        x1_norm: f32,
        y1_norm: f32,
        x2_norm: f32,
        y2_norm: f32,
        duration_ms: u32,
    },
    Key {
        keycode: u32,
    },
    WaitMs {
        ms: u64,
    },
    IfAreaMatches {
        region: NormRegion,
        reference_rgb: Vec<u8>,
        tolerance: f32,
        then_steps: Vec<MacroAction>,
    },
    RepeatUntilAreaMatches {
        region: NormRegion,
        reference_rgb: Vec<u8>,
        tolerance: f32,
        max_iterations: u32,
        body: Vec<MacroAction>,
    },
    WaitForStill {
        tolerance: f32,
        consecutive_checks: u32,
        max_polls: u32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VisualMacro {
    pub name: String,
    pub speed: f32,
    pub loops: u32,
    pub gap_ms: u64,
    pub actions: Vec<MacroAction>,
}

#[derive(Debug, Clone)]
pub struct MacroRunConfig {
    pub max_total_steps: usize,
    /// When `true` (default in unit tests), skips wall-clock sleeping while preserving logical execution.
    pub skip_sleeps: bool,
}

impl Default for MacroRunConfig {
    fn default() -> Self {
        Self {
            max_total_steps: 2_000,
            skip_sleeps: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MacroExecutionReport {
    pub macro_name: String,
    pub loops_completed: u32,
    pub actions_executed: usize,
    pub aborted: bool,
    pub cleaned_up_inputs: bool,
    pub notes: Vec<String>,
}

/// Real-time live macro recorder capturing normalized touches, swipes, and key presses
/// with automatic `WaitMs` timing gaps between actions.
#[derive(Debug, Default)]
pub struct MacroRecorder {
    recording: bool,
    last_event_at: Option<std::time::Instant>,
    actions: Vec<MacroAction>,
}

impl MacroRecorder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_recording(&self) -> bool {
        self.recording
    }

    pub fn start(&mut self) {
        self.actions.clear();
        self.last_event_at = Some(std::time::Instant::now());
        self.recording = true;
    }

    fn push_gap_if_needed(&mut self) {
        let now = std::time::Instant::now();
        if let Some(prev) = self.last_event_at {
            let ms = now.duration_since(prev).as_millis() as u64;
            if ms >= 50 && !self.actions.is_empty() {
                self.actions
                    .push(MacroAction::WaitMs { ms: ms.min(30_000) });
            }
        }
        self.last_event_at = Some(now);
    }

    pub fn record_tap(&mut self, x_norm: f32, y_norm: f32) {
        if !self.recording {
            return;
        }
        self.push_gap_if_needed();
        self.actions.push(MacroAction::Tap {
            x_norm: x_norm.clamp(0.0, 1.0),
            y_norm: y_norm.clamp(0.0, 1.0),
        });
    }

    pub fn record_swipe(
        &mut self,
        x1_norm: f32,
        y1_norm: f32,
        x2_norm: f32,
        y2_norm: f32,
        duration_ms: u32,
    ) {
        if !self.recording {
            return;
        }
        self.push_gap_if_needed();
        self.actions.push(MacroAction::Swipe {
            x1_norm: x1_norm.clamp(0.0, 1.0),
            y1_norm: y1_norm.clamp(0.0, 1.0),
            x2_norm: x2_norm.clamp(0.0, 1.0),
            y2_norm: y2_norm.clamp(0.0, 1.0),
            duration_ms: duration_ms.max(40),
        });
    }

    pub fn record_key(&mut self, keycode: u32) {
        if !self.recording {
            return;
        }
        self.push_gap_if_needed();
        self.actions.push(MacroAction::Key { keycode });
    }

    pub fn recorded_count(&self) -> usize {
        self.actions.len()
    }

    pub fn finish(&mut self, name: impl Into<String>) -> VisualMacro {
        self.recording = false;
        self.last_event_at = None;
        VisualMacro {
            name: name.into(),
            speed: 1.0,
            loops: 1,
            gap_ms: 0,
            actions: std::mem::take(&mut self.actions),
        }
    }
}

/// Visual macro executor guaranteeing `let_go()` input release even when aborted mid-action.
pub struct MacroPlayer<'a, I: InputProvider, D: DisplayProvider> {
    input: &'a I,
    display: &'a D,
    cancel: Arc<AtomicBool>,
    active_pointers: BTreeSet<u8>,
    active_keys: BTreeSet<u32>,
}

impl<'a, I: InputProvider, D: DisplayProvider> MacroPlayer<'a, I, D> {
    pub fn new(input: &'a I, display: &'a D, cancel: Arc<AtomicBool>) -> Self {
        Self {
            input,
            display,
            cancel,
            active_pointers: BTreeSet::new(),
            active_keys: BTreeSet::new(),
        }
    }

    pub fn run(
        &mut self,
        instance_id: Uuid,
        script: &VisualMacro,
        cfg: &MacroRunConfig,
    ) -> ContractResult<MacroExecutionReport> {
        let (w, h) = self.display.viewport_dimensions(instance_id)?;
        let speed = script.speed.clamp(0.25, 8.0);
        let loops = script.loops.clamp(1, 1000);
        let mut executed = 0usize;
        let mut loops_done = 0u32;
        let mut aborted = false;
        let mut notes = Vec::new();

        let run_res: ContractResult<()> = (|| {
            for _ in 0..loops {
                if self.cancel.load(Ordering::Acquire) || executed >= cfg.max_total_steps {
                    aborted = true;
                    break;
                }
                self.run_slice(
                    instance_id,
                    &script.actions,
                    w,
                    h,
                    speed,
                    cfg,
                    &mut executed,
                    &mut aborted,
                    &mut notes,
                    0,
                )?;
                if aborted {
                    break;
                }
                loops_done += 1;
                if !cfg.skip_sleeps && script.gap_ms > 0 && self.cancellable_sleep(script.gap_ms) {
                    aborted = true;
                    break;
                }
            }
            Ok(())
        })();

        // Always execute let_go() even when an input/display step returned Err!
        let cleanup_res = self.let_go(instance_id);
        run_res?;
        cleanup_res?;

        Ok(MacroExecutionReport {
            macro_name: script.name.clone(),
            loops_completed: loops_done,
            actions_executed: executed,
            aborted,
            cleaned_up_inputs: true,
            notes,
        })
    }

    /// Sleeps in `<= 20ms` slices checking `cancel` so aborting mid-sleep is near-instant.
    /// Returns `true` if cancelled before the full duration elapsed.
    fn cancellable_sleep(&self, total_ms: u64) -> bool {
        let mut remaining = total_ms;
        while remaining > 0 {
            if self.cancel.load(Ordering::Acquire) {
                return true;
            }
            let chunk = remaining.min(20);
            std::thread::sleep(std::time::Duration::from_millis(chunk));
            remaining -= chunk;
        }
        self.cancel.load(Ordering::Acquire)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_slice(
        &mut self,
        instance_id: Uuid,
        actions: &[MacroAction],
        w: u32,
        h: u32,
        speed: f32,
        cfg: &MacroRunConfig,
        executed: &mut usize,
        aborted: &mut bool,
        notes: &mut Vec<String>,
        depth: usize,
    ) -> ContractResult<()> {
        if depth > 8 {
            notes.push("max nesting depth (8) reached".into());
            *aborted = true;
            return Ok(());
        }
        for action in actions {
            if self.cancel.load(Ordering::Acquire) || *executed >= cfg.max_total_steps {
                *aborted = true;
                return Ok(());
            }
            *executed += 1;
            match action {
                MacroAction::Tap { x_norm, y_norm } => {
                    let x = (x_norm.clamp(0.0, 1.0) * w as f32).round() as i32;
                    let y = (y_norm.clamp(0.0, 1.0) * h as f32).round() as i32;
                    self.active_pointers.insert(0);
                    self.input.send_input(
                        instance_id,
                        InputCommand::TouchBatch {
                            points: vec![MultiTouchPoint {
                                pointer_id: 0,
                                x,
                                y,
                                pressure: 255,
                                phase: TouchPhase::Down,
                            }],
                        },
                    )?;
                    self.input.send_input(
                        instance_id,
                        InputCommand::TouchBatch {
                            points: vec![MultiTouchPoint {
                                pointer_id: 0,
                                x,
                                y,
                                pressure: 0,
                                phase: TouchPhase::Up,
                            }],
                        },
                    )?;
                    self.active_pointers.remove(&0);
                }
                MacroAction::Hold {
                    x_norm,
                    y_norm,
                    duration_ms,
                } => {
                    let x = (x_norm.clamp(0.0, 1.0) * w as f32).round() as i32;
                    let y = (y_norm.clamp(0.0, 1.0) * h as f32).round() as i32;
                    self.active_pointers.insert(0);
                    self.input.send_input(
                        instance_id,
                        InputCommand::TouchBatch {
                            points: vec![MultiTouchPoint {
                                pointer_id: 0,
                                x,
                                y,
                                pressure: 255,
                                phase: TouchPhase::Down,
                            }],
                        },
                    )?;
                    let scaled = ((*duration_ms as f32) / speed).round() as u64;
                    if !cfg.skip_sleeps && scaled > 0 && self.cancellable_sleep(scaled) {
                        *aborted = true;
                        return Ok(());
                    }
                    if self.cancel.load(Ordering::Acquire) {
                        *aborted = true;
                        return Ok(());
                    }
                    self.input.send_input(
                        instance_id,
                        InputCommand::TouchBatch {
                            points: vec![MultiTouchPoint {
                                pointer_id: 0,
                                x,
                                y,
                                pressure: 0,
                                phase: TouchPhase::Up,
                            }],
                        },
                    )?;
                    self.active_pointers.remove(&0);
                }
                MacroAction::Swipe {
                    x1_norm,
                    y1_norm,
                    x2_norm,
                    y2_norm,
                    duration_ms,
                } => {
                    self.input.send_input(
                        instance_id,
                        InputCommand::Swipe {
                            x1: (x1_norm.clamp(0.0, 1.0) * w as f32).round() as i32,
                            y1: (y1_norm.clamp(0.0, 1.0) * h as f32).round() as i32,
                            x2: (x2_norm.clamp(0.0, 1.0) * w as f32).round() as i32,
                            y2: (y2_norm.clamp(0.0, 1.0) * h as f32).round() as i32,
                            duration_ms: ((*duration_ms as f32) / speed).round().max(20.0) as u32,
                        },
                    )?;
                }
                MacroAction::Key { keycode } => {
                    self.active_keys.insert(*keycode);
                    self.input.send_input(
                        instance_id,
                        InputCommand::Key {
                            keycode: *keycode,
                            down: true,
                        },
                    )?;
                    self.input.send_input(
                        instance_id,
                        InputCommand::Key {
                            keycode: *keycode,
                            down: false,
                        },
                    )?;
                    self.active_keys.remove(keycode);
                }
                MacroAction::WaitMs { ms } => {
                    let scaled = ((*ms as f32) / speed).round() as u64;
                    if !cfg.skip_sleeps && scaled > 0 && self.cancellable_sleep(scaled) {
                        *aborted = true;
                        return Ok(());
                    }
                }
                MacroAction::IfAreaMatches {
                    region,
                    reference_rgb,
                    tolerance,
                    then_steps,
                } => {
                    let frame = self.display.capture_frame(instance_id)?;
                    let sample = sample_region_grid(&frame, *region, DEFAULT_REGION_GRID);
                    if region_difference(&sample, reference_rgb) <= *tolerance {
                        self.run_slice(
                            instance_id,
                            then_steps,
                            w,
                            h,
                            speed,
                            cfg,
                            executed,
                            aborted,
                            notes,
                            depth + 1,
                        )?;
                    }
                }
                MacroAction::RepeatUntilAreaMatches {
                    region,
                    reference_rgb,
                    tolerance,
                    max_iterations,
                    body,
                } => {
                    let cap = (*max_iterations).clamp(1, 500);
                    let mut matched = false;
                    for _ in 0..cap {
                        let frame = self.display.capture_frame(instance_id)?;
                        let sample = sample_region_grid(&frame, *region, DEFAULT_REGION_GRID);
                        if region_difference(&sample, reference_rgb) <= *tolerance {
                            matched = true;
                            break;
                        }
                        self.run_slice(
                            instance_id,
                            body,
                            w,
                            h,
                            speed,
                            cfg,
                            executed,
                            aborted,
                            notes,
                            depth + 1,
                        )?;
                        if *aborted {
                            return Ok(());
                        }
                    }
                    if !matched {
                        notes.push(format!("repeat_until reached max_iterations ({cap})"));
                    }
                }
                MacroAction::WaitForStill {
                    tolerance,
                    consecutive_checks,
                    max_polls,
                } => {
                    let mut prev: Option<Vec<u8>> = None;
                    let mut calm = 0u32;
                    for _ in 0..(*max_polls).clamp(1, 200) {
                        if self.cancel.load(Ordering::Acquire) {
                            *aborted = true;
                            return Ok(());
                        }
                        let frame = self.display.capture_frame(instance_id)?;
                        let cur =
                            sample_region_grid(&frame, NormRegion::whole_screen(), STILLNESS_GRID);
                        if prev
                            .as_ref()
                            .is_some_and(|p| region_difference(p, &cur) <= *tolerance)
                        {
                            calm += 1;
                            if calm >= (*consecutive_checks).max(1) {
                                break;
                            }
                        } else {
                            calm = 0;
                        }
                        prev = Some(cur);
                    }
                }
            }
        }
        Ok(())
    }

    fn let_go(&mut self, instance_id: Uuid) -> ContractResult<()> {
        if !self.active_pointers.is_empty() || !self.active_keys.is_empty() {
            self.active_pointers.clear();
            self.active_keys.clear();
            self.input.release_all(instance_id)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aetherdroid_contracts::MockRuntimeHarness;

    #[test]
    fn visual_macro_executes_conditional_and_stillness_steps() {
        let harness = MockRuntimeHarness::new();
        let id = Uuid::new_v4();
        harness.seed_instance(id, "emulator-5554", 1280, 720);

        let frame = harness.capture_frame(id).unwrap();
        let region = NormRegion {
            left: 0.1,
            top: 0.1,
            width: 0.3,
            height: 0.3,
        };
        let reference = sample_region_grid(&frame, region, DEFAULT_REGION_GRID);

        let script = VisualMacro {
            name: "Daily Claim".into(),
            speed: 2.0,
            loops: 2,
            gap_ms: 0,
            actions: vec![
                MacroAction::WaitForStill {
                    tolerance: 0.02,
                    consecutive_checks: 2,
                    max_polls: 5,
                },
                MacroAction::IfAreaMatches {
                    region,
                    reference_rgb: reference,
                    tolerance: 0.05,
                    then_steps: vec![MacroAction::Tap {
                        x_norm: 0.5,
                        y_norm: 0.5,
                    }],
                },
            ],
        };

        let cancel = Arc::new(AtomicBool::new(false));
        let mut player = MacroPlayer::new(&harness, &harness, cancel);
        let rep = player
            .run(
                id,
                &script,
                &MacroRunConfig {
                    max_total_steps: 100,
                    skip_sleeps: true,
                },
            )
            .unwrap();
        assert_eq!(rep.loops_completed, 2);
        assert!(!rep.aborted);
        // 2 loops * (Down + Up) = 4 recorded touch commands
        assert_eq!(harness.recorded_inputs().len(), 4);
    }

    #[test]
    fn aborted_macro_triggers_cleanup_without_hanging() {
        let harness = MockRuntimeHarness::new();
        let id = Uuid::new_v4();
        harness.seed_instance(id, "emulator-5554", 1280, 720);
        let cancel = Arc::new(AtomicBool::new(true));
        let mut player = MacroPlayer::new(&harness, &harness, cancel);
        let script = VisualMacro {
            name: "Cancelled".into(),
            speed: 1.0,
            loops: 5,
            gap_ms: 0,
            actions: vec![MacroAction::Tap {
                x_norm: 0.5,
                y_norm: 0.5,
            }],
        };
        let rep = player
            .run(
                id,
                &script,
                &MacroRunConfig {
                    skip_sleeps: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(rep.aborted);
        assert_eq!(rep.loops_completed, 0);
        assert!(rep.cleaned_up_inputs);
    }

    struct FailSecondInputProvider {
        calls: std::sync::atomic::AtomicUsize,
        released: std::sync::atomic::AtomicBool,
    }

    impl InputProvider for FailSecondInputProvider {
        fn send_input(&self, _id: Uuid, cmd: InputCommand) -> ContractResult<()> {
            if matches!(cmd, InputCommand::ReleaseAll) {
                self.released.store(true, Ordering::Release);
                return Ok(());
            }
            let n = self.calls.fetch_add(1, Ordering::AcqRel);
            if n == 1 {
                return Err(aetherdroid_contracts::ContractError::Internal(
                    "injected mid-tap failure".into(),
                ));
            }
            Ok(())
        }
    }

    #[test]
    fn macro_error_mid_input_still_runs_let_go_cleanup() {
        let harness = MockRuntimeHarness::new();
        let id = Uuid::new_v4();
        harness.seed_instance(id, "emulator-5554", 1280, 720);
        let flaky = FailSecondInputProvider {
            calls: std::sync::atomic::AtomicUsize::new(0),
            released: std::sync::atomic::AtomicBool::new(false),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let mut player = MacroPlayer::new(&flaky, &harness, cancel);
        let script = VisualMacro {
            name: "FlakyTap".into(),
            speed: 1.0,
            loops: 1,
            gap_ms: 0,
            actions: vec![MacroAction::Tap {
                x_norm: 0.5,
                y_norm: 0.5,
            }],
        };
        let err = player.run(
            id,
            &script,
            &MacroRunConfig {
                skip_sleeps: true,
                ..Default::default()
            },
        );
        assert!(err.is_err());
        assert!(
            flaky.released.load(Ordering::Acquire),
            "let_go() must execute even when an input step errors"
        );
    }

    #[test]
    fn long_sleep_cancels_promptly() {
        let harness = MockRuntimeHarness::new();
        let id = Uuid::new_v4();
        harness.seed_instance(id, "emulator-5554", 1280, 720);
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(40));
            c2.store(true, Ordering::Release);
        });
        let start = std::time::Instant::now();
        let mut player = MacroPlayer::new(&harness, &harness, cancel);
        let script = VisualMacro {
            name: "LongWait".into(),
            speed: 1.0,
            loops: 1,
            gap_ms: 0,
            actions: vec![MacroAction::WaitMs { ms: 5_000 }],
        };
        let rep = player.run(id, &script, &MacroRunConfig::default()).unwrap();
        assert!(rep.aborted);
        assert!(start.elapsed() < std::time::Duration::from_millis(500));
    }
}
