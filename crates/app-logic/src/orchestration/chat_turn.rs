//! Kernschleife eines Chat-Turns (Spec 0007, Abschnitt 6) — s. Moduldoc in
//! `orchestration.rs` für den vollständigen Kontext.

use futures::StreamExt;

use ssh_manager_core::ai::{
    AiError, AiEvent, ChatMessage, ChatRound, InvalidToolCallReason, MessageContent,
    OutputRedactor, RedactedContext, RejectionReason, Role, SessionContext,
};
use ssh_manager_core::audit::{LedgerEntryContent, LedgerSource};
use ssh_manager_core::profiles::{AiAction, ProfileStore};

use crate::confirmation::ConfirmationRegistry;
use crate::dto::{ActionOrigin, ActionUserDecision};
use crate::events::{
    emit_chat_auto_continuation_limit_reached, emit_chat_auto_continuation_started,
    emit_chat_error, emit_chat_queued_messages_sent, emit_chat_response_cancelled,
    emit_chat_response_empty, emit_chat_response_refused, emit_chat_response_truncated,
    emit_chat_text_delta, emit_chat_web_research_unavailable, EventEmitter,
};
use crate::session::Session;
use crate::state::{ActionId, SessionId};

pub(super) use self::activity_funnel::emit_activity_event;
use super::action_exec::handle_action_proposed;
// Reached by the test modules through `use super::*`.
#[cfg(test)]
use super::action_exec::NoApprovalObserver;
use super::notes::handle_document_generated;

mod activity_funnel;
mod request_trace;
pub(crate) use self::request_trace::TOTAL_REQUEST_DEADLINE;
use self::request_trace::{RequestTrace, UserApproval};
mod activity_redaction;

// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod test_events;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_compaction;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_summary_fence;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_continuation;
#[cfg(test)]
mod tests_extension_content;
#[cfg(test)]
mod tests_rounds;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_user_decision_reset;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_question;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_invalid_tool_call;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_provider_notices;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_web;
#[cfg(test)]
mod tests_web_research_rejected;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_request_deadline;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_usage;
// Issue #833: every request is redacted by `RedactedContext::seal`.
#[cfg(test)]
mod tests_redacted_send;
// Issue #1638: every request carries its purpose and the saved chat id.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_request_meta;
// Issue #2047: compaction keeps the note snapshot in step with the system text.
#[cfg(test)]
mod tests_note_snapshot;

/// Safety cap against an AI that proposes another action in every follow-up
/// round, which is then executed/rejected/blocked again; without it
/// `run_chat_turn` could run forever (Spec 0021, section 4: fixed at 10, not
/// configurable). It bounds the rounds since the last user involvement: the counter
/// lives in the `loop` of [`run_chat_turn`], starts at zero with every call
/// (= every new user message), and is reset by a confirmation decision of the
/// user and by queued user messages injected before a round.
///
/// Every one of the four outcomes counts as a round, not only executed
/// actions (see the module doc). A rejected or blocked round ends almost
/// immediately (no remote process to wait for), and a chain can be stopped
/// manually at any time (section 5), so a small cap suffices. Reaching it is
/// not an error, only a soft stop: a new message continues the work.
const MAX_AUTO_FOLLOWUP_ROUNDS: usize = 10;

/// Spec 0065, Teil 1: `max_tokens_hint` für jeden KI-Nebenaufruf, der
/// nicht der Haupt-Chat selbst ist (Zweitmeinung, Injection-Check, Auto-Titel,
/// Notiz-Vorschlag/-Kürzung, Verlaufs-Zusammenfassung; Zweitmeinung und
/// Injection-Check mit ihrem eigenen Provider) — ohne
/// diesen expliziten, kleinen Wert würden diese Aufrufe den
/// modellabhängigen Haupt-Chat-Default erben (bis zu 128k bei aktuellen
/// Claude-Modellen), obwohl dort Kürze gewollt ist (ein Modell, das statt
/// "red"/eines kurzen Titels/einer gekürzten Notiz einen Aufsatz schreibt).
/// Für alle Nebenaufrufe EXPLIZIT gesetzt statt vom Provider-Default geerbt.
pub(crate) const SIDE_CALL_MAX_TOKENS: u32 = 4096;

/// Spec 0046, Fund 4: Backend-seitige Grundsicherung gegen eine wartende
/// `Confirm`-Aktion, die niemals aufgelöst wird (ein Frontend-Reload verliert
/// den „Tab schließen = ablehnen"-State, Spec 0017, Abschnitt 5; sonst
/// wartete dieser Task ewig auf den `oneshot`-Kanal der
/// `ConfirmationRegistry`). Drei Tage (Issue #2044, ADR 0038): nur „nie
/// beantwortet" braucht eine Grenze, keine technische Grenze bindet diese
/// Wartezeit (anders als das MCP-Timeout, Spec 0028). Läuft es ab, gilt die
/// Aktion als **abgelehnt** (fail-safe, s. `handle_action_proposed`/
/// `suggest_note_update_on_disconnect`), nie als genehmigt. Die Host-Key-Abfrage
/// hat eine eigene Grenze (`SSH_HOST_KEY_CONFIRM_TIMEOUT`).
pub const PENDING_ACTION_CONFIRM_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(3 * 24 * 3600);

/// Host-key confirmation while connecting (Spec 0068, Teil 5b): one hour. A
/// connection attempt waiting for it holds a half-open session, so unlike an
/// action proposal ([`PENDING_ACTION_CONFIRM_TIMEOUT`]) it should not linger
/// for days.
pub const SSH_HOST_KEY_CONFIRM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3600);

/// Spec 0034, Abschnitt 4: Jede Nachricht wird sofort gespeichert, nicht erst
/// am Verbindungsende. Zentrale Stelle statt an jedem der zahlreichen
/// `history.push(...)`-Aufrufer einzeln zu duplizieren — sonst reicht ein
/// vergessener Aufrufer, um eine Nachrichtenart lautlos nie zu
/// persistieren. Persistiert nur, wenn diese Session überhaupt an eine
/// `chat_sessions`-Zeile gebunden ist (`chat_session_store`/
/// `chat_session_id` beide `Some`, s. `Session`-Doc-Kommentar) — Tests
/// bleiben dadurch unverändert reines In-Memory-Verhalten. MCP-Herkunft
/// wird NICHT hier abgefangen, sondern vom Aufrufer entschieden — dafür gibt
/// es `push_history_scoped` mit explizitem `persist: false`.
///
/// Ein Persistenzfehler beendet den Chat-Turn nicht (nur geloggt) — ein
/// DB-Schreibfehler mitten in einer laufenden KI-Antwort dem Nutzer als
/// harten Turn-Abbruch zu zeigen wäre unverhältnismäßig; die Nachricht
/// bleibt im In-Memory-`SessionContext` in jedem Fall korrekt sichtbar,
/// nur ihre Persistenz fehlt dann für diesen einen Eintrag.
pub async fn push_history(session: &Session, message: ChatMessage) {
    push_history_scoped(session, message, true).await;
}

/// Where [`push_history_at`] puts an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryPlacement {
    /// At the end; `persist: false` for MCP origin (Spec 0034, section 10).
    Append { persist: bool },
    /// In front of the user text that ends the history, so it stays last (at
    /// the end if the history ends with something else). Kept in memory only
    /// and not MCP-originated: stored behind the user text it would make a
    /// restored chat unretryable.
    BeforeLastUserText,
}

/// Whether `message` is a text the user sent.
pub fn is_user_text(message: &ChatMessage) -> bool {
    matches!(
        message,
        ChatMessage {
            role: Role::User,
            content: MessageContent::Text(_),
        }
    )
}

/// Wie [`push_history`], mit expliziter Kontrolle darüber, ob die
/// Nachricht auch persistiert wird (Spec 0040, Abschnitt 4): `persist:
/// false` für MCP-Herkunft — Spec 0034, Abschnitt 10 verlangt, dass
/// MCP-Aktionen keine persistierte, wiederaufnehmbare Historie erzeugen.
/// Eine MCP-Sitzung hat ohnehin keine `chat_sessions`-Zeile und nutzt nie
/// die Sitzung eines Nutzer-Tabs (`mcp_backend::AppMcpBackend::
/// ensure_session`); das Flag hält die Regel unabhängig davon ein. Der In-Memory-
/// `SessionContext` wird in JEDEM Fall aktualisiert — nur der DB-
/// Schreibzugriff wird unterdrückt, s. Aufrufer in `handle_action_
/// proposed`/`handle_user_decision`/`execute_*`.
pub(crate) async fn push_history_scoped(session: &Session, message: ChatMessage, persist: bool) {
    push_history_at(session, message, HistoryPlacement::Append { persist }).await;
}

/// The one place that adds to `context.history` and keeps
/// `mcp_origin_flags` in step (see [`push_history_scoped`]).
pub(crate) async fn push_history_at(
    session: &Session,
    message: ChatMessage,
    placement: HistoryPlacement,
) {
    let persist = placement == HistoryPlacement::Append { persist: true };
    let mcp_origin = placement == HistoryPlacement::Append { persist: false };
    {
        // MCP exclusion from the rolling summary (Spec 0057 §2.1):
        // `mcp_origin_flags` is maintained under the SAME `context` lock as
        // the history insert itself (atomic: no other push can slip between
        // the two, see the doc comment of `SafetyState::mcp_origin_flags`).
        // The "is the last entry a user text" check is under that lock too.
        let mut ctx = session.ai.context.lock().await;
        let mut at = ctx.history.len();
        if placement == HistoryPlacement::BeforeLastUserText
            && ctx.history.last().is_some_and(is_user_text)
        {
            at -= 1;
        }
        ctx.history.insert(at, message.clone());
        // Spec 0088, A4.1: vergiftungstolerant — ein Panic hier liesse
        // `history` und `mcp_origin_flags` dauerhaft verschieden lang
        // zurück, und die Kompaktierung müsste jede Nachricht defensiv als
        // MCP-originiert behandeln (s. `group_mcp_flags_by_round`).
        let mut flags =
            ssh_manager_core::sync::lock_tolerating_poison(&session.safety.mcp_origin_flags);
        let flag_at = at.min(flags.len());
        flags.insert(flag_at, mcp_origin);
    }
    if !persist {
        return;
    }

    let Some(store) = &session.persistence.chat_session_store else {
        return;
    };
    let Some(chat_session_id) = *session.persistence.chat_session_id.lock().await else {
        return;
    };
    if let Err(err) = store.append_message(chat_session_id, &message).await {
        tracing::warn!(error = %err, "chat message persistence failed");
    }
}

/// Ableitung der [`LedgerSource`] eines Ledger-Eintrags aus der
/// [`ActionOrigin`] eines Aktionsvorschlags (Spec 0057, §1.1). Es gibt
/// bewusst keinen dritten `ActionOrigin`-Wert für "manuell" — ein
/// `AiAction`-Vorschlag kommt immer entweder aus dem internen Chat
/// (`Internal`, von der KI) oder von einem MCP-Client, nie direkt von
/// einem Menschen (der bestätigt/lehnt nur ab, s. `LedgerSource::User`,
/// das ausschließlich in `handle_user_decision` vergeben wird, nicht
/// hier).
pub(crate) fn ledger_source_for_origin(origin: &ActionOrigin) -> LedgerSource {
    match origin {
        ActionOrigin::Internal => LedgerSource::Ai,
        ActionOrigin::Mcp { .. } => LedgerSource::McpAgent,
    }
}

/// Central emit point for activity events (Spec 0057, issue #1506): the core
/// keeps no record; observers get the event. Deliberately independent of the
/// `persist` flag of [`push_history_scoped`] (which excludes MCP origin from
/// the resumable chat history): MCP activity is announced, source
/// `mcp-agent`.
///
/// Redacts `content` itself (see `activity_redaction::redact_activity_content`) — callers pass
/// unredacted data.
pub(crate) async fn emit_activity(
    session: &Session,
    source: LedgerSource,
    content: LedgerEntryContent,
) {
    emit_activity_for_action(session, source, content, None).await;
}

/// Like [`emit_activity`], but the event carries the id of the action it
/// belongs to (`action_id`, Spec 0057).
pub(crate) async fn emit_activity_for_action(
    session: &Session,
    source: LedgerSource,
    content: LedgerEntryContent,
    action_id: Option<ActionId>,
) {
    emit_activity_event(session, source, content, action_id).await;
}

/// Spec 0051, Teil 2: Mindestabstand zwischen zwei `AiProvider::send()`-
/// Aufrufen derselben Sitzung. Die Aufrufstellen (Haupt-Chat,
/// Risiko-Zweitmeinung, Einschleusungs-Check, Auto-Titel, Notiz-Vorschlag,
/// Verlaufs-Zusammenfassung) laufen nacheinander, aber ohne jeden
/// zeitlichen Abstand: eine Anfrage, die unmittelbar nach einem 429 der
/// vorherigen abgeschickt wird, trifft in der Praxis dasselbe
/// Rate-Limit-Fenster. 300ms sind bewusst klein genug, um für den Nutzer nicht
/// spürbar zu sein (deutlich unter der Reaktionszeit, die ein Streaming-
/// Antwortbeginn ohnehin braucht), aber groß genug, um zwei App-intern
/// ausgelöste Anfragen aus demselben Burst zeitlich zu trennen.
const MIN_AI_REQUEST_SPACING: std::time::Duration = std::time::Duration::from_millis(300);

/// Wartet bei Bedarf, bis [`MIN_AI_REQUEST_SPACING`] seit dem letzten
/// `AiProvider::send()`-Aufruf dieser Sitzung vergangen ist, und
/// aktualisiert danach den Zeitstempel — s. den Doc-Kommentar von
/// `session.ai.request_paced_at` zur Begründung, warum dies unabhängig von der konkreten
/// `AiProvider`-Instanz gilt (Haupt-Provider vs. separat konfigurierter
/// Zweitmeinungs-/Einschleusungs-Check-Provider können dasselbe Rate-
/// Limit-Kontingent teilen). Aufzurufen unmittelbar vor jedem `send()`
/// dieser Sitzung, nicht danach — sonst würde die Wartezeit die ohnehin
/// schon laufende Anfrage nicht mehr entzerren.
pub(crate) async fn wait_for_ai_request_slot(session: &Session) {
    let mut paced_at = session.ai.request_paced_at.lock().await;
    if let Some(previous) = *paced_at {
        let elapsed = previous.elapsed();
        if elapsed < MIN_AI_REQUEST_SPACING {
            tokio::time::sleep(MIN_AI_REQUEST_SPACING - elapsed).await;
        }
    }
    *paced_at = Some(tokio::time::Instant::now());
}

/// Spec 0061, Abschnitt 3: proaktives Warten VOR einem `AiProvider::
/// send()`-Aufruf, wenn der Rate-Limit-Budget-Wächter dieser
/// Provider-Identität (aus den zuletzt gelesenen `anthropic-ratelimit-*`-
/// Headern, s. `ai_providers::rate_limit_budget`) das für nötig hält —
/// **ergänzt** `wait_for_ai_request_slot` (reines Mindest-Pacing) und das
/// bestehende reaktive Retry (Spec 0051), ersetzt keins von beidem: ein
/// header-loser Provider (s. dortige Invariante) liefert hier immer
/// `None` und wird nie blockiert; ein zu knapp geschätztes/verpasstes
/// proaktives Warten fängt das reaktive 429-Retry weiterhin ab. Aufrufer
/// übergibt den zur jeweiligen `AiProvider`-Instanz gehörenden Wächter
/// (`session.ai.provider_budget`/`session.safety.risk_second_opinion_budget`/
/// `session.safety.injection_check_budget` — s. die Doc-Kommentare dort) und eine
/// Schätzung der Input-Tokens dieses konkreten Requests (`crate::
/// compaction::estimate_request_tokens`, „denselben Schätzer
/// wiederverwenden" laut Spec 0061 Abschnitt 3).
pub(crate) async fn wait_for_rate_limit_budget(
    budget: &ai_providers::ProviderBudgetGuard,
    estimated_input_tokens: usize,
    emitter: &dyn EventEmitter,
    session_id: SessionId,
) {
    if let Some(wait) = budget.wait_duration(estimated_input_tokens as u64) {
        // `as_secs_f64().ceil()`, nicht `as_secs()`: Letzteres würde eine
        // Wartezeit unter 1s zu "in 0s…" abrunden —
        // die UI soll nie "sofort" suggerieren, während die App tatsächlich
        // noch wartet.
        crate::events::emit_ai_budget_waiting(
            emitter,
            session_id,
            wait.as_secs_f64().ceil() as u64,
        );
        tokio::time::sleep(wait).await;
    }
}

/// Wartet vor einem `send()` des Haupt-Chats: Mindestabstand
/// ([`wait_for_ai_request_slot`]) und proaktives Rate-Limit-Gate
/// ([`wait_for_rate_limit_budget`], Spec 0061 Abschnitt 3 — nach der
/// Kompaktierung/Redaction, damit die Schätzung den tatsächlich gesendeten
/// Request widerspiegelt). Spec 0066, §1: beide Wartezeiten sind per Stopp
/// abbrechbar (beide schlafen nur, Abbruch ist folgenlos). `true` heißt:
/// der Nutzer hat gestoppt, es darf nichts gesendet werden. Issue #169: auch
/// der Wiederholversuch ohne Web-Werkzeuge läuft hier durch.
async fn wait_before_main_send(
    session: &Session,
    session_id: SessionId,
    emitter: &dyn EventEmitter,
    estimated_tokens: usize,
) -> bool {
    tokio::select! {
        biased;
        () = session.auto_continue_stop_requested() => true,
        () = async {
            wait_for_ai_request_slot(session).await;
            wait_for_rate_limit_budget(
                &session.ai.provider_budget,
                estimated_tokens,
                emitter,
                session_id,
            )
            .await;
        } => false,
    }
}

/// Die Nutzer-Nachricht muss bereits vom Aufrufer in den Verlauf von
/// `session.ai.context` eingetragen worden sein (s.
/// `app_shell::commands::send_turn_impl`). Läuft so lange in Folgerunden
/// weiter, wie die jeweils letzte Runde zu einem der vier Ausgänge aus Spec
/// 0021, Abschnitt 3 geführt hat (s. Moduldoc), höchstens aber
/// `MAX_AUTO_FOLLOWUP_ROUNDS` Runden seit der letzten Nutzerbeteiligung
/// (Bestätigungsentscheidung oder eingespeiste Nutzer-Nachricht setzen den
/// Zähler zurück), und bricht sofort ab, sobald
/// `session.conn.auto_continue_stop` gesetzt ist (Spec 0021, Abschnitt 5).
///
/// Rückgabe: `true`, wenn eingereihte Nutzer-Nachrichten in den Verlauf
/// eingespeist wurden, der Request aber vor dem Versand gestoppt wurde — die
/// KI hat sie nie gesehen, der Aufrufer startet einen neuen Turn. Sonst
/// `false`.
///
/// `#[tracing::instrument]` (Spec 0016, Abschnitt 2/4): trägt `session_id`
/// als Span-Feld auf jede innerhalb dieses Aufrufs geloggte Zeile ein —
/// auch auf die von `ai-providers` beim Pollen des zurückgegebenen Streams
/// (derselbe Thread-lokale Span-Stack gilt über Crate-Grenzen hinweg), ohne
/// dass `ai-providers` selbst je `session_id` kennen müsste. `skip_all`:
/// `session`/`emitter`/`profile_store`/`action_confirmations` implementieren
/// kein sinnvolles `Debug` für ein Log-Feld.
#[tracing::instrument(skip_all, fields(session_id = %session_id))]
pub async fn run_chat_turn(
    session: &Session,
    session_id: SessionId,
    emitter: &dyn EventEmitter,
    profile_store: &dyn ProfileStore,
    action_confirmations: &ConfirmationRegistry<ActionId, ActionUserDecision>,
) -> bool {
    // Issue #1709: this turn answers the user's message, so an open AI
    // question of this chat is over.
    session.end_question_request();
    // Issues #102, #231, #843: einmalige Sitzungs-Hinweise, falls beim
    // Verbinden Zweitmeinung, Injection-Check oder Geheimnis-Schwärzung nicht
    // wie eingestellt eingerichtet werden konnten.
    super::action_exec::announce_session_setup_notices(session, session_id, emitter);
    // Das Stopp-Flag wird NICHT hier zurückgesetzt, sondern in
    // `app_shell::commands::send_turn_impl` atomar mit dem Start des
    // Turns (Spec 0066: ein Reset erst hier, nach
    // mehreren DB-Zugriffen, verschluckte einen früh gedrückten Stopp).
    // Issue #604: consecutive responses with only invalid tool calls.
    let mut invalid_only_streak = 0u32;
    // Issue #1296 / Spec 0021, Abschnitt 4: rounds since the last user
    // involvement (turn start, confirmation decision, injected queued message).
    let mut rounds_since_user = 0usize;
    session
        .conn
        .user_decided_in_turn
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let mut round = 0usize;
    loop {
        round += 1;
        let mut injected_queued_messages = false;
        if round > 1 {
            // Stopp zwischen zwei Runden: keine weitere Runde. Eingereihte
            // Nachrichten bleiben dann in der Warteschlange und werden vom
            // Aufrufer als neuer Turn gesendet (Spec 0066, §1).
            if session
                .conn
                .auto_continue_stop
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return false;
            }
            // Issue #328: a disconnect during a command ends the turn, the
            // AI gets no follow-up round on a closed session.
            if session.transport.is_closed() {
                return false;
            }
            // Spec 0066, §2: während der vorigen Runde eingereihte
            // Nutzer-Nachrichten gehen mit dieser Anfrage mit — als ganz
            // normale Nutzer-Nachrichten im Verlauf (außerhalb jeder
            // Fence, selber Pfad wie `send_turn_impl`). Nur hier
            // UND in `send_turn_impl` (am Turn-Ende) entnommen, nie aus Tool-Output.
            let queued = session.take_queued_user_messages();
            if !queued.is_empty() {
                injected_queued_messages = true;
                rounds_since_user = 0;
                for text in queued {
                    push_history(
                        session,
                        ChatMessage {
                            role: Role::User,
                            content: MessageContent::Text(text),
                        },
                    )
                    .await;
                }
                emit_chat_queued_messages_sent(emitter, session_id);
            }
            emit_chat_auto_continuation_started(emitter, session_id, round);
        }
        rounds_since_user += 1;

        // Spec 0080, A2: "leere Runde" gilt nur für eine Runde, die eine
        // Nutzer-Nachricht beantwortet — Runde 1 dieses Turns (neue
        // Nachricht oder „Weiter") sowie jede spätere Runde, in die
        // gerade eingereihte Nutzer-Nachrichten eingespeist wurden. EINE
        // automatische Folgerunde nach einem Aktionsergebnis (Spec 0021,
        // Abschnitt 3, Fälle 1–4), die ohne Text endet,
        // bleibt bewusst still — das Aktions-Ergebnis-Kärtchen ist dort
        // bereits die Antwort, und A1s eigener Retry (im Provider, je
        // Anfrage) deckt eine wegen des Längenlimits leere Folgerunde
        // bereits unabhängig davon ab.
        let round_kind = if round == 1 {
            ChatRound::First
        } else if injected_queued_messages {
            ChatRound::FollowUpWithUserMessages
        } else {
            ChatRound::FollowUp
        };

        match run_one_round(
            session,
            session_id,
            emitter,
            profile_store,
            action_confirmations,
            round_kind,
        )
        .await
        {
            RoundOutcome::Continue => invalid_only_streak = 0,
            RoundOutcome::InvalidOnly => {
                invalid_only_streak += 1;
                if invalid_only_streak >= MAX_CONSECUTIVE_INVALID_TOOL_ROUNDS {
                    tracing::warn!(
                        session_id = %session_id,
                        rounds = invalid_only_streak,
                        "AI turn ended: repeated responses with only invalid tool calls",
                    );
                    emit_chat_error(
                        emitter,
                        session_id,
                        INVALID_TOOL_CALL_MESSAGE.to_string(),
                        Some(INVALID_TOOL_CALL_CODE),
                    );
                    return false;
                }
            }
            RoundOutcome::Finished => {
                // Issue #551: title after the first finished answer (one
                // attempt per session; no-op once a title exists).
                if !session
                    .conn
                    .auto_continue_stop
                    .load(std::sync::atomic::Ordering::SeqCst)
                {
                    super::generate_session_title_after_first_answer(session, session_id, emitter)
                        .await;
                }
                return false;
            }
            // Spec 0066: wurde in dieser Runde eine
            // eingereihte Nachricht in den Verlauf gelegt, der Request aber
            // vor dem Versand gestoppt, hat die KI sie nie gesehen — der
            // Aufrufer muss sie mit einem Folge-Turn beantworten lassen.
            RoundOutcome::StoppedBeforeSend => return injected_queued_messages,
        }
        if session
            .conn
            .user_decided_in_turn
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            rounds_since_user = 0;
        }
        if rounds_since_user >= MAX_AUTO_FOLLOWUP_ROUNDS {
            emit_chat_auto_continuation_limit_reached(
                emitter,
                session_id,
                MAX_AUTO_FOLLOWUP_ROUNDS,
            );
            return false;
        }
    }
}

/// Issue #604: after this many consecutive responses with only invalid tool
/// calls the turn ends with [`INVALID_TOOL_CALL_CODE`].
const MAX_CONSECUTIVE_INVALID_TOOL_ROUNDS: u32 = 2;
const INVALID_TOOL_CALL_CODE: &str = "AI_INVALID_TOOL_CALL";
const INVALID_TOOL_CALL_MESSAGE: &str =
    "The AI kept calling a tool that does not exist. Try rephrasing the request.";

/// Issue #604: model-facing feedback for one invalid tool call. Fixed text
/// plus the sanitized tool name and the offered tool names; never the
/// arguments.
fn invalid_tool_call_feedback(reason: &InvalidToolCallReason, available: &[String]) -> String {
    format!(
        "The tool call was invalid and was NOT executed ({}). Available tools: {}. \
         Call one of these with valid arguments, or answer in text.",
        reason.describe(),
        available.join(", ")
    )
}

/// Ausgang von [`run_one_round`].
#[derive(Debug, PartialEq, Eq)]
enum RoundOutcome {
    /// Mindestens eine Aktion ergab ein Ergebnis für die KI (ausgeführt,
    /// Fehler, abgelehnt oder blockiert, Spec 0021, Abschnitt 3) und keine
    /// Frage wurde gestellt — eine Folgerunde folgt.
    Continue,
    /// Issue #604: the response held only invalid tool calls (feedback is in
    /// the history). One follow-up round lets the model correct itself.
    InvalidOnly,
    /// Keine Folgerunde: Keine Aktion ergab ein Ergebnis für die KI (nur
    /// Text, Fehler, Abschneiden oder Verweigerung ohne Aktionsergebnis,
    /// eine verworfene Bestätigung oder eine wegen Stopp übersprungene
    /// Auto-Ausführung), oder es wurde eine Frage gestellt.
    /// Ein Stopp während des Streams und ein Fehler beim Versiegeln des
    /// Requests beenden die Runde immer so, auch wenn schon eine Aktion lief.
    /// Sonst folgt trotz Fehler, Abschneiden oder Verweigerung `Continue`,
    /// sobald eine Aktion ein Ergebnis hatte.
    Finished,
    /// Stopp, bevor der Request überhaupt rausging (Spec 0066, §1).
    StoppedBeforeSend,
}

/// The one entry point every provider request of a session goes through
/// (chat turn, compaction, title, notes): seals extension parts (Issue #505),
/// then re-applies redaction (Spec 0040, Abschnitt 5; invariant 11). Call it
/// as the last step before `AiProvider::send` (issue #833).
pub(crate) async fn seal_session_for_send(
    session: &Session,
    session_id: SessionId,
    purpose: ssh_manager_core::ai::AiRequestPurpose,
    context: SessionContext,
) -> Result<RedactedContext, crate::chat_content_extension::SealError> {
    let sealer = crate::chat_content_extension::RegistrySealer {
        registry: &session.persistence.chat_content,
        session_id: session.extension_content_key(session_id).await,
    };
    // Issue #1638: metadata only; the saved chat id changes with "New Chat".
    let meta = ssh_manager_core::ai::RequestMeta::new(
        purpose,
        *session.persistence.chat_session_id.lock().await,
    );
    RedactedContext::seal(context, meta, session.redactor.as_ref(), &sealer).await
}

/// [`seal_session_for_send`] for the three side calls of a session.
macro_rules! seal_wrapper {
    ($name:ident, $purpose:ident) => {
        pub(crate) async fn $name(
            session: &Session,
            session_id: SessionId,
            context: SessionContext,
        ) -> Result<RedactedContext, crate::chat_content_extension::SealError> {
            let purpose = ssh_manager_core::ai::AiRequestPurpose::$purpose;
            seal_session_for_send(session, session_id, purpose, context).await
        }
    };
}
seal_wrapper!(seal_for_compaction, Compaction);
seal_wrapper!(seal_for_title, SessionTitle);
seal_wrapper!(seal_for_note, NoteSuggestion);

/// Genau eine KI-Antwortrunde, s. [`RoundOutcome`].
///
/// `round_kind` is also the metadata the request carries (issue #2277). The
/// empty response check (Spec 0080, A2) applies
/// only to a round that answers a user message: Runde 1 eines Turns
/// ([`ChatRound::First`]) und jede Runde, in die gerade eingereihte
/// Nutzer-Nachrichten eingespeist wurden
/// ([`ChatRound::FollowUpWithUserMessages`]); nicht für jede automatische
/// Folgerunde nach einem Aktionsergebnis
/// ([`ChatRound::FollowUp`]).
#[expect(clippy::cognitive_complexity, reason = "split planned")]
#[expect(clippy::too_many_lines, reason = "over 150 lines; split planned")]
async fn run_one_round(
    session: &Session,
    session_id: SessionId,
    emitter: &dyn EventEmitter,
    profile_store: &dyn ProfileStore,
    action_confirmations: &ConfirmationRegistry<ActionId, ActionUserDecision>,
    round_kind: ChatRound,
) -> RoundOutcome {
    let check_for_empty_response = match round_kind {
        ChatRound::First | ChatRound::FollowUpWithUserMessages => true,
        ChatRound::FollowUp => false,
    };
    let mut request_context = session.ai.context.lock().await.clone();
    // Cloned rather than holding the `MutexGuard` across `compact_for_send`,
    // which may run the summary AI call for a long time: a temporary in
    // argument position lives until the end of the whole statement, so the
    // lock would block every concurrent reader/writer (e.g.
    // `send_turn_impl` for a new message in another tab of the same
    // session) for up to `SUMMARY_CALL_TIMEOUT`.
    let system_context_parts = session.ai.system_context_parts.lock().await.clone();
    // Spec 0057, §3.1: vor jeder Anfrage an den Provider — kompaktiert
    // nur die an den Provider gesendete Kopie, die gespeicherte Historie in
    // `session.ai.context`/der DB bleibt unangetastet (s.
    // `compaction::compact_for_send`-Moduldoc).
    request_context = crate::compaction::compact_for_send(
        session,
        session_id,
        emitter,
        request_context,
        &system_context_parts,
        session.ai.model_context_window_tokens,
    )
    .await;
    // Spec 0040, Abschnitt 5: nur-additive Re-Redaction unmittelbar vor dem
    // `send()`-Aufruf, s. `reapply_redaction_for_send`-Doc-Kommentar.
    // Issue #505: extension parts are sealed here (limits, redaction,
    // fencing); a failure sends nothing.
    let purpose = ssh_manager_core::ai::AiRequestPurpose::ChatTurn(round_kind);
    let request_context =
        match seal_session_for_send(session, session_id, purpose, request_context).await {
            Ok(context) => context,
            Err(err) => {
                emit_chat_error(emitter, session_id, err.message, Some(err.code));
                return RoundOutcome::Finished;
            }
        };
    let estimated_tokens =
        crate::compaction::estimate_request_tokens(request_context.as_session_context());
    if wait_before_main_send(session, session_id, emitter, estimated_tokens).await {
        emit_chat_response_cancelled(emitter, session_id);
        return RoundOutcome::StoppedBeforeSend;
    }
    // Issue #169: geklont, weil ein abgelehnter Request mit Web-Werkzeugen
    // genau einmal mit demselben (bereits kompaktierten und geschwärzten)
    // Kontext wiederholt wird, s. `AiError::WebResearchRejected` unten.
    let mut stream = session.ai.provider.send(request_context.clone());
    crate::events::emit_chat_ai_request_started(emitter, session_id, &session.ai.label);
    let mut trace = RequestTrace::new();
    // Issue #169: höchstens ein Wiederholversuch ohne Web-Werkzeuge je
    // Anfrage, nie eine Schleife.
    let mut web_research_retry_used = false;

    let mut text_buffer = String::new();
    // Set when `handle_action_proposed` recorded a result for the AI (the
    // action ran, failed, was rejected or blocked, Spec 0021, section 3), not
    // only when a command actually executed; it decides on a follow-up round.
    let mut executed_action = false;
    // Issue #545: a question ends the turn, even if another action ran.
    let mut question_asked = false;
    // Spec 0080, A2: unabhängig von `text_buffer` (das ein `ActionProposed`
    // schon vorher per `flush_text_buffer` leert) und von `executed_action`
    // (die zählt nur Aktionen, die ein Ergebnis für die KI hinterlassen haben) — A2 verlangt
    // "Text angefallen ODER eine Aktion vorgeschlagen", unabhängig davon,
    // ob die Aktion später abgelehnt/blockiert wurde. Einmal `true`, bleibt
    // es für den Rest dieser Runde `true`. Nur relevant, wenn
    // `check_for_empty_response` überhaupt gilt (s. Funktions-Doc-Kommentar).
    let mut round_had_content = false;
    // Issue #604: invalid tool calls of this response, and whether any
    // valid action was proposed next to them.
    let mut invalid_calls = 0u32;
    let mut valid_call_seen = false;
    let available_tool_names: Vec<String> = request_context
        .available_actions()
        .iter()
        .map(|a| a.name.clone())
        .collect();
    // Spec 0068, Teil 4: wurde eine Aktion DIESER Antwort
    // abgelehnt/blockiert, läuft keine weitere Aktion derselben Antwort mehr
    // ohne Rückfrage (s. `handle_action_proposed`).
    let response_had_rejection = std::sync::atomic::AtomicBool::new(false);

    // Marks the moment before the stream is polled for the first time, so a
    // log of a "the AI does not answer" report shows whether the round got
    // this far or stopped earlier (e.g. in `wait_for_ai_request_slot` or
    // `compact_for_send`) rather than inside the stream itself.
    tracing::debug!(session_id = %session_id, "about to poll AI provider stream for the first time");

    // Issue #1639: open provider questions end as cancelled on every exit.
    let _open_confirmations = super::provider_notices::OpenConfirmationsGuard {
        session,
        session_id,
        emitter,
    };
    loop {
        // Spec 0066, §1: Stopp gewinnt (`biased`) gegen jedes weitere
        // Stream-Event — nach einem Stopp wird kein Event mehr verarbeitet,
        // insbesondere kein `ActionProposed`. Das anschließende Drop des
        // Streams schließt die HTTP-Verbindung und verwirft auch eine
        // gerade laufende Retry-/Backoff-Wartezeit aus `ai_providers`
        // (kein weiterer Request nach Stopp).
        // Issue #694: the total deadline ends the request even while content
        // keeps arriving; text received so far stays visible.
        let next = tokio::select! {
            biased;
            () = session.auto_continue_stop_requested() => None,
            () = tokio::time::sleep_until(trace.deadline) => {
                Some(Some(AiEvent::Error(AiError::TotalDeadline {
                    secs: TOTAL_REQUEST_DEADLINE.as_secs(),
                })))
            }
            event = stream.next() => Some(event),
        };
        let Some(event) = next else {
            drop(stream);
            trace.log_finished(session, "stopped_by_user");
            flush_text_buffer(session, &mut text_buffer).await;
            emit_chat_response_cancelled(emitter, session_id);
            return RoundOutcome::Finished;
        };
        let Some(event) = event else { break };
        // The flag covers the first event after the wait only.
        let after_user_wait = std::mem::take(&mut trace.stream_may_have_closed);
        if !matches!(
            event,
            AiEvent::Retrying { .. } | AiEvent::WebContentIngested
        ) {
            trace.log_first_content(session);
        }
        match event {
            AiEvent::TextDelta(delta) => {
                if !delta.is_empty() {
                    round_had_content = true;
                }
                emit_chat_text_delta(emitter, session_id, delta.clone());
                text_buffer.push_str(&delta);
            }
            AiEvent::InvalidToolCall { tool_name, reason } => {
                // Issue #604: non-fatal. Nothing reaches the filter engine
                // or SSH; the model is told in the next request (a
                // rejection entry, persisted like any other). The round is
                // not "empty" for Spec 0080.
                round_had_content = true;
                invalid_calls += 1;
                flush_text_buffer(session, &mut text_buffer).await;
                push_history(
                    session,
                    ChatMessage {
                        role: Role::ActionResult,
                        content: MessageContent::ActionRejected {
                            command: tool_name,
                            reason: RejectionReason::Blocked(invalid_tool_call_feedback(
                                &reason,
                                &available_tool_names,
                            )),
                        },
                    },
                )
                .await;
            }
            AiEvent::ActionProposed(AiAction::GenerateDocument {
                title,
                content_markdown,
            }) => {
                valid_call_seen = true;
                // Spec 0080, A2: "eine Aktion vorgeschlagen" gilt auch hier
                // — der Nutzer sieht sofort ein Dokument, diese Runde ist
                // alles andere als leer.
                round_had_content = true;
                // Spec 0012, Abschnitt 2/3: läuft weder durch die
                // Filter-Engine noch durch `handle_action_proposed`s
                // Confirm-Pfad — reiner lokaler Inhalt, direkt ans Frontend
                // weitergereicht.
                flush_text_buffer(session, &mut text_buffer).await;
                handle_document_generated(session, session_id, title, content_markdown, emitter)
                    .await;
            }
            AiEvent::ActionProposed(action @ AiAction::AskUser { .. }) => {
                valid_call_seen = true;
                // Issue #545: a question never executes anything: no filter,
                // no confirmation, no follow-up round (`executed_action`
                // stays untouched), the turn ends after this round. The
                // round is not empty (Spec 0080).
                round_had_content = true;
                question_asked = true;
                flush_text_buffer(session, &mut text_buffer).await;
                let wait_started = tokio::time::Instant::now();
                let question_text =
                    super::notes::handle_question_asked(session, session_id, action, emitter).await;
                trace.exclude_user_wait(wait_started);
                if let Some(text) = question_text {
                    // Invalid call: shown and stored as ordinary text.
                    emit_chat_text_delta(emitter, session_id, text.clone());
                    text_buffer.push_str(&text);
                    flush_text_buffer(session, &mut text_buffer).await;
                }
            }
            AiEvent::ActionProposed(action) => {
                valid_call_seen = true;
                // Spec 0080, A2: gilt schon bei der Vorschlags-Absicht,
                // unabhängig vom späteren Ausgang (abgelehnt/blockiert
                // zählt genauso wie ausgeführt — anders als
                // `executed_action` unten, das nur Aktionen mit einem
                // Ergebnis für die KI für die Auto-Folgerunden-Logik zählt).
                round_had_content = true;
                flush_text_buffer(session, &mut text_buffer).await;
                // Spec 0096, A2: der erste der drei KI-Wege — der
                // Notizvorschlag aus einer Chat-Runde. Geschwärzt HIER und
                // nicht in `handle_action_proposed`: dort läuft auch „In
                // Notiz übernehmen" durch, mit derselben
                // `ActionOrigin::Internal`, und eine vom Nutzer selbst
                // ausgewählte Chatzeile bleibt unverändert (Spec 0096, E3).
                // Andere Aktionstypen reicht `redact_note_proposal`
                // unverändert durch.
                let Some(action) =
                    super::notes::redact_note_proposal(action, session.redactor.as_ref())
                else {
                    // Spec 0096: Dieser
                    // Frühausstieg umgeht `handle_action_proposed` und damit
                    // auch die Stelle, die sonst `earlier_rejection` setzt
                    // (Spec 0068, Teil 4). Ohne diese Zeile könnte auf einen
                    // verworfenen Vorschlag in DERSELBEN KI-Antwort ein
                    // `SuggestCommand` mit Allow-Regel ohne Rückfrage folgen —
                    // obwohl die KI gerade einen Vorschlag geliefert hat, der
                    // vollständig aus erkannten Zugangsdaten bestand. Das ist
                    // mindestens so verdächtig wie eine Ablehnung durch den
                    // Nutzer, die genau diese Eskalation auslöst.
                    response_had_rejection.store(true, std::sync::atomic::Ordering::SeqCst);
                    super::action_exec::emit_action_error(
                        session,
                        emitter,
                        session_id,
                        super::notes::NOTE_PROPOSAL_FULLY_REDACTED_MESSAGE.to_string(),
                        None,
                        true,
                    )
                    .await;
                    continue;
                };
                let wait_started = tokio::time::Instant::now();
                let approval = UserApproval::default();
                let executed = handle_action_proposed(
                    session,
                    session_id,
                    action,
                    emitter,
                    &approval,
                    profile_store,
                    action_confirmations,
                    ActionOrigin::Internal,
                    &response_had_rejection,
                )
                .await;
                trace.exclude_user_wait(wait_started);
                // Only a long confirmation wait that ended in an approval
                // counts: after a denial, an auto-run or a long second
                // opinion/command run the next event is an ordinary one.
                trace.stream_may_have_closed = approval.approved_after_long_wait();
                if executed {
                    executed_action = true;
                }
            }
            AiEvent::Usage { input_tokens } => {
                // Issue #601: feed the real size back into compaction and
                // show it in the chat (numbers only).
                ssh_manager_core::sync::lock_tolerating_poison(&session.ai.context_usage)
                    .record(input_tokens, estimated_tokens);
                crate::events::emit_chat_context_usage(
                    emitter,
                    session_id,
                    input_tokens,
                    session.ai.model_context_window_tokens as u64,
                );
            }
            // Issue #610: passive report to the registered observers; the
            // loop's stop conditions are unchanged, a usage event that comes
            // after the loop stopped is not reported.
            AiEvent::RequestUsage(usage) => {
                session.report_ai_usage(purpose.into(), usage).await;
            }
            AiEvent::Retrying {
                attempt,
                max_attempts,
                delay_secs,
            } => {
                crate::events::emit_chat_ai_retrying(
                    emitter,
                    session_id,
                    attempt,
                    max_attempts,
                    delay_secs,
                );
            }
            AiEvent::WebContentIngested => {
                // Issue #173: Flag sofort setzen (monoton), unabhängig
                // davon, wie diese Antwort endet. Kein Inhalt, keine
                // Anzeige, kein `round_had_content`.
                session
                    .safety
                    .untrusted_content_ingested
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }
            AiEvent::WebActivity(activity) => {
                // Issue #162: reine Information — keine Filter-Engine, keine
                // Bestätigung, KEINE Folgerunde (`executed_action` bleibt
                // unberührt). Die Antwort ist trotzdem nicht leer.
                round_had_content = true;
                super::web_activity::handle_web_activity(
                    session,
                    session_id,
                    emitter,
                    activity,
                    &mut text_buffer,
                )
                .await;
            }
            // Issue #1639: display / question only, like `WebActivity`.
            AiEvent::ProviderActivity(activity) => {
                round_had_content = true;
                flush_text_buffer(session, &mut text_buffer).await;
                super::provider_notices::handle_activity(session, session_id, emitter, activity)
                    .await;
            }
            AiEvent::ConfirmationRequested(request) => {
                round_had_content = true;
                flush_text_buffer(session, &mut text_buffer).await;
                super::provider_notices::handle_confirmation(session, session_id, emitter, request);
            }
            AiEvent::Done => {
                trace.log_finished(session, "done");
                flush_text_buffer(session, &mut text_buffer).await;
                // Spec 0080, A2: nur
                // bei `Done` (nicht bei `TextTruncated`/`Error`, s.
                // jeweiliger Zweig), nur wenn diese Runde wirklich nichts
                // hervorgebracht hat, UND nur, wenn diese Runde überhaupt
                // eine Nutzer-Nachricht beantwortet (`check_for_empty_
                // response`, s. Funktions-Doc-Kommentar) — eine automatische
                // Folgerunde nach einem Aktionsergebnis
                // bleibt bewusst still. Nichts davon geht in
                // Ledger/Historie (das passiert bereits vorher/gar nicht,
                // dieses Event ist rein informativ fürs Frontend).
                if check_for_empty_response && !round_had_content {
                    emit_chat_response_empty(emitter, session_id);
                }
                break;
            }
            AiEvent::Refused => {
                // Issue #647: own outcome, distinct from done/truncated/empty.
                // Streamed text stays; no empty-response hint.
                flush_text_buffer(session, &mut text_buffer).await;
                emit_chat_response_refused(emitter, session_id);
                break;
            }
            AiEvent::TextTruncated => {
                trace.log_finished(session, "done");
                // Spec 0065, Teil 2: der bis hierhin gestreamte Text bleibt
                // gültig und sichtbar (genau wie bei `Done`) — zusätzlich
                // ein eigenes Event, das das Frontend in einen Hinweis samt
                // „Weiter"-Aktion übersetzt, statt Text in den Inhalt zu
                // mischen (s. `emit_chat_response_truncated`-Doc-Kommentar).
                flush_text_buffer(session, &mut text_buffer).await;
                emit_chat_response_truncated(emitter, session_id);
                break;
            }
            AiEvent::Error(AiError::WebResearchRejected(_)) if !web_research_retry_used => {
                // Issue #169 (Spec 0105 §7): das Provider-Konto hat die
                // Web-Werkzeuge abgeschaltet. Die Sitzung bietet sie ab jetzt
                // nicht mehr an (nur im Speicher, die gespeicherte
                // Einstellung bleibt), der Nutzer bekommt einen Hinweis, und
                // dieselbe Anfrage geht genau einmal ohne Web-Werkzeuge raus
                // — über dieselbe Taktung und dasselbe Rate-Limit-Gate wie
                // jede andere Anfrage. Der Provider meldet diesen Fehler nur
                // für eine Anfrage MIT Web-Werkzeug, der Wiederholversuch
                // kann ihn also nicht erneut auslösen; `web_research_retry_
                // used` sichert das zusätzlich ab (ein zweiter landet im
                // allgemeinen Fehlerzweig unten).
                web_research_retry_used = true;
                trace.log_finished(session, "error");
                drop(stream);
                flush_text_buffer(session, &mut text_buffer).await;
                session.ai.provider.disable_web_research();
                emit_chat_web_research_unavailable(emitter, session_id);
                if wait_before_main_send(session, session_id, emitter, estimated_tokens).await {
                    emit_chat_response_cancelled(emitter, session_id);
                    return RoundOutcome::StoppedBeforeSend;
                }
                stream = session.ai.provider.send(request_context.clone());
                crate::events::emit_chat_ai_request_started(emitter, session_id, &session.ai.label);
                trace = RequestTrace::new();
            }
            // Issue #2044: the provider closed the stream while the user
            // decided. What was proposed is already handled; the round ends
            // like a normal end (a follow-up round starts if an action ran).
            AiEvent::Error(err @ (AiError::NetworkError(_) | AiError::Timeout { .. }))
                if after_user_wait =>
            {
                tracing::warn!(
                    session_id = %session_id,
                    code = err.code(),
                    "AI stream ended with an error after a long wait for the user",
                );
                trace.log_finished(session, "error_after_user_wait");
                flush_text_buffer(session, &mut text_buffer).await;
                break;
            }
            AiEvent::Error(err) => {
                trace.log_finished(
                    session,
                    match err {
                        AiError::Timeout { .. } => "content_timeout",
                        AiError::TotalDeadline { .. } => "total_deadline",
                        _ => "error",
                    },
                );
                flush_text_buffer(session, &mut text_buffer).await;
                // Issue #599: the final error code of the turn at WARN, with
                // the session and the provider-call id for correlation. No
                // message text (the provider line already carries it).
                tracing::warn!(
                    session_id = %session_id,
                    request_id = ?session.ai.provider.last_request_id(),
                    code = err.code(),
                    "AI turn ended with an error",
                );
                crate::events::emit_chat_error_with_details(
                    emitter,
                    session_id,
                    describe_ai_error(&err),
                    Some(err.code()),
                    ai_error_details(&err, &session.ai.label, session.redactor.as_ref()),
                );
                break;
            }
        }
    }

    if executed_action && !question_asked {
        RoundOutcome::Continue
    } else if invalid_calls > 0 && !valid_call_seen {
        RoundOutcome::InvalidOnly
    } else {
        RoundOutcome::Finished
    }
}

/// Command error code: "Try again" is not possible (the history does not end
/// with the user's own message, or a turn is running). Issue #600.
pub const RETRY_NOT_POSSIBLE: &str = "RETRY_NOT_POSSIBLE";

/// Issue #600: provider details for the "Details" view. The provider text is
/// redacted here, before it is emitted. Type and status are taken from what
/// the provider adapters put into the error ("type: message", "HTTP 503: …");
/// an in-stream error has no status.
pub(crate) fn ai_error_details(
    err: &AiError,
    provider_label: &str,
    redactor: &dyn OutputRedactor,
) -> crate::events::ChatErrorDetails {
    let (provider_error_type, raw_message): (Option<String>, Option<&str>) = match err {
        AiError::Overloaded { .. } => (Some("overloaded_error".to_string()), None),
        AiError::UsageLimit { detail: m, .. } => match m.split_once(": ") {
            Some((kind, rest)) => (Some(kind.to_string()), Some(rest)),
            None => (None, Some(m.as_str())),
        },
        AiError::Billing(m) | AiError::RejectedRequest(m) => match m.split_once(": ") {
            Some((kind, rest)) => (Some(kind.to_string()), Some(rest)),
            None => (None, Some(m.as_str())),
        },
        AiError::ProviderUnavailable(m)
        | AiError::ModelNotFound(m)
        | AiError::ModelNoToolSupport(m)
        | AiError::NetworkError(m)
        | AiError::InvalidResponse(m) => (None, Some(m.as_str())),
        _ => (None, None),
    };
    let (provider_name, timeout_secs) = match err {
        AiError::Timeout { secs } | AiError::TotalDeadline { secs } => {
            (Some(provider_label.to_string()), Some(*secs))
        }
        _ => (None, None),
    };
    let http_status = raw_message
        .and_then(|m| m.strip_prefix("HTTP "))
        .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|digits| digits.parse::<u16>().ok());
    crate::events::ChatErrorDetails {
        provider_error_type,
        http_status,
        provider_message: raw_message
            .map(|m| redactor.redact_text(m))
            .filter(|m| !m.trim().is_empty()),
        provider_name,
        timeout_secs,
        access_returns: match err {
            AiError::UsageLimit { regain_access, .. } => regain_access
                .as_deref()
                .map(|d| redactor.redact_text(d))
                .filter(|d| !d.trim().is_empty()),
            _ => None,
        },
        leftover_paths: None,
        ai_text: None,
    }
}

fn describe_ai_error(err: &AiError) -> String {
    err.to_string()
}

pub(super) async fn flush_text_buffer(session: &Session, buffer: &mut String) {
    if buffer.is_empty() {
        return;
    }
    let text = std::mem::take(buffer);
    // Spec 0057, §1.1, Punkt "KI-Nachricht". Immer
    // `LedgerSource::Ai` — dieser Text ist buchstäblich die vom
    // `AiProvider` gestreamte Antwort, unabhängig davon, ob die auslösende
    // Aktion über den internen Chat oder MCP kam (Letzteres läuft ohnehin
    // nie über `run_one_round`, s. `app_shell::mcp_backend`).
    emit_activity(
        session,
        LedgerSource::Ai,
        LedgerEntryContent::AiMessage { text: text.clone() },
    )
    .await;
    push_history(
        session,
        ChatMessage {
            role: Role::Assistant,
            content: MessageContent::Text(text),
        },
    )
    .await;
}
