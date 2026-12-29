use std::future::Future;
use std::sync::Arc;

use async_trait::async_trait;
use russh::client::Handle;
use russh::ChannelMsg;
use tokio::sync::oneshot;

use ssh_manager_core::ssh::{
    CommandOutput, ExecOutcome, ExecOutputSink, InteractiveShell, PtySize, RunningExec,
    SftpSession, SshError, SshTransport, SudoPromptError,
};

use crate::error::map_session_russh_error;
use crate::exec::ExecAccumulator;
use crate::handler::ClientHandler;
use crate::request_reply::{
    require_accepted, require_accepted_or, wait_for_request_reply, EarlyOutput, ReplayChannel,
    RequestReply, REQUEST_EXEC, REQUEST_PTY, REQUEST_REPLY_TIMEOUT, REQUEST_SHELL,
};
use crate::sftp::{
    map_sftp_init_error, map_sftp_subsystem_init_error, RusshSftpSession, SessionProbe,
};
use crate::shell::RusshShell;
use crate::sudo_prompt::{FeedStep, PasswordFeed};

/// Spec 0067: Antwortfrist für den SFTP-Handshake über einen Exec-Kanal —
/// ein von sudo abgelehnter Start meldet sich so nach wenigen Sekunden.
const EXEC_SFTP_HANDSHAKE_TIMEOUT_SECS: u64 = 5;
/// Issue #1191: how long to wait for the sudo prompt marker.
const SUDO_PROMPT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);
/// Issue #1846: backstop for the whole `open_sftp` (subsystem reply and
/// handshake together). The caller bounds the open by its own remaining time;
/// this only keeps a caller without a bound from waiting forever.
const SFTP_OPEN_BACKSTOP: std::time::Duration = std::time::Duration::from_secs(15);
/// Äußere Obergrenze als Sicherheitsnetz, falls der Handshake selbst hängt.
const EXEC_SFTP_INIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// `russh`-gestützte Implementierung von `SshTransport` (Spec 0005,
/// Abschnitt 4).
pub struct RusshTransport {
    /// In einem `Arc`, damit jede geöffnete SFTP-Sitzung über einen
    /// [`SessionProbe`] (nur ein `Weak`-Verweis) abfragen kann, ob diese
    /// SSH-Sitzung beendet ist (Issue #155) — der Transport bleibt der
    /// einzige Besitzer.
    pub(crate) handle: Arc<Handle<ClientHandler>>,
    /// Handles der Zwischen-Hops (alles außer dem letzten aus
    /// `ConnectionTarget::hops`, s. `crate::connect`). Werden selbst nie
    /// mehr direkt benutzt, müssen aber für die Lebensdauer dieses
    /// Transports am Leben gehalten werden — sonst bricht der darüber
    /// laufende `direct-tcpip`-Tunnel zum eigentlichen Ziel zusammen, wenn
    /// ein Zwischen-`Handle` gedroppt wird. Führendes `_`, damit Clippy
    /// dieses "nur am Leben halten"-Feld nicht als totes Feld anmahnt.
    pub(crate) _intermediate_hops: Vec<Handle<ClientHandler>>,
    /// Output-Cap für `execute*()` (Spec 0043, Fund A) — Default
    /// `exec::MAX_STREAM_OUTPUT_BYTES`, s. `crate::connect`. Als Feld statt
    /// festem Konstantenzugriff, damit Tests einen kleineren Wert setzen
    /// können, ohne echte 2-MB-Nutzlasten durch den in-process-Testserver
    /// schicken zu müssen (analog zu `FilterEngine::with_max_command_length`).
    pub(crate) max_output_bytes: usize,
    /// Issue #353: set when any hop's session ends.
    pub(crate) loss: ssh_manager_core::ssh::ConnectionLossWatch,
    /// Issue #881: where the SFTP tap pumps run (the session scope). `None`
    /// until the application sets it; see `sftp_tap::tap`.
    pub(crate) spawner: Option<ssh_manager_core::ssh::TaskSpawner>,
}

/// Treibt `channel.wait()`, bis der Channel schließt — akkumuliert dabei
/// **während** des Streamings (Spec 0043, Fund A): sobald
/// [`ExecAccumulator::cap_reached`] `true` liefert, wird nicht mehr auf
/// weitere Nachrichten gewartet, der Channel wird stattdessen sauber
/// geschlossen. So kann ein feindlicher/fehlerhafter Server (z. B. `yes
/// AAAA | head -c 5G`) den Prozessspeicher nicht über das konfigurierte
/// Limit hinaus belegen; die `ChannelMsg`s werden nicht erst vollständig
/// gesammelt.
async fn drain_channel(
    channel: ReplayChannel,
    max_output_bytes: usize,
) -> Result<CommandOutput, SshError> {
    drain_channel_cancellable(
        channel,
        std::future::pending::<()>(),
        max_output_bytes,
        None,
        None,
    )
    .await
    .map(|outcome| outcome.output)
}

/// [`drain_channel`] with a `cancel`. Bricht früh ab, sobald `cancel` auflöst
/// (Spec 0027) — für ein Kommando, das nie von selbst endet (`journalctl
/// -f`, `tail -f`, …). Liefert die bis dahin gesammelte Ausgabe mit
/// `cancelled: true` zurück statt weiter auf das reguläre Kanal-Ende zu
/// warten.
///
/// Best-effort-Abbruch in zwei Schritten: zuerst ein SSH-Channel-
/// Signal-Request (`Sig::INT`, RFC 4254 Abschnitt 6.9) — vom Server
/// **optional** unterstützt, OpenSSH liefert ihn beim Exec-Channel aber
/// üblicherweise an die Prozessgruppe des gestarteten Kommandos, ganz ohne
/// PTY. Danach in jedem Fall `eof()`/`close()`: selbst wenn der
/// Signal-Request ignoriert wurde, beendet das zuverlässig unser lokales
/// Warten, und die meisten CLI-Werkzeuge beenden sich zeitnah selbst,
/// sobald ihr nächster Schreibversuch auf die geschlossene Pipe mit
/// `SIGPIPE`/`EPIPE` fehlschlägt. Kein Schritt hiervon ist ein garantiertes
/// Töten des Remote-Prozesses (s. Spec 0027, Abschnitt 3).
async fn drain_channel_cancellable(
    channel: ReplayChannel,
    cancel: impl Future<Output = impl Sized> + Unpin,
    max_output_bytes: usize,
    sink: Option<ExecOutputSink>,
    feed: Option<PasswordFeed>,
) -> Result<ExecOutcome, SshError> {
    drain_channel_ending(channel, cancel, max_output_bytes, sink, feed)
        .await
        .map(|(outcome, _)| outcome)
}

/// How a drained channel ended.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DrainEnd {
    /// The server closed the channel (`Close`).
    Closed,
    /// The message stream ended without a `Close`, e.g. the session went away.
    StreamEnded,
    /// Cancelled, or stopped at the output cap (the result is marked truncated).
    Stopped,
}

/// The one drain loop, [`drain_channel_cancellable`] plus how the channel
/// ended; [`drain_channel`] calls it with a never-resolving `cancel`.
async fn drain_channel_ending(
    mut channel: ReplayChannel,
    mut cancel: impl Future<Output = impl Sized> + Unpin,
    max_output_bytes: usize,
    sink: Option<ExecOutputSink>,
    mut feed: Option<PasswordFeed>,
) -> Result<(ExecOutcome, DrainEnd), SshError> {
    let end;
    // Issue #2023: `Some(wrote)` only for a command with a password feed.
    let mut written = feed.is_some().then_some(false);
    let mut acc = ExecAccumulator::with_limit_and_sink(max_output_bytes, sink);
    loop {
        if acc.cap_reached() {
            let _ = channel.eof().await;
            let _ = channel.close().await;
            end = DrainEnd::Stopped;
            break;
        }
        let prompt_deadline = feed.as_ref().map(|f| f.deadline);
        tokio::select! {
            // Cancel first: after it nothing more is written, also not a sudo
            // password whose prompt is already waiting (issue #2337).
            biased;
            _ = &mut cancel => {
                let _ = channel.signal(russh::Sig::INT).await;
                let _ = channel.eof().await;
                let _ = channel.close().await;
                return Ok((
                    ExecOutcome {
                        output: acc.into_output(),
                        cancelled: true,
                        sudo_password_written: written,
                    },
                    DrainEnd::Stopped,
                ));
            }
            // Spec 0018: no prompt in time, so sudo did not ask.
            () = sleep_until_or_never(prompt_deadline), if feed.is_some() => {
                feed = None;
                let _ = channel.eof().await;
            }
            msg = channel.wait() => {
                if let (Some(pending), Some(msg)) = (feed.as_mut(), msg.as_ref()) {
                    match pending.step(msg) {
                        FeedStep::Wait => {}
                        FeedStep::Write => {
                            if let Some(pending) = feed.take() {
                                written =
                                    Some(channel.data_bytes(pending.into_line()).await.is_ok());
                            }
                            let _ = channel.eof().await;
                        }
                        FeedStep::CloseStdin => {
                            feed = None;
                            let _ = channel.eof().await;
                        }
                    }
                }
                match msg {
                    None => {
                        end = DrainEnd::StreamEnded;
                        break;
                    }
                    Some(msg) => {
                        let is_close = matches!(msg, ChannelMsg::Close);
                        acc.push(msg);
                        if is_close {
                            end = DrainEnd::Closed;
                            break;
                        }
                    }
                }
            }
        }
    }
    Ok((
        ExecOutcome {
            output: acc.into_output(),
            cancelled: false,
            sudo_password_written: written,
        },
        end,
    ))
}

async fn sleep_until_or_never(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

fn exec_refused_error() -> SshError {
    SshError::ExecUnavailable(
        "Der Server hat die Befehlsausführung abgelehnt (The server refused the exec request)"
            .to_string(),
    )
}

/// An error from opening the channel or queueing the exec request. A refused
/// channel open (e.g. `MaxSessions`) proves that no command ran; it keeps the
/// text and code of a channel error but is its own variant
/// ([`SshError::ExecChannelRefused`]). Every other error keeps its usual
/// session mapping (a request that cannot be queued because the session is
/// gone is a channel error, a lost connection a closed session).
fn map_not_started_error(e: russh::Error) -> SshError {
    match e {
        russh::Error::ChannelOpenFailure(_) => SshError::ExecChannelRefused(e.to_string()),
        other => map_session_russh_error(other),
    }
}

/// Issue #328: an exec channel that outlives the transport lock.
struct RunningRusshExec {
    channel: ReplayChannel,
    max_output_bytes: usize,
    /// Spec 0018: the stored sudo password, until it is written or dropped.
    feed: Option<PasswordFeed>,
    /// Issue #2329: a stream that ends without the server's `Close` is an
    /// error (only the elevated recursive command asks for it; the output of
    /// every other caller is kept as it arrived).
    require_close: bool,
}

#[async_trait]
impl RunningExec for RunningRusshExec {
    async fn run(
        self: Box<Self>,
        cancel: oneshot::Receiver<()>,
        sink: ExecOutputSink,
    ) -> Result<ExecOutcome, SshError> {
        let require_close = self.require_close;
        let (outcome, end) = drain_channel_ending(
            self.channel,
            cancel,
            self.max_output_bytes,
            Some(sink),
            self.feed,
        )
        .await?;
        // The elevated recursive change is complete only when the server
        // closed the channel: a stream that ends without it (session gone)
        // may have cut off output after the exit status, which the caller
        // would read as "the command never ran".
        if require_close && end == DrainEnd::StreamEnded {
            return Err(SshError::SessionClosed(
                "Verbindung vor dem Schließen des Kanals beendet (connection ended before the server closed the channel)"
                    .to_string(),
            ));
        }
        Ok(outcome)
    }
}

#[async_trait]
impl SshTransport for RusshTransport {
    fn connection_loss_watch(&self) -> Option<ssh_manager_core::ssh::ConnectionLossWatch> {
        Some(self.loss.clone())
    }

    async fn execute(&mut self, command: &str) -> Result<CommandOutput, SshError> {
        let channel = self.open_exec(command, None).await?;
        drain_channel(channel, self.max_output_bytes).await
    }

    /// Spec 0018, Abschnitt 5: identisch zu `execute`, schreibt `stdin`
    /// aber in den Channel und signalisiert danach EOF, bevor auf die
    /// Antwort gewartet wird — nötig, damit z. B. `sudo -S` das über Stdin
    /// gelieferte Passwort tatsächlich liest, statt (mangels TTY) auf einen
    /// nie eintreffenden Prompt zu warten.
    async fn execute_with_stdin(
        &mut self,
        command: &str,
        stdin: &[u8],
    ) -> Result<CommandOutput, SshError> {
        let channel = self.open_exec(command, Some(stdin)).await?;
        drain_channel(channel, self.max_output_bytes).await
    }

    async fn execute_cancellable(
        &mut self,
        command: &str,
        cancel: oneshot::Receiver<()>,
    ) -> Result<ExecOutcome, SshError> {
        let channel = self.open_exec(command, None).await?;
        drain_channel_cancellable(channel, cancel, self.max_output_bytes, None, None).await
    }

    async fn execute_with_stdin_cancellable(
        &mut self,
        command: &str,
        stdin: &[u8],
        cancel: oneshot::Receiver<()>,
    ) -> Result<ExecOutcome, SshError> {
        let channel = self.open_exec(command, Some(stdin)).await?;
        drain_channel_cancellable(channel, cancel, self.max_output_bytes, None, None).await
    }

    /// Issue #325: same channel handling as `execute_cancellable` /
    /// `execute_with_stdin_cancellable`, the accumulator additionally
    /// forwards every kept chunk to `sink`.
    async fn execute_streaming(
        &mut self,
        command: &str,
        stdin: Option<&[u8]>,
        cancel: oneshot::Receiver<()>,
        sink: ExecOutputSink,
    ) -> Result<ExecOutcome, SshError> {
        let channel = self.open_exec(command, stdin).await?;
        drain_channel_cancellable(channel, cancel, self.max_output_bytes, Some(sink), None).await
    }

    /// Issue #328: opens the channel under the caller's lock, drains it later
    /// without the transport.
    async fn start_exec(
        &mut self,
        command: &str,
        stdin: Option<&[u8]>,
    ) -> Result<Option<Box<dyn RunningExec>>, SshError> {
        let channel = self.open_exec(command, stdin).await?;
        Ok(Some(Box::new(RunningRusshExec {
            channel,
            max_output_bytes: self.max_output_bytes,
            feed: None,
            require_close: false,
        })))
    }

    /// Spec 0018: stdin stays open until the drain loop decides (see
    /// `PasswordFeed`).
    async fn start_exec_with_sudo_password(
        &mut self,
        command: &str,
        marker: &str,
        password: &secrecy::SecretString,
    ) -> Result<Option<Box<dyn RunningExec>>, SshError> {
        let channel = self.open_exec_interactive(command).await?;
        Ok(Some(Box::new(RunningRusshExec {
            channel,
            max_output_bytes: self.max_output_bytes,
            feed: Some(PasswordFeed::new(marker, password, SUDO_PROMPT_TIMEOUT)),
            require_close: false,
        })))
    }

    /// Issue #2329: the plain starts, but a refusal after output and a stream
    /// that ends without a channel close are errors (see the trait).
    async fn start_exec_elevated(
        &mut self,
        command: &str,
        sudo: Option<(&str, &secrecy::SecretString)>,
    ) -> Result<Option<Box<dyn RunningExec>>, SshError> {
        let (channel, feed) = match sudo {
            Some((marker, password)) => (
                self.open_exec_channel(command, None, false, true).await?,
                Some(PasswordFeed::new(marker, password, SUDO_PROMPT_TIMEOUT)),
            ),
            None => (
                self.open_exec_channel(command, None, true, true).await?,
                None,
            ),
        };
        Ok(Some(Box::new(RunningRusshExec {
            channel,
            max_output_bytes: self.max_output_bytes,
            feed,
            require_close: true,
        })))
    }

    async fn open_shell(&mut self, size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        let mut channel = self
            .handle
            .channel_open_session()
            .await
            .map_err(map_session_russh_error)?;
        channel
            .request_pty(
                true,
                "xterm-256color",
                u32::from(size.cols),
                u32::from(size.rows),
                0,
                0,
                &[],
            )
            .await
            .map_err(map_session_russh_error)?;
        // Issue #1180: the server answers the PTY request; a refusal (e.g.
        // `PermitTTY no`) must fail here with a clear error instead of
        // leaving a shell channel that the server closes right away.
        let mut early = EarlyOutput::new();
        let reply =
            wait_for_request_reply(&mut channel, REQUEST_REPLY_TIMEOUT, Some(&mut early)).await;
        require_accepted(
            reply,
            &mut channel,
            // Same error as a refused shell request: without a terminal the
            // session has no usable shell (issue #1666).
            SshError::ShellUnavailable(
                "Der Server hat die Terminal-Anfrage (PTY) abgelehnt (z. B. PermitTTY no)"
                    .to_string(),
            ),
            REQUEST_PTY,
        )
        .await?;
        channel
            .request_shell(true)
            .await
            .map_err(map_session_russh_error)?;
        // Issue #1665: wait for the reply to the shell request; a refusal
        // would otherwise surface only as a skipped `Failure` message and a
        // terminal that never shows anything.
        let reply =
            wait_for_request_reply(&mut channel, REQUEST_REPLY_TIMEOUT, Some(&mut early)).await;
        require_accepted(
            reply,
            &mut channel,
            SshError::ShellUnavailable(
                "Der Server hat die Shell-Anfrage abgelehnt (The server refused the shell request)"
                    .to_string(),
            ),
            REQUEST_SHELL,
        )
        .await?;
        Ok(Box::new(RusshShell {
            channel: ReplayChannel::new(channel, early),
        }))
    }

    /// Spec 0020, Abschnitt 3: `sftp`-Subsystem-Channel derselben
    /// Verbindung — kein zweiter Verbindungsaufbau, keine erneute Auth/
    /// Host-Key-Prüfung.
    async fn open_sftp(&mut self) -> Result<Box<dyn SftpSession>, SshError> {
        tokio::time::timeout(SFTP_OPEN_BACKSTOP, self.open_sftp_inner())
            .await
            .unwrap_or(Err(SshError::Timeout))
    }

    /// Spec 0067, Teil A: wie [`open_sftp`](Self::open_sftp), aber `exec`
    /// statt `request_subsystem`. stderr des gestarteten Prozesses (z. B.
    /// eine sudo-Fehlermeldung) gelangt nicht in den Stream — scheitert der
    /// Start, endet der Kanal und die SFTP-Initialisierung schlägt fehl.
    /// Timeout, damit ein unerwartet wartender Prozess nie hängen bleibt.
    async fn open_sftp_via_exec(
        &mut self,
        command: &str,
    ) -> Result<Box<dyn SftpSession>, SshError> {
        // Das Timeout umfasst den GANZEN Vorgang —
        // auch Kanal-Öffnen und `exec` können auf einer halb toten
        // Verbindung hängen, während der Transport gesperrt ist.
        tokio::time::timeout(
            EXEC_SFTP_INIT_TIMEOUT,
            self.open_sftp_via_exec_inner(command),
        )
        .await
        .map_err(|_| {
            SshError::ChannelError("SFTP-Start über Exec-Kanal: Zeitüberschreitung".to_string())
        })?
    }

    async fn open_sftp_via_exec_with_sudo_password(
        &mut self,
        command: &str,
        marker: &str,
        password: &secrecy::SecretString,
    ) -> Result<Box<dyn SftpSession>, SudoPromptError> {
        // The timeout covers the whole sequence (channel open, prompt wait,
        // handshake), like `open_sftp_via_exec`.
        tokio::time::timeout(
            EXEC_SFTP_INIT_TIMEOUT,
            self.open_sftp_sudo_password_inner(command, marker, password),
        )
        .await
        .map_err(|_| {
            SudoPromptError::Failed(SshError::ChannelError(
                "SFTP-Start über Exec-Kanal: Zeitüberschreitung".to_string(),
            ))
        })?
    }

    async fn disconnect(&mut self) -> Result<(), SshError> {
        self.handle
            .disconnect(russh::Disconnect::ByApplication, "", "")
            .await
            .map_err(map_session_russh_error)
    }

    fn set_task_spawner(&mut self, spawner: ssh_manager_core::ssh::TaskSpawner) {
        self.spawner = Some(spawner);
    }

    fn set_max_output_bytes(&mut self, limit: usize) {
        // Dieser Hook ist primär für Tests gedacht (s. Doc-Kommentar am
        // Feld), sitzt aber auf dem produktiven `SshTransport`-Trait;
        // ungeklemmt würde `set_max_output_bytes(usize::MAX)` den Cap
        // faktisch deaktivieren. Nach oben auf `exec::MAX_STREAM_OUTPUT_BYTES`
        // geklemmt: ein Aufrufer kann den Cap nur verschärfen (kleiner
        // machen, für Tests), nie über den sicheren Default hinaus lockern.
        self.max_output_bytes = limit.min(crate::exec::MAX_STREAM_OUTPUT_BYTES);
    }
}

impl RusshTransport {
    /// Opens a session channel and starts `command` on it. `stdin`: `None`
    /// sends no data, only EOF; `Some(bytes)` writes `bytes` (if non-empty)
    /// and then EOF — needed so that e.g. `sudo -S` (Spec 0018, section 5)
    /// actually reads the password delivered via stdin instead of waiting
    /// for a prompt that never arrives (no TTY).
    async fn open_exec(
        &self,
        command: &str,
        stdin: Option<&[u8]>,
    ) -> Result<ReplayChannel, SshError> {
        self.open_exec_channel(command, stdin, true, false).await
    }

    /// Like [`Self::open_exec`], but without stdin the channel stays open
    /// for writing (no EOF). For callers that talk to the process later
    /// (sudo password prompt, SFTP over exec).
    async fn open_exec_interactive(&self, command: &str) -> Result<ReplayChannel, SshError> {
        self.open_exec_channel(command, None, false, false).await
    }

    /// Issue #1665: waits for the server's reply to the exec request (at
    /// most `REQUEST_REPLY_TIMEOUT`). Output, exit status and `Eof` the
    /// server sends before its reply are kept (within the early-output cap)
    /// and come first from the returned channel; `into_stream` (SFTP over a
    /// command) drops them. A
    /// refusal fails with `ExecUnavailable`, a refused channel open with
    /// `ExecChannelRefused`; without stdin and with
    /// `eof_without_stdin` the channel gets EOF right after the request was
    /// accepted (like `ssh host cmd </dev/null`), so a command that reads
    /// stdin (`cat`, a forced `internal-sftp`) ends instead of waiting.
    /// With `refusal_after_output_is_error` (issue #2329, the elevated
    /// recursive command only) a refusal that follows output or an exit
    /// message fails with a `ChannelError` instead, because the command may
    /// have run; every other caller sees `ExecUnavailable` as before.
    async fn open_exec_channel(
        &self,
        command: &str,
        stdin: Option<&[u8]>,
        eof_without_stdin: bool,
        refusal_after_output_is_error: bool,
    ) -> Result<ReplayChannel, SshError> {
        let mut channel = self
            .handle
            .channel_open_session()
            .await
            .map_err(map_not_started_error)?;
        channel
            .exec(true, command)
            .await
            .map_err(map_not_started_error)?;
        let mut early = EarlyOutput::new();
        let reply =
            wait_for_request_reply(&mut channel, REQUEST_REPLY_TIMEOUT, Some(&mut early)).await;
        if refusal_after_output_is_error && reply == RequestReply::RefusedAfterOutput {
            // Output or an exit status came before the refusal: the command
            // may have run, so this is not the "nothing ran" refusal.
            let _ = channel.close().await;
            return Err(SshError::ChannelError(
                "Der Server hat die Befehlsausführung nach Ausgabe abgelehnt (The server refused the exec request after sending output)"
                    .to_string(),
            ));
        }
        require_accepted(reply, &mut channel, exec_refused_error(), REQUEST_EXEC).await?;
        match stdin {
            Some(stdin) => {
                if !stdin.is_empty() {
                    channel
                        .data_bytes(stdin.to_vec())
                        .await
                        .map_err(map_session_russh_error)?;
                }
                channel.eof().await.map_err(map_session_russh_error)?;
            }
            None if eof_without_stdin => {
                channel.eof().await.map_err(map_session_russh_error)?;
            }
            None => {}
        }
        Ok(ReplayChannel::new(channel, early))
    }

    /// Issue #1191, s. `open_sftp_via_exec_with_sudo_password`.
    async fn open_sftp_sudo_password_inner(
        &mut self,
        command: &str,
        marker: &str,
        password: &secrecy::SecretString,
    ) -> Result<Box<dyn SftpSession>, SudoPromptError> {
        use crate::sudo_prompt::{wait_for_marker, StderrWatch};
        let mut channel = self
            .open_exec_interactive(command)
            .await
            .map_err(SudoPromptError::Failed)?;
        let mut watch = StderrWatch::new(marker);
        // Nothing is written until the marker is the whole last line of
        // stderr. If that never happens (or sudo exits) the channel is closed
        // with no password byte sent.
        if let Err(e) = wait_for_marker(&mut channel, &mut watch, SUDO_PROMPT_TIMEOUT).await {
            let _ = channel.close().await;
            return Err(e);
        }
        let mut line = zeroize::Zeroizing::new(Vec::with_capacity(
            secrecy::ExposeSecret::expose_secret(password).len() + 1,
        ));
        line.extend_from_slice(secrecy::ExposeSecret::expose_secret(password).as_bytes());
        line.push(b'\n');
        let sent = channel
            .data_bytes(crate::sudo_prompt::zeroized_bytes(line))
            .await;
        if let Err(e) = sent {
            let _ = channel.close().await;
            return Err(SudoPromptError::Failed(map_session_russh_error(e)));
        }
        watch.reset();
        let (stream, state) = crate::sudo_prompt::bridge(channel, watch, self.spawner.as_ref());
        let config = russh_sftp::client::Config {
            request_timeout_secs: EXEC_SFTP_HANDSHAKE_TIMEOUT_SECS,
            ..Default::default()
        };
        let (stream, tap) = crate::sftp_tap::tap(stream, self.spawner.as_ref());
        let client = match russh_sftp::client::SftpSession::new_with_config(stream, config).await {
            Ok(client) => client,
            Err(e) => {
                if let Some(err) = state.failure() {
                    return Err(err);
                }
                return Err(SudoPromptError::Failed(map_sftp_init_error(
                    "SFTP-Init über Exec-Kanal fehlgeschlagen",
                    e,
                    self.handle.is_closed(),
                )));
            }
        };
        client.set_timeout(russh_sftp::client::Config::default().request_timeout_secs);
        Ok(Box::new(RusshSftpSession::new(
            client,
            SessionProbe::new(&self.handle),
            tap,
        )))
    }

    /// s. `open_sftp_via_exec` (Spec 0067).
    async fn open_sftp_via_exec_inner(
        &mut self,
        command: &str,
    ) -> Result<Box<dyn SftpSession>, SshError> {
        let channel = self.open_exec_interactive(command).await?;
        // `russh-sftp` wartet auf jede Antwort bis zum Request-Timeout
        // (Default 10 s) — auch dann, wenn der Kanal schon zu ist (sudo hat
        // abgelehnt). Für den Handshake daher kurz, danach der Normalwert.
        let config = russh_sftp::client::Config {
            request_timeout_secs: EXEC_SFTP_HANDSHAKE_TIMEOUT_SECS,
            ..Default::default()
        };
        let (stream, tap) = crate::sftp_tap::tap(channel.into_stream(), self.spawner.as_ref());
        let client = russh_sftp::client::SftpSession::new_with_config(stream, config)
            .await
            .map_err(|e| {
                map_sftp_init_error(
                    "SFTP-Init über Exec-Kanal fehlgeschlagen",
                    e,
                    self.handle.is_closed(),
                )
            })?;
        client.set_timeout(russh_sftp::client::Config::default().request_timeout_secs);
        Ok(Box::new(RusshSftpSession::new(
            client,
            SessionProbe::new(&self.handle),
            tap,
        )))
    }
}

impl RusshTransport {
    /// Body of `open_sftp`. The caller's deadline (or [`SFTP_OPEN_BACKSTOP`])
    /// cuts this future off at any await point. The server-side channel is
    /// closed however the open ends: [`CloseOnDrop`] covers it from the open
    /// task's hand-over until it becomes the tap's stream, and the tap's
    /// `HandshakeGuard` covers it from there until the SFTP handshake
    /// succeeds. After that the session owns it.
    async fn open_sftp_inner(&mut self) -> Result<Box<dyn SftpSession>, SshError> {
        // The open runs in its own task: if the caller cancels while the
        // server's confirmation is pending, the task still receives the
        // channel. The task puts it into the close-on-drop guard before the
        // hand-over, so a channel nobody picks up (the receiver is gone, or
        // the caller is cancelled before it reads the value) is closed when
        // the guard drops, wherever that happens.
        let (tx, rx) = tokio::sync::oneshot::channel();
        let handle = self.handle.clone();
        let spawner = self.spawner.clone();
        crate::sftp_tap::spawn_pump(self.spawner.as_ref(), "sftp-open-channel", async move {
            let opened = handle
                .channel_open_session()
                .await
                .map(|channel| CloseOnDrop::new(channel, spawner));
            // A failed send hands the value back inside the error and drops
            // it here, which closes the channel.
            let _ = tx.send(opened);
        });
        let mut channel = rx
            .await
            .map_err(|_| SshError::SessionClosed("SFTP channel open was abandoned".to_string()))?
            .map_err(map_session_russh_error)?;
        channel
            .request_subsystem(true, "sftp")
            .await
            .map_err(map_session_russh_error)?;
        // Issue #1225: wait for the server's reply, so a server without the
        // sftp subsystem fails right away instead of after the init timeout.
        // An SFTP server speaks only after the client's INIT, so anything it
        // sends before its reply is dropped rather than replayed.
        let reply = wait_for_request_reply(&mut *channel, SFTP_OPEN_BACKSTOP, None).await;
        // A channel that ended before the reply with the session alive means
        // the server closed just this channel: no SFTP there.
        let closed = if self.handle.is_closed() {
            SshError::SessionClosed("Verbindung während der SFTP-Anfrage geschlossen".to_string())
        } else {
            SshError::SftpUnavailable(
                "Der Server hat den SFTP-Kanal geschlossen (SFTP channel closed by the server)"
                    .to_string(),
            )
        };
        let refused = SshError::SftpUnavailable(
            "Der Server bietet das SFTP-Subsystem nicht an (SFTP subsystem not offered by the server)"
                .to_string(),
        );
        require_accepted_or(reply, &mut *channel, refused, closed).await?;
        // From here the stream owns the channel. Until the handshake
        // succeeds the guard ends the tap's pumps when this future returns or
        // is cancelled, which closes the channel even if a pump is stuck in a
        // write the server never drains.
        let (stream, tap, handshake_guard) = crate::sftp_tap::tap_for_open(
            CloseOnDrop::into_inner(channel).into_stream(),
            self.spawner.as_ref(),
        );
        let config = russh_sftp::client::Config {
            request_timeout_secs: SFTP_OPEN_BACKSTOP.as_secs(),
            ..Default::default()
        };
        let init = russh_sftp::client::SftpSession::new_with_config(stream, config);
        let client = tokio::select! {
            res = init => res.map_err(|e| {
                map_sftp_subsystem_init_error(
                    "SFTP-Init fehlgeschlagen",
                    e,
                    self.handle.is_closed(),
                )
            })?,
            // The library reports a channel that ends during the handshake
            // only as a timeout, so the end is detected here.
            () = tap.ended_before_version() => {
                return Err(if self.handle.is_closed() {
                    SshError::SessionClosed("Verbindung während der SFTP-Initialisierung geschlossen".to_string())
                } else {
                    SshError::SftpUnavailable(
                        "Der Server hat den SFTP-Kanal vor der Initialisierung geschlossen (SFTP channel closed before the handshake)"
                            .to_string(),
                    )
                });
            }
        };
        handshake_guard.disarm();
        client.set_timeout(russh_sftp::client::Config::default().request_timeout_secs);
        Ok(Box::new(RusshSftpSession::new(
            client,
            SessionProbe::new(&self.handle),
            tap,
        )))
    }
}

/// Issue #1846: owns a freshly opened channel until it becomes a stream.
/// Dropping it — on an error return or because the caller cancelled the
/// open — asks the server to close the channel, so an abandoned open does not
/// use up the connection's session limit. The guard also covers a hand-over
/// nobody picks up: the open task wraps the channel before sending it.
struct CloseOnDrop {
    channel: Option<russh::Channel<russh::client::Msg>>,
    spawner: Option<ssh_manager_core::ssh::TaskSpawner>,
}

impl CloseOnDrop {
    fn new(
        channel: russh::Channel<russh::client::Msg>,
        spawner: Option<ssh_manager_core::ssh::TaskSpawner>,
    ) -> Self {
        Self {
            channel: Some(channel),
            spawner,
        }
    }

    /// Hands the channel over; nothing is closed then.
    fn into_inner(mut guard: Self) -> russh::Channel<russh::client::Msg> {
        guard
            .channel
            .take()
            .expect("the channel is only taken here, once")
    }
}

impl std::ops::Deref for CloseOnDrop {
    type Target = russh::Channel<russh::client::Msg>;
    fn deref(&self) -> &Self::Target {
        self.channel.as_ref().expect("present until into_inner")
    }
}

impl std::ops::DerefMut for CloseOnDrop {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.channel.as_mut().expect("present until into_inner")
    }
}

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        if let Some(channel) = self.channel.take() {
            // Best effort: the close may find the channel or session gone.
            crate::sftp_tap::spawn_pump(self.spawner.as_ref(), "sftp-open-close", async move {
                let _ = channel.close().await;
            });
        }
    }
}

#[cfg(test)]
mod request_reply_tests {
    use super::*;

    #[test]
    fn test_refused_requests_map_to_their_codes() {
        assert_eq!(exec_refused_error().code(), "SSH_EXEC_UNAVAILABLE");
        assert_eq!(
            SshError::ShellUnavailable("x".into()).code(),
            "SSH_SHELL_UNAVAILABLE"
        );
    }

    #[test]
    fn test_a_refused_channel_open_is_its_own_variant_with_the_channel_error_code() {
        let refused = map_not_started_error(russh::Error::ChannelOpenFailure(
            russh::ChannelOpenFailure::ResourceShortage,
        ));
        assert!(matches!(refused, SshError::ExecChannelRefused(_)));
        assert_eq!(refused.code(), SshError::ChannelError("x".into()).code());
        // Other errors are not "nothing ran": they keep their usual mapping.
        assert!(matches!(
            map_not_started_error(russh::Error::SendError),
            SshError::ChannelError(_)
        ));
        assert!(matches!(
            map_not_started_error(russh::Error::Disconnect),
            SshError::SessionClosed(_)
        ));
    }
}
