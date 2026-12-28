//! Issue #1018: model-facing result of an approved AI note update, and
//! (issue #2047) the history entry for other note changes and the reload of
//! the prompt notes.

use ssh_manager_core::profiles::NoteTarget;

use ssh_manager_core::ai::{ChatMessage, MessageContent, Role};

use super::super::chat_turn::{push_history_at, push_history_scoped, HistoryPlacement};
use crate::note_entries::note_change_text;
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

/// Label of the target's section in the effective notes
/// (`effective_notes_sections`): the group name, or `Server "<name>"`.
fn note_section_label(target: NoteTarget, name: &str) -> String {
    match target {
        NoteTarget::Server(_) => format!("Server \"{name}\""),
        NoteTarget::Group(_) => name.to_string(),
    }
}

/// Issue #1018: tagged result of an approved AI note update for the model
/// (Spec 0021 §3). `fenced_content` is the new note, redacted and fenced as
/// untrusted content (Spec 0039, ADR 0034); the fence escapes `<`, so the
/// note cannot close the wrapping tag.
pub(super) fn note_update_result_text(
    target: NoteTarget,
    name: &str,
    fenced_content: &str,
    language: PromptLanguage,
) -> String {
    let (kind, kind_text_en, kind_text_de) = match target {
        NoteTarget::Server(_) => ("current_server", "server", "Server"),
        NoteTarget::Group(_) => ("server_group", "server group", "Servergruppe"),
    };
    let name = name.replace('"', "'");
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
        "<note_update_result target=\"{kind}\" name=\"{name}\">\n{message}\n{fenced_content}\n</note_update_result>"
    )
}

/// Issue #2047: after an approved update the model already has the full new
/// text in `<note_update_result>`, so the system prompt stays as it is (a
/// change there would invalidate the cached history, Spec 0064 Part 8). Only
/// the record of what the model knows moves on, and only for the section of
/// the updated target: a change to another section that the model has not
/// been told about stays announced with the next user message. Nothing moves
/// when a lookup fails or when section labels are not unique (a label is a
/// display name, so two sections can share one and the target cannot be told
/// apart), so the change is announced once more rather than lost.
async fn record_announced_notes(
    session: &Session,
    profile_store: &dyn ProfileStore,
    target_label: &str,
) {
    let server = match profile_store.get_server(&session.server_id).await {
        Ok(server) => server,
        Err(err) => {
            tracing::warn!(error = %err, "recording announced notes: get_server failed, the change is announced with the next message");
            return;
        }
    };
    let current = match ssh_manager_core::profiles::effective_notes_sections(&server, profile_store)
        .await
    {
        Ok(sections) => sections,
        Err(err) => {
            tracing::warn!(error = %err, "recording announced notes failed, the change is announced with the next message");
            return;
        }
    };
    let mut announced = session.ai.announced_notes.lock().await;
    *announced = merge_target_section(&announced, &current, target_label);
}

/// The notes the model knows after it was told the new text of
/// `target_label`: the target's section as it is now, every other section as
/// `announced` has it. Sections the model was told about that no longer exist
/// are kept (their removal is still to be announced); the target's own
/// section is gone from the result when it is gone from `current`. Labels are
/// display names and not necessarily unique; if any label repeats in either
/// list, `announced` is returned unchanged.
pub(super) fn merge_target_section(
    announced: &[(String, String)],
    current: &[(String, String)],
    target_label: &str,
) -> Vec<(String, String)> {
    let unique = |sections: &[(String, String)]| {
        let mut labels: Vec<&str> = sections.iter().map(|(l, _)| l.as_str()).collect();
        labels.sort_unstable();
        labels.windows(2).all(|w| w[0] != w[1])
    };
    if !unique(announced) || !unique(current) {
        return announced.to_vec();
    }
    let mut merged: Vec<(String, String)> = Vec::new();
    for (label, text) in current {
        if label == target_label {
            merged.push((label.clone(), text.clone()));
        } else if let Some(known) = announced.iter().find(|(l, _)| l == label) {
            merged.push(known.clone());
        }
    }
    for (label, text) in announced {
        if label != target_label && !current.iter().any(|(l, _)| l == label) {
            merged.push((label.clone(), text.clone()));
        }
    }
    merged
}

/// Issue #2047: compares the current effective notes with what the model has
/// been told and, if they differ, adds one history entry with the new text
/// (redacted first, then fenced, like the system prompt notes). Returns
/// whether an entry was added. The system text is not touched.
///
/// `placement` is [`HistoryPlacement::BeforeLastUserText`] when a user text is
/// being resent: that text then stays last and can be retried again. The entry
/// is not persisted in that case (stored behind the user text it would make a
/// restored chat unretryable); a restored chat builds its system text from the
/// current notes anyway.
pub async fn announce_note_changes(
    session: &Session,
    current: &[(String, String)],
    placement: HistoryPlacement,
) -> bool {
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
    let entry = ChatMessage {
        role: Role::ActionResult,
        content: MessageContent::Text(note_change_text(&fenced, language)),
    };
    push_history_at(session, entry, placement).await;
    *announced = current.to_vec();
    true
}

/// Reloads the stored note sections into the session prompt. `false` if they
/// could not be loaded (logged once here); the prompt then keeps the old note.
/// Older note entries are then sent without their note text, so none of them
/// overrides the reloaded one.
/// `local_sections` are the sections of the local pseudo-server, which has no
/// `servers` row to look up; with `None` the store is asked.
pub(super) async fn reload_session_note_context(
    session: &Session,
    profile_store: &dyn ProfileStore,
    local_sections: Option<Vec<(String, String)>>,
) -> bool {
    let sections = if let Some(sections) = local_sections {
        sections
    } else {
        let server = match profile_store.get_server(&session.server_id).await {
            Ok(server) => server,
            Err(err) => {
                tracing::warn!(error = %err, "note reload failed (get_server), prompt keeps the old note");
                return false;
            }
        };
        match ssh_manager_core::profiles::effective_notes_sections(&server, profile_store).await {
            Ok(sections) => sections,
            Err(err) => {
                tracing::warn!(error = %err, "note reload failed (sections), prompt keeps the old note");
                return false;
            }
        }
    };
    *session.ai.announced_notes.lock().await = sections.clone();
    let assembled = {
        let mut parts = session.ai.system_context_parts.lock().await;
        parts.note_sections = sections;
        if parts.has_notes() {
            session
                .safety
                .untrusted_content_ingested
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        parts.assemble()
    };
    let mut ctx = session.ai.context.lock().await;
    ctx.system_context = assembled;
    session
        .ai
        .outdated_note_prefix
        .store(ctx.history.len(), std::sync::atomic::Ordering::SeqCst);
    true
}

/// Pushes the tagged result as an `ActionResult` history entry (kind and
/// display name instead of a bare UUID, redacted and fenced text) and then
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
    let label = note_section_label(target, &name);
    let fenced = crate::server_redaction::redact_and_fence_note_sections(
        &[(label.clone(), new_content.to_string())],
        &session.redactor,
    );
    session
        .safety
        .untrusted_content_ingested
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let text = note_update_result_text(target, &name, &fenced, language);
    push_history_scoped(
        session,
        ChatMessage {
            role: Role::ActionResult,
            content: MessageContent::Text(text),
        },
        persist,
    )
    .await;
    record_announced_notes(session, profile_store, &label).await;
}
