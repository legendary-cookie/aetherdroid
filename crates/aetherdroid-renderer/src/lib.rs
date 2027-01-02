//! Frame-pacing telemetry, FPS / 1% low / 0.1% low / jitter analytics,
//! adaptive background FPS limiter, read-only DXGI capability probing, and
//! graphics backend fallback selector.

pub mod dxgi_probe;

use aetherdroid_core::GraphicsBackend;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::time::Duration;

/// Real-time rendering performance metrics for the HUD overlay and benchmarking harness.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FrameStats {
    pub samples: usize,
    pub avg_fps: f32,
    pub one_percent_low_fps: f32,
    pub point_one_percent_low_fps: f32,
    pub avg_frame_time_ms: f32,
    #[serde(default)]
    pub p50_frame_time_ms: f32,
    #[serde(default)]
    pub p95_frame_time_ms: f32,
    pub p99_frame_time_ms: f32,
    pub jitter_ms: f32,
}

/// Rolling frame-time analyzer (zero allocations per frame after warmup).
pub struct FramePacer {
    window: VecDeque<f32>,
    capacity: usize,
    target_fps: u32,
}

impl FramePacer {
    pub fn new(capacity: usize, target_fps: u32) -> Self {
        Self {
            window: VecDeque::with_capacity(capacity),
            capacity: capacity.max(10),
            target_fps: target_fps.max(1),
        }
    }

    pub fn set_target_fps(&mut self, fps: u32) {
        self.target_fps = fps.max(1);
    }

    pub fn target_frame_duration(&self) -> Duration {
        Duration::from_secs_f64(1.0 / self.target_fps as f64)
    }

    /// Compute the remaining sleep budget for foreground/background adaptive frame pacing.
    pub fn adaptive_sleep_budget(
        focused: bool,
        fg_fps: u32,
        bg_fps: u32,
        last_work_ms: f32,
    ) -> Duration {
        adaptive_sleep_budget(focused, fg_fps, bg_fps, last_work_ms)
    }

    pub fn record_frame_ms(&mut self, ms: f32) {
        if !ms.is_finite() {
            return;
        }
        if self.window.len() == self.capacity {
            self.window.pop_front();
        }
        self.window.push_back(ms.max(0.01));
    }

    /// Compute average FPS, 1% low FPS, 0.1% low FPS, p50/p95/p99 frame times, and jitter.
    pub fn stats(&self) -> FrameStats {
        if self.window.is_empty() {
            return FrameStats::default();
        }
        let n = self.window.len();
        let sum: f32 = self.window.iter().sum();
        let avg_ms = sum / n as f32;

        let mut sorted: Vec<f32> = self.window.iter().copied().collect();
        sorted.sort_by(f32::total_cmp);

        let p50_ms = percentile_sorted(&sorted, 500);
        let p95_ms = percentile_sorted(&sorted, 950);
        let p99_ms = percentile_sorted(&sorted, 990);
        let p999_ms = percentile_sorted(&sorted, 999);

        let variance = self
            .window
            .iter()
            .map(|x| {
                let d = x - avg_ms;
                d * d
            })
            .sum::<f32>()
            / n as f32;

        FrameStats {
            samples: n,
            avg_fps: 1000.0 / avg_ms,
            one_percent_low_fps: 1000.0 / p99_ms,
            point_one_percent_low_fps: 1000.0 / p999_ms,
            avg_frame_time_ms: avg_ms,
            p50_frame_time_ms: p50_ms,
            p95_frame_time_ms: p95_ms,
            p99_frame_time_ms: p99_ms,
            jitter_ms: variance.sqrt(),
        }
    }
}

/// Compute remaining frame sleep duration for foreground/background adaptive frame pacing.
///
/// Selects `fg_fps` when `focused` is true and `bg_fps` when unfocused (clamped to >= 1 FPS),
/// then subtracts `last_work_ms` from the target frame budget (saturating at `Duration::ZERO`).
pub fn adaptive_sleep_budget(
    focused: bool,
    fg_fps: u32,
    bg_fps: u32,
    last_work_ms: f32,
) -> Duration {
    let target_fps = if focused { fg_fps } else { bg_fps }.max(1);
    let frame_budget_ms = 1000.0_f64 / (target_fps as f64);
    if last_work_ms.is_nan() {
        return Duration::ZERO;
    }
    let work_ms = (last_work_ms as f64).max(0.0);
    let remaining_ms = (frame_budget_ms - work_ms).max(0.0);
    if !remaining_ms.is_finite() || remaining_ms <= 0.0 {
        Duration::ZERO
    } else {
        Duration::from_secs_f64(remaining_ms / 1000.0)
    }
}

fn percentile_sorted(sorted: &[f32], permille: usize) -> f32 {
    debug_assert!(!sorted.is_empty());
    let n = sorted.len();
    let idx = ((n as u64 * permille as u64) / 1000) as usize;
    sorted[idx.min(n - 1)]
}

/// Ordered graphics backend fallback chain ensuring reliability across AMD, NVIDIA, and Intel GPUs.
pub fn resolve_fallback_chain(preferred: GraphicsBackend) -> Vec<GraphicsBackend> {
    match preferred {
        GraphicsBackend::Auto => vec![
            GraphicsBackend::Vulkan,
            GraphicsBackend::Direct3d11,
            GraphicsBackend::Angle,
            GraphicsBackend::OpenGlEs,
            GraphicsBackend::SwiftShader,
        ],
        GraphicsBackend::Vulkan => vec![
            GraphicsBackend::Vulkan,
            GraphicsBackend::Angle,
            GraphicsBackend::SwiftShader,
        ],
        GraphicsBackend::Direct3d11 => vec![
            GraphicsBackend::Direct3d11,
            GraphicsBackend::Angle,
            GraphicsBackend::SwiftShader,
        ],
        other => vec![other, GraphicsBackend::SwiftShader],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_pacer_computes_fps_and_1_percent_lows() {
        let mut pacer = FramePacer::new(100, 60);
        for _ in 0..99 {
            pacer.record_frame_ms(8.33); // ~120 FPS
        }
        pacer.record_frame_ms(20.0); // 1% spike -> 50 FPS
        let st = pacer.stats();
        assert!(st.avg_fps > 115.0);
        assert!((st.one_percent_low_fps - 50.0).abs() < 1.0);
        assert!((st.p50_frame_time_ms - 8.33).abs() < 0.01);
        assert!((st.p95_frame_time_ms - 8.33).abs() < 0.01);
        assert!((st.p99_frame_time_ms - 20.0).abs() < 0.01);
        assert!(st.jitter_ms > 0.0);
    }

    #[test]
    fn frame_pacer_computes_p50_p95_p99_percentiles_accurately() {
        let mut pacer = FramePacer::new(100, 60);
        // Feed 1.0..=100.0 in scrambled order so sorting is exercised.
        for i in (1..=100).rev() {
            pacer.record_frame_ms(i as f32);
        }
        let st = pacer.stats();
        assert_eq!(st.samples, 100);
        assert!((st.avg_frame_time_ms - 50.5).abs() < 0.01);
        assert!((st.p50_frame_time_ms - 51.0).abs() < 0.01);
        assert!((st.p95_frame_time_ms - 96.0).abs() < 0.01);
        assert!((st.p99_frame_time_ms - 100.0).abs() < 0.01);
        assert!(st.p50_frame_time_ms <= st.p95_frame_time_ms);
        assert!(st.p95_frame_time_ms <= st.p99_frame_time_ms);

        // Step distribution: 90 frames @ 8ms, 9 frames @ 16ms, 1 frame @ 40ms.
        let mut step = FramePacer::new(100, 120);
        for _ in 0..90 {
            step.record_frame_ms(8.0);
        }
        for _ in 0..9 {
            step.record_frame_ms(16.0);
        }
        step.record_frame_ms(40.0);
        let st_step = step.stats();
        assert!((st_step.p50_frame_time_ms - 8.0).abs() < 0.01);
        assert!((st_step.p95_frame_time_ms - 16.0).abs() < 0.01);
        assert!((st_step.p99_frame_time_ms - 40.0).abs() < 0.01);
        assert!((st_step.one_percent_low_fps - 25.0).abs() < 0.1);

        // 1000-sample distribution testing 0.1% low separately from p99.
        let mut long = FramePacer::new(1000, 120);
        for _ in 0..999 {
            long.record_frame_ms(8.0);
        }
        long.record_frame_ms(50.0);
        let st_long = long.stats();
        assert!((st_long.p50_frame_time_ms - 8.0).abs() < 0.01);
        assert!((st_long.p95_frame_time_ms - 8.0).abs() < 0.01);
        assert!((st_long.p99_frame_time_ms - 8.0).abs() < 0.01);
        assert!((st_long.point_one_percent_low_fps - 20.0).abs() < 0.1);
    }

    #[test]
    fn frame_pacer_handles_empty_single_and_non_finite_inputs() {
        let mut pacer = FramePacer::new(10, 60);
        let empty = pacer.stats();
        assert_eq!(empty.samples, 0);
        assert_eq!(empty.p50_frame_time_ms, 0.0);
        assert_eq!(empty.p95_frame_time_ms, 0.0);

        pacer.record_frame_ms(f32::NAN);
        pacer.record_frame_ms(f32::INFINITY);
        assert_eq!(pacer.stats().samples, 0);

        pacer.record_frame_ms(16.0);
        let single = pacer.stats();
        assert_eq!(single.samples, 1);
        assert!((single.p50_frame_time_ms - 16.0).abs() < 0.01);
        assert!((single.p95_frame_time_ms - 16.0).abs() < 0.01);
        assert!((single.p99_frame_time_ms - 16.0).abs() < 0.01);
    }

    #[test]
    fn adaptive_sleep_budget_paces_foreground_and_background_targets() {
        // Foreground 60 FPS (~16.667ms budget) with 6.667ms work -> ~10ms sleep.
        let fg = adaptive_sleep_budget(true, 60, 10, 6.666_667);
        assert!((fg.as_secs_f64() * 1000.0 - 10.0).abs() < 0.1);

        // Background 10 FPS (100ms budget) with 4ms work -> 96ms sleep.
        let bg = adaptive_sleep_budget(false, 60, 10, 4.0);
        assert!((bg.as_secs_f64() * 1000.0 - 96.0).abs() < 0.1);

        // Associated FramePacer helper matches free function.
        assert_eq!(
            FramePacer::adaptive_sleep_budget(false, 60, 5, 12.5),
            adaptive_sleep_budget(false, 60, 5, 12.5)
        );

        // Over-budget work -> zero sleep (never negative / never panics).
        assert_eq!(adaptive_sleep_budget(true, 120, 10, 25.0), Duration::ZERO);

        // Zero FPS clamps safely to 1 FPS (1000ms budget) without dividing by zero.
        let clamped_fg = adaptive_sleep_budget(true, 0, 10, 250.0);
        assert!((clamped_fg.as_secs_f64() * 1000.0 - 750.0).abs() < 0.1);
        let clamped_bg = adaptive_sleep_budget(false, 60, 0, 100.0);
        assert!((clamped_bg.as_secs_f64() * 1000.0 - 900.0).abs() < 0.1);

        // Non-finite or negative work times never panic.
        assert_eq!(
            adaptive_sleep_budget(true, 60, 10, f32::NAN),
            Duration::ZERO
        );
        assert_eq!(
            adaptive_sleep_budget(true, 60, 10, f32::INFINITY),
            Duration::ZERO
        );
        let neg = adaptive_sleep_budget(false, 60, 10, -5.0);
        assert!((neg.as_secs_f64() * 1000.0 - 100.0).abs() < 0.1);
    }
}
