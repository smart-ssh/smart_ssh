//! Issue #1667: an action the server cannot carry out is refused before the
//! filter and before any confirmation; without command execution a write
//! never falls back to `sudo`.

use ssh_manager_core::ai::AiEvent;
use ssh_manager_core::ssh::mock::MockSftpSession;

use crate::events::TestEmitter;
use crate::session::{SessionCapabilities, ShellCapability};

use super::super::test_support::*;
use super::*;

fn capabilities(exec: bool, sftp: bool) -> SessionCapabilities {
    SessionCapabilities {
        shell: ShellCapability::Unknown,
        exec,
        sftp,
        sftp_via_exec: false,
        file_transfer_only: false,
    }
}

/// Proposes `action` on a session with `caps` and returns the emitted events.
/// A confirmation would block: the call is bounded by a timeout, so a dialog
/// that wrongly opens fails the test instead of hanging.
async fn propose(
    action: AiAction,
    caps: SessionCapabilities,
    origin: ActionOrigin,
) -> (bool, Vec<(String, serde_json::Value)>) {
    let session =
        test_session_allowing_everything(vec![AiEvent::Done], MockSshTransport::default());
    session.set_capabilities_for_tests(caps);
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    let handled = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        handle_action_proposed(
            &session,
            Uuid::new_v4(),
            action,
            &emitter,
            &NoApprovalObserver,
            empty_store(),
            &confirmations,
            origin,
            test_fresh_rejection_flag(),
        ),
    )
    .await
    .expect("a refused action must not wait for a confirmation");
    let events = emitter.events.lock().unwrap().clone();
    (handled, events)
}

fn assert_refused(events: &[(String, serde_json::Value)], code: &str, needle: &str) {
    let names: Vec<&str> = events.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        vec!["chat-error"],
        "only the error, no card: {names:?}"
    );
    assert_eq!(events[0].1["code"], code);
    let message = events[0].1["message"].as_str().unwrap();
    assert!(message.contains(needle), "{message}");
}

fn command() -> AiAction {
    AiAction::SuggestCommand {
        command: "ls".to_string(),
    }
}

#[tokio::test]
async fn test_suggest_command_without_exec_fails_before_filter_and_dialog() {
    let (_, events) = propose(command(), capabilities(false, true), ActionOrigin::Internal).await;
    assert_refused(
        &events,
        crate::error::ACTION_EXEC_MISSING,
        "running commands",
    );
}

#[tokio::test]
async fn test_mcp_command_without_exec_fails_the_same_way() {
    let (_, events) = propose(
        command(),
        capabilities(false, true),
        ActionOrigin::Mcp {
            client_name: Some("client".to_string()),
        },
    )
    .await;
    assert_refused(
        &events,
        crate::error::ACTION_EXEC_MISSING,
        "running commands",
    );
}

#[tokio::test]
async fn test_file_actions_without_sftp_fail_before_filter_and_dialog() {
    let read = AiAction::ReadRemoteFile {
        path: "/etc/hostname".to_string(),
    };
    let write = AiAction::WriteRemoteFile {
        path: "/tmp/x".to_string(),
        content: "x".to_string(),
    };
    for action in [read, write] {
        // The mock transport has no SFTP subsystem, so the retry fails too.
        let (_, events) = propose(action, capabilities(true, false), ActionOrigin::Internal).await;
        assert_refused(&events, crate::error::ACTION_SFTP_MISSING, "file access");
    }
}

#[tokio::test]
async fn test_mcp_file_actions_without_sftp_fail_the_same_way() {
    let (_, events) = propose(
        AiAction::ReadRemoteFile {
            path: "/etc/hostname".to_string(),
        },
        capabilities(true, false),
        ActionOrigin::Mcp { client_name: None },
    )
    .await;
    assert_refused(&events, crate::error::ACTION_SFTP_MISSING, "file access");
}

/// A server with neither: each action is refused with the text of its own
/// missing capability.
#[tokio::test]
async fn test_server_with_neither_refuses_each_action_with_its_own_text() {
    let neither = capabilities(false, false);
    let (_, events) = propose(command(), neither, ActionOrigin::Internal).await;
    assert_refused(
        &events,
        crate::error::ACTION_EXEC_MISSING,
        "running commands",
    );
    let (_, events) = propose(
        AiAction::ReadRemoteFile {
            path: "/etc/hostname".to_string(),
        },
        neither,
        ActionOrigin::Internal,
    )
    .await;
    assert_refused(&events, crate::error::ACTION_SFTP_MISSING, "file access");
}

/// Spec 0068, part 4: a refused action counts as an earlier rejection, so a
/// later action of the same reply that an allow-rule would run on its own
/// waits for a confirmation instead.
#[tokio::test]
async fn test_refused_action_escalates_a_later_action_of_the_same_reply() {
    let session =
        test_session_allowing_everything(vec![AiEvent::Done], MockSshTransport::default());
    session.set_capabilities_for_tests(capabilities(false, true));
    let sftp = MockSftpSession::new().with_file("/etc/hostname", b"web-01".to_vec());
    session.set_sftp_for_tests(Box::new(sftp)).await;
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    let flag = test_fresh_rejection_flag();
    handle_action_proposed(
        &session,
        Uuid::new_v4(),
        command(),
        &emitter,
        &NoApprovalObserver,
        empty_store(),
        &confirmations,
        ActionOrigin::Internal,
        flag,
    )
    .await;
    assert!(flag.load(std::sync::atomic::Ordering::SeqCst));
    // The read now waits for a confirmation nobody gives.
    let waiting = tokio::time::timeout(
        std::time::Duration::from_millis(500),
        handle_action_proposed(
            &session,
            Uuid::new_v4(),
            AiAction::ReadRemoteFile {
                path: "/etc/hostname".to_string(),
            },
            &emitter,
            &NoApprovalObserver,
            empty_store(),
            &confirmations,
            ActionOrigin::Internal,
            flag,
        ),
    )
    .await;
    assert!(waiting.is_err(), "the read must wait for a confirmation");
    let events = emitter.events.lock().unwrap().clone();
    assert!(
        !events.iter().any(|(n, _)| n == "chat-action-result"),
        "{events:?}"
    );
}

#[test]
fn test_stored_sudo_password_is_not_used_without_exec() {
    let mut session =
        test_session_allowing_everything(vec![AiEvent::Done], MockSshTransport::default());
    session.set_sudo_password_for_tests(Some(secrecy::SecretString::from("hunter2".to_string())));
    let write = AiAction::WriteRemoteFile {
        path: "/etc/x".to_string(),
        content: "x".to_string(),
    };
    session.set_capabilities_for_tests(capabilities(true, true));
    assert!(uses_stored_sudo_password(&session, &write));
    session.set_capabilities_for_tests(capabilities(false, true));
    assert!(!uses_stored_sudo_password(&session, &write));
}

#[tokio::test]
async fn test_write_without_exec_does_not_try_sudo_after_permission_denied() {
    let transport = MockSshTransport::default().with_prefix_response("sudo -S ", output(""));
    let stdin_calls = transport.stdin_calls_handle();
    let mut session = test_session_allowing_everything(
        vec![
            AiEvent::ActionProposed(AiAction::WriteRemoteFile {
                path: "/etc/nginx/nginx.conf".to_string(),
                content: "new".to_string(),
            }),
            AiEvent::Done,
        ],
        transport,
    );
    session.set_sudo_password_for_tests(Some(secrecy::SecretString::from("hunter2".to_string())));
    session.set_capabilities_for_tests(capabilities(false, true));
    let sftp = MockSftpSession::new()
        .with_file("/etc/nginx/nginx.conf", b"old".to_vec())
        .with_permission_denied("/etc/nginx/nginx.conf");
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;

    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    let turn = crate::orchestration::run_chat_turn(
        &session,
        Uuid::new_v4(),
        &emitter,
        empty_store(),
        &confirmations,
    );
    let responder = approve_first_proposed_action(&emitter, &confirmations);
    tokio::join!(turn, responder);

    assert!(stdin_calls.lock().unwrap().is_empty(), "no sudo command");
    let events = emitter.events.lock().unwrap().clone();
    let error = events
        .iter()
        .find(|(n, _)| n == "chat-error")
        .expect("the write fails");
    assert_eq!(
        error.1["code"],
        ssh_manager_core::ssh::SshError::SftpPermissionDenied(String::new()).code()
    );
    let text = error.1.to_string();
    assert!(!text.contains("kein Sudo-Passwort"), "{text}");
    // The server's own error text stays in the message.
    assert!(text.contains("keine Schreibrechte"), "{text}");
    assert!(text.contains("Befehlsausführung"), "{text}");
    assert_eq!(
        sftp.file_content("/etc/nginx/nginx.conf"),
        Some(b"old".to_vec())
    );
}

/// The other direction of the escalation: a refused file action makes an
/// allow-rule command of the same reply wait for a confirmation. The
/// responder denies the command, so no window of time is involved: without
/// the escalation the command runs unconfirmed, the responder's `resolve()`
/// finds no pending confirmation and panics; the 10 s bound only guards
/// against a hang.
#[tokio::test]
async fn test_refused_file_action_escalates_a_later_allow_rule_command() {
    let session =
        test_session_allowing_everything(vec![AiEvent::Done], MockSshTransport::default());
    session.set_capabilities_for_tests(capabilities(true, false));
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    let flag = test_fresh_rejection_flag();
    handle_action_proposed(
        &session,
        Uuid::new_v4(),
        AiAction::ReadRemoteFile {
            path: "/etc/hostname".to_string(),
        },
        &emitter,
        &NoApprovalObserver,
        empty_store(),
        &confirmations,
        ActionOrigin::Internal,
        flag,
    )
    .await;
    assert!(flag.load(std::sync::atomic::Ordering::SeqCst));
    let command_turn = handle_action_proposed(
        &session,
        Uuid::new_v4(),
        command(),
        &emitter,
        &NoApprovalObserver,
        empty_store(),
        &confirmations,
        ActionOrigin::Internal,
        flag,
    );
    let responder =
        respond_to_first_proposed_action(&emitter, &confirmations, ActionUserDecision::Deny);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(command_turn, responder)
    })
    .await
    .expect("the command must ask for a confirmation");
    let events = emitter.events.lock().unwrap().clone();
    assert!(
        !events.iter().any(|(n, _)| n == "chat-action-result"),
        "{events:?}"
    );
}

/// Runs the proposal (MCP origin) on a session that would otherwise ask for a
/// confirmation (no rules) and returns how many pending requests were
/// reported to the notifier. A proposal that really waits is stopped once it
/// has reported.
async fn pending_notices(action: AiAction, caps: SessionCapabilities) -> usize {
    let session = test_session(vec![AiEvent::Done], MockSshTransport::default());
    pending_notices_on(session, action, caps).await
}

async fn pending_notices_on(
    session: Session,
    action: AiAction,
    caps: SessionCapabilities,
) -> usize {
    use crate::pending_request_notifier::RequestSource;
    let pending = pending_requests_on(
        session,
        action,
        caps,
        ActionOrigin::Mcp {
            client_name: Some("agent".to_string()),
        },
    )
    .await;
    assert!(pending.iter().all(|r| matches!(
        &r.source,
        RequestSource::Mcp { client_name: Some(n) } if n == "agent"
    )));
    pending.len()
}

/// Like [`pending_notices_on`] for any origin; returns what was reported.
async fn pending_requests_on(
    session: Session,
    action: AiAction,
    caps: SessionCapabilities,
    origin: ActionOrigin,
) -> Vec<crate::pending_request_notifier::PendingRequest> {
    use crate::pending_request_notifier::{
        PendingRequestNotifier, PendingRequestReporting, RecordingPendingRequestNotifier,
    };
    let recorder = std::sync::Arc::new(RecordingPendingRequestNotifier::default());
    let notifier: std::sync::Arc<dyn PendingRequestNotifier> = recorder.clone();
    let session = session.with_pending_request_reporting(Some(PendingRequestReporting::new(
        notifier,
        "web-01".to_string(),
    )));
    session.set_capabilities_for_tests(caps);
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    let proposal = handle_action_proposed(
        &session,
        Uuid::new_v4(),
        action,
        &emitter,
        &NoApprovalObserver,
        empty_store(),
        &confirmations,
        origin,
        test_fresh_rejection_flag(),
    );
    tokio::pin!(proposal);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            tokio::select! {
                _ = &mut proposal => break,
                () = tokio::task::yield_now() => {
                    if !recorder.pending().is_empty() {
                        break;
                    }
                }
            }
        }
    })
    .await
    .expect("the proposal neither ended nor reported a pending request");
    recorder.pending()
}

/// Issue #1845: an action refused for a missing capability never waits for a
/// confirmation, so no pending request is reported.
#[tokio::test]
async fn test_refused_command_does_not_report_a_pending_request() {
    assert_eq!(
        pending_notices(command(), capabilities(false, true)).await,
        0
    );
}

#[tokio::test]
async fn test_refused_file_action_does_not_report_a_pending_request() {
    let read = AiAction::ReadRemoteFile {
        path: "/etc/hostname".to_string(),
    };
    assert_eq!(pending_notices(read, capabilities(true, false)).await, 0);
}

#[tokio::test]
async fn test_supported_action_reports_its_pending_request_once() {
    assert_eq!(
        pending_notices(command(), capabilities(true, true)).await,
        1
    );
}

/// A second-opinion provider that never answers.
struct HangingProvider;
impl ssh_manager_core::ai::AiProvider for HangingProvider {
    fn send(
        &self,
        _context: ssh_manager_core::ai::RedactedContext,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = AiEvent> + Send>> {
        Box::pin(futures::stream::pending())
    }
}

/// Issue #1845: the notice must not wait for the second opinion. With a
/// provider that hangs, the proposal never reaches the wait for the user, yet
/// the pending request has already been reported.
#[tokio::test]
async fn test_pending_request_is_reported_while_the_second_opinion_hangs() {
    let mut session = test_session(vec![AiEvent::Done], MockSshTransport::default());
    session.set_risk_second_opinion_provider_for_tests(Some(Box::new(HangingProvider)));
    session.set_risk_second_opinion_budget_for_tests(Some(std::sync::Arc::new(
        ai_providers::ProviderBudgetGuard::new(),
    )));
    assert_eq!(
        pending_notices_on(session, command(), capabilities(true, true)).await,
        1
    );
}

/// A second-opinion provider whose request fails.
struct UnavailableProvider;
impl ssh_manager_core::ai::AiProvider for UnavailableProvider {
    fn send(
        &self,
        _context: ssh_manager_core::ai::RedactedContext,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = AiEvent> + Send>> {
        Box::pin(futures::stream::iter(vec![AiEvent::Error(
            ssh_manager_core::ai::AiError::ProviderUnavailable("down".to_string()),
        )]))
    }
}

/// A second-opinion provider that answers with one fixed verdict.
struct VerdictProvider(&'static str);
impl ssh_manager_core::ai::AiProvider for VerdictProvider {
    fn send(
        &self,
        _context: ssh_manager_core::ai::RedactedContext,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = AiEvent> + Send>> {
        Box::pin(futures::stream::iter(vec![
            AiEvent::TextDelta(self.0.to_string()),
            AiEvent::Done,
        ]))
    }
}

/// An auto-executable command (chat origin) on a session whose second opinion
/// answers `verdict`; returns the pending requests reported to the notifier.
async fn pending_requests_after_second_opinion(
    verdict: &'static str,
) -> Vec<crate::pending_request_notifier::PendingRequest> {
    let mut session = test_session(
        vec![AiEvent::Done],
        MockSshTransport::default().with_response("ls -la", output("ok")),
    );
    allow_everything_as_local_server(&mut session);
    session.set_risk_second_opinion_provider_for_tests(Some(Box::new(VerdictProvider(verdict))));
    session.set_risk_second_opinion_budget_for_tests(Some(std::sync::Arc::new(
        ai_providers::ProviderBudgetGuard::new(),
    )));
    let action = AiAction::SuggestCommand {
        command: "ls -la".to_string(),
    };
    pending_requests_on(
        session,
        action,
        capabilities(true, true),
        ActionOrigin::Internal,
    )
    .await
}

/// Issue #2174: an auto-execution that the second opinion raises to Red turns
/// into a confirmation, and exactly that moment reports one pending request of
/// the escalation kind.
#[tokio::test]
async fn test_second_opinion_escalation_announces_the_pending_confirmation_once() {
    use crate::pending_request_notifier::{PendingRequestKind, RequestSource};
    let pending = Box::pin(pending_requests_after_second_opinion(
        "red: reads credentials",
    ))
    .await;
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert!(
        matches!(pending[0].kind, PendingRequestKind::Escalation(_)),
        "{pending:?}"
    );
    assert!(matches!(pending[0].source, RequestSource::AiChat));
}

/// Counterpart: a second opinion that only raises to yellow does not escalate
/// (Spec 0092, T13), the command runs and nobody is told a confirmation is
/// pending.
#[tokio::test]
async fn test_yellow_second_opinion_announces_no_pending_confirmation() {
    let pending = Box::pin(pending_requests_after_second_opinion(
        "yellow: may list internal paths",
    ))
    .await;
    assert!(pending.is_empty(), "{pending:?}");
}

/// An unavailable second opinion also turns the auto-execution into a
/// confirmation (fail closed), reported once as an escalation.
#[tokio::test]
async fn test_unavailable_second_opinion_announces_the_pending_confirmation_once() {
    use crate::pending_request_notifier::PendingRequestKind;
    let mut session = test_session(
        vec![AiEvent::Done],
        MockSshTransport::default().with_response("ls -la", output("ok")),
    );
    allow_everything_as_local_server(&mut session);
    session.set_risk_second_opinion_provider_for_tests(Some(Box::new(UnavailableProvider)));
    session.set_risk_second_opinion_budget_for_tests(Some(std::sync::Arc::new(
        ai_providers::ProviderBudgetGuard::new(),
    )));
    let action = AiAction::SuggestCommand {
        command: "ls -la".to_string(),
    };
    let pending = pending_requests_on(
        session,
        action,
        capabilities(true, true),
        ActionOrigin::Internal,
    )
    .await;
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert!(matches!(pending[0].kind, PendingRequestKind::Escalation(_)));
}

/// Issue #2337: "File transfer only" turned on for an open session stops AI
/// command execution and the terminal at once, and announces it through the
/// capability channel. Counter-proof: without `apply_file_transfer_only` the
/// command is proposed (not refused) and the shell opens.
#[tokio::test]
async fn test_applying_file_transfer_only_stops_ai_commands_and_terminal() {
    let session =
        test_session_allowing_everything(vec![AiEvent::Done], MockSshTransport::default());
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    *ssh_manager_core::sync::lock_tolerating_poison(&session.conn.terminal) = Some(tx);
    session.apply_file_transfer_only();
    assert!(ssh_manager_core::sync::lock_tolerating_poison(&session.conn.terminal).is_none());
    let caps = session.capabilities();
    assert!(!caps.exec && caps.file_transfer_only);
    assert_eq!(caps.shell, ShellCapability::Unavailable);

    let err = session
        .open_shell_on(ssh_manager_core::ssh::PtySize { cols: 80, rows: 24 })
        .await
        .err()
        .expect("the terminal is off");
    // The refusal names the setting, not the server.
    assert!(
        matches!(
            &err,
            ssh_manager_core::ssh::SshError::ShellUnavailable(text)
                if text.contains("switched off for this server (File transfer only)")
        ),
        "{err:?}"
    );

    let emitter = TestEmitter::default();
    let handled = handle_action_proposed(
        &session,
        Uuid::new_v4(),
        command(),
        &emitter,
        &NoApprovalObserver,
        empty_store(),
        &ConfirmationRegistry::new(),
        ActionOrigin::Internal,
        test_fresh_rejection_flag(),
    )
    .await;
    assert!(handled);
    let events = emitter.events.lock().unwrap().clone();
    assert_refused(&events, crate::error::ACTION_EXEC_MISSING, "");
}

/// Issue #2337: a reconnect of a session whose profile now has "File
/// transfer only" on sends no exec request (no shell probe) and reports
/// `exec = false`, `file_transfer_only = true`. A reconnect whose profile
/// does not have it on leaves the capabilities of a file-transfer-only
/// session as they are (turning the setting off never loosens, issue #2292).
#[tokio::test]
async fn test_reconnect_with_file_transfer_only_sends_no_exec_request() {
    let session =
        test_session_allowing_everything(vec![AiEvent::Done], MockSshTransport::default());
    assert!(session.capabilities().exec);
    let new_transport = MockSshTransport::default();
    let executed = new_transport.executed_handle();
    *ssh_manager_core::sync::lock_tolerating_poison(&session.conn.status) =
        crate::status::ConnectionStatus::Disconnected;
    session
        .begin_reconnect()
        .expect("disconnected session")
        .succeed(
            Box::new(new_transport),
            Box::new(ssh_manager_core::ai::DefaultOutputRedactor::new()),
            false,
            None,
            true,
        )
        .await;
    assert!(executed.lock().unwrap().is_empty(), "no exec request");
    let caps = session.capabilities();
    assert!(!caps.exec && caps.file_transfer_only, "{caps:?}");

    // Setting turned off again: the open session keeps its restriction.
    let second = MockSshTransport::default();
    let second_executed = second.executed_handle();
    *ssh_manager_core::sync::lock_tolerating_poison(&session.conn.status) =
        crate::status::ConnectionStatus::Disconnected;
    session
        .begin_reconnect()
        .expect("disconnected session")
        .succeed(
            Box::new(second),
            Box::new(ssh_manager_core::ai::DefaultOutputRedactor::new()),
            false,
            None,
            false,
        )
        .await;
    assert!(
        second_executed.lock().unwrap().is_empty(),
        "no exec request"
    );
    let after = session.capabilities();
    assert!(!after.exec && after.file_transfer_only, "{after:?}");
    assert_eq!(after.shell, ShellCapability::Unavailable);
}

/// Issue #2337: "File transfer only" saved after a command was confirmed
/// stops it before the exec request. Counter-proof: without the check in
/// `run_prepared_command` the run ends as `ShellChanged` (the setting reset
/// the command shell) and the user gets no `EXEC_OFF_NOTE`.
#[tokio::test]
async fn test_file_transfer_only_saved_after_confirmation_sends_no_exec_request() {
    let transport = MockSshTransport::default();
    let executed = transport.executed_handle();
    let session = test_session_allowing_everything(vec![AiEvent::Done], transport);
    session.apply_file_transfer_only();
    let emitter = TestEmitter::default();
    let ran = execute_suggested_command(
        &session,
        Uuid::new_v4(),
        Uuid::new_v4(),
        ApprovedCommand::new("uptime".to_string()),
        &emitter,
        empty_store(),
        true,
        LedgerSource::Ai,
        false,
    )
    .await;
    assert!(ran);
    assert!(executed.lock().unwrap().is_empty(), "no exec request");
    assert!(emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .any(|(name, p)| name == "chat-error" && p.to_string().contains(EXEC_OFF_NOTE)));
}

/// Issue #2337: a shell verdict that arrives after the save (a terminal that
/// was opening, an early end seen late) and a reconnect never bring the
/// terminal back. Counter-proof: without the guards `shell` becomes
/// `Available` / `Unknown` again.
#[tokio::test]
async fn test_file_transfer_only_keeps_the_shell_off_against_late_verdicts() {
    let session =
        test_session_allowing_everything(vec![AiEvent::Done], MockSshTransport::default());
    session.record_shell_unavailable_from_early_end();
    session.apply_file_transfer_only();
    assert!(!session.capabilities().exec);

    session.record_shell_verdict(ShellCapability::Available);
    assert_eq!(session.capabilities().shell, ShellCapability::Unavailable);

    // A reconnect forgets early-end verdicts; this one was replaced by the choice.
    *ssh_manager_core::sync::lock_tolerating_poison(&session.conn.status) =
        crate::status::ConnectionStatus::Disconnected;
    session
        .begin_reconnect()
        .expect("disconnected session")
        .succeed(
            Box::new(MockSshTransport::default()),
            Box::new(ssh_manager_core::ai::DefaultOutputRedactor::new()),
            false,
            None,
            false,
        )
        .await;
    assert_eq!(session.capabilities().shell, ShellCapability::Unavailable);

    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    let refused = session.install_terminal(tx);
    assert!(
        matches!(
            &refused,
            Err(ssh_manager_core::ssh::SshError::ShellUnavailable(text))
                if text.contains("switched off for this server (File transfer only)")
        ),
        "{refused:?}"
    );
    assert!(ssh_manager_core::sync::lock_tolerating_poison(&session.conn.terminal).is_none());
}

/// Issue #2337: early end of the terminal, then the save, then a reconnect
/// (setting on or off) with no other verdict in between: the early-end marker
/// must not let the reconnect forget the verdict. Counter-proof: without the
/// marker reset in `apply_file_transfer_only` and the guard in
/// `forget_early_end_shell_verdict` the reconnect sets `Unknown` (either
/// alone is enough to keep the test green).
#[tokio::test]
async fn test_file_transfer_only_after_early_end_survives_a_reconnect_without_verdict() {
    for setting_on in [true, false] {
        let session =
            test_session_allowing_everything(vec![AiEvent::Done], MockSshTransport::default());
        session.record_shell_unavailable_from_early_end();
        session.apply_file_transfer_only();
        *ssh_manager_core::sync::lock_tolerating_poison(&session.conn.status) =
            crate::status::ConnectionStatus::Disconnected;
        session
            .begin_reconnect()
            .expect("disconnected session")
            .succeed(
                Box::new(MockSshTransport::default()),
                Box::new(ssh_manager_core::ai::DefaultOutputRedactor::new()),
                false,
                None,
                setting_on,
            )
            .await;
        let caps = session.capabilities();
        assert_eq!(
            caps.shell,
            ShellCapability::Unavailable,
            "setting {setting_on}"
        );
        assert!(
            caps.file_transfer_only && !caps.exec,
            "setting {setting_on}"
        );
    }
}

/// Issue #2337: a command that runs when "File transfer only" is applied is
/// cancelled like a click on "Cancel". Counter-proof: without the cancel in
/// `apply_file_transfer_only` the cancellation receiver never resolves.
#[tokio::test]
async fn test_applying_file_transfer_only_cancels_the_running_command() {
    let session =
        test_session_allowing_everything(vec![AiEvent::Done], MockSshTransport::default());
    let action_id = Uuid::new_v4();
    let _slot = session
        .transport
        .begin_command(action_id)
        .await
        .expect("session open");
    let cancel = session
        .conn
        .running_command_cancellations
        .register(action_id);
    session.apply_file_transfer_only();
    tokio::time::timeout(std::time::Duration::from_secs(5), cancel)
        .await
        .expect("cancellation delivered")
        .expect("not dropped unresolved");
}
