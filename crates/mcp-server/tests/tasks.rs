//! Issue #1633: the MCP tasks extension (revision 2026-07-28) over the real
//! HTTP server — an extension answering `propose_command` as a task, and
//! `tasks/get` / `tasks/cancel` routed to it.

#![allow(clippy::unwrap_used, reason = "test helpers")]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use mcp_server::{
    ActionOutcome, Approval, ApprovalSignal, CallToolResult, ContentBlock, ExtensionSet,
    LookupError, McpBackend, McpCallContext, McpExtension, McpServerConfig, McpSessionInstance,
    PendingCommand, PendingDecision, ServerSummary, SharedToken, TaskAnswer,
};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CancelTaskParams, ClientCapabilities, ClientConfig,
    DetailedTask, GetTaskParams, Implementation, ProtocolVersion, Task, TaskPayload, TaskStatus,
};
use rmcp::service::{ClientLifecycleMode, ClientServiceExt};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::ServiceExt;
use ssh_manager_core::profiles::AiAction;
use ssh_manager_core::shared::ServerId;
use tokio::sync::Notify;
use uuid::Uuid;

/// `reject`: refused. `fail`: approved, execution fails. `run`: approved,
/// runs until `finish`.
/// `deny`: blocked by the filter. `gated`: approved once `gate` is released.
struct Backend {
    finish: Arc<Notify>,
    gate: Arc<Notify>,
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
        // Like the app: the session is acquired before anything is decided
        // (except for a call that never gets one).
        if !matches!(&action, AiAction::SuggestCommand { command } if command == "no-session") {
            // "closed-session": the session closed before the call registered it.
            let open = !matches!(&action, AiAction::SuggestCommand { command } if command == "closed-session");
            approved.session_acquired(McpSessionInstance::new(7), || open);
        }
        match action {
            AiAction::SuggestCommand { command } if command == "no-session" => {
                // Held like a connect that does not end; `approved` stays alive.
                self.finish.notified().await;
                drop(approved);
                Err(LookupError::UnknownServer)
            }
            AiAction::SuggestCommand { command } if command == "reject" => {
                Ok(ActionOutcome::Rejected {
                    reason: "no".into(),
                })
            }
            AiAction::SuggestCommand { command } if command == "deny" => {
                Ok(ActionOutcome::Denied {
                    reason: "blocked".into(),
                })
            }
            AiAction::SuggestCommand { command }
                if command == "gated" || command == "closed-session" =>
            {
                self.gate.notified().await;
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
            AiAction::SuggestCommand { command } if command == "fail" => {
                Ok(ActionOutcome::Failed {
                    details: None,
                    message: "broke".into(),
                })
            }
            AiAction::SuggestCommand { .. } => {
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
            _ => Ok(ActionOutcome::Approved {
                details: None,
                summary: "other".into(),
            }),
        }
    }
}

#[derive(Default)]
struct State {
    /// task id → how the pending command was decided.
    decided: HashMap<String, &'static str>,
    cancelled: Vec<String>,
    answer_ctx: Vec<McpCallContext>,
    status_ctx: Vec<McpCallContext>,
    answered_calls: usize,
    /// The ids the extension chose, in answer order (issue #1722: the client
    /// sees the core's id instead).
    issued: Vec<String>,
    /// The ids the hooks `task_status` / `cancel_task` were called with.
    hook_ids: Vec<String>,
}

fn decided(state: &Mutex<State>, id: &str) -> bool {
    state.lock().unwrap().decided.contains_key(id)
}

fn decided_label(state: &Mutex<State>) -> &'static str {
    let id = own_id(state);
    state.lock().unwrap().decided[&id]
}

/// The extension's own id of the latest task it answered.
fn own_id(state: &Mutex<State>) -> String {
    state.lock().unwrap().issued.last().unwrap().clone()
}

struct TaskExt {
    state: Arc<Mutex<State>>,
    answer: bool,
    /// Issue #1659: the hook panics (after recording the call).
    panic_answer: bool,
    panic_status: bool,
    panic_cancel: bool,
    /// Issue #2281: the answer waits until the test releases it.
    answer_gate: Option<Arc<Notify>>,
}

#[async_trait]
impl McpExtension for TaskExt {
    async fn answer_as_task(
        &self,
        ctx: McpCallContext,
        pending: PendingCommand,
    ) -> Option<TaskAnswer> {
        {
            let mut st = self.state.lock().unwrap();
            st.answered_calls += 1;
            st.answer_ctx.push(ctx);
        }
        if let Some(gate) = &self.answer_gate {
            gate.notified().await;
        }
        if self.panic_answer {
            panic!("secret-panic-payload");
        }
        if !self.answer {
            return None;
        }
        let id = Uuid::new_v4().to_string();
        self.state.lock().unwrap().issued.push(id.clone());
        let state = self.state.clone();
        let task_id = id.clone();
        tokio::spawn(async move {
            let label = match pending.decision().await {
                PendingDecision::Approved(_) => "approved",
                PendingDecision::Rejected { .. } => "rejected",
                PendingDecision::Denied { .. } => "denied",
                PendingDecision::Failed { .. } => "failed",
                PendingDecision::Completed(_) => "completed",
            };
            state.lock().unwrap().decided.insert(task_id, label);
        });
        Some(TaskAnswer::new(
            Task::new(
                id,
                TaskStatus::Working,
                "2026-07-28T00:00:00Z",
                "2026-07-28T00:00:00Z",
            )
            .with_ttl_ms(60_000),
        ))
    }

    async fn task_status(&self, ctx: McpCallContext, task_id: &str) -> Option<DetailedTask> {
        if self.panic_status {
            panic!("secret-panic-payload");
        }
        let mut st = self.state.lock().unwrap();
        st.status_ctx.push(ctx);
        st.hook_ids.push(task_id.to_string());
        let task = Task::new(
            task_id,
            TaskStatus::Working,
            "2026-07-28T00:00:00Z",
            "2026-07-28T00:00:01Z",
        );
        let payload = match st.decided.get(task_id) {
            Some(&"rejected") | Some(&"denied") | Some(&"failed") => TaskPayload::Failed {
                error: serde_json::Map::new(),
            },
            _ if st.cancelled.iter().any(|c| c == task_id) => TaskPayload::Cancelled,
            _ => TaskPayload::Working,
        };
        Some(DetailedTask::new(task, payload))
    }

    async fn cancel_task(&self, _ctx: McpCallContext, task_id: &str) -> bool {
        if self.panic_cancel {
            panic!("secret-panic-payload");
        }
        let mut st = self.state.lock().unwrap();
        st.hook_ids.push(task_id.to_string());
        st.cancelled.push(task_id.to_string());
        true
    }
}

type Client = rmcp::service::RunningService<rmcp::RoleClient, ClientConfig>;

async fn start_server(
    ext: Option<TaskExt>,
) -> (mcp_server::McpServerHandle, SocketAddr, Arc<Notify>) {
    let (handle, addr, finish, _gate) =
        start_server_with(ext.into_iter().collect(), Duration::from_secs(30)).await;
    (handle, addr, finish)
}

async fn start_server_with(
    exts: Vec<TaskExt>,
    confirm_timeout: Duration,
) -> (
    mcp_server::McpServerHandle,
    SocketAddr,
    Arc<Notify>,
    Arc<Notify>,
) {
    let (handle, addr, finish, gate, _set) = start_server_set(exts, confirm_timeout).await;
    (handle, addr, finish, gate)
}

async fn start_server_set(
    exts: Vec<TaskExt>,
    confirm_timeout: Duration,
) -> (
    mcp_server::McpServerHandle,
    SocketAddr,
    Arc<Notify>,
    Arc<Notify>,
    Arc<ExtensionSet>,
) {
    let finish = Arc::new(Notify::new());
    let gate = Arc::new(Notify::new());
    let set = Arc::new(ExtensionSet::new(
        exts.into_iter()
            .map(|e| Arc::new(e) as Arc<dyn McpExtension>)
            .collect(),
    ));
    let handle = mcp_server::serve_with_extensions(
        McpServerConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            confirm_timeout,
        },
        Arc::new(Backend {
            finish: finish.clone(),
            gate: gate.clone(),
        }),
        SharedToken::new("t"),
        set.clone(),
    )
    .await
    .unwrap();
    let addr = handle.local_addr;
    (handle, addr, finish, gate, set)
}

async fn connect(addr: SocketAddr, version: Option<ProtocolVersion>, tasks: bool) -> Client {
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(format!("http://{addr}/mcp"))
            .auth_header("t"),
    );
    let caps = if tasks {
        ClientCapabilities::builder().enable_tasks().build()
    } else {
        ClientCapabilities::default()
    };
    let config = ClientConfig::new(caps, Implementation::new("tasks-test-client", "0.0.1"));
    serve_as(config, transport, version).await
}

/// `Some(2026-07-28)` uses `server/discover` with per-request metadata (no
/// handshake); anything else the `initialize` handshake.
async fn serve_as(
    config: ClientConfig,
    transport: StreamableHttpClientTransport<reqwest::Client>,
    version: Option<ProtocolVersion>,
) -> Client {
    match version {
        Some(v) if !v.has_initialize() => config
            .serve_with_lifecycle(
                transport,
                ClientLifecycleMode::Discover {
                    preferred_versions: vec![v],
                },
            )
            .await
            .unwrap(),
        Some(v) => config
            .with_protocol_version(v)
            .serve(transport)
            .await
            .unwrap(),
        None => config.serve(transport).await.unwrap(),
    }
}

fn propose(command: &str) -> CallToolRequestParams {
    let args = serde_json::json!({"server_id": Uuid::new_v4().to_string(), "command": command});
    CallToolRequestParams::new("propose_command").with_arguments(args.as_object().unwrap().clone())
}

fn text(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text(t) => Some(t.text.clone()),
            _ => None,
        })
        .collect()
}

fn ext(answer: bool) -> (TaskExt, Arc<Mutex<State>>) {
    let state = Arc::new(Mutex::new(State::default()));
    (
        TaskExt {
            state: state.clone(),
            answer,
            panic_answer: false,
            panic_status: false,
            panic_cancel: false,
            answer_gate: None,
        },
        state,
    )
}

async fn task_of(client: &Client, command: &str) -> Task {
    match client.call_tool_once(propose(command)).await.unwrap() {
        CallToolResponse::Task(created) => created.task,
        other => panic!("expected a task, got {other:?}"),
    }
}

async fn wait_status(client: &Client, id: &str, want: TaskStatus) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let got = client.get_task(GetTaskParams::new(id)).await.unwrap();
            if got.task.status() == want {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("task status not reached");
}

#[tokio::test]
async fn test_task_answer_comes_before_the_decision_and_get_and_cancel_reach_the_extension() {
    let (e, state) = ext(true);
    let (handle, addr, finish) = start_server(Some(e)).await;
    for version in [Some(ProtocolVersion::V_2026_07_28), None] {
        let client = connect(addr, version, true).await;
        // The command is never decided here: the answer is a task at once.
        let task = task_of(&client, "run").await;
        assert_eq!(task.status, TaskStatus::Working);
        assert!(state
            .lock()
            .unwrap()
            .answer_ctx
            .last()
            .unwrap()
            .tasks_announced());
        let got = client
            .get_task(GetTaskParams::new(&task.task_id))
            .await
            .unwrap();
        assert_eq!(got.task.status(), TaskStatus::Working);
        assert_eq!(
            state
                .lock()
                .unwrap()
                .status_ctx
                .last()
                .unwrap()
                .client_name(),
            Some("tasks-test-client")
        );
        client
            .cancel_task(CancelTaskParams::new(&task.task_id))
            .await
            .unwrap();
        wait_status(&client, &task.task_id, TaskStatus::Cancelled).await;
        client.cancel().await.ok();
    }
    finish.notify_waiters();
    handle.shutdown().await;
}

#[tokio::test]
async fn test_rejected_and_failed_commands_resolve_the_pending_command() {
    let (e, state) = ext(true);
    let (handle, addr, _finish) = start_server(Some(e)).await;
    let client = connect(addr, Some(ProtocolVersion::V_2026_07_28), true).await;
    for (command, label) in [
        ("reject", "rejected"),
        ("deny", "denied"),
        ("fail", "failed"),
    ] {
        let task = task_of(&client, command).await;
        wait_status(&client, &task.task_id, TaskStatus::Failed).await;
        assert_eq!(decided_label(&state), label);
    }
    client.cancel().await.ok();
    handle.shutdown().await;
}

#[tokio::test]
async fn test_approval_resolves_the_pending_command_as_approved() {
    let (e, state) = ext(true);
    let (handle, addr, finish) = start_server(Some(e)).await;
    let client = connect(addr, Some(ProtocolVersion::V_2026_07_28), true).await;
    task_of(&client, "run").await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while !decided(&state, &own_id(&state)) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(decided_label(&state), "approved");
    finish.notify_waiters();
    client.cancel().await.ok();
    handle.shutdown().await;
}

#[tokio::test]
async fn test_without_tasks_announcement_the_hook_is_not_called_and_the_call_is_unchanged() {
    let (e, state) = ext(true);
    let (handle, addr, _finish) = start_server(Some(e)).await;
    for version in [Some(ProtocolVersion::V_2026_07_28), None] {
        let client = connect(addr, version, false).await;
        let result = client.call_tool(propose("reject")).await.unwrap();
        assert!(text(&result).starts_with("Abgelehnt"), "{}", text(&result));
        client.cancel().await.ok();
    }
    assert_eq!(state.lock().unwrap().answered_calls, 0);
    handle.shutdown().await;
}

#[tokio::test]
async fn test_extension_returning_none_leaves_the_call_unchanged() {
    let (e, state) = ext(false);
    let (handle, addr, _finish) = start_server(Some(e)).await;
    let client = connect(addr, Some(ProtocolVersion::V_2026_07_28), true).await;
    let result = client.call_tool(propose("reject")).await.unwrap();
    assert!(text(&result).starts_with("Abgelehnt"), "{}", text(&result));
    assert_eq!(state.lock().unwrap().answered_calls, 1);
    client.cancel().await.ok();
    handle.shutdown().await;
}

#[tokio::test]
async fn test_task_id_of_another_client_session_is_not_found() {
    let (e, _state) = ext(true);
    let (handle, addr, finish) = start_server(Some(e)).await;
    let owner = connect(addr, Some(ProtocolVersion::V_2026_07_28), true).await;
    let task = task_of(&owner, "run").await;

    // Another client (other name) must not see or cancel the task.
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(format!("http://{addr}/mcp"))
            .auth_header("t"),
    );
    let other = serve_as(
        ClientConfig::new(
            ClientCapabilities::builder().enable_tasks().build(),
            Implementation::new("someone-else", "0.0.1"),
        ),
        transport,
        Some(ProtocolVersion::V_2026_07_28),
    )
    .await;
    assert!(other
        .get_task(GetTaskParams::new(&task.task_id))
        .await
        .is_err());
    assert!(other
        .cancel_task(CancelTaskParams::new(&task.task_id))
        .await
        .is_err());
    assert!(other.get_task(GetTaskParams::new("unknown")).await.is_err());
    // The owner still sees it, and it was not cancelled.
    let got = owner
        .get_task(GetTaskParams::new(&task.task_id))
        .await
        .unwrap();
    assert_eq!(got.task.status(), TaskStatus::Working);
    finish.notify_waiters();
    owner.cancel().await.ok();
    other.cancel().await.ok();
    handle.shutdown().await;
}

/// Issue #2224: while no session is acquired no task is offered, and the
/// confirmation timeout still ends the call.
#[tokio::test]
async fn test_call_without_a_session_times_out_and_is_not_a_task() {
    let (e, state) = ext(true);
    let (handle, addr, finish, _gate) =
        start_server_with(vec![e], Duration::from_millis(200)).await;
    let client = connect(addr, Some(ProtocolVersion::V_2026_07_28), true).await;
    let started = std::time::Instant::now();
    let result = client.call_tool(propose("no-session")).await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(result.is_error.unwrap_or(false), "{}", text(&result));
    assert_eq!(state.lock().unwrap().answered_calls, 0);
    finish.notify_waiters();
    client.cancel().await.ok();
    handle.shutdown().await;
}

/// Issue #2224: the task answer and `tasks/get` carry the instance of the
/// session the call ran in, also while the command is not decided yet.
#[tokio::test]
async fn test_task_hooks_carry_the_session_instance() {
    let (e, state) = ext(true);
    let (handle, addr, finish) = start_server(Some(e)).await;
    let client = connect(addr, Some(ProtocolVersion::V_2026_07_28), true).await;
    let task = task_of(&client, "run").await;
    client
        .get_task(GetTaskParams::new(&task.task_id))
        .await
        .unwrap();
    {
        let st = state.lock().unwrap();
        let answered = st.answer_ctx.last().unwrap().session_instance();
        assert_eq!(answered, Some(McpSessionInstance::new(7)));
        assert_eq!(st.status_ctx.last().unwrap().session_instance(), answered);
    }
    finish.notify_waiters();
    client.cancel().await.ok();
    handle.shutdown().await;
}

/// Issue #1660: once the MCP session has closed, the task is gone: not-found
/// (-32602 for 2026-07-28 peers) and the extension is not asked.
#[tokio::test]
async fn test_task_of_a_closed_session_is_not_found_and_the_extension_is_not_called() {
    let (e, state) = ext(true);
    let (handle, addr, finish, _gate, set) =
        start_server_set(vec![e], Duration::from_secs(30)).await;
    let client = connect(addr, Some(ProtocolVersion::V_2026_07_28), true).await;
    let task = task_of(&client, "run").await;
    client
        .get_task(GetTaskParams::new(&task.task_id))
        .await
        .unwrap();
    let before = state.lock().unwrap().status_ctx.len();
    let key = {
        let st = state.lock().unwrap();
        st.answer_ctx.last().unwrap().clone()
    };
    set.notify_session_closed(&key).await;

    let err = client
        .get_task(GetTaskParams::new(&task.task_id))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("-32602"), "{err}");
    let err = client
        .cancel_task(CancelTaskParams::new(&task.task_id))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("-32602"), "{err}");
    {
        let st = state.lock().unwrap();
        assert_eq!(st.status_ctx.len(), before);
        assert!(st.cancelled.is_empty());
    }
    finish.notify_waiters();
    client.cancel().await.ok();
    handle.shutdown().await;
}

/// Issue #2281: through the real tool-call path, a task the extension offers
/// after the session of the call closed is not given to the client, however
/// many other sessions closed meanwhile; the call goes on as without tasks.
#[tokio::test]
async fn test_task_offered_after_the_session_closed_is_not_given_to_the_client() {
    let (mut e, state) = ext(true);
    let release = Arc::new(Notify::new());
    e.answer_gate = Some(release.clone());
    let (handle, addr, finish, _gate, set) =
        start_server_set(vec![e], Duration::from_secs(30)).await;
    let client = Arc::new(connect(addr, Some(ProtocolVersion::V_2026_07_28), true).await);
    let call = {
        let client = client.clone();
        tokio::spawn(async move { client.call_tool_once(propose("run")).await })
    };
    let ctx = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(ctx) = state.lock().unwrap().answer_ctx.last().cloned() {
                break ctx;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the extension was never asked");
    set.notify_session_closed(&ctx).await;
    for other in 0..300u128 {
        let other_ctx = ctx
            .clone()
            .with_session_instance(Some(McpSessionInstance::new(1_000 + other)));
        set.notify_session_closed(&other_ctx).await;
    }
    release.notify_one();
    // The approved command runs on without a task until it finishes.
    tokio::time::sleep(Duration::from_millis(200)).await;
    // Stores a permit, so the wakeup is not lost if the command waits later.
    finish.notify_one();
    let response = tokio::time::timeout(Duration::from_secs(10), call)
        .await
        .expect("the call did not end")
        .unwrap()
        .unwrap();
    assert!(
        !matches!(response, CallToolResponse::Task(_)),
        "got {response:?}"
    );
    handle.shutdown().await;
}

/// Issue #2281: a session that closed before the call registered it (so the
/// close notification found nothing) gets no task either; the extension's
/// answer is dropped and the call goes on as without tasks.
#[tokio::test]
async fn test_task_of_a_session_closed_before_the_call_registered_it_is_not_given() {
    let (e, state) = ext(true);
    let (handle, addr, finish, gate, _set) =
        start_server_set(vec![e], Duration::from_secs(30)).await;
    let client = connect(addr, Some(ProtocolVersion::V_2026_07_28), true).await;
    let call = tokio::spawn(async move { client.call_tool_once(propose("closed-session")).await });
    tokio::time::timeout(Duration::from_secs(10), async {
        while state.lock().unwrap().answered_calls == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the extension was never asked");
    gate.notify_one();
    // The approved command runs on without a task until it finishes.
    tokio::time::sleep(Duration::from_millis(200)).await;
    // Stores a permit, so the wakeup is not lost if the command waits later.
    finish.notify_one();
    let response = tokio::time::timeout(Duration::from_secs(10), call)
        .await
        .expect("the call did not end")
        .unwrap()
        .unwrap();
    assert!(
        !matches!(response, CallToolResponse::Task(_)),
        "got {response:?}"
    );
    handle.shutdown().await;
}

#[tokio::test]
async fn test_server_negotiates_2026_07_28_and_the_previous_revision() {
    let (handle, addr, _finish) = start_server(None).await;
    for requested in [ProtocolVersion::V_2026_07_28, ProtocolVersion::V_2025_11_25] {
        let client = connect(addr, Some(requested.clone()), false).await;
        let negotiated = client.peer().peer_info().unwrap().protocol_version.clone();
        assert_eq!(negotiated, requested);
        // Built-in tools work on either revision.
        let tools = client.list_tools(Default::default()).await.unwrap().tools;
        assert!(tools.iter().any(|t| t.name == "propose_command"));
        client.cancel().await.ok();
    }
    handle.shutdown().await;
}

#[tokio::test]
async fn test_task_is_answered_before_the_decision_and_no_timeout_applies() {
    let (e, state) = ext(true);
    // A very short confirmation timeout: the built-in wait would give up.
    let (handle, addr, finish, gate) = start_server_with(vec![e], Duration::from_millis(100)).await;
    let client = connect(addr, Some(ProtocolVersion::V_2026_07_28), true).await;
    // The backend does not approve until the gate is released, so the task
    // must be returned before any decision exists.
    task_of(&client, "gated").await;
    assert!(!decided(&state, &own_id(&state)));
    // Stay past the confirmation timeout: still undecided, not a failure.
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!decided(&state, &own_id(&state)));
    gate.notify_one();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !decided(&state, &own_id(&state)) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(decided_label(&state), "approved");
    finish.notify_waiters();
    client.cancel().await.ok();
    handle.shutdown().await;
}

#[tokio::test]
async fn test_panicking_answer_as_task_still_waits_for_core_outcome() {
    let (mut e, state) = ext(true);
    e.panic_answer = true;
    let (handle, addr, finish, gate) = start_server_with(vec![e], Duration::from_secs(30)).await;
    let client = connect(addr, Some(ProtocolVersion::V_2026_07_28), true).await;
    let call = tokio::spawn({
        let peer = client.peer().clone();
        async move { peer.call_tool(propose("gated")).await }
    });
    // The hook ran (and panicked); the call must still be waiting.
    tokio::time::timeout(Duration::from_secs(20), async {
        while state.lock().unwrap().answered_calls == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("hook was never entered");
    assert!(!call.is_finished());
    gate.notify_one();
    finish.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(20), call)
        .await
        .expect("call hung")
        .unwrap()
        .unwrap();
    assert_eq!(text(&result), "finished");
    assert!(!text(&result).contains("secret-panic-payload"));
    client.cancel().await.ok();
    handle.shutdown().await;
}

#[tokio::test]
async fn test_second_extension_answers_after_first_panics_in_answer_as_task() {
    let (mut first, _s1) = ext(true);
    first.panic_answer = true;
    let (second, s2) = ext(true);
    let (handle, addr, _finish, _gate) =
        start_server_with(vec![first, second], Duration::from_secs(30)).await;
    let client = connect(addr, Some(ProtocolVersion::V_2026_07_28), true).await;
    let task = task_of(&client, "run").await;
    assert_eq!(s2.lock().unwrap().answered_calls, 1);
    let got = client
        .get_task(GetTaskParams::new(&task.task_id))
        .await
        .unwrap();
    assert_eq!(got.task.status(), TaskStatus::Working);
    client.cancel().await.ok();
    handle.shutdown().await;
}

#[tokio::test]
async fn test_panicking_task_status_and_cancel_task_are_not_found_and_session_stays_usable() {
    let (mut e, _state) = ext(true);
    e.panic_status = true;
    e.panic_cancel = true;
    let (handle, addr, _finish) = start_server(Some(e)).await;
    let client = connect(addr, Some(ProtocolVersion::V_2026_07_28), true).await;
    let task = task_of(&client, "run").await;
    for err in [
        client
            .get_task(GetTaskParams::new(&task.task_id))
            .await
            .unwrap_err(),
        client
            .cancel_task(CancelTaskParams::new(&task.task_id))
            .await
            .unwrap_err(),
    ] {
        let rmcp::ServiceError::McpError(data) = &err else {
            panic!("expected an MCP error, got {err:?}");
        };
        // `task_not_found()` is RESOURCE_NOT_FOUND; rmcp reports it as
        // INVALID_PARAMS to peers negotiating 2026-07-28 (SEP-2164).
        assert_eq!(data.code, rmcp::model::ErrorCode::INVALID_PARAMS);
        assert_eq!(data.message, "task not found");
        assert!(!format!("{err:?}").contains("secret-panic-payload"));
    }
    // The session is still usable: a built-in tool call on the same client works.
    let second = tokio::time::timeout(Duration::from_secs(20), task_of(&client, "run"))
        .await
        .expect("built-in call hung");
    assert!(!second.task_id.is_empty());
    client.cancel().await.ok();
    handle.shutdown().await;
}

/// Issue #1722: the client gets the core's own UUID v4, never the id the
/// extension chose; `tasks/get` and `tasks/cancel` reach the hooks with the
/// extension's id, and the extension's id itself is not found.
#[tokio::test]
async fn test_client_gets_a_core_issued_task_id_and_the_hooks_get_the_extension_id() {
    let (e, state) = ext(true);
    let (handle, addr, finish) = start_server(Some(e)).await;
    let client = connect(addr, Some(ProtocolVersion::V_2026_07_28), true).await;
    let first = task_of(&client, "run").await;
    let first_own = own_id(&state);
    let second = task_of(&client, "run").await;
    let second_own = own_id(&state);

    assert_ne!(first.task_id, first_own);
    assert_ne!(second.task_id, second_own);
    assert_ne!(first.task_id, second.task_id);
    for id in [&first.task_id, &second.task_id] {
        let parsed = Uuid::parse_str(id).unwrap();
        assert_eq!(parsed.get_version_num(), 4);
    }

    let got = client
        .get_task(GetTaskParams::new(&first.task_id))
        .await
        .unwrap();
    assert_eq!(
        got.task.task.task_id, first.task_id,
        "tasks/get carries the core id"
    );
    client
        .cancel_task(CancelTaskParams::new(&first.task_id))
        .await
        .unwrap();
    assert_eq!(
        state.lock().unwrap().hook_ids,
        vec![first_own.clone(), first_own.clone()]
    );

    // The extension's own id is not a handle for the client.
    let hooks_before = state.lock().unwrap().hook_ids.len();
    assert!(client
        .get_task(GetTaskParams::new(&first_own))
        .await
        .is_err());
    assert!(client
        .cancel_task(CancelTaskParams::new(&second_own))
        .await
        .is_err());
    assert_eq!(state.lock().unwrap().hook_ids.len(), hooks_before);
    finish.notify_waiters();
    client.cancel().await.ok();
    handle.shutdown().await;
}
