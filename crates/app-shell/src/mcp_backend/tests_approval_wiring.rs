//! Issue #1932: the MCP backend reports the user's approval to the MCP call
//! (the `ApprovalSignal` ends the tool-call timeout, Spec 0028, §7). The test
//! goes through the same helper the backend uses, so an observer that differs
//! from the capture (e.g. `NoApprovalObserver`) makes it fail.

use app_logic::confirmation::ConfirmationRegistry;
use app_logic::dto::ActionUserDecision;
use app_logic::state::SessionId;
use app_logic::test_support::InMemoryProfileStore;
use mcp_server::{Approval, ApprovalSignal};
use ssh_manager_core::ai::AiEvent;
use ssh_manager_core::profiles::AiAction;
use ssh_manager_core::ssh::mock::MockSftpSession;
use ssh_manager_core::ssh::{CommandOutput, InteractiveShell, PtySize, SshError, SshTransport};

use super::{propose_through_capture, CaptureEmitter};
use crate::test_support::waiting::{expect_within, render_events, NotifyingEmitter};

const PATH: &str = "/etc/hosts";

/// The read goes over SFTP; no command runs.
struct NoTransport;
#[async_trait::async_trait]
impl SshTransport for NoTransport {
    async fn execute(&mut self, _command: &str) -> Result<CommandOutput, SshError> {
        unreachable!()
    }
    async fn open_shell(&mut self, _size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        unreachable!()
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        Ok(())
    }
}

/// Proposes a file read, resolves its confirmation with `decision` and returns
/// the receiver of the approval signal after the action has ended.
#[expect(clippy::large_futures, reason = "test future built inline; not boxed")]
async fn run_with_decision(
    decision: ActionUserDecision,
) -> tokio::sync::oneshot::Receiver<Approval> {
    let session = app_logic::test_support::session_with_ai_and_transport(
        crate::test_support::MockAiProvider::new(vec![AiEvent::Done]),
        Box::new(NoTransport),
    );
    session
        .set_sftp_for_tests(Box::new(
            MockSftpSession::new().with_file(PATH, "127.0.0.1"),
        ))
        .await;
    let emitter = NotifyingEmitter::default();
    let (signal, rx) = ApprovalSignal::channel();
    let capture = CaptureEmitter::new(&emitter, signal, None);
    let confirmations = ConfirmationRegistry::new();
    let profile_store = InMemoryProfileStore::default();

    let action = propose_through_capture(
        &session,
        SessionId::new_v4(),
        AiAction::ReadRemoteFile {
            path: PATH.to_string(),
        },
        &capture,
        &profile_store,
        &confirmations,
        Some("test-client".to_string()),
    );
    let decide = async {
        let proposed = emitter.wait_for_event("chat-action-proposed").await;
        let id = proposed["actionId"].as_str().unwrap().parse().unwrap();
        confirmations.resolve(&id, decision).unwrap();
    };
    expect_within(
        "the MCP read ends after the confirmation",
        || render_events(&emitter.inner),
        async { tokio::join!(action, decide) },
    )
    .await;
    rx
}

#[tokio::test]
async fn test_user_approval_fires_the_approval_signal_once() {
    let mut rx = Box::pin(run_with_decision(ActionUserDecision::Approve)).await;
    assert!(
        matches!(rx.try_recv(), Ok(Approval::Other)),
        "approval must reach the MCP call"
    );
    assert!(rx.try_recv().is_err(), "the signal fires only once");
}

#[tokio::test]
async fn test_user_denial_does_not_fire_the_approval_signal() {
    let mut rx = Box::pin(run_with_decision(ActionUserDecision::Deny)).await;
    assert!(
        rx.try_recv().is_err(),
        "a denial must not end the MCP timeout as an approval"
    );
}
