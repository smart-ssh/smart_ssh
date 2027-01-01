use std::collections::VecDeque;

use async_trait::async_trait;
use russh::client::Msg;
use russh::{ChannelMsg, ChannelReadHalf, ChannelWriteHalf};
use ssh_manager_core::ssh::{InteractiveShell, PtySize, SshError};

use crate::error::map_session_russh_error;
use crate::request_reply::ReplayChannel;

/// PTY-Shell für den interaktiven Modus (Spec 0005, Abschnitt 4).
///
/// Implementiert `core::ssh::InteractiveShell` — der `core`-Trait nutzt
/// `async-trait` (Boxing, damit er als `Box<dyn InteractiveShell>` nutzbar
/// bleibt), daher hier ebenfalls `#[async_trait]` auf dem Impl-Block. Das
/// ist bewusst anders als bei `russh::client::Handler` (s. `crate::handler`,
/// `tests/fixtures/test_server.rs` in den Integrationstests): `russh`s eigene Traits nutzen
/// natives `async fn` in Traits (kein Boxing nötig, da `russh` sie nicht als
/// Trait-Objekt verwendet) — beide Stile koexistieren in dieser Crate, je
/// nachdem, wessen Trait gerade implementiert wird.
pub(crate) struct RusshShell {
    /// Messages that arrived before the reply to the shell request.
    early: VecDeque<ChannelMsg>,
    /// `None` once closed.
    receiver: Option<ChannelReadHalf>,
    sender: ChannelWriteHalf<Msg>,
}

impl RusshShell {
    pub(crate) fn new(channel: ReplayChannel) -> Self {
        let (early, receiver, sender) = channel.split();
        Self {
            early,
            receiver: Some(receiver),
            sender,
        }
    }

    async fn next_msg(&mut self) -> Option<ChannelMsg> {
        let receiver = self.receiver.as_mut()?;
        match self.early.pop_front() {
            Some(msg) => Some(msg),
            None => receiver.wait().await,
        }
    }
}

#[async_trait]
impl InteractiveShell for RusshShell {
    async fn write(&mut self, data: &[u8]) -> Result<(), SshError> {
        self.sender
            .data_bytes(data.to_vec())
            .await
            .map_err(map_session_russh_error)
    }

    async fn read(&mut self) -> Result<Vec<u8>, SshError> {
        loop {
            match self.next_msg().await {
                Some(ChannelMsg::Data { data }) => return Ok(data.to_vec()),
                Some(ChannelMsg::ExtendedData { data, .. }) => return Ok(data.to_vec()),
                Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) | None => return Ok(Vec::new()),
                // Andere Channel-Nachrichten (z. B. ExitStatus) sind für den
                // rohen Tastatur-/Bildschirm-Stream irrelevant — überspringen
                // und auf die nächste Nachricht warten.
                Some(_) => continue,
            }
        }
    }

    /// Issue #2241: a russh channel is not closed by dropping it. The receive
    /// half goes first: while its buffer is full, the connection's task waits
    /// for room and never gets to the close.
    async fn close(&mut self) -> Result<(), SshError> {
        self.receiver = None;
        self.early.clear();
        self.sender.close().await.map_err(map_session_russh_error)
    }

    async fn resize(&mut self, size: PtySize) -> Result<(), SshError> {
        self.sender
            .window_change(u32::from(size.cols), u32::from(size.rows), 0, 0)
            .await
            .map_err(map_session_russh_error)
    }
}
