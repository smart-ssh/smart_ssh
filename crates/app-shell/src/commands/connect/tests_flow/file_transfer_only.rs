//! Issue #2337: "File transfer only" at the real call sites of reconnect,
//! profile save and terminal open.
// Testcode-Ausnahme zum `deny` — s. `lib.rs`, Modulkopf.
#![expect(clippy::expect_used, reason = "test code")]

use super::*;

/// Records every request that runs something; SFTP is not offered.
struct ExecCountingTransport {
    requests: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl SshTransport for ExecCountingTransport {
    async fn execute(&mut self, command: &str) -> Result<CommandOutput, SshError> {
        self.requests.lock().unwrap().push(command.to_string());
        Err(SshError::ChannelError("recorded".into()))
    }
    async fn open_shell(&mut self, _size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        self.requests.lock().unwrap().push("shell".to_string());
        Err(SshError::ShellUnavailable("recorded".into()))
    }
    async fn open_sftp_via_exec(
        &mut self,
        command: &str,
    ) -> Result<Box<dyn SftpSession>, SshError> {
        self.requests.lock().unwrap().push(command.to_string());
        Err(SshError::ChannelError("recorded".into()))
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        Ok(())
    }
}

/// Issue #2337: the profile says "File transfer only" when the session is
/// reconnected (saved without the open sessions hearing of it, e.g. by a
/// backup restore): no exec request on the new transport.
#[tokio::test]
async fn test_reconnect_of_a_server_now_file_transfer_only_sends_no_exec_request() {
    let _guard = lock_async().await;
    let app = acknowledged_app();
    let old_closed = Arc::new(AtomicBool::new(false));
    let connector = ScriptedConnector::new(connected(&old_closed));
    let fx = fixture(connector.clone()).await;
    let (session_id, session) = connected_then_lost(&app, &fx, &connector, &old_closed).await;
    let mut server = fx
        .state
        .profile_store
        .get_server(&fx.server_id)
        .await
        .unwrap();
    server.file_transfer_only = true;
    fx.state.profile_store.update_server(&server).await.unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    connector.push(Ok(ConnectOutcome::Connected(Box::new(
        ExecCountingTransport {
            requests: requests.clone(),
        },
    ))));
    let (elevated, grants) = registry_pair();

    reconnect_session_inner(
        app.handle(),
        &fx.state,
        &elevated,
        &grants,
        session_id,
        true,
    )
    .await
    .expect("reconnect should succeed");

    let capabilities = session.capabilities();
    assert!(capabilities.file_transfer_only && !capabilities.exec);
    assert_eq!(requests.lock().unwrap().as_slice(), Vec::<String>::new());
    reset(app.handle());
}

/// Issue #2337: what the `update_server` command does with "File transfer
/// only" turned on: the open session of the server stops command execution.
#[tokio::test]
async fn test_update_server_applies_file_transfer_only_to_open_sessions() {
    let (state, _dir, server_id) = app_state_for_tests().await;
    let session = Arc::new(
        app_logic::test_support::session_with_transport_and_server_id(
            Box::new(ExecCountingTransport {
                requests: Arc::default(),
            }),
            server_id,
        ),
    );
    state.sessions.insert(uuid::Uuid::new_v4(), session.clone());
    let server = state.profile_store.get_server(&server_id).await.unwrap();
    let input: app_logic::dto::ServerInput = serde_json::from_value(serde_json::json!({
        "name": server.name,
        "host": server.host,
        "port": server.port,
        "username": server.username,
        "groupId": null,
        "tags": [],
        "auth": { "kind": "agent" },
        "jumpHost": null,
        "sudoPassword": null,
        "fileTransferOnly": true,
    }))
    .expect("valid input");

    crate::commands::servers::update_server_inner(
        &state,
        &crate::elevated_sftp::ElevatedSftpRegistry::default(),
        server_id,
        input,
        &app_logic::events::TestEmitter::default(),
    )
    .await
    .expect("save");

    let capabilities = session.capabilities();
    assert!(capabilities.file_transfer_only && !capabilities.exec);
    assert!(session.transport.exec_latch().is_closed());
}

/// A shell that never says anything.
struct IdleShell;

#[async_trait]
impl InteractiveShell for IdleShell {
    async fn write(&mut self, _data: &[u8]) -> Result<(), SshError> {
        Ok(())
    }
    async fn read(&mut self) -> Result<Vec<u8>, SshError> {
        std::future::pending().await
    }
    async fn resize(&mut self, _size: PtySize) -> Result<(), SshError> {
        Ok(())
    }
}

/// The save arrives after the shell opened and before the terminal is
/// installed: here while the start directory is looked up.
struct SavedDuringStartDirectory {
    session: Arc<std::sync::OnceLock<Arc<Session>>>,
}

#[async_trait]
impl SshTransport for SavedDuringStartDirectory {
    async fn execute(&mut self, _command: &str) -> Result<CommandOutput, SshError> {
        unreachable!("no exec request")
    }
    async fn open_shell(&mut self, _size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        Ok(Box::new(IdleShell))
    }
    async fn open_sftp(&mut self) -> Result<Box<dyn SftpSession>, SshError> {
        self.session
            .get()
            .expect("session set")
            .apply_file_transfer_only();
        Err(SshError::ChannelError("no SFTP".into()))
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        Ok(())
    }
}

/// Issue #2337: no terminal is installed for a shell that opened before
/// "File transfer only" was saved.
#[tokio::test]
async fn test_open_terminal_refuses_when_saved_while_the_shell_was_opening() {
    let _guard = lock_async().await;
    let app = acknowledged_app();
    let (state, _dir, _server_id) = app_state_for_tests().await;
    let handle = Arc::new(std::sync::OnceLock::new());
    let session = Arc::new(
        app_logic::test_support::session_with_transport(Box::new(SavedDuringStartDirectory {
            session: handle.clone(),
        }))
        .with_start_directory(Some("/srv".to_string())),
    );
    let _ = handle.set(session.clone());
    let session_id = uuid::Uuid::new_v4();
    state.sessions.insert(session_id, session.clone());

    crate::commands::terminal::open_terminal_inner(app.handle(), &state, session_id)
        .await
        .expect_err("refused");

    assert!(session.conn.terminal.lock().unwrap().is_none());
    reset(app.handle());
}
