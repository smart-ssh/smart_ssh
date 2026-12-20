//! Issue #1632 (Spec 0028, section 10a; Spec 0038, section 2): the MCP extension
//! API for extension crates, re-exported from `mcp-server`. Register
//! implementations of [`McpExtension`] in `Wiring::mcp_extensions`. The types in
//! the task hook signatures (`answer_as_task`, `task_status`, `cancel_task`) are
//! re-exported too (issue #1742), so an extension crate needs neither
//! `mcp-server` nor `rmcp`.

pub use mcp_server::{
    fence_server_content, Approval, ApprovalSignal, ApprovedCommand, CallToolResult, ContentBlock,
    DetailedTask, LiveOutputChunk, McpCallContext, McpExtension, McpSessionInstance, McpSessionKey,
    PendingCommand, PendingDecision, ServerContentKind, Task, TaskAnswer, TaskPayload, TaskStatus,
    Tool,
};
