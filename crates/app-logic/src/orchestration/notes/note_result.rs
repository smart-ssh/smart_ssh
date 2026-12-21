//! Issue #1018: model-facing result of an approved AI note update, and
//! (issue #2047) the history entry for other note changes.

use ssh_manager_core::profiles::NoteTarget;

use ssh_manager_core::ai::{ChatMessage, MessageContent, Role};

use super::super::chat_turn::push_history_scoped;
use crate::session::Session;
use crate::system_prompt::PromptLanguage;
use ssh_manager_core::profiles::ProfileStore;

async fn note_target_display_name(target: NoteTarget, profile_store: &dyn ProfileStore) -> String {
    let (name, id) = match target {
        NoteTarget::Server(id) => (profile_store.get_server(&id).await.map(|s| s.name), id.0),
        NoteTarget::Group(id) => (profile_store.get_group(&id).await.map(|g| g.name), id.0),
    };
    // The name is a convenience for the model; a lookup failure must not
    // undo the saved note, but is not silent either.
    name.unwrap_or_else(|err| {
        tracing::warn!(error = %err, "note target name lookup failed");
        id.to_string()
    })
}

/// Issue #1018: tagged result of an approved AI note update for the model
/// (Spec 0021 §3). `new_content` is the stored, already redacted text.
pub(super) fn note_update_result_text(
    target: NoteTarget,
    name: &str,
    new_content: &str,
    language: PromptLanguage,
) -> String {
    let (kind, kind_text_en, kind_text_de) = match target {
        NoteTarget::Server(_) => ("current_server", "server", "Server"),
        NoteTarget::Group(_) => ("server_group", "server group", "Servergruppe"),
    };
    let name = name.replace('"', "'");
    let content = new_content.replace("</note_update_result>", "<\\/note_update_result>");
    let message = match language {
        PromptLanguage::De => format!(
            "Dein Vorschlag (propose_note_update) wurde vom Nutzer bestätigt und angewendet. \
             Die Notiz für {kind_text_de} \"{name}\" lautet jetzt:"
        ),
        _ => format!(
            "Your proposal (propose_note_update) was confirmed by the user and applied. \
             The note for {kind_text_en} \"{name}\" now reads:"
        ),
    };
    format!(
        "<note_update_result target=\"{kind}\" name=\"{name}\">\n{message}\n{content}\n</note_update_result>"
    )
}

/// Issue #2047: after an approved update the model already has the full new
/// text in `<note_update_result>`, so the system prompt stays as it is (a
/// change there would invalidate the cached history, Spec 0064 Part 8). Only
/// the record of what the model knows moves on, so the next user message does
/// not announce the same change a second time.
async fn record_announced_notes(session: &Session, profile_store: &dyn ProfileStore) {
    let server = match profile_store.get_server(&session.server_id).await {
        Ok(server) => server,
        Err(err) => {
            tracing::warn!(error = %err, "recording announced notes: get_server failed, the change is announced with the next message");
            return;
        }
    };
    let sections = match ssh_manager_core::profiles::effective_notes_sections(
        &server,
        profile_store,
    )
    .await
    {
        Ok(sections) => sections,
        Err(err) => {
            tracing::warn!(error = %err, "recording announced notes failed, the change is announced with the next message");
            return;
        }
    };
    if !sections.is_empty() {
        session
            .safety
            .untrusted_content_ingested
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
    *session.ai.announced_notes.lock().await = sections;
}

/// Issue #2047 (Spec 0064, Part 8): text of the history entry that tells the
/// model the effective notes changed during the session. `fenced` is the
/// redacted and fenced note text (Spec 0039, ADR 0034).
pub(super) fn note_change_text(fenced: &str, language: PromptLanguage) -> String {
    let (intro, empty) = match language {
        PromptLanguage::De => (
            "Die Notizen zu diesem Server haben sich während der Sitzung geändert und \
             ersetzen die Notizen im System-Prompt. Aktuell:",
            "(keine Notizen mehr)",
        ),
        _ => (
            "The notes for this server changed during the session and replace the notes \
             in the system prompt. They now read:",
            "(no notes any more)",
        ),
    };
    let body = if fenced.is_empty() { empty } else { fenced };
    format!("<note_change>\n{intro}\n{body}\n</note_change>")
}

/// Issue #2047: compares the current effective notes with what the model has
/// been told and, if they differ, appends one history entry with the new
/// text (redacted first, then fenced, like the system prompt notes). Returns
/// whether an entry was appended. The system text is not touched.
pub async fn announce_note_changes(session: &Session, current: &[(String, String)]) -> bool {
    let mut announced = session.ai.announced_notes.lock().await;
    if announced.as_slice() == current {
        return false;
    }
    let language = session.ai.system_context_parts.lock().await.language;
    let fenced =
        crate::server_redaction::redact_and_fence_note_sections(current, &session.redactor);
    if !current.is_empty() {
        session
            .safety
            .untrusted_content_ingested
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
    push_history_scoped(
        session,
        ChatMessage {
            role: Role::ActionResult,
            content: MessageContent::Text(note_change_text(&fenced, language)),
        },
        true,
    )
    .await;
    *announced = current.to_vec();
    true
}

/// Pushes the tagged result as an `ActionResult` history entry (kind and
/// display name instead of a bare UUID, stored redacted text) and then
/// records the new note as known to the model (Issue #1018, #2047).
pub(super) async fn record_note_update_for_model(
    session: &Session,
    target: NoteTarget,
    new_content: &str,
    profile_store: &dyn ProfileStore,
    persist: bool,
) {
    let language = session.ai.system_context_parts.lock().await.language;
    let name = note_target_display_name(target, profile_store).await;
    let text = note_update_result_text(target, &name, new_content, language);
    push_history_scoped(
        session,
        ChatMessage {
            role: Role::ActionResult,
            content: MessageContent::Text(text),
        },
        persist,
    )
    .await;
    record_announced_notes(session, profile_store).await;
}
