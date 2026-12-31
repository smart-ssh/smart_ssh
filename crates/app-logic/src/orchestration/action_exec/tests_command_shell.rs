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
    // Boxed: held inline, the future counts twice in this helper's own
    // future and exceeds `future-size-threshold` on macOS.
    let handled = Box::pin(handle_action_proposed(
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
    ));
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
    assert!(
        escalation_facts(
            &session,
            &command,
            None,
            None,
            session.safety.command_shell()
        )
        .shell_not_posix
    );
    assert!(
        !escalation_facts(&session, &read, None, None, session.safety.command_shell())
            .shell_not_posix
    );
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
                false,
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

/// The stored sudo password is fed (or not) by the shell the decision, and with
/// it the confirmation notice, was made under, not by one probed since.
mod shell_bound_feed {
    use super::*;
    use crate::orchestration::outgoing::EvaluatedOutgoing;

    const SUDO: &str = "sudo ls";

    /// Decides under `decided`, then prepares the send on a session whose shell
    /// is `now`. Returns whether the notice said "fed", whether the password is
    /// fed, and the note a failing run would get.
    async fn decide_then_send(
        decided: CommandShell,
        now: CommandShell,
    ) -> (bool, bool, Option<&'static str>) {
        let mut session = test_session_allowing_everything(vec![], MockSshTransport::default());
        session.set_sudo_password_for_tests(Some(secrecy::SecretString::from("pw".to_string())));
        session.set_command_shell_for_tests(decided);
        let action = AiAction::SuggestCommand {
            command: SUDO.to_string(),
        };
        let notice = feeds_stored_sudo_password(&session, &action, session.safety.command_shell());
        let evaluated = EvaluatedOutgoing {
            shell: Some(decided),
            sudo_password_decided: notice,
            ..EvaluatedOutgoing::default()
        };
        session.set_command_shell_for_tests(now);
        let store = InMemoryProfileStore::default();
        let prepared = prepare_command(&session, &store, SUDO.to_string(), &evaluated)
            .await
            .expect("prepared");
        let fed = prepared.sudo_feed().is_some();
        let facts = SudoFeedFacts::of(&prepared);
        let failed = CommandOutput {
            stdout: vec![],
            stderr: vec![],
            exit_code: Some(1),
            truncated: false,
        };
        let note = sudo_password_note(&session, &facts, &failed, false, None);
        (notice, fed, note)
    }

    #[tokio::test]
    async fn test_a_changed_shell_feeds_no_password() {
        for (decided, now) in [
            (CommandShell::Posix, CommandShell::Other),
            (CommandShell::Other, CommandShell::Posix),
            (CommandShell::Posix, CommandShell::Status),
            (CommandShell::Status, CommandShell::Posix),
            (CommandShell::Other, CommandShell::Status),
        ] {
            let (_, fed, note) = decide_then_send(decided, now).await;
            assert!(!fed, "{decided:?} -> {now:?} must not feed");
            assert_eq!(note, Some(SUDO_NOTE_OTHER_SHELL), "{decided:?} -> {now:?}");
        }
    }

    #[tokio::test]
    async fn test_an_unchanged_shell_behaves_as_before_and_matches_the_notice() {
        for (shell, feeds, note) in [
            (CommandShell::Posix, true, None),
            (CommandShell::Status, true, None),
            (CommandShell::Other, false, Some(SUDO_NOTE_UNKNOWN_SHELL)),
        ] {
            let (notice, fed, got) = decide_then_send(shell, shell).await;
            assert_eq!((notice, fed), (feeds, feeds), "{shell:?}");
            if !feeds {
                assert_eq!(got, note, "{shell:?}");
            }
        }
    }

    /// Runs one chat turn that proposes `proposed` on a session whose shell is
    /// `decided`, switches the session to `after` while the confirmation card
    /// is open, then answers with `decision`. Returns the stdin hand-overs, the
    /// commands that reached the transport and whether the shell-changed note
    /// was reported.
    async fn run_with_shell_change(
        decided: CommandShell,
        after: CommandShell,
        decision: ActionUserDecision,
    ) -> (Vec<(String, Vec<u8>)>, Vec<String>, bool) {
        let transport = MockSshTransport::default()
            .with_response(SUDO, output("ok"))
            .with_response("sudo ls -l", output("ok"));
        let stdin_calls = transport.stdin_calls_handle();
        let executed = transport.executed_handle();
        let mut session = test_session_allowing_everything(
            vec![
                AiEvent::ActionProposed(AiAction::SuggestCommand {
                    command: SUDO.to_string(),
                }),
                AiEvent::Done,
            ],
            transport,
        );
        session.set_sudo_password_for_tests(Some(secrecy::SecretString::from("pw".to_string())));
        session.set_command_shell_for_tests(decided);
        let emitter = TestEmitter::default();
        let store = InMemoryProfileStore::default();
        let confirmations = ConfirmationRegistry::new();
        let session = &session;
        let turn = crate::orchestration::run_chat_turn(
            session,
            Uuid::new_v4(),
            &emitter,
            &store,
            &confirmations,
        );
        let responder = async {
            loop {
                let proposed = emitter
                    .events
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(name, _)| name == "chat-action-proposed");
                if proposed {
                    break;
                }
                tokio::task::yield_now().await;
            }
            // The shell is probed differently after the user saw the notice.
            session.safety.store_command_shell(after);
            respond_to_first_proposed_action(&emitter, &confirmations, decision).await;
        };
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(turn, responder)
        })
        .await
        .expect("turn finishes");
        let calls = stdin_calls.lock().unwrap().clone();
        let ran = executed.lock().unwrap().clone();
        let noted =
            emitter.events.lock().unwrap().iter().any(|(name, p)| {
                name == "chat-error" && p.to_string().contains(SHELL_CHANGED_NOTE)
            });
        (calls, ran, noted)
    }

    #[tokio::test]
    async fn test_an_approved_proposal_is_not_fed_after_the_shell_changed() {
        // Control: unchanged shell, the password is handed over.
        let (calls, ran, noted) = Box::pin(run_with_shell_change(
            CommandShell::Posix,
            CommandShell::Posix,
            ActionUserDecision::Approve,
        ))
        .await;
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(ran.len(), 1);
        assert!(!noted);
        for (decided, after) in [
            (CommandShell::Posix, CommandShell::Other),
            (CommandShell::Other, CommandShell::Posix),
            (CommandShell::Posix, CommandShell::Status),
            (CommandShell::Status, CommandShell::Posix),
        ] {
            let (calls, ran, noted) = Box::pin(run_with_shell_change(
                decided,
                after,
                ActionUserDecision::Approve,
            ))
            .await;
            assert!(calls.is_empty(), "{decided:?} -> {after:?}: {calls:?}");
            assert!(ran.is_empty(), "{decided:?} -> {after:?}: {ran:?}");
            assert!(noted, "{decided:?} -> {after:?}");
        }
    }

    #[tokio::test]
    async fn test_an_edited_proposal_is_not_fed_after_the_shell_changed() {
        let edit = || ActionUserDecision::EditThenApprove {
            command: "sudo ls -l".to_string(),
            shown_preview_token: None,
        };
        let (calls, ran, noted) = Box::pin(run_with_shell_change(
            CommandShell::Posix,
            CommandShell::Posix,
            edit(),
        ))
        .await;
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(ran.len(), 1);
        assert!(!noted);
        for (decided, after) in [
            (CommandShell::Posix, CommandShell::Other),
            (CommandShell::Other, CommandShell::Posix),
            (CommandShell::Posix, CommandShell::Status),
        ] {
            let (calls, ran, noted) = Box::pin(run_with_shell_change(decided, after, edit())).await;
            assert!(calls.is_empty(), "{decided:?} -> {after:?}: {calls:?}");
            assert!(ran.is_empty(), "{decided:?} -> {after:?}: {ran:?}");
            assert!(noted, "{decided:?} -> {after:?}");
        }
    }

    /// A binding without a decision shell (an automatic run builds its binding
    /// from the proposal, so this is the fail-closed default) feeds nothing.
    #[tokio::test]
    async fn test_a_binding_without_a_decision_shell_feeds_nothing() {
        let mut session = test_session_allowing_everything(vec![], MockSshTransport::default());
        session.set_sudo_password_for_tests(Some(secrecy::SecretString::from("pw".to_string())));
        session.set_command_shell_for_tests(CommandShell::Posix);
        let store = InMemoryProfileStore::default();
        let prepared = prepare_command(
            &session,
            &store,
            SUDO.to_string(),
            &EvaluatedOutgoing::default(),
        )
        .await
        .expect("prepared");
        assert!(prepared.sudo_feed().is_none());
    }
}

/// Issue #2328: the command only runs on the shell kind it was decided for;
/// the comparison happens with the command slot and the transport lock held.
mod shell_bound_run {
    use super::*;
    use crate::orchestration::outgoing::EvaluatedOutgoing;

    fn note_reported(emitter: &TestEmitter) -> bool {
        emitter
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|(name, p)| name == "chat-error" && p.to_string().contains(SHELL_CHANGED_NOTE))
    }

    /// Runs `ls` bound to `decided` on a session reporting `now`; whether the
    /// command reached the transport and whether the note was reported.
    async fn run_bound(decided: Option<CommandShell>, now: CommandShell) -> (bool, bool) {
        let transport = MockSshTransport::default().with_response(CMD, output("ok"));
        let executed = transport.executed_handle();
        let mut session = test_session_allowing_everything(vec![], transport);
        session.set_command_shell_for_tests(now);
        let emitter = TestEmitter::default();
        let store = InMemoryProfileStore::default();
        execute_suggested_command(
            &session,
            Uuid::new_v4(),
            Uuid::new_v4(),
            ApprovedCommand::with_evaluated(
                CMD.to_string(),
                EvaluatedOutgoing {
                    shell: decided,
                    ..EvaluatedOutgoing::default()
                },
            ),
            &emitter,
            &store,
            true,
            LedgerSource::Ai,
            false,
        )
        .await;
        let ran = !executed.lock().unwrap().is_empty();
        (ran, note_reported(&emitter))
    }

    #[tokio::test]
    async fn test_same_shell_runs_unchanged() {
        for shell in [
            CommandShell::Posix,
            CommandShell::Status,
            CommandShell::Other,
        ] {
            assert_eq!(
                run_bound(Some(shell), shell).await,
                (true, false),
                "{shell:?}"
            );
        }
    }

    #[tokio::test]
    async fn test_another_shell_or_none_decided_does_not_run() {
        for (decided, now) in [
            (Some(CommandShell::Posix), CommandShell::Other),
            (Some(CommandShell::Other), CommandShell::Posix),
            (Some(CommandShell::Posix), CommandShell::Status),
            (None, CommandShell::Posix),
        ] {
            assert_eq!(
                run_bound(decided, now).await,
                (false, true),
                "{decided:?} -> {now:?}"
            );
        }
    }

    /// The shell changes while the command waits for the command slot.
    #[tokio::test]
    async fn test_a_shell_change_while_waiting_for_the_slot_is_detected() {
        let transport = MockSshTransport::default().with_response(CMD, output("ok"));
        let executed = transport.executed_handle();
        let mut session = test_session_allowing_everything(vec![], transport);
        session.set_command_shell_for_tests(CommandShell::Posix);
        let session = &session;
        let emitter = TestEmitter::default();
        let store = InMemoryProfileStore::default();
        let slot = session
            .transport
            .begin_command(Uuid::new_v4())
            .await
            .expect("slot");
        let waiting = execute_suggested_command(
            session,
            Uuid::new_v4(),
            Uuid::new_v4(),
            ApprovedCommand::new(CMD.to_string()),
            &emitter,
            &store,
            true,
            LedgerSource::Ai,
            false,
        );
        tokio::pin!(waiting);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), &mut waiting)
                .await
                .is_err(),
            "must wait for the slot"
        );
        session.safety.store_command_shell(CommandShell::Other);
        drop(slot);
        tokio::time::timeout(std::time::Duration::from_secs(5), waiting)
            .await
            .expect("finishes");
        assert!(executed.lock().unwrap().is_empty());
        assert!(note_reported(&emitter));
    }

    /// An automatic run (no confirmation) whose shell changes while it waits
    /// for the slot does not run either.
    #[tokio::test]
    async fn test_an_automatic_run_is_stopped_after_a_shell_change() {
        let transport = MockSshTransport::default().with_response(CMD, output("ok"));
        let executed = transport.executed_handle();
        let mut session = test_session_allowing_everything(
            vec![
                AiEvent::ActionProposed(AiAction::SuggestCommand {
                    command: CMD.to_string(),
                }),
                AiEvent::Done,
            ],
            transport,
        );
        session.set_command_shell_for_tests(CommandShell::Posix);
        let session = &session;
        let emitter = TestEmitter::default();
        let store = InMemoryProfileStore::default();
        let confirmations = ConfirmationRegistry::new();
        let slot = session
            .transport
            .begin_command(Uuid::new_v4())
            .await
            .expect("slot");
        let turn = crate::orchestration::run_chat_turn(
            session,
            Uuid::new_v4(),
            &emitter,
            &store,
            &confirmations,
        );
        let changer = async {
            // The decision is made (and reported) before the slot is needed.
            while !emitter
                .events
                .lock()
                .unwrap()
                .iter()
                .any(|(name, _)| name == "chat-action-proposed")
            {
                tokio::task::yield_now().await;
            }
            session.safety.store_command_shell(CommandShell::Other);
            drop(slot);
        };
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(turn, changer)
        })
        .await
        .expect("turn finishes");
        assert!(executed.lock().unwrap().is_empty());
        assert!(note_reported(&emitter));
    }
}
