use uuid::Uuid;

use ssh_manager_core::ai::OutputRedactor;
use ssh_manager_core::sync::lock_tolerating_poison;

use crate::events::{
    emit_chat_error, emit_chat_injection_check, EventEmitter, InjectionCheckState,
};
use crate::second_opinion::SecondOpinionInput;
use crate::session::Session;
use crate::state::SessionId;

use super::super::chat_turn::{wait_for_ai_request_slot, wait_for_rate_limit_budget};

/// Issue #693: separator between the confirmation text and the checker's
/// reason; the frontend splits on the last occurrence. The reason itself
/// never contains a newline (see [`sanitize_injection_reason`]).
pub(crate) const INJECTION_REASON_MARKER: &str = "\nReason: ";

/// Issue #693: the checker's reason is derived from untrusted content, so
/// before it is stored or shown it is redacted, every control character
/// (newlines included) is replaced by a space, the result is trimmed and cut
/// to `INJECTION_REASON_MAX_CHARS`. Redaction runs first so a cut can never
/// split a secret into an unrecognisable fragment.
pub(crate) fn sanitize_injection_reason(session: &Session, raw: &str) -> String {
    let redacted = session.redactor.redact_text(raw);
    let cleaned: String = redacted
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    cleaned
        .trim()
        .chars()
        .take(crate::events::INJECTION_REASON_MAX_CHARS)
        .collect()
}

/// Issue #693: current suspicion reason, without consuming it.
pub(super) fn peek_injection_reason(session: &Session) -> Option<String> {
    lock_tolerating_poison(&session.safety.injection_suspected_reason).clone()
}

/// Issue #693: takes the suspicion reason out of the slot. The flag itself is
/// reset by the caller (the escalation step of `handle_action_proposed`), not here.
pub(super) fn take_injection_reason(session: &Session) -> Option<String> {
    lock_tolerating_poison(&session.safety.injection_suspected_reason).take()
}

/// Spec 0039, Abschnitt 5.2: läuft die optionale KI-Prüfung auf
/// eingeschleuste Anweisungen für frisch gelesenen Inhalt (Kommando-
/// Ausgabe, SFTP-Dateiinhalt) — No-op, falls für diese Sitzung kein
/// passender Zweitmeinungs-Provider konfiguriert ist
/// (`session.safety.injection_check_provider`, s. `safety_state.rs` zu den
/// zwei Voraussetzungen). Inline awaited, nicht `tokio::spawn`, aus demselben
/// Grund wie die Risiko-Zweitmeinung (Spec 0026): ein `Arc<Session>` bis
/// hierher durchzureichen wäre ein unverhältnismäßiger Umbau für einen
/// einzelnen zusätzlichen `.await` — "läuft asynchron, blockiert
/// nicht den regulären Ablauf" (Spec-Text) ist hier im selben Sinn wie
/// dort zu lesen: verzögert nicht die bereits gesendeten Events dieser
/// Aktion, nicht "detached vom gesamten Ablauf".
///
/// Setzt bei "ja" `session.safety.injection_suspected` — der nächste
/// Aktionsvorschlag liest es in `escalate`; der Eskalationsschritt von
/// `handle_action_proposed` (`propose.rs`) setzt es zurück, sobald die Eskalation es verbraucht (`consume_injection_suspected`).
/// Ein "nein" ändert nichts und setzt einen zuvor erkannten Verdacht nicht
/// zurück. Ein Provider-Fehler oder ein nicht parsebares Ergebnis lässt
/// `injection_suspected` unberührt, setzt aber `injection_check_unavailable`
/// (fail closed): die nächste Aktion braucht eine Bestätigung — "keine
/// Prüfung verfügbar" ist kein "alles in Ordnung".
///
/// `input` is the fresh content: a `&str` is cut to the cap (head and tail),
/// command output arrives as [`SecondOpinionInput::from_command_streams`].
#[expect(clippy::cognitive_complexity, reason = "split planned")]
pub(crate) async fn check_for_injected_instructions(
    session: &Session,
    session_id: SessionId,
    emitter: &dyn EventEmitter,
    item_id: Uuid,
    input: impl Into<SecondOpinionInput>,
    source: &'static str,
) {
    let input = input.into();
    let Some(provider) = session.safety.injection_check_provider.as_deref() else {
        return;
    };
    // Issue #693: progress under the checked result (display only).
    emit_chat_injection_check(emitter, session_id, item_id, InjectionCheckState::Running);
    wait_for_ai_request_slot(session).await;
    if let Some(budget) = session.safety.injection_check_budget.as_deref() {
        // Estimate on the content as it will ACTUALLY be sent: `input` is
        // already cut to the cap (`SecondOpinionInput`). Estimating on the
        // untruncated content for a large file read massively overshoots
        // the real request size and would make the gate wait near-constantly.
        wait_for_rate_limit_budget(
            budget,
            crate::compaction::estimate_tokens(input.text()),
            emitter,
            session_id,
        )
        .await;
    }
    let content_len = input.text().len();
    tracing::info!(
        session_id = %session_id,
        source,
        content_len,
        "injection check started",
    );
    let started = std::time::Instant::now();
    let mut request_usage = None;
    let outcome = crate::second_opinion::fetch_injection_check_with_usage(
        provider,
        input,
        session.redactor.as_ref(),
        &mut request_usage,
    )
    .await;
    if let Some(usage) = request_usage {
        session
            .report_ai_usage(
                ssh_manager_core::ai::AiRequestPurpose::InjectionCheck.into(),
                usage,
            )
            .await;
    }
    let verdict = match &outcome {
        crate::second_opinion::SideCallOutcome::Verdict(true, _) => "suspected",
        crate::second_opinion::SideCallOutcome::Verdict(false, _) => "clean",
        crate::second_opinion::SideCallOutcome::NoVerdict => "no_verdict",
        crate::second_opinion::SideCallOutcome::ProviderError { .. } => "provider_error",
    };
    tracing::info!(
        session_id = %session_id,
        source,
        content_len,
        verdict,
        duration_ms = started.elapsed().as_millis() as u64,
        "injection check finished",
    );
    if let crate::second_opinion::SideCallOutcome::Verdict(_, reason) = &outcome {
        // Spec 0094 A2: reason text only at debug, through the log redactor.
        tracing::debug!(
            session_id = %session_id,
            reason = %ssh_manager_core::ai::default_log_redactor().redact_text(reason),
            "injection check reason",
        );
    }
    match outcome {
        crate::second_opinion::SideCallOutcome::Verdict(true, reason) => {
            // Issue #693: carry the reason along with the flag (display
            // only; the decision logic is unchanged). Reason first, flag
            // second, so a consumer that sees the flag also sees the reason.
            let reason = sanitize_injection_reason(session, &reason);
            if let Ok(mut slot) = session.safety.injection_suspected_reason.lock() {
                *slot = Some(reason.clone());
            }
            session
                .safety
                .injection_suspected
                .store(true, std::sync::atomic::Ordering::SeqCst);
            emit_chat_injection_check(
                emitter,
                session_id,
                item_id,
                InjectionCheckState::Suspected { reason },
            );
        }
        // Geprüft, unauffällig: ändert nichts (löscht insbesondere einen
        // früheren Verdacht nicht).
        crate::second_opinion::SideCallOutcome::Verdict(false, _) => {
            emit_chat_injection_check(emitter, session_id, item_id, InjectionCheckState::Clean);
        }
        // Issue #102 (fail closed, pro Aktion): Der
        // Check konnte nicht laufen (Provider-Fehler) oder lieferte kein
        // erkennbares Urteil. `injection_suspected` bleibt unberührt, aber
        // die nächste vorgeschlagene Aktion braucht eine Bestätigung, und
        // der Nutzer sieht den Hinweis. Fester Text: weder Inhalt noch
        // Provider-Fehlertext.
        crate::second_opinion::SideCallOutcome::NoVerdict
        | crate::second_opinion::SideCallOutcome::ProviderError { .. } => {
            session
                .safety
                .injection_check_unavailable
                .store(true, std::sync::atomic::Ordering::SeqCst);
            emit_chat_error(
                emitter,
                session_id,
                "The check for injected instructions could not be run; the next proposed \
                 action requires confirmation."
                    .to_string(),
                Some("AI_INJECTION_CHECK_UNAVAILABLE"),
            );
            emit_chat_injection_check(
                emitter,
                session_id,
                item_id,
                InjectionCheckState::Unavailable,
            );
        }
    }
}

/// Einmalige Sitzungs-Hinweise (je einmal pro Setzen ihres Pending-Flags in
/// `SafetyState`; das Flag für `REDACTION_INCOMPLETE` wird beim erneuten
/// Aufbau des Schwärzers, etwa beim Wiederverbinden, erneut gesetzt), wenn
/// ein Schutz nicht wie eingestellt eingerichtet werden konnte, die Sitzung
/// aber läuft:
/// - Issue #102: die Zweitmeinung war aktiviert, konnte aber nicht
///   eingerichtet werden (Provider gelöscht, ungültige ID, Zugangsdaten nicht
///   auflösbar); Zweitmeinung und Injection-Check fehlen.
/// - Issue #231: die Injection-Prüfung ist am Server an, aber ohne Anbieter
///   nicht aktiv.
/// - Issue #843: Geheimnis-Werte dieses Servers konnten nicht geladen werden
///   und werden evtl. nicht maskiert.
///
/// Wird beim Start eines Chat-Turns und bei jedem Aktionsvorschlag
/// aufgerufen (auch MCP).
pub(crate) fn announce_session_setup_notices(
    session: &Session,
    session_id: SessionId,
    emitter: &dyn EventEmitter,
) {
    if session
        .safety
        .second_opinion_setup_notice_pending
        .swap(false, std::sync::atomic::Ordering::SeqCst)
    {
        emit_chat_error(
            emitter,
            session_id,
            "The AI second opinion is enabled but could not be set up for this session; \
             commands are not being checked by it."
                .to_string(),
            Some("AI_SECOND_OPINION_SETUP_FAILED"),
        );
    }
    // Issue #231: Injection-Prüfung am Server an, aber kein Anbieter.
    if session
        .safety
        .injection_check_inactive_notice_pending
        .swap(false, std::sync::atomic::Ordering::SeqCst)
    {
        emit_chat_error(
            emitter,
            session_id,
            "The check for injected instructions is enabled for this server but is not \
             active in this session (AI second opinion is off or could not be set up)."
                .to_string(),
            Some("AI_INJECTION_CHECK_INACTIVE"),
        );
    }
    // Issue #843: secret values for this server may not be masked.
    if session
        .safety
        .redaction_incomplete_notice_pending
        .swap(false, std::sync::atomic::Ordering::SeqCst)
    {
        emit_chat_error(
            emitter,
            session_id,
            "Some secret values for this server could not be loaded; they may not be masked \
             in what is sent to the AI."
                .to_string(),
            Some("REDACTION_INCOMPLETE"),
        );
    }
}
