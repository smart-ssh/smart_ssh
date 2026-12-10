//! What the server of a session offers: interactive shell, command
//! execution, SFTP (issue #1666). Set once at connect (`capability_probes`), refined while the session runs (the terminal opens or
//! ends at once, SFTP is re-opened after a reconnect) and published through
//! a watch channel so that a change is announced exactly once.

use ssh_manager_core::ssh::ConnectionLossWatch;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex as StdMutex;
use tokio::sync::watch;

use ssh_manager_core::sync::lock_tolerating_poison;

use super::SessionId;
use crate::events::EventEmitter;
use serde::Serialize;
use ssh_manager_core::ssh::SftpSession;
use std::sync::Arc;

/// Whether the server gives this login an interactive shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellCapability {
    Available,
    Unavailable,
    /// Not known until the terminal opens.
    Unknown,
}

/// The capabilities of a session. `exec == false` means that no shell is
/// expected either (`shell` stays `Unknown` only for a server that offers
/// neither SFTP nor a refusal of the shell) and that elevated file access is
/// off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionCapabilities {
    pub shell: ShellCapability,
    /// The server runs commands: the exec request was not refused, no probe
    /// hung and `uname -a` did not end with exit 0 and no output.
    pub exec: bool,
    /// The normal SFTP channel is open (opened by the connect, the reconnect
    /// or the lazy open of a file action; cleared when an open fails).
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
    /// The current `shell == Unavailable` came only from the "ends at once"
    /// heuristic of the terminal actor, which a connection loss that was
    /// reported late can fake. Cleared by any other verdict.
    shell_verdict_from_early_end: AtomicBool,
}

impl CapabilityState {
    pub(super) fn new(initial: SessionCapabilities) -> Self {
        Self {
            tx: watch::channel(initial).0,
            loss_watch: StdMutex::new(None),
            shell_input_seen: AtomicBool::new(false),
            shell_verdict_from_early_end: AtomicBool::new(false),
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

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct SessionCapabilitiesChangedPayload {
    session_id: SessionId,
    capabilities: crate::dto::SessionCapabilitiesDto,
}

/// Issue #1666: `session-capabilities-changed` — what the server of a
/// session offers (shell, command execution, SFTP) changed. Sent on every
/// change after the session exists, not at connect; `session_capabilities` and
/// `list_sessions` give the initial value.
fn emit_session_capabilities_changed(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    capabilities: SessionCapabilities,
) {
    crate::events::emit(
        emitter,
        crate::event_names::SESSION_CAPABILITIES_CHANGED,
        &SessionCapabilitiesChangedPayload {
            session_id,
            capabilities: capabilities.into(),
        },
    );
}

/// Issue #1666: announces every change of the session's capabilities as
/// `session-capabilities-changed`. One task per session; it ends with the
/// session (the sender lives in it). A reconnect keeps the same session, so
/// the task keeps running.
pub fn spawn_capabilities_watch(
    session_id: SessionId,
    session: &super::Session,
    emitter: Arc<dyn EventEmitter>,
    tasks: &crate::tasks::TaskScope,
) {
    let mut watch = session.capabilities.subscribe();
    tasks.spawn("capabilities-watch", async move {
        while watch.changed().await.is_ok() {
            let capabilities = *watch.borrow_and_update();
            emit_session_capabilities_changed(emitter.as_ref(), session_id, capabilities);
        }
    });
}

impl super::Session {
    /// Issue #1666: records the probe results of the connect; only at
    /// construction. Later changes go through [`Self::update_capabilities`].
    pub fn with_capabilities(
        self,
        capabilities: SessionCapabilities,
        loss_watch: Option<ssh_manager_core::ssh::ConnectionLossWatch>,
    ) -> Self {
        self.capabilities.update(|c| *c = capabilities);
        self.capabilities.set_loss_watch(loss_watch);
        self
    }

    /// Issue #1666: puts the SFTP channel opened during connect in place,
    /// before the session is shared — through the one fill point
    /// [`NormalSftpGuard::install`] (Spec 0085, A3.2).
    pub(crate) async fn install_connect_sftp(&self, sftp: Box<dyn SftpSession>) {
        self.lock_sftp().await.install(sftp);
    }

    /// Issue #1666: opens the normal SFTP channel on the new transport of a
    /// reconnect, the way the connect did (subsystem, else over exec), so a
    /// server that only offers SFTP over exec keeps its file browser. Runs
    /// from the reconnect and not lazily, because the lazy open serves AI
    /// file actions and must not start a process on the server.
    pub(super) async fn reopen_sftp_after_reconnect(&self) {
        let exec = self.capabilities().exec;
        let mut locks = self.locks();
        let (mut guard, transport) = locks.sftp_then_transport_if_closed().await;
        let Some(mut transport) = transport else {
            return;
        };
        let fallback = crate::sftp_open::Fallback::for_exec(exec);
        let opened = crate::sftp_open::open_sftp(&mut *transport, fallback).await;
        match opened {
            Ok((sftp, via_exec)) => {
                guard.install(sftp);
                self.update_capabilities(|c| {
                    c.sftp = true;
                    c.sftp_via_exec = via_exec;
                });
            }
            Err(_) => {
                self.update_capabilities(|c| {
                    c.sftp = false;
                    c.sftp_via_exec = false;
                });
            }
        }
    }

    /// Issue #1834: records the shell verdict of a refused shell/PTY request
    /// (or an opened shell). Such a verdict survives a reconnect.
    pub(crate) fn record_shell_verdict(&self, shell: ShellCapability) -> bool {
        self.capabilities
            .shell_verdict_from_early_end
            .store(false, Ordering::SeqCst);
        self.update_capabilities(|c| c.shell = shell)
    }

    /// Issue #1834: records `shell = Unavailable` because the shell ended at
    /// once; [`Self::forget_early_end_shell_verdict`] takes it back.
    pub(crate) fn record_shell_unavailable_from_early_end(&self) -> bool {
        // Flag first: a reconnect in between must not keep the verdict.
        self.capabilities
            .shell_verdict_from_early_end
            .store(true, Ordering::SeqCst);
        self.update_capabilities(|c| c.shell = ShellCapability::Unavailable)
    }

    /// Issue #1834: a reconnect replaces the connection the early end was
    /// seen on, so a verdict that only the early-end heuristic set goes back
    /// to unknown (the next terminal tries again). Verdicts of the connect
    /// check or of a refused request stay.
    pub(super) fn forget_early_end_shell_verdict(&self) -> bool {
        if !self
            .capabilities
            .shell_verdict_from_early_end
            .swap(false, Ordering::SeqCst)
        {
            return false;
        }
        self.update_capabilities(|c| {
            if c.shell == ShellCapability::Unavailable {
                c.shell = ShellCapability::Unknown;
            }
        })
    }

    /// Issue #1666: what the server of this session offers.
    pub fn capabilities(&self) -> SessionCapabilities {
        self.capabilities.get()
    }

    /// Issue #1666: changes the capabilities; `session-capabilities-changed`
    /// follows through [`spawn_capabilities_watch`] if the value changed.
    /// Returns whether it did.
    pub(crate) fn update_capabilities(
        &self,
        change: impl FnOnce(&mut SessionCapabilities),
    ) -> bool {
        self.capabilities.update(change)
    }
}

impl From<SessionCapabilities> for crate::dto::SessionCapabilitiesDto {
    fn from(c: SessionCapabilities) -> Self {
        use crate::dto::ShellCapabilityDto;
        Self {
            shell: match c.shell {
                ShellCapability::Available => ShellCapabilityDto::Available,
                ShellCapability::Unavailable => ShellCapabilityDto::Unavailable,
                ShellCapability::Unknown => ShellCapabilityDto::Unknown,
            },
            exec: c.exec,
            sftp: c.sftp,
            sftp_via_exec: c.sftp_via_exec,
        }
    }
}
