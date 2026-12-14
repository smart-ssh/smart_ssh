//! Issue #162: handling of a server-side web research of the provider in the
//! chat turn (`AiEvent::WebActivity`).

use ssh_manager_core::ai::{redact_web_activity, ChatMessage, MessageContent, Role, WebActivity};
use uuid::Uuid;

use super::chat_turn::{flush_text_buffer, push_history};
use crate::events::{emit_chat_web_activity, EventEmitter};
use crate::session::Session;
use crate::state::SessionId;

/// Issue #162: eine serverseitige Web-Recherche des Providers. Reihenfolge:
///
/// 1. Bis hierher gestreamter Text wird zuerst als eigene Nachricht
///    gespeichert — die Recherche-Karte erscheint live nach dem Text, also
///    auch in der Historie dahinter.
/// 2. Redaction VOR dem Speichern und Anzeigen (Anfrage/URL kann ein von
///    der KI eingesetztes Geheimnis tragen).
/// 3. Gespeichert mit `Role::Assistant` — so behält die
///    URL-Regel des Providers (`web_fetch` nur für URLs, die schon im
///    Gespräch stehen) in späteren Anfragen ihre volle Strenge: eine URL aus
///    einer Recherche zählt dann als Teil der KI-Ausgabe, nicht als
///    Nutzertext.
/// 4. Spec 0039, Abschnitt 5: Webinhalt ist nicht vertrauenswürdig —
///    `untrusted_content_ingested` wird gesetzt (monoton), und die optionale
///    Prüfung auf eingeschleuste Anweisungen läuft über den gelesenen
///    Seitentext bzw. die Treffertitel (ADR 0117).
pub(super) async fn handle_web_activity(
    session: &Session,
    session_id: SessionId,
    emitter: &dyn EventEmitter,
    activity: WebActivity,
    text_buffer: &mut String,
) {
    flush_text_buffer(session, text_buffer).await;
    let activity = redact_web_activity(activity, session.redactor.as_ref());
    let activity_id = Uuid::new_v4();
    emit_chat_web_activity(
        emitter,
        session_id,
        activity_id,
        crate::dto::WebActivityDto::from(&activity),
    );
    let check_text = injection_check_text(&activity);
    push_history(
        session,
        ChatMessage {
            role: Role::Assistant,
            content: MessageContent::WebActivity(activity),
        },
    )
    .await;
    session
        .safety
        .untrusted_content_ingested
        .store(true, std::sync::atomic::Ordering::SeqCst);
    if !check_text.trim().is_empty() {
        super::action_exec::check_for_injected_instructions(
            session,
            session_id,
            emitter,
            activity_id,
            &check_text,
            "web_research",
        )
        .await;
    }
}

/// Issue #162: der Teil einer Web-Recherche, den die KI tatsächlich als
/// Inhalt aus dem Web gelesen hat (Treffertitel, Seitentext) — Grundlage
/// der Prüfung auf eingeschleuste Anweisungen.
fn injection_check_text(activity: &WebActivity) -> String {
    let mut text: String = activity
        .results
        .iter()
        .map(|r| format!("{}\n", r.title))
        .collect();
    if let Some(content) = &activity.content {
        text.push_str(content);
    }
    text
}
