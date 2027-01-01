//! Implementiert `mcp_server::McpBackend` (Spec 0028, Abschnitt 3) — die
//! einzige Stelle, an der MCP-Tool-Calls auf echte App-Logik treffen.
//! Entscheidet nichts selbst, sondern ruft für jede aktionsauslösende
//! Anfrage direkt `orchestration::handle_mcp_action_proposed` auf, denselben
//! Code-Pfad wie der interne Chat-Flow — s. `mcp_server::backend`-Moduldoc
//! zur Begründung, warum diese Implementierung hier (statt in der
//! `mcp-server`-Crate selbst) lebt.

use ssh_manager_core::sync::lock_tolerating_poison;
use std::sync::Arc;

use tauri::{AppHandle, Manager};

use mcp_server::{
    ActionOutcome, CommandEnd, CommandOutcomeDetails, LookupError, McpBackend, ServerSummary,
};
use ssh_manager_core::ai::{fence_untrusted, UntrustedKind};
use ssh_manager_core::profiles::AiAction;
use ssh_manager_core::shared::ServerId;

use crate::commands::connect_session;
use crate::event_emitter::TauriEventEmitter;
use app_logic::confirmation::ConfirmationRegistry;
use app_logic::dto::ActionUserDecision;
use app_logic::events::EventEmitter;
use app_logic::mcp_lookup::McpLookup;
use app_logic::mcp_sessions::{
    ensure_mcp_session, normalize_client_name, EnsureMcpSessionError, McpSessionKey,
    MCP_SESSION_CLOSED_MESSAGE, MCP_SESSION_LIMIT_MESSAGE,
};
use app_logic::orchestration::{handle_mcp_action_proposed, ApprovalObserver};
use app_logic::session::Session;
use app_logic::state::{ActionId, AppState, SessionId};
use ssh_manager_core::profiles::{ProfileStore, Server};

/// `list_servers` with Localhost where it is offered (Spec 0032).
async fn list_servers_with_local<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
) -> Vec<ServerSummary> {
    McpLookup::from_state(state)
        .with_local_server(local_for_listing(app))
        .list_servers()
        .await
}

/// `get_server_notes` with Localhost for its own id. Localhost has no
/// profile-store row (Spec 0032); an unreadable tag value fails closed to
/// `UnknownServer`.
async fn server_notes_with_local<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    server_id: ServerId,
) -> Result<String, LookupError> {
    McpLookup::from_state(state)
        .with_local_server(local_for_notes(app, server_id))
        .server_notes(server_id)
        .await
}

/// Localhost for `list_servers` (Spec 0032): `None` where it is not offered.
fn local_for_listing<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Option<Server> {
    crate::local_server::offered().then(|| crate::local_server::synthetic_server_for_listing(app))
}

/// Localhost for `get_server_notes` of `server_id`: `None` for any other id,
/// where it is not offered, or when its tags are unreadable (fail closed).
fn local_for_notes<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    server_id: ServerId,
) -> Option<Server> {
    if crate::local_server::offered() && app_logic::dto::is_local(server_id) {
        crate::local_server::synthetic_server(app).ok()
    } else {
        None
    }
}

pub struct AppMcpBackend {
    app: AppHandle,
}

impl AppMcpBackend {
    pub fn new(app: AppHandle) -> Self {
        Self { app }
    }

    fn state(&self) -> tauri::State<'_, AppState> {
        self.app.state::<AppState>()
    }

    fn is_allowed(&self, server_id: &ServerId) -> bool {
        McpLookup::from_state(&self.state()).is_allowed(server_id)
    }

    /// Spec 0104 / Issue #50: liefert die eigene MCP-Sitzung dieses
    /// MCP-Clients auf `server_id` — nie eine Nutzer-Sitzung. Die
    /// Entscheidung (Wiederverwenden, Eintragen vor dem Verbindungsaufbau,
    /// Austragen bei Fehlschlag, Trennen einer verwaisten Verbindung) liegt
    /// Tauri-frei in [`ensure_mcp_session`] (Issue #67); hier kommen nur die
    /// Tauri-Teile dazu: der `connect_session`-Pfad eines manuellen
    /// Sidebar-Klicks (eigene SSH-Verbindung, gleiche gespeicherte
    /// Zugangsdaten, gleicher Host-Key-Ablauf), der Event-Emitter und das
    /// Trennen über `ElevatedSftpRegistry`.
    ///
    /// Das `mcp-action-tab-requested`-Event geht **vor** einem eventuell
    /// wartenden Host-Key-Dialog raus, damit der Tab sichtbar ist, bevor ein
    /// Dialog für diese Sitzung erscheint. Das Frontend wechselt dabei
    /// nicht zum Tab (Spec 0104, §3: kein Fokus-Wechsel).
    async fn ensure_session(
        &self,
        server_id: ServerId,
        client_name: Option<&str>,
    ) -> Result<(SessionId, Arc<Session>), EnsureMcpSessionError> {
        let state = self.state();
        let state: &AppState = &state;
        let app = &self.app;
        let key = McpSessionKey::new(server_id, client_name);
        ensure_mcp_session(
            &state.mcp.sessions,
            &state.sessions,
            &key,
            &TauriEventEmitter(self.app.clone()),
            // Spec 0040, Abschnitt 4: `persist_chat_session: false` — eine
            // rein MCP-ausgelöste Verbindung erzeugt keine
            // `chat_sessions`-Zeile (s. `connect_session`-Doc-Kommentar).
            |session_id| async move {
                let connected = connect_session(app, state, server_id, session_id, None, false)
                    .await
                    .map(|_| ());
                if connected.is_ok() {
                    if let Some(session) = state.sessions.get(session_id) {
                        // Issue #1505: activity observers learn the client.
                        session
                            .emit_session_started(
                                app_logic::activity::ActivitySessionKind::Mcp,
                                client_name,
                            )
                            .await;
                        session
                            .emit_connection(
                                app_logic::activity::ConnectionChange::Connected,
                                app_logic::activity::ActivitySource::McpAgent,
                            )
                            .await;
                    }
                }
                connected
            },
            |session_id| async move {
                let elevated = app.state::<crate::elevated_sftp::ElevatedSftpRegistry>();
                if let Some(orphan) = elevated.remove_session(&state.sessions, session_id) {
                    if let Err(err) = orphan.transport.lock().await.disconnect().await {
                        tracing::debug!(error = %err, "disconnecting orphaned MCP session failed");
                    }
                    *lock_tolerating_poison(&orphan.conn.terminal) = None;
                }
            },
        )
        .await
    }
}

#[async_trait::async_trait]
impl McpBackend for AppMcpBackend {
    async fn list_servers(&self) -> Vec<ServerSummary> {
        let state = self.state();
        list_servers_with_local(&self.app, &state).await
    }

    /// Allow-Liste, Lookup und Redaction → Fencing liegen Tauri-frei in
    /// `app_logic::mcp_lookup` (Issue #35), damit sie ohne `AppHandle`
    /// getestet sind.
    async fn server_notes(&self, server_id: ServerId) -> Result<String, LookupError> {
        let state = self.state();
        server_notes_with_local(&self.app, &state, server_id).await
    }

    fn normalize_client_name(&self, raw: Option<&str>) -> Option<String> {
        normalize_client_name(raw)
    }

    fn spawn_tool_call(&self, task: ssh_manager_core::ssh::BoxedTask) -> bool {
        crate::background_tasks::app_scope(&self.app).spawn("mcp-tool-call", task)
    }

    async fn propose_action(
        &self,
        server_id: ServerId,
        action: AiAction,
        client_name: Option<String>,
        approved: mcp_server::ApprovalSignal,
    ) -> Result<ActionOutcome, LookupError> {
        if !self.is_allowed(&server_id) {
            return Err(LookupError::UnknownServer);
        }

        // Issue #68: gekürzter Name auch für den Bestätigungsdialog und die
        // Benachrichtigung, nicht nur für Schlüssel und Tab.
        let client_name = normalize_client_name(client_name.as_deref());

        let (session_id, session) =
            match self.ensure_session(server_id, client_name.as_deref()).await {
                Ok(found) => found,
                // Spec 0104, §5: in der App geschlossen, bevor die Aktion
                // überhaupt vorgeschlagen wurde — eindeutige Meldung an den
                // Client, nichts wurde ausgeführt.
                Err(EnsureMcpSessionError::Closed) => {
                    return Ok(ActionOutcome::Failed {
                        details: None,
                        message: MCP_SESSION_CLOSED_MESSAGE.to_string(),
                    });
                }
                Err(EnsureMcpSessionError::Unavailable) => return Err(LookupError::UnknownServer),
                Err(EnsureMcpSessionError::LimitReached) => {
                    return Ok(ActionOutcome::Failed {
                        details: None,
                        message: MCP_SESSION_LIMIT_MESSAGE.to_string(),
                    });
                }
            };

        // Issue #2224: tell the tool call which opened session this is, so
        // the extension hooks of this call all carry the same instance.
        // A close that finished before this call registered its session is
        // seen through the app's own session state (issue #2281).
        approved.session_acquired(
            mcp_server::McpSessionInstance::new(session_id.as_u128()),
            || {
                self.app
                    .state::<AppState>()
                    .mcp
                    .sessions
                    .is_mcp_session(session_id)
            },
        );

        // Issue #881: the action runs as a task of the *session* scope, so
        // closing the session cancels it. Cancellation drops the future and
        // with it the registered confirmation (rejection, never execution);
        // the closed MCP session is then reported to the client. After an MCP
        // tool-call timeout the task keeps waiting for the user's decision
        // (Spec 0028, §7) until it is decided or the session closes.
        let (outcome_tx, outcome_rx) = tokio::sync::oneshot::channel();
        let app = self.app.clone();
        let is_command = matches!(action, AiAction::SuggestCommand { .. });
        let spawned = crate::background_tasks::session_scope(&self.app, session_id).spawn(
            "mcp-propose-action",
            async move {
                let state = app.state::<AppState>();
                let app_emitter = TauriEventEmitter(app.clone());
                let capture = CaptureEmitter::new(
                    &app_emitter,
                    approved,
                    is_command.then(|| state.running_command_cancellations.clone()),
                );

                propose_through_capture(
                    &session,
                    session_id,
                    action,
                    &capture,
                    state.profile_store.as_ref(),
                    &state.pending_action_confirmations,
                    client_name,
                )
                .await;

                // Spec 0104, §5: Wurde die MCP-Sitzung in der App geschlossen,
                // während die Aktion lief, bekommt der Client eine eindeutige
                // Meldung statt "vom Nutzer abgelehnt" — ein bereits
                // vorliegendes Ergebnis oder ein Filter-`Deny` bleibt davon
                // unberührt.
                let session_closed = !state.mcp.sessions.is_mcp_session(session_id);
                let _ = outcome_tx.send(capture.into_outcome(session_closed));
            },
        );
        let closed = || {
            Ok(ActionOutcome::Failed {
                details: None,
                message: MCP_SESSION_CLOSED_MESSAGE.to_string(),
            })
        };
        if !spawned {
            return closed();
        }
        // The sender is gone without a value only when the session scope
        // cancelled the task (session closed) or the task panicked.
        match outcome_rx.await {
            Ok(outcome) => Ok(outcome),
            Err(_) => closed(),
        }
    }
}

/// Runs one MCP action through the propose path. The capture is passed as the
/// event emitter *and* as the `ApprovalObserver`, so the two cannot differ:
/// the observer is what ends the MCP tool-call timeout at the user's approval
/// (Spec 0028, §7, issue #1630).
async fn propose_through_capture(
    session: &Session,
    session_id: SessionId,
    action: AiAction,
    capture: &CaptureEmitter<'_>,
    profile_store: &dyn ProfileStore,
    action_confirmations: &ConfirmationRegistry<ActionId, ActionUserDecision>,
    client_name: Option<String>,
) -> bool {
    handle_mcp_action_proposed(
        session,
        session_id,
        action,
        capture,
        capture,
        profile_store,
        action_confirmations,
        client_name,
    )
    .await
}

/// Fängt genau die Events ein, die während **eines**
/// `handle_mcp_action_proposed`-Aufrufs entstehen können, um daraus das `ActionOutcome` für die
/// MCP-Antwort abzuleiten — und reicht dabei jedes Event unverändert an den
/// echten `AppHandle` weiter, damit die UI wie gewohnt reagiert (derselbe
/// Bestätigungsdialog-Mechanismus, Spec 0028, Abschnitt 3). Eine eigene
/// Instanz pro Aufruf, daher keine Verwechslungsgefahr mit gleichzeitiger,
/// unabhängiger Chat-Aktivität auf derselben Session (die läuft über den
/// `AppHandle` direkt, nicht durch diesen Wrapper).
///
/// Warum event-basiert statt den Rückgabewert von
/// `handle_mcp_action_proposed` (`bool`) zu nutzen: der
/// gibt nur "Folgerunde nötig" zurück (Spec 0021), nicht das tatsächliche
/// Ergebnis — und eine Ablehnung durch den Nutzer (`Confirm` → "Ablehnen")
/// erzeugt überhaupt kein Event, nur einen Kontext-Eintrag. Die
/// Ableitungsregel unten deckt daher alle vier Fälle ab: Ergebnis-Event →
/// genehmigt, Fehler-Event → fehlgeschlagen, `Deny`-Entscheidung im
/// `chat-action-proposed`-Event → von der Filter-Engine blockiert, sonst
/// (Entscheidung war `Confirm`, aber weder Ergebnis- noch Fehler-Event kam)
/// → vom Nutzer abgelehnt.
///
/// Also the `ApprovalObserver` of the same call: it reports the user's approval
/// (for an edited command only once the edit passed the filter again)
/// through the `ApprovalSignal` to the MCP call (ending its timeout, issue
/// #1630) and triggers the "confirmation pending" notice.
struct CaptureEmitter<'a> {
    // `&dyn EventEmitter` statt konkret `&AppHandle` — lässt sich damit in
    // Tests gegen `TestEmitter` prüfen, ohne eine echte Tauri-`AppHandle`
    // aufbauen zu müssen.
    inner: &'a dyn EventEmitter,
    decision: std::sync::Mutex<Option<serde_json::Value>>,
    result: std::sync::Mutex<Option<serde_json::Value>>,
    /// The error for the client, whether it is the fenced form and the
    /// error code of the event.
    error: std::sync::Mutex<Option<CapturedError>>,
    /// Fired once on approval (issue #1630), see `ApprovalObserver::action_approved`.
    approved: std::sync::Mutex<Option<mcp_server::ApprovalSignal>>,
    /// Issue #1632: set for a shell command only — feeds the handle of the
    /// approved command (live output, cancel through the app's stop path).
    command: Option<CommandFeed>,
}

struct CapturedError {
    text: String,
    fenced: bool,
    code: Option<String>,
}

struct CommandFeed {
    live: mcp_server::LiveOutputSink,
    cancellations:
        Arc<app_logic::confirmation::ConfirmationRegistry<app_logic::state::ActionId, ()>>,
    action_id: std::sync::Mutex<Option<uuid::Uuid>>,
    /// Set once the action is over (final result, or the capture is dropped
    /// because the action ended or was cancelled); a later cancel is a no-op
    /// (issue #1652).
    ended: Arc<std::sync::atomic::AtomicBool>,
    /// The ids a cancel was remembered for (written by the cancel handle,
    /// drained by `end`). The action may end under another id than the one
    /// the handle was issued for (an edited command is reported under a new
    /// id), so `end` cannot rely on the current `action_id`.
    remembered: Arc<std::sync::Mutex<std::collections::HashSet<uuid::Uuid>>>,
}

impl CommandFeed {
    /// Marks the action as over and drops every cancel remembered for it.
    fn end(&self) {
        self.ended.store(true, std::sync::atomic::Ordering::SeqCst);
        for id in lock_tolerating_poison(&self.remembered).drain() {
            self.cancellations.forget(&id);
        }
    }
}

impl Drop for CommandFeed {
    fn drop(&mut self) {
        self.end();
    }
}

impl<'a> CaptureEmitter<'a> {
    fn new(
        inner: &'a dyn EventEmitter,
        approved: mcp_server::ApprovalSignal,
        command_cancellations: Option<
            Arc<app_logic::confirmation::ConfirmationRegistry<app_logic::state::ActionId, ()>>,
        >,
    ) -> Self {
        let command = command_cancellations.map(|cancellations| CommandFeed {
            live: approved.live_sink(),
            cancellations,
            action_id: std::sync::Mutex::new(None),
            ended: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            remembered: Arc::default(),
        });
        Self {
            command,
            inner,
            decision: std::sync::Mutex::new(None),
            result: std::sync::Mutex::new(None),
            error: std::sync::Mutex::new(None),
            approved: std::sync::Mutex::new(Some(approved)),
        }
    }

    /// `session_closed`: die MCP-Sitzung wurde in der App geschlossen,
    /// während die Aktion lief (Spec 0104, §5).
    fn into_outcome(self, session_closed: bool) -> ActionOutcome {
        let is_command = self.command.is_some();
        if let Some(result) = self.result.into_inner().expect("Mutex vergiftet") {
            return ActionOutcome::Approved {
                details: command_result_details(&result),
                summary: format_action_result(&result),
            };
        }
        if let Some(error) = self.error.into_inner().expect("Mutex vergiftet") {
            let end =
                if error.code.as_deref() == Some(ssh_manager_core::ssh::SshError::Timeout.code()) {
                    CommandEnd::TimedOut
                } else {
                    CommandEnd::Failed
                };
            return ActionOutcome::Failed {
                message: error.text,
                details: command_failure_details(is_command, end),
            };
        }
        let decision = self.decision.into_inner().expect("Mutex vergiftet");
        if let Some(deny_reason) = decision.as_ref().and_then(|d| d.get("Deny")?.get("reason")) {
            let reason = deny_reason.as_str().unwrap_or("blockiert").to_string();
            return ActionOutcome::Denied {
                reason: format!("von der Filter-Engine blockiert: {reason}"),
            };
        }
        if session_closed {
            return ActionOutcome::Failed {
                details: command_failure_details(is_command, CommandEnd::Failed),
                message: MCP_SESSION_CLOSED_MESSAGE.to_string(),
            };
        }
        ActionOutcome::Rejected {
            reason: "vom Nutzer in der App abgelehnt".to_string(),
        }
    }
}

impl EventEmitter for CaptureEmitter<'_> {
    fn emit_event(&self, event: &str, payload: serde_json::Value) {
        match event {
            "chat-action-proposed" => {
                if let Some(feed) = &self.command {
                    *lock_tolerating_poison(&feed.action_id) = payload["actionId"]
                        .as_str()
                        .and_then(|id| uuid::Uuid::parse_str(id).ok());
                }
                *lock_tolerating_poison(&self.decision) = Some(payload["decision"].clone());
            }
            // Issue #2554: a rule added while the command waited blocks it.
            "action-decision-escalated" if payload["denied"].as_bool() == Some(true) => {
                *lock_tolerating_poison(&self.decision) =
                    Some(serde_json::json!({ "Deny": { "reason": payload["reason"] } }));
            }
            // Issue #1632: already redacted by the live-output redactor.
            "chat-action-output" => {
                if let Some(feed) = self.command.as_ref().filter(|f| {
                    payload["actionId"]
                        .as_str()
                        .and_then(|id| uuid::Uuid::parse_str(id).ok())
                        == *lock_tolerating_poison(&f.action_id)
                }) {
                    feed.live.send(mcp_server::LiveOutputChunk {
                        stdout: payload["stdout"].as_str().unwrap_or_default().to_string(),
                        stderr: payload["stderr"].as_str().unwrap_or_default().to_string(),
                        truncated: payload["truncated"].as_bool().unwrap_or(false),
                    });
                }
            }
            "chat-action-result" => {
                *lock_tolerating_poison(&self.result) = Some(payload["result"].clone());
                if let Some(feed) = &self.command {
                    feed.end();
                }
            }
            "chat-error" => {
                // Spec 0039: `aiText` carries the server's text fenced; only
                // the action's own error has it. It wins over every error
                // without it, earlier (a once-per-session notice) or later
                // (the injection check that could not run). Otherwise the
                // last error counts.
                let fenced = payload["aiText"].as_str();
                let mut error = lock_tolerating_poison(&self.error);
                let holds_fenced = error.as_ref().is_some_and(|e| e.fenced);
                let code = payload["code"].as_str().map(str::to_string);
                if let Some(text) = fenced {
                    if !holds_fenced {
                        *error = Some(CapturedError {
                            text: text.to_string(),
                            fenced: true,
                            code,
                        });
                    }
                } else if let (false, Some(text)) = (holds_fenced, payload["message"].as_str()) {
                    *error = Some(CapturedError {
                        text: text.to_string(),
                        fenced: false,
                        code,
                    });
                }
            }
            _ => {}
        }
        self.inner.emit_event(event, payload);
    }
}

impl ApprovalObserver for CaptureEmitter<'_> {
    fn action_approved(&self) {
        if let Some(signal) = lock_tolerating_poison(&self.approved).take() {
            // The receiver is gone after the tool call ended; nothing to do.
            let command = self.command.as_ref().and_then(|feed| {
                let action_id = (*lock_tolerating_poison(&feed.action_id))?;
                let cancellations = feed.cancellations.clone();
                let ended = feed.ended.clone();
                let remembered = feed.remembered.clone();
                Some(mcp_server::Approval::Command {
                    action_id,
                    // The path of the stop button (Spec 0027).
                    cancel: Arc::new(move || {
                        // Sticky: a cancel before the command is registered
                        // (sudo prompt, preparation) is kept for it.
                        use std::sync::atomic::Ordering::SeqCst;
                        if ended.load(SeqCst) {
                            return;
                        }
                        lock_tolerating_poison(&remembered).insert(action_id);
                        cancellations.resolve_or_remember(action_id, ());
                        // The action ended meanwhile: nothing will pick it up.
                        if ended.load(SeqCst) {
                            cancellations.forget(&action_id);
                        }
                    }),
                })
            });
            signal.approve(command.unwrap_or(mcp_server::Approval::Other));
        }
    }
}

/// The structured end of a command from its `chat-action-result` payload
/// (issue #1740), read from the typed fields, never from the formatted text.
/// `None` for any other action. A cancel wins over an exit code, as in
/// [`format_action_result`].
fn command_result_details(result: &serde_json::Value) -> Option<CommandOutcomeDetails> {
    if result["kind"].as_str() != Some("command") {
        return None;
    }
    Some(if result["cancelled"].as_bool().unwrap_or(false) {
        CommandOutcomeDetails {
            exit_code: None,
            end: CommandEnd::Cancelled,
        }
    } else {
        CommandOutcomeDetails {
            exit_code: result["exitCode"].as_i64(),
            end: CommandEnd::Completed,
        }
    })
}

/// A command that produced no result ended without an exit code.
fn command_failure_details(is_command: bool, end: CommandEnd) -> Option<CommandOutcomeDetails> {
    is_command.then_some(CommandOutcomeDetails {
        exit_code: None,
        end,
    })
}

/// Wandelt den `result`-Wert eines `chat-action-result`-Events
/// (`ActionResultPayload`, intern per `kind` getaggt — s.
/// `app_logic::events`-Moduldoc) in einen für den MCP-Client lesbaren Text um.
///
/// Issue #34 / ADR 0142: stdout, stderr und gelesener Dateiinhalt stammen vom
/// Server und gehen — wie im KI-Kontext (Spec 0039) und wie
/// `get_server_notes` (ADR 0103) — über `fence_untrusted` an den Client.
/// Der Payload ist bereits redigiert (Kommando-Ausgabe und Dateiinhalt laufen
/// vor dem Event durch den Session-Redactor), das Fencing kommt also nach der
/// Redaction (ADR 0034). Die kurzen Statuszeilen (`Exit-Code`, Abbruch) und
/// die `fileWrite`/`noteUpdate`-Zusammenfassungen enthalten keine vom Server
/// kontrollierten Bytes und bleiben außerhalb eines Fence.
fn format_action_result(result: &serde_json::Value) -> String {
    match result["kind"].as_str() {
        Some("command") => {
            let command = result["command"].as_str().unwrap_or_default();
            let stdout = result["stdout"].as_str().unwrap_or_default();
            let stderr = result["stderr"].as_str().unwrap_or_default();
            let exit_code = result["exitCode"].as_i64();
            let cancelled = result["cancelled"].as_bool().unwrap_or(false);
            let mut text = if cancelled {
                "Kommando wurde vom Nutzer abgebrochen, bevor es beendet war.\n\n".to_string()
            } else {
                match exit_code {
                    Some(code) => format!("Exit-Code: {code}\n\n"),
                    None => String::new(),
                }
            };
            text.push_str(&fence_untrusted(
                UntrustedKind::CommandStdout,
                command,
                stdout,
            ));
            if !stderr.is_empty() {
                text.push_str("\n\n");
                text.push_str(&fence_untrusted(
                    UntrustedKind::CommandStderr,
                    command,
                    stderr,
                ));
            }
            text
        }
        Some("noteUpdate") => result["summary"].as_str().unwrap_or_default().to_string(),
        Some("fileRead") => {
            let path = result["path"].as_str().unwrap_or_default();
            let content = result["content"].as_str().unwrap_or_default();
            format!(
                "Inhalt von '{path}':\n\n{}",
                fence_untrusted(UntrustedKind::RemoteFile, path, content)
            )
        }
        Some("fileWrite") => {
            let path = result["path"].as_str().unwrap_or_default();
            match result["backupPath"].as_str() {
                Some(backup) => format!("Datei '{path}' geschrieben (Backup: '{backup}')."),
                None => format!("Datei '{path}' neu angelegt."),
            }
        }
        _ => result.to_string(),
    }
}

#[cfg(test)]
mod tests_approval_wiring;

#[cfg(test)]
mod tests_blocked_edit;

#[cfg(test)]
mod tests_fenced_error;

#[cfg(test)]
mod tests;
