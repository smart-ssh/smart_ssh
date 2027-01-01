//! Issue #2241: several terminals in one session, each with its own id.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use ssh_manager_core::ssh::{
    CommandOutput, ConnectionLoss, InteractiveShell, PtySize, SftpSession, SshError, SshTransport,
};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::*;
use crate::error::CommandResult;
use crate::events::ConnectionStatus;
use crate::events::TestEmitter;
use crate::mcp_sessions::{McpSessionKey, McpSessionRegistry};
use crate::session::{Session, ShellCapability};
use crate::state::SessionId;
use crate::test_support::session_with_transport;

/// What the test sees of one shell.
#[derive(Clone)]
struct ShellProbe {
    /// Output of the shell; dropping it is EOF.
    out: Arc<StdMutex<Option<mpsc::UnboundedSender<Vec<u8>>>>>,
    writes: Arc<StdMutex<Vec<Vec<u8>>>>,
    resizes: Arc<StdMutex<Vec<(u16, u16)>>>,
    closed: Arc<AtomicBool>,
    dropped: Arc<AtomicBool>,
    /// While held, `close` does not return.
    close_gate: Arc<tokio::sync::Mutex<()>>,
}

impl ShellProbe {
    fn say(&self, text: &str) {
        let out = self.out.lock().unwrap();
        out.as_ref()
            .expect("shell already ended")
            .send(text.into())
            .expect("shell already dropped");
    }

    fn exit(&self) {
        self.out.lock().unwrap().take();
    }

    fn ended(&self) -> bool {
        self.closed.load(Ordering::SeqCst) && self.dropped.load(Ordering::SeqCst)
    }
}

struct FakeShell {
    rx: mpsc::UnboundedReceiver<Vec<u8>>,
    probe: ShellProbe,
}

impl Drop for FakeShell {
    fn drop(&mut self) {
        self.probe.dropped.store(true, Ordering::SeqCst);
    }
}

#[async_trait]
impl InteractiveShell for FakeShell {
    async fn write(&mut self, data: &[u8]) -> Result<(), SshError> {
        self.probe.writes.lock().unwrap().push(data.to_vec());
        Ok(())
    }
    async fn read(&mut self) -> Result<Vec<u8>, SshError> {
        Ok(self.rx.recv().await.unwrap_or_default())
    }
    async fn resize(&mut self, size: PtySize) -> Result<(), SshError> {
        let mut resizes = self.probe.resizes.lock().unwrap();
        resizes.push((size.cols, size.rows));
        Ok(())
    }
    async fn close(&mut self) -> Result<(), SshError> {
        let _open = self.probe.close_gate.lock().await;
        self.probe.closed.store(true, Ordering::SeqCst);
        Ok(())
    }
}

/// Hands out shells; refuses all further ones once `limit` are open.
struct FakeTransport {
    shells: Arc<StdMutex<Vec<ShellProbe>>>,
    limit: Arc<AtomicUsize>,
}

#[async_trait]
impl SshTransport for FakeTransport {
    async fn execute(&mut self, _: &str) -> Result<CommandOutput, SshError> {
        unreachable!("terminals run no command")
    }
    async fn open_shell(&mut self, _: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        let mut shells = self.shells.lock().unwrap();
        if shells.len() >= self.limit.load(Ordering::SeqCst) {
            return Err(SshError::ShellUnavailable("refused".into()));
        }
        let (out, rx) = mpsc::unbounded_channel();
        let probe = ShellProbe {
            out: Arc::new(StdMutex::new(Some(out))),
            writes: Default::default(),
            resizes: Default::default(),
            closed: Default::default(),
            dropped: Default::default(),
            close_gate: Default::default(),
        };
        shells.push(probe.clone());
        Ok(Box::new(FakeShell { rx, probe }))
    }
    async fn open_sftp(&mut self) -> Result<Box<dyn SftpSession>, SshError> {
        Err(SshError::ChannelError("no sftp".into()))
    }
    async fn open_sftp_via_exec(&mut self, _: &str) -> Result<Box<dyn SftpSession>, SshError> {
        Err(SshError::ChannelError("no sftp".into()))
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        Ok(())
    }
}

struct Rig {
    id: SessionId,
    sessions: SessionManager,
    mcp: McpSessionRegistry,
    session: Arc<Session>,
    emitter: Arc<TestEmitter>,
    supervisor: crate::tasks::TaskSupervisor,
    shells: Arc<StdMutex<Vec<ShellProbe>>>,
    limit: Arc<AtomicUsize>,
    /// How often the reconnect hook ran.
    reconnects: Arc<AtomicUsize>,
    loss: tokio::sync::watch::Sender<Option<ConnectionLoss>>,
}

async fn rig() -> Rig {
    let shells = Arc::new(StdMutex::new(Vec::new()));
    let limit = Arc::new(AtomicUsize::new(usize::MAX));
    let transport = FakeTransport {
        shells: shells.clone(),
        limit: limit.clone(),
    };
    let session = Arc::new(session_with_transport(Box::new(transport)));
    let (loss, watch) = tokio::sync::watch::channel(None);
    session.set_loss_watch_for_tests(Some(watch));
    let reconnects = Arc::new(AtomicUsize::new(0));
    let counter = reconnects.clone();
    session.conn.auto_reconnect.set_hook(Arc::new(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    }));
    let id = Uuid::new_v4();
    let sessions = SessionManager::new();
    sessions.insert(id, session.clone());
    Rig {
        id,
        sessions,
        mcp: McpSessionRegistry::default(),
        session,
        emitter: Arc::new(TestEmitter::default()),
        supervisor: crate::tasks::TaskSupervisor::new(),
        shells,
        limit,
        reconnects,
        loss,
    }
}

impl Rig {
    async fn open(&self, terminal: TerminalId) -> CommandResult<()> {
        open_terminal(
            &self.mcp,
            &self.sessions,
            self.id,
            terminal,
            self.emitter.clone(),
            || self.supervisor.session_scope(self.id),
        )
        .await
        .map(|_| ())
    }

    async fn opened(&self) -> (TerminalId, ShellProbe) {
        let terminal = Uuid::new_v4();
        self.open(terminal).await.expect("terminal opens");
        let probe = self.shells.lock().unwrap().last().cloned().unwrap();
        (terminal, probe)
    }

    async fn input(&self, terminal: TerminalId, data: &str) -> CommandResult<()> {
        let command = TerminalCommand::Write(data.into());
        let result = send_terminal_command(&self.sessions, self.id, terminal, command).await;
        settle().await;
        result
    }

    fn events(&self, name: &str) -> Vec<serde_json::Value> {
        self.emitter
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, payload)| payload.clone())
            .collect()
    }

    /// `(event name, terminal id)` of the terminal events, in order.
    fn terminal_events(&self) -> Vec<(String, String)> {
        self.emitter
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|(n, _)| n.starts_with("terminal-"))
            .map(|(n, p)| (n.clone(), p["terminalId"].as_str().unwrap().to_string()))
            .collect()
    }

    fn assert_connected(&self) {
        assert_eq!(
            *self.session.conn.status.lock().unwrap(),
            ConnectionStatus::Connected
        );
        assert!(self.events("connection-status-changed").is_empty());
        assert_eq!(self.reconnects.load(Ordering::SeqCst), 0);
    }

    fn running_tasks(&self) -> usize {
        self.supervisor.running_in(self.id)
    }
}

/// Lets the actors run, past the coalescing interval and the loss grace.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(500)).await;
}

#[tokio::test(start_paused = true)]
async fn test_input_resize_and_output_belong_to_their_terminal() {
    let rig = rig().await;
    let (a, shell_a) = rig.opened().await;
    let (b, shell_b) = rig.opened().await;

    rig.input(a, "to-a").await.unwrap();
    let resize = TerminalCommand::Resize(PtySize {
        cols: 100,
        rows: 30,
    });
    send_terminal_command(&rig.sessions, rig.id, b, resize)
        .await
        .unwrap();
    shell_b.say("from-b");
    settle().await;

    assert_eq!(*shell_a.writes.lock().unwrap(), vec![b"to-a".to_vec()]);
    assert!(shell_b.writes.lock().unwrap().is_empty());
    assert!(shell_a.resizes.lock().unwrap().is_empty());
    assert_eq!(*shell_b.resizes.lock().unwrap(), vec![(100, 30)]);
    let output = rig.events("terminal-output");
    assert_eq!(output.len(), 1);
    assert_eq!(output[0]["terminalId"], b.to_string());
    let data = base64::engine::general_purpose::STANDARD
        .decode(output[0]["data"].as_str().unwrap())
        .unwrap();
    assert_eq!(data, b"from-b");

    // An id only addresses a terminal of the given session.
    let other = self::rig().await;
    let err = other.input(a, "x").await.unwrap_err();
    assert_eq!(err.code, Some("TERMINAL_NOT_OPEN"));
}

#[tokio::test(start_paused = true)]
async fn test_an_open_id_is_refused_and_free_again_after_the_end() {
    let rig = rig().await;
    let (a, shell_a) = rig.opened().await;
    let err = rig.open(a).await.unwrap_err();
    assert_eq!(err.code, Some("TERMINAL_ID_IN_USE"));
    assert_eq!(rig.shells.lock().unwrap().len(), 1);
    rig.input(a, "still there").await.unwrap();

    shell_a.exit();
    settle().await;
    rig.open(a).await.expect("the id is free again");
}

#[tokio::test(start_paused = true)]
async fn test_shell_end_on_a_live_connection_ends_only_its_terminal() {
    let rig = rig().await;
    let (a, shell_a) = rig.opened().await;
    let (b, shell_b) = rig.opened().await;
    rig.input(a, "exit\n").await.unwrap();

    shell_a.say("logout");
    shell_a.exit();
    settle().await;

    let a_id = a.to_string();
    assert_eq!(
        rig.terminal_events(),
        vec![
            ("terminal-output".to_string(), a_id.clone()),
            ("terminal-ended".to_string(), a_id),
        ]
    );
    rig.assert_connected();
    rig.input(b, "ls\n").await.unwrap();
    assert_eq!(*shell_b.writes.lock().unwrap(), vec![b"ls\n".to_vec()]);
    assert!(!shell_b.ended());
    let err = rig.input(a, "x").await.unwrap_err();
    assert_eq!(err.code, Some("TERMINAL_NOT_OPEN"));
}

#[tokio::test(start_paused = true)]
async fn test_lost_connection_is_reported_once_with_two_terminals() {
    let rig = rig().await;
    let (_a, shell_a) = rig.opened().await;
    let (_b, shell_b) = rig.opened().await;

    rig.loss
        .send(Some(ConnectionLoss { reason: None }))
        .unwrap();
    shell_a.exit();
    shell_b.exit();
    settle().await;

    let status = rig.events("connection-status-changed");
    assert_eq!(status.len(), 1, "{status:?}");
    assert_eq!(status[0]["status"], "disconnected");
    assert_eq!(rig.reconnects.load(Ordering::SeqCst), 1);
    assert!(rig.events("terminal-ended").is_empty());
    assert!(rig.session.conn.terminals.ids().is_empty());
}

#[tokio::test(start_paused = true)]
async fn test_refused_second_terminal_leaves_first_and_capability_alone() {
    let rig = rig().await;
    let (a, shell_a) = rig.opened().await;
    rig.limit.store(1, Ordering::SeqCst);

    assert!(rig.open(Uuid::new_v4()).await.is_err());

    assert_eq!(rig.session.capabilities().shell, ShellCapability::Available);
    rig.input(a, "ls\n").await.unwrap();
    assert_eq!(*shell_a.writes.lock().unwrap(), vec![b"ls\n".to_vec()]);
    assert_eq!(rig.session.conn.terminals.ids(), vec![a]);
}

#[tokio::test(start_paused = true)]
async fn test_refused_first_terminal_marks_the_shell_unavailable() {
    let rig = rig().await;
    rig.limit.store(0, Ordering::SeqCst);
    assert!(rig.open(Uuid::new_v4()).await.is_err());
    assert_eq!(
        rig.session.capabilities().shell,
        ShellCapability::Unavailable
    );
    assert!(rig.session.conn.terminals.ids().is_empty());
}

#[tokio::test(start_paused = true)]
async fn test_only_the_first_terminal_ending_at_once_marks_the_shell_unavailable() {
    let rig = rig().await;
    let (_a, _shell_a) = rig.opened().await;
    let (_b, shell_b) = rig.opened().await;
    shell_b.exit();
    settle().await;
    assert_eq!(rig.session.capabilities().shell, ShellCapability::Available);
    assert_eq!(rig.events("terminal-ended").len(), 1);

    let first = self::rig().await;
    let (_c, shell_c) = first.opened().await;
    shell_c.exit();
    settle().await;
    assert_eq!(
        first.session.capabilities().shell,
        ShellCapability::Unavailable
    );
    first.assert_connected();
}

/// A first shell ending at once says nothing while another one of the same
/// connection was usable.
#[tokio::test(start_paused = true)]
async fn test_a_first_terminal_ending_at_once_beside_another_keeps_the_capability() {
    let rig = rig().await;
    let (_a, shell_a) = rig.opened().await;
    let (_b, _shell_b) = rig.opened().await;

    shell_a.exit();
    settle().await;

    assert_eq!(rig.session.capabilities().shell, ShellCapability::Available);
    assert_eq!(rig.events("terminal-ended").len(), 1);
}

/// A close the connection does not take yet is waited for, not given up.
#[tokio::test(start_paused = true)]
async fn test_a_slow_close_still_closes_the_shell() {
    let rig = rig().await;
    let (a, shell_a) = rig.opened().await;
    let gate = shell_a.close_gate.clone().lock_owned().await;

    rig.session.conn.terminals.close(a).await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(!shell_a.dropped.load(Ordering::SeqCst));

    drop(gate);
    settle().await;
    assert!(shell_a.ended());
}

/// The loss is reported before the shell is closed, so a close that waits
/// cannot put the report behind a reconnect.
#[tokio::test(start_paused = true)]
async fn test_a_lost_connection_is_reported_before_the_shell_is_closed() {
    let rig = rig().await;
    let (_a, shell_a) = rig.opened().await;
    let _gate = shell_a.close_gate.clone().lock_owned().await;

    rig.loss
        .send(Some(ConnectionLoss { reason: None }))
        .unwrap();
    shell_a.exit();
    settle().await;

    assert!(!shell_a.closed.load(Ordering::SeqCst));
    assert_eq!(rig.events("connection-status-changed").len(), 1);
}

#[tokio::test(start_paused = true)]
async fn test_close_ends_one_shell_and_ignores_unknown_ids() {
    let rig = rig().await;
    let (a, shell_a) = rig.opened().await;
    let (b, shell_b) = rig.opened().await;

    let close = |terminal| close_terminal(&rig.sessions, rig.id, terminal);
    close(a).await.unwrap();
    assert!(shell_a.ended());
    close(a).await.unwrap();
    close(Uuid::new_v4()).await.unwrap();
    settle().await;

    assert!(!shell_b.ended());
    assert_eq!(rig.session.conn.terminals.ids(), vec![b]);
    assert_eq!(rig.running_tasks(), 1);
    assert!(rig.terminal_events().is_empty());
    rig.assert_connected();
}

/// What the frontend calls after a reload, before it opens its terminal.
#[tokio::test(start_paused = true)]
async fn test_close_all_ends_every_shell() {
    let rig = rig().await;
    let (_a, shell_a) = rig.opened().await;
    let (_b, shell_b) = rig.opened().await;

    close_all_terminals(&rig.sessions, rig.id).await.unwrap();

    assert!(shell_a.ended() && shell_b.ended());
    assert!(rig.session.conn.terminals.ids().is_empty());
    settle().await;
    assert_eq!(rig.running_tasks(), 0);
    rig.assert_connected();
}

#[tokio::test(start_paused = true)]
async fn test_retiring_the_connection_ends_all_old_terminals() {
    let rig = rig().await;
    let (_a, shell_a) = rig.opened().await;
    let (_b, shell_b) = rig.opened().await;

    rig.session.retire_connection().await;

    assert!(shell_a.ended() && shell_b.ended());
    assert!(rig.session.conn.terminals.ids().is_empty());
    settle().await;
    assert_eq!(rig.running_tasks(), 0);
    assert!(rig.terminal_events().is_empty());
}

#[tokio::test(start_paused = true)]
async fn test_close_during_the_open_leaves_no_shell_running() {
    let rig = rig().await;
    let terminal = Uuid::new_v4();
    // Holds the open back at the transport lock.
    let guard = rig.session.transport.lock().await;
    let close = async {
        settle().await;
        rig.session.conn.terminals.close(terminal).await;
        drop(guard);
    };
    let (opened, ()) = tokio::join!(rig.open(terminal), close);

    assert_eq!(
        opened.unwrap_err().code,
        Some("TERMINAL_CLOSED_DURING_OPEN")
    );
    let shell = rig.shells.lock().unwrap()[0].clone();
    assert!(shell.ended());
    assert_eq!(rig.running_tasks(), 0);
}

/// A reconnect retires the connection while the shell is opening; the
/// reservation itself is not closed here.
#[tokio::test(start_paused = true)]
async fn test_connection_retired_during_the_open_leaves_no_shell_running() {
    let rig = rig().await;
    let guard = rig.session.transport.lock().await;
    let retire = async {
        settle().await;
        rig.session.transport.mark_closed();
        drop(guard);
    };
    let (opened, ()) = tokio::join!(rig.open(Uuid::new_v4()), retire);

    assert_eq!(
        opened.unwrap_err().code,
        Some("TERMINAL_CLOSED_DURING_OPEN")
    );
    assert!(rig.shells.lock().unwrap()[0].ended());
    assert!(rig.session.conn.terminals.ids().is_empty());
    assert_eq!(rig.running_tasks(), 0);
}

#[tokio::test(start_paused = true)]
async fn test_mcp_session_refuses_open_terminal() {
    let rig = rig().await;
    let key = McpSessionKey::new(rig.session.server_id, None);
    rig.mcp.register(&key, rig.id).unwrap();
    let err = rig.open(Uuid::new_v4()).await.unwrap_err();
    assert_eq!(err.code, Some("MCP_SESSION_NOT_INTERACTIVE"));
    assert!(rig.shells.lock().unwrap().is_empty());
}
