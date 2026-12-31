//! Tests of the session builder with in-memory stores (issue #839): a
//! scripted transport, real SQLite stores in a temp dir, no Tauri.
#![expect(clippy::expect_used, reason = "test code")]

use ssh_manager_core::testing::ServerBuilder;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use persistence_sqlite::{AiProviderConfig, SqliteProfileStore};
use secrecy::{ExposeSecret, SecretString};
use ssh_manager_core::ai::{
    fence_untrusted, AiEvent, ChatMessage, MessageContent, OutputRedactor, ProviderId,
    ProviderType, RedactedContext, Role, UntrustedKind,
};
use ssh_manager_core::profiles::{CredentialRef, ProfileStore, Server};
use ssh_manager_core::ssh::{
    CommandOutput, CommandShell, HostKeyDecision, HostKeyStore, InteractiveShell, PtySize,
    SshError, SshTransport, SHELL_PROBE,
};

use super::*;
use crate::confirmation::ConfirmationRegistry;
use crate::session_extension::{ScopeLookup, ServerScope, SessionExtension};
use crate::test_support::server_note_section;
use crate::test_support::InMemoryCredentialStore;

const SUDO_SECRET: &str = "hunter2-sudo-pw";
const EXT_SECRET: &str = "ext-secret-4711";

struct NoHostKeys;
impl HostKeyStore for NoHostKeys {
    fn check(&self, _host: &str, _port: u16, _key: &[u8]) -> HostKeyDecision {
        HostKeyDecision::Unknown {
            fingerprint: String::new(),
        }
    }
    fn trust(&self, _host: &str, _port: u16, _key: &[u8]) -> Result<(), SshError> {
        Ok(())
    }
}

/// Answers `uname -a`, the shell probe and `id -u` from a script and records
/// every command. `fixed_shell` is its answer to `command_shell()`.
struct ScriptedTransport {
    uname: Result<String, ()>,
    shell: Result<String, ()>,
    fixed_shell: Option<CommandShell>,
    id_u: Result<String, ()>,
    commands: Arc<Mutex<Vec<String>>>,
    disconnected: Arc<std::sync::atomic::AtomicBool>,
}

#[async_trait]
impl SshTransport for ScriptedTransport {
    async fn execute(&mut self, command: &str) -> Result<CommandOutput, SshError> {
        self.commands.lock().unwrap().push(command.to_string());
        let answer = match command {
            "uname -a" => &self.uname,
            SHELL_PROBE => &self.shell,
            _ => &self.id_u,
        };
        match answer {
            Ok(text) => Ok(CommandOutput {
                stdout: text.clone().into_bytes(),
                stderr: Vec::new(),
                exit_code: Some(0),
                truncated: false,
            }),
            Err(()) => Err(SshError::ChannelError("closed".into())),
        }
    }
    async fn open_shell(&mut self, _size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        unreachable!("not used by the builder")
    }
    fn command_shell(&self) -> Option<CommandShell> {
        self.fixed_shell
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        self.disconnected.store(true, Ordering::SeqCst);
        Ok(())
    }
}

struct NoopAi;
impl AiProvider for NoopAi {
    fn send(
        &self,
        _context: RedactedContext,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = AiEvent> + Send>> {
        Box::pin(futures::stream::iter(vec![AiEvent::Done]))
    }
}

struct IncompleteSecretExtension;
#[async_trait]
impl SessionExtension for IncompleteSecretExtension {
    fn known_secrets(&self, _scope: &ServerScope) -> Vec<SecretString> {
        vec![SecretString::from(EXT_SECRET.to_string())]
    }
    fn known_secrets_incomplete(&self, _scope: &ServerScope) -> bool {
        true
    }
}

struct SecretExtension;
#[async_trait]
impl SessionExtension for SecretExtension {
    fn known_secrets(&self, _scope: &ServerScope) -> Vec<SecretString> {
        vec![SecretString::from(EXT_SECRET.to_string())]
    }
}

fn provider_config() -> AiProviderConfig {
    let now = chrono::Utc::now();
    AiProviderConfig {
        id: ProviderId::new(),
        display_name: "test".to_string(),
        provider_type: ProviderType::Anthropic,
        base_url: None,
        model: "claude-test".to_string(),
        credential_ref: Some(CredentialRef::new("test:ai")),
        is_active: true,
        supports_native_tool_calling: true,
        extra_headers: Vec::new(),
        max_tokens_override: None,
        web_research_enabled: false,
        extension_kind: None,
        extension_settings: None,
        attestation_url: None,
        created_at: now,
        updated_at: now,
    }
}

struct Fixture {
    state: AppState,
    _dir: tempfile::TempDir,
    server: Server,
    config: AiProviderConfig,
}

async fn fixture(
    credentials: InMemoryCredentialStore,
    extension: Option<Arc<dyn SessionExtension>>,
) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let db = SqliteProfileStore::connect_plaintext(&dir.path().join("main.db"))
        .await
        .unwrap();
    let server = ServerBuilder::new()
        .name("web-1")
        .username("root")
        .post_ingest_policy(ssh_manager_core::profiles::PostIngestPolicy::Balanced)
        .build();
    let config = provider_config();
    db.create_server(&server).await.unwrap();
    db.ai_provider_store().create(&config).await.unwrap();
    let data_changes = db.data_changes();
    let state = AppState {
        sessions: crate::session::SessionManager::new(),
        session_extension: extension,
        root_key_fingerprint: [0; 32],
        ai_provider_store: Arc::new(db.ai_provider_store()),
        backup_store: db.backup_store(),
        policy_store: db.policy_store(),
        prompt_history_store: db.prompt_history_store(),
        chat_session_store: db.chat_session_store(),
        profile_store: Arc::new(db),
        credential_store: Arc::new(credentials),
        key_file_reader: Arc::new(ssh_manager_core::ssh::mock::MockKeyFileReader::new()),
        keychain: credentials_keyring::KeychainAvailability::Available,
        database_host_keys: Arc::new(crate::test_support::database_host_keys(dir.path()).await),
        security_store: crate::test_support::security_store(dir.path()).await,
        host_key_store: Arc::new(NoHostKeys),
        data_changes,
        connector: Arc::new(crate::test_connection::RealConnector),
        entitlements: Arc::new(ssh_manager_core::entitlements::FixedEntitlements(
            ssh_manager_core::entitlements::Entitlements::free(),
        )),
        pending_host_key_confirmations: ConfirmationRegistry::new(),
        pending_auth_prompts: Default::default(),
        connect_attempts: Default::default(),
        pending_action_confirmations: ConfirmationRegistry::new(),
        pending_request_hub: Default::default(),
        running_command_cancellations: Arc::new(ConfirmationRegistry::new()),
        mcp: crate::state::McpState::default(),
        rate_limit_registry: ai_providers::RateLimitRegistry::new(),
        pending_ssh_config_import: Mutex::new(None),
        outgoing_transform: None,
        chat_content: Default::default(),
        title_attempts: Default::default(),
        ai_usage_observers: Default::default(),
        activity: Default::default(),
        ai_provider_decorators: Default::default(),
        ai_provider_kinds: Default::default(),
    };
    Fixture {
        state,
        _dir: dir,
        server,
        config,
    }
}

struct Run {
    built: Result<BuiltSession, CommandError>,
    commands: Arc<Mutex<Vec<String>>>,
}

async fn run(
    fx: &Fixture,
    server_id: ServerId,
    server: Server,
    uname: Result<String, ()>,
    id_u: Result<String, ()>,
    resume: Option<uuid::Uuid>,
) -> Run {
    let lookup = plain_lookup(server_id);
    run_with_lookup(fx, server_id, server, uname, id_u, resume, lookup).await
}

fn plain_lookup(server_id: ServerId) -> ScopeLookup {
    ScopeLookup {
        scope: Some(ServerScope {
            server_id,
            group_chain: Vec::new(),
            tags: Vec::new(),
        }),
        incomplete: false,
    }
}

async fn run_with_lookup(
    fx: &Fixture,
    server_id: ServerId,
    server: Server,
    uname: Result<String, ()>,
    id_u: Result<String, ()>,
    resume: Option<uuid::Uuid>,
    scope_lookup: ScopeLookup,
) -> Run {
    let commands = Arc::new(Mutex::new(Vec::new()));
    let transport = ScriptedTransport {
        uname,
        shell: ok("shell:bash"),
        fixed_shell: None,
        id_u,
        commands: commands.clone(),
        disconnected: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    build_with_transport(fx, server_id, server, transport, resume, scope_lookup).await
}

async fn build_with_transport(
    fx: &Fixture,
    server_id: ServerId,
    server: Server,
    transport: ScriptedTransport,
    resume: Option<uuid::Uuid>,
    scope_lookup: ScopeLookup,
) -> Run {
    let commands = transport.commands.clone();
    let built = build_session(
        &fx.state,
        Box::new(transport),
        SessionBuildInput {
            server_id,
            session_id: uuid::Uuid::new_v4(),
            server,
            resume,
            persist_chat_session: true,
            active_config: fx.config.clone(),
            ai_provider: Box::new(NoopAi),
            ai_provider_budget: Arc::new(ProviderBudgetGuard::new()),
            scope_lookup,
            prompt_language: PromptLanguage::En,
            second_opinion: None,
            second_opinion_setup_failed: false,
            injection_check: None,
            red_risk_always_confirm: true,
            exec_latch: crate::session::ExecLatch::new(),
        },
    )
    .await;
    Run { built, commands }
}

fn ok(text: &str) -> Result<String, ()> {
    Ok(text.to_string())
}

#[tokio::test]
async fn test_sudo_password_is_masked_by_the_built_redactor() {
    let probe = ServerBuilder::new()
        .name("web-1")
        .username("root")
        .post_ingest_policy(ssh_manager_core::profiles::PostIngestPolicy::Balanced)
        .build();
    let creds = InMemoryCredentialStore::new().with_secret(
        &crate::credential_slots::sudo_password_credential_ref(probe.id),
        SUDO_SECRET,
    );
    let mut fx = fixture(creds, None).await;
    fx.server.id = probe.id;
    let db_server = Server {
        id: probe.id,
        ..fx.server.clone()
    };
    fx.state
        .profile_store
        .create_server(&db_server)
        .await
        .unwrap();
    let run = run(
        &fx,
        probe.id,
        db_server,
        ok("Linux x 6.1"),
        ok("1000"),
        None,
    )
    .await;
    let session = run.built.unwrap().session;
    let out = session
        .redactor
        .redact_text(&format!("password is {SUDO_SECRET} ok"));
    assert!(!out.contains(SUDO_SECRET), "sudo password leaked: {out}");
    assert_eq!(
        session.safety.sudo_password.get().unwrap().expose_secret(),
        SUDO_SECRET
    );
}

#[tokio::test]
async fn test_extension_known_secrets_are_masked() {
    let fx = fixture(
        InMemoryCredentialStore::new(),
        Some(Arc::new(SecretExtension)),
    )
    .await;
    let run = run(
        &fx,
        fx.server.id,
        fx.server.clone(),
        ok("Linux x 6.1"),
        ok("1000"),
        None,
    )
    .await;
    let session = run.built.unwrap().session;
    let out = session
        .redactor
        .redact_text(&format!("token {EXT_SECRET} end"));
    assert!(!out.contains(EXT_SECRET), "extension secret leaked: {out}");
}

#[tokio::test]
async fn test_uname_banner_is_the_first_history_message_and_fenced() {
    let fx = fixture(InMemoryCredentialStore::new(), None).await;
    let run = run(
        &fx,
        fx.server.id,
        fx.server.clone(),
        ok("Linux web-1 6.1.0 x86_64"),
        ok("0"),
        None,
    )
    .await;
    let session = run.built.unwrap().session;
    let ctx = session.ai.context.lock().await;
    let first = ctx.history.first().expect("banner message");
    assert_eq!(first.role, Role::ActionResult);
    let MessageContent::Text(text) = &first.content else {
        panic!("banner is text");
    };
    assert_eq!(
        text,
        &fence_untrusted(
            UntrustedKind::RemoteOsInfo,
            "uname -a",
            "Linux web-1 6.1.0 x86_64"
        )
    );
    assert_eq!(session.is_root(), Some(true));
}

#[tokio::test]
async fn test_failed_id_u_probe_means_root_unknown_and_does_not_fail_connect() {
    let fx = fixture(InMemoryCredentialStore::new(), None).await;
    let run = run(
        &fx,
        fx.server.id,
        fx.server.clone(),
        ok("Linux x 6.1"),
        Err(()),
        None,
    )
    .await;
    let built = run.built.expect("connect must not fail");
    assert_eq!(built.session.is_root(), None);
}

#[tokio::test]
async fn test_resume_loads_history_and_flags_untrusted_content() {
    let fx = fixture(InMemoryCredentialStore::new(), None).await;
    let store = &fx.state.chat_session_store;
    let chat_id = store
        .create_session(&fx.server.id, Some(fx.config.id.0))
        .await
        .unwrap();
    let fenced = ChatMessage {
        role: Role::ActionResult,
        content: MessageContent::Text(fence_untrusted(
            UntrustedKind::CommandStdout,
            "cat /etc/motd",
            "hello",
        )),
    };
    store.append_message(chat_id, &fenced).await.unwrap();
    let run = run(
        &fx,
        fx.server.id,
        fx.server.clone(),
        Err(()),
        ok("1000"),
        Some(chat_id),
    )
    .await;
    let built = run.built.unwrap();
    assert_eq!(built.chat_session_id, Some(chat_id));
    let session = built.session;
    let ctx = session.ai.context.lock().await;
    // No banner (uname failed): exactly the stored message.
    assert_eq!(ctx.history.len(), 1);
    assert!(ctx.history[0].content == fenced.content);
    assert!(session
        .safety
        .untrusted_content_ingested
        .load(Ordering::SeqCst));
}

/// Issue #2047 (Spec 0064, Part 8): a new or resumed session starts with the
/// current notes in the system text, and the record of what the model was
/// told equals that snapshot, so the first message announces nothing.
#[tokio::test]
async fn test_new_session_snapshots_the_current_notes_and_records_them_as_announced() {
    let fx = fixture(InMemoryCredentialStore::new(), None).await;
    let mut server = fx.server.clone();
    server.notes = "AKTUELLE-NOTIZ".to_string();
    fx.state.profile_store.update_server(&server).await.unwrap();
    let run = run(&fx, server.id, server, Err(()), ok("1000"), None).await;
    let session = run.built.expect("connect must not fail").session;

    let parts = session.ai.system_context_parts.lock().await.clone();
    assert_eq!(parts.note_sections.len(), 1);
    assert!(parts.note_sections[0].text.contains("AKTUELLE-NOTIZ"));
    assert!(session
        .ai
        .context
        .lock()
        .await
        .system_context
        .contains("AKTUELLE-NOTIZ"));
    assert_eq!(
        *session.ai.announced_notes.lock().await,
        parts.note_sections
    );
    // No request yet: the first message still takes over newer notes.
    assert!(session
        .ai
        .note_snapshot_open
        .load(std::sync::atomic::Ordering::SeqCst));
    assert!(
        !crate::orchestration::announce_note_changes(
            &session,
            std::future::ready(parts.note_sections.to_vec()),
            crate::orchestration::HistoryPlacement::Append { persist: true }
        )
        .await
    );
}

fn is_first_question(message: &ChatMessage) -> bool {
    matches!(&message.content, MessageContent::Text(t) if t == "first question")
}

/// The history as the next request would carry it.
async fn sent_history(session: &crate::session::Session) -> String {
    let context = session.ai.context.lock().await.clone();
    let parts = session.ai.system_context_parts.lock().await.clone();
    let sent = crate::compaction::compact_for_send(
        session,
        uuid::Uuid::new_v4(),
        &crate::events::TestEmitter::default(),
        context,
        &parts,
        usize::MAX / 1_000,
    )
    .await;
    format!("{:?}", sent.history)
}

/// Issue #2047: note entries of an earlier session (stored by a send; the
/// entry of a retry is in memory only) must not override the current notes,
/// which a resumed session has in its system text.
#[tokio::test]
async fn test_resume_after_a_send_and_a_retry_leaves_no_outdated_note_in_the_context() {
    use crate::orchestration::{announce_note_changes, push_history, HistoryPlacement};

    let fx = fixture(InMemoryCredentialStore::new(), None).await;
    let mut server = fx.server.clone();
    server.notes = "NOTE-ONE".to_string();
    fx.state.profile_store.update_server(&server).await.unwrap();
    let first = run(&fx, server.id, server.clone(), Err(()), ok("1000"), None)
        .await
        .built
        .unwrap();
    let chat_id = first.chat_session_id.unwrap();
    let session = first.session;
    let server_id = session.server_id;
    let notes = |text: &str| vec![server_note_section(server_id, "web-1", text)];
    let user = |text: &str| ChatMessage {
        role: Role::User,
        content: MessageContent::Text(text.to_string()),
    };

    // As after the session's first answered request: later changes go into the history.
    session
        .ai
        .note_snapshot_open
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let send = HistoryPlacement::Append { persist: true };
    assert!(
        announce_note_changes(
            &session,
            std::future::ready(notes("NOTE-TWO").to_vec()),
            send
        )
        .await
    );
    push_history(&session, user("first question")).await;
    let retry = HistoryPlacement::BeforeLastUserText;
    assert!(
        announce_note_changes(
            &session,
            std::future::ready(notes("NOTE-THREE").to_vec()),
            retry
        )
        .await
    );
    // An approved note update of that session, stored like the other entries.
    let update = ChatMessage {
        role: Role::ActionResult,
        content: MessageContent::Text(
            "<note_update_result target=\"current_server\" name=\"web-1\">\nNOTE-OLD-UPDATE\n\
             </note_update_result>"
                .to_string(),
        ),
    };
    push_history(&session, update).await;

    server.notes = "NOTE-THREE".to_string();
    fx.state.profile_store.update_server(&server).await.unwrap();
    let stored = fx
        .state
        .chat_session_store
        .load_session(chat_id)
        .await
        .unwrap();
    let stored_text = format!("{stored:?}");
    assert!(stored_text.contains("NOTE-TWO") && !stored_text.contains("NOTE-THREE"));

    let resumed = run(&fx, server.id, server, Err(()), ok("1000"), Some(chat_id))
        .await
        .built
        .unwrap()
        .session;
    // The transcript keeps the stored text.
    let ctx = resumed.ai.context.lock().await.clone();
    assert_eq!(ctx.history, stored);
    assert!(ctx.system_context.contains("NOTE-THREE"));
    let sent = sent_history(&resumed).await;
    assert!(!sent.contains("NOTE-TWO"), "{sent}");
    assert!(!sent.contains("NOTE-OLD-UPDATE"), "{sent}");
    assert!(sent.contains("<note_change>") && sent.contains("<note_update_result>"));
    // A retry after the resumed session's first answered request inserts in front of
    // the stored user text; that new entry keeps its text.
    resumed
        .ai
        .note_snapshot_open
        .store(false, std::sync::atomic::Ordering::SeqCst);
    resumed
        .ai
        .context
        .lock()
        .await
        .history
        .truncate(1 + stored.iter().position(is_first_question).unwrap());
    assert!(
        announce_note_changes(
            &resumed,
            std::future::ready(notes("NOTE-FOUR").to_vec()),
            retry
        )
        .await
    );
    let sent = sent_history(&resumed).await;
    assert!(sent.contains("NOTE-FOUR"), "{sent}");
    assert!(!sent.contains("NOTE-TWO"), "{sent}");
    assert!(resumed
        .safety
        .untrusted_content_ingested
        .load(Ordering::SeqCst));
}

#[tokio::test]
async fn test_resuming_an_unknown_id_returns_chat_session_not_found() {
    let fx = fixture(InMemoryCredentialStore::new(), None).await;
    let run = run(
        &fx,
        fx.server.id,
        fx.server.clone(),
        Err(()),
        ok("1000"),
        Some(uuid::Uuid::new_v4()),
    )
    .await;
    assert_eq!(
        run.built.err().unwrap().code,
        Some(crate::error::CHAT_SESSION_NOT_FOUND)
    );
}

#[tokio::test]
async fn test_uname_banner_precedes_resumed_stored_history() {
    let fx = fixture(InMemoryCredentialStore::new(), None).await;
    let store = &fx.state.chat_session_store;
    let chat_id = store
        .create_session(&fx.server.id, Some(fx.config.id.0))
        .await
        .unwrap();
    let stored = ChatMessage {
        role: Role::ActionResult,
        content: MessageContent::Text(fence_untrusted(
            UntrustedKind::CommandStdout,
            "cat /etc/motd",
            "hello",
        )),
    };
    store.append_message(chat_id, &stored).await.unwrap();
    let run = run(
        &fx,
        fx.server.id,
        fx.server.clone(),
        ok("Linux web-1 6.1.0 x86_64"),
        ok("0"),
        Some(chat_id),
    )
    .await;
    let session = run.built.unwrap().session;
    let ctx = session.ai.context.lock().await;
    assert_eq!(ctx.history.len(), 2);
    let MessageContent::Text(first) = &ctx.history[0].content else {
        panic!("banner is text");
    };
    assert_eq!(
        first,
        &fence_untrusted(
            UntrustedKind::RemoteOsInfo,
            "uname -a",
            "Linux web-1 6.1.0 x86_64"
        )
    );
    assert!(ctx.history[1].content == stored.content);
}

#[tokio::test]
async fn test_local_pseudo_server_gets_no_sudo_password_and_no_root_probe() {
    // A sudo password stored for some other server must not reach the local one.
    let other = ServerId(uuid::Uuid::new_v4());
    let creds = InMemoryCredentialStore::new().with_secret(
        &crate::credential_slots::sudo_password_credential_ref(other),
        SUDO_SECRET,
    );
    let fx = fixture(creds, None).await;
    let local_id = crate::dto::LOCAL_SERVER_ID;
    let mut local = fx.server.clone();
    local.id = local_id;
    let run = run(&fx, local_id, local, ok("Linux x 6.1"), ok("0"), None).await;
    let built = run.built.unwrap();
    assert!(built.session.safety.sudo_password.get().is_none());
    assert_eq!(built.session.is_root(), None);
    assert_eq!(built.chat_session_id, None);
    // No `id -u`; after the shell probe the only other command is the fixed
    // sftp-server probe of the SFTP fallback (the scripted transport has no
    // SFTP subsystem).
    let commands = run.commands.lock().unwrap();
    assert_eq!(commands[..2], ["uname -a", SHELL_PROBE]);
    assert!(commands[2..].iter().all(|c| c.contains("sftp-server")));
}

fn redaction_notices(emitter: &crate::events::TestEmitter) -> usize {
    emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, p)| p["code"] == "REDACTION_INCOMPLETE")
        .count()
}

/// Connects with the given store behind `state.profile_store`; the scope
/// lookup is taken from that store exactly as a connect does.
async fn connect_with_store(
    mut fx: Fixture,
    store: ssh_manager_core::testing::InMemoryProfileStore,
) -> crate::session::Session {
    let server = fx.server.clone();
    fx.state.profile_store = Arc::new(store);
    let lookup =
        crate::session_extension::scope_lookup(fx.state.profile_store.as_ref(), server.id, None)
            .await;
    let run = run_with_lookup(
        &fx,
        server.id,
        server,
        ok("Linux x 6.1"),
        ok("1000"),
        None,
        lookup,
    )
    .await;
    run.built.unwrap().session
}

/// Issue #1058: a failing `get_server` at connect starts the session with
/// the flag set; the first turn announces it exactly once.
#[tokio::test]
async fn test_failing_scope_lookup_sets_redaction_incomplete_flag_and_one_notice() {
    let fx = fixture(InMemoryCredentialStore::new(), None).await;
    let store =
        ssh_manager_core::testing::InMemoryProfileStore::new().with_server(fx.server.clone());
    store.fail_get_server.store(true, Ordering::SeqCst);
    let session = connect_with_store(fx, store).await;
    assert!(session
        .safety
        .redaction_incomplete_notice_pending
        .load(Ordering::SeqCst));
    let emitter = crate::events::TestEmitter::default();
    for _ in 0..2 {
        crate::orchestration::action_exec::announce_session_setup_notices(
            &session,
            uuid::Uuid::new_v4(),
            &emitter,
        );
    }
    assert_eq!(redaction_notices(&emitter), 1);
}

/// Issue #1058: healthy stores leave the flag clear and send no notice.
#[tokio::test]
async fn test_healthy_stores_leave_redaction_incomplete_flag_clear() {
    let fx = fixture(InMemoryCredentialStore::new(), None).await;
    let store =
        ssh_manager_core::testing::InMemoryProfileStore::new().with_server(fx.server.clone());
    let session = connect_with_store(fx, store).await;
    assert!(!session
        .safety
        .redaction_incomplete_notice_pending
        .load(Ordering::SeqCst));
    let emitter = crate::events::TestEmitter::default();
    crate::orchestration::action_exec::announce_session_setup_notices(
        &session,
        uuid::Uuid::new_v4(),
        &emitter,
    );
    assert_eq!(redaction_notices(&emitter), 0);
}

/// The probe decides the session's shell; a failed probe is not POSIX.
#[tokio::test]
async fn test_shell_probe_sets_the_command_shell() {
    let fx = fixture(InMemoryCredentialStore::new(), None).await;
    for (answer, expected) in [
        (ok("shell:bash"), CommandShell::Posix),
        (ok("shell:-zsh"), CommandShell::Status),
        (ok("shell:fish"), CommandShell::Status),
        (Err(()), CommandShell::Other),
    ] {
        let transport = ScriptedTransport {
            uname: ok("Linux x 6.1"),
            shell: answer.clone(),
            fixed_shell: None,
            id_u: ok("1000"),
            commands: Arc::new(Mutex::new(Vec::new())),
            disconnected: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let run = build_with_transport(
            &fx,
            fx.server.id,
            fx.server.clone(),
            transport,
            None,
            plain_lookup(fx.server.id),
        )
        .await;
        let built = run.built.expect("connect must not fail");
        assert_eq!(
            (built.session.safety.command_shell() == CommandShell::Posix),
            expected == CommandShell::Posix,
            "{answer:?}"
        );
    }
}

/// A transport that names its shell (the local pseudo-server) is not probed:
/// `cmd /C` on Windows is never read as a POSIX shell.
#[tokio::test]
async fn test_transport_shell_is_used_without_probe() {
    let fx = fixture(InMemoryCredentialStore::new(), None).await;
    let local_id = crate::dto::LOCAL_SERVER_ID;
    let mut local = fx.server.clone();
    local.id = local_id;
    let transport = ScriptedTransport {
        uname: ok("Windows"),
        shell: ok("shell:bash"),
        fixed_shell: Some(CommandShell::Other),
        id_u: ok("0"),
        commands: Arc::new(Mutex::new(Vec::new())),
        disconnected: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    let run = build_with_transport(
        &fx,
        local_id,
        local,
        transport,
        None,
        plain_lookup(local_id),
    )
    .await;
    let built = run.built.expect("connect must not fail");
    assert!(!(built.session.safety.command_shell() == CommandShell::Posix));
    let commands = run.commands.lock().unwrap();
    assert_eq!(commands[0], "uname -a");
    assert!(commands[1..].iter().all(|c| c.contains("sftp-server")));
}

/// Issue #1647: an extension reporting its known secrets as incomplete
/// raises the flag and the one-time notice at connect; the secret stays masked.
#[tokio::test]
async fn test_extension_incomplete_sets_flag_notice_and_keeps_masking() {
    let fx = fixture(
        InMemoryCredentialStore::new(),
        Some(Arc::new(IncompleteSecretExtension)),
    )
    .await;
    let run = run(
        &fx,
        fx.server.id,
        fx.server.clone(),
        ok("Linux x 6.1"),
        ok("1000"),
        None,
    )
    .await;
    let session = run.built.unwrap().session;
    assert!(session.safety.redaction_incomplete.load(Ordering::SeqCst));
    assert!(session
        .safety
        .redaction_incomplete_notice_pending
        .load(Ordering::SeqCst));
    let out = session.redactor.redact_text(&format!("t {EXT_SECRET}"));
    assert!(!out.contains(EXT_SECRET), "extension secret leaked: {out}");
}

/// Issue #1647: the reconnect path takes the extension's signal as well.
#[tokio::test]
async fn test_redaction_for_reconnect_follows_extension_incomplete() {
    for (ext, expected) in [
        (
            Arc::new(IncompleteSecretExtension) as Arc<dyn SessionExtension>,
            true,
        ),
        (
            Arc::new(SecretExtension) as Arc<dyn SessionExtension>,
            false,
        ),
    ] {
        let fx = fixture(InMemoryCredentialStore::new(), Some(ext)).await;
        let session = run(
            &fx,
            fx.server.id,
            fx.server.clone(),
            ok("Linux x 6.1"),
            ok("1000"),
            None,
        )
        .await
        .built
        .unwrap()
        .session;
        let lookup = ScopeLookup {
            scope: Some(ServerScope {
                server_id: fx.server.id,
                group_chain: Vec::new(),
                tags: Vec::new(),
            }),
            incomplete: false,
        };
        let (redactor, incomplete, _) =
            redaction_for_reconnect(&fx.state, &session, fx.server.id, &lookup).await;
        assert_eq!(incomplete, expected);
        assert!(!redactor
            .redact_text(&format!("t {EXT_SECRET}"))
            .contains(EXT_SECRET));
    }
}

// --- Issue #1666: what the server offers ---------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Exec {
    Works,
    Refused,
    Hangs,
    /// Any exec request (probe or SFTP fallback) fails the test.
    Forbidden,
}

/// A server whose exec, SFTP subsystem, SFTP-over-exec and shell are set
/// up per test.
struct CapabilityTransport {
    exec: Exec,
    subsystem: bool,
    sftp_over_exec: bool,
    shell: bool,
    /// Every request (exec, SFTP, shell) hangs (issue #1833).
    never_answers: bool,
}

const SFTP_SERVER: &str = "/usr/lib/openssh/sftp-server";

struct EndedShell;

#[async_trait]
impl InteractiveShell for EndedShell {
    async fn write(&mut self, _data: &[u8]) -> Result<(), SshError> {
        Ok(())
    }
    async fn read(&mut self) -> Result<Vec<u8>, SshError> {
        Ok(Vec::new())
    }
    async fn resize(&mut self, _size: PtySize) -> Result<(), SshError> {
        Ok(())
    }
}

fn sftp_with_file() -> Box<dyn ssh_manager_core::ssh::SftpSession> {
    Box::new(ssh_manager_core::ssh::mock::MockSftpSession::new().with_file("/home/a.txt", "x"))
}

#[async_trait]
impl SshTransport for CapabilityTransport {
    async fn execute(&mut self, command: &str) -> Result<CommandOutput, SshError> {
        if self.never_answers {
            std::future::pending::<()>().await;
        }
        match self.exec {
            Exec::Refused => return Err(SshError::ExecUnavailable("refused".into())),
            Exec::Hangs => std::future::pending::<()>().await,
            Exec::Forbidden => panic!("no exec call expected: {command}"),
            Exec::Works => {}
        }
        let stdout = if command.contains("sftp-server") {
            format!("{SFTP_SERVER}\n")
        } else {
            "Linux x 6.1".to_string()
        };
        Ok(CommandOutput {
            stdout: stdout.into_bytes(),
            stderr: Vec::new(),
            exit_code: Some(0),
            truncated: false,
        })
    }
    async fn open_shell(&mut self, _size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        if self.never_answers {
            std::future::pending::<()>().await;
        }
        if self.shell {
            Ok(Box::new(EndedShell))
        } else {
            Err(SshError::ShellUnavailable("refused".into()))
        }
    }
    async fn open_sftp(&mut self) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
        if self.never_answers {
            std::future::pending::<()>().await;
        }
        if self.subsystem {
            Ok(sftp_with_file())
        } else {
            Err(SshError::SftpUnavailable("subsystem refused".into()))
        }
    }
    async fn open_sftp_via_exec(
        &mut self,
        command: &str,
    ) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
        assert_ne!(self.exec, Exec::Forbidden, "no exec call expected");
        assert_eq!(command, SFTP_SERVER, "no sudo, only the probed path");
        if self.sftp_over_exec {
            Ok(sftp_with_file())
        } else {
            Err(SshError::ExecUnavailable("refused".into()))
        }
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        Ok(())
    }
}

async fn connect_capabilities(
    transport: CapabilityTransport,
) -> Result<BuiltSession, CommandError> {
    connect_capabilities_for(transport, false).await
}

async fn connect_capabilities_for(
    transport: CapabilityTransport,
    file_transfer_only: bool,
) -> Result<BuiltSession, CommandError> {
    let pause = transport.exec == Exec::Hangs || transport.never_answers;
    connect_with_transport(Box::new(transport), file_transfer_only, pause).await
}

async fn connect_with_transport(
    transport: Box<dyn SshTransport>,
    file_transfer_only: bool,
    pause_time: bool,
) -> Result<BuiltSession, CommandError> {
    let fx = fixture(InMemoryCredentialStore::new(), None).await;
    let mut server = fx.server.clone();
    server.file_transfer_only = file_transfer_only;
    if pause_time {
        // After the fixture: the SQLite pool needs real time to start.
        tokio::time::pause();
    }
    build_session(
        &fx.state,
        transport,
        SessionBuildInput {
            server_id: server.id,
            session_id: uuid::Uuid::new_v4(),
            server,
            resume: None,
            persist_chat_session: false,
            active_config: fx.config.clone(),
            ai_provider: Box::new(NoopAi),
            ai_provider_budget: Arc::new(ProviderBudgetGuard::new()),
            scope_lookup: ScopeLookup {
                scope: None,
                incomplete: false,
            },
            prompt_language: PromptLanguage::En,
            second_opinion: None,
            second_opinion_setup_failed: false,
            injection_check: None,
            red_risk_always_confirm: true,
            exec_latch: crate::session::ExecLatch::new(),
        },
    )
    .await
}

fn caps(shell: ShellCapability, exec: bool, sftp: bool, via_exec: bool) -> SessionCapabilities {
    SessionCapabilities {
        shell,
        exec,
        sftp,
        sftp_via_exec: via_exec,
        file_transfer_only: false,
    }
}

#[tokio::test]
async fn test_exec_refused_means_no_shell_but_sftp_works() {
    let built = connect_capabilities(CapabilityTransport {
        exec: Exec::Refused,
        subsystem: true,
        sftp_over_exec: false,
        shell: true,
        never_answers: false,
    })
    .await
    .unwrap();
    assert_eq!(
        built.session.capabilities(),
        caps(ShellCapability::Unavailable, false, true, false)
    );
}

/// Issue #1667: the tools and the prompt of a session follow what the
/// server offers; with everything available nothing is added.
#[tokio::test]
async fn test_session_tools_and_prompt_follow_the_capabilities() {
    let no_exec = connect_capabilities(CapabilityTransport {
        exec: Exec::Refused,
        subsystem: true,
        sftp_over_exec: false,
        shell: true,
        never_answers: false,
    })
    .await
    .unwrap();
    let ctx = no_exec.session.ai.context.lock().await;
    let names: Vec<&str> = ctx
        .available_actions
        .iter()
        .map(|a| a.name.as_str())
        .collect();
    assert!(!names.contains(&"suggest_command"), "{names:?}");
    assert!(names.contains(&"read_remote_file"));
    assert!(ctx
        .system_context
        .contains("does not allow running commands"));
    drop(ctx);

    let no_sftp = connect_capabilities(CapabilityTransport {
        exec: Exec::Works,
        subsystem: false,
        sftp_over_exec: false,
        shell: true,
        never_answers: false,
    })
    .await
    .unwrap();
    let ctx = no_sftp.session.ai.context.lock().await;
    let names: Vec<&str> = ctx
        .available_actions
        .iter()
        .map(|a| a.name.as_str())
        .collect();
    assert!(names.contains(&"suggest_command"));
    assert!(!names.contains(&"read_remote_file") && !names.contains(&"write_remote_file"));
    assert!(ctx.system_context.contains("offers no file access (SFTP)"));
    drop(ctx);

    let full = connect_capabilities(CapabilityTransport {
        exec: Exec::Works,
        subsystem: true,
        sftp_over_exec: false,
        shell: true,
        never_answers: false,
    })
    .await
    .unwrap();
    let ctx = full.session.ai.context.lock().await;
    assert_eq!(
        ctx.available_actions,
        crate::system_prompt::session_action_schemas(crate::system_prompt::PromptLanguage::En)
    );
    assert!(!ctx
        .system_context
        .contains("does not allow running commands"));
    assert!(!ctx.system_context.contains("offers no file access"));
}

/// Issue #1847: connect and a chat message build the prompt and the action
/// list through the same function, so for the same server and capabilities
/// the result is the same.
#[tokio::test]
async fn test_connect_and_send_turn_get_the_same_prompt_and_actions() {
    let fx = fixture(InMemoryCredentialStore::new(), None).await;
    let server = fx.server.clone();
    let built = build_session(
        &fx.state,
        Box::new(CapabilityTransport {
            exec: Exec::Works,
            subsystem: false,
            sftp_over_exec: false,
            shell: true,
            never_answers: false,
        }),
        SessionBuildInput {
            server_id: server.id,
            session_id: uuid::Uuid::new_v4(),
            server: server.clone(),
            resume: None,
            persist_chat_session: false,
            active_config: fx.config.clone(),
            ai_provider: Box::new(NoopAi),
            ai_provider_budget: Arc::new(ProviderBudgetGuard::new()),
            scope_lookup: ScopeLookup {
                scope: None,
                incomplete: false,
            },
            prompt_language: PromptLanguage::En,
            second_opinion: None,
            second_opinion_setup_failed: false,
            injection_check: None,
            red_risk_always_confirm: true,
            exec_latch: crate::session::ExecLatch::new(),
        },
    )
    .await
    .unwrap();
    let session = built.session;

    // What the chat turn does: same inputs, the live capabilities.
    let turn = build_session_prompt_context(SessionPromptInput {
        language: PromptLanguage::En,
        server_name: &server.name,
        server_id: &server.id,
        tags: &server.tags,
        local_notes: "",
        capabilities: session.capabilities(),
        extension: None,
        extension_scope: None,
        redactor: &session.redactor,
        profile_store: fx.state.profile_store.as_ref(),
        policy_store: &fx.state.policy_store,
        file_backups: &[],
    })
    .await;

    let ctx = session.ai.context.lock().await;
    assert_eq!(ctx.system_context, turn.parts.assemble());
    assert_eq!(ctx.available_actions, turn.available_actions);
    // The capability section is in there, i.e. the comparison is not vacuous.
    assert!(ctx.system_context.contains("offers no file access (SFTP)"));
}

/// A built session on a transport with a shell, for the prompt tests.
async fn plain_built_session(fx: &Fixture) -> BuiltSession {
    build_session(
        &fx.state,
        Box::new(CapabilityTransport {
            exec: Exec::Works,
            subsystem: false,
            sftp_over_exec: false,
            shell: true,
            never_answers: false,
        }),
        SessionBuildInput {
            server_id: fx.server.id,
            session_id: uuid::Uuid::new_v4(),
            server: fx.server.clone(),
            resume: None,
            persist_chat_session: false,
            active_config: fx.config.clone(),
            ai_provider: Box::new(NoopAi),
            ai_provider_budget: Arc::new(ProviderBudgetGuard::new()),
            scope_lookup: ScopeLookup {
                scope: None,
                incomplete: false,
            },
            prompt_language: PromptLanguage::En,
            second_opinion: None,
            second_opinion_setup_failed: false,
            injection_check: None,
            red_risk_always_confirm: true,
            exec_latch: crate::session::ExecLatch::new(),
        },
    )
    .await
    .unwrap()
}

/// Issue #1953: with entries the prompt of a chat message gets the fenced
/// backups section after everything else; without entries the assembled
/// prompt is exactly what it was before (the stable base is untouched).
#[tokio::test]
async fn test_backups_section_is_appended_only_with_entries() {
    let fx = fixture(InMemoryCredentialStore::new(), None).await;
    let server = fx.server.clone();
    let built = plain_built_session(&fx).await;
    let session = built.session;
    let entry = |backup: &str, via_sudo: bool| persistence_sqlite::ChatFileBackup {
        id: uuid::Uuid::new_v4(),
        chat_session_id: uuid::Uuid::new_v4(),
        original_path: "/etc/app.conf".to_string(),
        backup_path: backup.to_string(),
        created_at: chrono::Utc::now(),
        via_sudo,
    };
    let entries = [
        entry("/etc/app.conf.smartssh-backup-2", true),
        entry("/etc/app.conf.smartssh-backup-1", false),
    ];
    let (server_name, server_id, tags) = (&server.name, &server.id, &server.tags);
    let (session, fx) = (&session, &fx);
    let build = |file_backups: Vec<persistence_sqlite::ChatFileBackup>| async move {
        build_session_prompt_context(SessionPromptInput {
            language: PromptLanguage::En,
            server_name,
            server_id,
            tags,
            local_notes: "",
            capabilities: session.capabilities(),
            extension: None,
            extension_scope: None,
            redactor: &session.redactor,
            profile_store: fx.state.profile_store.as_ref(),
            policy_store: &fx.state.policy_store,
            file_backups: &file_backups,
        })
        .await
    };
    let without = build(Vec::new()).await;
    let with = build(entries.to_vec()).await;

    assert_eq!(with.parts.base, without.parts.base);
    let without_prompt = without.parts.assemble();
    assert!(!without_prompt.contains("smartssh-backup"));
    let with_prompt = with.parts.assemble();
    assert!(with_prompt.starts_with(&without_prompt));
    let added = &with_prompt[without_prompt.len()..];
    assert!(added.contains("<file_backups"), "{added}");
    let newest = added.find("backup-2").expect("newest entry listed");
    assert!(newest < added.find("backup-1").expect("older entry listed"));
    assert!(added.contains("created with sudo"));
}

/// A redactor that masks one marker word, to plant a "secret" in a path.
struct MaskWord(&'static str);

impl ssh_manager_core::ai::OutputRedactor for MaskWord {
    fn redact(&self, output: &CommandOutput) -> CommandOutput {
        output.clone()
    }
    fn redact_text(&self, text: &str) -> String {
        text.replace(self.0, "[REDACTED]")
    }
}

fn backup_entry(original: &str, backup: &str) -> persistence_sqlite::ChatFileBackup {
    persistence_sqlite::ChatFileBackup {
        id: uuid::Uuid::new_v4(),
        chat_session_id: uuid::Uuid::new_v4(),
        original_path: original.to_string(),
        backup_path: backup.to_string(),
        created_at: chrono::Utc::now(),
        via_sudo: false,
    }
}

/// Issue #1953: the backups section holds paths the AI chose and the server
/// derived, so a non-empty section is untrusted content (Spec 0039, section
/// 5) and an entry the redactor would change is not listed.
#[tokio::test]
async fn test_backups_section_is_untrusted_and_leaves_out_redacted_paths() {
    let fx = fixture(InMemoryCredentialStore::new(), None).await;
    let built = plain_built_session(&fx).await;
    let session = &built.session;
    let server = &fx.server;
    let masking = MaskWord("hunter2");
    let build = |file_backups: Vec<persistence_sqlite::ChatFileBackup>| {
        let (fx, masking) = (&fx, &masking);
        async move {
            build_session_prompt_context(SessionPromptInput {
                language: PromptLanguage::En,
                server_name: &server.name,
                server_id: &server.id,
                tags: &server.tags,
                local_notes: "",
                capabilities: session.capabilities(),
                extension: None,
                extension_scope: None,
                redactor: masking,
                profile_store: fx.state.profile_store.as_ref(),
                policy_store: &fx.state.policy_store,
                file_backups: &file_backups,
            })
            .await
        }
    };

    assert!(!build(Vec::new()).await.notes_present);

    let kept = backup_entry("/etc/app.conf", "/etc/app.conf.smartssh-backup-1");
    let secret_original = backup_entry("/srv/hunter2/app.conf", "/srv/x.smartssh-backup-2");
    let secret_backup = backup_entry("/srv/y.conf", "/srv/hunter2.smartssh-backup-3");
    let with = build(vec![secret_original, secret_backup, kept]).await;
    assert!(with.notes_present, "the section escalates");
    let prompt = with.parts.assemble();
    assert!(prompt.contains("app.conf.smartssh-backup-1"));
    assert!(!prompt.contains("hunter2") && !prompt.contains("smartssh-backup-2"));

    // Only entries the redactor changes: no section, nothing to escalate.
    let only_secret = build(vec![backup_entry("/hunter2", "/hunter2.bak")]).await;
    assert!(!only_secret.notes_present);
    assert!(!only_secret.parts.assemble().contains("hunter2"));
}

/// Issue #1953: the extension list returns the entries of a chat newest
/// first; an unknown chat has none.
#[tokio::test]
async fn test_extension_lists_chat_file_backups_newest_first() {
    let fx = fixture(InMemoryCredentialStore::new(), None).await;
    let store = &fx.state.chat_session_store;
    let chat = store.create_session(&fx.server.id, None).await.unwrap();
    store
        .add_file_backup(chat, "/a", "/a.smartssh-backup-1", false)
        .await
        .unwrap();
    store
        .add_file_backup(chat, "/b", "/b.smartssh-backup-2", true)
        .await
        .unwrap();

    let listed = crate::ext::list_chat_file_backups(&fx.state, chat)
        .await
        .unwrap();
    let paths: Vec<_> = listed.iter().map(|e| e.backup_path.as_str()).collect();
    assert_eq!(paths, ["/b.smartssh-backup-2", "/a.smartssh-backup-1"]);
    assert!(listed[0].via_sudo);

    let unknown = crate::ext::list_chat_file_backups(&fx.state, uuid::Uuid::new_v4())
        .await
        .unwrap();
    assert!(unknown.is_empty());
}

#[tokio::test]
async fn test_exec_that_hangs_means_no_exec_and_no_shell() {
    let built = connect_capabilities(CapabilityTransport {
        exec: Exec::Hangs,
        subsystem: true,
        sftp_over_exec: false,
        shell: true,
        never_answers: false,
    })
    .await
    .unwrap();
    let caps = built.session.capabilities();
    assert!(!caps.exec);
    assert_eq!(caps.shell, ShellCapability::Unavailable);
}

#[tokio::test]
async fn test_subsystem_refused_opens_sftp_over_exec_and_lists_files() {
    let built = connect_capabilities(CapabilityTransport {
        exec: Exec::Works,
        subsystem: false,
        sftp_over_exec: true,
        shell: true,
        never_answers: false,
    })
    .await
    .unwrap();
    assert_eq!(
        built.session.capabilities(),
        caps(ShellCapability::Unknown, true, true, true)
    );
    let mut guard = built.session.lock_sftp().await;
    let entries = guard
        .sftp_or_err()
        .unwrap()
        .list_dir("/home")
        .await
        .unwrap();
    assert_eq!(entries.len(), 1);
}

#[tokio::test]
async fn test_subsystem_and_exec_refused_without_shell_check_keeps_connect_when_shell_possible() {
    let built = connect_capabilities(CapabilityTransport {
        exec: Exec::Refused,
        subsystem: false,
        sftp_over_exec: false,
        shell: true,
        never_answers: false,
    })
    .await
    .unwrap();
    let caps = built.session.capabilities();
    assert!(!caps.sftp && !caps.exec);
    assert_ne!(caps.shell, ShellCapability::Unavailable);
}

#[tokio::test]
async fn test_subsystem_refused_and_sftp_over_exec_refused_means_no_sftp() {
    let built = connect_capabilities(CapabilityTransport {
        exec: Exec::Works,
        subsystem: false,
        sftp_over_exec: false,
        shell: true,
        never_answers: false,
    })
    .await
    .unwrap();
    assert_eq!(
        built.session.capabilities(),
        caps(ShellCapability::Unknown, true, false, false)
    );
}

#[tokio::test]
async fn test_nothing_usable_fails_the_connect_with_a_clear_code() {
    let err = connect_capabilities(CapabilityTransport {
        exec: Exec::Refused,
        subsystem: false,
        sftp_over_exec: false,
        shell: false,
        never_answers: false,
    })
    .await
    .err()
    .expect("connect must fail");
    assert_eq!(err.code, Some("SERVER_NO_USABLE_CHANNEL"));
}

#[tokio::test]
async fn test_file_transfer_only_skips_exec_and_shell_and_keeps_sftp() {
    let built = connect_capabilities_for(
        CapabilityTransport {
            exec: Exec::Forbidden,
            subsystem: true,
            sftp_over_exec: true,
            shell: true,
            never_answers: false,
        },
        true,
    )
    .await
    .expect("connect");
    assert_eq!(
        built.session.capabilities(),
        SessionCapabilities {
            file_transfer_only: true,
            ..caps(ShellCapability::Unavailable, false, true, false)
        }
    );
}

#[tokio::test]
async fn test_file_transfer_only_fails_naming_the_setting_when_sftp_is_refused() {
    let err = connect_capabilities_for(
        CapabilityTransport {
            exec: Exec::Forbidden,
            subsystem: false,
            sftp_over_exec: true,
            shell: true,
            never_answers: false,
        },
        true,
    )
    .await
    .err()
    .expect("connect must fail");
    assert_eq!(err.code, Some("FILE_TRANSFER_ONLY_SFTP_FAILED"));
    assert!(
        err.message.contains("File transfer only"),
        "{}",
        err.message
    );
}

#[tokio::test]
async fn test_normal_server_has_everything() {
    let built = connect_capabilities(CapabilityTransport {
        exec: Exec::Works,
        subsystem: true,
        sftp_over_exec: false,
        shell: true,
        never_answers: false,
    })
    .await
    .unwrap();
    assert_eq!(
        built.session.capabilities(),
        caps(ShellCapability::Unknown, true, true, false)
    );
}

/// Issue #1833: a server that answers no request still connects, and the
/// checks that hang or are skipped by the deadline leave the shell unknown
/// (the time bound is tested in
/// `test_hanging_checks_of_one_connect_share_one_deadline`).
#[tokio::test]
async fn test_server_that_answers_nothing_ends_within_the_deadline() {
    let built = connect_capabilities(CapabilityTransport {
        exec: Exec::Works,
        subsystem: true,
        sftp_over_exec: true,
        shell: true,
        never_answers: true,
    })
    .await
    .unwrap();
    assert_eq!(
        built.session.capabilities(),
        caps(ShellCapability::Unknown, false, false, false)
    );
}

/// Wraps a [`CapabilityTransport`] and records when each request starts and
/// when it is dropped (answered or cut off by a timeout).
struct Recording {
    inner: CapabilityTransport,
    spans: Arc<std::sync::Mutex<Vec<(tokio::time::Instant, tokio::time::Instant)>>>,
}

struct SpanGuard {
    start: tokio::time::Instant,
    spans: Arc<std::sync::Mutex<Vec<(tokio::time::Instant, tokio::time::Instant)>>>,
}

impl Drop for SpanGuard {
    fn drop(&mut self) {
        self.spans
            .lock()
            .unwrap()
            .push((self.start, tokio::time::Instant::now()));
    }
}

impl Recording {
    fn span(&self) -> SpanGuard {
        SpanGuard {
            start: tokio::time::Instant::now(),
            spans: self.spans.clone(),
        }
    }
}

#[async_trait]
impl SshTransport for Recording {
    async fn execute(&mut self, command: &str) -> Result<CommandOutput, SshError> {
        let _span = self.span();
        self.inner.execute(command).await
    }
    async fn open_shell(&mut self, size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        let _span = self.span();
        self.inner.open_shell(size).await
    }
    async fn open_sftp(&mut self) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
        let _span = self.span();
        self.inner.open_sftp().await
    }
    async fn open_sftp_via_exec(
        &mut self,
        command: &str,
    ) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
        let _span = self.span();
        self.inner.open_sftp_via_exec(command).await
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        self.inner.disconnect().await
    }
}

/// Issue #1833: when every request hangs, the last check of a connect ends
/// within the shared 25 s (plus scheduling slack) of the first one (not one fresh limit per check).
#[tokio::test]
async fn test_hanging_checks_of_one_connect_share_one_deadline() {
    let spans = Arc::new(std::sync::Mutex::new(Vec::new()));
    let transport = Recording {
        inner: CapabilityTransport {
            exec: Exec::Works,
            subsystem: true,
            sftp_over_exec: true,
            shell: true,
            never_answers: true,
        },
        spans: spans.clone(),
    };
    connect_with_transport(Box::new(transport), false, true)
        .await
        .unwrap();
    let spans = spans.lock().unwrap();
    assert!(spans.len() >= 3, "the checks ran: {}", spans.len());
    let first_start = spans.iter().map(|(start, _)| *start).min().unwrap();
    let last_end = spans.iter().map(|(_, end)| *end).max().unwrap();
    assert!(
        last_end - first_start < std::time::Duration::from_secs(26),
        "checks took {:?}",
        last_end - first_start
    );
}

/// Answers every request like a working server, except that the exec probes
/// (`uname`, `id`) answer only after 9 s each and the command-shell check
/// answers (POSIX) only after an hour. The slow probes use up most of the
/// connect's shared deadline, so a command-shell check that started its own
/// 10 s limit would end past 25 s.
struct ShellProbeHangs(
    CapabilityTransport,
    Arc<std::sync::Mutex<Vec<(tokio::time::Instant, tokio::time::Instant)>>>,
);

#[async_trait]
impl SshTransport for ShellProbeHangs {
    async fn execute(&mut self, command: &str) -> Result<CommandOutput, SshError> {
        let _span = SpanGuard {
            start: tokio::time::Instant::now(),
            spans: self.1.clone(),
        };
        if command != ssh_manager_core::ssh::SHELL_PROBE {
            tokio::time::sleep(std::time::Duration::from_secs(9)).await;
        } else {
            // Not `pending()`: a long sleep lets the paused clock run out
            // the hang, so a missing bound fails the assertion below
            // instead of hanging the test.
            tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
            // Late POSIX answer: only the bound keeps it from being used.
            return Ok(CommandOutput {
                stdout: b"shell:/bin/bash\n".to_vec(),
                stderr: Vec::new(),
                exit_code: Some(0),
                truncated: false,
            });
        }
        self.0.execute(command).await
    }
    async fn open_shell(&mut self, size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        self.0.open_shell(size).await
    }
    async fn open_sftp(&mut self) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
        self.0.open_sftp().await
    }
    async fn open_sftp_via_exec(
        &mut self,
        command: &str,
    ) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
        self.0.open_sftp_via_exec(command).await
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        self.0.disconnect().await
    }
}

/// Issue #1833: the command-shell check runs under the connect's deadline: a
/// server that answers everything but it still connects within 25 s, and the
/// shell counts as one the filter does not follow.
#[tokio::test]
async fn test_hanging_command_shell_check_ends_within_the_deadline() {
    let spans = Arc::new(std::sync::Mutex::new(Vec::new()));
    let transport = ShellProbeHangs(
        CapabilityTransport {
            exec: Exec::Works,
            subsystem: true,
            sftp_over_exec: true,
            shell: true,
            never_answers: false,
        },
        spans.clone(),
    );
    let built = connect_with_transport(Box::new(transport), false, true)
        .await
        .unwrap();
    let spans = spans.lock().unwrap();
    let first_start = spans.iter().map(|(start, _)| *start).min().unwrap();
    let last_end = spans.iter().map(|(_, end)| *end).max().unwrap();
    assert!(
        last_end - first_start < std::time::Duration::from_secs(26),
        "checks took {:?}",
        last_end - first_start
    );
    // The slow probes and the bounded shell check used up the whole budget,
    // so the file channel is not tried.
    assert_eq!(
        built.session.capabilities(),
        caps(ShellCapability::Unknown, true, false, false)
    );
    assert!(!(built.session.safety.command_shell() == CommandShell::Posix));
}

/// Issue #1846: a refusal of the SFTP subsystem seen at connect is handed to
/// the session; the per-message retry does not ask again (even if the server
/// would now open it), while a session without that refusal does retry.
#[tokio::test]
async fn test_refusal_at_connect_is_remembered_by_the_session() {
    struct OpensSftp;
    #[async_trait]
    impl SshTransport for OpensSftp {
        async fn execute(&mut self, _: &str) -> Result<CommandOutput, SshError> {
            unreachable!()
        }
        async fn open_shell(&mut self, _: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
            unreachable!()
        }
        async fn open_sftp(
            &mut self,
        ) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
            Ok(sftp_with_file())
        }
        async fn disconnect(&mut self) -> Result<(), SshError> {
            Ok(())
        }
    }
    let mut built = connect_capabilities(CapabilityTransport {
        exec: Exec::Refused,
        subsystem: false,
        sftp_over_exec: false,
        shell: true,
        never_answers: false,
    })
    .await
    .unwrap();
    assert!(!built.session.capabilities().sftp);
    built
        .session
        .set_transport_for_tests(crate::session::SessionTransport::new(Box::new(OpensSftp)));
    built.session.retry_sftp_open_for_tools().await;
    assert!(!built.session.capabilities().sftp);
}

/// The builder wires the pending-request reporting of the session to the
/// notifier installed in the app state (issue #2174): a request started on the
/// built session reaches that notifier, once, with the server's name.
#[tokio::test]
async fn test_built_session_reports_pending_requests_to_the_installed_notifier() {
    use crate::pending_request_notifier::{
        PendingRequestKind, RecordingPendingRequestNotifier, RequestSource,
    };

    let fx = fixture(InMemoryCredentialStore::new(), None).await;
    let recorder = Arc::new(RecordingPendingRequestNotifier::default());
    fx.state.pending_request_hub.install(recorder.clone());
    let run = run(
        &fx,
        fx.server.id,
        fx.server.clone(),
        ok("Linux x 6.1"),
        ok("1000"),
        None,
    )
    .await;
    let session = run.built.unwrap().session;
    assert!(recorder.pending().is_empty(), "nothing is pending yet");

    let guard = session
        .begin_pending_request(PendingRequestKind::Question, RequestSource::AiChat, None)
        .expect("the built session reports pending requests");
    let pending = recorder.pending();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].kind, PendingRequestKind::Question);
    assert_eq!(pending[0].server_name, fx.server.name);
    assert!(recorder.ended().is_empty());
    let id = guard.id();
    drop(guard);
    assert_eq!(recorder.ended(), vec![id]);
}

/// The first probe is never answered; records every request that runs
/// something.
struct StalledProbe {
    requests: Arc<Mutex<Vec<String>>>,
    reached: Arc<tokio::sync::Notify>,
}

#[async_trait]
impl SshTransport for StalledProbe {
    async fn execute(&mut self, command: &str) -> Result<CommandOutput, SshError> {
        self.requests.lock().unwrap().push(command.to_string());
        self.reached.notify_one();
        std::future::pending().await
    }
    async fn open_shell(&mut self, _size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        self.requests.lock().unwrap().push("shell".to_string());
        Err(SshError::ShellUnavailable("refused".into()))
    }
    async fn open_sftp(&mut self) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
        Ok(sftp_with_file())
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        Ok(())
    }
}

/// Issue #2337: "File transfer only" saved while the connect probes run: no
/// further probe goes out and the session starts as file transfer only.
/// Counter-proof: with a latch of its own instead of the given one, the first
/// probe is not abandoned and the test times out.
#[tokio::test]
async fn test_file_transfer_only_saved_during_the_probes_stops_them() {
    let fx = fixture(InMemoryCredentialStore::new(), None).await;
    let requests = Arc::new(Mutex::new(Vec::new()));
    let reached = Arc::new(tokio::sync::Notify::new());
    let latch = crate::session::ExecLatch::new();
    let built = build_session(
        &fx.state,
        Box::new(StalledProbe {
            requests: requests.clone(),
            reached: reached.clone(),
        }),
        SessionBuildInput {
            server_id: fx.server.id,
            session_id: uuid::Uuid::new_v4(),
            server: fx.server.clone(),
            resume: None,
            persist_chat_session: false,
            active_config: fx.config.clone(),
            ai_provider: Box::new(NoopAi),
            ai_provider_budget: Arc::new(ProviderBudgetGuard::new()),
            scope_lookup: plain_lookup(fx.server.id),
            prompt_language: PromptLanguage::En,
            second_opinion: None,
            second_opinion_setup_failed: false,
            injection_check: None,
            red_risk_always_confirm: true,
            exec_latch: latch.clone(),
        },
    );
    let save = async {
        reached.notified().await;
        latch.close();
    };
    let (built, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(built, save)
    })
    .await
    .expect("the stalled probe is abandoned");
    let session = built.expect("connect").session;

    assert_eq!(
        session.capabilities(),
        SessionCapabilities {
            file_transfer_only: true,
            ..caps(ShellCapability::Unavailable, false, true, false)
        }
    );
    assert_eq!(requests.lock().unwrap().as_slice(), ["uname -a"]);
    // The session keeps the latch of the connect: a later close reaches it.
    assert!(session.transport.exec_latch().is_closed());
}
