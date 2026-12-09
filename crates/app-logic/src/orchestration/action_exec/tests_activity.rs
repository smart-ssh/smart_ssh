//! Activity events for observers (issue #1505): every action produces the
//! events matching its ledger entries, built from the same redacted content,
//! and a slow or broken observer never affects the session.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ssh_manager_core::ai::AiEvent;
use ssh_manager_core::audit::{LedgerEntryContent, LedgerSource};
use ssh_manager_core::ssh::mock::MockSftpSession;

use crate::activity::{
    ActivityDecisionOutcome, ActivityEvent, ActivityEventKind, ActivityHub, ActivityObserver,
    ActivityReporting, ActivitySessionKind, ActivitySource, ServerSnapshot,
};
use crate::events::TestEmitter;

use super::super::test_support::*;
use super::*;

pub(super) const WAIT: Duration = Duration::from_secs(30);

/// Forwards every event to a channel the test reads.
pub(super) struct Forward(Mutex<Sender<ActivityEvent>>);

impl ActivityObserver for Forward {
    fn on_event(&self, event: &ActivityEvent) {
        let _ = self.0.lock().unwrap().send(event.clone());
    }
}

struct Panicking;

impl ActivityObserver for Panicking {
    fn on_event(&self, _event: &ActivityEvent) {
        panic!("observer bug");
    }
}

/// Blocks until the test drops the sender.
struct Blocking(Mutex<Receiver<()>>);

impl ActivityObserver for Blocking {
    fn on_event(&self, _event: &ActivityEvent) {
        let _ = self.0.lock().unwrap().recv();
    }
}

pub(super) fn snapshot() -> ServerSnapshot {
    ServerSnapshot {
        id: "srv".into(),
        name: "Test".into(),
        host: "example.test".into(),
        port: 22,
        user: "deploy".into(),
        group_ids: vec![],
        group_names: vec![],
        tags: vec![],
    }
}

pub(super) fn with_hub(session: Session, hub: &Arc<ActivityHub>, incomplete: bool) -> Session {
    session
        .safety
        .redaction_incomplete
        .store(incomplete, std::sync::atomic::Ordering::SeqCst);
    session.with_activity_reporting(ActivityReporting::new(hub, "runtime-1".into(), snapshot()))
}

/// A session reporting to a recording observer.
fn observed(session: Session) -> (Session, Receiver<ActivityEvent>) {
    let (tx, rx) = channel();
    let hub = Arc::new(ActivityHub::new(vec![Arc::new(Forward(Mutex::new(tx)))]));
    hub.start_detached_worker();
    (with_hub(session, &hub, false), rx)
}

fn take(rx: &Receiver<ActivityEvent>, n: usize) -> Vec<ActivityEvent> {
    (0..n)
        .map(|i| {
            rx.recv_timeout(WAIT)
                .unwrap_or_else(|_| panic!("event {i} of {n} did not arrive"))
        })
        .collect()
}

/// Nothing but a probe is left in the queue: the probe event is the next one.
async fn assert_drained(session: &Session, rx: &Receiver<ActivityEvent>) {
    session
        .emit_session_ended(crate::activity::SessionEndReason::Closed)
        .await;
    let next = take(rx, 1).remove(0);
    assert!(
        matches!(next.kind, ActivityEventKind::SessionEnded { .. }),
        "unexpected extra event: {next:?}"
    );
}

pub(super) fn suggest(command: &str) -> AiAction {
    AiAction::SuggestCommand {
        command: command.to_string(),
    }
}

pub(super) async fn propose(
    session: &Session,
    action: AiAction,
    origin: ActionOrigin,
    emitter: &TestEmitter,
    confirmations: &ConfirmationRegistry<ActionId, ActionUserDecision>,
    action_id: ActionId,
) {
    handle_action_proposed(
        session,
        action_id,
        action,
        emitter,
        &NoApprovalObserver,
        &InMemoryProfileStore::default(),
        confirmations,
        origin,
        test_fresh_rejection_flag(),
    )
    .await;
}

/// All events belong to one action: they carry the same, non-empty id.
fn assert_one_action_id(events: &[ActivityEvent]) {
    let first = action_id_of(&events[0].kind);
    assert!(!first.is_empty());
    assert!(events.iter().all(|e| action_id_of(&e.kind) == first));
}

fn action_id_of(kind: &ActivityEventKind) -> &str {
    match kind {
        ActivityEventKind::CommandProposed { action_id, .. }
        | ActivityEventKind::Decision { action_id, .. }
        | ActivityEventKind::CommandExecuted { action_id, .. }
        | ActivityEventKind::FileRead { action_id, .. }
        | ActivityEventKind::FileWritten { action_id, .. } => action_id,
        other => panic!("no action id on {other:?}"),
    }
}

pub(super) fn session_allowing_all(transport: MockSshTransport) -> Session {
    session_with_ai_provider_allowing_everything(
        MockAiProvider::new(vec![AiEvent::Done]),
        transport,
    )
}

#[tokio::test]
async fn test_auto_approved_command_emits_proposed_decision_executed_with_one_action_id() {
    let session = session_allowing_all(
        MockSshTransport::default().with_response("ls -la", output("total 0")),
    );
    let (session, rx) = observed(session);
    propose(
        &session,
        suggest("ls -la"),
        ActionOrigin::Internal,
        &TestEmitter::default(),
        &ConfirmationRegistry::new(),
        Uuid::new_v4(),
    )
    .await;
    let events = take(&rx, 3);
    assert_drained(&session, &rx).await;
    assert!(matches!(
        &events[0].kind,
        ActivityEventKind::CommandProposed { command, .. } if command == "ls -la"
    ));
    assert!(matches!(
        &events[1].kind,
        ActivityEventKind::Decision {
            outcome: ActivityDecisionOutcome::AutoApproved,
            ..
        }
    ));
    let ActivityEventKind::CommandExecuted {
        stdout,
        exit_code,
        cancelled,
        ..
    } = &events[2].kind
    else {
        panic!("{events:?}")
    };
    assert_eq!(stdout, "total 0");
    assert_eq!(*exit_code, Some(0));
    assert!(!cancelled);
    assert_one_action_id(&events);
    for e in &events {
        assert_eq!(e.source, ActivitySource::Ai);
        assert_eq!(e.session.runtime_session_id, "runtime-1");
        assert!(!e.redaction_incomplete);
    }
}

#[tokio::test]
async fn test_confirmed_command_emits_decision_by_user_between_proposal_and_execution() {
    let session = test_session(
        vec![AiEvent::Done],
        MockSshTransport::default().with_response("ls", output("x")),
    );
    let (session, rx) = observed(session);
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    tokio::join!(
        propose(
            &session,
            suggest("ls"),
            ActionOrigin::Internal,
            &emitter,
            &confirmations,
            Uuid::new_v4(),
        ),
        approve_first_proposed_action(&emitter, &confirmations)
    );
    let events = take(&rx, 3);
    assert_drained(&session, &rx).await;
    assert!(matches!(
        &events[0].kind,
        ActivityEventKind::CommandProposed { .. }
    ));
    assert_eq!(events[0].source, ActivitySource::Ai);
    assert!(matches!(
        &events[1].kind,
        ActivityEventKind::Decision {
            outcome: ActivityDecisionOutcome::Confirmed,
            ..
        }
    ));
    assert_eq!(events[1].source, ActivitySource::User);
    assert!(matches!(
        &events[2].kind,
        ActivityEventKind::CommandExecuted { .. }
    ));
    assert_one_action_id(&events);
}

#[tokio::test]
async fn test_edited_then_confirmed_command_emits_both_proposals_under_one_action_id() {
    let session = test_session(
        vec![AiEvent::Done],
        MockSshTransport::default().with_response("echo ok", output("ok")),
    );
    let (session, rx) = observed(session);
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    tokio::join!(
        propose(
            &session,
            suggest("ls"),
            ActionOrigin::Internal,
            &emitter,
            &confirmations,
            Uuid::new_v4(),
        ),
        respond_to_first_proposed_action(
            &emitter,
            &confirmations,
            ActionUserDecision::EditThenApprove {
                command: "echo ok".to_string(),
            }
        )
    );
    let events = take(&rx, 4);
    assert_drained(&session, &rx).await;
    assert!(matches!(
        &events[0].kind,
        ActivityEventKind::CommandProposed { command, .. } if command == "ls"
    ));
    assert!(matches!(
        &events[1].kind,
        ActivityEventKind::CommandProposed { command, .. } if command == "echo ok"
    ));
    assert_eq!(events[1].source, ActivitySource::User);
    assert!(matches!(
        &events[2].kind,
        ActivityEventKind::Decision {
            outcome: ActivityDecisionOutcome::Confirmed,
            ..
        }
    ));
    assert!(matches!(
        &events[3].kind,
        ActivityEventKind::CommandExecuted { command, .. } if command == "echo ok"
    ));
    assert_one_action_id(&events);
}

#[tokio::test]
async fn test_rejected_command_emits_proposal_and_rejection_without_execution() {
    let session = test_session(vec![AiEvent::Done], MockSshTransport::default());
    let (session, rx) = observed(session);
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    tokio::join!(
        propose(
            &session,
            suggest("ls"),
            ActionOrigin::Internal,
            &emitter,
            &confirmations,
            Uuid::new_v4(),
        ),
        deny_first_proposed_action(&emitter, &confirmations)
    );
    let events = take(&rx, 2);
    assert_drained(&session, &rx).await;
    assert!(matches!(
        &events[0].kind,
        ActivityEventKind::CommandProposed { .. }
    ));
    assert!(matches!(
        &events[1].kind,
        ActivityEventKind::Decision {
            outcome: ActivityDecisionOutcome::Rejected,
            ..
        }
    ));
    assert_eq!(events[1].source, ActivitySource::User);
    assert_one_action_id(&events);
}

#[tokio::test]
async fn test_timed_out_confirmation_emits_rejection_with_timeout_code() {
    let session = test_session(vec![AiEvent::Done], MockSshTransport::default());
    let (session, rx) = observed(session);
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    tokio::time::pause();
    let action = propose(
        &session,
        suggest("ls"),
        ActionOrigin::Internal,
        &emitter,
        &confirmations,
        Uuid::new_v4(),
    );
    let advancer = async {
        loop {
            if session.conn.pending_action.lock().unwrap().is_some() {
                break;
            }
            tokio::task::yield_now().await;
        }
        tokio::time::advance(PENDING_ACTION_CONFIRM_TIMEOUT + Duration::from_secs(1)).await;
    };
    tokio::join!(action, advancer);
    tokio::time::resume();
    let events = take(&rx, 2);
    assert_drained(&session, &rx).await;
    let ActivityEventKind::Decision { outcome, code, .. } = &events[1].kind else {
        panic!("{events:?}")
    };
    assert_eq!(*outcome, ActivityDecisionOutcome::Rejected);
    assert_eq!(code.as_deref(), Some("TIMEOUT"));
    assert_one_action_id(&events);
}

#[tokio::test]
async fn test_mcp_command_events_have_source_mcp_agent_and_session_start_names_the_client() {
    let session =
        session_allowing_all(MockSshTransport::default().with_response("ls", output("x")));
    let (session, rx) = observed(session);
    session
        .emit_session_started(ActivitySessionKind::Mcp, Some("Claude Code"))
        .await;
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    // MCP-originated actions always need the user's confirmation.
    tokio::join!(
        propose(
            &session,
            suggest("ls"),
            ActionOrigin::Mcp {
                client_name: Some("Claude Code".to_string()),
            },
            &emitter,
            &confirmations,
            Uuid::new_v4(),
        ),
        approve_first_proposed_action(&emitter, &confirmations)
    );
    let events = take(&rx, 4);
    assert_drained(&session, &rx).await;
    let ActivityEventKind::SessionStarted {
        kind,
        mcp_client,
        server,
        ..
    } = &events[0].kind
    else {
        panic!("{events:?}")
    };
    assert_eq!(*kind, ActivitySessionKind::Mcp);
    assert_eq!(mcp_client.as_deref(), Some("Claude Code"));
    assert_eq!(server.host, "example.test");
    assert_eq!(events[1].source, ActivitySource::McpAgent);
    assert_eq!(events[2].source, ActivitySource::User);
    // Same attribution as the ledger: the execution follows the user's approval.
    assert_eq!(events[3].source, ActivitySource::User);
    assert_one_action_id(&events[1..]);
}

#[tokio::test]
async fn test_file_read_event_has_size_and_hash_but_no_content() {
    let session = session_allowing_all(MockSshTransport::default());
    let (session, rx) = observed(session);
    session
        .set_sftp_for_tests(Box::new(
            MockSftpSession::new()
                .with_file("/home/deploy/app.conf", b"CONTENT-MARKER-4711".to_vec()),
        ))
        .await;
    propose(
        &session,
        AiAction::ReadRemoteFile {
            path: "/home/deploy/app.conf".to_string(),
        },
        ActionOrigin::Internal,
        &TestEmitter::default(),
        &ConfirmationRegistry::new(),
        Uuid::new_v4(),
    )
    .await;
    let events = take(&rx, 1);
    assert_drained(&session, &rx).await;
    let ActivityEventKind::FileRead {
        path, size, sha256, ..
    } = &events[0].kind
    else {
        panic!("{events:?}")
    };
    assert_eq!(path, "/home/deploy/app.conf");
    assert_eq!(*size, Some(19));
    assert_eq!(sha256.as_deref().map(str::len), Some(64));
    assert!(!format!("{events:?}").contains("CONTENT-MARKER-4711"));
}

#[tokio::test]
async fn test_file_write_event_has_backup_path_and_hashes_but_no_content() {
    let path = "/home/deploy/app.conf";
    let session = session_allowing_all(MockSshTransport::default());
    let (session, rx) = observed(session);
    session
        .set_sftp_for_tests(Box::new(
            MockSftpSession::new().with_file(path, b"OLD-MARKER-1 body".to_vec()),
        ))
        .await;
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    tokio::join!(
        propose(
            &session,
            AiAction::WriteRemoteFile {
                path: path.to_string(),
                content: "NEW-MARKER-2 body".to_string(),
            },
            ActionOrigin::Internal,
            &emitter,
            &confirmations,
            Uuid::new_v4(),
        ),
        approve_first_proposed_action(&emitter, &confirmations)
    );
    // Decision (confirmed) and the write itself.
    let events = take(&rx, 2);
    assert_drained(&session, &rx).await;
    let ActivityEventKind::FileWritten {
        backup_path,
        size_before,
        size_after,
        sha256_before,
        sha256_after,
        sudo,
        ..
    } = &events[1].kind
    else {
        panic!("{events:?}")
    };
    assert!(backup_path
        .as_deref()
        .unwrap()
        .starts_with("/home/deploy/app.conf.smartssh-backup-"));
    assert_eq!(*size_before, Some(17));
    assert_eq!(*size_after, Some(17));
    assert_eq!(sha256_before.as_deref().map(str::len), Some(64));
    assert_ne!(sha256_before, sha256_after);
    assert!(!sudo);
    let dump = format!("{events:?}");
    assert!(!dump.contains("OLD-MARKER-1") && !dump.contains("NEW-MARKER-2"));
}

#[tokio::test]
async fn test_secrets_in_output_pattern_and_extension_known_are_masked_in_the_event() {
    let session = session_allowing_all(MockSshTransport::default().with_response(
        "cat db.conf",
        output("password=hunter2geheim token=EXTENSION-ONLY-SECRET-9"),
    ));
    session
        .redactor
        .add_secret_values(&[secrecy::SecretString::from(
            "EXTENSION-ONLY-SECRET-9".to_string(),
        )]);
    let (session, rx) = observed(session);
    propose(
        &session,
        suggest("cat db.conf"),
        ActionOrigin::Internal,
        &TestEmitter::default(),
        &ConfirmationRegistry::new(),
        Uuid::new_v4(),
    )
    .await;
    let events = take(&rx, 3);
    assert_drained(&session, &rx).await;
    let dump = format!("{events:?}");
    assert!(!dump.contains("hunter2geheim"), "{dump}");
    assert!(!dump.contains("EXTENSION-ONLY-SECRET-9"), "{dump}");
    assert!(matches!(
        &events[2].kind,
        ActivityEventKind::CommandExecuted { .. }
    ));
}

#[tokio::test]
async fn test_secret_in_command_text_is_masked_in_the_proposal_event() {
    let session = session_allowing_all(MockSshTransport::default());
    session
        .redactor
        .add_secret_values(&[secrecy::SecretString::from("CMD-SECRET-77".to_string())]);
    let (session, rx) = observed(session);
    propose(
        &session,
        suggest("login --pass CMD-SECRET-77"),
        ActionOrigin::Internal,
        &TestEmitter::default(),
        &ConfirmationRegistry::new(),
        Uuid::new_v4(),
    )
    .await;
    let events = take(&rx, 3);
    assert_drained(&session, &rx).await;
    assert!(!format!("{events:?}").contains("CMD-SECRET-77"));
}

#[tokio::test]
async fn test_incomplete_redaction_is_flagged_on_the_event() {
    let (tx, rx) = channel();
    let hub = Arc::new(ActivityHub::new(vec![Arc::new(Forward(Mutex::new(tx)))]));
    hub.start_detached_worker();
    let session = with_hub(
        session_allowing_all(MockSshTransport::default()),
        &hub,
        true,
    );
    session
        .emit_session_ended(crate::activity::SessionEndReason::Closed)
        .await;
    assert!(take(&rx, 1)[0].redaction_incomplete);
}

/// Zero cost: without an observer no event is constructed, even though the
/// same command flow runs (and with one, the counter does move).
#[tokio::test]
async fn test_without_observer_no_event_is_constructed() {
    crate::activity::CONSTRUCTED.with(|c| c.set(0));
    let session =
        session_allowing_all(MockSshTransport::default().with_response("ls", output("x")));
    let inactive = Arc::new(ActivityHub::default());
    let session = with_hub(session, &inactive, false);
    assert!(!session.activity_active());
    propose(
        &session,
        suggest("ls"),
        ActionOrigin::Internal,
        &TestEmitter::default(),
        &ConfirmationRegistry::new(),
        Uuid::new_v4(),
    )
    .await;
    session
        .emit_session_started(ActivitySessionKind::Terminal, None)
        .await;
    assert_eq!(crate::activity::CONSTRUCTED.with(|c| c.get()), 0);

    let session =
        session_allowing_all(MockSshTransport::default().with_response("ls", output("x")));
    let (session, rx) = observed(session);
    propose(
        &session,
        suggest("ls"),
        ActionOrigin::Internal,
        &TestEmitter::default(),
        &ConfirmationRegistry::new(),
        Uuid::new_v4(),
    )
    .await;
    take(&rx, 3);
    assert_eq!(crate::activity::CONSTRUCTED.with(|c| c.get()), 3);
}

#[tokio::test]
async fn test_panicking_observer_neither_breaks_the_command_nor_starves_other_observers() {
    let (tx, rx) = channel();
    let hub = Arc::new(ActivityHub::new(vec![
        Arc::new(Panicking),
        Arc::new(Forward(Mutex::new(tx))),
    ]));
    hub.start_detached_worker();
    let transport = MockSshTransport::default().with_response("ls", output("x"));
    let executed = transport.executed_handle();
    let session = with_hub(session_allowing_all(transport), &hub, false);
    propose(
        &session,
        suggest("ls"),
        ActionOrigin::Internal,
        &TestEmitter::default(),
        &ConfirmationRegistry::new(),
        Uuid::new_v4(),
    )
    .await;
    assert_eq!(executed.lock().unwrap().as_slice(), ["ls"]);
    assert_eq!(take(&rx, 3).len(), 3);
}

#[tokio::test]
async fn test_blocking_observer_does_not_delay_commands_and_dropped_events_are_counted() {
    let (release, blocked) = channel::<()>();
    let hub = Arc::new(ActivityHub::with_capacity(
        vec![Arc::new(Blocking(Mutex::new(blocked)))],
        1,
    ));
    hub.start_detached_worker();
    let transport = MockSshTransport::default().with_response("ls", output("x"));
    let executed = transport.executed_handle();
    let session = with_hub(session_allowing_all(transport), &hub, false);
    let run = async {
        for _ in 0..3 {
            propose(
                &session,
                suggest("ls"),
                ActionOrigin::Internal,
                &TestEmitter::default(),
                &ConfirmationRegistry::new(),
                Uuid::new_v4(),
            )
            .await;
        }
    };
    tokio::time::timeout(WAIT, run)
        .await
        .expect("a blocked observer must not block the session");
    assert_eq!(executed.lock().unwrap().len(), 3);
    // 9 events, at most one in the observer and one queued.
    assert!(hub.dropped_events() >= 7, "{}", hub.dropped_events());
    drop(release);
}

/// The default hub (Community) has no observer and no queue consumer.
#[test]
fn test_default_hub_is_inactive() {
    let hub = ActivityHub::default();
    assert!(!hub.is_active());
    assert_eq!(hub.dropped_events(), 0);
}

/// Issue #1533: rebuilds the session's redactor against `store` and returns
/// the flag the next event carries.
async fn flag_after_rebuild(
    started_incomplete: bool,
    store: &crate::test_support::InMemoryProfileStore,
) -> bool {
    let (tx, rx) = channel();
    let hub = Arc::new(ActivityHub::new(vec![Arc::new(Forward(Mutex::new(tx)))]));
    hub.start_detached_worker();
    let session = with_hub(
        session_allowing_all(MockSshTransport::default()),
        &hub,
        started_incomplete,
    );
    let server_id = session.server_id;
    let manager = crate::session::SessionManager::new();
    let id = Uuid::new_v4();
    manager.insert(id, Arc::new(session));
    crate::session_extension::rebuild_redactors_for_sessions(
        &manager,
        store,
        Arc::new(crate::test_support::InMemoryCredentialStore::new()),
        None,
        server_id,
    )
    .await;
    manager
        .get(id)
        .unwrap()
        .emit_session_ended(crate::activity::SessionEndReason::Closed)
        .await;
    take(&rx, 1)[0].redaction_incomplete
}

#[tokio::test]
async fn test_failing_rebuild_marks_later_events_incomplete() {
    let store = crate::test_support::InMemoryProfileStore::new();
    store
        .fail_get_server
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(flag_after_rebuild(false, &store).await);
}

#[tokio::test]
async fn test_complete_rebuild_clears_the_incomplete_flag_on_events() {
    // Server not stored: no groups, a complete lookup.
    let store = crate::test_support::InMemoryProfileStore::new();
    assert!(!flag_after_rebuild(true, &store).await);
}

/// Two started sessions in a manager, both reporting to `hub`. Their
/// `SessionStarted` events are queued already.
async fn manager_with_two(hub: &Arc<ActivityHub>) -> crate::session::SessionManager {
    let manager = crate::session::SessionManager::default();
    for _ in 0..2 {
        let session = with_hub(
            session_allowing_all(MockSshTransport::default()),
            hub,
            false,
        );
        session
            .emit_session_started(ActivitySessionKind::Terminal, None)
            .await;
        manager.insert(Uuid::new_v4(), Arc::new(session));
    }
    manager
}

/// Issue #1532: the exit sequence emits one `AppExit` per open session and
/// the worker delivers queued events before the shutdown completes.
#[tokio::test]
async fn test_app_exit_emits_one_session_ended_per_session_and_drains_the_queue() {
    let (tx, rx) = channel();
    let hub = Arc::new(ActivityHub::new(vec![Arc::new(Forward(Mutex::new(tx)))]));
    let sup = crate::tasks::TaskSupervisor::new();
    hub.start_worker(&sup.app_scope());
    let manager = manager_with_two(&hub).await;
    manager.emit_app_exit_activity().await;
    let reports = sup.shutdown(Duration::from_secs(3)).await;
    assert!(reports.iter().all(|r| !r.timed_out));
    // Everything arrived by the time the shutdown returned.
    // Per session: the connection ends (issue #1507), then the session.
    let events: Vec<_> = rx.try_iter().collect();
    assert_eq!(events.len(), 6, "{events:?}");
    // Each start comes before any end.
    assert!(events[..2]
        .iter()
        .all(|e| matches!(e.kind, ActivityEventKind::SessionStarted { .. })));
    let ended: Vec<_> = events[2..]
        .iter()
        .filter(|e| !matches!(e.kind, ActivityEventKind::Connection { .. }))
        .collect();
    assert_eq!(ended.len(), 2);
    for event in ended {
        assert!(matches!(
            event.kind,
            ActivityEventKind::SessionEnded {
                reason: crate::activity::SessionEndReason::AppExit
            }
        ));
    }
}

/// Events queued before the cancellation are delivered, not dropped: the
/// observer holds the first event while the rest queues up and the scope is
/// cancelled, so only the drain can deliver the others.
#[tokio::test]
async fn test_events_queued_before_cancellation_are_delivered_by_the_shutdown() {
    struct Gate {
        first: Mutex<Option<Receiver<()>>>,
        seen: Mutex<Sender<()>>,
        out: Mutex<Sender<ActivityEvent>>,
    }
    impl ActivityObserver for Gate {
        fn on_event(&self, event: &ActivityEvent) {
            if let Some(release) = self.first.lock().unwrap().take() {
                let _ = self.seen.lock().unwrap().send(());
                let _ = release.recv();
            }
            let _ = self.out.lock().unwrap().send(event.clone());
        }
    }
    let (release_tx, release_rx) = channel();
    let (seen_tx, seen_rx) = channel();
    let (out_tx, out_rx) = channel();
    let hub = Arc::new(ActivityHub::new(vec![Arc::new(Gate {
        first: Mutex::new(Some(release_rx)),
        seen: Mutex::new(seen_tx),
        out: Mutex::new(out_tx),
    })]));
    let sup = crate::tasks::TaskSupervisor::new();
    let scope = sup.app_scope();
    hub.start_worker(&scope);
    let session = with_hub(
        session_allowing_all(MockSshTransport::default()),
        &hub,
        false,
    );
    session
        .emit_session_started(ActivitySessionKind::Terminal, None)
        .await;
    seen_rx.recv_timeout(WAIT).expect("worker holds event 1");
    for _ in 0..4 {
        session
            .emit_session_started(ActivitySessionKind::Terminal, None)
            .await;
    }
    scope.cancel();
    release_tx.send(()).unwrap();
    let reports = sup.shutdown(Duration::from_secs(30)).await;
    assert!(reports.iter().all(|r| !r.timed_out));
    assert_eq!(out_rx.try_iter().count(), 5);
}

/// A blocking observer does not hold up the exit beyond the timeout.
#[tokio::test]
async fn test_blocking_observer_does_not_delay_exit_beyond_the_shutdown_timeout() {
    let (release, blocked) = channel::<()>();
    let hub = Arc::new(ActivityHub::new(vec![Arc::new(Blocking(Mutex::new(
        blocked,
    )))]));
    let sup = crate::tasks::TaskSupervisor::new();
    hub.start_worker(&sup.app_scope());
    let manager = manager_with_two(&hub).await;
    manager.emit_app_exit_activity().await;
    let started = std::time::Instant::now();
    let reports = sup.shutdown(Duration::from_millis(300)).await;
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(reports.iter().any(|r| r.timed_out));
    drop(release);
}

/// Without an observer nothing is built at exit.
#[tokio::test]
async fn test_app_exit_without_observer_constructs_no_event() {
    crate::activity::CONSTRUCTED.with(|c| c.set(0));
    let hub = Arc::new(ActivityHub::default());
    manager_with_two(&hub).await.emit_app_exit_activity().await;
    assert_eq!(crate::activity::CONSTRUCTED.with(|c| c.get()), 0);
}

/// Issue #1539: a session still connecting (no `SessionStarted`) gets no end.
#[tokio::test]
async fn test_app_exit_skips_sessions_that_have_not_started() {
    let (tx, rx) = channel();
    let hub = Arc::new(ActivityHub::new(vec![Arc::new(Forward(Mutex::new(tx)))]));
    let sup = crate::tasks::TaskSupervisor::new();
    hub.start_worker(&sup.app_scope());
    let manager = manager_with_two(&hub).await;
    manager.insert(
        Uuid::new_v4(),
        Arc::new(with_hub(
            session_allowing_all(MockSshTransport::default()),
            &hub,
            false,
        )),
    );
    manager.emit_app_exit_activity().await;
    sup.shutdown_app(Duration::from_secs(3)).await;
    let ends = rx
        .try_iter()
        .filter(|e| matches!(e.kind, ActivityEventKind::SessionEnded { .. }))
        .count();
    assert_eq!(ends, 2);
}

/// Issue #1539: a session scope that never ends does not use up the app
/// scope's drain budget; a task pushing while it is cancelled delivers
/// before the session's end event.
#[tokio::test]
async fn test_hanging_session_scope_does_not_starve_the_drain_and_events_precede_the_end() {
    let (tx, rx) = channel();
    let hub = Arc::new(ActivityHub::new(vec![Arc::new(Forward(Mutex::new(tx)))]));
    let sup = crate::tasks::TaskSupervisor::new();
    hub.start_worker(&sup.app_scope());
    let session = Arc::new(with_hub(
        session_allowing_all(MockSshTransport::default()),
        &hub,
        false,
    ));
    session
        .emit_session_started(ActivitySessionKind::Terminal, None)
        .await;
    let id = Uuid::new_v4();
    let manager = crate::session::SessionManager::default();
    manager.insert(id, session.clone());
    let scope = sup.session_scope(id);
    // Pushes an event once cancelled (a decision written during the cancel).
    let pusher = session.clone();
    let (armed_tx, armed_rx) = tokio::sync::oneshot::channel::<()>();
    scope.spawn("push-on-cancel", async move {
        struct OnDrop(Arc<Session>);
        impl Drop for OnDrop {
            fn drop(&mut self) {
                // Synchronous, so the push is queued before the scope's
                // cancellation completes.
                futures::executor::block_on(self.0.emit_activity_for_content(
                    LedgerSource::Ai,
                    &LedgerEntryContent::AiMessage {
                        text: "late".into(),
                    },
                    None,
                ));
            }
        }
        let _g = OnDrop(pusher);
        let _ = armed_tx.send(());
        std::future::pending::<()>().await;
    });
    // The guard exists before the cancel (a never-polled task has none).
    tokio::time::timeout(WAIT, armed_rx)
        .await
        .expect("task started")
        .unwrap();
    // A second scope that never ends (blocking task ignores cancellation).
    let (release, blocked) = channel::<()>();
    let hang = sup.session_scope(Uuid::new_v4());
    hang.spawn_blocking("hang", move || {
        let _ = blocked.recv();
    });
    let t = std::time::Instant::now();
    manager
        .shutdown_for_exit(
            &sup,
            crate::tasks::ExitBudget {
                sessions: Duration::from_millis(300),
                end_events: Duration::from_secs(1),
                drain: Duration::from_secs(3),
            },
        )
        .await;
    assert!(t.elapsed() < Duration::from_secs(5));
    let kinds: Vec<_> = rx.try_iter().map(|e| e.kind).collect();
    let end = kinds
        .iter()
        .position(|k| matches!(k, ActivityEventKind::SessionEnded { .. }))
        .expect("end delivered");
    let mcp_start = kinds
        .iter()
        .position(|k| matches!(k, ActivityEventKind::AiMessage { .. }))
        .unwrap_or_else(|| panic!("pushed event delivered: {kinds:?}"));
    assert!(mcp_start < end, "{kinds:?}");
    drop(release);
}

/// Issue #1539: a task of the same session that outlives its scope's
/// deadline and pushes while the worker still drains is dropped once the
/// end was queued.
#[tokio::test]
async fn test_no_event_follows_the_session_end_when_its_own_scope_times_out() {
    let (tx, rx) = channel();
    let hub = Arc::new(ActivityHub::new(vec![Arc::new(Forward(Mutex::new(tx)))]));
    let sup = crate::tasks::TaskSupervisor::new();
    hub.start_worker(&sup.app_scope());
    let session = Arc::new(with_hub(
        session_allowing_all(MockSshTransport::default()),
        &hub,
        false,
    ));
    session
        .emit_session_started(ActivitySessionKind::Terminal, None)
        .await;
    let id = Uuid::new_v4();
    let manager = crate::session::SessionManager::default();
    manager.insert(id, session.clone());
    // The same session's task ignores the cancellation (scope times out).
    let (release, blocked) = channel::<()>();
    sup.session_scope(id).spawn_blocking("hang", move || {
        let _ = blocked.recv();
    });
    sup.shutdown_sessions(Duration::from_millis(200)).await;
    manager.emit_app_exit_activity().await;
    // The worker still drains: this late push must not follow the end.
    session
        .emit_session_started(ActivitySessionKind::Mcp, None)
        .await;
    sup.shutdown_app(Duration::from_secs(3)).await;
    let kinds: Vec<_> = rx.try_iter().map(|e| e.kind).collect();
    let end = kinds
        .iter()
        .position(|k| matches!(k, ActivityEventKind::SessionEnded { .. }))
        .expect("end delivered");
    assert_eq!(end, kinds.len() - 1, "{kinds:?}");
    drop(release);
}

/// Issue #1545: a start emitted after the exit began (between phase 1 and
/// the end step, or after the end step) queues nothing, so no start is left
/// without an end; a session started before still gets one start and one end.
#[tokio::test]
async fn test_start_after_exit_began_is_refused_and_started_sessions_end_once() {
    let (tx, rx) = channel();
    let hub = Arc::new(ActivityHub::new(vec![Arc::new(Forward(Mutex::new(tx)))]));
    let sup = crate::tasks::TaskSupervisor::new();
    hub.start_worker(&sup.app_scope());
    let manager = manager_with_two(&hub).await;
    let mk = || {
        Arc::new(with_hub(
            session_allowing_all(MockSshTransport::default()),
            &hub,
            false,
        ))
    };
    // Connect in flight: inserted before the exit, starts after it began.
    let before_end = mk();
    manager.insert(Uuid::new_v4(), before_end.clone());
    let after_end = mk();
    manager.insert(Uuid::new_v4(), after_end.clone());
    let budget = crate::tasks::ExitBudget::default();
    // A task of a session scope that emits its start while `shutdown_sessions`
    // is still waiting for it, i.e. between phase 1 and the end step.
    let (go, go_rx) = channel::<()>();
    let handle = tokio::runtime::Handle::current();
    let in_flight = before_end.clone();
    let spawned = sup
        .session_scope(Uuid::new_v4())
        .spawn_blocking("late-start", move || {
            let _ = go_rx.recv();
            handle.block_on(in_flight.emit_session_started(ActivitySessionKind::Terminal, None));
        });
    assert!(spawned);
    let exit = manager.shutdown_for_exit(&sup, budget);
    tokio::pin!(exit);
    // Poll the exit once: it sets the flag synchronously, then waits for the
    // blocking task. No manual `begin_exit` here.
    tokio::select! {
        biased;
        () = &mut exit => panic!("exit must wait for the blocking task"),
        () = std::future::ready(()) => {}
    }
    go.send(()).expect("task alive");
    exit.await;
    after_end
        .emit_session_started(ActivitySessionKind::Terminal, None)
        .await;
    // Inserted after the exit began.
    let late = mk();
    manager.insert(Uuid::new_v4(), late.clone());
    late.emit_session_started(ActivitySessionKind::Terminal, None)
        .await;
    sup.shutdown_app(Duration::from_secs(3)).await;
    let events: Vec<_> = rx.try_iter().collect();
    let starts = events
        .iter()
        .filter(|e| matches!(e.kind, ActivityEventKind::SessionStarted { .. }))
        .count();
    let ends = events
        .iter()
        .filter(|e| matches!(e.kind, ActivityEventKind::SessionEnded { .. }))
        .count();
    assert_eq!((starts, ends), (2, 2), "{events:?}");
}

/// Runs one confirmed `WriteRemoteFile` against `sftp` and returns the
/// recorded `FileWritten` fields (`backup_path`, `sha256_before`).
async fn confirmed_write(
    sftp: &MockSftpSession,
    path: &str,
    sudo: bool,
) -> (Option<String>, Option<String>) {
    let (backup, _, before) = confirmed_write_with_size(sftp, path, sudo).await;
    (backup, before)
}

/// Like [`confirmed_write`], plus the recorded `bytes_before`.
async fn confirmed_write_with_size(
    sftp: &MockSftpSession,
    path: &str,
    sudo: bool,
) -> (Option<String>, Option<u64>, Option<String>) {
    let transport = MockSshTransport::default()
        .with_prefix_response("sudo -S sh -c 'ulimit -f ", output(""))
        .with_prefix_response("sudo -S ln -nT ", output(""))
        .with_prefix_response("sudo -S rm -f ", output(""))
        .with_prefix_response("sudo -S install -m ", output(""));
    let mut session = session_allowing_all(transport);
    if sudo {
        session
            .set_sudo_password_for_tests(Some(secrecy::SecretString::from("hunter2".to_string())));
    }
    let (session, rx) = observed(session);
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    tokio::join!(
        propose(
            &session,
            AiAction::WriteRemoteFile {
                path: path.to_string(),
                content: "new".to_string(),
            },
            ActionOrigin::Internal,
            &emitter,
            &confirmations,
            Uuid::new_v4(),
        ),
        approve_first_proposed_action(&emitter, &confirmations)
    );
    let events = take(&rx, 2);
    let ActivityEventKind::FileWritten {
        backup_path,
        size_before,
        sha256_before,
        ..
    } = &events[1].kind
    else {
        panic!("{events:?}")
    };
    (backup_path.clone(), *size_before, sha256_before.clone())
}

fn sha256_of(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Issue #1714: the backup of a file larger than one chunk is a byte-exact
/// copy, `sha256_before` is the hash of the original, and the old file is
/// never read in one piece.
#[tokio::test]
async fn test_backup_of_a_multi_chunk_file_is_exact_and_read_in_bounded_pieces() {
    let path = "/home/deploy/big.bin";
    let original: Vec<u8> = (0..(2 * 256 * 1024 + 123))
        .map(|i| (i % 251) as u8)
        .collect();
    let sftp = MockSftpSession::new().with_file(path, original.clone());
    let (backup, before) = confirmed_write(&sftp, path, false).await;
    let backup = backup.expect("backup path");
    assert_eq!(sftp.file_content(&backup), Some(original.clone()));
    assert_eq!(before, Some(sha256_of(&original)));
    let calls = sftp.calls();
    assert!(
        !calls.iter().any(|c| c.starts_with("read_file ")),
        "{calls:?}"
    );
    assert!(
        calls.iter().filter(|c| c.starts_with("read_range")).count() >= 3,
        "{calls:?}"
    );
}

/// Issue #1791: the size and the hash of the old content come from the same
/// backup copy: when the file changed after the confirmation `stat`, the
/// record carries the size of the bytes hashed, not the earlier one.
#[tokio::test]
async fn test_backup_size_and_hash_in_the_record_describe_the_same_bytes() {
    let path = "/home/deploy/moving.conf";
    let current = b"twelve bytes".to_vec();
    let sftp = MockSftpSession::new()
        .with_file(path, current.clone())
        .with_first_stat_size(path, 3);
    let (_, bytes_before, before) = confirmed_write_with_size(&sftp, path, false).await;
    assert_eq!(bytes_before, Some(current.len() as u64));
    assert_eq!(before, Some(sha256_of(&current)));
}

/// Issue #1791: for an unchanged file `bytes_before` is the file size.
#[tokio::test]
async fn test_unchanged_file_records_its_size_as_bytes_before() {
    let path = "/home/deploy/steady.conf";
    let sftp = MockSftpSession::new().with_file(path, b"old!".to_vec());
    let (_, bytes_before, _) = confirmed_write_with_size(&sftp, path, false).await;
    assert_eq!(bytes_before, Some(4));
}

/// Issue #1714: an empty existing file still gets an (empty) backup.
#[tokio::test]
async fn test_backup_of_an_empty_file_is_an_empty_file() {
    let path = "/home/deploy/empty.conf";
    let sftp = MockSftpSession::new().with_file(path, Vec::new());
    let (backup, before) = confirmed_write(&sftp, path, false).await;
    assert_eq!(sftp.file_content(&backup.unwrap()), Some(Vec::new()));
    assert_eq!(before, Some(sha256_of(b"")));
}

/// Issue #1714: a read error during the backup fails the write before the
/// target is touched.
#[tokio::test]
async fn test_backup_read_error_leaves_the_target_untouched() {
    let path = "/home/deploy/app.conf";
    let sftp = MockSftpSession::new()
        .with_file(path, b"old".to_vec())
        .with_read_failure(path);
    let session = session_allowing_all(MockSshTransport::default());
    let (session, _rx) = observed(session);
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    tokio::join!(
        propose(
            &session,
            AiAction::WriteRemoteFile {
                path: path.to_string(),
                content: "new".to_string(),
            },
            ActionOrigin::Internal,
            &emitter,
            &confirmations,
            Uuid::new_v4(),
        ),
        approve_first_proposed_action(&emitter, &confirmations)
    );
    assert_eq!(sftp.file_content(path), Some(b"old".to_vec()));
}

/// Issue #1714: the sudo fallback hashes the old content from a chunked read.
#[tokio::test]
async fn test_sudo_fallback_hashes_the_old_file_from_a_chunked_read() {
    let path = "/etc/app.conf";
    let original: Vec<u8> = (0..(256 * 1024 + 7)).map(|i| (i % 241) as u8).collect();
    let sftp = MockSftpSession::new()
        .with_file(path, original.clone())
        .with_permission_denied(path)
        .with_first_stat_size(path, original.len() as u64 + 5);
    let (_, size, before) = confirmed_write_with_size(&sftp, path, true).await;
    assert_eq!(before, Some(sha256_of(&original)));
    // The sudo record keeps the size from the stat taken right before the write.
    assert_eq!(size, Some(original.len() as u64 + 5));
    let calls = sftp.calls();
    assert!(
        calls.contains(&format!("read_file_chunked {path}")),
        "{calls:?}"
    );
    assert!(
        !calls.iter().any(|c| c.starts_with("read_file ")),
        "{calls:?}"
    );
}

/// Issue #1714: a read error in the sudo fallback leaves `sha256_before`
/// `None` and the write still proceeds.
#[tokio::test]
async fn test_sudo_fallback_read_error_leaves_the_hash_none_and_still_writes() {
    let path = "/etc/app.conf";
    let sftp = MockSftpSession::new()
        .with_file(path, b"old".to_vec())
        .with_permission_denied(path)
        .with_read_failure(path);
    let (backup, before) = confirmed_write(&sftp, path, true).await;
    assert!(backup.is_some());
    assert_eq!(before, None);
}

/// Issue #1736: in the sudo fallback a file larger than its `stat` size fails
/// the write before any `sudo` command runs: no `cp`, no `install`, no backup.
#[tokio::test]
async fn test_sudo_fallback_file_larger_than_its_stat_size_runs_no_sudo_command() {
    let path = "/etc/endless";
    let sftp = MockSftpSession::new()
        .with_file(path, vec![0u8; 3 * 256 * 1024])
        .with_reported_size(path, 0)
        .with_permission_denied(path)
        // The SFTP backup read is denied, so the write reaches the sudo path
        // (otherwise the regular backup would already abort on the size).
        .with_read_failure_after(path, 0);
    let transport = MockSshTransport::default()
        .with_prefix_response("sudo -S sh -c 'ulimit -f ", output(""))
        .with_prefix_response("sudo -S install -m ", output(""));
    let stdin_calls = transport.stdin_calls_handle();
    let executed = transport.executed_handle();
    let mut session = session_allowing_all(transport);
    session.set_sudo_password_for_tests(Some(secrecy::SecretString::from("hunter2".to_string())));
    let (session, _rx) = observed(session);
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    tokio::join!(
        propose(
            &session,
            AiAction::WriteRemoteFile {
                path: path.to_string(),
                content: "new".to_string(),
            },
            ActionOrigin::Internal,
            &emitter,
            &confirmations,
            Uuid::new_v4(),
        ),
        approve_first_proposed_action(&emitter, &confirmations)
    );
    let sudo_commands: Vec<String> = stdin_calls
        .lock()
        .unwrap()
        .iter()
        .map(|(c, _)| c.clone())
        .chain(executed.lock().unwrap().iter().cloned())
        .filter(|c| c.contains("sudo"))
        .collect();
    assert!(sudo_commands.is_empty(), "{sudo_commands:?}");
    assert_eq!(sftp.file_content(path), Some(vec![0u8; 3 * 256 * 1024]));
    // The sudo fallback reports the same dedicated code as the regular path.
    let codes: Vec<String> = emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|(name, _)| name == crate::event_names::CHAT_ERROR)
        .map(|(_, payload)| payload["code"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(codes, ["SSH_SFTP_BACKUP_SIZE_MISMATCH"]);
}

/// Issue #1714: a file that yields more bytes than `stat` reported (grown,
/// endless special file) fails the write, leaves no backup and the target
/// untouched.
#[tokio::test]
async fn test_backup_of_a_file_larger_than_its_stat_size_fails_and_leaves_no_backup() {
    let path = "/home/deploy/zero";
    let sftp = MockSftpSession::new()
        .with_file(path, vec![0u8; 3 * 256 * 1024])
        .with_reported_size(path, 0);
    let session = session_allowing_all(MockSshTransport::default());
    let (session, _rx) = observed(session);
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    tokio::join!(
        propose(
            &session,
            AiAction::WriteRemoteFile {
                path: path.to_string(),
                content: "new".to_string(),
            },
            ActionOrigin::Internal,
            &emitter,
            &confirmations,
            Uuid::new_v4(),
        ),
        approve_first_proposed_action(&emitter, &confirmations)
    );
    assert_eq!(sftp.file_content(path), Some(vec![0u8; 3 * 256 * 1024]));
    let calls = sftp.calls();
    assert!(
        !calls.iter().any(|c| c.starts_with("write_file ")),
        "{calls:?}"
    );
    assert!(
        sftp.paths()
            .iter()
            .all(|p| !p.contains(".smartssh-backup-")),
        "{:?}",
        sftp.paths()
    );
}

/// Issue #1714: `create_file_exclusive` creates the backup before it can fail, so a
/// failure on the very first chunk must not leave a partial backup either.
#[tokio::test]
async fn test_backup_failing_on_the_first_write_removes_the_partial_backup() {
    let path = "/home/deploy/first.bin";
    let sftp = MockSftpSession::new()
        .with_file(path, b"old".to_vec())
        .with_write_failure_containing(".smartssh-backup-");
    let session = session_allowing_all(MockSshTransport::default());
    let (session, _rx) = observed(session);
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    tokio::join!(
        propose(
            &session,
            AiAction::WriteRemoteFile {
                path: path.to_string(),
                content: "new".to_string(),
            },
            ActionOrigin::Internal,
            &emitter,
            &confirmations,
            Uuid::new_v4(),
        ),
        approve_first_proposed_action(&emitter, &confirmations)
    );
    assert_eq!(sftp.file_content(path), Some(b"old".to_vec()));
    assert!(
        sftp.paths()
            .iter()
            .all(|p| !p.contains(".smartssh-backup-")),
        "{:?}",
        sftp.paths()
    );
}

/// Issue #1785: a chunk the server rejects can surface only when the handle is
/// closed (pipelined writes); the partial backup is then removed and the
/// original is not written.
#[tokio::test]
async fn test_backup_failing_on_close_removes_the_backup_and_keeps_the_original() {
    let path = "/home/deploy/close.bin";
    let sftp = MockSftpSession::new()
        .with_file(path, b"old".to_vec())
        .with_finish_failure_containing(".smartssh-backup-");
    let session = session_allowing_all(MockSshTransport::default());
    let (session, _rx) = observed(session);
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    tokio::join!(
        propose(
            &session,
            AiAction::WriteRemoteFile {
                path: path.to_string(),
                content: "new".to_string(),
            },
            ActionOrigin::Internal,
            &emitter,
            &confirmations,
            Uuid::new_v4(),
        ),
        approve_first_proposed_action(&emitter, &confirmations)
    );
    assert_eq!(sftp.file_content(path), Some(b"old".to_vec()));
    assert!(
        sftp.paths()
            .iter()
            .all(|p| !p.contains(".smartssh-backup-")),
        "{:?}",
        sftp.paths()
    );
}

/// Issue #1714: an empty source whose probe read fails after the exclusive
/// create leaves no (empty) backup behind and the target is not written.
#[tokio::test]
async fn test_failing_probe_read_of_an_empty_file_removes_the_empty_backup() {
    let path = "/home/deploy/empty.txt";
    let sftp = MockSftpSession::new()
        .with_file(path, Vec::new())
        .with_read_failure_after(path, 0);
    let session = session_allowing_all(MockSshTransport::default());
    let (session, _rx) = observed(session);
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    tokio::join!(
        propose(
            &session,
            AiAction::WriteRemoteFile {
                path: path.to_string(),
                content: "new".to_string(),
            },
            ActionOrigin::Internal,
            &emitter,
            &confirmations,
            Uuid::new_v4(),
        ),
        approve_first_proposed_action(&emitter, &confirmations)
    );
    let calls = sftp.calls();
    assert!(
        calls
            .iter()
            .any(|c| c.starts_with("create_file_exclusive ")),
        "backup was created: {calls:?}"
    );
    assert_eq!(sftp.file_content(path), Some(Vec::new()));
    assert!(
        sftp.paths()
            .iter()
            .all(|p| !p.contains(".smartssh-backup-")),
        "{:?}",
        sftp.paths()
    );
}

/// Issue #1714: a failure on a later chunk removes the partial backup.
#[tokio::test]
async fn test_backup_failing_on_a_later_chunk_removes_the_partial_backup() {
    let path = "/home/deploy/big.bin";
    let sftp = MockSftpSession::new()
        .with_file(path, vec![7u8; 2 * 256 * 1024 + 5])
        .with_read_failure_after(path, 1);
    let session = session_allowing_all(MockSshTransport::default());
    let (session, _rx) = observed(session);
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    tokio::join!(
        propose(
            &session,
            AiAction::WriteRemoteFile {
                path: path.to_string(),
                content: "new".to_string(),
            },
            ActionOrigin::Internal,
            &emitter,
            &confirmations,
            Uuid::new_v4(),
        ),
        approve_first_proposed_action(&emitter, &confirmations)
    );
    let calls = sftp.calls();
    assert!(
        calls.iter().any(|c| c.starts_with("exclusive_write ")),
        "first chunk was written: {calls:?}"
    );
    assert!(
        calls.iter().any(|c| c.starts_with("remove ")),
        "partial backup removed: {calls:?}"
    );
    assert_eq!(
        sftp.file_content(path).map(|c| c.len()),
        Some(2 * 256 * 1024 + 5)
    );
    assert!(
        sftp.paths()
            .iter()
            .all(|p| !p.contains(".smartssh-backup-")),
        "{:?}",
        sftp.paths()
    );
}

/// Runs one confirmed `WriteRemoteFile` against `sftp` without looking at the
/// result; the caller inspects `sftp` (and `emitter`) afterwards.
async fn run_confirmed_write(sftp: &MockSftpSession, path: &str) -> TestEmitter {
    let session = session_allowing_all(MockSshTransport::default());
    let (session, _rx) = observed(session);
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    tokio::join!(
        propose(
            &session,
            AiAction::WriteRemoteFile {
                path: path.to_string(),
                content: "new".to_string(),
            },
            ActionOrigin::Internal,
            &emitter,
            &confirmations,
            Uuid::new_v4(),
        ),
        approve_first_proposed_action(&emitter, &confirmations)
    );
    emitter
}

fn assert_no_backup_left(sftp: &MockSftpSession) {
    assert!(
        sftp.paths()
            .iter()
            .all(|p| !p.contains(".smartssh-backup-")),
        "{:?}",
        sftp.paths()
    );
}

fn assert_failed_backup_left_nothing(sftp: &MockSftpSession) {
    let calls = sftp.calls();
    assert!(
        !calls.iter().any(|c| c.starts_with("write_file ")),
        "{calls:?}"
    );
    assert!(
        calls.iter().any(|c| c.starts_with("remove ")),
        "backup removed: {calls:?}"
    );
    assert!(
        sftp.paths()
            .iter()
            .all(|p| !p.contains(".smartssh-backup-")),
        "{:?}",
        sftp.paths()
    );
}

/// Issue #1738: a source whose reported size is exactly one chunk but which
/// yields more: the probe byte after the chunk fails the copy, the partial
/// backup is removed and the target is not written.
#[tokio::test]
async fn test_backup_of_a_file_larger_than_one_reported_chunk_fails_and_removes_the_backup() {
    let path = "/home/deploy/onechunk.bin";
    let content = vec![3u8; 256 * 1024 + 10];
    let sftp = MockSftpSession::new()
        .with_file(path, content.clone())
        .with_reported_size(path, 256 * 1024);
    run_confirmed_write(&sftp, path).await;
    let calls = sftp.calls();
    assert!(
        calls.iter().any(|c| c.starts_with("exclusive_write ")),
        "the chunk was copied: {calls:?}"
    );
    assert!(
        calls.iter().any(|c| c.starts_with("remove ")),
        "partial backup removed: {calls:?}"
    );
    assert!(
        !calls.iter().any(|c| c.starts_with("write_file ")),
        "{calls:?}"
    );
    assert_eq!(sftp.file_content(path), Some(content));
    assert_no_backup_left(&sftp);
}

/// Issue #1738: the size-mismatch failure reaches the chat with its own code
/// (not `SSH_CHANNEL_ERROR`) and a text that names the cause; it does not
/// start the sudo fallback.
#[tokio::test]
async fn test_backup_size_mismatch_emits_its_own_error_code_and_text() {
    let path = "/proc/fake/pseudo";
    let sftp = MockSftpSession::new()
        .with_file(path, vec![1u8; 64])
        .with_reported_size(path, 32);
    let emitter = run_confirmed_write(&sftp, path).await;
    let errors: Vec<serde_json::Value> = emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|(name, _)| name == crate::event_names::CHAT_ERROR)
        .map(|(_, payload)| payload.clone())
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0]["code"], "SSH_SFTP_BACKUP_SIZE_MISMATCH");
    let message = errors[0]["message"].as_str().unwrap();
    assert!(
        message.contains("larger than its reported size") && message.contains("not changed"),
        "{message}"
    );
    assert!(
        !sftp.calls().iter().any(|c| c.contains("sudo")),
        "{:?}",
        sftp.calls()
    );
}

/// Issue #1737: a source replaced (same size, new mtime) during the copy
/// fails the write, removes the backup and leaves the target untouched.
#[tokio::test]
async fn test_backup_fails_when_the_source_is_replaced_during_the_copy() {
    let path = "/home/deploy/rotating.bin";
    let len = 2 * 256 * 1024 + 5;
    let sftp = MockSftpSession::new()
        .with_file(path, vec![1u8; len])
        .with_replacement_after_reads(path, 1, vec![2u8; len]);
    run_confirmed_write(&sftp, path).await;
    assert_eq!(sftp.file_content(path), Some(vec![2u8; len]));
    assert_failed_backup_left_nothing(&sftp);
}

/// Issue #1737: a size change during the copy fails it as well.
#[tokio::test]
async fn test_backup_fails_when_the_source_size_changes_during_the_copy() {
    let path = "/home/deploy/shrinking.bin";
    let sftp = MockSftpSession::new()
        .with_file(path, vec![1u8; 2 * 256 * 1024])
        .with_same_mtime_replacement_after_reads(path, 1, vec![2u8; 10]);
    run_confirmed_write(&sftp, path).await;
    assert_failed_backup_left_nothing(&sftp);
}

/// Issue #1737: if the second `stat` fails, the backup cannot be trusted.
#[tokio::test]
async fn test_backup_fails_when_the_second_stat_fails() {
    let path = "/home/deploy/stat.bin";
    // The write flow stats before asking for confirmation and the backup
    // stats once before the copy; the re-check after it is the next one.
    let sftp = MockSftpSession::new()
        .with_file(path, vec![1u8; 300 * 1024])
        .with_stat_failure_after(path, 2);
    run_confirmed_write(&sftp, path).await;
    assert_failed_backup_left_nothing(&sftp);
}

/// Issue #1790: with handle support all chunks of the copy come from one open
/// file, byte for byte; the by-path reads are only the re-read that checks
/// the content afterwards.
#[tokio::test]
async fn test_backup_through_one_handle_is_exact_and_rereads_the_path() {
    let path = "/home/deploy/handle.bin";
    let original: Vec<u8> = (0..(2 * 256 * 1024 + 123))
        .map(|i| (i % 251) as u8)
        .collect();
    let sftp = MockSftpSession::new()
        .with_file(path, original.clone())
        .with_read_handles();
    let (backup, before) = confirmed_write(&sftp, path, false).await;
    let backup = backup.expect("backup path");
    assert_eq!(sftp.file_content(&backup), Some(original.clone()));
    assert_eq!(before, Some(sha256_of(&original)));
    let calls = sftp.calls();
    assert_eq!(
        calls.iter().filter(|c| c.starts_with("open_read ")).count(),
        1,
        "{calls:?}"
    );
    let handle_reads = calls
        .iter()
        .filter(|c| c.starts_with("handle_read_range"))
        .count();
    let path_reads = calls
        .iter()
        .filter(|c| c.starts_with("read_range "))
        .count();
    // Three chunks plus the probe byte, each once through the handle and once
    // by path (the re-read).
    assert_eq!(handle_reads, 4, "{calls:?}");
    assert_eq!(path_reads, 4, "{calls:?}");
}

/// Runs a confirmed write and returns the single chat error it ended with.
async fn failed_write_error(sftp: &MockSftpSession, path: &str) -> serde_json::Value {
    let emitter = run_confirmed_write(sftp, path).await;
    let errors: Vec<serde_json::Value> = emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|(name, _)| name == crate::event_names::CHAT_ERROR)
        .map(|(_, payload)| payload.clone())
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    errors[0].clone()
}

/// Issue #1790: a file replaced during the copy by one with the same size,
/// modification time, mode and owner is caught by the content check, with or
/// without handle support: no write, no backup left, and the chat error names
/// the cause without any file content.
#[tokio::test]
async fn test_backup_detects_a_replacement_with_identical_attributes() {
    let len = 2 * 256 * 1024 + 5;
    for handles in [false, true] {
        let path = "/home/deploy/swapped.bin";
        let mut sftp = MockSftpSession::new().with_file(path, vec![b'a'; len]);
        if handles {
            sftp = sftp.with_read_handles();
        }
        let sftp = sftp.with_same_mtime_replacement_after_reads(path, 1, vec![b'b'; len]);
        let error = failed_write_error(&sftp, path).await;
        let message = error["message"].as_str().unwrap();
        assert!(
            message.contains("changed while it was being backed up"),
            "{message}"
        );
        assert_eq!(error["code"], "SSH_SFTP_BACKUP_CHANGED", "{error}");
        assert!(
            !message.contains("aaaa") && !message.contains("bbbb"),
            "{message}"
        );
        assert_eq!(sftp.file_content(path), Some(vec![b'b'; len]));
        assert_failed_backup_left_nothing(&sftp);
    }
}

/// Issue #1790: the same when the server reports no modification time.
#[tokio::test]
async fn test_backup_detects_a_replacement_without_modification_time() {
    let len = 2 * 256 * 1024 + 5;
    for handles in [false, true] {
        let path = "/home/deploy/no-mtime.bin";
        let mut sftp = MockSftpSession::new()
            .with_file(path, vec![1u8; len])
            .without_modified_time(path);
        if handles {
            sftp = sftp.with_read_handles();
        }
        let sftp = sftp.with_same_mtime_replacement_after_reads(path, 1, vec![2u8; len]);
        run_confirmed_write(&sftp, path).await;
        assert_eq!(sftp.file_content(path), Some(vec![2u8; len]));
        assert_failed_backup_left_nothing(&sftp);
    }
}

/// Issue #1790: a same-size rewrite of the file itself (all attributes
/// unchanged, as within the same second) is caught as well.
#[tokio::test]
async fn test_backup_detects_a_same_size_in_place_change() {
    let len = 2 * 256 * 1024 + 5;
    for handles in [false, true] {
        let path = "/home/deploy/rewritten.bin";
        let mut sftp = MockSftpSession::new().with_file(path, vec![1u8; len]);
        if handles {
            sftp = sftp.with_read_handles();
        }
        let sftp = sftp.with_in_place_change_after_reads(path, 1, vec![2u8; len]);
        run_confirmed_write(&sftp, path).await;
        assert_eq!(sftp.file_content(path), Some(vec![2u8; len]));
        assert_failed_backup_left_nothing(&sftp);
    }
}

/// Asserts that a failed re-read is reported as the read error it is: not as
/// "changed while backed up", and without any file content.
fn assert_reread_error_reported_as_is(error: &serde_json::Value, content_marker: &str) {
    assert_ne!(error["code"], "SSH_SFTP_BACKUP_CHANGED", "{error}");
    let message = error["message"].as_str().unwrap();
    assert!(!message.contains("changed while"), "{message}");
    assert!(!message.contains(content_marker), "{message}");
}

/// Issue #1790: when the re-read itself fails with a permission error, the
/// copy fails closed; the error goes on to the sudo fallback (not set up here,
/// so the chat shows it as it is).
#[tokio::test]
async fn test_backup_fails_when_the_reread_fails() {
    let path = "/home/deploy/reread.bin";
    let sftp = MockSftpSession::new()
        .with_file(path, vec![b'q'; 300 * 1024])
        .with_read_handles()
        .with_read_failure_after(path, 0);
    let error = failed_write_error(&sftp, path).await;
    assert_failed_backup_left_nothing(&sftp);
    assert_reread_error_reported_as_is(&error, "qqqq");
}

/// Issue #1790: a re-read that fails with an error that is no permission
/// error (so the sudo fallback does not apply) fails the copy closed as well,
/// and the chat shows that error.
#[tokio::test]
async fn test_backup_fails_when_the_reread_fails_without_permission_error() {
    let path = "/home/deploy/reread-io.bin";
    let sftp = MockSftpSession::new()
        .with_file(path, vec![b'q'; 300 * 1024])
        .with_read_handles()
        .with_read_error_after(path, 0);
    let error = failed_write_error(&sftp, path).await;
    assert_failed_backup_left_nothing(&sftp);
    assert_reread_error_reported_as_is(&error, "qqqq");
    assert!(
        error["message"].as_str().unwrap().contains("read failed"),
        "{error}"
    );
}

/// Issue #1790: a change that happens only after the re-read has read the
/// last of the content (the new file has other bytes but the same size, and a
/// new modification time) is caught by the attribute check, which therefore
/// has to run after the re-read, with or without handle support.
#[tokio::test]
async fn test_backup_attribute_check_runs_after_the_reread() {
    for handles in [false, true] {
        let path = "/home/deploy/late.bin";
        let mut sftp = MockSftpSession::new().with_file(path, vec![b'a'; 1000]);
        if handles {
            sftp = sftp.with_read_handles();
        }
        // Reads 1 and 2 (chunk, probe) are the copy; read 3 is the re-read's
        // chunk; the swap happens before its probe read (4), which is empty
        // for old and new file alike.
        let sftp = sftp.with_replacement_after_reads(path, 3, vec![b'b'; 1000]);
        let error = failed_write_error(&sftp, path).await;
        assert_eq!(error["code"], "SSH_SFTP_BACKUP_CHANGED", "{error}");
        assert_eq!(sftp.file_content(path), Some(vec![b'b'; 1000]));
        assert_failed_backup_left_nothing(&sftp);
    }
}

/// Runs one confirmed sudo-fallback write whose privileged `cp` ends with
/// `cp_output`; returns the issued sudo commands and the recorded activity.
async fn sudo_write_with_cp_output(
    sftp: &MockSftpSession,
    path: &str,
    cp_output: CommandOutput,
) -> (Vec<String>, Vec<ActivityEventKind>) {
    let transport = MockSshTransport::default()
        .with_prefix_response("sudo -S sh -c 'ulimit -f ", cp_output)
        .with_prefix_response("sudo -S ln -nT ", output(""))
        .with_prefix_response("sudo -S rm -f ", output(""))
        .with_prefix_response("sudo -S install -m ", output(""));
    let stdin_calls = transport.stdin_calls_handle();
    let mut session = session_allowing_all(transport);
    session.set_sudo_password_for_tests(Some(secrecy::SecretString::from("hunter2".to_string())));
    let (session, rx) = observed(session);
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    tokio::join!(
        propose(
            &session,
            AiAction::WriteRemoteFile {
                path: path.to_string(),
                content: "new".to_string(),
            },
            ActionOrigin::Internal,
            &emitter,
            &confirmations,
            Uuid::new_v4(),
        ),
        approve_first_proposed_action(&emitter, &confirmations)
    );
    let commands = stdin_calls
        .lock()
        .unwrap()
        .iter()
        .map(|(c, _)| c.clone())
        .collect();
    let kinds = take(&rx, 2).into_iter().map(|e| e.kind).collect();
    (commands, kinds)
}

fn limit_hit_output() -> CommandOutput {
    CommandOutput {
        stdout: Vec::new(),
        stderr: b"cp: error writing 'x': File too large".to_vec(),
        exit_code: Some(153),
        truncated: false,
    }
}

fn assert_limit_abort(commands: &[String], kinds: &[ActivityEventKind]) {
    let cp = commands
        .iter()
        .find(|c| c.starts_with("sudo -S sh -c 'ulimit -f "))
        .unwrap_or_else(|| panic!("{commands:?}"));
    let tmp = cp.rsplit(' ').next().unwrap();
    assert!(
        commands
            .iter()
            .any(|c| c.starts_with("sudo -S rm -f ") && c.contains(tmp)),
        "partial copy must be removed: {commands:?}"
    );
    assert!(
        !commands
            .iter()
            .any(|c| c.starts_with("sudo -S ln ") || c.starts_with("sudo -S install")),
        "{commands:?}"
    );
    assert!(
        matches!(
            &kinds[1],
            ActivityEventKind::FileWriteFailed { error_code, .. }
                if error_code == "SSH_SFTP_BACKUP_SIZE_MISMATCH"
        ),
        "{kinds:?}"
    );
}

/// Issue #1781: an old file that is unreadable over SFTP and whose privileged
/// copy exceeds the limit fails the write; the partial copy is removed.
#[tokio::test]
async fn test_sudo_fallback_unreadable_file_exceeding_the_copy_limit_fails() {
    let path = "/etc/shadow-like";
    let sftp = MockSftpSession::new()
        .with_file(path, b"old".to_vec())
        .with_permission_denied(path)
        .with_read_failure(path);
    let (commands, kinds) = sudo_write_with_cp_output(&sftp, path, limit_hit_output()).await;
    assert_limit_abort(&commands, &kinds);
}

/// Issue #1781: a file that grows after the hash read is covered the same way.
#[tokio::test]
async fn test_sudo_fallback_file_growing_after_the_hash_read_fails_the_copy() {
    let path = "/etc/growing.log";
    let sftp = MockSftpSession::new()
        .with_file(path, b"old".to_vec())
        .with_permission_denied(path);
    let (commands, kinds) = sudo_write_with_cp_output(&sftp, path, limit_hit_output()).await;
    assert_limit_abort(&commands, &kinds);
    let cp = commands.iter().find(|c| c.contains("ulimit -f ")).unwrap();
    assert!(cp.contains("ulimit -f 1 &&"), "{cp}");
}

/// Issue #1781: a file within its size is backed up and written as before.
#[tokio::test]
async fn test_sudo_fallback_file_within_its_size_is_backed_up_and_written() {
    let path = "/etc/ok.conf";
    let sftp = MockSftpSession::new()
        .with_file(path, b"old".to_vec())
        .with_permission_denied(path);
    let (commands, kinds) = sudo_write_with_cp_output(&sftp, path, output("")).await;
    assert!(commands.iter().any(|c| c.contains("cp -p \"$1\"")));
    assert!(commands.iter().any(|c| c.starts_with("sudo -S install")));
    assert!(matches!(&kinds[1], ActivityEventKind::FileWritten { .. }));
}
