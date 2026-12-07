//! Issue #866: the named steps behind `handle_user_decision` and
//! `execute_suggested_command`.

use async_trait::async_trait;
use secrecy::{ExposeSecret, SecretString};
use ssh_manager_core::ai::AiEvent;
use ssh_manager_core::filter::{EffectiveScope, FilterEngine, PolicyRules, PolicyStore, Rule};
use uuid::Uuid;

use crate::confirmation::{resolve_action_confirmation, ACTION_CONFIRMATION_UNKNOWN};
use crate::events::TestEmitter;

use super::super::test_support::*;
use super::execute::{CommandReport, PreparedCommand};
use super::*;

struct DenyRm;
#[async_trait]
impl PolicyStore for DenyRm {
    async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
        PolicyRules::complete(vec![Rule {
            id: ssh_manager_core::filter::RuleId("deny-rm".to_string()),
            pattern: ssh_manager_core::filter::Pattern::Glob("rm *".to_string()),
            action: ssh_manager_core::filter::RuleAction::Deny,
            scope: ssh_manager_core::filter::Scope::Global,
            priority: 0,
            origin: ssh_manager_core::filter::RuleOrigin::User,
        }])
    }
}

async fn edit_then_approve(edited: &str) -> (Vec<String>, bool) {
    let transport = MockSshTransport::default().with_response("echo ok", output("ok"));
    let executed = transport.executed_handle();
    let mut session = test_session(vec![AiEvent::Done], transport);
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(DenyRm)));
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let rejection = std::sync::atomic::AtomicBool::new(false);
    handle_user_decision(
        &session,
        Uuid::new_v4(),
        Uuid::new_v4(),
        AiAction::SuggestCommand {
            command: "ls".to_string(),
        },
        ActionUserDecision::EditThenApprove {
            command: edited.to_string(),
        },
        RejectionReason::User,
        &emitter,
        &profile_store,
        ActionOrigin::Internal,
        None,
        None,
        String::new(),
        String::new(),
        false,
        &rejection,
    )
    .await;
    let ran = executed.lock().unwrap().clone();
    (ran, rejection.load(std::sync::atomic::Ordering::SeqCst))
}

/// An edited command is evaluated again: a hard `Deny` stops it before the
/// transport is touched.
#[tokio::test]
async fn test_edited_command_is_reevaluated_and_denied_before_it_runs() {
    let (ran, rejected) = edit_then_approve("rm -rf /tmp/x").await;
    assert!(ran.is_empty(), "{ran:?}");
    assert!(rejected);
}

/// An edit the filter does not deny runs (the edit click is the confirmation).
#[tokio::test]
async fn test_edited_command_that_passes_reevaluation_runs() {
    let (ran, rejected) = edit_then_approve("echo ok").await;
    assert_eq!(ran, vec!["echo ok".to_string()]);
    assert!(!rejected);
}

/// A decision for an action id that is unknown or already answered is
/// rejected with the distinct code and resolves nothing.
#[test]
fn test_decision_for_stale_or_unknown_action_id_is_rejected() {
    let registry = ConfirmationRegistry::new();
    let id = Uuid::new_v4();
    let err = resolve_action_confirmation(&registry, &id, ActionUserDecision::Approve)
        .expect_err("unknown id");
    assert_eq!(err.code, Some(ACTION_CONFIRMATION_UNKNOWN));

    let _rx = registry.register(id);
    resolve_action_confirmation(&registry, &id, ActionUserDecision::Deny).unwrap();
    let err = resolve_action_confirmation(&registry, &id, ActionUserDecision::Approve)
        .expect_err("stale id");
    assert_eq!(err.code, Some(ACTION_CONFIRMATION_UNKNOWN));
}

/// Output is redacted before it reaches the history and the result event.
#[tokio::test]
async fn test_command_report_redacts_output_before_history_and_event() {
    let session = test_session(vec![AiEvent::Done], MockSshTransport::default());
    let emitter = TestEmitter::default();
    let report = CommandReport {
        session: &session,
        session_id: Uuid::new_v4(),
        action_id: Uuid::new_v4(),
        emitter: &emitter,
        persist: true,
        ledger_source: LedgerSource::Ai,
    };
    report
        .success(
            "cat db.conf".to_string(),
            output("password=hunter2geheim"),
            false,
            false,
        )
        .await;
    let history = session.ai.context.lock().await.history.clone();
    // `CommandOutput` bytes debug-print as numbers: decode them as well.
    let mut dump = format!("{history:?}");
    for m in &history {
        if let MessageContent::CommandResult { output, .. } = &m.content {
            dump.push_str(&String::from_utf8_lossy(&output.stdout));
        }
    }
    assert!(!dump.contains("hunter2geheim"), "{dump}");
    let events = format!("{:?}", emitter.events.lock().unwrap().clone());
    assert!(!events.contains("hunter2geheim"), "{events}");
    assert!(dump.contains("CommandResult"), "{dump}");
}

fn secret(s: &str) -> Option<std::sync::Arc<SecretString>> {
    Some(std::sync::Arc::new(SecretString::from(s.to_string())))
}

const MARKER: &str = "smart-ssh-sudo-0123456789abcdef:";

fn prepared(command: &str, password: Option<std::sync::Arc<SecretString>>) -> PreparedCommand {
    PreparedCommand::new(command.to_string(), None, password, MARKER.to_string())
}

/// Spec 0018, Abschnitt 5: the stored sudo password is handed to the
/// transport (which writes it after the prompt marker) only for a command
/// that was rewritten to read it.
#[test]
fn test_sudo_password_is_handed_over_only_with_the_stdin_flag() {
    let with_sudo = prepared("sudo ls", secret("pw"));
    assert_eq!(
        with_sudo.wire_text(),
        format!("sudo -S -k -p '{MARKER}' ls")
    );
    let (marker, password) = with_sudo.sudo_feed().expect("password handed over");
    assert_eq!(marker, MARKER);
    assert_eq!(password.expose_secret(), "pw");

    // Command without elevation: password stored but never sent.
    let plain = prepared("ls", secret("pw"));
    assert_eq!(plain.wire_text(), "ls");
    assert!(plain.sudo_feed().is_none());

    // The user already supplied `-S`: not rewritten, nothing handed over.
    let own_flag = prepared("sudo -S ls", secret("pw"));
    assert_eq!(own_flag.wire_text(), "sudo -S ls");
    assert!(own_flag.sudo_feed().is_none());

    // No stored password: nothing rewritten.
    let none = prepared("sudo ls", None);
    assert_eq!(none.wire_text(), "sudo ls");
    assert!(none.sudo_feed().is_none());
}

/// Spec 0018, Abschnitt 5: whatever follows `sudo` in a chain, pipe or
/// substitution never gets the password; the command runs unchanged.
#[test]
fn test_sudo_password_is_never_handed_to_a_chained_command() {
    for command in [
        "sudo true; cat | base64",
        "sudo true && cat",
        "sudo true || cat",
        "sudo true | base64",
        "sudo true & cat",
        "sudo echo $(cat)",
        "sudo tee /tmp/x < /dev/stdin",
        "sudo -u root true\ncat",
        "doas cat",
    ] {
        let p = prepared(command, secret("pw"));
        assert_eq!(p.wire_text(), command);
        assert!(p.sudo_feed().is_none(), "{command}");
    }
}

/// Spec 0018, Abschnitt 5: the password is handed over only if the shown
/// command and the edition's transform of it are both one plain `sudo` call.
#[test]
fn test_sudo_password_needs_the_shown_and_the_sent_command_to_qualify() {
    let wire = |text: &str| Some(SecretString::from(text.to_string()));
    let chained_wire = PreparedCommand::new(
        "sudo ls".to_string(),
        wire("sudo ls; cat"),
        secret("pw"),
        MARKER.to_string(),
    );
    assert_eq!(chained_wire.wire_text(), "sudo ls; cat");
    assert!(chained_wire.sudo_feed().is_none());
    assert!(chained_wire.effective_command_for_tests().is_none());

    let plain_shown = PreparedCommand::new(
        "ls; cat".to_string(),
        wire("sudo ls"),
        secret("pw"),
        MARKER.to_string(),
    );
    assert_eq!(plain_shown.wire_text(), "sudo ls");
    assert!(plain_shown.sudo_feed().is_none());
}

/// Spec 0018: a chain after `sudo` runs without the stored password, the
/// dialog does not announce it, and the command still needs confirmation.
#[tokio::test]
async fn test_chained_sudo_command_runs_without_the_stored_password() {
    let command = "sudo true; cat | base64";
    let transport = MockSshTransport::default().with_response(command, output("x"));
    let stdin_calls = transport.stdin_calls_handle();
    let executed = transport.executed_handle();
    let mut session = test_session_allowing_everything(
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: command.to_string(),
            }),
            AiEvent::Done,
        ],
        transport,
    );
    session.set_sudo_password_for_tests(Some(SecretString::from("hunter2".to_string())));
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();

    let turn = crate::orchestration::run_chat_turn(
        &session,
        Uuid::new_v4(),
        &emitter,
        &profile_store,
        &confirmations,
    );
    let responder = approve_first_proposed_action(&emitter, &confirmations);
    tokio::join!(turn, responder);

    assert!(stdin_calls.lock().unwrap().is_empty());
    assert_eq!(executed.lock().unwrap().as_slice(), [command.to_string()]);
    let events = emitter.events.lock().unwrap().clone();
    let (_, proposed) = &events[0];
    assert_eq!(proposed["usesStoredSudoPassword"], false);
    assert_eq!(
        proposed["decision"]["Confirm"]["code"], "FILTER_SUDO_PASSWORD_REQUIRES_CONFIRM",
        "{proposed}"
    );
}
