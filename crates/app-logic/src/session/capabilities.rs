//! What a session offers: interactive shell, command execution, SFTP
//! (issue #1666). Mostly properties of the server; the missing shell of a
//! profile set to "File transfer only" is the user's choice. Set at connect
//! (`capability_probes`), refined while the session runs (the terminal opens or
//! ends at once, SFTP is re-opened after a reconnect, "File transfer only"
//! saved later switches exec and the shell off, never on again) and published through
//! a watch channel so that a change is announced exactly once.

use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::watch;

use super::SessionId;
use crate::events::EventEmitter;
use serde::Serialize;
use ssh_manager_core::ssh::{InteractiveShell, PtySize, SftpSession, SshError};
use std::sync::Arc;

/// Whether the server gives this login an interactive shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellCapability {
    Available,
    Unavailable,
    /// Not known until the terminal opens.
    Unknown,
}

/// The capabilities of a session: server properties, plus the profile choice
/// `file_transfer_only` (no shell by choice; once set it stays for the life of
/// the session, and it switches `exec` and `shell` off even if the server
/// offers them). `exec == false` means that no shell is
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
    /// The server profile is set to "File transfer only": a missing shell is
    /// the user's choice, not a property of the server. Set at connect; turned on later
    /// by [`super::Session::apply_file_transfer_only`], never turned off.
    pub file_transfer_only: bool,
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
        file_transfer_only: false,
    };
}

/// Capability state of a session: the current value, its change channel and
/// the input flag the terminal actor needs to tell "the shell ended at once"
/// from "the user quit".
pub struct CapabilityState {
    tx: watch::Sender<SessionCapabilities>,
    /// Set by terminal input; read by the terminal actor of the next shell.
    pub(super) shell_input_seen: AtomicBool,
    /// The current `shell == Unavailable` came only from the "ends at once"
    /// heuristic of the terminal actor, which a connection loss that was
    /// reported late can fake. Cleared by any other verdict and by a
    /// reconnect; changed only together with `shell`, under the watch lock.
    shell_verdict_from_early_end: AtomicBool,
    /// The server gave a definitive "no" to the `sftp` subsystem
    /// ([`SshError::SftpUnavailable`]); the per-message retry of the SFTP open
    /// stops until a reconnect or an open that works.
    sftp_subsystem_refused: AtomicBool,
}

impl CapabilityState {
    pub(super) fn new(initial: SessionCapabilities) -> Self {
        Self {
            tx: watch::channel(initial).0,
            shell_input_seen: AtomicBool::new(false),
            shell_verdict_from_early_end: AtomicBool::new(false),
            sftp_subsystem_refused: AtomicBool::new(false),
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

    /// Sets the shell value and its origin marker in one step under the
    /// watch lock, so a concurrent [`Self::forget_early_end_shell_verdict`]
    /// sees either both or neither. An early-end verdict does not overwrite
    /// an existing `Unavailable` (that one keeps its origin).
    fn set_shell_verdict(&self, shell: ShellCapability, from_early_end: bool) -> bool {
        self.tx.send_if_modified(|caps| {
            let before = *caps;
            if caps.file_transfer_only {
                // The user's choice outranks every later verdict (#2337).
                caps.shell = ShellCapability::Unavailable;
                self.shell_verdict_from_early_end
                    .store(false, Ordering::SeqCst);
            } else if from_early_end {
                if caps.shell != ShellCapability::Unavailable {
                    caps.shell = ShellCapability::Unavailable;
                    self.shell_verdict_from_early_end
                        .store(true, Ordering::SeqCst);
                }
            } else {
                caps.shell = shell;
                self.shell_verdict_from_early_end
                    .store(false, Ordering::SeqCst);
            }
            *caps != before
        })
    }

    /// Issue #2337: "File transfer only" is on. Sets the capabilities and
    /// clears the early-end marker under one watch lock, so a reconnect never
    /// takes the verdict back.
    fn apply_file_transfer_only(&self) -> bool {
        self.tx.send_if_modified(|caps| {
            let before = *caps;
            caps.exec = false;
            caps.shell = ShellCapability::Unavailable;
            caps.file_transfer_only = true;
            self.shell_verdict_from_early_end
                .store(false, Ordering::SeqCst);
            *caps != before
        })
    }

    /// Takes back a verdict that only the early-end heuristic set; clears
    /// the marker and the value under the same watch lock. Never for a
    /// session that is file transfer only (#2337).
    fn forget_early_end_shell_verdict(&self) -> bool {
        self.tx.send_if_modified(|caps| {
            if caps.file_transfer_only {
                return false;
            }
            if !self
                .shell_verdict_from_early_end
                .swap(false, Ordering::SeqCst)
            {
                return false;
            }
            if caps.shell == ShellCapability::Unavailable {
                caps.shell = ShellCapability::Unknown;
                return true;
            }
            false
        })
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
    pub fn with_capabilities(self, capabilities: SessionCapabilities) -> Self {
        self.capabilities.update(|c| *c = capabilities);
        self
    }

    /// Issue #1666: puts the SFTP channel opened during connect in place,
    /// before the session is shared — through the one fill point
    /// [`NormalSftpGuard::install`] (Spec 0085, A3.2).
    pub(crate) async fn install_connect_sftp(&self, sftp: Box<dyn SftpSession>) {
        self.lock_sftp().await.install(sftp);
    }

    /// Issue #1666: opens the normal SFTP channel if none is open, installs
    /// it and records the outcome in the capabilities (also a failed open:
    /// `sftp` is then cleared). The one place for "take the locks, open,
    /// install, update the flags"; lock order as in `docs/architecture.md`
    /// (SFTP channel first, transport second). `fallback` says whether the
    /// open may fall back to exec: the lazy open of a file action passes
    /// `SubsystemOnly` so it never starts a process on the server. The open
    /// itself is bounded by what `deadline` has left; waiting for the locks
    /// is not (the caller bounds that if it needs to).
    pub(crate) async fn open_normal_sftp(
        &self,
        fallback: crate::sftp_open::Fallback,
        deadline: crate::check_deadline::CheckDeadline,
    ) -> Result<(), SshError> {
        let mut locks = self.locks();
        let (mut guard, transport) = locks.sftp_then_transport_if_closed().await;
        let Some(mut transport) = transport else {
            return Ok(());
        };
        match crate::sftp_open::open_sftp(&mut *transport, fallback, deadline).await {
            Ok((sftp, via_exec)) => {
                self.capabilities
                    .sftp_subsystem_refused
                    .store(false, Ordering::SeqCst);
                guard.install(sftp);
                self.update_capabilities(|c| {
                    c.sftp = true;
                    c.sftp_via_exec = via_exec;
                });
                Ok(())
            }
            Err(err) => {
                self.capabilities.sftp_subsystem_refused.store(
                    matches!(err, SshError::SftpUnavailable(_)),
                    Ordering::SeqCst,
                );
                self.update_capabilities(|c| {
                    c.sftp = false;
                    c.sftp_via_exec = false;
                });
                Err(err)
            }
        }
    }

    /// Issue #1846: before the tools and prompt of a chat message are built,
    /// gives a missing SFTP channel one more try (subsystem only: no command,
    /// exec channel or shell is opened) — unless the server has already given a definitive "no"
    /// (connect, an earlier retry). The time of the whole attempt, locks
    /// included, is bounded by `PROBE_TIMEOUT`. Never an error: on any
    /// failure `sftp` stays cleared and the file tools stay hidden.
    pub async fn retry_sftp_open_for_tools(&self) {
        if self.capabilities().sftp
            || self
                .capabilities
                .sftp_subsystem_refused
                .load(Ordering::SeqCst)
        {
            return;
        }
        let deadline = crate::check_deadline::CheckDeadline::start();
        let Some(limit) = deadline.limit() else {
            return;
        };
        let open = self.open_normal_sftp(crate::sftp_open::Fallback::SubsystemOnly, deadline);
        match tokio::time::timeout(limit, open).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                tracing::debug!(error = %err, "sftp retry before the chat turn failed");
            }
            Err(_) => tracing::debug!("sftp retry before the chat turn timed out"),
        }
    }

    /// Issue #1846: the connect already got the server's definitive "no" to
    /// the `sftp` subsystem; only at construction, like
    /// [`Self::with_capabilities`].
    pub fn with_sftp_subsystem_refused(self, refused: bool) -> Self {
        self.capabilities
            .sftp_subsystem_refused
            .store(refused, Ordering::SeqCst);
        self
    }

    /// Issue #1834: records the shell verdict of a refused shell/PTY request
    /// (or an opened shell). Such a verdict survives a reconnect.
    pub(crate) fn record_shell_verdict(&self, shell: ShellCapability) -> bool {
        self.capabilities.set_shell_verdict(shell, false)
    }

    /// Issue #1834: records `shell = Unavailable` because the shell ended at
    /// once. That is a guess (a late-reported connection loss can fake it),
    /// so [`Self::forget_early_end_shell_verdict`] takes it back at the next
    /// reconnect. A verdict that is already `Unavailable` keeps its origin.
    pub(crate) fn record_shell_unavailable_from_early_end(&self) -> bool {
        self.capabilities
            .set_shell_verdict(ShellCapability::Unavailable, true)
    }

    /// Issue #1834: a reconnect replaces the connection the early end was
    /// seen on, so a verdict that only the early-end heuristic set goes back
    /// to unknown (the next terminal tries again). Verdicts of the connect
    /// check or of a refused request stay.
    pub(super) fn forget_early_end_shell_verdict(&self) -> bool {
        self.capabilities.forget_early_end_shell_verdict()
    }

    /// Issue #1666: opens the normal SFTP channel on the new transport of a
    /// reconnect, the way the connect did (subsystem, else over exec), so a
    /// server that only offers SFTP over exec keeps its file browser. Runs
    /// from the reconnect and not lazily, because the lazy open serves AI
    /// file actions and must not start a process on the server. A failure
    /// only clears the flags; the file browser reports it on use.
    pub(super) async fn reopen_sftp_after_reconnect(&self) {
        self.capabilities
            .sftp_subsystem_refused
            .store(false, Ordering::SeqCst);
        let fallback = crate::sftp_open::Fallback::for_exec(self.capabilities().exec);
        let _ = self
            .open_normal_sftp(fallback, crate::check_deadline::CheckDeadline::start())
            .await;
    }

    /// Issue #1666: opens an interactive shell on the transport and records
    /// the outcome in the capabilities. A shell known to be unavailable is not
    /// tried; the answer is the same error the server would give.
    ///
    /// Also returns the connection the shell was opened on, captured under
    /// the transport lock the open holds, so a reconnect cannot land between
    /// the capture and the open (issue #2219).
    pub(crate) async fn open_shell_on(
        &self,
        size: PtySize,
    ) -> Result<(Box<dyn InteractiveShell>, super::OpenedOn), SshError> {
        let caps = self.capabilities();
        if caps.file_transfer_only {
            return Err(super::shell_off());
        }
        if caps.shell == ShellCapability::Unavailable {
            return Err(SshError::ShellUnavailable(
                "the server offers no interactive shell for this login".to_string(),
            ));
        }
        // Issue #2337: the transport's latch refuses the request if the
        // setting is saved while this waits for the lock or for the server.
        let opened = {
            let mut transport = self.transport.lock().await;
            let on = super::OpenedOn::capture(self);
            transport.open_shell(size).await.map(|shell| (shell, on))
        };
        match &opened {
            Ok(_) => {
                self.record_shell_verdict(ShellCapability::Available);
            }
            Err(SshError::ShellUnavailable(_)) => {
                self.record_shell_verdict(ShellCapability::Unavailable);
            }
            Err(_) => {}
        }
        opened
    }

    /// Issue #2337: the profile of this session's server was saved (or is
    /// found on a reconnect) with "File transfer only" on: command execution
    /// and the terminal stop now. Capabilities go to `exec = false`,
    /// `shell = Unavailable`, `file_transfer_only = true` (announced through
    /// the capability channel), a running command is cancelled, an open
    /// terminal is dropped and the command shell is reset to `Other`. One way only: turning the setting off never calls
    /// this and never loosens an open session (issue #2292).
    pub fn apply_file_transfer_only(&self) {
        // First the latch: from here on no request that runs something is
        // issued on any transport of this server's latch. The capabilities
        // below say why.
        self.transport.exec_latch().close();
        self.capabilities.apply_file_transfer_only();
        // A command that is running right now is cancelled like a click on
        // "Cancel"; `running_action` is read after the capability was set, so
        // a command that starts later is refused by its own exec check.
        if let Some(action_id) = self.transport.running_action() {
            let _ = self
                .conn
                .running_command_cancellations
                .resolve(&action_id, ());
        }
        // Dropping the sender ends the terminal actor and with it the shell.
        *ssh_manager_core::sync::lock_tolerating_poison(&self.conn.terminal) = None;
        self.safety
            .store_command_shell(ssh_manager_core::ssh::CommandShell::Other);
    }

    /// Issue #2337: a save that closed the server's latch while this session
    /// was still connecting did not see it;
    /// [`super::SessionManager::insert`] calls this.
    pub fn apply_pending_file_transfer_only(&self) {
        if self.transport.exec_latch().is_closed() {
            self.apply_file_transfer_only();
        }
    }

    /// Issue #2337: registers the command channel of a freshly opened
    /// terminal, unless "File transfer only" was applied while the shell was
    /// opening. The check and the insert share the terminal lock, and
    /// [`Self::apply_file_transfer_only`] sets the capability before it takes
    /// that lock, so a terminal is either refused here or cleared there.
    pub fn install_terminal(
        &self,
        tx: tokio::sync::mpsc::Sender<super::TerminalCommand>,
    ) -> Result<(), SshError> {
        let mut slot = ssh_manager_core::sync::lock_tolerating_poison(&self.conn.terminal);
        if self.capabilities().file_transfer_only {
            return Err(super::shell_off());
        }
        *slot = Some(tx);
        Ok(())
    }

    /// Issue #2337: on a reconnect no exec request (shell probe, SFTP exec
    /// fallback) may reach a file-transfer-only connection; the capability is
    /// set before the SFTP reopen reads it. A session that already is file
    /// transfer only stays so, also if the profile turned the setting off
    /// again (issue #2292).
    pub(super) async fn probe_shell_on_reconnect(
        &self,
        transport: &mut dyn ssh_manager_core::ssh::SshTransport,
        file_transfer_only: bool,
    ) {
        if file_transfer_only {
            self.apply_file_transfer_only();
        } else if !self.capabilities().file_transfer_only {
            self.safety
                .reprobe_command_shell(transport, self.capabilities().exec)
                .await;
        }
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
            file_transfer_only: c.file_transfer_only,
        }
    }
}
