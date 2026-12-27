//! Clean-room Apache-2.0 remote streaming architecture enhancements for AetherLink.
//!
//! Independently implements the five architectural upgrades identified from our study
//! of `scrcpy` (Apache-2.0), `Sunshine` (GPL-3.0 concepts only), `moonlight-android`
//! (GPL-3.0 concepts only), and `RustDesk` (AGPL-3.0 concepts only) — **zero copyleft
//! code copied**, exposed through `aetherdroid_contracts::RemoteSessionProvider`.

use aetherdroid_contracts::{
    ContractError, ContractResult, RemoteControlCommand, RemoteSessionHandle,
    RemoteSessionProvider, RemoteTarget, SessionTrack,
};
use aetherdroid_link::StreamQualityProfile;
use chrono::Utc;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::net::IpAddr;
use std::time::{Duration, Instant};
use uuid::Uuid;

// ============================================================================
// 1. Adaptive Congestion, Bitrate AIMD & IDR Request Throttler
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CongestionDecision {
    pub target_bitrate_kbps: u32,
    pub recommended_profile: StreamQualityProfile,
    pub request_idr: bool,
    pub ewma_rtt_ms: f32,
    pub ewma_loss: f32,
}

pub struct AdaptiveBitrateController {
    min_kbps: u32,
    max_kbps: u32,
    current_kbps: u32,
    ewma_rtt_ms: f32,
    ewma_loss: f32,
    consecutive_good: u32,
    last_idr_request: Option<Instant>,
    idr_cooldown: Duration,
}

impl AdaptiveBitrateController {
    pub fn new(initial_kbps: u32, min_kbps: u32, max_kbps: u32) -> Self {
        Self {
            min_kbps: min_kbps.max(400),
            max_kbps: max_kbps.max(min_kbps),
            current_kbps: initial_kbps.clamp(min_kbps, max_kbps),
            ewma_rtt_ms: 15.0,
            ewma_loss: 0.0,
            consecutive_good: 0,
            last_idr_request: None,
            idr_cooldown: Duration::from_millis(500),
        }
    }

    /// Feed measured RTT & packet-loss telemetry and compute AIMD bitrate + throttled IDR decision.
    pub fn on_loss_stats(
        &mut self,
        rtt_ms: u32,
        loss_ratio: f32,
        now: Instant,
    ) -> CongestionDecision {
        let clamped_loss = loss_ratio.clamp(0.0, 1.0);
        self.ewma_rtt_ms = 0.7 * self.ewma_rtt_ms + 0.3 * (rtt_ms as f32);
        self.ewma_loss = 0.7 * self.ewma_loss + 0.3 * clamped_loss;

        let severe_loss = clamped_loss >= 0.03 || rtt_ms >= 150;
        let mild_congestion = clamped_loss >= 0.01 || rtt_ms >= 75;

        let mut request_idr = false;
        if severe_loss {
            self.consecutive_good = 0;
            // Multiplicative decrease (0.65x)
            self.current_kbps = ((self.current_kbps as f32 * 0.65).round() as u32)
                .clamp(self.min_kbps, self.max_kbps);
            if self
                .last_idr_request
                .is_none_or(|t| now.duration_since(t) >= self.idr_cooldown)
            {
                self.last_idr_request = Some(now);
                request_idr = true;
            }
        } else if mild_congestion {
            self.consecutive_good = 0;
            self.current_kbps = ((self.current_kbps as f32 * 0.88).round() as u32)
                .clamp(self.min_kbps, self.max_kbps);
        } else {
            self.consecutive_good += 1;
            // Additive increase only after 3 consecutive clean windows (prevents oscillation!)
            if self.consecutive_good >= 3 {
                self.current_kbps = (self.current_kbps + 450).min(self.max_kbps);
            }
        }

        let mut profile =
            StreamQualityProfile::adapt(self.ewma_rtt_ms.round() as u32, self.ewma_loss);
        profile.bitrate_kbps = self.current_kbps;

        CongestionDecision {
            target_bitrate_kbps: self.current_kbps,
            recommended_profile: profile,
            request_idr,
            ewma_rtt_ms: self.ewma_rtt_ms,
            ewma_loss: self.ewma_loss,
        }
    }
}

// ============================================================================
// 2. Low-Latency 48 kHz Opus Audio Jitter Buffer (60 ms start / 250 ms drop cap)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioPacket {
    pub sequence: u32,
    pub timestamp_ms: u64,
    pub frame_duration_ms: u16, // 10 or 20 ms
    pub opus_payload: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioPopOutcome {
    Buffering,
    Packet(Vec<u8>),
    /// Packet missing at expected sequence — caller should invoke Opus Packet Loss Concealment (PLC).
    ConcealLoss,
}

/// Bounded drop-oldest Opus jitter buffer keeping audio tightly synced with low-latency video.
/// Uses RFC 1982 serial-number arithmetic for `u32` sequence wraparound and enforces a hard packet cap.
pub struct OpusAudioJitterBuffer {
    target_start_ms: u32,
    max_buffer_ms: u32,
    max_packets: usize,
    queue: BTreeMap<i64, AudioPacket>,
    started: bool,
    next_seq: Option<u32>,
    epoch_base: Option<u32>,
    dropped_stale: u64,
}

impl OpusAudioJitterBuffer {
    pub fn new(target_start_ms: u32, max_buffer_ms: u32) -> Self {
        Self {
            target_start_ms: target_start_ms.max(20),
            max_buffer_ms: max_buffer_ms.max(target_start_ms.max(60)),
            max_packets: 64,
            queue: BTreeMap::new(),
            started: false,
            next_seq: None,
            epoch_base: None,
            dropped_stale: 0,
        }
    }

    pub fn buffered_ms(&self) -> u32 {
        self.queue
            .values()
            .map(|p| p.frame_duration_ms.max(1) as u32)
            .sum()
    }

    pub fn dropped_stale_count(&self) -> u64 {
        self.dropped_stale
    }

    /// Signed modular distance `a - b` in `[-2^31, 2^31 - 1]` (RFC 1982 serial comparison).
    fn seq_diff(a: u32, b: u32) -> i64 {
        a.wrapping_sub(b) as i32 as i64
    }

    pub fn push(&mut self, pkt: AudioPacket) {
        if let Some(expected) = self.next_seq {
            if Self::seq_diff(pkt.sequence, expected) < 0 {
                self.dropped_stale += 1;
                return;
            }
        }
        let base = *self.epoch_base.get_or_insert(pkt.sequence);
        let key = Self::seq_diff(pkt.sequence, base);
        self.queue.insert(key, pkt);
        while self.buffered_ms() > self.max_buffer_ms || self.queue.len() > self.max_packets {
            if let Some((&oldest_key, _)) = self.queue.iter().next() {
                if let Some(removed) = self.queue.remove(&oldest_key) {
                    self.dropped_stale += 1;
                    self.next_seq = Some(removed.sequence.wrapping_add(1));
                }
            } else {
                break;
            }
        }
        if !self.started && self.buffered_ms() >= self.target_start_ms {
            self.started = true;
            if self.next_seq.is_none() {
                self.next_seq = self.queue.values().next().map(|p| p.sequence);
            }
        }
    }

    pub fn pop_next(&mut self) -> AudioPopOutcome {
        if !self.started {
            return AudioPopOutcome::Buffering;
        }
        let Some(expected) = self.next_seq else {
            return AudioPopOutcome::Buffering;
        };
        let Some(base) = self.epoch_base else {
            return AudioPopOutcome::Buffering;
        };
        let expected_key = Self::seq_diff(expected, base);
        if let Some(pkt) = self.queue.remove(&expected_key) {
            self.next_seq = Some(expected.wrapping_add(1));
            AudioPopOutcome::Packet(pkt.opus_payload)
        } else if self.queue.is_empty() {
            self.started = false;
            AudioPopOutcome::Buffering
        } else {
            // Gap detected: advance expected sequence and instruct decoder to synthesize PLC frame.
            self.next_seq = Some(expected.wrapping_add(1));
            AudioPopOutcome::ConcealLoss
        }
    }
}

// ============================================================================
// 3. Hardware Decoder & Connection Recovery State Machine
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryAction {
    Continue,
    FlushAndRequestIdr,
    RestartDecoder,
    ReconnectWithBackoffMs(u64),
    GiveUpFailed,
}

#[derive(Debug, Clone, Default)]
pub struct DecoderRecoveryMachine {
    consecutive_errors: u32,
    max_attempts: u32,
}

impl DecoderRecoveryMachine {
    pub fn new(max_attempts: u32) -> Self {
        Self {
            consecutive_errors: 0,
            max_attempts: max_attempts.max(3),
        }
    }

    pub fn on_frame_decoded(&mut self) {
        self.consecutive_errors = 0;
    }

    pub fn on_codec_error(&mut self) -> RecoveryAction {
        self.consecutive_errors += 1;
        if self.consecutive_errors > self.max_attempts {
            return RecoveryAction::GiveUpFailed;
        }
        match self.consecutive_errors {
            1..=2 => RecoveryAction::FlushAndRequestIdr,
            3..=4 => RecoveryAction::RestartDecoder,
            n => {
                let backoff = 250u64.saturating_mul(1u64 << (n - 5).min(4)).min(5000);
                RecoveryAction::ReconnectWithBackoffMs(backoff)
            }
        }
    }
}

// ============================================================================
// 4. Compact Binary Gamepad / Control Wire Protocol (Zero JSON Overhead)
// ============================================================================

pub const MAGIC_GAMEPAD_FRAME: u8 = 0xA1;
pub const GAMEPAD_FRAME_LEN: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BinaryGamepadPacket {
    pub sequence: u32,
    pub controller_id: u8,
    pub buttons: u16,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
    pub lt: u8,
    pub rt: u8,
    pub client_ts_ms: u16,
}

impl BinaryGamepadPacket {
    pub fn encode(&self) -> [u8; GAMEPAD_FRAME_LEN] {
        let mut b = [0u8; GAMEPAD_FRAME_LEN];
        b[0] = MAGIC_GAMEPAD_FRAME;
        b[1] = self.controller_id;
        b[2..6].copy_from_slice(&self.sequence.to_be_bytes());
        b[6..8].copy_from_slice(&self.buttons.to_be_bytes());
        b[8..10].copy_from_slice(&self.lx.to_be_bytes());
        b[10..12].copy_from_slice(&self.ly.to_be_bytes());
        b[12..14].copy_from_slice(&self.rx.to_be_bytes());
        b[14..16].copy_from_slice(&self.ry.to_be_bytes());
        b[16] = self.lt;
        b[17] = self.rt;
        b[18..20].copy_from_slice(&self.client_ts_ms.to_be_bytes());
        b
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != GAMEPAD_FRAME_LEN || bytes[0] != MAGIC_GAMEPAD_FRAME {
            return None;
        }
        Some(Self {
            controller_id: bytes[1],
            sequence: u32::from_be_bytes([bytes[2], bytes[3], bytes[4], bytes[5]]),
            buttons: u16::from_be_bytes([bytes[6], bytes[7]]),
            lx: i16::from_be_bytes([bytes[8], bytes[9]]),
            ly: i16::from_be_bytes([bytes[10], bytes[11]]),
            rx: i16::from_be_bytes([bytes[12], bytes[13]]),
            ry: i16::from_be_bytes([bytes[14], bytes[15]]),
            lt: bytes[16],
            rt: bytes[17],
            client_ts_ms: u16::from_be_bytes([bytes[18], bytes[19]]),
        })
    }
}

// ============================================================================
// 5. Anti-SSRF Self-Hosted Relay Allowlist (Clean-Room TTL Registry)
// ============================================================================

/// Bounded TTL allowlist ensuring incoming relay switch requests ONLY use relays
/// previously advertised by the host owner — preventing SSRF / forged relay redirection.
pub struct RelayAllowlist {
    max_entries: usize,
    ttl: Duration,
    entries: VecDeque<(String, Instant)>,
}

impl RelayAllowlist {
    pub fn new(max_entries: usize, ttl: Duration) -> Self {
        Self {
            max_entries: max_entries.clamp(4, 128),
            ttl,
            entries: VecDeque::new(),
        }
    }

    /// Register an advertised relay endpoint. Requires a verified public literal IP (`ip:port`
    /// or `[ipv6]:port`) so DNS rebinding / unresolved hostnames cannot bypass SSRF checks.
    pub fn register_advertised_relay(&mut self, host_port: &str, now: Instant) -> bool {
        let trimmed = host_port.trim();
        let Some((host, port_s)) = trimmed.rsplit_once(':') else {
            return false;
        };
        let Ok(port) = port_s.parse::<u16>() else {
            return false;
        };
        if port == 0 || is_ssrf_blocked_host(host) {
            return false;
        }
        self.prune(now);
        self.entries.retain(|(h, _)| h != trimmed);
        if self.entries.len() >= self.max_entries {
            self.entries.pop_front();
        }
        self.entries.push_back((trimmed.to_string(), now));
        true
    }

    pub fn is_authorized_relay(&mut self, host_port: &str, now: Instant) -> bool {
        self.prune(now);
        self.entries.iter().any(|(h, _)| h == host_port.trim())
    }

    fn prune(&mut self, now: Instant) {
        while let Some((_, ts)) = self.entries.front() {
            if now.duration_since(*ts) > self.ttl {
                self.entries.pop_front();
            } else {
                break;
            }
        }
    }
}

/// Fail-closed SSRF guard: requires an explicit, globally routable public IP literal.
/// Rejects unresolved hostnames (preventing DNS rebinding), RFC 1918, loopback, link-local,
/// CGNAT (`100.64.0.0/10`), multicast, documentation, broadcast, ULA (`fc00::/7`),
/// IPv6 link-local (`fe80::/10`), and IPv4-mapped IPv6 addresses pointing to non-public IPv4.
fn is_ssrf_blocked_host(host: &str) -> bool {
    let h = host.trim_matches(|c| c == '[' || c == ']');
    let Ok(ip) = h.parse::<IpAddr>() else {
        // Fail closed on unresolved hostnames to eliminate DNS-rebinding SSRF.
        return true;
    };
    !is_public_routable_ip(ip)
}

fn is_public_routable_v4(v4: std::net::Ipv4Addr) -> bool {
    let o = v4.octets();
    let is_cgnat = o[0] == 100 && (64..=127).contains(&o[1]);
    let is_benchmark = o[0] == 198 && (o[1] == 18 || o[1] == 19);
    let is_reserved_240 = o[0] >= 240;
    let is_this_net = o[0] == 0;
    !(v4.is_private()
        || v4.is_loopback()
        || v4.is_link_local()
        || v4.is_broadcast()
        || v4.is_documentation()
        || v4.is_multicast()
        || v4.is_unspecified()
        || is_cgnat
        || is_benchmark
        || is_reserved_240
        || is_this_net)
}

fn is_public_routable_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_routable_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_public_routable_v4(mapped);
            }
            let seg = v6.segments();
            // Positive allowlist: ONLY IANA Global Unicast (`2000::/3`), minus special-purpose sub-blocks!
            let is_iana_global_unicast = (seg[0] & 0xe000) == 0x2000;
            if !is_iana_global_unicast {
                return false;
            }
            let is_doc = seg[0] == 0x2001 && seg[1] == 0x0db8; // RFC 3849 documentation
            let is_teredo = seg[0] == 0x2001 && seg[1] == 0x0000; // RFC 4380 Teredo tunneling
            let is_benchmark = seg[0] == 0x2001 && seg[1] == 0x0002 && seg[2] == 0x0000; // RFC 5180
            let is_orchid =
                seg[0] == 0x2001 && ((seg[1] & 0xfff0) == 0x0010 || (seg[1] & 0xfff0) == 0x0020);
            let is_6to4 = seg[0] == 0x2002; // RFC 3056 (may encapsulate private IPv4)
            !(is_doc || is_teredo || is_benchmark || is_orchid || is_6to4)
        }
    }
}

// ============================================================================
// 6. RemoteSessionProvider Implementation
// ============================================================================

struct ActiveSession {
    handle: RemoteSessionHandle,
    congestion: AdaptiveBitrateController,
    idr_requests: u64,
    relay_endpoint: Option<String>,
}

/// Adaptive remote streaming session manager implementing `aetherdroid_contracts::RemoteSessionProvider`.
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

    /// Start a relayed streaming session ONLY if the relay endpoint is currently authorized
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
        "aetherlink_adaptive_v2_proto"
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
                "prototype session provider does not forward input or reference-frame invalidation without a live transport sink".into(),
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
    fn aimd_controller_backs_off_throttles_idr_and_recovers() {
        let mut ctrl = AdaptiveBitrateController::new(10_000, 1_500, 16_000);
        let t0 = Instant::now();
        // Severe packet loss triggers drop + IDR
        let d1 = ctrl.on_loss_stats(180, 0.08, t0);
        assert!(d1.request_idr);
        assert!(d1.target_bitrate_kbps < 7_000);

        // Immediate second loss within 500ms cooldown throttles duplicate IDR
        let d2 = ctrl.on_loss_stats(180, 0.08, t0 + Duration::from_millis(100));
        assert!(!d2.request_idr);

        // 3 clean windows begin additive ramp
        let mut last = d2.target_bitrate_kbps;
        for step in 1..=4 {
            let d = ctrl.on_loss_stats(12, 0.0, t0 + Duration::from_secs(step));
            last = d.target_bitrate_kbps;
        }
        assert!(last > d2.target_bitrate_kbps);
    }

    #[test]
    fn opus_jitter_buffer_handles_start_plc_gaps_and_drop_cap() {
        let mut jb = OpusAudioJitterBuffer::new(60, 100);
        for seq in 1..=3 {
            jb.push(AudioPacket {
                sequence: seq,
                timestamp_ms: seq as u64 * 20,
                frame_duration_ms: 20,
                opus_payload: vec![seq as u8],
            });
        }
        assert_eq!(jb.pop_next(), AudioPopOutcome::Packet(vec![1]));
        // Skip seq 4, push seq 5 -> seq 2, 3, then ConcealLoss at 4, then 5
        jb.push(AudioPacket {
            sequence: 5,
            timestamp_ms: 100,
            frame_duration_ms: 20,
            opus_payload: vec![5],
        });
        assert_eq!(jb.pop_next(), AudioPopOutcome::Packet(vec![2]));
        assert_eq!(jb.pop_next(), AudioPopOutcome::Packet(vec![3]));
        assert_eq!(jb.pop_next(), AudioPopOutcome::ConcealLoss);
        assert_eq!(jb.pop_next(), AudioPopOutcome::Packet(vec![5]));

        // Verify u32 sequence wraparound across u32::MAX -> 0 -> 1 works cleanly
        let mut wrap = OpusAudioJitterBuffer::new(40, 120);
        for seq in [u32::MAX - 1, u32::MAX, 0, 1] {
            wrap.push(AudioPacket {
                sequence: seq,
                timestamp_ms: 0,
                frame_duration_ms: 20,
                opus_payload: vec![(seq & 0xFF) as u8],
            });
        }
        assert_eq!(wrap.pop_next(), AudioPopOutcome::Packet(vec![0xFE]));
        assert_eq!(wrap.pop_next(), AudioPopOutcome::Packet(vec![0xFF]));
        assert_eq!(wrap.pop_next(), AudioPopOutcome::Packet(vec![0x00]));
        assert_eq!(wrap.pop_next(), AudioPopOutcome::Packet(vec![0x01]));
    }

    #[test]
    fn decoder_recovery_escalates_flush_restart_backoff_then_gives_up() {
        let mut sm = DecoderRecoveryMachine::new(6);
        assert_eq!(sm.on_codec_error(), RecoveryAction::FlushAndRequestIdr);
        assert_eq!(sm.on_codec_error(), RecoveryAction::FlushAndRequestIdr);
        assert_eq!(sm.on_codec_error(), RecoveryAction::RestartDecoder);
        assert_eq!(sm.on_codec_error(), RecoveryAction::RestartDecoder);
        assert!(matches!(
            sm.on_codec_error(),
            RecoveryAction::ReconnectWithBackoffMs(250)
        ));
        assert!(matches!(
            sm.on_codec_error(),
            RecoveryAction::ReconnectWithBackoffMs(500)
        ));
        assert_eq!(sm.on_codec_error(), RecoveryAction::GiveUpFailed);
    }

    #[test]
    fn binary_gamepad_packet_roundtrips_exactly_20_bytes() {
        let pkt = BinaryGamepadPacket {
            sequence: 42,
            controller_id: 1,
            buttons: 0x1005,
            lx: -16384,
            ly: 32767,
            rx: 512,
            ry: -512,
            lt: 200,
            rt: 128,
            client_ts_ms: 1234,
        };
        let encoded = pkt.encode();
        assert_eq!(encoded.len(), GAMEPAD_FRAME_LEN);
        assert_eq!(BinaryGamepadPacket::decode(&encoded), Some(pkt));
    }

    #[test]
    fn relay_allowlist_blocks_ssrf_and_expires_unadvertised_relays() {
        let mut list = RelayAllowlist::new(16, Duration::from_secs(600));
        let t0 = Instant::now();
        // Block loopback, link-local, RFC 1918, CGNAT, IPv4-mapped IPv6, ULA, and unresolved DNS
        assert!(!list.register_advertised_relay("127.0.0.1:21117", t0));
        assert!(!list.register_advertised_relay("169.254.169.254:80", t0));
        assert!(!list.register_advertised_relay("10.0.0.5:21117", t0));
        assert!(!list.register_advertised_relay("100.64.0.1:21117", t0));
        assert!(!list.register_advertised_relay("[::ffff:127.0.0.1]:21117", t0));
        assert!(!list.register_advertised_relay("[fc00::1]:21117", t0));
        assert!(!list.register_advertised_relay("relay.example.com:21117", t0));

        // Permit globally routable public IP literals only
        assert!(list.register_advertised_relay("198.51.101.42:21117", t0));
        assert!(list.is_authorized_relay("198.51.101.42:21117", t0 + Duration::from_secs(30)));
        assert!(!list.is_authorized_relay("8.8.8.8:21117", t0));
        assert!(!list.is_authorized_relay("198.51.101.42:21117", t0 + Duration::from_secs(601)));
    }

    #[test]
    fn provider_contract_manages_sessions_relays_and_explicit_unsupported_controls() {
        let prov = AdaptiveRemoteProvider::new();
        let target = RemoteTarget::AndroidInstance {
            instance_id: Uuid::new_v4(),
        };
        // Unregistered relay MUST fail closed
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
        // Unsupported control commands return explicit Unsupported error (never silently swallowed)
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
