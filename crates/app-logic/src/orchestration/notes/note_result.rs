//! Issue #1018: model-facing result of an approved AI note update, and
//! (issue #2047) the history entry for other note changes and the reload of
//! the prompt notes.

use ssh_manager_core::profiles::NoteTarget;

use ssh_manager_core::ai::{ChatMessage, MessageContent, Role};

use super::super::chat_turn::{push_history_at, push_history_scoped, HistoryPlacement};
use crate::note_entries::{note_change_text, note_update_result_text};
use crate::session::Session;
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

/// The notes the model knows after it was told `told` as the new text of
/// `target_label`: that text as the target's section (none if it is blank),
/// every other section as `announced` has it. It records what the model was
/// told, not what is stored by now, so a change made meanwhile still differs
/// and is announced with the next user message, like a change of another
/// section. `current` (the effective notes as stored) only places a section
/// the model did not know yet.
///
/// Labels are display names and can repeat: every section with the target's
/// label then gives way to the one told, so the result differs from the
/// stored notes and they are announced once more.
pub(super) fn merge_target_section(
    announced: &[(String, String)],
    current: &[(String, String)],
    target_label: &str,
    told: &str,
) -> Vec<(String, String)> {
    let mut merged: Vec<(String, String)> = announced
        .iter()
        .filter(|(label, _)| label != target_label)
        .cloned()
        .collect();
    if told.trim().is_empty() {
        return merged;
    }
    let rank = |wanted: &str| current.iter().position(|(label, _)| label == wanted);
    let at = announced
        .iter()
        .position(|(label, _)| label == target_label)
        .or_else(|| {
            let target = rank(target_label)?;
            merged
                .iter()
                .position(|(label, _)| rank(label).is_some_and(|other| other > target))
        })
        .unwrap_or(merged.len());
    merged.insert(at, (target_label.to_string(), told.to_string()));
    merged
}

/// Issue #2047: compares the current effective notes with what the model has
/// been told and, if they differ, adds one history entry with the new text
/// (redacted first, then fenced, like the system prompt notes). Returns
/// whether an entry was added. The system text is not touched.
///
/// `current` reads the stored notes. It is awaited under the lock of
/// `announced_notes`, which every change of what the model was told holds
/// together with its history change (this function, an approved update, the
/// reload on disconnect, "new chat"). So the notes compared are never older
/// than an entry already in the history.
///
/// `placement` is [`HistoryPlacement::BeforeLastUserText`] when the request
/// brings no new user text (a resend, or the follow-up for an injected message
/// that was never sent): the trailing user text then stays last and can be
/// retried. The entry is not persisted in that case (stored behind the user text it would make a
/// restored chat unretryable); a restored chat builds its system text from the
/// current notes anyway.
pub async fn announce_note_changes(
    session: &Session,
    current: impl std::future::Future<Output = Vec<(String, String)>>,
    placement: HistoryPlacement,
) -> bool {
    let mut announced = session.ai.announced_notes.lock().await;
    let current = current.await;
    if *announced == current {
        return false;
    }
    let language = session.ai.system_context_parts.lock().await.language;
    let fenced =
        crate::server_redaction::redact_and_fence_note_sections(&current, &session.redactor);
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
    *announced = current;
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
    // Held from the read on, see `announce_note_changes`.
    let mut announced = session.ai.announced_notes.lock().await;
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
    *announced = sections.clone();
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

/// The stored effective notes of the session's server; empty (and logged) if
/// they cannot be read.
async fn stored_note_sections(
    session: &Session,
    profile_store: &dyn ProfileStore,
) -> Vec<(String, String)> {
    let sections = match profile_store.get_server(&session.server_id).await {
        Ok(server) => {
            ssh_manager_core::profiles::effective_notes_sections(&server, profile_store).await
        }
        Err(err) => Err(err),
    };
    sections.unwrap_or_else(|err| {
        tracing::warn!(error = %err, "reading the note order failed");
        Vec::new()
    })
}

/// Pushes the tagged result as an `ActionResult` history entry (kind and
/// display name instead of a bare UUID, redacted and fenced text) and records
/// that text as known to the model (Issue #1018, #2047). The system prompt
/// stays as it is: a change there would invalidate the cached history (Spec
/// 0064 Part 8). Entry and record are one step under the lock of
/// `announced_notes`, see [`announce_note_changes`].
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
    let order = stored_note_sections(session, profile_store).await;
    let mut announced = session.ai.announced_notes.lock().await;
    push_history_scoped(
        session,
        ChatMessage {
            role: Role::ActionResult,
            content: MessageContent::Text(text),
        },
        persist,
    )
    .await;
    *announced = merge_target_section(&announced, &order, &label, new_content);
}
