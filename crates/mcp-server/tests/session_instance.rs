//! Issue #2224: every hook of one opened MCP session carries the same
//! `McpSessionInstance`; a reopened session of the same key differs.

#![allow(clippy::unwrap_used, reason = "test helpers")]

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use mcp_server::{
    ActionOutcome, Approval, ApprovalSignal, ApprovedCommand, CallToolResult, ContentBlock,
    ExtensionSet, LookupError, McpBackend, McpCallContext, McpExtension, McpServerConfig,
    McpSessionInstance, ServerSummary, SharedToken, Tool,
};
use rmcp::model::{CallToolRequestParams, ClientCapabilities, ClientConfig, Implementation};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::ServiceExt;
use ssh_manager_core::profiles::AiAction;
use ssh_manager_core::shared::ServerId;
use tokio::sync::Notify;
use uuid::Uuid;

/// Stands for the app's session registry: `current` is the id of the opened
/// session a new call is attached to; the test "closes and reopens" by
/// changing it. A command approves at once and runs until `finish`.
struct Backend {
    current: Arc<AtomicU64>,
    finish: Arc<Notify>,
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
        _action: AiAction,
        _client_name: Option<String>,
        approved: ApprovalSignal,
    ) -> Result<ActionOutcome, LookupError> {
        let id = u128::from(self.current.load(Ordering::SeqCst));
        approved.session_acquired(McpSessionInstance::new(id), || true);
        approved.approve(Approval::Command {
            action_id: Uuid::nil(),
            cancel: Arc::new(|| {}),
        });
        self.finish.notified().await;
        Ok(ActionOutcome::Approved {
            details: None,
            summary: "finished".into(),
        })
    }
}

#[derive(Default)]
struct Seen {
    approved: Vec<McpCallContext>,
    tool: Vec<McpCallContext>,
    closed: Vec<McpCallContext>,
}

struct Ext(Arc<Mutex<Seen>>);

#[async_trait]
impl McpExtension for Ext {
    fn tools(&self) -> Vec<Tool> {
        vec![Tool::new("ext_tool", "test tool", serde_json::Map::new())]
    }
    async fn call_tool(
        &self,
        ctx: McpCallContext,
        _name: &str,
        _arguments: Option<serde_json::Map<String, serde_json::Value>>,
    ) -> CallToolResult {
        self.0.lock().unwrap().tool.push(ctx);
        CallToolResult::success(vec![ContentBlock::text("ok")])
    }
    async fn on_command_approved(
        &self,
        ctx: McpCallContext,
        _command: ApprovedCommand,
    ) -> Option<CallToolResult> {
        self.0.lock().unwrap().approved.push(ctx);
        None
    }
    async fn on_session_closed(&self, ctx: McpCallContext) {
        self.0.lock().unwrap().closed.push(ctx);
    }
}

type Client = rmcp::service::RunningService<rmcp::RoleClient, ClientConfig>;

async fn start() -> (
    mcp_server::McpServerHandle,
    Client,
    Arc<ExtensionSet>,
    Arc<AtomicU64>,
    Arc<Notify>,
    Arc<Mutex<Seen>>,
) {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let current = Arc::new(AtomicU64::new(1));
    let finish = Arc::new(Notify::new());
    let set = Arc::new(ExtensionSet::new(vec![Arc::new(Ext(seen.clone()))]));
    let handle = mcp_server::serve_with_extensions(
        McpServerConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            confirm_timeout: Duration::from_secs(30),
        },
        Arc::new(Backend {
            current: current.clone(),
            finish: finish.clone(),
        }),
        SharedToken::new("t"),
        set.clone(),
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
        Implementation::new("instance-test-client", "0.0.1"),
    )
    .serve(transport)
    .await
    .unwrap();
    (handle, client, set, current, finish, seen)
}

fn propose() -> CallToolRequestParams {
    // One fixed server, so the keys of all calls are equal.
    let args = serde_json::json!({"server_id": Uuid::from_u128(5).to_string(), "command": "run"});
    CallToolRequestParams::new("propose_command").with_arguments(args.as_object().unwrap().clone())
}

async fn wait_for_approvals(seen: &Arc<Mutex<Seen>>, n: usize) {
    for _ in 0..500 {
        if seen.lock().unwrap().approved.len() >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("hook not called {n} times");
}

#[tokio::test]
async fn test_calls_and_close_of_one_session_share_the_instance() {
    let (handle, client, set, _current, finish, seen) = start().await;
    let c1 = client.peer().clone();
    let first = tokio::spawn(async move { c1.call_tool(propose()).await });
    wait_for_approvals(&seen, 1).await;
    let c2 = client.peer().clone();
    let second = tokio::spawn(async move { c2.call_tool(propose()).await });
    wait_for_approvals(&seen, 2).await;
    let ctx = seen.lock().unwrap().approved[0].clone();
    set.notify_session_closed(&ctx).await;
    finish.notify_waiters();
    first.await.unwrap().unwrap();
    second.await.unwrap().unwrap();

    {
        let seen = seen.lock().unwrap();
        let instance = seen.approved[0].session_instance();
        assert_eq!(instance, Some(McpSessionInstance::new(1)));
        assert_eq!(seen.approved[1].session_instance(), instance);
        assert_eq!(seen.closed[0].session_instance(), instance);
    }
    client.cancel().await.ok();
    handle.shutdown().await;
}

#[tokio::test]
async fn test_reopened_session_has_equal_key_but_other_instance_and_old_call_keeps_its_own() {
    let (handle, client, set, current, finish, seen) = start().await;
    let c1 = client.peer().clone();
    let old = tokio::spawn(async move { c1.call_tool(propose()).await });
    wait_for_approvals(&seen, 1).await;
    // The session closes and the same client opens a new one.
    let old_ctx = seen.lock().unwrap().approved[0].clone();
    set.notify_session_closed(&old_ctx).await;
    current.store(2, Ordering::SeqCst);
    let c2 = client.peer().clone();
    let new = tokio::spawn(async move { c2.call_tool(propose()).await });
    wait_for_approvals(&seen, 2).await;
    // The first command finishes only now; its context was fixed at its
    // approval and is not the new session's.
    finish.notify_waiters();
    old.await.unwrap().unwrap();
    new.await.unwrap().unwrap();

    {
        let seen = seen.lock().unwrap();
        let (a, b) = (&seen.approved[0], &seen.approved[1]);
        assert_eq!(a.session_key(), b.session_key());
        assert_eq!(a.session_instance(), Some(McpSessionInstance::new(1)));
        assert_eq!(b.session_instance(), Some(McpSessionInstance::new(2)));
        assert_ne!(a.session_instance(), b.session_instance());
    }
    client.cancel().await.ok();
    handle.shutdown().await;
}

#[tokio::test]
async fn test_call_without_a_server_has_no_instance() {
    let (handle, client, _set, _current, _finish, seen) = start().await;
    client
        .call_tool(CallToolRequestParams::new("ext_tool"))
        .await
        .unwrap();
    assert_eq!(seen.lock().unwrap().tool[0].session_instance(), None);
    client.cancel().await.ok();
    handle.shutdown().await;
}

#[test]
fn test_instance_debug_does_not_print_the_id() {
    let text = format!("{:?}", McpSessionInstance::new(0xdead_beef_1234));
    assert!(!text.contains("1234") && !text.contains("dead"), "{text}");
}
