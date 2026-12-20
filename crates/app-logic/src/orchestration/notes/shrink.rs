//! Notiz-Kürzung beim Verbindungsende (Spec 0057 §4.2/§6): KI-Aufruf und
//! Bestätigungsablauf. Aus `notes.rs` herausgelöst, damit die Datei unter der
//! Größengrenze bleibt (Issue #841).

use super::*;

/// Eigener Zeitrahmen für den Notiz-Kürzungs-KI-Aufruf (Spec 0057, §4.2/§6:
/// "Rate-Limit-Handling + Body-Timeout — nicht ungeschützt") — bewusst eine
/// eigene Konstante statt `compaction`s privater `SUMMARY_CALL_TIMEOUT`
/// (anderes Modul, außerdem ein semantisch eigenständiger Aufruf:
/// Notiz-Kürzung statt rollierende Chat-Zusammenfassung). Derselbe Wert,
/// aus demselben Grund: der Provider-Aufruf selbst trägt bereits Schutz
/// (SSE-Inaktivitäts-Timeout ~90s, Rate-Limit-Retry-Budget ~20s), dieser
/// äußere Rahmen ist die zusätzliche, unabhängige Rückversicherung gegen
/// einen unvorhergesehen hängenden Zustand.
pub(super) const NOTE_SHRINK_CALL_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(120);

/// Obergrenze für die vom Provider zurückgelieferte gekürzte Notiz —
/// dieselbe Fehlerklasse/Begründung wie `compaction::SUMMARY_MAX_BYTES`:
/// ohne Cap könnte eine geschwätzige/fehlgeleitete Antwort größer als die
/// Original-Notiz ausfallen und das Kürzungsziel strukturell verfehlen.
pub(super) const NOTE_SHRINK_MAX_BYTES: usize = 4_000;

const NOTE_SHRINK_INSTRUCTION_DE: &str = "Schreibe die folgende, gespeicherte Notiz kürzer \
     und bringe sie in das unten beschriebene Format. Behalte alle dauerhaften Fakten, die \
     künftigen Sitzungen an diesem Server nützen; lass Ereignisse und flüchtigen Zustand weg. \
     Antworte NUR mit der neuen Notiz selbst, ohne Einleitung, Anführungszeichen oder \
     Meta-Kommentar. Format und Regeln der Notiz:";

/// Issue #359: englische Fassung der Kürzen-Instruktion.
const NOTE_SHRINK_INSTRUCTION_EN: &str = "Rewrite the following stored note shorter and bring \
     it into the format described below. Keep all durable facts that help future sessions on \
     this server; leave out events and transient state. Answer ONLY with the new note itself, \
     without introduction, quotation marks or meta commentary. Format and rules of the note:";

/// Kürzen-Instruktion in der Prompt-Sprache (Issue #359), samt Notiz-Format
/// und (für `Other`) der Antwortsprach-Anweisung.
pub(super) fn note_shrink_instruction(language: PromptLanguage) -> String {
    match language {
        PromptLanguage::De => format!("{NOTE_SHRINK_INSTRUCTION_DE}\n{}", note_format(language)),
        _ => with_response_language(
            &format!("{NOTE_SHRINK_INSTRUCTION_EN}\n{}", note_format(language)),
            language,
        ),
    }
}

/// Der eigentliche KI-Aufruf hinter "Ja, zusammenfassen" (Spec 0057, §4.2).
/// **Bewusst session-unabhängig** — anders als jeder andere
/// `AiProvider::send()`-Aufruf in dieser Datei nimmt diese Funktion `&dyn
/// AiProvider`/`&dyn OutputRedactor` direkt statt `session: &Session`:
/// zwischen dem Anzeigen des ersten Dialogs ("Notiz ist groß …") und dem
/// tatsächlichen Klick auf "Ja, zusammenfassen" kann beliebig viel Zeit
/// vergehen — die auslösende `Session` aus `commands::disconnect`s
/// Hintergrund-Task ist zu diesem späteren Zeitpunkt typischerweise längst
/// beendet und gedroppt (Spec 0057 §4.2 ist explizit ein
/// NACH-Verbindungsende-Ablauf). `commands::request_note_shrink` baut
/// deshalb einen FRISCHEN `AiProvider` aus der aktuell aktiven
/// Provider-Konfiguration (derselbe Aufbau-Pfad wie `commands::connect`/
/// `test_ai_provider_credentials`) und einen `OutputRedactor`, der — wie
/// bei `connect()` — ein bekanntes, hinterlegtes Sudo-Passwort dieses
/// Servers als zusätzliches Muster trägt (spec-reviewer-Fund, Review dieses
/// Schritts: eine über "In Notiz übernehmen"/einen angenommenen
/// KI-Notiz-Vorschlag in der Notiz gelandete Kommandoausgabe kann ein
/// zuvor nur wegen des NOPASSWD-/Timestamp-Sonderfalls unredigiertes
/// Passwort enthalten, s. Kommentar an `commands::connect`s
/// Redactor-Aufbau).
///
/// `note_source_label` wird für [`fence_untrusted`] gebraucht
/// (spec-reviewer-Fund, Review dieses Schritts): eine gespeicherte
/// Server-/Gruppen-Notiz ist eine der vier untrusted Quellen aus Spec 0039
/// §3 — genau wie `compaction::compact_for_send` sie beim SENDEN fenced
/// (`fence_untrusted(UntrustedKind::ServerNote, ...)`), muss auch dieser
/// KI-Aufruf die Notiz gefenced einbetten. Ohne das könnte eine über einen
/// zuvor angenommenen Notiz-Vorschlag eingeschleuste Instruktion (die
/// ursprünglich aus einer Kommandoausgabe eines Remote-Hosts stammte) hier
/// als gleichrangiger Prompt-Text statt als Daten gelesen werden.
#[expect(clippy::too_many_arguments, reason = "one argument per input")]
pub(super) async fn summarize_note_for_shrink(
    ai_provider: &dyn AiProvider,
    budget: &ai_providers::ProviderBudgetGuard,
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    redactor: &dyn OutputRedactor,
    note_source_label: &str,
    note_text: &str,
    language: PromptLanguage,
) -> Option<NoteShrinkSummary> {
    if note_text.trim().is_empty() {
        return None;
    }
    // Spec 0040, Abschnitt 5, dieselbe Begründung wie bei
    // `reapply_redaction_for_send`/`generate_rolling_summary`: additiv vor
    // jedem `send()` redigiert, unabhängig davon, ob die gespeicherte
    // Notiz selbst schon redigiert wirkt.
    let redacted_note = redactor.redact_text(note_text);
    let fenced_note = fence_untrusted(UntrustedKind::ServerNote, note_source_label, &redacted_note);
    let request_context = SessionContext {
        system_context: match language {
            PromptLanguage::De => "Du kürzt eine gespeicherte Notiz zu einem SSH-Server.",
            _ => "You shorten a stored note about an SSH server.",
        }
        .to_string(),
        history: vec![ChatMessage {
            role: Role::User,
            content: MessageContent::Text(format!(
                "{}\n\n{fenced_note}",
                note_shrink_instruction(language)
            )),
        }],
        available_actions: Vec::new(),
        // Spec 0065, Teil 1: Nebenaufruf — s. `SIDE_CALL_MAX_TOKENS`-Kommentar.
        max_tokens_hint: Some(SIDE_CALL_MAX_TOKENS),
    };
    // Issue #833: no session, no extension content: `NoExtensionSealer` cannot fail.
    let request_context = ssh_manager_core::ai::RedactedContext::seal_plain(
        request_context,
        ssh_manager_core::ai::RequestMeta::other(),
        redactor,
    )
    .await;

    // Spec 0061, Abschnitt 3: dieser Aufruf läuft session-unabhängig (s.
    // Doc-Kommentar an `execute_note_shrink_request` weiter unten) — kein
    // `Session.ai_request_paced_at`/`wait_for_ai_request_slot` hier
    // (existierte für diesen Pfad auch vor Spec 0061 schon nicht), aber
    // das Rate-Limit-Gate gilt trotzdem: derselbe Provider/dieselbe
    // Provider-Identität kann sich das Budget mit einer noch laufenden
    // Session teilen (Spec 0061 Abschnitt 2).
    wait_for_rate_limit_budget(
        budget,
        crate::compaction::estimate_request_tokens(request_context.as_session_context()),
        emitter,
        session_id,
    )
    .await;

    let call = async {
        let (text, end) =
            collect_side_call_text(&*ai_provider, request_context, |_| std::future::ready(()))
                .await;
        match end {
            SideCallEnd::Done => Some((text, false)),
            // Spec 0065, Teil 2 / Issue #94 / Spec 0057 §4.2: a truncated
            // shrink is still the result, but marked incomplete.
            SideCallEnd::Truncated => Some((text, true)),
            // Issue #647: a refused summary is no summary. A stream end
            // without `Done`/`Error` is treated like an error.
            SideCallEnd::Refused | SideCallEnd::StreamEnded => None,
            SideCallEnd::Error(err) => {
                // Spec 0094, A1.7: s. `compaction::generate_rolling_summary` —
                // from `warn` on only the code, the text goes to `debug`.
                tracing::warn!(code = err.code(), "note shrink summarization failed");
                tracing::debug!(
                    code = err.code(),
                    error = %ssh_manager_core::ai::default_log_redactor()
                        .redact_text(&err.to_string()),
                    "note shrink summarization failed (error text)"
                );
                None
            }
        }
    };

    let (text, incomplete) = match tokio::time::timeout(NOTE_SHRINK_CALL_TIMEOUT, call).await {
        Ok(result) => result,
        Err(_elapsed) => {
            tracing::warn!(
                timeout_secs = NOTE_SHRINK_CALL_TIMEOUT.as_secs(),
                "note shrink summarization timed out"
            );
            None
        }
    }?;

    // Spec 0057, §2.1-Muster (Etappe 3) wiederverwendet: die
    // zurückkommende Kürzung "wie normaler KI-Inhalt behandelt" — durch
    // denselben Redactor wie alles andere.
    let redacted = redactor.redact_text(&text);
    if redacted.trim().is_empty() {
        return None;
    }
    if redacted.len() <= NOTE_SHRINK_MAX_BYTES {
        return Some(NoteShrinkSummary {
            text: redacted,
            incomplete,
        });
    }
    // spec-reviewer-Fund (Review dieses Schritts): ohne Hinweis sähe der
    // Nutzer im Diff eine mitten im Satz abbrechende Notiz, ohne dass
    // erkennbar wäre, dass die App selbst gekappt hat (statt die KI
    // absichtlich mitten im Wort geendet hätte). Der Hinweis selbst zählt
    // zum Cap mit — `NOTE_SHRINK_MAX_BYTES` bleibt die harte Obergrenze für
    // das GESAMTE Ergebnis, nicht nur für den reinen Notiztext davor.
    const TRUNCATION_NOTICE: &str =
        "\n\n[Hinweis: Zusammenfassung war länger als erlaubt und wurde hier gekappt.]";
    let budget = NOTE_SHRINK_MAX_BYTES.saturating_sub(TRUNCATION_NOTICE.len());
    let capped = crate::compaction::truncate_to_char_boundary(&redacted, budget);
    Some(NoteShrinkSummary {
        text: format!("{capped}{TRUNCATION_NOTICE}"),
        incomplete,
    })
}

/// Ergebnis von [`summarize_note_for_shrink`]: der (redigierte, ggf. von
/// der App gekappte) Kürzungstext plus, ob die KI-Antwort vom Provider
/// wegen des Längenlimits abgeschnitten wurde (`TextTruncated`, Spec
/// 0065). `incomplete` ist unabhängig vom App-eigenen Cap-Hinweis — beide
/// können gleichzeitig zutreffen (Issue #94).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NoteShrinkSummary {
    pub(super) text: String,
    pub(super) incomplete: bool,
}

/// Spec 0058, Teil 2: abstrahiert Lesen/Schreiben der Notiz des
/// Kürzungs-Ziels — dieselbe Abstraktionsebene wie `AiProvider`/
/// `OutputRedactor` in dieser Datei, aus demselben Grund: `execute_note_
/// shrink_request` bleibt dadurch weiterhin Tauri-unabhängig (kein
/// `tauri::AppHandle` direkt, s. Moduldoc-Kommentar ganz oben), obwohl der
/// lokale Pseudo-Server (kein `servers`-Zeile, s. `local_server`-Moduldoc)
/// eine grundsätzlich andere Persistenz braucht als ein echter Server
/// (`ProfileStore`). `commands::request_note_shrink` wählt die passende
/// Implementierung anhand von `local_server::is_local`.
#[async_trait::async_trait]
pub trait NoteShrinkTarget: Send + Sync {
    /// Der Servername (für die Diff-Anzeige) und der aktuelle Notizinhalt
    /// — `None`, wenn das Ziel nicht (mehr) aufgelöst werden kann.
    async fn read(&self) -> Option<(String, String)>;
    async fn write(&self, new_content: String) -> Result<(), String>;
}

/// Spec 0058, Teil 2: die `NoteShrinkTarget`-Implementierung für einen
/// ECHTEN Server — spiegelt `persist_note_revision`s `ProfileStore`-Pfad,
/// eigenständig gehalten (statt `persist_note_revision` wiederzuverwenden),
/// weil Letzteres einen bereits fertigen `NoteEditor` entgegennimmt, den
/// dieser Trait bewusst nicht kennt (s. `NoteShrinkTarget::write`-Doc).
pub struct ProfileStoreNoteShrinkTarget<'a> {
    pub profile_store: &'a dyn ProfileStore,
    pub server_id: ServerId,
    pub provider_label: String,
    pub model: String,
}

#[async_trait::async_trait]
impl NoteShrinkTarget for ProfileStoreNoteShrinkTarget<'_> {
    async fn read(&self) -> Option<(String, String)> {
        self.profile_store
            .get_server(&self.server_id)
            .await
            .ok()
            .map(|server| (server.name, server.notes))
    }

    async fn write(&self, new_content: String) -> Result<(), String> {
        persist_note_revision(
            self.profile_store,
            NoteTarget::Server(self.server_id),
            new_content,
            NoteEditor::Ai {
                provider: self.provider_label.clone(),
                model: self.model.clone(),
            },
        )
        .await
        .map_or_else(|err| Err(err.message), |_summary| Ok(()))
    }
}

/// Orchestriert den vollständigen "Ja, zusammenfassen"-Ablauf (Spec 0057,
/// §4.2) NACH dem KI-Aufruf: emittiert bei Erfolg **denselben** `note-
/// update-suggested`-Vorschlag/Diff-Bestätigungsablauf wie ein regulärer
/// KI-Notiz-Vorschlag (Spec 0003/0023) — keine zweite, parallele UI für
/// dieselbe Sache (Aufgabenstellung: "denselben Mechanismus nutzen"). Bei
/// einem KI-Ausfall wird stattdessen `note-shrink-failed` emittiert (Spec
/// 0057 §4.2/§6: "KI-Aufruf schlägt fehl → Fehlermeldung, gespeicherte
/// Notiz unverändert, kein Hang") — die gespeicherte Notiz bleibt in
/// BEIDEN Fällen unangetastet, bis (und nur bis) der Nutzer im
/// Diff-Dialog tatsächlich zustimmt.
///
/// `session_id` im emittierten Event ist ein frischer, bedeutungsloser
/// Platzhalter (`Uuid::new_v4()`, vom Aufrufer erzeugt) — es gibt keine
/// lebende Session, auf die sich dieser Ablauf bezieht (s. Doc-Kommentar
/// an `summarize_note_for_shrink`); `commands::respond_to_action` ignoriert
/// `session_id` ohnehin bereits explizit (s. dortiger Kommentar), das Feld
/// existiert nur, weil das wiederverwendete Event-Schema es verlangt.
// 8 Parameter, alle unabhängige Kollaborateure ohne natürliche Gruppierung
// (kein `Session` verfügbar, s. Doc-Kommentar oben) — ein Bündel-Struct nur
// für diesen einen Aufrufer wäre reine Indirektion ohne Mehrwert.
#[expect(clippy::too_many_arguments, reason = "one argument per input")]
pub async fn execute_note_shrink_request(
    session_id: SessionId,
    server_id: ServerId,
    ai_provider: &dyn AiProvider,
    ai_provider_budget: &ai_providers::ProviderBudgetGuard,
    redactor: &dyn OutputRedactor,
    emitter: &dyn EventEmitter,
    target: &dyn NoteShrinkTarget,
    action_confirmations: &ConfirmationRegistry<ActionId, ActionUserDecision>,
    notifier: Option<&std::sync::Arc<dyn PendingRequestNotifier>>,
    language: PromptLanguage,
) {
    let Some((server_name, note_text)) = target.read().await else {
        emit_note_shrink_failed(
            emitter,
            server_id,
            "Server nicht gefunden — Notiz konnte nicht zusammengefasst werden.".to_string(),
        );
        return;
    };

    let Some(NoteShrinkSummary {
        text: new_content,
        incomplete: summary_incomplete,
    }) = summarize_note_for_shrink(
        ai_provider,
        ai_provider_budget,
        emitter,
        session_id,
        redactor,
        &server_name,
        &note_text,
        language,
    )
    .await
    else {
        emit_note_shrink_failed(
            emitter,
            server_id,
            "Die Notiz konnte nicht zusammengefasst werden (KI-Aufruf fehlgeschlagen oder \
             abgelaufen). Die gespeicherte Notiz wurde nicht verändert."
                .to_string(),
        );
        return;
    };

    let action_id: ActionId = Uuid::new_v4();
    let previous_notes = note_text;
    let server_name_for_notice = server_name.clone();
    emit_note_update_suggested(
        emitter,
        session_id,
        action_id,
        AiAction::ProposeNoteUpdate {
            target: NoteTargetSelector::CurrentServer,
            new_content: new_content.clone(),
        },
        Some(previous_notes.clone()),
        Some(server_name.clone()),
        summary_incomplete,
    );

    // Issue #107: wie in `suggest_note_update_on_disconnect` — drop-basiert
    // abräumen, kein Tab-Indikator (es gibt hier keine Session).
    let pending = RegisteredConfirmation::register(action_confirmations, action_id);
    // Issue #1709: no session here, so the notifier comes in by argument.
    let notice = notifier.map(|notifier| {
        begin_request(
            notifier,
            server_name_for_notice,
            PendingRequestKind::NoteSuggestion,
            RequestSource::AiChat,
            None,
        )
    });
    let (wait_outcome, _registry_cleanup) = pending
        .wait_for_decision(PENDING_ACTION_CONFIRM_TIMEOUT, notice)
        .await;
    let user_decision = match wait_outcome {
        Ok(Ok(decision)) => decision,
        Ok(Err(_)) => return,
        Err(_elapsed) => {
            tracing::warn!(
                ?action_id,
                timeout_secs = PENDING_ACTION_CONFIRM_TIMEOUT.as_secs(),
                "pending note-shrink confirmation timed out without a response, treating as \
                 denied"
            );
            emit_note_update_expired(emitter, action_id);
            ActionUserDecision::Deny
        }
    };

    if !matches!(
        user_decision,
        ActionUserDecision::Approve | ActionUserDecision::EditThenApprove { .. }
    ) {
        return;
    }

    // spec-reviewer-Fund (Review dieses Schritts): das Bestätigungsfenster
    // ist bis zu `PENDING_ACTION_CONFIRM_TIMEOUT` lang — genug
    // Zeit, dass der Nutzer die Notiz in der Zwischenzeit selbst bearbeitet
    // (z. B. über "Mache ich selbst" auf einem ZWEITEN Aufruf desselben
    // Dialogs, oder einfach über die normale Notiz-Bearbeitung). Der Diff,
    // dem er gerade zugestimmt hat, bezog sich auf den zum Zeitpunkt des
    // KI-Aufrufs gelesenen Stand (`previous_notes`) — ist die tatsächlich
    // gespeicherte Notiz inzwischen eine ANDERE, würde ein blindes
    // Überschreiben genau die zwischenzeitliche Änderung verlieren, obwohl
    // der Nutzer NUR dem ALTEN Diff zugestimmt hat. Frisch nachgelesen statt
    // blind überschrieben — bei Abweichung wird abgebrochen (die
    // Revisions-Historie macht ein blindes Überschreiben zwar rückholbar,
    // aber Spec 0057 §6 verlangt "nie ohne Nutzer-Bestätigung verändert",
    // und bestätigt wurde hier ein Diff gegen einen inzwischen veralteten
    // Ausgangstext).
    let Some((_, current_notes)) = target.read().await else {
        emit_note_shrink_failed(
            emitter,
            server_id,
            "Notiz konnte nicht gespeichert werden — Server nicht mehr auffindbar.".to_string(),
        );
        return;
    };
    if current_notes != previous_notes {
        emit_note_shrink_failed(
            emitter,
            server_id,
            "Die Notiz wurde zwischenzeitlich anderweitig geändert — die Zusammenfassung wurde \
             NICHT gespeichert, um diese Änderung nicht zu überschreiben."
                .to_string(),
        );
        return;
    }

    match target.write(new_content).await {
        Ok(()) => {
            // spec-reviewer-Fund (Spec 0058, Review des Politur-Pakets): s.
            // `emit_note_shrink_succeeded`-Doc-Kommentar — ein zeitgleich
            // offener Notiz-Editor muss den frisch gekürzten Stand
            // übernehmen, sonst überschreibt sein nächster "Speichern"-Klick
            // die gerade akzeptierte Zusammenfassung wieder.
            emit_note_shrink_succeeded(emitter, server_id);
        }
        Err(err) => {
            // spec-reviewer-Fund (Review dieses Schritts): vorher nur
            // geloggt — der Nutzer hatte gerade "Annehmen" geklickt, die
            // Karte verschwand, und ohne dieses Event hätte er angenommen,
            // die Notiz sei jetzt gekürzt, obwohl nichts geschrieben wurde.
            // Kein `session`, an das ein `chat-action-result`/-`error`
            // gebunden werden könnte (s. Doc-Kommentar an der Funktion) —
            // deshalb dasselbe app-weite `note-shrink-failed` wie bei einem
            // KI-Fehlschlag.
            tracing::warn!(error = %err, "note shrink persistence failed");
            emit_note_shrink_failed(
                emitter,
                server_id,
                format!("Notiz konnte nicht gespeichert werden: {err}"),
            );
        }
    }
}
