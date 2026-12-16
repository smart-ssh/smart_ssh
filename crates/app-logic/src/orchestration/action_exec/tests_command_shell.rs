//! The filter reads a command as a POSIX shell does. On a session whose
//! shell is another one (zsh, fish, `cmd.exe` of the local pseudo-server on
//! Windows) or unknown, an allowed command needs confirmation.

use ssh_manager_core::ai::AiEvent;
use ssh_manager_core::ssh::CommandShell;

use crate::events::TestEmitter;

use super::super::test_support::*;
use super::*;

const CMD: &str = "ls -la";

/// Proposes `CMD` under an allow-everything policy on a session with
/// `shell`; a `Confirm` is rejected so the call returns.
async fn proposed_decision(shell: CommandShell) -> (serde_json::Value, bool) {
    let mut session = test_session_allowing_everything(
        vec![AiEvent::Done],
        MockSshTransport::default().with_response(CMD, output("ok")),
    );
    session.set_command_shell_for_tests(shell);
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    let store = InMemoryProfileStore::default();
    let handled = handle_action_proposed(
        &session,
        Uuid::new_v4(),
        AiAction::SuggestCommand {
            command: CMD.to_string(),
        },
        &emitter,
        &NoApprovalObserver,
        &store,
        &confirmations,
        ActionOrigin::Internal,
        test_fresh_rejection_flag(),
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::select! {
            _ = handled => {}
            _ = async {
                loop {
                    let id = emitter
                        .events
                        .lock()
                        .unwrap()
                        .iter()
                        .find(|(n, _)| n == "chat-action-proposed")
                        .map(|(_, p)| p["actionId"].as_str().unwrap().to_string());
                    if let Some(id) = id {
                        if confirmations
                            .resolve(&id.parse().unwrap(), ActionUserDecision::Deny)
                            .is_ok()
                        {
                            return;
                        }
                    }
                    tokio::task::yield_now().await;
                }
            } => {}
        }
    })
    .await
    .expect("must finish");
    let events = emitter.events.lock().unwrap().clone();
    let decision = events
        .iter()
        .find(|(n, _)| n == "chat-action-proposed")
        .map(|(_, p)| p["decision"].clone())
        .expect("proposal event");
    let ran = events.iter().any(|(n, _)| n == "chat-action-result");
    (decision, ran)
}

#[tokio::test]
async fn test_other_shell_turns_allow_into_confirm() {
    let (decision, ran) = proposed_decision(CommandShell::Other).await;
    assert_eq!(
        decision["Confirm"]["code"], "FILTER_SHELL_NOT_POSIX_REQUIRES_CONFIRM",
        "{decision}"
    );
    assert!(!ran, "a rejected confirmation must not run the command");
}

/// Counter-check: a POSIX shell keeps the filter's decision.
#[tokio::test]
async fn test_posix_shell_keeps_auto_exec() {
    let (decision, ran) = proposed_decision(CommandShell::Posix).await;
    assert_eq!(decision, serde_json::json!("AutoExec"));
    assert!(ran);
}

/// File actions go over SFTP, not through the shell: no escalation.
#[test]
fn test_only_commands_depend_on_the_shell() {
    let mut session = test_session_allowing_everything(vec![], MockSshTransport::default());
    session.set_command_shell_for_tests(CommandShell::Other);
    let command = AiAction::SuggestCommand {
        command: CMD.to_string(),
    };
    let read = AiAction::ReadRemoteFile {
        path: "/etc/hostname".to_string(),
    };
    assert!(escalation_facts(&session, &command, None, None).shell_not_posix);
    assert!(!escalation_facts(&session, &read, None, None).shell_not_posix);
}

/// The verdict shown for a rule suggestion names the same step.
#[test]
fn test_rule_suggestion_verdict_names_the_shell() {
    let mut session = test_session_allowing_everything(vec![], MockSshTransport::default());
    assert_eq!(state_independent_escalation_code(&session, CMD, None), None);
    session.set_command_shell_for_tests(CommandShell::Other);
    assert_eq!(
        state_independent_escalation_code(&session, CMD, None),
        Some("FILTER_SHELL_NOT_POSIX_REQUIRES_CONFIRM")
    );
}

/// A reconnect determines the shell of the new connection again.
#[tokio::test]
async fn test_reconnect_probes_the_new_connection() {
    use ssh_manager_core::ssh::SHELL_PROBE;
    let session = test_session_allowing_everything(vec![], MockSshTransport::default());
    for (answer, posix) in [("shell:zsh", false), ("shell:bash", true)] {
        *ssh_manager_core::sync::lock_tolerating_poison(&session.conn.status) =
            crate::status::ConnectionStatus::Disconnected;
        let claim = session.begin_reconnect().expect("disconnected session");
        claim
            .succeed(
                Box::new(MockSshTransport::default().with_response(SHELL_PROBE, output(answer))),
                Box::new(ssh_manager_core::ai::DefaultOutputRedactor::new()),
                false,
                None,
            )
            .await;
        assert_eq!(
            session.safety.command_shell() == CommandShell::Posix,
            posix,
            "{answer}"
        );
    }
}

/// fish has no `$0`: the first probe names no shell there, and the second
/// one (`$FISH_VERSION`) recognises it. A shell that answers neither stays
/// unknown.
#[tokio::test]
async fn test_probe_recognises_fish_by_its_version() {
    use ssh_manager_core::ssh::{SshTransport, FISH_PROBE, SHELL_PROBE};
    let mut fish = MockSshTransport::default()
        .with_response(SHELL_PROBE, output("shell:"))
        .with_response(FISH_PROBE, output("fish:3.7.1"));
    assert_eq!(fish.probe_command_shell().await, CommandShell::Status);
    let mut unknown = MockSshTransport::default()
        .with_response(SHELL_PROBE, output("shell:"))
        .with_response(FISH_PROBE, output("fish:"));
    assert_eq!(unknown.probe_command_shell().await, CommandShell::Other);
}

/// A shell that names itself, or prints the probe text literally, is never
/// asked for `$FISH_VERSION`, so a version variable inherited from the
/// environment cannot make it pass for fish.
#[tokio::test]
async fn test_probe_does_not_ask_a_named_shell_for_fish() {
    use ssh_manager_core::ssh::{SshTransport, FISH_PROBE, SHELL_PROBE};
    for first in ["shell:ksh93", "shell:rbash", "shell:$0"] {
        let mut transport = MockSshTransport::default()
            .with_response(SHELL_PROBE, output(first))
            .with_response(FISH_PROBE, output("fish:3.7.1"));
        assert_eq!(
            transport.probe_command_shell().await,
            CommandShell::Other,
            "{first}"
        );
    }
}
