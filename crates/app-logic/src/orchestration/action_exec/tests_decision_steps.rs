//! Issue #866: the named steps behind `handle_user_decision` and
//! `execute_suggested_command`.

use async_trait::async_trait;
use secrecy::{ExposeSecret, SecretString};
use ssh_manager_core::ai::AiEvent;
use ssh_manager_core::filter::{EffectiveScope, FilterEngine, PolicyRules, PolicyStore, Rule};
use ssh_manager_core::ssh::CommandShell;
use uuid::Uuid;

use crate::confirmation::{resolve_action_confirmation, ACTION_CONFIRMATION_UNKNOWN};
use crate::events::TestEmitter;

use super::super::remote_files::under_posix_sh;
use super::super::test_support::*;
use super::execute::{CommandReport, PreparedCommand, SudoFeedFacts, SudoMarkers};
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

/// Records `action_approved` calls and how many commands had already run
/// by then (issue #2333).
struct OrderObserver {
    executed: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    /// Number of executed commands at each `action_approved` call.
    approvals: std::sync::Mutex<Vec<usize>>,
}

impl ApprovalObserver for OrderObserver {
    fn action_approved(&self) {
        let ran = self.executed.lock().unwrap().len();
        self.approvals.lock().unwrap().push(ran);
    }
}

async fn edit_then_approve(edited: &str) -> (Vec<String>, bool) {
    let (ran, rejected, _) = edit_then_approve_observed(edited).await;
    (ran, rejected)
}

/// Also returns the executed-command counts seen by `action_approved`.
async fn edit_then_approve_observed(edited: &str) -> (Vec<String>, bool, Vec<usize>) {
    let transport = MockSshTransport::default().with_response("echo ok", output("ok"));
    let executed = transport.executed_handle();
    let mut session = test_session(vec![AiEvent::Done], transport);
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(DenyRm)));
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let rejection = std::sync::atomic::AtomicBool::new(false);
    let observer = OrderObserver {
        executed: executed.clone(),
        approvals: Default::default(),
    };
    handle_user_decision(
        &session,
        Uuid::new_v4(),
        Uuid::new_v4(),
        AiAction::SuggestCommand {
            command: "ls".to_string(),
        },
        ActionUserDecision::EditThenApprove {
            command: edited.to_string(),
            shown_preview_token: None,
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
        crate::orchestration::outgoing::EvaluatedOutgoing {
            shell: Some(ssh_manager_core::ssh::CommandShell::Posix),
            ..Default::default()
        },
        &rejection,
        ApprovalNotice {
            observer: &observer,
            waited: std::time::Duration::ZERO,
        },
    )
    .await;
    let ran = executed.lock().unwrap().clone();
    let approvals = observer.approvals.lock().unwrap().clone();
    (
        ran,
        rejection.load(std::sync::atomic::Ordering::SeqCst),
        approvals,
    )
}

/// An edited command is evaluated again: a hard `Deny` stops it before the
/// transport is touched.
#[tokio::test]
async fn test_edited_command_is_reevaluated_and_denied_before_it_runs() {
    let (ran, rejected) = edit_then_approve("rm -rf /tmp/x").await;
    assert!(ran.is_empty(), "{ran:?}");
    assert!(rejected);
}

/// Issue #2333: an edit that a `Deny` rule blocks is never reported as
/// approved.
#[tokio::test]
async fn test_issue_2333_blocked_edit_is_not_reported_as_approved() {
    let (ran, _, approvals) = edit_then_approve_observed("rm -rf /tmp/x").await;
    assert!(ran.is_empty(), "{ran:?}");
    assert!(approvals.is_empty(), "{approvals:?}");
}

/// Issue #2333: an edit that passes the re-check is reported once, before it
/// runs.
#[tokio::test]
async fn test_issue_2333_passing_edit_is_reported_once_before_it_runs() {
    let (ran, _, approvals) = edit_then_approve_observed("echo ok").await;
    assert_eq!(ran, vec!["echo ok".to_string()]);
    assert_eq!(approvals, vec![0]);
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
const DONE: &str = "smart-ssh-sudo-done-0123456789abcdef:";

fn markers() -> SudoMarkers {
    SudoMarkers {
        prompt: MARKER.to_string(),
        done: DONE.to_string(),
    }
}

fn prepared(command: &str, password: Option<std::sync::Arc<SecretString>>) -> PreparedCommand {
    PreparedCommand::new(
        command.to_string(),
        None,
        password,
        true,
        markers(),
        Some(CommandShell::Posix),
        CommandShell::Posix,
    )
}

/// Spec 0018, Abschnitt 5: the stored sudo password is handed to the
/// transport (which writes it once the prompt marker is the whole last line)
/// only for a command that was rewritten to read it.
#[test]
fn test_sudo_password_is_handed_over_only_with_the_stdin_flag() {
    let with_sudo = prepared("sudo ls", secret("pw"));
    assert_eq!(
        with_sudo.wire_text(),
        under_posix_sh(&format!(
            "set +eu; sudo -S -p '{MARKER}' -v && printf '%s\\n' '{DONE}' && sudo -n ls; s=$?; sudo -k; exit \"$s\""
        ))
    );
    let (feed_markers, password) = with_sudo.sudo_feed().expect("password handed over");
    assert_eq!(feed_markers.prompt, MARKER);
    assert_eq!(feed_markers.done, DONE);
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
        true,
        markers(),
        Some(CommandShell::Posix),
        CommandShell::Posix,
    );
    assert_eq!(chained_wire.wire_text(), "sudo ls; cat");
    assert!(chained_wire.sudo_feed().is_none());
    assert!(chained_wire.effective_command_for_tests().is_none());

    let plain_shown = PreparedCommand::new(
        "ls; cat".to_string(),
        wire("sudo ls"),
        secret("pw"),
        true,
        markers(),
        Some(CommandShell::Posix),
        CommandShell::Posix,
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

/// Runs one approved `command` with the stored password "hunter2" against
/// `transport`; returns the events and the stdin calls.
async fn run_with_stored_password(
    command: &str,
    transport: MockSshTransport,
    is_root: Option<bool>,
) -> (Vec<(String, serde_json::Value)>, Vec<(String, Vec<u8>)>) {
    run_with_stored_password_on(command, transport, is_root, CommandShell::Posix).await
}

async fn run_with_stored_password_on(
    command: &str,
    transport: MockSshTransport,
    is_root: Option<bool>,
    shell: CommandShell,
) -> (Vec<(String, serde_json::Value)>, Vec<(String, Vec<u8>)>) {
    let stdin_calls = transport.stdin_calls_handle();
    let mut session = test_session_allowing_everything(
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: command.to_string(),
            }),
            AiEvent::Done,
        ],
        transport,
    )
    .with_is_root(is_root);
    session.set_command_shell_for_tests(shell);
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
    let events = emitter.events.lock().unwrap().clone();
    let calls = stdin_calls.lock().unwrap().clone();
    (events, calls)
}

fn result_stderr(events: &[(String, serde_json::Value)]) -> String {
    events
        .iter()
        .find(|(name, _)| name == "chat-action-result")
        .map(|(_, payload)| {
            payload["result"]["stderr"]
                .as_str()
                .unwrap_or("")
                .to_string()
        })
        .expect("a command result")
}

fn failed(stderr: &str) -> CommandOutput {
    CommandOutput {
        stdout: Vec::new(),
        stderr: stderr.as_bytes().to_vec(),
        exit_code: Some(1),
        truncated: false,
    }
}

/// Spec 0018, Abschnitt 5: logged in as root, sudo never asks; the password
/// is not handed over and the dialog does not announce it, but the command
/// still needs confirmation.
#[tokio::test]
async fn test_sudo_password_is_never_handed_over_as_root() {
    let transport = MockSshTransport::default().with_response("sudo ls", output("x"));
    let executed = transport.executed_handle();
    let (events, calls) = run_with_stored_password("sudo ls", transport, Some(true)).await;

    assert!(calls.is_empty(), "{calls:?}");
    assert_eq!(executed.lock().unwrap().as_slice(), ["sudo ls".to_string()]);
    let (_, proposed) = &events[0];
    assert_eq!(proposed["usesStoredSudoPassword"], false);
    assert_eq!(
        proposed["decision"]["Confirm"]["code"], "FILTER_SUDO_PASSWORD_REQUIRES_CONFIRM",
        "{proposed}"
    );
}

/// Spec 0018, Abschnitt 5, Punkt 6: a failed chained `sudo` command tells
/// the AI that only a single simple `sudo` call gets the stored password.
#[tokio::test]
async fn test_failed_chained_sudo_command_explains_the_single_command_rule() {
    let command = "sudo true && sudo ls";
    let transport = MockSshTransport::default()
        .with_response(command, failed("sudo: a password is required\n"));
    let (events, _) = run_with_stored_password(command, transport, Some(false)).await;

    let stderr = result_stderr(&events);
    assert!(
        stderr.starts_with("sudo: a password is required\n"),
        "{stderr}"
    );
    assert!(
        stderr.ends_with(&format!("{SUDO_NOTE_NOT_PLAIN}\n")),
        "{stderr}"
    );
}

/// Spec 0018, Abschnitt 5, Punkt 6 / Abschnitt 9: sudo asked with its own
/// prompt instead of the marker, so nothing was sent; the result says so.
#[tokio::test]
async fn test_sudo_without_the_expected_prompt_says_the_password_was_not_sent() {
    let transport = MockSshTransport::default().with_response(
        sudo_fed("sudo ls"),
        failed("Verification code: sudo: no password was provided"),
    );
    let (events, _) = run_with_stored_password("sudo ls", transport, Some(false)).await;

    let stderr = result_stderr(&events);
    assert!(
        stderr.ends_with(&format!("provided\n{SUDO_NOTE_NO_PROMPT}\n")),
        "{stderr}"
    );
}

/// Spec 0018, Abschnitt 5, Punkt 6: when sudo asked (prompt marker) or got
/// past the check (done marker), a failure is the command's own: no note.
#[test]
fn test_sudo_that_asked_or_passed_the_check_gets_no_note() {
    let mut session = test_session_allowing_everything(vec![], MockSshTransport::default());
    session.set_sudo_password_for_tests(Some(SecretString::from("pw".to_string())));
    let facts = SudoFeedFacts::of(&prepared("sudo ls", secret("pw")));
    let asked = failed(&format!("{MARKER}\nSorry, try again.\n"));
    let mut checked = failed("ls: cannot access 'x'\n");
    checked.stdout = format!("{DONE}\n").into_bytes();
    for output in [asked, checked] {
        assert_eq!(
            sudo_password_note(&session, &facts, &output, false, None),
            None
        );
    }
    assert_eq!(
        sudo_password_note(&session, &facts, &failed("pam: code:"), false, None),
        Some(SUDO_NOTE_NO_PROMPT)
    );
    // Cancelled or succeeded: no note.
    assert_eq!(
        sudo_password_note(&session, &facts, &failed("x"), true, None),
        None
    );
    assert_eq!(
        sudo_password_note(&session, &facts, &output(""), false, None),
        None
    );
}

/// Issue #2023, whole path: the transport's report reaches the note in the
/// result. A password that was written gets no note although the output has
/// no prompt marker (which the old guess would have blamed on sudo).
#[tokio::test]
async fn test_sudo_written_report_suppresses_the_note_in_the_result() {
    let transport = MockSshTransport::default()
        .with_sudo_password_written(true)
        .with_response(sudo_fed("sudo ls"), failed("Sorry, try again."));
    let (events, _) = run_with_stored_password("sudo ls", transport, Some(false)).await;

    let stderr = result_stderr(&events);
    assert!(!stderr.contains(SUDO_NOTE_NO_PROMPT), "{stderr}");
}

/// Issue #2023: the transport's own report decides. The marker inside other
/// output (not the whole last stderr line, so the password was not written)
/// no longer hides the note; a written password never gets it.
#[test]
fn test_sudo_note_follows_the_transport_report_not_the_output() {
    let mut session = test_session_allowing_everything(vec![], MockSshTransport::default());
    session.set_sudo_password_for_tests(Some(SecretString::from("pw".to_string())));
    let facts = SudoFeedFacts::of(&prepared("sudo ls", secret("pw")));
    let echoed = failed(&format!("warning: no newline{MARKER}"));
    assert_eq!(
        sudo_password_note(&session, &facts, &echoed, false, Some(false)),
        Some(SUDO_NOTE_NO_PROMPT)
    );
    // Unreported: the old guess from the output.
    assert_eq!(
        sudo_password_note(&session, &facts, &echoed, false, None),
        None
    );
    // sudo passed its check without asking: the failure is the command's own.
    let mut checked = failed("ls: cannot access 'x'\n");
    checked.stdout = format!("{DONE}\n").into_bytes();
    assert_eq!(
        sudo_password_note(&session, &facts, &checked, false, Some(false)),
        None
    );
    // The done marker followed by more text is not sudo's marker line.
    let mut inside = failed("ls: cannot access 'x'\n");
    inside.stdout = format!("{DONE} tail\n").into_bytes();
    assert_eq!(
        sudo_password_note(&session, &facts, &inside, false, Some(false)),
        Some(SUDO_NOTE_NO_PROMPT)
    );
    // Text without a newline from the login shell before the marker: the
    // marker still ends its line, sudo passed its check.
    let mut after_text = failed("ls: cannot access 'x'\n");
    after_text.stdout = format!("motd{DONE}\n").into_bytes();
    assert_eq!(
        sudo_password_note(&session, &facts, &after_text, false, Some(false)),
        None
    );
    let normal = failed(&format!("{MARKER}\nSorry, try again.\n"));
    assert_eq!(
        sudo_password_note(&session, &facts, &normal, false, Some(true)),
        None
    );
}

/// Spec 0018, Abschnitt 5: the done marker goes to stdout without any
/// redirection (a `>&2` reads differently in csh), and the only shell
/// operators are the two `&&` and the trailing `; s=$?; sudo -k; exit "$s"`.
#[test]
fn test_the_done_marker_is_printed_without_redirection() {
    let p = prepared("sudo -u www-data ls -la /var/www", secret("pw"));
    let wire = under_posix_sh_inner(p.wire_text());
    assert!(
        wire.contains(&format!(
            "-v && printf '%s\\n' '{DONE}' && sudo -n -u www-data"
        )),
        "{wire}"
    );
    assert!(
        !wire.contains('>') && !wire.contains('<') && !wire.contains('|'),
        "{wire}"
    );
    assert_eq!(wire.matches("&&").count(), 2, "{wire}");
    assert!(wire.ends_with("; s=$?; sudo -k; exit \"$s\""), "{wire}");
}

/// Spec 0018, Abschnitt 5: the done marker line is taken out of stdout
/// before the output is shown, logged or given to the AI.
#[test]
fn test_the_done_marker_is_stripped_from_the_output() {
    let facts = SudoFeedFacts::of(&prepared("sudo ls", secret("pw")));
    let mut stdout = format!("{DONE}\nfile-a\nfile-b\n").into_bytes();
    facts.strip_done_marker(&mut stdout);
    assert_eq!(stdout, b"file-a\nfile-b\n");

    // A command without the password keeps its output untouched.
    let unfed = SudoFeedFacts::of(&prepared("sudo ls", None));
    let mut stdout = format!("{DONE}\n").into_bytes();
    unfed.strip_done_marker(&mut stdout);
    assert_eq!(stdout, format!("{DONE}\n").into_bytes());
}

/// A login shell can print text without a newline before the command: the
/// marker then ends that line and is still removed, the text stays.
#[test]
fn test_the_done_marker_after_text_on_the_same_line_is_stripped() {
    let facts = SudoFeedFacts::of(&prepared("sudo ls", secret("pw")));
    let mut stdout = format!("motd{DONE}\nfile-a\n").into_bytes();
    facts.strip_done_marker(&mut stdout);
    assert_eq!(stdout, b"motdfile-a\n");
}

/// Spec 0018, Abschnitt 9, with the shell check of the filter: on a session
/// whose shell is not read as POSIX (zsh, tcsh, fish, unknown), a sudo
/// command with a stored password still needs confirmation. A call without
/// characters such a shell may read as syntax runs in the same form, ending
/// in `; exit $status` (`s=$?` is no assignment in csh, `$?` fails in fish); the password goes only to
/// the prompt marker.
#[tokio::test]
async fn test_sudo_on_a_non_posix_shell_needs_confirmation_and_keeps_the_form() {
    let mut ran = output("ran\n");
    ran.stdout = format!("{DONE}\nran\n").into_bytes();
    let transport = MockSshTransport::default().with_response(sudo_fed_other_shell("sudo ls"), ran);
    let (events, calls) =
        run_with_stored_password_on("sudo ls", transport, Some(false), CommandShell::Status).await;

    let proposed = events
        .iter()
        .find(|(name, _)| name == "chat-action-proposed")
        .map(|(_, payload)| payload.clone())
        .expect("a proposal");
    assert!(proposed["decision"].get("Confirm").is_some(), "{proposed}");
    assert_eq!(proposed["usesStoredSudoPassword"], true, "{proposed}");
    assert_eq!(
        calls,
        vec![(sudo_fed_other_shell("sudo ls"), b"hunter2\n".to_vec())]
    );
    assert!(calls[0].0.ends_with("; exit $status"), "{calls:?}");
}

/// Spec 0018, Abschnitt 5/9 (issue #2024): a shell that is not known to have
/// `$status` may be POSIX with `set -u` or an inherited `status` variable,
/// where `exit $status` fails or reports a wrong code. A plain call runs
/// unchanged without the password and the result says why.
#[tokio::test]
async fn test_sudo_on_an_unknown_shell_gets_no_password() {
    let transport = MockSshTransport::default()
        .with_response("sudo ls", failed("sudo: a password is required"));
    let (events, calls) =
        run_with_stored_password_on("sudo ls", transport, Some(false), CommandShell::Other).await;

    assert!(calls.is_empty(), "{calls:?}");
    let proposed = events
        .iter()
        .find(|(name, _)| name == "chat-action-proposed")
        .map(|(_, payload)| payload.clone())
        .expect("a proposal");
    assert_eq!(proposed["usesStoredSudoPassword"], false, "{proposed}");
    let stderr = result_stderr(&events);
    assert!(
        stderr.ends_with(&format!("{SUDO_NOTE_UNKNOWN_SHELL}\n")),
        "{stderr}"
    );
}

/// Spec 0018, Abschnitt 9: csh reads a backslash inside double quotes
/// literally, so a call that is one simple command for a POSIX shell can be
/// a background chain there whose other part reads stdin. On a session whose
/// shell is not read as POSIX, such a call runs unchanged without the
/// password, the dialog does not announce it, and the result says why.
#[tokio::test]
async fn test_sudo_with_shell_syntax_on_a_non_posix_shell_gets_no_password() {
    let command = "sudo echo \"A\\\" & true ; echo '\"'\\'";
    assert!(ssh_manager_core::filter::is_plain_sudo_invocation(command));
    let transport =
        MockSshTransport::default().with_response(command, failed("sudo: a password is required"));
    let (events, calls) =
        run_with_stored_password_on(command, transport, Some(false), CommandShell::Status).await;

    assert!(calls.is_empty(), "{calls:?}");
    let proposed = events
        .iter()
        .find(|(name, _)| name == "chat-action-proposed")
        .map(|(_, payload)| payload.clone())
        .expect("a proposal");
    assert_eq!(proposed["usesStoredSudoPassword"], false, "{proposed}");
    let stderr = result_stderr(&events);
    assert!(
        stderr.ends_with(&format!("{SUDO_NOTE_OTHER_SHELL}\n")),
        "{stderr}"
    );
}

/// Spec 0018, Abschnitt 9: zsh expands a word starting with `=` to a path, so
/// `sudo =id` is a different command there; on a recognised non-POSIX shell
/// it runs unchanged without the password.
#[tokio::test]
async fn test_sudo_with_a_zsh_expansion_word_gets_no_password() {
    let command = "sudo =id";
    assert!(ssh_manager_core::filter::is_plain_sudo_invocation(command));
    let transport =
        MockSshTransport::default().with_response(command, failed("sudo: a password is required"));
    let (events, calls) =
        run_with_stored_password_on(command, transport, Some(false), CommandShell::Status).await;

    assert!(calls.is_empty(), "{calls:?}");
    let stderr = result_stderr(&events);
    assert!(
        stderr.ends_with(&format!("{SUDO_NOTE_OTHER_SHELL}\n")),
        "{stderr}"
    );
}

/// Issue #2194: a POSIX session refused only for `$'…'` quoting is told so,
/// not that its shell is not POSIX.
#[tokio::test]
async fn test_sudo_with_dollar_quoting_on_a_posix_shell_says_why() {
    let command = "sudo echo $'a'";
    assert!(ssh_manager_core::filter::is_plain_sudo_invocation(command));
    let transport =
        MockSshTransport::default().with_response(command, failed("sudo: a password is required"));
    let (events, calls) =
        run_with_stored_password_on(command, transport, Some(false), CommandShell::Posix).await;

    assert!(calls.is_empty(), "{calls:?}");
    let stderr = result_stderr(&events);
    assert!(
        stderr.ends_with(&format!("{SUDO_NOTE_DOLLAR_QUOTING}\n")),
        "{stderr}"
    );
    assert!(!stderr.contains("not a POSIX shell"), "{stderr}");
}

/// Issue #2194: a `$` that only ends a single-quoted word is no `$'…'`
/// opener, so the dollar-quoting note is not claimed for it.
#[tokio::test]
async fn test_sudo_with_a_dollar_ending_a_quoted_word_gets_no_dollar_note() {
    let command = "sudo grep 'error$' f";
    assert!(ssh_manager_core::filter::is_plain_sudo_invocation(command));
    assert!(super::execute::command_with_stdin_password_flag(
        command,
        &markers(),
        CommandShell::Posix
    )
    .is_some());
    for plain in ["sudo grep \"a$\" f", "sudo grep \\$'x' f"] {
        assert!(!super::execute::has_dollar_quoting(plain), "{plain}");
    }
    for real in ["sudo echo $'a'", "sudo echo x$\"a\"", "sudo echo 'a'$'b'"] {
        assert!(super::execute::has_dollar_quoting(real), "{real}");
    }
}
