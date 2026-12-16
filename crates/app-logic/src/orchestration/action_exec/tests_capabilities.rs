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
    assert!(text.contains("Befehlsausführung"), "{text}");
    assert_eq!(
        sftp.file_content("/etc/nginx/nginx.conf"),
        Some(b"old".to_vec())
    );
}

/// Counts `confirmation_pending` calls and wakes a waiter on the first one.
#[derive(Default)]
struct PendingNotices {
    count: std::sync::atomic::AtomicUsize,
    first: tokio::sync::Notify,
}

impl ApprovalObserver for PendingNotices {
    fn action_approved(&self) {}

    fn confirmation_pending(&self) {
        self.count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.first.notify_one();
    }
}

/// Runs the proposal on a session that would otherwise ask for a
/// confirmation (no rules) and returns how often the observer was told one
/// is pending. A proposal that really waits is stopped once it has said so.
async fn pending_notices(action: AiAction, caps: SessionCapabilities) -> usize {
    let session = test_session(vec![AiEvent::Done], MockSshTransport::default());
    pending_notices_on(session, action, caps).await
}

async fn pending_notices_on(
    session: Session,
    action: AiAction,
    caps: SessionCapabilities,
) -> usize {
    session.set_capabilities_for_tests(caps);
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    let notices = PendingNotices::default();
    let proposal = handle_action_proposed(
        &session,
        Uuid::new_v4(),
        action,
        &emitter,
        &notices,
        empty_store(),
        &confirmations,
        ActionOrigin::Internal,
        test_fresh_rejection_flag(),
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::select! {
            _ = proposal => {}
            () = notices.first.notified() => {}
        }
    })
    .await
    .expect("the proposal neither ended nor announced a pending confirmation");
    notices.count.load(std::sync::atomic::Ordering::SeqCst)
}

/// Issue #1845: an action refused for a missing capability never waits for a
/// confirmation, so nobody is told one is pending.
#[tokio::test]
async fn test_refused_command_does_not_announce_a_pending_confirmation() {
    assert_eq!(
        pending_notices(command(), capabilities(false, true)).await,
        0
    );
}

#[tokio::test]
async fn test_refused_file_action_does_not_announce_a_pending_confirmation() {
    let read = AiAction::ReadRemoteFile {
        path: "/etc/hostname".to_string(),
    };
    assert_eq!(pending_notices(read, capabilities(true, false)).await, 0);
}

#[tokio::test]
async fn test_supported_action_announces_its_pending_confirmation_once() {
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
/// the pending confirmation has already been announced.
#[tokio::test]
async fn test_pending_confirmation_is_announced_while_the_second_opinion_hangs() {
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

/// An auto-executable command on a session whose second opinion answers
/// `verdict`; returns how often the observer was told a confirmation waits.
async fn pending_notices_after_second_opinion(verdict: &'static str) -> usize {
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
    pending_notices_on(session, action, capabilities(true, true)).await
}

/// Issue #2174: an auto-execution that the second opinion raises to Red turns
/// into a confirmation, and exactly that moment announces it as pending.
#[tokio::test]
async fn test_second_opinion_escalation_announces_the_pending_confirmation_once() {
    assert_eq!(
        Box::pin(pending_notices_after_second_opinion(
            "red: reads credentials"
        ))
        .await,
        1
    );
}

/// Counterpart: without an escalation the command runs and nobody is told a
/// confirmation is pending.
#[tokio::test]
async fn test_auto_execution_without_escalation_announces_no_pending_confirmation() {
    assert_eq!(
        Box::pin(pending_notices_after_second_opinion("VERDICT: none\nfine")).await,
        0
    );
}
