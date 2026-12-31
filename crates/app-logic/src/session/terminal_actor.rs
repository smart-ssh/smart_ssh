//! The terminal actor task (module comment, point 3, in `super`).

use super::*;
use std::time::Duration;

/// Startet den Terminal-Aktor (Modul-Kommentar, Punkt 3) als eigenen Task.
/// Läuft, bis `shell.read()` EOF liefert (leerer Chunk, s.
/// `ssh_transport::RusshShell::read`), ein Lesefehler auftritt, oder der
/// Sender-Teil des Kommando-Kanals gedroppt wird (Session verworfen).
/// `opened_on` is the connection the shell was opened on, captured before
/// the shell was opened (issue #2219).
pub fn spawn_terminal_actor(
    session_id: SessionId,
    session: Arc<Session>,
    opened_on: OpenedOn,
    shell: Box<dyn ssh_manager_core::ssh::InteractiveShell>,
    commands: mpsc::Receiver<TerminalCommand>,
    emitter: Arc<dyn EventEmitter>,
    tasks: &crate::tasks::TaskScope,
) {
    spawn_terminal_actor_with_idle(
        session_id,
        session,
        opened_on,
        shell,
        commands,
        emitter,
        tasks,
        crate::background_keepalive::IdleActivity::new(),
    );
}

/// Like [`spawn_terminal_actor`] with an injected wake-lock tracker (seam
/// for tests, issue #784).
#[allow(clippy::too_many_arguments)] // every argument is a distinct collaborator of the actor
pub fn spawn_terminal_actor_with_idle(
    session_id: SessionId,
    session: Arc<Session>,
    opened_on: OpenedOn,
    mut shell: Box<dyn ssh_manager_core::ssh::InteractiveShell>,
    mut commands: mpsc::Receiver<TerminalCommand>,
    emitter: Arc<dyn EventEmitter>,
    tasks: &crate::tasks::TaskScope,
    mut idle: crate::background_keepalive::IdleActivity,
) {
    // Issue #1666: a shell that ends right after it opened, before any input,
    // is a server without a usable shell, not a lost connection.
    session.capabilities.reset_input();
    // Issue #2130: the verdict on an early end must not look at a transport a
    // reconnect put in place later; `opened_on` was taken before the shell
    // was opened, so a reconnect during the open is covered too (issue #2219).
    let opened_at = tokio::time::Instant::now();
    // Issue #881: runs in the session scope; closing the session cancels it
    // (no further output event, no status event — the close path emits its
    // own).
    tasks.spawn("terminal-actor", async move {
        // Issue #922: output chunks are collected and emitted as one event
        // after `TERMINAL_COALESCE_INTERVAL` or `TERMINAL_COALESCE_MAX_BYTES`;
        // order is kept and nothing is dropped.
        let mut pending: Vec<u8> = Vec::new();
        let mut flush_at: Option<tokio::time::Instant> = None;
        // Issue #784: wake lock while the terminal has recent input/output.
        // Failures are logged inside the controller and never end the loop.
        let end: TerminalEnd = loop {
            tokio::select! {
                read_result = shell.read() => {
                    match read_result {
                        Ok(data) if !data.is_empty() => {
                            idle.touch();
                            if pending.is_empty() {
                                flush_at = Some(tokio::time::Instant::now() + TERMINAL_COALESCE_INTERVAL);
                            }
                            pending.extend_from_slice(&data);
                            if pending.len() >= TERMINAL_COALESCE_MAX_BYTES {
                                terminal_output::flush_terminal_output(emitter.as_ref(), session_id, &mut pending, &mut flush_at);
                            }
                        }
                        Ok(_) => {
                            // Empty chunk == EOF/close (see InteractiveShell doc).
                            if opened_on.replaced(&session) {
                                break TerminalEnd::Dropped;
                            }
                            if !ended_at_once(&session, opened_at) {
                                break TerminalEnd::ConnectionLost(None);
                            }
                            break match opened_on.connection_state(&session).await {
                                ConnectionState::Alive => TerminalEnd::ShellEndedAtOnce,
                                ConnectionState::Replaced => TerminalEnd::Dropped,
                                ConnectionState::Lost => TerminalEnd::ConnectionLost(None),
                            };
                        }
                        Err(err) => break TerminalEnd::ConnectionLost(Some(err.to_string())),
                    }
                }
                _ = async { tokio::time::sleep_until(flush_at.unwrap_or_else(tokio::time::Instant::now)).await },
                    if flush_at.is_some() =>
                {
                    terminal_output::flush_terminal_output(emitter.as_ref(), session_id, &mut pending, &mut flush_at);
                }
                _ = async { tokio::time::sleep_until(idle.deadline().unwrap_or_else(tokio::time::Instant::now)).await },
                    if idle.deadline().is_some() =>
                {
                    idle.release_if_idle(tokio::time::Instant::now());
                }
                cmd = commands.recv() => {
                    match cmd {
                        Some(TerminalCommand::Write(data)) => {
                            idle.touch();
                            session.capabilities.note_input();
                            // Issue #1507: a flag only; `data` is never looked
                            // at, and the keystroke path is not touched.
                            session.note_user_input();
                            if let Err(err) = shell.write(&data).await {
                                // Issue #2337: input refused by the latch is
                                // the terminal being switched off, not a lost
                                // connection.
                                if session.transport.exec_latch().is_closed() {
                                    break TerminalEnd::Dropped;
                                }
                                break TerminalEnd::ConnectionLost(Some(err.to_string()));
                            }
                        }
                        Some(TerminalCommand::Resize(size)) => {
                            // Ein Resize-Fehler ist nicht fatal für die
                            // laufende Sitzung (z. B. kurzzeitiger
                            // Channel-Hänger) — anders als ein Lese-/
                            // Schreibfehler kein Grund, den Aktor zu
                            // beenden.
                            if let Err(err) = shell.resize(size).await {
                                eprintln!("terminal_resize fehlgeschlagen: {err}");
                            }
                        }
                        None => break TerminalEnd::Dropped,
                    }
                }
            }
        };

        // Output read before the end is still shown.
        terminal_output::flush_terminal_output(emitter.as_ref(), session_id, &mut pending, &mut flush_at);

        let reason = match end {
            TerminalEnd::Dropped => return,
            TerminalEnd::ShellEndedAtOnce => {
                session.record_shell_unavailable_from_early_end();
                *lock_tolerating_poison(&session.conn.terminal) = None;
                return;
            }
            TerminalEnd::ConnectionLost(reason) => reason,
        };
        // Spec 0017, Abschnitt 2: unerwarteter Verbindungsabbruch (nicht
        // über den expliziten `disconnect()`-Befehl) muss sich auch in
        // `list_sessions()` widerspiegeln, solange der Tab im Frontend
        // noch offen ist — sonst zeigt eine wiederhergestellte Tab-Leiste
        // (Abschnitt 2, "Backend ist maßgebliche Quelle") eine tote
        // Session fälschlich als weiterhin verbunden an.
        report_connection_lost(session_id, &session, emitter.as_ref(), reason).await;
    });
}

/// How the terminal actor ended.
enum TerminalEnd {
    /// The command sender was dropped on purpose (`disconnect` emptied
    /// `session.terminal` and already sent the status event itself, or "File
    /// transfer only" emptied it, issue #2337), or the
    /// shell's connection was replaced by a reconnect (issue #2130) or closed
    /// on purpose (issue #2219), or input was refused because "File transfer
    /// only" switched the terminal off (issue #2337); no event, as the
    /// connection is healthy or the close path reports itself.
    Dropped,
    /// The shell ended at once on a live connection (issue #1666): taken as
    /// "the server offers no usable shell", but only a guess — the verdict is
    /// dropped at the next reconnect (issue #1834). The connection stays up,
    /// no status event.
    ShellEndedAtOnce,
    /// The shell ended or failed later: `connection-status-changed`, with
    /// the error text if there was one.
    ConnectionLost(Option<String>),
}

/// A shell that ends within this time of its opening, with no input sent to
/// it, is taken as "the server offers no shell" (issue #1666).
const SHELL_ENDS_AT_ONCE: Duration = Duration::from_secs(5);

/// How long a connection loss signal may trail the end of the shell.
const LOSS_SIGNAL_GRACE: Duration = Duration::from_millis(300);

fn ended_at_once(session: &Session, opened_at: tokio::time::Instant) -> bool {
    opened_at.elapsed() < SHELL_ENDS_AT_ONCE && !session.capabilities.input_seen()
}

/// The connection a shell was opened on (issue #2130). Get it from
/// [`Session::open_shell_on`] (captured under the transport lock the open
/// holds) and hand it to [`spawn_terminal_actor`] (issue #2219).
pub struct OpenedOn {
    /// Loss signal of that connection's transport; `None` for a transport
    /// that cannot tell.
    loss_watch: Option<ssh_manager_core::ssh::ConnectionLossWatch>,
    epoch: u64,
}

impl SessionTransport {
    /// `true` once the connection of `epoch` is gone: the transport was
    /// closed on purpose or a reconnect replaced it (issue #565). The signals
    /// of such a connection are not the current one's.
    pub(crate) fn replaced_since(&self, epoch: u64) -> bool {
        self.is_closed() || self.epoch() != epoch
    }
}

impl OpenedOn {
    pub fn capture(session: &Session) -> Self {
        Self {
            loss_watch: session.transport.loss_watch(),
            epoch: session.transport.epoch(),
        }
    }

    /// `true` once that connection was replaced by a reconnect or the
    /// session's transport was closed on purpose; the signals of such a
    /// connection are not the current one's (issue #565).
    pub(crate) fn replaced(&self, session: &Session) -> bool {
        session.transport.replaced_since(self.epoch)
    }

    /// Whether that connection is still up, was replaced, or reported its
    /// loss (also right after the shell's end). A transport that cannot tell
    /// counts as alive. The epoch check covers a transport that is retired
    /// without signalling a loss, and is repeated after the grace wait.
    async fn connection_state(&self, session: &Session) -> ConnectionState {
        if self.replaced(session) {
            return ConnectionState::Replaced;
        }
        let Some(mut watch) = self.loss_watch.clone() else {
            return ConnectionState::Alive;
        };
        if watch.borrow().is_some() {
            return ConnectionState::Lost;
        }
        let waited = tokio::time::timeout(LOSS_SIGNAL_GRACE, watch.changed()).await;
        if self.replaced(session) {
            return ConnectionState::Replaced;
        }
        match waited {
            Err(_) => ConnectionState::Alive,
            Ok(Ok(())) if watch.borrow().is_none() => ConnectionState::Alive,
            Ok(_) => ConnectionState::Lost,
        }
    }
}

enum ConnectionState {
    Alive,
    Replaced,
    Lost,
}
