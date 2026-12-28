//! Standalone loopback HTTP + WebSocket server binary for Aether Agent runtime E2E testing.

use aetherdroid_agent::{
    build_agent_router, AgentConfig, AgentCoordinator, AgentScope, AgentTokenGrant,
};
use aetherdroid_contracts::MockRuntimeHarness;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let enabled = args.iter().any(|a| a == "--enable");
    let demo = args.iter().any(|a| a == "--demo-instance");

    let port: u16 = args
        .windows(2)
        .find(|w| w[0] == "--port")
        .and_then(|w| w[1].parse().ok())
        .unwrap_or(0);
    let token: String = args
        .windows(2)
        .find(|w| w[0] == "--token")
        .map(|w| w[1].clone())
        .unwrap_or_else(|| "aetherdroid_dev_agent_token_0001".into());
    let audit_log = args
        .windows(2)
        .find(|w| w[0] == "--audit-log")
        .map(|w| PathBuf::from(&w[1]));

    let harness = Arc::new(MockRuntimeHarness::new());
    if demo {
        let id = Uuid::parse_str("11111111-2222-3333-4444-555555555555").unwrap();
        harness.seed_instance(id, "emulator-5654", 1280, 720);
    }

    let coord = Arc::new(AgentCoordinator::new(
        AgentConfig {
            enabled,
            audit_log_path: audit_log,
            ..Default::default()
        },
        harness,
    ));
    coord.register_token(
        &token,
        AgentTokenGrant::from_raw_token("server-owner", &token, [AgentScope::Admin], vec![]),
    );

    let app = build_agent_router(coord);
    let listener = TcpListener::bind(("127.0.0.1", port))
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("local_addr");
    println!("AETHER_AGENT_LISTEN=http://{addr}");
    axum::serve(listener, app).await.expect("serve");
}
