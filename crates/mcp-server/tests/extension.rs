//! Issue #1632: the MCP extension point over the real HTTP server — extra
//! tools, the handle of an approved command and the session-closed hook.

#![allow(clippy::unwrap_used, reason = "test helpers")]

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use mcp_server::{
    ActionOutcome, Approval, ApprovalSignal, ApprovedCommand, CallToolResult, CommandEnd,
    CommandOutcomeDetails, ContentBlock, ExtensionSet, LiveOutputChunk, LookupError, McpBackend,
    McpCallContext, McpExtension, McpServerConfig, ServerSummary, SharedToken, Tool,
};
use rmcp::model::{CallToolRequestParams, ClientCapabilities, ClientConfig, Implementation};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::ServiceExt;
use ssh_manager_core::profiles::AiAction;
use ssh_manager_core::shared::ServerId;
use tokio::sync::Notify;
use uuid::Uuid;

/// Behaviour is chosen by the proposed command text.
/// `reject`: never approved. `run`: approved, emits one live chunk, then runs
/// until `finish` or the cancel closure is called.
struct Backend {
    finish: Arc<Notify>,
    cancelled: Arc<Notify>,
}

#[async_trait]
impl McpBackend for Backend {
    fn spawn_tool_call(&self, task: ssh_manager_core::ssh::BoxedTask) -> bool {
        tokio::spawn(task);
        true
    }
    async fn list_servers(&self) -> Vec<ServerSummary> {
        Vec::new()
    }
    async fn server_notes(&self, _id: ServerId) -> Result<String, LookupError> {
        Ok(String::new())
    }
    async fn propose_action(
        &self,
        _server_id: ServerId,
        action: AiAction,
        _client_name: Option<String>,
        approved: ApprovalSignal,
    ) -> Result<ActionOutcome, LookupError> {
        match action {
            AiAction::SuggestCommand { command } if command == "reject" => {
                Ok(ActionOutcome::Rejected {
                    reason: "no".into(),
                })
            }
            AiAction::SuggestCommand { .. } => {
                let sink = approved.live_sink();
                let cancelled = self.cancelled.clone();
                approved.approve(Approval::Command {
                    action_id: Uuid::nil(),
                    cancel: Arc::new(move || cancelled.notify_one()),
                });
                tokio::select! {
                    () = self.finish.notified() => {}
                    () = self.cancelled.notified() => {
                        return Ok(ActionOutcome::Approved {
                            details: Some(CommandOutcomeDetails {
                                exit_code: None,
                                end: CommandEnd::Cancelled,
                            }),
                            summary: "cancelled".into(),
                        });
                    }
                }
                sink.send(LiveOutputChunk {
                    stdout: "late".into(),
                    stderr: String::new(),
                    truncated: false,
                });
                Ok(ActionOutcome::Approved {
                    details: None,
                    summary: "finished".into(),
                })
            }
            _ => Ok(ActionOutcome::Approved {
                details: None,
                summary: "other".into(),
            }),
        }
    }
}

#[derive(Default)]
struct Seen {
    approved: Vec<McpCallContext>,
    handle: Option<ApprovedCommand>,
    tool_ctx: Vec<McpCallContext>,
}

struct TestExt {
    seen: Arc<Mutex<Seen>>,
    answer_early: bool,
    tool_names: Vec<&'static str>,
}

#[async_trait]
impl McpExtension for TestExt {
    fn tools(&self) -> Vec<Tool> {
        self.tool_names
            .iter()
            .map(|n| Tool::new(*n, "test tool", serde_json::Map::new()))
            .collect()
    }
    async fn call_tool(
        &self,
        ctx: McpCallContext,
        name: &str,
        _arguments: Option<serde_json::Map<String, serde_json::Value>>,
    ) -> CallToolResult {
        self.seen.lock().unwrap().tool_ctx.push(ctx);
        CallToolResult::success(vec![ContentBlock::text(format!("ext:{name}"))])
    }
    async fn on_command_approved(
        &self,
        ctx: McpCallContext,
        command: ApprovedCommand,
    ) -> Option<CallToolResult> {
        let mut seen = self.seen.lock().unwrap();
        seen.approved.push(ctx);
        seen.handle = Some(command);
        self.answer_early
            .then(|| CallToolResult::success(vec![ContentBlock::text("early")]))
    }
}

type Client = rmcp::service::RunningService<rmcp::RoleClient, ClientConfig>;

async fn start(
    ext: TestExt,
) -> (
    mcp_server::McpServerHandle,
    Client,
    Arc<Notify>,
    Arc<Mutex<Seen>>,
) {
    let seen = ext.seen.clone();
    let finish = Arc::new(Notify::new());
    let backend = Backend {
        finish: finish.clone(),
        cancelled: Arc::new(Notify::new()),
    };
    let config = McpServerConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        confirm_timeout: Duration::from_secs(30),
    };
    let handle = mcp_server::serve_with_extensions(
        config,
        Arc::new(backend),
        SharedToken::new("t"),
        Arc::new(ExtensionSet::new(vec![Arc::new(ext)])),
    )
    .await
    .unwrap();
    let addr: SocketAddr = handle.local_addr;
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(format!("http://{addr}/mcp"))
            .auth_header("t"),
    );
    let client = ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new("  ext-test-client  ", "0.0.1"),
    )
    .serve(transport)
    .await
    .unwrap();
    (handle, client, finish, seen)
}

fn text(result: &rmcp::model::CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text(t) => Some(t.text.clone()),
            _ => None,
        })
        .collect()
}

fn propose(command: &str) -> CallToolRequestParams {
    let args = serde_json::json!({"server_id": Uuid::new_v4().to_string(), "command": command});
    CallToolRequestParams::new("propose_command").with_arguments(args.as_object().unwrap().clone())
}

fn ext(early: bool, names: Vec<&'static str>) -> TestExt {
    TestExt {
        seen: Arc::default(),
        answer_early: early,
        tool_names: names,
    }
}

#[tokio::test]
async fn test_extension_tool_is_listed_after_builtins_and_answers() {
    let (handle, client, _finish, seen) = start(ext(false, vec!["ext_tool"])).await;
    let names: Vec<String> = client
        .list_tools(Default::default())
        .await
        .unwrap()
        .tools
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    assert!(names.contains(&"ext_tool".to_string()), "{names:?}");
    assert!(names.contains(&"propose_command".to_string()));
    let result = client
        .call_tool(CallToolRequestParams::new("ext_tool"))
        .await
        .unwrap();
    assert_eq!(text(&result), "ext:ext_tool");
    // The client name reaches the hook normalized (trimmed).
    let ctx = seen.lock().unwrap().tool_ctx[0].clone();
    assert_eq!(ctx.client_name(), Some("ext-test-client"));
    client.cancel().await.ok();
    handle.shutdown().await;
}

#[tokio::test]
async fn test_extension_tool_named_like_builtin_is_not_offered() {
    let (handle, client, _finish, _seen) =
        start(ext(false, vec!["propose_command", "other_tool"])).await;
    let tools = client.list_tools(Default::default()).await.unwrap().tools;
    let count = tools.iter().filter(|t| t.name == "propose_command").count();
    assert_eq!(count, 1, "the built-in tool stays the only one");
    assert!(tools.iter().any(|t| t.name == "other_tool"));
    // The call still reaches the built-in tool, not the extension.
    let result = client.call_tool(propose("reject")).await.unwrap();
    assert!(text(&result).starts_with("Abgelehnt"));
    client.cancel().await.ok();
    handle.shutdown().await;
}

#[tokio::test]
async fn test_hook_not_called_for_rejected_command() {
    let (handle, client, _finish, seen) = start(ext(true, vec![])).await;
    let result = client.call_tool(propose("reject")).await.unwrap();
    assert!(text(&result).starts_with("Abgelehnt"), "{}", text(&result));
    assert!(seen.lock().unwrap().approved.is_empty());
    client.cancel().await.ok();
    handle.shutdown().await;
}

#[tokio::test]
async fn test_hook_called_once_and_core_waits_when_it_returns_none() {
    let (handle, client, finish, seen) = start(ext(false, vec![])).await;
    let call = tokio::spawn({
        let peer = client.peer().clone();
        async move { peer.call_tool(propose("run")).await }
    });
    // The hook ran (approval happened) while the command is still running.
    let ctx = loop {
        if let Some(ctx) = seen.lock().unwrap().approved.first().cloned() {
            break ctx;
        }
        tokio::task::yield_now().await;
    };
    assert_eq!(ctx.client_name(), Some("ext-test-client"));
    assert!(!call.is_finished(), "core waits for the outcome");
    finish.notify_one();
    let result = call.await.unwrap().unwrap();
    assert_eq!(text(&result), "finished");
    assert_eq!(seen.lock().unwrap().approved.len(), 1);
    client.cancel().await.ok();
    handle.shutdown().await;
}

#[tokio::test]
async fn test_early_answer_while_command_runs_then_outcome_and_live_output() {
    let (handle, client, finish, seen) = start(ext(true, vec![])).await;
    let result = client.call_tool(propose("run")).await.unwrap();
    assert_eq!(text(&result), "early");
    let command = seen.lock().unwrap().handle.clone().unwrap();
    let mut live = command.live_output();
    finish.notify_one();
    let chunk = tokio::time::timeout(Duration::from_secs(10), live.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(chunk.stdout, "late");
    let outcome = tokio::time::timeout(Duration::from_secs(10), command.outcome())
        .await
        .unwrap();
    assert_eq!(text(&outcome), "finished");
    client.cancel().await.ok();
    handle.shutdown().await;
}

#[tokio::test]
async fn test_cancel_through_handle_reaches_the_backend() {
    let (handle, client, _finish, seen) = start(ext(true, vec![])).await;
    client.call_tool(propose("run")).await.unwrap();
    let command = seen.lock().unwrap().handle.clone().unwrap();
    command.cancel();
    let outcome = tokio::time::timeout(Duration::from_secs(10), command.outcome())
        .await
        .unwrap();
    assert_eq!(text(&outcome), "cancelled");
    // Issue #1740: the structured end after the cancel.
    let details = command.outcome_details().await;
    assert_eq!(details.end, CommandEnd::Cancelled);
    assert_eq!(details.exit_code, None);
    client.cancel().await.ok();
    handle.shutdown().await;
}

#[tokio::test]
async fn test_session_closed_reaches_every_extension_with_the_same_key() {
    struct Closed(Arc<Mutex<Vec<McpCallContext>>>);
    #[async_trait]
    impl McpExtension for Closed {
        async fn on_session_closed(&self, ctx: McpCallContext) {
            self.0.lock().unwrap().push(ctx);
        }
    }
    let log = Arc::new(Mutex::new(Vec::new()));
    let set = ExtensionSet::new(vec![
        Arc::new(Closed(log.clone())),
        Arc::new(Closed(log.clone())),
    ]);
    let key = mcp_server::McpSessionKey::new(Some(ServerId::new()), Some("c"));
    let ctx = McpCallContext::new(key.clone(), Some("c".into()));
    set.notify_session_closed(&ctx).await;
    let got = log.lock().unwrap().clone();
    assert_eq!(got.len(), 2);
    assert!(got.iter().all(|c| c.session_key() == &key));
}

/// Issue #1651: every hook panics.
struct Panicker;

#[async_trait]
impl McpExtension for Panicker {
    fn tools(&self) -> Vec<Tool> {
        vec![Tool::new("boom", "panics", serde_json::Map::new())]
    }
    async fn call_tool(
        &self,
        _ctx: McpCallContext,
        _name: &str,
        _arguments: Option<serde_json::Map<String, serde_json::Value>>,
    ) -> CallToolResult {
        panic!("secret-panic-payload");
    }
    async fn on_command_approved(
        &self,
        _ctx: McpCallContext,
        _command: ApprovedCommand,
    ) -> Option<CallToolResult> {
        panic!("secret-panic-payload");
    }
    async fn on_session_closed(&self, _ctx: McpCallContext) {
        panic!("secret-panic-payload");
    }
}

/// Signals that `on_command_approved` was entered, then panics.
struct SignalingPanicker(Arc<Notify>);

#[async_trait]
impl McpExtension for SignalingPanicker {
    async fn on_command_approved(
        &self,
        _ctx: McpCallContext,
        _command: ApprovedCommand,
    ) -> Option<CallToolResult> {
        self.0.notify_one();
        panic!("secret-panic-payload");
    }
}

async fn start_set(set: ExtensionSet) -> (mcp_server::McpServerHandle, Client, Arc<Notify>) {
    let finish = Arc::new(Notify::new());
    let backend = Backend {
        finish: finish.clone(),
        cancelled: Arc::new(Notify::new()),
    };
    let config = McpServerConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        confirm_timeout: Duration::from_secs(30),
    };
    let handle = mcp_server::serve_with_extensions(
        config,
        Arc::new(backend),
        SharedToken::new("t"),
        Arc::new(set),
    )
    .await
    .unwrap();
    let addr: SocketAddr = handle.local_addr;
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(format!("http://{addr}/mcp"))
            .auth_header("t"),
    );
    let client = ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new("ext-test-client", "0.0.1"),
    )
    .serve(transport)
    .await
    .unwrap();
    (handle, client, finish)
}

#[tokio::test]
async fn test_panicking_on_command_approved_still_waits_for_core_outcome() {
    let entered = Arc::new(Notify::new());
    let (handle, client, finish) = start_set(ExtensionSet::new(vec![Arc::new(SignalingPanicker(
        entered.clone(),
    ))]))
    .await;
    let call = tokio::spawn({
        let peer = client.peer().clone();
        async move { peer.call_tool(propose("run")).await }
    });
    // Release the backend only once the panicking hook has actually run.
    tokio::time::timeout(Duration::from_secs(20), entered.notified())
        .await
        .expect("hook was never entered");
    finish.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(20), call)
        .await
        .expect("call hung")
        .unwrap()
        .unwrap();
    assert_eq!(text(&result), "finished");
    client.cancel().await.ok();
    handle.shutdown().await;
}

#[tokio::test]
async fn test_second_extension_is_asked_after_first_panics() {
    let second = ext(true, vec![]);
    let seen = second.seen.clone();
    let set = ExtensionSet::new(vec![Arc::new(Panicker), Arc::new(second)]);
    let (handle, client, _finish) = start_set(set).await;
    let result = client.call_tool(propose("run")).await.unwrap();
    assert_eq!(text(&result), "early");
    assert_eq!(seen.lock().unwrap().approved.len(), 1);
    client.cancel().await.ok();
    handle.shutdown().await;
}

#[tokio::test]
async fn test_panicking_on_session_closed_does_not_stop_next_extension() {
    struct Closed(Arc<Mutex<u32>>);
    #[async_trait]
    impl McpExtension for Closed {
        async fn on_session_closed(&self, _ctx: McpCallContext) {
            *self.0.lock().unwrap() += 1;
        }
    }
    let count = Arc::new(Mutex::new(0));
    let set = ExtensionSet::new(vec![Arc::new(Panicker), Arc::new(Closed(count.clone()))]);
    let key = mcp_server::McpSessionKey::new(Some(ServerId::new()), Some("c"));
    set.notify_session_closed(&McpCallContext::new(key, Some("c".into())))
        .await;
    assert_eq!(*count.lock().unwrap(), 1);
}

#[tokio::test]
async fn test_panicking_extension_tool_returns_error_and_session_stays_usable() {
    let (handle, client, _finish) = start_set(ExtensionSet::new(vec![Arc::new(Panicker)])).await;
    let result = client
        .call_tool(CallToolRequestParams::new("boom"))
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(true));
    assert!(!text(&result).contains("secret-panic-payload"));
    let names: Vec<String> = client
        .list_tools(Default::default())
        .await
        .unwrap()
        .tools
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    assert!(names.contains(&"boom".to_string()) && names.contains(&"propose_command".to_string()));
    let rejected = client.call_tool(propose("reject")).await.unwrap();
    assert!(text(&rejected).starts_with("Abgelehnt"));
    client.cancel().await.ok();
    handle.shutdown().await;
}
