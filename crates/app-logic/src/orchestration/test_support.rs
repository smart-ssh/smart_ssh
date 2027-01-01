//! Gemeinsame Test-Hilfen (Fixtures, Mock-Aufbauten) für die Testmodule von
//! `orchestration`s Untermodulen `chat_turn`, `action_exec`, `notes` und
//! `remote_files` — sie liegen in einem eigenen Modul, nicht dupliziert (ADR
//! 0076). Es wird unter `cfg(test)` und, für `turn_harness` (Issue #2248),
//! unter dem Feature `test-support` kompiliert.

use super::remote_files::under_posix_sh;
use ssh_manager_core::filter::PolicyRules;
use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};

use async_trait::async_trait;
use tokio::sync::Mutex as AsyncMutex;

use ssh_manager_core::ai::{
    default_action_schemas, AiEvent, AiProvider, DefaultOutputRedactor, RedactedContext,
    SessionContext,
};
use ssh_manager_core::filter::{Decision, EffectiveScope, FilterEngine, PolicyStore, Rule};
use ssh_manager_core::profiles::AiAction;
#[cfg(test)]
use ssh_manager_core::profiles::{ProfileStore, Server};
#[cfg(test)]
use ssh_manager_core::shared::ServerId;
use ssh_manager_core::ssh::{CommandOutput, InteractiveShell, PtySize, SshError};

use crate::confirmation::ConfirmationRegistry;
use crate::dto::{ActionOrigin, ActionUserDecision};
use crate::events::TestEmitter;
use crate::policy::NoRulesPolicyStore;
use crate::session::{
    AiConfig, ChatPersistence, SafetyState, Session, SessionParts, TransportState,
};
use crate::state::ActionId;

use super::action_exec::{handle_action_proposed, NoApprovalObserver};

use uuid::Uuid;

/// Tests, die `handle_action_proposed` direkt aufrufen: ein frisches,
/// unabhängiges Ablehnungs-Flag pro Aufruf (Spec 0068, Teil 4).
pub(crate) fn test_fresh_rejection_flag() -> &'static std::sync::atomic::AtomicBool {
    Box::leak(Box::new(std::sync::atomic::AtomicBool::new(false)))
}

/// Konfigurierbar mit einer Sequenz von Runden (je ein `Vec<AiEvent>`
/// pro `send()`-Aufruf) — nötig, um die automatische Folgerunde aus
/// dem Moduldoc zu testen: Runde 1 schlägt z. B. ein Kommando vor,
/// Runde 2 (nach dessen Ausführung) liefert die eigentliche
/// Antwort-Text. Ruft `send()` öfter auf als Runden konfiguriert sind
/// (weil eine Runde nichts ausgeführt hat und die Schleife eigentlich
/// hätte stoppen sollen), liefert jeder weitere Aufruf nur `[Done]` —
/// bequemer Default für Tests, die nur den ersten Round-Trip prüfen
/// wollen, ohne dafür jede Folgerunde einzeln angeben zu müssen.
pub(crate) struct MockAiProvider {
    pub(crate) rounds: StdMutex<std::collections::VecDeque<Vec<AiEvent>>>,
    /// Jeder empfangene `SessionContext`, in Aufrufreihenfolge — geteilt
    /// über einen `Arc`, den ein Test sich per
    /// [`MockAiProvider::received_contexts_handle`] VOR dem Verschieben
    /// des Providers in eine `Session` (`Box<dyn AiProvider>`, danach
    /// nicht mehr direkt inspizierbar) sichern kann. Nötig für Spec
    /// 0010: prüft, dass `suggest_note_update_on_disconnect` einerseits
    /// gar keinen Aufruf macht, wenn die Schwelle nicht erreicht ist,
    /// und andererseits `available_actions` korrekt auf
    /// `propose_note_update` beschränkt, wenn doch.
    pub(crate) received_contexts: Arc<StdMutex<Vec<SessionContext>>>,
}

impl MockAiProvider {
    pub(crate) fn new(events: Vec<AiEvent>) -> Self {
        Self::with_rounds(vec![events])
    }

    pub(crate) fn with_rounds(rounds: Vec<Vec<AiEvent>>) -> Self {
        Self {
            rounds: StdMutex::new(rounds.into()),
            received_contexts: Arc::new(StdMutex::new(Vec::new())),
        }
    }

    pub(crate) fn received_contexts_handle(&self) -> Arc<StdMutex<Vec<SessionContext>>> {
        self.received_contexts.clone()
    }
}

impl AiProvider for MockAiProvider {
    fn send(
        &self,
        context: RedactedContext,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = AiEvent> + Send>> {
        let context = context.into_parts();
        self.received_contexts.lock().unwrap().push(context);
        let events = self
            .rounds
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| vec![AiEvent::Done]);
        Box::pin(futures::stream::iter(events))
    }
}

#[derive(Default)]
pub(crate) struct MockSshTransport {
    responses: HashMap<String, CommandOutput>,
    /// Für Kommandos mit dynamischen Bestandteilen (z. B. Sudo-Befehle
    /// mit generiertem Backup-/Temp-Dateinamen, Spec 0020, Abschnitt
    /// 4.3), bei denen der Test den exakten Wortlaut nicht vorhersagen
    /// kann — matcht auf Kommando-Präfix statt Exaktheit.
    prefix_responses: Vec<(String, CommandOutput)>,
    /// Spec 0018: geteilter Handle (analog zu
    /// `MockAiProvider::received_contexts`), damit ein Test nach dem
    /// Lauf prüfen kann, mit welchem (ggf. umgeschriebenen) Kommando und
    /// welchem Stdin-Inhalt `execute_with_stdin` tatsächlich aufgerufen
    /// wurde.
    stdin_calls: StdinCalls,
    /// Spec 0027: Kommandos in dieser Liste simulieren ein nie von
    /// selbst endendes Kommando (`journalctl -f`) — `execute_cancellable`
    /// wartet für sie ausschließlich auf `cancel`, statt sofort
    /// zurückzukehren.
    never_completing: std::collections::HashSet<String>,
    /// Issue #2023: what the password feed reports (`None`: nothing).
    sudo_written: Option<bool>,
    /// Spec 0102: jedes an `execute` übergebene Kommando, wörtlich — damit
    /// ein Test prüfen kann, dass der KI-Ausführungspfad das Kommando nicht
    /// verändert (z. B. kein vorangestelltes `cd`).
    executed: Arc<StdMutex<Vec<String>>>,
    /// Issue #325: live chunks `execute_streaming` sends (one every 200 ms
    /// of virtual time) before it returns the regular response.
    streamed: HashMap<String, Vec<ssh_manager_core::ssh::ExecOutputChunk>>,
    /// Issue #2044: virtual time `execute` takes for a command before it
    /// answers (a long-running command under a paused clock).
    delays: HashMap<String, std::time::Duration>,
}

pub(crate) type StdinCalls = Arc<StdMutex<Vec<(String, Vec<u8>)>>>;

impl MockSshTransport {
    pub(crate) fn with_response(
        mut self,
        command: impl Into<String>,
        output: CommandOutput,
    ) -> Self {
        self.responses.insert(command.into(), output);
        self
    }

    pub(crate) fn with_prefix_response(
        mut self,
        command_prefix: impl Into<String>,
        output: CommandOutput,
    ) -> Self {
        self.prefix_responses.push((command_prefix.into(), output));
        self
    }

    pub(crate) fn executed_handle(&self) -> Arc<StdMutex<Vec<String>>> {
        self.executed.clone()
    }

    pub(crate) fn stdin_calls_handle(&self) -> StdinCalls {
        self.stdin_calls.clone()
    }

    pub(crate) fn with_streamed_output(
        mut self,
        command: impl Into<String>,
        chunks: Vec<ssh_manager_core::ssh::ExecOutputChunk>,
    ) -> Self {
        self.streamed.insert(command.into(), chunks);
        self
    }

    pub(crate) fn with_delay(
        mut self,
        command: impl Into<String>,
        delay: std::time::Duration,
    ) -> Self {
        self.delays.insert(command.into(), delay);
        self
    }

    /// Makes the password feed report whether the password was written.
    pub(crate) fn with_sudo_password_written(mut self, written: bool) -> Self {
        self.sudo_written = Some(written);
        self
    }

    pub(crate) fn with_never_completing(mut self, command: impl Into<String>) -> Self {
        self.never_completing.insert(command.into());
        self
    }
}

#[async_trait]
impl ssh_manager_core::ssh::SshTransport for MockSshTransport {
    async fn execute(&mut self, command: &str) -> Result<CommandOutput, SshError> {
        self.executed.lock().unwrap().push(command.to_string());
        if let Some(delay) = self.delays.get(command).copied() {
            tokio::time::sleep(delay).await;
        }
        if let Some(output) = self.responses.get(command).cloned() {
            return Ok(output);
        }
        if let Some((_, output)) = self
            .prefix_responses
            .iter()
            .find(|(prefix, _)| command.starts_with(prefix.as_str()))
        {
            return Ok(output.clone());
        }
        Err(SshError::ChannelError(format!(
            "kein Mock-Response für '{command}'"
        )))
    }

    async fn execute_with_stdin(
        &mut self,
        command: &str,
        stdin: &[u8],
    ) -> Result<CommandOutput, SshError> {
        self.stdin_calls
            .lock()
            .unwrap()
            .push((command.to_string(), stdin.to_vec()));
        self.execute(command).await
    }

    async fn execute_cancellable(
        &mut self,
        command: &str,
        cancel: tokio::sync::oneshot::Receiver<()>,
    ) -> Result<ssh_manager_core::ssh::ExecOutcome, SshError> {
        if self.never_completing.contains(command) {
            // Spec 0027: simuliert `journalctl -f` — wartet
            // ausschließlich auf `cancel`, liefert dann eine feste
            // "bereits eingetroffene" Teil-Ausgabe zurück.
            let _ = cancel.await;
            return Ok(ssh_manager_core::ssh::ExecOutcome {
                output: CommandOutput {
                    stdout: b"partial output before cancel".to_vec(),
                    stderr: Vec::new(),
                    exit_code: None,
                    truncated: false,
                },
                cancelled: true,
                sudo_password_written: None,
            });
        }
        Ok(ssh_manager_core::ssh::ExecOutcome {
            output: self.execute(command).await?,
            cancelled: false,
            sudo_password_written: None,
        })
    }

    async fn execute_streaming(
        &mut self,
        command: &str,
        stdin: Option<&[u8]>,
        cancel: tokio::sync::oneshot::Receiver<()>,
        sink: ssh_manager_core::ssh::ExecOutputSink,
    ) -> Result<ssh_manager_core::ssh::ExecOutcome, SshError> {
        if let Some(chunks) = self.streamed.get(command).cloned() {
            for chunk in chunks {
                let _ = sink.send(chunk).await;
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }
        // Issue #327: like a real transport, a command that never ends on
        // its own keeps the live channel open until it is cancelled.
        let held_sink = self.never_completing.contains(command).then_some(sink);
        let outcome = match stdin {
            Some(stdin) => {
                self.execute_with_stdin_cancellable(command, stdin, cancel)
                    .await
            }
            None => self.execute_cancellable(command, cancel).await,
        };
        drop(held_sink);
        outcome
    }

    /// Issue #328: a never-completing command runs without the transport,
    /// like on the real transports; everything else keeps the locked path.
    async fn start_exec(
        &mut self,
        command: &str,
        _stdin: Option<&[u8]>,
    ) -> Result<Option<Box<dyn ssh_manager_core::ssh::RunningExec>>, SshError> {
        if self.never_completing.contains(command) {
            self.executed.lock().unwrap().push(command.to_string());
            return Ok(Some(Box::new(NeverCompletingExec {
                chunks: self.streamed.get(command).cloned().unwrap_or_default(),
            })));
        }
        Ok(None)
    }

    /// Spec 0018: simulates a sudo that asks. The random markers are
    /// recorded and looked up as `<marker>` and `<done>`, so tests can name
    /// the command; the stdin entry is what the real transport writes after
    /// the prompt marker.
    async fn start_exec_with_sudo_password(
        &mut self,
        command: &str,
        marker: &str,
        password: &secrecy::SecretString,
    ) -> Result<Option<Box<dyn ssh_manager_core::ssh::RunningExec>>, SshError> {
        let command = without_sudo_marker(&command.replace(marker, SUDO_MARKER_PLACEHOLDER));
        let mut line = secrecy::ExposeSecret::expose_secret(password)
            .as_bytes()
            .to_vec();
        line.push(b'\n');
        self.stdin_calls
            .lock()
            .unwrap()
            .push((command.clone(), line));
        let output = self.execute(&command).await;
        Ok(Some(Box::new(FinishedExec(
            Some(output),
            self.sudo_written,
        ))))
    }

    async fn open_shell(&mut self, _size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        Err(SshError::ChannelError(
            "in diesem Test nicht unterstützt".to_string(),
        ))
    }

    async fn disconnect(&mut self) -> Result<(), SshError> {
        Ok(())
    }
}

/// Spec 0018: how [`MockSshTransport`] records the sudo prompt marker.
pub(crate) const SUDO_MARKER_PLACEHOLDER: &str = "<marker>";
/// Spec 0018: how [`MockSshTransport`] records the marker printed after
/// `sudo -v`.
pub(crate) const SUDO_DONE_PLACEHOLDER: &str = "<done>";

/// `text` with every random sudo prompt marker replaced by
/// [`SUDO_MARKER_PLACEHOLDER`].
pub(crate) fn without_sudo_marker(text: &str) -> String {
    let done = regex::Regex::new(r"smart-ssh-sudo-done-[0-9a-f]{16}:").expect("valid regex");
    let text = done.replace_all(text, SUDO_DONE_PLACEHOLDER);
    let re = regex::Regex::new(r"smart-ssh-sudo-[0-9a-f]{16}:").expect("valid regex");
    re.replace_all(&text, SUDO_MARKER_PLACEHOLDER).into_owned()
}

/// `sudo systemctl restart nginx` as the mock records it with the password.
pub(crate) const SUDO_RESTART: &str = r#"/bin/sh -c 'set +eu; sudo -S -p '\''<marker>'\'' -v && printf '\''%s'\\'n'\'' '\''<done>'\'' && sudo -n systemctl restart nginx; s=$?; sudo -k; exit "$s"'"#;
pub(crate) const SUDO_STATUS: &str = r#"/bin/sh -c 'set +eu; sudo -S -p '\''<marker>'\'' -v && printf '\''%s'\\'n'\'' '\''<done>'\'' && sudo -n systemctl status nginx; s=$?; sudo -k; exit "$s"'"#;

/// `command` (`sudo …`) as the mock records it with the password.
pub(crate) fn sudo_fed(command: &str) -> String {
    let rest = command.strip_prefix("sudo").expect("a sudo command");
    under_posix_sh(&format!(
        "set +eu; sudo -S -p '<marker>' -v && printf '%s\\n' '<done>' && sudo -n{rest}; s=$?; sudo -k; exit \"$s\""
    ))
}

/// `command` (`sudo …`) as the mock records it with the password on a
/// session whose shell is not read as POSIX.
pub(crate) fn sudo_fed_other_shell(command: &str) -> String {
    let rest = command.strip_prefix("sudo").expect("a sudo command");
    format!("sudo -S -p '<marker>' -v && printf '%s\\n' '<done>' && sudo -n{rest}; exit $status")
}

/// A command whose result is already known.
struct FinishedExec(Option<Result<CommandOutput, SshError>>, Option<bool>);

#[async_trait]
impl ssh_manager_core::ssh::RunningExec for FinishedExec {
    async fn run(
        mut self: Box<Self>,
        _cancel: tokio::sync::oneshot::Receiver<()>,
        _sink: ssh_manager_core::ssh::ExecOutputSink,
    ) -> Result<ssh_manager_core::ssh::ExecOutcome, SshError> {
        Ok(ssh_manager_core::ssh::ExecOutcome {
            output: self.0.take().expect("run once")?,
            cancelled: false,
            sudo_password_written: self.1,
        })
    }
}

struct NeverCompletingExec {
    chunks: Vec<ssh_manager_core::ssh::ExecOutputChunk>,
}

#[async_trait]
impl ssh_manager_core::ssh::RunningExec for NeverCompletingExec {
    async fn run(
        self: Box<Self>,
        cancel: tokio::sync::oneshot::Receiver<()>,
        sink: ssh_manager_core::ssh::ExecOutputSink,
    ) -> Result<ssh_manager_core::ssh::ExecOutcome, SshError> {
        for chunk in self.chunks {
            let _ = sink.send(chunk).await;
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        // Like a real transport, keep the live channel open until the
        // command is cancelled (issue #327: the idle timer of the
        // waiting-for-input hint needs the forwarder to stay alive).
        let _ = cancel.await;
        drop(sink);
        Ok(ssh_manager_core::ssh::ExecOutcome {
            output: CommandOutput {
                stdout: b"partial output before cancel".to_vec(),
                stderr: Vec::new(),
                exit_code: None,
                truncated: false,
            },
            cancelled: true,
            sudo_password_written: None,
        })
    }
}

pub(crate) use ssh_manager_core::testing::InMemoryProfileStore;

/// Issue #2120: a profile store that holds the server row of `session`, as
/// the note suggestion on disconnect reloads the stored note before asking.
pub(crate) fn profile_store_with_server(session: &Session) -> InMemoryProfileStore {
    InMemoryProfileStore::new().with_server(
        ssh_manager_core::testing::ServerBuilder::new()
            .id(session.server_id)
            .build(),
    )
}

/// Issue #2120: an ordinary (non-MCP) close with the switch on.
pub(crate) const CLOSE_WITH_SWITCH_ON: crate::orchestration::DisconnectNoteSuggestion =
    crate::orchestration::DisconnectNoteSuggestion {
        mcp_session: false,
        enabled: true,
        local_notes: None,
    };

pub(crate) fn test_session(ai_events: Vec<AiEvent>, transport: MockSshTransport) -> Session {
    session_with_ai_provider(MockAiProvider::new(ai_events), transport)
}

/// Wie [`test_session`], aber mit einer Filter-Engine, die alles erlaubt
/// (`AllowEverythingPolicyStore`) — für Tests, die nur eine durchlässige
/// Policy brauchen und nicht die Standard-Engine ohne Regeln.
pub(crate) fn test_session_allowing_everything(
    ai_events: Vec<AiEvent>,
    transport: MockSshTransport,
) -> Session {
    session_with_ai_provider_allowing_everything(MockAiProvider::new(ai_events), transport)
}

/// Allow-everything rules, and the session runs as the local pseudo-server:
/// tests that pass an empty profile store would otherwise see a missing row of
/// a real server, which blocks auto runs (issue #1952).
pub(crate) fn allow_everything_as_local_server(session: &mut Session) {
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowEverythingPolicyStore)));
    session.set_server_id_for_tests(crate::dto::LOCAL_SERVER_ID);
}

/// Wie [`session_with_ai_provider`], aber mit einer Filter-Engine, die alles
/// erlaubt.
pub(crate) fn session_with_ai_provider_allowing_everything(
    ai_provider: impl AiProvider + 'static,
    transport: MockSshTransport,
) -> Session {
    let mut session = session_with_ai_provider(ai_provider, transport);
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowEverythingPolicyStore)));
    session
}

pub(crate) fn session_with_ai_provider(
    ai_provider: impl AiProvider + 'static,
    transport: MockSshTransport,
) -> Session {
    let session = Session::new(SessionParts {
        transport: crate::session::SessionTransport::new(Box::new(transport)),
        server_id: crate::dto::LOCAL_SERVER_ID,
        tags: Vec::new(),
        redactor: crate::session::SwappableRedactor::new(Box::new(DefaultOutputRedactor::new())),
        ai: AiConfig {
            chat: Some(crate::session::SessionProvider {
                provider: Box::new(ai_provider),
                budget: Arc::new(ai_providers::ProviderBudgetGuard::new()),
                label: "test-provider".to_string(),
                model: "test-model".to_string(),
            }),
            provider_confirmations: Default::default(),
            context: AsyncMutex::new(SessionContext {
                system_context: "Testkontext".to_string(),
                history: Vec::new(),
                available_actions: default_action_schemas(),
                max_tokens_hint: None,
            }),
            system_context_parts: AsyncMutex::new(crate::compaction::SystemContextParts::default()),
            model_context_window_tokens: usize::MAX / 1_000,
            summary: AsyncMutex::new(None),
            context_usage: Default::default(),
            announced_notes: Default::default(),
            // As after a first answered request; tests of the time before set it.
            note_snapshot_open: Default::default(),
            outdated_note_prefix: Default::default(),
            // Issue #2120: armed, so a test of the note suggestion on disconnect
            // starts from "a command ran"; tests of the gate set it themselves.
            commands_since_note_update: std::sync::atomic::AtomicBool::new(true),
            request_paced_at: AsyncMutex::new(None),
        },
        safety: SafetyState {
            filter_engine: Box::new(FilterEngine::new(NoRulesPolicyStore)),
            mcp_origin_flags: StdMutex::new(Vec::new()),
            sudo_password: crate::session::SwappableSudoPassword::new(None),
            mcp_confirmation_claim: std::sync::atomic::AtomicBool::new(false),
            risk_second_opinion_provider: None,
            risk_second_opinion_budget: None,
            // Spec 0092, A1.2: standardmäßig „an", damit ein Test mit rotem
            // Kommando und Allow-Regel sichtbar bricht statt still auf „aus" zu
            // laufen. Tests, die das Verhalten bei ausgeschalteter Einstellung
            // prüfen, setzen es ausdrücklich über
            // `set_red_risk_always_confirm_for_tests(false)`.
            red_risk_always_confirm: true,
            shell: crate::session::CommandShellCell::new(
                ssh_manager_core::ssh::CommandShell::Posix,
            ),
            outgoing_transform: None,
            untrusted_content_ingested: std::sync::atomic::AtomicBool::new(false),
            post_ingest_policy: ssh_manager_core::profiles::PostIngestPolicy::default(),
            injection_check_provider: None,
            injection_check_budget: None,
            injection_suspected: std::sync::atomic::AtomicBool::new(false),
            injection_suspected_reason: std::sync::Mutex::new(None),
            injection_check_unavailable: std::sync::atomic::AtomicBool::new(false),
            second_opinion_setup_notice_pending: std::sync::atomic::AtomicBool::new(false),
            injection_check_inactive_notice_pending: std::sync::atomic::AtomicBool::new(false),
            redaction_incomplete_notice_pending: std::sync::atomic::AtomicBool::new(false),
            redaction_incomplete: std::sync::atomic::AtomicBool::new(false),
        },
        persistence: ChatPersistence {
            chat_content: Default::default(),
            title_attempts: Default::default(),
            // Spec 0034: Tests laufen bewusst ohne Persistenz-Anbindung
            // (s. `Session::chat_session_store`-Doc-Kommentar) — kein
            // In-Memory-`ChatSessionStore`-Mock nötig, `push_history`
            // no-opt bei `None` bereits vollständig.
            chat_session_store: None,
            chat_session_id: AsyncMutex::new(None),
        },
        conn: TransportState {
            terminal: StdMutex::new(None),
            status: StdMutex::new(crate::events::ConnectionStatus::Connected),
            pending_action: StdMutex::new(None),
            open_actions: StdMutex::new(Default::default()),
            auto_continue_stop: std::sync::atomic::AtomicBool::new(false),
            auto_continue_stop_notify: tokio::sync::Notify::new(),
            user_decided_in_turn: std::sync::atomic::AtomicBool::new(false),
            chat_turn: std::sync::Mutex::new(crate::session::ChatTurnState::default()),
            running_command_cancellations: Arc::new(ConfirmationRegistry::new()),
            auto_reconnect: Default::default(),
        },
    });
    // Issue #1667: a server that offers both, as the tests of the action path
    // assume; tests of a missing capability set their own.
    session.set_capabilities_for_tests(crate::session::SessionCapabilities {
        sftp: true,
        ..crate::session::SessionCapabilities::ASSUMED
    });
    session
}

/// Wie [`session_with_ai_provider`], aber mit einem konfigurierten
/// Zweitmeinungs-Provider (Spec 0026, Abschnitt 3) — für Tests, die die
/// Eskalationslogik prüfen.
pub(crate) fn session_with_second_opinion(
    ai_events: Vec<AiEvent>,
    transport: MockSshTransport,
    second_opinion_provider: impl AiProvider + 'static,
) -> Session {
    // Spec 0085, A3: `Session` hat ein privates Feld, also kein Struct-Update
    // („`..base`") mehr — die beiden Felder werden nach dem Bau gesetzt.
    let mut session = session_with_ai_provider(MockAiProvider::new(ai_events), transport);
    session.set_risk_second_opinion_provider_for_tests(Some(Box::new(second_opinion_provider)));
    session.set_risk_second_opinion_budget_for_tests(Some(Arc::new(
        ai_providers::ProviderBudgetGuard::new(),
    )));
    session
}

/// The command that `under_posix_sh` wrapped into `line` (`/bin/sh -c` and
/// one quoted word), so the checks below read the sudo command itself. A line
/// built by `sh_command_with_data_args` is turned back into the plain form,
/// with each `"$N"` outside single quotes replaced by the single-quoted
/// argument it stands for.
pub(crate) fn under_posix_sh_inner(line: &str) -> String {
    let word = line
        .strip_prefix("/bin/sh -c ")
        .unwrap_or_else(|| panic!("not run under /bin/sh -c: {line}"));
    let (mut out, mut quoted, mut chars) = (String::new(), false, word.chars());
    while let Some(c) = chars.next() {
        match (quoted, c) {
            (_, '\'') => quoted = !quoted,
            (false, '\\') => out.extend(chars.next()),
            _ => out.push(c),
        }
    }
    let Some(script) = out.strip_prefix("smart_ssh_run() { ") else {
        return out;
    };
    let (script, data) = script
        .split_once(" smart_ssh_run \"$@\" sh")
        .unwrap_or_else(|| panic!("not a data-argument command: {line}"));
    let body = script
        .split_once("; }; LC_ALL=C;")
        .unwrap_or_else(|| panic!("no decoder: {line}"))
        .0;
    let args: Vec<String> = data
        .split_whitespace()
        .map(|digits| {
            let bytes: Vec<u8> = digits
                .as_bytes()
                .chunks(3)
                .map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 8).unwrap())
                .collect();
            String::from_utf8(bytes).unwrap()
        })
        .collect();
    let (mut plain, mut quoted, mut rest) = (String::new(), false, body);
    while let Some(c) = rest.chars().next() {
        if !quoted && rest.starts_with("\"$") && rest.len() > 3 && rest.as_bytes()[3] == b'"' {
            let arg = &args[usize::from(rest.as_bytes()[2] - b'0') - 1];
            plain.push_str(&ssh_manager_core::ssh::elevated::shell_single_quote(arg));
            rest = &rest[4..];
            continue;
        }
        if c == '\'' {
            quoted = !quoted;
        }
        plain.push(c);
        rest = &rest[c.len_utf8()..];
    }
    plain
}

pub(crate) fn output(stdout: &str) -> CommandOutput {
    CommandOutput {
        stdout: stdout.as_bytes().to_vec(),
        stderr: Vec::new(),
        exit_code: Some(0),
        truncated: false,
    }
}

/// Blendet `chat-auto-continuation-started` aus einer Event-Liste aus —
/// für ältere Tests, die etwas anderes prüfen und durch das seit Spec
/// 0021 in *jeder* automatischen Folgerunde zusätzlich gesendete
/// Ereignis (Abschnitt 5) nicht gestört werden sollen. Mit `test_session`
/// (ein konfiguriertes `MockAiProvider`-Round) triggert nach Spec 0021
/// praktisch jeder abgeschlossene erste Round-Trip automatisch eine
/// zweite (leere) Runde — dediziert getestet in den `test_auto_*`-Tests
/// unten, hier bewusst ausgeblendet, um die eigentliche Testaussage nicht
/// zu verwässern.
pub(crate) fn event_names_excluding_auto_continuation(
    events: &[(String, serde_json::Value)],
) -> Vec<&str> {
    events
        .iter()
        .filter(|(name, _)| name != "chat-auto-continuation-started")
        .map(|(name, _)| name.as_str())
        .collect()
}

/// `NoRulesPolicyStore` (der `test_session`-Standard) landet für jedes
/// Kommando ohne passende Regel auf `Confirm` (s. `core::filter::engine`:
/// "keine Regel gefunden" ist der Default-Fallback) — für einen
/// AutoExec-Test wird deshalb eine explizite `Allow`-Regel gebraucht,
/// sonst würde der Test denselben Confirm-Wartepfad wie
/// `test_confirm_path_waits_for_respond_to_action_before_executing`
/// nehmen (und ohne Responder-Task ewig auf eine nie eintreffende
/// Bestätigung hängen bleiben).
pub(crate) struct AllowEverythingPolicyStore;
#[async_trait]
impl PolicyStore for AllowEverythingPolicyStore {
    async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
        PolicyRules::complete(vec![Rule {
            id: ssh_manager_core::filter::RuleId("allow-all".to_string()),
            pattern: ssh_manager_core::filter::Pattern::Glob("*".to_string()),
            action: ssh_manager_core::filter::RuleAction::Allow,
            scope: ssh_manager_core::filter::Scope::Global,
            priority: 0,
            origin: ssh_manager_core::filter::RuleOrigin::User,
        }])
    }
}

// --- Spec 0039, Abschnitt 5: PostIngestPolicy-Eskalation ---------------

/// Anders als `deny_first_proposed_action`/`respond_to_first_proposed_
/// action` (die blind das ERSTE `chat-action-proposed` auflösen und
/// dabei bei `AutoExec` — kein registriertes `confirm_rx`, s.
/// `ConfirmationRegistry::resolve` — mit `.unwrap()` paniken würden):
/// diese Variante wartet gezielt auf eine `Confirm`-Entscheidung und
/// lässt eine `AutoExec`/`Deny`-Aktion (die ohnehin ohne Bestätigung
/// durchläuft) einfach von selbst fertig werden. Nötig, weil die
/// PostIngestPolicy-Tests unten absichtlich beide Ausgänge prüfen.
pub(crate) async fn proposed_decision_code(
    session: &Session,
    action: AiAction,
) -> (Decision, serde_json::Value) {
    proposed_decision_code_with_origin(session, action, ActionOrigin::Internal).await
}

pub(crate) async fn proposed_decision_code_with_origin(
    session: &Session,
    action: AiAction,
    origin: ActionOrigin,
) -> (Decision, serde_json::Value) {
    proposed_decision_code_with_emitter(session, action, origin, &TestEmitter::default()).await
}

/// Wie [`proposed_decision_code_with_origin`], aber mit einem vom Aufrufer
/// gehaltenen `emitter` — damit ein Warte-Helfer im Fehlerfall die bis
/// dahin gesendeten Events auflisten kann (Issue #2).
pub(crate) async fn proposed_decision_code_with_emitter(
    session: &Session,
    action: AiAction,
    origin: ActionOrigin,
    emitter: &TestEmitter,
) -> (Decision, serde_json::Value) {
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();
    let session_id = Uuid::new_v4();

    let action_future = handle_action_proposed(
        session,
        session_id,
        action,
        emitter,
        &NoApprovalObserver,
        &profile_store,
        &confirmations,
        origin,
        test_fresh_rejection_flag(),
    );
    tokio::pin!(action_future);

    let responder = async {
        loop {
            let confirm_action_id = {
                let events = emitter.events.lock().unwrap();
                events.iter().find_map(|(name, payload)| {
                    if name != "chat-action-proposed" {
                        return None;
                    }
                    payload.get("decision").and_then(|d| d.get("Confirm"))?;
                    Some(payload["actionId"].as_str().unwrap().to_string())
                })
            };
            if let Some(id) = confirm_action_id {
                let action_id: ActionId = id.parse().unwrap();
                let _ = confirmations.resolve(&action_id, ActionUserDecision::Deny);
                return;
            }
            tokio::task::yield_now().await;
        }
    };
    tokio::pin!(responder);

    // `select!` statt `join!`: bei `AutoExec`/`Deny` wird `action_future`
    // fertig, OHNE dass `responder` je eine `Confirm`-Entscheidung
    // findet (die dortige Schleife würde sonst ewig weiterlaufen). Nur
    // wenn `responder` zuerst fertig wird (eine `Confirm`-Entscheidung
    // wurde gefunden und aufgelöst), muss `action_future` danach noch
    // separat abgewartet werden, damit sein `rx.await` tatsächlich
    // zurückkehrt.
    tokio::select! {
        _ = &mut action_future => {}
        _ = &mut responder => {
            action_future.await;
        }
    }

    let events = emitter.events.lock().unwrap().clone();
    let (_, proposed_payload) = events
        .iter()
        .find(|(name, _)| name == "chat-action-proposed")
        .expect("chat-action-proposed muss gesendet worden sein")
        .clone();
    let decision: Decision = serde_json::from_value(proposed_payload["decision"].clone())
        .expect("decision muss deserialisierbar sein");
    (decision, proposed_payload)
}

/// Hilfsfunktion für Tests, die eine `Confirm`-Aktion ablehnen wollen,
/// sobald sie im Event-Log auftaucht.
pub(crate) fn deny_first_proposed_action<'a>(
    emitter: &'a TestEmitter,
    confirmations: &'a ConfirmationRegistry<ActionId, ActionUserDecision>,
) -> impl std::future::Future<Output = ()> + 'a {
    respond_to_first_proposed_action(emitter, confirmations, ActionUserDecision::Deny)
}

/// Wie [`deny_first_proposed_action`], aber genehmigend.
pub(crate) fn approve_first_proposed_action<'a>(
    emitter: &'a TestEmitter,
    confirmations: &'a ConfirmationRegistry<ActionId, ActionUserDecision>,
) -> impl std::future::Future<Output = ()> + 'a {
    respond_to_first_proposed_action(emitter, confirmations, ActionUserDecision::Approve)
}

pub(crate) async fn respond_to_first_proposed_action(
    emitter: &TestEmitter,
    confirmations: &ConfirmationRegistry<ActionId, ActionUserDecision>,
    decision: ActionUserDecision,
) {
    loop {
        let action_id = {
            let events = emitter.events.lock().unwrap();
            events.iter().find_map(|(name, payload)| {
                (name == "chat-action-proposed")
                    .then(|| payload["actionId"].as_str().unwrap().to_string())
            })
        };
        if let Some(action_id) = action_id {
            let action_id: ActionId = action_id.parse().unwrap();
            confirmations.resolve(&action_id, decision).unwrap();
            break;
        }
        tokio::task::yield_now().await;
    }
}

// --- Spec 0034: Persistenz-Verdrahtung in die Kernschleife -------------

/// Baut einen echten, migrierten In-Memory-`SqliteChatSessionStore`
/// samt zugehöriger `servers`-Zeile (FK-Pflicht, s.
/// `persistence_sqlite::chat_session_store`-Testsuite) und einer bereits
/// angelegten `chat_sessions`-Zeile — für Tests, die `push_history`s
/// tatsächliche DB-Anbindung end-to-end prüfen wollen, nicht nur den
/// In-Memory-`SessionContext`.
#[cfg(test)]
pub(crate) async fn session_with_real_chat_persistence(
    ai_events: Vec<AiEvent>,
    transport: MockSshTransport,
) -> (
    Session,
    persistence_sqlite::SqliteChatSessionStore,
    Uuid,
    tempfile::TempDir,
) {
    // Eine echte, temporäre Datei über `connect_plaintext` statt
    // `:memory:`. Das `TempDir` wird an den Aufrufer zurückgegeben, damit
    // es nicht vor Testende gedroppt (und damit die Datei gelöscht) wird.
    let tmp_dir = tempfile::tempdir().expect("TempDir konnte nicht angelegt werden");
    let db_path = tmp_dir.path().join("test.sqlite3");
    let profile_store = persistence_sqlite::SqliteProfileStore::connect_plaintext(&db_path)
        .await
        .expect("frische DB sollte immer aufbaubar sein");
    let server_id = ServerId::new();
    let now = chrono::Utc::now();
    profile_store
        .create_server(&Server {
            id: server_id,
            name: "Test-Server".to_string(),
            host: "example.invalid".to_string(),
            port: 22,
            username: "deploy".to_string(),
            group_id: None,
            tags: Vec::new(),
            auth: ssh_manager_core::profiles::AuthMethod::Agent,
            notes: String::new(),
            jump_host: None,
            post_ingest_policy: ssh_manager_core::profiles::PostIngestPolicy::default(),
            ai_injection_check_enabled: false,
            sftp_server_path: None,
            elevation_allowed: true,
            file_transfer_only: false,
            start_directory: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let chat_store = profile_store.chat_session_store();
    let chat_session_id = chat_store.create_session(&server_id, None).await.unwrap();

    let mut session = session_with_ai_provider(MockAiProvider::new(ai_events), transport);
    session.set_server_id_for_tests(server_id);
    session.set_chat_session_store_for_tests(Some(chat_store.clone()));
    session.set_chat_session_id_for_tests(AsyncMutex::new(Some(chat_session_id)));

    (session, chat_store, chat_session_id, tmp_dir)
}

/// Beantwortet den ersten Bestätigungsdialog (Spec 0068: Secret-Pfade
/// verlangen immer eine Bestätigung).
pub(crate) async fn resolve_first_confirm(
    emitter: &TestEmitter,
    confirmations: &ConfirmationRegistry<ActionId, ActionUserDecision>,
    decision: ActionUserDecision,
) {
    loop {
        let pending = emitter.events.lock().unwrap().iter().find_map(|(n, p)| {
            (n == "chat-action-proposed" && p["decision"].get("Confirm").is_some())
                .then(|| p["actionId"].as_str().unwrap().to_string())
        });
        if let Some(id) = pending {
            confirmations
                .resolve(&id.parse().unwrap(), decision)
                .unwrap();
            return;
        }
        tokio::task::yield_now().await;
    }
}

/// Records every activity event a session reports (issue #1506: the core
/// keeps no record, so tests read what observers receive).
#[derive(Default)]
pub(crate) struct ActivityProbe(std::sync::Mutex<Vec<crate::activity::ActivityEvent>>);

impl crate::activity::ActivityObserver for ActivityProbe {
    fn on_event(&self, event: &crate::activity::ActivityEvent) {
        self.0.lock().unwrap().push(event.clone());
    }
}

impl ActivityProbe {
    pub(crate) fn events(&self) -> Vec<crate::activity::ActivityEvent> {
        self.0.lock().unwrap().clone()
    }

    /// The kinds of all events, session start/end left out.
    pub(crate) fn kinds(&self) -> Vec<crate::activity::ActivityEventKind> {
        use crate::activity::ActivityEventKind as K;
        self.events()
            .into_iter()
            .map(|e| e.kind)
            .filter(|k| !matches!(k, K::SessionStarted { .. } | K::SessionEnded { .. }))
            .collect()
    }
}

/// Reports `session`'s activity to a probe, delivered synchronously.
pub(crate) fn with_activity_probe(session: Session) -> (Session, Arc<ActivityProbe>) {
    let probe = Arc::new(ActivityProbe::default());
    let hub = Arc::new(crate::activity::ActivityHub::new_inline_for_tests(vec![
        probe.clone(),
    ]));
    let snapshot = crate::activity::ServerSnapshot {
        id: "srv".into(),
        name: "Test".into(),
        host: "example.test".into(),
        port: 22,
        user: "deploy".into(),
        group_ids: vec![],
        group_names: vec![],
        tags: vec![],
    };
    let session = session.with_activity_reporting(crate::activity::ActivityReporting::new(
        &hub,
        "runtime-1".into(),
        snapshot,
    ));
    (session, probe)
}
