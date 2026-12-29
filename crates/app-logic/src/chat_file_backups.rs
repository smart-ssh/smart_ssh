//! Issue #1953: the server-side backups a session's chat remembers (Spec 0020,
//! §4.2 item 4, §7).
//!
//! Functional state of the chat, like its messages (ADR 0161: not an activity
//! record). The entries live in the chat session store and share the chat's
//! lifetime; this module records one after a successful AI file write, loads
//! the ones of the current chat for the system prompt and announces changes.

use persistence_sqlite::{ChatFileBackup, SqliteChatSessionStore};
use ssh_manager_core::ai::OutputRedactor;

use crate::events::{emit_chat_backups_changed, EventEmitter};
use crate::ids::SessionId;
use crate::session::Session;

/// The store and id of the session's current saved chat, but only when that
/// chat belongs to the session's server: a session never reads or changes the
/// backups of another server's chat. `None` for a session without a saved chat
/// (local pseudo-server, MCP-only, tests), for a chat of another server and
/// when the store fails (logged without paths).
pub async fn current_chat_of_server(
    session: &Session,
) -> Option<(SqliteChatSessionStore, uuid::Uuid)> {
    let store = session.persistence.chat_session_store.clone()?;
    let chat_session_id = (*session.persistence.chat_session_id.lock().await)?;
    match store
        .session_belongs_to_server(chat_session_id, &session.server_id)
        .await
    {
        Ok(true) => Some((store, chat_session_id)),
        Ok(false) => None,
        Err(err) => {
            tracing::warn!(error = %err, "checking the server of the chat failed");
            None
        }
    }
}

/// The entries of the session's current saved chat, newest first. Empty when
/// [`current_chat_of_server`] finds none and when the store fails — the prompt
/// then simply has no section; the failure is logged without paths.
pub async fn current_file_backups(session: &Session) -> Vec<ChatFileBackup> {
    let Some((store, chat_session_id)) = current_chat_of_server(session).await else {
        return Vec::new();
    };
    match store.list_file_backups(chat_session_id).await {
        Ok(entries) => entries,
        Err(err) => {
            tracing::warn!(error = %err, "loading the chat's file backups failed");
            Vec::new()
        }
    }
}

/// Stores one entry for the session's current saved chat after an AI write
/// created `backup_path` for `original_path`, then emits the change event.
///
/// Records nothing when the session has no saved chat of its server, when `persist` is off
/// (MCP actions), or when the session's redactor changes either path (the
/// chat result shows the redacted path then; Spec 0034 §3: stored redacted,
/// not raw). A failing store never fails the write: it is logged without
/// paths.
pub(crate) async fn record_file_backup(
    session: &Session,
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    persist: bool,
    (original_path, backup_path): (&str, &str),
    via_sudo: bool,
) {
    if !persist {
        return;
    }
    let Some((store, chat_session_id)) = current_chat_of_server(session).await else {
        return;
    };
    if session.redactor.redact_text(original_path) != original_path
        || session.redactor.redact_text(backup_path) != backup_path
    {
        return;
    }
    match store
        .add_file_backup(chat_session_id, original_path, backup_path, via_sudo)
        .await
    {
        Ok(Some(_)) => match store.count_file_backups(chat_session_id).await {
            Ok(count) => emit_chat_backups_changed(emitter, session_id, chat_session_id, count),
            Err(err) => tracing::warn!(error = %err, "counting the chat's file backups failed"),
        },
        Ok(None) => {}
        Err(err) => tracing::warn!(error = %err, "recording a file backup failed"),
    }
}
