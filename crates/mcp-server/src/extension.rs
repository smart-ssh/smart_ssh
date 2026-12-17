//! Extension point of the MCP server (issue #1632, Spec 0028 §10a): extension
//! crates register additional tools and may take over how the result of an
//! approved `propose_command` is returned (e.g. to answer early and hand the
//! running command to a job store).
//!
//! The hook never executes anything: there is no way to run a command through
//! it, it only sees commands the user already approved in the app, and
//! everything it receives is already redacted. With no extension registered
//! nothing changes.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use rmcp::model::{CallToolResult, ContentBlock, DetailedTask, Task, Tool};
use ssh_manager_core::shared::ServerId;
use ssh_manager_core::sync::lock_tolerating_poison;
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use crate::backend::{ActionOutcome, LookupError};
use tokio::sync::{broadcast, oneshot, watch};
use uuid::Uuid;

/// How many live-output chunks a slow receiver may lag behind (at most ten
/// per second are produced).
const LIVE_OUTPUT_CAPACITY: usize = 64;

/// Default for how long an extension may take in `on_command_approved` (see
/// [`McpExtension::command_hook_timeout`]); after it the tool call is
/// answered by the core as if the hook had returned `None`.
const HOOK_TIMEOUT: Duration = Duration::from_secs(10);

/// Upper bound for [`McpExtension::command_hook_timeout`]: a larger value is
/// clamped to it, so a hook can never hold a tool call open indefinitely.
const MAX_HOOK_TIMEOUT: Duration = Duration::from_secs(600);

/// Longest an extension may take in `on_session_closed` (closing a session
/// never hangs on it).
const SESSION_CLOSED_TIMEOUT: Duration = Duration::from_secs(2);

/// Opaque, comparable key of an MCP session (Spec 0104: one per server and
/// MCP client). Calls of extension tools that name no server carry a key
/// without a server; no `on_session_closed` follows for it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct McpSessionKey {
    server_id: Option<ServerId>,
    client: String,
}

impl McpSessionKey {
    /// `client_name` is the normalized client name (see [`McpCallContext`]).
    pub fn new(server_id: Option<ServerId>, client_name: Option<&str>) -> Self {
        Self {
            server_id,
            client: client_name.unwrap_or_default().to_string(),
        }
    }
}

/// Opaque, comparable identity of one opened MCP session. Unlike
/// [`McpSessionKey`] it differs between a session and the one opened later
/// by the same client on the same server. It cannot be read back, `Debug`
/// does not print it and it is not hashable.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct McpSessionInstance(u128);

impl McpSessionInstance {
    /// `id` is the unique id the app gave the session when it opened it
    /// (the 128 bits of its UUID).
    pub fn new(id: u128) -> Self {
        Self(id)
    }
}

impl std::fmt::Debug for McpSessionInstance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("McpSessionInstance(..)")
    }
}

/// Context every hook call gets: which MCP session it belongs to and which
/// client made it. No server credentials, no unredacted content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpCallContext {
    session: McpSessionKey,
    instance: Option<McpSessionInstance>,
    client_name: Option<String>,
    tasks_announced: bool,
}

impl McpCallContext {
    pub fn new(session: McpSessionKey, client_name: Option<String>) -> Self {
        Self {
            session,
            instance: None,
            client_name,
            tasks_announced: false,
        }
    }

    /// Sets the identity of the opened session (issue #2224).
    pub fn with_session_instance(mut self, instance: Option<McpSessionInstance>) -> Self {
        self.instance = instance;
        self
    }

    /// The opened session this call belongs to: equal for all hooks of one
    /// opened session (also a command approved in it that finishes after it
    /// closed), different after a close and reopen although
    /// [`session_key`](Self::session_key) is equal. `None` for calls that
    /// name no server.
    pub fn session_instance(&self) -> Option<McpSessionInstance> {
        self.instance
    }

    /// Marks that the client announced the MCP tasks extension for this
    /// request (issue #1633).
    pub fn with_tasks_announced(mut self, announced: bool) -> Self {
        self.tasks_announced = announced;
        self
    }

    /// Whether the client announced the tasks extension of MCP revision
    /// 2026-07-28 for this request (the capability under
    /// `io.modelcontextprotocol/tasks`; never derived from the client name).
    pub fn tasks_announced(&self) -> bool {
        self.tasks_announced
    }

    /// The MCP session key; equal for all calls and for the close
    /// notification of one session.
    pub fn session_key(&self) -> &McpSessionKey {
        &self.session
    }

    /// The normalized client name (trimmed, shortened), `None` if the client
    /// sent none.
    pub fn client_name(&self) -> Option<&str> {
        self.client_name.as_deref()
    }
}

/// A chunk of redacted live output of an approved command: the newly
/// released text to append (same content and rate as the app's live view,
/// Spec 0106).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveOutputChunk {
    pub stdout: String,
    pub stderr: String,
    /// `true` once the output cap was reached.
    pub truncated: bool,
}

/// How the backend feeds live output to the handle of the running command.
#[derive(Debug, Clone)]
pub struct LiveOutputSink(broadcast::Sender<LiveOutputChunk>);

impl LiveOutputSink {
    /// A receiver of the chunks sent from now on (for tests of backends).
    pub fn subscribe(&self) -> broadcast::Receiver<LiveOutputChunk> {
        self.0.subscribe()
    }

    /// Without a receiver the chunk is dropped.
    pub fn send(&self, chunk: LiveOutputChunk) {
        let _ = self.0.send(chunk);
    }
}

/// Stops the command through the path of the app's stop button (Spec 0027).
pub type CancelFn = Arc<dyn Fn() + Send + Sync>;

/// What the backend reports when the user approved an action.
pub enum Approval {
    /// Not a shell command (file read/write, note): no extension hook.
    Other,
    /// A shell command that now runs.
    Command { action_id: Uuid, cancel: CancelFn },
}

/// Fires once when the user approved the action and execution starts
/// (issues #1630, #1632). `tool_server.rs` stops the confirmation timeout on
/// it and hands a command to the extensions. Never sent for a rejection, a
/// filter `Deny` or a failure before execution.
pub struct ApprovalSignal {
    tx: oneshot::Sender<Approval>,
    live: LiveOutputSink,
    instance: watch::Sender<Option<McpSessionInstance>>,
}

impl ApprovalSignal {
    /// A signal and the receiver of its approval (for the caller of
    /// `propose_action`, and for tests of backends).
    pub fn channel() -> (Self, oneshot::Receiver<Approval>) {
        let (signal, rx, _, _) = approval_channel();
        (signal, rx)
    }

    /// Tells the tool call which opened MCP session the action runs in. The
    /// backend must call it once the session is acquired and before it
    /// approves; otherwise the hooks of this call see no instance. A call
    /// that announced tasks is answered as a task only after this, and only
    /// while its confirmation timeout runs; without it the call goes on as
    /// without tasks.
    pub fn session_acquired(&self, instance: McpSessionInstance) {
        self.instance.send_replace(Some(instance));
    }

    /// The sink for the live output of this call's command.
    pub fn live_sink(&self) -> LiveOutputSink {
        self.live.clone()
    }

    /// The receiver is gone after the tool call ended; nothing to do then.
    pub fn approve(self, approval: Approval) {
        let _ = self.tx.send(approval);
    }
}

/// Creates the channel pair for one tool call.
pub(crate) fn approval_channel() -> (
    ApprovalSignal,
    oneshot::Receiver<Approval>,
    LiveOutputSink,
    InstanceReceiver,
) {
    let (tx, rx) = oneshot::channel();
    let (live, _) = broadcast::channel(LIVE_OUTPUT_CAPACITY);
    let sink = LiveOutputSink(live);
    let (instance, instance_rx) = watch::channel(None);
    (
        ApprovalSignal {
            tx,
            live: sink.clone(),
            instance,
        },
        rx,
        sink,
        InstanceReceiver(instance_rx),
    )
}

/// The tool call's end of [`ApprovalSignal::session_acquired`].
#[derive(Clone)]
pub(crate) struct InstanceReceiver(watch::Receiver<Option<McpSessionInstance>>);

impl InstanceReceiver {
    /// The value as far as it is known now.
    pub(crate) fn current(&self) -> Option<McpSessionInstance> {
        *self.0.borrow()
    }

    /// Waits until the backend reported the session; `None` if the signal
    /// was dropped without one (no session was acquired).
    pub(crate) async fn acquired(mut self) -> Option<McpSessionInstance> {
        loop {
            if let Some(instance) = *self.0.borrow_and_update() {
                return Some(instance);
            }
            if self.0.changed().await.is_err() {
                return *self.0.borrow();
            }
        }
    }
}

/// Handle of an approved command, created at the approval (the command may
/// not have started yet, e.g. while a sudo prompt is pending). Cheap to clone; dropping all
/// handles does **not** cancel the command.
#[derive(Clone)]
pub struct ApprovedCommand {
    inner: Arc<ApprovedInner>,
}

struct ApprovedInner {
    action_id: Uuid,
    /// Approval time, not the time the command starts running.
    started_at: SystemTime,
    live: LiveOutputSink,
    outcome: watch::Receiver<Option<PublishedOutcome>>,
    cancel: CancelFn,
}

/// What the backend call ended with, kept for the handles of the call.
pub(crate) type PublishedOutcome = Result<ActionOutcome, LookupError>;

impl std::fmt::Debug for ApprovedCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApprovedCommand")
            .field("action_id", &self.inner.action_id)
            .finish_non_exhaustive()
    }
}

impl ApprovedCommand {
    pub(crate) fn new(
        action_id: Uuid,
        live: LiveOutputSink,
        outcome: watch::Receiver<Option<PublishedOutcome>>,
        cancel: CancelFn,
    ) -> Self {
        Self {
            inner: Arc::new(ApprovedInner {
                action_id,
                started_at: SystemTime::now(),
                live,
                outcome,
                cancel,
            }),
        }
    }

    /// The id of the action card in the app.
    pub fn action_id(&self) -> Uuid {
        self.inner.action_id
    }

    /// Approval time (see the type docs); not when the command starts running.
    pub fn started_at(&self) -> SystemTime {
        self.inner.started_at
    }

    /// Redacted output chunks from now on (stdout and stderr separate, at
    /// most the rate of the app's live view). Subscribe in the hook: a chunk
    /// sent before subscribing is not replayed. A receiver that falls behind
    /// gets `RecvError::Lagged`.
    pub fn live_output(&self) -> broadcast::Receiver<LiveOutputChunk> {
        self.inner.live.0.subscribe()
    }

    /// The final result, formatted and fenced exactly like the built-in
    /// `propose_command` result. After a cancel it reports the cancellation.
    /// If the app could not produce a result (session closed, internal
    /// error) it is the same error result the built-in tool gives.
    pub async fn outcome(&self) -> CallToolResult {
        let mut rx = self.inner.outcome.clone();
        let result = match rx.wait_for(Option::is_some).await {
            Ok(done) => done
                .clone()
                .map(crate::tool_server::published_to_tool_result)
                .unwrap_or_else(internal_error),
            Err(_) => internal_error(),
        };
        result
    }

    /// Stops the command like the app's stop button (Spec 0027). No effect
    /// once it ended.
    pub fn cancel(&self) {
        (self.inner.cancel)();
    }
}

fn internal_error() -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(
        "interner Fehler bei der Verarbeitung der Anfrage",
    )])
}

/// How a `propose_command` was decided (issue #1633).
#[derive(Debug, Clone)]
pub enum PendingDecision {
    /// The user approved it; the command runs (or is about to).
    Approved(ApprovedCommand),
    /// The user rejected it. Nothing was executed.
    Rejected { reason: String },
    /// The filter engine denied it without asking the user. Nothing was
    /// executed.
    Denied { reason: String },
    /// Approved, but the execution failed, or the call failed internally.
    Failed { message: String },
    /// Finished without an approval signal (the app ran it without asking
    /// the user); carries the final result like the built-in tool.
    Completed(CallToolResult),
}

/// A `propose_command` still waiting for the user's decision. Cheap to clone.
#[derive(Clone)]
pub struct PendingCommand {
    decision: watch::Receiver<Option<PendingDecision>>,
}

impl std::fmt::Debug for PendingCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingCommand").finish_non_exhaustive()
    }
}

impl PendingCommand {
    pub(crate) fn new(decision: watch::Receiver<Option<PendingDecision>>) -> Self {
        Self { decision }
    }

    /// Resolves once the action is decided: at the approval (the command may
    /// still run), or at the rejection, denial or failure. Never resolves on
    /// a timeout: the action card stays until decided or the MCP session
    /// closes.
    pub async fn decision(&self) -> PendingDecision {
        let mut rx = self.decision.clone();
        let decided = match rx.wait_for(Option::is_some).await {
            Ok(done) => done.clone().unwrap_or_else(internal_failure),
            Err(_) => internal_failure(),
        };
        decided
    }
}

fn internal_failure() -> PendingDecision {
    PendingDecision::Failed {
        message: "interner Fehler bei der Verarbeitung der Anfrage".to_string(),
    }
}

/// The task an extension answers a `propose_command` with (seed state).
#[derive(Debug, Clone, PartialEq)]
pub struct TaskAnswer {
    pub task: Task,
}

impl TaskAnswer {
    pub fn new(task: Task) -> Self {
        Self { task }
    }
}

/// Which fence [`fence_server_content`] uses; the same fences as the
/// built-in tool results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerContentKind {
    /// Command output (`<stdout>`).
    Stdout,
    /// Command error output (`<stderr>`).
    Stderr,
    /// File content (`<remote_file>`).
    RemoteFile,
}

/// Fences server content for an extension tool result exactly like the
/// built-in tools do (fence with its source, Spec 0039, ADR 0142). `content`
/// must already be redacted; the fence comes after the redaction.
pub fn fence_server_content(kind: ServerContentKind, source: &str, content: &str) -> String {
    use ssh_manager_core::ai::UntrustedKind;
    let kind = match kind {
        ServerContentKind::Stdout => UntrustedKind::CommandStdout,
        ServerContentKind::Stderr => UntrustedKind::CommandStderr,
        ServerContentKind::RemoteFile => UntrustedKind::RemoteFile,
    };
    ssh_manager_core::ai::fence_untrusted(kind, source, content)
}

/// Hooks for extension crates. All methods default to a no-op.
#[async_trait]
pub trait McpExtension: Send + Sync + 'static {
    /// Additional tool definitions, offered in `tools/list` after the
    /// built-in tools. A name equal to a built-in tool or to an earlier
    /// extension's tool is not offered (a warning is logged). The calls need
    /// no confirmation of their own.
    fn tools(&self) -> Vec<Tool> {
        Vec::new()
    }

    /// Handles a call of one of this extension's tools. Server content in
    /// the result must be redacted and fenced ([`fence_server_content`]).
    async fn call_tool(
        &self,
        _ctx: McpCallContext,
        name: &str,
        _arguments: Option<serde_json::Map<String, serde_json::Value>>,
    ) -> CallToolResult {
        CallToolResult::error(vec![ContentBlock::text(format!("unknown tool: {name}"))])
    }

    /// Called once after a `propose_command` was approved, at the moment of approval (before the command necessarily runs). The
    /// first extension returning `Some` answers the tool call; the handle may
    /// be kept beyond the call. All `None`: the core waits for the outcome.
    async fn on_command_approved(
        &self,
        _ctx: McpCallContext,
        _command: ApprovedCommand,
    ) -> Option<CallToolResult> {
        None
    }

    /// How long [`Self::on_command_approved`] may take before it counts as
    /// `None` (the core then waits for the outcome as usual). Default: 10 s.
    /// Values above 10 minutes are clamped to 10 minutes. Read on every
    /// call, so it may follow a setting that changes at runtime.
    fn command_hook_timeout(&self) -> Duration {
        HOOK_TIMEOUT
    }

    /// Called when `propose_command` is received from a client that
    /// announced the tasks extension (`ctx.tasks_announced()`). `Some`
    /// answers the call with that task as soon as the call's session is
    /// acquired (that wait is bounded by the confirmation timeout; a call
    /// without a session, or whose session has already closed, behaves as
    /// without tasks and the answer is discarded). The confirmation timeout
    /// does not apply to the task, and the action card stays until decided or the MCP
    /// session closes. `pending` resolves with the decision; nothing runs
    /// without the user's approval. The first extension returning `Some`
    /// wins; the task id must not be in use already, else the answer is
    /// ignored. All `None`: the call behaves as without tasks. Server content
    /// in a task result must be redacted and fenced ([`fence_server_content`]).
    async fn answer_as_task(
        &self,
        _ctx: McpCallContext,
        _pending: PendingCommand,
    ) -> Option<TaskAnswer> {
        None
    }

    /// `tasks/get` for a task this extension created. `None`: unknown (the
    /// client gets the protocol's not-found error). Only called for ids of
    /// the caller's own MCP session.
    async fn task_status(&self, _ctx: McpCallContext, _task_id: &str) -> Option<DetailedTask> {
        None
    }

    /// `tasks/cancel` for a task this extension created. Returns `false` for
    /// an unknown task (not-found error). Only called for ids of the
    /// caller's own MCP session.
    async fn cancel_task(&self, _ctx: McpCallContext, _task_id: &str) -> bool {
        false
    }

    /// Called when the MCP session closes, after its running actions were
    /// cancelled.
    async fn on_session_closed(&self, _ctx: McpCallContext) {}
}

/// Marker: an extension hook panicked (the payload is deliberately dropped,
/// it may carry content).
pub(crate) struct HookPanicked;

/// Runs an extension hook future and turns a panic into `Err(HookPanicked)`
/// (issue #1651). The panic payload is discarded unread.
pub(crate) async fn contain_panic<F: std::future::Future>(
    fut: F,
) -> Result<F::Output, HookPanicked> {
    use futures::FutureExt;
    std::panic::AssertUnwindSafe(fut)
        .catch_unwind()
        .await
        .map_err(|_| HookPanicked)
}

/// The registered extensions with their (collision-free) tool list.
#[derive(Default)]
pub struct ExtensionSet {
    extensions: Vec<Arc<dyn McpExtension>>,
    tools: Vec<(Tool, Arc<dyn McpExtension>)>,
    /// Task id → creator and owning MCP session (issue #1633). Entries go
    /// when their session closes or their `ttlMs` has elapsed (issue #1660;
    /// checked lazily on lookup and on registration, no timer).
    tasks: Mutex<HashMap<String, TaskOwner>>,
    /// The latest closed session instances (at most [`CLOSED_INSTANCES_KEPT`]),
    /// so a task answered after its session closed is dropped at once.
    /// Always locked after `tasks`.
    closed: Mutex<VecDeque<McpSessionInstance>>,
}

/// How many closed session instances an [`ExtensionSet`] remembers.
const CLOSED_INSTANCES_KEPT: usize = 256;

struct TaskOwner {
    ext: Arc<dyn McpExtension>,
    session: McpSessionKey,
    instance: Option<McpSessionInstance>,
    client_name: Option<String>,
    /// Creation instant and the task's `ttlMs`; `None` ttl: kept until the
    /// session closes.
    created: tokio::time::Instant,
    ttl: Option<Duration>,
}

impl TaskOwner {
    fn expired(&self, now: tokio::time::Instant) -> bool {
        self.ttl
            .is_some_and(|ttl| now.saturating_duration_since(self.created) >= ttl)
    }
}

impl ExtensionSet {
    /// Collects the tools; one whose name equals a built-in tool or an
    /// earlier extension tool is dropped with a warning (names only).
    pub fn new(extensions: Vec<Arc<dyn McpExtension>>) -> Self {
        let mut taken: Vec<String> = crate::tool_server::SmartSshMcpServer::builtin_tool_names();
        let mut tools = Vec::new();
        for ext in &extensions {
            for tool in ext.tools() {
                let name = tool.name.to_string();
                if taken.contains(&name) {
                    tracing::warn!(
                        origin = "mcp", tool = %name,
                        "mcp extension tool not offered: the name is already taken"
                    );
                    continue;
                }
                taken.push(name);
                tools.push((tool, ext.clone()));
            }
        }
        Self {
            extensions,
            tools,
            tasks: Mutex::default(),
            closed: Mutex::default(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.extensions.is_empty()
    }

    pub(crate) fn tools(&self) -> &[(Tool, Arc<dyn McpExtension>)] {
        &self.tools
    }

    /// The first extension returning `Some` answers; an extension that takes
    /// longer than its [`McpExtension::command_hook_timeout`] (default
    /// [`HOOK_TIMEOUT`], at most [`MAX_HOOK_TIMEOUT`]) counts as `None`.
    pub(crate) async fn on_command_approved(
        &self,
        ctx: &McpCallContext,
        command: &ApprovedCommand,
    ) -> Option<CallToolResult> {
        for ext in &self.extensions {
            let hook = contain_panic(ext.on_command_approved(ctx.clone(), command.clone()));
            // A panicking accessor falls back to the default limit.
            let limit = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                ext.command_hook_timeout()
            }))
            .unwrap_or(HOOK_TIMEOUT)
            .min(MAX_HOOK_TIMEOUT);
            match tokio::time::timeout(limit, hook).await {
                Ok(Ok(Some(result))) => return Some(result),
                Ok(Ok(None)) => {}
                // A panic counts like `None`; never an approval or an answer.
                Ok(Err(HookPanicked)) => tracing::warn!(
                    origin = "mcp",
                    "mcp extension panicked in on_command_approved"
                ),
                Err(_) => tracing::warn!(
                    origin = "mcp",
                    "mcp extension did not answer on_command_approved in time"
                ),
            }
        }
        None
    }

    /// Asks the extensions to answer as a task; the first `Some` wins and
    /// its task is bound to the MCP session of `ctx`.
    pub(crate) async fn answer_as_task(
        &self,
        ctx: &McpCallContext,
        pending: &PendingCommand,
    ) -> Option<Task> {
        for ext in &self.extensions {
            let hook = contain_panic(ext.answer_as_task(ctx.clone(), pending.clone()));
            match tokio::time::timeout(HOOK_TIMEOUT, hook).await {
                Ok(Ok(Some(answer))) => {
                    let id = answer.task.task_id.clone();
                    let mut tasks = lock_tolerating_poison(&self.tasks);
                    let now = tokio::time::Instant::now();
                    tasks.retain(|_, owner| !owner.expired(now));
                    // The session closed while the extension answered: no
                    // task of a closed session is kept.
                    if ctx.instance.is_some_and(|instance| {
                        lock_tolerating_poison(&self.closed).contains(&instance)
                    }) {
                        return None;
                    }
                    if tasks.contains_key(&id) {
                        tracing::warn!(
                            origin = "mcp",
                            "mcp extension task answer ignored: the task id is already in use"
                        );
                        continue;
                    }
                    tasks.insert(
                        id,
                        TaskOwner {
                            ext: ext.clone(),
                            session: ctx.session.clone(),
                            instance: ctx.instance,
                            client_name: ctx.client_name.clone(),
                            created: now,
                            ttl: answer.task.ttl_ms.map(Duration::from_millis),
                        },
                    );
                    return Some(answer.task);
                }
                Ok(Ok(None)) => {}
                // A panic counts like `None`; the next extension is asked.
                Ok(Err(HookPanicked)) => {
                    tracing::warn!(origin = "mcp", "mcp extension panicked in answer_as_task")
                }
                Err(_) => tracing::warn!(
                    origin = "mcp",
                    "mcp extension did not answer answer_as_task in time"
                ),
            }
        }
        None
    }

    /// The creator of `task_id` and the context to call it with, only if the
    /// task belongs to the caller's MCP session (the same client; the
    /// 2026-07-28 revision has no transport session). Other ids give `None`.
    fn task_owner(
        &self,
        caller: &McpCallContext,
        task_id: &str,
    ) -> Option<(Arc<dyn McpExtension>, McpCallContext)> {
        let mut tasks = lock_tolerating_poison(&self.tasks);
        let now = tokio::time::Instant::now();
        if tasks.get(task_id)?.expired(now) {
            tasks.remove(task_id);
            return None;
        }
        let owner = tasks.get(task_id)?;
        if owner.session.client != caller.session.client {
            return None;
        }
        let ctx = McpCallContext::new(owner.session.clone(), owner.client_name.clone())
            .with_session_instance(owner.instance)
            .with_tasks_announced(true);
        Some((owner.ext.clone(), ctx))
    }

    /// `tasks/get`; `None` is the not-found case.
    pub(crate) async fn task_status(
        &self,
        caller: &McpCallContext,
        task_id: &str,
    ) -> Option<DetailedTask> {
        let (ext, ctx) = self.task_owner(caller, task_id)?;
        match tokio::time::timeout(HOOK_TIMEOUT, contain_panic(ext.task_status(ctx, task_id))).await
        {
            Ok(Ok(status)) => status,
            Ok(Err(HookPanicked)) => {
                tracing::warn!(origin = "mcp", "mcp extension panicked in task_status");
                None
            }
            Err(_) => {
                tracing::warn!(
                    origin = "mcp",
                    "mcp extension did not answer task_status in time"
                );
                None
            }
        }
    }

    /// `tasks/cancel`; `false` is the not-found case.
    pub(crate) async fn cancel_task(&self, caller: &McpCallContext, task_id: &str) -> bool {
        let Some((ext, ctx)) = self.task_owner(caller, task_id) else {
            return false;
        };
        match tokio::time::timeout(HOOK_TIMEOUT, contain_panic(ext.cancel_task(ctx, task_id))).await
        {
            Ok(Ok(found)) => found,
            Ok(Err(HookPanicked)) => {
                tracing::warn!(origin = "mcp", "mcp extension panicked in cancel_task");
                false
            }
            Err(_) => {
                tracing::warn!(
                    origin = "mcp",
                    "mcp extension did not answer cancel_task in time"
                );
                false
            }
        }
    }

    /// Number of remembered tasks (tests only).
    #[cfg(test)]
    fn task_count(&self) -> usize {
        lock_tolerating_poison(&self.tasks).len()
    }

    /// Tells every extension that the MCP session of `ctx` closed.
    pub async fn notify_session_closed(&self, ctx: &McpCallContext) {
        // A closing session takes its own tasks along: with an instance a
        // task of a newer session of the same key stays, while a task without
        // an instance (defensive: tasks are bound only with a session) of the key
        // goes too.
        {
            let mut tasks = lock_tolerating_poison(&self.tasks);
            tasks.retain(|_, owner| match (ctx.instance, owner.instance) {
                (Some(closing), Some(own)) => own != closing,
                (_, None) => owner.session != ctx.session,
                (None, Some(_)) => owner.session != ctx.session,
            });
            if let Some(instance) = ctx.instance {
                let mut closed = lock_tolerating_poison(&self.closed);
                if closed.len() >= CLOSED_INSTANCES_KEPT {
                    closed.pop_front();
                }
                closed.push_back(instance);
            }
        }
        for ext in &self.extensions {
            let hook = contain_panic(ext.on_session_closed(ctx.clone()));
            match tokio::time::timeout(SESSION_CLOSED_TIMEOUT, hook).await {
                Ok(Ok(())) => {}
                Ok(Err(HookPanicked)) => tracing::warn!(
                    origin = "mcp",
                    "mcp extension panicked in on_session_closed"
                ),
                Err(_) => tracing::warn!(
                    origin = "mcp",
                    "mcp extension did not finish on_session_closed in time"
                ),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Panicker;
    #[async_trait]
    impl McpExtension for Panicker {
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

    /// Issue #1651: the log says a hook panicked, never what the panic said.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_panic_log_has_no_payload() {
        let _guard = crate::test_support::start_recording();
        let set = ExtensionSet::new(vec![Arc::new(Panicker)]);
        let key = crate::McpSessionKey::new(None, Some("c"));
        set.notify_session_closed(&McpCallContext::new(key, None))
            .await;
        let lines = crate::test_support::recorded_lines_at_info_or_above();
        assert!(
            lines
                .iter()
                .any(|l| l.contains("\"level\":\"WARN\"")
                    && l.contains("panicked in on_session_closed")),
            "{lines:?}"
        );
        assert!(!lines.iter().any(|l| l.contains("secret-panic-payload")));
    }

    /// Answers every call with a task of the configured ttl and counts the
    /// get/cancel hooks.
    struct TtlExt {
        ttl_ms: Option<u64>,
        next: std::sync::atomic::AtomicUsize,
        hook_calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl McpExtension for TtlExt {
        async fn answer_as_task(
            &self,
            _ctx: McpCallContext,
            _pending: PendingCommand,
        ) -> Option<TaskAnswer> {
            let n = self.next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut task = Task::new(format!("t{n}"), rmcp::model::TaskStatus::Working, "x", "x");
            task.ttl_ms = self.ttl_ms;
            Some(TaskAnswer::new(task))
        }
        async fn task_status(&self, _ctx: McpCallContext, task_id: &str) -> Option<DetailedTask> {
            self.hook_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some(DetailedTask::new(
                Task::new(task_id, rmcp::model::TaskStatus::Working, "x", "x"),
                rmcp::model::TaskPayload::Working,
            ))
        }
        async fn cancel_task(&self, _ctx: McpCallContext, _task_id: &str) -> bool {
            self.hook_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            true
        }
    }

    fn ttl_set(ttl_ms: Option<u64>) -> (ExtensionSet, Arc<TtlExt>, McpCallContext, PendingCommand) {
        let ext = Arc::new(TtlExt {
            ttl_ms,
            next: Default::default(),
            hook_calls: Default::default(),
        });
        let set = ExtensionSet::new(vec![ext.clone()]);
        let ctx = McpCallContext::new(McpSessionKey::new(None, Some("c")), Some("c".into()))
            .with_tasks_announced(true);
        let (_tx, rx) = watch::channel(None);
        (set, ext, ctx, PendingCommand::new(rx))
    }

    fn hook_calls(ext: &TtlExt) -> usize {
        ext.hook_calls.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Issue #1660: before the ttl both reach the extension; after it both
    /// give not-found without asking the extension.
    #[tokio::test(start_paused = true)]
    async fn test_task_expires_after_its_ttl_without_asking_the_extension() {
        let (set, ext, ctx, pending) = ttl_set(Some(1_000));
        let task = set.answer_as_task(&ctx, &pending).await.unwrap();
        tokio::time::advance(Duration::from_millis(999)).await;
        assert!(set.task_status(&ctx, &task.task_id).await.is_some());
        assert!(set.cancel_task(&ctx, &task.task_id).await);
        assert_eq!(hook_calls(&ext), 2);
        tokio::time::advance(Duration::from_millis(1)).await;
        assert!(set.task_status(&ctx, &task.task_id).await.is_none());
        assert!(!set.cancel_task(&ctx, &task.task_id).await);
        assert_eq!(hook_calls(&ext), 2);
        assert_eq!(set.task_count(), 0);
    }

    /// Issue #2224: closing a session removes its own tasks only; a task of
    /// a newer session with the same key (other instance) stays.
    #[tokio::test(start_paused = true)]
    async fn test_close_removes_only_the_tasks_of_the_closing_instance() {
        let (set, _ext, ctx, pending) = ttl_set(None);
        let old = ctx
            .clone()
            .with_session_instance(Some(McpSessionInstance::new(1)));
        let new = ctx.with_session_instance(Some(McpSessionInstance::new(2)));
        let old_task = set.answer_as_task(&old, &pending).await.unwrap();
        let new_task = set.answer_as_task(&new, &pending).await.unwrap();
        set.notify_session_closed(&old).await;
        assert!(set.task_status(&old, &old_task.task_id).await.is_none());
        assert!(set.task_status(&new, &new_task.task_id).await.is_some());
    }

    /// Issue #2224: a task without an instance goes with its key; a task
    /// answered after its instance closed is not kept.
    #[tokio::test(start_paused = true)]
    async fn test_close_removes_instanceless_tasks_and_refuses_late_ones() {
        let (set, _ext, ctx, pending) = ttl_set(None);
        let none_task = set.answer_as_task(&ctx, &pending).await.unwrap();
        let inst = ctx
            .clone()
            .with_session_instance(Some(McpSessionInstance::new(7)));
        set.notify_session_closed(&inst).await;
        assert!(set.task_status(&ctx, &none_task.task_id).await.is_none());
        assert!(set.answer_as_task(&inst, &pending).await.is_none());
        assert_eq!(set.task_count(), 0);
    }

    /// Issue #1660: a task without ttl stays until the session closes.
    #[tokio::test(start_paused = true)]
    async fn test_task_without_ttl_is_kept() {
        let (set, _ext, ctx, pending) = ttl_set(None);
        let task = set.answer_as_task(&ctx, &pending).await.unwrap();
        tokio::time::advance(Duration::from_secs(365 * 24 * 3600)).await;
        assert!(set.task_status(&ctx, &task.task_id).await.is_some());
    }

    /// Issue #1660: registering a new task drops the expired entries.
    #[tokio::test(start_paused = true)]
    async fn test_registering_a_task_drops_expired_entries() {
        let (set, _ext, ctx, pending) = ttl_set(Some(1_000));
        set.answer_as_task(&ctx, &pending).await.unwrap();
        set.answer_as_task(&ctx, &pending).await.unwrap();
        assert_eq!(set.task_count(), 2);
        tokio::time::advance(Duration::from_millis(1_000)).await;
        assert_eq!(set.task_count(), 2, "no timer: nothing is swept by itself");
        set.answer_as_task(&ctx, &pending).await.unwrap();
        assert_eq!(set.task_count(), 1);
    }

    /// Answers a task, then panics in `task_status` and `cancel_task`; a
    /// second one panics in `answer_as_task`.
    struct TaskPanicker {
        panic_answer: bool,
    }
    #[async_trait]
    impl McpExtension for TaskPanicker {
        async fn answer_as_task(
            &self,
            _ctx: McpCallContext,
            _pending: PendingCommand,
        ) -> Option<TaskAnswer> {
            if self.panic_answer {
                panic!("secret-panic-payload");
            }
            Some(TaskAnswer::new(Task::new(
                "t0",
                rmcp::model::TaskStatus::Working,
                "x",
                "x",
            )))
        }
        async fn task_status(&self, _ctx: McpCallContext, _id: &str) -> Option<DetailedTask> {
            panic!("secret-panic-payload");
        }
        async fn cancel_task(&self, _ctx: McpCallContext, _id: &str) -> bool {
            panic!("secret-panic-payload");
        }
    }

    /// Issue #1659: the three task hooks log a warning with origin `mcp`
    /// when they panic, and never the panic payload.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_task_hook_panics_log_a_warning_without_payload() {
        let _guard = crate::test_support::start_recording();
        let ctx = McpCallContext::new(McpSessionKey::new(None, Some("c")), Some("c".into()))
            .with_tasks_announced(true);
        let (_tx, rx) = watch::channel(None);
        let pending = PendingCommand::new(rx);
        let set = ExtensionSet::new(vec![Arc::new(TaskPanicker { panic_answer: true })]);
        assert!(set.answer_as_task(&ctx, &pending).await.is_none());
        let set = ExtensionSet::new(vec![Arc::new(TaskPanicker {
            panic_answer: false,
        })]);
        let task = set.answer_as_task(&ctx, &pending).await.unwrap();
        assert!(set.task_status(&ctx, &task.task_id).await.is_none());
        assert!(!set.cancel_task(&ctx, &task.task_id).await);
        let lines = crate::test_support::recorded_lines_at_info_or_above();
        for hook in ["answer_as_task", "task_status", "cancel_task"] {
            assert!(
                lines.iter().any(|l| l.contains("\"level\":\"WARN\"")
                    && l.contains("\"origin\":\"mcp\"")
                    && l.contains(&format!("panicked in {hook}"))),
                "{hook}: {lines:?}"
            );
        }
        assert!(!lines.iter().any(|l| l.contains("secret-panic-payload")));
    }

    fn approved() -> (ApprovedCommand, watch::Sender<Option<PublishedOutcome>>) {
        let (_signal, _rx, sink, _) = approval_channel();
        let (tx, rx) = watch::channel(None);
        let cancel: CancelFn = Arc::new(|| {});
        (ApprovedCommand::new(Uuid::new_v4(), sink, rx, cancel), tx)
    }

    fn ctx() -> McpCallContext {
        McpCallContext::new(crate::McpSessionKey::new(None, Some("c")), None)
    }

    /// Sleeps `wait` (paused time), then answers `Some`/panics/`None`.
    struct Waiter {
        wait: Duration,
        declared: Option<Duration>,
        panic_after: bool,
    }
    #[async_trait]
    impl McpExtension for Waiter {
        fn command_hook_timeout(&self) -> Duration {
            self.declared.unwrap_or(HOOK_TIMEOUT)
        }
        async fn on_command_approved(
            &self,
            _ctx: McpCallContext,
            _command: ApprovedCommand,
        ) -> Option<CallToolResult> {
            tokio::time::sleep(self.wait).await;
            if self.panic_after {
                panic!("secret-panic-payload");
            }
            Some(CallToolResult::success(vec![ContentBlock::text("early")]))
        }
    }

    async fn run(w: Waiter) -> Option<CallToolResult> {
        let (cmd, _tx) = approved();
        ExtensionSet::new(vec![Arc::new(w)])
            .on_command_approved(&ctx(), &cmd)
            .await
    }

    fn waiter(wait: u64, declared: Option<u64>) -> Waiter {
        Waiter {
            wait: Duration::from_secs(wait),
            declared: declared.map(Duration::from_secs),
            panic_after: false,
        }
    }

    /// Issue #1656: a declared limit above 10 s lets a slow hook answer.
    #[tokio::test(start_paused = true)]
    async fn test_declared_timeout_lets_slow_hook_answer() {
        assert!(run(waiter(60, Some(120))).await.is_some());
    }

    /// Default path: no declaration keeps the 10 s limit.
    #[tokio::test(start_paused = true)]
    async fn test_default_timeout_is_ten_seconds() {
        assert!(run(waiter(9, None)).await.is_some());
        assert!(run(waiter(11, None)).await.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn test_declared_timeout_is_clamped_to_upper_bound() {
        assert!(run(waiter(599, Some(100_000))).await.is_some());
        assert!(run(waiter(601, Some(100_000))).await.is_none());
    }

    /// Exceeding the declared limit counts as `None`, logged without content.
    #[tokio::test(start_paused = true)]
    async fn test_exceeding_declared_timeout_counts_as_none_and_logs_no_content() {
        let _guard = crate::test_support::start_recording();
        assert!(run(waiter(31, Some(30))).await.is_none());
        let lines = crate::test_support::recorded_lines_at_info_or_above();
        assert!(
            lines
                .iter()
                .any(|l| l.contains("did not answer on_command_approved in time")),
            "{lines:?}"
        );
        assert!(!lines.iter().any(|l| l.contains("early")));
    }

    /// Does not override `command_hook_timeout`: exercises the trait default.
    struct DefaultLimit {
        wait: Duration,
    }
    #[async_trait]
    impl McpExtension for DefaultLimit {
        async fn on_command_approved(
            &self,
            _ctx: McpCallContext,
            _command: ApprovedCommand,
        ) -> Option<CallToolResult> {
            tokio::time::sleep(self.wait).await;
            Some(CallToolResult::success(vec![ContentBlock::text("early")]))
        }
    }

    /// Issue #1656 AC 4: the trait default (no override) answers at 9 s and
    /// counts as `None` at 11 s.
    #[tokio::test(start_paused = true)]
    async fn test_trait_default_limit_is_ten_seconds() {
        for (secs, answered) in [(9, true), (11, false)] {
            let (cmd, _tx) = approved();
            let ext = DefaultLimit {
                wait: Duration::from_secs(secs),
            };
            let r = ExtensionSet::new(vec![Arc::new(ext)])
                .on_command_approved(&ctx(), &cmd)
                .await;
            assert_eq!(r.is_some(), answered, "{secs}s");
        }
    }

    /// Awaits the real outcome of the command; the limit is declared or default.
    struct OutcomeWaiter {
        declared: Option<Duration>,
    }
    #[async_trait]
    impl McpExtension for OutcomeWaiter {
        fn command_hook_timeout(&self) -> Duration {
            self.declared.unwrap_or(HOOK_TIMEOUT)
        }
        async fn on_command_approved(
            &self,
            _ctx: McpCallContext,
            command: ApprovedCommand,
        ) -> Option<CallToolResult> {
            Some(command.outcome().await)
        }
    }

    /// Issue #1656 AC 1: a hook awaiting `outcome()` for ~30 s is honoured
    /// with a sufficient declared limit and is `None` with the default.
    #[tokio::test(start_paused = true)]
    async fn test_hook_awaiting_outcome_beyond_ten_seconds() {
        for (declared, answered) in [(Some(Duration::from_secs(60)), true), (None, false)] {
            let (cmd, tx) = approved();
            let publisher = tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(30)).await;
                let _ = tx.send(Some(Ok(ActionOutcome::Approved {
                    summary: "done".into(),
                })));
                tx
            });
            let r = ExtensionSet::new(vec![Arc::new(OutcomeWaiter { declared })])
                .on_command_approved(&ctx(), &cmd)
                .await;
            assert_eq!(r.is_some(), answered, "{declared:?}");
            publisher.abort();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn test_panic_contained_with_non_default_timeout() {
        let w = Waiter {
            wait: Duration::from_secs(60),
            declared: Some(Duration::from_secs(120)),
            panic_after: true,
        };
        assert!(run(w).await.is_none());
    }
}
