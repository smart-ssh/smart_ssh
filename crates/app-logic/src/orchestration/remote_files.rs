//! SFTP-Dateizugriff (`ReadRemoteFile`/`WriteRemoteFile`, Spec 0020) — s.
//! Moduldoc in `orchestration.rs` für den vollständigen Kontext (Spec
//! 0083: reine Verschiebung aus `orchestration.rs`, keine
//! Verhaltensänderung).

use uuid::Uuid;

use super::approval::ApprovedFileWrite;

use ssh_manager_core::ai::{fence_untrusted, ChatMessage, MessageContent, Role, UntrustedKind};
use ssh_manager_core::audit::{LedgerEntryContent, LedgerSource};
use ssh_manager_core::profiles::{AiAction, ProfileStore};
use ssh_manager_core::ssh::elevated::shell_single_quote;
use ssh_manager_core::ssh::{CommandOutput, SshError};

use crate::events::{emit_chat_action_result, ActionResultPayload, EventEmitter, PreviousFile};
use crate::session::Session;
use crate::state::{ActionId, SessionId};

use super::action_exec::{check_for_injected_instructions, emit_action_error};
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
fn sha256_hex(bytes: &[u8]) -> String {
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
/// `sha256_before`), on the sudo path the size from the stat taken right before the write;
/// `None` for a new file.
struct WriteDone {
    backup_path: Option<String>,
    sha256_before: Option<String>,
    bytes_before: Option<u64>,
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
    // Lock hierarchy (docs/architecture.md, "Lock hierarchy of a session"):
    // SFTP channel first, transport second — only `SessionLocks` offers it.
    let mut locks = session.locks();
    let (mut guard, transport) = locks.sftp_then_transport_if_closed().await;
    if let Some(mut transport) = transport {
        // Issue #1666: the subsystem only. The exec fallback is opened by the
        // connect and the reconnect, never from here (this runs for AI file
        // actions, which must not start a process on the server).
        let sftp = match crate::sftp_open::open_sftp(
            &mut *transport,
            crate::sftp_open::Fallback::SubsystemOnly,
        )
        .await
        {
            Ok((sftp, _)) => sftp,
            Err(err) => {
                session.update_capabilities(|c| {
                    c.sftp = false;
                    c.sftp_via_exec = false;
                });
                return Err(err);
            }
        };
        // Spec 0085, A3.2: befüllt über `NormalSftpGuard::install`, aus dem
        // Transport dieser Sitzung selbst.
        guard.install(sftp);
        session.update_capabilities(|c| {
            c.sftp = true;
            c.sftp_via_exec = false;
        });
    }
    Ok(())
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
/// Nicht jeder Aufrufer braucht sie (spec-reviewer-Nachtrag, Runde 2): Die
/// beiden Schreib-Hilfsfunktionen liefern bereits `Result<_, SshError>` und
/// reichen den Fehler per `?` weiter, und am Lesepfad fällt er in den
/// bestehenden `Err`-Zweig von `read_file` (dieselbe Behandlung, nur mit
/// dessen Wortlaut). Gemeinsam ist allen: Der Fehler wird gemeldet,
/// **nachdem** die SFTP-Sperre gefallen ist — `emit_action_error` nimmt
/// `session.context`, und die Reihenfolge sftp→context soll hier gar nicht
/// erst entstehen.
async fn emit_sftp_channel_error(
    session: &Session,
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    path: &str,
    err: SshError,
    persist: bool,
) -> bool {
    let code = err.code();
    emit_action_error(
        session,
        emitter,
        session_id,
        format!("SFTP-Zugriff auf '{path}' nicht möglich: {err}"),
        Some(code),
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
pub(crate) async fn execute_read_remote_file(
    session: &Session,
    session_id: SessionId,
    action_id: ActionId,
    path: String,
    emitter: &dyn EventEmitter,
    persist: bool,
    ledger_source: LedgerSource,
) -> bool {
    if let Err(err) = ensure_sftp_open(session).await {
        let code = err.code();
        return emit_action_error(
            session,
            emitter,
            session_id,
            format!("SFTP konnte nicht geöffnet werden: {err}"),
            Some(code),
            persist,
        )
        .await;
    }

    // Größenprüfung vor dem eigentlichen Lesen — ein fehlgeschlagenes
    // `stat()` blockiert `read_file` selbst nicht (manche Server/Pfade
    // könnten `stat` anders behandeln als `read`), die Prüfung wird dann
    // schlicht übersprungen statt den ganzen Aufruf scheitern zu lassen.
    let size = {
        let mut guard = session.lock_sftp().await;
        // Spec 0088, A3.2: `sftp_or_err` statt `expect` — wäre der Kanal
        // wider Erwarten leer, endet die Aktion mit einem Fehler im Chat
        // statt mit einem Panic mitten im Chat-Turn.
        //
        // spec-reviewer-Fund (Runde 1): Der Fehler wird hier nur
        // herausgereicht und erst NACH diesem Block gemeldet. Sonst liefe
        // `emit_action_error` (nimmt `session.context`) unter der noch
        // (docs/architecture.md, "Lock hierarchy of a session")
        // gehaltenen SFTP-Sperre — eine Sperrreihenfolge sftp→context, die
        // es an dieser Stelle vorher nicht gab.
        match guard.sftp_or_err() {
            Ok(sftp) => Ok(sftp.stat(&path).await.map(|entry| entry.size).ok()),
            Err(err) => Err(err),
        }
    };
    let size = match size {
        Ok(size) => size,
        Err(err) => {
            return emit_sftp_channel_error(session, emitter, session_id, &path, err, persist).await
        }
    };
    if let Some(size) = size {
        if size > MAX_READ_FILE_BYTES {
            return emit_action_error(
                session,
                emitter,
                session_id,
                format!(
                    "Datei '{path}' ist zu groß ({size} Bytes, Obergrenze \
                     {MAX_READ_FILE_BYTES} Bytes) — wird nicht gelesen."
                ),
                None,
                persist,
            )
            .await;
        }
    }

    let raw = {
        let mut guard = session.lock_sftp().await;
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

    match raw {
        Ok(bytes) if bytes.len() as u64 > MAX_READ_FILE_BYTES => {
            emit_action_error(
                session,
                emitter,
                session_id,
                format!(
                    "Datei '{path}' ist zu groß (Obergrenze {MAX_READ_FILE_BYTES} Bytes) \
                     — wird nicht gelesen."
                ),
                None,
                persist,
            )
            .await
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
            // Spec 0039, Abschnitt 3: SFTP-Dateiinhalt ging bisher als
            // normale, ungefencte User-Nachricht in den Kontext — für das
            // Modell nicht von etwas unterscheidbar, das der Nutzer selbst
            // getippt hat. `fence_untrusted` markiert ihn jetzt eindeutig
            // als Daten aus einer nicht vertrauenswürdigen Quelle. Die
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
            let code = err.code();
            emit_action_error(
                session,
                emitter,
                session_id,
                format!("Lesen von '{path}' fehlgeschlagen: {err}"),
                Some(code),
                persist,
            )
            .await
        }
    }
}

fn backup_path_for(path: &str) -> String {
    format!(
        "{path}.smartssh-backup-{}",
        chrono::Utc::now().format("%Y%m%d%H%M%S")
    )
}

/// Copies `path` to `backup` in chunks of [`OLD_CONTENT_CHUNK_BYTES`] and
/// returns the number of bytes copied and their SHA-256 (hex). The copy is bounded by
/// the size `stat` reports before the copy: a file that yields more bytes
/// (grew, endless special file) fails the copy instead of filling the
/// server's disk. `read_range` reopens the file for every chunk, so the source
/// is `stat`ed before and after the copy: a changed size or modification time
/// (the file was replaced or written meanwhile) or a failing `stat` fails the
/// copy.
/// The backup is created exclusively (`create_file_exclusive_writer`): a file
/// or symlink already at `backup` fails the copy and is neither written
/// through nor removed. All chunks go through the handle of that create, never
/// through a second open by name, so a symlink swapped in at the backup name
/// afterwards cannot redirect the writes. Any read or write error after the
/// create aborts the copy; the partial backup, and only that one, is removed
/// best-effort so it is never mistaken for a complete one.
async fn copy_to_backup(
    sftp: &mut dyn ssh_manager_core::ssh::SftpSession,
    path: &str,
    backup: &str,
) -> Result<(u64, String), SshError> {
    // Cleanup below runs only after the exclusive create succeeded, so it
    // never removes a file this call did not create (an existing file or
    // symlink at the backup name makes the create fail instead).
    let mut writer = sftp.create_file_exclusive_writer(backup).await?;
    let result = copy_chunks(sftp, writer.as_mut(), path).await;
    let result = match result {
        Ok(hash) => writer.finish().await.map(|()| hash),
        Err(e) => {
            // Release the handle before removing the file.
            let _ = writer.finish().await;
            Err(e)
        }
    };
    if result.is_err() {
        // Best effort: the original error is what the caller needs.
        let _ = sftp.remove(backup).await;
    }
    result
}

async fn copy_chunks(
    sftp: &mut dyn ssh_manager_core::ssh::SftpSession,
    writer: &mut dyn ssh_manager_core::ssh::ExclusiveFileWriter,
    path: &str,
) -> Result<(u64, String), SshError> {
    use sha2::{Digest, Sha256};
    let before = sftp.stat(path).await?;
    let size = before.size;
    let mut hasher = Sha256::new();
    let mut offset: u64 = 0;
    loop {
        let remaining = size.saturating_sub(offset);
        if remaining == 0 {
            // One probe byte: anything more means the file is not the size
            // `stat` reported.
            if !sftp.read_range(path, offset, 1).await?.is_empty() {
                return Err(backup_size_mismatch(path));
            }
            break;
        }
        let want = usize::try_from(remaining)
            .unwrap_or(usize::MAX)
            .min(OLD_CONTENT_CHUNK_BYTES);
        let chunk = sftp.read_range(path, offset, want).await?;
        if chunk.is_empty() {
            // The file shrank since `stat`: back up what is there.
            break;
        }
        hasher.update(&chunk);
        writer.write(offset, &chunk).await?;
        offset += chunk.len() as u64;
    }
    let after = sftp.stat(path).await?;
    if after.size != before.size || after.modified != before.modified {
        return Err(SshError::ChannelError(format!(
            "'{path}' changed while it was being backed up; backup aborted"
        )));
    }
    Ok((offset, hex_of_digest(hasher.finalize().as_slice())))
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
/// (Spec 0020, Abschnitt 4.2, Punkt 4: "vor jedem Überschreiben"). Gibt den
/// Backup-Pfad sowie Größe und Hash der gesicherten Bytes zurück, falls ein
/// Backup angelegt wurde. Ein
/// `SshError::SftpPermissionDenied` an beliebiger Stelle signalisiert dem
/// Aufrufer, dass Abschnitt 4.3 (Sudo-Rechte-Fallback) greifen sollte.
async fn write_via_sftp_with_backup(
    session: &Session,
    path: &str,
    content: &str,
    existed: bool,
) -> Result<WriteDone, SshError> {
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

    let mut guard = session.lock_sftp().await;
    let sftp = guard.sftp_or_err()?;
    sftp.write_file(path, content.as_bytes()).await?;

    Ok(WriteDone {
        backup_path,
        sha256_before,
        bytes_before,
    })
}

/// Führt `command` mit dem hinterlegten Sudo-Passwort über Stdin aus (Spec
/// 0018, Abschnitt 5) und wertet den Exit-Code aus — anders als
/// `execute_suggested_command` (das den rohen Output unabhängig vom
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

/// The error for a file that turned out larger than its reported size.
fn backup_size_mismatch(path: &str) -> SshError {
    SshError::SftpBackupSizeMismatch(format!(
        "'{path}' is larger than its reported size (a special file such as one \
         under /proc, or a file that is still growing); backup aborted, \
         the file was not changed"
    ))
}

/// Exit status a POSIX shell reports for a child killed by `SIGXFSZ`
/// (128 + 25), which is what `RLIMIT_FSIZE` raises when `cp` writes past it.
const EXIT_FILE_SIZE_LIMIT: i32 = 153;

/// Bytes per block of the shell's `ulimit -f`. POSIX (and `dash`, and `bash`
/// in POSIX mode, which is how `sh` runs it) counts 512-byte blocks; a shell
/// counting 1024 bytes only makes the limit looser, never tighter.
const ULIMIT_BLOCK_BYTES: u64 = 512;

/// The privileged `cp -p` of `path` to `tmp`. With a known `old_size` it runs
/// under `ulimit -f` of `old_size` plus one probe byte (rounded up to whole
/// blocks), so a file that grew or is endless cannot fill the disk. Paths are
/// passed as quoted positional arguments of `sh -c`; the password stays on
/// stdin. The trailing `exit $?` keeps the shell the parent of `cp` (bash would
/// otherwise exec it), so a `SIGXFSZ` death surfaces as exit status 153 rather
/// than as a signal exit without a code. Without a size nothing bounds the copy and the command is plain
/// `cp -p`.
fn privileged_copy_command(path: &str, tmp: &str, old_size: Option<u64>) -> String {
    let (path, tmp) = (shell_single_quote(path), shell_single_quote(tmp));
    match old_size {
        Some(size) => {
            let blocks = size.saturating_add(1).div_ceil(ULIMIT_BLOCK_BYTES);
            format!("sudo -S sh -c 'ulimit -f {blocks} && cp -p \"$1\" \"$2\"; exit $?' sh {path} {tmp}")
        }
        None => format!("sudo -S cp -p {path} {tmp}"),
    }
}

/// `true` if the failed privileged copy hit the file-size limit.
fn hit_file_size_limit(output: &CommandOutput) -> bool {
    let stderr = String::from_utf8_lossy(&output.stderr);
    output.exit_code == Some(EXIT_FILE_SIZE_LIMIT)
        || stderr.contains("File too large")
        || stderr.contains("File size limit exceeded")
}

/// Copies `path` to `backup` as root without ever overwriting or writing
/// through whatever already sits at the backup name: `cp -p` to a random
/// sibling name, then a hard link (`ln -n`, no `-f`, no `-T`, which BSD and
/// macOS lack) from the sibling to `backup`, then `rm -f` of the sibling.
/// `ln` without `-f` fails on an existing file or symlink and `-n` keeps it
/// from descending into a symlink to a directory. Without `-T` an existing
/// real directory is not refused but receives the link as an entry named like
/// the sibling; so after a successful `ln` the backup name is checked over
/// SFTP (`lstat`, no symlink following) to be a regular file. Anything else,
/// or a failed check, fails the backup, and the stray entry inside a
/// directory is removed. The sibling is removed whether or not the copy, the
/// link or the check succeeded; the first error wins. The copy is bounded by
/// `old_size` (see [`privileged_copy_command`]); hitting that bound fails
/// with `SftpBackupSizeMismatch`. Needs a file system that allows hard links;
/// otherwise the backup, and with it the write, fails.
async fn copy_to_backup_via_sudo(
    approval: &ApprovedFileWrite,
    session: &Session,
    path: &str,
    backup: &str,
    old_size: Option<u64>,
    password: &secrecy::SecretString,
) -> Result<(), SshError> {
    let tmp = format!("{backup}.{}", Uuid::new_v4().simple());
    let cp_cmd = privileged_copy_command(path, &tmp, old_size);
    let copied = match run_privileged(approval, session, &cp_cmd, password).await {
        Ok(output) if output.exit_code != Some(0) && hit_file_size_limit(&output) => {
            Err(backup_size_mismatch(path))
        }
        Ok(output) => privileged_exit_result(&output),
        Err(e) => Err(e),
    };
    let mut stray = None;
    let linked = if copied.is_ok() {
        let ln_cmd = format!(
            "sudo -S ln -n {} {}",
            shell_single_quote(&tmp),
            shell_single_quote(backup)
        );
        match execute_privileged(approval, session, &ln_cmd, password).await {
            Ok(()) => check_backup_is_regular_file(session, backup, &tmp, &mut stray).await,
            Err(e) => Err(e),
        }
    } else {
        copied
    };
    let rm_cmd = format!("sudo -S rm -f {}", shell_single_quote(&tmp));
    let removed = execute_privileged(approval, session, &rm_cmd, password).await;
    // `ln -n` without `-T` put the link inside a directory at the backup name.
    let stray_removed = match stray {
        Some(stray) => {
            let cmd = format!("sudo -S rm -f {}", shell_single_quote(&stray));
            execute_privileged(approval, session, &cmd, password).await
        }
        None => Ok(()),
    };
    linked?;
    removed?;
    stray_removed
}

/// After `ln -n sibling backup` succeeded: the backup name must be a regular
/// file, i.e. the new link itself. `lstat` does not follow symlinks. For a
/// directory (or when `lstat` fails, so a directory cannot be ruled out) the
/// link possibly sits inside it as `backup/<name of sibling>`; that path is
/// returned through `stray` for removal.
async fn check_backup_is_regular_file(
    session: &Session,
    backup: &str,
    tmp: &str,
    stray: &mut Option<String>,
) -> Result<(), SshError> {
    let sibling_name = tmp.rsplit('/').next().unwrap_or(tmp);
    let entry = {
        let mut guard = session.lock_sftp().await;
        match guard.sftp() {
            Some(sftp) => sftp.lstat(backup).await,
            None => Err(SshError::ChannelError("no SFTP session".into())),
        }
    };
    match entry {
        Ok(entry) if !entry.is_dir && !entry.is_symlink => Ok(()),
        Ok(entry) => {
            if entry.is_dir {
                *stray = Some(format!("{backup}/{sibling_name}"));
            }
            Err(SshError::ChannelError(format!(
                "Backup aborted: '{backup}' already exists and is not a regular file; \
                 the file was not changed"
            )))
        }
        Err(e) => {
            *stray = Some(format!("{backup}/{sibling_name}"));
            Err(SshError::ChannelError(format!(
                "Backup aborted: could not verify that '{backup}' is a regular file ({e}); \
                 the file was not changed"
            )))
        }
    }
}

/// Spec 0020, Abschnitt 4.3: Sudo-Rechte-Fallback, nachdem der reguläre
/// SFTP-Schreibversuch mit `SftpPermissionDenied` gescheitert ist. Das
/// Backup (falls die Datei existiert) läuft hier ebenfalls privilegiert
/// (`copy_to_backup_via_sudo`, Punkt 4) statt per SFTP-Lesen+Schreiben — ein erneuter
/// SFTP-Lesevesuch würde mit derselben Rechte-Einschränkung scheitern wie
/// der ursprüngliche Schreibversuch, SFTP kennt zudem kein eigenes
/// "Kopieren".
///
/// Before the backup, the fallback reads the old file over SFTP (if readable),
/// bounded to its `stat` size, to compute the "before" hash; if it yields more
/// bytes, the whole write aborts with `SftpBackupSizeMismatch` before any
/// `sudo` command runs, and the file stays unchanged.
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
) -> Result<WriteDone, SshError> {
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

    if let Some(backup) = &backup_path {
        copy_to_backup_via_sudo(approval, session, path, backup, old_size, password).await?;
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

    let install_cmd = format!(
        "sudo -S install -m {mode:o} {} {}",
        shell_single_quote(&temp_name),
        shell_single_quote(path)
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
    Ok(WriteDone {
        backup_path,
        sha256_before,
        bytes_before: old_size,
    })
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
        let code = err.code();
        return emit_action_error(
            session,
            emitter,
            session_id,
            format!("SFTP konnte nicht geöffnet werden: {err}"),
            Some(code),
            persist,
        )
        .await;
    }

    let stat_result = {
        let mut guard = session.lock_sftp().await;
        match guard.sftp_or_err() {
            Ok(sftp) => Ok(match sftp.stat(&path).await {
                Ok(entry) => (true, Some(entry.permissions), Some(entry.size)),
                Err(_) => (false, None, None),
            }),
            // s. `execute_read_remote_file`: melden erst nach dem Block.
            Err(err) => Err(err),
        }
    };
    let (existed, old_mode, stat_size) = match stat_result {
        Ok(found) => found,
        Err(err) => {
            return emit_sftp_channel_error(session, emitter, session_id, &path, err, persist).await
        }
    };

    let regular = write_via_sftp_with_backup(session, &path, wire_content, existed).await;

    let (done, used_sudo_password) = match regular {
        Ok(done) => (done, false),
        Err(SshError::SftpPermissionDenied(original)) => {
            // Spec 0068, Teil 3: Sudo-Fallback nur, wenn der Dialog ihn vorab
            // angekündigt hat — genau der im Event gesendete Wert
            // (Review-Fund: keine Neuberechnung, die auseinanderlaufen kann).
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
                // Without command execution sudo is impossible whatever is
                // stored, so the message must not claim a missing password and
                // keeps the original SFTP error.
                let message = if session.capabilities().exec {
                    format!(
                        "Zugriff verweigert beim Schreiben von '{path}' — erhöhte Rechte nötig, \
                         aber kein Sudo-Passwort für diesen Server hinterlegt."
                    )
                } else {
                    format!(
                        "Zugriff verweigert beim Schreiben von '{path}' ({original}) — erhöhte \
                         Rechte würden Sudo und damit Befehlsausführung auf diesem Server \
                         erfordern, die nicht verfügbar ist."
                    )
                };
                return emit_action_error(
                    session,
                    emitter,
                    session_id,
                    message,
                    // Same underlying error case (`SftpPermissionDenied`) as the
                    // Err arm above, caught here without a sudo attempt (no
                    // password announced, or no command execution).
                    Some(SshError::SftpPermissionDenied(String::new()).code()),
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
            )
            .await
            {
                Ok(done) => (done, true),
                Err(err) => {
                    let code = err.code();
                    session
                        .emit_file_write_failed(ledger_source, action_id, &path, code)
                        .await;
                    return emit_action_error(
                        session,
                        emitter,
                        session_id,
                        format!(
                            "Schreiben von '{path}' fehlgeschlagen (auch mit Sudo-Rechten): {err}"
                        ),
                        Some(code),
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
            return emit_action_error(
                session,
                emitter,
                session_id,
                format!("Schreiben von '{path}' fehlgeschlagen: {err}"),
                Some(code),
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
        },
        Some(action_id),
    )
    .await;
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

#[cfg(test)]
mod privileged_copy_tests {
    use super::*;

    /// Issue #1781: the limit is `old_size` plus one probe byte in whole
    /// blocks; both paths are single-quoted positional arguments.
    #[test]
    fn test_privileged_copy_command_has_limit_and_quotes_paths() {
        let cmd = privileged_copy_command("/etc/it's a file", "/etc/it's a file.bak.1", Some(512));
        assert_eq!(
            cmd,
            "sudo -S sh -c 'ulimit -f 2 && cp -p \"$1\" \"$2\"; exit $?' sh \
             '/etc/it'\\''s a file' '/etc/it'\\''s a file.bak.1'"
        );
        assert!(privileged_copy_command("/f", "/t", Some(0)).contains("ulimit -f 1 &&"));
        assert!(privileged_copy_command("/f", "/t", Some(511)).contains("ulimit -f 1 &&"));
    }

    /// Issue #1781: without a known size the command stays a plain `cp -p`.
    #[test]
    fn test_privileged_copy_command_without_size_is_unbounded() {
        assert_eq!(
            privileged_copy_command("/f", "/t", None),
            "sudo -S cp -p '/f' '/t'"
        );
    }

    /// Issue #1781: run the real shell command against an endless source with
    /// the inner `sh -c` script executed by `shell` (`sudo -S sh` is replaced
    /// by `shell`, so the `ulimit`/`cp` script itself runs in that shell): the copy stops at the limit and is
    /// recognised as such by the exit status alone (stderr is empty or
    /// locale-dependent, and a shell that execs `cp` would lose the status).
    #[cfg(unix)]
    fn run_endless_copy(shell: &[&str]) {
        let dir = std::env::temp_dir().join(format!("smartssh-1781-{}", Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let dst = dir.join("copy");
        let cmd = privileged_copy_command("/dev/zero", dst.to_str().unwrap(), Some(0));
        let script = cmd.strip_prefix("sudo -S sh ").unwrap();
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("exec {} {script}", shell.join(" ")))
            .output()
            .unwrap();
        let size = std::fs::metadata(&dst).map(|m| m.len()).unwrap_or(0);
        std::fs::remove_dir_all(&dir).unwrap();
        let out = CommandOutput {
            stdout: output.stdout,
            stderr: Vec::new(),
            exit_code: output.status.code(),
            truncated: false,
        };
        assert_eq!(out.exit_code, Some(EXIT_FILE_SIZE_LIMIT), "{shell:?}");
        assert!(hit_file_size_limit(&out), "{out:?}");
        assert!(size <= 1024, "copy not bounded: {size}");
    }

    #[cfg(unix)]
    #[test]
    fn test_privileged_copy_command_stops_an_endless_source_in_sh() {
        run_endless_copy(&["sh"]);
    }

    #[cfg(unix)]
    #[test]
    fn test_privileged_copy_command_stops_an_endless_source_in_bash_posix() {
        if std::process::Command::new("bash")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        run_endless_copy(&["bash", "--posix"]);
    }
}
