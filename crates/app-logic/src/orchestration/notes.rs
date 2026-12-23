//! Notiz-Aktualisierung, Auto-Titel und Notiz-Kürzung (Spec 0003, 0010,
//! 0012, 0034, 0057, 0058) — s. Moduldoc in `orchestration.rs` für den
//! vollständigen Kontext (Spec 0083: reine Verschiebung aus
//! `orchestration.rs`, keine Verhaltensänderung).

use crate::dto::QuestionOptionDto;
use crate::events::emit_chat_question_asked;
use ssh_manager_core::profiles::{ask_user_fallback_text, validate_ask_user, AskUserOption};
use uuid::Uuid;

use futures::StreamExt;

use ssh_manager_core::ai::{
    fence_untrusted, ActionSchema, AiEvent, AiProvider, ChatMessage, MessageContent,
    OutputRedactor, Role, SessionContext, UntrustedKind, REDACTED_PLACEHOLDER,
};
use ssh_manager_core::audit::{LedgerEntryContent, LedgerSource};
use ssh_manager_core::profiles::{
    AiAction, NoteEditor, NoteTarget, NoteTargetSelector, ProfileStore,
};
use ssh_manager_core::shared::ServerId;

use crate::confirmation::ConfirmationRegistry;
use crate::dto::{ActionOrigin, ActionUserDecision};
use crate::events::{
    emit_chat_action_result, emit_chat_document_generated, emit_note_shrink_failed,
    emit_note_shrink_succeeded, emit_note_shrink_suggested, emit_note_update_expired,
    emit_note_update_suggested, ActionResultPayload, EventEmitter,
};
use crate::session::Session;
use crate::state::{ActionId, SessionId};
use crate::system_prompt::{
    note_format, note_update_rules, with_response_language, PromptLanguage,
};

use super::action_exec::{emit_action_error, handle_action_proposed, NoApprovalObserver};
use super::chat_turn::{
    emit_activity, push_history, seal_for_note, seal_for_title, wait_for_ai_request_slot,
    wait_for_rate_limit_budget, PENDING_ACTION_CONFIRM_TIMEOUT, SIDE_CALL_MAX_TOKENS,
};
use super::pending_confirmation::RegisteredConfirmation;
use super::proposal_base::{
    BaseCheck, ProposalBase, ACTION_BASE_CHANGED, BASE_CHANGED_NOTE_MESSAGE,
};
use crate::pending_request_notifier::{
    begin_request, PendingRequestKind, PendingRequestNotifier, RequestSource,
};
use crate::side_call::{collect_session_side_call_text, collect_side_call_text, SideCallEnd};

// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests;

#[cfg(test)]
mod tests_note_result;

mod disconnect_gate;
use disconnect_gate::disconnect_request_allowed;
pub use disconnect_gate::{DisconnectNoteSuggestion, LocalNotes};
mod note_result;
use note_result::record_note_update_for_model;
mod shrink;
pub use shrink::{execute_note_shrink_request, NoteShrinkTarget, ProfileStoreNoteShrinkTarget};
#[cfg(test)]
use shrink::{
    note_shrink_instruction, summarize_note_for_shrink, NOTE_SHRINK_CALL_TIMEOUT,
    NOTE_SHRINK_MAX_BYTES,
};

/// Spec 0016, Abschnitt 6: löst den von der KI gewählten
/// [`NoteTargetSelector`] in die tatsächliche `ServerId`/`GroupId` auf — nie
/// eine von der KI selbst gelieferte ID (das war die Ursache des `target_id
/// ist keine gültige UUID`-Bugfalls). Für `CurrentServerGroup` ohne
/// zugeordnete Gruppe gibt es keine sinnvolle Ziel-ID; das ist ein Fehler
/// (an den Nutzer über `chat-error` zurückgemeldet), kein stiller Fallback
/// auf den Server.
///
/// Nimmt bewusst `server_id: ServerId` statt `session: &Session` entgegen
/// (spec-reviewer-Nachtrag/Etappe 4, Spec 0057 §4.2): der einzige Wert, den
/// diese Funktion je aus einer `Session` gelesen hat, war `session.
/// server_id` — der Sitzungsende-Kürzungs-Vorschlag (`execute_note_shrink_
/// request`) hat aber strukturell KEINE lebende `Session` mehr (die
/// auslösende Session-`disconnect()`-Hintergrund-Aufgabe ist zu dem
/// Zeitpunkt, an dem der Nutzer "Ja, zusammenfassen" anklickt, typischerweise
/// längst beendet und gedroppt), kennt aber die `ServerId` direkt. Beide
/// bestehenden Aufrufer (`note_target_preview_for_action`/`execute_note_
/// update`) übergeben weiterhin `session.server_id` — reines Signatur-
/// Downcasting, keine Verhaltensänderung für sie.
async fn resolve_note_target(
    selector: NoteTargetSelector,
    server_id: ServerId,
    profile_store: &dyn ProfileStore,
) -> Result<NoteTarget, String> {
    match selector {
        NoteTargetSelector::CurrentServer => Ok(NoteTarget::Server(server_id)),
        NoteTargetSelector::CurrentServerGroup => {
            let server = profile_store
                .get_server(&server_id)
                .await
                .map_err(|err| format!("Server nicht gefunden: {err}"))?;
            let group_id = server.group_id.ok_or_else(|| {
                "Server ist keiner Gruppe zugeordnet — Notiz kann nicht für die Gruppe \
                 aktualisiert werden"
                    .to_string()
            })?;
            Ok(NoteTarget::Group(group_id))
        }
    }
}

/// Spec 0019, Abschnitt 3 / Spec 0023, Abschnitt 3: aktueller Inhalt des
/// aufgelösten Ziels (für die Diff-Vorschau, Spec 0003 Abschnitt 5.2) sowie
/// dessen Name (Server- oder Gruppenname, für die im Frontend immer
/// sichtbare Ziel-Kennzeichnung — Spec 0023: "Der Nutzer muss immer
/// eindeutig erkennen können, worauf sich eine Bestätigung bezieht",
/// unabhängig davon, welcher Server/Tab gerade im Frontend als "aktuell"
/// gilt). `(None, None)` für alle anderen Aktionstypen sowie wenn die
/// Zielauflösung fehlschlägt (z. B. Server inzwischen gelöscht) — dann
/// zeigt das Frontend den neuen Inhalt ohne Diff-Hervorhebung bzw. ohne
/// Zielnamen, kein Fehler (bewusst `Option<String>` statt eines nicht
/// nullbaren Strings — dieselbe Best-Effort-Behandlung wie beim bisherigen
/// `previous_note_content` an derselben Stelle, nicht "targetName: string"
/// aus der Spec-Skizze wörtlich übernommen).
pub(crate) async fn note_target_preview_for_action(
    action: &AiAction,
    session: &Session,
    profile_store: &dyn ProfileStore,
) -> (Option<String>, Option<String>) {
    let AiAction::ProposeNoteUpdate { target, .. } = action else {
        return (None, None);
    };
    let Ok(resolved) = resolve_note_target(*target, session.server_id, profile_store).await else {
        return (None, None);
    };
    match resolved {
        NoteTarget::Server(id) => match profile_store.get_server(&id).await {
            Ok(server) => (Some(server.notes), Some(server.name)),
            Err(_) => (None, None),
        },
        NoteTarget::Group(id) => match profile_store.get_group(&id).await {
            Ok(group) => (Some(group.notes), Some(group.name)),
            Err(_) => (None, None),
        },
    }
}

/// The stored text of a resolved note target; `None` when it cannot be read.
async fn stored_note_content(
    target: NoteTarget,
    profile_store: &dyn ProfileStore,
) -> Option<String> {
    match target {
        NoteTarget::Server(id) => profile_store.get_server(&id).await.ok().map(|s| s.notes),
        NoteTarget::Group(id) => profile_store.get_group(&id).await.ok().map(|g| g.notes),
    }
}

/// Issue #2110: identity of the note a `ProposeNoteUpdate` for `selector` is
/// proposed against; [`ProposalBase::Unknown`] when the target cannot be
/// resolved or read (the update is then not checked, as before).
pub(crate) async fn read_note_base(
    selector: NoteTargetSelector,
    session: &Session,
    profile_store: &dyn ProfileStore,
) -> ProposalBase {
    let Ok(target) = resolve_note_target(selector, session.server_id, profile_store).await else {
        return ProposalBase::Unknown;
    };
    match stored_note_content(target, profile_store).await {
        Some(content) => note_base(target, &content),
        None => ProposalBase::Unknown,
    }
}

/// The base of a note with `content` stored at `target`.
fn note_base(target: NoteTarget, content: &str) -> ProposalBase {
    ProposalBase::Note {
        target,
        sha256: super::remote_files::sha256_hex(content.as_bytes()),
    }
}

/// Issue #2110: the check before an approved note update is applied. Only
/// stops the update: a note that cannot be read or a proposal without a base
/// goes on as before.
async fn check_note_base(
    reviewed: &ProposalBase,
    target: NoteTarget,
    profile_store: &dyn ProfileStore,
) -> BaseCheck {
    let ProposalBase::Note { .. } = reviewed else {
        return BaseCheck::NotVerifiable;
    };
    match stored_note_content(target, profile_store).await {
        Some(content) if note_base(target, &content) == *reviewed => BaseCheck::Unchanged,
        Some(_) => BaseCheck::Changed,
        None => BaseCheck::NotVerifiable,
    }
}

/// Meldung an den Nutzer, wenn ein Notizvorschlag der KI nach dem Schwärzen
/// nichts als Platzhalter übrig lässt (Spec 0096, A2, letzter Satz: „Ist sie
/// leer, entsteht kein Vorschlag"). Bewusst **nicht** still verworfen: die
/// Aktionskarte einfach ausfallen zu lassen sähe für den Nutzer (und für
/// einen MCP-Client) wie ein Fehler der App aus. Auf den Weg beim Trennen
/// der Sitzung trifft das nicht zu — dort gibt es keinen sichtbaren Chat
/// mehr (Spec 0010, Abschnitt 2, Punkt 4), deshalb nur ein Log-Eintrag.
pub(crate) const NOTE_PROPOSAL_FULLY_REDACTED_MESSAGE: &str =
    "Der Notizvorschlag der KI bestand vollständig aus Inhalten, die als Zugangsdaten erkannt \
     wurden, und wurde deshalb verworfen. Die gespeicherte Notiz ist unverändert.";

/// Spec 0096, A2: schwärzt den Inhalt eines KI-Notizvorschlags, **bevor** er
/// dem Nutzer gezeigt wird — `note_revisions.content` und `servers.notes`/
/// `groups.notes` sind Klartext-Spalten (Spec 0096 §1), und ein bestätigter
/// Vorschlag landet dort unverändert.
///
/// **Warum an den Einstiegen und nicht im gemeinsamen Pfad** (Spec 0096, A2):
/// `handle_action_proposed` bedient sowohl den KI-Vorschlag aus dem Chat als
/// auch „In Notiz übernehmen" (`propose_note_from_chat_content`), beide mit
/// [`ActionOrigin::Internal`] — an der Herkunft sind sie dort nicht mehr zu
/// unterscheiden. Bei „In Notiz übernehmen" wählt der Nutzer die Zeile aber
/// selbst aus, und was er selbst schreibt oder auswählt, bleibt unverändert
/// (Entscheidung E3). Deshalb schwärzt jeder der drei KI-Wege selbst:
/// Chat-Runde (`chat_turn`), Verbindungsende
/// ([`suggest_note_update_on_disconnect`]) und MCP
/// ([`super::action_exec::handle_mcp_action_proposed`]).
///
/// Nicht-`ProposeNoteUpdate`-Aktionen gehen unverändert durch — für sie gilt
/// die bestehende Behandlung (Filter-Engine, Risiko, Bestätigung), an der
/// diese Spec nichts ändert.
///
/// `None` bedeutet: Der Vorschlag bestand nach dem Schwärzen nur noch aus
/// Platzhaltern und Leerraum — es entsteht gar kein Vorschlag (Test T10).
pub(crate) fn redact_note_proposal(
    action: AiAction,
    redactor: &dyn OutputRedactor,
) -> Option<AiAction> {
    match action {
        AiAction::ProposeNoteUpdate {
            target,
            new_content,
        } => {
            let redacted = redactor.redact_text(&new_content);
            if redacted.replace(REDACTED_PLACEHOLDER, "").trim().is_empty() {
                return None;
            }
            Some(AiAction::ProposeNoteUpdate {
                target,
                new_content: redacted,
            })
        }
        other => Some(other),
    }
}

#[expect(clippy::too_many_arguments, reason = "one argument per input")]
pub(crate) async fn execute_note_update(
    session: &Session,
    session_id: SessionId,
    action_id: ActionId,
    target_selector: NoteTargetSelector,
    new_content: String,
    emitter: &dyn EventEmitter,
    profile_store: &dyn ProfileStore,
    persist: bool,
    // Issue #2110: the note the user reviewed the proposal against.
    reviewed: &ProposalBase,
) -> bool {
    let target = match resolve_note_target(target_selector, session.server_id, profile_store).await
    {
        Ok(target) => target,
        Err(reason) => {
            tracing::warn!(session_id = %session_id, reason, "note target resolution failed");
            return emit_action_error(
                session,
                emitter,
                session_id,
                format!("Notiz konnte nicht aktualisiert werden: {reason}"),
                None,
                persist,
            )
            .await;
        }
    };

    if check_note_base(reviewed, target, profile_store).await == BaseCheck::Changed {
        return emit_action_error(
            session,
            emitter,
            session_id,
            BASE_CHANGED_NOTE_MESSAGE.to_string(),
            Some(ACTION_BASE_CHANGED),
            persist,
        )
        .await;
    }

    match persist_note_revision(
        profile_store,
        target,
        new_content.clone(),
        NoteEditor::Ai {
            provider: session.ai.label.clone(),
            model: session.ai.model.clone(),
        },
    )
    .await
    {
        Ok(summary) => {
            // Issue #2120: commands run before this update are covered by it.
            session
                .ai
                .commands_since_note_update
                .store(false, std::sync::atomic::Ordering::SeqCst);
            emit_chat_action_result(
                emitter,
                session_id,
                action_id,
                ActionResultPayload::NoteUpdate {
                    summary: summary.clone(),
                },
            );
            record_note_update_for_model(session, target, &new_content, profile_store, persist)
                .await;
            true
        }
        Err(err) => {
            emit_action_error(
                session,
                emitter,
                session_id,
                format!("Notiz konnte nicht aktualisiert werden: {}", err.message),
                None,
                persist,
            )
            .await
        }
    }
}

fn note_update_summary(target: NoteTarget) -> String {
    match target {
        NoteTarget::Server(id) => format!("Notiz für Server {} aktualisiert.", id.0),
        NoteTarget::Group(id) => format!("Notiz für Gruppe {} aktualisiert.", id.0),
    }
}

/// spec-reviewer-Vorgriff (Etappe 4, Spec 0057 §4.2): der reine DB-
/// Schreibpfad aus `execute_note_update` herausgelöst — `execute_note_
/// shrink_request` (Sitzungsende-Kürzungs-Vorschlag) braucht exakt dieselbe
/// Persistenz (`record_revision` + `ProfileStore::record_note_revision`),
/// hat aber KEINE lebende `Session`, an die ein `chat-action-result`-Event
/// oder ein `push_history_scoped`-Aufruf gebunden werden könnte (s. Doc-
/// Kommentar dort) — beide Aufrufer teilen sich deshalb nur diesen
/// gemeinsamen Kern, jeder behält seine eigenen, session-abhängigen bzw.
/// -unabhängigen Nebenwirkungen um den Aufruf herum.
async fn persist_note_revision(
    profile_store: &dyn ProfileStore,
    target: NoteTarget,
    new_content: String,
    editor: NoteEditor,
) -> Result<String, crate::error::CommandError> {
    let revision = ssh_manager_core::profiles::record_revision(target, new_content, editor);
    profile_store
        .record_note_revision(&revision)
        .await
        .map(|()| note_update_summary(target))
        .map_err(crate::error::CommandError::from)
}

/// Spec 0012, Abschnitt 2/3: `GenerateDocument` erzeugt reinen lokalen
/// Inhalt — kein Filter-Engine-Aufruf, kein Bestätigungsdialog, nichts wird
/// automatisch geschrieben. Zählt deshalb auch **nicht** als "ausgeführte
/// Aktion" für die automatische Folgerunde (ADR 0014, `run_chat_turn`s
/// Moduldoc): anders als ein Kommando-Ergebnis gibt es hier kein Ergebnis,
/// über das die KI in einer weiteren Runde noch nachdenken müsste — das
/// Dokument selbst *ist* bereits die vollständige Antwort auf die
/// Nutzeranfrage.
pub(crate) async fn handle_document_generated(
    session: &Session,
    session_id: SessionId,
    title: String,
    content_markdown: String,
    emitter: &dyn EventEmitter,
) {
    let action_id: ActionId = Uuid::new_v4();
    emit_chat_document_generated(
        emitter,
        session_id,
        action_id,
        title,
        content_markdown.clone(),
    );
    // Spec 0057, §1.1, vierter Punkt + Spec 0012, Abschnitt 5: dieselbe
    // Gleichsetzung mit normalem Chat-Text wie unten bei `push_history`—
    // gilt genauso für den Ledger-Eintrag, s. `flush_text_buffer`s
    // identischer Kommentar.
    emit_activity(
        session,
        LedgerSource::Ai,
        LedgerEntryContent::AiMessage {
            text: content_markdown.clone(),
        },
    )
    .await;
    // Spec 0012, Abschnitt 5: "wird als Teil der Assistant-Nachricht in
    // context.history übernommen (wie ein normaler Chat-Text)" — kein
    // Sonderfall gegenüber `flush_text_buffer` oben, derselbe
    // `Role::Assistant`/`MessageContent::Text`.
    push_history(
        session,
        ChatMessage {
            role: Role::Assistant,
            content: MessageContent::Text(content_markdown),
        },
    )
    .await;
}

/// Issue #545: an `ask_user` call. Never executes anything and never goes
/// through filter or confirmation. Texts are redacted first (invariant 11),
/// then validated: a valid question is emitted as `chat-question-asked` and
/// stored as `MessageContent::Question`; an invalid one is returned as plain
/// text (`Some`) for the caller to show and store as ordinary assistant
/// text. The answer arrives later as a normal user message; the backend
/// never injects one.
pub(crate) async fn handle_question_asked(
    session: &Session,
    session_id: SessionId,
    action: AiAction,
    emitter: &dyn EventEmitter,
) -> Option<String> {
    let AiAction::AskUser {
        question,
        options,
        multi_select,
    } = action
    else {
        return None;
    };
    let redactor = session.redactor.as_ref();
    let question = redactor.redact_text(&question);
    let options: Vec<AskUserOption> = options
        .into_iter()
        .map(|o| AskUserOption {
            label: redactor.redact_text(&o.label),
            description: o.description.map(|d| redactor.redact_text(&d)),
        })
        .collect();
    if !validate_ask_user(&question, &options) {
        return Some(ask_user_fallback_text(&question, &options));
    }
    let question_id = Uuid::new_v4();
    emit_chat_question_asked(
        emitter,
        session_id,
        question_id,
        question.clone(),
        options.iter().map(QuestionOptionDto::from).collect(),
        multi_select,
    );
    // Issue #1709: waits until the user's next message in this chat.
    session.begin_question_request(session_id);
    emit_activity(
        session,
        LedgerSource::Ai,
        LedgerEntryContent::AiMessage {
            text: ask_user_fallback_text(&question, &options),
        },
    )
    .await;
    push_history(
        session,
        ChatMessage {
            role: Role::Assistant,
            content: MessageContent::Question {
                question_id,
                question,
                options,
                multi_select,
            },
        },
    )
    .await;
    None
}

/// Spec 0010, Abschnitt 2, Punkt 2 — nahezu wörtlich aus der Spec-Skizze
/// übernommen (dort bereits als "sinngemäß"-Formulierung vorgegeben), daher
/// keine eigene Design-Entscheidung/ADR nötig für den genauen Wortlaut.
/// Wird nur dem für diesen einen Aufruf **geklonten** `SessionContext`
/// hinzugefügt, nie der echten `session.context` — Spec: "kein sichtbarer
/// Chat-Eintrag".
/// Spec 0034, Abschnitt 7, letzter Satz vor den Punkten: reine Textanfrage,
/// kein Tool-Schema — die KI kann in diesem Aufruf keine Aktion vorschlagen.
const TITLE_GENERATION_INSTRUCTION_DE: &str = "Fasse den Zweck dieser Unterhaltung bisher \
     in 2-4 Worten zusammen, als kurzer Titel zum Wiedererkennen. \
     Antworte NUR mit dem Titel selbst — keine Anführungszeichen, keine Erklärung, kein \
     Satzzeichen am Ende.";

/// Issue #330: englische Fassung (für `en` und, mit Antwortsprach-Anweisung,
/// jede andere UI-Sprache).
const TITLE_GENERATION_INSTRUCTION_EN: &str = "Summarize the purpose of this conversation \
     so far in 2-4 words, as a short title for recognition. Reply \
     ONLY with the title itself — no quotation marks, no explanation, no punctuation at \
     the end.";

/// Titel-Instruktion in der Prompt-Sprache der Sitzung (Issue #330).
fn title_generation_instruction(language: PromptLanguage) -> String {
    match language {
        PromptLanguage::De => TITLE_GENERATION_INSTRUCTION_DE.to_string(),
        _ => with_response_language(TITLE_GENERATION_INSTRUCTION_EN, language),
    }
}

/// Spec 0034, Abschnitt 7, letzter Punkt vor "`rename_chat_session`":
/// defensive Obergrenze für den von der KI gelieferten Titel-Text — ein
/// Provider, der die Instruktion ignoriert und einen ganzen Absatz
/// zurückgibt, darf keinen unbrauchbar langen "Titel" erzeugen.
const MAX_GENERATED_TITLE_LENGTH: usize = 60;

/// Issue #551: why the AI title attempt produced no usable title. Only the
/// kind is logged, never content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TitleFailure {
    Error,
    Truncated,
    Empty,
    RedactedOnly,
    /// Issue #562: sealing of extension parts failed; no request was made.
    SealFailed,
}

impl TitleFailure {
    fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Truncated => "truncated",
            Self::Empty => "empty",
            Self::RedactedOnly => "redacted-only",
            Self::SealFailed => "seal-failed",
        }
    }
}

/// Issue #551: title generation right after the first finished AI answer of
/// a persisted session (Spec 0034, section 7). One attempt per session;
/// no-op if the session already has a title. Runs inside the chat turn
/// after the answer was emitted, so it never overlaps a chat request on the
/// same provider.
#[tracing::instrument(skip_all)]
pub async fn generate_session_title_after_first_answer(
    session: &Session,
    session_id: SessionId,
    emitter: &dyn EventEmitter,
) {
    let Some(chat_session_id) = *session.persistence.chat_session_id.lock().await else {
        return;
    };
    if session.persistence.chat_session_store.is_none()
        || !session.persistence.title_attempts.claim(chat_session_id)
    {
        return;
    }
    ensure_session_title(session, session_id, emitter).await;
}

/// Spec 0034, Abschnitt 7: Sicherheitsnetz beim Verbindungsende bzw. bei
/// „Neuer Chat" — hat die Sitzung dann noch keinen Titel (z. B. erster Turn
/// nie beendet), läuft dieselbe Logik „KI-Titel, sonst Ersatztitel" einmal.
/// Kein-op, wenn diese Sitzung gar nicht persistiert ist (`chat_session_store`/
/// `chat_session_id` beide `Some` nötig, s. `Session`-Doc-Kommentar).
#[tracing::instrument(skip_all)]
pub async fn generate_session_title_on_disconnect(
    session: &Session,
    session_id: SessionId,
    emitter: &dyn EventEmitter,
) {
    ensure_session_title(session, session_id, emitter).await;
}

/// "AI title, else fallback from the first user message" — see Issue #551.
/// Every write goes through `set_title_if_absent`, so a manual title wins.
#[expect(clippy::cognitive_complexity, reason = "split planned")]
async fn ensure_session_title(
    session: &Session,
    session_id: SessionId,
    emitter: &dyn EventEmitter,
) {
    let Some(store) = &session.persistence.chat_session_store else {
        return;
    };
    let Some(chat_session_id) = *session.persistence.chat_session_id.lock().await else {
        return;
    };

    let first_in_memory = first_user_text(&session.ai.context.lock().await.history);
    let first_stored = match store.first_user_message_text(chat_session_id).await {
        Ok(text) => text,
        Err(err) => {
            tracing::warn!(error = %err, "chat session auto-titling: reading first message failed");
            None
        }
    };
    let Some(first_message) = first_stored.or(first_in_memory) else {
        return;
    };

    match store.has_title(chat_session_id).await {
        Ok(true) => return,
        Ok(false) => {}
        Err(err) => {
            tracing::warn!(error = %err, "chat session auto-titling: title check failed");
            return;
        }
    }

    let title = match request_ai_title(session, session_id, emitter).await {
        Ok(title) => title,
        Err(reason) => {
            tracing::warn!(
                reason = reason.as_str(),
                "AI session title unavailable; using the first user message as fallback"
            );
            let Some(title) =
                fallback_title_from_message(&first_message, session.redactor.as_ref())
            else {
                return;
            };
            title
        }
    };
    if let Err(err) = store.set_title_if_absent(chat_session_id, &title).await {
        tracing::warn!(error = %err, "chat session auto-titling failed");
    }
}

/// Issue #551 (Spec 0034, section 7): once at app start, every untitled
/// session with a stored user message gets a title from that message
/// (redact, collapse whitespace, truncate; no AI call). Idempotent: titled
/// sessions are never touched (`set_title_if_absent`). Best-effort: errors
/// are logged without content.
pub async fn backfill_missing_chat_titles(store: &persistence_sqlite::SqliteChatSessionStore) {
    let sessions = match store.untitled_sessions_with_first_user_message().await {
        Ok(sessions) => sessions,
        Err(err) => {
            tracing::warn!(error = %err, "chat title backfill: listing untitled sessions failed");
            return;
        }
    };
    let redactor = ssh_manager_core::ai::DefaultOutputRedactor::new();
    for (id, text) in sessions {
        let Some(title) = fallback_title_from_message(&text, &redactor) else {
            continue;
        };
        if let Err(err) = store.set_title_if_absent(id, &title).await {
            tracing::warn!(error = %err, "chat title backfill: writing a title failed");
        }
    }
}

fn first_user_text(history: &[ChatMessage]) -> Option<String> {
    history.iter().find_map(|m| match (&m.role, &m.content) {
        (Role::User, MessageContent::Text(t)) => Some(t.clone()),
        _ => None,
    })
}

/// One side call asking the AI for a short title; the result is already
/// redacted and truncated (`sanitize_generated_title`).
async fn request_ai_title(
    session: &Session,
    session_id: SessionId,
    emitter: &dyn EventEmitter,
) -> Result<String, TitleFailure> {
    let mut request_context = session.ai.context.lock().await.clone();
    // s. identischer Kommentar in `run_one_round` — geklont, um den
    // `MutexGuard` nicht über den potenziell langen `compact_for_send`-
    // Aufruf hinweg zu halten.
    let system_context_parts = session.ai.system_context_parts.lock().await.clone();
    request_context = crate::compaction::compact_for_send(
        session,
        session_id,
        emitter,
        request_context,
        &system_context_parts,
        session.ai.model_context_window_tokens,
    )
    .await;
    // Spec 0040, Abschnitt 5: s. Kommentar an der anderen `send()`-Stelle in `run_one_round`.
    request_context.history.push(ChatMessage {
        role: Role::User,
        content: MessageContent::Text(title_generation_instruction(system_context_parts.language)),
    });
    // Kein Tool-Schema anbieten (Spec 0034, Abschnitt 7: "hier aber ohne
    // Tool-Schema, reine Textanfrage").
    request_context.available_actions = Vec::new();
    // Spec 0065, Teil 1: Nebenaufruf — s. `SIDE_CALL_MAX_TOKENS`-Kommentar;
    // ausdrücklich überschrieben, sonst würde die Anfrage den vollen
    // Haupt-Chat-Default erben.
    request_context.max_tokens_hint = Some(SIDE_CALL_MAX_TOKENS);
    // Issue #562/#833: seal last; a sealing failure means no title request.
    let request_context = seal_for_title(session, session_id, request_context)
        .await
        .map_err(|_| TitleFailure::SealFailed)?;

    wait_for_ai_request_slot(session).await;
    wait_for_rate_limit_budget(
        &session.ai.provider_budget,
        crate::compaction::estimate_request_tokens(request_context.as_session_context()),
        emitter,
        session_id,
    )
    .await;
    let usage_purpose = request_context.purpose();
    let (text_buffer, end) = collect_session_side_call_text(session, request_context, |u| {
        session.report_ai_usage(usage_purpose.into(), u)
    })
    .await;
    // Refused/error and a truncated title (Spec 0065, Teil 2) count as failed;
    // a plain stream end is a success.
    match end {
        SideCallEnd::Done | SideCallEnd::StreamEnded => {}
        SideCallEnd::Error(_) | SideCallEnd::Refused => return Err(TitleFailure::Error),
        SideCallEnd::Truncated => return Err(TitleFailure::Truncated),
    }
    let redacted = session.redactor.redact_text(&text_buffer);
    let trimmed = redacted.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        return Err(TitleFailure::Empty);
    }
    sanitize_generated_title(&text_buffer, session.redactor.as_ref())
        .ok_or(TitleFailure::RedactedOnly)
}

/// Issue #551: fallback title from the first user message — redact first,
/// then collapse whitespace, then truncate to [`MAX_GENERATED_TITLE_LENGTH`]
/// characters (same order and placeholder-only rule as
/// [`sanitize_generated_title`], Spec 0096, A1). `None` if nothing usable
/// remains.
pub fn fallback_title_from_message(raw: &str, redactor: &dyn OutputRedactor) -> Option<String> {
    let redacted = redactor.redact_text(raw);
    let collapsed = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty()
        || collapsed
            .replace(REDACTED_PLACEHOLDER, "")
            .trim()
            .is_empty()
    {
        return None;
    }
    Some(collapsed.chars().take(MAX_GENERATED_TITLE_LENGTH).collect())
}

/// Schwärzt den von der KI gelieferten Text, trimmt Whitespace und ein ggf.
/// trotz Instruktion hinzugefügtes umschließendes Anführungszeichen-Paar,
/// kürzt defensiv auf [`MAX_GENERATED_TITLE_LENGTH`] Zeichen, und liefert
/// `None` für einen (nach dem Trimmen) leeren Text — kein leerer/
/// bedeutungsloser Titel wird gespeichert.
///
/// Spec 0096, A1: Der Titel ist eine der wenigen **Klartext**-Spalten
/// (`chat_sessions.title`, s. Spec §1) mit von der KI abgeleitetem Inhalt.
/// Der Chatverlauf selbst ist verschlüsselt; der Titel ist es nicht. Die KI
/// bekommt zwar nur die per `reapply_redaction_for_send` redigierte Historie
/// zu sehen, kann darin aber ein Geheimnis finden, das der Redactor beim
/// Senden nicht erkannt hat, oder es aus dem Zusammenhang rekonstruieren —
/// deshalb läuft **ihre Antwort** hier noch einmal durch denselben Redactor,
/// bevor irgendetwas gespeichert wird.
///
/// **Reihenfolge ist sicherheitsrelevant (Spec 0096, A1, Test T6):** erst
/// schwärzen, dann kürzen. Andersherum könnte das Kürzen auf 60 Zeichen ein
/// Muster mitten im Wert durchschneiden — der Redactor sähe danach nur noch
/// ein Bruchstück wie `password=Gehei`, erkennte es je nach Regel nicht mehr
/// als Treffer, und der Rest des Geheimnisses stünde im Klartext im Titel.
/// Nach dem Schwärzen kann das Kürzen höchstens noch den Platzhalter selbst
/// anschneiden (`…[RED`), nie einen Geheimnis-Rest.
///
/// Bleiben nach dem Schwärzen nur noch Platzhalter und Leerraum übrig, war
/// der ganze Titel ein Geheimnis — dann wird gar kein Titel gespeichert
/// (Spec 0096, A1, letzter Satz; Test T2), genau wie bei leerem Text. Ein
/// Titel `[REDACTED]` wäre für den Nutzer ohnehin wertlos.
fn sanitize_generated_title(raw: &str, redactor: &dyn OutputRedactor) -> Option<String> {
    let redacted = redactor.redact_text(raw);
    let trimmed = redacted.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        return None;
    }
    // Die Prüfung läuft bewusst auf dem UNGEKÜRZTEN Text: ein durch das
    // Kürzen angeschnittener Platzhalter (`[RED`) würde hier sonst nicht
    // mehr als Platzhalter erkannt.
    if trimmed.replace(REDACTED_PLACEHOLDER, "").trim().is_empty() {
        return None;
    }
    Some(trimmed.chars().take(MAX_GENERATED_TITLE_LENGTH).collect())
}

const DISCONNECT_COMPLETION_INSTRUCTION_DE: &str = "Die Sitzung wird jetzt beendet. Gibt es aus \
     dieser Sitzung dauerhafte Fakten, die neu sind oder sich geändert haben und für künftige \
     Sitzungen an diesem Server als Notiz festgehalten werden sollten? Schlage eine \
     Notiz-Aktualisierung nur bei echtem Mehrwert vor — nie für bloße Ereignisse und ohne \
     Wiederholung bereits bestehender Notizinhalte. Format und Regeln der Notiz:";

/// Issue #330: englische Fassung, s. [`TITLE_GENERATION_INSTRUCTION_EN`].
const DISCONNECT_COMPLETION_INSTRUCTION_EN: &str = "The session is ending now. Are there \
     durable facts from this session, new or changed, that should be recorded as a note for \
     future sessions on this server? Propose a note update only if it adds real value — never \
     for events alone and without repeating existing note content. Format and rules of the \
     note:";

/// Abschluss-Instruktion in der Prompt-Sprache der Sitzung (Issue #330, #359:
/// samt Notiz-Format; #2121: und Änderungsregeln).
fn disconnect_completion_instruction(language: PromptLanguage) -> String {
    match language {
        PromptLanguage::De => format!(
            "{DISCONNECT_COMPLETION_INSTRUCTION_DE}\n{}\n{}",
            note_format(language),
            note_update_rules(language)
        ),
        _ => with_response_language(
            &format!(
                "{DISCONNECT_COMPLETION_INSTRUCTION_EN}\n{}\n{}",
                note_format(language),
                note_update_rules(language)
            ),
            language,
        ),
    }
}

/// Issue #2120: whether a note proposal changes nothing. The local
/// pseudo-server has no row; its note comes with the options. A proposal that
/// only echoes a note containing a redactable value comes back redacted, so
/// the redacted stored text counts as the same note.
fn proposal_equals_stored_note(
    session: &Session,
    options: &DisconnectNoteSuggestion,
    target: &NoteTargetSelector,
    previewed_note: Option<&str>,
    redacted_proposed: &str,
) -> bool {
    let stored = match (&options.local_notes, target) {
        (Some(local), NoteTargetSelector::CurrentServer) => local.notes.as_deref(),
        _ => previewed_note,
    };
    stored.is_some_and(|stored| {
        stored == redacted_proposed || session.redactor.redact_text(stored) == redacted_proposed
    })
}

/// Spec 0010: nach `disconnect()` aufgerufen (`app_shell::commands::disconnect`,
/// als eigener `tokio::spawn`-Task — läuft nicht blockierend für den
/// eigentlichen Trennvorgang, der zu diesem Zeitpunkt bereits abgeschlossen
/// ist). `session` ist zu diesem Zeitpunkt bereits aus `AppState.sessions`
/// entfernt, aber über den `Arc`, den `disconnect()` vor dem Entfernen
/// geklont hat, weiterhin gültig — `SshTransport`/Terminal werden hier
/// nicht mehr angefasst, nur `session.context`/`session.ai_provider`.
///
/// Issue #2120: `false` without a request if `options` forbid it (MCP
/// session, switch off), if no command ran since the session started or
/// since the last applied note update, and if the stored note cannot be
/// loaded. After the request it is also `false` if the proposal equals the
/// stored note.
///
/// Rückgabewert (Etappe 4, Spec 0057 §4.2, Zusammenspiel-Design — s.
/// `should_suggest_note_shrink`-Doc-Kommentar): `true` genau dann, wenn
/// tatsächlich ein `note-update-suggested`-Vorschlag emittiert wurde
/// (unabhängig davon, ob der Nutzer ihn später annimmt/ablehnt/den Dialog
/// ignoriert) — `commands::disconnect` nutzt das, um den neuen
/// Kürzungs-Vorschlag NUR zu zeigen, wenn dieser hier gerade KEINEN
/// Update-Vorschlag gemacht hat (nie zwei konkurrierende Notiz-Dialoge am
/// selben Verbindungsende).
#[expect(
    clippy::too_many_lines,
    reason = "one linear flow: gate, request, proposal, confirmation"
)]
#[tracing::instrument(skip_all, fields(session_id = %session_id))]
pub async fn suggest_note_update_on_disconnect(
    session: &Session,
    session_id: SessionId,
    emitter: &dyn EventEmitter,
    profile_store: &dyn ProfileStore,
    action_confirmations: &ConfirmationRegistry<ActionId, ActionUserDecision>,
    options: &DisconnectNoteSuggestion,
) -> bool {
    if !disconnect_request_allowed(session, profile_store, options).await {
        return false;
    }

    let mut request_context = session.ai.context.lock().await.clone();
    // s. identischer Kommentar in `run_one_round` — geklont statt den
    // `MutexGuard` über den potenziell langen `compact_for_send`-Aufruf
    // hinweg zu halten.
    let system_context_parts = session.ai.system_context_parts.lock().await.clone();
    let uncompacted_system_context = request_context.system_context.clone();
    // Spec 0057, §3 / Spec 0040, Abschnitt 5: "vor jedem
    // `AiProvider::send()`-Aufruf" — s. Kommentar an der anderen
    // `send()`-Stelle in `run_one_round`.
    request_context = crate::compaction::compact_for_send(
        session,
        session_id,
        emitter,
        request_context,
        &system_context_parts,
        session.ai.model_context_window_tokens,
    )
    .await;
    // Spec 0057, §3.2/§4.1: compaction can shorten the note in the system
    // prompt, but this request asks for a COMPLETE replacement note, so a
    // proposal built on the shortened text could drop content (a shrink
    // belongs to the user-driven dialog of §4.2). Skip this rare request.
    if request_context.system_context != uncompacted_system_context {
        tracing::info!(
            "skipping note-update suggestion on disconnect: context compaction shortened the \
             note for this request, a proposal based on it could drop content"
        );
        return false;
    }
    // Issue #564: same redaction-and-sealing entry point as chat turns,
    // compaction and the title request; a sealing failure means no request
    // and no proposal.
    request_context.history.push(ChatMessage {
        role: Role::User,
        content: MessageContent::Text(disconnect_completion_instruction(
            system_context_parts.language,
        )),
    });
    // Spec 0010, Abschnitt 2, Punkt 3: keine `SuggestCommand`-Schemas
    // anbieten — die KI kann in diesem Aufruf gar nicht erst ein Kommando
    // vorschlagen.
    request_context.available_actions = vec![match system_context_parts.language {
        PromptLanguage::De => ActionSchema::propose_server_note_update(),
        _ => ActionSchema::propose_server_note_update_en(),
    }];
    // Spec 0065, Teil 1: Nebenaufruf — s. `SIDE_CALL_MAX_TOKENS`-Kommentar
    // (analog zur Auto-Titel-Stelle oben).
    request_context.max_tokens_hint = Some(SIDE_CALL_MAX_TOKENS);
    // Issue #564/#833: seal last; a sealing failure means no request.
    let Ok(request_context) = seal_for_note(session, session_id, request_context).await else {
        tracing::info!("skipping note-update suggestion on disconnect: sealing failed");
        return false;
    };

    wait_for_ai_request_slot(session).await;
    wait_for_rate_limit_budget(
        &session.ai.provider_budget,
        crate::compaction::estimate_request_tokens(request_context.as_session_context()),
        emitter,
        session_id,
    )
    .await;
    let usage_purpose = request_context.purpose();
    let mut stream = session.ai.provider.send(request_context);
    let mut proposed: Option<AiAction> = None;
    while let Some(event) = stream.next().await {
        match event {
            AiEvent::ActionProposed(action) => {
                // Defensiv: `available_actions` lässt der KI gar keine
                // andere Wahl, aber ein Mock/fehlerhafter Provider könnte
                // trotzdem etwas anderes liefern — dann zählt das wie "kein
                // Vorschlag" (Spec Abschnitt 2, Punkt 4), statt eine
                // `AiAction`, die wir gar nicht ausführen könnten,
                // weiterzureichen.
                // Spec 0010, Abschnitt 3: nur die Notiz des Servers selbst —
                // ein Gruppen-Ziel zählt ebenfalls als "kein Vorschlag".
                if matches!(
                    action,
                    AiAction::ProposeNoteUpdate {
                        target: NoteTargetSelector::CurrentServer,
                        ..
                    }
                ) {
                    proposed = Some(action);
                }
                break;
            }
            // Spec Abschnitt 2, Punkt 4: kein `ActionProposed` oder ein
            // Fehler -> kommentarlos beenden, kein `chat-error`. Der
            // Nutzer hat den Screen evtl. längst verlassen — eine
            // Fehlermeldung für ein rein optionales Extra wäre hier
            // aufdringlicher als hilfreich.
            // Spec 0065, Teil 2: dieser Nebenaufruf zeigt keinen „Weiter"-
            // Hinweis an (kein sichtbarer Chat-Turn) — ein abgeschnittener
            // Vorschlag ist hier gleichbedeutend mit "kein Vorschlag".
            AiEvent::Done | AiEvent::Error(_) | AiEvent::TextTruncated | AiEvent::Refused => break,
            // Issue #610: passive report. The stop conditions above are
            // unchanged: usage that arrives after the loop stopped (e.g.
            // behind `ActionProposed`) is not reported and never awaited.
            AiEvent::RequestUsage(usage) => {
                session.report_ai_usage(usage_purpose.into(), usage).await;
            }
            // Issue #1639: nobody can answer in a side call.
            AiEvent::ConfirmationRequested(r) => session.refuse_provider_confirmation(&r),
            // Issue #162: Nebenaufruf ohne Web-Werkzeuge; defensiv ignoriert.
            AiEvent::TextDelta(_)
            | AiEvent::WebActivity(_)
            | AiEvent::ProviderActivity(_)
            | AiEvent::WebContentIngested
            | AiEvent::Usage { .. }
            | AiEvent::Retrying { .. }
            | AiEvent::InvalidToolCall { .. } => {}
        }
    }

    let Some(proposed) = proposed else {
        return false;
    };
    // Spec 0096, A2: der zweite der drei KI-Wege — geschwärzt, BEVOR der
    // Vorschlag den Nutzer erreicht (`emit_note_update_suggested` unten).
    // Angezeigt und gespeichert wird ab hier dieselbe geschwärzte Fassung:
    // `new_content` wird aus `proposed_action` zurückgelesen, statt die
    // ungeschwärzte Fassung weiterzureichen.
    let Some(proposed_action) = redact_note_proposal(proposed, session.redactor.as_ref()) else {
        // No visible chat to report to (Spec 0010, Abschnitt 2, Punkt 4); it
        // counts as "no proposal" so the shrink suggestion may still run.
        tracing::info!(
            "skipping note-update suggestion on disconnect: the proposal was fully redacted"
        );
        return false;
    };
    let AiAction::ProposeNoteUpdate {
        target,
        new_content,
    } = proposed_action.clone()
    else {
        // `redact_note_proposal` reicht andere Aktionstypen unverändert
        // durch; oben ist aber bereits auf `ProposeNoteUpdate` gefiltert.
        return false;
    };

    let action_id: ActionId = Uuid::new_v4();
    // Spec 0019, Abschnitt 3 / Spec 0023, Abschnitt 3: dieselbe Diff-/
    // Ziel-Grundlage wie beim regulären In-Chat-Vorschlag
    // (`handle_action_proposed`) — hier besonders wichtig, da diese
    // Benachrichtigung bewusst app-weit statt tab-gebunden ist (Spec 0010,
    // Abschnitt 2, Punkt 6) und der Nutzer beim Empfang ggf. einen ganz
    // anderen Server/Tab offen hat.
    let (previous_note_content, target_name) =
        note_target_preview_for_action(&proposed_action, session, profile_store).await;
    let is_unchanged = proposal_equals_stored_note(
        session,
        options,
        &target,
        previous_note_content.as_deref(),
        &new_content,
    );
    if is_unchanged {
        tracing::info!(
            "skipping note-update suggestion on disconnect: the proposal equals the stored note"
        );
        return false;
    }
    // Issue #2110: the stored note the suggestion is shown against.
    let reviewed = read_note_base(target, session, profile_store).await;
    emit_note_update_suggested(
        emitter,
        session_id,
        action_id,
        proposed_action,
        previous_note_content,
        target_name,
        // Issue #94: nur der Kürzungspfad kann eine abgeschnittene
        // Zusammenfassung liefern.
        false,
    );

    // Issue #107 (Spec 0088, A1): Registrieren über den drop-basierten
    // Guard — der Registry-Eintrag fällt auf jedem Ausgang weg, auch wenn
    // dieser Future fallen gelassen wird. Bewusst ohne Tab-Indikator
    // (`Session::pending_action`): diese Benachrichtigung ist app-weit.
    let pending = RegisteredConfirmation::register(action_confirmations, action_id);
    // Issue #1709: app-wide, so no tab; ends with the registry cleanup.
    let (wait_outcome, _registry_cleanup) = pending
        .wait_for_decision(PENDING_ACTION_CONFIRM_TIMEOUT, session.begin_note_request())
        .await;
    let user_decision = match wait_outcome {
        Ok(Ok(decision)) => decision,
        Ok(Err(_)) => {
            // Sender gedroppt (z. B. App wurde beendet, bevor der Nutzer
            // reagiert hat) — kein Absturz, einfach nichts weiter tun. Der
            // Vorschlag wurde trotzdem emittiert (s. Rückgabewert-Doc oben).
            return true;
        }
        Err(_elapsed) => {
            // Spec 0046, Fund 4 — s. identischer Kommentar in
            // `handle_action_proposed`. Den Registry-Eintrag räumt
            // `_registry_cleanup` beim Fallen ab.
            tracing::warn!(
                ?action_id,
                timeout_secs = PENDING_ACTION_CONFIRM_TIMEOUT.as_secs(),
                "pending note-update confirmation timed out without a response, treating as denied"
            );
            emit_note_update_expired(emitter, action_id);
            ActionUserDecision::Deny
        }
    };

    // Spec 0010, Abschnitt 2, Punkt 5: "identischer Ablauf wie bei einem
    // regulären Notiz-Vorschlag" — ruft dieselbe Funktion wie der reguläre
    // In-Chat-Pfad auf, keine Sonderbehandlung. `EditThenApprove` macht für
    // `ProposeNoteUpdate` schon im regulären Pfad keinen Sinn (kein
    // Editierfeld im Frontend dafür, s. `handle_user_decision`); trifft es
    // trotzdem ein, wird der Vorschlag unverändert übernommen — exakt wie
    // dort.
    match user_decision {
        ActionUserDecision::Deny | ActionUserDecision::DenyReconnect => {}
        ActionUserDecision::Approve | ActionUserDecision::EditThenApprove { .. } => {
            execute_note_update(
                session,
                session_id,
                action_id,
                target,
                new_content,
                emitter,
                profile_store,
                true,
                &reviewed,
            )
            .await;
        }
    }
    true
}

/// Spec 0057, §4.2 (Etappe 4), Zusammenspiel-Design mit `suggest_note_
/// update_on_disconnect` (Aufgabenstellung, Abschnitt 4 — "sie dürfen sich
/// nicht widersprechen oder den Nutzer mit zwei konkurrierenden
/// Notiz-Dialogen überfallen"): **klare Priorität statt eines kombinierten
/// KI-Aufrufs.** Der Update-Vorschlag geht vor — er fasst frisches
/// Sitzungswissen ein, das sonst verloren ginge, während der
/// Kürzungs-Vorschlag rein evergreen ist (eine große Notiz bleibt groß,
/// bis sie gekürzt wird). Hat `suggest_note_update_on_disconnect` bereits
/// einen Vorschlag gemacht (Rückgabewert `true`), wird der
/// Kürzungs-Vorschlag für DIESES Verbindungsende komplett übersprungen —
/// nicht nur verzögert oder in denselben Dialog gequetscht: **nie zwei
/// Notiz-Dialoge gleichzeitig oder auch nur kurz hintereinander** für
/// dasselbe Verbindungsende. Bleibt die Notiz danach weiterhin groß (der
/// Update-Vorschlag ändert sie ja nur bei Zustimmung, und selbst dann
/// potenziell nicht klein genug), taucht der Kürzungs-Vorschlag beim
/// NÄCHSTEN Verbindungsende ganz regulär wieder auf — nichts geht
/// dauerhaft verloren, es ist reine zeitliche Entflechtung.
///
/// Eine kombinierte KI-Anfrage ("aktualisiere UND kürze in einem Aufruf")
/// wurde bewusst verworfen: §4.2 verlangt explizit, dass der
/// Zusammenfassungs-Aufruf NUR nach einem eigenen, expliziten "Ja,
/// zusammenfassen" läuft, nie automatisch — eine Verschmelzung mit dem
/// (automatischen) Update-Vorschlag hätte genau das verletzt.
///
/// Issue #2120: an MCP session never gets the hint either.
pub fn should_suggest_note_shrink(
    note_update_was_suggested: bool,
    options: &DisconnectNoteSuggestion,
) -> bool {
    !note_update_was_suggested && options.allows_shrink_hint()
}

/// Schwellwert für "die gespeicherte Notiz ist groß genug für den
/// Kürzungs-Vorschlag" (Spec 0057, §4.2: "Ist die Notiz groß (Schwellwert)
/// … Nur bei großer Notiz — bei normalen Notizen kein Dialog"). Schwelle in
/// Unicode-Skalarwerten (Zeichen, nicht Byte), bewusst deutlich über der
/// Zusammenfassungs-Obergrenze [`NOTE_SHRINK_MAX_BYTES`] (4_000 Byte), damit
/// normal genutzte Notizen (typischerweise wenige hundert Zeichen) nicht
/// auslösen.
///
/// `pub(crate)` statt privat (spec 0058, Teil 1/Etappe 5): derselbe
/// Schwellwert entscheidet jetzt auch über den proaktiven Hinweis im
/// Notiz-Editor (`commands::large_note_dialog_threshold_chars`, von dort ans
/// Frontend gereicht) — eine Quelle der Wahrheit statt einer zweiten,
/// hartkodierten Zahl im Frontend.
pub const LARGE_NOTE_DIALOG_THRESHOLD_CHARS: usize = 10_000;

/// Spec 0057, §4.2 (Etappe 4): beim Verbindungsende geprüft, im selben
/// Hintergrund-Task wie `suggest_note_update_on_disconnect`
/// (`commands::disconnect`) und NUR aufgerufen, wenn jene Funktion keinen
/// Vorschlag gemacht hat (s. `should_suggest_note_shrink`-Doc-Kommentar).
///
/// Anders als `suggest_note_update_on_disconnect`: **kein KI-Aufruf hier**
/// — nur eine billige Größenprüfung der GESPEICHERTEN Server-Notiz (Spec
/// 0057 §4.2, wörtlich "Notiz für diesen Server", immer Server-Scope, nie
/// Gruppe — anders als `ProposeNoteUpdate`, das auch `CurrentServerGroup`
/// kennt). Der eigentliche KI-Aufruf passiert erst nach explizitem "Ja,
/// zusammenfassen" (`commands::request_note_shrink` →
/// `execute_note_shrink_request`) — kein automatischer
/// Zusammenfassungsversuch ohne Nutzer-Anstoß, wie §4.2 es verlangt.
///
/// **Bewusst rein synchron und ohne `ProfileStore`/`Session`/`AppHandle`**
/// (spec-0058-Fund, Teil 2 — Etappe-4-Review hatte offen gelassen, ob der
/// lokale Pseudo-Server je eine Notiz-Größenprüfung durchläuft): die
/// GESPEICHERTE Notiz eines Servers aufzulösen unterscheidet sich für den
/// lokalen Pseudo-Server (kein `servers`-Zeile, `local_server::
/// synthetic_server` + `tauri::AppHandle` nötig, s. dortige Moduldoc) von
/// jedem echten Server (`profile_store.get_server`) — diese Datei bleibt
/// laut eigenem Moduldoc-Kommentar bewusst Tauri-unabhängig (kein
/// `tauri::AppHandle` direkt). Die Auflösung passiert deshalb VOR diesem
/// Aufruf in `commands::disconnect` (derselbe `is_local`-Verzweigungs-
/// Idiom wie `commands::build_session_system_context`) — diese Funktion
/// bekommt Name/Notiz bereits aufgelöst und prüft nur noch die Schwelle.
/// Ergebnis: der Dialog funktioniert jetzt für JEDEN Server gleich,
/// einschließlich des lokalen Pseudo-Servers (der sehr wohl eine Notiz
/// haben kann, s. `local_server::synthetic_server`).
pub fn suggest_note_shrink_on_disconnect(
    emitter: &dyn EventEmitter,
    server_id: ServerId,
    server_name: String,
    note_text: &str,
) {
    if note_text.chars().count() < LARGE_NOTE_DIALOG_THRESHOLD_CHARS {
        return;
    }
    emit_note_shrink_suggested(emitter, server_id, server_name);
}

/// Spec 0040, Abschnitt 6: "In Notiz übernehmen" — eine UI-Aktion auf einer
/// Chat-/Ergebnis-Zeile, die den bestehenden `ProposeNoteUpdate`-Ablauf
/// (Spec 0003, Abschnitt 5.2) mit deren Inhalt vorbefüllt, statt auf einen
/// KI-Vorschlag zu warten. **Kein neuer Persistenz-/Bestätigungsmechanismus**
/// — ruft `handle_action_proposed` exakt wie ein regulärer, von der KI
/// selbst vorgeschlagener `ProposeNoteUpdate` auf (`ActionOrigin::Internal`,
/// also inkl. normaler Persistenz und desselben `chat-action-proposed`/
/// `NoteDiffPreview`-UI-Pfads, den `ChatPanel.tsx` bereits rendert).
///
/// Ziel ist immer der aktuelle Server (`NoteTargetSelector::CurrentServer`)
/// — dieselbe Server-Session, deren Chat die Zeile enthält; eine
/// Gruppen-Auswahl bietet die UI hier bewusst nicht an (Scope-Reduktion,
/// s. ADR zu Spec 0040). `new_content` ist der bestehende Notizinhalt plus
/// den übernommenen Zeileninhalt angehängt (Spec: "vollständiger neuer
/// Text, nicht nur ein Diff", s. `AiAction::ProposeNoteUpdate`-Doc) — die
/// Diff-Vorschau im bestehenden Dialog zeigt dem Nutzer genau diese
/// Ergänzung, bevor er bestätigt.
pub async fn propose_note_from_chat_content(
    session: &Session,
    session_id: SessionId,
    content: String,
    emitter: &dyn EventEmitter,
    profile_store: &dyn ProfileStore,
    action_confirmations: &ConfirmationRegistry<ActionId, ActionUserDecision>,
) -> bool {
    let target = NoteTargetSelector::CurrentServer;
    let (previous_note_content, _) = note_target_preview_for_action(
        &AiAction::ProposeNoteUpdate {
            target,
            new_content: String::new(),
        },
        session,
        profile_store,
    )
    .await;
    let new_content = match previous_note_content {
        Some(existing) if !existing.trim().is_empty() => format!("{existing}\n\n{content}"),
        _ => content,
    };
    handle_action_proposed(
        session,
        session_id,
        AiAction::ProposeNoteUpdate {
            target,
            new_content,
        },
        emitter,
        &NoApprovalObserver,
        profile_store,
        action_confirmations,
        ActionOrigin::Internal,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .await
}
