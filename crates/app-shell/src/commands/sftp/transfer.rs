//! Issue #622: Up- und Downloads in Stücken, mit Fortschritt und Abbruch.
//!
//! * Der Speicher hält je Transfer höchstens ein Stück
//!   ([`TRANSFER_CHUNK_BYTES`]) — nie die ganze Datei.
//! * Ein Download schreibt in eine Temp-Datei neben dem Ziel und benennt sie
//!   erst nach dem Erfolg um; eine vorhandene Datei gleichen Namens wird
//!   erst dann ersetzt. Bei Abbruch oder Fehler wird die Temp-Datei gelöscht.
//! * Vor **jedem** Stück wird geprüft, ob die Operation gestoppt oder der
//!   erhöhte Kanal widerrufen wurde; danach wird kein weiteres Stück mehr
//!   verarbeitet.
//! * Ein Abbruch ist kein Kanalfehler: die Zeile bekommt `cancelled`
//!   (Abbrechen-Knopf) bzw. `stopped` (bestätigtes Ausschalten, Widerruf).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use ssh_manager_core::ssh::ExclusiveFileWriter;
use uuid::Uuid;

use app_logic::error::{CommandError, CommandResult};
use app_logic::events::{
    emit_sftp_transfer_finished, emit_sftp_transfer_progress, emit_sftp_transfer_started,
    EventEmitter, SftpTransferEnd, SftpTransferKind,
};
use app_logic::session::Session;
use app_logic::sftp_ops::remove_created_file;
use app_logic::state::SessionId;
use ssh_manager_core::ssh::{SftpSession, SshError, TransferEnd};

use crate::commands::elevation::{
    audit_elevated_change, file_name_of, lock_browser_sftp, BrowserChannel,
};
use crate::file_ops::{OpHandle, StopReason, PROGRESS_MIN_INTERVAL, TRANSFER_CHUNK_BYTES};

/// Stabiler Fehlercode: der Befehl endete, weil die Operation gestoppt wurde.
/// Das Frontend zeigt dafür keinen Fehler (die Zeile trägt den Zustand).
pub(crate) const FILE_OPERATION_STOPPED: &str = "FILE_OPERATION_STOPPED";

pub(super) fn stopped_error() -> CommandError {
    CommandError::with_code("Die Operation wurde gestoppt.", FILE_OPERATION_STOPPED)
}

pub(super) fn stop_end(
    reason: Option<StopReason>,
    incomplete_remote_path: Option<String>,
) -> SftpTransferEnd {
    match reason {
        Some(StopReason::Cancelled) => SftpTransferEnd::Cancelled {
            incomplete_remote_path,
        },
        _ => SftpTransferEnd::Stopped {
            incomplete_remote_path,
        },
    }
}

/// Alles, was ein einzelner Datei-Transfer von seinem Befehl braucht.
pub(super) struct FileRun<'a> {
    pub emitter: &'a dyn EventEmitter,
    pub session: &'a Session,
    pub channel: &'a BrowserChannel,
    pub session_id: SessionId,
    /// Die Operation, zu der dieser Transfer gehört (bei Ordnern: der ganze
    /// Ordner).
    pub op: &'a OpHandle,
    /// Ordner-Transfer: Fortschrittsereignisse tragen den Gesamtfortschritt.
    pub folder: bool,
}

impl FileRun<'_> {
    /// Gilt die Operation als gestoppt? Gestoppt per Knopf/Dialog oder weil
    /// der erhöhte Kanal widerrufen wurde.
    fn should_stop(&self) -> bool {
        self.op.is_stopped() || self.channel.is_revoked()
    }

    fn stop_reason(&self) -> Option<StopReason> {
        self.op
            .stop_reason()
            .or_else(|| self.channel.is_revoked().then_some(StopReason::Revoked))
    }
}

/// Höchstens ca. 4 Fortschrittsereignisse pro Sekunde je Transfer.
struct Throttle(Option<Instant>);

impl Throttle {
    fn due(&mut self) -> bool {
        let now = Instant::now();
        match self.0 {
            Some(last) if now.duration_since(last) < PROGRESS_MIN_INTERVAL => false,
            _ => {
                self.0 = Some(now);
                true
            }
        }
    }
}

/// Issue #921: local file I/O runs on the blocking pool, never as blocking
/// `std::fs` on an async worker.
pub(super) async fn blocking_io<T: Send + 'static>(
    f: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> std::io::Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(std::io::Error::other)?
}

/// `<ziel>.part-<zufall>` im selben Ordner (gleiches Dateisystem → Umbenennen
/// ist atomar).
fn temp_path_for(target: &Path) -> PathBuf {
    let mut name = target
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(format!(".part-{}", Uuid::new_v4().simple()));
    target.with_file_name(name)
}

fn create_temp(path: &Path, owner_only: bool) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if owner_only {
        use std::os::unix::fs::OpenOptionsExt;
        // Spec 0067: im erhöhten Modus können das Root-Dateien sein — lokal
        // nur für den eigenen Nutzer lesbar anlegen.
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = owner_only;
    options.open(path)
}

/// Lädt genau eine Remote-Datei in Stücken nach `local_path`. Liefert die
/// übertragenen Bytes. `base_bytes`: bereits fertige Bytes früherer Dateien
/// desselben Ordners (für den Gesamtfortschritt).
///
/// Ein Stopp endet mit [`stopped_error`] — die Zeile hat dann schon
/// `cancelled`/`stopped` bekommen.
pub(super) async fn download_file(
    run: &FileRun<'_>,
    transfer_id: Uuid,
    remote_path: &str,
    local_path: PathBuf,
    total_bytes: Option<u64>,
    base_bytes: u64,
) -> CommandResult<u64> {
    let _activity = app_logic::background_keepalive::background_activity();
    let file_name = file_name_of(remote_path);
    run.op.set_current_transfer(transfer_id);
    emit_sftp_transfer_started(
        run.emitter,
        run.session_id,
        transfer_id,
        SftpTransferKind::Download,
        file_name,
        total_bytes,
    );

    let temp = temp_path_for(&local_path);
    let mut written = 0u64;
    let result: CommandResult<TransferEnd> = async {
        let owner_only = run.channel.is_elevated();
        let temp_for_create = temp.clone();
        let mut file = blocking_io(move || create_temp(&temp_for_create, owner_only)).await?;
        let mut throttle = Throttle(None);
        // Issue #921: the session's SFTP lock is taken per chunk and released
        // before the chunk is written locally, so other operations of the
        // session (listing, previews, AI file reads) are not queued behind
        // the whole transfer. Every re-acquire re-checks the channel (the
        // guard's `sftp()` repeats the revocation/identity checks).
        let end = loop {
            if run.should_stop() {
                break TransferEnd::Stopped;
            }
            let chunk = {
                let mut guard = lock_browser_sftp(run.session, run.channel).await;
                let mut sftp = guard.sftp().await?;
                sftp.read_range(remote_path, written, TRANSFER_CHUNK_BYTES)
                    .await?
            };
            if chunk.is_empty() {
                break TransferEnd::Completed;
            }
            // Revoked or stopped while the chunk was in flight: drop it.
            if run.should_stop() {
                break TransferEnd::Stopped;
            }
            let len = chunk.len() as u64;
            file = blocking_io(move || {
                let mut file = file;
                file.write_all(&chunk)?;
                Ok(file)
            })
            .await?;
            written += len;
            run.op.set_bytes_done(base_bytes + written);
            if throttle.due() {
                emit_sftp_transfer_progress(
                    run.emitter,
                    run.session_id,
                    transfer_id,
                    written,
                    total_bytes,
                    run.folder.then(|| run.op.folder_progress()).flatten(),
                );
            }
        };
        if end == TransferEnd::Completed {
            let temp = temp.clone();
            let target = local_path.clone();
            blocking_io(move || {
                let mut file = file;
                file.flush()?;
                drop(file);
                std::fs::rename(&temp, &target)
            })
            .await?;
        }
        Ok(end)
    }
    .await;

    // Widerruf mitten im Transfer: wie an jeder anderen Operation ein Fehler
    // mit der bekannten Meldung, kein „stopped“.
    let result = match result {
        Ok(TransferEnd::Stopped) if run.stop_reason() == Some(StopReason::Revoked) => {
            Err(run.channel.revoked_error())
        }
        other => other,
    };

    // Temp-Datei weg, wenn sie nicht zur fertigen Datei wurde.
    if !matches!(result, Ok(TransferEnd::Completed)) {
        let temp = temp.clone();
        if let Err(e) = blocking_io(move || std::fs::remove_file(&temp)).await {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(error = %e, "could not remove partial download file");
            }
        }
    }

    match result {
        Ok(TransferEnd::Completed) => {
            emit_sftp_transfer_finished(
                run.emitter,
                run.session_id,
                transfer_id,
                SftpTransferEnd::Finished,
            );
            Ok(written)
        }
        Ok(TransferEnd::Stopped) => {
            emit_sftp_transfer_finished(
                run.emitter,
                run.session_id,
                transfer_id,
                stop_end(run.stop_reason(), None),
            );
            Err(stopped_error())
        }
        Err(err) => {
            // Gestoppt (Knopf/Dialog) und dabei am Kanal gescheitert, bevor
            // ein Stück kam: ein Abbruch, kein Kanalfehler.
            if matches!(
                run.op.stop_reason(),
                Some(StopReason::Cancelled | StopReason::Stopped)
            ) {
                emit_sftp_transfer_finished(
                    run.emitter,
                    run.session_id,
                    transfer_id,
                    stop_end(run.op.stop_reason(), None),
                );
                return Err(stopped_error());
            }
            // Spec 0086, A2.1: derselbe Text wie im Befehlsergebnis, wenn der
            // erhöhte Modus mitten im Transfer widerrufen wurde.
            emit_sftp_transfer_finished(
                run.emitter,
                run.session_id,
                transfer_id,
                SftpTransferEnd::Failed {
                    error: run.channel.transfer_error_message(&err),
                    error_code: None,
                    incomplete_remote_path: None,
                },
            );
            Err(err)
        }
    }
}

/// Reads the next upload chunk (up to `TRANSFER_CHUNK_BYTES`, empty at the end
/// of the file) and hands the file back.
async fn read_upload_chunk<F: Read + Send + 'static>(file: F) -> std::io::Result<(F, Vec<u8>)> {
    blocking_io(move || {
        let mut file = file;
        let mut buf = vec![0u8; TRANSFER_CHUNK_BYTES];
        let mut filled = 0;
        while filled < buf.len() {
            let n = file.read(&mut buf[filled..])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        buf.truncate(filled);
        Ok((file, buf))
    })
    .await
}

/// What a failed (`Some`) or successful open of the upload's writer may have
/// done: whether the request was sent, and whether the remote file may have
/// been created or emptied. An open that never left the app changed nothing,
/// and neither did a refused one.
fn open_effects(failure: Option<&SshError>) -> (bool, bool) {
    let sent = !failure.is_some_and(SshError::is_unsent_open);
    (
        sent,
        sent && !failure.is_some_and(SshError::is_refused_open),
    )
}

/// Lädt `local_path` in Stücken nach `remote_path` hoch (Quelle ist ein
/// bereits geprüfter, freigegebener lokaler Pfad).
///
/// Issue #2270: Alle Stücke gehen durch **ein** offenes Handle. Ohne
/// `overwrite` entsteht die Datei exklusiv (ein vergebener Name endet mit
/// `SSH_SFTP_ALREADY_EXISTS`, nichts wird verändert); mit `overwrite` (der
/// Nutzer hat die Vorschau bestätigt) wird der Inhalt ersetzt. Die
/// SFTP-Sperre wird nur um das Öffnen und je ein Stück gehalten. Nach einem
/// Stopp oder Fehler entfernt die Funktion die Teildatei nur im normalen
/// Kanal und nur, wenn dieser Upload sie angelegt hat (siehe
/// [`discard_partial_upload`]); sonst nennt die Zeile den unvollständigen Pfad.
pub(super) async fn upload_file(
    run: &FileRun<'_>,
    transfer_id: Uuid,
    local_path: &Path,
    remote_path: &str,
    base_bytes: u64,
    overwrite: bool,
) -> CommandResult<u64> {
    let _activity = app_logic::background_keepalive::background_activity();
    let file_name = file_name_of(remote_path);
    run.op.set_current_transfer(transfer_id);
    let local_for_stat = local_path.to_path_buf();
    let total_bytes = blocking_io(move || std::fs::metadata(&local_for_stat).map(|m| m.len()))
        .await
        .ok();
    let emit_started = || {
        emit_sftp_transfer_started(
            run.emitter,
            run.session_id,
            transfer_id,
            SftpTransferKind::Upload,
            file_name.clone(),
            total_bytes,
        );
    };

    let mut sent = 0u64;
    let mut started = false;
    // The open request went out: the upload has an audit line from then on.
    let mut open_sent = false;
    // The open succeeded, or nobody answered it: the remote file may have
    // been created or emptied.
    let mut partial_may_exist = false;
    // Owner of the file this upload created on the normal channel: the only
    // case in which a partial file is removed again (issue #2270). Stays
    // `None` for a confirmed overwrite (the name was the user's before), in
    // elevated mode (never removed there) and if the server reports no owner.
    let mut created_uid = None;
    // Set once, by the first part, and never replaced: a later revocation must
    // not silence the audit line of what this upload already changed.
    let mut elevated_user = None;
    // `Some` from the first chunk on; dropped (= closed) before a partial
    // file is removed.
    let mut writer: Option<Box<dyn ExclusiveFileWriter>> = None;
    let result: CommandResult<TransferEnd> = async {
        let local = local_path.to_path_buf();
        let mut file = blocking_io(move || std::fs::File::open(local)).await?;
        let mut throttle = Throttle(None);
        let mut first = true;
        // Issue #921: like the download, the SFTP lock is taken per chunk.
        // The first chunk (also for an empty file) opens the remote file
        // (issue #2270: once, exclusively unless the overwrite was
        // confirmed); every chunk is written through that one handle.
        let end = loop {
            if run.should_stop() {
                break TransferEnd::Stopped;
            }
            let (f, buf) = read_upload_chunk(file).await?;
            file = f;
            if buf.is_empty() && !first {
                break TransferEnd::Completed;
            }
            // Revoked or stopped while the chunk was read: send nothing more.
            if run.should_stop() {
                break TransferEnd::Stopped;
            }
            {
                let mut guard = lock_browser_sftp(run.session, run.channel).await;
                if first {
                    elevated_user = guard.elevated_user();
                }
                let mut sftp = guard.sftp().await?;
                if first {
                    let opened = if overwrite {
                        sftp.create_file_writer(remote_path).await
                    } else {
                        sftp.create_file_exclusive_writer(remote_path).await
                    };
                    (open_sent, partial_may_exist) = open_effects(opened.as_ref().err());
                    writer = Some(opened?);
                    if !overwrite && !run.channel.is_elevated() {
                        // A failed lookup keeps the file: nothing is removed
                        // without knowing whose it was.
                        created_uid = sftp.lstat(remote_path).await.ok().and_then(|e| e.uid);
                    }
                    // The row appears only for an upload that really starts.
                    emit_started();
                    started = true;
                }
                if let Some(open) = writer.as_mut() {
                    open.write(sent, &buf).await?;
                }
            }
            first = false;
            if buf.is_empty() {
                break TransferEnd::Completed;
            }
            sent += buf.len() as u64;
            run.op.set_bytes_done(base_bytes + sent);
            if throttle.due() {
                emit_sftp_transfer_progress(
                    run.emitter,
                    run.session_id,
                    transfer_id,
                    sent,
                    total_bytes,
                    run.folder.then(|| run.op.folder_progress()).flatten(),
                );
            }
        };
        // Closing the handle is the last step that can fail (a pipelined write
        // the server rejected surfaces here).
        if let (TransferEnd::Completed, Some(open)) = (end, writer.take()) {
            let mut guard = lock_browser_sftp(run.session, run.channel).await;
            guard.sftp().await?;
            open.finish().await?;
        }
        Ok(end)
    }
    .await;
    drop(writer);
    if open_sent {
        audit_elevated_change(
            elevated_user.as_ref(),
            "upload",
            remote_path,
            matches!(result, Ok(TransferEnd::Completed)),
        );
    }

    // A refused exclusive create (the name was taken after the check) changed
    // nothing and is answered by the overwrite preview: no row, no events.
    if let Err(err) = &result {
        if !started && !overwrite && err.code == Some("SSH_SFTP_ALREADY_EXISTS") {
            return result.map(|_| sent);
        }
    }
    if !started {
        // Stopped or failed before the open: the row still shows the end.
        emit_started();
    }

    let result = match result {
        Ok(TransferEnd::Stopped) if run.stop_reason() == Some(StopReason::Revoked) => {
            Err(run.channel.revoked_error())
        }
        other => other,
    };

    match result {
        Ok(TransferEnd::Completed) => {
            emit_sftp_transfer_finished(
                run.emitter,
                run.session_id,
                transfer_id,
                SftpTransferEnd::Finished,
            );
            Ok(sent)
        }
        Ok(TransferEnd::Stopped) => {
            let incomplete = if partial_may_exist {
                discard_partial_upload(run, remote_path, created_uid).await
            } else {
                None
            };
            emit_sftp_transfer_finished(
                run.emitter,
                run.session_id,
                transfer_id,
                stop_end(run.stop_reason(), incomplete),
            );
            Err(stopped_error())
        }
        Err(err) => {
            end_failed_upload(
                run,
                transfer_id,
                err,
                partial_may_exist.then_some((remote_path, created_uid)),
            )
            .await
        }
    }
}

/// Ends an upload that failed (or was stopped while the error surfaced): the
/// partial file is cleaned up, the row shows how it ended. `partial` is
/// `(remote path, owner of the created file)` if the file may have been
/// created or emptied.
async fn end_failed_upload(
    run: &FileRun<'_>,
    transfer_id: Uuid,
    err: CommandError,
    partial: Option<(&str, Option<u32>)>,
) -> CommandResult<u64> {
    let stopped = matches!(
        run.op.stop_reason(),
        Some(StopReason::Cancelled | StopReason::Stopped)
    );
    // Issue #2270: a file this upload created and could not finish is removed
    // where that is safe; when it stays (see [`discard_partial_upload`]), the
    // row names it.
    let incomplete_remote_path = match partial {
        Some((path, created_uid)) => discard_partial_upload(run, path, created_uid).await,
        None => None,
    };
    if partial.is_some() && stopped {
        emit_sftp_transfer_finished(
            run.emitter,
            run.session_id,
            transfer_id,
            stop_end(run.op.stop_reason(), incomplete_remote_path),
        );
        return Err(stopped_error());
    }
    // Spec 0086, A2.1: the same text as in the command result when the
    // elevated mode was revoked in the middle of the transfer.
    emit_sftp_transfer_finished(
        run.emitter,
        run.session_id,
        transfer_id,
        SftpTransferEnd::Failed {
            error: run.channel.transfer_error_message(&err),
            error_code: None,
            incomplete_remote_path,
        },
    );
    Err(err)
}

/// Räumt nach einem Stopp oder Fehler auf. Die Teildatei wird nur mit
/// `created_uid` entfernt: Dieser Upload hat sie im normalen Kanal angelegt
/// (bei einer bestätigten Überschreibung und im erhöhten Modus bleibt sie
/// immer stehen) **und** der Pfad führt noch zu einer Datei dieses Besitzers,
/// über Ordner, die kein anderer Nutzer austauschen kann (siehe
/// [`remove_created_file`]).
/// `Some(pfad)`: die Datei ist unvollständig geblieben (nicht entfernt oder
/// Entfernen nicht möglich) — die Zeile nennt den Pfad.
pub(super) async fn discard_partial_upload(
    run: &FileRun<'_>,
    remote_path: &str,
    created_uid: Option<u32>,
) -> Option<String> {
    let Some(created_uid) = created_uid else {
        return Some(remote_path.to_string());
    };
    let mut guard = lock_browser_sftp(run.session, run.channel).await;
    let removed = match guard.sftp().await {
        Ok(mut sftp) => remove_created_file(&mut sftp, remote_path, created_uid)
            .await
            .map_err(|e| e.to_string()),
        Err(e) => Err(e.message),
    };
    match removed {
        Ok(()) => None,
        Err(reason) => {
            tracing::warn!(%reason, "could not remove partial upload");
            Some(remote_path.to_string())
        }
    }
}
