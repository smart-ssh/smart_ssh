//! Issue #1953: removing one recorded backup of a chat for an extension
//! ([`crate::chat_backups::remove_file_backup`]).
//!
//! Same trust model as the manual delete of the file browser (Spec 0054): no
//! filter engine, the caller confirms. It is deliberately **not** built on
//! `sftp_delete`/`delete_recursive`: the type is checked with `lstat` (never
//! followed), and exactly one SFTP `REMOVE` follows, which cannot remove a
//! directory and does not follow a symlink in the last path component.

use super::*;
use crate::chat_backups::{RemoveBackupOutcome, CHAT_BACKUP_NOT_FOUND};

fn not_found() -> CommandError {
    CommandError::with_code(
        "This backup is not recorded for the current chat of the session.",
        CHAT_BACKUP_NOT_FOUND,
    )
}

/// The whole flow on a bare session registry (no `AppState`, so tests can run
/// it): look the entry up, pick the channel, remove, update store and event.
pub(crate) async fn remove_file_backup_in(
    sessions: &SessionManager,
    registry: &ElevatedSftpRegistry,
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    entry_id: Uuid,
    elevated: bool,
) -> CommandResult<RemoveBackupOutcome> {
    let session = app_logic::session::require_session(sessions, session_id)?;
    let (Some(store), Some(chat_id)) = (
        session.persistence.chat_session_store.clone(),
        *session.persistence.chat_session_id.lock().await,
    ) else {
        return Err(not_found());
    };
    let Some(entry) = store.get_file_backup(chat_id, entry_id).await? else {
        return Err(not_found());
    };
    // Never enables elevation and never opens a channel: no active channel
    // means nothing is touched.
    let elevated_user = if elevated {
        match registry.active_target_user(session_id) {
            Some(user) => Some(user),
            None => return Ok(RemoveBackupOutcome::ElevationNotActive),
        }
    } else {
        None
    };
    let path = entry.backup_path;
    let result = run_browser_command_in(
        sessions,
        registry,
        session_id,
        elevated_user,
        |session, channel| async move { remove_in_channel(&session, &channel, &path).await },
    )
    .await;
    let outcome = match result {
        Ok(outcome) => outcome,
        // Revoked between the lookup and the operation.
        Err(err) if err.code == Some(ELEVATED_CHANNEL_INACTIVE_CODE) => {
            return Ok(RemoveBackupOutcome::ElevationNotActive)
        }
        Err(err) => return Err(err),
    };
    if matches!(
        outcome,
        RemoveBackupOutcome::Removed
            | RemoveBackupOutcome::AlreadyGone
            | RemoveBackupOutcome::NotARegularFile
    ) {
        store.drop_file_backup(chat_id, entry_id).await?;
        let count = store.count_file_backups(chat_id).await?;
        app_logic::events::emit_chat_backups_changed(emitter, session_id, chat_id, count);
    }
    Ok(outcome)
}

/// The SFTP part, on the channel the caller chose.
async fn remove_in_channel(
    session: &Session,
    channel: &BrowserChannel,
    path: &str,
) -> CommandResult<RemoveBackupOutcome> {
    let mut guard = lock_browser_sftp(session, channel).await;
    // Spec 0085, A1.4: before the operations, so a revocation in between
    // still leaves the audit line.
    let audit = guard.elevated_user();
    let mut sftp = guard.sftp().await?;
    let outcome = remove_checked(&mut sftp, path).await;
    audit_elevated_change(
        audit.as_ref(),
        "delete",
        path,
        matches!(outcome, Ok(RemoveBackupOutcome::Removed)),
    );
    outcome
}

async fn remove_checked(
    sftp: &mut dyn SftpSession,
    path: &str,
) -> CommandResult<RemoveBackupOutcome> {
    let entry = match sftp.lstat(path).await {
        Ok(entry) => entry,
        Err(SshError::SftpPermissionDenied(_)) => return Ok(RemoveBackupOutcome::PermissionDenied),
        Err(err) => {
            return if absent_from_parent(sftp, path).await {
                Ok(RemoveBackupOutcome::AlreadyGone)
            } else {
                Err(err.into())
            };
        }
    };
    if entry.is_dir || entry.is_symlink || entry.is_regular_file != Some(true) {
        return Ok(RemoveBackupOutcome::NotARegularFile);
    }
    match sftp.remove(path).await {
        Ok(()) => Ok(RemoveBackupOutcome::Removed),
        Err(SshError::SftpPermissionDenied(_)) => Ok(RemoveBackupOutcome::PermissionDenied),
        Err(err) => Err(err.into()),
    }
}

/// The transport has no typed "not found" (SFTP `NoSuchFile` arrives as a
/// channel error), so a failed `lstat` counts as "gone" only when the parent
/// folder lists fine and does not hold the name.
async fn absent_from_parent(sftp: &mut dyn SftpSession, path: &str) -> bool {
    let Some((parent, name)) = path.rsplit_once('/') else {
        return false;
    };
    let parent = if parent.is_empty() { "/" } else { parent };
    match sftp.list_dir(parent).await {
        Ok(entries) => !name.is_empty() && !entries.iter().any(|e| e.name == name),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests;
