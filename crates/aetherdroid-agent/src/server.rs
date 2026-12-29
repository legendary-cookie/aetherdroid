//! Loopback-only Axum REST + WebSocket Event Router for Aether Agent.

use crate::policy::{AgentError, AgentTokenGrant};
use crate::workflow::{AgentBackend, AgentCoordinator, WorkflowDefinition};
use aetherdroid_contracts::InputCommand;
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path as AxumPath, Query, State,
    },
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

pub struct AgentHttpState<B: AgentBackend + 'static> {
    pub coordinator: Arc<AgentCoordinator<B>>,
}

impl<B: AgentBackend + 'static> Clone for AgentHttpState<B> {
    fn clone(&self) -> Self {
        Self {
            coordinator: self.coordinator.clone(),
        }
    }
}

fn map_err(e: AgentError) -> Response {
    let code = match &e {
        AgentError::Disabled | AgentError::EmergencyStopped => StatusCode::SERVICE_UNAVAILABLE,
        AgentError::Unauthorized => StatusCode::UNAUTHORIZED,
        AgentError::PermissionDenied(_) | AgentError::SecretBlocked => StatusCode::FORBIDDEN,
        AgentError::RateLimited(_) => StatusCode::TOO_MANY_REQUESTS,
        AgentError::PolicyRejected(_)
        | AgentError::InvalidInput(_)
        | AgentError::StepBudgetExceeded(_) => StatusCode::BAD_REQUEST,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (code, Json(json!({ "ok": false, "error": e.to_string() }))).into_response()
}

fn auth_from_headers<B: AgentBackend + 'static>(
    state: &AgentHttpState<B>,
    headers: &HeaderMap,
) -> Result<AgentTokenGrant, AgentError> {
    let raw = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .ok_or(AgentError::Unauthorized)?;
    state.coordinator.authenticate(raw)
}

#[derive(Deserialize)]
struct PackageReq {
    package_name: String,
}

#[derive(Deserialize)]
struct InstallReq {
    apk_path: PathBuf,
}

#[derive(Deserialize)]
struct HealthQuery {
    package_name: String,
}

#[derive(Deserialize, Default)]
struct EmergencyStopReq {
    instance_id: Option<Uuid>,
}

/// Build an Axum sub-router exposing the complete `/agent/v1/*` REST + WebSocket API.
pub fn build_agent_router<B: AgentBackend + 'static>(
    coordinator: Arc<AgentCoordinator<B>>,
) -> Router {
    let state = AgentHttpState { coordinator };
    Router::new()
        .route("/agent/v1/status", get(handle_status::<B>))
        .route("/agent/v1/instances", get(handle_instances::<B>))
        .route("/agent/v1/instances/{id}/apps", get(handle_apps::<B>))
        .route(
            "/agent/v1/instances/{id}/apps/install",
            post(handle_install::<B>),
        )
        .route(
            "/agent/v1/instances/{id}/apps/launch",
            post(handle_launch::<B>),
        )
        .route("/agent/v1/instances/{id}/screen", get(handle_screen::<B>))
        .route(
            "/agent/v1/instances/{id}/accessibility",
            get(handle_accessibility::<B>),
        )
        .route("/agent/v1/instances/{id}/input", post(handle_input::<B>))
        .route("/agent/v1/instances/{id}/health", get(handle_health::<B>))
        .route(
            "/agent/v1/instances/{id}/recover",
            post(handle_recover::<B>),
        )
        .route("/agent/v1/workflows/run", post(handle_workflow::<B>))
        .route("/agent/v1/emergency-stop", post(handle_emergency_stop::<B>))
        .route(
            "/agent/v1/emergency-stop/reset",
            post(handle_emergency_reset::<B>),
        )
        .route("/agent/v1/audit", get(handle_audit::<B>))
        .route("/agent/v1/events", get(handle_ws_events::<B>))
        .with_state(state)
}

async fn handle_status<B: AgentBackend + 'static>(
    State(st): State<AgentHttpState<B>>,
    headers: HeaderMap,
) -> Response {
    let grant = match auth_from_headers(&st, &headers) {
        Ok(g) => g,
        Err(e) => return map_err(e),
    };
    if !grant.has_scope(crate::policy::AgentScope::Observe) {
        return map_err(AgentError::PermissionDenied(
            crate::policy::AgentScope::Observe,
        ));
    }
    Json(json!({
        "enabled": st.coordinator.is_enabled(),
        "emergency_stop_active": st.coordinator.emergency_stop_active(),
        "version": env!("CARGO_PKG_VERSION"),
    }))
    .into_response()
}

async fn handle_instances<B: AgentBackend + 'static>(
    State(st): State<AgentHttpState<B>>,
    headers: HeaderMap,
) -> Response {
    let grant = match auth_from_headers(&st, &headers) {
        Ok(g) => g,
        Err(e) => return map_err(e),
    };
    match st.coordinator.list_instances(&grant).await {
        Ok(list) => Json(json!({ "ok": true, "instances": list })).into_response(),
        Err(e) => map_err(e),
    }
}

async fn handle_apps<B: AgentBackend + 'static>(
    State(st): State<AgentHttpState<B>>,
    AxumPath(id): AxumPath<Uuid>,
    headers: HeaderMap,
) -> Response {
    let grant = match auth_from_headers(&st, &headers) {
        Ok(g) => g,
        Err(e) => return map_err(e),
    };
    match st.coordinator.list_apps(&grant, id).await {
        Ok(apps) => Json(json!({ "ok": true, "apps": apps })).into_response(),
        Err(e) => map_err(e),
    }
}

async fn handle_install<B: AgentBackend + 'static>(
    State(st): State<AgentHttpState<B>>,
    AxumPath(id): AxumPath<Uuid>,
    headers: HeaderMap,
    Json(req): Json<InstallReq>,
) -> Response {
    let grant = match auth_from_headers(&st, &headers) {
        Ok(g) => g,
        Err(e) => return map_err(e),
    };
    match st.coordinator.install_apk(&grant, id, &req.apk_path).await {
        Ok(pkg) => Json(json!({ "ok": true, "package_name": pkg })).into_response(),
        Err(e) => map_err(e),
    }
}

async fn handle_launch<B: AgentBackend + 'static>(
    State(st): State<AgentHttpState<B>>,
    AxumPath(id): AxumPath<Uuid>,
    headers: HeaderMap,
    Json(req): Json<PackageReq>,
) -> Response {
    let grant = match auth_from_headers(&st, &headers) {
        Ok(g) => g,
        Err(e) => return map_err(e),
    };
    match st
        .coordinator
        .launch_app(&grant, id, &req.package_name)
        .await
    {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => map_err(e),
    }
}

async fn handle_screen<B: AgentBackend + 'static>(
    State(st): State<AgentHttpState<B>>,
    AxumPath(id): AxumPath<Uuid>,
    headers: HeaderMap,
) -> Response {
    let grant = match auth_from_headers(&st, &headers) {
        Ok(g) => g,
        Err(e) => return map_err(e),
    };
    match st.coordinator.capture_screen(&grant, id).await {
        Ok(frame) => Json(json!({
            "ok": true,
            "width": frame.width,
            "height": frame.height,
            "format": frame.format,
            "sequence": frame.sequence,
            "transport": frame.transport,
            "byte_len": frame.data.len()
        }))
        .into_response(),
        Err(e) => map_err(e),
    }
}

async fn handle_accessibility<B: AgentBackend + 'static>(
    State(st): State<AgentHttpState<B>>,
    AxumPath(id): AxumPath<Uuid>,
    headers: HeaderMap,
) -> Response {
    let grant = match auth_from_headers(&st, &headers) {
        Ok(g) => g,
        Err(e) => return map_err(e),
    };
    match st.coordinator.read_accessibility_tree(&grant, id).await {
        Ok(nodes) => Json(json!({ "ok": true, "nodes": nodes })).into_response(),
        Err(e) => map_err(e),
    }
}

async fn handle_input<B: AgentBackend + 'static>(
    State(st): State<AgentHttpState<B>>,
    AxumPath(id): AxumPath<Uuid>,
    headers: HeaderMap,
    Json(cmd): Json<InputCommand>,
) -> Response {
    let grant = match auth_from_headers(&st, &headers) {
        Ok(g) => g,
        Err(e) => return map_err(e),
    };
    match st.coordinator.send_input(&grant, id, cmd).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => map_err(e),
    }
}

async fn handle_health<B: AgentBackend + 'static>(
    State(st): State<AgentHttpState<B>>,
    AxumPath(id): AxumPath<Uuid>,
    Query(q): Query<HealthQuery>,
    headers: HeaderMap,
) -> Response {
    let grant = match auth_from_headers(&st, &headers) {
        Ok(g) => g,
        Err(e) => return map_err(e),
    };
    match st
        .coordinator
        .check_app_health(&grant, id, &q.package_name)
        .await
    {
        Ok(rep) => Json(json!({ "ok": true, "health": rep })).into_response(),
        Err(e) => map_err(e),
    }
}

async fn handle_recover<B: AgentBackend + 'static>(
    State(st): State<AgentHttpState<B>>,
    AxumPath(id): AxumPath<Uuid>,
    headers: HeaderMap,
    Json(req): Json<PackageReq>,
) -> Response {
    let grant = match auth_from_headers(&st, &headers) {
        Ok(g) => g,
        Err(e) => return map_err(e),
    };
    match st
        .coordinator
        .recover_app(&grant, id, &req.package_name)
        .await
    {
        Ok(rep) => Json(json!({ "ok": true, "health": rep })).into_response(),
        Err(e) => map_err(e),
    }
}

async fn handle_workflow<B: AgentBackend + 'static>(
    State(st): State<AgentHttpState<B>>,
    headers: HeaderMap,
    Json(wf): Json<WorkflowDefinition>,
) -> Response {
    let grant = match auth_from_headers(&st, &headers) {
        Ok(g) => g,
        Err(e) => return map_err(e),
    };
    match st.coordinator.run_workflow(&grant, &wf).await {
        Ok(rep) => Json(json!({ "ok": true, "report": rep })).into_response(),
        Err(e) => map_err(e),
    }
}

async fn handle_emergency_stop<B: AgentBackend + 'static>(
    State(st): State<AgentHttpState<B>>,
    headers: HeaderMap,
    body: Option<Json<EmergencyStopReq>>,
) -> Response {
    let grant = match auth_from_headers(&st, &headers) {
        Ok(g) => g,
        Err(e) => return map_err(e),
    };
    let inst_id = body.and_then(|Json(r)| r.instance_id);
    match st.coordinator.trigger_emergency_stop(&grant, inst_id).await {
        Ok(()) => Json(json!({
            "ok": true,
            "emergency_stop_active": true,
            "instance_id": inst_id,
        }))
        .into_response(),
        Err(e) => map_err(e),
    }
}

async fn handle_emergency_reset<B: AgentBackend + 'static>(
    State(st): State<AgentHttpState<B>>,
    headers: HeaderMap,
) -> Response {
    let grant = match auth_from_headers(&st, &headers) {
        Ok(g) => g,
        Err(e) => return map_err(e),
    };
    match st.coordinator.reset_emergency_stop(&grant) {
        Ok(()) => Json(json!({ "ok": true, "emergency_stop_active": false })).into_response(),
        Err(e) => map_err(e),
    }
}

async fn handle_audit<B: AgentBackend + 'static>(
    State(st): State<AgentHttpState<B>>,
    headers: HeaderMap,
) -> Response {
    let grant = match auth_from_headers(&st, &headers) {
        Ok(g) => g,
        Err(e) => return map_err(e),
    };
    match st.coordinator.recent_audit_for_grant(&grant, 100) {
        Ok(entries) => Json(json!({ "ok": true, "entries": entries })).into_response(),
        Err(e) => map_err(e),
    }
}

/// WebSocket event stream strictly requires `Authorization: Bearer <token>` header (never
/// URL query-string tokens) and filters streamed events by the caller's `Observe` & instance grants.
async fn handle_ws_events<B: AgentBackend + 'static>(
    State(st): State<AgentHttpState<B>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let grant = match auth_from_headers(&st, &headers) {
        Ok(g) => g,
        Err(e) => return map_err(e),
    };
    if !grant.has_scope(crate::policy::AgentScope::Observe) {
        return map_err(AgentError::PermissionDenied(
            crate::policy::AgentScope::Observe,
        ));
    }
    let rx = st.coordinator.subscribe_events();
    let coord = st.coordinator.clone();
    ws.on_upgrade(move |socket| stream_events::<B>(socket, rx, coord, grant))
}

async fn stream_events<B: AgentBackend + 'static>(
    mut socket: WebSocket,
    mut rx: tokio::sync::broadcast::Receiver<crate::workflow::AgentEvent>,
    coord: Arc<AgentCoordinator<B>>,
    grant: AgentTokenGrant,
) {
    loop {
        match rx.recv().await {
            Ok(evt) => {
                // Terminate WebSocket immediately if agent was disabled or token revoked (P1-02).
                if !coord.is_enabled() || !coord.is_token_active(&grant.token_sha256) {
                    let _ = socket.send(Message::Close(None)).await;
                    break;
                }
                if !AgentCoordinator::<B>::grant_can_view_event(&grant, &evt) {
                    continue;
                }
                if let Ok(txt) = serde_json::to_string(&evt) {
                    if socket.send(Message::Text(txt.into())).await.is_err() {
                        break;
                    }
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                if !coord.is_enabled() || !coord.is_token_active(&grant.token_sha256) {
                    let _ = socket.send(Message::Close(None)).await;
                    break;
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                let _ = socket.send(Message::Close(None)).await;
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::{AgentConfig, AgentScope};
    use crate::workflow::WorkflowStep;
    use aetherdroid_contracts::{AppHealthStatus, MockRuntimeHarness};
    use tempfile::tempdir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn http_req(
        addr: std::net::SocketAddr,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<&str>,
    ) -> String {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let body_bytes = body.unwrap_or("");
        let auth_hdr = token
            .map(|t| format!("Authorization: Bearer {t}\r\n"))
            .unwrap_or_default();
        let raw = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{auth_hdr}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_bytes}",
            body_bytes.len()
        );
        stream.write_all(raw.as_bytes()).await.unwrap();
        let mut out = String::new();
        stream.read_to_string(&mut out).await.unwrap();
        out
    }

    #[tokio::test]
    async fn live_ephemeral_http_server_enforces_auth_workflow_recovery_and_jsonl_audit() {
        let tmp = tempdir().unwrap();
        let audit_path = tmp.path().join("agent-audit.jsonl");

        let harness = Arc::new(MockRuntimeHarness::new());
        let id = Uuid::new_v4();
        harness.seed_instance(id, "emulator-5654", 1280, 720);
        harness.set_app_health(id, "com.example.game", AppHealthStatus::Crashed);

        let coord = Arc::new(AgentCoordinator::new(
            AgentConfig {
                enabled: true,
                audit_log_path: Some(audit_path.clone()),
                ..Default::default()
            },
            harness.clone(),
        ));

        let admin_tok = "aether_live_test_admin_token_9999";
        coord.register_token(
            admin_tok,
            AgentTokenGrant::from_raw_token("test-admin", admin_tok, [AgentScope::Admin], vec![]),
        );
        let obs_tok = "aether_live_test_observe_token_1111";
        let other_inst = Uuid::new_v4();
        coord.register_token(
            obs_tok,
            AgentTokenGrant::from_raw_token(
                "test-obs",
                obs_tok,
                [AgentScope::Observe],
                vec![other_inst],
            ),
        );
        let input_only_tok = "aether_live_test_input_only_2222";
        coord.register_token(
            input_only_tok,
            AgentTokenGrant::from_raw_token(
                "test-in",
                input_only_tok,
                [AgentScope::Input],
                vec![id],
            ),
        );

        let app = build_agent_router(coord.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        // 1. Unauthenticated access rejected with 401
        let unauth = http_req(addr, "GET", "/agent/v1/instances", None, None).await;
        assert!(unauth.starts_with("HTTP/1.1 401"));

        // 2. Observer cannot run mutating workflow -> 403
        let wf = WorkflowDefinition {
            name: "Auto Recover & Tap".into(),
            instance_id: id,
            max_steps: Some(20),
            steps: vec![
                WorkflowStep::CheckHealthAndRecover {
                    package_name: "com.example.game".into(),
                    restart_if_crashed: true,
                },
                WorkflowStep::IfTextPresent {
                    query: "Play Game".into(),
                    then_steps: vec![WorkflowStep::TapText {
                        query: "Play Game".into(),
                    }],
                    else_steps: vec![],
                },
            ],
        };
        let wf_json = serde_json::to_string(&wf).unwrap();
        let forbidden = http_req(
            addr,
            "POST",
            "/agent/v1/workflows/run",
            Some(obs_tok),
            Some(&wf_json),
        )
        .await;
        assert!(forbidden.starts_with("HTTP/1.1 403"));

        // 3. Admin executes workflow -> 200 OK with recovery + tap
        let ok = http_req(
            addr,
            "POST",
            "/agent/v1/workflows/run",
            Some(admin_tok),
            Some(&wf_json),
        )
        .await;
        assert!(ok.starts_with("HTTP/1.1 200"));
        assert!(ok.contains("\"recoveries_triggered\":1"));

        // 4. Verify JSONL audit file exists and never leaks raw tokens
        let log_txt = std::fs::read_to_string(&audit_path).unwrap();
        assert!(!log_txt.is_empty());
        assert!(!log_txt.contains(admin_tok));

        // 4b. Cross-instance audit isolation (P1-01): obs_tok scoped to `other_inst` sees ZERO entries for `id`
        let obs_audit = http_req(addr, "GET", "/agent/v1/audit", Some(obs_tok), None).await;
        assert!(obs_audit.starts_with("HTTP/1.1 200"));
        assert!(!obs_audit.contains(&id.to_string()));
        // Input-only token lacking Observe scope is denied `/audit` with 403
        let input_audit =
            http_req(addr, "GET", "/agent/v1/audit", Some(input_only_tok), None).await;
        assert!(input_audit.starts_with("HTTP/1.1 403"));

        // 4c. Observe-only token MUST be denied emergency stop (P1-02)
        let obs_estop = http_req(
            addr,
            "POST",
            "/agent/v1/emergency-stop",
            Some(obs_tok),
            Some("{}"),
        )
        .await;
        assert!(obs_estop.starts_with("HTTP/1.1 403"));

        // 4d. Arbitrary APK path MUST be denied when approved_apk_root is unset (P0-03)
        let bad_install = http_req(
            addr,
            "POST",
            &format!("/agent/v1/instances/{id}/apps/install"),
            Some(admin_tok),
            Some(r#"{"apk_path":"C:\\Windows\\win.ini"}"#),
        )
        .await;
        assert!(bad_install.starts_with("HTTP/1.1 400"));

        // 5. Admin global emergency stop blocks subsequent calls
        let estop = http_req(
            addr,
            "POST",
            "/agent/v1/emergency-stop",
            Some(admin_tok),
            Some("{}"),
        )
        .await;
        assert!(estop.starts_with("HTTP/1.1 200"));

        let blocked = http_req(addr, "GET", "/agent/v1/instances", Some(admin_tok), None).await;
        assert!(blocked.starts_with("HTTP/1.1 503"));

        srv.abort();
    }

    #[tokio::test]
    async fn approved_apk_root_confines_install_and_accepts_valid_apk() {
        let tmp = tempdir().unwrap();
        let apk_root = tmp.path().join("apks");
        std::fs::create_dir_all(&apk_root).unwrap();
        let good_apk = apk_root.join("demo.apk");
        std::fs::write(&good_apk, b"PK\x03\x04dummy-apk-payload").unwrap();
        let outside_apk = tmp.path().join("outside.apk");
        std::fs::write(&outside_apk, b"PK\x03\x04outside-apk").unwrap();
        let fake_txt = apk_root.join("notes.txt");
        std::fs::write(&fake_txt, b"PK\x03\x04not-apk-ext").unwrap();
        let bad_magic = apk_root.join("notzip.apk");
        std::fs::write(&bad_magic, b"NOT_A_ZIP_HEADER").unwrap();

        let harness = Arc::new(MockRuntimeHarness::new());
        let id = Uuid::new_v4();
        harness.seed_instance(id, "emulator-5654", 1280, 720);
        let coord = AgentCoordinator::new(
            AgentConfig {
                enabled: true,
                approved_apk_root: Some(apk_root),
                ..Default::default()
            },
            harness,
        );
        let grant = AgentTokenGrant::from_raw_token(
            "app-mgr",
            "tok_app_mgr_12345678",
            [AgentScope::AppManage],
            vec![id],
        );
        coord.register_token("tok_app_mgr_12345678", grant.clone());

        assert!(coord.install_apk(&grant, id, &outside_apk).await.is_err());
        assert!(coord
            .install_apk(&grant, id, std::path::Path::new("../outside.apk"))
            .await
            .is_err());
        assert!(coord.install_apk(&grant, id, &fake_txt).await.is_err());
        assert!(coord.install_apk(&grant, id, &bad_magic).await.is_err());
        assert!(coord.install_apk(&grant, id, &good_apk).await.is_ok());
    }
}
