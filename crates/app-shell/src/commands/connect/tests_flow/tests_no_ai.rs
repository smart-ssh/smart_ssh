//! Connecting without an active AI provider (Spec 0007, Spec 0028): the
//! session has no AI, everything else works as before.

use app_logic::dto::ActionUserDecision;
use app_logic::events::TestEmitter;
use app_logic::mcp_sessions::{ensure_mcp_session, McpSessionKey};
use app_logic::orchestration::{handle_mcp_action_proposed, NoApprovalObserver};
use ssh_manager_core::filter::{Pattern, RuleAction, RuleId, Scope};
use ssh_manager_core::profiles::AiAction;
use ssh_manager_core::ssh::mock::MockSftpSession;
use tauri::Manager as _;

use super::*;

/// Records the commands it runs; offers a shell and SFTP.
struct MockTransport {
    commands: Arc<Mutex<Vec<String>>>,
    disconnected: Arc<AtomicBool>,
}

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

#[async_trait]
impl SshTransport for MockTransport {
    async fn execute(&mut self, command: &str) -> Result<CommandOutput, SshError> {
        self.commands.lock().unwrap().push(command.to_string());
        Ok(CommandOutput {
            stdout: b"Linux test 6.1 x86_64\n".to_vec(),
            stderr: Vec::new(),
            exit_code: Some(0),
            truncated: false,
        })
    }
    async fn open_shell(&mut self, _size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        Ok(Box::new(IdleShell))
    }
    async fn open_sftp(&mut self) -> Result<Box<dyn SftpSession>, SshError> {
        Ok(Box::new(
            MockSftpSession::new().with_file("/srv/a.txt", "a".to_string()),
        ))
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        self.disconnected.store(true, Ordering::SeqCst);
        Ok(())
    }
}

#[derive(Default)]
struct Seen {
    commands: Arc<Mutex<Vec<String>>>,
    disconnected: Arc<AtomicBool>,
}

impl Seen {
    fn transport(&self) -> Result<ConnectOutcome, SshError> {
        Ok(ConnectOutcome::Connected(Box::new(MockTransport {
            commands: self.commands.clone(),
            disconnected: self.disconnected.clone(),
        })))
    }
    fn ran(&self, command: &str) -> bool {
        self.commands.lock().unwrap().iter().any(|c| c == command)
    }
}

/// The usual fixture with a provider store that holds no active provider (an
/// active one cannot be deleted, so the store is a fresh one).
async fn fixture_without_provider(connector: Arc<dyn Connector>) -> Fixture {
    let mut fx = fixture(connector).await;
    let empty = SqliteProfileStore::connect_plaintext(&fx._dir.path().join("no-ai.db"))
        .await
        .unwrap();
    fx.state.ai_provider_store = Arc::new(empty.ai_provider_store());
    fx
}

async fn saved_chats(fx: &Fixture) -> usize {
    fx.state
        .chat_session_store
        .list_sessions_for_server(&fx.server_id)
        .await
        .unwrap()
        .len()
}

async fn connect(
    app: &tauri::App<tauri::test::MockRuntime>,
    fx: &Fixture,
    server_id: ServerId,
) -> Arc<Session> {
    let session_id = uuid::Uuid::new_v4();
    connect_session(app.handle(), &fx.state, server_id, session_id, None, true)
        .await
        .expect("connect without an AI provider");
    fx.state.sessions.get(session_id).unwrap()
}

#[tokio::test]
async fn test_connect_without_provider_has_terminal_sftp_and_disconnect() {
    let _guard = lock_async().await;
    let app = acknowledged_app();
    let seen = Seen::default();
    let fx = fixture_without_provider(ScriptedConnector::new(seen.transport())).await;
    let session_id = uuid::Uuid::new_v4();

    connect_session(
        app.handle(),
        &fx.state,
        fx.server_id,
        session_id,
        None,
        true,
    )
    .await
    .expect("connect without an AI provider");
    let session = fx.state.sessions.get(session_id).unwrap();

    assert!(session.ai.chat.is_none());
    app_logic::start_directory::open_shell_in_start_directory(
        &session,
        PtySize { cols: 80, rows: 24 },
    )
    .await
    .expect("terminal opens");
    let entries = session
        .lock_sftp()
        .await
        .sftp()
        .expect("SFTP channel")
        .list_dir("/srv")
        .await
        .unwrap();
    assert_eq!(entries.len(), 1);
    // The close path of `disconnect` reads the state from the app.
    app.manage(fx.state);
    app.manage(crate::elevated_sftp::ElevatedSftpRegistry::default());
    app.manage(app_logic::local_path_grants::LocalPathGrants::default());
    assert!(crate::sessions::close_session(app.handle(), session_id).await);
    assert!(seen.disconnected.load(Ordering::SeqCst));
    assert!(app.state::<AppState>().sessions.get(session_id).is_none());
    reset(app.handle());
}

#[tokio::test]
async fn test_local_pseudo_server_connects_without_provider() {
    let _guard = lock_async().await;
    let app = acknowledged_app();
    let fx = fixture_without_provider(ScriptedConnector::new(Err(SshError::Timeout))).await;

    let session = connect(&app, &fx, app_logic::dto::LOCAL_SERVER_ID).await;

    assert!(session.ai.chat.is_none());
    session.transport.lock().await.disconnect().await.unwrap();
    reset(app.handle());
}

#[tokio::test]
async fn test_active_provider_with_missing_key_still_fails_the_connect() {
    let _guard = lock_async().await;
    let app = acknowledged_app();
    let connector = ScriptedConnector::new(Err(SshError::Timeout));
    let mut fx = fixture(connector.clone()).await;
    fx.state.credential_store = Arc::new(InMemoryCredentialStore::new());

    let err = connect_session(
        app.handle(),
        &fx.state,
        fx.server_id,
        uuid::Uuid::new_v4(),
        None,
        true,
    )
    .await
    .expect_err("a provider that cannot be built fails the connect");

    assert_eq!(err.code, Some("CREDENTIAL_NOT_FOUND"), "{}", err.message);
    assert_eq!(connector.calls.load(Ordering::SeqCst), 0);
    reset(app.handle());
}

#[tokio::test]
async fn test_resume_without_provider_opens_no_transport_and_keeps_the_chat() {
    let _guard = lock_async().await;
    let app = acknowledged_app();
    let connector = ScriptedConnector::new(Err(SshError::Timeout));
    let fx = fixture_without_provider(connector.clone()).await;
    let store = &fx.state.chat_session_store;
    let existing = store.create_session(&fx.server_id, None).await.unwrap();
    store
        .append_message(existing, &user_text("earlier question"))
        .await
        .unwrap();
    store.mark_ended(existing).await.unwrap();
    let before = store.list_sessions_for_server(&fx.server_id).await.unwrap();

    let tab = uuid::Uuid::new_v4();
    let err = connect_session(
        app.handle(),
        &fx.state,
        fx.server_id,
        tab,
        Some(existing),
        true,
    )
    .await
    .expect_err("resume needs the AI");

    assert_eq!(err.code, Some("AI_NO_ACTIVE_PROVIDER"));
    assert_eq!(connector.calls.load(Ordering::SeqCst), 0);
    assert!(fx.state.sessions.get(tab).is_none());
    let after = store.list_sessions_for_server(&fx.server_id).await.unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].ended_at, before[0].ended_at);
    assert_eq!(store.load_session(existing).await.unwrap().len(), 1);
    reset(app.handle());
}

#[tokio::test]
async fn test_session_without_ai_creates_no_chat_row_and_refuses_chat_commands() {
    let _guard = lock_async().await;
    let app = acknowledged_app();
    let seen = Seen::default();
    let fx = fixture_without_provider(ScriptedConnector::new(seen.transport())).await;
    let session = connect(&app, &fx, fx.server_id).await;
    assert_eq!(saved_chats(&fx).await, 0);
    assert_eq!(*session.persistence.chat_session_id.lock().await, None);
    assert!(crate::commands::session_ai_provider(&session).is_none());

    let history = session.ai.context.lock().await.history.len();
    let emitter = TestEmitter::default();
    let session_id = uuid::Uuid::new_v4();
    let sent = crate::commands::send_chat_message_impl(
        app.handle(),
        &emitter,
        &session,
        session_id,
        "hello".to_string(),
        Some(&fx.state.prompt_history_store),
        fx.state.profile_store.as_ref(),
        &fx.state.policy_store,
        &fx.state.pending_action_confirmations,
    )
    .await
    .expect_err("no AI to send to");
    let retried = crate::commands::retry_chat_turn_impl(
        app.handle(),
        &emitter,
        &session,
        session_id,
        fx.state.profile_store.as_ref(),
        &fx.state.policy_store,
        &fx.state.pending_action_confirmations,
    )
    .await
    .expect_err("no AI to retry with");
    let new_chat = app_logic::orchestration::start_new_chat(&session, session_id, &emitter, None)
        .await
        .expect_err("no AI, no new chat");

    for err in [sent, retried, new_chat] {
        assert_eq!(err.code, Some("AI_NO_ACTIVE_PROVIDER"));
    }
    assert_eq!(session.ai.context.lock().await.history.len(), history);
    assert!(fx
        .state
        .prompt_history_store
        .list(&fx.server_id)
        .await
        .unwrap()
        .is_empty());
    assert!(emitter.events.lock().unwrap().is_empty());
    assert_eq!(saved_chats(&fx).await, 0);
    reset(app.handle());
}

/// The MCP way into a session: the connect of `mcp_backend` (no saved chat)
/// behind `ensure_mcp_session`.
async fn mcp_session(
    app: &tauri::App<tauri::test::MockRuntime>,
    fx: &Fixture,
) -> (SessionId, Arc<Session>) {
    let key = McpSessionKey::new(fx.server_id, Some("client"));
    let found = ensure_mcp_session(
        &fx.state.mcp.sessions,
        &fx.state.sessions,
        &key,
        &TestEmitter::default(),
        |session_id| async move {
            connect_session(
                app.handle(),
                &fx.state,
                fx.server_id,
                session_id,
                None,
                false,
            )
            .await
            .map(|_| ())
        },
        |_| async {},
    )
    .await;
    match found {
        Ok(found) => found,
        Err(_) => panic!("the MCP client connects without an AI provider"),
    }
}

async fn propose(
    fx: &Fixture,
    session: &Session,
    session_id: SessionId,
    emitter: &TestEmitter,
    command: &str,
) {
    handle_mcp_action_proposed(
        session,
        session_id,
        AiAction::SuggestCommand {
            command: command.to_string(),
        },
        emitter,
        &NoApprovalObserver,
        fx.state.profile_store.as_ref(),
        &fx.state.pending_action_confirmations,
        Some("client".to_string()),
    )
    .await;
}

async fn proposed_event(emitter: &TestEmitter) -> serde_json::Value {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let found = emitter
                .events
                .lock()
                .unwrap()
                .iter()
                .find(|(name, _)| name == "chat-action-proposed")
                .map(|(_, payload)| payload.clone());
            if let Some(payload) = found {
                return payload;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the action is proposed")
}

#[tokio::test]
async fn test_mcp_command_without_provider_waits_for_confirmation() {
    let _guard = lock_async().await;
    let app = acknowledged_app();
    let seen = Seen::default();
    let fx = fixture_without_provider(ScriptedConnector::new(seen.transport())).await;
    let (session_id, session) = mcp_session(&app, &fx).await;
    assert!(session.ai.chat.is_none());
    assert_eq!(saved_chats(&fx).await, 0);
    let emitter = TestEmitter::default();

    let action = propose(&fx, &session, session_id, &emitter, "touch /tmp/x");
    let approve = async {
        let proposed = proposed_event(&emitter).await;
        assert!(proposed["decision"].get("Confirm").is_some(), "{proposed}");
        assert!(!seen.ran("touch /tmp/x"), "not before the approval");
        let id = proposed["actionId"].as_str().unwrap().parse().unwrap();
        fx.state
            .pending_action_confirmations
            .resolve(&id, ActionUserDecision::Approve)
            .unwrap();
    };
    tokio::join!(action, approve);

    assert!(seen.ran("touch /tmp/x"));
    reset(app.handle());
}

#[tokio::test]
async fn test_mcp_command_blocked_by_the_filter_stays_blocked_without_provider() {
    let _guard = lock_async().await;
    let app = acknowledged_app();
    let seen = Seen::default();
    let fx = fixture_without_provider(ScriptedConnector::new(seen.transport())).await;
    let now = chrono::Utc::now();
    fx.state
        .policy_store
        .create(&persistence_sqlite::StoredRule {
            id: RuleId(uuid::Uuid::new_v4().to_string()),
            pattern: Pattern::Exact("touch /tmp/x".to_string()),
            action: RuleAction::Deny,
            scope: Scope::Global,
            priority: 0,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let (session_id, session) = mcp_session(&app, &fx).await;
    let emitter = TestEmitter::default();

    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        propose(&fx, &session, session_id, &emitter, "touch /tmp/x"),
    )
    .await
    .expect("a blocked command waits for nobody");

    let proposed = proposed_event(&emitter).await;
    assert!(proposed["decision"].get("Deny").is_some(), "{proposed}");
    assert!(!seen.ran("touch /tmp/x"));
    reset(app.handle());
}

#[tokio::test]
async fn test_second_opinion_is_set_up_without_a_chat_provider() {
    let _guard = lock_async().await;
    let app = acknowledged_app();
    let seen = Seen::default();
    let fx = fixture_without_provider(ScriptedConnector::new(seen.transport())).await;
    // The second opinion has a provider of its own, which need not be active.
    let mut other = provider_config();
    other.is_active = false;
    fx.state.ai_provider_store.create(&other).await.unwrap();
    app.handle()
        .manage(crate::security_settings::SecurityStoreHandle(
            fx.state.security_store.clone(),
        ));
    crate::security_settings::test_support::enable_second_opinion(app.handle(), other.id.0).await;

    let session = connect(&app, &fx, fx.server_id).await;

    assert!(session.ai.chat.is_none());
    assert!(session.safety.risk_second_opinion_provider.is_some());
    assert!(session.safety.red_risk_always_confirm);
    reset(app.handle());
}

#[tokio::test]
async fn test_reconnect_of_a_session_without_ai_stays_without_ai() {
    let _guard = lock_async().await;
    for interactive in [true, false] {
        let app = acknowledged_app();
        let old = Seen::default();
        let connector = ScriptedConnector::new(old.transport());
        let fx = fixture_without_provider(connector.clone()).await;
        let session_id = uuid::Uuid::new_v4();
        connect_session(
            app.handle(),
            &fx.state,
            fx.server_id,
            session_id,
            None,
            true,
        )
        .await
        .expect("connect without an AI provider");
        let session = fx.state.sessions.get(session_id).unwrap();
        *session.conn.status.lock().unwrap() = ConnectionStatus::Disconnected;
        let new = Seen::default();
        connector.push(new.transport());
        let (elevated, grants) = registry_pair();

        reconnect_session_inner(
            app.handle(),
            &fx.state,
            &elevated,
            &grants,
            session_id,
            interactive,
        )
        .await
        .expect("reconnect without an AI provider");

        assert_eq!(
            *session.conn.status.lock().unwrap(),
            ConnectionStatus::Connected
        );
        assert!(session.ai.chat.is_none());
        assert!(old.disconnected.load(Ordering::SeqCst));
        assert!(!new.disconnected.load(Ordering::SeqCst));
        assert_eq!(saved_chats(&fx).await, 0);
        reset(app.handle());
    }
}
