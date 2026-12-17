//! Issue #2247: a failed action leaves a `MessageContent::ActionError` in the
//! history; a successful file read or write leaves none.

use ssh_manager_core::ai::{AiEvent, MessageContent, Role};
use ssh_manager_core::ssh::mock::MockSftpSession;

use crate::events::TestEmitter;
use crate::orchestration::run_chat_turn;

use super::super::test_support::*;
use super::*;

async fn action_errors(session: &Session) -> usize {
    session
        .ai
        .context
        .lock()
        .await
        .history
        .iter()
        .filter(|m| {
            m.role == Role::ActionResult && matches!(m.content, MessageContent::ActionError(_))
        })
        .count()
}

async fn run(session: &Session, approve: bool) {
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();
    let turn = run_chat_turn(
        session,
        Uuid::new_v4(),
        &emitter,
        &profile_store,
        &confirmations,
    );
    if approve {
        tokio::join!(
            turn,
            approve_first_proposed_action(&emitter, &confirmations)
        );
    } else {
        turn.await;
    }
}

fn read(path: &str) -> Vec<AiEvent> {
    vec![
        AiEvent::ActionProposed(AiAction::ReadRemoteFile {
            path: path.to_string(),
        }),
        AiEvent::Done,
    ]
}

fn write(path: &str) -> Vec<AiEvent> {
    vec![
        AiEvent::ActionProposed(AiAction::WriteRemoteFile {
            path: path.to_string(),
            content: "new".to_string(),
        }),
        AiEvent::Done,
    ]
}

#[tokio::test]
async fn test_failed_read_leaves_an_action_error() {
    let session = test_session_allowing_everything(read("/a.conf"), MockSshTransport::default());
    session
        .set_sftp_for_tests(Box::new(MockSftpSession::new()))
        .await;
    run(&session, false).await;
    assert_eq!(action_errors(&session).await, 1);
}

#[tokio::test]
async fn test_successful_read_leaves_no_action_error() {
    let session = test_session_allowing_everything(read("/a.conf"), MockSshTransport::default());
    let sftp = MockSftpSession::new().with_file("/a.conf", b"x=1\n".to_vec());
    session.set_sftp_for_tests(Box::new(sftp)).await;
    run(&session, false).await;
    assert_eq!(action_errors(&session).await, 0);
}

#[tokio::test]
async fn test_failed_write_leaves_an_action_error() {
    let session =
        test_session_allowing_everything(write("/etc/a.conf"), MockSshTransport::default());
    let sftp = MockSftpSession::new()
        .with_file("/etc/a.conf", b"old".to_vec())
        .with_permission_denied("/etc/a.conf");
    session.set_sftp_for_tests(Box::new(sftp)).await;
    run(&session, true).await;
    assert_eq!(action_errors(&session).await, 1);
}

#[tokio::test]
async fn test_successful_write_leaves_no_action_error() {
    let session =
        test_session_allowing_everything(write("/home/a.conf"), MockSshTransport::default());
    session
        .set_sftp_for_tests(Box::new(MockSftpSession::new()))
        .await;
    run(&session, true).await;
    assert_eq!(action_errors(&session).await, 0);
}
