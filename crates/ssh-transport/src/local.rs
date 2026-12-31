//! Lokaler Pseudo-Server (Spec 0032): `LocalTransport`/`LocalShell`
//! implementieren `SshTransport`/`InteractiveShell` über direkte lokale
//! Prozessausführung statt über das SSH-Protokoll — kein `russh`, keine
//! Verbindung, kein Host-Key. `LocalFileSession` (s. `crate::local_sftp`)
//! implementiert `SftpSession` entsprechend über das lokale Dateisystem.
//!
//! Architektur-Vorteil (Spec 0032, Abschnitt 2): weil die Kernschleife,
//! die Filter-Engine und alles andere ausschließlich gegen die Traits aus
//! `ssh_manager_core::ssh` programmiert sind, braucht keine dieser
//! Komponenten irgendeine Änderung, um auch mit diesem lokalen Transport zu
//! funktionieren.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex as StdMutex};

use async_trait::async_trait;
use portable_pty::{native_pty_system, CommandBuilder, PtySize as PortablePtySize};
use tokio::io::AsyncReadExt;
use tokio::process::{Child, ChildStderr, ChildStdout, Command};
use tokio::sync::oneshot;

use ssh_manager_core::ssh::{
    CommandOutput, CommandShell, ExecOutcome, ExecOutputSink, InteractiveShell, PtySize,
    RunningExec, SftpSession, SshError, SshTransport,
};

use crate::exec::{CappedOutput, MAX_STREAM_OUTPUT_BYTES};
use crate::local_sftp::{user_home_dir, LocalFileSession};

fn io_err(context: &str, err: std::io::Error) -> SshError {
    SshError::ChannelError(format!("{context}: {err}"))
}

/// `sh -c <command>` (Unix) / `cmd /S /C "<command>"` (Windows) — dieselbe
/// Semantik wie ein SSH-`exec`-Channel, der ebenfalls das Kommando
/// unverändert an die Login-Shell des Zielsystems übergibt (Spec 0032,
/// Abschnitt 2). Unter Windows geht die Kommandozeile per `raw_arg` an
/// `cmd.exe`: `Command::arg` würde ein `"` im Kommando nach den Regeln der
/// MS-C-Runtime als `\"` kodieren, die `cmd.exe` nicht kennt. Mit `/S` entfernt
/// `cmd.exe` genau das äußere Anführungszeichenpaar und lässt den Rest
/// unverändert.
fn shell_command(command: &str) -> Command {
    #[cfg(unix)]
    {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(command);
        cmd
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = Command::new("cmd");
        cmd.as_std_mut()
            .raw_arg("/S /C")
            .raw_arg(format!("\"{command}\""));
        cmd
    }
}

/// The shell of [`shell_command`]: `sh` reads commands as the filter does,
/// `cmd.exe` does not.
fn local_command_shell(unix: bool) -> CommandShell {
    if unix {
        CommandShell::Posix
    } else {
        CommandShell::Other
    }
}

/// Whether `path` is an existing directory (following symlinks, like
/// `Path::is_dir`), checked without blocking the async runtime (issue #23).
/// Any error (missing path, no permission, …) counts as "not a directory".
async fn is_existing_dir(path: &Path) -> bool {
    tokio::fs::metadata(path)
        .await
        .map(|meta| meta.is_dir())
        .unwrap_or(false)
}

/// Issue #324: wie lange ein abgebrochenes Kommando nach dem sanften
/// Abbruch (`SIGINT` an die Prozessgruppe) noch Zeit bekommt, sich selbst zu
/// beenden und letzte Ausgabe zu schreiben, bevor die Gruppe hart beendet
/// wird. Deutlich unter der 2-Sekunden-Zusage aus issue #324.
const CANCEL_GRACE: std::time::Duration = std::time::Duration::from_millis(500);

/// Die beiden Ausgabe-Pipes eines lokalen Kindprozesses samt Lesezustand.
struct ChildPipes {
    stdout: ChildStdout,
    stderr: ChildStderr,
    stdout_open: bool,
    stderr_open: bool,
    buf_out: [u8; 8192],
    buf_err: [u8; 8192],
}

impl ChildPipes {
    fn new(stdout: ChildStdout, stderr: ChildStderr) -> Self {
        Self {
            stdout,
            stderr,
            stdout_open: true,
            stderr_open: true,
            buf_out: [0u8; 8192],
            buf_err: [0u8; 8192],
        }
    }

    fn any_open(&self) -> bool {
        self.stdout_open || self.stderr_open
    }

    /// Liest den nächsten Block von der Pipe, die zuerst Daten (oder EOF)
    /// liefert, in `capped`. Nur aufrufen, solange [`any_open`](Self::any_open)
    /// gilt. Abbruchsicher: wird das Future verworfen, geht nichts verloren.
    /// Ein Lesefehler schließt die betroffene Pipe und wird zurückgegeben.
    async fn read_next(&mut self, capped: &mut CappedOutput) -> std::io::Result<()> {
        tokio::select! {
            res = self.stdout.read(&mut self.buf_out), if self.stdout_open => {
                match res {
                    Ok(0) => self.stdout_open = false,
                    Ok(n) => capped.push_stdout(&self.buf_out[..n]),
                    Err(e) => { self.stdout_open = false; return Err(e); }
                }
            }
            res = self.stderr.read(&mut self.buf_err), if self.stderr_open => {
                match res {
                    Ok(0) => self.stderr_open = false,
                    Ok(n) => capped.push_stderr(&self.buf_err[..n]),
                    Err(e) => { self.stderr_open = false; return Err(e); }
                }
            }
        }
        Ok(())
    }
}

/// Sends `signal` to the process group `pgid`.
#[cfg(unix)]
#[expect(unsafe_code, reason = "libc::killpg")]
fn killpg_group(pgid: libc::pid_t, signal: libc::c_int) {
    // SAFETY: `killpg` has no memory preconditions; `pgid` is the group of
    // our own child process, which has not been reaped yet (see callers).
    unsafe {
        libc::killpg(pgid, signal);
    }
}

/// Issue #324 (Spec 0027): beendet ein abgebrochenes lokales Kommando samt
/// allen Prozessen, die es gestartet hat, und sammelt bis dahin noch
/// geschriebene Ausgabe ein (unter demselben Cap, Spec 0044).
///
/// Unix: das Kommando läuft in einer eigenen Prozessgruppe (pgid = `pid`).
/// Erst `SIGINT` an die Gruppe (wie `Ctrl+C`), dann höchstens
/// [`CANCEL_GRACE`] lang weiterlesen, bis alle Pipes geschlossen sind, dann
/// in jedem Fall `SIGKILL` an die Gruppe — auch für Glieder, die `SIGINT`
/// ignorieren (z. B. Hintergrundprozesse einer nicht-interaktiven Shell).
/// Der Kindprozess wird erst danach eingesammelt (`wait`): bis dahin hält er
/// als Zombie die Gruppen-ID belegt, `killpg` kann also keine fremde Gruppe
/// treffen. Ein Prozess, der die Gruppe selbst verlässt (`setsid`), wird
/// nicht erreicht.
///
/// Windows: `taskkill /T /F` beendet den Prozessbaum ab `cmd.exe`.
async fn terminate_tree(
    child: &mut Child,
    pid: Option<u32>,
    pipes: &mut ChildPipes,
    capped: &mut CappedOutput,
) {
    #[cfg(unix)]
    let group = pid
        .and_then(|p| libc::pid_t::try_from(p).ok())
        .filter(|p| *p > 0);
    #[cfg(unix)]
    if let Some(pgid) = group {
        killpg_group(pgid, libc::SIGINT);
    }
    #[cfg(windows)]
    if let Some(pid) = pid {
        taskkill_tree(pid).await;
    }

    let _ = tokio::time::timeout(CANCEL_GRACE, async {
        while pipes.any_open() && !capped.cap_reached() {
            let _ = pipes.read_next(capped).await;
        }
    })
    .await;

    #[cfg(unix)]
    if let Some(pgid) = group {
        killpg_group(pgid, libc::SIGKILL);
    }
    // Rückfallebene (keine Gruppe/kein `taskkill`): zumindest den direkten
    // Kindprozess beenden. Für einen schon beendeten Prozess wirkungslos.
    let _ = child.start_kill();
    let _ = child.wait().await;
}

/// Windows: `taskkill /T /F` beendet den Prozessbaum ab `pid`.
#[cfg(windows)]
async fn taskkill_tree(pid: u32) {
    let taskkill = std::env::var_os("SystemRoot")
        .map(|root| PathBuf::from(root).join("System32").join("taskkill.exe"))
        .unwrap_or_else(|| PathBuf::from("taskkill"));
    let _ = Command::new(taskkill)
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

/// Issue #345 (Spec 0044): beendet nach Erreichen des Output-Caps (oder
/// einem Lese-Fehler) sofort das ganze Kommando, ohne Schonfrist — die
/// weitere Ausgabe wird ohnehin verworfen. Unix: `SIGKILL` an die
/// Prozessgruppe, Windows: Prozessbaum per `taskkill`. Rückfallebene: der
/// direkte Kindprozess. Wie bei [`terminate_tree`] muss das *vor* dem
/// Einsammeln (`wait`) des Kindprozesses geschehen, damit die Gruppen-ID
/// nicht von einem fremden Prozess wiederverwendet sein kann.
async fn kill_tree_now(child: &mut Child, pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pgid) = pid
        .and_then(|p| libc::pid_t::try_from(p).ok())
        .filter(|p| *p > 0)
    {
        killpg_group(pgid, libc::SIGKILL);
    }
    #[cfg(windows)]
    if let Some(pid) = pid {
        taskkill_tree(pid).await;
    }
    #[cfg(not(any(unix, windows)))]
    let _ = pid;
    let _ = child.start_kill();
}

/// Standard-Shell des Nutzers für den interaktiven Modus (Spec 0032,
/// Abschnitt 2): `$SHELL` unter Unix (Fallback `/bin/sh`, falls die
/// Umgebungsvariable fehlt — z. B. in einer minimalen Prozessumgebung),
/// `powershell.exe` unter Windows (moderner Standard, im Gegensatz zu
/// `cmd.exe` für `execute()` oben — dort bewusst `cmd /S /C` als kleinster
/// gemeinsamer Nenner für ein einzelnes Kommando, hier PowerShell als
/// interaktive Shell, näher an dem, was ein Windows-Nutzer heute meist tatsächlich nutzt).
fn default_shell_command() -> CommandBuilder {
    #[cfg(unix)]
    {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
        CommandBuilder::new(shell)
    }
    #[cfg(windows)]
    {
        CommandBuilder::new("powershell.exe")
    }
}

/// Kein Verbindungszustand nötig (Spec 0032, Abschnitt 2) — jeder
/// Methodenaufruf startet unabhängig einen neuen lokalen Prozess.
#[derive(Clone)]
pub struct LocalTransport {
    /// Output-Cap für `execute()` (Spec 0044, dieselbe Mechanik/derselbe
    /// Default wie `RusshTransport::max_output_bytes`, Spec 0043 Fund A).
    /// Als Feld statt festem Konstantenzugriff, damit Tests einen
    /// kleineren Wert setzen können (über `SshTransport::
    /// set_max_output_bytes`), ohne echte Mehrbyte-Nutzlasten erzeugen zu
    /// müssen.
    max_output_bytes: usize,
    /// User's home directory (issue #10): working directory of `execute()`
    /// and base for relative paths of the `LocalFileSession` from
    /// `open_sftp()` — the counterpart of the login home a real SSH server
    /// runs exec channels and SFTP in. `None` if it cannot be determined;
    /// both then use the process cwd.
    home: Option<PathBuf>,
}

impl LocalTransport {
    pub fn new() -> Self {
        Self::with_home(user_home_dir())
    }

    /// Explicit home directory — for tests, so they need not mutate the
    /// process environment (`HOME`/`USERPROFILE`) in parallel test runs.
    pub(crate) fn with_home(home: Option<PathBuf>) -> Self {
        Self {
            max_output_bytes: MAX_STREAM_OUTPUT_BYTES,
            home,
        }
    }

    /// Gemeinsamer Kern aller Ausführungswege (`execute`, `execute_cancellable`,
    /// `execute_streaming`, `execute_with_stdin_cancellable`, `RunningLocalExec`).
    /// `cancel = None`: nicht abbrechbar; `sink`: optionaler Empfänger, der die
    /// Ausgabe zusätzlich stückweise erhält.
    async fn run(
        &self,
        command: &str,
        cancel: Option<oneshot::Receiver<()>>,
        sink: Option<ExecOutputSink>,
    ) -> Result<ExecOutcome, SshError> {
        let mut cmd = shell_command(command);
        // Issue #10: run in the home directory like an SSH exec channel
        // does (ADR 0059 assumes a home cwd). Only the working directory
        // changes, the command string is untouched. A home that is not an
        // existing directory would make every spawn fail, so it falls back
        // to the process cwd instead of breaking the session.
        // Issue #23: checked via `tokio::fs` so a slow (e.g. network-mounted)
        // home does not block a runtime worker thread; re-checked on every
        // call, so a home that appears or disappears mid-session is handled.
        if let Some(home) = self.home.as_deref() {
            if is_existing_dir(home).await {
                cmd.current_dir(home);
            }
        }
        cmd
            // `Command::spawn()` erbt `stdin` vom Elternprozess — ein Kommando, das auf
            // Eingabe wartet (`cat`, `read x`), würde
            // sonst unbegrenzt blockieren (auch ein Abbruch beendet es erst
            // über `terminate_tree`). Ein Nullstream lässt solche Kommandos
            // sofort mit einem Fehler bzw. EOF enden.
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Issue #324: eigene Prozessgruppe (pgid = pid des `sh`), damit ein
        // Abbruch die ganze Pipeline samt Subshells erreicht, nicht nur den
        // direkten Kindprozess (s. `terminate_tree`).
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd
            .spawn()
            .map_err(|e| io_err("lokale Ausführung fehlgeschlagen", e))?;
        // Vor dem ersten `wait()` gelesen: danach liefert `id()` `None`.
        let pid = child.id();
        let stdout = child
            .stdout
            .take()
            .expect("stdout wurde als Stdio::piped() angefordert");
        let stderr = child
            .stderr
            .take()
            .expect("stderr wurde als Stdio::piped() angefordert");

        let mut capped = CappedOutput::with_limit_and_sink(self.max_output_bytes, sink);
        let mut pipes = ChildPipes::new(stdout, stderr);
        // Ein echter Lese-Fehler auf der Pipe ist NICHT dasselbe wie ein
        // reguläres EOF (`Ok(0)`) — beide gleich zu behandeln ließe eine unvollständige Ausgabe unmarkiert (weder
        // `truncated` noch `Err`) als vollständig/erfolgreich erscheinen, ein sauberer, sichtbarer Abbruch (Spec 0043 §1) sähe
        // dann aus wie ein stiller Erfolg. Der Fehler wird gemerkt und nach
        // der Schleife propagiert, statt den Stream einfach als beendet zu
        // behandeln.
        let mut io_error: Option<std::io::Error> = None;

        // Issue #324: löst nur bei einem tatsächlich gesendeten Abbruch aus.
        // Ein ohne Senden gedroppter Sender (kein Abbruch angefordert) oder
        // `cancel = None` bleiben für immer offen — das Kommando läuft dann
        // regulär zu Ende.
        let cancel_requested = async move {
            if let Some(rx) = cancel {
                if rx.await.is_ok() {
                    return;
                }
            }
            std::future::pending::<()>().await
        };
        tokio::pin!(cancel_requested);
        let mut cancelled = false;

        while pipes.any_open() && !capped.cap_reached() {
            tokio::select! {
                res = pipes.read_next(&mut capped) => {
                    if let Err(e) = res {
                        io_error.get_or_insert(e);
                    }
                }
                _ = &mut cancel_requested => {
                    cancelled = true;
                    break;
                }
            }
        }

        // Issue #324: a command may close or redirect its own
        // stdout/stderr and keep running; the cancel must then still be
        // honoured while waiting for the exit.
        let mut early_status = None;
        if !cancelled && !capped.cap_reached() && io_error.is_none() {
            tokio::select! {
                res = child.wait() => early_status = Some(res),
                _ = &mut cancel_requested => cancelled = true,
            }
        }

        // Spec 0027 / issue #324: Abbruch, solange das Kommando noch läuft
        // (Ausgabe-Pipes offen oder Warten auf den Exit). Ein Abbruch, der
        // erst danach eintrifft (Kommando bereits fertig), wird oben nicht
        // mehr abgefragt und hat keine Wirkung — das reguläre Ergebnis gilt
        // (Spec 0027, §3.5).
        if cancelled {
            terminate_tree(&mut child, pid, &mut pipes, &mut capped).await;
            let truncated = capped.truncated();
            let (stdout, stderr) = capped.into_parts();
            return Ok(ExecOutcome {
                output: CommandOutput {
                    stdout,
                    stderr,
                    // Wie im SSH-Pfad: kein regulärer Exit-Code nach Abbruch.
                    exit_code: None,
                    truncated,
                },
                cancelled: true,
                sudo_password_written: None,
            });
        }

        // Cap gegriffen, bevor der Prozess von selbst beendet war (oder ein
        // Lese-Fehler zwingt zum Abbruch): Rest der Ausgabe verwerfen und
        // das ganze Kommando beenden (Prozessgruppe/-baum, Issue #345),
        // nicht nur die `sh`. Eingesammelt wird erst danach.
        if capped.cap_reached() || io_error.is_some() {
            kill_tree_now(&mut child, pid).await;
        }
        if let Some(e) = io_error {
            let _ = child.wait().await;
            return Err(io_err("Lesefehler bei lokaler Kommando-Ausgabe", e));
        }
        let status = match early_status {
            Some(res) => res,
            None => child.wait().await,
        }
        .map_err(|e| io_err("Warten auf lokalen Prozess fehlgeschlagen", e))?;

        let truncated = capped.truncated();
        let (stdout, stderr) = capped.into_parts();
        let output = CommandOutput {
            stdout,
            stderr,
            // A run stopped at the cap has no trustworthy exit code (as on
            // the remote path, which keeps a status received before the
            // cap): on Unix this is `None` if the kill ended the shell, or
            // the status the shell had exited with before; on Windows it can
            // be the kill's code. `truncated` marks the result as incomplete.
            exit_code: status.code(),
            truncated,
        };
        Ok(ExecOutcome {
            output,
            cancelled: false,
            sudo_password_written: None,
        })
    }
}

/// Issue #328: a local command that runs without the transport lock.
struct RunningLocalExec {
    transport: LocalTransport,
    command: String,
}

#[async_trait]
impl RunningExec for RunningLocalExec {
    async fn run(
        self: Box<Self>,
        cancel: oneshot::Receiver<()>,
        sink: ExecOutputSink,
    ) -> Result<ExecOutcome, SshError> {
        Box::pin(self.transport.run(&self.command, Some(cancel), Some(sink))).await
    }
}

impl Default for LocalTransport {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl SshTransport for LocalTransport {
    /// Streamt `stdout`/`stderr` des lokalen Kindprozesses inkrementell
    /// (Spec 0044) — dasselbe Muster wie `RusshTransport::execute`
    /// (Spec 0043, Fund A), nur über rohe Pipes statt `ChannelMsg`s, deshalb
    /// über den geteilten [`CappedOutput`]-Kern statt [`crate::exec::
    /// ExecAccumulator`] (der an `ChannelMsg` gebunden ist). Sobald der Cap
    /// greift, wird nicht weiter gelesen und der Kindprozess beendet — der
    /// Rest seiner Ausgabe wird verworfen, das Ergebnis als `truncated`
    /// markiert.
    async fn execute(&mut self, command: &str) -> Result<CommandOutput, SshError> {
        Ok(Box::pin(self.run(command, None, None)).await?.output)
    }

    fn command_shell(&self) -> Option<CommandShell> {
        Some(local_command_shell(cfg!(unix)))
    }

    /// Issue #325: same process handling as `execute_cancellable`, every kept
    /// chunk is additionally forwarded to `sink`. `stdin` is ignored like in
    /// the other local variants (`Stdio::null()`).
    async fn execute_streaming(
        &mut self,
        command: &str,
        _stdin: Option<&[u8]>,
        cancel: oneshot::Receiver<()>,
        sink: ExecOutputSink,
    ) -> Result<ExecOutcome, SshError> {
        Box::pin(self.run(command, Some(cancel), Some(sink))).await
    }

    /// Issue #328: nothing is held between start and run, so the running
    /// command takes a copy of the (stateless) settings and the caller's
    /// lock can be released right away.
    async fn start_exec(
        &mut self,
        command: &str,
        _stdin: Option<&[u8]>,
    ) -> Result<Option<Box<dyn RunningExec>>, SshError> {
        Ok(Some(Box::new(RunningLocalExec {
            transport: self.clone(),
            command: command.to_string(),
        })))
    }

    fn set_max_output_bytes(&mut self, limit: usize) {
        // s. `RusshTransport::set_max_output_bytes`-Kommentar: nach oben geklemmt, damit dieser Testhook den Cap
        // nur verschärfen (verkleinern), nie über den sicheren Default
        // hinaus lockern kann.
        self.max_output_bytes = limit.min(MAX_STREAM_OUTPUT_BYTES);
    }

    // `execute_with_stdin`: bewusst auf dem Trait-Default (delegiert an
    // `execute`, ignoriert `stdin`) — `sudo -S`-Stdin-Zufuhr ist für den
    // lokalen Pseudo-Server nicht relevant (kein hinterlegtes
    // Sudo-Passwort möglich, s. die Konstruktion von `LocalTransport` in
    // `app-shell`, `commands/connect/transport.rs`),
    // `stdin` bleibt immer `Stdio::null()`.

    /// Spec 0027 / issue #324: abbrechbar wie der SSH-Pfad. Bei Abbruch wird
    /// die ganze Prozessgruppe des Kommandos beendet (s. [`terminate_tree`])
    /// und die bis dahin gesammelte Ausgabe mit `cancelled: true`
    /// zurückgegeben.
    async fn execute_cancellable(
        &mut self,
        command: &str,
        cancel: oneshot::Receiver<()>,
    ) -> Result<ExecOutcome, SshError> {
        Box::pin(self.run(command, Some(cancel), None)).await
    }

    /// Wie [`execute_cancellable`](Self::execute_cancellable); `stdin` wird
    /// wie bei `execute_with_stdin` ignoriert (`Stdio::null()` bleibt).
    async fn execute_with_stdin_cancellable(
        &mut self,
        command: &str,
        _stdin: &[u8],
        cancel: oneshot::Receiver<()>,
    ) -> Result<ExecOutcome, SshError> {
        Box::pin(self.run(command, Some(cancel), None)).await
    }

    async fn open_shell(&mut self, size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PortablePtySize {
                rows: size.rows,
                cols: size.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| {
                SshError::ChannelError(format!("lokales PTY konnte nicht geöffnet werden: {e}"))
            })?;

        let child = pair
            .slave
            .spawn_command(default_shell_command())
            .map_err(|e| {
                SshError::ChannelError(format!("lokale Shell konnte nicht gestartet werden: {e}"))
            })?;
        // Das Slave-Ende gehört ab hier ausschließlich dem Kindprozess —
        // im Elternprozess offen gehalten, würde ein `read()` auf dem
        // Master nie ein EOF sehen, selbst nachdem die Shell beendet ist.
        drop(pair.slave);

        let writer = pair
            .master
            .take_writer()
            .map_err(|e| SshError::ChannelError(format!("PTY-Writer nicht verfügbar: {e}")))?;
        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| SshError::ChannelError(format!("PTY-Reader nicht verfügbar: {e}")))?;

        Ok(Box::new(LocalShell {
            master: pair.master,
            writer: Arc::new(StdMutex::new(writer)),
            reader: Arc::new(StdMutex::new(reader)),
            child: Some(child),
        }))
    }

    async fn open_sftp(&mut self) -> Result<Box<dyn SftpSession>, SshError> {
        Ok(Box::new(LocalFileSession::with_home(self.home.clone())))
    }

    async fn disconnect(&mut self) -> Result<(), SshError> {
        Ok(())
    }
}

/// PTY-Shell für den interaktiven Modus des lokalen Pseudo-Servers.
///
/// `portable-pty`s Lese-/Schreib-Handles sind Standard-`std::io`
/// (blockierend, echte OS-Datei-Deskriptoren) — jeder Aufruf läuft daher
/// über `spawn_blocking`, statt den Tokio-Executor mit einem blockierenden
/// Syscall zu belegen. Die Handles selbst liegen hinter `Arc<StdMutex<_>>`
/// statt direkt in `self`, damit sie in die `'static`-Closure von
/// `spawn_blocking` verschoben (und danach wieder freigegeben) werden
/// können, ohne den ganzen `LocalShell` zu bewegen.
pub(crate) struct LocalShell {
    master: Box<dyn portable_pty::MasterPty + Send>,
    writer: Arc<StdMutex<Box<dyn Write + Send>>>,
    reader: Arc<StdMutex<Box<dyn Read + Send>>>,
    /// Killed on drop: the reader of a pending read keeps the PTY open, so
    /// closing the master alone would leave the shell running (issue #2241).
    child: Option<Box<dyn portable_pty::Child + Send + Sync>>,
}

impl Drop for LocalShell {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        // `kill` polls for a moment before it forces, so not on the executor.
        std::thread::spawn(move || {
            if let Err(err) = child.kill() {
                tracing::debug!(error = %err, "ending the local shell failed");
            }
            if let Err(err) = child.wait() {
                tracing::debug!(error = %err, "reaping the local shell failed");
            }
        });
    }
}

#[async_trait]
impl InteractiveShell for LocalShell {
    async fn write(&mut self, data: &[u8]) -> Result<(), SshError> {
        let writer = self.writer.clone();
        let data = data.to_vec();
        tokio::task::spawn_blocking(move || {
            let mut guard = ssh_manager_core::sync::lock_tolerating_poison(&writer);
            guard.write_all(&data).and_then(|()| guard.flush())
        })
        .await
        .map_err(|e| SshError::ChannelError(format!("PTY-Schreib-Task abgebrochen: {e}")))?
        .map_err(|e| io_err("PTY-Schreibfehler", e))
    }

    /// Blockiert, bis Daten verfügbar sind oder EOF erreicht wird — wie von
    /// `InteractiveShell::read` gefordert. Ein `Ok(0)` vom zugrunde
    /// liegenden `Read` (EOF, z. B. weil die Shell beendet wurde) wird als
    /// leerer `Vec` zurückgegeben, exakt wie bei `RusshShell::read` bei
    /// `ChannelMsg::Eof`/`Close`.
    async fn read(&mut self) -> Result<Vec<u8>, SshError> {
        let reader = self.reader.clone();
        tokio::task::spawn_blocking(move || {
            let mut buf = [0u8; 8192];
            let mut guard = ssh_manager_core::sync::lock_tolerating_poison(&reader);
            match guard.read(&mut buf) {
                Ok(0) => Ok(Vec::new()),
                Ok(n) => Ok(buf[..n].to_vec()),
                Err(e) => Err(e),
            }
        })
        .await
        .map_err(|e| SshError::ChannelError(format!("PTY-Lese-Task abgebrochen: {e}")))?
        .map_err(|e| io_err("PTY-Lesefehler", e))
    }

    async fn resize(&mut self, size: PtySize) -> Result<(), SshError> {
        self.master
            .resize(PortablePtySize {
                rows: size.rows,
                cols: size.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| SshError::ChannelError(format!("PTY-Größenänderung fehlgeschlagen: {e}")))
    }
}

#[cfg(test)]
mod tests;
