use std::future::Future;
use std::sync::Arc;

use async_trait::async_trait;
use russh::client::{Handle, Msg};
use russh::{Channel, ChannelMsg};
use tokio::sync::oneshot;

use ssh_manager_core::ssh::{
    CommandOutput, ExecOutcome, ExecOutputSink, InteractiveShell, PtySize, RunningExec,
    SftpSession, SshError, SshTransport, SudoPromptError,
};

use crate::error::map_session_russh_error;
use crate::exec::ExecAccumulator;
use crate::handler::ClientHandler;
use crate::sftp::{map_sftp_init_error, RusshSftpSession, SessionProbe};
use crate::shell::RusshShell;

/// `russh`-gestützte Implementierung von `SshTransport` (Spec 0005,
/// Abschnitt 4).
/// Spec 0067: Antwortfrist für den SFTP-Handshake über einen Exec-Kanal —
/// ein von sudo abgelehnter Start meldet sich so nach wenigen Sekunden.
const EXEC_SFTP_HANDSHAKE_TIMEOUT_SECS: u64 = 5;
/// Issue #1191: how long to wait for the sudo prompt marker.
const SUDO_PROMPT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);
/// Äußere Obergrenze als Sicherheitsnetz, falls der Handshake selbst hängt.
const EXEC_SFTP_INIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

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
/// **während** des Streamings statt erst danach (Spec 0043, Fund A): sobald
/// [`ExecAccumulator::cap_reached`] `true` liefert, wird nicht mehr auf
/// weitere Nachrichten gewartet, der Channel wird stattdessen sauber
/// geschlossen. So kann ein feindlicher/fehlerhafter Server (z. B. `yes
/// AAAA | head -c 5G`) den Prozessspeicher nicht mehr über das konfigurierte
/// Limit hinaus belegen, bevor der Cap greift — anders als zuvor, wo alle
/// `ChannelMsg`s erst vollständig in einem `Vec` gesammelt wurden.
async fn drain_channel(
    channel: Channel<Msg>,
    max_output_bytes: usize,
) -> Result<CommandOutput, SshError> {
    drain_channel_cancellable(
        channel,
        std::future::pending::<()>(),
        max_output_bytes,
        None,
    )
    .await
    .map(|outcome| outcome.output)
}

/// The one drain loop; [`drain_channel`] calls it with a never-resolving
/// `cancel`. Bricht früh ab, sobald `cancel` auflöst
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
    mut channel: Channel<Msg>,
    mut cancel: impl Future<Output = impl Sized> + Unpin,
    max_output_bytes: usize,
    sink: Option<ExecOutputSink>,
) -> Result<ExecOutcome, SshError> {
    let mut acc = ExecAccumulator::with_limit_and_sink(max_output_bytes, sink);
    loop {
        if acc.cap_reached() {
            let _ = channel.eof().await;
            let _ = channel.close().await;
            break;
        }
        tokio::select! {
            _ = &mut cancel => {
                let _ = channel.signal(russh::Sig::INT).await;
                let _ = channel.eof().await;
                let _ = channel.close().await;
                return Ok(ExecOutcome {
                    output: acc.into_output(),
                    cancelled: true,
                });
            }
            msg = channel.wait() => {
                match msg {
                    None => break,
                    Some(msg) => {
                        let is_close = matches!(msg, ChannelMsg::Close);
                        acc.push(msg);
                        if is_close {
                            break;
                        }
                    }
                }
            }
        }
    }
    Ok(ExecOutcome {
        output: acc.into_output(),
        cancelled: false,
    })
}

/// Outcome of waiting for the server's reply to a channel request.
#[derive(Debug, PartialEq, Eq)]
enum RequestReply {
    Accepted,
    Refused,
    /// `Close`/`Eof` or the end of the channel came before any reply.
    Closed,
}

/// Issue #1665: waits for `Success`/`Failure` to a request sent with
/// `want_reply`; other messages are skipped (`None` = channel gone).
async fn wait_for_request_reply(source: &mut impl ReplySource) -> RequestReply {
    loop {
        match source.next_msg().await {
            Some(ChannelMsg::Success) => return RequestReply::Accepted,
            Some(ChannelMsg::Failure) => return RequestReply::Refused,
            Some(ChannelMsg::Close | ChannelMsg::Eof) | None => return RequestReply::Closed,
            Some(_) => continue,
        }
    }
}

/// Source of channel messages for [`wait_for_request_reply`]; a seam so the
/// reply handling is testable without a server.
#[async_trait]
trait ReplySource: Send {
    async fn next_msg(&mut self) -> Option<ChannelMsg>;
}

#[async_trait]
impl ReplySource for Channel<Msg> {
    async fn next_msg(&mut self) -> Option<ChannelMsg> {
        self.wait().await
    }
}

fn exec_refused_error() -> SshError {
    SshError::ExecUnavailable(
        "Der Server hat die Befehlsausführung abgelehnt (The server refused the exec request)"
            .to_string(),
    )
}

/// Issue #328: an exec channel that outlives the transport lock.
struct RunningRusshExec {
    channel: Channel<Msg>,
    max_output_bytes: usize,
}

#[async_trait]
impl RunningExec for RunningRusshExec {
    async fn run(
        self: Box<Self>,
        cancel: oneshot::Receiver<()>,
        sink: ExecOutputSink,
    ) -> Result<ExecOutcome, SshError> {
        drain_channel_cancellable(self.channel, cancel, self.max_output_bytes, Some(sink)).await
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
        drain_channel_cancellable(channel, cancel, self.max_output_bytes, None).await
    }

    async fn execute_with_stdin_cancellable(
        &mut self,
        command: &str,
        stdin: &[u8],
        cancel: oneshot::Receiver<()>,
    ) -> Result<ExecOutcome, SshError> {
        let channel = self.open_exec(command, Some(stdin)).await?;
        drain_channel_cancellable(channel, cancel, self.max_output_bytes, None).await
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
        drain_channel_cancellable(channel, cancel, self.max_output_bytes, Some(sink)).await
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
        loop {
            match channel.wait().await {
                Some(russh::ChannelMsg::Success) => break,
                Some(russh::ChannelMsg::Failure) => {
                    // Same error as a refused shell request: without a
                    // terminal the session has no usable shell (issue #1666).
                    return Err(SshError::ShellUnavailable(
                        "Der Server hat die Terminal-Anfrage (PTY) abgelehnt (z. B. PermitTTY no)"
                            .to_string(),
                    ));
                }
                Some(russh::ChannelMsg::Close | russh::ChannelMsg::Eof) | None => {
                    return Err(SshError::SessionClosed(
                        "Verbindung während der Terminal-Anfrage (PTY) geschlossen".to_string(),
                    ));
                }
                Some(_) => continue,
            }
        }
        channel
            .request_shell(true)
            .await
            .map_err(map_session_russh_error)?;
        // Issue #1665: wait for the reply to the shell request; a refusal
        // would otherwise surface only as a skipped `Failure` message and a
        // terminal that never shows anything.
        match wait_for_request_reply(&mut channel).await {
            RequestReply::Accepted => {}
            RequestReply::Refused => {
                let _ = channel.close().await;
                return Err(SshError::ShellUnavailable(
                    "Der Server hat die Shell-Anfrage abgelehnt (The server refused the shell request)"
                        .to_string(),
                ));
            }
            RequestReply::Closed => {
                return Err(SshError::SessionClosed(
                    "Verbindung während der Shell-Anfrage geschlossen".to_string(),
                ));
            }
        }
        Ok(Box::new(RusshShell { channel }))
    }

    /// Spec 0020, Abschnitt 3: `sftp`-Subsystem-Channel derselben
    /// Verbindung — kein zweiter Verbindungsaufbau, keine erneute Auth/
    /// Host-Key-Prüfung.
    async fn open_sftp(&mut self) -> Result<Box<dyn SftpSession>, SshError> {
        let channel = self
            .handle
            .channel_open_session()
            .await
            .map_err(map_session_russh_error)?;
        let mut channel = channel;
        channel
            .request_subsystem(true, "sftp")
            .await
            .map_err(map_session_russh_error)?;
        // Issue #1225: wait for the server's reply, so a server without the
        // sftp subsystem fails right away instead of after the init timeout.
        loop {
            match channel.wait().await {
                Some(russh::ChannelMsg::Success) => break,
                Some(russh::ChannelMsg::Failure) => {
                    // Best effort: the channel is useless either way.
                    let _ = channel.close().await;
                    return Err(SshError::ChannelError(
                        "Der Server bietet das SFTP-Subsystem nicht an (SFTP subsystem not offered by the server)"
                            .to_string(),
                    ));
                }
                Some(russh::ChannelMsg::Close | russh::ChannelMsg::Eof) | None => {
                    return Err(SshError::SessionClosed(
                        "Verbindung während der SFTP-Anfrage geschlossen".to_string(),
                    ));
                }
                Some(_) => continue,
            }
        }
        let (stream, tap) = crate::sftp_tap::tap(channel.into_stream(), self.spawner.as_ref());
        let client = russh_sftp::client::SftpSession::new(stream)
            .await
            .map_err(|e| {
                map_sftp_init_error("SFTP-Init fehlgeschlagen", e, self.handle.is_closed())
            })?;
        Ok(Box::new(RusshSftpSession::new(
            client,
            SessionProbe::new(&self.handle),
            tap,
        )))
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
        // spec-reviewer-Fund: das Timeout umfasst den GANZEN Vorgang —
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
        // spec-reviewer-Fund (Review von Commit 22c49f1): dieser Hook ist
        // primär für Tests gedacht (s. Doc-Kommentar am Feld), sitzt aber
        // auf dem produktiven `SshTransport`-Trait und war ungeklemmt —
        // `set_max_output_bytes(usize::MAX)` hätte den Cap faktisch
        // deaktiviert. Nach oben auf `exec::MAX_STREAM_OUTPUT_BYTES`
        // geklemmt: ein Aufrufer kann den Cap nur verschärfen (kleiner
        // machen, für Tests), nie über den sicheren Default hinaus lockern.
        self.max_output_bytes = limit.min(crate::exec::MAX_STREAM_OUTPUT_BYTES);
    }
}

impl RusshTransport {
    /// Opens a session channel and starts `command` on it. `stdin`: `None`
    /// sends no data and no EOF; `Some(bytes)` writes `bytes` (if non-empty)
    /// and then EOF — needed so that e.g. `sudo -S` (Spec 0018, section 5)
    /// actually reads the password delivered via stdin instead of waiting
    /// for a prompt that never arrives (no TTY).
    async fn open_exec(
        &self,
        command: &str,
        stdin: Option<&[u8]>,
    ) -> Result<Channel<Msg>, SshError> {
        self.open_exec_channel(command, stdin, true).await
    }

    /// Like [`Self::open_exec`], but without stdin the channel stays open
    /// for writing (no EOF). For callers that talk to the process later
    /// (sudo password prompt, SFTP over exec).
    async fn open_exec_interactive(&self, command: &str) -> Result<Channel<Msg>, SshError> {
        self.open_exec_channel(command, None, false).await
    }

    /// Issue #1665: waits for the server's reply to the exec request. A
    /// refusal fails with `ExecUnavailable`; without stdin and with
    /// `eof_without_stdin` the channel gets EOF right after the request was
    /// accepted (like `ssh host cmd </dev/null`), so a command that reads
    /// stdin (`cat`, a forced `internal-sftp`) ends instead of waiting.
    async fn open_exec_channel(
        &self,
        command: &str,
        stdin: Option<&[u8]>,
        eof_without_stdin: bool,
    ) -> Result<Channel<Msg>, SshError> {
        let mut channel = self
            .handle
            .channel_open_session()
            .await
            .map_err(map_session_russh_error)?;
        channel
            .exec(true, command)
            .await
            .map_err(map_session_russh_error)?;
        match wait_for_request_reply(&mut channel).await {
            RequestReply::Accepted => {}
            RequestReply::Refused => {
                // Best effort: the channel is useless either way.
                let _ = channel.close().await;
                return Err(exec_refused_error());
            }
            RequestReply::Closed => {
                return Err(SshError::SessionClosed(
                    "Verbindung während der Exec-Anfrage geschlossen".to_string(),
                ));
            }
        }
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
        Ok(channel)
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
        // Nothing is written before the marker was seen on stderr. If it
        // never comes (or sudo exits) the channel is closed with no password
        // byte sent.
        if let Err(e) = wait_for_marker(&mut channel, &mut watch, SUDO_PROMPT_TIMEOUT).await {
            let _ = channel.close().await;
            return Err(e);
        }
        let mut line = zeroize::Zeroizing::new(Vec::with_capacity(
            secrecy::ExposeSecret::expose_secret(password).len() + 1,
        ));
        line.extend_from_slice(secrecy::ExposeSecret::expose_secret(password).as_bytes());
        line.push(b'\n');
        let sent = channel.data_bytes(std::mem::take(&mut *line)).await;
        drop(line);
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

#[cfg(test)]
mod request_reply_tests {
    use super::*;
    use std::collections::VecDeque;

    async fn reply_to(msgs: Vec<Option<ChannelMsg>>) -> RequestReply {
        struct Scripted(VecDeque<Option<ChannelMsg>>);
        #[async_trait]
        impl ReplySource for Scripted {
            async fn next_msg(&mut self) -> Option<ChannelMsg> {
                self.0.pop_front().flatten()
            }
        }
        wait_for_request_reply(&mut Scripted(msgs.into())).await
    }

    #[tokio::test]
    async fn test_failure_reply_is_refused() {
        assert_eq!(
            reply_to(vec![Some(ChannelMsg::Failure)]).await,
            RequestReply::Refused
        );
    }

    #[tokio::test]
    async fn test_success_reply_after_unrelated_messages_is_accepted() {
        let r = reply_to(vec![
            Some(ChannelMsg::WindowAdjusted { new_size: 1 }),
            Some(ChannelMsg::Success),
        ])
        .await;
        assert_eq!(r, RequestReply::Accepted);
    }

    #[tokio::test]
    async fn test_close_eof_or_end_before_reply_is_closed() {
        for m in [Some(ChannelMsg::Close), Some(ChannelMsg::Eof), None] {
            assert_eq!(reply_to(vec![m]).await, RequestReply::Closed);
        }
    }

    #[test]
    fn test_refused_requests_map_to_the_new_codes() {
        assert_eq!(exec_refused_error().code(), "SSH_EXEC_UNAVAILABLE");
        assert_eq!(
            SshError::ShellUnavailable("x".into()).code(),
            "SSH_SHELL_UNAVAILABLE"
        );
    }
}
