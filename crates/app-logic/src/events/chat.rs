//! Chat-turn events: streaming, action proposals and results, errors, AI request state, context usage.

use serde::Serialize;
use ssh_manager_core::filter::Decision;
use ssh_manager_core::profiles::AiAction;
use ssh_manager_core::risk::{RiskAssessment, RiskLevel};
use uuid::Uuid;

use super::{emit, EventEmitter};
use crate::dto::{ActionOrigin, AutoExecRuleDto};
use crate::event_names as names;
use crate::ids::{ActionId, SessionId};

/// Payload of every event that carries only the session id.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct SessionOnlyPayload {
    session_id: SessionId,
}

impl SessionOnlyPayload {
    pub(crate) fn new(session_id: SessionId) -> Self {
        Self { session_id }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct ChatTextDeltaPayload {
    session_id: SessionId,
    delta: String,
}

pub fn emit_chat_text_delta(emitter: &dyn EventEmitter, session_id: SessionId, delta: String) {
    emit(
        emitter,
        names::CHAT_TEXT_DELTA,
        &ChatTextDeltaPayload { session_id, delta },
    );
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct ChatAutoContinuationStartedPayload {
    session_id: SessionId,
    round: usize,
}

/// Spec 0021, Abschnitt 5: signalisiert dem Frontend, dass eine
/// *automatische* Folgerunde beginnt (die KI antwortet auf ein
/// Aktionsergebnis, ohne dass der Nutzer getippt hat) — Grundlage für den
/// "Automatik läuft"-Indikator samt "Automatik stoppen"-Button. Wird nur
/// für `round > 1` gesendet, nie für die erste, vom Nutzer selbst
/// ausgelöste Runde (s. `crate::orchestration::run_chat_turn`).
pub fn emit_chat_auto_continuation_started(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    round: usize,
) {
    emit(
        emitter,
        names::CHAT_AUTO_CONTINUATION_STARTED,
        &ChatAutoContinuationStartedPayload { session_id, round },
    );
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct AiBudgetWaitingPayload {
    session_id: SessionId,
    wait_seconds: u64,
}

/// Spec 0061, Abschnitt 4: gesendet, sobald `crate::orchestration::
/// wait_for_rate_limit_budget` entscheidet, VOR einem `AiProvider::send()`
/// zu warten (Restbudget aus den zuletzt gelesenen `anthropic-ratelimit-*`-
/// Headern unter der Schwelle, oder der geschätzte Request größer als das
/// bekannte Rest-Token-Budget) — rein informativ, kein Abbrechen-/
/// Trotzdem-Button (Entscheidung 2), der Request geht nach
/// `wait_seconds` automatisch raus.
pub fn emit_ai_budget_waiting(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    wait_seconds: u64,
) {
    emit(
        emitter,
        names::AI_BUDGET_WAITING,
        &AiBudgetWaitingPayload {
            session_id,
            wait_seconds,
        },
    );
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct ChatActionProposedPayload {
    pub session_id: SessionId,
    pub action_id: ActionId,
    pub action: AiAction,
    pub decision: Decision,
    /// Spec 0019, Abschnitt 3: nur bei `action: ProposeNoteUpdate` gesetzt —
    /// der aktuelle Notizinhalt des aufgelösten Ziels, damit das Frontend
    /// eine kurze Diff-Vorschau (alt/neu) zeigen kann statt nur des vollen
    /// neuen Texts. `None` für alle anderen Aktionstypen sowie wenn die
    /// Zielauflösung fehlschlägt.
    pub previous_note_content: Option<String>,
    /// Spec 0018, Abschnitt 7 / Spec 0068, Teil 3: ob beim Ausführen ein
    /// hinterlegtes Sudo-Passwort eingespeist wird oder (Schreib-Fallback
    /// nach Rechte-Fehler) werden kann — Grundlage für den Hinweis im
    /// Bestätigungsdialog. Nur mit diesem Wert darf der Fallback laufen.
    pub uses_stored_sudo_password: bool,
    /// Spec 0020, 4.2, Punkt 3: only for `WriteRemoteFile` — state of the
    /// existing target file for the diff preview. `None` for a new file, for
    /// any other action, and when the file could not be read.
    pub previous_file: Option<PreviousFile>,
    /// Spec 0023, Abschnitt 3: nur bei `action: ProposeNoteUpdate` gesetzt —
    /// Server- oder Gruppenname des bereits serverseitig aufgelösten Ziels.
    /// Der Nutzer muss immer eindeutig erkennen können, worauf sich der
    /// Vorschlag bezieht, unabhängig davon, welcher Server/Tab im Frontend
    /// gerade "aktuell" ist. `None`, wenn die Zielauflösung fehlschlägt
    /// (z. B. Server inzwischen gelöscht) — dann zeigt das Frontend keinen
    /// Namen statt eines falschen.
    pub target_name: Option<String>,
    /// Spec 0026, Abschnitt 2, Punkt 5: synchron mit `classify()` berechnet,
    /// bevor dieses Event überhaupt gesendet wird — kein zweiter Roundtrip.
    /// `None` für Aktionstypen, die Spec 0026 nicht abdeckt
    /// (`ProposeNoteUpdate`/`GenerateDocument`), s. Aufrufer in
    /// `crate::orchestration`.
    pub risk_assessment: Option<RiskAssessment>,
    /// Spec 0028, Abschnitt 6/9a: Ursprungs-Kennzeichnung — der
    /// Bestätigungsdialog zeigt bei `Mcp` "Angefragt über: <client_name
    /// oder generischer Text>" statt des sonst gezeigten KI-Provider-Namens.
    pub origin: ActionOrigin,
    /// Issue #696: only set when `decision` is `AutoExec` — the rules that
    /// let the command run without confirmation (display only, taken from the
    /// evaluation that made the decision). Empty otherwise.
    pub auto_exec_rules: Vec<AutoExecRuleDto>,
    /// Issue #1855: only set for a command when an outgoing transform returned
    /// a preview that differs from the original text — what will be sent with
    /// the non-secret substitutions applied ("Will run as:"), on a confirmation
    /// card and on an automatic run (issue #2123). Passed through the session
    /// redactor; never sent to the AI. The preview of an edited command comes
    /// from `ConfirmationExplanationDto::outgoing_preview`.
    pub outgoing_preview: Option<String>,
}

/// Spec 0020, 4.2, Punkt 3 / issue #1559: what the diff preview knows about
/// the existing target file of a `WriteRemoteFile` proposal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub enum PreviousFile {
    /// Existing file that decodes as UTF-8: its current text.
    Text { content: String },
    /// Existing, non-text file: only its size is shown.
    Binary { size: u64 },
    /// Existing file over the preview cap; its size is not known.
    TooLarge,
}

pub fn emit_chat_action_proposed(
    emitter: &dyn EventEmitter,
    payload: ChatActionProposedPayload,
) -> Option<serde_json::Value> {
    // Returned so the caller can keep it for a chat re-sync (issue #1020).
    let value = serde_json::to_value(&payload).ok();
    emit(emitter, names::CHAT_ACTION_PROPOSED, &payload);
    value
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct RiskAssessmentUpdatedPayload {
    session_id: SessionId,
    action_id: ActionId,
    data_risk: RiskLevel,
    reason: Option<String>,
    /// Issue #102: `true`, wenn die Zweitmeinung nicht eingeholt werden
    /// konnte (Provider-Fehler oder kein erkennbares Urteil). `data_risk`
    /// ist dann die regelbasierte Stufe.
    second_opinion_unavailable: bool,
}

/// Spec 0026, Abschnitt 3, Punkt 4: eigenes Event, sobald die optionale
/// KI-Zweitmeinung zur Daten-Risiko-Achse vorliegt (Erfolg **oder**
/// Fehlschlag — muss in jedem Fall feuern, sonst bliebe der Lade-Indikator
/// im Frontend hängen, s. Aufrufer in `crate::orchestration`). Nur die
/// Daten-Risiko-Achse (Abschnitt 3: Server-Risiko bleibt rein regelbasiert).
/// `session_id` (nicht Teil von Spec 0026s knapper Skizze `{ actionId,
/// dataRisk, reason }`) konsistent mit jedem anderen Event in diesem Modul
/// ergänzt — das Frontend filtert Events grundsätzlich nach der offenen
/// Session (s. `ChatPanel`s `chat-action-proposed`-Handler).
pub fn emit_risk_assessment_updated(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    action_id: ActionId,
    data_risk: RiskLevel,
    reason: Option<String>,
    second_opinion_unavailable: bool,
) {
    emit(
        emitter,
        names::RISK_ASSESSMENT_UPDATED,
        &RiskAssessmentUpdatedPayload {
            session_id,
            action_id,
            data_risk,
            reason,
            second_opinion_unavailable,
        },
    );
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct ActionDecisionEscalatedPayload {
    session_id: SessionId,
    action_id: ActionId,
    reason: String,
    code: String,
    /// Issue #2554: the new decision is `Deny` (blocked), not `Confirm`.
    denied: bool,
}

/// Spec 0092, A3.2: Die Entscheidung zu einer bereits vorgeschlagenen
/// Aktion hat sich **nach** `chat-action-proposed` verschärft — aus
/// `AutoExec` wurde `Confirm`, weil die KI-Zweitmeinung das Daten-Risiko auf
/// Rot gehoben hat. Die Karte behandelt das wie eine `Confirm`-Entscheidung
/// aus `chat-action-proposed`; der Tab-Zustand ebenso (A3.6).
///
/// **Ein eigenes Ereignis statt einer Erweiterung von
/// `risk-assessment-updated`**: Letzteres kommt auch ohne Eskalation (jedes
/// Badge-Update, auch `none`/`yellow`), es trüge die Eskalation also nur als
/// Sonderfall mit. Wird immer **nach** `risk-assessment-updated` gesendet,
/// damit das Badge schon rot ist, wenn der Dialog erscheint.
///
/// Die Registrierung der wartenden Bestätigung liegt **vor** diesem Aufruf
/// (s. `orchestration::action_exec`) — sonst könnte ein sehr schneller Klick
/// ins Leere gehen.
pub fn emit_action_decision_escalated(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    action_id: ActionId,
    reason: String,
    code: String,
) {
    emit(
        emitter,
        names::ACTION_DECISION_ESCALATED,
        &ActionDecisionEscalatedPayload {
            session_id,
            action_id,
            reason,
            code,
            denied: false,
        },
    );
}

/// Issue #2554: a rule added while an automatic run waited for its turn blocks
/// it. Same event as [`emit_action_decision_escalated`]; the card shows the
/// block, and no confirmation waits.
pub fn emit_action_decision_denied(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    action_id: ActionId,
    reason: String,
    code: String,
) {
    emit(
        emitter,
        names::ACTION_DECISION_ESCALATED,
        &ActionDecisionEscalatedPayload {
            session_id,
            action_id,
            reason,
            code,
            denied: true,
        },
    );
}

/// Spec 0012, Abschnitt 3 — direkt aus `AiEvent::ActionProposed(GenerateDocument
/// { .. })` weitergereicht, ohne Umweg über `chat-action-proposed`: es gibt
/// hier keine `Decision` (kein Filter-Engine-/Bestätigungspfad, s.
/// `crate::orchestration::handle_document_generated`), das Feld wäre also
/// nur totes Gewicht.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct ChatDocumentGeneratedPayload {
    session_id: SessionId,
    action_id: ActionId,
    title: String,
    content_markdown: String,
}

pub fn emit_chat_document_generated(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    action_id: ActionId,
    title: String,
    content_markdown: String,
) {
    emit(
        emitter,
        names::CHAT_DOCUMENT_GENERATED,
        &ChatDocumentGeneratedPayload {
            session_id,
            action_id,
            title,
            content_markdown,
        },
    );
}

/// Issue #545: payload of `chat-question-asked`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct ChatQuestionAskedPayload {
    session_id: SessionId,
    question_id: uuid::Uuid,
    question: String,
    options: Vec<crate::dto::QuestionOptionDto>,
    multi_select: bool,
}

/// Issue #545: a clarifying question with answer options (already redacted
/// and validated by the caller). Emitted at most once per tool call.
pub fn emit_chat_question_asked(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    question_id: uuid::Uuid,
    question: String,
    options: Vec<crate::dto::QuestionOptionDto>,
    multi_select: bool,
) {
    emit(
        emitter,
        names::CHAT_QUESTION_ASKED,
        &ChatQuestionAskedPayload {
            session_id,
            question_id,
            question,
            options,
            multi_select,
        },
    );
}

/// Ergebnis einer ausgeführten Aktion. Erweitert die Spec-Skizze aus
/// Abschnitt 5 (dort nur `{ session_id, action_id, output: CommandOutput }`)
/// um weitere Varianten: `AiAction::ProposeNoteUpdate` (Abschnitt 6,
/// letzter Punkt) hat kein `CommandOutput`, sondern nur eine
/// Erfolgsmeldung, `FileRead` trägt Pfad und Inhalt, `FileWrite` Pfad,
/// Backup-Pfad und ob das sudo-Passwort verwendet wurde — die Spec-Skizze
/// beschreibt nur den `SuggestCommand`-Pfad.
#[derive(Debug, Clone, Serialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub enum ActionResultPayload {
    Command {
        command: String,
        stdout: String,
        stderr: String,
        exit_code: Option<i32>,
        /// Spec 0027 — s. `ssh_manager_core::ai::MessageContent::
        /// CommandResult.cancelled`-Doc-Kommentar.
        cancelled: bool,
        /// Spec 0043, Fund A — `CommandOutput.truncated`: stdout/stderr
        /// wurden beim Streaming am konfigurierten Output-Cap abgeschnitten,
        /// das UI kann das damit kenntlich machen statt eine unvollständige
        /// Ausgabe stillschweigend als vollständig darzustellen.
        truncated: bool,
    },
    NoteUpdate {
        summary: String,
    },
    /// Spec 0020, Abschnitt 4.1 — `content` ist bereits durch den
    /// `OutputRedactor` gelaufen (identisch zu Kommando-Ausgaben).
    FileRead {
        path: String,
        content: String,
    },
    /// Spec 0020, Abschnitt 4.2/4.3 — `backup_path` ist `None` nur, wenn die
    /// Datei vor dem Schreiben nicht existierte (kein Backup nötig).
    FileWrite {
        path: String,
        backup_path: Option<String>,
        used_sudo_password: bool,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct ChatActionResultPayload {
    session_id: SessionId,
    action_id: ActionId,
    result: ActionResultPayload,
}

pub fn emit_chat_action_result(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    action_id: ActionId,
    result: ActionResultPayload,
) {
    emit(
        emitter,
        names::CHAT_ACTION_RESULT,
        &ChatActionResultPayload {
            session_id,
            action_id,
            result,
        },
    );
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct ChatActionOutputPayload<'a> {
    session_id: SessionId,
    action_id: ActionId,
    stdout: &'a str,
    stderr: &'a str,
    truncated: bool,
}

/// Issue #325 (Spec 0106): live output of a running `SuggestCommand`,
/// throttled (at most one event per `LIVE_OUTPUT_INTERVAL` and action).
/// `stdout`/`stderr` are the newly released, already redacted text to
/// append; `truncated` is `true` once the output cap was reached. Display
/// only: never persisted, never sent to the AI; `chat-action-result`
/// replaces the live view with the final result.
pub fn emit_chat_action_output(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    action_id: ActionId,
    stdout: &str,
    stderr: &str,
    truncated: bool,
) {
    emit(
        emitter,
        names::CHAT_ACTION_OUTPUT,
        &ChatActionOutputPayload {
            session_id,
            action_id,
            stdout,
            stderr,
            truncated,
        },
    );
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct ChatActionWaitingInputPayload {
    session_id: SessionId,
    action_id: ActionId,
    waiting: bool,
}

/// Issue #327: a running command is probably waiting for input (`waiting:
/// true`) or produced output again (`false`). Display only; the cancel
/// note is decided in the backend, not from this event.
pub fn emit_chat_action_waiting_input(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    action_id: ActionId,
    waiting: bool,
) {
    emit(
        emitter,
        names::CHAT_ACTION_WAITING_INPUT,
        &ChatActionWaitingInputPayload {
            session_id,
            action_id,
            waiting,
        },
    );
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct ChatErrorPayload {
    session_id: SessionId,
    message: String,
    code: Option<&'static str>,
    #[serde(flatten)]
    details: ChatErrorDetails,
}

/// Issue #600: optional provider details of a `chat-error` (shown under
/// "Details"). `provider_message` must already be redacted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct ChatErrorDetails {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_error_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_message: Option<String>,
    /// Issue #694: name of the provider and the exceeded limit in seconds
    /// for the timeout errors (shown in the translated message).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// Issue #631: when access returns after a provider usage limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access_returns: Option<String>,
    /// Issue #2365: entries a failed cleanup left on the server (not
    /// redacted: the UI shows the local user's own paths); the translated text
    /// names them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub leftover_paths: Option<Vec<String>>,
    /// Spec 0039, §3: the error as the AI gets it: the server's text, when
    /// there is one, fenced, and no name the server or the AI chose outside
    /// the fence. MCP passes this form on to its client instead of `message`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_text: Option<String>,
}

/// **Nicht Teil der Spec-Skizze aus Abschnitt 5** (die dort gelistete
/// Ereignistabelle kennt kein Fehler-Event) — `AiEvent::Error` (Spec 0006:
/// Auth-Fehler, Rate-Limit, Netzwerkfehler, ...) und ein fehlgeschlagenes
/// `SshTransport::execute()`/`ProfileStore::record_note_revision()` müssen
/// aber irgendwie sichtbar werden, sonst bricht ein Chat-Turn für den
/// Nutzer ohne jede Erklärung ab. Bewusst als eigenes Event statt als
/// `chat-text-delta` missbraucht (damit das Frontend Fehler visuell klar
/// vom normalen Antworttext unterscheiden kann).
///
/// `code` ist Spec 0024, Abschnitt 5's stabiler Fehler-Code (`SshError::
/// code()`/`AiError::code()`), sofern der Aufrufer direkten Zugriff auf den
/// zugrundeliegenden typisierten Fehler hat — `None`, wenn `message` bereits
/// eine reine, zusammengesetzte Zeichenkette ohne typisierten Fehler
/// dahinter ist (z. B. eine Validierungsmeldung). Das Frontend übersetzt
/// anhand des Codes und fällt bei `None`/unbekanntem Code auf `message`
/// zurück (`translateErrorCode`) — nie eine leere Anzeige.
pub fn emit_chat_error(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    message: String,
    code: Option<&'static str>,
) {
    emit_chat_error_with_details(
        emitter,
        session_id,
        message,
        code,
        ChatErrorDetails::default(),
    );
}

/// Like [`emit_chat_error`], plus the provider details (Issue #600).
pub fn emit_chat_error_with_details(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    message: String,
    code: Option<&'static str>,
    details: ChatErrorDetails,
) {
    emit(
        emitter,
        names::CHAT_ERROR,
        &ChatErrorPayload {
            session_id,
            message,
            code,
            details,
        },
    );
}

/// Spec 0065, Teil 2: die zuletzt gestreamte KI-Antwort wurde durch das
/// Längenlimit (`stop_reason: max_tokens`/`finish_reason: length`)
/// abgeschnitten, OHNE dass ein Tool-Call betroffen war (der Fall wird
/// separat über den einmaligen Retry/`AiError::ResponseTruncated`
/// abgefangen, s. `ai_providers`). Bewusst ein eigenes Event statt eines
/// Hinweistexts *im* `chat-text-delta`-Inhalt — ein Hinweis im Inhalt selbst
/// wäre nicht von echter (ggf. manipulierter) Modellausgabe unterscheidbar
/// (Lehre aus Spec 0057: "ein Hinweis im Fence wäre von echter Ausgabe
/// fälschbar"). Das Frontend zeigt daraufhin an der zuletzt gestreamten
/// KI-Nachricht einen Hinweis samt „Weiter"-Aktion (`continue_truncated_
/// response`-Kommando) — beides außerhalb jeder Fence, da hier reines
/// Event-Metadaten, kein Chat-Inhalt.
pub fn emit_chat_response_truncated(emitter: &dyn EventEmitter, session_id: SessionId) {
    emit(
        emitter,
        names::CHAT_RESPONSE_TRUNCATED,
        &SessionOnlyPayload { session_id },
    );
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct ChatAiRequestStartedPayload {
    session_id: SessionId,
    provider_name: String,
}

/// Issue #694: a request to the AI provider was sent; the chat shows
/// "Waiting for a response from <provider>" until content arrives. Carries
/// no chat content.
pub fn emit_chat_ai_request_started(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    provider_name: &str,
) {
    emit(
        emitter,
        names::CHAT_AI_REQUEST_STARTED,
        &ChatAiRequestStartedPayload {
            session_id,
            provider_name: provider_name.to_string(),
        },
    );
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct ChatAiRetryingPayload {
    session_id: SessionId,
    attempt: u32,
    max_attempts: u32,
    delay_secs: u64,
}

/// Issue #599: the AI provider is overloaded; the request is repeated
/// automatically after `delay_secs`. Emitted before each wait, and only while
/// nothing of the response has reached the chat. Carries no chat content.
pub fn emit_chat_ai_retrying(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    attempt: u32,
    max_attempts: u32,
    delay_secs: u64,
) {
    emit(
        emitter,
        names::CHAT_AI_RETRYING,
        &ChatAiRetryingPayload {
            session_id,
            attempt,
            max_attempts,
            delay_secs,
        },
    );
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct ChatWebActivityPayload {
    session_id: SessionId,
    /// Issue #693: binds a later `chat-injection-check` event to this card.
    activity_id: Uuid,
    activity: crate::dto::WebActivityDto,
}

/// Issue #162: der Provider hat während der laufenden KI-Antwort im Web
/// gesucht oder eine Seite gelesen — das Frontend zeigt Suchanfrage bzw.
/// URL, die zitierten Quellen und ggf. einen Fehlerhinweis als eigene
/// Karte. Eigenes Event statt Text im `chat-text-delta`-Inhalt (Lehre aus
/// Spec 0057, s. `emit_chat_response_truncated`).
pub fn emit_chat_web_activity(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    activity_id: Uuid,
    activity: crate::dto::WebActivityDto,
) {
    emit(
        emitter,
        names::CHAT_WEB_ACTIVITY,
        &ChatWebActivityPayload {
            session_id,
            activity_id,
            activity,
        },
    );
}

/// Issue #693: state of the optional AI check for injected instructions on
/// one piece of fetched content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub enum InjectionCheckState {
    Running,
    Clean,
    /// `reason` is untrusted display text: already redacted and cut to
    /// [`INJECTION_REASON_MAX_CHARS`]; the frontend renders it as plain text.
    Suspected {
        reason: String,
    },
    Unavailable,
}

/// Issue #693: length limit for the checker's reason shown to the user.
pub const INJECTION_REASON_MAX_CHARS: usize = 300;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct ChatInjectionCheckPayload {
    session_id: SessionId,
    item_id: Uuid,
    #[serde(flatten)]
    state: InjectionCheckState,
}

/// Issue #693: progress/verdict of the injection check, bound to the checked
/// item (`item_id` = action id of a command result / file read, activity id
/// of a web research card). Display only: never persisted, never sent to
/// the AI.
pub fn emit_chat_injection_check(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    item_id: Uuid,
    state: InjectionCheckState,
) {
    emit(
        emitter,
        names::CHAT_INJECTION_CHECK,
        &ChatInjectionCheckPayload {
            session_id,
            item_id,
            state,
        },
    );
}

/// Issue #169 (Spec 0105 §7): der Provider hat die laufende Anfrage
/// abgelehnt, weil die Web-Werkzeuge für das Provider-Konto abgeschaltet
/// sind; die Sitzung fragt ab jetzt ohne Web-Recherche weiter. Das Frontend
/// zeigt einen übersetzten Hinweis samt Verweis auf die Einstellung. Bewusst
/// ohne den Fehlertext des Providers (der Hinweis ist ein fester Text) und
/// als eigenes Event statt Text im Inhalt (Lehre aus Spec 0057, s.
/// `emit_chat_response_truncated`).
pub fn emit_chat_web_research_unavailable(emitter: &dyn EventEmitter, session_id: SessionId) {
    emit(
        emitter,
        names::CHAT_WEB_RESEARCH_UNAVAILABLE,
        &SessionOnlyPayload { session_id },
    );
}

/// Spec 0080, A2: eine Runde endete mit `Done` (kein Fehler), aber weder
/// Text noch eine vorgeschlagene Aktion fielen in dieser Runde an (Spec 0080 §1: bei einem
/// Reasoning-Modell verbrauchen die Denk-Tokens das ganze Budget, `Done`
/// kommt trotzdem, `flush_text_buffer` schreibt bei leerem Puffer nichts in
/// Ledger/Historie). Eigenes Event statt eines Hinweistexts im
/// `chat-text-delta`-Inhalt — aus demselben Grund wie bei
/// `emit_chat_response_truncated` (nicht von echter Modellausgabe
/// unterscheidbar/fälschbar). Das Frontend hängt daraufhin einen reinen
/// Hinweis an (Spec 0080 A3) — kein „Weiter" (der Fortsetzungstext meint
/// eine abgeschnittene Antwort, das passt hier nicht) und keine
/// Export-/Notiz-Leiste (es gibt nichts zu exportieren).
///
/// Der Aufrufer
/// (`crate::orchestration::chat_turn::run_one_round`) ruft diese Funktion nur
/// für eine Runde, die eine Nutzer-Nachricht beantwortet — nicht für eine
/// automatische Folgerunde nach einer ausgeführten/geblockten Aktion, s.
/// dortiger `check_for_empty_response`-Doc-Kommentar.
pub fn emit_chat_response_empty(emitter: &dyn EventEmitter, session_id: SessionId) {
    emit(
        emitter,
        names::CHAT_RESPONSE_EMPTY,
        &SessionOnlyPayload { session_id },
    );
}

/// Issue #647: the model declined the request (`refusal` /
/// `content_filter`). Own event (not text in the content, same reason as
/// `emit_chat_response_truncated`); the frontend shows a plain notice.
pub fn emit_chat_response_refused(emitter: &dyn EventEmitter, session_id: SessionId) {
    emit(
        emitter,
        names::CHAT_RESPONSE_REFUSED,
        &SessionOnlyPayload { session_id },
    );
}

/// Spec 0066, §1: der Nutzer hat eine laufende KI-Anfrage per Stopp
/// abgebrochen. Eigenes Event statt Hinweistext im Inhalt — aus demselben
/// Grund wie `emit_chat_response_truncated` (nicht von Modellausgabe
/// fälschbar).
pub fn emit_chat_response_cancelled(emitter: &dyn EventEmitter, session_id: SessionId) {
    emit(
        emitter,
        names::CHAT_RESPONSE_CANCELLED,
        &SessionOnlyPayload { session_id },
    );
}

/// Spec 0066, §2: während eines laufenden Turns eingereihte
/// Nutzer-Nachrichten wurden jetzt an die KI übergeben (an der nächsten
/// Rundengrenze oder als neuer Turn) — das Frontend entfernt daraufhin den
/// "wartet"-Hinweis an diesen Nachrichten.
pub fn emit_chat_queued_messages_sent(emitter: &dyn EventEmitter, session_id: SessionId) {
    emit(
        emitter,
        names::CHAT_QUEUED_MESSAGES_SENT,
        &SessionOnlyPayload { session_id },
    );
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct ChatAutoContinuationLimitReachedPayload {
    session_id: SessionId,
    limit: usize,
}

/// Spec 0021, Abschnitt 4 / `docs/adr/0021-turn-continuation-design.md`,
/// Entscheidung 1, letzter Satz: das Erreichen des Automatik-Caps ist ein
/// **weicher Stopp mit Fortsetzungsmöglichkeit**, kein harter Fehler. Darum
/// ein eigenes, neutrales Event statt `emit_chat_error` (rote Fehler-Karte)
/// oder eines weiteren Felds an `ChatErrorPayload` — das Frontend soll
/// diesen Fall visuell klar von einem tatsächlichen Fehler unterscheiden
/// können, nicht nur inhaltlich. `limit` statt eines fertig formatierten
/// Strings, damit das Frontend die Meldung wie jeden anderen
/// System-Hinweistext übersetzt (Spec 0024, Abschnitt 2) statt eines
/// serverseitig fest auf Deutsch komponierten Texts.
pub fn emit_chat_auto_continuation_limit_reached(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    limit: usize,
) {
    emit(
        emitter,
        names::CHAT_AUTO_CONTINUATION_LIMIT_REACHED,
        &ChatAutoContinuationLimitReachedPayload { session_id, limit },
    );
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct ChatContextUsagePayload {
    session_id: SessionId,
    input_tokens: u64,
    window_tokens: u64,
}

/// Issue #601: real input size of the last request vs. the model window.
/// Numbers only, never content.
pub fn emit_chat_context_usage(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    input_tokens: u64,
    window_tokens: u64,
) {
    emit(
        emitter,
        names::CHAT_CONTEXT_USAGE,
        &ChatContextUsagePayload {
            session_id,
            input_tokens,
            window_tokens,
        },
    );
}

/// Issue #601: older parts of the chat were summarized or cut to fit the
/// model's context for a request (once per compaction step).
pub fn emit_chat_context_compacted(emitter: &dyn EventEmitter, session_id: SessionId) {
    emit(
        emitter,
        names::CHAT_CONTEXT_COMPACTED,
        &SessionOnlyPayload { session_id },
    );
}
