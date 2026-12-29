//! Issue #1953: extension API to remove one of the server-side backups a chat
//! remembers (Spec 0020, §7; Spec 0038).
//!
//! The listing is a plain store read ([`app_logic::ext::list_chat_file_backups`]);
//! removing needs the session's file-browser channel and therefore lives here,
//! next to the browser commands. It is **not** a Tauri command, not an AI
//! action and not reachable through MCP: only an embedding crate can call it,
//! and the confirmation is the caller's responsibility, as for the manual
//! delete in the file browser (Spec 0054).

use app_logic::error::CommandResult;
use app_logic::state::{AppState, SessionId};
use tauri::{AppHandle, Manager, Runtime};
use uuid::Uuid;

use crate::elevated_sftp::ElevatedSftpRegistry;
use crate::event_emitter::TauriEventEmitter;

/// What [`remove_file_backup`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoveBackupOutcome {
    /// The regular file was removed; the entry is dropped.
    Removed,
    /// Nothing sits at the path any more; the entry is dropped.
    AlreadyGone,
    /// A symlink, directory or other type sits at the path. Nothing was
    /// removed; the entry is dropped (it no longer describes a backup).
    NotARegularFile,
    /// The server refused; the entry is kept.
    PermissionDenied,
    /// `elevated` was requested but the session has no active elevated
    /// channel (Spec 0067). Nothing was touched; the entry is kept.
    ElevationNotActive,
}

/// Stable error code: the entry does not belong to the session's current
/// saved chat, or does not exist. Nothing was touched on the server.
pub const CHAT_BACKUP_NOT_FOUND: &str = "CHAT_BACKUP_NOT_FOUND";

/// Removes the backup recorded as `entry_id` through the open session
/// `session_id`. The path comes from the stored entry, never from the caller;
/// it must belong to the session's current saved chat. With `elevated`, the
/// session's active elevated browser channel is used exactly like the file
/// browser does (including its audit line); it is never enabled here.
///
/// The confirmation is the caller's responsibility.
pub async fn remove_file_backup<R: Runtime>(
    app: &AppHandle<R>,
    session_id: SessionId,
    entry_id: Uuid,
    elevated: bool,
) -> CommandResult<RemoveBackupOutcome> {
    let state = app.state::<AppState>();
    let registry = app.state::<ElevatedSftpRegistry>();
    let emitter = TauriEventEmitter(app.clone());
    crate::commands::sftp::remove_file_backup_in(
        &state.sessions,
        &registry,
        &emitter,
        session_id,
        entry_id,
        elevated,
    )
    .await
}
