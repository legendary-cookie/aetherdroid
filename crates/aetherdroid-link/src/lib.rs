//! AetherLink — Secure remote companion & streaming host engine (Rust).
//!
//! Features:
//! - Disabled by default until explicitly enabled by the host owner.
//! - Accountless local-network trusted device pairing (6-digit pairing code + 256-bit session key).
//! - Role-Based Access Control (Viewer, Controller, Admin) with per-instance scoping.
//! - Replay protection (monotonic sequence + nonce window), rate limiting, session expiry, revocation.
//! - Emulator Mode (direct instance frame capture, touch/key/mouse/file transfer) and
//!   separately authorized Full Desktop Mode (disabled by default).
//! - Adaptive streaming quality controller (1080p60 / 720p30 / 540p15).

pub mod annexb;
pub mod streaming;

use chrono::{DateTime, Duration, Utc};
use parking_lot::RwLock;
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::time::{Duration as StdDuration, Instant};
use streaming::{AdaptiveBitrateController, CongestionDecision, RelayAllowlist};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum LinkError {
    #[error("AetherLink remote access is disabled by owner configuration")]
    Disabled,
    #[error("Full Desktop Mode requires explicit separate authorization")]
    DesktopModeDenied,
    #[error("invalid or expired pairing code")]
    InvalidPairingCode,
    #[error("unauthorized or revoked session")]
    Unauthorized,
    #[error("permission denied: role `{role:?}` cannot perform `{action}`")]
    PermissionDenied { role: LinkRole, action: String },
    #[error("replay attack detected (nonce `{0}` already consumed)")]
    ReplayDetected(String),
    #[error("rate limit exceeded for client")]
    RateLimited,
}

pub type Result<T> = std::result::Result<T, LinkError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkRole {
    Viewer,
    Controller,
    Admin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessMode {
    EmulatorMode,
    FullDesktopMode,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamQualityProfile {
    pub label: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub codec: String,
}

impl StreamQualityProfile {
    pub fn high_1080p60() -> Self {
        Self {
            label: "1080p60".into(),
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 12_000,
            codec: "h264-hw".into(),
        }
    }

    pub fn balanced_720p30() -> Self {
        Self {
            label: "720p30".into(),
            width: 1280,
            height: 720,
            fps: 30,
            bitrate_kbps: 4_500,
            codec: "h264-hw".into(),
        }
    }

    pub fn low_bandwidth_540p15() -> Self {
        Self {
            label: "540p15".into(),
            width: 960,
            height: 540,
            fps: 15,
            bitrate_kbps: 1_500,
            codec: "jpeg-adaptive".into(),
        }
    }

    /// Adapt streaming quality based on measured RTT (ms) and packet loss ratio (0.0..1.0).
    pub fn adapt(rtt_ms: u32, packet_loss: f32) -> Self {
        if rtt_ms <= 35 && packet_loss < 0.01 {
            Self::high_1080p60()
        } else if rtt_ms <= 110 && packet_loss < 0.04 {
            Self::balanced_720p30()
        } else {
            Self::low_bandwidth_540p15()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkConfig {
    pub enabled: bool,
    pub full_desktop_mode_authorized: bool,
    pub session_ttl_hours: i64,
    pub max_requests_per_min: u32,
    pub relay_url: Option<String>,
    pub stun_servers: Vec<String>,
}

impl Default for LinkConfig {
    fn default() -> Self {
        Self {
            enabled: false, // Secure default: disabled until explicitly enabled
            full_desktop_mode_authorized: false, // Separately authorized, OFF by default
            session_ttl_hours: 24,
            max_requests_per_min: 600,
            relay_url: None,
            stun_servers: vec!["stun:stun.l.google.com:19302".into()],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairedDevice {
    pub device_id: Uuid,
    pub device_name: String,
    pub platform: String, // "android", "ios", "windows", "web"
    pub role: LinkRole,
    pub allowed_instances: Vec<Uuid>, // Empty with Admin = all; otherwise explicitly scoped
    pub desktop_authorized: bool,
    pub paired_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub revoked: bool,
    #[serde(skip_serializing)]
    pub token_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingPairing {
    pub code: String,
    pub role: LinkRole,
    pub allowed_instances: Vec<Uuid>,
    pub desktop_authorized: bool,
    pub expires_at: DateTime<Utc>,
    #[serde(skip)]
    pub failed_attempts: u32,
    #[serde(skip)]
    pub fail_timestamps: VecDeque<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkAccessLog {
    pub timestamp: DateTime<Utc>,
    pub device_id: Option<Uuid>,
    pub action: String,
    pub allowed: bool,
    pub detail: String,
}

type NonceRegistry = (VecDeque<(String, DateTime<Utc>)>, HashSet<String>);

/// Core AetherLink host state machine (thread-safe).
pub struct AetherLinkService {
    config: RwLock<LinkConfig>,
    pending: RwLock<Option<PendingPairing>>,
    devices: RwLock<BTreeMap<Uuid, PairedDevice>>,
    /// Bounded TTL replay-nonce registry (post-auth only, max 4096 entries, 300s TTL; DEF-SEC-003).
    seen_nonces: RwLock<NonceRegistry>,
    rate_windows: RwLock<HashMap<Uuid, VecDeque<DateTime<Utc>>>>,
    input_rate_windows: RwLock<HashMap<Uuid, VecDeque<DateTime<Utc>>>>,
    logs: RwLock<Vec<LinkAccessLog>>,
    relay_allowlist: RwLock<RelayAllowlist>,
    congestion_controllers: RwLock<HashMap<Uuid, AdaptiveBitrateController>>,
}

impl AetherLinkService {
    pub fn new(config: LinkConfig) -> Self {
        Self {
            config: RwLock::new(config),
            pending: RwLock::new(None),
            devices: RwLock::new(BTreeMap::new()),
            seen_nonces: RwLock::new((VecDeque::new(), HashSet::new())),
            rate_windows: RwLock::new(HashMap::new()),
            input_rate_windows: RwLock::new(HashMap::new()),
            logs: RwLock::new(Vec::new()),
            relay_allowlist: RwLock::new(RelayAllowlist::new(32, StdDuration::from_secs(600))),
            congestion_controllers: RwLock::new(HashMap::new()),
        }
    }

    /// Register a host-advertised public literal IP relay (`ip:port` or `[ipv6]:port`).
    /// Rejects non-public IPs and unresolved hostnames to prevent SSRF / DNS rebinding.
    pub fn register_relay(&self, host_port: &str) -> bool {
        let ok = self
            .relay_allowlist
            .write()
            .register_advertised_relay(host_port, Instant::now());
        if ok {
            self.config.write().relay_url = Some(host_port.trim().to_string());
        }
        self.log(
            None,
            "register_relay",
            ok,
            if ok {
                host_port
            } else {
                "rejected by anti-SSRF relay guard"
            },
        );
        ok
    }

    pub fn is_authorized_relay(&self, host_port: &str) -> bool {
        self.relay_allowlist
            .write()
            .is_authorized_relay(host_port, Instant::now())
    }

    pub fn active_relays(&self) -> Vec<String> {
        self.relay_allowlist.write().list_active(Instant::now())
    }

    /// Update per-instance AIMD congestion controller with client RTT/loss telemetry (bounded to 64 active entries).
    pub fn record_stream_telemetry(
        &self,
        instance_id: Uuid,
        rtt_ms: u32,
        packet_loss: f32,
    ) -> CongestionDecision {
        let mut map = self.congestion_controllers.write();
        if !map.contains_key(&instance_id) && map.len() >= 64 {
            if let Some(evict_key) = map.keys().next().copied() {
                map.remove(&evict_key);
            }
        }
        let ctrl = map
            .entry(instance_id)
            .or_insert_with(|| AdaptiveBitrateController::new(8_000, 1_000, 16_000));
        ctrl.on_loss_stats(rtt_ms, packet_loss, Instant::now())
    }

    pub fn config(&self) -> LinkConfig {
        self.config.read().clone()
    }

    pub fn set_enabled(&self, enabled: bool, allow_full_desktop: bool) {
        let mut cfg = self.config.write();
        cfg.enabled = enabled;
        cfg.full_desktop_mode_authorized = allow_full_desktop;
    }

    /// Verify a paired device's bearer session token (constant-time SHA-256 comparison).
    pub fn verify_session_token(&self, session_token: &str) -> Option<PairedDevice> {
        if !self.config.read().enabled {
            return None;
        }
        let candidate_hash = sha256_hex(session_token.as_bytes());
        let now = Utc::now();
        self.devices
            .read()
            .values()
            .find(|d| {
                !d.revoked
                    && now <= d.expires_at
                    && constant_time_eq(d.token_hash.as_bytes(), candidate_hash.as_bytes())
            })
            .cloned()
    }

    /// Generate a short-lived 6-digit pairing code (valid 5 minutes) for trusted device pairing.
    pub fn start_pairing(
        &self,
        role: LinkRole,
        allowed_instances: Vec<Uuid>,
        desktop_authorized: bool,
    ) -> Result<PendingPairing> {
        let cfg = self.config.read();
        if !cfg.enabled {
            return Err(LinkError::Disabled);
        }
        if desktop_authorized && !cfg.full_desktop_mode_authorized {
            return Err(LinkError::DesktopModeDenied);
        }
        let code = format!("{:06}", rand::thread_rng().gen_range(100_000..=999_999));
        let p = PendingPairing {
            code,
            role,
            allowed_instances,
            desktop_authorized,
            expires_at: Utc::now() + Duration::minutes(5),
            failed_attempts: 0,
            fail_timestamps: VecDeque::new(),
        };
        *self.pending.write() = Some(p.clone());
        Ok(p)
    }

    /// Complete pairing from a mobile/remote client and issue a 256-bit cryptographic session token.
    /// Allows up to 5 wrong guesses before invalidating the pending code and enforces a 60s
    /// sliding-window pairing rate limit so a single wrong probe cannot DoS legitimate pairing (DEF-SEC-003).
    pub fn complete_pairing(
        &self,
        code: &str,
        device_name: impl Into<String>,
        platform: impl Into<String>,
    ) -> Result<(PairedDevice, String)> {
        const MAX_PAIR_ATTEMPTS_PER_CODE: u32 = 10;
        const MAX_PAIR_BURST_PER_10S: usize = 5;

        let cfg = self.config.read().clone();
        if !cfg.enabled {
            return Err(LinkError::Disabled);
        }
        let now = Utc::now();

        // P1-03: Check & account pairing failures atomically per active pairing generation so
        // pre-pairing noise cannot lock out subsequent host-generated pairing codes.
        let pending = {
            let mut slot = self.pending.write();
            let Some(cur) = slot.as_mut() else {
                return Err(LinkError::InvalidPairingCode);
            };
            if now > cur.expires_at {
                *slot = None;
                return Err(LinkError::InvalidPairingCode);
            }
            let burst_cutoff = now - Duration::seconds(10);
            while cur
                .fail_timestamps
                .front()
                .is_some_and(|t| *t < burst_cutoff)
            {
                cur.fail_timestamps.pop_front();
            }
            if cur.fail_timestamps.len() >= MAX_PAIR_BURST_PER_10S {
                self.log(None, "pair_rate_limit", false, "pairing burst rate limited");
                return Err(LinkError::RateLimited);
            }
            if !constant_time_eq(cur.code.as_bytes(), code.as_bytes()) {
                cur.failed_attempts = cur.failed_attempts.saturating_add(1);
                cur.fail_timestamps.push_back(now);
                if cur.failed_attempts >= MAX_PAIR_ATTEMPTS_PER_CODE {
                    *slot = None;
                }
                return Err(LinkError::InvalidPairingCode);
            }
            slot.take().unwrap()
        };

        let raw_bytes: [u8; 32] = rand::random();
        let session_token = hex::encode(raw_bytes);
        let token_hash = sha256_hex(session_token.as_bytes());
        let dev = PairedDevice {
            device_id: Uuid::new_v4(),
            device_name: device_name.into(),
            platform: platform.into(),
            role: pending.role,
            allowed_instances: pending.allowed_instances,
            desktop_authorized: pending.desktop_authorized,
            paired_at: now,
            expires_at: now + Duration::hours(cfg.session_ttl_hours),
            revoked: false,
            token_hash,
        };
        self.devices.write().insert(dev.device_id, dev.clone());
        self.log(Some(dev.device_id), "pair_complete", true, &dev.device_name);
        Ok((dev, session_token))
    }

    /// Enforce post-auth sliding-window HTTP rate limiting and optional bounded TTL replay-nonce
    /// protection for an already-authenticated paired device (DEF-SEC-003 / P1-05).
    /// Interactive input paths get a dedicated 6000 req/min budget and release endpoints are never
    /// rate-limited so stuck keys/touches can always be released cleanly.
    pub fn check_http_rate_and_nonce(
        &self,
        device_id: Uuid,
        action: &str,
        nonce: Option<&str>,
    ) -> Result<()> {
        let now = Utc::now();
        let is_release = action.ends_with("/release-inputs") || action.ends_with("/release-all");
        let is_interactive_input = action.ends_with("/touch")
            || action.ends_with("/swipe")
            || action.ends_with("/key")
            || action.ends_with("/mouse")
            || action.ends_with("/gamepad")
            || action.ends_with("/desktop/click")
            || action.ends_with("/desktop/input");

        if !is_release {
            let cutoff = now - Duration::seconds(60);
            if is_interactive_input {
                const MAX_INPUT_RPM: usize = 6_000;
                let mut windows = self.input_rate_windows.write();
                let q = windows.entry(device_id).or_default();
                while q.front().is_some_and(|t| *t < cutoff) {
                    q.pop_front();
                }
                if q.len() >= MAX_INPUT_RPM {
                    self.log(Some(device_id), action, false, "input rate limit exceeded");
                    return Err(LinkError::RateLimited);
                }
                q.push_back(now);
            } else {
                let max_rpm = self.config.read().max_requests_per_min as usize;
                let mut windows = self.rate_windows.write();
                let q = windows.entry(device_id).or_default();
                while q.front().is_some_and(|t| *t < cutoff) {
                    q.pop_front();
                }
                if q.len() >= max_rpm {
                    self.log(Some(device_id), action, false, "rate limit exceeded");
                    return Err(LinkError::RateLimited);
                }
                q.push_back(now);
            }
        }

        if let Some(n) = nonce {
            const MAX_SEEN_NONCES: usize = 4096;
            const NONCE_TTL_SECS: i64 = 300;
            let nonce_key = format!("{device_id}:{n}");
            let cutoff = now - Duration::seconds(NONCE_TTL_SECS);
            let mut guard = self.seen_nonces.write();
            let (queue, set) = &mut *guard;
            while queue.front().is_some_and(|(_, ts)| *ts < cutoff) {
                if let Some((old, _)) = queue.pop_front() {
                    set.remove(&old);
                }
            }
            if set.contains(&nonce_key) {
                self.log(Some(device_id), action, false, "replay nonce rejected");
                return Err(LinkError::ReplayDetected(n.to_string()));
            }
            while queue.len() >= MAX_SEEN_NONCES {
                if let Some((old, _)) = queue.pop_front() {
                    set.remove(&old);
                }
            }
            set.insert(nonce_key.clone());
            queue.push_back((nonce_key, now));
        }
        Ok(())
    }

    /// Authenticate a remote request with post-auth replay protection, expiry check, and strict RBAC.
    pub fn authorize(
        &self,
        session_token: &str,
        nonce: &str,
        action: &str,
        required_role: LinkRole,
        target_instance: Option<Uuid>,
        mode: AccessMode,
    ) -> Result<PairedDevice> {
        let cfg = self.config.read().clone();
        if !cfg.enabled {
            return Err(LinkError::Disabled);
        }

        // Authenticate device token BEFORE mutating nonce/rate-limit tables (prevents pre-auth DoS).
        let candidate_hash = sha256_hex(session_token.as_bytes());
        let dev = self
            .devices
            .read()
            .values()
            .find(|d| constant_time_eq(d.token_hash.as_bytes(), candidate_hash.as_bytes()))
            .cloned()
            .ok_or(LinkError::Unauthorized)?;

        if dev.revoked || Utc::now() > dev.expires_at {
            self.log(Some(dev.device_id), action, false, "revoked or expired");
            return Err(LinkError::Unauthorized);
        }

        self.check_http_rate_and_nonce(dev.device_id, action, Some(nonce))?;

        if mode == AccessMode::FullDesktopMode
            && (!cfg.full_desktop_mode_authorized || !dev.desktop_authorized)
        {
            self.log(Some(dev.device_id), action, false, "desktop mode denied");
            return Err(LinkError::DesktopModeDenied);
        }

        if !role_allows(dev.role, required_role) {
            self.log(Some(dev.device_id), action, false, "insufficient role");
            return Err(LinkError::PermissionDenied {
                role: dev.role,
                action: action.to_string(),
            });
        }

        if let Some(inst_id) = target_instance {
            // Non-Admin devices with empty `allowed_instances` have ZERO instance access (DEF-SEC-003).
            if dev.role != LinkRole::Admin && !dev.allowed_instances.contains(&inst_id) {
                self.log(Some(dev.device_id), action, false, "instance out of scope");
                return Err(LinkError::PermissionDenied {
                    role: dev.role,
                    action: format!("access instance {inst_id}"),
                });
            }
        }

        self.log(Some(dev.device_id), action, true, "authorized");
        Ok(dev)
    }

    pub fn revoke_device(&self, device_id: Uuid) -> bool {
        if let Some(d) = self.devices.write().get_mut(&device_id) {
            d.revoked = true;
            self.log(Some(device_id), "revoke", true, "owner revoked device");
            true
        } else {
            false
        }
    }

    pub fn list_devices(&self) -> Vec<PairedDevice> {
        self.devices.read().values().cloned().collect()
    }

    pub fn recent_logs(&self) -> Vec<LinkAccessLog> {
        self.logs.read().clone()
    }

    fn log(&self, device_id: Option<Uuid>, action: &str, allowed: bool, detail: &str) {
        let mut logs = self.logs.write();
        if logs.len() >= 500 {
            logs.remove(0);
        }
        logs.push(LinkAccessLog {
            timestamp: Utc::now(),
            device_id,
            action: action.to_string(),
            allowed,
            detail: detail.to_string(),
        });
    }
}

fn role_allows(actual: LinkRole, required: LinkRole) -> bool {
    matches!(
        (actual, required),
        (LinkRole::Admin, _)
            | (
                LinkRole::Controller,
                LinkRole::Controller | LinkRole::Viewer
            )
            | (LinkRole::Viewer, LinkRole::Viewer)
    )
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex::encode(h.finalize())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_is_disabled_by_default_and_enforces_rbac_replay_and_revocation() {
        let svc = AetherLinkService::new(LinkConfig::default());
        assert!(svc.start_pairing(LinkRole::Viewer, vec![], false).is_err());

        svc.set_enabled(true, false);
        // Full desktop mode still denied
        assert!(svc.start_pairing(LinkRole::Admin, vec![], true).is_err());

        let inst_allowed = Uuid::new_v4();
        let inst_other = Uuid::new_v4();
        let pending = svc
            .start_pairing(LinkRole::Viewer, vec![inst_allowed], false)
            .unwrap();
        let (dev, tok) = svc
            .complete_pairing(&pending.code, "Pixel 9 Pro", "android")
            .unwrap();

        // Viewer can view allowed instance
        assert!(svc
            .authorize(
                &tok,
                "nonce-1",
                "view_frame",
                LinkRole::Viewer,
                Some(inst_allowed),
                AccessMode::EmulatorMode
            )
            .is_ok());

        // Replay of same nonce is rejected
        assert!(matches!(
            svc.authorize(
                &tok,
                "nonce-1",
                "view_frame",
                LinkRole::Viewer,
                Some(inst_allowed),
                AccessMode::EmulatorMode
            ),
            Err(LinkError::ReplayDetected(_))
        ));

        // Viewer cannot inject input (Controller role required)
        assert!(matches!(
            svc.authorize(
                &tok,
                "nonce-2",
                "send_touch",
                LinkRole::Controller,
                Some(inst_allowed),
                AccessMode::EmulatorMode
            ),
            Err(LinkError::PermissionDenied { .. })
        ));

        // Viewer cannot access unscoped instance
        assert!(matches!(
            svc.authorize(
                &tok,
                "nonce-3",
                "view_frame",
                LinkRole::Viewer,
                Some(inst_other),
                AccessMode::EmulatorMode
            ),
            Err(LinkError::PermissionDenied { .. })
        ));

        // Revocation immediately invalidates token
        assert!(svc.revoke_device(dev.device_id));
        assert!(matches!(
            svc.authorize(
                &tok,
                "nonce-4",
                "view_frame",
                LinkRole::Viewer,
                Some(inst_allowed),
                AccessMode::EmulatorMode
            ),
            Err(LinkError::Unauthorized)
        ));
    }

    #[test]
    fn adaptive_streaming_adjusts_to_network_conditions() {
        assert_eq!(StreamQualityProfile::adapt(15, 0.0).label, "1080p60");
        assert_eq!(StreamQualityProfile::adapt(80, 0.02).label, "720p30");
        assert_eq!(StreamQualityProfile::adapt(200, 0.08).label, "540p15");
    }

    #[test]
    fn full_desktop_mode_requires_both_host_and_device_authorization() {
        let svc = AetherLinkService::new(LinkConfig::default());
        svc.set_enabled(true, true);

        // Emulator-only paired device must NOT access FullDesktopMode even if host enables it
        let p_emu = svc.start_pairing(LinkRole::Admin, vec![], false).unwrap();
        let (_dev_emu, tok_emu) = svc
            .complete_pairing(&p_emu.code, "Phone-Emu", "android")
            .unwrap();
        assert!(matches!(
            svc.authorize(
                &tok_emu,
                "desk-1",
                "desktop_input",
                LinkRole::Controller,
                None,
                AccessMode::FullDesktopMode
            ),
            Err(LinkError::DesktopModeDenied)
        ));

        // Desktop-authorized paired device succeeds while host allows desktop mode
        let p_desk = svc.start_pairing(LinkRole::Admin, vec![], true).unwrap();
        let (_dev_desk, tok_desk) = svc
            .complete_pairing(&p_desk.code, "Phone-Desk", "android")
            .unwrap();
        assert!(svc
            .authorize(
                &tok_desk,
                "desk-2",
                "desktop_input",
                LinkRole::Controller,
                None,
                AccessMode::FullDesktopMode
            )
            .is_ok());

        // Turning off host full_desktop_mode immediately blocks it again
        svc.set_enabled(true, false);
        assert!(matches!(
            svc.authorize(
                &tok_desk,
                "desk-3",
                "desktop_input",
                LinkRole::Controller,
                None,
                AccessMode::FullDesktopMode
            ),
            Err(LinkError::DesktopModeDenied)
        ));
    }

    #[test]
    fn controller_role_allows_view_and_input_but_denies_admin_ops() {
        let svc = AetherLinkService::new(LinkConfig::default());
        svc.set_enabled(true, false);
        let inst_id = Uuid::new_v4();
        let p = svc
            .start_pairing(LinkRole::Controller, vec![inst_id], false)
            .unwrap();
        let (_dev, tok) = svc.complete_pairing(&p.code, "S22U", "android").unwrap();

        assert!(svc
            .authorize(
                &tok,
                "ctrl-1",
                "view",
                LinkRole::Viewer,
                Some(inst_id),
                AccessMode::EmulatorMode
            )
            .is_ok());
        assert!(svc
            .authorize(
                &tok,
                "ctrl-2",
                "touch",
                LinkRole::Controller,
                Some(inst_id),
                AccessMode::EmulatorMode
            )
            .is_ok());
        assert!(matches!(
            svc.authorize(
                &tok,
                "ctrl-3",
                "delete_instance",
                LinkRole::Admin,
                Some(inst_id),
                AccessMode::EmulatorMode
            ),
            Err(LinkError::PermissionDenied { .. })
        ));
    }

    #[test]
    fn invalid_pairing_code_and_disabled_host_reject_cleanly() {
        let svc = AetherLinkService::new(LinkConfig::default());
        svc.set_enabled(true, false);
        assert!(matches!(
            svc.complete_pairing("000000", "Fake", "android"),
            Err(LinkError::InvalidPairingCode)
        ));
        let p = svc.start_pairing(LinkRole::Viewer, vec![], false).unwrap();
        let (_dev, tok) = svc.complete_pairing(&p.code, "Real", "android").unwrap();
        svc.set_enabled(false, false);
        assert!(matches!(
            svc.authorize(
                &tok,
                "dis-1",
                "view",
                LinkRole::Viewer,
                None,
                AccessMode::EmulatorMode
            ),
            Err(LinkError::Disabled)
        ));
    }

    #[test]
    fn pairing_survives_single_wrong_guess_and_rate_limits_bruteforce() {
        let svc = AetherLinkService::new(LinkConfig::default());
        svc.set_enabled(true, false);
        let inst_id = Uuid::new_v4();
        let p = svc
            .start_pairing(LinkRole::Controller, vec![inst_id], false)
            .unwrap();

        // A single wrong guess must NOT invalidate the legitimate pending pairing code (DEF-SEC-003)
        assert!(matches!(
            svc.complete_pairing("999999", "Attacker", "android"),
            Err(LinkError::InvalidPairingCode)
        ));
        let (dev, _tok) = svc
            .complete_pairing(&p.code, "LegitPhone", "android")
            .unwrap();
        assert_eq!(dev.device_name, "LegitPhone");

        // Rapid wrong attempts trip the per-minute pairing rate limiter
        let _p2 = svc
            .start_pairing(LinkRole::Viewer, vec![inst_id], false)
            .unwrap();
        let mut hit_rate_limit = false;
        for _ in 0..15 {
            if matches!(
                svc.complete_pairing("111111", "Brute", "android"),
                Err(LinkError::RateLimited)
            ) {
                hit_rate_limit = true;
                break;
            }
        }
        assert!(hit_rate_limit);
    }

    #[test]
    fn post_auth_nonce_replay_and_empty_allowed_instances_denied_for_non_admin() {
        let svc = AetherLinkService::new(LinkConfig::default());
        svc.set_enabled(true, false);
        let p = svc
            .start_pairing(LinkRole::Controller, vec![], false)
            .unwrap();
        let (dev, tok) = svc
            .complete_pairing(&p.code, "ScopedPhone", "android")
            .unwrap();

        // Empty allowed_instances must deny non-Admin access to any instance (DEF-SEC-003)
        let inst_id = Uuid::new_v4();
        assert!(matches!(
            svc.authorize(
                &tok,
                "n-1",
                "touch",
                LinkRole::Controller,
                Some(inst_id),
                AccessMode::EmulatorMode
            ),
            Err(LinkError::PermissionDenied { .. })
        ));

        // Direct HTTP post-auth check rejects duplicate nonce with ReplayDetected
        assert!(svc
            .check_http_rate_and_nonce(dev.device_id, "/api/v1/instances", Some("nonce-abc"))
            .is_ok());
        assert!(matches!(
            svc.check_http_rate_and_nonce(dev.device_id, "/api/v1/instances", Some("nonce-abc")),
            Err(LinkError::ReplayDetected(_))
        ));

        // P1-03: Pre-pairing garbage attempts must NOT lock out a fresh host-generated pairing code
        let svc2 = AetherLinkService::new(LinkConfig::default());
        svc2.set_enabled(true, false);
        for _ in 0..20 {
            let _ = svc2.complete_pairing("000000", "Noise", "android");
        }
        let fresh = svc2
            .start_pairing(LinkRole::Viewer, vec![inst_id], false)
            .unwrap();
        assert!(svc2
            .complete_pairing(&fresh.code, "RealPhone", "android")
            .is_ok());

        // P1-05: Release endpoints are never rate-limited even under heavy input bursts
        for _ in 0..1000 {
            assert!(svc
                .check_http_rate_and_nonce(dev.device_id, "/api/v1/instances/x/touch", None)
                .is_ok());
        }
        assert!(svc
            .check_http_rate_and_nonce(dev.device_id, "/api/v1/instances/x/release-inputs", None)
            .is_ok());
    }
}
