use async_trait::async_trait;
use tokio::sync::{oneshot, watch};

use super::error::SshError;
use super::types::{CommandOutput, ExecOutcome, ExecOutputSink, PtySize, RemoteEntry};

/// Issue #1191: why the sudo password path of
/// [`SshTransport::open_sftp_via_exec_with_sudo_password`] failed. No variant
/// carries the password.
#[derive(Debug)]
pub enum SudoPromptError {
    /// The prompt marker did not arrive as the whole last line of stderr in
    /// time (sudo did not ask).
    NoPrompt,
    /// The marker arrived a second time: sudo rejected the password.
    WrongPassword,
    /// sudo reported that the command is not allowed (first stderr line).
    NotAllowed(String),
    Failed(SshError),
}

/// Offene Verbindung zu einem SSH-Server (Spec 0005, Abschnitt 1/4). Exec-
/// und interaktiver Modus laufen über **denselben** Transport (SSH-
/// Multiplexing über Channels), nicht über separate Neuverbindungen.
///
/// `async fn` über `async-trait`, damit der Trait weiterhin als
/// `Box<dyn SshTransport>` nutzbar bleibt (native `async fn` in Traits ist,
/// Stand der in diesem Workspace verwendeten Rust-Version, nicht
/// dyn-kompatibel) — dasselbe Muster wie `ProfileStore` in `core::profiles`
/// (Spec 0003/0004).
#[async_trait]
pub trait SshTransport: Send + Sync {
    /// Runs `command` in an exec channel and returns its collected output.
    async fn execute(&mut self, command: &str) -> Result<CommandOutput, SshError>;
    /// Wie [`execute`](Self::execute), schreibt aber `stdin` in den
    /// Exec-Channel, bevor auf die Antwort gewartet wird (Spec 0018:
    /// `sudo -S`-Passworteingabe ohne TTY). Default-Implementierung
    /// ignoriert `stdin` und delegiert unverändert an `execute` — bestehende
    /// Implementierungen/Mocks (Tests) bleiben dadurch ohne Anpassung
    /// lauffähig; nur `RusshTransport` überschreibt sie echt.
    async fn execute_with_stdin(
        &mut self,
        command: &str,
        stdin: &[u8],
    ) -> Result<CommandOutput, SshError> {
        let _ = stdin;
        self.execute(command).await
    }
    /// Wie [`execute`](Self::execute), aber abbrechbar (Spec 0027): löst
    /// `cancel`, während das Kommando noch läuft (z. B. `journalctl -f`,
    /// das nie von selbst endet), schließt die Implementierung den
    /// Exec-Kanal aktiv und liefert die bis dahin gesammelte Ausgabe mit
    /// `cancelled: true` zurück, statt weiter zu warten. Default-
    /// Implementierung ignoriert `cancel` und delegiert unverändert an
    /// `execute` — bestehende Implementierungen/Mocks (Tests) bleiben ohne
    /// Anpassung lauffähig; `RusshTransport` und `LocalTransport` überschreiben
    /// sie (ebenso `execute_with_stdin_cancellable`).
    async fn execute_cancellable(
        &mut self,
        command: &str,
        _cancel: oneshot::Receiver<()>,
    ) -> Result<ExecOutcome, SshError> {
        Ok(ExecOutcome {
            output: self.execute(command).await?,
            cancelled: false,
            sudo_password_written: None,
        })
    }
    /// Wie [`execute_with_stdin`](Self::execute_with_stdin), aber abbrechbar
    /// — s. [`execute_cancellable`](Self::execute_cancellable)-Doc-
    /// Kommentar, hier für den `sudo -S`-Stdin-Pfad (Spec 0018).
    async fn execute_with_stdin_cancellable(
        &mut self,
        command: &str,
        stdin: &[u8],
        _cancel: oneshot::Receiver<()>,
    ) -> Result<ExecOutcome, SshError> {
        Ok(ExecOutcome {
            output: self.execute_with_stdin(command, stdin).await?,
            cancelled: false,
            sudo_password_written: None,
        })
    }
    /// Like [`execute_cancellable`](Self::execute_cancellable) /
    /// [`execute_with_stdin_cancellable`](Self::execute_with_stdin_cancellable)
    /// (chosen by `stdin`), but additionally sends every output chunk to
    /// `sink` while the command runs (issue #325, live output in the chat).
    /// The returned [`ExecOutcome`] is identical to the one of the
    /// non-streaming method: the stream is display-only.
    ///
    /// Default: no live chunks, delegates unchanged — existing
    /// implementations and test mocks keep working; `RusshTransport` and
    /// `LocalTransport` override it.
    async fn execute_streaming(
        &mut self,
        command: &str,
        stdin: Option<&[u8]>,
        cancel: oneshot::Receiver<()>,
        sink: ExecOutputSink,
    ) -> Result<ExecOutcome, SshError> {
        drop(sink);
        match stdin {
            Some(stdin) => {
                self.execute_with_stdin_cancellable(command, stdin, cancel)
                    .await
            }
            None => self.execute_cancellable(command, cancel).await,
        }
    }
    /// Issue #328: split form of [`execute_streaming`](Self::execute_streaming).
    /// Opens the exec channel (and writes `stdin`) while the caller holds the
    /// transport, and returns a [`RunningExec`] that no longer needs the
    /// transport: the caller can release its lock while the command runs, so
    /// file browser, terminal and disconnect of the same session are not
    /// blocked. `Ok(None)` (default) means "not supported, use
    /// `execute_streaming`"; `RusshTransport` and `LocalTransport` override it.
    async fn start_exec(
        &mut self,
        command: &str,
        stdin: Option<&[u8]>,
    ) -> Result<Option<Box<dyn RunningExec>>, SshError> {
        let _ = (command, stdin);
        Ok(None)
    }
    /// Spec 0018, Abschnitt 5: like [`start_exec`](Self::start_exec) for a
    /// command of the form `sudo -S -p '<marker>' -v && printf '%s\n'
    /// '<done>' && sudo -n …`. While the command runs, the transport writes
    /// `password` plus `\n` exactly once, and only when `marker` is the whole
    /// last line of stderr (it starts the output or a line and nothing follows
    /// it; a shell echoing or tracing the command line prints it after other
    /// text) before anything came on stdout (the done marker is the first
    /// stdout); stdin is closed right after it. If stdout comes first, the
    /// command ends, or such a marker does not arrive in time, stdin is closed
    /// with nothing written. `Ok(None)` (default): not supported; the caller
    /// then runs the command with stdin closed at once and never hands the
    /// password over.
    async fn start_exec_with_sudo_password(
        &mut self,
        command: &str,
        marker: &str,
        password: &secrecy::SecretString,
    ) -> Result<Option<Box<dyn RunningExec>>, SshError> {
        let _ = (command, marker, password);
        Ok(None)
    }
    /// Issue #2329: [`start_exec`](Self::start_exec) /
    /// [`start_exec_with_sudo_password`](Self::start_exec_with_sudo_password)
    /// (`sudo` = marker and password) for a command whose caller must tell
    /// "did not run" from "may have run". A transport that can tell makes two
    /// cases an error instead of the quiet result: a refusal of the exec
    /// request after output, and a run whose message stream ends without the
    /// server closing the channel. The default is the plain start, so every
    /// other caller keeps its behaviour.
    async fn start_exec_elevated(
        &mut self,
        command: &str,
        sudo: Option<(&str, &secrecy::SecretString)>,
    ) -> Result<Option<Box<dyn RunningExec>>, SshError> {
        match sudo {
            Some((marker, password)) => {
                self.start_exec_with_sudo_password(command, marker, password)
                    .await
            }
            None => self.start_exec(command, None).await,
        }
    }
    /// Opens an interactive shell with a PTY of the given size.
    async fn open_shell(&mut self, size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError>;
    /// The shell this transport runs commands with, if the transport fixes
    /// it (the local pseudo-server). `None` (default): the account's shell
    /// on the server, which the session determines with
    /// [`SHELL_PROBE`](super::SHELL_PROBE).
    fn command_shell(&self) -> Option<super::CommandShell> {
        None
    }
    /// The shell this transport runs commands with: [`Self::command_shell`],
    /// else the result of the fixed [`SHELL_PROBE`](super::SHELL_PROBE), which
    /// does not pass the filter, and when that printed an empty name,
    /// [`FISH_PROBE`](super::FISH_PROBE) (fish has no `$0`). A failed probe counts
    /// as a shell the filter does not follow.
    async fn probe_command_shell(&mut self) -> super::CommandShell {
        if let Some(shell) = self.command_shell() {
            return shell;
        }
        let output = match self.execute(super::SHELL_PROBE).await {
            Ok(output) => output,
            Err(err) => {
                tracing::debug!(error = %err, "shell probe failed");
                return super::CommandShell::Other;
            }
        };
        let first = super::CommandShell::from_probe(&output);
        if first != super::CommandShell::Other || !super::CommandShell::needs_fish_probe(&output) {
            return first;
        }
        match self.execute(super::FISH_PROBE).await {
            Ok(output) => super::CommandShell::from_fish_probe(&output),
            Err(err) => {
                tracing::debug!(error = %err, "fish probe failed");
                super::CommandShell::Other
            }
        }
    }
    /// Öffnet eine SFTP-Session als weiteren Subsystem-Channel derselben
    /// Verbindung (Spec 0020, Abschnitt 3) — kein zweiter Verbindungsaufbau,
    /// keine erneute Auth/Host-Key-Prüfung. Default-Implementierung liefert
    /// einen Fehler (analog zu `execute_with_stdin`s Default): bestehende
    /// `SshTransport`-Mocks/-Stubs in Tests, die keinen Dateizugriff prüfen,
    /// müssen dafür nicht angepasst werden — nur `RusshTransport` und
    /// gezielte SFTP-Test-Doubles überschreiben sie echt.
    async fn open_sftp(&mut self) -> Result<Box<dyn SftpSession>, SshError> {
        Err(SshError::ChannelError(
            "SFTP wird von diesem Transport nicht unterstützt".to_string(),
        ))
    }
    /// Spec 0067, Teil A: SFTP über einen Exec-Kanal statt über das
    /// `sftp`-Subsystem — `command` startet einen SFTP-Server (z. B. `sudo
    /// -n /usr/lib/openssh/sftp-server`), dessen stdin/stdout das
    /// SFTP-Protokoll trägt. Ein zweiter, eigener Kanal neben
    /// [`open_sftp`](Self::open_sftp). Der Transport kennt kein sudo — das
    /// Kommando baut `crate::ssh::elevated`. Default: nicht unterstützt
    /// (u. a. der lokale Pseudo-Server).
    async fn open_sftp_via_exec(
        &mut self,
        command: &str,
    ) -> Result<Box<dyn SftpSession>, SshError> {
        let _ = command;
        Err(SshError::ChannelError(
            "Erhöhter Dateizugriff wird von diesem Transport nicht unterstützt".to_string(),
        ))
    }
    /// Issue #1191: like [`open_sftp_via_exec`](Self::open_sftp_via_exec) for
    /// `sudo -S -k -p '<marker>' …`. The transport reads stderr until
    /// `marker` is its whole last line (never after other text on a line, as
    /// in an echoed or traced command line) and only then writes `password`
    /// plus `\n` to the channel, exactly once; if that does not happen in time the
    /// channel is closed without a single password byte written. Default:
    /// not supported.
    async fn open_sftp_via_exec_with_sudo_password(
        &mut self,
        command: &str,
        marker: &str,
        password: &secrecy::SecretString,
    ) -> Result<Box<dyn SftpSession>, SudoPromptError> {
        let _ = (command, marker, password);
        Err(SudoPromptError::Failed(SshError::ChannelError(
            "Erhöhter Dateizugriff wird von diesem Transport nicht unterstützt".to_string(),
        )))
    }
    /// Closes the connection.
    async fn disconnect(&mut self) -> Result<(), SshError>;

    /// Testhook (Spec 0043, Fund A; Spec 0044 für den lokalen Pseudo-
    /// Server): erlaubt es Tests, den Exec-Output-Cap (Default
    /// `ssh_transport`s `MAX_STREAM_OUTPUT_BYTES`, 2 MB) auf einen kleinen
    /// Wert zu setzen, ohne wirklich Megabyte-Nutzlasten erzeugen zu
    /// müssen. Kein Nutzer-Bedienknopf (Spec 0043, Abschnitt 7: eine
    /// interne Konstante mit klarer Benennung reicht) — Default-
    /// Implementierung ist ein No-op, bestehende `SshTransport`-Mocks
    /// brauchen dafür keine Anpassung; `RusshTransport` UND
    /// `LocalTransport` überschreiben sie echt (beide auf denselben
    /// Default nach oben geklemmt, s. jeweiliger `set_max_output_bytes`-
    /// Kommentar).
    fn set_max_output_bytes(&mut self, _limit: usize) {}

    /// Issue #881: where this transport starts its own background tasks
    /// (SFTP tap pumps). The application passes the session scope, so
    /// closing the session cancels them. Default: no-op (mocks start none).
    fn set_task_spawner(&mut self, _spawner: super::TaskSpawner) {}

    /// Issue #353: a watch that turns to `Some` once the connection is
    /// gone (keepalive timeout, server disconnect, stream error, local
    /// close). Lets the application notice a dead connection without an
    /// open terminal. Default: `None` (the transport cannot tell).
    fn connection_loss_watch(&self) -> Option<ConnectionLossWatch> {
        None
    }
}

/// Issue #353: why a connection ended; `reason` is user-facing text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionLoss {
    pub reason: Option<String>,
}

/// Receiver side of [`SshTransport::connection_loss_watch`].
pub type ConnectionLossWatch = watch::Receiver<Option<ConnectionLoss>>;

/// A started exec channel that runs independently of the transport it was
/// opened from (issue #328, see [`SshTransport::start_exec`]).
#[async_trait]
pub trait RunningExec: Send {
    /// Waits for the command to end (or for `cancel`), forwarding output
    /// chunks to `sink`; same result semantics as
    /// [`SshTransport::execute_streaming`].
    async fn run(
        self: Box<Self>,
        cancel: oneshot::Receiver<()>,
        sink: ExecOutputSink,
    ) -> Result<ExecOutcome, SshError>;
}

/// Issue #622: Antwort des Aufrufers auf ein gelesenes Stück.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkControl {
    Continue,
    Stop,
}

/// Issue #622: Was ein Upload-Aufrufer für das nächste Stück liefert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkSource {
    /// Die ersten `n` Bytes des Puffers sind das nächste Stück.
    Data(usize),
    /// Quelle zu Ende.
    Eof,
    /// Abbruch gewünscht (Nutzer oder Widerruf).
    Stop,
}

/// Issue #622: wie ein chunked Transfer endete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferEnd {
    Completed,
    Stopped,
}

/// Dateizugriff über SFTP (Spec 0020, Abschnitt 3) — läuft, wie
/// [`SshTransport::execute`], **nicht** über die Filter-Engine; Kontrolle
/// über SFTP-initiierte Datei-Operationen ist Sache der aufrufenden Ebene
/// (`crate::filter`/App-Kernschleife bilden `ReadRemoteFile`/
/// `WriteRemoteFile` dafür auf Pseudokommandos ab, s. Spec 0020, Abschnitt
/// 4), nicht dieses Traits.
///
/// `Send` (nicht zusätzlich `Sync`): eine SFTP-Session wird pro
/// Server-Session lazy geöffnet und danach exklusiv unter demselben Lock
/// wie `SshTransport` selbst gehalten (nie aus zwei Tasks gleichzeitig
/// angesprochen) — kein `Sync`-Bedarf, anders als `SshTransport` selbst
/// (das als `Arc<Mutex<..>>` zwischen Kommando-Ausführung und Terminal-Aktor
/// geteilt wird).
///
/// **Keine Default-Rümpfe in diesem Trait** (Spec 0085, A1.1): Der erhöhte
/// Dateibrowser-Kanal wird über einen Wrapper benutzt, der vor **jeder
/// einzelnen** Operation prüft, ob der erhöhte Modus noch gilt
/// (`app_shell::commands::elevation::BrowserSftp`). Dass jede Operation dort
/// einzeln auftaucht und einzeln geprüft wird, erzwingt der Compiler — aber
/// nur, solange jede Methode hier **ohne** Rumpf deklariert ist. Eine Methode
/// mit Default-Rumpf (wie sie `SshTransport` oben durchaus hat) käme beim
/// Wrapper ohne Eintrag durch; niemand müsste ihn beim Ergänzen noch ansehen.
/// Die Prüfung selbst wäre damit nicht umgangen (ein Default-Rumpf erreicht
/// den inneren Kanal nicht, er kann nur andere — geprüfte — Trait-Methoden
/// aufrufen), aber das Geländer wäre weg. Wer hier eine Methode ergänzt,
/// deklariert sie also ohne Rumpf und trägt sie beim Wrapper nach.
///
/// Ausnahmen mit Default-Rumpf, alle bewusst: [`SftpSession::read_link`] und
/// [`SftpSession::real_path`] (melden „nicht unterstützt“ als `Err`),
/// [`SftpSession::home_path`] und [`SftpSession::resolve_link_target`]
/// (fragen `real_path`), [`SftpSession::runs_elevated`]
/// (`false`) und [`SftpSession::open_read`] (`Ok(None)`, Issue #1790). Keiner
/// dieser Rümpfe erreicht den inneren Kanal. Der Wrapper delegiert `read_link`,
/// `real_path` und `resolve_link_target` und behält `open_read` bewusst auf dem Standard, sodass
/// Aufrufer auf geprüfte Lesezugriffe per Pfad zurückfallen (ADR 0175).
#[async_trait]
pub trait SftpSession: Send {
    /// Lists the entries of the directory `path`.
    async fn list_dir(&mut self, path: &str) -> Result<Vec<RemoteEntry>, SshError>;
    /// Reads the whole file at `path`.
    async fn read_file(&mut self, path: &str) -> Result<Vec<u8>, SshError>;
    /// Wie `read_file`, liest aber **höchstens** `max_bytes` Bytes und hört
    /// dann auf (Issue #357): der Speicher hält nie mehr als `max_bytes`,
    /// auch wenn die Datei viel größer ist oder ihre Größe unbekannt war.
    /// Wer „größer als N" erkennen will, übergibt `N + 1` und prüft die
    /// Länge des Ergebnisses. `progress` bekommt nach jedem gelesenen Stück
    /// die bisher gelesene Byte-Zahl. Abbrechen heißt, den Aufruf fallen zu
    /// lassen (Drop des Futures).
    async fn read_file_capped(
        &mut self,
        path: &str,
        max_bytes: u64,
        progress: &mut (dyn FnMut(u64) + Send),
    ) -> Result<Vec<u8>, SshError>;
    /// Writes `content` to the file at `path`.
    async fn write_file(&mut self, path: &str, content: &[u8]) -> Result<(), SshError>;
    /// Issue #622: liest `path` in Stücken von höchstens `chunk_size` Bytes
    /// und übergibt jedes an `on_chunk`; der Speicher hält nie mehr als ein
    /// Stück. Antwortet `on_chunk` mit [`ChunkControl::Stop`], endet das Lesen
    /// sofort mit `Ok(`[`TransferEnd::Stopped`]`)` — vor dem nächsten Stück.
    async fn read_file_chunked(
        &mut self,
        path: &str,
        chunk_size: usize,
        on_chunk: &mut (dyn for<'a> FnMut(&'a [u8]) -> ChunkControl + Send),
    ) -> Result<TransferEnd, SshError>;
    /// Issue #622: Gegenstück zu [`Self::read_file_chunked`] — legt `path` an
    /// (bzw. überschreibt es) und schreibt, was `next_chunk` liefert. Der
    /// Aufrufer bekommt einen Puffer der Größe `chunk_size` und meldet, wie
    /// viele Bytes davon gültig sind ([`ChunkSource`]). Bei
    /// [`ChunkSource::Stop`] bleibt die bis dahin geschriebene Datei stehen
    /// (der Aufrufer räumt sie auf) und das Ergebnis ist
    /// `Ok(`[`TransferEnd::Stopped`]`)`.
    async fn write_file_chunked(
        &mut self,
        path: &str,
        chunk_size: usize,
        next_chunk: &mut (dyn for<'a> FnMut(&'a mut [u8]) -> ChunkSource + Send),
    ) -> Result<TransferEnd, SshError>;
    /// Issue #921: reads up to `len` bytes of `path` starting at `offset`
    /// (one SFTP open/read/close). An empty result means end of file. Lets a
    /// caller release the session's SFTP lock between two chunks of a long
    /// download instead of holding it for the whole transfer.
    async fn read_range(
        &mut self,
        path: &str,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>, SshError>;
    /// Issue #921: writes `data` to `path` at `offset`, opening the file by
    /// name for this one call. With `truncate` the file is created or emptied
    /// first; without it the existing file is opened as is. Nothing keeps two
    /// calls on the same file: the upload does not use it but writes every
    /// part through one handle ([`Self::create_file_exclusive_writer`],
    /// [`Self::create_private_file_writer`] or [`Self::open_file_writer`],
    /// issues #2270 and #2275).
    async fn write_range(
        &mut self,
        path: &str,
        offset: u64,
        data: &[u8],
        truncate: bool,
    ) -> Result<(), SshError>;
    /// Issue #1790: opens `path` for reading and keeps it open, so every
    /// range read through the returned handle comes from one and the same
    /// file even when the path is replaced meanwhile. `Ok(None)` (the
    /// default) means the session cannot do that; callers then fall back to
    /// per-path [`Self::read_range`] and their own checks.
    async fn open_read(
        &mut self,
        _path: &str,
    ) -> Result<Option<Box<dyn SftpReadHandle>>, SshError> {
        Ok(None)
    }
    /// Returns the metadata of `path`, following a symlink at the target.
    async fn stat(&mut self, path: &str) -> Result<RemoteEntry, SshError>;
    /// Wie `stat`, folgt aber KEINEM Symlink am Zielpfad selbst (SFTP
    /// `LSTAT`) — meldet für einen Symlink dessen eigenen Typ (`is_dir ==
    /// false`, unabhängig davon, worauf er zeigt). Spec 0054, Teil 3: die
    /// Grundlage dafür, dass rekursives Löschen/chmod nie versehentlich in
    /// ein Symlink-Ziel außerhalb des sichtbaren Baums hinein traversiert
    /// (s. `app_logic::sftp_ops`, `delete_recursive`/`chmod_recursive`, die den
    /// Wurzelpfad damit statt mit `stat` prüfen).
    async fn lstat(&mut self, path: &str) -> Result<RemoteEntry, SshError>;
    /// Issue #1291: target string of the symbolic link at `path` (SFTP
    /// `READLINK`), exactly as stored. The default reports "unsupported" so
    /// fakes need no change; callers treat any error as "target unknown".
    async fn read_link(&mut self, _path: &str) -> Result<String, SshError> {
        Err(SshError::ChannelError("read_link is not supported".into()))
    }
    /// Canonical absolute form of `path` with every symbolic link resolved.
    /// An implementation answers only where the server is known to resolve
    /// links (plain SFTP `REALPATH` need not); the default reports
    /// "unsupported", and callers then check the path with `lstat` instead.
    async fn real_path(&mut self, _path: &str) -> Result<String, SshError> {
        Err(SshError::ChannelError("real_path is not supported".into()))
    }
    /// The file the symbolic link at `path` leads to, as a canonical path
    /// (issue #2275). The default is [`SftpSession::real_path`]; an `Err`
    /// means the target cannot be determined, and then nothing is uploaded.
    async fn resolve_link_target(&mut self, path: &str) -> Result<String, SshError> {
        self.real_path(path).await
    }
    /// Absolute path of the folder a relative path starts in (the home
    /// folder). The default asks [`SftpSession::real_path`]; an implementation
    /// may fall back to plain SFTP `REALPATH` of `.`, which a server without
    /// the link-resolving extension answers too and which is enough here: the
    /// caller verifies the folders above the result itself.
    async fn home_path(&mut self) -> Result<String, SshError> {
        self.real_path(".").await
    }
    /// `true` for the session of the elevated channel. Recursive operations
    /// pin the folders above their root there (Spec 0054, part 3); the
    /// default is the normal channel.
    fn runs_elevated(&self) -> bool {
        false
    }
    /// Removes the file (or symlink) at `path`; directories go through
    /// [`remove_dir`](Self::remove_dir).
    async fn remove(&mut self, path: &str) -> Result<(), SshError>;
    /// Renames `from` to `to`.
    async fn rename(&mut self, from: &str, to: &str) -> Result<(), SshError>;
    /// Issue #625: benennt `from` atomar nach `to` um und **ersetzt** dabei
    /// ein vorhandenes Ziel (`posix-rename@openssh.com`). `Ok(true)`: der
    /// Server hat es ausgeführt. `Ok(false)`: der Server bietet die
    /// Erweiterung nicht an — es wurde **nichts** gesendet, der Aufrufer
    /// weicht auf „Ziel entfernen, dann `rename`" aus.
    async fn posix_rename(&mut self, from: &str, to: &str) -> Result<bool, SshError>;
    /// Creates the directory `path`.
    async fn create_dir(&mut self, path: &str) -> Result<(), SshError>;
    /// Legt eine **leere** Datei an und überschreibt nie etwas (Issue #570):
    /// SFTP `OPEN` mit CREATE|EXCL, ein vorhandener Name (Datei, Ordner,
    /// Symlink) scheitert atomar mit [`SshError::SftpAlreadyExists`].
    async fn create_file_exclusive(&mut self, path: &str) -> Result<(), SshError>;
    /// Like [`create_file_exclusive`](Self::create_file_exclusive), but keeps
    /// the handle of the new file open and returns it as a writer. Writes go
    /// through that handle, never through a second open by name, so nothing
    /// that replaces the name afterwards (a symlink) can redirect them
    /// (issue #1785). A failing create (existing name of any kind) returns
    /// the same errors as `create_file_exclusive` and creates nothing.
    /// Here and in [`open_file_writer`](Self::open_file_writer), a refusal
    /// the server answered with is one of the errors of
    /// [`SshError::is_refused_open`], and a failure before the request was sent
    /// is one of [`SshError::is_unsent_open`].
    async fn create_file_exclusive_writer(
        &mut self,
        path: &str,
    ) -> Result<Box<dyn ExclusiveFileWriter>, SshError>;
    /// Like [`create_file_exclusive_writer`](Self::create_file_exclusive_writer),
    /// but the new file is readable and writable by its owner only from the
    /// moment it exists (issue #2275: the temporary file that later replaces
    /// an upload's target).
    async fn create_private_file_writer(
        &mut self,
        path: &str,
    ) -> Result<Box<dyn ExclusiveFileWriter>, SshError>;
    /// Opens the existing file at `path` for writing and keeps the handle
    /// open: SFTP `OPEN` with WRITE only, so nothing is created or emptied by
    /// the open. Used by an upload that writes into the existing file (issue
    /// #2275): the caller checks the handle, then calls
    /// [`ExclusiveFileWriter::truncate`].
    async fn open_file_writer(
        &mut self,
        path: &str,
    ) -> Result<Box<dyn ExclusiveFileWriter>, SshError>;
    /// Renames `from`, a regular file, to `to` only if nothing is at `to`. The
    /// default is [`SftpSession::rename`], which SFTP defines that way; an
    /// implementation whose `rename` replaces overrides it.
    async fn rename_new(&mut self, from: &str, to: &str) -> Result<(), SshError> {
        self.rename(from, to).await
    }
    /// Löscht ein **leeres** Verzeichnis (SFTP `RMDIR`) — Gegenstück zu
    /// `remove()`, das nur auf Dateien wirkt (Spec 0054, Teil 3: rekursives
    /// Ordner-Löschen im Aufrufer baut darauf auf, indem zuerst alle
    /// Dateien und tiefer liegenden Verzeichnisse entfernt werden, bevor
    /// `remove_dir` von unten nach oben aufgerufen wird).
    async fn remove_dir(&mut self, path: &str) -> Result<(), SshError>;
    /// Setzt die reinen Unix-Rechte-Bits (`0o755`-Stil, wie
    /// `RemoteEntry::permissions`) — Spec 0054, Teil 3 (chmod). Ändert
    /// bewusst nur die Rechte, nicht Eigentümer/Gruppe/Zeitstempel (SFTP
    /// `SETSTAT` könnte das, aber der chmod-Dialog braucht nur dieses eine
    /// Feld).
    async fn set_permissions(&mut self, path: &str, mode: u32) -> Result<(), SshError>;
    /// Sets owner and group by numeric id (issue #654, chown): SFTP `SETSTAT`
    /// with uid and gid, which the protocol only accepts as a pair. The
    /// caller resolves names and fills in the side it does not change. The
    /// server decides whether the change is allowed.
    async fn set_owner(&mut self, path: &str, uid: u32, gid: u32) -> Result<(), SshError>;
}

/// What [`ExclusiveFileWriter::attributes`] reports; `None` for what the
/// server or the operating system does not report.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpenFileAttributes {
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    /// Permission bits without the file type (`0o7777`).
    pub permissions: Option<u32>,
}

/// Handle of a file opened by [`SftpSession::create_file_exclusive_writer`]
/// (issue #1785), [`SftpSession::open_file_writer`] (issue #2270) or
/// [`SftpSession::create_private_file_writer`] (issue #2275).
#[async_trait]
pub trait ExclusiveFileWriter: Send {
    /// Writes `data` at `offset` through the open handle.
    async fn write(&mut self, offset: u64, data: &[u8]) -> Result<(), SshError>;
    /// Owner, group and permission bits of the open file (SFTP `FSTAT`).
    async fn attributes(&mut self) -> Result<OpenFileAttributes, SshError>;
    /// Sets owner and group through the open handle, never by name.
    async fn set_owner(&mut self, uid: u32, gid: u32) -> Result<(), SshError>;
    /// Sets the permission bits through the open handle, never by name.
    async fn set_permissions(&mut self, mode: u32) -> Result<(), SshError>;
    /// Empties the file through the open handle.
    async fn truncate(&mut self) -> Result<(), SshError>;
    /// Flushes and closes the handle. Dropping the writer without `finish`
    /// leaves the file as written so far.
    async fn finish(self: Box<Self>) -> Result<(), SshError>;
}

/// Issue #1790: a file opened for reading that stays open across calls (see
/// [`SftpSession::open_read`]). Owns its server-side handle, so the session
/// stays usable for other calls while it is held; dropping it closes the
/// file.
#[async_trait]
pub trait SftpReadHandle: Send {
    /// Reads up to `len` bytes at `offset` from the open file. An empty
    /// result means end of file.
    async fn read_range(&mut self, offset: u64, len: usize) -> Result<Vec<u8>, SshError>;
    /// Attributes of the open file itself (SFTP `FSTAT`), not of whatever
    /// the path names now.
    async fn fstat(&mut self) -> Result<RemoteEntry, SshError>;
}

/// Offene PTY-Shell für den interaktiven Modus (Terminal-Tab, xterm.js im
/// Frontend), Spec 0005 Abschnitt 1/4 — läuft bewusst **nicht** durch die
/// Filter-Engine (Spec 0002), da hier der Nutzer direkt selbst tippt.
#[async_trait]
pub trait InteractiveShell: Send {
    /// Sends `data` to the shell's input.
    async fn write(&mut self, data: &[u8]) -> Result<(), SshError>;
    /// Blockiert, bis Daten verfügbar sind oder EOF erreicht wird.
    async fn read(&mut self) -> Result<Vec<u8>, SshError>;
    /// Changes the PTY size to `size`.
    async fn resize(&mut self, size: PtySize) -> Result<(), SshError>;
}
