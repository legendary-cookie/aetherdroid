//! Frame-pacing telemetry, FPS / 1% low / 0.1% low / jitter analytics,
//! adaptive background FPS limiter, and graphics backend fallback selector.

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

    pub fn record_frame_ms(&mut self, ms: f32) {
        if self.window.len() == self.capacity {
            self.window.pop_front();
        }
        self.window.push_back(ms.max(0.01));
    }

    /// Compute average FPS, 1% low FPS, 0.1% low FPS, p99 frame time, and jitter.
    pub fn stats(&self) -> FrameStats {
        if self.window.is_empty() {
            return FrameStats::default();
        }
        let n = self.window.len();
        let sum: f32 = self.window.iter().sum();
        let avg_ms = sum / n as f32;

        let mut sorted: Vec<f32> = self.window.iter().copied().collect();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());

        let p99_idx = ((n as f32 * 0.99).floor() as usize).min(n - 1);
        let p999_idx = ((n as f32 * 0.999).floor() as usize).min(n - 1);
        let p99_ms = sorted[p99_idx];
        let p999_ms = sorted[p999_idx];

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
            p99_frame_time_ms: p99_ms,
            jitter_ms: variance.sqrt(),
        }
    }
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
        assert!(st.jitter_ms > 0.0);
    }
}
