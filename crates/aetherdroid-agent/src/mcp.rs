//! Model Context Protocol (MCP) JSON-RPC 2.0 dispatcher for Aether Agent.
//!
//! Exposes 18 explicit, permission-gated tools over stdio (newline-delimited JSON-RPC 2.0),
//! keeping AI disabled by default and routing every call through `AgentCoordinator`.

use crate::accessibility::format_compact_tree;
use crate::policy::{AgentError, AgentTokenGrant};
use crate::workflow::{AgentBackend, AgentCoordinator, WorkflowDefinition};
use aetherdroid_contracts::{InputCommand, MouseButtonKind, MultiTouchPoint, TouchPhase};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use uuid::Uuid;

pub struct McpContext<B: AgentBackend + 'static> {
    pub coordinator: Arc<AgentCoordinator<B>>,
    pub grant: AgentTokenGrant,
}

/// Canonical tool schema catalog advertised via MCP `tools/list`.
pub fn mcp_tool_definitions() -> Value {
    json!([
        {"name": "list_instances", "description": "Discover running AetherDroid instances and backend handles.", "inputSchema": {"type": "object", "properties": {}}},
        {"name": "list_apps", "description": "List installed Android packages on an instance.", "inputSchema": {"type": "object", "properties": {"instance_id": {"type": "string"}}, "required": ["instance_id"]}},
        {"name": "install_apk", "description": "Install an APK file onto an instance (requires AppManage scope).", "inputSchema": {"type": "object", "properties": {"instance_id": {"type": "string"}, "apk_path": {"type": "string"}}, "required": ["instance_id", "apk_path"]}},
        {"name": "launch_app", "description": "Launch an Android package on an instance.", "inputSchema": {"type": "object", "properties": {"instance_id": {"type": "string"}, "package_name": {"type": "string"}}, "required": ["instance_id", "package_name"]}},
        {"name": "stop_app", "description": "Stop an Android package on an instance.", "inputSchema": {"type": "object", "properties": {"instance_id": {"type": "string"}, "package_name": {"type": "string"}}, "required": ["instance_id", "package_name"]}},
        {"name": "capture_screen", "description": "Capture current screen dimensions, sequence, transport, and metadata.", "inputSchema": {"type": "object", "properties": {"instance_id": {"type": "string"}}, "required": ["instance_id"]}},
        {"name": "read_accessibility_tree", "description": "Inspect permitted Android accessibility nodes with clickable flags and center coordinates.", "inputSchema": {"type": "object", "properties": {"instance_id": {"type": "string"}}, "required": ["instance_id"]}},
        {"name": "tap", "description": "Inject a single touch tap at (x, y).", "inputSchema": {"type": "object", "properties": {"instance_id": {"type": "string"}, "x": {"type": "integer"}, "y": {"type": "integer"}}, "required": ["instance_id", "x", "y"]}},
        {"name": "tap_text", "description": "Locate a UI node by text/content-desc in the accessibility tree and tap its center.", "inputSchema": {"type": "object", "properties": {"instance_id": {"type": "string"}, "text": {"type": "string"}}, "required": ["instance_id", "text"]}},
        {"name": "multi_touch", "description": "Inject a synchronized multi-touch batch.", "inputSchema": {"type": "object", "properties": {"instance_id": {"type": "string"}, "points": {"type": "array"}}, "required": ["instance_id", "points"]}},
        {"name": "swipe", "description": "Inject a swipe gesture from (x1,y1) to (x2,y2).", "inputSchema": {"type": "object", "properties": {"instance_id": {"type": "string"}, "x1": {"type": "integer"}, "y1": {"type": "integer"}, "x2": {"type": "integer"}, "y2": {"type": "integer"}, "duration_ms": {"type": "integer"}}, "required": ["instance_id", "x1", "y1", "x2", "y2"]}},
        {"name": "send_key", "description": "Press and release an Android keycode.", "inputSchema": {"type": "object", "properties": {"instance_id": {"type": "string"}, "keycode": {"type": "integer"}}, "required": ["instance_id", "keycode"]}},
        {"name": "type_text", "description": "Type text into the focused Android field.", "inputSchema": {"type": "object", "properties": {"instance_id": {"type": "string"}, "text": {"type": "string"}}, "required": ["instance_id", "text"]}},
        {"name": "mouse_action", "description": "Inject mouse click or move on an instance.", "inputSchema": {"type": "object", "properties": {"instance_id": {"type": "string"}, "x": {"type": "integer"}, "y": {"type": "integer"}, "button": {"type": "string"}}, "required": ["instance_id", "x", "y"]}},
        {"name": "check_app_health", "description": "Inspect app foreground/background/crashed/ANR state and optionally recover.", "inputSchema": {"type": "object", "properties": {"instance_id": {"type": "string"}, "package_name": {"type": "string"}, "auto_recover": {"type": "boolean"}}, "required": ["instance_id", "package_name"]}},
        {"name": "run_workflow", "description": "Execute a structured visual automation workflow (conditions, loops, recovery).", "inputSchema": {"type": "object", "properties": {"workflow": {"type": "object"}}, "required": ["workflow"]}},
        {"name": "get_performance", "description": "Read CPU, RAM RSS, uptime, and boot state for an instance.", "inputSchema": {"type": "object", "properties": {"instance_id": {"type": "string"}}, "required": ["instance_id"]}},
        {"name": "emergency_stop", "description": "Trigger instance-scoped or global (Admin-only) emergency stop, halting workflows and releasing touches.", "inputSchema": {"type": "object", "properties": {"instance_id": {"type": "string"}}}}
    ])
}

/// Handle a single MCP JSON-RPC 2.0 request object and return the JSON-RPC 2.0 response.
pub async fn handle_mcp_request<B: AgentBackend + 'static>(
    ctx: &McpContext<B>,
    req: &Value,
) -> Value {
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    match method {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": "aetherdroid-agent-mcp",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }
        }),
        "notifications/initialized" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "tools": mcp_tool_definitions() }
        }),
        "tools/call" => {
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match dispatch_tool(ctx, name, &args).await {
                Ok(text) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": text }],
                        "isError": false
                    }
                }),
                Err(err) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": err.to_string() }],
                        "isError": true
                    }
                }),
            }
        }
        other => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("Method not found: {other}") }
        }),
    }
}

fn parse_uuid(args: &Value, key: &str) -> Result<Uuid, AgentError> {
    let raw = args
        .get(key)
        .and_then(|v| v.as_str())
        .ok_or_else(|| AgentError::InvalidInput(format!("missing `{key}`")))?;
    Uuid::parse_str(raw).map_err(|e| AgentError::InvalidInput(format!("invalid UUID `{raw}`: {e}")))
}

async fn dispatch_tool<B: AgentBackend + 'static>(
    ctx: &McpContext<B>,
    name: &str,
    args: &Value,
) -> Result<String, AgentError> {
    let c = &ctx.coordinator;
    let g = &ctx.grant;

    match name {
        "list_instances" => {
            let list = c.list_instances(g).await?;
            Ok(serde_json::to_string_pretty(&list).unwrap_or_default())
        }
        "list_apps" => {
            let id = parse_uuid(args, "instance_id")?;
            let apps = c.list_apps(g, id).await?;
            Ok(serde_json::to_string_pretty(&apps).unwrap_or_default())
        }
        "install_apk" => {
            let id = parse_uuid(args, "instance_id")?;
            let path = args
                .get("apk_path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| AgentError::InvalidInput("missing `apk_path`".into()))?;
            let pkg = c.install_apk(g, id, Path::new(path)).await?;
            Ok(format!("installed `{pkg}`"))
        }
        "launch_app" => {
            let id = parse_uuid(args, "instance_id")?;
            let pkg = args
                .get("package_name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| AgentError::InvalidInput("missing `package_name`".into()))?;
            c.launch_app(g, id, pkg).await?;
            Ok(format!("launched `{pkg}`"))
        }
        "stop_app" => {
            let id = parse_uuid(args, "instance_id")?;
            let pkg = args
                .get("package_name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| AgentError::InvalidInput("missing `package_name`".into()))?;
            c.stop_app(g, id, pkg).await?;
            Ok(format!("stopped `{pkg}`"))
        }
        "capture_screen" => {
            let id = parse_uuid(args, "instance_id")?;
            let frame = c.capture_screen(g, id).await?;
            Ok(json!({
                "width": frame.width,
                "height": frame.height,
                "format": frame.format,
                "sequence": frame.sequence,
                "transport": frame.transport,
                "byte_len": frame.data.len()
            })
            .to_string())
        }
        "read_accessibility_tree" => {
            let id = parse_uuid(args, "instance_id")?;
            let nodes = c.read_accessibility_tree(g, id).await?;
            Ok(format_compact_tree(&nodes))
        }
        "tap" => {
            let id = parse_uuid(args, "instance_id")?;
            let x = args.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let y = args.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            c.send_input(
                g,
                id,
                InputCommand::TouchBatch {
                    points: vec![
                        MultiTouchPoint {
                            pointer_id: 0,
                            x,
                            y,
                            pressure: 255,
                            phase: TouchPhase::Down,
                        },
                        MultiTouchPoint {
                            pointer_id: 0,
                            x,
                            y,
                            pressure: 0,
                            phase: TouchPhase::Up,
                        },
                    ],
                },
            )
            .await?;
            Ok(format!("tapped ({x}, {y})"))
        }
        "tap_text" => {
            let id = parse_uuid(args, "instance_id")?;
            let text = args
                .get("text")
                .and_then(|v| v.as_str())
                .ok_or_else(|| AgentError::InvalidInput("missing `text`".into()))?;
            let (cx, cy) = c.tap_text(g, id, text).await?;
            Ok(format!("tapped `{text}` at ({cx}, {cy})"))
        }
        "multi_touch" => {
            let id = parse_uuid(args, "instance_id")?;
            let points: Vec<MultiTouchPoint> =
                serde_json::from_value(args.get("points").cloned().unwrap_or_else(|| json!([])))
                    .map_err(|e| AgentError::InvalidInput(e.to_string()))?;
            let n = points.len();
            c.send_input(g, id, InputCommand::TouchBatch { points })
                .await?;
            Ok(format!("injected {n} touch points"))
        }
        "swipe" => {
            let id = parse_uuid(args, "instance_id")?;
            let x1 = args.get("x1").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let y1 = args.get("y1").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let x2 = args.get("x2").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let y2 = args.get("y2").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let duration_ms = args
                .get("duration_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(200) as u32;
            c.send_input(
                g,
                id,
                InputCommand::Swipe {
                    x1,
                    y1,
                    x2,
                    y2,
                    duration_ms,
                },
            )
            .await?;
            Ok(format!(
                "swiped ({x1},{y1})->({x2},{y2}) in {duration_ms}ms"
            ))
        }
        "send_key" => {
            let id = parse_uuid(args, "instance_id")?;
            let keycode = args.get("keycode").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            c.press_key(g, id, keycode).await?;
            Ok(format!("sent keycode {keycode}"))
        }
        "type_text" => {
            let id = parse_uuid(args, "instance_id")?;
            let text = args
                .get("text")
                .and_then(|v| v.as_str())
                .ok_or_else(|| AgentError::InvalidInput("missing `text`".into()))?;
            c.send_input(
                g,
                id,
                InputCommand::TypeText {
                    text: text.to_string(),
                },
            )
            .await?;
            Ok(format!("typed {} chars", text.len()))
        }
        "mouse_action" => {
            let id = parse_uuid(args, "instance_id")?;
            let x = args.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let y = args.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let button = match args
                .get("button")
                .and_then(|v| v.as_str())
                .unwrap_or("left")
            {
                "right" => MouseButtonKind::Right,
                "middle" => MouseButtonKind::Middle,
                _ => MouseButtonKind::Left,
            };
            c.mouse_click(g, id, x, y, button).await?;
            Ok(format!("mouse click {button:?} at ({x}, {y})"))
        }
        "check_app_health" => {
            let id = parse_uuid(args, "instance_id")?;
            let pkg = args
                .get("package_name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| AgentError::InvalidInput("missing `package_name`".into()))?;
            let auto_recover = args
                .get("auto_recover")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let mut rep = c.check_app_health(g, id, pkg).await?;
            if auto_recover
                && matches!(
                    rep.status,
                    aetherdroid_contracts::AppHealthStatus::Crashed
                        | aetherdroid_contracts::AppHealthStatus::NotResponding
                )
            {
                rep = c.recover_app(g, id, pkg).await?;
            }
            Ok(serde_json::to_string_pretty(&rep).unwrap_or_default())
        }
        "run_workflow" => {
            let wf: WorkflowDefinition =
                serde_json::from_value(args.get("workflow").cloned().unwrap_or(Value::Null))
                    .map_err(|e| AgentError::InvalidInput(e.to_string()))?;
            let rep = c.run_workflow(g, &wf).await?;
            Ok(serde_json::to_string_pretty(&rep).unwrap_or_default())
        }
        "get_performance" => {
            let id = parse_uuid(args, "instance_id")?;
            let perf = c.get_performance(g, id).await?;
            Ok(serde_json::to_string_pretty(&perf).unwrap_or_default())
        }
        "emergency_stop" => {
            let inst = if args.get("instance_id").is_some() {
                Some(parse_uuid(args, "instance_id")?)
            } else {
                None
            };
            c.trigger_emergency_stop(g, inst).await?;
            Ok("emergency stop activated; active inputs released".into())
        }
        other => Err(AgentError::InvalidInput(format!(
            "unknown MCP tool `{other}`"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::{AgentConfig, AgentScope};
    use aetherdroid_contracts::{AppHealthStatus, MockRuntimeHarness};

    #[tokio::test]
    async fn mcp_lifecycle_enforces_opt_in_scopes_accessibility_and_emergency_stop() {
        let harness = Arc::new(MockRuntimeHarness::new());
        let id = Uuid::new_v4();
        harness.seed_instance(id, "emulator-5554", 1280, 720);
        harness.set_app_health(id, "com.example.game", AppHealthStatus::Crashed);

        // Disabled by default -> tool calls rejected cleanly
        let coord = Arc::new(AgentCoordinator::new(
            AgentConfig::default(),
            harness.clone(),
        ));
        let grant = AgentTokenGrant::from_raw_token(
            "local-mcp",
            "tok_mcp_12345678",
            [
                AgentScope::Observe,
                AgentScope::Input,
                AgentScope::AppManage,
                AgentScope::AutomationRun,
            ],
            vec![],
        );
        coord.register_token("tok_mcp_12345678", grant.clone());
        let ctx = McpContext {
            coordinator: coord.clone(),
            grant,
        };

        let init =
            handle_mcp_request(&ctx, &json!({"jsonrpc":"2.0","id":1,"method":"initialize"})).await;
        assert_eq!(
            init["result"]["serverInfo"]["name"],
            "aetherdroid-agent-mcp"
        );

        let tools =
            handle_mcp_request(&ctx, &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})).await;
        assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 18);

        let blocked = handle_mcp_request(
            &ctx,
            &json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_instances","arguments":{}}}),
        )
        .await;
        assert_eq!(blocked["result"]["isError"], true);

        // Explicitly opt in -> tools succeed
        coord.set_enabled(true);

        let tree = handle_mcp_request(
            &ctx,
            &json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"read_accessibility_tree","arguments":{"instance_id":id.to_string()}}}),
        )
        .await;
        assert_eq!(tree["result"]["isError"], false);
        assert!(tree["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Play Game"));

        let tap = handle_mcp_request(
            &ctx,
            &json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"tap_text","arguments":{"instance_id":id.to_string(),"text":"Play Game"}}}),
        )
        .await;
        assert_eq!(tap["result"]["isError"], false);

        // Auto-recover crashed app
        let heal = handle_mcp_request(
            &ctx,
            &json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"check_app_health","arguments":{"instance_id":id.to_string(),"package_name":"com.example.game","auto_recover":true}}}),
        )
        .await;
        assert_eq!(heal["result"]["isError"], false);
        assert!(heal["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("running_foreground"));

        // Non-admin token MUST be denied global emergency stop, while instance-scoped stop succeeds
        let denied_global = handle_mcp_request(
            &ctx,
            &json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"emergency_stop","arguments":{}}}),
        )
        .await;
        assert_eq!(denied_global["result"]["isError"], true);

        // Arbitrary host APK path MUST be denied when approved_apk_root is unset (P0-03)
        let denied_apk = handle_mcp_request(
            &ctx,
            &json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"install_apk","arguments":{"instance_id":id.to_string(),"apk_path":"C:\\Windows\\System32\\cmd.exe"}}}),
        )
        .await;
        assert_eq!(denied_apk["result"]["isError"], true);

        // Instance-scoped emergency stop halts further calls for that instance immediately
        let stop = handle_mcp_request(
            &ctx,
            &json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"emergency_stop","arguments":{"instance_id":id.to_string()}}}),
        )
        .await;
        assert_eq!(stop["result"]["isError"], false);

        let after_stop = handle_mcp_request(
            &ctx,
            &json!({"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"tap","arguments":{"instance_id":id.to_string(),"x":10,"y":20}}}),
        )
        .await;
        assert_eq!(after_stop["result"]["isError"], true);
    }
}
