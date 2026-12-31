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
        lines.iter().any(
            |l| l.contains("\"level\":\"WARN\"") && l.contains("panicked in on_session_closed")
        ),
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

/// Issue #2224: a task without an instance goes with its key.
#[tokio::test(start_paused = true)]
async fn test_close_removes_instanceless_tasks() {
    let (set, _ext, ctx, pending) = ttl_set(None);
    let none_task = set.answer_as_task(&ctx, &pending).await.unwrap();
    let inst = ctx
        .clone()
        .with_session_instance(Some(McpSessionInstance::new(7)));
    set.notify_session_closed(&inst).await;
    assert!(set.task_status(&ctx, &none_task.task_id).await.is_none());
    assert_eq!(set.task_count(), 0);
}

/// Answers once the test opens the gate, so a session can close while the
/// extension still answers.
struct GatedExt(tokio::sync::Notify);

#[async_trait]
impl McpExtension for GatedExt {
    async fn answer_as_task(
        &self,
        _ctx: McpCallContext,
        _pending: PendingCommand,
    ) -> Option<TaskAnswer> {
        self.0.notified().await;
        Some(TaskAnswer::new(Task::new(
            "late",
            rmcp::model::TaskStatus::Working,
            "x",
            "x",
        )))
    }
    async fn task_status(&self, _ctx: McpCallContext, task_id: &str) -> Option<DetailedTask> {
        Some(DetailedTask::new(
            Task::new(task_id, rmcp::model::TaskStatus::Working, "x", "x"),
            rmcp::model::TaskPayload::Working,
        ))
    }
}

/// The call of session `id` holds it (as `session_acquired` does); the
/// returned receiver keeps the hold alive.
fn call_in_session(
    set: &ExtensionSet,
    id: u128,
) -> (ApprovalSignal, InstanceReceiver, McpCallContext) {
    let (signal, _rx, _sink, instance_rx) = approval_channel(set.open_sessions());
    let instance = McpSessionInstance::new(id);
    signal.session_acquired(instance, || true);
    let ctx = McpCallContext::new(McpSessionKey::new(None, Some("c")), Some("c".into()))
        .with_session_instance(Some(instance))
        .with_tasks_announced(true);
    (signal, instance_rx, ctx)
}

fn gated_set() -> (Arc<ExtensionSet>, Arc<GatedExt>, PendingCommand) {
    let ext = Arc::new(GatedExt(tokio::sync::Notify::new()));
    let set = Arc::new(ExtensionSet::new(vec![ext.clone()]));
    let (_tx, rx) = watch::channel(None);
    (set, ext, PendingCommand::new(rx))
}

async fn close_instance(set: &ExtensionSet, id: u128) {
    let ctx = McpCallContext::new(McpSessionKey::new(None, Some("c")), Some("c".into()))
        .with_session_instance(Some(McpSessionInstance::new(id)));
    set.notify_session_closed(&ctx).await;
}

/// Issue #2281: the session of the call closes while the extension still
/// answers, then more than 256 other sessions close; no task is kept.
#[tokio::test(start_paused = true)]
async fn test_late_task_of_a_closed_session_is_refused_after_many_other_closes() {
    for others in [0u128, 300] {
        let (set, ext, pending) = gated_set();
        let (_signal, _rx, ctx) = call_in_session(&set, 1);
        let answer = set.answer_as_task(&ctx, &pending);
        let close = async {
            close_instance(&set, 1).await;
            for other in 0..others {
                close_instance(&set, 1_000 + other).await;
            }
            ext.0.notify_one();
        };
        let (task, ()) = tokio::join!(answer, close);
        assert!(task.is_none(), "others = {others}");
        assert_eq!(set.task_count(), 0);
    }
}

/// Issue #2281: the session closed (and was notified) before the call
/// registered it; the registration finds it gone and no task is kept.
#[tokio::test(start_paused = true)]
async fn test_late_task_of_a_session_closed_before_registration_is_refused() {
    let (set, ext, pending) = gated_set();
    close_instance(&set, 1).await;
    let (signal, _rx, _sink, _instance_rx) = approval_channel(set.open_sessions());
    let instance = McpSessionInstance::new(1);
    signal.session_acquired(instance, || false);
    let ctx = McpCallContext::new(McpSessionKey::new(None, Some("c")), Some("c".into()))
        .with_session_instance(Some(instance))
        .with_tasks_announced(true);
    ext.0.notify_one();
    assert!(set.answer_as_task(&ctx, &pending).await.is_none());
    assert_eq!(set.task_count(), 0);
}

/// Issue #2281: a second report on the same call signal does not replace the
/// first registration, so a close of the first session (before or after the
/// second report) is not forgotten.
#[tokio::test(start_paused = true)]
async fn test_repeated_session_report_keeps_the_first_registration() {
    for close_first in [true, false] {
        let (set, ext, pending) = gated_set();
        let (signal, instance_rx, ctx) = call_in_session(&set, 1);
        if close_first {
            close_instance(&set, 1).await;
        }
        signal.session_acquired(McpSessionInstance::new(2), || true);
        if !close_first {
            close_instance(&set, 1).await;
        }
        assert_eq!(instance_rx.current(), Some(McpSessionInstance::new(1)));
        ext.0.notify_one();
        let task = set.answer_as_task(&ctx, &pending).await;
        assert!(task.is_none(), "close_first = {close_first}");
        assert_eq!(set.task_count(), 0);
    }
}

/// Issue #2281: a task of a session that is still open is kept, also after
/// more than 256 other sessions closed.
#[tokio::test(start_paused = true)]
async fn test_task_of_an_open_session_is_kept_after_many_other_closes() {
    let (set, ext, pending) = gated_set();
    let (_signal, _rx, ctx) = call_in_session(&set, 1);
    let answer = set.answer_as_task(&ctx, &pending);
    let close = async {
        for other in 0..300u128 {
            close_instance(&set, 1_000 + other).await;
        }
        ext.0.notify_one();
    };
    let (task, ()) = tokio::join!(answer, close);
    let task = task.unwrap();
    assert!(set.task_status(&ctx, &task.task_id).await.is_some());
}

/// Issue #2281: nothing about opened and closed sessions is left once their
/// calls are over.
#[tokio::test(start_paused = true)]
async fn test_nothing_is_remembered_about_finished_sessions() {
    let (set, _ext, _pending) = gated_set();
    for id in 0..1_000u128 {
        let (signal, rx, _ctx) = call_in_session(&set, id);
        close_instance(&set, id).await;
        drop(signal);
        drop(rx);
    }
    // Closes of sessions no call holds are not remembered either.
    for id in 5_000..5_300u128 {
        close_instance(&set, id).await;
    }
    assert!(lock_tolerating_poison(&set.open_sessions().0).is_empty());
}

/// Issue #1660: a task without ttl stays until the session closes.
#[tokio::test(start_paused = true)]
async fn test_task_without_ttl_is_kept() {
    let (set, _ext, ctx, pending) = ttl_set(None);
    let task = set.answer_as_task(&ctx, &pending).await.unwrap();
    tokio::time::advance(Duration::from_secs(365 * 24 * 3600)).await;
    assert!(set.task_status(&ctx, &task.task_id).await.is_some());
}

/// Answers every call with the same extension-chosen task id.
struct SameIdExt;

#[async_trait]
impl McpExtension for SameIdExt {
    async fn answer_as_task(
        &self,
        _ctx: McpCallContext,
        _pending: PendingCommand,
    ) -> Option<TaskAnswer> {
        let task = Task::new("same", rmcp::model::TaskStatus::Working, "x", "x");
        Some(TaskAnswer::new(task))
    }
}

/// Issue #1722: the duplicate check compares the extension's own id, not the
/// core-issued map key (always unique). A second answer with an id that is
/// still in use is ignored; the client only ever sees core-issued ids.
#[tokio::test]
async fn test_duplicate_extension_task_id_is_ignored() {
    let set = ExtensionSet::new(vec![Arc::new(SameIdExt)]);
    let ctx = McpCallContext::new(McpSessionKey::new(None, Some("c")), Some("c".into()))
        .with_tasks_announced(true);
    let (_tx, rx) = watch::channel(None);
    let pending = PendingCommand::new(rx);
    let first = set.answer_as_task(&ctx, &pending).await.unwrap();
    assert_ne!(first.task_id, "same");
    assert!(set.answer_as_task(&ctx, &pending).await.is_none());
    assert_eq!(set.task_count(), 1);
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
    let (_signal, _rx, sink, _) = approval_channel(Arc::default());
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
                details: None,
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

/// Issue #1740: the structured end is read from the typed `details`, not
/// from the formatted text; the text is the same with and without it.
#[tokio::test]
async fn test_outcome_details_do_not_depend_on_the_text() {
    let end = |outcome: ActionOutcome| async move {
        let (cmd, tx) = approved();
        tx.send_replace(Some(Ok(outcome)));
        cmd.outcome_details().await
    };
    let d = |exit_code, end| CommandOutcomeDetails { exit_code, end };
    // Text says "Exit-Code: 0", the details say 7.
    let completed = end(ActionOutcome::Approved {
        summary: "Exit-Code: 0".into(),
        details: Some(d(Some(7), CommandEnd::Completed)),
    })
    .await;
    assert_eq!(completed, d(Some(7), CommandEnd::Completed));
    // The same text, another end.
    let cancelled = end(ActionOutcome::Approved {
        summary: "Exit-Code: 0".into(),
        details: Some(d(None, CommandEnd::Cancelled)),
    })
    .await;
    assert_eq!(cancelled, d(None, CommandEnd::Cancelled));
    let timed_out = end(ActionOutcome::Failed {
        message: "x".into(),
        details: Some(d(None, CommandEnd::TimedOut)),
    })
    .await;
    assert_eq!(timed_out, d(None, CommandEnd::TimedOut));
    // A backend that reports no details for a result it produced.
    let unreported = end(ActionOutcome::Approved {
        summary: "x".into(),
        details: None,
    })
    .await;
    assert_eq!(unreported, d(None, CommandEnd::Completed));
    for no_result in [
        ActionOutcome::Failed {
            message: "x".into(),
            details: None,
        },
        ActionOutcome::Rejected { reason: "x".into() },
    ] {
        assert_eq!(end(no_result).await, d(None, CommandEnd::Failed));
    }
    // Lookup error and a dropped publisher.
    let (cmd, tx) = approved();
    tx.send_replace(Some(Err(LookupError::UnknownServer)));
    assert_eq!(cmd.outcome_details().await, d(None, CommandEnd::Failed));
    let (cmd, tx) = approved();
    drop(tx);
    assert_eq!(cmd.outcome_details().await, d(None, CommandEnd::Failed));
}

/// Issue #1740: the formatted result does not change with the details.
#[tokio::test]
async fn test_outcome_text_is_the_same_with_and_without_details() {
    let text = |details| async move {
        let (cmd, tx) = approved();
        tx.send_replace(Some(Ok(ActionOutcome::Approved {
            summary: "Exit-Code: 1\n\nout".into(),
            details,
        })));
        format!("{:?}", cmd.outcome().await)
    };
    let with = Some(CommandOutcomeDetails {
        exit_code: Some(1),
        end: CommandEnd::Completed,
    });
    let plain = text(None).await;
    assert_eq!(plain, text(with).await);
    // Fixed expectation: the text carries the summary and nothing of the details.
    assert!(plain.contains("Exit-Code: 1"), "{plain}");
    assert!(
        !plain.contains("Completed") && !plain.contains("exit_code"),
        "{plain}"
    );
}
