//! Issue #658: rows of recursive delete/chmod/chown (split from `events.rs` for size).
use super::*;

/// Issue #658: end of a recursive delete/chmod row, with the number of
/// entries changed (also for `cancelled` / `stopped` / errors).
pub fn emit_sftp_entries_finished(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    transfer_id: Uuid,
    error: Option<(String, &'static str)>,
    stopped: Option<&'static str>,
    entries_done: u64,
) {
    let (error, error_code) = error.map_or((None, None), |(e, code)| (Some(e), Some(code)));
    emit(
        emitter,
        names::SFTP_TRANSFER_FINISHED,
        &SftpTransferFinishedPayload {
            session_id,
            transfer_id,
            error,
            stopped,
            incomplete_remote_path: None,
            entries_done: Some(entries_done),
            error_code,
        },
    );
}

/// Issue #658: entries done / total of a recursive delete/chmod.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct SftpEntriesProgress {
    pub done: u64,
    pub total: Option<u64>,
    /// Spec 0054, part 3: runs on the server as one command (no counts).
    pub on_server: bool,
}

/// Issue #658: throttled progress of a recursive delete/chmod.
pub fn emit_sftp_entries_progress(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    transfer_id: Uuid,
    entries: SftpEntriesProgress,
) {
    emit(
        emitter,
        names::SFTP_TRANSFER_PROGRESS,
        &SftpTransferProgressPayload {
            session_id,
            transfer_id,
            bytes_done: 0,
            total_bytes: None,
            folder: None,
            entries: Some(entries),
        },
    );
}
