//! Note-update and note-shrink events (Spec 0003, Spec 0012).

use serde::Serialize;
use ssh_manager_core::profiles::AiAction;
use ssh_manager_core::shared::ServerId;

use super::{emit, EventEmitter};
use crate::event_names as names;
use crate::ids::{ActionId, SessionId};

/// Spec 0010, Abschnitt 2, Punkt 5: derselbe Vorschlags-Anlass wie
/// `chat-action-proposed` (`action` ist hier immer
/// `AiAction::ProposeNoteUpdate`, nie `SuggestCommand` — s.
/// `crate::orchestration::suggest_note_update_on_disconnect`), aber
/// **bewusst ein eigenes Event statt einer Wiederverwendung von
/// `chat-action-proposed`**: Letzteres wird im Frontend ausschließlich vom
/// `ChatPanel` einer *offenen* Session-Ansicht konsumiert (`if
/// (event.sessionId !== sessionId) return;`, an die konkrete Chat-Screen-
/// Instanz gebunden). Der Disconnect-Vorschlag muss laut Spec aber
/// **auch dann noch ankommen, wenn der Nutzer den Screen bereits verlassen
/// hat** — dafür braucht es einen App-weiten Listener statt eines an eine
/// bestimmte Screen-Instanz gebundenen. Kein `decision`-Feld (anders als
/// `chat-action-proposed`): `ProposeNoteUpdate` verlangt ohnehin immer
/// `Confirm` (Spec 0003, Abschnitt 5.2) — hier gäbe es nie einen anderen
/// Wert, das Feld wäre nur totes Gewicht.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct NoteUpdateSuggestedPayload {
    session_id: SessionId,
    action_id: ActionId,
    action: AiAction,
    /// Spec 0019, Abschnitt 3 — s. `ChatActionProposedPayload`-Doc-
    /// Kommentar, dieselbe Grundlage.
    previous_note_content: Option<String>,
    /// Spec 0023, Abschnitt 3 — s. `ChatActionProposedPayload.target_name`-
    /// Doc-Kommentar. Besonders wichtig für dieses Event: es ist bewusst
    /// app-weit statt tab-gebunden (Spec 0010, Abschnitt 2, Punkt 6), der
    /// Nutzer hat beim Empfang also potenziell einen ganz anderen Server
    /// offen als den, auf den sich der Vorschlag bezieht.
    target_name: Option<String>,
    /// Spec 0057, §4.2 (Issue #94): `true` nur, wenn dieser Vorschlag aus
    /// "Ja, zusammenfassen" stammt UND die KI-Antwort vom Provider wegen
    /// des Längenlimits abgeschnitten wurde. Die Oberfläche zeigt dann
    /// eine app-eigene Warnung außerhalb des Diff-Inhalts. Jeder andere
    /// Emitter setzt `false`.
    summary_incomplete: bool,
}

pub fn emit_note_update_suggested(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    action_id: ActionId,
    action: AiAction,
    previous_note_content: Option<String>,
    target_name: Option<String>,
    summary_incomplete: bool,
) {
    emit(
        emitter,
        names::NOTE_UPDATE_SUGGESTED,
        &NoteUpdateSuggestedPayload {
            session_id,
            action_id,
            action,
            previous_note_content,
            target_name,
            summary_incomplete,
        },
    );
}

/// Issue #628: a pending note confirmation (disconnect suggestion or
/// shrink suggestion) timed out; the card switches to "expired". Carries
/// only the action id — never note content.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct NoteUpdateExpiredPayload {
    action_id: ActionId,
}

pub fn emit_note_update_expired(emitter: &dyn EventEmitter, action_id: ActionId) {
    emit(
        emitter,
        names::NOTE_UPDATE_EXPIRED,
        &NoteUpdateExpiredPayload { action_id },
    );
}

/// Spec 0057, §4.2: der ERSTE Dialog ("Deine Notiz für diesen
/// Server ist sehr groß …") — bewusst ein eigenes, app-weites Event statt
/// einer Erweiterung von `note-update-suggested` (dessen `action`-Feld
/// eine bereits FERTIGE `AiAction::ProposeNoteUpdate` verlangt; an dieser
/// Stelle existiert noch gar kein Vorschlagstext, der KI-Aufruf läuft erst
/// nach "Ja, zusammenfassen", s. `crate::orchestration::execute_note_
/// shrink_request`). Dieselbe "muss auch nach Verlassen des Screens noch
/// ankommen"-Begründung wie bei `NoteUpdateSuggestedPayload` — bewusst
/// OHNE `session_id`: die Sitzung, an deren Verbindungsende der Vorschlag
/// entstand, ist für den weiteren Ablauf irrelevant (Spec 0057 §4.2 bezieht
/// sich immer auf den SERVER, nie auf eine bestimmte Sitzung), `server_id`
/// ist der eigentliche Korrelationsschlüssel.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct NoteShrinkSuggestedPayload {
    server_id: ServerId,
    server_name: String,
}

pub fn emit_note_shrink_suggested(
    emitter: &dyn EventEmitter,
    server_id: ServerId,
    server_name: String,
) {
    emit(
        emitter,
        names::NOTE_SHRINK_SUGGESTED,
        &NoteShrinkSuggestedPayload {
            server_id,
            server_name,
        },
    );
}

/// Spec 0057, §4.2/§6 ("KI-Aufruf schlägt fehl → Fehlermeldung"): das
/// Gegenstück zu einem erfolgreichen `note-update-suggested` nach "Ja,
/// zusammenfassen" — eigenes, app-weites Event aus demselben Grund wie
/// [`NoteShrinkSuggestedPayload`] (kein `chat-error`, das an eine
/// inzwischen möglicherweise längst beendete Session gebunden wäre).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct NoteShrinkFailedPayload {
    server_id: ServerId,
    message: String,
    /// Error code of the failure, where it has one: the frontend shows its
    /// translation instead of `message` (issue #2110).
    code: Option<String>,
}

pub fn emit_note_shrink_failed(emitter: &dyn EventEmitter, server_id: ServerId, message: String) {
    emit_note_shrink_failed_with_code(emitter, server_id, message, None);
}

/// Like [`emit_note_shrink_failed`] for a failure with an error code.
pub fn emit_note_shrink_failed_with_code(
    emitter: &dyn EventEmitter,
    server_id: ServerId,
    message: String,
    code: Option<&str>,
) {
    emit(
        emitter,
        names::NOTE_SHRINK_FAILED,
        &NoteShrinkFailedPayload {
            server_id,
            message,
            code: code.map(str::to_string),
        },
    );
}

/// Spec 0058, §1: the accepted summary of a note was saved. An editor that
/// is open at the same time listens for it and reloads the current note; otherwise a later "Notiz
/// speichern" would overwrite the summary with the editor's old draft.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct NoteShrinkSucceededPayload {
    server_id: ServerId,
}

pub fn emit_note_shrink_succeeded(emitter: &dyn EventEmitter, server_id: ServerId) {
    emit(
        emitter,
        names::NOTE_SHRINK_SUCCEEDED,
        &NoteShrinkSucceededPayload { server_id },
    );
}
