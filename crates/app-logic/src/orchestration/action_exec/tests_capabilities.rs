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

fn assert_refused(events: &[(String, serde_json::Value)], needle: &str) {
    let names: Vec<&str> = events.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        vec!["chat-error"],
        "only the error, no card: {names:?}"
    );
    assert_eq!(events[0].1["code"], crate::error::ACTION_CAPABILITY_MISSING);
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
    assert_refused(&events, "running commands");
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
    assert_refused(&events, "running commands");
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
        assert_refused(&events, "file access");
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
    assert_refused(&events, "file access");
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
    assert_eq!(
        sftp.file_content("/etc/nginx/nginx.conf"),
        Some(b"old".to_vec())
    );
}
