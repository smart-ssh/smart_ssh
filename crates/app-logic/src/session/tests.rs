//! Unit tests for `session`.

use ssh_manager_core::testing::ServerBuilder;
use std::pin::Pin;

use futures::Stream;
use uuid::Uuid;

use ssh_manager_core::ai::{
    default_action_schemas, AiEvent, AiProvider, ChatMessage, DefaultOutputRedactor,
    MessageContent, RedactedContext, RejectionReason, Role, SessionContext,
};
use ssh_manager_core::ssh::{CommandOutput, InteractiveShell, SshError};

use super::*;
use crate::policy::NoRulesPolicyStore;

/// Issue #464: a secret value added after the session was built is masked
/// in output and text, survives a swap of the inner redactor, and an empty
/// value does not mask everything.
#[test]
fn test_added_secret_values_are_masked_and_survive_a_swap() {
    let redactor = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()));
    let text = "value=plain-secret-42 end";
    assert_eq!(
        redactor.redact_text(text),
        text,
        "unknown before it is added"
    );

    redactor.add_secret_values(&[
        secrecy::SecretString::from("plain-secret-42".to_string()),
        secrecy::SecretString::from(String::new()),
    ]);
    assert_eq!(redactor.redact_text(text), "value=[REDACTED] end");
    let output = CommandOutput {
        stdout: b"a plain-secret-42 b".to_vec(),
        stderr: b"plain-secret-42".to_vec(),
        exit_code: Some(0),
        truncated: false,
    };
    let redacted = redactor.redact(&output);
    assert_eq!(redacted.stdout, b"a [REDACTED] b".to_vec());
    assert_eq!(redacted.stderr, b"[REDACTED]".to_vec());
    assert_eq!(redacted.exit_code, Some(0));

    redactor.replace(Box::new(DefaultOutputRedactor::new()));
    assert_eq!(redactor.redact_text(text), "value=[REDACTED] end");
}

/// Wird in diesen Tests nie tatsächlich aufgerufen (nur die
/// `SessionManager`-Buchführung selbst steht hier auf dem Prüfstand,
/// nicht der Chat-/Terminal-Ablauf, s. `crate::orchestration`s Tests
/// dafür) — `unreachable!` statt einer stillen Fake-Antwort macht einen
/// versehentlichen Aufruf sofort sichtbar.
struct UnusedAiProvider;
impl AiProvider for UnusedAiProvider {
    fn send(&self, _ctx: RedactedContext) -> Pin<Box<dyn Stream<Item = AiEvent> + Send>> {
        unreachable!("dieser Test ruft AiProvider::send nie auf")
    }
}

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
    // Names its shell, so a reconnect does not run the shell probe on it.
    fn command_shell(&self) -> Option<ssh_manager_core::ssh::CommandShell> {
        Some(ssh_manager_core::ssh::CommandShell::Posix)
    }
}

pub(super) fn dummy_session(server_id: ServerId) -> Session {
    Session::new(SessionParts {
        transport: SessionTransport::new(Box::new(UnusedTransport)),
        server_id,
        tags: Vec::new(),
        redactor: SwappableRedactor::new(Box::new(DefaultOutputRedactor::new())),
        ai: crate::session::AiConfig {
            provider: Box::new(UnusedAiProvider),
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
            system_context_parts: AsyncMutex::new(crate::compaction::SystemContextParts::default()),
            // Absichtlich riesig: Tests sollen nie versehentlich in die
            // Etappe-2-Kompaktierung laufen, außer sie setzen diesen Wert
            // explizit klein (s. `orchestration::tests`, `compaction`-Modul
            // für die dedizierten Kompaktierungs-Tests).
            model_context_window_tokens: usize::MAX / 1_000,
            summary: AsyncMutex::new(None),
            context_usage: Default::default(),
            commands_since_note_update: Default::default(),
            request_paced_at: AsyncMutex::new(None),
        },
        safety: crate::session::SafetyState {
            filter_engine: Box::new(FilterEngine::new(NoRulesPolicyStore)),
            mcp_origin_flags: StdMutex::new(Vec::new()),
            sudo_password: SwappableSudoPassword::new(None),
            mcp_confirmation_claim: std::sync::atomic::AtomicBool::new(false),
            risk_second_opinion_provider: None,
            risk_second_opinion_budget: None,
            // Spec 0092, A1.2: in Test-Fixtures wie in der App standardmäßig
            // „an".
            red_risk_always_confirm: true,
            shell: crate::session::CommandShellCell::new(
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
        persistence: crate::session::ChatPersistence {
            chat_content: Arc::default(),
            title_attempts: Arc::default(),
            chat_session_store: None,
            chat_session_id: AsyncMutex::new(None),
        },
        conn: crate::session::TransportState {
            terminal: StdMutex::new(None),
            status: StdMutex::new(ConnectionStatus::Connected),
            pending_action: StdMutex::new(None),
            open_actions: StdMutex::new(Default::default()),
            auto_continue_stop: std::sync::atomic::AtomicBool::new(false),
            auto_continue_stop_notify: tokio::sync::Notify::new(),
            user_decided_in_turn: std::sync::atomic::AtomicBool::new(false),
            chat_turn: std::sync::Mutex::new(crate::session::ChatTurnState::default()),
            running_command_cancellations: Arc::new(ConfirmationRegistry::new()),
            auto_reconnect: Default::default(),
        },
    })
}

/// Spec 0038, section 2a: after an extension triggers a rebuild, a
/// newly added secret is masked by the open session of that server only.
#[tokio::test]
async fn test_rebuild_server_redactors_masks_new_secret_for_that_server_only() {
    use crate::session_extension::{rebuild_redactors_for_sessions, ServerScope, SessionExtension};
    use crate::test_support::{InMemoryCredentialStore, InMemoryProfileStore};
    use secrecy::SecretString;

    struct Changing(StdMutex<Vec<String>>);
    impl SessionExtension for Changing {
        fn known_secrets(&self, _scope: &ServerScope) -> Vec<SecretString> {
            self.0
                .lock()
                .unwrap()
                .iter()
                .map(|s| SecretString::from(s.clone()))
                .collect()
        }
    }

    let manager = SessionManager::new();
    // The local pseudo-server has no stored row by design.
    let server_id = crate::dto::LOCAL_SERVER_ID;
    let other_server = ServerId::new();
    let id = Uuid::new_v4();
    let other_id = Uuid::new_v4();
    manager.insert(id, Arc::new(dummy_session(server_id)));
    manager.insert(other_id, Arc::new(dummy_session(other_server)));
    let ext = Changing(StdMutex::new(Vec::new()));
    let profiles = InMemoryProfileStore::new();
    let credentials = Arc::new(InMemoryCredentialStore::new());
    let text = "key=late-secret-77";

    assert_eq!(manager.get(id).unwrap().redactor.redact_text(text), text);

    ext.0.lock().unwrap().push("late-secret-77".to_string());
    rebuild_redactors_for_sessions(
        &manager,
        &profiles,
        credentials.clone(),
        Some(&ext),
        server_id,
    )
    .await;

    assert!(!manager
        .get(id)
        .unwrap()
        .redactor
        .redact_text(text)
        .contains("late-secret-77"));
    // the session of the other server keeps its old redactor
    assert_eq!(
        manager.get(other_id).unwrap().redactor.redact_text(text),
        text
    );
}

/// Issue #635: `replace_with_literals` installs the new set atomically —
/// a still-known value is never unmasked while another thread replaces
/// the set — and drops empty values.
#[test]
fn test_replace_with_literals_is_atomic_for_known_values() {
    use secrecy::SecretString;
    let red = Arc::new(SwappableRedactor::new(Box::new(
        DefaultOutputRedactor::new(),
    )));
    let keep = SecretString::from("keep-secret-9".to_string());
    red.add_secret_values(std::slice::from_ref(&keep));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader = {
        let (red, stop) = (red.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut leaks = 0;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                if red
                    .redact_text("x keep-secret-9 y")
                    .contains("keep-secret-9")
                {
                    leaks += 1;
                }
            }
            leaks
        })
    };
    for _ in 0..100 {
        red.replace_with_literals(
            Box::new(DefaultOutputRedactor::new()),
            &[keep.clone(), SecretString::from(String::new())],
        );
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(reader.join().unwrap(), 0);
    assert_eq!(red.redact_text("a keep-secret-9"), "a [REDACTED]");
    red.replace_with_literals(Box::new(DefaultOutputRedactor::new()), &[]);
    assert_eq!(red.redact_text("a keep-secret-9"), "a keep-secret-9");
}

/// Issue #635: a rebuild with a known set replaces the literal values;
/// a plain swap (reconnect) keeps them.
#[tokio::test]
async fn test_rebuild_replaces_literals_but_reconnect_swap_keeps_them() {
    use crate::session_extension::{rebuild_redactors_for_sessions, ServerScope, SessionExtension};
    use crate::test_support::{InMemoryCredentialStore, InMemoryProfileStore};
    use secrecy::SecretString;

    struct Known(Vec<String>);
    impl SessionExtension for Known {
        fn known_secrets(&self, _scope: &ServerScope) -> Vec<SecretString> {
            self.0.iter().cloned().map(SecretString::from).collect()
        }
    }

    let manager = SessionManager::new();
    let server_id = crate::dto::LOCAL_SERVER_ID;
    let id = Uuid::new_v4();
    manager.insert(id, Arc::new(dummy_session(server_id)));
    let session = manager.get(id).unwrap();
    let text = "a=value-aaa-1 b=value-bbb-2";
    session
        .redactor
        .add_secret_values(&[SecretString::from("value-aaa-1".to_string())]);
    assert_eq!(
        session.redactor.redact_text(text),
        "a=[REDACTED] b=value-bbb-2"
    );

    // reconnect-style swap: A stays masked
    session.swap_redactor(Box::new(DefaultOutputRedactor::new()));
    assert_eq!(
        session.redactor.redact_text(text),
        "a=[REDACTED] b=value-bbb-2"
    );

    // rebuild with {B}: A no longer masked, B is
    let ext = Known(vec!["value-bbb-2".to_string()]);
    let profiles = InMemoryProfileStore::new();
    let credentials = Arc::new(InMemoryCredentialStore::new());
    rebuild_redactors_for_sessions(
        &manager,
        &profiles,
        credentials.clone(),
        Some(&ext),
        server_id,
    )
    .await;
    assert_eq!(
        session.redactor.redact_text(text),
        "a=value-aaa-1 b=[REDACTED]"
    );

    // a value still known stays masked after another rebuild, and a
    // later reconnect swap keeps it
    rebuild_redactors_for_sessions(
        &manager,
        &profiles,
        credentials.clone(),
        Some(&ext),
        server_id,
    )
    .await;
    session.swap_redactor(Box::new(DefaultOutputRedactor::new()));
    assert_eq!(
        session.redactor.redact_text(text),
        "a=value-aaa-1 b=[REDACTED]"
    );

    // rebuild with an empty set withdraws everything
    let none = Known(Vec::new());
    rebuild_redactors_for_sessions(
        &manager,
        &profiles,
        credentials.clone(),
        Some(&none),
        server_id,
    )
    .await;
    assert_eq!(session.redactor.redact_text(text), text);
}

// --- Spec 0039, Abschnitt 5: history_contains_untrusted_content -------

#[test]
fn test_history_contains_untrusted_content_false_for_empty_history() {
    assert!(!history_contains_untrusted_content(&[]));
}

#[test]
fn test_history_contains_untrusted_content_false_for_plain_text_only() {
    let history = vec![ChatMessage {
        role: Role::User,
        content: MessageContent::Text("Wie geht es dir?".to_string()),
    }];
    assert!(!history_contains_untrusted_content(&history));
}

#[test]
fn test_history_contains_untrusted_content_true_for_command_result() {
    let history = vec![ChatMessage {
        role: Role::ActionResult,
        content: MessageContent::CommandResult {
            command: "ls -la".to_string(),
            output: CommandOutput {
                stdout: b"total 0".to_vec(),
                stderr: Vec::new(),
                exit_code: Some(0),
                truncated: false,
            },
            cancelled: false,
            waiting_for_input: false,
        },
    }];
    assert!(
        history_contains_untrusted_content(&history),
        "CommandResult wird beim Versand gefenced (ai-providers::format_command_result), \
         zählt also schon hier als untrusted-Inhalt"
    );
}

#[test]
fn test_history_contains_untrusted_content_true_for_fenced_remote_file_text() {
    let history = vec![ChatMessage {
        role: Role::ActionResult,
        content: MessageContent::Text(
            "Inhalt von '/etc/hosts':\n\n<remote_file>\n<source>/etc/hosts</source>\n\
             127.0.0.1 localhost\n</remote_file>"
                .to_string(),
        ),
    }];
    assert!(history_contains_untrusted_content(&history));
}

/// Issue #504 (ADR 0141, decision 4): a resumed history with an extension
/// part sets the untrusted-content escalation, with no other untrusted
/// content around.
#[test]
fn test_history_contains_untrusted_content_true_for_extension_part() {
    use ssh_manager_core::ai::{ExtensionMedia, ExtensionPart};
    let text = ChatMessage {
        role: Role::User,
        content: MessageContent::Text("hello".to_string()),
    };
    assert!(!history_contains_untrusted_content(std::slice::from_ref(
        &text
    )));
    let part = ChatMessage {
        role: Role::User,
        content: MessageContent::Extension(ExtensionPart {
            extension: "files".into(),
            kind: "k".into(),
            id: "i".into(),
            label: "a.txt".into(),
            media: ExtensionMedia::Text,
            estimated_tokens: 3,
        }),
    };
    assert!(history_contains_untrusted_content(&[text, part]));
}

/// Spec 0064 Nachtrag: eine Regression dieses Schritts selbst gefangen
/// — der `uname`-Banner zog von `SystemContextParts` in eine eigene,
/// gefencte Verlaufs-Nachricht (`UntrustedKind::RemoteOsInfo`,
/// Tag `<remote_system>`) um; ein hartcodiertes `FENCE_OPEN_TAGS`-Array
/// hier hätte diesen neuen Tag glatt vergessen können (genau das ist
/// vor dem Fix passiert, bevor auf `fence_markers()` umgestellt wurde)
/// — eine Sitzung, deren einziger Untrusted-Inhalt der Banner ist
/// (kein Notiz, kein Kommando bisher), hätte
/// `untrusted_content_ingested` dann fälschlich nie gesetzt.
#[test]
fn test_history_contains_untrusted_content_true_for_fenced_remote_os_info_text() {
    let history = vec![ChatMessage {
        role: Role::ActionResult,
        content: MessageContent::Text(
            "<remote_system>\n<source>uname -a</source>\nLinux srv1 5.10.0\n</remote_system>"
                .to_string(),
        ),
    }];
    assert!(history_contains_untrusted_content(&history));
}

#[test]
fn test_history_contains_untrusted_content_false_for_action_rejected() {
    let history = vec![ChatMessage {
        role: Role::ActionResult,
        content: MessageContent::ActionRejected {
            command: "rm -rf /".to_string(),
            reason: RejectionReason::User,
        },
    }];
    assert!(
        !history_contains_untrusted_content(&history),
        "Kommando/Grund stammen von der KI/lokalen Filter-Engine, nie vom Remote-Server"
    );
}

fn status_events(emitter: &crate::events::TestEmitter) -> Vec<serde_json::Value> {
    emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|(name, _)| name == "connection-status-changed")
        .map(|(_, payload)| payload.clone())
        .collect()
}

async fn wait_for_status_events(emitter: &crate::events::TestEmitter, count: usize) {
    for _ in 0..200 {
        if status_events(emitter).len() >= count {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

/// Issue #353: terminal EOF first, then a later loss report (exec/SFTP
/// error, keepalive) must not emit a second `disconnected` event.
#[tokio::test]
async fn test_connection_loss_is_reported_once_per_session() {
    let session = dummy_session(ServerId::new());
    let emitter = crate::events::TestEmitter::default();
    let id = Uuid::new_v4();

    assert!(report_connection_lost(id, &session, &emitter, None).await);
    assert!(
        !report_connection_lost(
            id,
            &session,
            &emitter,
            Some("The server stopped responding".to_string())
        )
        .await
    );
    assert_eq!(status_events(&emitter).len(), 1);
    assert_eq!(
        *session.conn.status.lock().unwrap(),
        ConnectionStatus::Disconnected
    );
}

/// Issue #353: a chat-only session (no terminal actor) is marked
/// `Disconnected` by the watcher, with the reason, exactly once even if
/// the loss is reported again afterwards.
#[tokio::test]
async fn test_connection_watch_reports_loss_without_terminal() {
    let session = Arc::new(dummy_session(ServerId::new()));
    let emitter = Arc::new(crate::events::TestEmitter::default());
    let (tx, rx) = tokio::sync::watch::channel(None);
    let id = Uuid::new_v4();
    spawn_connection_watch(id, &session, rx, emitter.clone(), &test_scope());

    tx.send(Some(ssh_manager_core::ssh::ConnectionLoss {
        reason: Some("The server stopped responding".to_string()),
    }))
    .unwrap();
    wait_for_status_events(&emitter, 1).await;

    let events = status_events(&emitter);
    assert_eq!(events.len(), 1);
    assert!(events[0]
        .to_string()
        .contains("The server stopped responding"));
    assert_eq!(
        *session.conn.status.lock().unwrap(),
        ConnectionStatus::Disconnected
    );
    assert!(!report_connection_lost(id, &session, emitter.as_ref(), None).await);
    assert_eq!(status_events(&emitter).len(), 1);
}

/// Issue #353: an explicit `disconnect()` closes the transport on
/// purpose; the resulting signal is not a loss.
#[tokio::test]
async fn test_connection_watch_ignores_intentional_close() {
    let session = Arc::new(dummy_session(ServerId::new()));
    let emitter = Arc::new(crate::events::TestEmitter::default());
    let (tx, rx) = tokio::sync::watch::channel(None);
    spawn_connection_watch(Uuid::new_v4(), &session, rx, emitter.clone(), &test_scope());

    session.transport.mark_closed();
    tx.send(Some(ssh_manager_core::ssh::ConnectionLoss { reason: None }))
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    assert!(status_events(&emitter).is_empty());
    assert_eq!(
        *session.conn.status.lock().unwrap(),
        ConnectionStatus::Connected
    );
}

/// Issue #565: after a reconnect the old transport's watch stays
/// silent, and a watch started for the new transport reports its loss.
#[tokio::test]
async fn test_connection_watch_after_reconnect_covers_new_transport_only() {
    let session = Arc::new(dummy_session(ServerId::new()));
    let emitter = Arc::new(crate::events::TestEmitter::default());
    let id = Uuid::new_v4();
    let (old_tx, old_rx) = tokio::sync::watch::channel(None);
    spawn_connection_watch(id, &session, old_rx, emitter.clone(), &test_scope());
    // The reconnect re-opens SFTP; this transport runs no command.
    session.set_capabilities_for_tests(SessionCapabilities {
        exec: false,
        ..SessionCapabilities::ASSUMED
    });

    *session.conn.status.lock().unwrap() = ConnectionStatus::Disconnected;
    let claim = session.begin_reconnect().expect("claim");
    claim
        .succeed(
            Box::new(UnusedTransport),
            Box::new(DefaultOutputRedactor::new()),
            false,
            None,
        )
        .await;
    let (new_tx, new_rx) = tokio::sync::watch::channel(None);
    spawn_connection_watch(id, &session, new_rx, emitter.clone(), &test_scope());

    old_tx
        .send(Some(ssh_manager_core::ssh::ConnectionLoss { reason: None }))
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(status_events(&emitter).is_empty());
    assert_eq!(
        *session.conn.status.lock().unwrap(),
        ConnectionStatus::Connected
    );

    new_tx
        .send(Some(ssh_manager_core::ssh::ConnectionLoss { reason: None }))
        .unwrap();
    wait_for_status_events(&emitter, 1).await;
    assert_eq!(status_events(&emitter).len(), 1);
    assert_eq!(
        *session.conn.status.lock().unwrap(),
        ConnectionStatus::Disconnected
    );
}

#[test]
fn test_insert_get_remove_round_trip() {
    let manager = SessionManager::new();
    let id = Uuid::new_v4();
    let server_id = ServerId::new();
    manager.insert(id, Arc::new(dummy_session(server_id)));

    assert!(manager.get(id).is_some());
    assert_eq!(manager.get(id).unwrap().server_id, server_id);

    let removed = manager.remove(id);
    assert!(removed.is_some());
    assert!(manager.get(id).is_none());
}

#[test]
fn test_snapshot_reports_status_and_pending_action_per_session() {
    let manager = SessionManager::new();
    let id_a = Uuid::new_v4();
    let id_b = Uuid::new_v4();
    let server_a = ServerId::new();
    let server_b = ServerId::new();

    let session_a = dummy_session(server_a);
    // Simuliert eine wartende Confirm-Bestätigung (Spec 0017, Abschnitt
    // 5), wie sie `orchestration::handle_action_proposed` setzt.
    *session_a.conn.pending_action.lock().unwrap() = Some(Uuid::new_v4());
    manager.insert(id_a, Arc::new(session_a));

    let session_b = dummy_session(server_b);
    *session_b.conn.status.lock().unwrap() = ConnectionStatus::Disconnected;
    manager.insert(id_b, Arc::new(session_b));

    let snapshot = manager.snapshot();
    assert_eq!(snapshot.len(), 2);

    let entry_a = snapshot.iter().find(|e| e.session_id == id_a).unwrap();
    assert_eq!(entry_a.server_id, server_a);
    assert_eq!(entry_a.status, ConnectionStatus::Connected);
    assert!(
        entry_a.has_pending_action,
        "Session mit wartender Confirm-Entscheidung muss has_pending_action=true melden"
    );

    let entry_b = snapshot.iter().find(|e| e.session_id == id_b).unwrap();
    assert_eq!(entry_b.status, ConnectionStatus::Disconnected);
    assert!(!entry_b.has_pending_action);
}

#[test]
fn test_snapshot_includes_pending_host_key_connections_as_awaiting() {
    let manager = SessionManager::new();
    let pending_id = Uuid::new_v4();
    let server_id = ServerId::new();
    manager.register_pending_connection(pending_id, server_id);

    let snapshot = manager.snapshot();
    assert_eq!(snapshot.len(), 1);
    assert_eq!(snapshot[0].session_id, pending_id);
    assert_eq!(snapshot[0].server_id, server_id);
    assert_eq!(snapshot[0].status, ConnectionStatus::AwaitingHostKey);
    assert!(!snapshot[0].has_pending_action);

    manager.clear_pending_connection(pending_id);
    assert!(manager.snapshot().is_empty());
}

#[test]
fn test_session_count_watch_follows_insert_and_remove() {
    let manager = SessionManager::new();
    let rx = manager.subscribe_count();
    assert_eq!(*rx.borrow(), 0);
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    manager.insert(a, Arc::new(dummy_session(ServerId(Uuid::new_v4()))));
    manager.insert(b, Arc::new(dummy_session(ServerId(Uuid::new_v4()))));
    assert_eq!(*rx.borrow(), 2);
    manager.remove(a);
    assert_eq!(*rx.borrow(), 1);
    manager.remove(a);
    manager.remove(b);
    assert_eq!(*rx.borrow(), 0);
}

#[test]
fn test_snapshot_combines_real_sessions_and_pending_connections() {
    let manager = SessionManager::new();
    let connected_id = Uuid::new_v4();
    manager.insert(connected_id, Arc::new(dummy_session(ServerId::new())));

    let pending_id = Uuid::new_v4();
    manager.register_pending_connection(pending_id, ServerId::new());

    let snapshot = manager.snapshot();
    assert_eq!(snapshot.len(), 2);
    assert!(snapshot
        .iter()
        .any(|e| e.session_id == connected_id && e.status == ConnectionStatus::Connected));
    assert!(snapshot
        .iter()
        .any(|e| e.session_id == pending_id && e.status == ConnectionStatus::AwaitingHostKey));
}

// --- Spec 0040, Abschnitt 7: is_chat_session_active ---------------------

/// Spec 0088, T15 (A3.2): Die EINE Stelle, die einen leeren normalen
/// SFTP-Kanal in einen Fehler umwandelt, tut das an einer frischen
/// Sitzung auch tatsächlich — statt zu panicken.
///
/// Frisch heisst hier: `ensure_sftp_open` lief nie. Genau dieser Zustand
/// stand vorher hinter sechs
/// `expect("ensure_sftp_open lief erfolgreich durch")` in
/// `orchestration::remote_files`.
#[tokio::test]
async fn test_sftp_or_err_reports_an_error_on_a_session_whose_channel_was_never_opened() {
    let session = dummy_session(ServerId::new());
    let mut guard = session.lock_sftp().await;
    assert!(!guard.is_open(), "frische Sitzung: Kanal ist zu");

    let err = guard
        .sftp_or_err()
        .err()
        .expect("ein nicht geöffneter Kanal muss ein Fehler sein, kein Erfolg");
    assert_eq!(err.code(), "SSH_CHANNEL_ERROR");
    assert!(
        guard.sftp().is_none(),
        "und `sftp()` meldet weiterhin schlicht None"
    );
}

#[tokio::test]
async fn test_is_chat_session_active_true_for_a_live_session_bound_to_it() {
    let manager = SessionManager::new();
    let chat_session_id = Uuid::new_v4();
    let mut session = dummy_session(ServerId::new());
    session.set_chat_session_id_for_tests(AsyncMutex::new(Some(chat_session_id)));
    manager.insert(Uuid::new_v4(), Arc::new(session));

    assert!(manager.is_chat_session_active(chat_session_id).await);
}

#[tokio::test]
async fn test_is_chat_session_active_false_for_an_unrelated_chat_session_id() {
    let manager = SessionManager::new();
    let mut session = dummy_session(ServerId::new());
    session.set_chat_session_id_for_tests(AsyncMutex::new(Some(Uuid::new_v4())));
    manager.insert(Uuid::new_v4(), Arc::new(session));

    assert!(!manager.is_chat_session_active(Uuid::new_v4()).await);
}

#[tokio::test]
async fn test_is_chat_session_active_false_when_no_live_session_has_a_chat_session_id() {
    let manager = SessionManager::new();
    manager.insert(Uuid::new_v4(), Arc::new(dummy_session(ServerId::new())));

    assert!(!manager.is_chat_session_active(Uuid::new_v4()).await);
}

// Issue #242: Claim-Logik (Resume vs. Löschen).
#[tokio::test]
async fn delete_is_refused_while_a_resume_holds_the_claim() {
    let manager = SessionManager::new();
    let id = Uuid::new_v4();
    let _resume = manager.claim_chat_session_for_resume(id).unwrap();
    assert!(matches!(
        manager.claim_chat_session_for_delete(id).await,
        Err(ChatSessionClaimError::InUse)
    ));
}

#[tokio::test]
async fn delete_is_allowed_again_after_a_failed_resume_drops_the_claim() {
    let manager = SessionManager::new();
    let id = Uuid::new_v4();
    let resume = manager.claim_chat_session_for_resume(id).unwrap();
    drop(resume); // Fehlerpfad: Guard fällt
    assert!(manager.claim_chat_session_for_delete(id).await.is_ok());
}

#[tokio::test]
async fn delete_of_unused_chat_session_is_allowed_and_releases_afterwards() {
    let manager = SessionManager::new();
    let id = Uuid::new_v4();
    let delete = manager.claim_chat_session_for_delete(id).await.unwrap();
    // Läuft das Löschen, scheitert ein Resume und ein zweites Löschen.
    assert!(matches!(
        manager.claim_chat_session_for_resume(id),
        Err(ChatSessionClaimError::BeingDeleted)
    ));
    assert!(matches!(
        manager.claim_chat_session_for_delete(id).await,
        Err(ChatSessionClaimError::BeingDeleted)
    ));
    drop(delete);
    assert!(manager.claim_chat_session_for_resume(id).is_ok());
}

#[tokio::test]
async fn claims_are_per_chat_session() {
    let manager = SessionManager::new();
    let _resume = manager
        .claim_chat_session_for_resume(Uuid::new_v4())
        .unwrap();
    assert!(manager
        .claim_chat_session_for_delete(Uuid::new_v4())
        .await
        .is_ok());
}

/// Issue #878: `server_ids` returns each server once, sorted, even with two
/// open sessions on it, and includes servers whose connection is only waiting
/// on a host-key decision (alone or next to an open session).
#[test]
fn test_server_ids_are_sorted_deduplicated_and_include_pending_connections() {
    let manager = SessionManager::new();
    let a = ServerId::new();
    let b = ServerId::new();
    let pending_only = ServerId::new();
    for server in [a, a, b] {
        manager.insert(Uuid::new_v4(), Arc::new(dummy_session(server)));
    }
    manager.register_pending_connection(Uuid::new_v4(), pending_only);
    manager.register_pending_connection(Uuid::new_v4(), a);
    let mut expected = vec![a, b, pending_only];
    expected.sort_by_key(|id| id.0);
    assert_eq!(manager.server_ids(), expected);
    assert!(SessionManager::new().server_ids().is_empty());
}

/// Issue #989: the production `rebuild_redactors_for_open_sessions`, run on a
/// real `AppState`, rebuilds the redactor of each server with an open session
/// (once per server, one `known_secrets` call per session) and of no other;
/// the rebuilt redactor masks the extension's literal secret. With no open
/// session it does nothing.
#[tokio::test]
async fn test_ext_rebuild_redactors_for_open_sessions_touches_open_servers_only() {
    use crate::session_extension::{ServerScope, SessionExtension};
    use crate::test_support::InMemoryCredentialStore;
    use secrecy::SecretString;
    use ssh_manager_core::ssh::{HostKeyDecision, HostKeyStore};

    struct Recording(StdMutex<Vec<ServerId>>);
    impl SessionExtension for Recording {
        fn known_secrets(&self, scope: &ServerScope) -> Vec<SecretString> {
            self.0.lock().unwrap().push(scope.server_id);
            vec![SecretString::from("ext-secret-42".to_string())]
        }
    }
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

    let dir = tempfile::tempdir().unwrap();
    let db = persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("main.db"))
        .await
        .unwrap();
    let data_changes = db.data_changes();
    let ext = Arc::new(Recording(StdMutex::new(Vec::new())));
    let state = crate::state::AppState {
        sessions: SessionManager::new(),
        session_extension: Some(ext.clone()),
        root_key_fingerprint: [0; 32],
        ai_provider_store: Arc::new(db.ai_provider_store()),
        backup_store: db.backup_store(),
        policy_store: db.policy_store(),
        prompt_history_store: db.prompt_history_store(),
        chat_session_store: db.chat_session_store(),
        profile_store: Arc::new(db),
        credential_store: Arc::new(InMemoryCredentialStore::new()),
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
        pending_ssh_config_import: StdMutex::new(None),
        outgoing_transform: None,
        chat_content: Default::default(),
        title_attempts: Default::default(),
        ai_usage_observers: Default::default(),
        activity: Default::default(),
        ai_provider_decorators: Default::default(),
        ai_provider_kinds: Default::default(),
    };

    // No open session: a no-op, the extension is not asked.
    crate::ext::rebuild_redactors_for_open_sessions(&state).await;
    assert!(ext.0.lock().unwrap().is_empty());

    let a = ServerId::new();
    let b = ServerId::new();
    let closed = ServerId::new();
    let (id_a1, id_a2, id_b) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    state.sessions.insert(id_a1, Arc::new(dummy_session(a)));
    state.sessions.insert(id_a2, Arc::new(dummy_session(a)));
    state.sessions.insert(id_b, Arc::new(dummy_session(b)));
    let text = "key=ext-secret-42";
    for id in [id_a1, id_a2, id_b] {
        assert_eq!(
            state.sessions.get(id).unwrap().redactor.redact_text(text),
            text
        );
    }

    crate::ext::rebuild_redactors_for_open_sessions(&state).await;

    let mut seen = ext.0.lock().unwrap().clone();
    seen.sort_by_key(|id| id.0);
    let mut expected = vec![a, a, b];
    expected.sort_by_key(|id| id.0);
    assert_eq!(seen, expected);
    assert!(!seen.contains(&closed));
    for id in [id_a1, id_a2, id_b] {
        assert!(!state
            .sessions
            .get(id)
            .unwrap()
            .redactor
            .redact_text(text)
            .contains("ext-secret-42"));
    }
}

// --- Issue #843: lookup failures never weaken masking ------------------

mod lookup_failures {
    use super::*;
    use crate::session_extension::{
        rebuild_redactors_for_sessions, redactor_with_secrets_checked, scope_lookup, ServerScope,
        SessionExtension,
    };
    use crate::test_support::{log_capture, InMemoryCredentialStore, InMemoryProfileStore};
    use chrono::Utc;
    use secrecy::SecretString;
    use ssh_manager_core::profiles::{Group, GroupId};
    use std::sync::atomic::Ordering::SeqCst;

    /// Server secret for everyone, group secret only when the scope has the
    /// group.
    struct Ext {
        group: GroupId,
    }
    impl SessionExtension for Ext {
        fn known_secrets(&self, scope: &ServerScope) -> Vec<SecretString> {
            let mut out = vec![SecretString::from("server-secret-111".to_string())];
            if scope.group_chain.contains(&self.group) {
                out.push(SecretString::from("group-secret-222".to_string()));
            }
            out
        }
    }

    fn group() -> Group {
        let now = Utc::now();
        Group {
            id: GroupId::new(),
            name: "g".to_string(),
            parent_id: None,
            notes: String::new(),
            created_at: now,
            updated_at: now,
        }
    }

    const TEXT: &str = "s=server-secret-111 g=group-secret-222";

    #[tokio::test]
    async fn test_get_server_failure_keeps_server_secret_masked_and_flags_incomplete() {
        let g = group();
        let srv = ServerBuilder::new()
            .name("web")
            .group_id(Some(g.id))
            .build();
        let store = InMemoryProfileStore::new()
            .with_group(g.clone())
            .with_server(srv.clone());
        store.fail_get_server.store(true, SeqCst);
        let ext = Ext { group: g.id };

        let lookup = scope_lookup(&store, srv.id, None).await;
        assert!(lookup.incomplete);
        let scope = lookup.scope.expect("a scope with the server id");
        assert_eq!(scope.server_id, srv.id);
        let secrets = ext.known_secrets(&scope);
        let (redactor, compiled) = redactor_with_secrets_checked(None, &secrets);
        assert!(compiled);
        let masked = redactor.redact_text(TEXT);
        assert!(!masked.contains("server-secret-111"), "{masked}");
    }

    #[tokio::test]
    async fn test_server_not_found_is_complete_without_scope() {
        let store = InMemoryProfileStore::new();
        let lookup = scope_lookup(&store, ServerId::new(), None).await;
        assert!(lookup.scope.is_none());
        assert!(!lookup.incomplete);
    }

    /// Issue #1719: unreadable local tags are an incomplete lookup with only
    /// the server id, not "no tags".
    #[tokio::test]
    async fn test_unreadable_local_tags_flag_incomplete() {
        let store = InMemoryProfileStore::new();
        let id = crate::dto::LOCAL_SERVER_ID;
        let lookup =
            scope_lookup(&store, id, crate::session_extension::LocalTags::Unreadable).await;
        assert!(lookup.incomplete);
        let scope = lookup.scope.expect("scope with the server id");
        assert_eq!(scope.server_id, id);
        assert!(scope.tags.is_empty());

        let readable = scope_lookup(&store, id, Some(vec!["dev".to_string()])).await;
        assert!(!readable.incomplete);
        assert_eq!(readable.scope.unwrap().tags, vec!["dev".to_string()]);
    }

    #[tokio::test]
    async fn test_group_chain_failure_flags_incomplete_and_keeps_server_secret() {
        let g = group();
        let srv = ServerBuilder::new()
            .name("web")
            .group_id(Some(g.id))
            .build();
        let store = InMemoryProfileStore::new()
            .with_group(g.clone())
            .with_server(srv.clone());
        store.fail_get_group.store(true, SeqCst);
        let ext = Ext { group: g.id };

        let lookup = scope_lookup(&store, srv.id, None).await;
        assert!(lookup.incomplete);
        let secrets = ext.known_secrets(&lookup.scope.unwrap());
        let (redactor, _) = redactor_with_secrets_checked(None, &secrets);
        assert!(!redactor.redact_text(TEXT).contains("server-secret-111"));
    }

    /// Counter-check: healthy store, complete scope.
    #[tokio::test]
    async fn test_healthy_lookup_is_complete() {
        let g = group();
        let srv = ServerBuilder::new()
            .name("web")
            .group_id(Some(g.id))
            .build();
        let store = InMemoryProfileStore::new()
            .with_group(g.clone())
            .with_server(srv.clone());
        let lookup = scope_lookup(&store, srv.id, None).await;
        assert!(!lookup.incomplete);
        assert_eq!(lookup.scope.unwrap().group_chain, vec![g.id]);
    }

    #[tokio::test]
    async fn test_rebuild_with_failing_get_server_keeps_group_secret_and_flags_session() {
        let g = group();
        let srv = ServerBuilder::new()
            .name("web")
            .group_id(Some(g.id))
            .build();
        let store = InMemoryProfileStore::new()
            .with_group(g.clone())
            .with_server(srv.clone());
        let credentials = Arc::new(InMemoryCredentialStore::new());
        let ext = Ext { group: g.id };
        let manager = SessionManager::new();
        let id = Uuid::new_v4();
        manager.insert(id, Arc::new(dummy_session(srv.id)));
        let session = manager.get(id).unwrap();

        // Healthy rebuild: both masked, no notice.
        rebuild_redactors_for_sessions(&manager, &store, credentials.clone(), Some(&ext), srv.id)
            .await;
        assert!(!session
            .safety
            .redaction_incomplete_notice_pending
            .load(SeqCst));
        assert_eq!(
            session.redactor.redact_text(TEXT),
            "s=[REDACTED] g=[REDACTED]"
        );

        // Failing store: the group secret stays masked, the session is flagged.
        store.fail_get_server.store(true, SeqCst);
        rebuild_redactors_for_sessions(&manager, &store, credentials.clone(), Some(&ext), srv.id)
            .await;
        assert_eq!(
            session.redactor.redact_text(TEXT),
            "s=[REDACTED] g=[REDACTED]"
        );
        assert!(session
            .safety
            .redaction_incomplete_notice_pending
            .load(SeqCst));
    }

    /// Issue #2105: a missing row of a non-local server (deleted during the
    /// session) is an incomplete scope; known secrets and the session's sudo
    /// password stay masked. The local pseudo-server stays complete.
    #[tokio::test]
    async fn test_rebuild_with_missing_server_row_flags_session_and_keeps_secrets() {
        let g = group();
        let store = InMemoryProfileStore::new().with_group(g.clone());
        let credentials = Arc::new(InMemoryCredentialStore::new());
        let ext = Ext { group: g.id };
        let manager = SessionManager::new();
        let id = Uuid::new_v4();
        let mut dummy = dummy_session(ServerId::new());
        dummy.set_sudo_password_for_tests(Some(secrecy::SecretString::from(
            "sudo-pw-2105".to_string(),
        )));
        let server_id = dummy.server_id;
        manager.insert(id, Arc::new(dummy));
        let session = manager.get(id).unwrap();
        // The sudo password is deliberately not seeded as a literal: only
        // `keep_session_sudo` can keep it masked after the rebuild.
        session
            .redactor
            .add_secret_values(&[secrecy::SecretString::from("group-secret-222".to_string())]);

        rebuild_redactors_for_sessions(
            &manager,
            &store,
            credentials.clone(),
            Some(&ext),
            server_id,
        )
        .await;
        assert!(session.safety.redaction_incomplete.load(SeqCst));
        assert!(session
            .safety
            .redaction_incomplete_notice_pending
            .load(SeqCst));
        let out = session
            .redactor
            .redact_text("s=server-secret-111 g=group-secret-222 p=sudo-pw-2105");
        assert!(!out.contains("server-secret-111"), "{out}");
        assert!(!out.contains("group-secret-222"), "{out}");
        assert!(!out.contains("sudo-pw-2105"), "{out}");
    }

    /// Issue #2105: with the row gone, a stored sudo password that differs
    /// from the session's current one does not replace it: both stay masked.
    #[tokio::test]
    async fn test_rebuild_with_missing_server_row_masks_stored_and_session_sudo() {
        let store = InMemoryProfileStore::new();
        let manager = SessionManager::new();
        let id = Uuid::new_v4();
        let mut dummy = dummy_session(ServerId::new());
        dummy.set_sudo_password_for_tests(Some(secrecy::SecretString::from(
            "session-sudo-2105".to_string(),
        )));
        let server_id = dummy.server_id;
        let credentials = Arc::new(InMemoryCredentialStore::new().with_secret(
            &crate::server_credentials::sudo_password_credential_ref(server_id),
            "stored-sudo-2105",
        ));
        manager.insert(id, Arc::new(dummy));
        let session = manager.get(id).unwrap();

        rebuild_redactors_for_sessions(&manager, &store, credentials, None, server_id).await;
        let out = session
            .redactor
            .redact_text("a=stored-sudo-2105 b=session-sudo-2105");
        assert!(!out.contains("stored-sudo-2105"), "{out}");
        assert!(!out.contains("session-sudo-2105"), "{out}");
    }

    /// Issue #2105: a stored sudo password that contains the session's
    /// (shorter) one is still masked whole, not split by the shorter match.
    #[tokio::test]
    async fn test_rebuild_with_missing_server_row_masks_stored_sudo_containing_session_sudo() {
        let store = InMemoryProfileStore::new();
        let manager = SessionManager::new();
        let id = Uuid::new_v4();
        let mut dummy = dummy_session(ServerId::new());
        dummy.set_sudo_password_for_tests(Some(secrecy::SecretString::from("pw2105".to_string())));
        let server_id = dummy.server_id;
        let credentials = Arc::new(InMemoryCredentialStore::new().with_secret(
            &crate::server_credentials::sudo_password_credential_ref(server_id),
            "lead gh pw2105 ef tail",
        ));
        manager.insert(id, Arc::new(dummy));
        let session = manager.get(id).unwrap();

        rebuild_redactors_for_sessions(&manager, &store, credentials, None, server_id).await;
        let out = session
            .redactor
            .redact_text("a=lead gh pw2105 ef tail b=pw2105");
        assert!(!out.contains("ef tail"), "{out}");
        assert!(!out.contains("pw2105"), "{out}");
    }

    #[tokio::test]
    async fn test_rebuild_for_local_pseudo_server_stays_complete() {
        let g = group();
        let store = InMemoryProfileStore::new().with_group(g.clone());
        let credentials = Arc::new(InMemoryCredentialStore::new());
        let ext = Ext { group: g.id };
        let manager = SessionManager::new();
        let id = Uuid::new_v4();
        manager.insert(id, Arc::new(dummy_session(crate::dto::LOCAL_SERVER_ID)));
        let session = manager.get(id).unwrap();
        rebuild_redactors_for_sessions(
            &manager,
            &store,
            credentials.clone(),
            Some(&ext),
            crate::dto::LOCAL_SERVER_ID,
        )
        .await;
        assert!(!session.safety.redaction_incomplete.load(SeqCst));
    }

    /// Issue #1533: an incomplete reconnect raises the live flag; a complete
    /// one never lowers it (the literal set is kept).
    #[test]
    fn test_reconnect_redactor_sets_live_flag_and_complete_does_not_clear() {
        let session = dummy_session(ServerId::new());
        let incomplete = |inc| crate::session_extension::ScopeLookup {
            scope: None,
            incomplete: inc,
        };
        let sudo = (None, true);
        let reconnect = |inc| {
            let (r, flag) = crate::session_extension::redactor_for_reconnect(
                &session,
                &sudo,
                &incomplete(inc),
                &[],
                false,
            );
            crate::session::apply_reconnect_redactor(&session, r, flag, || {});
        };
        reconnect(false);
        assert!(!session.safety.redaction_incomplete.load(SeqCst));
        reconnect(true);
        assert!(session.safety.redaction_incomplete.load(SeqCst));
        assert!(session
            .safety
            .redaction_incomplete_notice_pending
            .load(SeqCst));
        reconnect(false);
        assert!(session.safety.redaction_incomplete.load(SeqCst));
    }

    /// A literal the regex size limit rejects flags the session and is not
    /// logged; the session's byte-wise literal set still masks it.
    #[test]
    fn test_oversized_literal_is_flagged_masked_bytewise_and_not_logged() {
        log_capture::start_recording();
        let value = format!("{}-oversized-marker", "x".repeat(1_100_000));
        let secret = SecretString::from(value.clone());
        let (_redactor, compiled) =
            redactor_with_secrets_checked(None, std::slice::from_ref(&secret));
        assert!(!compiled, "the default regex limit rejects this literal");
        let log = log_capture::recorded_text();
        assert!(log.contains("could not be compiled"), "{log}");
        assert!(!log.contains("oversized-marker"), "value logged");

        let swappable = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()));
        swappable.add_secret_values(&[secret]);
        let masked = swappable.redact_text(&format!("a {value} b"));
        assert!(!masked.contains("oversized-marker"), "not masked bytewise");
    }
}

/// A live session scope for the spawn helpers under test.
fn test_scope() -> crate::tasks::TaskScope {
    crate::tasks::TaskSupervisor::new().session_scope(Uuid::new_v4())
}

/// Issue #922: one title attempt per chat session id; the entry is gone
/// after `forget` (called when the chat session is deleted), so a new
/// session with that id could claim again and the set does not keep growing.
#[test]
fn test_title_attempt_is_claimed_once_and_forgotten_on_delete() {
    let attempts = TitleAttempts::default();
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    assert!(attempts.claim(a));
    assert!(!attempts.claim(a));
    assert!(attempts.claim(b));
    attempts.forget(a);
    assert_eq!(attempts.len(), 1);
    assert!(attempts.claim(a));
}

/// Issue #784: the terminal actor holds the wake lock while there is
/// input/output, releases it after the idle timeout, and releases it when
/// the shell ends. Uses an injected controller and paused tokio time.
mod terminal_wake_lock {
    use super::*;
    use crate::background_keepalive::{ForegroundService, IdleActivity, KeepAliveController};
    use std::sync::Mutex as StdMutex;
    use std::time::Duration;

    #[derive(Default)]
    struct Rec(StdMutex<Vec<String>>);
    impl ForegroundService for Rec {
        fn start(&self, n: usize) -> Result<(), String> {
            self.0.lock().unwrap().push(format!("start {n}"));
            Ok(())
        }
        fn update(&self, n: usize) -> Result<(), String> {
            self.0.lock().unwrap().push(format!("update {n}"));
            Ok(())
        }
        fn stop(&self) -> Result<(), String> {
            self.0.lock().unwrap().push("stop".into());
            Ok(())
        }
        fn set_wake_lock(&self, held: bool) -> Result<(), String> {
            self.0.lock().unwrap().push(format!("wake {held}"));
            Ok(())
        }
    }

    struct ChannelShell {
        rx: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    }
    #[async_trait::async_trait]
    impl InteractiveShell for ChannelShell {
        async fn write(&mut self, _: &[u8]) -> Result<(), SshError> {
            Ok(())
        }
        async fn read(&mut self) -> Result<Vec<u8>, SshError> {
            // A closed channel yields an empty chunk, i.e. EOF.
            Ok(self.rx.recv().await.unwrap_or_default())
        }
        async fn resize(&mut self, _: ssh_manager_core::ssh::PtySize) -> Result<(), SshError> {
            Ok(())
        }
    }

    fn wakes(rec: &Rec) -> Vec<String> {
        rec.0
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.starts_with("wake"))
            .cloned()
            .collect()
    }

    async fn settle(rec: &Rec, want: &[&str]) {
        for _ in 0..1000 {
            if wakes(rec) == want {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("wake log {:?}, wanted {want:?}", wakes(rec));
    }

    #[tokio::test(start_paused = true)]
    async fn actor_holds_lock_on_activity_releases_on_idle_and_on_close() {
        let rec = Arc::new(Rec::default());
        let controller = KeepAliveController::new(rec.clone());
        controller.on_session_count(1);
        let (out_tx, out_rx) = tokio::sync::mpsc::unbounded_channel();
        let (cmd_tx, cmd_rx) = mpsc::channel(8);
        let session = Arc::new(dummy_session(ServerId::new()));
        let scope = test_scope();
        spawn_terminal_actor_with_idle(
            Uuid::new_v4(),
            Arc::clone(&session),
            OpenedOn::capture(&session),
            Box::new(ChannelShell { rx: out_rx }),
            cmd_rx,
            Arc::new(crate::events::TestEmitter::default()),
            &scope,
            IdleActivity::with_controller(Some(controller), Duration::from_secs(60)),
        );

        // No activity yet: no lock.
        settle(&rec, &[]).await;

        // Output acquires it; it stays held before the timeout.
        out_tx.send(b"x".to_vec()).unwrap();
        settle(&rec, &["wake true"]).await;
        tokio::time::advance(Duration::from_secs(59)).await;
        settle(&rec, &["wake true"]).await;

        // Idle timeout releases it.
        tokio::time::advance(Duration::from_secs(2)).await;
        settle(&rec, &["wake true", "wake false"]).await;

        // Input re-acquires it.
        cmd_tx
            .send(TerminalCommand::Write(b"ls\n".to_vec()))
            .await
            .unwrap();
        settle(&rec, &["wake true", "wake false", "wake true"]).await;

        // Shell end (EOF) releases it again.
        drop(out_tx);
        settle(
            &rec,
            &["wake true", "wake false", "wake true", "wake false"],
        )
        .await;
    }
}

struct IncExt(std::sync::atomic::AtomicBool);
impl crate::session_extension::SessionExtension for IncExt {
    fn known_secrets(
        &self,
        _scope: &crate::session_extension::ServerScope,
    ) -> Vec<secrecy::SecretString> {
        vec![secrecy::SecretString::from("ext-secret-4711".to_string())]
    }
    fn known_secrets_incomplete(&self, _scope: &crate::session_extension::ServerScope) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Issue #1647: the extension's incomplete signal raises the flag on rebuild
/// and a later `false` clears it; the secret stays masked throughout.
#[tokio::test]
async fn test_rebuild_with_incomplete_extension_raises_then_clears_flag_and_keeps_secret_masked() {
    let srv = ServerBuilder::new().name("web").build();
    let store = crate::test_support::InMemoryProfileStore::new().with_server(srv.clone());
    let credentials = Arc::new(crate::test_support::InMemoryCredentialStore::new());
    let manager = crate::session::SessionManager::new();
    let id = Uuid::new_v4();
    manager.insert(id, Arc::new(dummy_session(srv.id)));
    let session = manager.get(id).unwrap();
    let ext = IncExt(std::sync::atomic::AtomicBool::new(true));
    let rebuild = || {
        crate::session_extension::rebuild_redactors_for_sessions(
            &manager,
            &store,
            credentials.clone(),
            Some(&ext),
            srv.id,
        )
    };

    rebuild().await;
    assert!(session
        .safety
        .redaction_incomplete
        .load(std::sync::atomic::Ordering::SeqCst));
    assert!(session
        .safety
        .redaction_incomplete_notice_pending
        .load(std::sync::atomic::Ordering::SeqCst));
    assert!(!session
        .redactor
        .redact_text("ext-secret-4711")
        .contains("ext-secret-4711"));

    ext.0.store(false, std::sync::atomic::Ordering::SeqCst);
    rebuild().await;
    assert!(!session
        .safety
        .redaction_incomplete
        .load(std::sync::atomic::Ordering::SeqCst));
    assert!(!session
        .redactor
        .redact_text("ext-secret-4711")
        .contains("ext-secret-4711"));
}

/// Issue #1666: a shell that ends at once on a live connection is "no shell
/// on this server", not a lost connection.
mod shell_ends_at_once {
    use super::*;
    use std::time::Duration;

    /// The second field is dropped with the shell, i.e. when the actor ends.
    struct ChannelShell(
        tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
        #[allow(dead_code)] Option<tokio::sync::oneshot::Sender<()>>,
    );
    #[async_trait::async_trait]
    impl InteractiveShell for ChannelShell {
        async fn write(&mut self, _: &[u8]) -> Result<(), SshError> {
            Ok(())
        }
        async fn read(&mut self) -> Result<Vec<u8>, SshError> {
            Ok(self.0.recv().await.unwrap_or_default())
        }
        async fn resize(&mut self, _: ssh_manager_core::ssh::PtySize) -> Result<(), SshError> {
            Ok(())
        }
    }

    struct Rig {
        session: Arc<Session>,
        out: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
        input: mpsc::Sender<TerminalCommand>,
        emitter: Arc<crate::events::TestEmitter>,
        /// Resolves once the actor has ended and dropped its shell.
        ended: tokio::sync::oneshot::Receiver<()>,
    }

    fn rig(loss: Option<ssh_manager_core::ssh::ConnectionLossWatch>) -> Rig {
        let session = Arc::new(dummy_session(ServerId::new()));
        session.set_loss_watch_for_tests(loss);
        let (out, rx) = tokio::sync::mpsc::unbounded_channel();
        let (input, cmd_rx) = mpsc::channel(8);
        let emitter = Arc::new(crate::events::TestEmitter::default());
        let (ended_tx, ended) = tokio::sync::oneshot::channel();
        *session.conn.terminal.lock().unwrap() = Some(input.clone());
        spawn_terminal_actor(
            Uuid::new_v4(),
            Arc::clone(&session),
            OpenedOn::capture(&session),
            Box::new(ChannelShell(rx, Some(ended_tx))),
            cmd_rx,
            emitter.clone(),
            &test_scope(),
        );
        Rig {
            session,
            out,
            input,
            emitter,
            ended,
        }
    }

    async fn settle(session: &Session, done: impl Fn(&Session) -> bool) {
        for _ in 0..1000 {
            if done(session) {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("state not reached");
    }

    fn status_events(emitter: &crate::events::TestEmitter) -> usize {
        emitter
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|(name, _)| name == "connection-status-changed")
            .count()
    }

    #[tokio::test(start_paused = true)]
    async fn test_shell_ending_within_5s_without_input_is_not_a_connection_loss() {
        let rig = rig(None);
        let changes = rig.session.capabilities.subscribe();
        let _ = rig.out.send(b"This service allows sftp only\n".to_vec());
        drop(rig.out);
        settle(&rig.session, |s| {
            s.capabilities().shell == ShellCapability::Unavailable
        })
        .await;
        assert!(changes.has_changed().unwrap());
        assert_eq!(
            *rig.session.conn.status.lock().unwrap(),
            ConnectionStatus::Connected
        );
        assert_eq!(status_events(&rig.emitter), 0);
        assert!(rig.session.conn.terminal.lock().unwrap().is_none());
    }

    /// A transport of a reconnect whose shell opens; records that it was asked.
    struct ShellTransport {
        opened: Arc<std::sync::atomic::AtomicBool>,
        // Keeps the shell's output channel open.
        _out: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
        rx: Option<tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>>,
    }
    #[async_trait::async_trait]
    impl SshTransport for ShellTransport {
        async fn execute(&mut self, _: &str) -> Result<CommandOutput, SshError> {
            Ok(CommandOutput {
                stdout: Vec::new(),
                stderr: Vec::new(),
                exit_code: Some(0),
                truncated: false,
            })
        }
        async fn open_shell(
            &mut self,
            _: ssh_manager_core::ssh::PtySize,
        ) -> Result<Box<dyn InteractiveShell>, SshError> {
            self.opened.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(Box::new(ChannelShell(
                self.rx.take().expect("one shell"),
                None,
            )))
        }
        async fn open_sftp(
            &mut self,
        ) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
            Err(SshError::ChannelError("no sftp".into()))
        }
        async fn open_sftp_via_exec(
            &mut self,
            _: &str,
        ) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
            Err(SshError::ChannelError("no sftp".into()))
        }
        async fn disconnect(&mut self) -> Result<(), SshError> {
            Ok(())
        }
    }

    /// Issue #1834: the "ends at once" verdict is a guess; after a reconnect
    /// the next terminal reaches the new transport again.
    #[tokio::test(start_paused = true)]
    async fn test_reconnect_after_an_early_end_lets_the_next_shell_open() {
        let rig = rig(None);
        drop(rig.out);
        settle(&rig.session, |s| {
            s.capabilities().shell == ShellCapability::Unavailable
        })
        .await;
        let size = ssh_manager_core::ssh::PtySize { cols: 80, rows: 24 };
        assert!(matches!(
            rig.session.open_shell_on(size).await,
            Err(SshError::ShellUnavailable(_))
        ));

        let opened = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (out, rx) = tokio::sync::mpsc::unbounded_channel();
        *rig.session.conn.status.lock().unwrap() = ConnectionStatus::Disconnected;
        let claim = rig.session.begin_reconnect().expect("claim");
        claim
            .succeed(
                Box::new(ShellTransport {
                    opened: opened.clone(),
                    _out: out,
                    rx: Some(rx),
                }),
                Box::new(DefaultOutputRedactor::new()),
                false,
                None,
            )
            .await;

        assert_eq!(rig.session.capabilities().shell, ShellCapability::Unknown);
        assert!(rig.session.open_shell_on(size).await.is_ok());
        assert!(opened.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(rig.session.capabilities().shell, ShellCapability::Available);
    }

    /// Issue #2130: a shell that ends because a reconnect replaced its
    /// connection is not "no shell on this server" for the new connection.
    #[tokio::test(start_paused = true)]
    async fn test_shell_ended_by_a_reconnect_does_not_mark_the_new_connection() {
        let rig = rig(None);
        let opened = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (out, rx) = tokio::sync::mpsc::unbounded_channel();
        *rig.session.conn.status.lock().unwrap() = ConnectionStatus::Disconnected;
        let claim = rig.session.begin_reconnect().expect("claim");
        claim
            .succeed(
                Box::new(ShellTransport {
                    opened: opened.clone(),
                    _out: out,
                    rx: Some(rx),
                }),
                Box::new(DefaultOutputRedactor::new()),
                false,
                None,
            )
            .await;
        // The old shell is dropped by the reconnect and hits EOF.
        drop(rig.out);
        let _ = rig.ended.await;
        // The healthy new connection stays up and silent.
        assert_eq!(
            *rig.session.conn.status.lock().unwrap(),
            ConnectionStatus::Connected
        );
        assert_eq!(status_events(&rig.emitter), 0);
        assert_eq!(rig.session.capabilities().shell, ShellCapability::Unknown);
        let size = ssh_manager_core::ssh::PtySize { cols: 80, rows: 24 };
        assert!(rig.session.open_shell_on(size).await.is_ok());
        assert!(opened.load(std::sync::atomic::Ordering::SeqCst));
    }

    /// Issue #2130: the reconnect lands while the actor waits for a loss
    /// signal; the verdict must not hit the new connection.
    #[tokio::test(start_paused = true)]
    async fn test_shell_ended_while_a_reconnect_lands_in_the_grace_wait() {
        // A watch that never signals, so the actor waits out the grace time.
        let (_loss_tx, loss_rx) = tokio::sync::watch::channel(None);
        let rig = rig(Some(loss_rx));
        drop(rig.out);
        // Let the actor reach its grace wait (timers are paused), then reconnect.
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        let (out, rx) = tokio::sync::mpsc::unbounded_channel();
        *rig.session.conn.status.lock().unwrap() = ConnectionStatus::Disconnected;
        let claim = rig.session.begin_reconnect().expect("claim");
        claim
            .succeed(
                Box::new(ShellTransport {
                    opened: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                    _out: out,
                    rx: Some(rx),
                }),
                Box::new(DefaultOutputRedactor::new()),
                false,
                None,
            )
            .await;
        let _ = rig.ended.await;
        assert_eq!(rig.session.capabilities().shell, ShellCapability::Unknown);
        assert_eq!(status_events(&rig.emitter), 0);
    }

    /// Issue #2219: EOF while `retire_connection` closed the transport (same
    /// epoch, silent watch) ends the actor silently: no verdict, no status.
    #[tokio::test(start_paused = true)]
    async fn test_shell_eof_during_retire_connection_ends_silently() {
        let (_loss_tx, loss_rx) = tokio::sync::watch::channel(None);
        let rig = rig(Some(loss_rx));
        rig.session.transport.mark_closed();
        drop(rig.out);
        let _ = rig.ended.await;
        assert_eq!(rig.session.capabilities().shell, ShellCapability::Unknown);
        assert_eq!(
            *rig.session.conn.status.lock().unwrap(),
            ConnectionStatus::Connected
        );
        assert_eq!(status_events(&rig.emitter), 0);
    }

    /// Issue #2219: a reconnect queued on the transport lock ahead of the shell
    /// open is complete before the open captures its connection.
    #[tokio::test(start_paused = true)]
    async fn test_shell_opened_behind_a_queued_reconnect_is_on_the_new_connection() {
        let session = Arc::new(dummy_session(ServerId::new()));
        *session.conn.status.lock().unwrap() = ConnectionStatus::Disconnected;
        let guard = session.transport.lock().await;
        let (out, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (_shell_out, shell_rx) = tokio::sync::mpsc::unbounded_channel();
        let claim = session.begin_reconnect().expect("claim");
        let reconnect = claim.succeed(
            Box::new(ShellTransport {
                opened: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                _out: out,
                rx: Some(shell_rx),
            }),
            Box::new(DefaultOutputRedactor::new()),
            false,
            None,
        );
        let open = async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            session
                .open_shell_on(ssh_manager_core::ssh::PtySize { cols: 80, rows: 24 })
                .await
        };
        let release = async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            drop(guard);
        };
        let ((), opened, ()) = tokio::join!(reconnect, open, release);
        let (_shell, opened_on) = opened.expect("shell on the new connection");
        assert!(!opened_on.replaced(&session));
    }

    /// Issue #2219: a reconnect between the connection snapshot and the actor
    /// spawn must not make the old shell (EOF at once) count against the new one.
    #[tokio::test(start_paused = true)]
    async fn test_reconnect_between_shell_open_and_actor_spawn_is_not_adopted() {
        let session = Arc::new(dummy_session(ServerId::new()));
        let opened_on = OpenedOn::capture(&session);
        let (out, _rx) = tokio::sync::mpsc::unbounded_channel();
        *session.conn.status.lock().unwrap() = ConnectionStatus::Disconnected;
        let claim = session.begin_reconnect().expect("claim");
        claim
            .succeed(
                Box::new(ShellTransport {
                    opened: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                    _out: out,
                    rx: None,
                }),
                Box::new(DefaultOutputRedactor::new()),
                false,
                None,
            )
            .await;
        let (shell_out, shell_rx) = tokio::sync::mpsc::unbounded_channel();
        let (_input, cmd_rx) = mpsc::channel(8);
        let emitter = Arc::new(crate::events::TestEmitter::default());
        let (ended_tx, ended) = tokio::sync::oneshot::channel();
        spawn_terminal_actor(
            Uuid::new_v4(),
            Arc::clone(&session),
            opened_on,
            Box::new(ChannelShell(shell_rx, Some(ended_tx))),
            cmd_rx,
            emitter.clone(),
            &test_scope(),
        );
        drop(shell_out);
        let _ = ended.await;
        assert_eq!(session.capabilities().shell, ShellCapability::Unknown);
        assert_eq!(status_events(&emitter), 0);
        assert_eq!(
            *session.conn.status.lock().unwrap(),
            ConnectionStatus::Connected
        );
    }

    #[tokio::test(start_paused = true)]
    async fn test_shell_ending_after_5s_is_a_connection_loss_as_before() {
        let rig = rig(None);
        tokio::time::advance(Duration::from_secs(6)).await;
        drop(rig.out);
        settle(&rig.session, |s| {
            *s.conn.status.lock().unwrap() == ConnectionStatus::Disconnected
        })
        .await;
        assert_ne!(
            rig.session.capabilities().shell,
            ShellCapability::Unavailable
        );
    }

    #[tokio::test(start_paused = true)]
    async fn test_shell_ending_after_input_is_a_connection_loss_as_before() {
        let rig = rig(None);
        rig.input
            .send(TerminalCommand::Write(b"exit\n".to_vec()))
            .await
            .unwrap();
        tokio::task::yield_now().await;
        drop(rig.out);
        settle(&rig.session, |s| {
            *s.conn.status.lock().unwrap() == ConnectionStatus::Disconnected
        })
        .await;
        assert_ne!(
            rig.session.capabilities().shell,
            ShellCapability::Unavailable
        );
    }

    #[tokio::test(start_paused = true)]
    async fn test_shell_ending_with_a_lost_connection_is_a_connection_loss() {
        let (loss_tx, loss_rx) = tokio::sync::watch::channel(None);
        let rig = rig(Some(loss_rx));
        loss_tx
            .send(Some(ssh_manager_core::ssh::ConnectionLoss { reason: None }))
            .unwrap();
        drop(rig.out);
        settle(&rig.session, |s| {
            *s.conn.status.lock().unwrap() == ConnectionStatus::Disconnected
        })
        .await;
        assert_ne!(
            rig.session.capabilities().shell,
            ShellCapability::Unavailable
        );
    }

    #[tokio::test(start_paused = true)]
    async fn test_capabilities_watch_announces_a_change_once() {
        let rig = rig(None);
        let events = Arc::new(crate::events::TestEmitter::default());
        spawn_capabilities_watch(Uuid::new_v4(), &rig.session, events.clone(), &test_scope());
        tokio::task::yield_now().await;
        drop(rig.out);
        settle(&rig.session, |s| {
            s.capabilities().shell == ShellCapability::Unavailable
        })
        .await;
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        let seen = events.events.lock().unwrap();
        let changed: Vec<_> = seen
            .iter()
            .filter(|(name, _)| name == "session-capabilities-changed")
            .collect();
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].1["capabilities"]["shell"], "unavailable");
    }
}

/// Issue #1666: the reconnect opens the normal SFTP channel on the new
/// transport at once, over exec if the subsystem is not offered.
mod reconnect_reopens_sftp {
    use super::*;

    const SFTP_SERVER: &str = "/usr/lib/openssh/sftp-server";

    struct ExecOnlySftp;
    #[async_trait::async_trait]
    impl SshTransport for ExecOnlySftp {
        async fn execute(&mut self, _: &str) -> Result<CommandOutput, SshError> {
            Ok(CommandOutput {
                stdout: format!("{SFTP_SERVER}\n").into_bytes(),
                stderr: Vec::new(),
                exit_code: Some(0),
                truncated: false,
            })
        }
        async fn open_shell(&mut self, _: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
            unreachable!()
        }
        async fn open_sftp(
            &mut self,
        ) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
            Err(SshError::ChannelError("subsystem refused".into()))
        }
        async fn open_sftp_via_exec(
            &mut self,
            command: &str,
        ) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
            assert_eq!(command, SFTP_SERVER);
            Ok(Box::new(ssh_manager_core::ssh::mock::MockSftpSession::new()))
        }
        async fn disconnect(&mut self) -> Result<(), SshError> {
            Ok(())
        }
    }

    /// Neither the subsystem nor the exec open works: the subsystem is
    /// refused and the `sftp-server` start fails (or, with `hang`, the
    /// subsystem request is never answered).
    struct NoSftp {
        hang: bool,
    }
    #[async_trait::async_trait]
    impl SshTransport for NoSftp {
        async fn execute(&mut self, c: &str) -> Result<CommandOutput, SshError> {
            ExecOnlySftp.execute(c).await
        }
        async fn open_shell(&mut self, _: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
            unreachable!()
        }
        async fn open_sftp(
            &mut self,
        ) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
            if self.hang {
                std::future::pending().await
            }
            Err(SshError::ChannelError("subsystem refused".into()))
        }
        async fn open_sftp_via_exec(
            &mut self,
            _: &str,
        ) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
            Err(SshError::ChannelError("exec refused".into()))
        }
        async fn disconnect(&mut self) -> Result<(), SshError> {
            Ok(())
        }
    }

    async fn reconnect(session: &Session) {
        reconnect_with(session, Box::new(ExecOnlySftp)).await;
    }

    async fn reconnect_with(session: &Session, transport: Box<dyn SshTransport>) {
        *session.conn.status.lock().unwrap() = ConnectionStatus::Disconnected;
        let claim = session.begin_reconnect().expect("claim");
        claim
            .succeed(
                transport,
                Box::new(DefaultOutputRedactor::new()),
                false,
                None,
            )
            .await;
    }

    #[tokio::test]
    async fn test_reconnect_resets_a_shell_verdict_from_the_early_end() {
        let session = dummy_session(ServerId::new());
        session.record_shell_unavailable_from_early_end();
        assert_eq!(session.capabilities().shell, ShellCapability::Unavailable);
        reconnect(&session).await;
        assert_eq!(session.capabilities().shell, ShellCapability::Unknown);
    }

    #[tokio::test]
    async fn test_reconnect_keeps_a_shell_verdict_from_a_refused_request() {
        let session = dummy_session(ServerId::new());
        session.record_shell_verdict(ShellCapability::Unavailable);
        reconnect(&session).await;
        assert_eq!(session.capabilities().shell, ShellCapability::Unavailable);
        // A later refusal replaces an earlier early-end verdict.
        session.record_shell_unavailable_from_early_end();
        session.record_shell_verdict(ShellCapability::Unavailable);
        reconnect(&session).await;
        assert_eq!(session.capabilities().shell, ShellCapability::Unavailable);
    }

    #[tokio::test]
    async fn test_reconnect_keeps_the_verdict_of_the_connect_check() {
        let session = dummy_session(ServerId::new()).with_capabilities(SessionCapabilities {
            shell: ShellCapability::Unavailable,
            ..SessionCapabilities::ASSUMED
        });
        reconnect(&session).await;
        assert_eq!(session.capabilities().shell, ShellCapability::Unavailable);
    }

    #[tokio::test]
    async fn test_reset_of_the_early_end_verdict_is_announced() {
        let session = dummy_session(ServerId::new());
        let events = Arc::new(crate::events::TestEmitter::default());
        spawn_capabilities_watch(Uuid::new_v4(), &session, events.clone(), &test_scope());
        session.record_shell_unavailable_from_early_end();
        reconnect(&session).await;
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        let seen = events.events.lock().unwrap();
        let shells: Vec<_> = seen
            .iter()
            .filter(|(name, _)| name == "session-capabilities-changed")
            .map(|(_, p)| p["capabilities"]["shell"].clone())
            .collect();
        assert_eq!(shells.last().unwrap(), "unknown");
    }

    #[tokio::test]
    async fn test_reconnect_opens_sftp_over_exec_and_records_it() {
        let session = dummy_session(ServerId::new());
        reconnect(&session).await;
        assert!(session.lock_sftp().await.is_open());
        let caps = session.capabilities();
        assert!(caps.sftp && caps.sftp_via_exec);
    }

    /// The lazy open (AI file actions) never starts a process: the subsystem
    /// is refused here, so it fails and does not fall back to exec.
    #[tokio::test]
    async fn test_lazy_open_does_not_fall_back_to_exec() {
        let session = dummy_session(ServerId::new());
        session.transport.replace(Box::new(ExecOnlySftp)).await;
        assert!(crate::orchestration::ensure_sftp_open(&session)
            .await
            .is_err());
        assert!(!session.lock_sftp().await.is_open());
    }

    /// With exec off the reconnect does not try the fallback.
    #[tokio::test]
    async fn test_reconnect_without_exec_does_not_open_over_exec() {
        let session = dummy_session(ServerId::new());
        session.set_capabilities_for_tests(SessionCapabilities {
            exec: false,
            ..SessionCapabilities::ASSUMED
        });
        reconnect(&session).await;
        assert!(!session.lock_sftp().await.is_open());
        assert!(!session.capabilities().sftp);
    }

    /// The old channel was open over exec; on the new transport nothing opens,
    /// so both flags drop and the channel stays closed.
    async fn assert_reconnect_loses_sftp(hang: bool) {
        let session = dummy_session(ServerId::new());
        session.set_capabilities_for_tests(SessionCapabilities {
            exec: true,
            sftp: true,
            sftp_via_exec: true,
            ..SessionCapabilities::ASSUMED
        });
        reconnect_with(&session, Box::new(NoSftp { hang })).await;
        assert!(!session.lock_sftp().await.is_open());
        let caps = session.capabilities();
        assert!(!caps.sftp && !caps.sftp_via_exec);
    }

    #[tokio::test]
    async fn test_reconnect_clears_sftp_flags_when_every_open_fails() {
        assert_reconnect_loses_sftp(false).await;
    }

    /// A subsystem request that is never answered is cut off by the probe
    /// timeout instead of holding the reconnect.
    #[tokio::test(start_paused = true)]
    async fn test_reconnect_clears_sftp_flags_when_the_open_hangs() {
        assert_reconnect_loses_sftp(true).await;
    }
}

/// Issue #2247: a failure with fenced server text still marks the session as
/// having read untrusted content; a plain failure does not.
#[test]
fn test_history_contains_untrusted_content_for_action_error() {
    let msg = |text: &str| {
        vec![ChatMessage {
            role: Role::ActionResult,
            content: MessageContent::ActionError(text.to_string()),
        }]
    };
    assert!(history_contains_untrusted_content(&msg(
        "failed:\n<stderr>\n<source>/a</source>\ndenied\n</stderr>"
    )));
    assert!(!history_contains_untrusted_content(&msg("failed")));
}
