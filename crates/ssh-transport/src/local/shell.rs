//! The interactive PTY shell of the local pseudo-server, and how it ends.
//!
//! Issue #2241: closing a terminal hangs up its PTY by closing the master,
//! and nothing may be typed into the terminal on the way out. On Unix the
//! hangup needs every handle on the master side to close, so no read may keep
//! one busy.

use std::time::{Duration, Instant};

use async_trait::async_trait;
use portable_pty::{native_pty_system, CommandBuilder, PtySize as PortablePtySize};
use ssh_manager_core::ssh::{InteractiveShell, PtySize, SshError};

use super::io_err;

#[cfg_attr(unix, path = "pty_io_unix.rs")]
#[cfg_attr(not(unix), path = "pty_io_blocking.rs")]
mod pty_io;

use pty_io::PtyIo;

/// How long to watch a shell that refused the kill signal before giving up.
const REFUSED_KILL_WAIT: Duration = Duration::from_secs(10);

pub(crate) struct LocalShell {
    /// `None` once the terminal is hung up, like `master`.
    io: Option<PtyIo>,
    master: Option<Box<dyn portable_pty::MasterPty + Send>>,
    child: Option<Box<dyn portable_pty::Child + Send + Sync>>,
}

impl LocalShell {
    /// Starts `command` in a new PTY of `size`.
    pub(super) fn spawn(command: CommandBuilder, size: PtySize) -> Result<Self, SshError> {
        let pair = native_pty_system()
            .openpty(portable_size(size))
            .map_err(|e| {
                SshError::ChannelError(format!("lokales PTY konnte nicht geöffnet werden: {e}"))
            })?;

        let child = pair.slave.spawn_command(command).map_err(|e| {
            SshError::ChannelError(format!("lokale Shell konnte nicht gestartet werden: {e}"))
        })?;
        // Das Slave-Ende gehört ab hier ausschließlich dem Kindprozess —
        // im Elternprozess offen gehalten, würde ein `read()` auf dem
        // Master nie ein EOF sehen, selbst nachdem die Shell beendet ist.
        drop(pair.slave);

        // From here on, an error drops the shell and so ends the child.
        let mut shell = Self {
            io: None,
            master: None,
            child: Some(child),
        };
        shell.io = Some(PtyIo::new(pair.master.as_ref())?);
        shell.master = Some(pair.master);
        Ok(shell)
    }

    fn io(&self) -> Result<&PtyIo, SshError> {
        self.io
            .as_ref()
            .ok_or_else(|| SshError::ChannelError("PTY bereits geschlossen".to_string()))
    }
}

fn portable_size(size: PtySize) -> PortablePtySize {
    PortablePtySize {
        rows: size.rows,
        cols: size.cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

impl Drop for LocalShell {
    fn drop(&mut self) {
        // Closing every handle on the master hangs up the terminal, which also
        // ends what runs in the foreground below the login shell.
        self.io = None;
        self.master = None;
        let Some(child) = self.child.take() else {
            return;
        };
        // `kill` polls for a moment before it forces, so not on the executor.
        std::thread::spawn(move || end_child(child, REFUSED_KILL_WAIT));
    }
}

/// Ends and reaps the shell process. A refused kill (a shell that changed its
/// user) is not waited for without a limit: the hangup is what ends it.
fn end_child(mut child: Box<dyn portable_pty::Child + Send + Sync>, refused_wait: Duration) {
    if let Err(err) = child.kill() {
        tracing::warn!(error = %err, "ending the local shell was refused");
        let deadline = Instant::now() + refused_wait;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                _ => {
                    tracing::warn!("a local shell is still running");
                    return;
                }
            }
        }
    }
    if let Err(err) = child.wait() {
        tracing::debug!(error = %err, "reaping the local shell failed");
    }
}

#[async_trait]
impl InteractiveShell for LocalShell {
    async fn write(&mut self, data: &[u8]) -> Result<(), SshError> {
        self.io()?
            .write(data)
            .await
            .map_err(|e| io_err("PTY-Schreibfehler", e))
    }

    /// Blockiert, bis Daten verfügbar sind oder EOF erreicht wird — wie von
    /// `InteractiveShell::read` gefordert. EOF (z. B. weil die Shell beendet
    /// wurde) wird als leerer `Vec` zurückgegeben, exakt wie bei
    /// `RusshShell::read` bei `ChannelMsg::Eof`/`Close`.
    async fn read(&mut self) -> Result<Vec<u8>, SshError> {
        self.io()?
            .read()
            .await
            .map_err(|e| io_err("PTY-Lesefehler", e))
    }

    async fn resize(&mut self, size: PtySize) -> Result<(), SshError> {
        let master = self
            .master
            .as_ref()
            .ok_or_else(|| SshError::ChannelError("PTY bereits geschlossen".to_string()))?;
        master
            .resize(portable_size(size))
            .map_err(|e| SshError::ChannelError(format!("PTY-Größenänderung fehlgeschlagen: {e}")))
    }
}

#[cfg(test)]
mod tests;
