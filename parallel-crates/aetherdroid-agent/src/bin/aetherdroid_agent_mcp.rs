//! Standalone stdio MCP JSON-RPC 2.0 server binary for Aether Agent.

use aetherdroid_agent::{
    handle_mcp_request, AgentConfig, AgentCoordinator, AgentScope, AgentTokenGrant, McpContext,
};
use aetherdroid_contracts::MockRuntimeHarness;
use std::io::{self, BufRead, Write};
use std::sync::Arc;
use uuid::Uuid;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let enabled = args.iter().any(|a| a == "--enable");
    let demo = args.iter().any(|a| a == "--demo-instance");

    let harness = Arc::new(MockRuntimeHarness::new());
    if demo {
        let id = Uuid::parse_str("11111111-2222-3333-4444-555555555555").unwrap();
        harness.seed_instance(id, "emulator-5654", 1280, 720);
    }

    let coord = Arc::new(AgentCoordinator::new(
        AgentConfig {
            enabled,
            ..Default::default()
        },
        harness,
    ));
    let grant = AgentTokenGrant::from_raw_token(
        "stdio-mcp",
        "stdio_session_token_local",
        [
            AgentScope::Observe,
            AgentScope::Input,
            AgentScope::AppManage,
            AgentScope::AutomationRun,
        ],
        vec![],
    );
    coord.register_token("stdio_session_token_local", grant.clone());
    let ctx = McpContext {
        coordinator: coord,
        grant,
    };

    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: serde_json::Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                let _ = writeln!(stdout, "{err}");
                let _ = stdout.flush();
                continue;
            }
        };
        let resp = handle_mcp_request(&ctx, &req).await;
        let _ = writeln!(stdout, "{resp}");
        let _ = stdout.flush();
    }
}
