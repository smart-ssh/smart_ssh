//! A session channel that is closed on the server when nobody holds it any
//! more. Neither russh's `Channel` nor dropping a request future does that by
//! itself.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{ready, Context, Poll};

use russh::client::{Handle, Msg};
use russh::{Channel, ChannelWriteHalf};
use ssh_manager_core::ssh::TaskSpawner;

use crate::handler::ClientHandler;

/// Owns a session channel until it becomes a stream (issue #1846) or for as
/// long as it is used (issue #2337). Dropping it — on an error return, because
/// the caller abandoned a request, or because a terminal was dropped — asks
/// the server to close the channel.
pub(crate) struct CloseOnDrop {
    channel: Option<Channel<Msg>>,
    /// Set while [`Self::end`] sends, so that a drop in between still closes.
    ending: Option<ChannelWriteHalf<Msg>>,
    spawner: Option<TaskSpawner>,
    interrupt: bool,
}

type Opening = Pin<Box<dyn Future<Output = Result<Channel<Msg>, russh::Error>> + Send>>;

/// Opens a session channel that is guarded from the start. The open request is
/// issued by the caller's own polls, never by a task of its own, so whatever
/// gates those polls (the "File transfer only" latch) gates the request. Only
/// an open the caller abandons is moved to a task, which waits for the
/// server's confirmation and closes the channel.
///
/// russh's `channel_open_session` queues the request and waits for the
/// confirmation in one future. If the connection's queue has no room, the
/// request is still unqueued when the caller abandons it, and the task queues
/// it then; that channel is empty and is closed once the server confirms it.
pub(crate) async fn open_session(
    handle: &Arc<Handle<ClientHandler>>,
    spawner: Option<&TaskSpawner>,
) -> Result<CloseOnDrop, russh::Error> {
    let handle = handle.clone();
    PendingOpen {
        // Unconstrained: tokio's cooperative budget must not put the queuing
        // off to a later poll while the queue has room.
        opening: Some(Box::pin(tokio::task::unconstrained(async move {
            handle.channel_open_session().await
        }))),
        spawner: spawner.cloned(),
    }
    .await
}

struct PendingOpen {
    /// `None` once the open has ended.
    opening: Option<Opening>,
    spawner: Option<TaskSpawner>,
}

impl Future for PendingOpen {
    type Output = Result<CloseOnDrop, russh::Error>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let opening = self.opening.as_mut().expect("not polled after it ended");
        let opened = ready!(opening.as_mut().poll(cx));
        self.opening = None;
        Poll::Ready(opened.map(|channel| CloseOnDrop::new(channel, self.spawner.clone())))
    }
}

impl Drop for PendingOpen {
    fn drop(&mut self) {
        let Some(opening) = self.opening.take() else {
            return;
        };
        let spawner = self.spawner.clone();
        crate::sftp_tap::spawn_pump(self.spawner.as_ref(), "ssh-channel-open", async move {
            if let Ok(channel) = opening.await {
                drop(CloseOnDrop::new(channel, spawner));
            }
        });
    }
}

/// Drops the read side. A channel that is not read any more fills up, and then
/// russh's connection task waits on it and takes no further request, also not
/// the ones that would close this channel.
fn stop_reading(channel: Channel<Msg>) -> ChannelWriteHalf<Msg> {
    let (read, write) = channel.split();
    drop(read);
    write
}

/// Best effort: the channel or the session may already be gone, and a channel
/// the server has closed ignores all of this.
async fn send_close(channel: &ChannelWriteHalf<Msg>, interrupt: bool) {
    if interrupt {
        let _ = channel.signal(russh::Sig::INT).await;
    }
    let _ = channel.eof().await;
    let _ = channel.close().await;
}

impl CloseOnDrop {
    fn new(channel: Channel<Msg>, spawner: Option<TaskSpawner>) -> Self {
        Self {
            channel: Some(channel),
            ending: None,
            spawner,
            interrupt: false,
        }
    }

    /// Set for a command channel: closing it ([`Self::end`] or a drop) then
    /// sends the interrupt signal first, so a running command is asked to stop.
    pub(crate) fn interrupt_on_close(&mut self, interrupt: bool) {
        self.interrupt = interrupt;
    }

    /// Closes the channel now instead of on drop. Nothing more is read.
    pub(crate) async fn end(mut self) {
        let Some(channel) = self.channel.take() else {
            return;
        };
        let write = self.ending.insert(stop_reading(channel));
        send_close(write, self.interrupt).await;
        self.ending = None;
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
        self.channel
            .as_ref()
            .expect("present until end or into_inner")
    }
}

impl std::ops::DerefMut for CloseOnDrop {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.channel
            .as_mut()
            .expect("present until end or into_inner")
    }
}

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        let channel = self.channel.take().map(stop_reading);
        let Some(channel) = channel.or_else(|| self.ending.take()) else {
            return;
        };
        let interrupt = self.interrupt;
        crate::sftp_tap::spawn_pump(self.spawner.as_ref(), "ssh-channel-close", async move {
            send_close(&channel, interrupt).await;
        });
    }
}
