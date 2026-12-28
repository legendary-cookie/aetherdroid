//! Agent concurrency coordinator (concurrent Observe + per-instance serialized DeviceControl),
//! structured visual automation workflows (conditions, loops, schedules, crash recovery),
//! and opt-in local OCR / VLM provider traits.

use crate::accessibility::{
    find_actionable_node_by_text, find_nodes_by_text, parse_uiautomator_xml,
};
use crate::policy::{
    constant_time_eq, sha256_hex, ActionAuditEntry, ActionAuditLedger, AgentAccessClass,
    AgentConfig, AgentError, AgentResult, AgentScope, AgentTokenGrant, CommandPolicy,
    EmergencyStop, RateLimiter, SecretGuard,
};
use aetherdroid_contracts::{
    AppHealthReport, AppHealthStatus, AutomationProvider, BackendHealth, BackendInstanceHandle,
    DisplayFrame, DisplayProvider, GuestIntegrationProvider, InputCommand, InputProvider,
    InstalledAppInfo, MouseButtonKind, MultiTouchPoint, RuntimeBackend, TouchPhase, UiNode,
};
use chrono::{DateTime, Utc};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tempfile::NamedTempFile;
use tokio::sync::{broadcast, Mutex as AsyncMutex, Semaphore};
use uuid::Uuid;

pub const MAX_APPROVED_APK_BYTES: u64 = 512 * 1024 * 1024; // 512 MiB

// ============================================================================
// Opt-in Local OCR & VLM Provider Traits (Zero Bundled Weights)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrDetection {
    pub text: String,
    pub confidence: f32,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

pub trait OcrProvider: Send + Sync {
    fn provider_name(&self) -> &'static str;
    fn recognize_text(&self, frame: &DisplayFrame) -> AgentResult<Vec<OcrDetection>>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VlmAnalysis {
    pub summary: String,
    pub suggested_action: Option<String>,
    pub model_name: String,
}

pub trait VlmProvider: Send + Sync {
    fn provider_name(&self) -> &'static str;
    fn analyze_screen(&self, frame: &DisplayFrame, prompt: &str) -> AgentResult<VlmAnalysis>;
}

// ============================================================================
// Structured Visual Workflow & Scheduler Types
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum WorkflowStep {
    Tap {
        x: i32,
        y: i32,
    },
    TapText {
        query: String,
    },
    MultiTouch {
        points: Vec<MultiTouchPoint>,
    },
    Swipe {
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        duration_ms: u32,
    },
    Key {
        keycode: u32,
    },
    TypeText {
        text: String,
    },
    MouseClick {
        x: i32,
        y: i32,
        button: MouseButtonKind,
    },
    WaitMs {
        ms: u64,
    },
    LaunchApp {
        package_name: String,
    },
    CheckHealthAndRecover {
        package_name: String,
        restart_if_crashed: bool,
    },
    IfTextPresent {
        query: String,
        then_steps: Vec<WorkflowStep>,
        else_steps: Vec<WorkflowStep>,
    },
    Loop {
        iterations: u32,
        body: Vec<WorkflowStep>,
    },
    CaptureScreen,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowDefinition {
    pub name: String,
    pub instance_id: Uuid,
    pub max_steps: Option<usize>,
    pub steps: Vec<WorkflowStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowRunReport {
    pub run_id: Uuid,
    pub workflow_name: String,
    pub instance_id: Uuid,
    pub steps_executed: usize,
    pub recoveries_triggered: u32,
    pub completed: bool,
    pub aborted_by_emergency_stop: bool,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduledWorkflow {
    pub id: Uuid,
    pub workflow: WorkflowDefinition,
    pub interval_secs: u64,
    pub enabled: bool,
    pub last_run_at: Option<DateTime<Utc>>,
}

impl ScheduledWorkflow {
    pub fn is_due(&self, now: DateTime<Utc>) -> bool {
        if !self.enabled || self.interval_secs == 0 {
            return false;
        }
        match self.last_run_at {
            None => true,
            Some(prev) => (now - prev).num_seconds() >= self.interval_secs as i64,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentEvent {
    pub timestamp: DateTime<Utc>,
    pub kind: String,
    pub instance_id: Option<Uuid>,
    pub agent_id: String,
    pub detail: String,
}

// ============================================================================
// Unified Agent Coordinator
// ============================================================================

/// Combined backend trait bound satisfied by `MockRuntimeHarness` and production daemon adapters.
pub trait AgentBackend:
    RuntimeBackend + InputProvider + DisplayProvider + AutomationProvider + GuestIntegrationProvider
{
}

impl<T> AgentBackend for T where
    T: RuntimeBackend
        + InputProvider
        + DisplayProvider
        + AutomationProvider
        + GuestIntegrationProvider
{
}

pub struct AgentCoordinator<B: AgentBackend> {
    config: Arc<RwLock<AgentConfig>>,
    backend: Arc<B>,
    tokens: Arc<RwLock<Vec<AgentTokenGrant>>>,
    global_slots: Arc<Semaphore>,
    device_locks: RwLock<HashMap<Uuid, Arc<AsyncMutex<()>>>>,
    rate_limiter: RateLimiter,
    secret_guard: Arc<SecretGuard>,
    audit: ActionAuditLedger,
    emergency_stop: Arc<EmergencyStop>,
    events_tx: broadcast::Sender<AgentEvent>,
}

impl<B: AgentBackend + 'static> AgentCoordinator<B> {
    pub fn new(config: AgentConfig, backend: Arc<B>) -> Self {
        let secret_guard = Arc::new(SecretGuard::default());
        let audit = ActionAuditLedger::new(config.audit_log_path.clone(), secret_guard.clone());
        let max_conc = config.max_concurrent_ops.clamp(1, 32);
        let (events_tx, _) = broadcast::channel(256);
        Self {
            config: Arc::new(RwLock::new(config)),
            backend,
            tokens: Arc::new(RwLock::new(Vec::new())),
            global_slots: Arc::new(Semaphore::new(max_conc)),
            device_locks: RwLock::new(HashMap::new()),
            rate_limiter: RateLimiter::default(),
            secret_guard,
            audit,
            emergency_stop: Arc::new(EmergencyStop::new()),
            events_tx,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.config.read().enabled
    }

    /// Enable or disable the agent subsystem. Disabling immediately revokes all active grants
    /// and notifies WebSocket listeners so existing sessions terminate cleanly (P1-01/P1-02).
    pub fn set_enabled(&self, enabled: bool) {
        self.config.write().enabled = enabled;
        if !enabled {
            self.revoke_all_tokens();
            self.emit_event("agent.disabled", None, "host-admin", "agent disabled");
        }
    }

    pub fn revoke_all_tokens(&self) {
        self.tokens.write().clear();
    }

    pub fn register_token(&self, raw_token: &str, grant: AgentTokenGrant) {
        self.secret_guard.register_secret(raw_token);
        self.tokens.write().push(grant);
    }

    /// Replace all existing grants with a single freshly rotated token (prevents credential accumulation)
    /// and wake idle WebSocket subscribers so revoked sessions terminate immediately (P1-02).
    pub fn replace_token(&self, raw_token: &str, grant: AgentTokenGrant) {
        self.secret_guard.register_secret(raw_token);
        {
            let mut guard = self.tokens.write();
            guard.clear();
            guard.push(grant);
        }
        self.emit_event(
            "agent.token_rotated",
            None,
            "host-admin",
            "agent token rotated",
        );
    }

    pub fn is_token_active(&self, token_sha256: &str) -> bool {
        if !self.is_enabled() {
            return false;
        }
        self.tokens.read().iter().any(|g| {
            !g.revoked && constant_time_eq(g.token_sha256.as_bytes(), token_sha256.as_bytes())
        })
    }

    pub fn authenticate(&self, raw_token: &str) -> AgentResult<AgentTokenGrant> {
        if !self.is_enabled() {
            return Err(AgentError::Disabled);
        }
        let hash = sha256_hex(raw_token.as_bytes());
        self.tokens
            .read()
            .iter()
            .find(|g| !g.revoked && constant_time_eq(g.token_sha256.as_bytes(), hash.as_bytes()))
            .cloned()
            .ok_or(AgentError::Unauthorized)
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<AgentEvent> {
        self.events_tx.subscribe()
    }

    pub fn grant_can_view_event(grant: &AgentTokenGrant, evt: &AgentEvent) -> bool {
        if !grant.has_scope(AgentScope::Observe) {
            return false;
        }
        match evt.instance_id {
            Some(id) => grant.allows_instance(id),
            None => grant.has_scope(AgentScope::Admin) && grant.allowed_instances.is_empty(),
        }
    }

    /// Return recent audit entries filtered strictly by the caller's `Observe` scope and instance grants.
    pub fn recent_audit_for_grant(
        &self,
        grant: &AgentTokenGrant,
        limit: usize,
    ) -> AgentResult<Vec<ActionAuditEntry>> {
        if !grant.has_scope(AgentScope::Observe) {
            return Err(AgentError::PermissionDenied(AgentScope::Observe));
        }
        let is_global_admin =
            grant.has_scope(AgentScope::Admin) && grant.allowed_instances.is_empty();
        let all = self.audit.recent(limit.saturating_mul(4).max(100));
        let filtered = all
            .into_iter()
            .filter(|e| match e.instance_id {
                Some(id) => grant.allows_instance(id),
                None => is_global_admin,
            })
            .take(limit)
            .collect();
        Ok(filtered)
    }

    pub fn recent_audit(&self, limit: usize) -> Vec<ActionAuditEntry> {
        self.audit.recent(limit)
    }

    pub fn emergency_stop_active(&self) -> bool {
        self.emergency_stop.is_triggered()
    }

    /// Trigger global (`instance_id = None`, requires global `Admin`) or instance-scoped
    /// (`instance_id = Some(id)`, requires `Input`/`AppManage`/`AutomationRun`/`Admin` on that instance)
    /// Emergency Stop, acquiring per-instance device locks before calling `release_all` so no
    /// in-flight control call can land after release.
    pub async fn trigger_emergency_stop(
        &self,
        grant: &AgentTokenGrant,
        instance_id: Option<Uuid>,
    ) -> AgentResult<()> {
        let recorded_scope = match instance_id {
            None => {
                if !(grant.has_scope(AgentScope::Admin) && grant.allowed_instances.is_empty()) {
                    return Err(AgentError::PermissionDenied(AgentScope::Admin));
                }
                AgentScope::Admin
            }
            Some(id) => {
                if !grant.allows_instance(id) {
                    return Err(AgentError::PermissionDenied(AgentScope::Input));
                }
                if grant.has_scope(AgentScope::Admin) {
                    AgentScope::Admin
                } else if grant.has_scope(AgentScope::Input) {
                    AgentScope::Input
                } else if grant.has_scope(AgentScope::AutomationRun) {
                    AgentScope::AutomationRun
                } else if grant.has_scope(AgentScope::AppManage) {
                    AgentScope::AppManage
                } else {
                    return Err(AgentError::PermissionDenied(AgentScope::Input));
                }
            }
        };

        let targets: Vec<Uuid> = match instance_id {
            None => {
                self.emergency_stop.trigger();
                let backend = self.backend.clone();
                tokio::task::spawn_blocking(move || backend.list_running())
                    .await
                    .map_err(|e| {
                        AgentError::InvalidInput(format!(
                            "emergency stop failed to enumerate running instances: {e}"
                        ))
                    })?
                    .into_iter()
                    .map(|h| h.instance_id)
                    .collect()
            }
            Some(id) => {
                self.emergency_stop.trigger_instance(id);
                vec![id]
            }
        };

        // Acquire each target's per-instance device lock and move the guard into the blocking
        // worker so any in-flight DeviceControl finishes before release_all runs, and report
        // any release failure honestly rather than claiming unverified success.
        let mut failures: Vec<String> = Vec::new();
        for tid in targets {
            let dev_guard = self.device_mutex(tid).lock_owned().await;
            let backend = self.backend.clone();
            let res = tokio::task::spawn_blocking(move || {
                let _hold_guard = dev_guard;
                backend.release_all(tid)
            })
            .await;
            match res {
                Ok(Ok(())) => {}
                Ok(Err(e)) => failures.push(format!("{tid}: {e}")),
                Err(e) => failures.push(format!("{tid}: worker join failed: {e}")),
            }
        }

        let all_released = failures.is_empty();
        let detail = if all_released {
            match instance_id {
                None => "global kill switch triggered; all workflows halted and inputs released"
                    .to_string(),
                Some(_) => {
                    "instance-scoped emergency stop triggered; active inputs released".to_string()
                }
            }
        } else {
            format!(
                "emergency stop latched, but input release failed on: {}",
                failures.join("; ")
            )
        };
        self.emit_event(
            "emergency_stop.triggered",
            instance_id,
            &grant.agent_id,
            &detail,
        );
        self.audit.record(ActionAuditEntry {
            timestamp: Utc::now(),
            agent_id: grant.agent_id.clone(),
            instance_id,
            scope: recorded_scope,
            action: "emergency_stop".into(),
            allowed: all_released,
            duration_ms: 0,
            detail: detail.clone(),
        });
        if !all_released {
            return Err(AgentError::InvalidInput(detail));
        }
        Ok(())
    }

    pub fn reset_emergency_stop(&self, grant: &AgentTokenGrant) -> AgentResult<()> {
        if !(grant.has_scope(AgentScope::Admin) && grant.allowed_instances.is_empty()) {
            return Err(AgentError::PermissionDenied(AgentScope::Admin));
        }
        self.emergency_stop.reset();
        self.emit_event(
            "emergency_stop.reset",
            None,
            &grant.agent_id,
            "Owner reset emergency stop",
        );
        Ok(())
    }

    fn device_mutex(&self, instance_id: Uuid) -> Arc<AsyncMutex<()>> {
        if let Some(m) = self.device_locks.read().get(&instance_id) {
            return m.clone();
        }
        let mut map = self.device_locks.write();
        map.entry(instance_id)
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    fn check_gate(
        &self,
        grant: &AgentTokenGrant,
        required_scope: AgentScope,
        instance_id: Option<Uuid>,
        sensitive_payload: Option<&str>,
    ) -> AgentResult<()> {
        if !self.is_enabled() {
            return Err(AgentError::Disabled);
        }
        if !self.is_token_active(&grant.token_sha256) {
            return Err(AgentError::Unauthorized);
        }
        if self.emergency_stop.is_stopped_for(instance_id) {
            return Err(AgentError::EmergencyStopped);
        }
        if !grant.has_scope(required_scope) {
            self.audit.record(ActionAuditEntry {
                timestamp: Utc::now(),
                agent_id: grant.agent_id.clone(),
                instance_id,
                scope: required_scope,
                action: "scope_check".into(),
                allowed: false,
                duration_ms: 0,
                detail: format!("missing scope {required_scope:?}"),
            });
            return Err(AgentError::PermissionDenied(required_scope));
        }
        if let Some(id) = instance_id {
            if !grant.allows_instance(id) {
                return Err(AgentError::PermissionDenied(required_scope));
            }
        }
        if let Some(payload) = sensitive_payload {
            self.secret_guard.ensure_clean(payload)?;
        }
        let max_rpm = self.config.read().max_actions_per_minute;
        self.rate_limiter
            .check_and_record(&grant.agent_id, max_rpm)?;
        Ok(())
    }

    fn emit_event(&self, kind: &str, instance_id: Option<Uuid>, agent_id: &str, detail: &str) {
        let _ = self.events_tx.send(AgentEvent {
            timestamp: Utc::now(),
            kind: kind.to_string(),
            instance_id,
            agent_id: agent_id.to_string(),
            detail: self.secret_guard.redact(detail),
        });
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_guarded<T, F>(
        &self,
        grant: &AgentTokenGrant,
        scope: AgentScope,
        access: AgentAccessClass,
        instance_id: Option<Uuid>,
        action_name: &str,
        payload_check: Option<&str>,
        f: F,
    ) -> AgentResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&B) -> AgentResult<T> + Send + 'static,
    {
        self.check_gate(grant, scope, instance_id, payload_check)?;
        let start_snap = self.emergency_stop.snapshot(instance_id);
        let t0 = Instant::now();
        // Acquire per-instance device lock FIRST so queued work on one slow instance never
        // starves global concurrency slots for unrelated instances.
        let dev_guard = if access == AgentAccessClass::DeviceControl {
            if let Some(id) = instance_id {
                Some(self.device_mutex(id).lock_owned().await)
            } else {
                None
            }
        } else {
            None
        };
        let global_permit = self
            .global_slots
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| AgentError::InvalidInput("coordinator shutting down".into()))?;

        // Re-check enabled state, active token grant, AND stop/reset transitions after waiting on locks/permits (P1-02).
        if !self.is_enabled() {
            return Err(AgentError::Disabled);
        }
        if !self.is_token_active(&grant.token_sha256) {
            return Err(AgentError::Unauthorized);
        }
        if self
            .emergency_stop
            .has_stopped_since(start_snap, instance_id)
        {
            return Err(AgentError::EmergencyStopped);
        }

        // Move owned device lock + global permit INTO the blocking worker so cancellation of the
        // awaiting future NEVER releases device serialization while the backend call is still running,
        // and re-verify enabled state, active token grant, and emergency-stop inside the worker
        // immediately before invoking the backend (closes spawn_blocking scheduling race, P1-02).
        let backend = self.backend.clone();
        let cfg_arc = self.config.clone();
        let tokens_arc = self.tokens.clone();
        let stop_arc = self.emergency_stop.clone();
        let grant_sha = grant.token_sha256.clone();
        let res = tokio::task::spawn_blocking(move || {
            let _hold_dev = dev_guard;
            let _hold_global = global_permit;
            if !cfg_arc.read().enabled {
                return Err(AgentError::Disabled);
            }
            let token_ok = tokens_arc.read().iter().any(|g| {
                !g.revoked && constant_time_eq(g.token_sha256.as_bytes(), grant_sha.as_bytes())
            });
            if !token_ok {
                return Err(AgentError::Unauthorized);
            }
            if stop_arc.has_stopped_since(start_snap, instance_id) {
                return Err(AgentError::EmergencyStopped);
            }
            f(&backend)
        })
        .await
        .map_err(|e| AgentError::InvalidInput(format!("backend worker task failed: {e}")))?;
        let dur = t0.elapsed().as_millis() as u64;
        self.audit.record(ActionAuditEntry {
            timestamp: Utc::now(),
            agent_id: grant.agent_id.clone(),
            instance_id,
            scope,
            action: action_name.to_string(),
            allowed: res.is_ok(),
            duration_ms: dur,
            detail: match &res {
                Ok(_) => "ok".into(),
                Err(e) => e.to_string(),
            },
        });
        if res.is_ok() {
            self.emit_event("action.executed", instance_id, &grant.agent_id, action_name);
        }
        res
    }

    // ---- Core Public Operations ----

    pub async fn list_instances(
        &self,
        grant: &AgentTokenGrant,
    ) -> AgentResult<Vec<BackendInstanceHandle>> {
        let grant_clone = grant.clone();
        self.run_guarded(
            grant,
            AgentScope::Observe,
            AgentAccessClass::Observe,
            None,
            "list_instances",
            None,
            move |b| {
                Ok(b.list_running()
                    .into_iter()
                    .filter(|h| grant_clone.allows_instance(h.instance_id))
                    .collect())
            },
        )
        .await
    }

    pub async fn list_apps(
        &self,
        grant: &AgentTokenGrant,
        instance_id: Uuid,
    ) -> AgentResult<Vec<InstalledAppInfo>> {
        self.run_guarded(
            grant,
            AgentScope::Observe,
            AgentAccessClass::Observe,
            Some(instance_id),
            "list_apps",
            None,
            move |b| Ok(b.list_apps(instance_id)?),
        )
        .await
    }

    pub async fn install_apk(
        &self,
        grant: &AgentTokenGrant,
        instance_id: Uuid,
        apk_path: &Path,
    ) -> AgentResult<String> {
        // Authorize FIRST via run_guarded (so unauthorized callers cannot probe host paths),
        // then validate canonical root containment and stream an immutable private staged copy
        // from a single opened file handle to eliminate path-swap TOCTOU races before `adb install`.
        let approved_root = self.config.read().approved_apk_root.clone();
        let req_path = apk_path.to_path_buf();
        let p_str = req_path.to_string_lossy().to_string();
        self.run_guarded(
            grant,
            AgentScope::AppManage,
            AgentAccessClass::DeviceControl,
            Some(instance_id),
            "install_apk",
            Some(&p_str),
            move |b| {
                let staged = stage_approved_apk_immutable(approved_root.as_deref(), &req_path)?;
                let res = b.install_apk(instance_id, staged.path())?;
                drop(staged);
                Ok(res)
            },
        )
        .await
    }

    pub async fn launch_app(
        &self,
        grant: &AgentTokenGrant,
        instance_id: Uuid,
        package_name: &str,
    ) -> AgentResult<()> {
        CommandPolicy::validate_package_name(package_name)?;
        let pkg = package_name.to_string();
        self.run_guarded(
            grant,
            AgentScope::AppManage,
            AgentAccessClass::DeviceControl,
            Some(instance_id),
            "launch_app",
            Some(package_name),
            move |b| Ok(b.launch_app(instance_id, &pkg)?),
        )
        .await
    }

    pub async fn stop_app(
        &self,
        grant: &AgentTokenGrant,
        instance_id: Uuid,
        package_name: &str,
    ) -> AgentResult<()> {
        CommandPolicy::validate_package_name(package_name)?;
        let pkg = package_name.to_string();
        self.run_guarded(
            grant,
            AgentScope::AppManage,
            AgentAccessClass::DeviceControl,
            Some(instance_id),
            "stop_app",
            Some(package_name),
            move |b| Ok(b.stop_app(instance_id, &pkg)?),
        )
        .await
    }

    pub async fn capture_screen(
        &self,
        grant: &AgentTokenGrant,
        instance_id: Uuid,
    ) -> AgentResult<DisplayFrame> {
        self.run_guarded(
            grant,
            AgentScope::Observe,
            AgentAccessClass::Observe,
            Some(instance_id),
            "capture_screen",
            None,
            move |b| Ok(b.capture_frame(instance_id)?),
        )
        .await
    }

    pub async fn read_accessibility_tree(
        &self,
        grant: &AgentTokenGrant,
        instance_id: Uuid,
    ) -> AgentResult<Vec<UiNode>> {
        let xml = self
            .run_guarded(
                grant,
                AgentScope::Observe,
                AgentAccessClass::Observe,
                Some(instance_id),
                "read_accessibility_tree",
                None,
                move |b| Ok(b.dump_accessibility_xml(instance_id)?),
            )
            .await?;
        Ok(parse_uiautomator_xml(&xml))
    }

    pub async fn send_input(
        &self,
        grant: &AgentTokenGrant,
        instance_id: Uuid,
        cmd: InputCommand,
    ) -> AgentResult<()> {
        let check_text = match &cmd {
            InputCommand::TypeText { text } => Some(text.clone()),
            _ => None,
        };
        self.run_guarded(
            grant,
            AgentScope::Input,
            AgentAccessClass::DeviceControl,
            Some(instance_id),
            "send_input",
            check_text.as_deref(),
            move |b| Ok(b.send_input(instance_id, cmd)?),
        )
        .await
    }

    /// Execute an atomic sequence of inputs (e.g. Key Down+Up, Mouse Down+Up) under ONE permit,
    /// ONE rate-limit token, and ONE per-instance device lock, calling `release_all` on any error.
    pub async fn send_input_sequence_atomic(
        &self,
        grant: &AgentTokenGrant,
        instance_id: Uuid,
        action_name: &str,
        cmds: Vec<InputCommand>,
    ) -> AgentResult<()> {
        for cmd in &cmds {
            if let InputCommand::TypeText { text } = cmd {
                self.secret_guard.ensure_clean(text)?;
            }
        }
        self.run_guarded(
            grant,
            AgentScope::Input,
            AgentAccessClass::DeviceControl,
            Some(instance_id),
            action_name,
            None,
            move |b| {
                for cmd in cmds {
                    if let Err(err) = b.send_input(instance_id, cmd) {
                        let _ = b.release_all(instance_id);
                        return Err(AgentError::Provider(err));
                    }
                }
                Ok(())
            },
        )
        .await
    }

    pub async fn press_key(
        &self,
        grant: &AgentTokenGrant,
        instance_id: Uuid,
        keycode: u32,
    ) -> AgentResult<()> {
        self.send_input_sequence_atomic(
            grant,
            instance_id,
            "press_key",
            vec![
                InputCommand::Key {
                    keycode,
                    down: true,
                },
                InputCommand::Key {
                    keycode,
                    down: false,
                },
            ],
        )
        .await
    }

    pub async fn mouse_click(
        &self,
        grant: &AgentTokenGrant,
        instance_id: Uuid,
        x: i32,
        y: i32,
        button: MouseButtonKind,
    ) -> AgentResult<()> {
        self.send_input_sequence_atomic(
            grant,
            instance_id,
            "mouse_click",
            vec![
                InputCommand::MouseClick {
                    x,
                    y,
                    button,
                    down: true,
                },
                InputCommand::MouseClick {
                    x,
                    y,
                    button,
                    down: false,
                },
            ],
        )
        .await
    }

    pub async fn tap_text(
        &self,
        grant: &AgentTokenGrant,
        instance_id: Uuid,
        query: &str,
    ) -> AgentResult<(i32, i32)> {
        self.check_gate(grant, AgentScope::Input, Some(instance_id), Some(query))?;
        let nodes = self.read_accessibility_tree(grant, instance_id).await?;
        let target = find_actionable_node_by_text(&nodes, query).ok_or_else(|| {
            AgentError::InvalidInput(format!("enabled text `{query}` not found on screen"))
        })?;
        let (cx, cy) = target.bounds.center();
        self.send_input(
            grant,
            instance_id,
            InputCommand::TouchBatch {
                points: vec![
                    MultiTouchPoint {
                        pointer_id: 0,
                        x: cx,
                        y: cy,
                        pressure: 255,
                        phase: TouchPhase::Down,
                    },
                    MultiTouchPoint {
                        pointer_id: 0,
                        x: cx,
                        y: cy,
                        pressure: 0,
                        phase: TouchPhase::Up,
                    },
                ],
            },
        )
        .await?;
        Ok((cx, cy))
    }

    pub async fn check_app_health(
        &self,
        grant: &AgentTokenGrant,
        instance_id: Uuid,
        package_name: &str,
    ) -> AgentResult<AppHealthReport> {
        CommandPolicy::validate_package_name(package_name)?;
        let pkg = package_name.to_string();
        self.run_guarded(
            grant,
            AgentScope::Observe,
            AgentAccessClass::Observe,
            Some(instance_id),
            "check_app_health",
            Some(package_name),
            move |b| Ok(b.check_app_health(instance_id, &pkg)?),
        )
        .await
    }

    pub async fn recover_app(
        &self,
        grant: &AgentTokenGrant,
        instance_id: Uuid,
        package_name: &str,
    ) -> AgentResult<AppHealthReport> {
        CommandPolicy::validate_package_name(package_name)?;
        let pkg = package_name.to_string();
        let rep = self
            .run_guarded(
                grant,
                AgentScope::AppManage,
                AgentAccessClass::DeviceControl,
                Some(instance_id),
                "recover_app",
                Some(package_name),
                move |b| {
                    b.restart_app(instance_id, &pkg)?;
                    Ok(b.check_app_health(instance_id, &pkg)?)
                },
            )
            .await?;
        self.emit_event(
            "app.recovered",
            Some(instance_id),
            &grant.agent_id,
            package_name,
        );
        Ok(rep)
    }

    pub async fn get_performance(
        &self,
        grant: &AgentTokenGrant,
        instance_id: Uuid,
    ) -> AgentResult<BackendHealth> {
        self.run_guarded(
            grant,
            AgentScope::Observe,
            AgentAccessClass::Observe,
            Some(instance_id),
            "get_performance",
            None,
            move |b| Ok(b.health(instance_id)?),
        )
        .await
    }

    /// Execute a structured visual workflow under explicit step budgets, per-instance serialization,
    /// automatic crash recovery, monotonic emergency-stop generation tracking, and guaranteed
    /// lock-ordered input cleanup on BOTH error and stop.
    pub async fn run_workflow(
        &self,
        grant: &AgentTokenGrant,
        wf: &WorkflowDefinition,
    ) -> AgentResult<WorkflowRunReport> {
        self.check_gate(
            grant,
            AgentScope::AutomationRun,
            Some(wf.instance_id),
            Some(&wf.name),
        )?;
        let cfg = self.config.read().clone();
        let max_steps = wf
            .max_steps
            .unwrap_or(cfg.default_max_steps_per_workflow)
            .min(cfg.hard_max_steps_per_workflow);

        let start_snap = self.emergency_stop.snapshot(Some(wf.instance_id));
        let run_id = Uuid::new_v4();
        let mut executed = 0usize;
        let mut recoveries = 0u32;
        let mut notes = Vec::new();
        let mut aborted_stop = false;

        let exec_res = self
            .exec_steps(
                grant,
                wf.instance_id,
                start_snap,
                &wf.steps,
                max_steps,
                &mut executed,
                &mut recoveries,
                &mut notes,
                &mut aborted_stop,
                0,
            )
            .await;

        if aborted_stop || exec_res.is_err() {
            let dev_guard = self.device_mutex(wf.instance_id).lock_owned().await;
            let backend = self.backend.clone();
            let iid = wf.instance_id;
            let _ = tokio::task::spawn_blocking(move || {
                let _hold_guard = dev_guard;
                backend.release_all(iid)
            })
            .await;
        }
        exec_res?;

        Ok(WorkflowRunReport {
            run_id,
            workflow_name: wf.name.clone(),
            instance_id: wf.instance_id,
            steps_executed: executed,
            recoveries_triggered: recoveries,
            completed: !aborted_stop,
            aborted_by_emergency_stop: aborted_stop,
            notes,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn exec_steps<'a>(
        &'a self,
        grant: &'a AgentTokenGrant,
        instance_id: Uuid,
        start_gen: (u64, u64),
        steps: &'a [WorkflowStep],
        max_steps: usize,
        executed: &'a mut usize,
        recoveries: &'a mut u32,
        notes: &'a mut Vec<String>,
        aborted_stop: &'a mut bool,
        depth: usize,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = AgentResult<()>> + Send + 'a>> {
        Box::pin(async move {
            if depth > 6 {
                return Err(AgentError::InvalidInput(
                    "workflow nesting exceeds max depth (6)".into(),
                ));
            }
            for step in steps {
                if self
                    .emergency_stop
                    .has_stopped_since(start_gen, Some(instance_id))
                {
                    *aborted_stop = true;
                    return Ok(());
                }
                if *executed >= max_steps {
                    return Err(AgentError::StepBudgetExceeded(max_steps));
                }
                *executed += 1;

                match step {
                    WorkflowStep::Tap { x, y } => {
                        self.send_input(
                            grant,
                            instance_id,
                            InputCommand::TouchBatch {
                                points: vec![
                                    MultiTouchPoint {
                                        pointer_id: 0,
                                        x: *x,
                                        y: *y,
                                        pressure: 255,
                                        phase: TouchPhase::Down,
                                    },
                                    MultiTouchPoint {
                                        pointer_id: 0,
                                        x: *x,
                                        y: *y,
                                        pressure: 0,
                                        phase: TouchPhase::Up,
                                    },
                                ],
                            },
                        )
                        .await?;
                    }
                    WorkflowStep::TapText { query } => {
                        let (cx, cy) = self.tap_text(grant, instance_id, query).await?;
                        notes.push(format!("tapped `{query}` at ({cx}, {cy})"));
                    }
                    WorkflowStep::MultiTouch { points } => {
                        self.send_input(
                            grant,
                            instance_id,
                            InputCommand::TouchBatch {
                                points: points.clone(),
                            },
                        )
                        .await?;
                    }
                    WorkflowStep::Swipe {
                        x1,
                        y1,
                        x2,
                        y2,
                        duration_ms,
                    } => {
                        self.send_input(
                            grant,
                            instance_id,
                            InputCommand::Swipe {
                                x1: *x1,
                                y1: *y1,
                                x2: *x2,
                                y2: *y2,
                                duration_ms: *duration_ms,
                            },
                        )
                        .await?;
                    }
                    WorkflowStep::Key { keycode } => {
                        self.press_key(grant, instance_id, *keycode).await?;
                    }
                    WorkflowStep::TypeText { text } => {
                        self.send_input(
                            grant,
                            instance_id,
                            InputCommand::TypeText { text: text.clone() },
                        )
                        .await?;
                    }
                    WorkflowStep::MouseClick { x, y, button } => {
                        self.mouse_click(grant, instance_id, *x, *y, *button)
                            .await?;
                    }
                    WorkflowStep::WaitMs { ms } => {
                        let mut remaining = (*ms).min(30_000);
                        let mut rx = self.emergency_stop.subscribe();
                        while remaining > 0 {
                            if self
                                .emergency_stop
                                .has_stopped_since(start_gen, Some(instance_id))
                            {
                                *aborted_stop = true;
                                return Ok(());
                            }
                            let slice = remaining.min(25);
                            tokio::select! {
                                _ = tokio::time::sleep(std::time::Duration::from_millis(slice)) => {
                                    remaining -= slice;
                                }
                                _ = rx.changed() => {
                                    if self.emergency_stop.has_stopped_since(start_gen, Some(instance_id)) {
                                        *aborted_stop = true;
                                        return Ok(());
                                    }
                                }
                            }
                        }
                    }
                    WorkflowStep::LaunchApp { package_name } => {
                        self.launch_app(grant, instance_id, package_name).await?;
                    }
                    WorkflowStep::CheckHealthAndRecover {
                        package_name,
                        restart_if_crashed,
                    } => {
                        let health = self
                            .check_app_health(grant, instance_id, package_name)
                            .await?;
                        if matches!(
                            health.status,
                            AppHealthStatus::Crashed | AppHealthStatus::NotResponding
                        ) {
                            self.emit_event(
                                "app.crashed",
                                Some(instance_id),
                                &grant.agent_id,
                                package_name,
                            );
                            if *restart_if_crashed {
                                self.recover_app(grant, instance_id, package_name).await?;
                                *recoveries += 1;
                                notes.push(format!("recovered crashed app `{package_name}`"));
                            }
                        }
                    }
                    WorkflowStep::IfTextPresent {
                        query,
                        then_steps,
                        else_steps,
                    } => {
                        let nodes = self.read_accessibility_tree(grant, instance_id).await?;
                        let branch = if !find_nodes_by_text(&nodes, query).is_empty() {
                            then_steps
                        } else {
                            else_steps
                        };
                        self.exec_steps(
                            grant,
                            instance_id,
                            start_gen,
                            branch,
                            max_steps,
                            executed,
                            recoveries,
                            notes,
                            aborted_stop,
                            depth + 1,
                        )
                        .await?;
                    }
                    WorkflowStep::Loop { iterations, body } => {
                        for _ in 0..(*iterations).min(200) {
                            self.exec_steps(
                                grant,
                                instance_id,
                                start_gen,
                                body,
                                max_steps,
                                executed,
                                recoveries,
                                notes,
                                aborted_stop,
                                depth + 1,
                            )
                            .await?;
                            if *aborted_stop {
                                break;
                            }
                        }
                    }
                    WorkflowStep::CaptureScreen => {
                        let _ = self.capture_screen(grant, instance_id).await?;
                    }
                }
            }
            Ok(())
        })
    }
}

fn strip_win_verbatim(p: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(s) = p.to_str() {
            if let Some(rest) = s.strip_prefix(r"\\?\") {
                return PathBuf::from(rest);
            }
        }
    }
    p.to_path_buf()
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

/// RAII holder for an immutable, private staged APK copy created from a single validated
/// open file handle, closing the TOCTOU window between validation and `adb install`.
struct StagedApk {
    temp_file: NamedTempFile,
}

impl StagedApk {
    fn path(&self) -> &Path {
        self.temp_file.path()
    }
}

/// Strictly confines `install_apk` paths to an explicitly configured `approved_apk_root`,
/// rejecting network/UNC paths, traversal, symlinks/reparse points, non-`.apk` files,
/// oversized payloads, and non-ZIP files, then streams the validated file handle ONCE into
/// a private temporary `.apk` copy so a concurrent swap inside `approved_apk_root` cannot
/// alter the bytes passed to `adb install`.
fn stage_approved_apk_immutable(
    approved_root: Option<&Path>,
    requested: &Path,
) -> AgentResult<StagedApk> {
    let Some(root) = approved_root else {
        return Err(AgentError::PolicyRejected(
            "APK installation is disabled until `AgentConfig::approved_apk_root` is explicitly configured".into(),
        ));
    };
    let raw = requested.to_string_lossy();
    if raw.is_empty() || raw.starts_with("\\\\") || raw.starts_with("//") {
        return Err(AgentError::PolicyRejected(
            "network/UNC or empty APK path rejected".into(),
        ));
    }
    if requested
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(AgentError::PolicyRejected(
            "parent-directory traversal in APK path rejected".into(),
        ));
    }

    let root_meta = fs::symlink_metadata(root)
        .map_err(|e| AgentError::PolicyRejected(format!("approved_apk_root unavailable: {e}")))?;
    if is_symlink_or_reparse(&root_meta) || !root_meta.is_dir() {
        return Err(AgentError::PolicyRejected(
            "approved_apk_root must be a regular non-symlink directory".into(),
        ));
    }
    let canonical_root = fs::canonicalize(root)?;
    let display_root = strip_win_verbatim(&canonical_root);

    let rel_under_root: PathBuf = if !requested.is_absolute() {
        requested.to_path_buf()
    } else if let Ok(rel) = requested.strip_prefix(&canonical_root) {
        rel.to_path_buf()
    } else if let Ok(rel) = requested.strip_prefix(&display_root) {
        rel.to_path_buf()
    } else if let Ok(rel) = requested.strip_prefix(root) {
        rel.to_path_buf()
    } else {
        return Err(AgentError::PolicyRejected(
            "APK path must reside strictly within approved_apk_root".into(),
        ));
    };

    let mut probe = canonical_root.clone();
    for comp in rel_under_root.components() {
        match comp {
            Component::Normal(part) => {
                probe.push(part);
                let meta = fs::symlink_metadata(&probe).map_err(|_| {
                    AgentError::PolicyRejected(
                        "requested APK does not exist inside approved root".into(),
                    )
                })?;
                if is_symlink_or_reparse(&meta) {
                    return Err(AgentError::PolicyRejected(
                        "refusing symlink/reparse point inside approved_apk_root".into(),
                    ));
                }
            }
            _ => {
                return Err(AgentError::PolicyRejected(
                    "invalid path component in APK path".into(),
                ));
            }
        }
    }

    let canonical_apk = fs::canonicalize(&probe)?;
    if !canonical_apk.starts_with(&canonical_root) {
        return Err(AgentError::PolicyRejected(
            "canonical APK path escaped approved_apk_root".into(),
        ));
    }
    let ext_ok = canonical_apk
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("apk"));
    if !ext_ok {
        return Err(AgentError::PolicyRejected(
            "install_apk accepts only `.apk` files".into(),
        ));
    }

    let link_meta = fs::symlink_metadata(&canonical_apk)?;
    if !link_meta.is_file() || is_symlink_or_reparse(&link_meta) {
        return Err(AgentError::PolicyRejected(
            "APK target must be a regular file".into(),
        ));
    }

    // Open ONCE and perform handle-level final-path containment, size, magic, and immutable
    // staging reads strictly on the opened kernel file handle (closes path-swap TOCTOU, P0-03).
    let mut src = File::open(&canonical_apk)?;
    let handle_path = final_path_of_open_file(&src, &canonical_apk)?;
    let norm_handle = strip_win_verbatim(&handle_path);
    let norm_root = strip_win_verbatim(&canonical_root);
    if !norm_handle.starts_with(&norm_root) {
        return Err(AgentError::PolicyRejected(
            "opened APK handle resolved outside approved_apk_root (TOCTOU blocked)".into(),
        ));
    }
    let handle_ext_ok = norm_handle
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("apk"));
    if !handle_ext_ok {
        return Err(AgentError::PolicyRejected(
            "opened APK handle does not have `.apk` extension".into(),
        ));
    }

    let handle_meta = src.metadata()?;
    if !handle_meta.is_file() {
        return Err(AgentError::PolicyRejected(
            "opened APK handle is not a regular file".into(),
        ));
    }
    if handle_meta.len() < 4 || handle_meta.len() > MAX_APPROVED_APK_BYTES {
        return Err(AgentError::PolicyRejected(format!(
            "APK size {} bytes outside permitted range (4..={MAX_APPROVED_APK_BYTES})",
            handle_meta.len()
        )));
    }

    let mut staged = tempfile::Builder::new()
        .prefix(".aetherdroid-agent-apk-")
        .suffix(".apk")
        .tempfile()?;

    let mut magic = [0u8; 4];
    src.read_exact(&mut magic)?;
    if &magic != b"PK\x03\x04" {
        return Err(AgentError::PolicyRejected(
            "file does not have valid APK/ZIP header magic (`PK\\x03\\x04`)".into(),
        ));
    }
    staged.write_all(&magic)?;

    let remaining_cap = MAX_APPROVED_APK_BYTES - 4;
    let mut limited = src.take(remaining_cap.saturating_add(1));
    let copied = std::io::copy(&mut limited, &mut staged)?;
    if copied > remaining_cap {
        return Err(AgentError::PolicyRejected(format!(
            "APK grew beyond permitted limit ({MAX_APPROVED_APK_BYTES} bytes) during staging"
        )));
    }
    staged.flush()?;
    Ok(StagedApk { temp_file: staged })
}

/// Resolve the kernel-verified canonical path of an ALREADY-OPEN file handle so a path swap
/// between canonicalization and `File::open` cannot escape `approved_apk_root` (P0-03).
fn final_path_of_open_file(file: &File, canonical_hint: &Path) -> AgentResult<PathBuf> {
    #[cfg(windows)]
    {
        let _ = canonical_hint;
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        use std::os::windows::io::AsRawHandle;

        #[link(name = "kernel32")]
        extern "system" {
            fn GetFinalPathNameByHandleW(
                h_file: *mut std::ffi::c_void,
                lpsz_file_path: *mut u16,
                cch_file_path: u32,
                dw_flags: u32,
            ) -> u32;
        }

        const FILE_NAME_NORMALIZED: u32 = 0x0;
        let handle = file.as_raw_handle();
        let mut buf = vec![0u16; 1024];
        let len = unsafe {
            GetFinalPathNameByHandleW(
                handle,
                buf.as_mut_ptr(),
                buf.len() as u32,
                FILE_NAME_NORMALIZED,
            )
        };
        if len == 0 {
            return Err(AgentError::PolicyRejected(
                "failed to verify final kernel path of opened APK handle".into(),
            ));
        }
        let len_usize = len as usize;
        if len_usize >= buf.len() {
            buf.resize(len_usize + 1, 0);
            let len2 = unsafe {
                GetFinalPathNameByHandleW(
                    handle,
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    FILE_NAME_NORMALIZED,
                )
            };
            if len2 == 0 || (len2 as usize) >= buf.len() {
                return Err(AgentError::PolicyRejected(
                    "final kernel path of opened APK handle exceeded buffer".into(),
                ));
            }
            buf.truncate(len2 as usize);
        } else {
            buf.truncate(len_usize);
        }
        Ok(PathBuf::from(OsString::from_wide(&buf)))
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::io::AsRawFd;
        let _ = canonical_hint;
        let fd_link = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
        fs::read_link(&fd_link).map_err(|e| {
            AgentError::PolicyRejected(format!(
                "failed to verify final kernel path of opened APK fd: {e}"
            ))
        })
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        use std::os::unix::fs::MetadataExt;
        let fd_meta = file.metadata()?;
        let path_meta = fs::metadata(canonical_hint)?;
        if fd_meta.dev() != path_meta.dev() || fd_meta.ino() != path_meta.ino() {
            return Err(AgentError::PolicyRejected(
                "opened APK handle inode/device mismatch (TOCTOU blocked)".into(),
            ));
        }
        Ok(canonical_hint.to_path_buf())
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (file, canonical_hint);
        Err(AgentError::PolicyRejected(
            "handle final-path verification unsupported on this OS".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aetherdroid_contracts::MockRuntimeHarness;

    #[tokio::test]
    async fn sleeping_workflow_aborts_even_when_emergency_stop_is_immediately_reset() {
        let harness = Arc::new(MockRuntimeHarness::new());
        let id = Uuid::new_v4();
        harness.seed_instance(id, "emulator-5654", 1280, 720);
        let coord = Arc::new(AgentCoordinator::new(
            AgentConfig {
                enabled: true,
                ..Default::default()
            },
            harness.clone(),
        ));
        let admin = AgentTokenGrant::from_raw_token(
            "admin",
            "tok_admin_sleep_test_9999",
            [AgentScope::Admin],
            vec![],
        );
        coord.register_token("tok_admin_sleep_test_9999", admin.clone());

        let wf = WorkflowDefinition {
            name: "Sleepy".into(),
            instance_id: id,
            max_steps: Some(10),
            steps: vec![
                WorkflowStep::WaitMs { ms: 5_000 },
                WorkflowStep::Tap { x: 100, y: 100 },
            ],
        };

        let c2 = coord.clone();
        let a2 = admin.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            c2.trigger_emergency_stop(&a2, None).await.unwrap();
            // Immediately reset before the 5s wait could ever finish!
            c2.reset_emergency_stop(&a2).unwrap();
        });

        let t0 = std::time::Instant::now();
        let rep = coord.run_workflow(&admin, &wf).await.unwrap();
        assert!(rep.aborted_by_emergency_stop);
        assert!(!rep.completed);
        assert!(t0.elapsed() < std::time::Duration::from_millis(500));
    }

    #[tokio::test]
    async fn instance_scoped_emergency_stop_never_cancels_unrelated_instance_workflow() {
        let harness = Arc::new(MockRuntimeHarness::new());
        let inst_a = Uuid::new_v4();
        let inst_b = Uuid::new_v4();
        harness.seed_instance(inst_a, "emulator-5654", 1280, 720);
        harness.seed_instance(inst_b, "emulator-5656", 1280, 720);
        let coord = Arc::new(AgentCoordinator::new(
            AgentConfig {
                enabled: true,
                ..Default::default()
            },
            harness,
        ));
        let grant_a = AgentTokenGrant::from_raw_token(
            "agent-a",
            "tok_agent_a_99999999",
            [AgentScope::Input],
            vec![inst_a],
        );
        let grant_b = AgentTokenGrant::from_raw_token(
            "agent-b",
            "tok_agent_b_88888888",
            [AgentScope::AutomationRun, AgentScope::Input],
            vec![inst_b],
        );
        coord.register_token("tok_agent_a_99999999", grant_a.clone());
        coord.register_token("tok_agent_b_88888888", grant_b.clone());

        let wf_b = WorkflowDefinition {
            name: "KeepRunningB".into(),
            instance_id: inst_b,
            max_steps: Some(10),
            steps: vec![
                WorkflowStep::WaitMs { ms: 80 },
                WorkflowStep::Tap { x: 200, y: 200 },
            ],
        };

        let c2 = coord.clone();
        let ga2 = grant_a.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            c2.trigger_emergency_stop(&ga2, Some(inst_a)).await.unwrap();
        });

        let rep_b = coord.run_workflow(&grant_b, &wf_b).await.unwrap();
        assert!(
            rep_b.completed && !rep_b.aborted_by_emergency_stop,
            "stopping instance A must NOT cancel instance B's workflow"
        );
    }

    #[tokio::test]
    async fn install_apk_stages_immutable_copy_and_cleans_up_temp_file() {
        let tmp = tempfile::tempdir().unwrap();
        let apk = tmp.path().join("demo.apk");
        fs::write(&apk, b"PK\x03\x04demo-apk-payload").unwrap();

        let staged = stage_approved_apk_immutable(Some(tmp.path()), &apk).unwrap();
        let staged_path = staged.path().to_path_buf();
        assert_ne!(staged_path, apk);
        assert!(staged_path.is_file());
        assert_eq!(
            fs::read(&staged_path).unwrap(),
            b"PK\x03\x04demo-apk-payload"
        );
        // Modifying source after staging does NOT alter staged copy
        fs::write(&apk, b"TAMPERED").unwrap();
        assert_eq!(
            fs::read(&staged_path).unwrap(),
            b"PK\x03\x04demo-apk-payload"
        );
        drop(staged);
        assert!(!staged_path.exists());
    }

    #[tokio::test]
    async fn disabling_agent_revokes_tokens_and_blocks_subsequent_auth() {
        let harness = Arc::new(MockRuntimeHarness::new());
        let coord = AgentCoordinator::new(
            AgentConfig {
                enabled: true,
                ..Default::default()
            },
            harness,
        );
        let raw = "tok_revoke_test_1234567890abcdef";
        let grant = AgentTokenGrant::from_raw_token("owner", raw, [AgentScope::Admin], vec![]);
        let mut rx = coord.subscribe_events();
        coord.replace_token(raw, grant.clone());
        let evt = rx.try_recv().unwrap();
        assert_eq!(evt.kind, "agent.token_rotated");
        assert!(coord.authenticate(raw).is_ok());
        assert!(coord.is_token_active(&grant.token_sha256));

        coord.set_enabled(false);
        assert!(!coord.is_token_active(&grant.token_sha256));
        coord.set_enabled(true);
        assert!(coord.authenticate(raw).is_err());
        assert!(!coord.is_token_active(&grant.token_sha256));
    }
}
