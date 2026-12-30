//! SFTP-Dateizugriff (`ReadRemoteFile`/`WriteRemoteFile`, Spec 0020) — s.
//! Moduldoc in `orchestration.rs` für den vollständigen Kontext.

use crate::orchestration::proposal_base::{ProposalBase, ReadTarget};

/// `stat` size (where the server reports one) and modification time of a
/// write target, as the write flow read them.
type StatRead = (Option<u64>, Option<chrono::DateTime<chrono::Utc>>);
use uuid::Uuid;

use super::approval::{ActionRun, ApprovedFileWrite, AutoScope};

use ssh_manager_core::ai::{fence_untrusted, ChatMessage, MessageContent, Role, UntrustedKind};
use ssh_manager_core::audit::{LedgerEntryContent, LedgerSource};
use ssh_manager_core::profiles::{AiAction, ProfileStore};
use ssh_manager_core::ssh::elevated::{sh_command_with_data_args, shell_single_quote};
use ssh_manager_core::ssh::{CommandOutput, SshError};

use crate::events::{emit_chat_action_result, ActionResultPayload, EventEmitter, PreviousFile};
use crate::session::Session;
use crate::state::{ActionId, SessionId};

use super::action_exec::{
    check_for_injected_instructions, emit_action_error, emit_action_error_with_ai_text,
    emit_action_error_with_server_text,
};
use super::chat_turn::{emit_activity_for_action, push_history_scoped};

// --- Spec 0020: SFTP-Dateizugriff (ReadRemoteFile/WriteRemoteFile) --------

/// Spec 0020, Abschnitt 4.1: Default-Obergrenze für `ReadRemoteFile` —
/// größere Dateien werden mit klarer Meldung abgelehnt statt vollständig in
/// den KI-Kontext geladen. Aktuell nicht nutzerkonfigurierbar (keine
/// entsprechende Einstellungs-UI vorgesehen).
pub(crate) const MAX_READ_FILE_BYTES: u64 = 256 * 1024;

/// Issue #1550, Spec 0020 section 4.2 point 3: upper bound for reading the
/// current target file for the diff preview. A larger file gets no content
/// preview (`PreviousFile::TooLarge`, issue #1559).
pub(crate) const MAX_PREVIEW_FILE_BYTES: u64 = 1024 * 1024;

/// Lowercase hex SHA-256 of `bytes` — the content fingerprint the activity
/// record keeps instead of the content itself (Spec 0057).
pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex_of_digest(Sha256::digest(bytes).as_slice())
}

fn hex_of_digest(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Chunk size for reading an existing remote file (backup copy, "before"
/// hash): memory use is bounded by this, never by the file size.
const OLD_CONTENT_CHUNK_BYTES: usize = 256 * 1024;

/// What a successful write leaves for the activity record. `sha256_before`
/// is `None` when the old content was not read (new file, or only readable
/// with elevated rights). `bytes_before` is the old size of the record: on the
/// SFTP path the size the backup copy hashed (the same bytes as
/// `sha256_before`), on the sudo path the size from the `stat` taken right
/// before the write; `None` for a new file.
struct WriteDone {
    backup_path: Option<String>,
    sha256_before: Option<String>,
    bytes_before: Option<u64>,
}

/// How a write attempt ended without an error.
enum WriteStep {
    Written(WriteDone),
    /// Issue #2110: the content the write path read before replacing the file
    /// is not what the user reviewed. Nothing was replaced.
    BaseChanged,
}

/// Spec 0020, Abschnitt 3: öffnet die SFTP-Session, falls noch keine offen
/// ist (Connect und Reconnect öffnen sie schon vorher), und hält sie danach
/// für die Dauer der Session offen. Ein Aufruf bei offener Session ist ein
/// No-op. Öffnet nur über das SFTP-Subsystem, nie über einen Exec-Kanal
/// (issue #1666; den Exec-Weg öffnen Connect und Reconnect). `pub`: der
/// manuelle Dateibrowser (Spec 0020, Abschnitt 5, `app_shell::commands::sftp_*`)
/// braucht dieselbe Öffnen-Logik, läuft aber außerhalb der KI-Kernschleife
/// dieser Datei.
pub async fn ensure_sftp_open(session: &Session) -> Result<(), SshError> {
    // Issue #1666: the subsystem only. The exec fallback is opened by the
    // connect and the reconnect, never from here (this runs for AI file
    // actions, which must not start a process on the server).
    session
        .open_normal_sftp(
            crate::sftp_open::Fallback::SubsystemOnly,
            crate::check_deadline::CheckDeadline::start(),
        )
        .await
}

/// Spec 0020, Abschnitt 4.2, Punkt 3: liest die aktuelle Zieldatei einer
/// `WriteRemoteFile`-Aktion (falls vorhanden) für die Diff-Vorschau im
/// Bestätigungsdialog. `None` für alle anderen Aktionstypen sowie wenn die
/// Datei nicht existiert oder SFTP aus einem anderen Grund gerade nicht
/// verfügbar ist (kein harter Fehler an dieser Stelle — die Vorschau ist eine
/// Zusatzinformation, kein Blocker für den Vorschlag selbst).
/// `Text` bei einer als UTF-8 dekodierbaren bestehenden Datei, `Binary` bei
/// einer bestehenden Binärdatei (Abschnitt 4.2, Punkt 3, letzter Satz) und
/// `TooLarge` (issue #1559), wenn sie größer als `MAX_PREVIEW_FILE_BYTES` ist
/// (die Größe ist dann nicht bekannt, nur dass sie über der Grenze liegt).
pub(crate) async fn previous_file_for_action(
    action: &AiAction,
    session: &Session,
) -> Option<PreviousFile> {
    let AiAction::WriteRemoteFile { path, .. } = action else {
        return None;
    };
    ensure_sftp_open(session).await.ok()?;
    let mut guard = session.lock_sftp().await;
    let sftp = guard.sftp()?;
    // Issue #1550: bounded read (cap + 1 detects "larger than the cap"); the
    // target may be a huge file or a special file such as /dev/zero.
    match sftp
        .read_file_capped(path, MAX_PREVIEW_FILE_BYTES + 1, &mut |_| {})
        .await
    {
        Ok(bytes) if bytes.len() as u64 > MAX_PREVIEW_FILE_BYTES => Some(PreviousFile::TooLarge),
        Ok(bytes) => Some(match String::from_utf8(bytes) {
            Ok(content) => PreviousFile::Text { content },
            Err(err) => PreviousFile::Binary {
                size: err.into_bytes().len() as u64,
            },
        }),
        Err(_) => None,
    }
}

/// Spec 0088, A3.2: Ein leerer normaler SFTP-Kanal wird an genau einer
/// Stelle zum Fehler ([`crate::session::NormalSftpGuard::sftp_or_err`]).
/// Diese Funktion macht daraus einen sichtbaren Aktionsfehler im Chat, mit
/// Fehlercode und ohne Panic — für die beiden `stat`-Aufrufe, deren Ergebnis
/// sonst keinen Fehlerkanal hätte.
///
/// Beide Aufrufstellen (Lese- und Schreibpfad) melden den Fehler, **nachdem**
/// die SFTP-Sperre gefallen ist — `emit_action_error` nimmt `session.context`, und die
/// Reihenfolge sftp→context soll gar nicht erst entstehen.
async fn emit_sftp_channel_error(
    session: &Session,
    emitter: &dyn EventEmitter,
    (session_id, action_id): (SessionId, ActionId),
    path: &str,
    err: SshError,
    persist: bool,
) -> bool {
    emit_sftp_error(
        session,
        emitter,
        (session_id, action_id),
        (
            &format!("SFTP-Zugriff auf '{path}' nicht möglich"),
            "SFTP-Zugriff nicht möglich",
        ),
        path,
        &err,
        persist,
    )
    .await
}

/// Names no path, so the UI and the AI get the same text.
const SFTP_OPEN_FAILED: (&str, &str) = (
    "SFTP konnte nicht geöffnet werden",
    "SFTP konnte nicht geöffnet werden",
);

/// Spec 0039: an SFTP/transport error carries text the server controls; it
/// reaches the AI fenced, with `messages` (the app's part for the UI and for
/// the AI, see [`emit_action_error_with_server_text`]) outside the fence.
async fn emit_sftp_error(
    session: &Session,
    emitter: &dyn EventEmitter,
    (session_id, action_id): (SessionId, ActionId),
    messages: (&str, &str),
    path: &str,
    err: &SshError,
    persist: bool,
) -> bool {
    // Boxed: the fenced error path (with its injection check) stays out of
    // the futures of every read and write.
    Box::pin(emit_action_error_with_server_text(
        session,
        emitter,
        session_id,
        action_id,
        messages,
        (path, &err.to_string()),
        Some(err.code()),
        err.leftover_paths(),
        persist,
    ))
    .await
}

/// A file over [`MAX_READ_FILE_BYTES`] is not read. The app's message names
/// the path (redacted by the emit helper); the AI's text names none
/// (Spec 0039, section 3). `size` is known when `stat` reported it.
async fn emit_too_large(
    session: &Session,
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    path: &str,
    size: Option<u64>,
    persist: bool,
) -> bool {
    let limit = match size {
        Some(size) => format!("{size} Bytes, Obergrenze {MAX_READ_FILE_BYTES} Bytes"),
        None => format!("Obergrenze {MAX_READ_FILE_BYTES} Bytes"),
    };
    emit_action_error_with_ai_text(
        session,
        emitter,
        session_id,
        (
            &format!("Datei '{path}' ist zu groß ({limit}) — wird nicht gelesen."),
            &format!("Datei ist zu groß ({limit}) — wird nicht gelesen."),
            path,
        ),
        None,
        persist,
    )
    .await
}

/// Spec 0020, Abschnitt 4.1: liest die Datei per SFTP, lehnt sie über
/// `MAX_READ_FILE_BYTES` mit klarer Meldung ab statt sie zu laden, läuft
/// sonst durch denselben `OutputRedactor` wie Kommando-Output (Spec 0006,
/// Abschnitt 5) — als `CommandOutput` mit leerem `stderr` "verpackt", um die
/// bestehende Redactor-Schnittstelle wiederzuverwenden, statt eine zweite,
/// nur für Dateiinhalte zuständige Methode einzuführen.
#[expect(clippy::too_many_arguments, reason = "one argument per input")]
pub(crate) async fn execute_read_remote_file(
    session: &Session,
    session_id: SessionId,
    action_id: ActionId,
    path: String,
    emitter: &dyn EventEmitter,
    persist: bool,
    ledger_source: LedgerSource,
    // Issue #2258: set for an automatic run, re-checked with the SFTP lock
    // held; a lost scope sends and reports nothing (the caller asks the user, or skips after a Stop).
    scope: Option<&AutoScope>,
    profile_store: &dyn ProfileStore,
) -> ActionRun {
    if let Err(err) = ensure_sftp_open(session).await {
        return ActionRun::Finished(
            emit_sftp_error(
                session,
                emitter,
                (session_id, action_id),
                SFTP_OPEN_FAILED,
                &path,
                &err,
                persist,
            )
            .await,
        );
    }

    // Größenprüfung vor dem eigentlichen Lesen — ein fehlgeschlagenes
    // `stat()` blockiert `read_file` selbst nicht (manche Server/Pfade
    // könnten `stat` anders behandeln als `read`), die Prüfung wird dann
    // schlicht übersprungen statt den ganzen Aufruf scheitern zu lassen.
    let size = {
        let mut guard = session.lock_sftp().await;
        if let Some(scope) = scope {
            if !scope
                .check_and_record_approval(session, profile_store)
                .await
            {
                return ActionRun::ScopeLost;
            }
        }
        // Spec 0088, A3.2: `sftp_or_err` statt `expect` — wäre der Kanal
        // wider Erwarten leer, endet die Aktion mit einem Fehler im Chat
        // statt mit einem Panic mitten im Chat-Turn.
        //
        // Der Fehler wird hier nur herausgereicht und erst NACH diesem Block
        // gemeldet. Sonst liefe
        // `emit_action_error` (nimmt `session.context`) unter der noch
        // gehaltenen SFTP-Sperre — eine Sperrreihenfolge sftp→context, die
        // vermieden werden soll (docs/architecture.md, "Lock hierarchy of a
        // session").
        match guard.sftp_or_err() {
            Ok(sftp) => Ok(sftp.stat(&path).await.map(|entry| entry.size).ok()),
            Err(err) => Err(err),
        }
    };
    let size = match size {
        Ok(size) => size,
        Err(err) => {
            return ActionRun::Finished(
                emit_sftp_channel_error(
                    session,
                    emitter,
                    (session_id, action_id),
                    &path,
                    err,
                    persist,
                )
                .await,
            );
        }
    };
    if let Some(size) = size {
        if size > MAX_READ_FILE_BYTES {
            return ActionRun::Finished(
                emit_too_large(session, emitter, session_id, &path, Some(size), persist).await,
            );
        }
    }

    let raw = {
        let mut guard = session.lock_sftp().await;
        if let Some(scope) = scope {
            if !scope
                .check_and_record_approval(session, profile_store)
                .await
            {
                return ActionRun::ScopeLost;
            }
        }
        match guard.sftp_or_err() {
            // Issue #1550: capped even when `stat` failed or reported 0
            // (special files such as /dev/zero); +1 detects "over the limit".
            Ok(sftp) => {
                sftp.read_file_capped(&path, MAX_READ_FILE_BYTES + 1, &mut |_| {})
                    .await
            }
            // Derselbe Fehlertyp wie `read_file` — der leere Kanal läuft
            // damit durch den bestehenden `Err`-Zweig unten, ohne dass hier
            // unter gehaltener SFTP-Sperre etwas emittiert wird.
            Err(err) => Err(err),
        }
    };

    ActionRun::Finished(match raw {
        Ok(bytes) if bytes.len() as u64 > MAX_READ_FILE_BYTES => {
            emit_too_large(session, emitter, session_id, &path, None, persist).await
        }
        Ok(bytes) => {
            // Activity record (Spec 0057): path, size and hash only — never
            // the content. Hash of the raw bytes, before redaction.
            emit_activity_for_action(
                session,
                ledger_source,
                LedgerEntryContent::FileRead {
                    path: path.clone(),
                    bytes: Some(bytes.len() as u64),
                    sha256: Some(sha256_hex(&bytes)),
                },
                Some(action_id),
            )
            .await;
            let redacted = ssh_manager_core::ai::OutputRedactor::redact(
                &session.redactor,
                &CommandOutput {
                    stdout: bytes,
                    stderr: Vec::new(),
                    exit_code: Some(0),
                    truncated: false,
                },
            );
            let content = String::from_utf8_lossy(&redacted.stdout).into_owned();
            emit_chat_action_result(
                emitter,
                session_id,
                action_id,
                ActionResultPayload::FileRead {
                    path: path.clone(),
                    content: content.clone(),
                },
            );
            // Spec 0039, Abschnitt 3: SFTP-Dateiinhalt als normale User-Nachricht
            // wäre für das Modell nicht von etwas unterscheidbar, das der
            // Nutzer selbst getippt hat. `fence_untrusted` markiert ihn
            // eindeutig als Daten aus einer nicht vertrauenswürdigen Quelle. Die
            // Live-UI-Karte (`ActionResultPayload::FileRead` oben) zeigt
            // bewusst weiter den unformatierten Inhalt — das Fencing ist
            // nur für den KI-Kontext relevant, nicht für die Anzeige.
            push_history_scoped(
                session,
                ChatMessage {
                    role: Role::ActionResult,
                    content: MessageContent::Text(format!(
                        "Inhalt von '{path}':\n\n{}",
                        fence_untrusted(UntrustedKind::RemoteFile, &path, &content)
                    )),
                },
                persist,
            )
            .await;
            // Spec 0039, Abschnitt 5.
            session
                .safety
                .untrusted_content_ingested
                .store(true, std::sync::atomic::Ordering::SeqCst);
            check_for_injected_instructions(
                session,
                session_id,
                emitter,
                action_id,
                &content,
                "file_read",
            )
            .await;
            true
        }
        Err(err) => {
            emit_sftp_error(
                session,
                emitter,
                (session_id, action_id),
                (
                    &format!("Lesen von '{path}' fehlgeschlagen"),
                    "Lesen fehlgeschlagen",
                ),
                &path,
                &err,
                persist,
            )
            .await
        }
    })
}

mod backup_copy;
pub(crate) mod base_check;
use backup_copy::copy_to_backup;

fn backup_path_for(path: &str) -> String {
    format!(
        "{path}.smartssh-backup-{}",
        chrono::Utc::now().format("%Y%m%d%H%M%S")
    )
}

/// Outcome of [`hash_old_content`].
#[derive(Debug, PartialEq, Eq)]
enum OldContentHash {
    /// The file has exactly its `stat` size (or less); SHA-256 as hex.
    Hash(String),
    /// The read failed (e.g. a root-only file over SFTP); nothing is known.
    Unreadable,
    /// The file yields more than its `stat` size (grown or endless file).
    Exceeded,
}

/// SHA-256 (hex) of `path`, read in chunks and bounded by `size` (the `stat`
/// size). A file that yields more bytes is reported as `Exceeded`, so the hash
/// never claims to cover content it did not read and the caller can tell it
/// apart from a read error.
async fn hash_old_content(
    sftp: &mut dyn ssh_manager_core::ssh::SftpSession,
    path: &str,
    size: u64,
) -> OldContentHash {
    use sha2::{Digest, Sha256};
    use ssh_manager_core::ssh::{ChunkControl, TransferEnd};
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    let end = sftp
        .read_file_chunked(path, OLD_CONTENT_CHUNK_BYTES, &mut |chunk| {
            total += chunk.len() as u64;
            if total > size {
                return ChunkControl::Stop;
            }
            hasher.update(chunk);
            ChunkControl::Continue
        })
        .await;
    match end {
        Ok(TransferEnd::Completed) => {
            OldContentHash::Hash(hex_of_digest(hasher.finalize().as_slice()))
        }
        // The chunk callback only stops when the size is exceeded.
        Ok(_) => OldContentHash::Exceeded,
        Err(_) => OldContentHash::Unreadable,
    }
}

/// Regulärer (nicht-privilegierter) Schreibversuch per SFTP: Backup (falls
/// die Datei existiert) + eigentliches Schreiben, in dieser Reihenfolge
/// (Spec 0020, Abschnitt 4.2, Punkt 4: "vor jedem Überschreiben"). Gibt
/// `WriteStep::Written` mit Backup-Pfad, Größe und Hash der gesicherten Bytes
/// zurück (falls ein Backup angelegt wurde) oder `WriteStep::BaseChanged`.
/// Vor dem Schreiben wird der Hash der gesicherten Bytes (Backup-Lesung, sonst
/// nur `stat` bzw. Nicht-Existenz) gegen die geprüfte Vorschau verglichen
/// (`differs_from_read`); bei Abweichung wird ein angelegtes Backup wieder
/// entfernt und nicht geschrieben. Ein
/// `SshError::SftpPermissionDenied` an beliebiger Stelle signalisiert dem
/// Aufrufer, dass Abschnitt 4.3 (Sudo-Rechte-Fallback) greifen sollte.
async fn write_via_sftp_with_backup(
    session: &Session,
    path: &str,
    content: &str,
    existed: bool,
    stat: StatRead,
    reviewed: &ProposalBase,
) -> Result<WriteStep, SshError> {
    let backup_path = if existed {
        Some(backup_path_for(path))
    } else {
        None
    };

    let mut backed_up = None;
    if let Some(backup) = &backup_path {
        let mut guard = session.lock_sftp().await;
        let sftp = guard.sftp_or_err()?;
        backed_up = Some(copy_to_backup(sftp, path, backup).await?);
    }
    let (bytes_before, sha256_before) = match backed_up {
        Some((bytes, hash)) => (Some(bytes), Some(hash)),
        None => (None, None),
    };
    // Issue #2110: the backup read is the last look at the old content, so it
    // is compared with the reviewed one right before the file is replaced.
    if reviewed.differs_from_read(&ReadTarget {
        existed,
        sha256: sha256_before.as_deref(),
        size: stat.0,
        modified: stat.1,
    }) {
        if let Some(backup) = &backup_path {
            // Nothing is replaced, so the copy that was just made is not
            // needed; best effort, the refusal is what matters.
            let mut guard = session.lock_sftp().await;
            if let Some(sftp) = guard.sftp() {
                let _ = sftp.remove(backup).await;
            }
        }
        return Ok(WriteStep::BaseChanged);
    }

    let mut guard = session.lock_sftp().await;
    let sftp = guard.sftp_or_err()?;
    sftp.write_file(path, content.as_bytes()).await?;

    Ok(WriteStep::Written(WriteDone {
        backup_path,
        sha256_before,
        bytes_before,
    }))
}

/// Führt `command` mit dem hinterlegten Sudo-Passwort über Stdin aus (Spec
/// 0018, Abschnitt 5) und wertet den Exit-Code aus — anders als
/// `run_suggested_command` (das den rohen Output unabhängig vom
/// Exit-Code als Kommando-Ergebnis zurückgibt) braucht dieser interne
/// Aufbauschritt ein hartes Erfolg/Fehlschlag-Signal.
async fn execute_privileged(
    approval: &ApprovedFileWrite,
    session: &Session,
    command: &str,
    password: &secrecy::SecretString,
) -> Result<(), SshError> {
    let output = run_privileged(approval, session, command, password).await?;
    privileged_exit_result(&output)
}

/// Runs `command` like [`execute_privileged`] but returns the raw output, for
/// callers that must tell failure causes apart.
async fn run_privileged(
    // Proof that a confirmed `WriteRemoteFile` action leads here.
    _approval: &ApprovedFileWrite,
    session: &Session,
    command: &str,
    password: &secrecy::SecretString,
) -> Result<CommandOutput, SshError> {
    use secrecy::ExposeSecret;
    let mut stdin = password.expose_secret().as_bytes().to_vec();
    stdin.push(b'\n');
    let mut transport = session.transport.lock().await;
    transport.execute_with_stdin(command, &stdin).await
}

fn privileged_exit_result(output: &CommandOutput) -> Result<(), SshError> {
    if output.exit_code == Some(0) {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(SshError::ChannelError(format!(
            "Kommando fehlgeschlagen (exit {:?}): {stderr}",
            output.exit_code
        )))
    }
}

/// `command` (POSIX `sh` syntax) as a line for the SSH exec channel: run by
/// `/bin/sh -c`, so the login shell of the account (fish, csh, …) only has
/// to read one quoted word and never parses the command itself (Spec 0020,
/// section 4.3).
pub(crate) fn under_posix_sh(command: &str) -> String {
    format!("/bin/sh -c {}", shell_single_quote(command))
}

/// The error for a file that turned out larger than its reported size.
fn backup_size_mismatch(path: &str) -> SshError {
    SshError::SftpBackupSizeMismatch(format!(
        "'{path}' is larger than its reported size (a special file such as one \
         under /proc, or a file that is still growing); backup aborted, \
         the file was not changed"
    ))
}

mod sudo_backup;
#[cfg(test)]
mod tests_base;
use sudo_backup::copy_to_backup_via_sudo;

/// Spec 0020, Abschnitt 4.3: Sudo-Rechte-Fallback, nachdem der reguläre
/// SFTP-Schreibversuch mit `SftpPermissionDenied` gescheitert ist. Das
/// Backup (falls die Datei existiert) läuft hier ebenfalls privilegiert
/// (`copy_to_backup_via_sudo`, Punkt 4) statt per SFTP-Lesen+Schreiben — ein
/// erneuter SFTP-Leseversuch würde mit derselben Rechte-Einschränkung scheitern wie
/// der ursprüngliche Schreibversuch, SFTP kennt zudem kein eigenes
/// "Kopieren".
///
/// Before the backup, the fallback reads the old file over SFTP (if readable),
/// bounded to its `stat` size, to compute the "before" hash; if it yields more
/// bytes, the whole write aborts with `SftpBackupSizeMismatch` before any
/// `sudo` command runs, and the file stays unchanged. The reviewed identity is
/// compared with that read first and again with the backup copy (hash, else
/// size and modification time) right before `install`; a difference returns
/// `WriteStep::BaseChanged` and nothing is replaced.
#[allow(clippy::too_many_arguments)]
async fn write_via_sudo_fallback(
    approval: &ApprovedFileWrite,
    session: &Session,
    path: &str,
    content: &str,
    existed: bool,
    old_mode: Option<u32>,
    old_size: Option<u64>,
    password: &secrecy::SecretString,
    stat: StatRead,
    reviewed: &ProposalBase,
) -> Result<WriteStep, SshError> {
    // The commands below carry the paths as octal digits (see
    // `sh_command_with_data_args`), which every login shell reads the same
    // way; only a NUL byte cannot be passed on.
    if path.contains('\0') {
        return Err(SshError::ChannelError(
            "Der Pfad enthält ein NUL-Zeichen; erhöhtes Schreiben ist dafür nicht möglich".into(),
        ));
    }
    let backup_path = if existed {
        Some(backup_path_for(path))
    } else {
        None
    };

    // "Before" hash: only when the old content is readable over SFTP (e.g. a
    // 0644 root file); `None` when the read is denied or fails. A file larger
    // than its `stat` size aborts before `cp`; the copy itself is bounded by
    // `old_size` as well, for files that are unreadable here or grow later.
    let mut sha256_before = None;
    if existed {
        let mut guard = session.lock_sftp().await;
        if let Some(sftp) = guard.sftp() {
            match hash_old_content(sftp, path, old_size.unwrap_or(0)).await {
                OldContentHash::Hash(hash) => sha256_before = Some(hash),
                OldContentHash::Unreadable => {}
                OldContentHash::Exceeded => {
                    return Err(backup_size_mismatch(path));
                }
            }
        }
    }

    // Issue #2110: what could be read so far is compared with the reviewed
    // content before anything is copied or installed.
    fn read(existed: bool, sha256: Option<&str>, (size, modified): StatRead) -> ReadTarget<'_> {
        ReadTarget {
            existed,
            sha256,
            size,
            modified,
        }
    }
    if reviewed.differs_from_read(&read(existed, sha256_before.as_deref(), stat)) {
        return Ok(WriteStep::BaseChanged);
    }

    if let Some(backup) = &backup_path {
        copy_to_backup_via_sudo(approval, session, path, backup, old_size, password).await?;
        // The copy is the last look at the old content, taken by root: its
        // hash (where SFTP can read it) and its `stat` (`cp -p` keeps size and
        // modification time) are compared with the reviewed identity right
        // before `install`. A reviewed hash that the copy cannot confirm stops
        // the write; without one, the copy's size and modification time must
        // match the reviewed ones, so a root-only file that changed after
        // the write flow's `stat` is caught too. A copy that reports no
        // modification time although the reviewed file had one is refused;
        // when neither side has one, only the sizes are compared.
        let (copy_hash, copy_stat) = {
            let mut guard = session.lock_sftp().await;
            match guard.sftp() {
                Some(sftp) => {
                    let hash = match hash_old_content(sftp, backup, old_size.unwrap_or(0)).await {
                        OldContentHash::Hash(hash) => Some(hash),
                        OldContentHash::Unreadable | OldContentHash::Exceeded => None,
                    };
                    let copy_stat: StatRead = match sftp.stat(backup).await {
                        Ok(entry) => (entry.size_reported.then_some(entry.size), entry.modified),
                        Err(_) => (None, None),
                    };
                    (hash, copy_stat)
                }
                None => (None, (None, None)),
            }
        };
        if reviewed.differs_from_read(&read(existed, copy_hash.as_deref(), copy_stat)) {
            // Nothing is replaced: best effort to drop the copy just made.
            let _ = sudo_backup::remove_via_sudo(approval, session, backup, password).await;
            return Ok(WriteStep::BaseChanged);
        }
    }

    // `install -m` statt `mv`, um Rechte/Eigentümer des Ziels in einem
    // Schritt korrekt zu setzen, statt sie vom Temp-File zu erben (Spec
    // 0020, Abschnitt 4.3, Punkt 3) — Default 0o644 für eine neue Datei
    // ohne bekannten alten Modus.
    let mode = old_mode.unwrap_or(0o644) & 0o7777;

    // Temp-Datei im Home-Verzeichnis des Login-Users über SFTP schreiben —
    // relativer Pfad (kein führender `/`), SFTP-Server lösen relative
    // Pfade konventionell relativ zum Home-Verzeichnis auf.
    let temp_name = format!(".smartssh-tmp-{}", Uuid::new_v4());
    {
        let mut guard = session.lock_sftp().await;
        let sftp = guard.sftp_or_err()?;
        sftp.write_file(&temp_name, content.as_bytes())
            .await
            .map_err(|e| {
                SshError::ChannelError(format!("Temp-Datei konnte nicht angelegt werden: {e}"))
            })?;
    }

    let install_cmd = sh_command_with_data_args(
        &format!("sudo -S install -m {mode:o} -- \"$1\" \"$2\""),
        &[&temp_name, path],
    );
    let install_result = execute_privileged(approval, session, &install_cmd, password).await;

    // Temp-Datei aufräumen, unabhängig vom Ergebnis des `install`-Aufrufs.
    {
        let mut guard = session.lock_sftp().await;
        if let Some(sftp) = guard.sftp() {
            let _ = sftp.remove(&temp_name).await;
        }
    }

    install_result?;
    Ok(WriteStep::Written(WriteDone {
        backup_path,
        sha256_before,
        bytes_before: old_size,
    }))
}

/// Spec 0020, Abschnitt 4.2/4.3: kompletter Schreib-Ablauf — regulärer
/// SFTP-Versuch zuerst, bei fehlenden Rechten (und **nur** dann) Sudo-
/// Fallback, sofern für den Server ein Passwort hinterlegt ist. Ohne
/// Passwort wird der ursprüngliche Fehler unverändert gemeldet (Abschnitt
/// 4.3, Punkt 5: "kein stiller Fallback").
#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "one argument per input; one linear write flow"
)]
pub(crate) async fn execute_write_remote_file(
    session: &Session,
    session_id: SessionId,
    action_id: ActionId,
    approved: ApprovedFileWrite,
    emitter: &dyn EventEmitter,
    profile_store: &dyn ProfileStore,
    persist: bool,
    sudo_fallback_announced: bool,
    ledger_source: LedgerSource,
    // Set when the write is refused because the file changed (issue #2110).
    earlier_rejection: &std::sync::atomic::AtomicBool,
) -> bool {
    let path = approved.path().to_owned();
    let content = approved.content().to_owned();
    // Issue #464 (Spec 0038): the edition's transform runs on the final
    // approved content, right before it is written. Result, history and
    // errors below never see `wire_content`.
    let prepared = match super::outgoing::prepare_for_send(
        session,
        profile_store,
        ssh_manager_core::outgoing::OutgoingKind::FileContent,
        &content,
        approved.evaluated(),
    )
    .await
    {
        Ok(prepared) => prepared,
        Err(message) => {
            return emit_action_error(session, emitter, session_id, message, None, persist).await;
        }
    };
    let wire_content: &str = match &prepared {
        Some(text) => {
            use secrecy::ExposeSecret;
            text.expose_secret()
        }
        None => content.as_str(),
    };

    if let Err(err) = ensure_sftp_open(session).await {
        return emit_sftp_error(
            session,
            emitter,
            (session_id, action_id),
            SFTP_OPEN_FAILED,
            &path,
            &err,
            persist,
        )
        .await;
    }

    // Issue #2110: the file must still be what the user reviewed.
    let base_check = match base_check::check_or_refuse(
        session,
        emitter,
        session_id,
        action_id,
        &path,
        approved.evaluated(),
        persist,
        ledger_source,
        earlier_rejection,
    )
    .await
    {
        Ok(check) => check,
        Err(handled) => return handled,
    };

    let stat_result = {
        let mut guard = session.lock_sftp().await;
        match guard.sftp_or_err() {
            Ok(sftp) => Ok(match sftp.stat(&path).await {
                Ok(entry) => (
                    true,
                    Some(entry.permissions),
                    Some(entry.size),
                    (entry.size_reported.then_some(entry.size), entry.modified),
                ),
                Err(_) => (false, None, None, (None, None)),
            }),
            // s. `execute_read_remote_file`: melden erst nach dem Block.
            Err(err) => Err(err),
        }
    };
    let (existed, old_mode, stat_size, stat_read) = match stat_result {
        Ok(found) => found,
        Err(err) => {
            return emit_sftp_channel_error(
                session,
                emitter,
                (session_id, action_id),
                &path,
                err,
                persist,
            )
            .await
        }
    };

    let reviewed = &approved.evaluated().base;
    let regular =
        write_via_sftp_with_backup(session, &path, wire_content, existed, stat_read, reviewed)
            .await;

    let (done, used_sudo_password) = match regular {
        Ok(WriteStep::Written(done)) => (done, false),
        Ok(WriteStep::BaseChanged) => {
            return base_check::refuse_changed(
                session,
                emitter,
                session_id,
                action_id,
                &path,
                persist,
                ledger_source,
                earlier_rejection,
            )
            .await;
        }
        Err(SshError::SftpPermissionDenied(original)) => {
            // Spec 0068, Teil 3: Sudo-Fallback nur, wenn der Dialog ihn vorab
            // angekündigt hat — genau der im Event gesendete Wert, keine
            // Neuberechnung, die auseinanderlaufen könnte.
            let Some(password) = session
                .safety
                .sudo_password
                .get()
                .filter(|_| sudo_fallback_announced)
            else {
                session
                    .emit_file_write_failed(
                        ledger_source,
                        action_id,
                        &path,
                        SshError::SftpPermissionDenied(String::new()).code(),
                    )
                    .await;
                let code = Some(
                    // Same underlying error case (`SftpPermissionDenied`) as the
                    // Err arm above, caught here without a sudo attempt (no
                    // password announced, or no command execution).
                    SshError::SftpPermissionDenied(String::new()).code(),
                );
                // Without command execution sudo is impossible whatever is
                // stored, so the message must not claim a missing password and
                // keeps the original SFTP error. That text is the server's:
                // it goes through the fenced path (Spec 0039).
                if !session.capabilities().exec {
                    return Box::pin(emit_action_error_with_server_text(
                        session,
                        emitter,
                        session_id,
                        action_id,
                        (
                            &format!(
                                "Zugriff verweigert beim Schreiben von '{path}' — erhöhte Rechte \
                                 würden Sudo und damit Befehlsausführung auf diesem Server \
                                 erfordern, die nicht verfügbar ist"
                            ),
                            "Zugriff verweigert beim Schreiben der Datei — erhöhte Rechte \
                             würden Sudo und damit Befehlsausführung auf diesem Server \
                             erfordern, die nicht verfügbar ist",
                        ),
                        (&path, &original),
                        code,
                        &[],
                        persist,
                    ))
                    .await;
                }
                return emit_action_error_with_ai_text(
                    session,
                    emitter,
                    session_id,
                    (
                        &format!(
                            "Zugriff verweigert beim Schreiben von '{path}' — erhöhte Rechte \
                             nötig, aber kein Sudo-Passwort für diesen Server hinterlegt."
                        ),
                        "Zugriff verweigert beim Schreiben der Datei — erhöhte Rechte nötig, \
                         aber kein Sudo-Passwort für diesen Server hinterlegt.",
                        &path,
                    ),
                    code,
                    persist,
                )
                .await;
            };
            match write_via_sudo_fallback(
                &approved,
                session,
                &path,
                wire_content,
                existed,
                old_mode,
                stat_size,
                &password,
                stat_read,
                reviewed,
            )
            .await
            {
                Ok(WriteStep::Written(done)) => (done, true),
                Ok(WriteStep::BaseChanged) => {
                    return base_check::refuse_changed(
                        session,
                        emitter,
                        session_id,
                        action_id,
                        &path,
                        persist,
                        ledger_source,
                        earlier_rejection,
                    )
                    .await;
                }
                Err(err) => {
                    let code = err.code();
                    session
                        .emit_file_write_failed(ledger_source, action_id, &path, code)
                        .await;
                    return emit_sftp_error(
                        session,
                        emitter,
                        (session_id, action_id),
                        (
                            &format!(
                                "Schreiben von '{path}' fehlgeschlagen (auch mit Sudo-Rechten)"
                            ),
                            "Schreiben fehlgeschlagen (auch mit Sudo-Rechten)",
                        ),
                        &path,
                        &err,
                        persist,
                    )
                    .await;
                }
            }
        }
        Err(err) => {
            let code = err.code();
            session
                .emit_file_write_failed(ledger_source, action_id, &path, code)
                .await;
            return emit_sftp_error(
                session,
                emitter,
                (session_id, action_id),
                (
                    &format!("Schreiben von '{path}' fehlgeschlagen"),
                    "Schreiben fehlgeschlagen",
                ),
                &path,
                &err,
                persist,
            )
            .await;
        }
    };

    let WriteDone {
        backup_path,
        sha256_before,
        bytes_before,
    } = done;
    // Activity record (Spec 0057): written only now, when bytes were written.
    // The hash is of the bytes that went over the wire; no content, no diff.
    emit_activity_for_action(
        session,
        ledger_source,
        LedgerEntryContent::FileWritten {
            path: path.clone(),
            backup_path: backup_path.clone(),
            bytes_before,
            bytes_after: Some(wire_content.len() as u64),
            sha256_before,
            sha256_after: Some(sha256_hex(wire_content.as_bytes())),
            sudo: used_sudo_password,
            base_verified: base_check.verified(),
        },
        Some(action_id),
    )
    .await;
    if let Some(backup) = &backup_path {
        crate::chat_file_backups::record_file_backup(
            session,
            emitter,
            session_id,
            persist,
            (&path, backup),
            used_sudo_password,
        )
        .await;
    }
    let summary = match &backup_path {
        Some(backup) => format!("Datei '{path}' geschrieben (Backup: '{backup}')."),
        None => format!("Datei '{path}' neu angelegt."),
    };
    emit_chat_action_result(
        emitter,
        session_id,
        action_id,
        ActionResultPayload::FileWrite {
            path: path.clone(),
            backup_path,
            used_sudo_password,
        },
    );
    push_history_scoped(
        session,
        ChatMessage {
            role: Role::ActionResult,
            content: MessageContent::Text(summary),
        },
        persist,
    )
    .await;
    true
}

#[cfg(test)]
mod hash_tests {
    use super::*;
    use ssh_manager_core::ssh::mock::MockSftpSession;

    /// Issue #1714: the sudo-fallback hash covers exactly `stat`-size bytes
    /// and is `Exceeded` for a file that yields more, `Unreadable` on a read error.
    #[tokio::test]
    async fn test_hash_old_content_is_bounded_by_the_stat_size() {
        let content = vec![3u8; super::OLD_CONTENT_CHUNK_BYTES + 7];
        let mut sftp = MockSftpSession::new().with_file("/f", content.clone());
        assert_eq!(
            hash_old_content(&mut sftp, "/f", content.len() as u64).await,
            OldContentHash::Hash(sha256_hex(&content))
        );
        assert_eq!(
            hash_old_content(&mut sftp, "/f", 10).await,
            OldContentHash::Exceeded
        );
        let missing = hash_old_content(&mut sftp, "/nope", 10).await;
        assert_eq!(missing, OldContentHash::Unreadable);
    }
}

#[cfg(test)]
mod backup_tests {
    use super::copy_to_backup;
    use ssh_manager_core::ssh::mock::MockSftpSession;

    /// Issue #1735: a file (or symlink, which the exclusive create never
    /// follows) already at the backup name fails the copy and is neither
    /// modified nor removed.
    #[tokio::test]
    async fn test_backup_onto_an_existing_name_fails_and_keeps_that_file() {
        let mut sftp = MockSftpSession::new()
            .with_file("/h/a.conf", b"old".to_vec())
            .with_file("/h/a.conf.smartssh-backup-1", b"foreign".to_vec());
        let err = copy_to_backup(&mut sftp, "/h/a.conf", "/h/a.conf.smartssh-backup-1")
            .await
            .unwrap_err();
        assert_eq!(err.code(), "SSH_SFTP_ALREADY_EXISTS");
        assert_eq!(
            sftp.file_content("/h/a.conf.smartssh-backup-1"),
            Some(b"foreign".to_vec())
        );
        assert_eq!(sftp.file_content("/h/a.conf"), Some(b"old".to_vec()));
        let calls = sftp.calls();
        assert!(
            calls
                .iter()
                .all(|c| !c.starts_with("write_range") && !c.starts_with("remove")),
            "{calls:?}"
        );
    }

    /// Issue #1785: the chunks go through the handle of the exclusive create
    /// at the right offsets; the backup is never reopened by name.
    #[tokio::test]
    async fn test_backup_chunks_are_written_through_the_exclusive_handle() {
        let content = vec![9u8; super::OLD_CONTENT_CHUNK_BYTES + 7];
        let mut sftp = MockSftpSession::new().with_file("/h/big", content.clone());
        copy_to_backup(&mut sftp, "/h/big", "/h/big.smartssh-backup-1")
            .await
            .unwrap();
        assert_eq!(sftp.file_content("/h/big.smartssh-backup-1"), Some(content));
        let calls = sftp.calls();
        assert!(
            calls.iter().all(|c| !c.starts_with("write_range")),
            "{calls:?}"
        );
        let writes: Vec<_> = calls
            .iter()
            .filter(|c| c.starts_with("exclusive_write "))
            .cloned()
            .collect();
        assert_eq!(
            writes,
            vec![
                "exclusive_write /h/big.smartssh-backup-1 0".to_string(),
                format!(
                    "exclusive_write /h/big.smartssh-backup-1 {}",
                    super::OLD_CONTENT_CHUNK_BYTES
                ),
            ]
        );
        assert!(calls.contains(&"exclusive_finish /h/big.smartssh-backup-1".to_string()));
    }

    /// Issue #1735: an empty source still gets an empty backup, created
    /// exclusively and without a truncating write.
    #[tokio::test]
    async fn test_empty_backup_is_created_exclusively() {
        let mut sftp = MockSftpSession::new().with_file("/h/e", Vec::new());
        copy_to_backup(&mut sftp, "/h/e", "/h/e.smartssh-backup-1")
            .await
            .unwrap();
        assert_eq!(
            sftp.file_content("/h/e.smartssh-backup-1"),
            Some(Vec::new())
        );
        assert!(sftp
            .calls()
            .contains(&"create_file_exclusive /h/e.smartssh-backup-1".to_string()));
    }
}
