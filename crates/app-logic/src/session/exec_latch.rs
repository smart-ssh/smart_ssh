//! The "File transfer only" latch of a server (issue #2337): one switch that
//! every transport of the server's sessions passes before it opens or asks
//! for anything that runs on the server (exec, pty, shell, SFTP over exec,
//! terminal input). The SFTP subsystem and `disconnect` stay open.
//!
//! [`ExecLatch::close`] is one way and returns only when no guarded request is
//! being issued any more: requests are futures, and each poll of one holds the
//! gate shared, while `close` takes it exclusively. A poll never blocks, so
//! `close` waits for microseconds, never for the server.
//!
//! A command started through `start_exec*` is not dropped but cancelled, so
//! that its channel is ended. It is polled under the gate until the latch
//! closes or the caller cancels, and after that outside the gate, with the
//! cancel already sent. A cancel sender dropped without a cancel also ends the
//! polling under the gate: what the drop means is up to the transport (SSH
//! cancels). Every other request is abandoned.

use std::future::{poll_fn, Future};
use std::ops::DerefMut;
use std::pin::pin;
use std::sync::{Arc, RwLock};
use std::task::Poll;

use async_trait::async_trait;
use ssh_manager_core::ssh::{
    CommandOutput, CommandShell, ConnectionLossWatch, ExecOutcome, ExecOutputSink,
    InteractiveShell, PtySize, RunningExec, SftpSession, SshError, SshTransport, SudoPromptError,
    TaskSpawner,
};
use ssh_manager_core::sync::{read_tolerating_poison, write_tolerating_poison};
use tokio::sync::{oneshot, watch};

/// The refusal of a command request. A request can be abandoned after it
/// left, so the text does not claim that nothing ran.
const EXEC_OFF: &str = "command execution is switched off for this server (File transfer only); \
     a command that had already started may have run";

pub(crate) fn exec_off() -> SshError {
    SshError::ChannelError(EXEC_OFF.to_string())
}

/// The refusal of a terminal, for every place that refuses one because of
/// "File transfer only".
pub(crate) fn shell_off() -> SshError {
    SshError::ShellUnavailable(
        "the terminal is switched off for this server (File transfer only)".to_string(),
    )
}

#[derive(Debug)]
struct Inner {
    closed: RwLock<bool>,
    /// Wakes requests that wait for the server when the latch closes.
    notify: watch::Sender<bool>,
}

/// Shared by all transports of one server; clones are the same latch.
#[derive(Debug, Clone)]
pub struct ExecLatch(Arc<Inner>);

impl Default for ExecLatch {
    fn default() -> Self {
        Self::new()
    }
}

impl ExecLatch {
    /// A new, open latch.
    pub fn new() -> Self {
        Self(Arc::new(Inner {
            closed: RwLock::new(false),
            notify: watch::channel(false).0,
        }))
    }

    /// `true` once [`Self::close`] was called.
    pub fn is_closed(&self) -> bool {
        *read_tolerating_poison(&self.0.closed)
    }

    /// Closes the latch for good. After this returns no guarded request is
    /// issued on any transport of this latch. What was handed to a connection
    /// before may still be sent. One limit is the SSH library's: an abandoned
    /// channel open that found the connection's queue full is queued
    /// afterwards; that channel stays empty and is closed.
    pub fn close(&self) {
        *write_tolerating_poison(&self.0.closed) = true;
        self.0.notify.send_replace(true);
    }

    async fn closed(&self) {
        let mut rx = self.0.notify.subscribe();
        // The sender lives in `self`, so this cannot fail.
        let _ = rx.wait_for(|closed| *closed).await;
    }

    /// Runs `request` while the latch is open. `None`: the latch is closed;
    /// `request` is then dropped and never polled again.
    async fn run<T>(&self, request: impl Future<Output = T>) -> Option<T> {
        let mut request = pin!(request);
        let mut closed = pin!(self.closed());
        poll_fn(|cx| {
            // Registers the waker for `close`.
            if closed.as_mut().poll(cx).is_ready() {
                return Poll::Ready(None);
            }
            let gate = read_tolerating_poison(&self.0.closed);
            if *gate {
                return Poll::Ready(None);
            }
            request.as_mut().poll(cx).map(Some)
        })
        .await
    }

    /// Runs a command that is already on the server: closing the latch cancels
    /// it like a click on "Cancel", so it can end its channel properly. Until
    /// then it is polled like any request, so `close` cannot return while a
    /// poll that may write (the sudo password) is under way.
    async fn cancel_on_close<T, F: Future<Output = T>>(
        &self,
        cancel: oneshot::Receiver<()>,
        run: impl FnOnce(oneshot::Receiver<()>) -> F,
    ) -> T {
        let (tx, rx) = oneshot::channel();
        let mut run = pin!(run(rx));
        let cancelled = tokio::select! {
            biased;
            cancelled = cancel => cancelled,
            output = self.run(run.as_mut()) => match output {
                Some(output) => return output,
                None => Ok(()),
            },
        };
        // A sender dropped without a cancel is passed on as that: what it
        // means is up to the transport. A later close cannot cancel then.
        match cancelled {
            Ok(()) => {
                let _ = tx.send(());
            }
            Err(_) => drop(tx),
        }
        run.await
    }
}

/// A transport behind an [`ExecLatch`]. Wrap a transport only once: a request
/// inside a request would take the gate twice.
pub(crate) struct Latched<T> {
    inner: T,
    latch: ExecLatch,
}

impl<T> Latched<T> {
    pub(crate) fn new(inner: T, latch: ExecLatch) -> Self {
        Self { inner, latch }
    }
}

struct LatchedExec {
    inner: Box<dyn RunningExec>,
    latch: ExecLatch,
}

#[async_trait]
impl RunningExec for LatchedExec {
    async fn run(
        self: Box<Self>,
        cancel: oneshot::Receiver<()>,
        sink: ExecOutputSink,
    ) -> Result<ExecOutcome, SshError> {
        let Self { inner, latch } = *self;
        latch
            .cancel_on_close(cancel, |cancel| inner.run(cancel, sink))
            .await
    }
}

/// Keyboard input and resizes are requests too; reading output is not.
struct LatchedShell {
    inner: Box<dyn InteractiveShell>,
    latch: ExecLatch,
}

#[async_trait]
impl InteractiveShell for LatchedShell {
    async fn write(&mut self, data: &[u8]) -> Result<(), SshError> {
        self.latch
            .run(self.inner.write(data))
            .await
            .unwrap_or_else(|| Err(shell_off()))
    }

    async fn read(&mut self) -> Result<Vec<u8>, SshError> {
        self.inner.read().await
    }

    async fn resize(&mut self, size: PtySize) -> Result<(), SshError> {
        self.latch
            .run(self.inner.resize(size))
            .await
            .unwrap_or_else(|| Err(shell_off()))
    }
}

impl<T> Latched<T> {
    fn running(
        &self,
        started: Option<Result<Option<Box<dyn RunningExec>>, SshError>>,
    ) -> Result<Option<Box<dyn RunningExec>>, SshError> {
        Ok(started.unwrap_or_else(|| Err(exec_off()))?.map(|inner| {
            Box::new(LatchedExec {
                inner,
                latch: self.latch.clone(),
            }) as Box<dyn RunningExec>
        }))
    }
}

#[async_trait]
impl<T> SshTransport for Latched<T>
where
    T: DerefMut + Send + Sync,
    T::Target: SshTransport,
{
    async fn execute(&mut self, command: &str) -> Result<CommandOutput, SshError> {
        self.latch
            .run(self.inner.execute(command))
            .await
            .unwrap_or_else(|| Err(exec_off()))
    }

    async fn execute_with_stdin(
        &mut self,
        command: &str,
        stdin: &[u8],
    ) -> Result<CommandOutput, SshError> {
        self.latch
            .run(self.inner.execute_with_stdin(command, stdin))
            .await
            .unwrap_or_else(|| Err(exec_off()))
    }

    async fn execute_cancellable(
        &mut self,
        command: &str,
        cancel: oneshot::Receiver<()>,
    ) -> Result<ExecOutcome, SshError> {
        self.latch
            .run(self.inner.execute_cancellable(command, cancel))
            .await
            .unwrap_or_else(|| Err(exec_off()))
    }

    async fn execute_with_stdin_cancellable(
        &mut self,
        command: &str,
        stdin: &[u8],
        cancel: oneshot::Receiver<()>,
    ) -> Result<ExecOutcome, SshError> {
        self.latch
            .run(
                self.inner
                    .execute_with_stdin_cancellable(command, stdin, cancel),
            )
            .await
            .unwrap_or_else(|| Err(exec_off()))
    }

    /// Start and run apart where the transport can, so that closing the latch
    /// drops a start and cancels a run. Where it cannot, the whole request is
    /// abandoned like any other.
    async fn execute_streaming(
        &mut self,
        command: &str,
        stdin: Option<&[u8]>,
        cancel: oneshot::Receiver<()>,
        sink: ExecOutputSink,
    ) -> Result<ExecOutcome, SshError> {
        if let Some(running) = self.start_exec(command, stdin).await? {
            return running.run(cancel, sink).await;
        }
        self.latch
            .run(self.inner.execute_streaming(command, stdin, cancel, sink))
            .await
            .unwrap_or_else(|| Err(exec_off()))
    }

    async fn start_exec(
        &mut self,
        command: &str,
        stdin: Option<&[u8]>,
    ) -> Result<Option<Box<dyn RunningExec>>, SshError> {
        let started = self.latch.run(self.inner.start_exec(command, stdin)).await;
        self.running(started)
    }

    async fn start_exec_with_sudo_password(
        &mut self,
        command: &str,
        marker: &str,
        password: &secrecy::SecretString,
    ) -> Result<Option<Box<dyn RunningExec>>, SshError> {
        let started = self
            .latch
            .run(
                self.inner
                    .start_exec_with_sudo_password(command, marker, password),
            )
            .await;
        self.running(started)
    }

    async fn start_exec_elevated(
        &mut self,
        command: &str,
        sudo: Option<(&str, &secrecy::SecretString)>,
    ) -> Result<Option<Box<dyn RunningExec>>, SshError> {
        let started = self
            .latch
            .run(self.inner.start_exec_elevated(command, sudo))
            .await;
        self.running(started)
    }

    async fn open_shell(&mut self, size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        let inner = self
            .latch
            .run(self.inner.open_shell(size))
            .await
            .unwrap_or_else(|| Err(shell_off()))?;
        Ok(Box::new(LatchedShell {
            inner,
            latch: self.latch.clone(),
        }))
    }

    fn command_shell(&self) -> Option<CommandShell> {
        self.inner.command_shell()
    }

    async fn probe_command_shell(&mut self) -> CommandShell {
        self.latch
            .run(self.inner.probe_command_shell())
            .await
            .unwrap_or(CommandShell::Other)
    }

    /// File transfer itself: not behind the latch.
    async fn open_sftp(&mut self) -> Result<Box<dyn SftpSession>, SshError> {
        self.inner.open_sftp().await
    }

    async fn open_sftp_via_exec(
        &mut self,
        command: &str,
    ) -> Result<Box<dyn SftpSession>, SshError> {
        self.latch
            .run(self.inner.open_sftp_via_exec(command))
            .await
            .unwrap_or_else(|| Err(exec_off()))
    }

    async fn open_sftp_via_exec_with_sudo_password(
        &mut self,
        command: &str,
        marker: &str,
        password: &secrecy::SecretString,
    ) -> Result<Box<dyn SftpSession>, SudoPromptError> {
        self.latch
            .run(
                self.inner
                    .open_sftp_via_exec_with_sudo_password(command, marker, password),
            )
            .await
            .unwrap_or_else(|| Err(SudoPromptError::Failed(exec_off())))
    }

    async fn disconnect(&mut self) -> Result<(), SshError> {
        self.inner.disconnect().await
    }

    fn set_max_output_bytes(&mut self, limit: usize) {
        self.inner.set_max_output_bytes(limit);
    }

    fn set_task_spawner(&mut self, spawner: TaskSpawner) {
        self.inner.set_task_spawner(spawner);
    }

    fn connection_loss_watch(&self) -> Option<ConnectionLossWatch> {
        self.inner.connection_loss_watch()
    }
}

#[cfg(test)]
mod tests;
