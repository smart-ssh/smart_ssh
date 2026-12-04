//! Issue #1632 (Spec 0028, section 10a; Spec 0038, section 2): the MCP extension
//! API for extension crates, re-exported from `mcp-server`. Register
//! implementations of [`McpExtension`] in `Wiring::mcp_extensions`.

pub use mcp_server::{
    fence_server_content, Approval, ApprovalSignal, ApprovedCommand, CallToolResult, ContentBlock,
    LiveOutputChunk, McpCallContext, McpExtension, McpSessionKey, ServerContentKind, Tool,
};
