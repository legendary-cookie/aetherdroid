//! Adaptive remote session manager implementing `RemoteSessionProvider` on top of
//! `aetherdroid_link::streaming::{AdaptiveBitrateController, RelayAllowlist}`.

use crate::{
    ContractError, ContractResult, RemoteControlCommand, RemoteSessionHandle,
    RemoteSessionProvider, RemoteTarget, SessionTrack,
};
use aetherdroid_link::streaming::{AdaptiveBitrateController, RelayAllowlist};
use aetherdroid_link::StreamQualityProfile;
use chrono::Utc;
use parking_lot::RwLock;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use uuid::Uuid;

struct ActiveSession {
    handle: RemoteSessionHandle,
    congestion: AdaptiveBitrateController,
    idr_requests: u64,
    relay_endpoint: Option<String>,
}

/// Adaptive remote streaming session manager implementing `RemoteSessionProvider`.
pub struct AdaptiveRemoteProvider {
    sessions: RwLock<BTreeMap<Uuid, ActiveSession>>,
    relay_allowlist: RwLock<RelayAllowlist>,
}

impl Default for AdaptiveRemoteProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl AdaptiveRemoteProvider {
    pub fn new() -> Self {
        Self {
            sessions: RwLock::new(BTreeMap::new()),
            relay_allowlist: RwLock::new(RelayAllowlist::new(32, Duration::from_secs(600))),
        }
    }

    pub fn register_relay(&self, endpoint: &str) -> bool {
        self.relay_allowlist
            .write()
            .register_advertised_relay(endpoint, Instant::now())
    }

    /// Start a relayed streaming session ONLY if the relay endpoint is authorized
    /// in the host-advertised anti-SSRF TTL allowlist.
    pub fn start_relayed_session(
        &self,
        target: RemoteTarget,
        initial_profile: StreamQualityProfile,
        relay_endpoint: &str,
    ) -> ContractResult<RemoteSessionHandle> {
        if !self
            .relay_allowlist
            .write()
            .is_authorized_relay(relay_endpoint, Instant::now())
        {
            return Err(ContractError::PermissionDenied(format!(
                "Relay `{relay_endpoint}` is not authorized in the anti-SSRF relay allowlist"
            )));
        }
        let handle = self.start_session(target, initial_profile)?;
        if let Some(sess) = self.sessions.write().get_mut(&handle.session_id) {
            sess.relay_endpoint = Some(relay_endpoint.to_string());
        }
        Ok(handle)
    }

    pub fn idr_count(&self, session_id: Uuid) -> Option<u64> {
        self.sessions
            .read()
            .get(&session_id)
            .map(|s| s.idr_requests)
    }

    pub fn active_profile(&self, session_id: Uuid) -> Option<StreamQualityProfile> {
        self.sessions
            .read()
            .get(&session_id)
            .map(|s| s.handle.active_profile.clone())
    }
}

impl RemoteSessionProvider for AdaptiveRemoteProvider {
    fn provider_id(&self) -> &'static str {
        "aetherlink_adaptive_v2"
    }

    fn supported_tracks(&self) -> Vec<SessionTrack> {
        vec![
            SessionTrack::VideoH264,
            SessionTrack::VideoHevc,
            SessionTrack::AudioOpus48kStereo,
            SessionTrack::ControlChannel,
        ]
    }

    fn start_session(
        &self,
        target: RemoteTarget,
        initial_profile: StreamQualityProfile,
    ) -> ContractResult<RemoteSessionHandle> {
        let session_id = Uuid::new_v4();
        let congestion =
            AdaptiveBitrateController::new(initial_profile.bitrate_kbps, 1_000, 20_000);
        let handle = RemoteSessionHandle {
            session_id,
            target,
            tracks: self.supported_tracks(),
            active_profile: initial_profile,
            started_at: Utc::now(),
        };
        self.sessions.write().insert(
            session_id,
            ActiveSession {
                handle: handle.clone(),
                congestion,
                idr_requests: 0,
                relay_endpoint: None,
            },
        );
        Ok(handle)
    }

    fn send_control(&self, session_id: Uuid, cmd: RemoteControlCommand) -> ContractResult<()> {
        let mut map = self.sessions.write();
        let sess = map
            .get_mut(&session_id)
            .ok_or(ContractError::InstanceNotFound(session_id))?;
        match cmd {
            RemoteControlCommand::RequestIdr => {
                sess.idr_requests += 1;
                Ok(())
            }
            RemoteControlCommand::LossStats {
                rtt_ms, loss_ratio, ..
            } => {
                let dec = sess
                    .congestion
                    .on_loss_stats(rtt_ms, loss_ratio, Instant::now());
                sess.handle.active_profile = dec.recommended_profile;
                if dec.request_idr {
                    sess.idr_requests += 1;
                }
                Ok(())
            }
            RemoteControlCommand::SetBitrate { kbps } => {
                sess.handle.active_profile.bitrate_kbps = kbps.clamp(800, 25_000);
                Ok(())
            }
            RemoteControlCommand::InvalidateRefFrames { .. }
            | RemoteControlCommand::Pointer { .. }
            | RemoteControlCommand::Key { .. }
            | RemoteControlCommand::Gamepad { .. } => Err(ContractError::Unsupported(
                "control channel command requires live transport sink".into(),
            )),
        }
    }

    fn stop_session(&self, session_id: Uuid) -> ContractResult<()> {
        self.sessions
            .write()
            .remove(&session_id)
            .map(|_| ())
            .ok_or(ContractError::InstanceNotFound(session_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_contract_manages_sessions_relays_and_explicit_unsupported_controls() {
        let prov = AdaptiveRemoteProvider::new();
        let target = RemoteTarget::AndroidInstance {
            instance_id: Uuid::new_v4(),
        };
        assert!(prov
            .start_relayed_session(
                target.clone(),
                StreamQualityProfile::high_1080p60(),
                "198.51.101.42:21117"
            )
            .is_err());
        assert!(prov.register_relay("198.51.101.42:21117"));
        let h = prov
            .start_relayed_session(
                target,
                StreamQualityProfile::high_1080p60(),
                "198.51.101.42:21117",
            )
            .unwrap();
        prov.send_control(
            h.session_id,
            RemoteControlCommand::LossStats {
                rtt_ms: 210,
                loss_ratio: 0.09,
                decode_ms: 14.0,
            },
        )
        .unwrap();
        assert_eq!(prov.idr_count(h.session_id), Some(1));
        assert!(prov.active_profile(h.session_id).unwrap().bitrate_kbps < 12_000);
        assert!(matches!(
            prov.send_control(
                h.session_id,
                RemoteControlCommand::Pointer {
                    x_norm: 0.5,
                    y_norm: 0.5,
                    buttons: 1
                }
            ),
            Err(ContractError::Unsupported(_))
        ));
        prov.stop_session(h.session_id).unwrap();
    }
}
