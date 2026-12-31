//! The terminals of a session (issue #2241): each has its own id, command
//! channel and actor task.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use ssh_manager_core::sync::lock_tolerating_poison;
use tokio::sync::mpsc;
use tokio_util::sync::{CancellationToken, DropGuard};
#[cfg(any(test, feature = "test-support"))]
use uuid::Uuid;

use super::{TerminalCommand, TERMINAL_COMMAND_CAPACITY};
use crate::error::{CommandError, CommandResult};
use crate::ids::TerminalId;

/// How long closing waits for the actors to end their shells.
const CLOSE_WAIT: Duration = Duration::from_secs(3);

/// The open terminals of one session.
#[derive(Default)]
pub struct Terminals {
    inner: StdMutex<Inner>,
}

#[derive(Default)]
struct Inner {
    open: HashMap<TerminalId, Slot>,
    /// Tells apart two uses of the same id.
    next_ticket: u64,
    /// Connection (transport epoch) of the latest opened shell, and how many
    /// shells have been opened on it.
    shells_opened: (u64, u64),
}

struct Slot {
    ticket: u64,
    /// `None` while the shell is still being opened.
    actor: Option<ActorHandle>,
}

/// Dropping it ends the actor and its shell.
struct ActorHandle {
    commands: mpsc::Sender<TerminalCommand>,
    close: CancellationToken,
    done: CancellationToken,
}

impl Drop for ActorHandle {
    fn drop(&mut self) {
        self.close.cancel();
    }
}

/// An id claimed for a shell that is being opened. Dropping it without
/// [`Self::activate`] frees the id.
pub struct TerminalReservation {
    session: Arc<super::Session>,
    id: TerminalId,
    ticket: u64,
    activated: bool,
}

/// What the actor of one terminal holds.
pub struct TerminalSeat {
    pub(super) id: TerminalId,
    pub(super) ticket: u64,
    pub(super) commands: mpsc::Receiver<TerminalCommand>,
    /// Cancelled when the terminal is closed.
    pub(super) close: CancellationToken,
    /// Signals the end of the actor when dropped.
    pub(super) done: DropGuard,
}

impl TerminalReservation {
    /// Makes the terminal addressable. `None` if it was closed while its
    /// shell was opening; that shell must then be closed.
    pub fn activate(mut self) -> Option<TerminalSeat> {
        let (commands, receiver) = mpsc::channel(TERMINAL_COMMAND_CAPACITY);
        let close = CancellationToken::new();
        let done = CancellationToken::new();
        let mut inner = lock_tolerating_poison(&self.session.conn.terminals.inner);
        let slot = inner.open.get_mut(&self.id)?;
        if slot.ticket != self.ticket {
            return None;
        }
        slot.actor = Some(ActorHandle {
            commands,
            close: close.clone(),
            done: done.clone(),
        });
        self.activated = true;
        Some(TerminalSeat {
            id: self.id,
            ticket: self.ticket,
            commands: receiver,
            close,
            done: done.drop_guard(),
        })
    }
}

impl Drop for TerminalReservation {
    fn drop(&mut self) {
        if !self.activated {
            self.session.conn.terminals.release(self.id, self.ticket);
        }
    }
}

impl Terminals {
    /// Claims `id` in `session`; an id that is already open is refused.
    pub fn reserve(
        session: &Arc<super::Session>,
        id: TerminalId,
    ) -> CommandResult<TerminalReservation> {
        let mut inner = lock_tolerating_poison(&session.conn.terminals.inner);
        if inner.open.contains_key(&id) {
            return Err(CommandError::with_code(
                "A terminal with this id is already open",
                "TERMINAL_ID_IN_USE",
            ));
        }
        inner.next_ticket += 1;
        let ticket = inner.next_ticket;
        inner.open.insert(
            id,
            Slot {
                ticket,
                actor: None,
            },
        );
        Ok(TerminalReservation {
            session: Arc::clone(session),
            id,
            ticket,
            activated: false,
        })
    }

    /// The command channel of an open terminal.
    pub fn sender(&self, id: TerminalId) -> CommandResult<mpsc::Sender<TerminalCommand>> {
        lock_tolerating_poison(&self.inner)
            .open
            .get(&id)
            .and_then(|slot| slot.actor.as_ref())
            .map(|actor| actor.commands.clone())
            .ok_or_else(|| {
                CommandError::with_code("Dieses Terminal ist nicht geöffnet", "TERMINAL_NOT_OPEN")
            })
    }

    /// Ids of the terminals that are open or opening.
    pub fn ids(&self) -> Vec<TerminalId> {
        lock_tolerating_poison(&self.inner)
            .open
            .keys()
            .copied()
            .collect()
    }

    /// Removes the entry of `id` if it still belongs to `ticket`.
    pub(super) fn release(&self, id: TerminalId, ticket: u64) {
        let mut inner = lock_tolerating_poison(&self.inner);
        if inner
            .open
            .get(&id)
            .is_some_and(|slot| slot.ticket == ticket)
        {
            inner.open.remove(&id);
        }
    }

    /// How many shells have been opened on connection `epoch`.
    pub(super) fn shells_opened_on(&self, epoch: u64) -> u64 {
        match lock_tolerating_poison(&self.inner).shells_opened {
            (latest, count) if latest == epoch => count,
            _ => 0,
        }
    }

    /// Records a shell opened on connection `epoch`.
    pub(super) fn note_shell_opened(&self, epoch: u64) {
        let mut inner = lock_tolerating_poison(&self.inner);
        inner.shells_opened = match inner.shells_opened {
            (latest, count) if latest == epoch => (epoch, count + 1),
            _ => (epoch, 1),
        };
    }

    /// Ends one terminal. Unknown and already closed ids are harmless.
    pub async fn close(&self, id: TerminalId) {
        let removed = lock_tolerating_poison(&self.inner).open.remove(&id);
        wait_for_end(removed.into_iter()).await;
    }

    /// Ends all terminals and waits (bounded) until their shells are closed.
    pub async fn close_all(&self) {
        let removed = self.take_all();
        wait_for_end(removed.into_iter()).await;
    }

    /// Ends all terminals without waiting, for paths that drop the session.
    pub fn discard_all(&self) {
        drop(self.take_all());
    }

    fn take_all(&self) -> Vec<Slot> {
        lock_tolerating_poison(&self.inner)
            .open
            .drain()
            .map(|(_, slot)| slot)
            .collect()
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Terminals {
    /// A terminal for a test that spawns the actor itself.
    pub fn seat_for_tests(
        session: &Arc<super::Session>,
    ) -> (TerminalId, mpsc::Sender<TerminalCommand>, TerminalSeat) {
        let id = Uuid::new_v4();
        let seat = Self::reserve(session, id)
            .expect("fresh id")
            .activate()
            .expect("just reserved");
        let sender = session.conn.terminals.sender(id).expect("just activated");
        (id, sender, seat)
    }
}

async fn wait_for_end(slots: impl Iterator<Item = Slot>) {
    // Dropping a handle tells its actor to end.
    let done: Vec<CancellationToken> = slots
        .filter_map(|slot| slot.actor.map(|actor| actor.done.clone()))
        .collect();
    let all = async {
        for token in &done {
            token.cancelled().await;
        }
    };
    if tokio::time::timeout(CLOSE_WAIT, all).await.is_err() {
        tracing::warn!("a terminal shell did not close in time");
    }
}
