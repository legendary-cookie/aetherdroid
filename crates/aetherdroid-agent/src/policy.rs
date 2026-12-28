//! Explicit permission scopes, REPlayer-inspired argv-only command policy, secret redaction,
//! rate limits, append-only JSONL audit logging, and atomic Emergency Stop.

use chrono::{DateTime, Duration, Utc};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use thiserror::Error;
use tokio::sync::watch;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum AgentError {
    #[error("Aether Agent subsystem is disabled by default; enable explicitly in config")]
    Disabled,
    #[error("emergency stop is active; owner reset required before executing further actions")]
    EmergencyStopped,
    #[error("unauthorized agent credentials")]
    Unauthorized,
    #[error("permission denied: scope `{0:?}` is not granted")]
    PermissionDenied(AgentScope),
    #[error("command policy rejected arguments: {0}")]
    PolicyRejected(String),
    #[error("credential exfiltration blocked: argument contained protected secret")]
    SecretBlocked,
    #[error("rate limit exceeded ({0} actions/min)")]
    RateLimited(u32),
    #[error("execution step budget exceeded ({0} steps)")]
    StepBudgetExceeded(usize),
    #[error("invalid workflow or argument: {0}")]
    InvalidInput(String),
    #[error("provider error: {0}")]
    Provider(#[from] aetherdroid_contracts::ContractError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type AgentResult<T> = std::result::Result<T, AgentError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentScope {
    Observe,
    Input,
    AppManage,
    AutomationRun,
    Admin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentAccessClass {
    /// Concurrent per instance.
    Observe,
    /// Strictly serialized per instance (parallel across distinct instances).
    DeviceControl,
}

/// Top-level agent configuration — strictly disabled by default for zero overhead.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentConfig {
    pub enabled: bool,
    pub max_concurrent_ops: usize,
    pub max_actions_per_minute: u32,
    pub default_max_steps_per_workflow: usize,
    pub hard_max_steps_per_workflow: usize,
    pub audit_log_path: Option<PathBuf>,
    /// Explicitly approved host directory for `install_apk`. Defaults to `None` (fail-closed).
    pub approved_apk_root: Option<PathBuf>,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            enabled: false, // Zero overhead unless explicitly opted in
            max_concurrent_ops: 8,
            max_actions_per_minute: 120,
            default_max_steps_per_workflow: 100,
            hard_max_steps_per_workflow: 1000,
            audit_log_path: None,
            approved_apk_root: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentTokenGrant {
    pub agent_id: String,
    #[serde(skip_serializing)]
    pub token_sha256: String,
    pub scopes: BTreeSet<AgentScope>,
    pub allowed_instances: Vec<Uuid>, // empty = all instances
    pub revoked: bool,
}

impl AgentTokenGrant {
    pub fn from_raw_token(
        agent_id: impl Into<String>,
        raw_token: &str,
        scopes: impl IntoIterator<Item = AgentScope>,
        allowed_instances: Vec<Uuid>,
    ) -> Self {
        Self {
            agent_id: agent_id.into(),
            token_sha256: sha256_hex(raw_token.as_bytes()),
            scopes: scopes.into_iter().collect(),
            allowed_instances,
            revoked: false,
        }
    }

    pub fn has_scope(&self, required: AgentScope) -> bool {
        self.scopes.contains(&AgentScope::Admin) || self.scopes.contains(&required)
    }

    pub fn allows_instance(&self, instance_id: Uuid) -> bool {
        self.allowed_instances.is_empty() || self.allowed_instances.contains(&instance_id)
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex::encode(h.finalize())
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

// ============================================================================
// Server-Side ADB Argument Policy (Adopted from MIT REPlayer)
// ============================================================================

const SHELL_METACHARS: &[char] = &[';', '|', '&', '>', '<', '`', '$', '\r', '\n'];
const READ_ONLY_TOP_LEVEL: &[&str] = &[
    "devices",
    "features",
    "get-serialno",
    "get-state",
    "host-features",
    "version",
];
const READ_ONLY_SHELL: &[&str] = &[
    "cat",
    "df",
    "getprop",
    "id",
    "ls",
    "md5sum",
    "pidof",
    "printenv",
    "ps",
    "readlink",
    "sha1sum",
    "sha256sum",
    "stat",
    "top",
    "uname",
    "uptime",
    "wc",
    "whoami",
];
const MUTATING_DUMPSYS: &[&str] = &[
    "clear",
    "delete",
    "disable",
    "enable",
    "force-idle",
    "reset",
    "set",
    "start",
    "step",
    "stop",
    "unforce",
    "write",
];

const ALLOWED_CONTROL_SHELL: &[&str] = &["am", "ime", "input", "monkey", "uiautomator", "wm"];
const ALLOWED_CONTROL_TOP_LEVEL: &[&str] = &["install", "uninstall"];

/// Defense-in-depth secondary validator for structured ADB argv invocations.
/// Must ALWAYS be layered behind `AgentTokenGrant` scopes and per-instance authorization.
pub struct CommandPolicy;

impl CommandPolicy {
    /// Classify an `argv` ADB command server-side. Caller cannot downgrade a mutating command
    /// into `Observe`, shell metacharacters or global `-` overrides are rejected, and unknown
    /// shell binaries fail closed (`PolicyRejected`).
    pub fn classify_adb_args(args: &[String]) -> AgentResult<AgentAccessClass> {
        if args.is_empty() {
            return Err(AgentError::PolicyRejected("empty ADB argument list".into()));
        }
        if args.len() > 64 {
            return Err(AgentError::PolicyRejected(
                "argument count exceeds limit (64)".into(),
            ));
        }
        for a in args {
            if a.is_empty() || a.len() > 4096 || a.chars().any(|c| c == '\0') {
                return Err(AgentError::PolicyRejected(
                    "invalid or null-containing argument".into(),
                ));
            }
        }
        let cmd = args[0].trim();
        if cmd.starts_with('-') {
            return Err(AgentError::PolicyRejected(
                "global ADB flags and device selectors are managed by AetherDroid".into(),
            ));
        }

        if READ_ONLY_TOP_LEVEL
            .iter()
            .any(|v| v.eq_ignore_ascii_case(cmd))
        {
            return Ok(AgentAccessClass::Observe);
        }

        if ALLOWED_CONTROL_TOP_LEVEL
            .iter()
            .any(|v| v.eq_ignore_ascii_case(cmd))
        {
            return Ok(AgentAccessClass::DeviceControl);
        }

        if cmd.eq_ignore_ascii_case("logcat") {
            let mutates = args[1..].iter().any(|a| {
                matches!(
                    a.to_ascii_lowercase().as_str(),
                    "-c" | "--clear" | "-f" | "-g" | "-n" | "-r"
                )
            });
            return Ok(if mutates {
                AgentAccessClass::DeviceControl
            } else {
                AgentAccessClass::Observe
            });
        }

        if cmd.eq_ignore_ascii_case("shell") || cmd.eq_ignore_ascii_case("exec-out") {
            let remote = &args[1..];
            if remote.is_empty() {
                return Err(AgentError::PolicyRejected(
                    "interactive shells are disallowed".into(),
                ));
            }
            if remote.iter().any(|a| a.contains(SHELL_METACHARS)) {
                return Err(AgentError::PolicyRejected(
                    "shell metacharacters and command chaining are disallowed".into(),
                ));
            }
            let verb = remote[0].rsplit('/').next().unwrap_or(&remote[0]);
            let tail = &remote[1..];
            if READ_ONLY_SHELL.iter().any(|v| v.eq_ignore_ascii_case(verb)) {
                return Ok(AgentAccessClass::Observe);
            }
            if verb.eq_ignore_ascii_case("screencap") {
                if tail.iter().all(|a| a.eq_ignore_ascii_case("-p")) {
                    return Ok(AgentAccessClass::Observe);
                }
                return Ok(AgentAccessClass::DeviceControl);
            }
            if verb.eq_ignore_ascii_case("dumpsys") {
                let mutates = tail
                    .iter()
                    .any(|t| MUTATING_DUMPSYS.iter().any(|m| m.eq_ignore_ascii_case(t)));
                return Ok(if mutates {
                    AgentAccessClass::DeviceControl
                } else {
                    AgentAccessClass::Observe
                });
            }
            if verb.eq_ignore_ascii_case("pm") {
                let ro = tail.first().is_some_and(|s| {
                    matches!(s.to_ascii_lowercase().as_str(), "dump" | "list" | "path")
                });
                return Ok(if ro {
                    AgentAccessClass::Observe
                } else {
                    AgentAccessClass::DeviceControl
                });
            }
            if verb.eq_ignore_ascii_case("settings") {
                let ro = tail
                    .first()
                    .is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "get" | "list"));
                return Ok(if ro {
                    AgentAccessClass::Observe
                } else {
                    AgentAccessClass::DeviceControl
                });
            }
            if ALLOWED_CONTROL_SHELL
                .iter()
                .any(|v| v.eq_ignore_ascii_case(verb))
            {
                return Ok(AgentAccessClass::DeviceControl);
            }
            return Err(AgentError::PolicyRejected(format!(
                "shell command `{verb}` is not in the explicit Aether Agent allowlist"
            )));
        }

        Err(AgentError::PolicyRejected(format!(
            "top-level ADB command `{cmd}` is not in the explicit Aether Agent allowlist"
        )))
    }

    pub fn validate_package_name(pkg: &str) -> AgentResult<()> {
        let valid = !pkg.is_empty()
            && pkg.len() <= 160
            && pkg.contains('.')
            && pkg.split('.').all(|seg| {
                !seg.is_empty()
                    && seg.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                    && seg.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            });
        if valid {
            Ok(())
        } else {
            Err(AgentError::InvalidInput(format!(
                "invalid Android package name `{pkg}`"
            )))
        }
    }
}

// ============================================================================
// Secret Guard, Rate Limiter, Emergency Stop & JSONL Audit Ledger
// ============================================================================

#[derive(Default)]
pub struct SecretGuard {
    secrets: RwLock<Vec<String>>,
}

impl SecretGuard {
    pub fn register_secret(&self, secret: impl Into<String>) {
        let s = secret.into();
        if s.len() >= 8 {
            self.secrets.write().push(s);
        }
    }

    pub fn ensure_clean(&self, text: &str) -> AgentResult<()> {
        for s in self.secrets.read().iter() {
            if text.contains(s.as_str()) {
                return Err(AgentError::SecretBlocked);
            }
        }
        Ok(())
    }

    pub fn redact(&self, text: &str) -> String {
        let mut out = text.to_string();
        for s in self.secrets.read().iter() {
            if out.contains(s.as_str()) {
                out = out.replace(s.as_str(), "[REDACTED]");
            }
        }
        out
    }
}

pub struct EmergencyStop {
    triggered: AtomicBool,
    /// Monotonic global stop generation incremented ONLY on global stops.
    global_gen: AtomicU64,
    /// Per-instance stop generations incremented ONLY when that specific instance stops,
    /// ensuring stopping instance A never cancels instance B's workflow.
    instance_gens: RwLock<HashMap<Uuid, u64>>,
    stopped_instances: RwLock<HashMap<Uuid, u64>>,
    tx: watch::Sender<u64>,
    notify_seq: AtomicU64,
}

impl Default for EmergencyStop {
    fn default() -> Self {
        Self::new()
    }
}

impl EmergencyStop {
    pub fn new() -> Self {
        let (tx, _rx) = watch::channel(0u64);
        Self {
            triggered: AtomicBool::new(false),
            global_gen: AtomicU64::new(0),
            instance_gens: RwLock::new(HashMap::new()),
            stopped_instances: RwLock::new(HashMap::new()),
            tx,
            notify_seq: AtomicU64::new(0),
        }
    }

    pub fn trigger(&self) -> u64 {
        let gen = self.global_gen.fetch_add(1, Ordering::AcqRel) + 1;
        self.triggered.store(true, Ordering::Release);
        let seq = self.notify_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.tx.send(seq);
        gen
    }

    pub fn trigger_instance(&self, instance_id: Uuid) -> u64 {
        let mut gens = self.instance_gens.write();
        let next = gens.get(&instance_id).copied().unwrap_or(0) + 1;
        gens.insert(instance_id, next);
        drop(gens);
        self.stopped_instances.write().insert(instance_id, next);
        let seq = self.notify_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.tx.send(seq);
        next
    }

    pub fn reset(&self) {
        self.triggered.store(false, Ordering::Release);
        self.stopped_instances.write().clear();
    }

    pub fn reset_instance(&self, instance_id: Uuid) {
        self.stopped_instances.write().remove(&instance_id);
    }

    pub fn is_triggered(&self) -> bool {
        self.triggered.load(Ordering::Acquire)
    }

    pub fn is_stopped_for(&self, instance_id: Option<Uuid>) -> bool {
        if self.triggered.load(Ordering::Acquire) {
            return true;
        }
        if let Some(id) = instance_id {
            if self.stopped_instances.read().contains_key(&id) {
                return true;
            }
        }
        false
    }

    /// Snapshot `(global_gen, instance_gen)` for isolated stop+reset detection.
    pub fn snapshot(&self, instance_id: Option<Uuid>) -> (u64, u64) {
        let g = self.global_gen.load(Ordering::Acquire);
        let ig = instance_id
            .and_then(|id| self.instance_gens.read().get(&id).copied())
            .unwrap_or(0);
        (g, ig)
    }

    pub fn has_stopped_since(&self, snap: (u64, u64), instance_id: Option<Uuid>) -> bool {
        if self.is_stopped_for(instance_id) {
            return true;
        }
        let cur = self.snapshot(instance_id);
        cur.0 != snap.0 || cur.1 != snap.1
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.tx.subscribe()
    }
}

pub struct RateLimiter {
    windows: Mutex<HashMap<String, VecDeque<DateTime<Utc>>>>,
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self {
            windows: Mutex::new(HashMap::new()),
        }
    }
}

impl RateLimiter {
    pub fn check_and_record(&self, agent_id: &str, max_per_min: u32) -> AgentResult<()> {
        let now = Utc::now();
        let cutoff = now - Duration::seconds(60);
        let mut map = self.windows.lock();
        let q = map.entry(agent_id.to_string()).or_default();
        while q.front().is_some_and(|t| *t < cutoff) {
            q.pop_front();
        }
        if q.len() >= max_per_min as usize {
            return Err(AgentError::RateLimited(max_per_min));
        }
        q.push_back(now);
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionAuditEntry {
    pub timestamp: DateTime<Utc>,
    pub agent_id: String,
    pub instance_id: Option<Uuid>,
    pub scope: AgentScope,
    pub action: String,
    pub allowed: bool,
    pub duration_ms: u64,
    pub detail: String,
}

pub struct ActionAuditLedger {
    entries: Mutex<VecDeque<ActionAuditEntry>>,
    jsonl_path: Option<PathBuf>,
    guard: Arc<SecretGuard>,
}

impl ActionAuditLedger {
    pub fn new(jsonl_path: Option<PathBuf>, guard: Arc<SecretGuard>) -> Self {
        if let Some(ref p) = jsonl_path {
            if let Some(parent) = p.parent() {
                let _ = fs::create_dir_all(parent);
            }
        }
        Self {
            entries: Mutex::new(VecDeque::with_capacity(512)),
            jsonl_path,
            guard,
        }
    }

    pub fn record(&self, mut entry: ActionAuditEntry) {
        entry.detail = self.guard.redact(&entry.detail);
        entry.action = self.guard.redact(&entry.action);
        if let Some(ref path) = self.jsonl_path {
            if let Ok(line) = serde_json::to_string(&entry) {
                if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
                    let _ = writeln!(f, "{line}");
                }
            }
        }
        let mut ring = self.entries.lock();
        if ring.len() >= 1000 {
            ring.pop_front();
        }
        ring.push_back(entry);
    }

    pub fn recent(&self, limit: usize) -> Vec<ActionAuditEntry> {
        let ring = self.entries.lock();
        ring.iter().rev().take(limit).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_policy_classifies_observe_vs_control_and_blocks_shell_injection() {
        let ro = vec![
            "shell".into(),
            "dumpsys".into(),
            "activity".into(),
            "activities".into(),
        ];
        assert_eq!(
            CommandPolicy::classify_adb_args(&ro).unwrap(),
            AgentAccessClass::Observe
        );

        let mutating = vec![
            "shell".into(),
            "dumpsys".into(),
            "battery".into(),
            "set".into(),
            "level".into(),
            "5".into(),
        ];
        assert_eq!(
            CommandPolicy::classify_adb_args(&mutating).unwrap(),
            AgentAccessClass::DeviceControl
        );

        let injected = vec!["shell".into(), "getprop; rm -rf /sdcard".into()];
        assert!(CommandPolicy::classify_adb_args(&injected).is_err());

        let selector = vec!["-s".into(), "other".into(), "devices".into()];
        assert!(CommandPolicy::classify_adb_args(&selector).is_err());

        // Unknown arbitrary binaries must fail closed (PolicyRejected), not default to DeviceControl
        let arbitrary = vec!["shell".into(), "rm".into(), "-rf".into(), "/sdcard".into()];
        assert!(CommandPolicy::classify_adb_args(&arbitrary).is_err());
        let allowed_ctrl = vec![
            "shell".into(),
            "input".into(),
            "tap".into(),
            "10".into(),
            "20".into(),
        ];
        assert_eq!(
            CommandPolicy::classify_adb_args(&allowed_ctrl).unwrap(),
            AgentAccessClass::DeviceControl
        );
    }

    #[test]
    fn secret_guard_blocks_and_redacts_tokens() {
        let g = SecretGuard::default();
        g.register_secret("tok_super_secret_999");
        assert!(g.ensure_clean("tap 100 200").is_ok());
        assert!(matches!(
            g.ensure_clean("type tok_super_secret_999"),
            Err(AgentError::SecretBlocked)
        ));
        assert_eq!(g.redact("leak=tok_super_secret_999!"), "leak=[REDACTED]!");
    }
}
