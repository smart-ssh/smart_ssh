//! `russh-sftp`-gestützte Implementierung von `SftpSession` (Spec 0020,
//! Abschnitt 3) — läuft über einen `sftp`-Subsystem-Channel derselben
//! `SshTransport`-Verbindung, kein zweiter Verbindungsaufbau.

use std::sync::{Arc, Weak};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use russh::client::Handle;
use russh_sftp::client::error::Error as RusshSftpError;
use russh_sftp::client::fs::File as RusshFile;
use russh_sftp::client::SftpSession as RusshSftpClient;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use ssh_manager_core::ssh::{
    ChunkControl, ChunkSource, ExclusiveFileWriter, OpenFileAttributes, RemoteEntry,
    SftpReadHandle, SftpSession, SshError, TransferEnd,
};

use crate::handler::ClientHandler;

pub struct RusshSftpSession {
    inner: RusshSftpClient,
    session: SessionProbe,
    /// Issue #625: Zugriff auf `posix-rename@openssh.com`, s. `sftp_tap`.
    tap: Arc<crate::sftp_tap::SftpTap>,
}

impl RusshSftpSession {
    pub(crate) fn new(
        inner: RusshSftpClient,
        session: SessionProbe,
        tap: Arc<crate::sftp_tap::SftpTap>,
    ) -> Self {
        Self {
            inner,
            session,
            tap,
        }
    }

    /// Issue #155: [`map_sftp_error`] mit dem aktuellen Zustand der
    /// SSH-Sitzung, auf der dieser SFTP-Kanal läuft.
    fn map_error(&self, path: &str, e: RusshSftpError) -> SshError {
        map_sftp_error(path, e, self.session.is_closed())
    }

    fn map_io_error(&self, op: &str, path: &str, e: &std::io::Error) -> SshError {
        map_io_error(&self.session, op, path, e)
    }

    /// SFTP `OPEN` with CREATE|EXCL|WRITE (issue #570): an existing name
    /// (file, directory, symlink) fails atomically with
    /// [`SshError::SftpAlreadyExists`].
    async fn open_exclusive(
        &self,
        path: &str,
        attributes: FileAttributes,
    ) -> Result<RusshFile, SshError> {
        let flags = OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE;
        match self
            .inner
            .open_with_flags_and_attributes(path, flags, attributes)
            .await
        {
            Ok(file) => Ok(file),
            Err(e) => {
                // SFTP v3 hat keinen „existiert"-Status: ein Server meldet
                // EXCL-Konflikte als generisches `Failure`. Nur in diesem
                // Fall wird nachgeschaut; jeder andere Fehler (auch
                // `PermissionDenied`) bleibt unverändert.
                if matches!(&e, RusshSftpError::Status(s) if s.status_code == StatusCode::Failure)
                    && self.inner.symlink_metadata(path).await.is_ok()
                {
                    return Err(SshError::SftpAlreadyExists(path.to_string()));
                }
                Err(map_open_error(path, e, self.session.is_closed()))
            }
        }
    }
}

/// Writer over the handle of an exclusively created file (issue #1785) or of
/// a file opened for a full rewrite (issue #2270).
struct RusshExclusiveWriter {
    file: RusshFile,
    session: SessionProbe,
    path: String,
}

impl RusshExclusiveWriter {
    fn map_io_error(&self, e: &std::io::Error) -> SshError {
        map_io_error(&self.session, "Schreibfehler", &self.path, e)
    }

    /// Waits for the writes still in flight, then sends `FSETSTAT`.
    async fn fsetstat(&mut self, attributes: FileAttributes) -> Result<(), SshError> {
        self.file.flush().await.map_err(|e| self.map_io_error(&e))?;
        self.file
            .set_metadata(attributes)
            .await
            .map_err(|e| map_sftp_error(&self.path, e, self.session.is_closed()))
    }
}

#[async_trait]
impl ExclusiveFileWriter for RusshExclusiveWriter {
    async fn write(&mut self, offset: u64, data: &[u8]) -> Result<(), SshError> {
        use tokio::io::AsyncSeekExt;
        self.file
            .seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(|e| self.map_io_error(&e))?;
        self.file
            .write_all(data)
            .await
            .map_err(|e| self.map_io_error(&e))
    }

    async fn attributes(&mut self) -> Result<OpenFileAttributes, SshError> {
        self.file.flush().await.map_err(|e| self.map_io_error(&e))?;
        let metadata = self
            .file
            .metadata()
            .await
            .map_err(|e| map_sftp_error(&self.path, e, self.session.is_closed()))?;
        Ok(OpenFileAttributes {
            uid: metadata.uid,
            gid: metadata.gid,
            permissions: metadata.permissions.map(|mode| mode & 0o7777),
        })
    }

    async fn set_owner(&mut self, uid: u32, gid: u32) -> Result<(), SshError> {
        self.fsetstat(FileAttributes {
            uid: Some(uid),
            gid: Some(gid),
            ..FileAttributes::empty()
        })
        .await
    }

    async fn set_permissions(&mut self, mode: u32) -> Result<(), SshError> {
        self.fsetstat(FileAttributes {
            permissions: Some(mode),
            ..FileAttributes::empty()
        })
        .await
    }

    async fn truncate(&mut self) -> Result<(), SshError> {
        self.fsetstat(FileAttributes {
            size: Some(0),
            ..FileAttributes::empty()
        })
        .await
    }

    async fn finish(mut self: Box<Self>) -> Result<(), SshError> {
        self.file
            .shutdown()
            .await
            .map_err(|e| self.map_io_error(&e))
    }
}

/// Issue #155: Fragt ab, ob die SSH-Sitzung, auf der ein SFTP-Kanal läuft,
/// beendet ist.
///
/// Hält bewusst nur einen [`Weak`]-Verweis auf den `russh`-Handle: ein
/// offener SFTP-Kanal darf die Sitzung nicht über die Lebensdauer ihres
/// Transports hinaus am Leben halten (das Droppen des Handles beendet die
/// Sitzung). Ist der Transport schon weg, gilt die Sitzung als beendet.
///
/// Warum dieses Signal zusätzlich zur Fehlerart nötig ist: `russh-sftp`
/// meldet einen geschlossenen Kanal immer gleich („session closed",
/// „sender dropped", …) — egal, ob die ganze SSH-Sitzung weg ist oder nur
/// dieser eine Kanal endete (z. B. ein von sudo abgelehnter
/// `sftp-server`-Start über einen Exec-Kanal, Spec 0067). Nur im ersten Fall
/// ist `SSH_SESSION_CLOSED` richtig. `russh` schließt beim Sitzungsende
/// zuerst die Nachrichten-Warteschlange des Handles (`is_closed()` wird
/// `true`) und gibt erst danach die Kanäle frei — wenn der SFTP-Kanal wegen
/// des Sitzungsendes zugeht, ist `is_closed()` also schon gesetzt.
#[derive(Clone)]
pub(crate) struct SessionProbe(Weak<Handle<ClientHandler>>);

impl SessionProbe {
    pub(crate) fn new(handle: &Arc<Handle<ClientHandler>>) -> Self {
        Self(Arc::downgrade(handle))
    }

    fn is_closed(&self) -> bool {
        self.0.upgrade().is_none_or(|handle| handle.is_closed())
    }

    /// `SessionClosed` if the channel is gone and the session closed (#155).
    fn closed_or_channel(&self, message: String, channel_gone: bool) -> SshError {
        closed_or_channel_with_state(message, channel_gone, self.is_closed())
    }
}

/// The single rule behind every "channel gone" mapping: `SessionClosed` only
/// if the channel is gone and the session is closed, else `ChannelError`.
fn closed_or_channel_with_state(
    message: String,
    channel_gone: bool,
    session_closed: bool,
) -> SshError {
    if channel_gone && session_closed {
        SshError::SessionClosed(message)
    } else {
        SshError::ChannelError(message)
    }
}

/// Issue #155: die Meldungen, mit denen `russh-sftp` (2.4) einen
/// geschlossenen Kanal anzeigt — `UnexpectedBehavior("session closed")`
/// (Senden auf einen beendeten Kanal), `UnexpectedBehavior("sender
/// dropped")` (Antwort kam nie, weil der Lese-Task endete) und die aus
/// `mpsc::SendError`/`oneshot::RecvError` erzeugten Varianten.
fn is_channel_gone_message(msg: &str) -> bool {
    msg == "session closed"
        || msg == "sender dropped"
        || msg.starts_with("SendError")
        || msg.starts_with("RecvError")
}

/// Issue #155: Kann dieser Fehler von einem geschlossenen Kanal stammen?
/// `IO(_)` trägt nur den Text des ursprünglichen `io::Error` (die
/// `ErrorKind` ist verloren) und kommt aus dem Kanal-Stream selbst.
///
/// `Timeout` gehört dazu, weil `russh-sftp` (2.4) eine Anfrage, die beim
/// Ende des Kanals noch unterwegs ist, nie abbricht: die Tabelle offener
/// Anfragen teilt sich der beendete Lese-Task mit der Sitzung, die
/// Antwort-Sender bleiben also bestehen, und die Anfrage endet erst mit
/// ihrer Frist. Erst die **nächste** Anfrage bekommt „session closed".
///
/// Allein reicht keiner dieser Fehler für `SessionClosed` — s.
/// [`SessionProbe`]: ein `Timeout` bei lebender Sitzung ist eine echte
/// Zeitüberschreitung.
fn is_channel_gone(e: &RusshSftpError) -> bool {
    match e {
        RusshSftpError::IO(_) | RusshSftpError::Timeout => true,
        RusshSftpError::UnexpectedBehavior(msg) => is_channel_gone_message(msg),
        _ => false,
    }
}

/// Issue #155: dasselbe für die `io::Error`, die ein `russh-sftp`-Datei-
/// Handle beim Schreiben liefert — dort ist der Client-Fehler schon in
/// einen `io::Error` mit dessen Text verpackt, eine verlorene Bestätigung
/// kommt als `BrokenPipe` („write channel closed"). Die Texte sind die
/// `Display`-Ausgaben der Varianten aus [`is_channel_gone`].
fn is_channel_gone_io(e: &std::io::Error) -> bool {
    if e.kind() == std::io::ErrorKind::BrokenPipe {
        return true;
    }
    let msg = e.to_string();
    msg.starts_with("I/O: ") || msg == "Timeout" || is_channel_gone_message(&msg)
}

/// Issue #155 (Spec 0069, Teil A3): Ist die Sitzung, auf der eine
/// SFTP-Operation lief, weg?
///
/// - Die SFTP-Statuscodes `NoConnection`/`ConnectionLost` sagen das selbst.
/// - Ein Fehler, der einen geschlossenen Kanal anzeigt
///   ([`is_channel_gone`]), zählt nur, wenn auch die SSH-Sitzung beendet ist
///   (`session_closed`, s. [`SessionProbe`]). Endete nur der Kanal, bleibt
///   es ein Kanal-Fehler.
///
/// Alles andere (übrige Statuscodes, `Limited`, `UnexpectedPacket`,
/// sonstiges Protokollverhalten) ist nie „Sitzung weg".
pub(crate) fn is_session_gone(e: &RusshSftpError, session_closed: bool) -> bool {
    match e {
        RusshSftpError::Status(status) => matches!(
            status.status_code,
            StatusCode::NoConnection | StatusCode::ConnectionLost
        ),
        other => session_closed && is_channel_gone(other),
    }
}

/// Wandelt einen `russh_sftp::client::error::Error` in ein [`SshError`].
/// `PermissionDenied` bekommt bewusst eine eigene [`SshError`]-Variante
/// (Spec 0020, Abschnitt 4.3: App-Ebene muss diesen einen Fall zuverlässig
/// vom allgemeinen Fehlerfall unterscheiden können, für den Sudo-Rechte-
/// Fallback). Ist die Sitzung weg ([`is_session_gone`], Issue #155), wird
/// es [`SshError::SessionClosed`] (`SSH_SESSION_CLOSED`, Spec 0069, Teil
/// A3) — alles andere landet in `ChannelError` mit der Original-
/// Fehlermeldung, analog zu `crate::error::map_russh_error`. Beide tragen
/// den Pfad im Text. `NoSuchFile` wird [`SshError::SftpNoSuchFile`]
/// (Issue #1953).
fn map_sftp_error(path: &str, e: RusshSftpError, session_closed: bool) -> SshError {
    match &e {
        RusshSftpError::Status(status) if status.status_code == StatusCode::PermissionDenied => {
            SshError::SftpPermissionDenied(format!("{path}: {e}"))
        }
        _ if is_session_gone(&e, session_closed) => {
            SshError::SessionClosed(format!("SFTP-Fehler bei '{path}': {e}"))
        }
        RusshSftpError::Status(status) if status.status_code == StatusCode::NoSuchFile => {
            SshError::SftpNoSuchFile(format!("SFTP-Fehler bei '{path}': {e}"))
        }
        _ => SshError::ChannelError(format!("SFTP-Fehler bei '{path}': {e}")),
    }
}

/// [`map_sftp_error`] for an open for writing: a status the server sent that
/// would be a `ChannelError` is [`SshError::SftpRefused`], and an error the
/// client raised before sending the request is marked as such
/// ([`SshError::into_unsent_open`], issue #2270).
fn map_open_error(path: &str, e: RusshSftpError, session_closed: bool) -> SshError {
    // `russh-sftp` 2.4.0 raises these only before the request is queued: the
    // server's handle and packet limits, and a session already closed.
    let unsent = match &e {
        RusshSftpError::Limited(_) => true,
        RusshSftpError::UnexpectedBehavior(message) => message == "session closed",
        _ => false,
    };
    let answered = matches!(
        &e,
        RusshSftpError::Status(s) if !matches!(
            s.status_code,
            StatusCode::NoConnection | StatusCode::ConnectionLost
        )
    );
    match map_sftp_error(path, e, session_closed) {
        SshError::ChannelError(message) if answered => SshError::SftpRefused(message),
        other if unsent => other.into_unsent_open(),
        other => other,
    }
}

/// Issue #155: Abbildung eines gescheiterten SFTP-Handshakes auf einem
/// bereits offenen Kanal (`open_sftp`, `open_sftp_via_exec`). Ist die
/// Sitzung weg ([`is_session_gone`]), wird es `SessionClosed`; sonst bleibt
/// es ein `ChannelError` mit `context` als Präfix — darunter
/// auch der von sudo abgelehnte Exec-Start, bei dem nur der Kanal endet.
pub(crate) fn map_sftp_init_error(
    context: &str,
    e: RusshSftpError,
    session_closed: bool,
) -> SshError {
    if is_session_gone(&e, session_closed) {
        SshError::SessionClosed(format!("{context}: {e}"))
    } else {
        SshError::ChannelError(format!("{context}: {e}"))
    }
}

/// Issue #1846: like [`map_sftp_init_error`] for the `sftp` subsystem, where
/// the server accepted the request. If the channel then ends while the
/// session lives (the server closed it before the SFTP version reply), that
/// is a definitive [`SshError::SftpUnavailable`]; a timeout stays transient
/// (a `ChannelError`), as does everything that is not a closed channel.
pub(crate) fn map_sftp_subsystem_init_error(
    context: &str,
    e: RusshSftpError,
    session_closed: bool,
) -> SshError {
    if !is_session_gone(&e, session_closed)
        && is_channel_gone(&e)
        && !matches!(e, RusshSftpError::Timeout)
    {
        SshError::SftpUnavailable(format!("{context}: {e}"))
    } else {
        map_sftp_init_error(context, e, session_closed)
    }
}

/// Maps the `io::Error` of a `russh-sftp` file handle (read, write, finish)
/// with the current state of the SSH session; see [`map_io_error_with_state`].
fn map_io_error(session: &SessionProbe, op: &str, path: &str, e: &std::io::Error) -> SshError {
    map_io_error_with_state(op, path, e, session.is_closed())
}

/// Decision behind [`map_io_error`]. If the `io::Error` wraps a
/// `russh-sftp` client error, that error keeps its SFTP status through
/// [`map_sftp_error`] (so `PermissionDenied` stays `SftpPermissionDenied`).
/// Otherwise the text-based channel-gone check decides between
/// `SessionClosed` (channel gone and session closed) and `ChannelError`.
///
/// With the pinned `russh-sftp` 2.4.0 the file handle flattens every client
/// error to its text (`io::Error::other(e.to_string())`, `fs/file.rs`), so the
/// wrapped error is not reachable there today and the second branch applies.
/// The downcast takes effect as soon as a version keeps the error as the
/// `io::Error` source. Status replies are flattened the same way
/// (`io::Error::other(s.error_message)`), so a status from a write or finish
/// also reaches the text-based branch.
fn map_io_error_with_state(
    op: &str,
    path: &str,
    e: &std::io::Error,
    session_closed: bool,
) -> SshError {
    if let Some(wrapped) = e
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<RusshSftpError>())
    {
        return map_sftp_error(path, wrapped.clone(), session_closed);
    }
    closed_or_channel_with_state(
        format!("SFTP-{op} bei '{path}': {e}"),
        is_channel_gone_io(e),
        session_closed,
    )
}

/// Reads up to `len` bytes (at least one byte is requested) at `offset` from
/// an open file; fewer only at the end of the file.
async fn read_file_range(
    file: &mut RusshFile,
    offset: u64,
    len: usize,
) -> std::io::Result<Vec<u8>> {
    use tokio::io::AsyncSeekExt;
    file.seek(std::io::SeekFrom::Start(offset)).await?;
    let mut buf = vec![0u8; len.max(1)];
    let mut filled = 0;
    // A single `read` may return less than asked; only 0 means EOF.
    while filled < buf.len() {
        let n = file.read(&mut buf[filled..]).await?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    buf.truncate(filled);
    Ok(buf)
}

/// Issue #1790: one SFTP read handle kept open across calls; see
/// [`SftpSession::open_read`].
struct RusshReadHandle {
    file: RusshFile,
    path: String,
    session: SessionProbe,
}

#[async_trait]
impl SftpReadHandle for RusshReadHandle {
    async fn read_range(&mut self, offset: u64, len: usize) -> Result<Vec<u8>, SshError> {
        read_file_range(&mut self.file, offset, len)
            .await
            .map_err(|e| map_io_error(&self.session, "Lesefehler", &self.path, &e))
    }

    async fn fstat(&mut self) -> Result<RemoteEntry, SshError> {
        let metadata = self
            .file
            .metadata()
            .await
            .map_err(|e| map_sftp_error(&self.path, e, self.session.is_closed()))?;
        let name = self
            .path
            .rsplit('/')
            .next()
            .unwrap_or(&self.path)
            .to_string();
        Ok(remote_entry(name, self.path.clone(), &metadata))
    }
}

/// Regular file by the full `S_IFMT` field. `russh-sftp`'s `is_regular()` only
/// tests whether the `S_IFREG` bit is set, which sockets (`S_IFSOCK`) and
/// symlinks (`S_IFLNK`) also contain.
fn is_regular_mode(mode: u32) -> bool {
    mode & 0o170000 == 0o100000
}

/// `permissions` liefert `russh-sftp` als rohen `st_mode`-Wert inkl.
/// Dateityp-Bits — `RemoteEntry::permissions` soll nur die reinen
/// Rechte-Bits tragen (s. dortiger Doc-Kommentar), daher hier maskiert.
fn remote_entry(name: String, path: String, metadata: &FileAttributes) -> RemoteEntry {
    RemoteEntry {
        name,
        path,
        is_dir: metadata.is_dir(),
        size: metadata.len(),
        permissions: metadata.permissions.unwrap_or(0) & 0o7777,
        modified: metadata.modified().ok().map(DateTime::<Utc>::from),
        uid: metadata.uid,
        gid: metadata.gid,
        owner: metadata.user.clone(),
        group: metadata.group.clone(),
        is_symlink: metadata.is_symlink(),
        is_regular_file: metadata.permissions.map(is_regular_mode),
        size_reported: metadata.size.is_some(),
    }
}

#[async_trait]
impl SftpSession for RusshSftpSession {
    async fn list_dir(&mut self, path: &str) -> Result<Vec<RemoteEntry>, SshError> {
        let entries = self
            .inner
            .read_dir(path)
            .await
            .map_err(|e| self.map_error(path, e))?;
        Ok(entries
            .map(|entry| {
                let metadata = entry.metadata();
                remote_entry(entry.file_name(), entry.path(), &metadata)
            })
            .collect())
    }

    async fn read_file(&mut self, path: &str) -> Result<Vec<u8>, SshError> {
        self.inner
            .read(path)
            .await
            .map_err(|e| self.map_error(path, e))
    }

    async fn read_file_capped(
        &mut self,
        path: &str,
        max_bytes: u64,
        progress: &mut (dyn FnMut(u64) + Send),
    ) -> Result<Vec<u8>, SshError> {
        // Issue #357: anders als `read_file` (`SftpSession::read` liest bis
        // zum Ende) hört dieser Pfad nach `max_bytes` auf, auch wenn die
        // Datei größer ist. Der Puffer wächst mit dem Gelesenen, nicht mit
        // der behaupteten Dateigröße.
        let file = self
            .inner
            .open(path)
            .await
            .map_err(|e| self.map_error(path, e))?;
        let mut reader = file.take(max_bytes);
        let mut out = Vec::new();
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            let n = reader
                .read(&mut chunk)
                .await
                .map_err(|e| self.map_io_error("Lesefehler", path, &e))?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&chunk[..n]);
            progress(out.len() as u64);
        }
        Ok(out)
    }

    async fn write_file(&mut self, path: &str, content: &[u8]) -> Result<(), SshError> {
        // Bewusst nicht `SftpSession::write()`: dessen Implementierung öffnet
        // nur mit `OpenFlags::WRITE` (kein `CREATE`) und scheitert deshalb
        // mit "No such file", sobald die Zieldatei noch nicht existiert —
        // für `write_file` (erstellt oder überschreibt, Spec 0020, Abschnitt
        // 3/4.2) das falsche Verhalten. `create()` (CREATE|TRUNCATE|WRITE)
        // deckt beide Fälle korrekt ab.
        let mut file = self
            .inner
            .create(path)
            .await
            .map_err(|e| self.map_error(path, e))?;
        file.write_all(content)
            .await
            .map_err(|e| self.map_io_error("Schreibfehler", path, &e))?;
        // `File::poll_write` reicht Schreibanfragen nur "fire-and-forget"
        // weiter (`write_nowait`) — erst `shutdown()`/`flush()` wartet auf
        // die ausstehenden Bestätigungen. Ohne diesen Aufruf liefe der
        // Handle in die `Drop`-Implementierung (`close_nowait`, Antwort
        // nicht abgewartet) — in der Praxis unauffällig, aber kein
        // garantiert abgeschlossener Schreibvorgang, bevor `write_file`
        // zurückkehrt.
        file.shutdown()
            .await
            .map_err(|e| self.map_io_error("Schreibfehler", path, &e))?;
        Ok(())
    }

    async fn read_file_chunked(
        &mut self,
        path: &str,
        chunk_size: usize,
        on_chunk: &mut (dyn for<'a> FnMut(&'a [u8]) -> ChunkControl + Send),
    ) -> Result<TransferEnd, SshError> {
        let mut file = self
            .inner
            .open(path)
            .await
            .map_err(|e| self.map_error(path, e))?;
        let mut buf = vec![0u8; chunk_size.max(1)];
        loop {
            let n = file
                .read(&mut buf)
                .await
                .map_err(|e| self.map_io_error("Lesefehler", path, &e))?;
            if n == 0 {
                return Ok(TransferEnd::Completed);
            }
            if on_chunk(&buf[..n]) == ChunkControl::Stop {
                return Ok(TransferEnd::Stopped);
            }
        }
    }

    async fn write_file_chunked(
        &mut self,
        path: &str,
        chunk_size: usize,
        next_chunk: &mut (dyn for<'a> FnMut(&'a mut [u8]) -> ChunkSource + Send),
    ) -> Result<TransferEnd, SshError> {
        // `create()` (CREATE|TRUNCATE|WRITE) wie in `write_file`.
        let mut file = self
            .inner
            .create(path)
            .await
            .map_err(|e| self.map_error(path, e))?;
        let mut buf = vec![0u8; chunk_size.max(1)];
        let end = loop {
            match next_chunk(&mut buf) {
                ChunkSource::Data(n) => file
                    .write_all(&buf[..n])
                    .await
                    .map_err(|e| self.map_io_error("Schreibfehler", path, &e))?,
                ChunkSource::Eof => break TransferEnd::Completed,
                ChunkSource::Stop => break TransferEnd::Stopped,
            }
        };
        // Wie in `write_file`: erst `shutdown()` wartet auf die ausstehenden
        // Bestätigungen.
        file.shutdown()
            .await
            .map_err(|e| self.map_io_error("Schreibfehler", path, &e))?;
        Ok(end)
    }

    async fn read_range(
        &mut self,
        path: &str,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>, SshError> {
        let mut file = self
            .inner
            .open(path)
            .await
            .map_err(|e| self.map_error(path, e))?;
        read_file_range(&mut file, offset, len)
            .await
            .map_err(|e| self.map_io_error("Lesefehler", path, &e))
    }

    async fn open_read(&mut self, path: &str) -> Result<Option<Box<dyn SftpReadHandle>>, SshError> {
        let file = self
            .inner
            .open(path)
            .await
            .map_err(|e| self.map_error(path, e))?;
        Ok(Some(Box::new(RusshReadHandle {
            file,
            path: path.to_string(),
            session: self.session.clone(),
        })))
    }

    async fn write_range(
        &mut self,
        path: &str,
        offset: u64,
        data: &[u8],
        truncate: bool,
    ) -> Result<(), SshError> {
        use tokio::io::AsyncSeekExt;
        let mut file = if truncate {
            self.inner.create(path).await
        } else {
            self.inner.open_with_flags(path, OpenFlags::WRITE).await
        }
        .map_err(|e| self.map_error(path, e))?;
        if !truncate {
            file.seek(std::io::SeekFrom::Start(offset))
                .await
                .map_err(|e| self.map_io_error("Schreibfehler", path, &e))?;
        }
        file.write_all(data)
            .await
            .map_err(|e| self.map_io_error("Schreibfehler", path, &e))?;
        file.shutdown()
            .await
            .map_err(|e| self.map_io_error("Schreibfehler", path, &e))?;
        Ok(())
    }

    async fn stat(&mut self, path: &str) -> Result<RemoteEntry, SshError> {
        let metadata = self
            .inner
            .metadata(path)
            .await
            .map_err(|e| self.map_error(path, e))?;
        let name = path.rsplit('/').next().unwrap_or(path).to_string();
        Ok(remote_entry(name, path.to_string(), &metadata))
    }

    async fn lstat(&mut self, path: &str) -> Result<RemoteEntry, SshError> {
        let metadata = self
            .inner
            .symlink_metadata(path)
            .await
            .map_err(|e| self.map_error(path, e))?;
        let name = path.rsplit('/').next().unwrap_or(path).to_string();
        Ok(remote_entry(name, path.to_string(), &metadata))
    }

    async fn read_link(&mut self, path: &str) -> Result<String, SshError> {
        self.inner
            .read_link(path)
            .await
            .map_err(|e| self.map_error(path, e))
    }

    /// Through OpenSSH's `expand-path@openssh.com`, which resolves links
    /// (`realpath(3)`). Plain `REALPATH` may only clean up the path text on
    /// other servers, so a server without the extension reports
    /// "unsupported" and callers check with `lstat` instead.
    async fn real_path(&mut self, path: &str) -> Result<String, SshError> {
        self.inner
            .expand_path(path)
            .await
            .map_err(|e| self.map_error(path, e))?
            .ok_or_else(|| SshError::ChannelError("real_path is not supported".into()))
    }

    /// The link-resolving form when the server has it, else plain `REALPATH`
    /// of `.` (OpenSSH before 8.7 has no `expand-path@openssh.com`).
    async fn home_path(&mut self) -> Result<String, SshError> {
        match self.real_path(".").await {
            Ok(home) => Ok(home),
            Err(_) => self
                .inner
                .canonicalize(".")
                .await
                .map_err(|e| self.map_error(".", e)),
        }
    }

    async fn remove(&mut self, path: &str) -> Result<(), SshError> {
        self.inner
            .remove_file(path)
            .await
            .map_err(|e| self.map_error(path, e))
    }

    async fn rename(&mut self, from: &str, to: &str) -> Result<(), SshError> {
        self.inner
            .rename(from, to)
            .await
            .map_err(|e| self.map_error(from, e))
    }

    async fn posix_rename(&mut self, from: &str, to: &str) -> Result<bool, SshError> {
        use crate::sftp_tap::TapError;
        if !self.tap.supports_posix_rename() {
            return Ok(false);
        }
        match self.tap.posix_rename(from, to).await {
            Ok((0, _)) => Ok(true),
            Ok((code, message)) => {
                let text = format!("{from} -> {to}: {message}");
                // 3 = SSH_FX_PERMISSION_DENIED
                if code == 3 {
                    Err(SshError::SftpPermissionDenied(text))
                } else {
                    Err(SshError::ChannelError(format!("SFTP-Fehler bei {text}")))
                }
            }
            Err(TapError::Timeout) => Err(SshError::Timeout),
            Err(TapError::Closed) => Err(self
                .session
                .closed_or_channel(format!("SFTP-Kanal bei '{from}' geschlossen"), true)),
        }
    }

    async fn create_dir(&mut self, path: &str) -> Result<(), SshError> {
        self.inner
            .create_dir(path)
            .await
            .map_err(|e| self.map_error(path, e))
    }

    async fn create_file_exclusive(&mut self, path: &str) -> Result<(), SshError> {
        let mut file = self.open_exclusive(path, FileAttributes::empty()).await?;
        let closed = file
            .shutdown()
            .await
            .map_err(|e| self.map_io_error("Schreibfehler", path, &e));
        // The open created the file, so it is ours; a failed close must not
        // leave behind an empty file the user was told was not created.
        remove_after_failed_close(closed, || self.remove(path)).await
    }

    async fn create_file_exclusive_writer(
        &mut self,
        path: &str,
    ) -> Result<Box<dyn ExclusiveFileWriter>, SshError> {
        let file = self.open_exclusive(path, FileAttributes::empty()).await?;
        Ok(Box::new(RusshExclusiveWriter {
            file,
            session: self.session.clone(),
            path: path.to_string(),
        }))
    }

    async fn create_private_file_writer(
        &mut self,
        path: &str,
    ) -> Result<Box<dyn ExclusiveFileWriter>, SshError> {
        let attributes = FileAttributes {
            permissions: Some(0o600),
            ..FileAttributes::empty()
        };
        let file = self.open_exclusive(path, attributes).await?;
        Ok(Box::new(RusshExclusiveWriter {
            file,
            session: self.session.clone(),
            path: path.to_string(),
        }))
    }

    async fn open_file_writer(
        &mut self,
        path: &str,
    ) -> Result<Box<dyn ExclusiveFileWriter>, SshError> {
        let file = self
            .inner
            .open_with_flags(path, OpenFlags::WRITE)
            .await
            .map_err(|e| map_open_error(path, e, self.session.is_closed()))?;
        Ok(Box::new(RusshExclusiveWriter {
            file,
            session: self.session.clone(),
            path: path.to_string(),
        }))
    }

    async fn remove_dir(&mut self, path: &str) -> Result<(), SshError> {
        self.inner
            .remove_dir(path)
            .await
            .map_err(|e| self.map_error(path, e))
    }

    async fn set_permissions(&mut self, path: &str, mode: u32) -> Result<(), SshError> {
        let attrs = FileAttributes {
            permissions: Some(mode),
            ..Default::default()
        };
        self.inner
            .set_metadata(path, attrs)
            .await
            .map_err(|e| self.map_error(path, e))
    }

    async fn set_owner(&mut self, path: &str, uid: u32, gid: u32) -> Result<(), SshError> {
        let attrs = FileAttributes {
            uid: Some(uid),
            gid: Some(gid),
            ..Default::default()
        };
        self.inner
            .set_metadata(path, attrs)
            .await
            .map_err(|e| self.map_error(path, e))
    }
}

/// Returns the close result; if closing a just-created file failed, removes
/// the file best-effort first. A failed removal never replaces the close error.
/// Only called after the exclusive open succeeded, so the file is ours.
async fn remove_after_failed_close<F, Fut>(
    closed: Result<(), SshError>,
    remove: F,
) -> Result<(), SshError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<(), SshError>>,
{
    if closed.is_err() {
        let _ = remove().await;
    }
    closed
}

#[cfg(test)]
mod tests_map_error;

#[cfg(test)]
mod close_cleanup_tests {
    //! Issue #1786: a failed close of a just-created exclusive file removes it.
    use std::sync::atomic::{AtomicUsize, Ordering};

    use ssh_manager_core::ssh::SshError;

    use super::remove_after_failed_close;

    #[tokio::test]
    async fn close_failure_removes_and_returns_close_error() {
        let removed = AtomicUsize::new(0);
        let r = remove_after_failed_close(Err(SshError::Timeout), || async {
            removed.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .await;
        assert!(matches!(r, Err(SshError::Timeout)));
        assert_eq!(removed.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn removal_failure_keeps_close_error() {
        let r = remove_after_failed_close(Err(SshError::Timeout), || async {
            Err(SshError::SftpPermissionDenied("x".into()))
        })
        .await;
        assert!(matches!(r, Err(SshError::Timeout)));
    }

    #[tokio::test]
    async fn successful_close_sends_no_remove() {
        let removed = AtomicUsize::new(0);
        let r = remove_after_failed_close(Ok(()), || async {
            removed.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .await;
        assert!(r.is_ok());
        assert_eq!(removed.load(Ordering::SeqCst), 0);
    }
}

#[cfg(test)]
mod tests_create_exclusive_cleanup;

#[cfg(test)]
mod regular_mode_tests {
    use super::*;

    /// Issue #1787: only `S_IFREG` is a regular file; a symlink, directory,
    /// socket, FIFO, block device and character device are not.
    #[test]
    fn test_is_regular_mode_checks_the_whole_type_field() {
        assert!(is_regular_mode(0o100644));
        assert!(!is_regular_mode(0o120777), "symlink");
        assert!(!is_regular_mode(0o040755), "directory");
        assert!(!is_regular_mode(0o140755), "socket");
        assert!(!is_regular_mode(0o010644), "fifo");
        assert!(!is_regular_mode(0o060644), "block device");
        assert!(!is_regular_mode(0o020644), "char device");
        assert!(!is_regular_mode(0o000644), "no type bits");
    }

    /// Issue #2032: a server that sends no size is not taken for an empty file.
    #[test]
    fn test_remote_entry_without_size_is_not_reported() {
        let mut attrs = FileAttributes::default();
        let entry = remote_entry("f".into(), "/f".into(), &attrs);
        assert!(!entry.size_reported);
        assert_eq!(entry.size, 0);
        attrs.size = Some(0);
        assert!(remote_entry("f".into(), "/f".into(), &attrs).size_reported);
    }

    /// Issue #1787: without permissions the type stays unknown.
    #[test]
    fn test_remote_entry_without_permissions_has_no_file_type() {
        let mut attrs = FileAttributes::default();
        assert_eq!(
            remote_entry("f".into(), "/f".into(), &attrs).is_regular_file,
            None
        );
        attrs.permissions = Some(0o140644);
        assert_eq!(
            remote_entry("f".into(), "/f".into(), &attrs).is_regular_file,
            Some(false)
        );
        attrs.permissions = Some(0o100644);
        assert_eq!(
            remote_entry("f".into(), "/f".into(), &attrs).is_regular_file,
            Some(true)
        );
    }
}
