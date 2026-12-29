//! Optional **Aether Agent** AI automation & visual workflow subsystem.
//!
//! - **Disabled by default** (`AgentConfig::default().enabled == false`) — zero idle overhead.
//! - Combines `REPlayer`'s strict Observe/DeviceControl concurrency, argv-only command policy,
//!   secret redaction, and JSONL audit ledger with `AndroidBox`'s MCP usability, plus pure-Rust
//!   accessibility XML parsing, visual workflows, crash recovery, REST+WS APIs, and Emergency Stop.

pub mod accessibility;
pub mod mcp;
pub mod policy;
pub mod server;
pub mod workflow;

pub use accessibility::{
    find_nodes_by_resource_id, find_nodes_by_text, format_compact_tree, parse_uiautomator_xml,
};
pub use mcp::{handle_mcp_request, mcp_tool_definitions, McpContext};
pub use policy::{
    ActionAuditEntry, ActionAuditLedger, AgentAccessClass, AgentConfig, AgentError, AgentResult,
    AgentScope, AgentTokenGrant, CommandPolicy, EmergencyStop, SecretGuard,
};
pub use server::build_agent_router;
pub use workflow::{
    AgentCoordinator, AgentEvent, OcrDetection, OcrProvider, ScheduledWorkflow, VlmAnalysis,
    VlmProvider, WorkflowDefinition, WorkflowRunReport, WorkflowStep,
};
