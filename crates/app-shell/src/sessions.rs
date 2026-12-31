//! Issue #816: the one public way to close an open session completely.
//!
//! [`close_session`] revokes the elevated file-browser channel, removes the
//! session's local path grants, rejects a pending confirmation, cancels a
//! running AI command and waits for it, disconnects the transport, sends the
//! `Disconnected` status event and removes the edit-copy directory — in that
//! order. The `disconnect` command, the backup import ([`AppOpenSessions`])
//! and any embedding app crate or extension use this path and no other.
//!
//! **Embedding crates must not** call `SessionManager::remove` themselves:
//! it skips the revocation of the elevated channel and the other steps, so a
//! "closed" session would keep an elevated channel or grants alive. A guard
//! test scans the sources for such calls (Spec 0084, A2.1).
//!
//! The elevated-channel registry itself stays crate-private; only this
//! complete sequence is public.

use ssh_manager_core::sync::lock_tolerating_poison;
use std::sync::Arc;
use std::time::Duration;

use app_logic::events::{emit_connection_status_changed, ConnectionStatus, EventEmitter};
use app_logic::local_path_grants::LocalPathGrants;
use app_logic::session::{Session, SessionManager};
use app_logic::state::{AppState, SessionId};
use app_logic::tasks::TaskSupervisor;
use tauri::{AppHandle, Manager, Runtime};

use crate::elevated_sftp::ElevatedSftpRegistry;
use crate::event_emitter::TauriEventEmitter;

/// Upper bound for each of "running command winds down" and "transport
/// disconnects", so closing never hangs on a dead connection.
const CLOSE_STEP_TIMEOUT: Duration = Duration::from_secs(2);

/// How long closing waits for the session's background tasks to end.
const SESSION_TASKS_TIMEOUT: Duration = Duration::from_secs(2);

/// Everything the close sequence touches, borrowed from the app state.
pub(crate) struct CloseContext<'a> {
    pub(crate) sessions: &'a SessionManager,
    pub(crate) elevated: &'a ElevatedSftpRegistry,
    pub(crate) grants: &'a LocalPathGrants,
    pub(crate) mcp_sessions: &'a app_logic::mcp_sessions::McpSessionRegistry,
    pub(crate) confirmations: &'a app_logic::confirmation::ConfirmationRegistry<
        app_logic::state::ActionId,
        app_logic::dto::ActionUserDecision,
    >,
    pub(crate) cancellations:
        &'a app_logic::confirmation::ConfirmationRegistry<app_logic::state::ActionId, ()>,
    pub(crate) emitter: &'a dyn EventEmitter,
    /// Issue #881: owner of the session scope that is cancelled on close.
    pub(crate) tasks: &'a TaskSupervisor,
    /// Issue #1632: told when an MCP session closes (Spec 0028, §11).
    pub(crate) mcp_extensions: Option<&'a mcp_server::ExtensionSet>,
}

impl<'a> CloseContext<'a> {
    pub(crate) fn new(
        state: &'a AppState,
        elevated: &'a ElevatedSftpRegistry,
        grants: &'a LocalPathGrants,
        emitter: &'a dyn EventEmitter,
        tasks: &'a TaskSupervisor,
    ) -> Self {
        Self {
            sessions: &state.sessions,
            elevated,
            grants,
            mcp_sessions: &state.mcp.sessions,
            confirmations: &state.pending_action_confirmations,
            cancellations: &state.running_command_cancellations,
            emitter,
            tasks,
            mcp_extensions: None,
        }
    }

    pub(crate) fn with_mcp_extensions(mut self, ext: &'a mcp_server::ExtensionSet) -> Self {
        self.mcp_extensions = Some(ext);
        self
    }

    /// Issue #1632: after the session's actions were cancelled and its tasks
    /// ended, the MCP extensions learn that the MCP session is gone.
    async fn notify_mcp_session_closed(
        &self,
        session_id: SessionId,
        info: Option<app_logic::mcp_sessions::McpSessionInfo>,
    ) {
        let (Some(ext), Some(info)) = (self.mcp_extensions, info) else {
            return;
        };
        let client = info.client_name;
        let key = mcp_server::McpSessionKey::new(Some(info.server_id), client.as_deref());
        ext.notify_session_closed(
            &mcp_server::McpCallContext::new(key, client).with_session_instance(Some(
                mcp_server::McpSessionInstance::new(session_id.as_u128()),
            )),
        )
        .await;
    }

    async fn close_task_scope(&self, session_id: SessionId) {
        // `close_session_scope` already logs laggards (names only).
        self.tasks
            .close_session_scope(session_id, SESSION_TASKS_TIMEOUT)
            .await;
    }

    /// The full close sequence. Returns the removed session (`None` if there
    /// was none — a pending MCP session entry is still cleaned up then).
    pub(crate) async fn close(&self, session_id: SessionId) -> Option<Arc<Session>> {
        // Spec 0084, A2.1: session AND elevated channel go in this one
        // call; nothing else calls `SessionManager::remove`.
        let mcp_info = self.mcp_sessions.info(session_id);
        let session = self.elevated.remove_session(self.sessions, session_id);
        // Issue #356: closing ends automatic reconnect attempts.
        if let Some(session) = &session {
            session.conn.auto_reconnect.stop();
        }
        // Issue #89: local path grants expire with their session.
        self.grants.remove_session(session_id);
        // Spec 0017 §5 / Spec 0104 §5: reject the pending confirmation
        // before disconnecting (fail closed); also ends an MCP session when
        // no `Session` was found (closed during the host-key dialog).
        app_logic::session::reject_pending_confirmation_on_close(
            session_id,
            session.as_deref(),
            self.mcp_sessions,
            self.confirmations,
        );
        let Some(session) = session else {
            // No `Session` (closed during the host-key dialog): nothing is
            // known to run, but the scope is closed all the same.
            self.close_task_scope(session_id).await;
            self.notify_mcp_session_closed(session_id, mcp_info).await;
            return None;
        };

        // Best-effort from here: a failing disconnect (connection already
        // dead) never keeps the session open; it is already removed.
        // Issue #328: cancel a running AI command (Spec 0027) and give it a
        // moment to wind down before disconnecting.
        session.transport.mark_closed();
        if let Some(action_id) = session.transport.running_action() {
            let _ = self.cancellations.resolve(&action_id, ());
        }
        let _ = tokio::time::timeout(CLOSE_STEP_TIMEOUT, session.transport.wait_until_idle()).await;
        // Issue #881: the elevated channel is revoked and the confirmation
        // rejected above; now the session's background tasks (terminal
        // actor, connection watch, SFTP pumps, auto-reconnect, MCP action
        // task) are cancelled and awaited.
        self.close_task_scope(session_id).await;
        self.notify_mcp_session_closed(session_id, mcp_info).await;
        // Issue #1505: after the scope closed, so events of the cancelled action task
        // reach the observers before the end.
        // Issue #1507: a connection that was already lost reported that.
        if *lock_tolerating_poison(&session.conn.status) == ConnectionStatus::Connected {
            session
                .emit_connection(
                    app_logic::activity::ConnectionChange::Disconnected(
                        app_logic::activity::DisconnectReason::User,
                    ),
                    app_logic::activity::ActivitySource::User,
                )
                .await;
        }
        session
            .emit_session_ended(app_logic::activity::SessionEndReason::Closed)
            .await;
        let _ = tokio::time::timeout(CLOSE_STEP_TIMEOUT, async {
            session.transport.lock().await.disconnect().await
        })
        .await;
        // Ends every terminal without a second status event.
        session.conn.terminals.discard_all();

        tracing::info!(session_id = %session_id, "session disconnected");
        emit_connection_status_changed(
            self.emitter,
            session_id,
            ConnectionStatus::Disconnected,
            None,
        );

        // Spec 0054, part 4, item 6: leftover "open locally" copies of this
        // session. Best-effort; the directory usually does not exist.
        if let Ok(dir) = crate::commands::edit_session_dir(session_id) {
            let _ = tokio::fs::remove_dir_all(dir).await;
        }
        Some(session)
    }
}

/// Closes the session completely (see the module docs) and returns the
/// removed `Session` for callers with disconnect-specific follow-up work.
pub(crate) async fn close_session_returning<R: Runtime>(
    app: &AppHandle<R>,
    session_id: SessionId,
) -> Option<Arc<Session>> {
    let state = app.state::<AppState>();
    let elevated = app.state::<ElevatedSftpRegistry>();
    let grants = app.state::<LocalPathGrants>();
    let emitter = TauriEventEmitter(app.clone());
    let tasks = app.state::<Arc<TaskSupervisor>>();
    let mcp_extensions = app.try_state::<Arc<mcp_server::ExtensionSet>>();
    let mut ctx = CloseContext::new(&state, &elevated, &grants, &emitter, &tasks);
    if let Some(ext) = &mcp_extensions {
        ctx = ctx.with_mcp_extensions(ext);
    }
    ctx.close(session_id).await
}

/// The only supported way for an embedding app crate or extension to close
/// an open session. Runs the complete sequence (elevated channel revoked,
/// local path grants removed, pending confirmation rejected, running command
/// cancelled and drained, transport disconnected, `Disconnected` event,
/// edit-copy directory removed). Returns `true` if a session was closed.
///
/// Never remove sessions with `SessionManager::remove` instead.
pub async fn close_session<R: Runtime>(app: &AppHandle<R>, session_id: SessionId) -> bool {
    close_session_returning(app, session_id).await.is_some()
}

/// Implements [`app_logic::backup::OpenSessions`] for the backup import: it
/// closes every open session except the local pseudo-server through
/// [`close_session`].
pub struct AppOpenSessions<R: Runtime = tauri::Wry> {
    app: AppHandle<R>,
}

impl<R: Runtime> AppOpenSessions<R> {
    pub fn new(app: AppHandle<R>) -> Self {
        Self { app }
    }
}

#[async_trait::async_trait]
impl<R: Runtime> app_logic::backup::OpenSessions for AppOpenSessions<R> {
    fn affected(&self) -> usize {
        self.app.state::<AppState>().sessions.affected()
    }
    async fn close_affected(&self) {
        let state = self.app.state::<AppState>();
        let elevated = self.app.state::<ElevatedSftpRegistry>();
        let grants = self.app.state::<LocalPathGrants>();
        let emitter = TauriEventEmitter(self.app.clone());
        let tasks = self.app.state::<Arc<TaskSupervisor>>();
        let mcp_extensions = self.app.try_state::<Arc<mcp_server::ExtensionSet>>();
        let mut ctx = CloseContext::new(&state, &elevated, &grants, &emitter, &tasks);
        if let Some(ext) = &mcp_extensions {
            ctx = ctx.with_mcp_extensions(ext);
        }
        close_all_remote(&ctx).await;
    }
}

/// Closes every open session except the local pseudo-server (nil server
/// id), each through the full close sequence.
pub(crate) async fn close_all_remote(ctx: &CloseContext<'_>) {
    let ids: Vec<SessionId> = ctx
        .sessions
        .snapshot()
        .into_iter()
        .filter(|entry| !entry.server_id.0.is_nil())
        .map(|entry| entry.session_id)
        .collect();
    for id in ids {
        ctx.close(id).await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use app_logic::confirmation::ConfirmationRegistry;
    use app_logic::dto::ActionUserDecision;
    use app_logic::events::TestEmitter;
    use app_logic::mcp_sessions::McpSessionRegistry;
    use app_logic::state::ActionId;
    use async_trait::async_trait;
    use ssh_manager_core::ssh::{
        CommandOutput, InteractiveShell, PtySize, SftpSession, SshError, SshTransport,
    };

    use super::*;
    use crate::elevated_sftp::enable;
    use crate::file_ops::OpKind;
    use crate::test_support::elevation::{access, fixture, working_transport, ElevationFixture};

    /// Everything a close touches besides the fixture's sessions/registry.
    struct Rig {
        f: ElevationFixture,
        grants: LocalPathGrants,
        mcp: McpSessionRegistry,
        confirmations: ConfirmationRegistry<ActionId, ActionUserDecision>,
        cancellations: ConfirmationRegistry<ActionId, ()>,
        emitter: TestEmitter,
        tasks: TaskSupervisor,
    }

    impl Rig {
        fn new(transport: Box<dyn SshTransport>) -> Self {
            Self {
                f: fixture(transport),
                grants: LocalPathGrants::new(),
                mcp: McpSessionRegistry::new(),
                confirmations: ConfirmationRegistry::new(),
                cancellations: ConfirmationRegistry::new(),
                emitter: TestEmitter::default(),
                tasks: TaskSupervisor::new(),
            }
        }

        fn ctx(&self) -> CloseContext<'_> {
            CloseContext {
                sessions: &self.f.sessions,
                elevated: &self.f.registry,
                grants: &self.grants,
                mcp_sessions: &self.mcp,
                confirmations: &self.confirmations,
                cancellations: &self.cancellations,
                emitter: &self.emitter,
                tasks: &self.tasks,
                mcp_extensions: None,
            }
        }
    }

    /// An elevated session with a grant, a pending confirmation and a
    /// running elevated file operation; returns the rig, the elevated slot,
    /// the operation guard and the receiver of the pending confirmation.
    async fn busy_rig() -> (
        Rig,
        crate::elevated_sftp::ElevatedSftpSlot,
        crate::file_ops::OpGuard,
        tokio::sync::oneshot::Receiver<ActionUserDecision>,
    ) {
        let rig = Rig::new(Box::new(working_transport()));
        enable(&rig.f.ctx(), "deploy", None, None, false, None, &access())
            .await
            .expect("precondition: enabling succeeds");
        let slot = rig
            .f
            .registry
            .slot(rig.f.session_id, &access())
            .expect("precondition: elevated slot");
        let op = rig.f.registry.ops().register(
            rig.f.session_id,
            uuid::Uuid::new_v4(),
            OpKind::Download,
            "/etc/shadow",
            true,
        );
        rig.grants
            .grant(rig.f.session_id, vec![std::env::temp_dir()]);
        assert!(rig
            .grants
            .check(rig.f.session_id, &std::env::temp_dir(), None)
            .is_ok());
        let action_id = uuid::Uuid::new_v4();
        let rx = rig.confirmations.register(action_id);
        *rig.f.session.conn.pending_action.lock().unwrap() = Some(action_id);
        // Close rejects every open confirmation (issue #2502), so the
        // waiter must be registered where the real guard registers it.
        rig.f
            .session
            .conn
            .open_actions
            .lock()
            .unwrap()
            .insert(action_id, app_logic::session::ConfirmationOrigin::Chat);
        (rig, slot, op, rx)
    }

    async fn assert_fully_closed(
        rig: &Rig,
        slot: &crate::elevated_sftp::ElevatedSftpSlot,
        op: &crate::file_ops::OpGuard,
        rx: tokio::sync::oneshot::Receiver<ActionUserDecision>,
    ) {
        assert!(slot.is_revoked(), "the elevated slot must be revoked");
        assert_eq!(
            op.handle().stop_reason(),
            Some(crate::file_ops::StopReason::Revoked),
            "elevated operations must be stopped with Revoked"
        );
        assert!(
            rig.f.registry.slot(rig.f.session_id, &access()).is_none(),
            "no elevated entry may survive its session"
        );
        assert!(rig.f.sessions.get(rig.f.session_id).is_none());
        assert!(
            rig.grants
                .check(rig.f.session_id, &std::env::temp_dir(), None)
                .is_err(),
            "local path grants must be gone"
        );
        assert!(
            matches!(rx.await, Ok(ActionUserDecision::Deny)),
            "the pending confirmation must be rejected"
        );
        assert!(
            rig.emitter
                .events
                .lock()
                .unwrap()
                .iter()
                .any(|(name, _)| name == "connection-status-changed"),
            "the status event must be sent"
        );
    }

    #[tokio::test]
    async fn test_close_revokes_channel_removes_grants_and_rejects_confirmation() {
        let (rig, slot, op, rx) = busy_rig().await;
        let closed = rig.ctx().close(rig.f.session_id).await;
        assert!(closed.is_some());
        assert_fully_closed(&rig, &slot, &op, rx).await;
    }

    /// Issue #1507: a user close reports the end of the connection by the
    /// user, then the end of the session; a session that was already lost
    /// reports no second disconnect.
    #[tokio::test]
    async fn test_close_emits_user_disconnect_then_session_ended() {
        use app_logic::activity::{
            ActivityEvent, ActivityEventKind, ActivityHub, ActivityObserver, ActivityReporting,
            ConnectionChange, DisconnectReason, ServerSnapshot, SessionEndReason,
        };
        #[derive(Default)]
        struct Rec(std::sync::Mutex<Vec<ActivityEventKind>>);
        impl ActivityObserver for Rec {
            fn on_event(&self, event: &ActivityEvent) {
                self.0.lock().unwrap().push(event.kind.clone());
            }
        }
        let rec = Arc::new(Rec::default());
        let hub = Arc::new(ActivityHub::new_inline_for_tests(vec![rec.clone()]));
        let snapshot = ServerSnapshot {
            id: "s".into(),
            name: "n".into(),
            host: "h".into(),
            port: 22,
            user: "u".into(),
            group_ids: vec![],
            group_names: vec![],
            tags: vec![],
        };
        let rig = Rig::new(Box::new(working_transport()));
        let open_id = SessionId::new_v4();
        let lost_id = SessionId::new_v4();
        for id in [open_id, lost_id] {
            let session =
                app_logic::test_support::session_with_transport(Box::new(working_transport()))
                    .with_activity_reporting(ActivityReporting::new(
                        &hub,
                        id.to_string(),
                        snapshot.clone(),
                    ));
            rig.f.sessions.insert(id, Arc::new(session));
        }
        *rig.f
            .sessions
            .get(lost_id)
            .unwrap()
            .conn
            .status
            .lock()
            .unwrap() = app_logic::events::ConnectionStatus::Disconnected;

        assert!(rig.ctx().close(open_id).await.is_some());
        assert_eq!(
            *rec.0.lock().unwrap(),
            vec![
                ActivityEventKind::Connection {
                    change: ConnectionChange::Disconnected(DisconnectReason::User)
                },
                ActivityEventKind::SessionEnded {
                    reason: SessionEndReason::Closed
                },
            ]
        );
        rec.0.lock().unwrap().clear();
        assert!(rig.ctx().close(lost_id).await.is_some());
        assert_eq!(
            *rec.0.lock().unwrap(),
            vec![ActivityEventKind::SessionEnded {
                reason: SessionEndReason::Closed
            }]
        );
    }

    /// Issue #816: the import path used to skip the grants (and the running
    /// command). It now goes through the same close.
    #[tokio::test]
    async fn test_backup_import_close_affected_does_the_full_close() {
        let (rig, slot, op, rx) = busy_rig().await;
        // The local pseudo-server (nil server id) is skipped; this fixture
        // session has a real server id.
        close_all_remote(&rig.ctx()).await;
        assert_fully_closed(&rig, &slot, &op, rx).await;
    }

    /// Issue #974: `close_all_remote` closes every remote session but leaves
    /// the local pseudo-server session (nil server id) open and untouched.
    #[tokio::test]
    async fn test_close_all_remote_keeps_the_local_pseudo_server_session() {
        let (rig, slot, op, rx) = busy_rig().await;
        let local = Arc::new(
            app_logic::test_support::session_with_transport_and_server_id(
                Box::new(working_transport()),
                app_logic::dto::LOCAL_SERVER_ID,
            ),
        );
        let local_id = SessionId::new_v4();
        rig.f.sessions.insert(local_id, local);
        rig.grants.grant(local_id, vec![std::env::temp_dir()]);

        close_all_remote(&rig.ctx()).await;

        assert_fully_closed(&rig, &slot, &op, rx).await;
        assert!(
            rig.f.sessions.get(local_id).is_some(),
            "the pseudo-server session must stay in the registry"
        );
        assert!(
            rig.grants
                .check(local_id, &std::env::temp_dir(), None)
                .is_ok(),
            "the pseudo-server session's grants must stay"
        );
        let events = rig.emitter.events.lock().unwrap();
        let status_events = events
            .iter()
            .filter(|(name, _)| name == "connection-status-changed")
            .count();
        assert_eq!(
            status_events, 1,
            "only the remote session gets a status event"
        );
        let local_text = local_id.to_string();
        assert!(
            events
                .iter()
                .all(|(_, payload)| !payload.to_string().contains(&local_text)),
            "no event may mention the pseudo-server session"
        );
    }

    #[tokio::test]
    async fn test_close_of_unknown_session_returns_none() {
        let rig = Rig::new(Box::new(working_transport()));
        assert!(rig.ctx().close(uuid::Uuid::new_v4()).await.is_none());
        assert!(rig.f.sessions.get(rig.f.session_id).is_some());
    }

    /// Issue #1632: closing an MCP session tells the MCP extensions, with
    /// the key the session's calls carry; a user session tells nobody.
    #[tokio::test]
    async fn test_close_of_mcp_session_notifies_mcp_extensions() {
        struct Closed(std::sync::Mutex<Vec<mcp_server::McpCallContext>>);
        #[async_trait]
        impl mcp_server::McpExtension for Closed {
            async fn on_session_closed(&self, ctx: mcp_server::McpCallContext) {
                self.0.lock().unwrap().push(ctx);
            }
        }
        let ext = Arc::new(Closed(Default::default()));
        let set = mcp_server::ExtensionSet::new(vec![ext.clone()]);
        let rig = Rig::new(Box::new(working_transport()));
        let server_id = ssh_manager_core::shared::ServerId::new();
        let key = app_logic::mcp_sessions::McpSessionKey::new(server_id, Some("agent"));
        let mcp_session = uuid::Uuid::new_v4();
        rig.mcp.register(&key, mcp_session).unwrap();

        // A user session: nobody is told.
        let mut ctx = rig.ctx();
        ctx.mcp_extensions = Some(&set);
        ctx.close(rig.f.session_id).await;
        assert!(ext.0.lock().unwrap().is_empty());

        // The MCP session (no `Session` object found): told once.
        ctx.close(mcp_session).await;
        let got = ext.0.lock().unwrap().clone();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].client_name(), Some("agent"));
        assert_eq!(
            got[0].session_key(),
            &mcp_server::McpSessionKey::new(Some(server_id), Some("agent"))
        );
        // Issue #2224: the instance is the one the session's calls carry.
        assert_eq!(
            got[0].session_instance(),
            Some(mcp_server::McpSessionInstance::new(mcp_session.as_u128()))
        );
    }

    struct OrderTransport {
        idle: Arc<AtomicBool>,
        disconnected_while_busy: Arc<AtomicBool>,
    }

    #[async_trait]
    impl SshTransport for OrderTransport {
        async fn execute(&mut self, _c: &str) -> Result<CommandOutput, SshError> {
            unreachable!()
        }
        async fn open_shell(&mut self, _s: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
            unreachable!()
        }
        async fn open_sftp_via_exec(&mut self, _c: &str) -> Result<Box<dyn SftpSession>, SshError> {
            unreachable!()
        }
        async fn disconnect(&mut self) -> Result<(), SshError> {
            if !self.idle.load(Ordering::SeqCst) {
                self.disconnected_while_busy.store(true, Ordering::SeqCst);
            }
            Ok(())
        }
    }

    /// Issue #816: a close (as run by the backup import) while an AI command
    /// runs cancels it and waits for it to wind down before disconnecting.
    #[tokio::test]
    async fn test_close_cancels_running_command_and_waits_for_idle_before_disconnect() {
        let idle = Arc::new(AtomicBool::new(false));
        let busy = Arc::new(AtomicBool::new(false));
        let rig = Rig::new(Box::new(OrderTransport {
            idle: idle.clone(),
            disconnected_while_busy: busy.clone(),
        }));
        let action_id = uuid::Uuid::new_v4();
        let cancelled = rig.cancellations.register(action_id);
        let session = rig.f.session.clone();
        let (idle2, session2) = (idle.clone(), session.clone());
        let command = tokio::spawn(async move {
            let slot = session2.transport.begin_command(action_id).await;
            cancelled.await.expect("the command must be cancelled");
            // Winding down takes a moment; the close must wait for it.
            tokio::task::yield_now().await;
            idle2.store(true, Ordering::SeqCst);
            drop(slot);
        });
        // The command must hold its slot before the close starts.
        while session.transport.running_action().is_none() {
            tokio::task::yield_now().await;
        }
        tokio::time::timeout(Duration::from_secs(10), close_all_remote(&rig.ctx()))
            .await
            .expect("close must finish");
        command.await.unwrap();
        assert!(idle.load(Ordering::SeqCst));
        assert!(
            !busy.load(Ordering::SeqCst),
            "the transport must not be disconnected before the command is idle"
        );
    }

    /// Transport whose commands never end on their own. With `split` it
    /// supports split start (issue #328) and a started command does not
    /// hold the transport; without, `execute_streaming` holds it until
    /// cancelled.
    struct HangingTransport {
        split: bool,
        started: Arc<AtomicBool>,
        cancelled: Arc<AtomicBool>,
    }

    struct HangingExec;

    #[async_trait]
    impl ssh_manager_core::ssh::RunningExec for HangingExec {
        async fn run(
            self: Box<Self>,
            _cancel: tokio::sync::oneshot::Receiver<()>,
            _sink: ssh_manager_core::ssh::ExecOutputSink,
        ) -> Result<ssh_manager_core::ssh::ExecOutcome, SshError> {
            std::future::pending().await
        }
    }

    #[async_trait]
    impl SshTransport for HangingTransport {
        async fn execute(&mut self, _c: &str) -> Result<CommandOutput, SshError> {
            self.started.store(true, Ordering::SeqCst);
            std::future::pending().await
        }
        async fn execute_streaming(
            &mut self,
            _c: &str,
            _stdin: Option<&[u8]>,
            cancel: tokio::sync::oneshot::Receiver<()>,
            _sink: ssh_manager_core::ssh::ExecOutputSink,
        ) -> Result<ssh_manager_core::ssh::ExecOutcome, SshError> {
            self.started.store(true, Ordering::SeqCst);
            let _ = cancel.await;
            self.cancelled.store(true, Ordering::SeqCst);
            Ok(ssh_manager_core::ssh::ExecOutcome {
                output: CommandOutput {
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                    exit_code: None,
                    truncated: false,
                },
                cancelled: true,
                sudo_password_written: None,
            })
        }
        async fn start_exec(
            &mut self,
            _c: &str,
            _stdin: Option<&[u8]>,
        ) -> Result<Option<Box<dyn ssh_manager_core::ssh::RunningExec>>, SshError> {
            if self.split {
                self.started.store(true, Ordering::SeqCst);
                Ok(Some(Box::new(HangingExec)))
            } else {
                Ok(None)
            }
        }
        async fn open_shell(&mut self, _s: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
            unreachable!()
        }
        async fn open_sftp_via_exec(&mut self, _c: &str) -> Result<Box<dyn SftpSession>, SshError> {
            unreachable!()
        }
        async fn disconnect(&mut self) -> Result<(), SshError> {
            Ok(())
        }
    }

    /// Issue #923: a disconnect while an AI command runs on a transport
    /// WITHOUT split start (the command holds the transport lock) returns
    /// within 2 s and cancels the command.
    #[tokio::test]
    async fn test_close_during_command_on_transport_without_split_start_is_prompt() {
        let started = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::new(AtomicBool::new(false));
        let rig = Rig::new(Box::new(HangingTransport {
            split: false,
            started: started.clone(),
            cancelled: cancelled.clone(),
        }));
        let action_id = uuid::Uuid::new_v4();
        let cancel_rx = rig.cancellations.register(action_id);
        let session = rig.f.session.clone();
        let command = tokio::spawn(async move {
            // Same shape as the AI command path: slot, then transport.
            let _slot = session.transport.begin_command(action_id).await;
            let (sink, _chunks) = ssh_manager_core::ssh::exec_output_channel();
            let mut transport = session.transport.lock().await;
            transport
                .execute_streaming("sleep 1000", None, cancel_rx, sink)
                .await
        });
        while !started.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
        let begun = std::time::Instant::now();
        let closed =
            tokio::time::timeout(Duration::from_secs(2), rig.ctx().close(rig.f.session_id))
                .await
                .expect("close must return within 2 s");
        assert!(closed.is_some());
        assert!(begun.elapsed() < Duration::from_secs(2));
        let outcome = command.await.unwrap().unwrap();
        assert!(outcome.cancelled, "the command must be cancelled");
        assert!(cancelled.load(Ordering::SeqCst));
    }

    /// Issue #923: a disconnect during the elevation probe returns within
    /// 2 s — the probe holds the transport lock only until its command has
    /// started (split start), so the disconnect step does not wait for it.
    ///
    /// Runs on a paused (virtual) clock: the elapsed time is measured in
    /// virtual time, which only advances when the runtime is idle, so
    /// scheduler or filesystem delay on a slow runner cannot trip the bound,
    /// while a held transport lock still shows up as the full step timeout.
    #[tokio::test(start_paused = true)]
    async fn test_close_during_elevation_probe_is_prompt() {
        let started = Arc::new(AtomicBool::new(false));
        let rig = Rig::new(Box::new(HangingTransport {
            split: true,
            started: started.clone(),
            cancelled: Arc::new(AtomicBool::new(false)),
        }));
        let session = rig.f.session.clone();
        let probe =
            tokio::spawn(
                async move { crate::elevated_sftp::run_probe(&session, "sudo -n -l").await },
            );
        while !started.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
        let begun = tokio::time::Instant::now();
        let closed = rig.ctx().close(rig.f.session_id).await;
        assert!(closed.is_some());
        // The disconnect step alone would take the full 2 s step timeout if
        // the probe held the transport lock.
        assert!(
            begun.elapsed() < Duration::from_millis(1500),
            "close took {:?}",
            begun.elapsed()
        );
        probe.abort();
    }

    // ---- Guard (Spec 0084, A2.1): nobody but the close path removes sessions.

    /// Workspace-relative paths allowed to call `SessionManager::remove`:
    /// the single removal point, the manager's own definition and the MCP
    /// session map (a different map that happens to be called `sessions`).
    const REMOVE_ALLOWLIST: &[&str] = &[
        "app-shell/src/elevated_sftp.rs",
        // Holds the scan itself (its self-test plants call text).
        "app-shell/src/sessions.rs",
        "app-logic/src/session/mod.rs",
        "app-logic/src/session/manager.rs",
        "app-logic/src/mcp_sessions.rs",
    ];

    fn is_test_file(rel: &str) -> bool {
        let name = rel.rsplit('/').next().unwrap_or(rel);
        rel.contains("/tests/")
            || name == "tests.rs"
            || name == "test_support.rs"
            || name.ends_with("_tests.rs")
    }

    /// Calls of `SessionManager::remove` in `source` (whitespace-insensitive,
    /// so a call split over lines is found too).
    fn removes_session(source: &str) -> bool {
        let compact: String = source.chars().filter(|c| !c.is_whitespace()).collect();
        compact.contains("sessions.remove(") || compact.contains("SessionManager::remove(")
    }

    fn rust_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if path.file_name().is_some_and(|n| n != "target") {
                    rust_files(&path, out);
                }
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    #[test]
    fn test_guard_scan_finds_a_planted_remove_call() {
        assert!(removes_session("state.sessions.remove(id);"));
        assert!(removes_session("state\n    .sessions\n    .remove(id);"));
        assert!(removes_session("SessionManager::remove(&m, id)"));
        assert!(!removes_session("registry.remove_session(&sessions, id);"));
    }

    #[test]
    fn test_only_the_close_path_removes_sessions() {
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut files = Vec::new();
        rust_files(&crates, &mut files);
        assert!(files.len() > 100, "the scan must see the workspace sources");
        let mut offenders = Vec::new();
        for file in files {
            let rel = file
                .strip_prefix(&crates)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if is_test_file(&rel) || REMOVE_ALLOWLIST.contains(&rel.as_str()) {
                continue;
            }
            if removes_session(&std::fs::read_to_string(&file).unwrap()) {
                offenders.push(rel);
            }
        }
        assert!(
            offenders.is_empty(),
            "SessionManager::remove must only be called by ElevatedSftpRegistry::remove_session \
             (use app_shell::sessions::close_session): {offenders:?}"
        );
    }

    /// Shell fed from a channel: `read` blocks until a chunk arrives.
    struct ChannelShell(tokio::sync::mpsc::Receiver<Vec<u8>>);

    #[async_trait]
    impl InteractiveShell for ChannelShell {
        async fn write(&mut self, _data: &[u8]) -> Result<(), SshError> {
            Ok(())
        }
        async fn read(&mut self) -> Result<Vec<u8>, SshError> {
            Ok(self.0.recv().await.unwrap_or_default())
        }
        async fn resize(&mut self, _size: PtySize) -> Result<(), SshError> {
            Ok(())
        }
    }

    fn output_events(emitter: &TestEmitter) -> usize {
        emitter
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|(name, _)| name == "terminal-output")
            .count()
    }

    /// Issue #881: closing a session ends its terminal actor and connection
    /// watch (`running_in == 0`), and the actor emits no further output.
    #[tokio::test(start_paused = true)]
    async fn test_close_ends_session_tasks_and_terminal_output() {
        let rig = Rig::new(Box::new(working_transport()));
        let id = rig.f.session_id;
        let scope = rig.tasks.session_scope(id);
        let actor_events = Arc::new(TestEmitter::default());
        let (chunk_tx, chunk_rx) = tokio::sync::mpsc::channel(16);
        let (_, _cmd_tx, seat) = app_logic::session::Terminals::seat_for_tests(&rig.f.session);
        let (_, _second_tx, second_seat) =
            app_logic::session::Terminals::seat_for_tests(&rig.f.session);
        let (_second_chunk_tx, second_chunks) = tokio::sync::mpsc::channel(1);
        app_logic::session::spawn_terminal_actor(
            id,
            rig.f.session.clone(),
            app_logic::session::OpenedOn::capture(&rig.f.session),
            Box::new(ChannelShell(second_chunks)),
            second_seat,
            actor_events.clone(),
            &scope,
        );
        app_logic::session::spawn_terminal_actor(
            id,
            rig.f.session.clone(),
            app_logic::session::OpenedOn::capture(&rig.f.session),
            Box::new(ChannelShell(chunk_rx)),
            seat,
            actor_events.clone(),
            &scope,
        );
        let (_loss_tx, loss_rx) = tokio::sync::watch::channel(None);
        app_logic::session::spawn_connection_watch(
            id,
            &rig.f.session,
            loss_rx,
            actor_events.clone(),
            &scope,
        );
        assert_eq!(rig.tasks.running_in(id), 3);

        chunk_tx.send(b"before".to_vec()).await.unwrap();
        // Output is coalesced (issue #922): it arrives after the interval.
        tokio::time::sleep(app_logic::session::TERMINAL_COALESCE_INTERVAL * 2).await;
        assert_eq!(output_events(&actor_events), 1);

        assert!(rig.ctx().close(id).await.is_some());
        assert_eq!(rig.tasks.running_in(id), 0);
        // Issue #2241: no terminal stays registered.
        assert!(rig.f.session.conn.terminals.ids().is_empty());

        // The shell would deliver more; nobody reads it any more.
        let _ = chunk_tx.send(b"after".to_vec()).await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert_eq!(output_events(&actor_events), 1);
    }

    /// Issue #922: a burst of 10,000 one-byte chunks is merged into few
    /// `terminal-output` events (at most one per interval window); the
    /// concatenated payloads equal the input.
    #[tokio::test(start_paused = true)]
    async fn test_terminal_output_is_coalesced_without_loss() {
        use base64::Engine as _;
        let rig = Rig::new(Box::new(working_transport()));
        let id = rig.f.session_id;
        let scope = rig.tasks.session_scope(id);
        let events = Arc::new(TestEmitter::default());
        let (chunk_tx, chunk_rx) = tokio::sync::mpsc::channel(16);
        let (_, _cmd_tx, seat) = app_logic::session::Terminals::seat_for_tests(&rig.f.session);
        app_logic::session::spawn_terminal_actor(
            id,
            rig.f.session.clone(),
            app_logic::session::OpenedOn::capture(&rig.f.session),
            Box::new(ChannelShell(chunk_rx)),
            seat,
            events.clone(),
            &scope,
        );
        let input: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        let started = tokio::time::Instant::now();
        for b in &input {
            chunk_tx.send(vec![*b]).await.unwrap();
        }
        // Everything was sent within one virtual instant; wait for the flush.
        tokio::time::sleep(app_logic::session::TERMINAL_COALESCE_INTERVAL * 2).await;
        let windows = (started.elapsed().as_millis() / 16 + 1) as usize;
        let payloads: Vec<Vec<u8>> = events
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|(name, _)| name == "terminal-output")
            .map(|(_, p)| {
                base64::engine::general_purpose::STANDARD
                    .decode(p["data"].as_str().unwrap())
                    .unwrap()
            })
            .collect();
        assert!(payloads.len() <= windows, "{} events", payloads.len());
        assert!(payloads.len() < 100);
        assert_eq!(payloads.concat(), input);
    }

    /// Issue #881: the auto-reconnect run is a session-scope task; closing
    /// the session during a backoff wait (virtual time) ends it.
    #[tokio::test(start_paused = true)]
    async fn test_close_cancels_task_waiting_in_backoff() {
        let rig = Rig::new(Box::new(working_transport()));
        let id = rig.f.session_id;
        let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
        let (alive_tx, alive_rx) = tokio::sync::oneshot::channel::<()>();
        // Not the session's own stop handle: `close` stops that one, and the
        // point here is that the scope alone ends the run.
        let stop = Arc::new(app_logic::auto_reconnect::StopHandle::default());
        let attempts = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counted = attempts.clone();
        rig.tasks
            .session_scope(id)
            .spawn("auto-reconnect", async move {
                let _alive = alive_tx;
                // The real run: every attempt fails retryably, so it sits in
                // a backoff wait (2, 4, 8, 15 … s) most of the time.
                app_logic::auto_reconnect::run_auto_reconnect(
                    Duration::from_secs(3600),
                    &stop,
                    move |_| {
                        let _ = started_tx.send(());
                    },
                    || {
                        counted.fetch_add(1, Ordering::SeqCst);
                        async { app_logic::auto_reconnect::AttemptResult::Retry }
                    },
                )
                .await;
            });
        // Virtual time runs through two attempts and into the next backoff.
        tokio::time::sleep(Duration::from_secs(7)).await;
        assert!(started_rx.try_recv().is_ok(), "an attempt has started");
        assert_eq!(rig.tasks.running_in(id), 1);

        assert!(rig.ctx().close(id).await.is_some());

        assert_eq!(rig.tasks.running_in(id), 0);
        // The future was dropped, not left waiting: its sender is gone.
        assert!(alive_rx.await.is_err());
        let before = attempts.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            before,
            "no attempt after close"
        );
    }
}
