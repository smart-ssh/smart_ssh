//! Issue #2259 (Spec 0018, section 7): the stored sudo password is fed only if
//! it was stored when the command was decided; the confirmation notice and the
//! actual use agree.

use ssh_manager_core::ai::AiEvent;
use ssh_manager_core::ssh::CommandShell;

use crate::events::TestEmitter;

use super::super::test_support::*;
use super::*;
use crate::orchestration::outgoing::EvaluatedOutgoing;

const SUDO: &str = "sudo ls";

/// Swaps the stored password the moment the proposal is announced, i.e. after
/// the decision was made and before the command is prepared (what a reconnect
/// that loads the password again does).
struct SwapOnProposal<'a> {
    inner: &'a TestEmitter,
    session: &'a Session,
    value: bool,
}

impl crate::events::EventEmitter for SwapOnProposal<'_> {
    fn emit_event(&self, event: &str, payload: serde_json::Value) {
        if event == "chat-action-proposed" {
            self.session
                .swap_sudo_password_for_tests(self.value.then(pw));
        }
        self.inner.emit_event(event, payload);
    }
}

fn pw() -> secrecy::SecretString {
    secrecy::SecretString::from("pw".to_string())
}

/// What a run of `SUDO` did: stdin hand-overs, commands that reached the
/// transport and the notice of the proposal.
struct Run {
    stderr: String,
    stdin_calls: usize,
    ran: usize,
    notice: Option<bool>,
}

/// One chat turn proposing `SUDO`. `at_decision`/`at_run` say whether a
/// password is stored when it is decided and when it runs. `auto`: no
/// confirmation (the run waits for the command slot, the password changes
/// meanwhile); otherwise the user answers `decision` after the change.
async fn run(at_decision: bool, at_run: bool, auto: bool, decision: ActionUserDecision) -> Run {
    Box::pin(run_command(
        SUDO,
        false,
        at_decision,
        at_run,
        auto,
        decision,
    ))
    .await
}

fn failing() -> CommandOutput {
    CommandOutput {
        stdout: vec![],
        stderr: b"sudo: a password is required\n".to_vec(),
        exit_code: Some(1),
        truncated: false,
    }
}

/// As [`run`] for a chosen `proposed` command; `fail` makes every command
/// exit with 1 so that the result carries the sudo password note.
async fn run_command(
    proposed: &str,
    fail: bool,
    at_decision: bool,
    at_run: bool,
    auto: bool,
    decision: ActionUserDecision,
) -> Run {
    let reply = || if fail { failing() } else { output("ok") };
    let transport = MockSshTransport::default()
        .with_response(proposed, reply())
        .with_response(SUDO, reply())
        .with_response("sudo ls -l", reply());
    let stdin_calls = transport.stdin_calls_handle();
    let executed = transport.executed_handle();
    let mut session = test_session_allowing_everything(
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: proposed.to_string(),
            }),
            AiEvent::Done,
        ],
        transport,
    );
    session.set_sudo_password_for_tests(at_decision.then(pw));
    session.set_command_shell_for_tests(if auto {
        CommandShell::Posix
    } else {
        // A recognised non-POSIX shell asks for a confirmation even without a
        // password, and a plain `sudo` call is still fed there.
        CommandShell::Status
    });
    let session = &session;
    let emitter = TestEmitter::default();
    let store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();
    let swapping = SwapOnProposal {
        inner: &emitter,
        session,
        value: at_run,
    };
    let turn = crate::orchestration::run_chat_turn(
        session,
        Uuid::new_v4(),
        &swapping,
        &store,
        &confirmations,
    );
    let answer = async {
        if !auto {
            while !emitter
                .events
                .lock()
                .unwrap()
                .iter()
                .any(|(name, _)| name == "chat-action-proposed")
            {
                tokio::task::yield_now().await;
            }
            respond_to_first_proposed_action(&emitter, &confirmations, decision).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(turn, answer)
    })
    .await
    .expect("turn finishes");
    let notice = emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .find(|(name, _)| name == "chat-action-proposed")
        .and_then(|(_, p)| p["usesStoredSudoPassword"].as_bool());
    let stderr = emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .find(|(name, _)| name == "chat-action-result")
        .and_then(|(_, p)| p["result"]["stderr"].as_str().map(str::to_string))
        .unwrap_or_default();
    let stdin_calls = stdin_calls.lock().unwrap().len();
    let ran = executed.lock().unwrap().len();
    Run {
        stderr,
        stdin_calls,
        ran,
        notice,
    }
}

fn edit() -> ActionUserDecision {
    ActionUserDecision::EditThenApprove {
        command: "sudo ls -l".to_string(),
        shown_preview_token: None,
    }
}

#[tokio::test]
async fn test_a_password_stored_after_the_decision_is_not_fed_when_approved() {
    for decision in [ActionUserDecision::Approve, edit()] {
        let r = Box::pin(run(false, true, false, decision)).await;
        assert_eq!(r.notice, Some(false));
        assert_eq!(r.ran, 1, "the command still runs");
        assert_eq!(r.stdin_calls, 0, "but without the password");
    }
}

#[tokio::test]
async fn test_a_password_stored_after_the_decision_is_not_fed_in_an_automatic_run() {
    let r = Box::pin(run(false, true, true, ActionUserDecision::Approve)).await;
    assert_eq!(r.notice, Some(false));
    assert_eq!(r.ran, 1);
    assert_eq!(r.stdin_calls, 0);
    // Control: no password at either point; the same run, nothing fed.
    let r = Box::pin(run(false, false, true, ActionUserDecision::Approve)).await;
    assert_eq!((r.notice, r.ran, r.stdin_calls), (Some(false), 1, 0));
}

#[tokio::test]
async fn test_a_password_present_at_decision_and_run_is_fed_as_before() {
    let r = Box::pin(run(true, true, false, ActionUserDecision::Approve)).await;
    assert_eq!((r.notice, r.ran, r.stdin_calls), (Some(true), 1, 1));
    // An edit is evaluated anew; the password is stored then too.
    let r = Box::pin(run(true, true, false, edit())).await;
    assert_eq!((r.notice, r.ran, r.stdin_calls), (Some(true), 1, 1));
}

#[tokio::test]
async fn test_a_password_removed_before_the_run_is_not_fed() {
    for decision in [ActionUserDecision::Approve, edit()] {
        let r = Box::pin(run(true, false, false, decision)).await;
        assert_eq!(r.notice, Some(true));
        assert_eq!(r.ran, 1);
        assert_eq!(r.stdin_calls, 0);
    }
}

#[tokio::test]
async fn test_no_password_at_decision_and_none_at_run_feeds_nothing() {
    let r = Box::pin(run(false, false, false, ActionUserDecision::Approve)).await;
    assert_eq!((r.notice, r.ran, r.stdin_calls), (Some(false), 1, 0));
}

/// The binding of the send step, and the note a failing command gets.
async fn send(decided: bool, now: bool) -> (bool, Option<&'static str>) {
    let mut session = test_session_allowing_everything(vec![], MockSshTransport::default());
    session.set_sudo_password_for_tests(now.then(pw));
    session.set_command_shell_for_tests(CommandShell::Posix);
    let store = InMemoryProfileStore::default();
    let evaluated = EvaluatedOutgoing {
        shell: Some(CommandShell::Posix),
        sudo_password_decided: decided,
        ..EvaluatedOutgoing::default()
    };
    let prepared = prepare_command(&session, &store, SUDO.to_string(), &evaluated)
        .await
        .expect("prepared");
    let facts = SudoFeedFacts::of(&prepared);
    let failed = CommandOutput {
        stdout: vec![],
        stderr: vec![],
        exit_code: Some(1),
        truncated: false,
    };
    (
        prepared.sudo_feed().is_some(),
        sudo_password_note(&session, &facts, &failed, false, Some(true)),
    )
}

/// `send(false, true)`: a password stored the whole time, but the decision did
/// not hand it to a command, so the note must not claim it was missing then.
#[tokio::test]
async fn test_the_note_names_a_password_that_was_not_there_at_the_decision() {
    assert!(!SUDO_NOTE_PASSWORD_NOT_DECIDED.contains("no sudo password was stored"));
    assert!(SUDO_NOTE_PASSWORD_NOT_DECIDED.contains("edited"));
    assert_eq!(send(true, true).await, (true, None));
    assert_eq!(
        send(false, true).await,
        (false, Some(SUDO_NOTE_PASSWORD_NOT_DECIDED))
    );
    // Gone since the decision: nothing stored, so no note about it either.
    assert_eq!(send(true, false).await, (false, None));
    assert_eq!(send(false, false).await, (false, None));
}

/// Automatic run: the password arrives after the check, the command fails;
/// the note speaks of the check, not of a confirmation that never happened.
#[tokio::test]
async fn test_a_failing_automatic_run_gets_the_not_decided_note() {
    let r = Box::pin(run_command(
        SUDO,
        true,
        false,
        true,
        true,
        ActionUserDecision::Approve,
    ))
    .await;
    assert_eq!((r.ran, r.stdin_calls), (1, 0));
    assert!(
        r.stderr
            .ends_with(&format!("{SUDO_NOTE_PASSWORD_NOT_DECIDED}\n")),
        "{}",
        r.stderr
    );
    assert!(!SUDO_NOTE_PASSWORD_NOT_DECIDED.contains("confirmation"));
}

/// Edit flow: a password stored throughout, a card that was not one plain
/// call (so it announced nothing), edited to a plain `sudo` call and approved.
#[tokio::test]
async fn test_an_edit_of_an_unannounced_card_into_a_plain_call_is_not_fed() {
    let r = Box::pin(run_command(
        "sudo ls | cat",
        true,
        true,
        true,
        false,
        edit(),
    ))
    .await;
    assert_eq!(r.notice, Some(false));
    assert_eq!((r.ran, r.stdin_calls), (1, 0));
    assert!(
        r.stderr
            .ends_with(&format!("{SUDO_NOTE_PASSWORD_NOT_DECIDED}\n")),
        "{}",
        r.stderr
    );
}
