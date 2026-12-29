//! A session channel that is closed on the server when nobody holds it any
//! more. Neither russh's `Channel` nor dropping a request future does that by
//! itself.

use std::sync::Arc;

use russh::client::{Handle, Msg};
use russh::Channel;
use ssh_manager_core::ssh::{SshError, TaskSpawner};

use crate::handler::ClientHandler;

/// Owns a session channel until it becomes a stream (issue #1846) or for as
/// long as it is used (issue #2337). Dropping it — on an error return, because
/// the caller abandoned a request, or because a terminal was dropped — asks
/// the server to close the channel.
pub(crate) struct CloseOnDrop {
    channel: Option<Channel<Msg>>,
    spawner: Option<TaskSpawner>,
    interrupt: bool,
}

/// Opens a session channel that is guarded from the start. The open runs in
/// its own task: if the caller cancels while the server's confirmation is
/// pending, the task still receives the channel. It puts it into the guard
/// before the hand-over, so a channel nobody picks up is closed when the guard
/// drops, wherever that happens.
pub(crate) async fn open_session(
    handle: &Arc<Handle<ClientHandler>>,
    spawner: Option<&TaskSpawner>,
) -> Result<Result<CloseOnDrop, russh::Error>, SshError> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let handle = handle.clone();
    let guard_spawner = spawner.cloned();
    crate::sftp_tap::spawn_pump(spawner, "ssh-channel-open", async move {
        let opened = handle
            .channel_open_session()
            .await
            .map(|channel| CloseOnDrop {
                channel: Some(channel),
                spawner: guard_spawner,
                interrupt: false,
            });
        // A failed send hands the value back inside the error and drops it
        // here, which closes the channel.
        let _ = tx.send(opened);
    });
    rx.await
        .map_err(|_| SshError::SessionClosed("channel open was abandoned".to_string()))
}

impl CloseOnDrop {
    /// For a command channel: a drop also sends the interrupt signal, so a
    /// running command is asked to stop.
    pub(crate) fn interrupt_on_drop(&mut self) {
        self.interrupt = true;
    }

    /// Hands the channel over; nothing is closed then.
    pub(crate) fn into_inner(mut guard: Self) -> Channel<Msg> {
        guard
            .channel
            .take()
            .expect("the channel is only taken here, once")
    }
}

impl std::ops::Deref for CloseOnDrop {
    type Target = Channel<Msg>;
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
        let Some(channel) = self.channel.take() else {
            return;
        };
        let interrupt = self.interrupt;
        // Best effort: the channel or the session may already be gone, and a
        // channel the server has closed ignores all of this.
        crate::sftp_tap::spawn_pump(self.spawner.as_ref(), "ssh-channel-close", async move {
            if interrupt {
                let _ = channel.signal(russh::Sig::INT).await;
                let _ = channel.eof().await;
            }
            let _ = channel.close().await;
        });
    }
}
