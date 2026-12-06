//! What the server of a session offers: interactive shell, command
//! execution, SFTP (issue #1666). Set once at connect (`connect::
//! capability_probes`), refined while the session runs (the terminal opens or
//! ends at once, SFTP is re-opened after a reconnect) and published through
//! a watch channel so that a change is announced exactly once.

use ssh_manager_core::ssh::ConnectionLossWatch;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex as StdMutex;
use tokio::sync::watch;

use ssh_manager_core::sync::lock_tolerating_poison;

/// Whether the server gives this login an interactive shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellCapability {
    Available,
    Unavailable,
    /// Not known until the terminal opens.
    Unknown,
}

/// The capabilities of a session. `exec == false` also means that the shell
/// is unavailable and that elevated file access is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionCapabilities {
    pub shell: ShellCapability,
    /// The server runs commands (`uname -a` answered within the time limit).
    pub exec: bool,
    /// The normal SFTP channel is open.
    pub sftp: bool,
    /// `sftp` runs over an exec channel because the subsystem is not offered.
    pub sftp_via_exec: bool,
}

impl SessionCapabilities {
    /// The state of a session before any probe ran (also what a session
    /// built by a test starts with): everything works as before this
    /// feature existed.
    pub const ASSUMED: Self = Self {
        shell: ShellCapability::Unknown,
        exec: true,
        sftp: false,
        sftp_via_exec: false,
    };
}

/// Capability state of a session: the current value, its change channel and
/// what the terminal actor needs to tell "the shell ended at once" from "the
/// connection is gone".
pub struct CapabilityState {
    tx: watch::Sender<SessionCapabilities>,
    /// Loss signal of the current connection; replaced by a reconnect.
    loss_watch: StdMutex<Option<ConnectionLossWatch>>,
    /// Set by terminal input; read by the terminal actor of the next shell.
    pub(super) shell_input_seen: AtomicBool,
}

impl CapabilityState {
    pub(super) fn new(initial: SessionCapabilities) -> Self {
        Self {
            tx: watch::channel(initial).0,
            loss_watch: StdMutex::new(None),
            shell_input_seen: AtomicBool::new(false),
        }
    }

    pub(super) fn get(&self) -> SessionCapabilities {
        *self.tx.borrow()
    }

    pub(super) fn subscribe(&self) -> watch::Receiver<SessionCapabilities> {
        self.tx.subscribe()
    }

    /// Applies `change`; the watchers are notified only if the value changed.
    pub(super) fn update(&self, change: impl FnOnce(&mut SessionCapabilities)) -> bool {
        self.tx.send_if_modified(|caps| {
            let before = *caps;
            change(caps);
            *caps != before
        })
    }

    pub(super) fn set_loss_watch(&self, watch: Option<ConnectionLossWatch>) {
        *lock_tolerating_poison(&self.loss_watch) = watch;
    }

    pub(super) fn loss_watch(&self) -> Option<ConnectionLossWatch> {
        lock_tolerating_poison(&self.loss_watch).clone()
    }

    pub(super) fn note_input(&self) {
        self.shell_input_seen.store(true, Ordering::Relaxed);
    }

    pub(super) fn reset_input(&self) {
        self.shell_input_seen.store(false, Ordering::Relaxed);
    }

    pub(super) fn input_seen(&self) -> bool {
        self.shell_input_seen.load(Ordering::Relaxed)
    }
}
