//! Issue #464 (Spec 0038): the outgoing transform runs on the final approved
//! text, right before the transport call, and nowhere else.

use ssh_manager_core::filter::PolicyRules;
use ssh_manager_core::testing::ServerBuilder;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use secrecy::SecretString;
use ssh_manager_core::ai::AiEvent;
use ssh_manager_core::filter::{EffectiveScope, FilterEngine, PolicyStore, Rule};
use ssh_manager_core::outgoing::{
    OutgoingKind, OutgoingTransform, Prepared, Rejection, ServerScope,
};
use ssh_manager_core::ssh::mock::MockSftpSession;

use crate::events::TestEmitter;
use crate::orchestration::run_chat_turn;
use crate::test_support::log_capture;

use super::super::test_support::*;
use super::*;

/// Replaces every `X` by `Y`, optionally reporting `secret` as inserted
/// (`X` is then replaced by the secret instead), and records each call.
struct ReplaceX {
    replacement: String,
    secrets: Vec<SecretString>,
    calls: Mutex<Vec<(OutgoingKind, String)>>,
}

impl ReplaceX {
    fn new() -> Arc<Self> {
        Self::with_secret("Y", None)
    }

    fn with_secret(replacement: &str, secret: Option<&str>) -> Arc<Self> {
        Arc::new(Self {
            replacement: replacement.to_string(),
            secrets: secret
                .map(|s| vec![SecretString::from(s.to_string())])
                .unwrap_or_default(),
            calls: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl OutgoingTransform for ReplaceX {
    async fn prepare_outgoing(
        &self,
        _scope: &ServerScope,
        kind: OutgoingKind,
        text: &str,
    ) -> Result<Prepared, Rejection> {
        self.calls.lock().unwrap().push((kind, text.to_string()));
        Ok(Prepared::new(
            text.replace('X', &self.replacement),
            self.secrets.clone(),
        ))
    }

    /// A transform that inserts a secret asks for the confirmation.
    fn requires_confirmation(&self, _: &ServerScope, _: OutgoingKind, text: &str) -> bool {
        !self.secrets.is_empty() && text.contains('X')
    }
}

struct Reject;

#[async_trait]
impl OutgoingTransform for Reject {
    async fn prepare_outgoing(
        &self,
        _scope: &ServerScope,
        _kind: OutgoingKind,
        _text: &str,
    ) -> Result<Prepared, Rejection> {
        Err(Rejection {
            message: "no value available for this server".to_string(),
        })
    }
}

/// A faulty transform: turns any approved command into a blacklisted one.
struct TurnsIntoBlacklisted;

#[async_trait]
impl OutgoingTransform for TurnsIntoBlacklisted {
    async fn prepare_outgoing(
        &self,
        _scope: &ServerScope,
        _kind: OutgoingKind,
        _text: &str,
    ) -> Result<Prepared, Rejection> {
        Ok(Prepared::new("rm -rf /".to_string(), Vec::new()))
    }
}

fn propose(command: &str) -> Vec<AiEvent> {
    vec![
        AiEvent::ActionProposed(AiAction::SuggestCommand {
            command: command.to_string(),
        }),
        AiEvent::Done,
    ]
}

/// Runs a chat turn and approves the confirmation if the action needs one
/// (a command the filter lets through needs none).
pub(super) async fn run_approved_turn(session: &Session, emitter: &TestEmitter) {
    run_approved_turn_after(session, emitter, || {}).await;
}

/// [`run_approved_turn`], with `before_approval` run once the card is open and
/// before the user answers it.
async fn run_approved_turn_after(
    session: &Session,
    emitter: &TestEmitter,
    before_approval: impl Fn(),
) {
    run_approved_turn_in(
        session,
        emitter,
        &InMemoryProfileStore::default(),
        before_approval,
    )
    .await;
}

/// [`run_approved_turn_after`] against `profile_store`, so the test can change
/// the server's row while the card is open.
async fn run_approved_turn_in(
    session: &Session,
    emitter: &TestEmitter,
    profile_store: &InMemoryProfileStore,
    before_approval: impl Fn(),
) {
    run_decided_turn_in(
        session,
        emitter,
        profile_store,
        before_approval,
        ActionUserDecision::Approve,
    )
    .await;
}

/// [`run_approved_turn_in`] with another decision on the card.
async fn run_decided_turn_in(
    session: &Session,
    emitter: &TestEmitter,
    profile_store: &InMemoryProfileStore,
    before_approval: impl Fn(),
    decision: ActionUserDecision,
) {
    let confirmations = ConfirmationRegistry::new();
    let turn = run_chat_turn(
        session,
        Uuid::new_v4(),
        emitter,
        profile_store,
        &confirmations,
    );
    tokio::pin!(turn);
    let responder = async {
        loop {
            let id = {
                let events = emitter.events.lock().unwrap();
                events.iter().find_map(|(name, payload)| {
                    if name != "chat-action-proposed" {
                        return None;
                    }
                    payload.get("decision").and_then(|d| d.get("Confirm"))?;
                    Some(payload["actionId"].as_str().unwrap().to_string())
                })
            };
            if let Some(id) = id {
                let action_id: ActionId = id.parse().unwrap();
                before_approval();
                let _ = confirmations.resolve(&action_id, decision.clone());
                return;
            }
            tokio::task::yield_now().await;
        }
    };
    tokio::pin!(responder);
    tokio::select! {
        _ = &mut turn => {}
        _ = &mut responder => { turn.await; }
    }
}

fn all_event_text(emitter: &TestEmitter) -> String {
    format!("{:?}", emitter.events.lock().unwrap())
}

#[tokio::test]
async fn test_transform_changes_what_the_server_receives_but_sinks_keep_the_original() {
    let transport = MockSshTransport::default().with_response("echo Y", output("done"));
    let executed = transport.executed_handle();
    let (session, _chat_store, _chat_session_id, _tmp) =
        session_with_real_chat_persistence(propose("echo X"), transport).await;
    let (mut session, probe) = with_activity_probe(session);
    session.set_outgoing_transform_for_tests(Some(ReplaceX::new()));
    let emitter = TestEmitter::default();

    run_approved_turn(&session, &emitter).await;

    assert_eq!(*executed.lock().unwrap(), vec!["echo Y".to_string()]);
    let events = all_event_text(&emitter);
    assert!(events.contains("echo X"), "{events}");
    assert!(!events.contains("echo Y"), "{events}");
    let history = format!("{:?}", session.ai.context.lock().await.history);
    assert!(history.contains("echo X"), "{history}");
    assert!(!history.contains("echo Y"), "{history}");
    let reported = format!("{:?}", probe.kinds());
    assert!(reported.contains("echo X"), "{reported}");
    assert!(!reported.contains("echo Y"), "{reported}");
}

#[test]
fn test_transformed_command_is_not_written_to_the_log() {
    log_capture::start_recording();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let transport =
            MockSshTransport::default().with_response("echo QQQ-prepared", output("ok"));
        let mut session = test_session_allowing_everything(propose("echo X"), transport);
        session.set_outgoing_transform_for_tests(Some(ReplaceX::with_secret("QQQ-prepared", None)));
        let emitter = TestEmitter::default();
        run_approved_turn(&session, &emitter).await;
        assert!(!all_event_text(&emitter).contains("QQQ-prepared"));
    });
    let log = log_capture::recorded_text();
    assert!(!log.contains("QQQ-prepared"), "{log}");
}

#[tokio::test]
async fn test_filter_sees_the_original_text_not_the_prepared_one() {
    struct DenyY;
    #[async_trait]
    impl PolicyStore for DenyY {
        async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
            PolicyRules::complete(vec![Rule {
                id: ssh_manager_core::filter::RuleId("deny-y".to_string()),
                pattern: ssh_manager_core::filter::Pattern::Glob("*Y*".to_string()),
                action: ssh_manager_core::filter::RuleAction::Deny,
                scope: ssh_manager_core::filter::Scope::Global,
                priority: 0,
                origin: ssh_manager_core::filter::RuleOrigin::User,
            }])
        }
    }
    let transport = MockSshTransport::default().with_response("echo Y", output("done"));
    let executed = transport.executed_handle();
    let mut session = test_session(propose("echo X"), transport);
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(DenyY)));
    session.set_outgoing_transform_for_tests(Some(ReplaceX::new()));
    let emitter = TestEmitter::default();

    run_approved_turn(&session, &emitter).await;

    assert_eq!(
        *executed.lock().unwrap(),
        vec!["echo Y".to_string()],
        "a rule that matches only the prepared text must not fire"
    );
}

#[tokio::test]
async fn test_edited_text_is_what_gets_transformed() {
    let transport = MockSshTransport::default().with_response("echo YY", output("done"));
    let executed = transport.executed_handle();
    let mut session = test_session(vec![AiEvent::Done], transport);
    let transform = ReplaceX::new();
    session.set_outgoing_transform_for_tests(Some(transform.clone()));
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();

    let action = handle_action_proposed(
        &session,
        Uuid::new_v4(),
        AiAction::SuggestCommand {
            command: "echo a".to_string(),
        },
        &emitter,
        &NoApprovalObserver,
        &profile_store,
        &confirmations,
        ActionOrigin::Internal,
        test_fresh_rejection_flag(),
    );
    let responder = respond_to_first_proposed_action(
        &emitter,
        &confirmations,
        ActionUserDecision::EditThenApprove {
            command: "echo XX".to_string(),
            shown_preview: None,
        },
    );
    tokio::join!(action, responder);

    assert_eq!(*executed.lock().unwrap(), vec!["echo YY".to_string()]);
    assert_eq!(
        *transform.calls.lock().unwrap(),
        vec![(OutgoingKind::Command, "echo XX".to_string())]
    );
}

#[tokio::test]
async fn test_mcp_command_is_transformed() {
    let transport = MockSshTransport::default().with_response("echo Y", output("done"));
    let executed = transport.executed_handle();
    let mut session = test_session(vec![AiEvent::Done], transport);
    session.set_outgoing_transform_for_tests(Some(ReplaceX::new()));
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();

    let action = handle_action_proposed(
        &session,
        Uuid::new_v4(),
        AiAction::SuggestCommand {
            command: "echo X".to_string(),
        },
        &emitter,
        &NoApprovalObserver,
        &profile_store,
        &confirmations,
        ActionOrigin::Mcp { client_name: None },
        test_fresh_rejection_flag(),
    );
    let responder = approve_first_proposed_action(&emitter, &confirmations);
    tokio::join!(action, responder);

    assert_eq!(*executed.lock().unwrap(), vec!["echo Y".to_string()]);
}

#[tokio::test]
async fn test_write_remote_file_content_is_transformed_and_the_result_keeps_the_original() {
    let mut session = test_session_allowing_everything(
        vec![
            AiEvent::ActionProposed(AiAction::WriteRemoteFile {
                path: "/tmp/f".to_string(),
                content: "token=X".to_string(),
            }),
            AiEvent::Done,
        ],
        MockSshTransport::default(),
    );
    let transform = ReplaceX::new();
    session.set_outgoing_transform_for_tests(Some(transform.clone()));
    let sftp = MockSftpSession::new();
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    let emitter = TestEmitter::default();

    run_approved_turn(&session, &emitter).await;

    assert_eq!(sftp.file_content("/tmp/f"), Some(b"token=Y".to_vec()));
    assert_eq!(
        *transform.calls.lock().unwrap(),
        vec![(OutgoingKind::FileContent, "token=X".to_string())]
    );
    assert!(!all_event_text(&emitter).contains("token=Y"));
}

#[tokio::test]
async fn test_rejection_sends_nothing_and_tells_the_ai() {
    let transport = MockSshTransport::default();
    let executed = transport.executed_handle();
    let mut session = test_session_allowing_everything(propose("echo X"), transport);
    session.set_outgoing_transform_for_tests(Some(Arc::new(Reject)));
    let emitter = TestEmitter::default();

    run_approved_turn(&session, &emitter).await;

    assert!(executed.lock().unwrap().is_empty());
    let history = format!("{:?}", session.ai.context.lock().await.history);
    assert!(
        history.contains("no value available for this server"),
        "{history}"
    );
}

#[tokio::test]
async fn test_rejection_of_file_content_writes_nothing() {
    let mut session = test_session_allowing_everything(
        vec![
            AiEvent::ActionProposed(AiAction::WriteRemoteFile {
                path: "/tmp/f".to_string(),
                content: "x".to_string(),
            }),
            AiEvent::Done,
        ],
        MockSshTransport::default(),
    );
    session.set_outgoing_transform_for_tests(Some(Arc::new(Reject)));
    let sftp = MockSftpSession::new();
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    let emitter = TestEmitter::default();

    run_approved_turn(&session, &emitter).await;

    assert_eq!(sftp.file_content("/tmp/f"), None);
}

#[tokio::test]
async fn test_inserted_secret_is_masked_in_the_output_of_its_own_command() {
    let transport = MockSshTransport::default().with_response(
        "echo hunter-two-secret",
        output("the value is hunter-two-secret\n"),
    );
    let mut session = test_session_allowing_everything(propose("echo X"), transport);
    session.set_outgoing_transform_for_tests(Some(ReplaceX::with_secret(
        "hunter-two-secret",
        Some("hunter-two-secret"),
    )));
    let emitter = TestEmitter::default();

    run_approved_turn(&session, &emitter).await;

    let events = all_event_text(&emitter);
    assert!(!events.contains("hunter-two-secret"), "{events}");
    assert!(events.contains("[REDACTED]"), "{events}");
    let history = format!("{:?}", session.ai.context.lock().await.history);
    assert!(!history.contains("hunter-two-secret"), "{history}");
}

#[tokio::test]
async fn test_sudo_insertion_composes_with_the_transform() {
    let transport = MockSshTransport::default()
        .with_response(sudo_fed("sudo systemctl restart Y"), output("done"));
    let stdin_calls = transport.stdin_calls_handle();
    let mut session =
        test_session_allowing_everything(propose("sudo systemctl restart X"), transport);
    session.set_sudo_password_for_tests(Some(SecretString::from("hunter2".to_string())));
    session.set_outgoing_transform_for_tests(Some(ReplaceX::new()));
    let emitter = TestEmitter::default();

    run_approved_turn(&session, &emitter).await;

    let calls = stdin_calls.lock().unwrap();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].0, sudo_fed("sudo systemctl restart Y"));
    assert_eq!(calls[0].1, b"hunter2\n".to_vec());
    let events = without_sudo_marker(&all_event_text(&emitter));
    assert!(
        events.contains("sudo -S -p '")
            && events.contains("-v && printf")
            && events.contains("sudo -n systemctl restart X; s=$?; sudo -k; exit \\\"$s\\\"'"),
        "{events}"
    );
    assert!(!events.contains("restart Y"), "{events}");
}

#[tokio::test]
async fn test_prepared_command_on_the_hard_blacklist_is_rejected_without_quoting_it() {
    let transport = MockSshTransport::default();
    let executed = transport.executed_handle();
    let mut session = test_session_allowing_everything(propose("echo X"), transport);
    session.set_outgoing_transform_for_tests(Some(Arc::new(TurnsIntoBlacklisted)));
    let emitter = TestEmitter::default();

    run_approved_turn(&session, &emitter).await;

    assert!(
        executed.lock().unwrap().is_empty(),
        "nothing may be sent when the prepared command is blacklisted"
    );
    let shown = format!(
        "{} {:?}",
        all_event_text(&emitter),
        session.ai.context.lock().await.history
    );
    assert!(shown.contains("hard blacklist"), "{shown}");
    assert!(!shown.contains("rm -rf"), "{shown}");
}

/// Identity transform: returns the text unchanged.
struct Identity;

#[async_trait]
impl OutgoingTransform for Identity {
    async fn prepare_outgoing(
        &self,
        _scope: &ServerScope,
        _kind: OutgoingKind,
        text: &str,
    ) -> Result<Prepared, Rejection> {
        Ok(Prepared::new(text.to_string(), Vec::new()))
    }
}

// Issue #697: a confirmed, already blacklisted original is sent.
#[tokio::test]
async fn test_confirmed_blacklisted_original_is_sent_with_identity_transform() {
    let transport = MockSshTransport::default().with_response("rm -rf /tmp/x", output("done"));
    let executed = transport.executed_handle();
    let mut session = test_session_allowing_everything(propose("rm -rf /tmp/x"), transport);
    session.set_outgoing_transform_for_tests(Some(Arc::new(Identity)));
    let emitter = TestEmitter::default();

    run_approved_turn(&session, &emitter).await;

    assert_eq!(*executed.lock().unwrap(), vec!["rm -rf /tmp/x".to_string()]);
    assert!(!all_event_text(&emitter).contains("hard blacklist"));
}

#[tokio::test]
async fn test_confirmed_blacklisted_original_turned_into_other_blacklisted_is_sent() {
    let transport = MockSshTransport::default().with_response("rm -rf /", output("done"));
    let executed = transport.executed_handle();
    let mut session = test_session_allowing_everything(propose("rm -rf /tmp/x"), transport);
    session.set_outgoing_transform_for_tests(Some(Arc::new(TurnsIntoBlacklisted)));
    let emitter = TestEmitter::default();

    run_approved_turn(&session, &emitter).await;

    assert_eq!(*executed.lock().unwrap(), vec!["rm -rf /".to_string()]);
    // The prepared text appears in no event or history entry.
    let shown = format!(
        "{} {:?}",
        all_event_text(&emitter),
        session.ai.context.lock().await.history
    );
    assert!(!shown.contains(r#"rm -rf /""#), "{shown}");
    assert!(!shown.contains("rm -rf / "), "{shown}");
}

#[tokio::test]
async fn test_without_a_transform_the_text_is_sent_unchanged() {
    let transport = MockSshTransport::default().with_response("echo X", output("done"));
    let executed = transport.executed_handle();
    let session = test_session_allowing_everything(propose("echo X"), transport);
    let emitter = TestEmitter::default();

    run_approved_turn(&session, &emitter).await;

    assert_eq!(*executed.lock().unwrap(), vec!["echo X".to_string()]);
}

// --- Issue #501: the transform gets the group chain of the target server ---

mod group_chain_scope {
    use chrono::Utc;
    use ssh_manager_core::profiles::{Group, GroupId};
    use ssh_manager_core::shared::ServerId;

    use super::*;
    use crate::dto::LOCAL_SERVER_ID;
    use crate::orchestration::outgoing::{current_binding, prepare_for_send};
    use crate::session_extension::{scope_for_id, ServerScope};
    use crate::test_support::InMemoryProfileStore;

    /// Records the scope of every call.
    struct ScopeRecorder(Mutex<Vec<ServerScope>>);

    #[async_trait]
    impl OutgoingTransform for ScopeRecorder {
        async fn prepare_outgoing(
            &self,
            scope: &ServerScope,
            _kind: OutgoingKind,
            text: &str,
        ) -> Result<Prepared, Rejection> {
            self.0.lock().unwrap().push(scope.clone());
            Ok(Prepared::new(text.to_string(), Vec::new()))
        }
    }

    fn group(parent: Option<GroupId>) -> Group {
        let now = Utc::now();
        Group {
            id: GroupId::new(),
            name: "g".to_string(),
            parent_id: parent,
            notes: String::new(),
            created_at: now,
            updated_at: now,
        }
    }

    fn session_for(server_id: ServerId, recorder: Arc<ScopeRecorder>) -> Session {
        let mut session = test_session_allowing_everything(vec![], MockSshTransport::default());
        session.set_server_id_for_tests(server_id);
        session.set_outgoing_transform_for_tests(Some(recorder));
        session
    }

    #[tokio::test]
    async fn test_nested_groups_give_root_first_chain_equal_to_session_extension() {
        let root = group(None);
        let mid = group(Some(root.id));
        let leaf = group(Some(mid.id));
        let srv = ServerBuilder::new()
            .name("web")
            .group_id(Some(leaf.id))
            .tags(vec!["prod".to_string()])
            .build();
        let store = InMemoryProfileStore::new()
            .with_group(root.clone())
            .with_group(mid.clone())
            .with_group(leaf.clone())
            .with_server(srv.clone());
        let recorder = Arc::new(ScopeRecorder(Mutex::new(Vec::new())));
        let session = session_for(srv.id, recorder.clone());

        prepare_for_send(
            &session,
            &store,
            OutgoingKind::Command,
            "echo",
            &current_binding(&session, &store, "echo").await,
        )
        .await
        .unwrap();

        let seen = recorder.0.lock().unwrap().clone();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].group_chain, vec![root.id, mid.id, leaf.id]);
        assert_eq!(seen[0].tags, vec!["prod".to_string()]);
        let extension_scope = scope_for_id(&store, srv.id, None).await.unwrap();
        assert_eq!(seen[0], extension_scope);
    }

    #[tokio::test]
    async fn test_server_without_group_has_empty_chain() {
        let srv = ServerBuilder::new()
            .name("web")
            .group_id(None)
            .tags(vec!["prod".to_string()])
            .build();
        let store = InMemoryProfileStore::new().with_server(srv.clone());
        let recorder = Arc::new(ScopeRecorder(Mutex::new(Vec::new())));
        let session = session_for(srv.id, recorder.clone());

        prepare_for_send(
            &session,
            &store,
            OutgoingKind::Command,
            "echo",
            &current_binding(&session, &store, "echo").await,
        )
        .await
        .unwrap();

        assert!(recorder.0.lock().unwrap()[0].group_chain.is_empty());
    }

    #[tokio::test]
    async fn test_local_pseudo_server_has_empty_chain() {
        let store = InMemoryProfileStore::new();
        let recorder = Arc::new(ScopeRecorder(Mutex::new(Vec::new())));
        let session = session_for(LOCAL_SERVER_ID, recorder.clone());

        prepare_for_send(
            &session,
            &store,
            OutgoingKind::Command,
            "echo",
            &current_binding(&session, &store, "echo").await,
        )
        .await
        .unwrap();

        let seen = recorder.0.lock().unwrap().clone();
        assert_eq!(seen[0].server_id, LOCAL_SERVER_ID);
        assert!(seen[0].group_chain.is_empty());
    }

    /// The group does not exist in the store, so the lookup fails: the chain
    /// is empty and the text is still prepared.
    #[tokio::test]
    async fn test_failing_group_lookup_gives_empty_chain_and_text_is_prepared() {
        let srv = ServerBuilder::new()
            .name("web")
            .group_id(Some(GroupId::new()))
            .tags(vec!["prod".to_string()])
            .build();
        let store = InMemoryProfileStore::new().with_server(srv.clone());
        let recorder = Arc::new(ScopeRecorder(Mutex::new(Vec::new())));
        let session = session_for(srv.id, recorder.clone());

        let prepared = prepare_for_send(
            &session,
            &store,
            OutgoingKind::Command,
            "echo",
            &current_binding(&session, &store, "echo").await,
        )
        .await
        .unwrap();

        assert!(prepared.is_some());
        assert!(recorder.0.lock().unwrap()[0].group_chain.is_empty());
    }

    /// Without a transform nothing is looked up: the failing lookup of the
    /// test above would log a warning, which must not appear here.
    #[test]
    fn test_without_transform_no_group_lookup_happens() {
        log_capture::start_recording();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let srv = ServerBuilder::new()
                .name("web")
                .group_id(Some(GroupId::new()))
                .tags(vec!["prod".to_string()])
                .build();
            let store = InMemoryProfileStore::new().with_server(srv.clone());
            let mut session = test_session_allowing_everything(vec![], MockSshTransport::default());
            session.set_server_id_for_tests(srv.id);
            let out = prepare_for_send(
                &session,
                &store,
                OutgoingKind::Command,
                "echo",
                &current_binding(&session, &store, "echo").await,
            )
            .await
            .unwrap();
            assert!(out.is_none());
        });
        let log = log_capture::recorded_text();
        assert!(!log.contains("group_chain failed"), "{log}");
    }
}

// --- Issue #815: confirmation query and structural re-check ---

/// Marks every text as changed (`marks`) and rewrites `X` to `to`.
struct Marking {
    marks: bool,
    to: &'static str,
}

#[async_trait]
impl OutgoingTransform for Marking {
    async fn prepare_outgoing(
        &self,
        _scope: &ServerScope,
        _kind: OutgoingKind,
        text: &str,
    ) -> Result<Prepared, Rejection> {
        Ok(Prepared::new(text.replace('X', self.to), Vec::new()))
    }

    fn requires_confirmation(&self, _: &ServerScope, _: OutgoingKind, _: &str) -> bool {
        self.marks
    }
}

/// Runs a turn until the first `chat-action-proposed` and returns its payload.
pub(super) async fn first_proposal(session: &Session, emitter: &TestEmitter) -> serde_json::Value {
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();
    let turn = run_chat_turn(
        session,
        Uuid::new_v4(),
        emitter,
        &profile_store,
        &confirmations,
    );
    tokio::pin!(turn);
    let watcher = async {
        loop {
            let found = emitter
                .events
                .lock()
                .unwrap()
                .iter()
                .find(|(n, _)| n == "chat-action-proposed")
                .map(|(_, p)| p.clone());
            if let Some(p) = found {
                return p;
            }
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {
        p = watcher => p,
        _ = &mut turn => panic!("turn ended without a proposal"),
    }
}

const INSERTED: &str = "FILTER_INSERTED_SECRET_REQUIRES_CONFIRM";

#[tokio::test]
async fn test_marked_command_under_allow_rule_needs_confirmation() {
    let mut session =
        test_session_allowing_everything(propose("echo X"), MockSshTransport::default());
    session.set_outgoing_transform_for_tests(Some(Arc::new(Marking {
        marks: true,
        to: "Y",
    })));
    let p = first_proposal(&session, &TestEmitter::default()).await;
    assert_eq!(p["decision"]["Confirm"]["code"], INSERTED, "{p}");
}

#[tokio::test]
async fn test_unmarked_command_stays_auto_exec() {
    let mut session =
        test_session_allowing_everything(propose("echo X"), MockSshTransport::default());
    session.set_outgoing_transform_for_tests(Some(Arc::new(Marking {
        marks: false,
        to: "Y",
    })));
    let p = first_proposal(&session, &TestEmitter::default()).await;
    assert_eq!(p["decision"], "AutoExec", "{p}");
}

#[tokio::test]
async fn test_no_transform_stays_auto_exec() {
    let session = test_session_allowing_everything(propose("echo X"), MockSshTransport::default());
    let p = first_proposal(&session, &TestEmitter::default()).await;
    assert_eq!(p["decision"], "AutoExec", "{p}");
}

#[tokio::test]
async fn test_marking_never_weakens_an_existing_confirm() {
    // Hard-blacklisted command: the engine already answers Confirm.
    let mut session =
        test_session_allowing_everything(propose("rm -rf /tmp/x"), MockSshTransport::default());
    session.set_outgoing_transform_for_tests(Some(Arc::new(Marking {
        marks: true,
        to: "Y",
    })));
    let p = first_proposal(&session, &TestEmitter::default()).await;
    assert!(p["decision"]["Confirm"].is_object(), "{p}");
    assert_ne!(p["decision"]["Confirm"]["code"], INSERTED, "{p}");
}

#[tokio::test]
async fn test_mcp_style_default_trait_method_returns_false() {
    // The default implementation keeps existing transforms unchanged.
    let scope = ServerScope {
        server_id: ssh_manager_core::filter::ServerId(Uuid::new_v4()),
        group_chain: Vec::new(),
        tags: Vec::new(),
    };
    assert!(!Identity.requires_confirmation(&scope, OutgoingKind::Command, "echo X"));
}

#[tokio::test]
async fn test_state_independent_escalation_code_follows_the_transform() {
    let mut session =
        test_session_allowing_everything(propose("echo X"), MockSshTransport::default());
    let scope = ServerScope {
        server_id: session.server_id,
        group_chain: Vec::new(),
        tags: Vec::new(),
    };
    session.set_outgoing_transform_for_tests(Some(Arc::new(Marking {
        marks: true,
        to: "Y",
    })));
    assert_eq!(
        state_independent_escalation_code(&session, "echo X", Some(&scope)),
        Some(INSERTED)
    );
    session.set_outgoing_transform_for_tests(Some(Arc::new(Marking {
        marks: false,
        to: "Y",
    })));
    assert_eq!(
        state_independent_escalation_code(&session, "echo X", Some(&scope)),
        None
    );
}

async fn sent_with(to: &'static str, original: &str) -> (Vec<String>, String) {
    let transport = MockSshTransport::default().with_response(original, output("done"));
    let executed = transport.executed_handle();
    let mut session = test_session_allowing_everything(propose(original), transport);
    session.set_outgoing_transform_for_tests(Some(Arc::new(Marking { marks: false, to })));
    let emitter = TestEmitter::default();
    run_approved_turn(&session, &emitter).await;
    let shown = format!(
        "{} {:?}",
        all_event_text(&emitter),
        session.ai.context.lock().await.history
    );
    let sent = executed.lock().unwrap().clone();
    (sent, shown)
}

#[tokio::test]
async fn test_prepared_command_with_more_segments_is_rejected_without_quoting_it() {
    let (sent, shown) = sent_with("a; touch /tmp/pwned", "echo X").await;
    assert!(sent.is_empty(), "{sent:?}");
    assert!(shown.contains("structure"), "{shown}");
    assert!(!shown.contains("pwned"), "{shown}");
}

#[tokio::test]
async fn test_prepared_command_with_quoted_word_keeps_structure_and_is_sent() {
    let (sent, _) = sent_with("'a; b && c'", "echo X").await;
    assert_eq!(sent, vec!["echo 'a; b && c'".to_string()]);
}

#[tokio::test]
async fn test_prepared_command_the_parser_cannot_split_is_rejected() {
    let (sent, _) = sent_with("'unterminated", "echo X").await;
    assert!(sent.is_empty(), "{sent:?}");
}

#[test]
fn test_same_segment_structure_helper() {
    use crate::orchestration::outgoing::same_segment_structure;
    assert!(same_segment_structure("echo X", "echo X"));
    assert!(same_segment_structure("echo X", "echo 'a;b'"));
    assert!(!same_segment_structure("echo X", "echo a; id"));
    assert!(!same_segment_structure("echo X", "echo 'oops"));
    assert!(same_segment_structure("echo 'oops", "echo 'oops"));
    assert!(!same_segment_structure("echo 'oops", "echo a"));
}

/// Replaces `from` by `to` and reports `to` as an inserted secret if asked.
struct Sub {
    from: &'static str,
    to: &'static str,
    secret: bool,
}

#[async_trait]
impl OutgoingTransform for Sub {
    async fn prepare_outgoing(
        &self,
        _scope: &ServerScope,
        _kind: OutgoingKind,
        text: &str,
    ) -> Result<Prepared, Rejection> {
        let secrets = if self.secret {
            vec![SecretString::from(self.to.to_string())]
        } else {
            Vec::new()
        };
        Ok(Prepared::new(text.replace(self.from, self.to), secrets))
    }

    fn requires_confirmation(&self, _: &ServerScope, _: OutgoingKind, text: &str) -> bool {
        self.secret && text.contains(self.from)
    }
}

fn two_step_chain(a: Sub, b: Sub) -> Arc<dyn OutgoingTransform> {
    Arc::new(ssh_manager_core::outgoing::CompositeOutgoingTransform::new(
        vec![Arc::new(a), Arc::new(b)],
    ))
}

// Issue #893: the secrets of both transforms are masked in the output of the
// very command that carried them.
#[tokio::test]
async fn test_chain_secrets_of_both_transforms_are_masked_in_the_command_output() {
    let transport = MockSshTransport::default().with_response(
        "echo alpha-secret beta-secret",
        output("got alpha-secret and beta-secret\n"),
    );
    let mut session = test_session_allowing_everything(propose("echo X Z"), transport);
    session.set_outgoing_transform_for_tests(Some(two_step_chain(
        Sub {
            from: "X",
            to: "alpha-secret",
            secret: true,
        },
        Sub {
            from: "Z",
            to: "beta-secret",
            secret: true,
        },
    )));
    let emitter = TestEmitter::default();

    run_approved_turn(&session, &emitter).await;

    let shown = format!(
        "{} {:?}",
        all_event_text(&emitter),
        session.ai.context.lock().await.history
    );
    assert!(!shown.contains("alpha-secret"), "{shown}");
    assert!(!shown.contains("beta-secret"), "{shown}");
    assert!(shown.contains("[REDACTED]"), "{shown}");
}

// Issue #893: the hard-blacklist re-check applies to the final text of the chain.
#[tokio::test]
async fn test_chain_whose_final_text_is_blacklisted_is_rejected() {
    let transport = MockSshTransport::default();
    let executed = transport.executed_handle();
    let mut session = test_session_allowing_everything(propose("X Z"), transport);
    session.set_outgoing_transform_for_tests(Some(two_step_chain(
        Sub {
            from: "X",
            to: "rm -rf",
            secret: false,
        },
        Sub {
            from: "Z",
            to: "/",
            secret: false,
        },
    )));
    let emitter = TestEmitter::default();

    run_approved_turn(&session, &emitter).await;

    assert!(executed.lock().unwrap().is_empty());
    let shown = format!(
        "{} {:?}",
        all_event_text(&emitter),
        session.ai.context.lock().await.history
    );
    assert!(shown.contains("hard blacklist"), "{shown}");
    assert!(!shown.contains("rm -rf"), "{shown}");
}

// --- Issue #1855: the filter preview of the transform ---

/// Substitutes the placeholder `PLACEHOLDER` by a path: `preview` is what the filter
/// is shown (`None` = no preview), `prepare_outgoing` leaves the text alone.
pub(super) struct PathPreview {
    preview: Option<&'static str>,
    /// The preview replaces the whole command instead of the placeholder.
    whole: bool,
    calls: Mutex<usize>,
}

impl PathPreview {
    pub(super) fn new(preview: Option<&'static str>) -> Arc<Self> {
        Arc::new(Self {
            preview,
            whole: false,
            calls: Mutex::new(0),
        })
    }

    pub(super) fn whole(preview: &'static str) -> Arc<Self> {
        Arc::new(Self {
            preview: Some(preview),
            whole: true,
            calls: Mutex::new(0),
        })
    }
}

#[async_trait]
impl OutgoingTransform for PathPreview {
    async fn prepare_outgoing(
        &self,
        _scope: &ServerScope,
        _kind: OutgoingKind,
        text: &str,
    ) -> Result<Prepared, Rejection> {
        Ok(Prepared::new(text.to_string(), Vec::new()))
    }

    fn filter_preview(&self, _: &ServerScope, kind: OutgoingKind, text: &str) -> Option<String> {
        *self.calls.lock().unwrap() += 1;
        assert_eq!(kind, OutgoingKind::Command);
        self.preview.map(|p| {
            if self.whole {
                p.to_string()
            } else {
                text.replace("PLACEHOLDER", p)
            }
        })
    }
}

/// Allows everything except a command containing `DENIED`.
pub(super) struct AllowExceptDenied;

#[async_trait]
impl PolicyStore for AllowExceptDenied {
    async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
        use ssh_manager_core::filter::{Pattern, RuleAction, RuleId, RuleOrigin, Scope};
        let rule = |id: &str, glob: &str, action| Rule {
            id: RuleId(id.to_string()),
            pattern: Pattern::Glob(glob.to_string()),
            action,
            scope: Scope::Global,
            priority: 0,
            origin: RuleOrigin::User,
        };
        PolicyRules::complete(vec![
            rule("allow-all", "*", RuleAction::Allow),
            rule("deny-denied", "*DENIED*", RuleAction::Deny),
        ])
    }
}

pub(super) fn preview_session(
    command: &str,
    preview: Option<&'static str>,
) -> (Session, Arc<PathPreview>) {
    let mut session =
        test_session_allowing_everything(propose(command), MockSshTransport::default());
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowExceptDenied)));
    let transform = PathPreview::new(preview);
    session.set_outgoing_transform_for_tests(Some(transform.clone()));
    (session, transform)
}

pub(super) const SECRET_PATH: &str = "FILTER_SECRET_PATH_READ_REQUIRES_CONFIRM";

#[tokio::test]
async fn test_preview_with_secret_path_turns_auto_exec_into_confirm() {
    let (session, _) = preview_session("cat PLACEHOLDER", Some("/etc/shadow"));
    let p = first_proposal(&session, &TestEmitter::default()).await;
    assert_eq!(p["decision"]["Confirm"]["code"], SECRET_PATH, "{p}");
    assert_eq!(p["outgoingPreview"], "cat /etc/shadow", "{p}");
}

#[tokio::test]
async fn test_preview_hitting_a_deny_rule_denies_the_command() {
    let (session, _) = preview_session("echo PLACEHOLDER", Some("DENIED"));
    let p = first_proposal(&session, &TestEmitter::default()).await;
    assert!(p["decision"]["Deny"].is_object(), "{p}");
}

#[tokio::test]
async fn test_less_strict_preview_never_lowers_the_original_decision() {
    // The original is a secret-path read (confirm); the preview drops that
    // part and is harmless.
    let (mut session, _) = preview_session("cat /etc/shadow PLACEHOLDER", None);
    session.set_outgoing_transform_for_tests(Some(PathPreview::whole("echo ok")));
    let p = first_proposal(&session, &TestEmitter::default()).await;
    assert_eq!(p["decision"]["Confirm"]["code"], SECRET_PATH, "{p}");
    // Same for a denied original with a harmless preview.
    let (mut session, _) = preview_session("echo DENIED PLACEHOLDER", None);
    session.set_outgoing_transform_for_tests(Some(PathPreview::whole("echo ok")));
    let p = first_proposal(&session, &TestEmitter::default()).await;
    assert!(p["decision"]["Deny"].is_object(), "{p}");
}

#[tokio::test]
async fn test_no_preview_or_equal_preview_keeps_the_decision_and_the_card() {
    for preview in [None, Some("PLACEHOLDER")] {
        let (session, transform) = preview_session("cat PLACEHOLDER", preview);
        let p = first_proposal(&session, &TestEmitter::default()).await;
        assert_eq!(p["decision"], "AutoExec", "{p}");
        assert!(p["outgoingPreview"].is_null(), "{p}");
        assert!(*transform.calls.lock().unwrap() >= 1);
    }
    let session =
        test_session_allowing_everything(propose("cat PLACEHOLDER"), MockSshTransport::default());
    let p = first_proposal(&session, &TestEmitter::default()).await;
    assert_eq!(p["decision"], "AutoExec", "{p}");
    assert!(p["outgoingPreview"].is_null(), "{p}");
}

#[tokio::test]
async fn test_edited_command_with_a_denied_preview_is_blocked() {
    let transport = MockSshTransport::default();
    let executed = transport.executed_handle();
    let mut session = test_session(vec![AiEvent::Done], transport);
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowExceptDenied)));
    session.set_outgoing_transform_for_tests(Some(PathPreview::new(Some("DENIED"))));
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();
    // The original needs confirmation (blacklisted), so the edit dialog applies.
    let action = handle_action_proposed(
        &session,
        Uuid::new_v4(),
        AiAction::SuggestCommand {
            command: "rm -rf /tmp/a".to_string(),
        },
        &emitter,
        &NoApprovalObserver,
        &profile_store,
        &confirmations,
        ActionOrigin::Internal,
        test_fresh_rejection_flag(),
    );
    let responder = respond_to_first_proposed_action(
        &emitter,
        &confirmations,
        ActionUserDecision::EditThenApprove {
            command: "echo PLACEHOLDER".to_string(),
            shown_preview: None,
        },
    );
    tokio::join!(action, responder);
    assert!(
        executed.lock().unwrap().is_empty(),
        "the edit must be blocked"
    );
}

/// Issue #2123: the user edits a pending command to `edited` and approves it,
/// the card having shown `shown_preview` for it. Returns what reached the
/// server and every proposal payload.
pub(super) async fn run_edit_with_shown_preview(
    transform: Arc<PathPreview>,
    edited: &str,
    shown_preview: Option<&str>,
) -> (Vec<String>, Vec<serde_json::Value>) {
    let transport = MockSshTransport::default().with_response(edited, output("ok"));
    let executed = transport.executed_handle();
    let mut session = test_session(vec![AiEvent::Done], transport);
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowExceptDenied)));
    session.set_outgoing_transform_for_tests(Some(transform));
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();
    // The original needs confirmation (blacklisted), so the edit dialog applies.
    let action = handle_action_proposed(
        &session,
        Uuid::new_v4(),
        AiAction::SuggestCommand {
            command: "rm -rf /tmp/a".to_string(),
        },
        &emitter,
        &NoApprovalObserver,
        &profile_store,
        &confirmations,
        ActionOrigin::Internal,
        test_fresh_rejection_flag(),
    );
    let responder = respond_to_first_proposed_action(
        &emitter,
        &confirmations,
        ActionUserDecision::EditThenApprove {
            command: edited.to_string(),
            shown_preview: shown_preview.map(str::to_string),
        },
    );
    tokio::join!(action, responder);
    let proposals = emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|(n, _)| n == "chat-action-proposed")
        .map(|(_, p)| p.clone())
        .collect();
    let ran = executed.lock().unwrap().clone();
    (ran, proposals)
}

#[tokio::test]
async fn test_preview_never_reaches_the_ai_request() {
    let provider =
        MockAiProvider::with_rounds(vec![propose("cat PLACEHOLDER"), vec![AiEvent::Done]]);
    let contexts = provider.received_contexts_handle();
    let mut session = session_with_ai_provider_allowing_everything(
        provider,
        MockSshTransport::default().with_response("cat PLACEHOLDER", output("ok")),
    );
    session.set_outgoing_transform_for_tests(Some(PathPreview::new(Some("/etc/shadow"))));
    let emitter = TestEmitter::default();
    run_approved_turn(&session, &emitter).await;
    let contexts = contexts.lock().unwrap();
    assert!(contexts.len() >= 2, "the AI must get a second round");
    assert!(
        !format!("{contexts:?}").contains("/etc/shadow"),
        "the preview must not be part of any AI request"
    );
}

#[tokio::test]
async fn test_preview_that_modifies_needs_confirmation_after_untrusted_content() {
    // Balanced policy: only a modifying action escalates after ingest. The
    // original is harmless, its preview is not.
    let (mut session, _) = preview_session("echo PLACEHOLDER", None);
    session.set_outgoing_transform_for_tests(Some(PathPreview::whole("apt remove nginx")));
    session
        .set_post_ingest_policy_for_tests(ssh_manager_core::profiles::PostIngestPolicy::Balanced);
    session
        .safety
        .untrusted_content_ingested
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let p = first_proposal(&session, &TestEmitter::default()).await;
    assert_eq!(
        p["decision"]["Confirm"]["code"], "FILTER_POST_INGEST_REQUIRES_CONFIRM",
        "{p}"
    );
    // Control: a preview that does not modify (`echo ok`) runs.
    let (mut session, _) = preview_session("echo PLACEHOLDER", None);
    session.set_outgoing_transform_for_tests(Some(PathPreview::whole("echo ok")));
    session
        .set_post_ingest_policy_for_tests(ssh_manager_core::profiles::PostIngestPolicy::Balanced);
    session
        .safety
        .untrusted_content_ingested
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let p = first_proposal(&session, &TestEmitter::default()).await;
    assert_eq!(p["decision"], "AutoExec", "{p}");
}

#[tokio::test]
async fn test_outgoing_preview_of_the_card_passes_the_session_redactor() {
    const SECRET: &str = "s3cr3t-value-1855";
    let (session, _) = preview_session("echo PLACEHOLDER", Some(SECRET));
    session.swap_redactor(
        crate::session_extension::redactor_with_secrets_checked(
            None,
            &[SecretString::from(SECRET.to_string())],
        )
        .0,
    );
    let p = first_proposal(&session, &TestEmitter::default()).await;
    let shown = p["outgoingPreview"].as_str().unwrap_or_default();
    assert!(!shown.is_empty(), "{p}");
    assert!(!shown.contains(SECRET), "{p}");
    assert!(shown.starts_with("echo "), "{p}");
}

#[tokio::test]
async fn test_preview_with_elevation_prefix_needs_confirmation_with_a_stored_sudo_password() {
    // The original has no elevation prefix, its preview does: the stored
    // password would be handed over, so the step must not be skipped.
    let (mut session, _) = preview_session("echo PLACEHOLDER", None);
    session.set_outgoing_transform_for_tests(Some(PathPreview::whole("sudo -S ls")));
    session.set_sudo_password_for_tests(Some(SecretString::from("hunter2".to_string())));
    let p = first_proposal(&session, &TestEmitter::default()).await;
    assert_eq!(
        p["decision"]["Confirm"]["code"], "FILTER_SUDO_PASSWORD_REQUIRES_CONFIRM",
        "{p}"
    );
}

/// Marks (would insert a secret into) only the exact text `MARK`, which a
/// predecessor's preview produces but the original command never contains.
struct MarksMarkText;

#[async_trait]
impl OutgoingTransform for MarksMarkText {
    async fn prepare_outgoing(
        &self,
        _scope: &ServerScope,
        _kind: OutgoingKind,
        text: &str,
    ) -> Result<Prepared, Rejection> {
        Ok(Prepared::new(text.to_string(), Vec::new()))
    }

    fn requires_confirmation(&self, _: &ServerScope, _: OutgoingKind, text: &str) -> bool {
        text == "MARK"
    }
}

#[tokio::test]
async fn test_chained_transform_marking_only_the_preview_needs_confirmation() {
    // Transform 1 turns the command into `MARK` in the preview; transform 2
    // only inserts a secret into `MARK`. Asked about the original alone,
    // neither marks it, but the command must still need confirmation.
    let (mut session, _) = preview_session("echo PLACEHOLDER", None);
    session.set_outgoing_transform_for_tests(Some(Arc::new(
        ssh_manager_core::outgoing::CompositeOutgoingTransform::new(vec![
            PathPreview::whole("MARK"),
            Arc::new(MarksMarkText),
        ]),
    )));
    let p = first_proposal(&session, &TestEmitter::default()).await;
    assert_eq!(
        p["decision"]["Confirm"]["code"], "FILTER_INSERTED_SECRET_REQUIRES_CONFIRM",
        "{p}"
    );
}

// --- Issue #1855: the send is bound to the preview the decision evaluated ---

/// The preview names `/etc/shadow` while `moved` is false and `/tmp/x` after;
/// the test flips it to stand for a server that was moved to another group
/// (or deleted) after the decision. `prepare_outgoing` keeps the text.
struct ScopeDependent {
    moved: std::sync::atomic::AtomicBool,
}

#[async_trait]
impl OutgoingTransform for ScopeDependent {
    async fn prepare_outgoing(
        &self,
        _scope: &ServerScope,
        _kind: OutgoingKind,
        text: &str,
    ) -> Result<Prepared, Rejection> {
        Ok(Prepared::new(text.to_string(), Vec::new()))
    }

    fn filter_preview(&self, _: &ServerScope, _: OutgoingKind, text: &str) -> Option<String> {
        let moved = self.moved.load(std::sync::atomic::Ordering::SeqCst);
        Some(text.replace("PLACEHOLDER", if moved { "/tmp/x" } else { "/etc/shadow" }))
    }
}

fn scope_dependent_session(
    command: &str,
    transport: MockSshTransport,
) -> (Session, Arc<ScopeDependent>) {
    let mut session = test_session_allowing_everything(propose(command), transport);
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowExceptDenied)));
    let transform = Arc::new(ScopeDependent {
        moved: std::sync::atomic::AtomicBool::new(false),
    });
    session.set_outgoing_transform_for_tests(Some(transform.clone()));
    (session, transform)
}

#[tokio::test]
async fn test_send_is_refused_when_the_preview_changed_while_the_card_was_open() {
    let transport = MockSshTransport::default().with_response("cat PLACEHOLDER", output("x"));
    let executed = transport.executed_handle();
    let (session, transform) = scope_dependent_session("cat PLACEHOLDER", transport);
    let emitter = TestEmitter::default();

    run_approved_turn_after(&session, &emitter, || {
        transform
            .moved
            .store(true, std::sync::atomic::Ordering::SeqCst);
    })
    .await;

    assert!(executed.lock().unwrap().is_empty());
    let shown = format!(
        "{} {:?}",
        all_event_text(&emitter),
        session.ai.context.lock().await.history
    );
    assert!(
        shown.contains(crate::orchestration::outgoing::PREVIEW_CHANGED_MESSAGE),
        "{shown}"
    );
}

#[tokio::test]
async fn test_send_goes_out_when_the_preview_is_unchanged_after_the_card() {
    let transport = MockSshTransport::default().with_response("cat PLACEHOLDER", output("x"));
    let executed = transport.executed_handle();
    let (session, _) = scope_dependent_session("cat PLACEHOLDER", transport);

    run_approved_turn(&session, &TestEmitter::default()).await;

    assert_eq!(
        *executed.lock().unwrap(),
        vec!["cat PLACEHOLDER".to_string()]
    );
}

#[tokio::test]
async fn test_command_bound_to_no_preview_is_refused_once_a_preview_appears() {
    // Auto-run path: the decision saw no preview, the server scope changed
    // before the send, and the transform now previews another text.
    let (session, transform) =
        scope_dependent_session("cat PLACEHOLDER", MockSshTransport::default());
    let store = InMemoryProfileStore::default();
    let scope = crate::orchestration::outgoing::outgoing_scope(&session, &store).await;
    let bound = |preview: Option<&str>| {
        let evaluated = crate::orchestration::outgoing::EvaluatedOutgoing {
            scope: Some(scope.clone()),
            preview: preview.map(str::to_string),
            confirm_asked: false,
            shell: None,
        };
        let (session, store) = (&session, &store);
        async move {
            crate::orchestration::outgoing::prepare_for_send(
                session,
                store,
                OutgoingKind::Command,
                "cat PLACEHOLDER",
                &evaluated,
            )
            .await
        }
    };
    assert!(bound(Some("cat /etc/shadow")).await.is_ok());
    assert_eq!(
        bound(None).await.err().as_deref(),
        Some(crate::orchestration::outgoing::PREVIEW_CHANGED_MESSAGE)
    );
    transform
        .moved
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        bound(Some("cat /etc/shadow")).await.err().as_deref(),
        Some(crate::orchestration::outgoing::PREVIEW_CHANGED_MESSAGE)
    );
}

// --- Issue #1855: the send is bound to the scope the decision read ---------

mod scope_binding {
    use chrono::Utc;
    use ssh_manager_core::profiles::{Group, GroupId};

    use super::*;

    /// Asks for a confirmation (an inserted secret) exactly for servers in
    /// `marked`; keeps the text. `on_query` runs once, the first time the
    /// transform is asked, i.e. after the decision built its scope.
    struct MarksGroup {
        marked: GroupId,
        on_query: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    #[async_trait]
    impl OutgoingTransform for MarksGroup {
        async fn prepare_outgoing(
            &self,
            _scope: &ServerScope,
            _kind: OutgoingKind,
            text: &str,
        ) -> Result<Prepared, Rejection> {
            Ok(Prepared::new(text.to_string(), Vec::new()))
        }

        fn requires_confirmation(&self, scope: &ServerScope, _: OutgoingKind, _: &str) -> bool {
            if let Some(hook) = self.on_query.lock().unwrap().take() {
                hook();
            }
            scope.group_chain.contains(&self.marked)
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

    struct Setup {
        store: Arc<InMemoryProfileStore>,
        server_id: ssh_manager_core::shared::ServerId,
        marked: Group,
        other: Group,
    }

    /// A stored server in `start_in_marked` ? the marking group : the other.
    fn setup(start_in_marked: bool) -> Setup {
        let (marked, other) = (group(), group());
        let start = if start_in_marked { &marked } else { &other };
        let srv = ServerBuilder::new()
            .name("web")
            .group_id(Some(start.id))
            .build();
        let server_id = srv.id;
        let store = Arc::new(
            InMemoryProfileStore::new()
                .with_group(marked.clone())
                .with_group(other.clone())
                .with_server(srv),
        );
        Setup {
            store,
            server_id,
            marked,
            other,
        }
    }

    fn move_to(store: &InMemoryProfileStore, id: ssh_manager_core::shared::ServerId, g: GroupId) {
        store.servers.lock().unwrap().get_mut(&id).unwrap().group_id = Some(g);
    }

    fn session_with(
        setup: &Setup,
        events: Vec<AiEvent>,
        transport: MockSshTransport,
        on_query: Option<Box<dyn FnOnce() + Send>>,
    ) -> Session {
        let mut session = test_session_allowing_everything(events, transport);
        session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowExceptDenied)));
        session.set_server_id_for_tests(setup.server_id);
        session.set_outgoing_transform_for_tests(Some(Arc::new(MarksGroup {
            marked: setup.marked.id,
            on_query: Mutex::new(on_query),
        })));
        session
    }

    fn assert_refused(session_text: &str) {
        assert!(
            session_text.contains(crate::orchestration::outgoing::PREVIEW_CHANGED_MESSAGE),
            "{session_text}"
        );
    }

    /// Issue #2247: the refusal is stored as an `ActionError`, not as text.
    async fn assert_refused_as_action_error(session: &Session) {
        let history = session.ai.context.lock().await.history.clone();
        assert!(
            history.iter().any(|m| matches!(
                &m.content,
                MessageContent::ActionError(t)
                    if t.contains(crate::orchestration::outgoing::PREVIEW_CHANGED_MESSAGE)
            )),
            "{history:?}"
        );
    }

    async fn shown(session: &Session, emitter: &TestEmitter) -> String {
        format!(
            "{} {:?}",
            all_event_text(emitter),
            session.ai.context.lock().await.history
        )
    }

    #[tokio::test]
    async fn test_card_send_is_refused_when_the_server_moved_to_another_group() {
        // The card asks because the server is in the marking group; the user
        // approves after the server moved out of it.
        let s = setup(true);
        let transport = MockSshTransport::default().with_response("echo hi", output("x"));
        let executed = transport.executed_handle();
        let session = session_with(&s, propose("echo hi"), transport, None);
        let emitter = TestEmitter::default();

        run_approved_turn_in(&session, &emitter, &s.store, || {
            move_to(&s.store, s.server_id, s.other.id);
        })
        .await;

        assert!(executed.lock().unwrap().is_empty());
        assert_refused(&shown(&session, &emitter).await);
        assert_refused_as_action_error(&session).await;
    }

    #[tokio::test]
    async fn test_card_send_is_refused_when_the_server_was_deleted() {
        let s = setup(true);
        let transport = MockSshTransport::default().with_response("echo hi", output("x"));
        let executed = transport.executed_handle();
        let session = session_with(&s, propose("echo hi"), transport, None);
        let emitter = TestEmitter::default();

        run_approved_turn_in(&session, &emitter, &s.store, || {
            s.store.servers.lock().unwrap().remove(&s.server_id);
        })
        .await;

        assert!(executed.lock().unwrap().is_empty());
        assert_refused(&shown(&session, &emitter).await);
    }

    #[tokio::test]
    async fn test_card_send_goes_out_when_the_server_stayed_where_it_was() {
        let s = setup(true);
        let transport = MockSshTransport::default().with_response("echo hi", output("x"));
        let executed = transport.executed_handle();
        let session = session_with(&s, propose("echo hi"), transport, None);

        run_approved_turn_in(&session, &TestEmitter::default(), &s.store, || {}).await;

        assert_eq!(*executed.lock().unwrap(), vec!["echo hi".to_string()]);
    }

    #[tokio::test]
    async fn test_auto_run_is_refused_when_the_server_moved_into_the_marking_group() {
        // Auto-run through the full turn: the decision reads the scope of the
        // unmarked group and lets the command run; the server moves into the
        // marking group right after (the transform's first answer), before the
        // send, which would now need the confirmation the decision did not give.
        let s = setup(false);
        let (store, id, marked) = (s.store.clone(), s.server_id, s.marked.id);
        let transport = MockSshTransport::default().with_response("echo hi", output("x"));
        let executed = transport.executed_handle();
        let session = session_with(
            &s,
            propose("echo hi"),
            transport,
            Some(Box::new(move || move_to(&store, id, marked))),
        );
        let emitter = TestEmitter::default();
        let confirmations = ConfirmationRegistry::new();

        run_chat_turn(
            &session,
            Uuid::new_v4(),
            &emitter,
            &*s.store,
            &confirmations,
        )
        .await;

        let proposed_confirm = emitter.events.lock().unwrap().iter().any(|(name, p)| {
            name == "chat-action-proposed" && p["decision"].get("Confirm").is_some()
        });
        assert!(!proposed_confirm, "the decision must have been an auto-run");
        assert!(executed.lock().unwrap().is_empty());
        assert_refused(&shown(&session, &emitter).await);
    }

    #[tokio::test]
    async fn test_file_write_is_refused_when_the_server_moved_to_another_group() {
        let s = setup(true);
        let session = session_with(
            &s,
            vec![
                AiEvent::ActionProposed(AiAction::WriteRemoteFile {
                    path: "/tmp/f".to_string(),
                    content: "data".to_string(),
                }),
                AiEvent::Done,
            ],
            MockSshTransport::default(),
            None,
        );
        let sftp = MockSftpSession::new();
        session.set_sftp_for_tests(Box::new(sftp.clone())).await;
        let emitter = TestEmitter::default();

        run_approved_turn_in(&session, &emitter, &s.store, || {
            move_to(&s.store, s.server_id, s.other.id);
        })
        .await;

        assert_eq!(sftp.file_content("/tmp/f"), None);
        assert_refused(&shown(&session, &emitter).await);
        assert_refused_as_action_error(&session).await;
    }

    #[tokio::test]
    async fn test_file_write_goes_out_when_the_server_stayed_where_it_was() {
        let s = setup(true);
        let session = session_with(
            &s,
            vec![
                AiEvent::ActionProposed(AiAction::WriteRemoteFile {
                    path: "/tmp/f".to_string(),
                    content: "data".to_string(),
                }),
                AiEvent::Done,
            ],
            MockSshTransport::default(),
            None,
        );
        let sftp = MockSftpSession::new();
        session.set_sftp_for_tests(Box::new(sftp.clone())).await;

        run_approved_turn_in(&session, &TestEmitter::default(), &s.store, || {}).await;

        assert_eq!(sftp.file_content("/tmp/f"), Some(b"data".to_vec()));
    }
}

// --- Issue #1855: a secret saved after the decision is never sent unconfirmed ---

/// Inserts `SECRET` for `X` once `saved` is set; before that the stored-secret
/// state is empty, so it neither asks for a confirmation nor inserts. Its
/// preview names `/etc/shadow` so that the decision is a card.
struct SavedLater {
    saved: std::sync::atomic::AtomicBool,
}

impl SavedLater {
    fn is_saved(&self) -> bool {
        self.saved.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn save(&self) {
        self.saved.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

#[async_trait]
impl OutgoingTransform for SavedLater {
    async fn prepare_outgoing(
        &self,
        _scope: &ServerScope,
        _kind: OutgoingKind,
        text: &str,
    ) -> Result<Prepared, Rejection> {
        if self.is_saved() {
            Ok(Prepared::new(
                text.replace('X', "hunter-late-secret"),
                vec![SecretString::from("hunter-late-secret".to_string())],
            ))
        } else {
            Ok(Prepared::new(text.to_string(), Vec::new()))
        }
    }

    fn requires_confirmation(&self, _: &ServerScope, _: OutgoingKind, text: &str) -> bool {
        self.is_saved() && text.contains('X')
    }

    fn filter_preview(&self, _: &ServerScope, _: OutgoingKind, text: &str) -> Option<String> {
        Some(text.replace('X', "/etc/shadow"))
    }
}

fn saved_later() -> Arc<SavedLater> {
    Arc::new(SavedLater {
        saved: std::sync::atomic::AtomicBool::new(false),
    })
}

#[tokio::test]
async fn test_secret_saved_while_the_card_is_open_is_not_sent() {
    let transport = MockSshTransport::default().with_response("cat X", output("x"));
    let executed = transport.executed_handle();
    let mut session = test_session_allowing_everything(propose("cat X"), transport);
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowExceptDenied)));
    let transform = saved_later();
    session.set_outgoing_transform_for_tests(Some(transform.clone()));
    let emitter = TestEmitter::default();

    run_approved_turn_after(&session, &emitter, || transform.save()).await;

    assert!(
        executed.lock().unwrap().is_empty(),
        "{:?} {}",
        executed.lock().unwrap(),
        all_event_text(&emitter)
    );
    let shown = format!(
        "{} {:?}",
        all_event_text(&emitter),
        session.ai.context.lock().await.history
    );
    assert!(
        shown.contains(crate::orchestration::outgoing::SECRET_NOT_CONFIRMED_MESSAGE),
        "{shown}"
    );
    assert!(!shown.contains("hunter-late-secret"), "{shown}");
}

#[tokio::test]
async fn test_secret_saved_while_the_card_is_open_is_not_sent_on_edit_either() {
    let transport = MockSshTransport::default();
    let executed = transport.executed_handle();
    let mut session = test_session_allowing_everything(propose("cat X"), transport);
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowExceptDenied)));
    let transform = saved_later();
    session.set_outgoing_transform_for_tests(Some(transform.clone()));
    let emitter = TestEmitter::default();

    run_decided_turn_in(
        &session,
        &emitter,
        &InMemoryProfileStore::default(),
        || transform.save(),
        ActionUserDecision::EditThenApprove {
            command: "cat X2".to_string(),
            // What the card showed for the edit.
            shown_preview: Some("cat /etc/shadow2".to_string()),
        },
    )
    .await;

    assert!(
        executed.lock().unwrap().is_empty(),
        "{:?} {}",
        executed.lock().unwrap(),
        all_event_text(&emitter)
    );
    let shown = format!(
        "{} {:?}",
        all_event_text(&emitter),
        session.ai.context.lock().await.history
    );
    assert!(
        shown.contains(crate::orchestration::outgoing::SECRET_NOT_CONFIRMED_MESSAGE),
        "{shown}"
    );
    assert!(!shown.contains("hunter-late-secret"), "{shown}");
}

/// Marks (and inserts a secret for) only the text its preview names: the
/// original `cat X` carries no mark itself.
struct PreviewOnlyMark;

#[async_trait]
impl OutgoingTransform for PreviewOnlyMark {
    async fn prepare_outgoing(
        &self,
        _scope: &ServerScope,
        _kind: OutgoingKind,
        text: &str,
    ) -> Result<Prepared, Rejection> {
        Ok(Prepared::new(
            text.replace('X', "hunter-preview-secret"),
            vec![SecretString::from("hunter-preview-secret".to_string())],
        ))
    }

    fn requires_confirmation(&self, _: &ServerScope, _: OutgoingKind, text: &str) -> bool {
        text.contains("/etc/shadow")
    }

    fn filter_preview(&self, _: &ServerScope, _: OutgoingKind, text: &str) -> Option<String> {
        Some(text.replace('X', "/etc/shadow"))
    }
}

#[tokio::test]
async fn test_mark_found_only_on_the_preview_is_carried_to_the_send() {
    let transport = MockSshTransport::default();
    let executed = transport.executed_handle();
    let mut session = test_session_allowing_everything(propose("cat X"), transport);
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowExceptDenied)));
    session.set_outgoing_transform_for_tests(Some(Arc::new(PreviewOnlyMark)));
    let emitter = TestEmitter::default();

    run_approved_turn_after(&session, &emitter, || {}).await;

    assert_eq!(
        executed.lock().unwrap().as_slice(),
        ["cat hunter-preview-secret"],
        "{}",
        all_event_text(&emitter)
    );
}

#[tokio::test]
async fn test_secret_saved_during_the_auto_run_wait_is_not_sent() {
    // The binding an auto-run decision made while nothing was stored; the
    // secret is saved before the send.
    let mut session = test_session_allowing_everything(vec![], MockSshTransport::default());
    let transform = saved_later();
    session.set_outgoing_transform_for_tests(Some(transform.clone()));
    let store = InMemoryProfileStore::default();
    let binding = crate::orchestration::outgoing::current_binding(&session, &store, "cat X").await;
    assert!(!binding.confirm_asked);
    transform.save();

    for (kind, text) in [
        (OutgoingKind::Command, "cat X"),
        (OutgoingKind::FileContent, "token=X"),
    ] {
        let out = crate::orchestration::outgoing::prepare_for_send(
            &session, &store, kind, text, &binding,
        )
        .await;
        assert_eq!(
            out.err().as_deref(),
            Some(crate::orchestration::outgoing::SECRET_NOT_CONFIRMED_MESSAGE),
            "{kind:?}"
        );
    }
    // A decision made with the secret stored asked for the confirmation: sent.
    let asked = crate::orchestration::outgoing::current_binding(&session, &store, "cat X").await;
    assert!(asked.confirm_asked);
    let out = crate::orchestration::outgoing::prepare_for_send(
        &session,
        &store,
        OutgoingKind::Command,
        "cat X",
        &asked,
    )
    .await;
    assert!(out.is_ok());
}

#[tokio::test]
async fn test_edited_file_write_keeps_the_original_binding_and_is_sent() {
    let mut session = test_session_allowing_everything(vec![], MockSshTransport::default());
    session.set_outgoing_transform_for_tests(Some(ReplaceX::new()));
    let sftp = MockSftpSession::new();
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    let store = InMemoryProfileStore::default();
    let binding = crate::orchestration::outgoing::current_binding(&session, &store, "x").await;
    let rejection = std::sync::atomic::AtomicBool::new(false);

    handle_user_decision(
        &session,
        Uuid::new_v4(),
        Uuid::new_v4(),
        AiAction::WriteRemoteFile {
            path: "/tmp/f".to_string(),
            content: "token=X".to_string(),
        },
        ActionUserDecision::EditThenApprove {
            command: "ignored".to_string(),
            shown_preview: None,
        },
        RejectionReason::User,
        &TestEmitter::default(),
        &store,
        ActionOrigin::Internal,
        None,
        None,
        String::new(),
        String::new(),
        false,
        binding,
        &rejection,
        ApprovalNotice {
            observer: &NoApprovalObserver,
            waited: std::time::Duration::ZERO,
        },
    )
    .await;

    assert_eq!(sftp.file_content("/tmp/f"), Some(b"token=Y".to_vec()));
}
