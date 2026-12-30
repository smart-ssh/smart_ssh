use std::sync::Arc;

use async_trait::async_trait;
use futures::StreamExt;
use tokio::sync::Mutex as AsyncMutex;

use chrono::Utc;

use ssh_manager_core::ai::{
    default_action_schemas, AiEvent, AiProvider, DefaultOutputRedactor, RedactedContext,
    SessionContext,
};
use ssh_manager_core::filter::{FilterEngine, PolicyRules};
use ssh_manager_core::profiles::Server;
use ssh_manager_core::shared::ServerId;
use ssh_manager_core::ssh::{CommandOutput, InteractiveShell, PtySize, SshError, SshTransport};

use crate::first_run_notice::test_support::{lock_async, test_app};
use app_logic::confirmation::ConfirmationRegistry;
use app_logic::events::TestEmitter;
use app_logic::session::SessionParts;
use app_logic::test_support::InMemoryProfileStore;

use super::*;

/// Nie tatsächlich aufgerufen — dieser Test führt kein Kommando aus,
/// die KI schlägt keins vor (s. `NoopAiProvider`).
struct UnusedTransport;
#[async_trait]
impl SshTransport for UnusedTransport {
    async fn execute(&mut self, _command: &str) -> Result<CommandOutput, SshError> {
        unreachable!("dieser Test ruft SshTransport::execute nie auf")
    }
    async fn open_shell(&mut self, _size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        unreachable!("dieser Test ruft SshTransport::open_shell nie auf")
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        Ok(())
    }
}

struct NoopAiProvider;
impl AiProvider for NoopAiProvider {
    fn send(
        &self,
        _context: RedactedContext,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = AiEvent> + Send>> {
        Box::pin(futures::stream::iter(vec![AiEvent::Done]))
    }
}

fn test_session(server_id: ServerId) -> Session {
    Session::new(SessionParts {
        transport: app_logic::session::SessionTransport::new(Box::new(UnusedTransport)),
        server_id,
        tags: Vec::new(),
        redactor: app_logic::session::SwappableRedactor::new(
            Box::new(DefaultOutputRedactor::new()),
        ),
        ai: app_logic::session::AiConfig {
            provider: Box::new(NoopAiProvider),
            provider_confirmations: Default::default(),
            provider_budget: Arc::new(ai_providers::ProviderBudgetGuard::new()),
            context: AsyncMutex::new(SessionContext {
                system_context: String::new(),
                history: Vec::new(),
                available_actions: default_action_schemas(),
                max_tokens_hint: None,
            }),
            label: "test-provider".to_string(),
            model: "test-model".to_string(),
            system_context_parts: AsyncMutex::new(
                app_logic::compaction::SystemContextParts::default(),
            ),
            model_context_window_tokens: usize::MAX / 1_000,
            summary: AsyncMutex::new(None),
            context_usage: Default::default(),
            announced_notes: Default::default(),
            note_snapshot_open: Default::default(),
            outdated_note_prefix: Default::default(),
            commands_since_note_update: Default::default(),
            request_paced_at: AsyncMutex::new(None),
        },
        safety: app_logic::session::SafetyState {
            filter_engine: Box::new(FilterEngine::new(app_logic::policy::NoRulesPolicyStore)),
            mcp_origin_flags: std::sync::Mutex::new(Vec::new()),
            sudo_password: app_logic::session::SwappableSudoPassword::new(None),
            mcp_confirmation_claim: std::sync::atomic::AtomicBool::new(false),
            risk_second_opinion_provider: None,
            risk_second_opinion_budget: None,
            red_risk_always_confirm: true,
            shell: app_logic::session::CommandShellCell::new(
                ssh_manager_core::ssh::CommandShell::Posix,
            ),
            outgoing_transform: None,
            untrusted_content_ingested: std::sync::atomic::AtomicBool::new(false),
            post_ingest_policy: ssh_manager_core::profiles::PostIngestPolicy::default(),
            injection_check_provider: None,
            injection_check_budget: None,
            injection_suspected: std::sync::atomic::AtomicBool::new(false),
            injection_suspected_reason: std::sync::Mutex::new(None),
            injection_check_unavailable: std::sync::atomic::AtomicBool::new(false),
            second_opinion_setup_notice_pending: std::sync::atomic::AtomicBool::new(false),
            injection_check_inactive_notice_pending: std::sync::atomic::AtomicBool::new(false),
            redaction_incomplete_notice_pending: std::sync::atomic::AtomicBool::new(false),
            redaction_incomplete: std::sync::atomic::AtomicBool::new(false),
        },
        persistence: app_logic::session::ChatPersistence {
            chat_content: Default::default(),
            title_attempts: Default::default(),
            chat_session_store: None,
            chat_session_id: AsyncMutex::new(None),
        },
        conn: app_logic::session::TransportState {
            terminal: std::sync::Mutex::new(None),
            status: std::sync::Mutex::new(app_logic::events::ConnectionStatus::Connected),
            pending_action: std::sync::Mutex::new(None),
            open_actions: std::sync::Mutex::new(Default::default()),
            auto_continue_stop: std::sync::atomic::AtomicBool::new(false),
            auto_continue_stop_notify: tokio::sync::Notify::new(),
            user_decided_in_turn: std::sync::atomic::AtomicBool::new(false),
            chat_turn: std::sync::Mutex::new(app_logic::session::ChatTurnState::default()),
            // Spec 0092, A1.2: default on, as in the app
            running_command_cancellations: Arc::new(ConfirmationRegistry::new()),
            auto_reconnect: Default::default(),
        },
    })
}

/// Baut eine echte, migrierte temporäre SQLite-DB samt `servers`-Zeile
/// und daran gebundenem `SqliteChatSessionStore` — derselbe Aufbau wie
/// `orchestration::tests::session_with_real_chat_persistence`
/// (dortiges Modul ist nicht von hier erreichbar, daher lokal
/// nachgebaut statt geteilt — reines Test-Setup, keine Produktionslogik).
async fn session_with_real_persistence() -> (
    Session,
    persistence_sqlite::SqliteProfileStore,
    persistence_sqlite::SqliteChatSessionStore,
    tempfile::TempDir,
) {
    let tmp_dir = tempfile::tempdir().expect("TempDir konnte nicht angelegt werden");
    let db_path = tmp_dir.path().join("test.sqlite3");
    let profile_store = persistence_sqlite::SqliteProfileStore::connect_plaintext(&db_path)
        .await
        .expect("frische DB sollte immer aufbaubar sein");

    let server_id = ServerId::new();
    let now = Utc::now();
    profile_store
        .create_server(&Server {
            id: server_id,
            name: "Test-Server".to_string(),
            host: "example.invalid".to_string(),
            port: 22,
            username: "deploy".to_string(),
            group_id: None,
            tags: Vec::new(),
            auth: ssh_manager_core::profiles::AuthMethod::Agent,
            notes: String::new(),
            jump_host: None,
            post_ingest_policy: ssh_manager_core::profiles::PostIngestPolicy::default(),
            ai_injection_check_enabled: false,
            sftp_server_path: None,
            elevation_allowed: true,
            file_transfer_only: false,
            start_directory: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let chat_store = profile_store.chat_session_store();
    let chat_session_id = chat_store.create_session(&server_id, None).await.unwrap();

    let mut session = test_session(server_id);
    session.set_chat_session_store_for_tests(Some(chat_store.clone()));
    session.set_chat_session_id_for_tests(AsyncMutex::new(Some(chat_session_id)));

    (session, profile_store, chat_store, tmp_dir)
}

/// Der eigentliche Regressionstest: ruft `send_chat_message_impl`
/// direkt auf (genau die Funktion, die vorher den Nutzertext nur in
/// den In-Memory-Kontext schrieb) und prüft, dass die Nachricht
/// tatsächlich in `chat_messages` landet — nicht nur in
/// `session.context`.
#[tokio::test]
async fn test_send_chat_message_persists_user_text_via_push_history() {
    let _guard = lock_async().await;
    let (session, profile_store, chat_store, _tmp_dir) = session_with_real_persistence().await;
    let chat_session_id = session.persistence.chat_session_id.lock().await.unwrap();
    let app = test_app();
    let handle = app.handle();
    let emitter = TestEmitter::default();
    let in_memory_profile_store = InMemoryProfileStore::default();
    let policy_store = profile_store.policy_store();
    let confirmations = ConfirmationRegistry::new();

    send_chat_message_impl(
        handle,
        &emitter,
        &session,
        uuid::Uuid::new_v4(),
        "räum mal /tmp auf".to_string(),
        Some(&profile_store.prompt_history_store()),
        &in_memory_profile_store,
        &policy_store,
        &confirmations,
    )
    .await
    .unwrap();

    let loaded = chat_store.load_session(chat_session_id).await.unwrap();
    assert!(
        loaded.iter().any(|m| matches!(
            &m.content,
            MessageContent::Text(t) if t == "räum mal /tmp auf"
        ) && m.role == Role::User),
        "die Nutzer-Nachricht muss in chat_messages persistiert sein, geladen: {loaded:?}"
    );
}

/// Issue #600: "Try again" runs a turn over the existing history; the
/// user message is not added a second time.
#[tokio::test]
async fn test_retry_chat_turn_does_not_duplicate_user_message() {
    let _guard = lock_async().await;
    let contexts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let gate = Arc::new(tokio::sync::Notify::new());
    gate.notify_one();
    let mut session = test_session(ServerId::new());
    session.set_ai_provider_for_tests(Box::new(GatedRecordingProvider {
        gate,
        contexts: contexts.clone(),
    }));
    session.ai.context.lock().await.history.push(ChatMessage {
        role: Role::User,
        content: MessageContent::Text("hello".to_string()),
    });
    let dir = tempfile::tempdir().unwrap();
    let policy_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("t.db"))
            .await
            .unwrap()
            .policy_store();
    let app = test_app();
    retry_chat_turn_impl(
        app.handle(),
        &TestEmitter::default(),
        &session,
        uuid::Uuid::new_v4(),
        &InMemoryProfileStore::default(),
        &policy_store,
        &ConfirmationRegistry::new(),
    )
    .await
    .unwrap();
    {
        let sent = contexts.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(history_texts(&sent[0]), vec!["hello".to_string()]);
    }

    // The history now ends with something else (the turn ran): refused.
    session.ai.context.lock().await.history.push(ChatMessage {
        role: Role::Assistant,
        content: MessageContent::Text("partial".to_string()),
    });
    let err = retry_chat_turn_impl(
        app.handle(),
        &TestEmitter::default(),
        &session,
        uuid::Uuid::new_v4(),
        &InMemoryProfileStore::default(),
        &policy_store,
        &ConfirmationRegistry::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, Some(app_logic::orchestration::RETRY_NOT_POSSIBLE));
    assert_eq!(contexts.lock().unwrap().len(), 1);
}

/// Spec 0066, §2: erster `send()` hängt, bis `gate` geöffnet wird; jeder
/// weitere liefert sofort `Done`. Zeichnet jeden gesendeten Kontext auf.
struct GatedRecordingProvider {
    gate: Arc<tokio::sync::Notify>,
    contexts: Arc<std::sync::Mutex<Vec<SessionContext>>>,
}
impl AiProvider for GatedRecordingProvider {
    fn send(
        &self,
        context: RedactedContext,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = AiEvent> + Send>> {
        let mut contexts = self.contexts.lock().unwrap();
        let first = contexts.is_empty();
        contexts.push(context.into_parts());
        if first {
            let gate = self.gate.clone();
            Box::pin(futures::stream::once(async move {
                gate.notified().await;
                AiEvent::Done
            }))
        } else {
            Box::pin(futures::stream::iter(vec![AiEvent::Done]))
        }
    }
}

fn history_texts(context: &SessionContext) -> Vec<String> {
    context
        .history
        .iter()
        .filter_map(|m| match (&m.role, &m.content) {
            (Role::User, MessageContent::Text(t)) => Some(t.clone()),
            _ => None,
        })
        .collect()
}

/// Issue #315: eine Nachricht, die eintrifft, während „Neuer Chat" den
/// Turn-Slot hält, wird abgelehnt und nicht eingereiht — sonst hinge sie
/// unbemerkt an der ersten Anfrage des neuen Chats.
#[tokio::test]
async fn test_message_sent_during_new_chat_swap_is_rejected_not_queued() {
    let _guard = lock_async().await;
    let session = test_session(ServerId::new());
    {
        let mut turn = session.conn.chat_turn.lock().unwrap();
        turn.running = true;
        turn.swapping = true;
    }
    let dir = tempfile::tempdir().unwrap();
    let policy_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("t.db"))
            .await
            .unwrap()
            .policy_store();
    let app = test_app();
    let err = send_chat_message_impl(
        app.handle(),
        &TestEmitter::default(),
        &session,
        uuid::Uuid::new_v4(),
        "während des Wechsels".to_string(),
        None,
        &InMemoryProfileStore::default(),
        &policy_store,
        &ConfirmationRegistry::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, Some(app_logic::orchestration::CHAT_SWITCHING));
    let turn = session.conn.chat_turn.lock().unwrap();
    assert!(turn.queued.is_empty(), "nothing may leak into the new chat");
    assert!(turn.running, "the swap's claim stays untouched");
}

/// Issue #505: extension content while a turn runs is rejected with
/// `ATTACHMENTS_WHILE_BUSY`, nothing is queued and nothing is persisted.
#[tokio::test]
async fn test_extension_content_while_turn_running_is_rejected() {
    use app_logic::chat_content_extension::{
        ChatContentExtension, ChatContentRegistry, PendingContent,
    };
    use std::sync::atomic::{AtomicBool, Ordering};
    struct Ext(std::sync::Arc<AtomicBool>);
    #[async_trait::async_trait]
    impl ChatContentExtension for Ext {
        fn name(&self) -> &str {
            "files"
        }
        fn take_pending(&self, _s: uuid::Uuid, _id: &str) -> Option<PendingContent> {
            Some(PendingContent {
                label: "a.txt".into(),
                kind: "doc".into(),
                blocks: vec![ssh_manager_core::ai::ResolvedBlock::Text { text: "x".into() }],
            })
        }
        async fn persist(
            &self,
            _s: uuid::Uuid,
            _p: &str,
            _b: Vec<ssh_manager_core::ai::RedactedBlock>,
        ) -> Result<(), app_logic::chat_content_extension::ChatContentError> {
            self.0.store(true, Ordering::SeqCst);
            Ok(())
        }
    }
    let _guard = lock_async().await;
    let session = test_session(ServerId::new());
    session.conn.chat_turn.lock().unwrap().running = true;
    let persisted = std::sync::Arc::new(AtomicBool::new(false));
    let registry = ChatContentRegistry::new(vec![std::sync::Arc::new(Ext(persisted.clone()))]);
    let parts = app_logic::orchestration::accept_extension_content(
        &registry,
        session.redactor.as_ref(),
        uuid::Uuid::new_v4(),
        &["id".to_string()],
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let policy_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("t.db"))
            .await
            .unwrap()
            .policy_store();
    let app = test_app();
    let err = send_chat_message_with_attachments_impl(
        app.handle(),
        &TestEmitter::default(),
        &session,
        uuid::Uuid::new_v4(),
        "hi".to_string(),
        parts,
        None,
        &InMemoryProfileStore::default(),
        &policy_store,
        &ConfirmationRegistry::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(
        err.code,
        Some(app_logic::orchestration::ATTACHMENTS_WHILE_BUSY)
    );
    assert!(session.conn.chat_turn.lock().unwrap().queued.is_empty());
    assert!(!persisted.load(Ordering::SeqCst));
}

/// Spec 0066, §2: eine Nachricht, die während eines laufenden Turns
/// gesendet wird, kehrt sofort zurück (Eingabe nie blockiert), wird
/// eingereiht und nach Turn-Ende als normale Nachricht gesendet — über
/// denselben Pfad, also auch mit Redaction vor dem Versand.
#[tokio::test]
#[expect(clippy::large_futures, reason = "test future built inline; not boxed")]
async fn test_message_sent_during_running_turn_is_queued_then_sent_redacted() {
    let _guard = lock_async().await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let contexts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut session = test_session(ServerId::new());
    session.set_ai_provider_for_tests(Box::new(GatedRecordingProvider {
        gate: gate.clone(),
        contexts: contexts.clone(),
    }));
    let dir = tempfile::tempdir().unwrap();
    let policy_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("t.db"))
            .await
            .unwrap()
            .policy_store();
    let app = test_app();
    let handle = app.handle();
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();
    let session_id = uuid::Uuid::new_v4();

    let first = send_chat_message_impl(
        handle,
        &emitter,
        &session,
        session_id,
        "erste Frage".to_string(),
        None,
        &profile_store,
        &policy_store,
        &confirmations,
    );
    let second = async {
        while contexts.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            send_chat_message_impl(
                handle,
                &emitter,
                &session,
                session_id,
                "Korrektur: nimm AKIAABCDEFGHIJKLMNOP nicht".to_string(),
                None,
                &profile_store,
                &policy_store,
                &confirmations,
            ),
        )
        .await
        .expect("Senden während eines laufenden Turns darf nicht blockieren")
        .unwrap();
        assert_eq!(
            contexts.lock().unwrap().len(),
            1,
            "die eingereihte Nachricht darf den laufenden Request nicht unterbrechen"
        );
        gate.notify_waiters();
    };
    let (first_result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(first, second)
    })
    .await
    .expect("beide Turns müssen enden");
    first_result.unwrap();

    let contexts = contexts.lock().unwrap().clone();
    assert_eq!(
        contexts.len(),
        2,
        "eingereihte Nachricht → genau ein Folge-Request"
    );
    let sent = history_texts(&contexts[1]);
    assert!(
        sent.iter().any(|t| t.starts_with("Korrektur: nimm")),
        "eingereihte Nachricht muss im Folge-Request stehen: {sent:?}"
    );
    assert!(
        !sent.iter().any(|t| t.contains("AKIAABCDEFGHIJKLMNOP")),
        "Secret in eingereihter Nachricht muss vor dem Versand redigiert sein: {sent:?}"
    );
    assert!(emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .any(|(name, _)| name == "chat-queued-messages-sent"));
    let turn = session.conn.chat_turn.lock().unwrap();
    assert!(!turn.running && turn.queued.is_empty());
}

struct AllowEverythingPolicyStore;
#[async_trait]
impl ssh_manager_core::filter::PolicyStore for AllowEverythingPolicyStore {
    async fn rules_for(&self, _scope: &ssh_manager_core::filter::EffectiveScope) -> PolicyRules {
        PolicyRules::complete(vec![ssh_manager_core::filter::Rule {
            id: ssh_manager_core::filter::RuleId("allow-all".to_string()),
            pattern: ssh_manager_core::filter::Pattern::Glob("*".to_string()),
            action: ssh_manager_core::filter::RuleAction::Allow,
            scope: ssh_manager_core::filter::Scope::Global,
            priority: 0,
            origin: ssh_manager_core::filter::RuleOrigin::User,
        }])
    }
}

/// Führt jedes Kommando sofort mit fester Ausgabe aus.
struct EchoTransport;
#[async_trait]
impl SshTransport for EchoTransport {
    async fn execute(&mut self, _command: &str) -> Result<CommandOutput, SshError> {
        Ok(CommandOutput {
            stdout: b"ok".to_vec(),
            stderr: Vec::new(),
            exit_code: Some(0),
            truncated: false,
        })
    }
    async fn open_shell(&mut self, _size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        unreachable!()
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        Ok(())
    }
}

/// Runde 1 hängt bis `gate`, schlägt dann ein Kommando vor; jeder
/// weitere Request liefert sofort `Done`.
struct GatedActionProvider {
    gate: Arc<tokio::sync::Notify>,
    contexts: Arc<std::sync::Mutex<Vec<SessionContext>>>,
}
impl AiProvider for GatedActionProvider {
    fn send(
        &self,
        context: RedactedContext,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = AiEvent> + Send>> {
        let mut contexts = self.contexts.lock().unwrap();
        let first = contexts.is_empty();
        contexts.push(context.into_parts());
        if first {
            let gate = self.gate.clone();
            Box::pin(
                futures::stream::once(async move {
                    gate.notified().await;
                    futures::stream::iter(vec![
                        AiEvent::ActionProposed(
                            ssh_manager_core::profiles::AiAction::SuggestCommand {
                                command: "echo eins".to_string(),
                            },
                        ),
                        AiEvent::Done,
                    ])
                })
                .flatten(),
            )
        } else {
            Box::pin(futures::stream::iter(vec![AiEvent::Done]))
        }
    }
}

/// Spec 0066, spec-reviewer-Fund: wird eine eingereihte Nachricht an der
/// Rundengrenze in den Verlauf gelegt und der Request danach (vor dem
/// Versand) gestoppt, muss sie trotzdem noch beantwortet werden — per
/// Folge-Turn.
#[tokio::test]
#[expect(clippy::large_futures, reason = "test future built inline; not boxed")]
async fn test_queued_message_injected_then_stopped_before_send_is_still_answered() {
    let _guard = lock_async().await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let contexts = Arc::new(std::sync::Mutex::new(Vec::new()));
    // The profile store below is empty: use the local pseudo-server so a missing
    // row is not read as a deleted server (issue #1952).
    let mut session = test_session(app_logic::dto::LOCAL_SERVER_ID);
    session.set_transport_for_tests(app_logic::session::SessionTransport::new(Box::new(
        EchoTransport,
    )));
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowEverythingPolicyStore)));
    session.set_ai_provider_for_tests(Box::new(GatedActionProvider {
        gate: gate.clone(),
        contexts: contexts.clone(),
    }));
    let dir = tempfile::tempdir().unwrap();
    let policy_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("t.db"))
            .await
            .unwrap()
            .policy_store();
    let app = test_app();
    let handle = app.handle();
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();
    let session_id = uuid::Uuid::new_v4();

    let first = send_chat_message_impl(
        handle,
        &emitter,
        &session,
        session_id,
        "erste".to_string(),
        None,
        &profile_store,
        &policy_store,
        &confirmations,
    );
    let driver = async {
        while contexts.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        send_chat_message_impl(
            handle,
            &emitter,
            &session,
            session_id,
            "Korrektur".to_string(),
            None,
            &profile_store,
            &policy_store,
            &confirmations,
        )
        .await
        .unwrap();
        gate.notify_waiters();
        // Sobald die Nachricht an der Rundengrenze übergeben ist, steckt
        // Runde 2 in der Wartezeit vor dem Send (Pacing) — genau dann
        // Stopp.
        while !emitter
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|(name, _)| name == "chat-queued-messages-sent")
        {
            tokio::task::yield_now().await;
        }
        session.request_auto_continue_stop();
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(first, driver)
    })
    .await
    .expect("Turns müssen enden");
    result.unwrap();

    let contexts = contexts.lock().unwrap().clone();
    assert_eq!(
        contexts.len(),
        2,
        "Runde 2 wurde gestoppt, die Korrektur braucht trotzdem einen Request"
    );
    assert!(history_texts(&contexts[1]).iter().any(|t| t == "Korrektur"));
    assert!(!session.conn.chat_turn.lock().unwrap().running);
}

/// Spec 0066, spec-reviewer-Fund: ein Stopp, der vor dem eigentlichen
/// Rundenbeginn eintrifft, darf nicht verschluckt werden — `run_chat_turn`
/// setzt das Flag nicht mehr selbst zurück.
#[tokio::test]
async fn test_run_chat_turn_does_not_swallow_an_early_stop() {
    let contexts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut session = test_session(ServerId::new());
    session.set_ai_provider_for_tests(Box::new(GatedRecordingProvider {
        gate: Arc::new(tokio::sync::Notify::new()),
        contexts: contexts.clone(),
    }));
    session.request_auto_continue_stop();
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();

    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        run_chat_turn(
            &session,
            uuid::Uuid::new_v4(),
            &emitter,
            &profile_store,
            &confirmations,
        ),
    )
    .await
    .expect("ein bereits gesetzter Stopp muss den Turn sofort beenden");

    assert!(
        contexts.lock().unwrap().is_empty(),
        "nach einem früh gedrückten Stopp darf kein Request rausgehen"
    );
}

/// Gegenstück: eine neue Nachricht nach einem alten Stopp läuft normal —
/// `send_chat_message_impl` setzt das Flag beim Turn-Start zurück.
#[tokio::test]
async fn test_new_message_after_an_old_stop_runs_normally() {
    let _guard = lock_async().await;
    let contexts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut session = test_session(ServerId::new());
    let gate = Arc::new(tokio::sync::Notify::new());
    session.set_ai_provider_for_tests(Box::new(GatedRecordingProvider {
        gate: gate.clone(),
        contexts: contexts.clone(),
    }));
    session.request_auto_continue_stop();
    let dir = tempfile::tempdir().unwrap();
    let policy_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("t.db"))
            .await
            .unwrap()
            .policy_store();
    let app = test_app();
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();

    let send = send_chat_message_impl(
        app.handle(),
        &emitter,
        &session,
        uuid::Uuid::new_v4(),
        "neue Frage".to_string(),
        None,
        &profile_store,
        &policy_store,
        &confirmations,
    );
    let opener = async {
        while contexts.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        gate.notify_waiters();
    };
    let (result, ()) = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        Box::pin(async { tokio::join!(send, opener) }),
    )
    .await
    .expect("Turn muss enden");
    result.unwrap();
    assert_eq!(contexts.lock().unwrap().len(), 1);
}

// --- Issue #356: AI continuation after an automatic reconnect ----------

/// Proposes `echo next` as soon as the connection-restored note is the
/// last history entry; otherwise just ends the round.
struct ProposeAfterNoteProvider {
    contexts: Arc<std::sync::Mutex<Vec<SessionContext>>>,
}
impl AiProvider for ProposeAfterNoteProvider {
    fn send(
        &self,
        context: RedactedContext,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = AiEvent> + Send>> {
        let mut contexts = self.contexts.lock().unwrap();
        let context = context.into_parts();
        let last = history_texts(&context).pop().unwrap_or_default();
        let after_note = contexts.is_empty() && last.contains("wiederhergestellt");
        contexts.push(context);
        if after_note {
            Box::pin(futures::stream::iter(vec![
                AiEvent::ActionProposed(ssh_manager_core::profiles::AiAction::SuggestCommand {
                    command: "echo next".to_string(),
                }),
                AiEvent::Done,
            ]))
        } else {
            Box::pin(futures::stream::iter(vec![AiEvent::Done]))
        }
    }
}

#[tokio::test]
async fn test_ai_gets_the_note_after_reconnect_and_its_next_command_needs_confirmation() {
    let _guard = lock_async().await;
    let contexts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut session = test_session(ServerId::new());
    // `UnusedTransport` panics if a command is executed: the proposal
    // must wait for the user instead.
    session.set_ai_provider_for_tests(Box::new(ProposeAfterNoteProvider {
        contexts: contexts.clone(),
    }));
    let dir = tempfile::tempdir().unwrap();
    let policy_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("t.db"))
            .await
            .unwrap()
            .policy_store();
    let app = test_app();
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();
    let session_id = uuid::Uuid::new_v4();

    // A turn was active at the drop.
    session.conn.auto_reconnect.set_ai_turn_interrupted(true);
    let note = crate::auto_reconnect::continuation_note(&session)
        .await
        .expect("an interrupted turn leads to a note");
    assert!(note.contains("wiederhergestellt"), "{note}");
    // At most once per drop.
    assert!(crate::auto_reconnect::continuation_note(&session)
        .await
        .is_none());

    let send = send_chat_message_impl(
        app.handle(),
        &emitter,
        &session,
        session_id,
        note.clone(),
        None,
        &profile_store,
        &policy_store,
        &confirmations,
    );
    let observe = async {
        // The proposal arrives and waits for the user's confirmation.
        let id = loop {
            let pending = emitter.events.lock().unwrap().iter().find_map(|(n, p)| {
                (n == "chat-action-proposed" && p["decision"].get("Confirm").is_some())
                    .then(|| p["actionId"].as_str().unwrap().to_string())
            });
            if let Some(id) = pending {
                break id;
            }
            tokio::task::yield_now().await;
        };
        // The user denies; `UnusedTransport` would panic on any execution.
        let _ = confirmations.resolve(&id.parse().unwrap(), ActionUserDecision::Deny);
    };
    let (result, ()) = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        Box::pin(async { tokio::join!(send, observe) }),
    )
    .await
    .expect("the turn must end");
    result.unwrap();

    let contexts = contexts.lock().unwrap().clone();
    assert!(
        history_texts(&contexts[0]).contains(&note),
        "the AI request carries the note"
    );
}

#[tokio::test]
async fn test_no_note_without_an_interrupted_turn_or_after_stop() {
    let session = test_session(ServerId::new());
    // No AI turn was active at the drop: nothing is sent.
    session.conn.auto_reconnect.set_ai_turn_interrupted(false);
    assert!(crate::auto_reconnect::continuation_note(&session)
        .await
        .is_none());
    // A turn was active, but the user pressed Stop during the drop.
    session.conn.auto_reconnect.set_ai_turn_interrupted(true);
    session.request_auto_continue_stop();
    assert!(crate::auto_reconnect::continuation_note(&session)
        .await
        .is_none());
}

/// Issue #1507: the first chat message of a session announces the chat
/// (`ChatStarted`) exactly once; a second message announces nothing again and
/// the events carry the chat id only from the announcement on.
#[tokio::test]
async fn test_first_chat_message_emits_chat_started_once() {
    use app_logic::activity::{
        ActivityEvent, ActivityEventKind, ActivityHub, ActivityObserver, ActivityReporting,
        ActivitySessionKind, ServerSnapshot,
    };
    struct Rec(std::sync::Mutex<Vec<ActivityEvent>>);
    impl ActivityObserver for Rec {
        fn on_event(&self, event: &ActivityEvent) {
            self.0.lock().unwrap().push(event.clone());
        }
    }
    let _guard = lock_async().await;
    let rec = Arc::new(Rec(std::sync::Mutex::new(Vec::new())));
    let hub = Arc::new(ActivityHub::new_inline_for_tests(vec![rec.clone()]));
    let chat_id = uuid::Uuid::new_v4();
    let mut session =
        test_session(ServerId::new()).with_activity_reporting(ActivityReporting::new(
            &hub,
            "runtime-1".into(),
            ServerSnapshot {
                id: "srv".into(),
                name: "Test".into(),
                host: "example.test".into(),
                port: 22,
                user: "deploy".into(),
                group_ids: vec![],
                group_names: vec![],
                tags: vec![],
            },
        ));
    session.set_chat_session_id_for_tests(AsyncMutex::new(Some(chat_id)));
    session
        .emit_session_started(ActivitySessionKind::Terminal, None)
        .await;
    let app = test_app();
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    let profile_store = InMemoryProfileStore::default();
    let tmp = tempfile::tempdir().unwrap();
    let stores =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&tmp.path().join("p.db"))
            .await
            .unwrap();
    let policy_store = stores.policy_store();
    for text in ["one", "two"] {
        send_chat_message_impl(
            app.handle(),
            &emitter,
            &session,
            uuid::Uuid::new_v4(),
            text.to_string(),
            None,
            &profile_store,
            &policy_store,
            &confirmations,
        )
        .await
        .unwrap();
    }
    let events = rec.0.lock().unwrap().clone();
    let started: Vec<_> = events
        .iter()
        .filter(|e| matches!(e.kind, ActivityEventKind::ChatStarted { .. }))
        .collect();
    assert_eq!(started.len(), 1, "{events:?}");
    assert!(matches!(
        &started[0].kind,
        ActivityEventKind::ChatStarted { chat_session_id } if *chat_session_id == chat_id.to_string()
    ));
    // SessionStarted (no chat id) comes before ChatStarted.
    assert_eq!(events[0].session.chat_session_id, None);
    assert!(matches!(
        events[1].kind,
        ActivityEventKind::ChatStarted { .. }
    ));
}

/// Issue #1562: a message rejected before it reaches the history (here:
/// "new chat" is swapping the chat) emits no `ChatStarted`; the first
/// accepted message afterwards still does.
#[tokio::test]
async fn test_rejected_chat_message_emits_no_chat_started() {
    use app_logic::activity::{
        ActivityEvent, ActivityEventKind, ActivityHub, ActivityObserver, ActivityReporting,
        ActivitySessionKind, ServerSnapshot,
    };
    struct Rec(std::sync::Mutex<Vec<ActivityEvent>>);
    impl ActivityObserver for Rec {
        fn on_event(&self, event: &ActivityEvent) {
            self.0.lock().unwrap().push(event.clone());
        }
    }
    let _guard = lock_async().await;
    let rec = Arc::new(Rec(std::sync::Mutex::new(Vec::new())));
    let hub = Arc::new(ActivityHub::new_inline_for_tests(vec![rec.clone()]));
    let mut session =
        test_session(ServerId::new()).with_activity_reporting(ActivityReporting::new(
            &hub,
            "runtime-1".into(),
            ServerSnapshot {
                id: "srv".into(),
                name: "Test".into(),
                host: "example.test".into(),
                port: 22,
                user: "deploy".into(),
                group_ids: vec![],
                group_names: vec![],
                tags: vec![],
            },
        ));
    session.set_chat_session_id_for_tests(AsyncMutex::new(Some(uuid::Uuid::new_v4())));
    session
        .emit_session_started(ActivitySessionKind::Terminal, None)
        .await;
    {
        let mut turn = session.conn.chat_turn.lock().unwrap();
        turn.running = true;
        turn.swapping = true;
    }
    let tmp = tempfile::tempdir().unwrap();
    let policy_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&tmp.path().join("p.db"))
            .await
            .unwrap()
            .policy_store();
    let app = test_app();
    let err = send_chat_message_impl(
        app.handle(),
        &TestEmitter::default(),
        &session,
        uuid::Uuid::new_v4(),
        "rejected".to_string(),
        None,
        &InMemoryProfileStore::default(),
        &policy_store,
        &ConfirmationRegistry::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, Some(app_logic::orchestration::CHAT_SWITCHING));
    let events = rec.0.lock().unwrap().clone();
    assert!(
        !events
            .iter()
            .any(|e| matches!(e.kind, ActivityEventKind::ChatStarted { .. })),
        "{events:?}"
    );
}

/// Issue #1667: every message rebuilds the tool list and the prompt from the
/// live capabilities of the session, not from what the connect saw.
#[tokio::test]
async fn test_send_turn_offers_only_the_tools_the_server_allows() {
    let _guard = lock_async().await;
    let dir = tempfile::tempdir().unwrap();
    let policy_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("t.db"))
            .await
            .unwrap()
            .policy_store();
    let app = test_app();
    for (exec, sftp, gone, kept, prompt) in [
        (
            false,
            true,
            vec!["suggest_command"],
            vec!["read_remote_file", "write_remote_file"],
            "does not allow running commands",
        ),
        (
            true,
            false,
            vec!["read_remote_file", "write_remote_file"],
            vec!["suggest_command"],
            "offers no file access",
        ),
        (
            false,
            false,
            vec!["suggest_command", "read_remote_file", "write_remote_file"],
            vec![],
            "neither running commands nor file access",
        ),
    ] {
        let contexts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let gate = Arc::new(tokio::sync::Notify::new());
        gate.notify_one();
        let mut session = test_session(ServerId::new());
        session.set_ai_provider_for_tests(Box::new(GatedRecordingProvider {
            gate,
            contexts: contexts.clone(),
        }));
        session.set_capabilities_for_tests(app_logic::session::SessionCapabilities {
            exec,
            sftp,
            ..app_logic::session::SessionCapabilities::ASSUMED
        });
        send_chat_message_impl(
            app.handle(),
            &TestEmitter::default(),
            &session,
            uuid::Uuid::new_v4(),
            "hello".to_string(),
            None,
            &InMemoryProfileStore::default(),
            &policy_store,
            &ConfirmationRegistry::new(),
        )
        .await
        .unwrap();
        let sent = contexts.lock().unwrap();
        let names: Vec<&str> = sent[0]
            .available_actions
            .iter()
            .map(|a| a.name.as_str())
            .collect();
        for tool in gone {
            assert!(!names.contains(&tool), "exec={exec} sftp={sftp}: {names:?}");
        }
        for tool in kept {
            assert!(names.contains(&tool), "exec={exec} sftp={sftp}: {names:?}");
        }
        assert!(
            sent[0].system_context.contains(prompt),
            "exec={exec} sftp={sftp}: {}",
            sent[0].system_context
        );
    }
}

/// Issue #1953: every message reads the backups of the session's current chat
/// and puts them into the request; without entries the prompt has no section.
/// Passing `&[]` instead of the stored entries in `send_turn_impl` makes the
/// second request fail this test.
#[tokio::test]
async fn test_send_turn_puts_the_chats_file_backups_into_the_request() {
    use ssh_manager_core::profiles::ProfileStore as _;
    let _guard = lock_async().await;
    let dir = tempfile::tempdir().unwrap();
    let profile_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("t.db"))
            .await
            .unwrap();
    let server_id = ServerId::new();
    let now = chrono::Utc::now();
    profile_store
        .create_server(&ssh_manager_core::profiles::Server {
            id: server_id,
            name: "Test".to_string(),
            host: "example.invalid".to_string(),
            port: 22,
            username: "deploy".to_string(),
            group_id: None,
            tags: Vec::new(),
            auth: ssh_manager_core::profiles::AuthMethod::Agent,
            notes: String::new(),
            jump_host: None,
            post_ingest_policy: ssh_manager_core::profiles::PostIngestPolicy::default(),
            ai_injection_check_enabled: false,
            sftp_server_path: None,
            elevation_allowed: true,
            file_transfer_only: false,
            start_directory: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let chat_store = profile_store.chat_session_store();
    let chat_id = chat_store.create_session(&server_id, None).await.unwrap();
    let policy_store = profile_store.policy_store();

    let contexts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let gate = Arc::new(tokio::sync::Notify::new());
    let mut session = test_session(server_id);
    session.set_ai_provider_for_tests(Box::new(GatedRecordingProvider {
        gate: gate.clone(),
        contexts: contexts.clone(),
    }));
    session.set_chat_session_store_for_tests(Some(chat_store.clone()));
    session.set_chat_session_id_for_tests(AsyncMutex::new(Some(chat_id)));
    let app = test_app();

    let mut before_entry = 0;
    for message in ["one", "two"] {
        gate.notify_one();
        send_chat_message_impl(
            app.handle(),
            &TestEmitter::default(),
            &session,
            uuid::Uuid::new_v4(),
            message.to_string(),
            None,
            &InMemoryProfileStore::default(),
            &policy_store,
            &ConfirmationRegistry::new(),
        )
        .await
        .unwrap();
        let ingested = || {
            session
                .safety
                .untrusted_content_ingested
                .load(std::sync::atomic::Ordering::SeqCst)
        };
        if message == "one" {
            assert!(!ingested(), "no entries, nothing untrusted yet");
            before_entry = contexts.lock().unwrap().len();
            chat_store
                .add_file_backup(
                    chat_id,
                    "/etc/app.conf",
                    "/etc/app.conf.smartssh-backup-20260101-000000",
                    false,
                )
                .await
                .unwrap();
        }
    }

    let sent = contexts.lock().unwrap();
    assert!(before_entry >= 1 && sent.len() > before_entry);
    assert!(sent[..before_entry]
        .iter()
        .all(|c| !c.system_context.contains("<file_backups")));
    let last = &sent[sent.len() - 1].system_context;
    assert!(last.contains("<file_backups"), "{last}");
    assert!(last.contains("/etc/app.conf.smartssh-backup-20260101-000000"));
    // Spec 0039, section 5: the section holds AI- and server-derived paths.
    assert!(
        session
            .safety
            .untrusted_content_ingested
            .load(std::sync::atomic::Ordering::SeqCst),
        "the backups section escalates"
    );
}

/// Issue #1846: a transient SFTP failure at connect (`sftp` cleared, the
/// subsystem would open now) must not hide the file tools: the next message
/// retries the open and offers them again. Deleting the retry call in
/// `send_turn_impl` makes this fail.
#[tokio::test]
async fn test_send_message_retries_sftp_open_and_offers_file_tools_again() {
    struct OpensSftp;
    #[async_trait]
    impl SshTransport for OpensSftp {
        async fn execute(&mut self, _: &str) -> Result<CommandOutput, SshError> {
            unreachable!("the retry never runs a command")
        }
        async fn open_shell(&mut self, _: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
            unreachable!("the retry never opens a shell")
        }
        async fn open_sftp(
            &mut self,
        ) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
            Ok(Box::new(ssh_manager_core::ssh::mock::MockSftpSession::new()))
        }
        async fn disconnect(&mut self) -> Result<(), SshError> {
            Ok(())
        }
    }
    let _guard = lock_async().await;
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let policy_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("t.db"))
            .await
            .unwrap()
            .policy_store();
    let contexts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let gate = Arc::new(tokio::sync::Notify::new());
    gate.notify_one();
    let mut session = test_session(ServerId::new());
    session.set_transport_for_tests(app_logic::session::SessionTransport::new(Box::new(
        OpensSftp,
    )));
    session.set_ai_provider_for_tests(Box::new(GatedRecordingProvider {
        gate,
        contexts: contexts.clone(),
    }));
    session.set_capabilities_for_tests(app_logic::session::SessionCapabilities {
        sftp: false,
        ..app_logic::session::SessionCapabilities::ASSUMED
    });
    send_chat_message_impl(
        app.handle(),
        &TestEmitter::default(),
        &session,
        uuid::Uuid::new_v4(),
        "hello".to_string(),
        None,
        &InMemoryProfileStore::default(),
        &policy_store,
        &ConfirmationRegistry::new(),
    )
    .await
    .unwrap();
    assert!(session.capabilities().sftp);
    let sent = contexts.lock().unwrap();
    let names: Vec<&str> = sent[0]
        .available_actions
        .iter()
        .map(|a| a.name.as_str())
        .collect();
    assert!(names.contains(&"read_remote_file"), "{names:?}");
    assert!(names.contains(&"write_remote_file"), "{names:?}");
}

/// Issue #1847: the chat turn builds the prompt and the action list through
/// the shared builder, with the notes of the local pseudo-server (it has no
/// `servers` row) and the live capabilities. Dropping either input in
/// `send_turn_impl` changes the result.
#[tokio::test]
async fn test_send_turn_builds_the_same_prompt_as_the_shared_builder() {
    let _guard = lock_async().await;
    let app = test_app();
    let handle = app.handle();
    crate::local_server::save_notes(handle, "Docker Compose unter ~/services").unwrap();

    let session = test_session(app_logic::dto::LOCAL_SERVER_ID);
    session.set_capabilities_for_tests(app_logic::session::SessionCapabilities {
        // Differs from `ASSUMED` (`sftp: false`), so the test pins the live value.
        sftp: true,
        ..app_logic::session::SessionCapabilities::ASSUMED
    });
    let dir = tempfile::tempdir().unwrap();
    let policy_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("t.db"))
            .await
            .unwrap()
            .policy_store();
    let profile_store = InMemoryProfileStore::default();
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();

    send_chat_message_impl(
        handle,
        &emitter,
        &session,
        uuid::Uuid::new_v4(),
        "hallo".to_string(),
        None,
        &profile_store,
        &policy_store,
        &confirmations,
    )
    .await
    .unwrap();

    let system_after_first = session.ai.context.lock().await.system_context.clone();
    // Issue #2047: a second message with unchanged notes sends the same system
    // text and announces nothing further.
    let history_after_first = session.ai.context.lock().await.history.len();
    send_chat_message_impl(
        handle,
        &emitter,
        &session,
        uuid::Uuid::new_v4(),
        "nochmal".to_string(),
        None,
        &profile_store,
        &policy_store,
        &confirmations,
    )
    .await
    .unwrap();
    {
        let ctx = session.ai.context.lock().await;
        assert_eq!(ctx.system_context, system_after_first);
        let announcements = ctx.history[history_after_first..]
            .iter()
            .filter(|m| format!("{m:?}").contains("Docker Compose unter ~/services"))
            .count();
        assert_eq!(announcements, 0);
    }

    let local = crate::local_server::synthetic_server(handle).unwrap();
    let expected = app_logic::connect::session_builder::build_session_prompt_context(
        app_logic::connect::session_builder::SessionPromptInput {
            language: crate::ui_language::session_prompt_language(handle),
            server_name: &local.name,
            server_id: &session.server_id,
            tags: &local.tags,
            local_notes: "Docker Compose unter ~/services",
            capabilities: session.capabilities(),
            extension: None,
            extension_scope: None,
            redactor: &session.redactor,
            profile_store: &profile_store,
            policy_store: &policy_store,
            file_backups: &[],
        },
    )
    .await;

    let ctx = session.ai.context.lock().await;
    // Issue #2047: the note sections of the system text are the session's
    // snapshot (empty in this test session); the note itself reaches the model
    // as a history entry, so the cached history stays valid.
    assert!(!ctx
        .system_context
        .contains("Docker Compose unter ~/services"));
    assert_eq!(
        ctx.history
            .iter()
            .filter(|m| format!("{m:?}").contains("Docker Compose unter ~/services"))
            .count(),
        1,
        "exactly one note announcement is appended"
    );
    assert!(!ctx.system_context.contains("offers no file access (SFTP)"));
    let mut frozen_parts = expected.parts.clone();
    frozen_parts.note_sections = Vec::new();
    assert_eq!(ctx.system_context, frozen_parts.assemble());
    assert_eq!(ctx.available_actions, expected.available_actions);
    assert!(session
        .safety
        .untrusted_content_ingested
        .load(std::sync::atomic::Ordering::SeqCst));
    drop(ctx);
    crate::local_server::save_notes(handle, "").unwrap();
}

/// Issue #2047 review: a note change before a retry is announced in front of
/// the user text (behind it the next retry would be refused), the retry sees
/// the new note, the system text of every request stays byte-identical and
/// the second retry extends the first one's history.
#[tokio::test]
async fn test_retry_after_a_note_change_stays_possible_and_keeps_the_cached_prefix() {
    let _guard = lock_async().await;
    let app = test_app();
    let handle = app.handle();
    let dir = tempfile::tempdir().unwrap();
    let policy_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("t.db"))
            .await
            .unwrap()
            .policy_store();
    let contexts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let gate = Arc::new(tokio::sync::Notify::new());
    gate.notify_one();
    let mut session = test_session(app_logic::dto::LOCAL_SERVER_ID);
    session.set_ai_provider_for_tests(Box::new(GatedRecordingProvider {
        gate,
        contexts: contexts.clone(),
    }));
    let profile_store = InMemoryProfileStore::default();
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();

    crate::local_server::save_notes(handle, "NOTIZ-EINS").unwrap();
    send_chat_message_impl(
        handle,
        &emitter,
        &session,
        uuid::Uuid::new_v4(),
        "hallo".to_string(),
        None,
        &profile_store,
        &policy_store,
        &confirmations,
    )
    .await
    .unwrap();
    let history_len = session.ai.context.lock().await.history.len();

    crate::local_server::save_notes(handle, "NOTIZ-ZWEI").unwrap();
    for _ in 0..2 {
        retry_chat_turn_impl(
            handle,
            &emitter,
            &session,
            uuid::Uuid::new_v4(),
            &profile_store,
            &policy_store,
            &confirmations,
        )
        .await
        .expect("a retry must stay possible after a note change");
    }
    crate::local_server::save_notes(handle, "").unwrap();

    let ctx = session.ai.context.lock().await;
    assert_eq!(ctx.history.len(), history_len + 1);
    assert!(matches!(
        ctx.history.last(),
        Some(ChatMessage { role: Role::User, content: MessageContent::Text(t) }) if t == "hallo"
    ));
    let sent = contexts.lock().unwrap();
    assert_eq!(sent.len(), 3);
    for pair in sent.windows(2) {
        assert_eq!(pair[0].system_context, pair[1].system_context);
    }
    let announced_in = |h: &[ChatMessage]| {
        h.iter()
            .filter(|m| matches!(&m.content, MessageContent::Text(t) if t.contains("<note_change>") && t.contains("NOTIZ-ZWEI")))
            .count()
    };
    assert_eq!(announced_in(&sent[0].history), 0);
    assert_eq!(announced_in(&sent[1].history), 1);
    assert!(matches!(
        sent[1].history.last(),
        Some(ChatMessage {
            role: Role::User,
            ..
        })
    ));
    assert!(sent[2].history.starts_with(&sent[1].history));
    assert_eq!(announced_in(&sent[2].history), 1);
}

/// Issue #2047 review: only the first request of a retry repeats the last user
/// text. A turn queued behind it appends its note change after what is already
/// in the history, so the earlier request stays a prefix.
#[tokio::test]
async fn test_message_queued_behind_a_retry_appends_its_note_change() {
    let _guard = lock_async().await;
    let app = test_app();
    let handle = app.handle();
    let dir = tempfile::tempdir().unwrap();
    let policy_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("t.db"))
            .await
            .unwrap()
            .policy_store();
    let contexts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let gate = Arc::new(tokio::sync::Notify::new());
    let mut session = test_session(app_logic::dto::LOCAL_SERVER_ID);
    session.set_ai_provider_for_tests(Box::new(GatedRecordingProvider {
        gate: gate.clone(),
        contexts: contexts.clone(),
    }));
    session.ai.context.lock().await.history.push(ChatMessage {
        role: Role::User,
        content: MessageContent::Text("hallo".to_string()),
    });
    let profile_store = InMemoryProfileStore::default();
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    let session_id = uuid::Uuid::new_v4();

    crate::local_server::save_notes(handle, "NOTIZ-EINS").unwrap();
    let retry = retry_chat_turn_impl(
        handle,
        &emitter,
        &session,
        session_id,
        &profile_store,
        &policy_store,
        &confirmations,
    );
    let queued = async {
        while contexts.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        crate::local_server::save_notes(handle, "NOTIZ-ZWEI").unwrap();
        send_chat_message_impl(
            handle,
            &emitter,
            &session,
            session_id,
            "zweite".to_string(),
            None,
            &profile_store,
            &policy_store,
            &confirmations,
        )
        .await
        .unwrap();
        gate.notify_waiters();
    };
    let both = Box::pin(async { tokio::join!(retry, queued) });
    let (retried, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), both)
        .await
        .expect("both turns must end");
    crate::local_server::save_notes(handle, "").unwrap();
    retried.unwrap();

    let sent = contexts.lock().unwrap();
    assert_eq!(sent.len(), 2);
    assert!(sent[1].history.starts_with(&sent[0].history));
    let added = &sent[1].history[sent[0].history.len()..];
    assert_eq!(added.len(), 2);
    assert!(
        matches!(&added[0].content, MessageContent::Text(t) if t.contains("<note_change>") && t.contains("NOTIZ-ZWEI"))
    );
    assert!(matches!(&added[1].content, MessageContent::Text(t) if t == "zweite"));
}

/// A store in which the server note is edited right after its second read,
/// which is the one for the prompt of the message being sent.
struct EditedAfterPromptReadStore {
    inner: InMemoryProfileStore,
    reads: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl ProfileStore for EditedAfterPromptReadStore {
    async fn get_server(&self, id: &ServerId) -> ssh_manager_core::profiles::ProfileResult<Server> {
        let server = self.inner.get_server(id).await;
        if self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
            for server in self.inner.servers.lock().unwrap().values_mut() {
                server.notes = "NOTIZ-NEUER".to_string();
            }
        }
        server
    }
    async fn get_group(
        &self,
        id: &ssh_manager_core::profiles::GroupId,
    ) -> ssh_manager_core::profiles::ProfileResult<ssh_manager_core::profiles::Group> {
        self.inner.get_group(id).await
    }
    async fn list_servers(&self) -> ssh_manager_core::profiles::ProfileResult<Vec<Server>> {
        self.inner.list_servers().await
    }
    async fn list_groups(
        &self,
    ) -> ssh_manager_core::profiles::ProfileResult<Vec<ssh_manager_core::profiles::Group>> {
        self.inner.list_groups().await
    }
    async fn create_group(
        &self,
        group: &ssh_manager_core::profiles::Group,
    ) -> ssh_manager_core::profiles::ProfileResult<()> {
        self.inner.create_group(group).await
    }
    async fn update_group(
        &self,
        group: &ssh_manager_core::profiles::Group,
    ) -> ssh_manager_core::profiles::ProfileResult<()> {
        self.inner.update_group(group).await
    }
    async fn delete_group(
        &self,
        id: &ssh_manager_core::profiles::GroupId,
    ) -> ssh_manager_core::profiles::ProfileResult<()> {
        self.inner.delete_group(id).await
    }
    async fn create_server(
        &self,
        server: &Server,
    ) -> ssh_manager_core::profiles::ProfileResult<()> {
        self.inner.create_server(server).await
    }
    async fn update_server(
        &self,
        server: &Server,
    ) -> ssh_manager_core::profiles::ProfileResult<()> {
        self.inner.update_server(server).await
    }
    async fn delete_server(&self, id: &ServerId) -> ssh_manager_core::profiles::ProfileResult<()> {
        self.inner.delete_server(id).await
    }
    async fn record_note_revision(
        &self,
        revision: &ssh_manager_core::profiles::NoteRevision,
    ) -> ssh_manager_core::profiles::ProfileResult<()> {
        self.inner.record_note_revision(revision).await
    }
    async fn list_note_revisions(
        &self,
        target: ssh_manager_core::profiles::NoteTarget,
    ) -> ssh_manager_core::profiles::ProfileResult<Vec<ssh_manager_core::profiles::NoteRevision>>
    {
        self.inner.list_note_revisions(target).await
    }
}

/// Issue #2047 review: the announcement compares the notes as stored then,
/// not as read earlier for the prompt.
#[tokio::test]
async fn test_note_edited_during_the_prompt_build_is_announced_with_this_message() {
    let _guard = lock_async().await;
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let policy_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("t.db"))
            .await
            .unwrap()
            .policy_store();
    let server_id = ServerId::new();
    let session = test_session(server_id);
    let store = EditedAfterPromptReadStore {
        inner: InMemoryProfileStore::default().with_server(
            app_logic::test_support::ServerBuilder::new()
                .id(server_id)
                .notes("NOTIZ-ALT")
                .build(),
        ),
        reads: Default::default(),
    };

    send_chat_message_impl(
        app.handle(),
        &TestEmitter::default(),
        &session,
        uuid::Uuid::new_v4(),
        "hallo".to_string(),
        None,
        &store,
        &policy_store,
        &ConfirmationRegistry::new(),
    )
    .await
    .unwrap();

    let ctx = session.ai.context.lock().await;
    assert!(format!("{:?}", ctx.history).contains("NOTIZ-NEUER"));
}

/// Proposes `echo next` once, then only ends the rounds.
struct ProposeOnceProvider {
    contexts: Arc<std::sync::Mutex<Vec<SessionContext>>>,
}
impl AiProvider for ProposeOnceProvider {
    fn send(
        &self,
        context: RedactedContext,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = AiEvent> + Send>> {
        let mut contexts = self.contexts.lock().unwrap();
        let first = contexts.is_empty();
        contexts.push(context.into_parts());
        let mut events = vec![AiEvent::Done];
        if first {
            events.insert(
                0,
                AiEvent::ActionProposed(ssh_manager_core::profiles::AiAction::SuggestCommand {
                    command: "echo next".to_string(),
                }),
            );
        }
        Box::pin(futures::stream::iter(events))
    }
}

/// Changes the local note and presses Stop when the follow-up round starts,
/// after the queued message went into the history and before the request.
struct StopOnContinuation<'a, R: tauri::Runtime> {
    inner: TestEmitter,
    session: &'a Session,
    app: &'a AppHandle<R>,
}
impl<R: tauri::Runtime> EventEmitter for StopOnContinuation<'_, R> {
    fn emit_event(&self, event: &str, payload: serde_json::Value) {
        if event == app_logic::event_names::CHAT_AUTO_CONTINUATION_STARTED {
            crate::local_server::save_notes(self.app, "NOTIZ-ZWEI").unwrap();
            self.session.request_auto_continue_stop();
        }
        self.inner.emit_event(event, payload);
    }
}

/// Issue #2047 review: a turn that continues only for an injected message that
/// was never sent has no new text; its note entry goes in front of that
/// message, which stays last and retryable.
#[tokio::test]
async fn test_note_change_before_an_unsent_injected_message_keeps_it_last() {
    let _guard = lock_async().await;
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let policy_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("t.db"))
            .await
            .unwrap()
            .policy_store();
    let contexts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut session = test_session(app_logic::dto::LOCAL_SERVER_ID);
    session.set_ai_provider_for_tests(Box::new(ProposeOnceProvider {
        contexts: contexts.clone(),
    }));
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();
    let emitter = StopOnContinuation {
        inner: TestEmitter::default(),
        session: &session,
        app: app.handle(),
    };
    crate::local_server::save_notes(app.handle(), "NOTIZ-EINS").unwrap();

    let send = send_chat_message_impl(
        app.handle(),
        &emitter,
        &session,
        uuid::Uuid::new_v4(),
        "hallo".to_string(),
        None,
        &profile_store,
        &policy_store,
        &confirmations,
    );
    let decide = async {
        let id = loop {
            let pending = emitter
                .inner
                .events
                .lock()
                .unwrap()
                .iter()
                .find_map(|(n, p)| {
                    (n == "chat-action-proposed" && p["decision"].get("Confirm").is_some())
                        .then(|| p["actionId"].as_str().unwrap().to_string())
                });
            if let Some(id) = pending {
                break id;
            }
            tokio::task::yield_now().await;
        };
        lock_tolerating_poison(&session.conn.chat_turn)
            .queued
            .push("zweite".to_string());
        let _ = confirmations.resolve(&id.parse().unwrap(), ActionUserDecision::Deny);
    };
    let (result, ()) = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        Box::pin(async { tokio::join!(send, decide) }),
    )
    .await
    .expect("the turn must end");
    crate::local_server::save_notes(app.handle(), "").unwrap();
    result.unwrap();

    let sent = contexts.lock().unwrap();
    assert_eq!(sent.len(), 2, "the stopped request is not sent");
    let history = &sent[1].history;
    assert!(matches!(
        history.last(),
        Some(ChatMessage { role: Role::User, content: MessageContent::Text(t) }) if t == "zweite"
    ));
    assert!(format!("{:?}", history[history.len() - 2]).contains("NOTIZ-ZWEI"));
}

/// Sends one message per entry of `notes`, each with that server note stored,
/// and returns the requests handed to the provider.
async fn send_with_notes<R: tauri::Runtime>(
    handle: &tauri::AppHandle<R>,
    session: &Session,
    contexts: &std::sync::Mutex<Vec<SessionContext>>,
    notes: &[&str],
) -> Vec<SessionContext> {
    let dir = tempfile::tempdir().unwrap();
    let policy_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("t.db"))
            .await
            .unwrap()
            .policy_store();
    let profile_store = InMemoryProfileStore::default();
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    let before = contexts.lock().unwrap().len();
    for note in notes {
        crate::local_server::save_notes(handle, note).unwrap();
        send_chat_message_impl(
            handle,
            &emitter,
            session,
            uuid::Uuid::new_v4(),
            "hallo".to_string(),
            None,
            &profile_store,
            &policy_store,
            &confirmations,
        )
        .await
        .unwrap();
    }
    crate::local_server::save_notes(handle, "").unwrap();
    contexts.lock().unwrap()[before..].to_vec()
}

/// A local session whose system text holds `note`, as built at connect.
async fn session_connected_with_note(
    note: &str,
) -> (Session, Arc<std::sync::Mutex<Vec<SessionContext>>>) {
    let contexts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let gate = Arc::new(tokio::sync::Notify::new());
    gate.notify_one();
    let mut session = test_session(app_logic::dto::LOCAL_SERVER_ID);
    session.set_ai_provider_for_tests(Box::new(GatedRecordingProvider {
        gate,
        contexts: contexts.clone(),
    }));
    let sections = app_logic::connect::session_builder::current_note_sections(
        &session.server_id,
        "local",
        note,
        &InMemoryProfileStore::default(),
    )
    .await;
    session.ai.system_context_parts.lock().await.note_sections = sections.clone();
    *session.ai.announced_notes.lock().await = sections;
    session
        .ai
        .note_snapshot_open
        .store(true, std::sync::atomic::Ordering::SeqCst);
    (session, contexts)
}

fn has_note_entry(context: &SessionContext) -> bool {
    format!("{:?}", context.history).contains("<note_change>")
}

/// Issue #2047: a note changed or removed before the first request is only
/// used in its current state; from that request on the system text is frozen.
#[tokio::test]
async fn test_note_changed_before_the_first_message_is_only_sent_in_its_current_state() {
    let _guard = lock_async().await;
    let app = test_app();
    for current in ["NOTIZ-NEU", ""] {
        let (session, contexts) = session_connected_with_note("NOTIZ-ALT").await;

        let sent = send_with_notes(
            app.handle(),
            &session,
            &contexts,
            &[current, "NOTIZ-SPAETER"],
        )
        .await;

        assert_eq!(sent.len(), 2);
        assert!(!format!("{:?}", sent[0]).contains("NOTIZ-ALT"));
        assert_eq!(
            sent[0].system_context.contains("NOTIZ-NEU"),
            current == "NOTIZ-NEU"
        );
        assert!(!has_note_entry(&sent[0]));
        assert_eq!(sent[1].system_context, sent[0].system_context);
        assert!(has_note_entry(&sent[1]));
    }
}

/// Issue #2047: the first message after "New chat" likewise uses the current
/// note only, not the one the old chat's system text held.
#[tokio::test]
async fn test_note_changed_before_the_first_message_of_a_new_chat_is_only_sent_in_its_current_state(
) {
    let _guard = lock_async().await;
    let app = test_app();
    for current in ["NOTIZ-NEU", ""] {
        let (session, contexts) = session_connected_with_note("NOTIZ-ALT").await;
        send_with_notes(app.handle(), &session, &contexts, &["NOTIZ-ALT"]).await;

        app_logic::orchestration::start_new_chat(
            &session,
            uuid::Uuid::new_v4(),
            &TestEmitter::default(),
            None,
        )
        .await
        .unwrap();
        let sent = send_with_notes(app.handle(), &session, &contexts, &[current]).await;

        assert_eq!(sent.len(), 1);
        assert!(!format!("{:?}", sent[0]).contains("NOTIZ-ALT"));
        assert_eq!(
            sent[0].system_context.contains("NOTIZ-NEU"),
            current == "NOTIZ-NEU"
        );
        assert!(!has_note_entry(&sent[0]));
    }
}

/// Issue #2047: a first message stopped before its request goes out leaves the
/// snapshot open, so a note changed afterwards is used in its current state.
#[tokio::test]
async fn test_stopped_first_send_leaves_the_note_snapshot_open() {
    let _guard = lock_async().await;
    let app = test_app();
    let handle = app.handle();
    let (session, contexts) = session_connected_with_note("NOTIZ-ALT").await;
    // The pacing wait before the request is where the stop arrives. A time in
    // the future makes the wait independent of how long the setup takes.
    *session.ai.request_paced_at.lock().await =
        Some(tokio::time::Instant::now() + std::time::Duration::from_secs(60));

    let stopped = send_with_notes(handle, &session, &contexts, &["NOTIZ-ALT"]);
    let stop = async {
        while session.ai.context.lock().await.history.is_empty() {
            tokio::task::yield_now().await;
        }
        session.request_auto_continue_stop();
    };
    let (stopped, ()) = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        Box::pin(async { tokio::join!(stopped, stop) }),
    )
    .await
    .expect("the stopped turn must end");
    assert!(stopped.is_empty(), "the first request must not go out");

    let sent = send_with_notes(handle, &session, &contexts, &["NOTIZ-NEU"]).await;

    assert_eq!(sent.len(), 1);
    assert!(!format!("{:?}", sent[0]).contains("NOTIZ-ALT"));
    assert!(sent[0].system_context.contains("NOTIZ-NEU"));
    assert!(!has_note_entry(&sent[0]));
}
