use std::sync::Mutex;
use std::time::Duration;

use super::*;
use tokio::sync::Notify;

type Log = Arc<Mutex<Vec<String>>>;

fn entries(log: &Log) -> Vec<String> {
    log.lock().unwrap().clone()
}

async fn within<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), future)
        .await
        .expect("must not wait for the server")
}

/// Records every request. `execute` sends a second one once `answer` fires,
/// like a retry or a password written after a prompt.
struct Recording {
    log: Log,
    answer: Option<Arc<Notify>>,
}

impl Recording {
    fn new() -> (Self, Log) {
        let log = Log::default();
        let transport = Self {
            log: log.clone(),
            answer: None,
        };
        (transport, log)
    }

    fn record(&self, entry: &str) {
        self.log.lock().unwrap().push(entry.to_string());
    }
}

/// Ends when it is cancelled.
struct WaitingExec(Log);

#[async_trait]
impl RunningExec for WaitingExec {
    async fn run(
        self: Box<Self>,
        cancel: oneshot::Receiver<()>,
        _sink: ExecOutputSink,
    ) -> Result<ExecOutcome, SshError> {
        let _ = cancel.await;
        self.0.lock().unwrap().push("cancelled".to_string());
        Ok(ExecOutcome {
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
}

struct Shell(Log);

#[async_trait]
impl InteractiveShell for Shell {
    async fn write(&mut self, _data: &[u8]) -> Result<(), SshError> {
        self.0.lock().unwrap().push("write".to_string());
        Ok(())
    }
    async fn read(&mut self) -> Result<Vec<u8>, SshError> {
        Ok(b"out".to_vec())
    }
    async fn resize(&mut self, _size: PtySize) -> Result<(), SshError> {
        self.0.lock().unwrap().push("resize".to_string());
        Ok(())
    }
}

#[async_trait]
impl SshTransport for Recording {
    async fn execute(&mut self, _command: &str) -> Result<CommandOutput, SshError> {
        self.record("execute");
        if let Some(answer) = &self.answer {
            answer.notified().await;
            self.record("follow-up");
        }
        Err(SshError::Timeout)
    }
    /// Sends only once `answer` fires, like a transport that is still opening
    /// the channel when the save arrives.
    async fn execute_cancellable(
        &mut self,
        _command: &str,
        _cancel: oneshot::Receiver<()>,
    ) -> Result<ExecOutcome, SshError> {
        if let Some(answer) = &self.answer {
            answer.notified().await;
        }
        self.record("sent");
        Err(SshError::Timeout)
    }
    async fn start_exec(
        &mut self,
        _command: &str,
        _stdin: Option<&[u8]>,
    ) -> Result<Option<Box<dyn RunningExec>>, SshError> {
        self.record("start_exec");
        Ok(Some(Box::new(WaitingExec(self.log.clone()))))
    }
    async fn start_exec_with_sudo_password(
        &mut self,
        _command: &str,
        _marker: &str,
        _password: &secrecy::SecretString,
    ) -> Result<Option<Box<dyn RunningExec>>, SshError> {
        self.record("start_exec_with_sudo_password");
        Ok(None)
    }
    async fn open_shell(&mut self, _size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        self.record("open_shell");
        Ok(Box::new(Shell(self.log.clone())))
    }
    async fn open_sftp(&mut self) -> Result<Box<dyn SftpSession>, SshError> {
        self.record("open_sftp");
        Err(SshError::Timeout)
    }
    async fn open_sftp_via_exec(
        &mut self,
        _command: &str,
    ) -> Result<Box<dyn SftpSession>, SshError> {
        self.record("open_sftp_via_exec");
        Err(SshError::Timeout)
    }
    async fn open_sftp_via_exec_with_sudo_password(
        &mut self,
        _command: &str,
        _marker: &str,
        _password: &secrecy::SecretString,
    ) -> Result<Box<dyn SftpSession>, SudoPromptError> {
        self.record("open_sftp_via_exec_with_sudo_password");
        Err(SudoPromptError::NoPrompt)
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        self.record("disconnect");
        Ok(())
    }
}

fn boxed(transport: Recording, latch: &ExecLatch) -> Box<dyn SshTransport> {
    let transport: Box<dyn SshTransport> = Box::new(transport);
    Box::new(Latched::new(transport, latch.clone()))
}

fn size() -> PtySize {
    PtySize { cols: 80, rows: 24 }
}

#[tokio::test]
async fn a_closed_latch_lets_only_file_transfer_and_disconnect_through() {
    let (recording, log) = Recording::new();
    let latch = ExecLatch::new();
    let mut t = boxed(recording, &latch);
    latch.close();
    let password = secrecy::SecretString::from("pw".to_string());
    let (_keep, cancel) = oneshot::channel();
    let (_keep2, cancel2) = oneshot::channel();
    let (_keep3, cancel3) = oneshot::channel();
    let (sink, _rx) = ssh_manager_core::ssh::exec_output_channel();

    assert!(t.execute("c").await.is_err());
    assert!(t.execute_with_stdin("c", b"x").await.is_err());
    assert!(t.execute_cancellable("c", cancel).await.is_err());
    assert!(t
        .execute_with_stdin_cancellable("c", b"x", cancel2)
        .await
        .is_err());
    assert!(t.execute_streaming("c", None, cancel3, sink).await.is_err());
    assert!(t.start_exec("c", None).await.is_err());
    assert!(t
        .start_exec_with_sudo_password("c", "m", &password)
        .await
        .is_err());
    assert!(t.start_exec_elevated("c", None).await.is_err());
    assert!(matches!(
        t.open_shell(size()).await,
        Err(SshError::ShellUnavailable(_))
    ));
    assert_eq!(t.probe_command_shell().await, CommandShell::Other);
    assert!(t.open_sftp_via_exec("c").await.is_err());
    assert!(matches!(
        t.open_sftp_via_exec_with_sudo_password("c", "m", &password)
            .await,
        Err(SudoPromptError::Failed(_))
    ));
    assert_eq!(entries(&log), Vec::<String>::new());

    let _ = t.open_sftp().await;
    t.disconnect().await.unwrap();
    assert_eq!(entries(&log), ["open_sftp", "disconnect"]);
}

/// The answer of the server arrives together with the save: the request is not
/// polled again, so nothing follows it.
#[tokio::test]
async fn closing_abandons_a_request_in_flight_before_it_sends_more() {
    let (mut recording, log) = Recording::new();
    let answer = Arc::new(Notify::new());
    recording.answer = Some(answer.clone());
    let latch = ExecLatch::new();
    let mut t = boxed(recording, &latch);

    let save = async {
        tokio::task::yield_now().await;
        latch.close();
        answer.notify_one();
    };
    let (result, ()) = within(async { tokio::join!(t.execute("c"), save) }).await;

    assert!(
        matches!(&result, Err(SshError::ChannelError(text)) if text == EXEC_OFF),
        "{result:?}"
    );
    assert_eq!(entries(&log), ["execute"]);
}

/// A transport without a separate start: closing the latch abandons the
/// request, so it is not sent afterwards.
#[tokio::test]
async fn closing_abandons_a_cancellable_request_that_was_not_sent_yet() {
    let (mut recording, log) = Recording::new();
    let answer = Arc::new(Notify::new());
    recording.answer = Some(answer.clone());
    let latch = ExecLatch::new();
    let mut t = boxed(recording, &latch);
    let (_keep, cancel) = oneshot::channel();

    let save = async {
        tokio::task::yield_now().await;
        latch.close();
        answer.notify_one();
    };
    let (result, ()) =
        within(async { tokio::join!(t.execute_cancellable("c", cancel), save) }).await;

    assert!(result.is_err());
    assert_eq!(entries(&log), Vec::<String>::new());
}

#[tokio::test]
async fn closing_cancels_a_running_command() {
    for closed_before_run in [false, true] {
        let (recording, log) = Recording::new();
        let latch = ExecLatch::new();
        let mut t = boxed(recording, &latch);
        let running = t.start_exec("c", None).await.unwrap().unwrap();
        let (_keep, cancel) = oneshot::channel();
        let (sink, _rx) = ssh_manager_core::ssh::exec_output_channel();
        if closed_before_run {
            latch.close();
        }

        let save = async {
            tokio::task::yield_now().await;
            latch.close();
        };
        let (outcome, ()) = within(async { tokio::join!(running.run(cancel, sink), save) }).await;

        assert!(outcome.unwrap().cancelled);
        assert_eq!(entries(&log), ["start_exec", "cancelled"]);
    }
}

/// A command whose poll is under way until the test lets it go, like a poll
/// that is about to write the sudo password.
struct BusyExec {
    entered: std::sync::mpsc::Sender<()>,
    release: std::sync::mpsc::Receiver<()>,
}

#[async_trait]
impl RunningExec for BusyExec {
    async fn run(
        self: Box<Self>,
        _cancel: oneshot::Receiver<()>,
        _sink: ExecOutputSink,
    ) -> Result<ExecOutcome, SshError> {
        let Self { entered, release } = *self;
        entered.send(()).unwrap();
        // Blocks inside the poll on purpose; bounded so a failure cannot hang.
        release.recv_timeout(Duration::from_secs(5)).unwrap();
        Err(SshError::Timeout)
    }
}

#[test]
fn closing_waits_for_a_running_command_that_is_being_polled() {
    let latch = ExecLatch::new();
    let (entered_tx, entered) = std::sync::mpsc::channel();
    let (release, release_rx) = std::sync::mpsc::channel();
    let running = Box::new(LatchedExec {
        inner: Box::new(BusyExec {
            entered: entered_tx,
            release: release_rx,
        }),
        latch: latch.clone(),
    });
    let poller = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let (_keep, cancel) = oneshot::channel();
        let (sink, _rx) = ssh_manager_core::ssh::exec_output_channel();
        runtime.block_on(running.run(cancel, sink))
    });
    entered.recv_timeout(Duration::from_secs(5)).unwrap();

    let (closed_tx, closed) = std::sync::mpsc::channel();
    let closer = std::thread::spawn({
        let latch = latch.clone();
        move || {
            latch.close();
            closed_tx.send(()).unwrap();
        }
    });
    assert!(
        closed.recv_timeout(Duration::from_millis(200)).is_err(),
        "close returned in the middle of a poll"
    );

    release.send(()).unwrap();
    closed.recv_timeout(Duration::from_secs(5)).unwrap();
    closer.join().unwrap();
    assert!(poller.join().unwrap().is_err());
}

/// Reports how its cancel channel ended: `true` for a cancel.
struct CancelKind(oneshot::Sender<bool>);

#[async_trait]
impl RunningExec for CancelKind {
    async fn run(
        self: Box<Self>,
        cancel: oneshot::Receiver<()>,
        _sink: ExecOutputSink,
    ) -> Result<ExecOutcome, SshError> {
        let _ = self.0.send(cancel.await.is_ok());
        Err(SshError::Timeout)
    }
}

#[tokio::test]
async fn a_dropped_cancel_sender_is_not_turned_into_a_cancel() {
    let (kind_tx, kind) = oneshot::channel();
    let running = Box::new(LatchedExec {
        inner: Box::new(CancelKind(kind_tx)),
        latch: ExecLatch::new(),
    });
    let (keep, cancel) = oneshot::channel();
    drop(keep);
    let (sink, _rx) = ssh_manager_core::ssh::exec_output_channel();
    let _ = within(running.run(cancel, sink)).await;
    assert!(!within(kind).await.unwrap());
}

#[tokio::test]
async fn closing_stops_terminal_input_but_not_output() {
    let (recording, log) = Recording::new();
    let latch = ExecLatch::new();
    let mut t = boxed(recording, &latch);
    let mut shell = t.open_shell(size()).await.unwrap();
    shell.write(b"a").await.unwrap();
    shell.resize(size()).await.unwrap();
    latch.close();

    assert!(shell.write(b"b").await.is_err());
    assert!(shell.resize(size()).await.is_err());
    assert_eq!(shell.read().await.unwrap(), b"out");
    assert_eq!(entries(&log), ["open_shell", "write", "resize"]);
}

#[test]
fn the_manager_hands_out_one_latch_per_server_until_it_is_closed() {
    let sessions = crate::session::SessionManager::new();
    let server = ssh_manager_core::shared::ServerId::new();
    let first = sessions.exec_latch(server);
    let second = sessions.exec_latch(server);
    let other = sessions.exec_latch(ssh_manager_core::shared::ServerId::new());

    sessions.close_exec_latch(server);

    assert!(first.is_closed() && second.is_closed());
    assert!(!other.is_closed());
    assert!(!sessions.exec_latch(server).is_closed());
}

/// A save between the build of a session and its registration.
#[tokio::test]
async fn registering_a_session_applies_a_latch_closed_while_it_connected() {
    let (recording, _log) = Recording::new();
    let session = Arc::new(crate::test_support::session_with_transport(Box::new(
        recording,
    )));
    session.transport.exec_latch().close();
    assert!(!session.capabilities().file_transfer_only);

    crate::session::SessionManager::new().insert(uuid::Uuid::new_v4(), session.clone());

    let capabilities = session.capabilities();
    assert!(capabilities.file_transfer_only && !capabilities.exec);
}

/// The transport of a reconnect is behind the session's latch too, also the
/// probe that runs before it is installed.
#[tokio::test]
async fn a_reconnected_transport_stays_behind_the_latch() {
    let (old, _) = Recording::new();
    let session = Arc::new(crate::test_support::session_with_transport(Box::new(old)));
    *session.conn.status.lock().unwrap() = crate::events::ConnectionStatus::Disconnected;
    let (mut new, log) = Recording::new();
    // The probe of the reconnect is in flight when the setting is saved.
    new.answer = Some(Arc::new(Notify::new()));
    let claim = session.begin_reconnect().unwrap();

    let save = async {
        tokio::task::yield_now().await;
        session.apply_file_transfer_only();
    };
    let reconnect = claim.succeed(
        Box::new(new),
        Box::new(ssh_manager_core::ai::DefaultOutputRedactor::new()),
        false,
        None,
        false,
    );
    within(async { tokio::join!(reconnect, save) }).await;

    let after = within(async { session.transport.lock().await.execute("c").await }).await;
    assert!(after.is_err());
    // The SFTP subsystem is file transfer and is reopened.
    assert_eq!(entries(&log), ["execute", "open_sftp"]);
}

/// Refuses input, as the latched shell does; never produces output.
struct RefusingShell;

#[async_trait]
impl InteractiveShell for RefusingShell {
    async fn write(&mut self, _: &[u8]) -> Result<(), SshError> {
        Err(shell_off())
    }
    async fn read(&mut self) -> Result<Vec<u8>, SshError> {
        std::future::pending().await
    }
    async fn resize(&mut self, _: PtySize) -> Result<(), SshError> {
        Ok(())
    }
}

/// Keyboard input that the latch refuses (the save is about to drop the
/// terminal) ends the terminal, not the connection.
#[tokio::test]
async fn input_refused_by_the_latch_is_not_a_connection_loss() {
    let (recording, _log) = Recording::new();
    let session = Arc::new(crate::test_support::session_with_transport(Box::new(
        recording,
    )));
    let emitter = Arc::new(crate::events::TestEmitter::default());
    let (input, commands) = tokio::sync::mpsc::channel(8);
    session.transport.exec_latch().close();
    let scope = crate::tasks::TaskSupervisor::new().session_scope(uuid::Uuid::new_v4());
    crate::session::spawn_terminal_actor(
        uuid::Uuid::new_v4(),
        Arc::clone(&session),
        crate::session::OpenedOn::capture(&session),
        Box::new(RefusingShell),
        commands,
        emitter.clone(),
        &scope,
    );
    input
        .send(crate::session::TerminalCommand::Write(b"x".to_vec()))
        .await
        .unwrap();
    within(input.closed()).await;

    assert_eq!(
        *session.conn.status.lock().unwrap(),
        crate::events::ConnectionStatus::Connected
    );
    assert!(!emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .any(|(name, _)| name == "connection-status-changed"));
}
