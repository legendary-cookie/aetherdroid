//! Multi-instance synchronized input broadcaster scaling normalized leader coordinates
//! cleanly across follower viewports of arbitrary resolutions, with per-follower mute/pause.

use aetherdroid_contracts::{InputCommand, InputProvider, MultiTouchPoint, TouchPhase};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FollowerTarget {
    pub instance_id: Uuid,
    pub width: u32,
    pub height: u32,
    pub paused: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncReport {
    pub delivered: usize,
    pub skipped_paused: usize,
    pub failed: Vec<(Uuid, String)>,
}

pub struct SyncInputBroadcaster {
    leader_id: Uuid,
    leader_size: (u32, u32),
    followers: BTreeMap<Uuid, FollowerTarget>,
}

impl SyncInputBroadcaster {
    pub fn new(leader_id: Uuid, leader_width: u32, leader_height: u32) -> Self {
        Self {
            leader_id,
            leader_size: (leader_width.max(1), leader_height.max(1)),
            followers: BTreeMap::new(),
        }
    }

    pub fn add_follower(&mut self, target: FollowerTarget) {
        if target.instance_id != self.leader_id {
            self.followers.insert(target.instance_id, target);
        }
    }

    pub fn set_follower_paused(&mut self, id: Uuid, paused: bool) -> bool {
        if let Some(f) = self.followers.get_mut(&id) {
            f.paused = paused;
            true
        } else {
            false
        }
    }

    pub fn remove_follower(&mut self, id: Uuid) {
        self.followers.remove(&id);
    }

    /// Broadcast a leader `InputCommand` to the leader AND every active follower,
    /// scaling pixel coordinates accurately from leader resolution to each follower's resolution.
    pub fn broadcast<I: InputProvider>(&self, provider: &I, cmd: &InputCommand) -> SyncReport {
        let mut report = SyncReport::default();

        match provider.send_input(self.leader_id, cmd.clone()) {
            Ok(()) => report.delivered += 1,
            Err(e) => report.failed.push((self.leader_id, e.to_string())),
        }

        for follower in self.followers.values() {
            if follower.paused {
                report.skipped_paused += 1;
                continue;
            }
            let scaled = scale_command(cmd, self.leader_size, (follower.width, follower.height));
            match provider.send_input(follower.instance_id, scaled) {
                Ok(()) => report.delivered += 1,
                Err(e) => report.failed.push((follower.instance_id, e.to_string())),
            }
        }
        report
    }

    /// Emergency input release MUST reach the leader AND every registered follower,
    /// including paused followers (which may have been paused while a touch/key was held).
    pub fn release_all_instances<I: InputProvider>(&self, provider: &I) -> SyncReport {
        let mut report = SyncReport::default();
        match provider.send_input(self.leader_id, InputCommand::ReleaseAll) {
            Ok(()) => report.delivered += 1,
            Err(e) => report.failed.push((self.leader_id, e.to_string())),
        }
        for follower in self.followers.values() {
            match provider.send_input(follower.instance_id, InputCommand::ReleaseAll) {
                Ok(()) => report.delivered += 1,
                Err(e) => report.failed.push((follower.instance_id, e.to_string())),
            }
        }
        report
    }
}

fn scale_px(val: i32, from_dim: u32, to_dim: u32) -> i32 {
    let norm = (val as f32 / from_dim.max(1) as f32).clamp(0.0, 1.0);
    (norm * to_dim.max(1) as f32).round() as i32
}

fn scale_command(cmd: &InputCommand, from: (u32, u32), to: (u32, u32)) -> InputCommand {
    match cmd {
        InputCommand::TouchBatch { points } => InputCommand::TouchBatch {
            points: points
                .iter()
                .map(|p| MultiTouchPoint {
                    pointer_id: p.pointer_id,
                    x: scale_px(p.x, from.0, to.0),
                    y: scale_px(p.y, from.1, to.1),
                    pressure: p.pressure,
                    phase: p.phase,
                })
                .collect(),
        },
        InputCommand::Swipe {
            x1,
            y1,
            x2,
            y2,
            duration_ms,
        } => InputCommand::Swipe {
            x1: scale_px(*x1, from.0, to.0),
            y1: scale_px(*y1, from.1, to.1),
            x2: scale_px(*x2, from.0, to.0),
            y2: scale_px(*y2, from.1, to.1),
            duration_ms: *duration_ms,
        },
        InputCommand::MouseMove { x, y } => InputCommand::MouseMove {
            x: scale_px(*x, from.0, to.0),
            y: scale_px(*y, from.1, to.1),
        },
        InputCommand::MouseClick { x, y, button, down } => InputCommand::MouseClick {
            x: scale_px(*x, from.0, to.0),
            y: scale_px(*y, from.1, to.1),
            button: *button,
            down: *down,
        },
        InputCommand::MouseScroll {
            x,
            y,
            delta_x,
            delta_y,
        } => InputCommand::MouseScroll {
            x: scale_px(*x, from.0, to.0),
            y: scale_px(*y, from.1, to.1),
            delta_x: *delta_x,
            delta_y: *delta_y,
        },
        other => other.clone(),
    }
}

#[allow(dead_code)]
fn _touch_down(pointer_id: u8, x: i32, y: i32) -> MultiTouchPoint {
    MultiTouchPoint {
        pointer_id,
        x,
        y,
        pressure: 255,
        phase: TouchPhase::Down,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aetherdroid_contracts::MockRuntimeHarness;

    #[test]
    fn broadcaster_scales_coordinates_across_heterogeneous_resolutions_and_respects_pause() {
        let harness = MockRuntimeHarness::new();
        let leader = Uuid::new_v4();
        let f1 = Uuid::new_v4();
        let f2 = Uuid::new_v4();
        harness.seed_instance(leader, "emulator-5554", 1280, 720);
        harness.seed_instance(f1, "emulator-5556", 1920, 1080);
        harness.seed_instance(f2, "emulator-5558", 960, 540);

        let mut sync = SyncInputBroadcaster::new(leader, 1280, 720);
        sync.add_follower(FollowerTarget {
            instance_id: f1,
            width: 1920,
            height: 1080,
            paused: false,
        });
        sync.add_follower(FollowerTarget {
            instance_id: f2,
            width: 960,
            height: 540,
            paused: true,
        });

        let cmd = InputCommand::TouchBatch {
            points: vec![_touch_down(0, 640, 360)],
        };
        let rep = sync.broadcast(&harness, &cmd);
        assert_eq!(rep.delivered, 2);
        assert_eq!(rep.skipped_paused, 1);
        assert!(rep.failed.is_empty());

        let recorded = harness.recorded_inputs();
        assert_eq!(recorded.len(), 2);
        let f1_cmd = recorded.iter().find(|(id, _)| *id == f1).unwrap();
        match &f1_cmd.1 {
            InputCommand::TouchBatch { points } => {
                assert_eq!((points[0].x, points[0].y), (960, 540));
            }
            _ => panic!("expected scaled TouchBatch"),
        }

        // Emergency release MUST reach paused follower f2 as well!
        let rel = sync.release_all_instances(&harness);
        assert_eq!(rel.delivered, 3);
        assert_eq!(rel.skipped_paused, 0);
        let all = harness.recorded_inputs();
        assert!(all
            .iter()
            .any(|(id, c)| *id == f2 && matches!(c, InputCommand::ReleaseAll)));
    }
}
