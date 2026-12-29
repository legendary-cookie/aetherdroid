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
pub mod discovery;
pub mod p2p;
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
    #[serde(default = "default_pairing_attempts")]
    pub attempts_remaining: u8,
}

fn default_pairing_attempts() -> u8 {
    5
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkAccessLog {
    pub timestamp: DateTime<Utc>,
    pub device_id: Option<Uuid>,
    pub action: String,
    pub allowed: bool,
    pub detail: String,
}

const NONCE_TTL_SECS: i64 = 300;
const MAX_TRACKED_NONCES_PER_DEVICE: usize = 40_960;
const ESSENTIAL_RELEASE_NONCE_RESERVE: usize = 1_024;
const MAX_TRACKED_NONCE_DEVICES: usize = 128;
const MAX_PAIR_ATTEMPTS_PER_MIN: usize = 12;

struct DeviceNonceCache {
    seen: HashSet<String>,
    order: VecDeque<(DateTime<Utc>, String)>,
}

impl DeviceNonceCache {
    fn new() -> Self {
        Self {
            seen: HashSet::new(),
            order: VecDeque::new(),
        }
    }

    fn prune_expired(&mut self, cutoff: DateTime<Utc>) {
        while self.order.front().is_some_and(|(ts, _)| *ts < cutoff) {
            if let Some((_, old)) = self.order.pop_front() {
                self.seen.remove(&old);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum RateBucket {
    Standard,
    Interactive,
}

type RateWindowMap = HashMap<(Uuid, RateBucket), VecDeque<DateTime<Utc>>>;

/// Single-use, non-forgeable reservation proof returned by
/// [`AetherLinkService::reserve_pairing_attempt_slot`] and consumed by
/// [`AetherLinkService::complete_pairing_with_reserved_slot`] so no caller can ever bypass the
/// atomic pairing rate limiter (P1-01).
#[derive(Debug)]
pub struct PairingAttemptPermit {
    _private: (),
}

/// Core AetherLink host state machine (thread-safe).
pub struct AetherLinkService {
    config: RwLock<LinkConfig>,
    pending: RwLock<Option<PendingPairing>>,
    pair_rate_window: RwLock<VecDeque<DateTime<Utc>>>,
    devices: RwLock<BTreeMap<Uuid, PairedDevice>>,
    nonce_caches: RwLock<HashMap<Uuid, DeviceNonceCache>>,
    rate_windows: RwLock<RateWindowMap>,
    logs: RwLock<Vec<LinkAccessLog>>,
    relay_allowlist: RwLock<RelayAllowlist>,
    congestion_controllers: RwLock<HashMap<Uuid, AdaptiveBitrateController>>,
}

impl AetherLinkService {
    pub fn new(config: LinkConfig) -> Self {
        Self {
            config: RwLock::new(config),
            pending: RwLock::new(None),
            pair_rate_window: RwLock::new(VecDeque::new()),
            devices: RwLock::new(BTreeMap::new()),
            nonce_caches: RwLock::new(HashMap::new()),
            rate_windows: RwLock::new(HashMap::new()),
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
            attempts_remaining: default_pairing_attempts(),
        };
        *self.pending.write() = Some(p.clone());
        Ok(p)
    }

    /// Atomically verify pairing is enabled, check the 60s sliding window, AND reserve a single-use
    /// [`PairingAttemptPermit`] while holding both locks in one critical section BEFORE untrusted
    /// JSON deserialization (P1-01).
    pub fn reserve_pairing_attempt_slot(&self) -> Result<PairingAttemptPermit> {
        let cfg = self.config.read();
        let mut win = self.pair_rate_window.write();
        if !cfg.enabled {
            return Err(LinkError::Disabled);
        }
        let now = Utc::now();
        let cutoff = now - Duration::seconds(60);
        while win.front().is_some_and(|t| *t < cutoff) {
            win.pop_front();
        }
        if win.len() >= MAX_PAIR_ATTEMPTS_PER_MIN {
            drop(win);
            drop(cfg);
            self.log(None, "pair_complete", false, "pairing rate limit exceeded");
            return Err(LinkError::RateLimited);
        }
        win.push_back(now);
        Ok(PairingAttemptPermit { _private: () })
    }

    /// Log a malformed pairing payload whose rate-limit slot was already atomically reserved.
    pub fn log_malformed_pairing_payload(&self, _permit: PairingAttemptPermit) {
        self.log(None, "pair_complete", false, "malformed pairing payload");
    }

    /// Complete pairing by consuming a single-use [`PairingAttemptPermit`] previously acquired via
    /// [`reserve_pairing_attempt_slot`] (P1-01).
    pub fn complete_pairing_with_reserved_slot(
        &self,
        _permit: PairingAttemptPermit,
        code: &str,
        device_name: impl Into<String>,
        platform: impl Into<String>,
    ) -> Result<(PairedDevice, String)> {
        let cfg = self.config.read().clone();
        if !cfg.enabled {
            return Err(LinkError::Disabled);
        }

        let pending = {
            let mut guard = self.pending.write();
            let Some(ref mut p) = *guard else {
                return Err(LinkError::InvalidPairingCode);
            };
            if Utc::now() > p.expires_at {
                *guard = None;
                return Err(LinkError::InvalidPairingCode);
            }
            if !constant_time_eq(p.code.as_bytes(), code.trim().as_bytes()) {
                p.attempts_remaining = p.attempts_remaining.saturating_sub(1);
                if p.attempts_remaining == 0 {
                    *guard = None;
                }
                self.log(None, "pair_complete", false, "invalid pairing code attempt");
                return Err(LinkError::InvalidPairingCode);
            }
            guard.take().unwrap()
        };

        let raw_bytes: [u8; 32] = rand::random();
        let session_token = hex::encode(raw_bytes);
        let token_hash = sha256_hex(session_token.as_bytes());
        let now = Utc::now();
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

    /// Complete pairing from a mobile/remote client and issue a 256-bit cryptographic session token.
    /// Rate-limited and preserves pending code for up to 5 attempts so a single wrong guess cannot
    /// DoS legitimate pairing (DEF-SEC-003).
    pub fn complete_pairing(
        &self,
        code: &str,
        device_name: impl Into<String>,
        platform: impl Into<String>,
    ) -> Result<(PairedDevice, String)> {
        let permit = self.reserve_pairing_attempt_slot()?;
        self.complete_pairing_with_reserved_slot(permit, code, device_name, platform)
    }

    /// Enforce post-authentication per-device sliding-window rate limiting and bounded TTL
    /// replay-nonce tracking (used by both `authorize()` and daemon HTTP `auth_middleware`, DEF-SEC-003).
    /// High-frequency interactive input routes receive a higher burst budget (`6000 rpm`), while
    /// `/release-inputs` is never rate-limited so key/touch releases cannot be dropped into stuck states.
    pub fn check_http_rate_and_nonce(
        &self,
        device_id: Uuid,
        nonce: Option<&str>,
        action: &str,
    ) -> Result<()> {
        let cfg = self.config.read().clone();
        if !cfg.enabled {
            return Err(LinkError::Disabled);
        }
        let now = Utc::now();
        // 1. Sliding-window per-device rate limit (60s window), exempting essential input releases.
        let is_essential_release =
            action.ends_with("/release-inputs") || action.ends_with("/sync/release-all");
        let is_interactive_input = action.ends_with("/touch")
            || action.ends_with("/swipe")
            || action.ends_with("/key")
            || action.ends_with("/mouse")
            || action.ends_with("/gamepad")
            || action.ends_with("/desktop/click")
            || action.ends_with("/desktop/input");
        if !is_essential_release {
            let (bucket, limit) = if is_interactive_input {
                (
                    RateBucket::Interactive,
                    (cfg.max_requests_per_min as usize).max(6_000),
                )
            } else {
                (RateBucket::Standard, cfg.max_requests_per_min as usize)
            };
            let cutoff = now - Duration::seconds(60);
            let mut windows = self.rate_windows.write();
            let q = windows.entry((device_id, bucket)).or_default();
            while q.front().is_some_and(|t| *t < cutoff) {
                q.pop_front();
            }
            if q.len() >= limit {
                self.log(Some(device_id), action, false, "rate limit exceeded");
                return Err(LinkError::RateLimited);
            }
            q.push_back(now);
        }
        // 2. Per-device bounded TTL nonce replay cache (ONLY recorded post-authentication!).
        // Sized to 40,960 unexpired nonces per device (> combined 5-min budget: 30,000 interactive
        // + 3,000 standard = 33,000) plus an extra 1,024-entry reserve for essential input releases
        // so `/release-inputs` and `/sync/release-all` can NEVER be rejected with 429 due to
        // nonce-cache saturation (P2-01).
        if let Some(raw_nonce) = nonce {
            let cutoff = now - Duration::seconds(NONCE_TTL_SECS);
            let mut caches = self.nonce_caches.write();
            if !caches.contains_key(&device_id) && caches.len() >= MAX_TRACKED_NONCE_DEVICES {
                for cache in caches.values_mut() {
                    cache.prune_expired(cutoff);
                }
                caches.retain(|_, c| !c.order.is_empty());
                if caches.len() >= MAX_TRACKED_NONCE_DEVICES && !is_essential_release {
                    self.log(Some(device_id), action, false, "nonce device table full");
                    return Err(LinkError::RateLimited);
                }
            }
            let cache = caches
                .entry(device_id)
                .or_insert_with(DeviceNonceCache::new);
            cache.prune_expired(cutoff);
            if cache.seen.contains(raw_nonce) {
                self.log(Some(device_id), action, false, "replay nonce rejected");
                return Err(LinkError::ReplayDetected(raw_nonce.to_string()));
            }
            let cap = if is_essential_release {
                MAX_TRACKED_NONCES_PER_DEVICE + ESSENTIAL_RELEASE_NONCE_RESERVE
            } else {
                MAX_TRACKED_NONCES_PER_DEVICE
            };
            if cache.order.len() >= cap {
                if is_essential_release {
                    // Never 429 an essential release: recycle oldest nonce slot within hard reserve.
                    if let Some((_, oldest)) = cache.order.pop_front() {
                        cache.seen.remove(&oldest);
                    }
                } else {
                    self.log(
                        Some(device_id),
                        action,
                        false,
                        "per-device replay nonce cache saturated",
                    );
                    return Err(LinkError::RateLimited);
                }
            }
            let owned = raw_nonce.to_string();
            cache.seen.insert(owned.clone());
            cache.order.push_back((now, owned));
        }
        Ok(())
    }

    /// Authenticate a remote request with post-auth replay protection, expiry check, and RBAC.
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

        // Authenticate token FIRST before mutating nonce/rate-limit state (prevents pre-auth memory DoS, DEF-SEC-003).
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

        self.check_http_rate_and_nonce(dev.device_id, Some(nonce), action)?;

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
            // Empty `allowed_instances` grants unscoped access ONLY to Admin — non-Admin MUST be explicitly scoped (DEF-SEC-003)!
            let unscoped_admin = dev.role == LinkRole::Admin && dev.allowed_instances.is_empty();
            if !unscoped_admin && !dev.allowed_instances.contains(&inst_id) {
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
    fn single_wrong_pairing_guess_does_not_dos_legit_code_and_non_admin_requires_scope() {
        let svc = AetherLinkService::new(LinkConfig::default());
        svc.set_enabled(true, false);
        let inst_id = Uuid::new_v4();
        let p = svc
            .start_pairing(LinkRole::Controller, vec![inst_id], false)
            .unwrap();
        // 1 wrong guess -> rejected, but pending code survives (DEF-SEC-003)
        assert!(matches!(
            svc.complete_pairing("000000", "Attacker", "android"),
            Err(LinkError::InvalidPairingCode)
        ));
        let (_dev, tok) = svc
            .complete_pairing(&p.code, "LegitPhone", "android")
            .expect("legit code must still work after single wrong guess");

        // Unauthenticated request with a nonce MUST NOT poison that nonce for the real token
        assert!(matches!(
            svc.authorize(
                "wrong-token",
                "nonce-preauth",
                "touch",
                LinkRole::Controller,
                Some(inst_id),
                AccessMode::EmulatorMode
            ),
            Err(LinkError::Unauthorized)
        ));
        assert!(svc
            .authorize(
                &tok,
                "nonce-preauth",
                "touch",
                LinkRole::Controller,
                Some(inst_id),
                AccessMode::EmulatorMode
            )
            .is_ok());

        // Non-admin with empty allowed_instances cannot access arbitrary instances
        let p_empty = svc
            .start_pairing(LinkRole::Controller, vec![], false)
            .unwrap();
        let (_dev2, tok2) = svc
            .complete_pairing(&p_empty.code, "UnscopedCtrl", "android")
            .unwrap();
        assert!(matches!(
            svc.authorize(
                &tok2,
                "empty-scope-1",
                "touch",
                LinkRole::Controller,
                Some(inst_id),
                AccessMode::EmulatorMode
            ),
            Err(LinkError::PermissionDenied { .. })
        ));
    }

    #[test]
    fn interactive_rate_bucket_is_isolated_from_standard_bucket() {
        let cfg = LinkConfig {
            enabled: true,
            max_requests_per_min: 10,
            ..Default::default()
        };
        let svc = AetherLinkService::new(cfg);
        let p = svc
            .start_pairing(LinkRole::Controller, vec![], false)
            .unwrap();
        let (dev, _tok) = svc.complete_pairing(&p.code, "Phone", "android").unwrap();

        // Send 25 interactive touch inputs (> standard 10-rpm limit)
        for _ in 0..25 {
            svc.check_http_rate_and_nonce(dev.device_id, None, "/api/v1/instances/x/touch")
                .expect("interactive bucket should have 6000 rpm ceiling");
        }
        // Standard API requests MUST still have their full 10-rpm budget untouched (P2-01)
        for _ in 0..10 {
            svc.check_http_rate_and_nonce(dev.device_id, None, "/api/v1/instances")
                .expect("standard bucket must be isolated from interactive traffic");
        }
        assert!(matches!(
            svc.check_http_rate_and_nonce(dev.device_id, None, "/api/v1/instances"),
            Err(LinkError::RateLimited)
        ));
        // Essential release remains exempt even after standard bucket is exhausted
        svc.check_http_rate_and_nonce(dev.device_id, None, "/api/v1/instances/x/release-inputs")
            .expect("release-inputs must remain exempt from rate limits");
    }

    #[test]
    fn replay_cache_retains_unexpired_nonces_under_sustained_input_and_isolates_devices() {
        let svc = AetherLinkService::new(LinkConfig::default());
        svc.set_enabled(true, false);
        let inst_id = Uuid::new_v4();

        let p1 = svc
            .start_pairing(LinkRole::Controller, vec![inst_id], false)
            .unwrap();
        let (dev_a, _) = svc.complete_pairing(&p1.code, "PhoneA", "android").unwrap();

        let p2 = svc
            .start_pairing(LinkRole::Controller, vec![inst_id], false)
            .unwrap();
        let (dev_b, _) = svc.complete_pairing(&p2.code, "PhoneB", "android").unwrap();

        assert!(svc
            .check_http_rate_and_nonce(
                dev_b.device_id,
                Some("dev-b-initial-nonce"),
                "/api/v1/instances/x/touch"
            )
            .is_ok());
        assert!(svc
            .check_http_rate_and_nonce(
                dev_a.device_id,
                Some("dev-a-first-nonce"),
                "/api/v1/instances/x/touch"
            )
            .is_ok());
        for i in 0..5_000usize {
            let n = format!("dev-a-burst-{i}");
            assert!(svc
                .check_http_rate_and_nonce(dev_a.device_id, Some(&n), "/api/v1/instances/x/touch")
                .is_ok());
        }
        assert!(matches!(
            svc.check_http_rate_and_nonce(
                dev_a.device_id,
                Some("dev-a-first-nonce"),
                "/api/v1/instances/x/touch"
            ),
            Err(LinkError::ReplayDetected(_))
        ));
        assert!(matches!(
            svc.check_http_rate_and_nonce(
                dev_b.device_id,
                Some("dev-b-initial-nonce"),
                "/api/v1/instances/x/touch"
            ),
            Err(LinkError::ReplayDetected(_))
        ));
    }
}
