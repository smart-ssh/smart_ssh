//! MCP-Server-Integration, Free-Tier (Spec 0028, Abschnitt 2). Exponiert
//! kontrollierten Zugriff auf Smart-SSH-Server als MCP-Tools über einen
//! lokalen HTTP-Server (Streamable HTTP, Spec 0028 Abschnitt 8).
//!
//! Diese Crate enthält **keine** eigene Ausführungslogik — sie übersetzt
//! MCP-Tool-Calls in `AiAction`-Werte und reicht sie über den [`McpBackend`]
//! -Trait an eine externe Implementierung weiter (in der laufenden App:
//! `crates/app-shell`, das direkt `orchestration::handle_action_proposed`
//! aufruft). Siehe [`backend`] für die Begründung der Abhängigkeitsrichtung.

mod auth;
mod backend;
mod config;
mod extension;
/// Spec 0094, §7: Mitschnitt der `tracing`-Ereignisse für T7/T9. Bis dahin
/// gab es in dieser Crate keine Aufzeichnung.
#[cfg(test)]
mod test_support;
mod tool_server;

pub use auth::SharedToken;
pub use backend::{ActionOutcome, LookupError, McpBackend, ServerSummary};
pub use config::{
    serve, serve_with_extensions, serve_with_limits, ListenerLimits, McpServerConfig,
    McpServerHandle, DEFAULT_CONFIRM_TIMEOUT, DEFAULT_PORT,
};
pub use extension::{
    fence_server_content, Approval, ApprovalSignal, ApprovedCommand, CancelFn, ExtensionSet,
    LiveOutputChunk, LiveOutputSink, McpCallContext, McpExtension, McpSessionInstance,
    McpSessionKey, PendingCommand, PendingDecision, ServerContentKind, TaskAnswer,
};
/// Types of the extension API (`McpExtension::tools`, results), so extension
/// crates need no `rmcp` dependency of their own.
pub use rmcp::model::{
    CallToolResult, ContentBlock, DetailedTask, Task, TaskPayload, TaskStatus, Tool,
};
pub use tool_server::SmartSshMcpServer;
