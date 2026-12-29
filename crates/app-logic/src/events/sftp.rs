//! Events of the manual file browser's transfers (Spec 0020, section 5).

use serde::Serialize;
use uuid::Uuid;

use super::{emit, EventEmitter};
use crate::event_names as names;
use crate::ids::SessionId;

// --- Spec 0020, Abschnitt 5: Manueller Dateibrowser ------------------------

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub enum SftpTransferKind {
    Upload,
    Download,
    /// Issue #658: recursive delete of a folder.
    Delete,
    /// Issue #658: recursive permission change.
    Chmod,
    /// Issue #654: recursive owner/group change.
    Chown,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct SftpTransferStartedPayload {
    session_id: SessionId,
    transfer_id: Uuid,
    kind: SftpTransferKind,
    file_name: String,
    total_bytes: Option<u64>,
}

/// Spec 0020, Abschnitt 5, letzter Punkt: Fortschrittsanzeige für Transfers.
/// Issue #622: Transfers laufen in Stücken (`SftpSession::read_file_chunked`/
/// `write_file_chunked`); zwischen "started" und "finished" kommen gedrosselte
/// `sftp-transfer-progress`-Ereignisse. Fehlt ein Fortschrittswert (Gesamtgröße
/// unbekannt), zeigt das Frontend weiter den unbestimmten Fortschritt.
pub fn emit_sftp_transfer_started(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    transfer_id: Uuid,
    kind: SftpTransferKind,
    file_name: String,
    total_bytes: Option<u64>,
) {
    emit(
        emitter,
        names::SFTP_TRANSFER_STARTED,
        &SftpTransferStartedPayload {
            session_id,
            transfer_id,
            kind,
            file_name,
            total_bytes,
        },
    );
}

/// How a transfer row ends. `Cancelled` (cancel button) and `Stopped`
/// (confirmed switch-off of elevated mode, or revocation; issue #622) are
/// final states, not channel errors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub enum SftpTransferEnd {
    Finished,
    /// `incomplete_remote_path`: a cancelled upload whose partial file is
    /// still on the server (issues #622, #2270).
    #[serde(rename_all = "camelCase")]
    Cancelled {
        #[serde(skip_serializing_if = "Option::is_none")]
        incomplete_remote_path: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Stopped {
        #[serde(skip_serializing_if = "Option::is_none")]
        incomplete_remote_path: Option<String>,
    },
    /// `error_code`: stable code of the error (`SshError::code`), when the
    /// failure has one, so the row can show it translated instead of `error`.
    /// `incomplete_remote_path`: an upload that failed after it may have
    /// created, emptied or partly written the remote file, which was not
    /// removed (issue #2270).
    #[serde(rename_all = "camelCase")]
    Failed {
        error: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        error_code: Option<&'static str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        incomplete_remote_path: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct SftpTransferFinishedPayload {
    session_id: SessionId,
    transfer_id: Uuid,
    end: SftpTransferEnd,
    /// Issue #658: recursive delete/chmod/chown — entries changed before the end.
    #[serde(skip_serializing_if = "Option::is_none")]
    entries_done: Option<u64>,
}

pub fn emit_sftp_transfer_finished(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    transfer_id: Uuid,
    end: SftpTransferEnd,
) {
    emit(
        emitter,
        names::SFTP_TRANSFER_FINISHED,
        &SftpTransferFinishedPayload {
            session_id,
            transfer_id,
            end,
            entries_done: None,
        },
    );
}

/// Issue #658: end of a recursive delete/chmod/chown row, with the number of
/// entries changed (also for `cancelled` / `stopped` / errors).
pub fn emit_sftp_entries_finished(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    transfer_id: Uuid,
    end: SftpTransferEnd,
    entries_done: u64,
) {
    emit(
        emitter,
        names::SFTP_TRANSFER_FINISHED,
        &SftpTransferFinishedPayload {
            session_id,
            transfer_id,
            end,
            entries_done: Some(entries_done),
        },
    );
}

/// Issue #658: throttled progress of a recursive delete/chmod/chown.
pub fn emit_sftp_entries_progress(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    transfer_id: Uuid,
    done: u64,
    total: Option<u64>,
    on_server: bool,
) {
    emit(
        emitter,
        names::SFTP_TRANSFER_PROGRESS,
        &SftpTransferProgressPayload {
            session_id,
            transfer_id,
            progress: SftpProgress::Entries {
                done,
                total,
                on_server,
            },
        },
    );
}

/// Progress of a running row: bytes for upload/download, entries for a
/// recursive delete/chmod/chown (issue #658).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub enum SftpProgress {
    #[serde(rename_all = "camelCase")]
    Bytes {
        bytes_done: u64,
        total_bytes: Option<u64>,
        /// Ordner-Transfers: Dateien fertig / gesamt (erst nach dem
        /// Durchlaufen des Baums bekannt) und Byte-Summen über alle Dateien.
        #[serde(skip_serializing_if = "Option::is_none")]
        folder: Option<SftpFolderProgress>,
    },
    #[serde(rename_all = "camelCase")]
    Entries {
        done: u64,
        total: Option<u64>,
        /// Spec 0054, part 3: runs on the server as one command (no counts).
        on_server: bool,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct SftpTransferProgressPayload {
    session_id: SessionId,
    transfer_id: Uuid,
    progress: SftpProgress,
}

/// Issue #622: Gesamtfortschritt eines Ordner-Transfers.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct SftpFolderProgress {
    pub files_done: u64,
    pub files_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

/// Issue #622: Fortschritt eines laufenden Transfers. Der Aufrufer drosselt
/// (höchstens ca. 4 Ereignisse pro Sekunde je Transfer).
pub fn emit_sftp_transfer_progress(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    transfer_id: Uuid,
    bytes_done: u64,
    total_bytes: Option<u64>,
    folder: Option<SftpFolderProgress>,
) {
    emit(
        emitter,
        names::SFTP_TRANSFER_PROGRESS,
        &SftpTransferProgressPayload {
            session_id,
            transfer_id,
            progress: SftpProgress::Bytes {
                bytes_done,
                total_bytes,
                folder,
            },
        },
    );
}
