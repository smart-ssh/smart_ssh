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

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct SftpTransferFinishedPayload {
    session_id: SessionId,
    transfer_id: Uuid,
    /// `None` bei Erfolg, sonst die Fehlermeldung.
    error: Option<String>,
    /// Issue #622: `cancelled` (Abbrechen-Knopf) oder `stopped` (bestätigtes
    /// Ausschalten des erhöhten Modus bzw. Widerruf). Dann ist `error`
    /// `None` — ein Abbruch ist kein Kanalfehler.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(type = "\"cancelled\" | \"stopped\" | null"))]
    stopped: Option<&'static str>,
    /// Issue #622: bei einem abgebrochenen Upload, dessen Teildatei auf dem
    /// Server nicht entfernt werden konnte: ihr Pfad.
    #[serde(skip_serializing_if = "Option::is_none")]
    incomplete_remote_path: Option<String>,
    /// Issue #658: recursive delete/chmod/chown — entries changed before the end.
    #[serde(skip_serializing_if = "Option::is_none")]
    entries_done: Option<u64>,
}

pub fn emit_sftp_transfer_finished(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    transfer_id: Uuid,
    error: Option<String>,
) {
    emit(
        emitter,
        names::SFTP_TRANSFER_FINISHED,
        &SftpTransferFinishedPayload {
            session_id,
            transfer_id,
            error,
            stopped: None,
            incomplete_remote_path: None,
            entries_done: None,
        },
    );
}

/// Issue #622: der Transfer wurde gestoppt (`stopped`: `"cancelled"` oder
/// `"stopped"`). Kein Fehlertext — die Zeile zeigt den Zustand.
pub fn emit_sftp_transfer_stopped(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    transfer_id: Uuid,
    stopped: &'static str,
    incomplete_remote_path: Option<String>,
) {
    emit(
        emitter,
        names::SFTP_TRANSFER_FINISHED,
        &SftpTransferFinishedPayload {
            session_id,
            transfer_id,
            error: None,
            stopped: Some(stopped),
            incomplete_remote_path,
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
    error: Option<String>,
    stopped: Option<&'static str>,
    entries_done: u64,
) {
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
        },
    );
}

/// Issue #658: entries done / total of a recursive delete/chmod/chown.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct SftpEntriesProgress {
    pub done: u64,
    pub total: Option<u64>,
}

/// Issue #658: throttled progress of a recursive delete/chmod/chown.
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

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct SftpTransferProgressPayload {
    session_id: SessionId,
    transfer_id: Uuid,
    bytes_done: u64,
    total_bytes: Option<u64>,
    /// Ordner-Transfers: Dateien fertig / gesamt (erst nach dem Durchlaufen
    /// des Baums bekannt) und Byte-Summen über alle Dateien.
    #[serde(skip_serializing_if = "Option::is_none")]
    folder: Option<SftpFolderProgress>,
    /// Issue #658: recursive delete/chmod/chown.
    #[serde(skip_serializing_if = "Option::is_none")]
    entries: Option<SftpEntriesProgress>,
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
            bytes_done,
            total_bytes,
            folder,
            entries: None,
        },
    );
}
