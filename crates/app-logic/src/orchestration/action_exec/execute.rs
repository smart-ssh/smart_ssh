use super::*;

use ssh_manager_core::ai::{ChatMessage, MessageContent, OutputRedactor, Role};
use ssh_manager_core::audit::{LedgerEntryContent, LedgerSource};
use ssh_manager_core::profiles::{AiAction, ProfileStore};
use ssh_manager_core::ssh::{CommandOutput, CommandShell, ExecOutcome};

use crate::events::{emit_chat_action_result, emit_chat_error, ActionResultPayload, EventEmitter};
use crate::session::Session;
use crate::state::{ActionId, SessionId};

use super::super::approval::{ActionRun, ApprovedAction, ApprovedCommand, AutoScope};
use super::super::chat_turn::{emit_activity_event, push_history_scoped};
use super::super::notes::execute_note_update;
use super::super::remote_files::under_posix_sh;
use super::super::remote_files::{execute_read_remote_file, execute_write_remote_file};

/// Gibt `ActionRun::Finished(true)` zurück, wenn der KI ein Ergebnis im
/// Kontext hinterlegt wurde (`ScopeLost`: nichts gesendet, nichts gemeldet). Das gilt
/// auch für einen Fehlschlag (`SshError`/`ProfileError`): er wird als
/// `ActionError` aufgezeichnet (`emit_action_error`), damit die KI in der
/// automatischen Folgerunde (s. Moduldoc) etwas Neues erfährt statt
/// denselben Vorschlag zu wiederholen.
#[expect(clippy::too_many_arguments, reason = "one argument per input")]
pub(super) async fn execute_action(
    session: &Session,
    session_id: SessionId,
    action_id: ActionId,
    action: ApprovedAction,
    emitter: &dyn EventEmitter,
    profile_store: &dyn ProfileStore,
    persist: bool,
    // Source of the ledger entries (`CommandExecuted`, file read/write).
    // Passed explicitly rather than derived from `persist` (`persist == false`
    // <=> MCP): the flag only happens to coincide, and would attribute a
    // command the human *edited* (`EditThenApprove`) to `Ai` instead of
    // `User` (ADR 0047, point 3).
    ledger_source: LedgerSource,
    // Spec 0068, Teil 3: s. `handle_user_decision`.
    sudo_fallback_announced: bool,
    // Issue #1561: the action's `ActionOrigin` is MCP. Not derivable from
    // `ledger_source`: a confirmed/edited MCP command runs as `User`.
    from_mcp: bool,
) -> ActionRun {
    let (action, scope) = match action {
        ApprovedAction::Command(command) => {
            return run_suggested_command(
                session,
                session_id,
                action_id,
                command,
                emitter,
                profile_store,
                persist,
                ledger_source,
                from_mcp,
            )
            .await;
        }
        ApprovedAction::FileWrite(approved) => {
            return ActionRun::Finished(
                execute_write_remote_file(
                    session,
                    session_id,
                    action_id,
                    approved,
                    emitter,
                    profile_store,
                    persist,
                    sudo_fallback_announced,
                    ledger_source,
                )
                .await,
            );
        }
        ApprovedAction::Other(action, scope) => (action, scope),
    };
    match action {
        AiAction::ProposeNoteUpdate {
            target,
            new_content,
        } => ActionRun::Finished(
            execute_note_update(
                session,
                session_id,
                action_id,
                target,
                new_content,
                emitter,
                profile_store,
                persist,
            )
            .await,
        ),
        AiAction::GenerateDocument { .. } => {
            unreachable!("GenerateDocument braucht nie eine Bestätigung, s. evaluate_action")
        }
        AiAction::AskUser { .. } => {
            unreachable!("AskUser is never executed, see run_one_round")
        }
        AiAction::ReadRemoteFile { path } => {
            execute_read_remote_file(
                session,
                session_id,
                action_id,
                path,
                emitter,
                persist,
                ledger_source,
                scope.as_ref(),
                profile_store,
            )
            .await
        }
        AiAction::SuggestCommand { .. } | AiAction::WriteRemoteFile { .. } => {
            unreachable!("approved commands and file writes are wrapped by ApprovedAction")
        }
    }
}

/// Spec 0018, Abschnitt 7: whether the command starts with `sudo`/`doas`
/// (the escalation to `Confirm` while a password is stored). Says nothing
/// about feeding the password, see [`command_with_stdin_password_flag`].
/// Liefert bei Treffer das Präfix (`"sudo"`/`"doas"`) zurück.
pub(super) fn detect_elevation_prefix(command: &str) -> Option<&'static str> {
    let trimmed = command.trim_start();
    ["sudo", "doas"].into_iter().find(|&prefix| {
        trimmed
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    })
}

/// Spec 0018, Abschnitt 5: the two random markers of one command that gets
/// the stored password. `prompt` is sudo's password prompt; `done` is printed
/// on stdout once sudo has checked the credentials, before the command itself
/// starts, and is taken out of the output again before it is shown, logged or
/// given to the AI.
pub(super) struct SudoMarkers {
    pub(super) prompt: String,
    pub(super) done: String,
}

impl SudoMarkers {
    pub(super) fn new() -> Self {
        Self {
            prompt: ssh_manager_core::ssh::elevated::new_sudo_prompt_marker(),
            done: ssh_manager_core::ssh::elevated::new_sudo_done_marker(),
        }
    }
}

/// Spec 0018, Abschnitt 5: the command prepared for the stored password, if
/// `command` is exactly one simple `sudo` call without its own password or
/// prompt option (`ssh_manager_core::filter::is_plain_sudo_invocation`):
///
/// `/bin/sh -c 'set +eu; sudo -S -p '<prompt>' -v && printf '%s\n' '<done>' && sudo -n …; s=$?; sudo -k; exit "$s"'`
/// (the inner form is quoted as one word, see [`under_posix_sh`])
///
/// Only `sudo -v` runs before `<done>`, so a `<prompt>` before it is sudo's
/// own. `<done>` goes to stdout without any redirection, so it reads the same
/// in every shell (in csh `>&2` would be a file redirection), and the
/// transport stops feeding at the first stdout byte. The command itself
/// starts after `<done>` and runs with the
/// credentials `-v` just cached, never with the password on its stdin. No
/// `-k` on the `-v` step: it would keep `-v` from caching them. The trailing
/// `exit` keeps the shell from replacing itself with the last `sudo`, so
/// all `sudo` calls share the parent process their cached credentials are
/// bound to without a terminal; `sudo -k` then drops those credentials, so
/// they do not outlive the command.
///
/// The POSIX form runs under `/bin/sh -c`, so the state of the login shell
/// (a read-only `s`, `set -e`, an inherited `errexit`, `nounset` or `IFS`, …) cannot skip
/// `sudo -k` or change the exit code (`set +eu` first, `"$s"` quoted).
/// Without a usable `/bin/sh` the wrapped command fails before sudo is
/// reached, so no password is ever written (the transport feeds only after
/// sudo's own prompt marker).
///
/// On a login shell known to have `$status` (fish, csh, tcsh, zsh:
/// [`CommandShell::Status`]), only a call without any character such a shell
/// may read as syntax qualifies
/// ([`ssh_manager_core::filter::is_plain_sudo_for_other_shells`]), and the
/// tail is `; exit $status`: `s=$?` is no assignment in csh and `$?` is a
/// parse error in fish. The credentials stay cached there until sudo's own
/// timeout. On any other shell, including an unknown one that may be POSIX
/// with `set -u` or a variable named `status`, nothing is rewritten.
pub(super) fn command_with_stdin_password_flag(
    command: &str,
    markers: &SudoMarkers,
    shell: CommandShell,
) -> Option<String> {
    if !feeds_on_shell(command, shell) {
        return None;
    }
    let rest = &command.trim_start()["sudo".len()..];
    let quote = ssh_manager_core::ssh::elevated::shell_single_quote;
    let form = |tail: &str| {
        format!(
            "sudo -S -p {} -v && printf '%s\\n' {} && sudo -n{rest}; {tail}",
            quote(&markers.prompt),
            quote(&markers.done)
        )
    };
    Some(if shell == CommandShell::Posix {
        // `/bin/sh -c`: the login shell's rc state (read-only `s`, `set -e`)
        // cannot touch the ending, and it reads one quoted word only.
        under_posix_sh(&format!("set +eu; {}", form("s=$?; sudo -k; exit \"$s\"")))
    } else {
        form("exit $status")
    })
}

/// Whether the stored password may be fed to `command` on a shell of kind
/// `shell`; callers pass the shell the decision was made under.
fn feeds_on_shell(command: &str, shell: CommandShell) -> bool {
    ssh_manager_core::filter::is_plain_sudo_invocation(command)
        && !has_dollar_quoting(command)
        && match shell {
            CommandShell::Posix => true,
            CommandShell::Status => {
                ssh_manager_core::filter::is_plain_sudo_for_other_shells(command)
            }
            CommandShell::Other => false,
        }
}

/// `$'…'` / `$"…"` quote differently in bash than in dash (the `/bin/sh` the
/// POSIX form runs under; applied to every shell), so the gate's reading of
/// the command may differ from what the shell executes: no feed (fail
/// closed).
///
/// Only a real opener counts: a `$` that ends a single-quoted word
/// (`'error$'`), sits inside double quotes or is backslash-escaped is plain
/// text in both shells, so the scan tracks the quote state.
pub(super) fn has_dollar_quoting(command: &str) -> bool {
    #[derive(PartialEq)]
    enum Q {
        None,
        Single,
        Double,
    }
    let mut state = Q::None;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match (&state, c) {
            (Q::Single, '\'') => state = Q::None,
            (Q::Single, _) => {}
            (_, '\\') => {
                chars.next();
            }
            (Q::Double, '"') => state = Q::None,
            (Q::Double, _) => {}
            (Q::None, '\'') => state = Q::Single,
            (Q::None, '"') => state = Q::Double,
            (Q::None, '$') if matches!(chars.peek(), Some('\'' | '"')) => return true,
            (Q::None, _) => {}
        }
    }
    false
}

/// Spec 0018, Abschnitt 7 / Spec 0068, Teil 3: ob die Aktion das hinterlegte
/// Sudo-Passwort nutzt bzw. nutzen KANN — steuert die Eskalation auf `Confirm`
/// (`risk.rs`, `escalation.rs`). Die Ankündigung im Bestätigungsdialog kommt
/// dagegen aus [`feeds_stored_sudo_password`].
///
/// Spec 0068, Teil 3 (Release-Gate C): für `WriteRemoteFile` auch dann,
/// wenn Sudo erst als Fallback nach einem Rechte-Fehler nötig würde
/// (`execute_write_remote_file`) — sonst schöbe die App Sudo nach der
/// Bestätigung still nach. Der Fallback dort bekommt genau den im Dialog
/// gesendeten Wert durchgereicht, ist also an die Ankündigung gebunden.
///
/// For a command this is deliberately broad: every command that starts with
/// `sudo`/`doas`. Whether the password is really fed is
/// [`feeds_stored_sudo_password`].
///
/// Issue #1667: ohne Befehlsausführung gibt es keinen Sudo-Fallback, also
/// keine Ankündigung und keine Eskalation.
pub(super) fn uses_stored_sudo_password(session: &Session, action: &AiAction) -> bool {
    session.safety.sudo_password.is_some()
        && session.capabilities().exec
        && match action {
            AiAction::SuggestCommand { command } => detect_elevation_prefix(command).is_some(),
            AiAction::WriteRemoteFile { .. } => true,
            _ => false,
        }
}

/// Spec 0018, Abschnitt 7: whether the stored password is handed over when
/// the action runs on a shell of kind `shell` — the notice in the confirmation
/// dialog, made under the shell read at proposal time. For a command
/// only one simple `sudo` call qualifies, and never when logged in as root
/// (Abschnitt 5). Issue #1667: never without command execution.
pub(super) fn feeds_stored_sudo_password(
    session: &Session,
    action: &AiAction,
    shell: CommandShell,
) -> bool {
    session.safety.sudo_password.is_some()
        && session.capabilities().exec
        && match action {
            AiAction::SuggestCommand { command } => {
                session.is_root() != Some(true) && feeds_on_shell(command, shell)
            }
            AiAction::WriteRemoteFile { .. } => true,
            _ => false,
        }
}

/// Reports an error that occurred while executing an action, both as a
/// `chat-error` event (immediately visible in the UI) and as an
/// `ActionResult` entry in the context (Spec 0021, section 3, like the
/// `Decision::Deny` case) — without the latter the AI would never see the
/// failure and the turn would end without a follow-up round. Always returns
/// `true`, for use directly as a `return` expression.
pub(crate) async fn emit_action_error(
    session: &Session,
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    message: String,
    code: Option<&'static str>,
    persist: bool,
) -> bool {
    emit_chat_error(emitter, session_id, message.clone(), code);
    record_action_error(session, message, persist).await
}

/// The history half shared by every action-error emitter: the AI sees
/// `ai_text` as an `ActionError` result. Always returns `true`.
async fn record_action_error(session: &Session, ai_text: String, persist: bool) -> bool {
    push_history_scoped(
        session,
        ChatMessage {
            role: Role::ActionResult,
            content: MessageContent::ActionError(ai_text),
        },
        persist,
    )
    .await;
    true
}

/// The shared redaction contract of the two emit helpers below: `name` (a
/// path or command the server or the AI chose) is passed raw; the redacted
/// form is returned and replaces `name` in the app's `message`, which names
/// it for the UI.
fn redact_name(session: &Session, message: &str, name: &str) -> (String, String) {
    let redacted = session.redactor.redact_text(name);
    let message = if name.is_empty() {
        message.to_string()
    } else {
        message.replace(name, &redacted)
    };
    (message, redacted)
}

/// Like [`emit_action_error`] for an error that names a path (or another name
/// the server or the AI chose) in the UI text. `message` names the raw `name`
/// (redacted here); the AI gets `ai_message`, which names nothing: a name
/// reaches the AI only as the `source` of a fence (Spec 0039, section 3).
pub(crate) async fn emit_action_error_with_ai_text(
    session: &Session,
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    (message, ai_message, name): (&str, &str, &str),
    code: Option<&'static str>,
    persist: bool,
) -> bool {
    let (message, _) = redact_name(session, message, name);
    crate::events::emit_chat_error_with_details(
        emitter,
        session_id,
        message,
        code,
        crate::events::ChatErrorDetails {
            ai_text: Some(ai_message.to_string()),
            ..Default::default()
        },
    );
    record_action_error(session, ai_message.to_string(), persist).await
}

/// Spec 0039, Abschnitte 1, 3 und 5: like [`emit_action_error`] for an error
/// whose text the server controls (an SFTP status message, sudo's stderr, a
/// transport error). `message` is the app's own part: the UI form names the
/// path or command, the AI form does not, because a name the server or the
/// AI chose must not stand outside the fence; `source` names it inside.
/// `server_text` is redacted and fenced as `<stderr>` with `source`. `source`
/// is passed raw and redacted here, as are its occurrences in `message`. The
/// session then counts as having read untrusted content, and the injection
/// check runs as for command output.
///
/// `leftover_paths` (Issue #2365) are entries a failed cleanup may have left on
/// the server; they travel in a structured field, and the UI names them from
/// that field in its translated text, not from the redacted server text.
#[expect(clippy::too_many_arguments, reason = "one argument per input")]
pub(crate) async fn emit_action_error_with_server_text(
    session: &Session,
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    action_id: ActionId,
    (message, ai_message): (&str, &str),
    (source, server_text): (&str, &str),
    code: Option<&'static str>,
    leftover_paths: &[String],
    persist: bool,
) -> bool {
    use ssh_manager_core::ai::{fence_untrusted, UntrustedKind};
    let server_text = session.redactor.redact_text(server_text);
    // The UI text names the source as well; it must not show a secret in it.
    let (message, source) = redact_name(session, message, source);
    let ai_text = format!(
        "{ai_message}:\n{}",
        fence_untrusted(UntrustedKind::CommandStderr, &source, &server_text)
    );
    crate::events::emit_chat_error_with_details(
        emitter,
        session_id,
        format!("{message}: {server_text}"),
        code,
        crate::events::ChatErrorDetails {
            ai_text: Some(ai_text.clone()),
            leftover_paths: (!leftover_paths.is_empty()).then(|| leftover_paths.to_vec()),
            ..Default::default()
        },
    );
    record_action_error(session, ai_text, persist).await;
    session
        .safety
        .untrusted_content_ingested
        .store(true, std::sync::atomic::Ordering::SeqCst);
    check_for_injected_instructions(
        session,
        session_id,
        emitter,
        action_id,
        &server_text,
        "action_error",
    )
    .await;
    true
}

/// A command prepared for the transport call (sudo stdin handling and the
/// edition's outgoing transform applied). `command` and `effective_command`
/// are what is shown and stored; `wire_*` exist only for the transport call.
pub(super) struct PreparedCommand {
    command: String,
    /// `command` with the stdin password flag, when the stored sudo password
    /// applies (Spec 0018, Abschnitt 5).
    effective_command: Option<String>,
    /// Issue #464 (Spec 0038): the edition's transform of the approved command.
    wire_command: Option<secrecy::SecretString>,
    wire_effective_command: Option<String>,
    sudo_password: Option<std::sync::Arc<secrecy::SecretString>>,
    /// The markers in `effective_command`/`wire_effective_command`.
    markers: SudoMarkers,
    /// Why a plain `sudo` call was not rewritten although a password is
    /// stored: the shell, or the decision (Abschnitt 9); decided once in
    /// [`Self::new`].
    feed_refusal: Option<FeedRefusal>,
}

impl PreparedCommand {
    /// Pure part of the preparation: derive the sudo-rewritten variants. The
    /// password is used only when the decision handed it over (see
    /// `password_decided` below) and both the shown and the sent command are
    /// one simple `sudo` call, and only on the shell the decision (and with it the
    /// confirmation notice) was made under: `decided` is that shell, `current`
    /// the one the session reports now. If they differ, or no decision shell
    /// is known, nothing is rewritten and the refusal is reported as a
    /// non-POSIX shell (fail closed; this only ever removes feeding). A real
    /// run is stopped earlier by `run_prepared_command` (#2328).
    ///
    /// `password_decided` is whether the decision handed the stored password
    /// to a command (issue #2259, Spec 0018, section 7): without it the
    /// password stored now is dropped, so a password that arrived after the
    /// confirmation (a reconnect that loaded it) is never fed. Like the
    /// shell binding, this only ever removes feeding.
    pub(super) fn new(
        command: String,
        wire_command: Option<secrecy::SecretString>,
        sudo_password: Option<std::sync::Arc<secrecy::SecretString>>,
        password_decided: bool,
        markers: SudoMarkers,
        decided: Option<CommandShell>,
        current: CommandShell,
    ) -> Self {
        use secrecy::ExposeSecret;
        let bound = decided.filter(|decided| *decided == current);
        let password_arrived = sudo_password.is_some() && !password_decided;
        let sudo_password = sudo_password.filter(|_| password_decided);
        let effective_command = bound
            .zip(sudo_password.as_ref())
            .and_then(|(shell, _)| command_with_stdin_password_flag(&command, &markers, shell));
        let wire_effective_command = match (&wire_command, bound) {
            (Some(prepared), Some(shell)) => effective_command.as_ref().and_then(|_| {
                command_with_stdin_password_flag(prepared.expose_secret(), &markers, shell)
            }),
            (Some(_), None) => None,
            (None, _) => effective_command.clone(),
        };
        let effective_command = effective_command.filter(|_| wire_effective_command.is_some());
        let feed_refusal = ssh_manager_core::filter::is_plain_sudo_invocation(&command)
            .then(|| match bound {
                Some(shell) if feeds_on_shell(&command, shell) => {
                    password_arrived.then_some(FeedRefusal::PasswordNotDecided)
                }
                Some(CommandShell::Other) => Some(FeedRefusal::UnknownShell),
                Some(_) if has_dollar_quoting(&command) => Some(FeedRefusal::DollarQuoting),
                _ => Some(FeedRefusal::ShellSyntax),
            })
            .flatten();
        Self {
            command,
            effective_command,
            wire_command,
            wire_effective_command,
            sudo_password,
            markers,
            feed_refusal,
        }
    }

    /// The text for the transport call.
    pub(super) fn wire_text(&self) -> &str {
        match &self.wire_effective_command {
            Some(rewritten) => rewritten.as_str(),
            None => match &self.wire_command {
                Some(prepared) => secrecy::ExposeSecret::expose_secret(prepared),
                None => self.command.as_str(),
            },
        }
    }

    #[cfg(test)]
    pub(super) fn effective_command_for_tests(&self) -> Option<&str> {
        self.effective_command.as_deref()
    }

    /// The markers and the stored password, when the command was rewritten
    /// to read it. The transport writes it only once the prompt marker is the
    /// whole last line of stderr.
    pub(super) fn sudo_feed(&self) -> Option<(&SudoMarkers, &secrecy::SecretString)> {
        self.wire_effective_command.as_ref()?;
        let password = self.sudo_password.as_deref()?;
        Some((&self.markers, password))
    }
}

/// Spec 0018, Abschnitt 9: what a failed `sudo` command needs to know about
/// the stored password, taken from the prepared command before it is
/// consumed.
pub(super) struct SudoFeedFacts {
    starts_with_sudo: bool,
    /// Why a plain `sudo` call was not fed although a password is stored:
    /// the shell (or one probed differently since the decision), or the
    /// decision that did not hand the password over.
    feed_refusal: Option<FeedRefusal>,
    /// The markers, when the password was offered to the command.
    fed: Option<(String, String)>,
}

/// Why a stored sudo password was kept from a plain `sudo` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FeedRefusal {
    /// The shell is [`CommandShell::Other`]: not recognised, so nothing is
    /// rewritten for it.
    UnknownShell,
    /// A recognised non-POSIX shell and a call with a character such a shell
    /// may read as syntax or a word it expands, or a shell that was probed
    /// differently between the decision and the run (nothing is fed then).
    ShellSyntax,
    /// A POSIX shell, but the call has `$'…'` / `$"…"` quoting, which bash
    /// and dash read differently.
    DollarQuoting,
    /// The decision did not hand the stored password over (issue #2259): it
    /// was stored only afterwards, or the confirmed card (or an edit of it)
    /// did not announce it. The note names no single cause because the
    /// decision does not record which one it was.
    PasswordNotDecided,
}

impl SudoFeedFacts {
    pub(super) fn of(prepared: &PreparedCommand) -> Self {
        Self {
            starts_with_sudo: detect_elevation_prefix(&prepared.command) == Some("sudo"),
            feed_refusal: prepared.feed_refusal,
            fed: prepared
                .sudo_feed()
                .map(|(markers, _)| (markers.prompt.clone(), markers.done.clone())),
        }
    }
}

/// Spec 0018, Abschnitt 9: the note added to the stderr of a failed `sudo`
/// command while a sudo password is stored, so that the AI learns why the
/// password did not help: the command was not one simple `sudo` call, or
/// sudo did not ask with its usual prompt (e.g. a PAM module with its own
/// prompt). When the password was not fed, the note names the shell refusal
/// (unknown shell, non-POSIX shell syntax, `$'...'` quoting), the password the
/// decision did not hand over, or else the "not one simple call" reason. `None` when the command was cancelled or
/// succeeded, did not start with `sudo`, no password is stored, the login is
/// root, sudo did ask, or sudo passed its check without asking. `written` is
/// the transport's own report (issue #2023) whether it wrote the password:
/// `Some(true)` never gives the note; `Some(false)` gives the "no prompt" note
/// unless the done marker line (the marker ending a stdout line, whatever
/// precedes it) is in stdout (sudo passed its check). `None`
/// (a transport that does not report it) falls back to looking for the markers
/// in the output.
pub(super) fn sudo_password_note(
    session: &Session,
    facts: &SudoFeedFacts,
    output: &CommandOutput,
    cancelled: bool,
    written: Option<bool>,
) -> Option<&'static str> {
    if cancelled
        || output.exit_code == Some(0)
        || !facts.starts_with_sudo
        || session.safety.sudo_password.is_none()
        || session.is_root() == Some(true)
    {
        return None;
    }
    match &facts.fed {
        None => match facts.feed_refusal {
            Some(FeedRefusal::UnknownShell) => Some(SUDO_NOTE_UNKNOWN_SHELL),
            Some(FeedRefusal::ShellSyntax) => Some(SUDO_NOTE_OTHER_SHELL),
            Some(FeedRefusal::DollarQuoting) => Some(SUDO_NOTE_DOLLAR_QUOTING),
            Some(FeedRefusal::PasswordNotDecided) => Some(SUDO_NOTE_PASSWORD_NOT_DECIDED),
            None => Some(SUDO_NOTE_NOT_PLAIN),
        },
        Some((prompt, done)) => {
            let checked = done_marker_line(&output.stdout, done).is_some();
            match written {
                // sudo got past its check without a password (cached
                // credentials, NOPASSWD): the failure is the command's own.
                Some(false) => (!checked).then_some(SUDO_NOTE_NO_PROMPT),
                Some(true) => None,
                None => {
                    let asked = String::from_utf8_lossy(&output.stderr).contains(prompt.as_str());
                    (!asked && !checked).then_some(SUDO_NOTE_NO_PROMPT)
                }
            }
        }
    }
}

pub(super) const SUDO_NOTE_NOT_PLAIN: &str = "smart-ssh: the stored sudo password is only handed to a command that is exactly one simple `sudo ...` call (no pipe, `;`, `&&`, `&`, redirection, substitution or parameter expansion beyond a plain `$name`, and none of sudo's own -S, -A, -p or -n options). This command ran without it.";
pub(super) const SUDO_NOTE_OTHER_SHELL: &str = "smart-ssh: the login shell of this server is not a POSIX shell, so the stored sudo password is only handed to a `sudo ...` call without any of & | ; \\ # ( ) $ < > ! ^ % = ~, a backtick or a line break after `sudo`, also inside quotes. This command ran without it.";
pub(super) const SUDO_NOTE_DOLLAR_QUOTING: &str = "smart-ssh: the command uses `$'...'` or `$\"...\"` quoting, which bash and dash read differently, so the stored sudo password is not sent. Use plain single or double quotes. This command ran without it.";
pub(super) const SUDO_NOTE_UNKNOWN_SHELL: &str = "smart-ssh: smart-ssh could not recognise the login shell of this server (it is not sh, bash, dash, ksh, ash, mksh, posh, fish, csh, tcsh or zsh), so the stored sudo password is not sent there. This command ran without it.";
pub(super) const SUDO_NOTE_PASSWORD_NOT_DECIDED: &str = "smart-ssh: when this command was checked, the stored sudo password was not part of it (it was stored only afterwards, or it was not part of the command as checked, for instance when the command was edited), so the password is not sent. This command ran without it. Request the command again to use it.";
pub(super) const SUDO_NOTE_NO_PROMPT: &str = "smart-ssh: sudo did not show its usual password prompt in time, so the stored sudo password was not sent. For a redirection or several steps as root, use one plain call such as `sudo sh -c '...'`, or the file-write tool.";

impl SudoFeedFacts {
    /// Takes the done marker line out of `stdout` (Abschnitt 5): it is only
    /// a signal for the transport and never part of the command's output.
    pub(super) fn strip_done_marker(&self, stdout: &mut Vec<u8>) {
        let Some((_, done)) = &self.fed else {
            return;
        };
        if let Some(range) = done_marker_line(stdout, done) {
            stdout.drain(range);
        }
    }
}

/// Byte range of the done marker plus its newline, wherever the marker starts
/// in the line: a login shell may have written text without a newline just
/// before the command, so the marker does not always start a line. The marker
/// is unguessable per run (issue #2023).
fn done_marker_line(stdout: &[u8], done: &str) -> Option<std::ops::Range<usize>> {
    let line = format!("{done}\n");
    let line = line.as_bytes();
    let start = stdout.windows(line.len()).position(|w| w == line)?;
    Some(start..start + line.len())
}

fn append_note(stderr: &mut Vec<u8>, note: &str) {
    if !stderr.is_empty() && !stderr.ends_with(b"\n") {
        stderr.push(b'\n');
    }
    stderr.extend_from_slice(note.as_bytes());
    stderr.push(b'\n');
}

/// Applies the outgoing transform and the sudo stdin handling to the approved
/// command. `Err` carries the message for `emit_action_error`.
pub(super) async fn prepare_command(
    session: &Session,
    profile_store: &dyn ProfileStore,
    command: String,
    evaluated: &EvaluatedOutgoing,
) -> Result<PreparedCommand, String> {
    // Issue #464 (Spec 0038): the edition's transform runs on the final
    // approved command, right before the transport call.
    // Issue #1855: bound to what the decision evaluated.
    let wire_command = super::super::outgoing::prepare_for_send(
        session,
        profile_store,
        ssh_manager_core::outgoing::OutgoingKind::Command,
        &command,
        evaluated,
    )
    .await?;
    // Spec 0018, Abschnitt 5: as root, sudo never asks; the password is
    // not handed over at all.
    let sudo_password = session
        .safety
        .sudo_password
        .get()
        .filter(|_| session.is_root() != Some(true));
    // Bound to the shell of the decision; `None` (no decision shell) feeds nothing.
    Ok(PreparedCommand::new(
        command,
        wire_command,
        sudo_password,
        evaluated.sudo_password_decided,
        SudoMarkers::new(),
        evaluated.shell,
        session.safety.command_shell(),
    ))
}

/// Result note when the login shell kind differs from the one the decision
/// (and the user's confirmation) was made under (issue #2328, Spec 0018).
pub(super) const SHELL_CHANGED_NOTE: &str = "smart-ssh: the login shell of this server changed after this command was checked, so it was not run. Request the command again.";

/// Result note when "File transfer only" was saved after the command was
/// confirmed (issue #2337, Spec 0057).
pub(super) const EXEC_OFF_NOTE: &str = "smart-ssh: command execution was switched off for this server (File transfer only) after this command was checked, so it was not run.";

/// Why a prepared command did not produce an outcome.
pub(super) enum RunFailure {
    /// The login shell kind is not the decided one (or none was decided);
    /// nothing was sent to the server.
    ShellChanged,
    /// "File transfer only" was saved after the command was confirmed;
    /// nothing was sent to the server (issue #2337).
    ExecOff,
    /// An automatic run whose server scope (tags) is not the evaluated one
    /// any more (issue #2258); nothing was sent. The caller asks the user instead,
    /// or skips the action after a Stop.
    ScopeLost,
    Transport(ssh_manager_core::ssh::SshError),
}

impl From<ssh_manager_core::ssh::SshError> for RunFailure {
    fn from(err: ssh_manager_core::ssh::SshError) -> Self {
        Self::Transport(err)
    }
}

/// Starts the command, streams its live output and waits for the result.
/// Also returns the "waiting for input" flag set by the live forwarder.
/// `decided` is the shell kind of the decision: with the command slot and the
/// transport lock held, right before the exec request, it is compared with the
/// current one; any difference (or none decided) stops the run. For an
/// automatic run (`scope` set) the server's tags are re-read at the same place
/// and compared with those of the evaluation (issue #2258). The checks can
/// only stop a run.
#[expect(clippy::too_many_arguments, reason = "one argument per input")]
async fn run_prepared_command(
    session: &Session,
    session_id: SessionId,
    action_id: ActionId,
    emitter: &dyn EventEmitter,
    prepared: &PreparedCommand,
    decided: Option<CommandShell>,
    from_mcp: bool,
    scope: Option<(&AutoScope, &dyn ProfileStore)>,
) -> (
    Result<ExecOutcome, RunFailure>,
    std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    // Spec 0027, Abschnitt 3: registered before the call so that
    // `commands::cancel_running_command` can hit this `action_id` at any time
    // during execution. The call below consumes `cancel_rx`; the `resolve()`
    // afterwards removes the registry entry in every case (otherwise each
    // regularly finished command would leave an entry behind).
    let cancel_rx = session
        .conn
        .running_command_cancellations
        .register(action_id);

    // Issue #325 (Spec 0106): the transport additionally hands every output
    // chunk to `live_sink` while the command runs; `forward_live_output`
    // redacts and throttles it into `chat-action-output` events. Display
    // only. The forwarder ends when the transport drops the sink.
    let (live_sink, live_chunks) = ssh_manager_core::ssh::exec_output_channel();
    // Issue #327: set by the forwarder while the "probably waiting for
    // input" hint is shown. Backend-owned.
    let waiting_for_input = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let execution = async {
        // Issue #328: AI commands of one session stay serial through the
        // command slot, but the transport lock is only held to open the exec
        // channel.
        let Some(_slot) = session
            .transport
            .begin_command_from(action_id, from_mcp)
            .await
        else {
            return Err(RunFailure::Transport(
                ssh_manager_core::ssh::SshError::ChannelError(
                    "session is disconnecting".to_string(),
                ),
            ));
        };
        let run_command = prepared.wire_text();
        // Spec 0114 §4: keep the device awake while the command runs.
        let _activity = crate::background_keepalive::background_activity();
        let mut transport = session.transport.lock().await;
        // Issue #2337: checked under the transport lock, after the
        // confirmation, so a save in between still stops the command.
        if session.capabilities().file_transfer_only {
            return Err(RunFailure::ExecOff);
        }
        if decided != Some(session.safety.command_shell()) {
            return Err(RunFailure::ShellChanged);
        }
        if let Some((scope, profile_store)) = scope {
            if !scope
                .check_and_record_approval(session, profile_store)
                .await
            {
                return Err(RunFailure::ScopeLost);
            }
        }
        // Spec 0018, Abschnitt 5: the password goes only to sudo's own
        // prompt. A transport that cannot wait for it never gets it; stdin
        // is closed at once instead.
        let (started, stdin): (_, Option<&[u8]>) = match prepared.sudo_feed() {
            Some((markers, password)) => (
                transport
                    .start_exec_with_sudo_password(run_command, &markers.prompt, password)
                    .await?,
                Some(&[]),
            ),
            None => (transport.start_exec(run_command, None).await?, None),
        };
        match started {
            Some(running) => {
                drop(transport);
                Ok(running.run(cancel_rx, live_sink).await?)
            }
            // Transport without split start/run: keeps the lock for the
            // whole command.
            None => Ok(transport
                .execute_streaming(run_command, stdin, cancel_rx, live_sink)
                .await?),
        }
    };
    let (raw_outcome, ()) = tokio::join!(
        execution,
        super::super::live_output::forward_live_output(
            live_chunks,
            session.redactor.as_ref(),
            emitter,
            session_id,
            action_id,
            waiting_for_input.clone(),
        )
    );
    let _ = session
        .conn
        .running_command_cancellations
        .resolve(&action_id, ());
    (raw_outcome, waiting_for_input)
}

/// Where the result of a finished command is reported to.
pub(super) struct CommandReport<'a> {
    pub(super) session: &'a Session,
    pub(super) session_id: SessionId,
    pub(super) action_id: ActionId,
    pub(super) emitter: &'a dyn EventEmitter,
    pub(super) persist: bool,
    pub(super) ledger_source: LedgerSource,
}

impl CommandReport<'_> {
    /// Ledger, log, result event and chat history for a finished command.
    /// `output` is still unredacted; every sink redacts on its own.
    pub(super) async fn success(
        &self,
        command: String,
        output: CommandOutput,
        cancelled: bool,
        waiting_for_input: bool,
    ) {
        let session = self.session;
        // Issue #2120: the command ran (or was stopped while running); this
        // is the only path that records a started command, denied and
        // blocked ones never get here.
        session
            .ai
            .commands_since_note_update
            .store(true, std::sync::atomic::Ordering::SeqCst);
        // Spec 0057, §1.1: deliberately called with the UNREDACTED `output`;
        // `emit_activity` redacts centrally. `ledger_source` comes from
        // the caller, not derived from `persist` (which means something else:
        // MCP chat-persistence exclusion).
        emit_activity_event(
            session,
            self.ledger_source,
            LedgerEntryContent::CommandExecuted {
                command: command.clone(),
                output: output.clone(),
                cancelled,
            },
            Some(self.action_id),
        )
        .await;
        let redacted = session.redactor.redact(&output);
        // Spec 0016 Abschnitt 2/3: the command itself (e.g. `mysql
        // --password=hunter2 ...`) is redacted for the log; the event and the
        // history entry keep the executed command (Spec 0018 Abschnitt 5).
        log_command_execution(
            self.session_id,
            &session.redactor.redact_text(&command),
            &redacted,
        );
        emit_chat_action_result(
            self.emitter,
            self.session_id,
            self.action_id,
            ActionResultPayload::Command {
                command: command.clone(),
                stdout: String::from_utf8_lossy(&redacted.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&redacted.stderr).into_owned(),
                exit_code: redacted.exit_code,
                cancelled,
                truncated: redacted.truncated,
            },
        );
        // stdout and stderr each keep their own share of the check's cap, so a
        // large stdout never hides stderr from the injection check.
        let check_input = crate::second_opinion::SecondOpinionInput::from_command_streams(
            &String::from_utf8_lossy(&redacted.stdout),
            &String::from_utf8_lossy(&redacted.stderr),
        );
        push_history_scoped(
            session,
            ChatMessage {
                role: Role::ActionResult,
                content: MessageContent::CommandResult {
                    command,
                    output: redacted,
                    cancelled,
                    // The flag is only meaningful for a stop; a command
                    // that ended on its own never gets the note.
                    waiting_for_input: cancelled && waiting_for_input,
                },
            },
            self.persist,
        )
        .await;
        // Spec 0039, Abschnitt 5: counts as untrusted content entering the AI
        // context already here (see `history_contains_untrusted_content`).
        session
            .safety
            .untrusted_content_ingested
            .store(true, std::sync::atomic::Ordering::SeqCst);
        check_for_injected_instructions(
            session,
            self.session_id,
            self.emitter,
            self.action_id,
            check_input,
            "command_output",
        )
        .await;
    }

    /// Ledger, log and error report for a transport failure.
    async fn failure(&self, command: String, err: ssh_manager_core::ssh::SshError) -> bool {
        let session = self.session;
        // A transport/channel error says nothing about whether the command
        // reached the server, so the ledger still gets a `CommandExecuted`
        // entry. `exit_code: None` means "result unknown"; the message goes
        // into `stderr` so the central redaction in `emit_activity`
        // treats it like real command output.
        emit_activity_event(
            session,
            self.ledger_source,
            LedgerEntryContent::CommandExecuted {
                command: command.clone(),
                output: CommandOutput {
                    stdout: Vec::new(),
                    stderr: err.to_string().into_bytes(),
                    exit_code: None,
                    truncated: false,
                },
                cancelled: false,
            },
            Some(self.action_id),
        )
        .await;
        // Spec 0016/0027: redact the command for the log as in the success case.
        log_command_execution_failed(
            self.session_id,
            &session.redactor.redact_text(&command),
            &err,
        );
        let code = err.code();
        // Boxed like the SFTP errors: keeps the command future small.
        Box::pin(emit_action_error_with_server_text(
            session,
            self.emitter,
            self.session_id,
            self.action_id,
            (
                &format!("Kommando '{command}' konnte nicht ausgeführt werden"),
                "Kommando konnte nicht ausgeführt werden",
            ),
            (&command, &err.to_string()),
            Some(code),
            &[],
            self.persist,
        ))
        .await
    }
}

#[expect(clippy::too_many_arguments, reason = "one argument per input")]
pub(super) async fn run_suggested_command(
    session: &Session,
    session_id: SessionId,
    action_id: ActionId,
    approved: ApprovedCommand,
    emitter: &dyn EventEmitter,
    profile_store: &dyn ProfileStore,
    persist: bool,
    ledger_source: LedgerSource,
    from_mcp: bool,
) -> ActionRun {
    let prepared = match prepare_command(
        session,
        profile_store,
        approved.as_str().to_owned(),
        approved.evaluated(),
    )
    .await
    {
        Ok(prepared) => prepared,
        Err(message) => {
            return ActionRun::Finished(
                emit_action_error(session, emitter, session_id, message, None, persist).await,
            );
        }
    };
    let (raw_outcome, waiting_for_input) = run_prepared_command(
        session,
        session_id,
        action_id,
        emitter,
        &prepared,
        approved.evaluated().shell,
        from_mcp,
        approved.scope().map(|scope| (scope, profile_store)),
    )
    .await;
    let prepared_facts = SudoFeedFacts::of(&prepared);
    // Spec 0018, Abschnitt 5: the command that actually ran (with `-S`,
    // without the password) goes into event/log/context.
    let command = prepared.effective_command.unwrap_or(prepared.command);
    let report = CommandReport {
        session,
        session_id,
        action_id,
        emitter,
        persist,
        ledger_source,
    };
    ActionRun::Finished(match raw_outcome {
        Ok(ExecOutcome {
            mut output,
            cancelled,
            sudo_password_written,
        }) => {
            if let Some(note) = sudo_password_note(
                session,
                &prepared_facts,
                &output,
                cancelled,
                sudo_password_written,
            ) {
                append_note(&mut output.stderr, note);
            }
            prepared_facts.strip_done_marker(&mut output.stdout);
            let waiting = waiting_for_input.load(std::sync::atomic::Ordering::SeqCst);
            report.success(command, output, cancelled, waiting).await;
            true
        }
        Err(RunFailure::Transport(err)) => report.failure(command, err).await,
        // Nothing was sent and nothing is reported: the caller asks the
        // user instead, or skips the action after a Stop (issue #2258).
        Err(RunFailure::ScopeLost) => return ActionRun::ScopeLost,
        // Nothing reached the server: no ledger entry for an execution.
        Err(RunFailure::ExecOff) => {
            emit_action_error(
                session,
                emitter,
                session_id,
                EXEC_OFF_NOTE.to_string(),
                None,
                persist,
            )
            .await
        }
        Err(RunFailure::ShellChanged) => {
            emit_action_error(
                session,
                emitter,
                session_id,
                SHELL_CHANGED_NOTE.to_string(),
                None,
                persist,
            )
            .await
        }
    })
}

/// [`run_suggested_command`] for tests that do not bind a scope.
#[cfg(test)]
#[expect(clippy::too_many_arguments, reason = "one argument per input")]
pub(super) async fn execute_suggested_command(
    session: &Session,
    session_id: SessionId,
    action_id: ActionId,
    approved: ApprovedCommand,
    emitter: &dyn EventEmitter,
    profile_store: &dyn ProfileStore,
    persist: bool,
    ledger_source: LedgerSource,
    from_mcp: bool,
) -> bool {
    run_suggested_command(
        session,
        session_id,
        action_id,
        approved,
        emitter,
        profile_store,
        persist,
        ledger_source,
        from_mcp,
    )
    .await
    .finished()
}
