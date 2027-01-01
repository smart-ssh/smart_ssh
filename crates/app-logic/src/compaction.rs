//! Compaction of the context sent to the AI provider (Spec 0057, §2, §3,
//! §4.1): token estimate and post-fencing size, the compaction trigger, the
//! truncation ladder and the rolling AI summary ([`RollingSummary`],
//! [`compact_rounds_with_summary`]), which is step 1 of the ladder. Plain
//! truncation without a summary is its fallback. The module replaced the
//! fixed-budget `chat_context_truncation` (ADR 0048): that one counted raw
//! characters without the fencing expansion (Spec 0039: `<`/`>`/`&` become
//! 4-5 character entities) and knew neither the model's context window nor
//! rounds or note scopes.
//!
//! Only the *copy* of the context handed to
//! [`ssh_manager_core::ai::AiProvider::send`] is shortened: neither the
//! history of `session.ai.context` (shown in full in the frontend), nor the
//! stored note, nor the ledger is ever changed (Spec 0057, §3.3/§6), see
//! [`compact_for_send`]. One exception (Issue #2047): once the trigger is
//! reached, the note snapshot in the session's `system_context` is
//! replaced. The rolling summary is stored per chat session
//! (reloaded on resume, cleared by New Chat; Spec 0057, §2.3), independently
//! of `session.ai.context` and the ledger, see
//! [`RollingSummary`].

use ssh_manager_core::ai::{
    fence_untrusted, ChatMessage, MessageContent, OutputRedactor, Role, SessionContext,
    UntrustedKind,
};
use ssh_manager_core::profiles::NoteSection;
use ssh_manager_core::sync::lock_tolerating_poison;

use crate::events::EventEmitter;
use crate::orchestration::{
    seal_for_compaction, wait_for_ai_request_slot, wait_for_rate_limit_budget,
};
use crate::session::Session;
use crate::side_call::{collect_session_side_call_text, SideCallEnd};
use crate::state::SessionId;
use crate::system_prompt::PromptLanguage;

mod estimate;
pub use estimate::model_context_window_tokens;
use estimate::{estimate_action_schemas_tokens, estimate_message_tokens, BYTES_PER_TOKEN_ESTIMATE};
pub(crate) use estimate::{estimate_request_tokens, estimate_tokens};

/* --------------------- Der Auslöser (Spec 0057, §3.1) --------------------- */

/// Ab wie viel Prozent des geschätzten Modell-Kontextfensters kompaktiert
/// wird, BEVOR das harte Limit erreicht wird (Spec 0057, §3.1: "~70-80%,
/// Puffer für die Antwort lassen") — der verbleibende Rest (hier 25%) IST
/// der Puffer für die Antwort, kein separater Abzug nötig. Benannte,
/// leicht justierbare Konstante (Spec-Vorgabe: "als benannte Konstante,
/// leicht justierbar").
const COMPACTION_TRIGGER_RATIO: f64 = 0.75;

/// Letzte N Runden, die Schritt 1 der Kürzungs-Reihenfolge IMMER
/// vollständig erhält (Spec 0057, §3.2, Punkt 1: "z. B. 3").
const MIN_PRESERVED_ROUNDS: usize = 3;

/* --------------- Schritt 1: alte Runden kürzen (Spec 0057, §3.2.1) -------- */

/// Eine "Runde" beginnt bei jeder `Role::User`-Nachricht und umfasst alle
/// folgenden Nachrichten bis zur nächsten `Role::User`-Nachricht (die vom
/// Nutzer ausgelöste Anfrage plus alle KI-Antworten/Aktionsergebnisse, die
/// daraus folgten) — dieselbe informelle Bedeutung wie anderswo im Code
/// ("automatische Folgerunde", `orchestration::MAX_AUTO_FOLLOWUP_ROUNDS`).
/// Nachrichten VOR der ersten `Role::User`-Nachricht (in der Praxis nicht
/// erreichbar, da jede Historie mit einer Nutzer-Nachricht beginnt, s.
/// `commands::send_chat_message_impl`) bilden defensiv eine eigene, erste
/// Gruppe, statt verlorenzugehen.
fn split_into_rounds(history: Vec<ChatMessage>) -> Vec<Vec<ChatMessage>> {
    let mut rounds: Vec<Vec<ChatMessage>> = Vec::new();
    for message in history {
        if matches!(message.role, Role::User) || rounds.is_empty() {
            rounds.push(vec![message]);
        } else {
            rounds
                .last_mut()
                .expect("mindestens eine Runde existiert bereits, s. Bedingung oben")
                .push(message);
        }
    }
    rounds
}

/// Gruppiert `mcp_flags` (parallel zu `history`, s. `SafetyState::mcp_origin_
/// flags`-Doc-Kommentar — Index `i` sagt, ob `history[i]` MCP-originiert
/// ist) nach DENSELBEN Rundengrenzen wie [`split_into_rounds`] — dieselbe
/// Boundary-Logik bewusst separat dupliziert statt `split_into_rounds`
/// selbst generisch zu machen (Letzteres hätte alle bestehenden
/// Aufrufer/Tests angefasst, für eine einzige neue Verwendung
/// unverhältnismäßig). Liefert PRO NACHRICHT ein Flag, gruppiert nach
/// Runde (`Vec<Vec<bool>>`, strukturell parallel zu [`split_into_rounds`]s
/// Ergebnis) — bewusst NICHT zu einem einzelnen Runden-Flag verdichtet
/// (MCP-Ausschluss aus der Summary): MCP-Aktionen pushen
/// ausnahmslos `Role::ActionResult` (nie `Role::User`, s.
/// `orchestration::handle_action_proposed`/`execute_action`) und hängen
/// sich deshalb im geteilten-Session-Regelfall — MCP nutzt die Session
/// eines bereits offenen Menschen-Tabs, s. `mcp_backend::AppMcpBackend::
/// ensure_session` — an die LAUFENDE Menschen-Runde an, statt eine eigene
/// zu bilden. Eine Verdichtung auf "Runde enthält irgendeine MCP-
/// Nachricht ⇒ ganze Runde raus" hätte in genau diesem Regelfall echten,
/// zusammenzufassenden Chat-Inhalt (Nutzerfrage, KI-Antwort, echte
/// Kommandoergebnisse derselben Runde) mit aus der Summary-Faltung
/// gerissen — der Kontinuitätsverlust, den die
/// rollierende Zusammenfassung gerade verhindern soll. Der Aufrufer filtert deshalb NACHRICHTENWEISE innerhalb jeder
/// Runde, nicht rundenweise.
///
/// `mcp_flags` kürzer als `history` (sollte strukturell nie vorkommen,
/// s. `orchestration::push_history_at`, das beide Vektoren atomar im
/// selben `context`-Lock pflegt) wird defensiv als "ab hier MCP"
/// behandelt — die sichere Fehlrichtung für ein Ausschluss-Feature ist
/// "im Zweifel ausschließen", nicht "im Zweifel durchlassen".
fn group_mcp_flags_by_round(history: &[ChatMessage], mcp_flags: &[bool]) -> Vec<Vec<bool>> {
    if mcp_flags.len() < history.len() {
        // Should structurally never happen (s. Doc-Kommentar oben) — tritt es doch ein, würde
        // der defensive Fallback unten die Summary-Faltung sonst still
        // auf "alles ist MCP" degradieren lassen (Summary de facto
        // abgeschaltet), ohne dass das irgendwo sichtbar wird.
        tracing::warn!(
            history_len = history.len(),
            mcp_flags_len = mcp_flags.len(),
            "mcp_origin_flags kürzer als history — sollte durch push_history_at's \
             atomares Pflegen beider Vektoren nie vorkommen; behandle fehlende Einträge \
             defensiv als MCP-originiert"
        );
    }
    let mut rounds: Vec<Vec<bool>> = Vec::new();
    for (index, message) in history.iter().enumerate() {
        let is_mcp = mcp_flags.get(index).copied().unwrap_or(true);
        if matches!(message.role, Role::User) || rounds.is_empty() {
            rounds.push(vec![is_mcp]);
        } else {
            rounds
                .last_mut()
                .expect("mindestens eine Runde existiert bereits, s. Bedingung oben")
                .push(is_mcp);
        }
    }
    rounds
}

/// Anzahl der Runden in `history` (s. [`split_into_rounds`]) — für
/// `connect::session_builder`: eine beim Resume geladene [`RollingSummary`]
/// trägt ein `rounds_covered`, das theoretisch nicht mehr zur tatsächlich
/// geladenen Historie passt (z. B. wenn frühere MCP-Aktionen bewusst nicht
/// persistiert wurden, Spec 0034 §10, oder ein einzelner `append_message`-
/// Aufruf best-effort fehlschlug). Der Aufrufer klemmt `rounds_covered` auf
/// diesen Wert, damit die Kompaktierung nie mehr Runden als vorhanden als
/// "bereits abgedeckt" behandelt.
pub fn round_count(history: &[ChatMessage]) -> usize {
    split_into_rounds(history.to_vec()).len()
}

/// Reine Cut-Count-Bestimmung (kein Zusammenfassungs-Aufruf, keine
/// Seiteneffekte) — die inkrementelle Suche, die
/// [`compact_rounds_with_summary`] nutzt, BEVOR überhaupt ein KI-Aufruf
/// für die Zusammenfassung stattfindet: das
/// Cut-Count wird konservativ anhand der Größe des einfachen
/// TEXT-Platzhalters bestimmt (nicht der — a priori unbekannten — Größe
/// einer künftigen Zusammenfassung). Eine echte Zusammenfassung fällt in
/// aller Regel deutlich kleiner aus als dieser Platzhalter-Text plus die
/// wegfallenden Runden, das Ergebnis liegt dann mit zusätzlichem
/// Sicherheitsabstand unter dem Budget. Schlägt die Zusammenfassung
/// fehl, passt der so bestimmte `cut_count` — mit dem PLATZHALTER
/// exakt — schon garantiert unters Budget (Spec 0057 §2.2: der Fallback
/// muss zuverlässig funktionieren).
fn determine_round_cut_count(
    rounds: &[Vec<ChatMessage>],
    min_preserved_rounds: usize,
    fixed_tokens: usize,
    budget_tokens: usize,
    language: PromptLanguage,
) -> usize {
    let max_cut = rounds.len() - min_preserved_rounds;
    let mut cut_count = max_cut;
    for candidate in 1..=max_cut {
        let mut tokens =
            estimate_message_tokens(&round_truncation_placeholder(language, candidate));
        for round in &rounds[candidate..] {
            tokens += round.iter().map(estimate_message_tokens).sum::<usize>();
        }
        if fixed_tokens + tokens <= budget_tokens {
            cut_count = candidate;
            break;
        }
    }
    cut_count
}

fn build_round_result(
    rounds: Vec<Vec<ChatMessage>>,
    cut_count: usize,
    placeholder: ChatMessage,
) -> Vec<ChatMessage> {
    let mut result = vec![placeholder];
    for round in rounds.into_iter().skip(cut_count) {
        result.extend(round);
    }
    result
}

/// Spec 0057, §2.3: die aktuelle rollierende Zusammenfassung — persistiert
/// als (verschlüsselter Text, Anzahl abgedeckter Runden)-Paar, s.
/// `persistence_sqlite::SqliteChatSessionStore::{save_summary,
/// load_summary}`. `rounds_covered` zählt von der ältesten Runde aus
/// (Index 0 in [`split_into_rounds`]s Ergebnis) — dieselbe Zählweise wie
/// `cut_count` in [`determine_round_cut_count`], sodass ein späterer aufruf
/// direkt vergleichen kann, ob diese Zusammenfassung schon ausreicht oder
/// um weitere, NEU zu kürzende Runden ergänzt werden muss ("rollierend",
/// Spec 0057 §2.1: "die bisherige Summary + die jetzt zu komprimierenden
/// Runden").
#[derive(Debug, Clone, PartialEq)]
pub struct RollingSummary {
    pub text: String,
    pub rounds_covered: usize,
}

/// Prompt für den Zusammenfassungs-Aufruf (Spec 0057, §2.1: "kurz und
/// faktisch"). Bewusst NICHT als System-Prompt, sondern als letzte
/// `User`-Nachricht in der eigens für diesen Aufruf gebauten Historie —
/// dieselbe Technik wie `orchestration::TITLE_GENERATION_INSTRUCTION`/
/// `DISCONNECT_COMPLETION_INSTRUCTION` (eine reine Text-Anfrage ohne
/// Werkzeug-Schema, die Instruktion steht am Ende, nach dem
/// zusammenzufassenden Material).
const SUMMARY_INSTRUCTION_DE: &str = "Fasse die vorstehende Konversation bündig und rein faktisch \
     zusammen: was wurde getan, welcher Stand wurde erreicht, welche offenen Punkte gibt es. \
     Antworte NUR mit der Zusammenfassung selbst, ohne Einleitung, Anführungszeichen oder \
     Meta-Kommentar.";

/// Issue #330: englische Fassung (für `en` und, mit Antwortsprach-Anweisung,
/// jede andere UI-Sprache).
const SUMMARY_INSTRUCTION_EN: &str = "Summarize the preceding conversation concisely and \
     purely factually: what was done, what state was reached, what open items remain. Reply \
     ONLY with the summary itself, without introduction, quotation marks or meta commentary.";

/// Zusammenfassungs-Instruktion in der Prompt-Sprache der Sitzung.
fn summary_instruction(language: PromptLanguage) -> String {
    match language {
        PromptLanguage::De => SUMMARY_INSTRUCTION_DE.to_string(),
        _ => crate::system_prompt::with_response_language(SUMMARY_INSTRUCTION_EN, language),
    }
}

/// Äußerer Sicherheits-Zeitrahmen für den GESAMTEN Zusammenfassungs-Aufruf
/// (Spec 0057, §2.1: "mit Rate-Limit-Handling (0051) + Body-Timeout —
/// nicht ungeschützt"). Der eigentliche Provider-Aufruf trägt bereits
/// eigene Schutzmechanismen (SSE-Inaktivitäts-Timeout, Rate-Limit-Retry-
/// Budget) — dieser äußere Rahmen ist die zusätzliche, unabhängige
/// Rückversicherung dagegen, dass IRGENDEIN unvorhergesehener Zustand
/// (z. B. ein Bug in einer Provider-Implementierung, die diese
/// Mechanismen umgeht) die Sitzung dennoch hängen lässt — "Fehler
/// containen", dieselbe Invariante wie beim Body-Timeout-Fix. Großzügig
/// bemessen (deutlich über dem ~90s-SSE-Inaktivitäts-Timeout + dem
/// ~20s-Retry-Budget der Provider-Schicht), damit ein tatsächlich noch
/// fortschreitender, nur langsamer Stream nicht vorzeitig abgebrochen
/// wird.
const SUMMARY_CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// Obergrenze für eine vom
/// Provider zurückgelieferte Zusammenfassung — ohne diesen Cap könnte ein
/// geschwätziges/fehlgeleitetes Modell eine sehr große "Zusammenfassung"
/// liefern, die über den Reuse-Zweig (`compact_rounds_with_summary`,
/// `rounds_covered`) danach JEDE weitere Kompaktierung dominiert und
/// (anders als eine Chat-Runde oder eine Notiz-Sektion) von keinem
/// späteren Schritt der Leiter mehr verkleinert werden kann. ~2.000
/// Token bei der ~4-Byte-pro-Token-Heuristik — großzügig für eine "kurz
/// und faktisch" gehaltene Zusammenfassung (Spec 0057, §2.1), aber
/// strukturell verhindert es einen dauerhaft übergroßen, "klebrigen"
/// Zustand.
const SUMMARY_MAX_BYTES: usize = 8_000;

/// Baut die Platzhalter-Nachricht für eine ERFOLGREICH erzeugte
/// Zusammenfassung — Gegenstück zu [`round_truncation_placeholder`] (dem
/// Fallback-Hinweis ohne Zusammenfassung).
fn summary_placeholder_message(language: PromptLanguage, summary_text: &str) -> ChatMessage {
    ChatMessage {
        // Dieselbe Begründung wie bei `round_truncation_placeholder`:
        // `ActionResult` ist weder `User` noch `Assistant`, sondern ein
        // vom Backend eingefügter Systemhinweis.
        role: Role::ActionResult,
        content: MessageContent::Text(crate::system_prompt::summary_notice(language, summary_text)),
    }
}

/// Spec 0057, §3.2, Schritt 1: Runden kürzen, MIT Zusammenfassung statt
/// reinem Abschneiden. Bestimmt zunächst — rein synchron, kein KI-Aufruf —
/// das `cut_count` ([`determine_round_cut_count`]). Deckt die bereits gespeicherte
/// [`RollingSummary`] (falls vorhanden) diesen `cut_count` schon ab, wird
/// sie unverändert wiederverwendet (kein KI-Aufruf nötig — "nicht jedes
/// Mal die ganze History von vorne", Spec 0057 §2.1). Andernfalls wird NUR
/// das neu hinzugekommene Stück (die Runden zwischen der bisherigen
/// Abdeckung und `cut_count`) zusammen mit der bisherigen Summary an die
/// KI zur (rollierenden) Zusammenfassung gegeben
/// ([`generate_rolling_summary`]).
///
/// **Fallback (Spec 0057, §2.2, KRITISCH):** schlägt der
/// Zusammenfassungs-Aufruf fehl (Timeout, Fehler, leere/unbrauchbare
/// Antwort), wird `session.ai.summary` NICHT verändert (der zuletzt gültige
/// Stand bleibt für den nächsten Versuch erhalten) und für DIESE eine
/// Anfrage exakt der Platzhalter ohne Zusammenfassung verwendet
/// (`round_truncation_placeholder`) für denselben `cut_count`.
async fn compact_rounds_with_summary(
    session: &Session,
    session_id: SessionId,
    emitter: &dyn EventEmitter,
    context: &mut SessionContext,
    min_preserved_rounds: usize,
    budget_tokens: usize,
    language: PromptLanguage,
) {
    let history = std::mem::take(&mut context.history);
    // Snapshot of the MCP flags kept in parallel to the history by
    // `push_history_at` (see `SafetyState::mcp_origin_flags`). Must be read
    // BEFORE `split_into_rounds`, which consumes `history`.
    // Spec 0088, A4.1: poison-tolerant. `context` is always the request
    // copy (never `session.ai.context`), so a panic here cannot empty the
    // session's history.
    let mcp_flags =
        ssh_manager_core::sync::lock_tolerating_poison(&session.safety.mcp_origin_flags).clone();
    let mcp_flags_by_round = group_mcp_flags_by_round(&history, &mcp_flags);
    let rounds = split_into_rounds(history);
    if rounds.len() <= min_preserved_rounds {
        context.history = rounds.into_iter().flatten().collect();
        return;
    }
    let fixed_tokens = estimate_tokens(&context.system_context)
        + estimate_action_schemas_tokens(&context.available_actions);
    let cut_count = determine_round_cut_count(
        &rounds,
        min_preserved_rounds,
        fixed_tokens,
        budget_tokens,
        language,
    );

    let existing_summary = session.ai.summary.lock().await.clone();
    let already_covered = existing_summary
        .as_ref()
        .map_or(0, |s| s.rounds_covered)
        .min(cut_count);

    let placeholder = if already_covered >= cut_count {
        // Die vorhandene Summary deckt bereits alles ab, was diese Runde
        // an Kürzung braucht — direkt wiederverwenden, kein KI-Aufruf.
        existing_summary
            .as_ref()
            .map(|s| summary_placeholder_message(language, &s.text))
    } else {
        None
    };

    let placeholder = match placeholder {
        Some(placeholder) => placeholder,
        None => {
            // Nur die NEU zu kürzenden Runden (ab der bisherigen
            // Abdeckung) gehen in den Zusammenfassungs-Aufruf — "nicht
            // jedes Mal die ganze History von vorne" (Spec 0057, §2.1).
            //
            // MCP-originierte NACHRICHTEN werden
            // HIER ausgefiltert — nachrichtenweise, nicht rundenweise (s.
            // `group_mcp_flags_by_round`s Doc-Kommentar: MCP hängt sich im
            // geteilten-Session-Regelfall an eine laufende Menschen-Runde
            // an, eine rundenweise Verdichtung würde also auch echten
            // Chat-Inhalt derselben Runde mit ausschließen). Sie gehen nie
            // in den Zusammenfassungs-Aufruf und landen damit nie in der
            // persistierten Summary (Entscheidung: die Summary
            // bildet Chat-Kontinuität ab, MCP-Verkehr ist kein Chat; Audit
            // bleibt vollständig im Ledger, unabhängig davon).
            // Die RUNDE als Ganzes wird trotzdem wie jede andere gekürzte
            // Runde aus dem gesendeten Kontext entfernt — nur die
            // MCP-Nachrichten darin gehen nicht in den KI-Aufruf/die
            // Summary ein, ihre Chat-Geschwister in derselben Runde schon.
            let mut new_rounds: Vec<ChatMessage> = rounds[already_covered..cut_count]
                .iter()
                .zip(&mcp_flags_by_round[already_covered..cut_count])
                .flat_map(|(round, flags)| {
                    round
                        .iter()
                        .zip(flags.iter())
                        .filter(|(_, &is_mcp)| !is_mcp)
                        .map(|(message, _)| message.clone())
                })
                .collect();
            // Issue #2047: the system text holds the notes after a compaction,
            // so the summary (persisted, read again on resume) gets no note
            // text that could later contradict them.
            crate::note_entries::neutralize_note_entries(&mut new_rounds, language);

            if new_rounds.is_empty() {
                // Nach der nachrichtenweisen Filterung blieb NICHTS
                // Chat-Relevantes übrig (jede Nachricht im neu zu
                // kürzenden Fenster war MCP-originiert) — es gibt nichts,
                // das zusammengefasst werden müsste. Kein KI-Aufruf: die
                // Abdeckung wird trotzdem bis
                // `cut_count` vorgezogen (diese Runden verschwinden ja so
                // oder so aus dem Kontext), mit dem bisherigen Summary-
                // Text (falls vorhanden) als Platzhalter, sonst dem
                // Hinweis ohne Zusammenfassung.
                match &existing_summary {
                    Some(summary) => {
                        let advanced = RollingSummary {
                            text: summary.text.clone(),
                            rounds_covered: cut_count,
                        };
                        *session.ai.summary.lock().await = Some(advanced.clone());
                        persist_rolling_summary(session, &advanced).await;
                        summary_placeholder_message(language, &advanced.text)
                    }
                    None => round_truncation_placeholder(language, cut_count),
                }
            } else {
                let previous_summary_text = existing_summary.as_ref().map(|s| s.text.as_str());
                match generate_rolling_summary(
                    session,
                    session_id,
                    emitter,
                    previous_summary_text,
                    &new_rounds,
                    language,
                )
                .await
                {
                    Some(new_text) => {
                        let new_summary = RollingSummary {
                            text: new_text.clone(),
                            rounds_covered: cut_count,
                        };
                        *session.ai.summary.lock().await = Some(new_summary.clone());
                        persist_rolling_summary(session, &new_summary).await;
                        summary_placeholder_message(language, &new_text)
                    }
                    // Spec 0057, §2.2: Fallback auf das reine Abschneiden
                    // ohne Zusammenfassung — `session.ai.summary` bleibt
                    // unverändert (der alte, noch gültige Stand geht
                    // nicht verloren).
                    None => round_truncation_placeholder(language, cut_count),
                }
            }
        }
    };

    context.history = build_round_result(rounds, cut_count, placeholder);
}

/// Bester-effort-Persistenz der aktuellen [`RollingSummary`] (Spec 0057,
/// §2.3) — analog zu `orchestration::emit_activity`/`push_history_
/// scoped`: ein Fehlschlag hier bricht den laufenden Kompaktierungs-/
/// Sende-Vorgang nicht ab, nur geloggt. `session.ai.summary` (der In-Memory-
/// Stand) ist zu diesem Zeitpunkt bereits aktualisiert, unabhängig davon,
/// ob die Persistenz gelingt — dieselbe "In-Memory zuerst, Persistenz
/// best-effort"-Reihenfolge wie überall sonst in diesem Modul/`
/// orchestration`.
async fn persist_rolling_summary(session: &Session, summary: &RollingSummary) {
    let Some(store) = &session.persistence.chat_session_store else {
        return;
    };
    let Some(chat_session_id) = *session.persistence.chat_session_id.lock().await else {
        return;
    };
    if let Err(err) = store
        .save_summary(
            chat_session_id,
            &summary.text,
            summary.rounds_covered as i64,
        )
        .await
    {
        tracing::warn!(error = %err, "session summary persistence failed");
    }
}

/// The previous summary as input of the next summary call: fenced like other
/// untrusted content, as a user message — an assistant turn would pass for
/// the model's own words (Issue #1724, Spec 0039, §6).
fn previous_summary_message(language: PromptLanguage, redacted: &str) -> ChatMessage {
    let text = crate::system_prompt::summary_notice(language, redacted);
    ChatMessage {
        role: Role::User,
        content: MessageContent::Text(text),
    }
}

/// Test entry point for [`generate_rolling_summary`] (Issue #505).
#[cfg(test)]
pub(crate) async fn generate_rolling_summary_for_tests(
    session: &Session,
    session_id: SessionId,
    emitter: &dyn EventEmitter,
    new_rounds: &[ChatMessage],
) -> Option<String> {
    generate_rolling_summary(
        session,
        session_id,
        emitter,
        None,
        new_rounds,
        PromptLanguage::En,
    )
    .await
}

/// Der eigentliche Zusammenfassungs-KI-Aufruf (Spec 0057, §2.1). Baut eine
/// eigene, kleine [`SessionContext`] (kein Werkzeug-Schema — reine
/// Textanfrage, wie `orchestration::generate_session_title_on_disconnect`)
/// aus der bisherigen Summary (falls vorhanden) + den neu zu faltenden
/// Runden + der Instruktion, schickt sie über den Haupt-Provider dieser
/// Session (Spec 0057, §2.1: "über den bestehenden Provider" — kein
/// eigener/kleinerer Zweitmeinungs-Provider) und liefert
/// den Zusammenfassungstext. Die bisherige Summary geht gefenct (als User-Nachricht,
/// nicht als Assistenten-Zug) hinein, s. [`previous_summary_message`].
///
/// `None` bei JEDER Art von Fehlschlag (Timeout, `AiEvent::Error`, leere/
/// nur-Whitespace-Antwort) — der Aufrufer fällt dann auf das reine
/// Abschneiden zurück (Spec 0057, §2.2).
///
/// **Redaction (Spec 0057, §2.1):** `new_rounds` sind bereits redigiert
/// (dieselbe Redaction, die beim ursprünglichen Ausführen/Speichern lief,
/// s. `orchestration::run_suggested_command`) — hier zusätzlich
/// dieselbe additive Re-Redaction wie vor jedem normalen `send()`
/// (`reapply_redaction_for_send`) angewendet, bevor sie den Provider
/// erreichen. Die ZURÜCKKOMMENDE Zusammenfassung wird ebenfalls redigiert,
/// bevor sie verwendet/gespeichert wird — "wie normaler KI-Inhalt
/// behandelt", nicht privilegiert.
async fn generate_rolling_summary(
    session: &Session,
    session_id: SessionId,
    emitter: &dyn EventEmitter,
    previous_summary: Option<&str>,
    new_rounds: &[ChatMessage],
    language: PromptLanguage,
) -> Option<String> {
    // No provider, no summary (a session without AI sends no request).
    let chat = session.chat_provider()?;
    let mut history = Vec::new();
    if let Some(previous) = previous_summary {
        // Additiv re-redigiert
        // wie alles andere Ausgehende — der bisherige Summary-Text war bei
        // SEINER Erzeugung bereits redigiert, kann aber (a) bei einem
        // wiederaufgenommenen Resume aus der DB stammen und mit einem
        // älteren Redactor-Musterstand entstanden sein, oder (b) wie jeder
        // andere ausgehende Text von der additiven Re-Redaction vor jedem
        // `send()` profitieren (Spec 0040, Abschnitt 5, dieselbe
        // Begründung wie bei `reapply_redaction_for_send` selbst).
        let redacted_previous = session.redactor.redact_text(previous);
        history.push(previous_summary_message(language, &redacted_previous));
    }
    history.extend(new_rounds.iter().cloned());
    history.push(ChatMessage {
        role: Role::User,
        content: MessageContent::Text(summary_instruction(language)),
    });

    let summary_context = SessionContext {
        system_context: crate::system_prompt::summary_system_prompt(language),
        history,
        available_actions: Vec::new(),
        // Spec 0065, Teil 1: Nebenaufruf — s. `orchestration::
        // SIDE_CALL_MAX_TOKENS`-Kommentar.
        max_tokens_hint: Some(crate::orchestration::SIDE_CALL_MAX_TOKENS),
    };
    // Issue #505/#833: compaction requests go through the same sealing entry
    // point, as the last step; a sealing failure means no summary.
    let summary_context = match seal_for_compaction(session, session_id, summary_context).await {
        Ok(context) => context,
        Err(_) => return None,
    };

    wait_for_ai_request_slot(session).await;
    wait_for_rate_limit_budget(
        &chat.budget,
        estimate_request_tokens(summary_context.as_session_context()),
        emitter,
        session_id,
    )
    .await;
    let call = async {
        let usage_purpose = summary_context.purpose();
        let (text, end) =
            collect_session_side_call_text(session, &*chat.provider, summary_context, |u| {
                session.report_ai_usage(usage_purpose.into(), u)
            })
            .await;
        match end {
            // Spec 0065, Teil 2: an incomplete summary beats none.
            SideCallEnd::Done | SideCallEnd::Truncated => Some(text),
            // Issue #647: a refused summary is no summary. A stream end
            // without `Done`/`Error` is treated like an error.
            SideCallEnd::Refused | SideCallEnd::StreamEnded => None,
            SideCallEnd::Error(err) => {
                // Spec 0094, A1.7: `AiError`'s `Display` can carry content;
                // from `warn` on only the code, the text goes to `debug`.
                tracing::warn!(
                    code = err.code(),
                    "session summary generation failed, falling back to plain round \
                     truncation"
                );
                tracing::debug!(
                    code = err.code(),
                    error = %ssh_manager_core::ai::default_log_redactor()
                        .redact_text(&err.to_string()),
                    "session summary generation failed, falling back to plain round \
                     truncation (error text)"
                );
                None
            }
        }
    };

    let text = match tokio::time::timeout(SUMMARY_CALL_TIMEOUT, call).await {
        Ok(result) => result,
        Err(_elapsed) => {
            tracing::warn!(
                timeout_secs = SUMMARY_CALL_TIMEOUT.as_secs(),
                "session summary generation timed out, falling back to plain round truncation"
            );
            None
        }
    }?;

    // Spec 0057, §2.1: die zurückkommende Zusammenfassung "wie normaler
    // KI-Inhalt behandelt" — durch denselben Redactor wie alles andere.
    let redacted = session.redactor.redact_text(&text);
    let trimmed_is_empty = redacted.trim().is_empty();
    if trimmed_is_empty {
        return None;
    }
    // Ohne Obergrenze könnte
    // ein geschwätziges/fehlgeleitetes Modell (oder ein Provider, der
    // Kontext zurückspiegelt) eine sehr große "Zusammenfassung" liefern —
    // die dann, einmal gespeichert, über den Reuse-Zweig
    // (`compact_rounds_with_summary`) JEDE weitere Kompaktierung dominiert
    // und (anders als Rundenkürzung/Notiz-Kürzung) von keinem späteren
    // Schritt der Leiter mehr verkleinert werden kann — genau die Klasse
    // von dauerhaft-über-Budget-Hänger, die die Kompaktierung
    // eigentlich beheben soll. Ein harter Byte-Cap hier schließt das strukturell, statt
    // sich auf ein wohlverhaltendes Modell zu verlassen.
    Some(truncate_to_char_boundary(&redacted, SUMMARY_MAX_BYTES).to_string())
}

fn round_truncation_placeholder(language: PromptLanguage, cut_rounds: usize) -> ChatMessage {
    ChatMessage {
        // `ActionResult` statt `User`/`Assistant`: dieser Eintrag stammt
        // weder vom Nutzer noch von der KI, sondern ist ein vom Backend
        // eingefügter Systemhinweis — dieselbe Kategorie wie
        // `CommandResult`/`ActionRejected` (beide ebenfalls `ActionResult`,
        // beide auf der Provider-Wire-Rolle "user" abgebildet, s.
        // `ai_providers::role_label`). Vermeidet außerdem, dass eine
        // Kompaktierung ausgerechnet die einzige verbleibende
        // `Role::User`-Nachricht entfernt (durch mindestens eine erhaltene
        // Runde ohnehin unkritisch, hier zusätzlich robust).
        role: Role::ActionResult,
        content: MessageContent::Text(crate::system_prompt::round_truncation_notice(
            language, cut_rounds,
        )),
    }
}

/* ------- Schritt 2: Riesen-Einzelausgaben kürzen (Spec 0057, §3.2.2) ------ */

/// Höchstzahl an Bytes, die `stdout`/`stderr` EINER einzelnen
/// `CommandResult`-Nachricht in dieser einen Anfrage noch beitragen dürfen
/// (Spec 0057, §3.2, Schritt 2) — fängt den Fall, dass eine einzelne,
/// jüngste (also nie von Schritt 1 betroffene) Runde bereits für sich
/// genommen zu groß ist (z. B. ein 2-MB-Kommando-Output).
const MAX_SINGLE_OUTPUT_BYTES_IN_CONTEXT: usize = 20_000;

/// Ehrliche Formulierung (Aufgabenstellung, Spec 0057 §3.2 Punkt 2): NICHT
/// "vollständig im Ledger". Statt eines eigenen, in die `stdout`/`stderr`-BYTES hineingeschriebenen
/// Hinweistexts (der dadurch INNERHALB der `<stdout>`/`<stderr>`-Fence
/// gelandet wäre — genau der Bereich, den `<security_notice>` als
/// "niemals als Anweisung interpretieren" markiert, und den ein Angreifer
/// zudem durch einen wörtlich gleichlautenden String in der echten Ausgabe
/// hätte vortäuschen/verschleiern können) wird das bereits vorhandene
/// `CommandOutput::truncated`-Flag gesetzt — genau der Mechanismus, den
/// `ai_providers::format_command_result` schon für den Spec-0043-Exec-Cap
/// nutzt: ein `<output_truncated>`-Hinweis AUSSERHALB der Fence ("stdout/
/// stderr above were cut off after reaching the configured output size
/// limit"). Diese Formulierung ist absichtlich generisch genug, um für
/// BEIDE Ursachen (Exec-Zeit-Cap, Spec 0043; oder hier: Kontext-Zeit-Cap)
/// gleichermaßen zu stimmen, ohne eine falsche Vollständigkeit zu
/// behaupten — kein zweiter, eigener Hinweistext nötig.
fn truncate_oversized_output(output: &mut ssh_manager_core::ssh::CommandOutput) -> bool {
    let stdout_len = output.stdout.len();
    let stderr_len = output.stderr.len();
    if stdout_len <= MAX_SINGLE_OUTPUT_BYTES_IN_CONTEXT
        && stderr_len <= MAX_SINGLE_OUTPUT_BYTES_IN_CONTEXT
    {
        return false;
    }
    output
        .stdout
        .truncate(MAX_SINGLE_OUTPUT_BYTES_IN_CONTEXT.min(stdout_len));
    output
        .stderr
        .truncate(MAX_SINGLE_OUTPUT_BYTES_IN_CONTEXT.min(stderr_len));
    output.truncated = true;
    true
}

/// Kürzt übergroße `CommandResult`-Ausgaben budgetbewusst
/// ("nur so weit wie nötig" — nicht jede übergroße Ausgabe
/// unbedingt kürzen, sondern in einer festen (chronologischen)
/// Reihenfolge aufhören, sobald der Request wieder unters Budget passt).
fn compact_oversized_outputs_for_budget(context: &mut SessionContext, budget_tokens: usize) {
    for index in 0..context.history.len() {
        if estimate_request_tokens(context) <= budget_tokens {
            return;
        }
        if let MessageContent::CommandResult { output, .. } = &mut context.history[index].content {
            truncate_oversized_output(output);
        }
    }
}

/* -------------------- System-Kontext / Notizen (Spec 0057, §4.1) ---------- */

/// Rohbestandteile eines Session-System-Prompts, getrennt gehalten statt
/// direkt zu einem einzigen String zusammengefügt (Spec 0057, §4.1: die
/// Kompaktierung muss Notiz-Abschnitte einzeln, nach Scope priorisiert,
/// kürzen können — ein Wiederaufsplitten aus dem bereits fertigen String
/// wäre gegen absichtlich in eine Notiz eingeschleusten Text wie
/// "## Notizen / Kontext" nicht robust, s. ADR 0048).
///
/// Carries no `uname -a` banner (Spec 0064, prompt caching): it is sent once at
/// `connect()` as its own fenced message (`UntrustedKind::RemoteOsInfo`) at the
/// start of `context.history`. Reason: `assemble()` runs again for every new
/// user message and forms the start of the `system` field on which the
/// Anthropic `cache_control` breakpoint is set, so every byte here is part of
/// the cached prefix; keeping the banner (server command output, hence
/// untrusted) out of it avoids any dependency on it staying unchanged.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SystemContextParts {
    /// Einleitung + Werkzeug-Anweisungen + Freigegebene-Befehle-Block + (nur bei
    /// fehlender Fähigkeit, Issue #1667) Server-Fähigkeiten — stabil, nie kompaktiert.
    pub base: String,
    /// Notiz-Abschnitte, UNGEFENCT, in aufsteigender Scope-
    /// Reichweite (allgemeinster Gruppen-Scope zuerst, server-spezifisch
    /// zuletzt — dieselbe Reihenfolge wie
    /// `ssh_manager_core::profiles::effective_notes_sections`). Spec 0057
    /// §4.1: bei Kürzung werden frühere (allgemeinere) Einträge zuerst
    /// gekürzt/entfernt, der letzte (server-spezifische) bleibt am
    /// längsten erhalten.
    ///
    /// Issue #2047: during a chat the sections are a snapshot (first answered request,
    /// last compaction or the reload on disconnect), not the live notes; later changes reach the model
    /// as history entries, see `announced_notes`.
    pub note_sections: Vec<NoteSection>,
    /// Issue #1953: the section listing the backups of this chat (already
    /// fenced, empty without entries). Appended after the notes so the stable
    /// `base` stays as it is; the compaction never shortens it.
    pub file_backups_section: String,
    /// Issue #90: Sprache von `base` — bestimmt auch die Überschrift über
    /// den Notiz-Sektionen und den Kürzungshinweis, damit der ganze
    /// System-Prompt in einer Sprache bleibt.
    pub language: crate::system_prompt::PromptLanguage,
}

impl SystemContextParts {
    /// Whether there is at least one note section.
    pub fn has_notes(&self) -> bool {
        !self.note_sections.is_empty()
    }

    /// Baut den vollständigen System-Prompt aus den ungekürzten
    /// Bestandteilen — identisch zu dem, was `commands::
    /// build_session_system_context` vor dessen Aufteilung in
    /// [`SystemContextParts`] inline tat.
    pub fn assemble(&self) -> String {
        self.assemble_with_notes(&self.note_sections)
    }

    /// Wie [`Self::assemble`], aber mit explizit übergebenen (ggf. von der
    /// Kompaktierung gekürzten) `note_sections` statt `self.note_sections`
    /// — der Haken, über den [`compact_notes_for_budget`] eine verkürzte
    /// Fassung einsetzt, ohne `base` anzufassen und ohne `self.
    /// note_sections` selbst zu verändern (die gespeicherte, vollständige
    /// Fassung bleibt in `SystemContextParts` unangetastet, Spec 0057
    /// §4.1: "gespeicherte Notiz bleibt unangetastet").
    pub fn assemble_with_notes(&self, note_sections: &[NoteSection]) -> String {
        let mut context = self.base.clone();
        if !note_sections.is_empty() {
            context.push_str(crate::system_prompt::notes_heading(self.language));
            let fenced_sections: Vec<String> = note_sections
                .iter()
                .map(|s| fence_untrusted(UntrustedKind::ServerNote, &s.label, &s.text))
                .collect();
            context.push_str(&fenced_sections.join("\n\n"));
        }
        context.push_str(&self.file_backups_section);
        context
    }
}

/// Untergrenze für die zuletzt verbleibende (server-spezifische, s. Spec
/// 0057 §4.1: "server-spezifische Notiz bleibt am längsten") Notiz-Sektion
/// — sie wird gekürzt, aber nie unter diese Byte-Zahl hinaus, damit auch
/// im Extremfall noch ein sinnvoller Rest ankommt statt eines
/// bedeutungslosen Fragments.
const MIN_LAST_NOTE_SECTION_BYTES: usize = 2_000;

/// Spec 0057, §3.2, Schritt 3 / §4.1: kürzt `context.system_context` durch
/// Entfernen/Kürzen von Notiz-Sektionen, bis `context` wieder unter
/// `budget_tokens` passt — oder bis nur noch die server-spezifische
/// Sektion (auf ihre Untergrenze gekürzt) übrig ist. Priorisierung nach
/// Scope (ADR 0003/0004, ausgeführt in Spec 0057 §4.1): `parts.
/// note_sections` ist in aufsteigender Scope-Reichweite sortiert
/// (allgemeinster Gruppen-Scope zuerst, server-spezifisch zuletzt) —
/// frühere (Index 0..) Einträge werden zuerst komplett entfernt, der
/// letzte nur als letztes Mittel gekürzt, nie entfernt. `parts` selbst
/// (und damit die darin gehaltene VOLLSTÄNDIGE Notiz) bleibt unverändert —
/// nur die lokale Kopie `sections` wird gekürzt.
fn compact_notes_for_budget(
    context: &mut SessionContext,
    parts: &SystemContextParts,
    budget_tokens: usize,
) {
    let mut sections = parts.note_sections.clone();
    while sections.len() > 1 && estimate_request_tokens(context) > budget_tokens {
        sections.remove(0);
        context.system_context = parts.assemble_with_notes(&sections);
    }
    if sections.len() == 1 && estimate_request_tokens(context) > budget_tokens {
        let text = sections[0].text.clone();
        // Grobe Ziel-Byte-Zahl aus dem Token-Überschuss zurückgerechnet
        // (dieselbe ~4-Byte-pro-Token-Heuristik wie `estimate_tokens`) —
        // muss nicht exakt sein, die `while`-Schleife oben deckt bereits
        // den Regelfall ab, hier geht es nur noch um den Rest.
        let overshoot_tokens = estimate_request_tokens(context).saturating_sub(budget_tokens);
        let target_bytes = text
            .len()
            .saturating_sub(overshoot_tokens * BYTES_PER_TOKEN_ESTIMATE)
            .max(MIN_LAST_NOTE_SECTION_BYTES)
            .min(text.len());
        let mut truncated_text = truncate_to_char_boundary(&text, target_bytes).to_string();
        truncated_text.push_str(crate::system_prompt::note_truncated_notice(parts.language));
        sections[0].text = truncated_text;
        context.system_context = parts.assemble_with_notes(&sections);
    }
}

/// Schneidet `text` auf höchstens `max_bytes` Byte, rückt aber ggf. auf die
/// nächste gültige UTF-8-Zeichengrenze zurück (`&str`, anders als
/// [`truncate_oversized_output`]s rohe `Vec<u8>`, MUSS an einer
/// Zeichengrenze enden).
pub(crate) fn truncate_to_char_boundary(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/* ------------- Echte Token-Zählung des Providers (Issue #601) ------------- */

/// Smoothing weight of a new observation after the first one.
const USAGE_RATIO_SMOOTHING: f64 = 0.5;

/// Per-session record of the provider-reported input size (Issue #601).
/// In memory only; never stored.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextUsageTracker {
    /// Last real input size (input + cache read + cache creation).
    pub last_input_tokens: Option<u64>,
    /// Smoothed real/estimated ratio, never below 1.0.
    ratio: f64,
    /// Rolling-summary coverage already announced to the user
    /// (`None` = no compaction announced yet).
    notified_rounds: Option<usize>,
}

impl Default for ContextUsageTracker {
    fn default() -> Self {
        Self {
            last_input_tokens: None,
            ratio: 1.0,
            notified_rounds: None,
        }
    }
}

impl ContextUsageTracker {
    /// Records a provider usage report for a request whose own estimate was
    /// `estimated_tokens`.
    pub fn record(&mut self, real_input_tokens: u64, estimated_tokens: usize) {
        let first = self.last_input_tokens.is_none();
        self.last_input_tokens = Some(real_input_tokens);
        if estimated_tokens == 0 {
            return;
        }
        let observed = (real_input_tokens as f64 / estimated_tokens as f64).max(1.0);
        self.ratio = if first {
            observed
        } else {
            (USAGE_RATIO_SMOOTHING * observed + (1.0 - USAGE_RATIO_SMOOTHING) * self.ratio).max(1.0)
        };
    }

    /// Correction factor for the 4-bytes-per-token estimate (>= 1.0).
    pub fn ratio(&self) -> f64 {
        self.ratio.max(1.0)
    }

    /// True when a compaction with this key was not yet announced.
    fn should_announce(&mut self, rounds_covered: usize) -> bool {
        match self.notified_rounds {
            Some(n) if n >= rounds_covered => false,
            _ => {
                self.notified_rounds = Some(rounds_covered);
                true
            }
        }
    }
}

/* --------------------- Die Kürzungs-Reihenfolge (Spec 0057, §3.2) --------- */

/// Zentrale Kompaktierungs-Funktion (Spec 0057, §3) — wird unmittelbar vor
/// jedem `AiProvider::send()`-Aufruf auf die geklonte Kontext-Kopie
/// angewendet (s. `orchestration::run_one_round`/`generate_session_title_
/// on_disconnect`/`suggest_note_update_on_disconnect`), NIE auf
/// `session.ai.context` selbst — die im Frontend angezeigte, vollständige
/// Historie und die gespeicherte Notiz bleiben in jedem Fall unverändert
/// (Spec 0057, §3.3/§4.1/§6). Einzige Ausnahme (Issue #2047, Spec 0064 Teil 8):
/// Sobald der Kompaktierungs-Trigger erreicht ist, wird der Notiz-Snapshot im
/// System-Text durch die Notizen ersetzt, die dem Modell bisher mitgeteilt
/// wurden (`announced_notes`), auch in `session.ai.context` (nur
/// `system_context`, nie die Historie). Das Ledger bekommt diese Kürzung
/// nie zu Gesicht — es protokolliert an ganz anderer Stelle
/// (`orchestration::emit_activity`), unabhängig davon, ob hier je
/// kompaktiert wird oder nicht (Spec 0057, §3.3: "Kompaktierung betrifft
/// nur den an die KI gesendeten Kontext, nie den Ledger").
///
/// Below the trigger ([`COMPACTION_TRIGGER_RATIO`] of the context window, the
/// usual case) no compaction happens; only note entries within
/// `outdated_note_prefix` are sent without their note text (Issue #2047).
/// Andernfalls die Kürzungs-Reihenfolge aus Spec 0057 §3.2, jeweils nur so
/// weit wie nötig:
/// 1. Alte Runden → Zusammenfassung, mit Fallback auf einen reinen
///    Platzhalter bei einem Fehlschlag (Spec 0057, §2; letzte
///    [`MIN_PRESERVED_ROUNDS`] immer voll erhalten, s.
///    [`compact_rounds_with_summary`]).
/// 2. Riesen-Einzelausgaben in den erhaltenen Runden kürzen.
/// 3. Notiz verkürzt senden (nach Scope priorisiert, lautlos).
///
/// `async`, weil Schritt 1 einen eigenen KI-Aufruf machen kann
/// — `session` liefert dafür `ai_provider`/`redactor`/die
/// Anfrage-Pacing-Funktion sowie den Lese-/Schreibzugriff auf die
/// rollierende [`RollingSummary`].
pub(crate) async fn compact_for_send(
    session: &Session,
    session_id: SessionId,
    emitter: &dyn EventEmitter,
    mut context: SessionContext,
    system_context_parts: &SystemContextParts,
    model_context_window_tokens: usize,
) -> SessionContext {
    // Issue #2047: note entries older than the system text's notes, before
    // anything (the summary call included) reads them.
    let outdated = session
        .ai
        .outdated_note_prefix
        .load(std::sync::atomic::Ordering::SeqCst)
        .min(context.history.len());
    crate::note_entries::neutralize_note_entries(
        &mut context.history[..outdated],
        system_context_parts.language,
    );
    let (context, compacted) = compact_for_send_inner(
        session,
        session_id,
        emitter,
        context,
        system_context_parts,
        model_context_window_tokens,
    )
    .await;
    if compacted {
        // Issue #601: announce each compaction step once, not each request —
        // a step is a rolling summary that covers more rounds than before.
        let covered = session
            .ai
            .summary
            .lock()
            .await
            .as_ref()
            .map_or(0, |summary| summary.rounds_covered);
        let announce = lock_tolerating_poison(&session.ai.context_usage).should_announce(covered);
        if announce {
            crate::events::emit_chat_context_compacted(emitter, session_id);
        }
    }
    context
}

/// Issue #2047: replaces the frozen note snapshot of the system text by the
/// notes the model has been told about (`announced_notes`), in the session and
/// in `context`. Returns the parts to compact with. Without a difference
/// nothing changes.
async fn refresh_note_snapshot(
    session: &Session,
    context: &mut SessionContext,
    parts: &SystemContextParts,
) -> SystemContextParts {
    let announced = session.ai.announced_notes.lock().await.clone();
    if announced == parts.note_sections {
        return parts.clone();
    }
    let mut refreshed = parts.clone();
    refreshed.note_sections = announced;
    let assembled = refreshed.assemble();
    session.ai.system_context_parts.lock().await.note_sections = refreshed.note_sections.clone();
    session.ai.context.lock().await.system_context = assembled.clone();
    context.system_context = assembled;
    refreshed
}

#[cfg(test)]
pub(crate) async fn refresh_note_snapshot_for_tests(
    session: &Session,
    context: &mut SessionContext,
    parts: &SystemContextParts,
) -> SystemContextParts {
    refresh_note_snapshot(session, context, parts).await
}

async fn compact_for_send_inner(
    session: &Session,
    session_id: SessionId,
    emitter: &dyn EventEmitter,
    mut context: SessionContext,
    system_context_parts: &SystemContextParts,
    model_context_window_tokens: usize,
) -> (SessionContext, bool) {
    let trigger_tokens = (model_context_window_tokens as f64 * COMPACTION_TRIGGER_RATIO) as usize;
    // Issue #601: the estimate is corrected by the observed real/estimated
    // ratio (never below 1.0), so the comparison is done in estimate units:
    // `budget_tokens` is the largest uncorrected estimate that still fits.
    let (ratio, last_input) = {
        let tracker = lock_tolerating_poison(&session.ai.context_usage);
        (tracker.ratio(), tracker.last_input_tokens)
    };
    let mut budget_tokens = (trigger_tokens as f64 / ratio) as usize;
    let initial_estimate = estimate_request_tokens(&context);
    let last_over_trigger = last_input.is_some_and(|real| real > trigger_tokens as u64);
    if last_over_trigger {
        // The last real request was already over the trigger: compact,
        // whatever the estimate says, down to the trigger relative to it.
        let real = last_input.unwrap_or(0).max(1) as f64;
        let scaled = (initial_estimate as f64 * trigger_tokens as f64 / real) as usize;
        budget_tokens = budget_tokens.min(scaled);
    } else if initial_estimate <= budget_tokens {
        return (context, false);
    }
    tracing::info!(
        budget_tokens,
        model_context_window_tokens,
        "estimated request size exceeds the compaction trigger — compacting context for this send"
    );
    // Issue #2047 (Spec 0064, Part 8): the trigger is reached, so this send may
    // rewrite the history (the cache is lost then anyway): the system text takes over the notes the model has been told about
    // (`announced_notes`, not necessarily the stored ones) here and the
    // snapshot is replaced for the following requests too.
    let refreshed_parts = refresh_note_snapshot(session, &mut context, system_context_parts).await;
    let system_context_parts = &refreshed_parts;

    compact_rounds_with_summary(
        session,
        session_id,
        emitter,
        &mut context,
        MIN_PRESERVED_ROUNDS,
        budget_tokens,
        // Issue #129: dieselbe, bereits aufgelöste Sprache wie der
        // System-Prompt dieser Anfrage — keine zweite, eigene Abfrage.
        system_context_parts.language,
    )
    .await;
    if estimate_request_tokens(&context) <= budget_tokens {
        return (context, true);
    }

    compact_oversized_outputs_for_budget(&mut context, budget_tokens);
    if estimate_request_tokens(&context) <= budget_tokens {
        return (context, true);
    }

    compact_notes_for_budget(&mut context, system_context_parts, budget_tokens);

    // Selbst die volle
    // Kürzungs-Leiter hat Untergrenzen (mindestens `MIN_PRESERVED_ROUNDS`
    // Runden, bis zu `MAX_SINGLE_OUTPUT_BYTES_IN_CONTEXT` pro Ausgabe,
    // mindestens `MIN_LAST_NOTE_SECTION_BYTES` der letzten Notiz-Sektion)
    // — bei einem sehr kleinen Kontextfenster (z. B.
    // `DEFAULT_CONTEXT_WINDOW_TOKENS` für ein unbekanntes Modell) können
    // diese Untergrenzen zusammen das Budget immer noch überschreiten.
    // Sichtbar im Log statt lautlos einen weiterhin übergroßen Request
    // abzuschicken — Spec 0057 §2.2/§6 fordert für den Summary-Fallback explizit "Fehler containen, nicht
    // stillschweigend verschlucken"; dieselbe Haltung gilt hier.
    let final_tokens = estimate_request_tokens(&context);
    if final_tokens > budget_tokens {
        tracing::warn!(
            final_tokens,
            budget_tokens,
            model_context_window_tokens,
            "context compaction reached its floor (min preserved rounds / per-output cap / \
             min note size) but the request is still over budget — sending anyway"
        );
    }
    (context, true)
}

#[cfg(test)]
mod tests;
