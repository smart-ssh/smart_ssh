//! Issue #1018: model-facing result of an approved AI note update, and
//! (issue #2047) the history entry for other note changes and the reload of
//! the prompt notes.

use ssh_manager_core::profiles::{NoteSection, NoteTarget};

use ssh_manager_core::ai::{ChatMessage, MessageContent, Role};

use super::super::chat_turn::{push_history_at, push_history_scoped, HistoryPlacement};
use crate::connect::session_builder::stored_note_sections;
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

/// Label of the target's section, as `effective_notes_sections` writes it: the
/// group name, or `Server "<name>"`.
fn note_section_label(target: NoteTarget, name: &str) -> String {
    match target {
        NoteTarget::Server(_) => format!("Server \"{name}\""),
        NoteTarget::Group(_) => name.to_string(),
    }
}

/// The notes the model knows after it was told `told`: that section for its
/// target (none if its text is blank), every other section as `announced` has
/// it. It records what the model was told, not what is stored by now, so a
/// change made meanwhile still differs and is announced with the next user
/// message, like a change of another section. `current` (the effective notes
/// as stored) only places a section the model did not know yet.
///
/// Sections are matched by target; labels are display names and can repeat.
pub(super) fn merge_target_section(
    announced: &[NoteSection],
    current: &[NoteSection],
    told: NoteSection,
) -> Vec<NoteSection> {
    let mut merged = announced.to_vec();
    let known = merged.iter().position(|s| s.target == told.target);
    if let Some(at) = known {
        merged.remove(at);
    }
    if told.text.trim().is_empty() {
        return merged;
    }
    let rank = |wanted: NoteTarget| current.iter().position(|s| s.target == wanted);
    let at = known
        .or_else(|| {
            let target = rank(told.target)?;
            merged
                .iter()
                .position(|s| rank(s.target).is_some_and(|other| other > target))
        })
        .unwrap_or(merged.len());
    merged.insert(at, told);
    merged
}

/// Issue #2047: brings the model up to the current effective notes. Once the
/// provider has answered a request, a difference to what the model has
/// been told adds one history entry with the new text (redacted first, then
/// fenced) and leaves the system text alone. Until then
/// (`note_snapshot_open`) there is no cached prefix to keep: the notes replace
/// the snapshot in `system_context_parts`, which the caller assembles into the
/// system text, and no entry is added. Note entries already in the history
/// (an update the user confirmed meanwhile) may be older than these notes, so
/// they are marked as outdated. Returns whether an entry was added.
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
    current: impl std::future::Future<Output = Vec<NoteSection>>,
    placement: HistoryPlacement,
) -> bool {
    let mut announced = session.ai.announced_notes.lock().await;
    let current = current.await;
    let open = session
        .ai
        .note_snapshot_open
        .load(std::sync::atomic::Ordering::SeqCst);
    if !open && *announced == current {
        return false;
    }
    if !current.is_empty() {
        session
            .safety
            .untrusted_content_ingested
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
    if open {
        session.ai.system_context_parts.lock().await.note_sections = current.clone();
        let history_len = session.ai.context.lock().await.history.len();
        session
            .ai
            .outdated_note_prefix
            .store(history_len, std::sync::atomic::Ordering::SeqCst);
        *announced = current;
        return false;
    }
    let language = session.ai.system_context_parts.lock().await.language;
    let fenced =
        crate::server_redaction::redact_and_fence_note_sections(&current, &session.redactor);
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
    local_sections: Option<Vec<NoteSection>>,
) -> bool {
    // Held from the read on, see `announce_note_changes`.
    let mut announced = session.ai.announced_notes.lock().await;
    let sections = if let Some(sections) = local_sections {
        sections
    } else {
        match stored_note_sections(&session.server_id, profile_store).await {
            Ok(sections) => sections,
            Err(err) => {
                tracing::warn!(error = %err, "note reload failed, prompt keeps the old note");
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
    let told = NoteSection {
        target,
        label,
        text: new_content.to_string(),
    };
    let fenced = crate::server_redaction::redact_and_fence_note_sections(
        std::slice::from_ref(&told),
        &session.redactor,
    );
    session
        .safety
        .untrusted_content_ingested
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let text = note_update_result_text(target, &name, &fenced, language);
    // Only places a section the model did not know yet; the local
    // pseudo-server has no row and only ever one section.
    let order = stored_note_sections(&session.server_id, profile_store)
        .await
        .unwrap_or_else(|err| {
            tracing::warn!(error = %err, "reading the note order failed");
            Vec::new()
        });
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
    *announced = merge_target_section(&announced, &order, told);
}
