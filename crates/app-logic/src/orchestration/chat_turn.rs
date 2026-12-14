//! Kernschleife eines Chat-Turns (Spec 0007, Abschnitt 6) — s. Moduldoc in
//! `orchestration.rs` für den vollständigen Kontext (Spec 0083: reine
//! Verschiebung aus `orchestration.rs`, keine Verhaltensänderung).

use futures::StreamExt;

use ssh_manager_core::ai::{
    AiError, AiEvent, ChatMessage, InvalidToolCallReason, MessageContent, OutputRedactor,
    RedactedContext, RejectionReason, Role, SessionContext,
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
use super::action_exec::{handle_action_proposed, NoApprovalObserver};
use super::notes::handle_document_generated;

mod activity_funnel;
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
#[expect(clippy::expect_used, reason = "test code")]
mod tests_user_decision_reset;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
mod tests_rounds;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
mod tests_extension_content;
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
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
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

/// Sicherheitsgrenze gegen eine KI, die in jeder Folgerunde erneut eine
/// Aktion vorschlägt, die wieder ausgeführt/abgelehnt/blockiert wird — ohne
/// diese Grenze könnte `run_chat_turn` sonst unbegrenzt weiterlaufen (Spec
/// 0021, Abschnitt 4: "Default-Limit 10"). Pro ursprünglicher
/// Nutzer-Nachricht: da diese Konstante nur die lokale `for`-Schleife in
/// [`run_chat_turn`] begrenzt und jeder Aufruf von `send_chat_message` (=
/// jede neue Nutzer-Nachricht) `run_chat_turn` frisch aufruft, ist kein
/// zusätzlicher, persistenter Zähler nötig — "Zähler wird bei neuer
/// Nachricht zurückgesetzt" (Spec 0021, Abschnitt 4) ergibt sich bereits
/// aus dieser Struktur von selbst.
///
/// War vor Spec 0021 auf 25 gesetzt (ursprünglich 8, dann erhöht — s.
/// `docs/adr/0014-automatic-followup-round-after-executed-action.md`), weil
/// mehrstufige, aber legitime Admin-Aufgaben mit vielen tatsächlich
/// ausgeführten Schritten sonst zu früh abbrachen. Spec 0021 zählt jetzt
/// aber **jeden** der vier Ausgänge als Runde, nicht nur ausgeführte
/// Aktionen (s. Moduldoc) — eine abgelehnte/blockierte Runde beendet sich
/// selbst quasi sofort (kein Warten auf einen entfernten Prozess), sodass
/// dieselbe 25er-Großzügigkeit hier nicht mehr nötig ist, um legitime
/// mehrstufige Aufgaben nicht vorzeitig abzuwürgen. Zusätzlich lässt sich
/// eine Kette jetzt jederzeit manuell stoppen (Abschnitt 5) statt nur auf
/// diesen Zähler angewiesen zu sein — das Erreichen des Caps ist ohnehin
/// kein Fehler, nur ein weicher Stopp mit Fortsetzungsmöglichkeit per neuer
/// Nachricht.
const MAX_AUTO_FOLLOWUP_ROUNDS: usize = 10;

/// Spec 0065, Teil 1: `max_tokens_hint` für jeden KI-Nebenaufruf, der
/// `session.ai_provider` wiederverwendet (Zweitmeinung, Injection-Check,
/// Auto-Titel, Notiz-Vorschlag/-Kürzung, Verlaufs-Zusammenfassung) — ohne
/// diesen expliziten, kleinen Wert würden diese Aufrufe den NEUEN,
/// modellabhängigen Haupt-Chat-Default erben (bis zu 128k bei aktuellen
/// Claude-Modellen), obwohl dort Kürze gewollt ist (ein Modell, das statt
/// "red"/eines kurzen Titels/einer gekürzten Notiz einen Aufsatz schreibt).
/// Bewusst identisch zum bisherigen, unveränderten `DEFAULT_MAX_TOKENS` aus
/// `ai_providers::anthropic` — der Status quo für alle fünf Nebenaufrufe
/// bleibt exakt so, wie er heute schon ist, nur jetzt EXPLIZIT statt als
/// zufälliger Nebeneffekt des (bisher einzigen) Providerweiten Defaults.
pub(crate) const SIDE_CALL_MAX_TOKENS: u32 = 4096;

/// Spec 0046, Fund 4: Backend-seitige Grundsicherung gegen eine wartende
/// `Confirm`-Aktion, die niemals aufgelöst wird — "Tab schließen = wartende
/// Aktion ablehnen" (Spec 0017, Abschnitt 5) hängt am Frontend-State, den
/// ein Reload (Dev-Hot-Reload, Frontend-Neustart) verliert; ohne dieses
/// Timeout würde der `oneshot`-Kanal aus `ConfirmationRegistry` dann nie
/// aufgelöst und dieser Task ewig auf `rx.await` warten. Drei Tage (Issue
/// #2044, ADR 0038): ein Vorschlag vom Morgen soll abends noch bestätigt
/// werden können; nur der Fall „nie beantwortet" braucht eine Grenze, keine
/// technische Grenze bindet diese Wartezeit (anders als das kurze
/// MCP-Timeout aus Spec 0028, das einen *externen Tool-Aufrufer* betrifft).
/// Läuft es ab, gilt die Aktion als **abgelehnt** (fail-safe, s.
/// `handle_action_proposed`/`handle_note_update_suggested`), nie als
/// genehmigt. Die Host-Key-Bestätigung hat eine eigene, kürzere Grenze
/// (`SSH_HOST_KEY_CONFIRM_TIMEOUT`).
pub const PENDING_ACTION_CONFIRM_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(3 * 24 * 3600);

/// Host-key confirmation while connecting (Spec 0068, Teil 5b): stays at one
/// hour. A connection attempt waiting for it holds a half-open session, so
/// unlike an action proposal it should not linger for days.
pub const SSH_HOST_KEY_CONFIRM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3600);

/// Spec 0034, Abschnitt 4: "Jede Nachricht ... wird fortlaufend
/// geschrieben, sobald sie entsteht — kein Sammeln bis zum
/// Verbindungsende." Zentrale Stelle statt an jedem der zahlreichen
/// `history.push(...)`-Aufrufer einzeln zu duplizieren — sonst reicht ein
/// vergessener Aufrufer, um eine Nachrichtenart lautlos nie zu
/// persistieren. Persistiert nur, wenn diese Session überhaupt an eine
/// `chat_sessions`-Zeile gebunden ist (`chat_session_store`/
/// `chat_session_id` beide `Some`, s. `Session`-Doc-Kommentar) — Tests
/// bleiben dadurch unverändert reines In-Memory-Verhalten. MCP-Herkunft
/// wird NICHT hier abgefangen (eine MCP-Aktion kann durchaus dieselbe,
/// bereits persistierte Session eines offenen Menschen-Tabs mitnutzen, s.
/// `mcp_backend::AppMcpBackend::ensure_session`) — dafür gibt es
/// [`push_history_scoped`] mit explizitem `persist: false`.
///
/// Ein Persistenzfehler beendet den Chat-Turn nicht (nur geloggt) — ein
/// DB-Schreibfehler mitten in einer laufenden KI-Antwort dem Nutzer als
/// harten Turn-Abbruch zu zeigen wäre unverhältnismäßig; die Nachricht
/// bleibt im In-Memory-`SessionContext` in jedem Fall korrekt sichtbar,
/// nur ihre Persistenz fehlt dann für diesen einen Eintrag.
pub async fn push_history(session: &Session, message: ChatMessage) {
    push_history_scoped(session, message, true).await;
}

/// Wie [`push_history`], mit expliziter Kontrolle darüber, ob die
/// Nachricht auch persistiert wird (Spec 0040, Abschnitt 4): `persist:
/// false` für MCP-Herkunft — Spec 0034, Abschnitt 10 verlangt, dass
/// MCP-Aktionen keine persistierte, wiederaufnehmbare Historie erzeugen,
/// selbst wenn sie (weil bereits ein Tab für denselben Server offen ist,
/// s. `mcp_backend::AppMcpBackend::ensure_session`) dieselbe `Session` samt
/// `chat_session_id` eines Menschen-Tabs mitnutzen. Der In-Memory-
/// `SessionContext` wird in JEDEM Fall aktualisiert — nur der DB-
/// Schreibzugriff wird unterdrückt, s. Aufrufer in `handle_action_
/// proposed`/`handle_user_decision`/`execute_*`.
pub(crate) async fn push_history_scoped(session: &Session, message: ChatMessage, persist: bool) {
    {
        // MCP-Ausschluss aus der rollierenden Summary (Nachtrag zu Spec
        // 0057 §2.1): `mcp_origin_flags` wird IM SELBEN `context`-Lock wie
        // der `history.push` selbst gepflegt (atomar — kein anderer
        // `push_history_scoped`-Aufruf kann sich zwischen beide Pushes
        // schieben, s. `Session::mcp_origin_flags`-Doc-Kommentar).
        // `!persist` ist exakt dieselbe Bedingung, die auch den
        // `chat_messages`-Persistenz-Ausschluss steuert (Spec 0034 §10) —
        // dieselbe Quelle der Wahrheit, kein zweiter Mechanismus.
        let mut ctx = session.ai.context.lock().await;
        ctx.history.push(message.clone());
        // Spec 0088, A4.1: vergiftungstolerant — ein Panic hier liesse
        // `history` und `mcp_origin_flags` dauerhaft verschieden lang
        // zurück, und die Kompaktierung müsste jede Nachricht defensiv als
        // MCP-originiert behandeln (s. `group_mcp_flags_by_round`).
        ssh_manager_core::sync::lock_tolerating_poison(&session.safety.mcp_origin_flags)
            .push(!persist);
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
/// Redacts `content` itself (see [`redact_activity_content`]) — callers pass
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
/// Aufrufen derselben Sitzung. Alle Aufrufstellen (Haupt-Chat, Risiko-
/// Zweitmeinung, Einschleusungs-Check, Auto-Titel, Notiz-Vorschlag) sind
/// bereits strikt seriell — jede einzelne wird vollständig `.await`et,
/// bevor die nächste beginnt (s. Spec 0051, Teil-0-Diagnosebericht) —, aber
/// ohne jeden zeitlichen Abstand: eine Anfrage, die unmittelbar nach einem
/// 429 der vorherigen abgeschickt wird, trifft in der Praxis dasselbe
/// Rate-Limit-Fenster (im real reproduzierten Fall lagen nur 31ms
/// dazwischen). 300ms sind bewusst klein genug, um für den Nutzer nicht
/// spürbar zu sein (deutlich unter der Reaktionszeit, die ein Streaming-
/// Antwortbeginn ohnehin braucht), aber groß genug, um zwei App-intern
/// ausgelöste Anfragen aus demselben Burst zeitlich zu trennen.
const MIN_AI_REQUEST_SPACING: std::time::Duration = std::time::Duration::from_millis(300);

/// Wartet bei Bedarf, bis [`MIN_AI_REQUEST_SPACING`] seit dem letzten
/// `AiProvider::send()`-Aufruf dieser Sitzung vergangen ist, und
/// aktualisiert danach den Zeitstempel — s. `Session::ai_request_paced_at`-
/// Doc-Kommentar zur Begründung, warum dies unabhängig von der konkreten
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
/// (`session.ai_provider_budget`/`risk_second_opinion_budget`/
/// `injection_check_budget` — s. `Session`-Doc-Kommentare) und eine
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
        // Wartezeit unter 1s zu "in 0s…" abrunden (spec-reviewer Fund) —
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

/// Die Nutzer-Nachricht muss bereits vom Aufrufer in
/// `session.context.history` eingetragen worden sein (s.
/// `app_shell::commands::send_chat_message`). Läuft so lange in Folgerunden
/// weiter, wie die jeweils letzte Runde zu einem der vier Ausgänge aus Spec
/// 0021, Abschnitt 3 geführt hat (s. Moduldoc), höchstens aber
/// [`MAX_AUTO_FOLLOWUP_ROUNDS`] Runden, und bricht sofort ab, sobald
/// `Session::auto_continue_stop` gesetzt ist (Spec 0021, Abschnitt 5).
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
    // Issue #102: Sitzungs-Hinweis, falls die Zweitmeinung aktiviert war,
    // aber beim Verbinden nicht eingerichtet werden konnte.
    super::action_exec::announce_second_opinion_setup_failure(session, session_id, emitter);
    // Das Stopp-Flag wird NICHT hier zurückgesetzt, sondern in
    // `app_shell::commands::send_chat_message_impl` atomar mit dem Start des
    // Turns (Spec 0066, spec-reviewer-Fund: ein Reset erst hier, nach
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
            // Fence, selber Pfad wie `send_chat_message_impl`). Nur hier
            // UND in `send_chat_message_impl` entnommen, nie aus Tool-Output.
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

        // Spec 0080, A2, Klarstellung Q-BL-0259-01 (2026-09-24,
        // Variante b): "leere Runde" gilt nur für eine Runde, die eine
        // Nutzer-Nachricht beantwortet — Runde 1 dieses Turns (neue
        // Nachricht oder „Weiter") sowie jede spätere Runde, in die
        // gerade eingereihte Nutzer-Nachrichten eingespeist wurden. EINE
        // automatische Folgerunde nach einer ausgeführten oder geblockten
        // Aktion (Spec 0021, Abschnitt 3, Fall 4), die ohne Text endet,
        // bleibt bewusst still — das Aktions-Ergebnis-Kärtchen ist dort
        // bereits die Antwort, und A1s eigener Retry (im Provider, je
        // Anfrage) deckt eine wegen des Längenlimits leere Folgerunde
        // bereits unabhängig davon ab.
        let check_for_empty_response = round == 1 || injected_queued_messages;

        match run_one_round(
            session,
            session_id,
            emitter,
            profile_store,
            action_confirmations,
            check_for_empty_response,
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
            // spec-reviewer-Fund (Spec 0066): wurde in dieser Runde eine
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
    /// Mindestens eine Aktion wurde ausgeführt — eine Folgerunde folgt.
    Continue,
    /// Issue #604: the response held only invalid tool calls (feedback is in
    /// the history). One follow-up round lets the model correct itself.
    InvalidOnly,
    /// Runde regulär beendet (oder während des Streams gestoppt).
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
/// `check_for_empty_response` (Spec 0080, A2, Klarstellung Q-BL-0259-01):
/// `true` nur für eine Runde, die eine Nutzer-Nachricht beantwortet — der
/// Aufrufer [`run_chat_turn`] setzt das für Runde 1 eines Turns sowie für
/// jede Runde, in die gerade eingereihte Nutzer-Nachrichten eingespeist
/// wurden, `false` für jede automatische Folgerunde nach einer
/// ausgeführten/geblockten Aktion.
#[expect(clippy::cognitive_complexity, reason = "split planned")]
#[expect(clippy::too_many_lines, reason = "over 150 lines; split planned")]
async fn run_one_round(
    session: &Session,
    session_id: SessionId,
    emitter: &dyn EventEmitter,
    profile_store: &dyn ProfileStore,
    action_confirmations: &ConfirmationRegistry<ActionId, ActionUserDecision>,
    check_for_empty_response: bool,
) -> RoundOutcome {
    let mut request_context = session.ai.context.lock().await.clone();
    // spec-reviewer-Fund (Review dieses Schritts, Etappe 3): geklont statt
    // den `MutexGuard` über den (jetzt potenziell lange laufenden,
    // Zusammenfassungs-KI-Aufruf enthaltenden) `compact_for_send`-Aufruf
    // hinweg zu halten — ein Rust-Temporary in Argumentposition lebt sonst
    // bis zum Ende der GESAMTEN Anweisung, würde `system_context_parts`
    // also für die volle Dauer des `.await` sperren und jeden
    // gleichzeitigen Lese-/Schreibzugriff (z. B. `send_chat_message_impl`
    // bei einer neuen Nutzer-Nachricht in einem anderen Tab derselben
    // Sitzung) bis zu `SUMMARY_CALL_TIMEOUT` blockieren.
    let system_context_parts = session.ai.system_context_parts.lock().await.clone();
    // Spec 0057, §3: "vor jedem `AiProvider::send()`-Aufruf" — kompaktiert
    // nur die an den Provider gesendete Kopie, die gespeicherte Historie in
    // `session.context`/der DB bleibt unangetastet (s.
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
    let round = if check_for_empty_response {
        ssh_manager_core::ai::ChatRound::First
    } else {
        ssh_manager_core::ai::ChatRound::FollowUp
    };
    let purpose = ssh_manager_core::ai::AiRequestPurpose::ChatTurn(round);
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
    let mut executed_action = false;
    // Issue #545: a question ends the turn, even if another action ran.
    let mut question_asked = false;
    // Spec 0080, A2: unabhängig von `text_buffer` (das ein `ActionProposed`
    // schon vorher per `flush_text_buffer` leert) und von `executed_action`
    // (die nur eine tatsächlich AUSGEFÜHRTE Aktion zählt) — A2 verlangt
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
    // Spec 0068, Teil 4 (Review-Fund): wurde eine Aktion DIESER Antwort
    // abgelehnt/blockiert, läuft keine weitere Aktion derselben Antwort mehr
    // ohne Rückfrage (s. `handle_action_proposed`).
    let response_had_rejection = std::sync::atomic::AtomicBool::new(false);

    // Diagnose "KI antwortet nicht" (2026-09, Nutzerbericht): grenzt ein,
    // ob dieser `run_one_round`-Task hier überhaupt zum ersten Poll des
    // Streams kommt (ein Live-Repro zeigte: `log_outgoing_context` in
    // `ai-providers` feuerte, aber laut `lsof` nie eine Verbindung zum
    // Provider — diese Zeile grenzt ein, ob der Abbruch schon VOR diesem
    // Punkt liegt, z. B. beim vorherigen `wait_for_ai_request_slot`/
    // `compact_for_send`, oder erst im Stream selbst).
    tracing::debug!(session_id = %session_id, "about to poll AI provider stream for the first time");

    // Issue #1639: open provider questions end as cancelled on every exit.
    let _open_confirmations = super::provider_notices::OpenConfirmationsGuard {
        session,
        session_id,
        emitter,
    };
    let mut long_user_wait = false;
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
                long_user_wait |= trace.exclude_user_wait(wait_started);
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
                // `executed_action` unten, das nur die tatsächliche
                // Ausführung für die Auto-Folgerunden-Logik zählt).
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
                    // spec-reviewer-Fund (Runde 1, Spec 0096): Dieser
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
                let executed = handle_action_proposed(
                    session,
                    session_id,
                    action,
                    emitter,
                    &NoApprovalObserver,
                    profile_store,
                    action_confirmations,
                    ActionOrigin::Internal,
                    &response_had_rejection,
                )
                .await;
                long_user_wait |= trace.exclude_user_wait(wait_started);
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
                // Spec 0080, A2, Klarstellung Q-BL-0259-01 (Variante b): nur
                // bei `Done` (nicht bei `TextTruncated`/`Error`, s.
                // jeweiliger Zweig), nur wenn diese Runde wirklich nichts
                // hervorgebracht hat, UND nur, wenn diese Runde überhaupt
                // eine Nutzer-Nachricht beantwortet (`check_for_empty_
                // response`, s. Funktions-Doc-Kommentar) — eine automatische
                // Folgerunde nach einer ausgeführten/geblockten Aktion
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
            AiEvent::Error(err)
                if long_user_wait && !matches!(err, AiError::TotalDeadline { .. }) =>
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
    }
}

/// Issue #694: no AI request lasts longer than this, however much content
/// keeps arriving.
pub(crate) const TOTAL_REQUEST_DEADLINE: std::time::Duration = std::time::Duration::from_secs(600);

/// A wait for a user decision at least this long: a provider may drop the
/// stream during it (waits can last days, `PENDING_ACTION_CONFIRM_TIMEOUT`),
/// so a stream error after it is not shown as an error card (Issue #2044).
const LONG_USER_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// Issue #694: timing and log lines of one AI request. Logs carry the request
/// id, durations and the outcome only, never prompt or answer text.
struct RequestTrace {
    started: tokio::time::Instant,
    deadline: tokio::time::Instant,
    first_content_logged: bool,
}

impl RequestTrace {
    fn new() -> Self {
        let started = tokio::time::Instant::now();
        Self {
            started,
            deadline: started + TOTAL_REQUEST_DEADLINE,
            first_content_logged: false,
        }
    }

    /// The time a user decision took does not count toward the deadline: it
    /// limits how long the AI request itself runs, not how long a person
    /// takes to answer (those waits have their own bound,
    /// `PENDING_ACTION_CONFIRM_TIMEOUT`).
    /// Returns whether the wait was long enough that the provider may have
    /// closed the stream meanwhile (`LONG_USER_WAIT`).
    fn exclude_user_wait(&mut self, wait_started: tokio::time::Instant) -> bool {
        let waited = wait_started.elapsed();
        self.deadline += waited;
        waited >= LONG_USER_WAIT
    }

    fn log_first_content(&mut self, session: &Session) {
        if self.first_content_logged {
            return;
        }
        self.first_content_logged = true;
        tracing::info!(
            request_id = ?session.ai.provider.last_request_id(),
            time_to_first_content_ms = self.started.elapsed().as_millis() as u64,
            "AI request: first content received",
        );
    }

    fn log_finished(&self, session: &Session, outcome: &'static str) {
        tracing::info!(
            request_id = ?session.ai.provider.last_request_id(),
            duration_ms = self.started.elapsed().as_millis() as u64,
            outcome,
            "AI request finished",
        );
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
    // Spec 0057, §1.1, vierter Punkt: "KI-Nachricht". Immer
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
