//! Issue #843: a profile-store failure while reading the server tags never
//! lets an `AutoExec` through; "server not stored" keeps today's decision.

use ssh_manager_core::ai::AiEvent;

use crate::events::TestEmitter;
use crate::test_support::log_capture;

use super::super::test_support::*;
use super::*;
use ssh_manager_core::profiles::{Group, GroupId, NoteRevision, NoteTarget, ProfileResult, Server};
use ssh_manager_core::shared::ServerId;

const CMD: &str = "ls -la";

async fn propose(store: &InMemoryProfileStore) -> Vec<(String, serde_json::Value)> {
    propose_as(store, crate::dto::LOCAL_SERVER_ID).await
}

async fn propose_as(
    store: &InMemoryProfileStore,
    server_id: ssh_manager_core::shared::ServerId,
) -> Vec<(String, serde_json::Value)> {
    let mut session = test_session_allowing_everything(
        vec![AiEvent::Done],
        MockSshTransport::default().with_response(CMD, output("ok")),
    );
    session.set_server_id_for_tests(server_id);
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    let handled = handle_action_proposed(
        &session,
        Uuid::new_v4(),
        AiAction::SuggestCommand {
            command: CMD.to_string(),
        },
        &emitter,
        &NoApprovalObserver,
        store,
        &confirmations,
        ActionOrigin::Internal,
        test_fresh_rejection_flag(),
    );
    // A `Confirm` waits for a click: reject it so the call returns.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::select! {
            _ = handled => {}
            _ = async {
                loop {
                    let id = emitter
                        .events
                        .lock()
                        .unwrap()
                        .iter()
                        .find(|(n, _)| n == "chat-action-proposed")
                        .map(|(_, p)| p["actionId"].as_str().unwrap().to_string());
                    if let Some(id) = id {
                        if confirmations
                            .resolve(&id.parse().unwrap(), ActionUserDecision::Deny)
                            .is_ok()
                        {
                            return;
                        }
                    }
                    tokio::task::yield_now().await;
                }
            } => {}
        }
    })
    .await
    .expect("must finish");
    let events = emitter.events.lock().unwrap().clone();
    events
}

fn proposed_decision(events: &[(String, serde_json::Value)]) -> serde_json::Value {
    events
        .iter()
        .find(|(n, _)| n == "chat-action-proposed")
        .map(|(_, p)| p["decision"].clone())
        .expect("proposal event")
}

#[tokio::test]
async fn test_store_failure_reading_tags_turns_allow_into_confirm() {
    log_capture::start_recording();
    let store = InMemoryProfileStore::default();
    store
        .fail_get_server
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let events = propose(&store).await;
    let decision = proposed_decision(&events);
    assert_eq!(
        decision["Confirm"]["code"], "FILTER_SERVER_TAGS_UNAVAILABLE",
        "{decision}"
    );
    assert!(events.iter().all(|(n, _)| n != "chat-action-result"));
    let log = log_capture::recorded_text();
    assert!(
        !log.contains("disk I/O error"),
        "error text must not be logged: {log}"
    );
}

/// Issue #1952: the session's server was deleted while the session was open.
/// Its server-scoped rules (maybe a Deny) went with it, so nothing runs
/// without a click.
#[tokio::test]
async fn test_deleted_server_turns_allow_into_confirm() {
    let store = InMemoryProfileStore::default();
    let events = propose_as(&store, ssh_manager_core::shared::ServerId::new()).await;
    assert_eq!(
        proposed_decision(&events)["Confirm"]["code"],
        "FILTER_SERVER_TAGS_UNAVAILABLE"
    );
    assert!(events.iter().all(|(n, _)| n != "chat-action-result"));
}

/// Policy store that deletes the server while the rules are read: the delete
/// commits between the tags read before and the evaluation.
struct DeletesServerWhenRead {
    store: std::sync::Arc<InMemoryProfileStore>,
    server_id: ssh_manager_core::shared::ServerId,
}

#[async_trait::async_trait]
impl ssh_manager_core::filter::PolicyStore for DeletesServerWhenRead {
    async fn rules_for(
        &self,
        scope: &ssh_manager_core::filter::EffectiveScope,
    ) -> ssh_manager_core::filter::PolicyRules {
        let _ = self.store.delete_server(&self.server_id).await;
        AllowEverythingPolicyStore.rules_for(scope).await
    }
}

/// Issue #1952 (TOCTOU): the row exists when the tags are read, but is gone
/// by the time the rules were evaluated; the allow decision must be reported
/// as resting on unavailable server data.
#[tokio::test]
async fn test_server_deleted_between_tags_and_rules_is_unavailable() {
    let server = ssh_manager_core::testing::ServerBuilder::new().build();
    let id = server.id;
    let store = std::sync::Arc::new(InMemoryProfileStore::default().with_server(server));
    let mut session = test_session_allowing_everything(vec![], MockSshTransport::default());
    session.set_server_id_for_tests(id);
    session.set_filter_engine_for_tests(Box::new(ssh_manager_core::filter::FilterEngine::new(
        DeletesServerWhenRead {
            store: store.clone(),
            server_id: id,
        },
    )));
    let action = AiAction::SuggestCommand {
        command: CMD.to_string(),
    };
    let (trace, unavailable, _) = evaluate_action(&session, &action, store.as_ref()).await;
    assert!(matches!(trace.decision, Decision::AutoExec), "{trace:?}");
    assert!(unavailable);
}

/// Transform whose preview differs from the original and arms the policy
/// store below: the delete then commits while the preview's rules are read,
/// after the row check around the original text's evaluation.
struct ArmingPreview(std::sync::Arc<std::sync::atomic::AtomicBool>);

#[async_trait::async_trait]
impl ssh_manager_core::outgoing::OutgoingTransform for ArmingPreview {
    async fn prepare_outgoing(
        &self,
        _scope: &ssh_manager_core::outgoing::ServerScope,
        _kind: ssh_manager_core::outgoing::OutgoingKind,
        text: &str,
    ) -> Result<ssh_manager_core::outgoing::Prepared, ssh_manager_core::outgoing::Rejection> {
        Ok(ssh_manager_core::outgoing::Prepared::new(
            text.to_string(),
            Vec::new(),
        ))
    }

    fn filter_preview(
        &self,
        _: &ssh_manager_core::outgoing::ServerScope,
        _: ssh_manager_core::outgoing::OutgoingKind,
        text: &str,
    ) -> Option<String> {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        Some(format!("{text} --preview"))
    }
}

struct DeletesServerOnceArmed {
    store: std::sync::Arc<InMemoryProfileStore>,
    server_id: ssh_manager_core::shared::ServerId,
    armed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[async_trait::async_trait]
impl ssh_manager_core::filter::PolicyStore for DeletesServerOnceArmed {
    async fn rules_for(
        &self,
        scope: &ssh_manager_core::filter::EffectiveScope,
    ) -> ssh_manager_core::filter::PolicyRules {
        if self.armed.load(std::sync::atomic::Ordering::SeqCst) {
            let _ = self.store.delete_server(&self.server_id).await;
        }
        AllowEverythingPolicyStore.rules_for(scope).await
    }
}

/// Issue #1855 (TOCTOU, like #1952): a server delete that commits while the
/// outgoing preview's rules are read must still give a `Confirm`.
#[tokio::test]
async fn test_server_deleted_during_preview_evaluation_gives_confirm() {
    let server = ssh_manager_core::testing::ServerBuilder::new().build();
    let id = server.id;
    let store = std::sync::Arc::new(InMemoryProfileStore::default().with_server(server));
    let armed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut session = test_session_allowing_everything(
        vec![AiEvent::Done],
        MockSshTransport::default().with_response(CMD, output("ok")),
    );
    session.set_server_id_for_tests(id);
    session.set_filter_engine_for_tests(Box::new(ssh_manager_core::filter::FilterEngine::new(
        DeletesServerOnceArmed {
            store: store.clone(),
            server_id: id,
            armed: armed.clone(),
        },
    )));
    session.set_outgoing_transform_for_tests(Some(std::sync::Arc::new(ArmingPreview(armed))));
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    let handled = handle_action_proposed(
        &session,
        Uuid::new_v4(),
        AiAction::SuggestCommand {
            command: CMD.to_string(),
        },
        &emitter,
        &NoApprovalObserver,
        store.as_ref(),
        &confirmations,
        ActionOrigin::Internal,
        test_fresh_rejection_flag(),
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::select! {
            _ = handled => {}
            _ = async {
                loop {
                    let id = emitter
                        .events
                        .lock()
                        .unwrap()
                        .iter()
                        .find(|(n, _)| n == "chat-action-proposed")
                        .map(|(_, p)| p["actionId"].as_str().unwrap().to_string());
                    if let Some(id) = id {
                        if confirmations
                            .resolve(&id.parse().unwrap(), ActionUserDecision::Deny)
                            .is_ok()
                        {
                            return;
                        }
                    }
                    tokio::task::yield_now().await;
                }
            } => {}
        }
    })
    .await
    .expect("must finish");
    let events = emitter.events.lock().unwrap().clone();
    assert_eq!(
        proposed_decision(&events)["Confirm"]["code"],
        "FILTER_SERVER_TAGS_UNAVAILABLE"
    );
    assert!(events.iter().all(|(n, _)| n != "chat-action-result"));
}

/// Runs one proposal on `session` against `store` and returns the events;
/// a `Confirm` is rejected so the call returns.
async fn propose_on(
    session: &Session,
    store: &dyn ProfileStore,
) -> Vec<(String, serde_json::Value)> {
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    let handled = handle_action_proposed(
        session,
        Uuid::new_v4(),
        AiAction::SuggestCommand {
            command: CMD.to_string(),
        },
        &emitter,
        &NoApprovalObserver,
        store,
        &confirmations,
        ActionOrigin::Internal,
        test_fresh_rejection_flag(),
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::select! {
            _ = handled => {}
            _ = async {
                loop {
                    let id = emitter
                        .events
                        .lock()
                        .unwrap()
                        .iter()
                        .find(|(n, _)| n == "chat-action-proposed")
                        .map(|(_, p)| p["actionId"].as_str().unwrap().to_string());
                    if let Some(id) = id {
                        if confirmations
                            .resolve(&id.parse().unwrap(), ActionUserDecision::Deny)
                            .is_ok()
                        {
                            return;
                        }
                    }
                    tokio::task::yield_now().await;
                }
            } => {}
        }
    })
    .await
    .expect("must finish");
    let events = emitter.events.lock().unwrap().clone();
    events
}

/// Store whose first `get_server` answers like a read torn by a delete: the
/// row comes back with an empty tag list and the row is gone right after.
/// Everything else goes to the wrapped store.
struct TornFirstRead {
    inner: std::sync::Arc<InMemoryProfileStore>,
    torn: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl ProfileStore for TornFirstRead {
    async fn get_server(&self, id: &ServerId) -> ProfileResult<Server> {
        let mut server = self.inner.get_server(id).await?;
        if !self.torn.swap(true, std::sync::atomic::Ordering::SeqCst) {
            self.inner.delete_server(id).await?;
            server.tags = Vec::new();
        }
        Ok(server)
    }
    async fn get_group(&self, id: &GroupId) -> ProfileResult<Group> {
        self.inner.get_group(id).await
    }
    async fn list_servers(&self) -> ProfileResult<Vec<Server>> {
        self.inner.list_servers().await
    }
    async fn list_groups(&self) -> ProfileResult<Vec<Group>> {
        self.inner.list_groups().await
    }
    async fn create_group(&self, group: &Group) -> ProfileResult<()> {
        self.inner.create_group(group).await
    }
    async fn update_group(&self, group: &Group) -> ProfileResult<()> {
        self.inner.update_group(group).await
    }
    async fn delete_group(&self, id: &GroupId) -> ProfileResult<()> {
        self.inner.delete_group(id).await
    }
    async fn create_server(&self, server: &Server) -> ProfileResult<()> {
        self.inner.create_server(server).await
    }
    async fn update_server(&self, server: &Server) -> ProfileResult<()> {
        self.inner.update_server(server).await
    }
    async fn delete_server(&self, id: &ServerId) -> ProfileResult<()> {
        self.inner.delete_server(id).await
    }
    async fn record_note_revision(&self, revision: &NoteRevision) -> ProfileResult<()> {
        self.inner.record_note_revision(revision).await
    }
    async fn list_note_revisions(&self, target: NoteTarget) -> ProfileResult<Vec<NoteRevision>> {
        self.inner.list_note_revisions(target).await
    }
}

/// Issue #2104 (AC1): a delete that lands between the row and its tags makes
/// the first read return the row without tags. The second read finds the row
/// gone, so the action escalates instead of running with empty tags (which
/// would skip tag-scoped rules, maybe a Deny).
#[tokio::test]
async fn test_delete_between_row_and_tags_gives_confirm_not_empty_tags() {
    let mut server = ssh_manager_core::testing::ServerBuilder::new().build();
    server.tags = vec!["prod".to_string()];
    let id = server.id;
    let store = TornFirstRead {
        inner: std::sync::Arc::new(InMemoryProfileStore::default().with_server(server)),
        torn: std::sync::atomic::AtomicBool::new(false),
    };
    let mut session = test_session_allowing_everything(
        vec![AiEvent::Done],
        MockSshTransport::default().with_response(CMD, output("ok")),
    );
    session.set_server_id_for_tests(id);
    let events = propose_on(&session, &store).await;
    assert_eq!(
        proposed_decision(&events)["Confirm"]["code"],
        "FILTER_SERVER_TAGS_UNAVAILABLE"
    );
    assert!(events.iter().all(|(n, _)| n != "chat-action-result"));
}

/// Like [`DeletesServerOnceArmed`], but the tags change instead.
struct ChangesTagsOnceArmed {
    store: std::sync::Arc<InMemoryProfileStore>,
    server: ssh_manager_core::profiles::Server,
    armed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[async_trait::async_trait]
impl ssh_manager_core::filter::PolicyStore for ChangesTagsOnceArmed {
    async fn rules_for(
        &self,
        scope: &ssh_manager_core::filter::EffectiveScope,
    ) -> ssh_manager_core::filter::PolicyRules {
        if self.armed.load(std::sync::atomic::Ordering::SeqCst) {
            let mut changed = self.server.clone();
            changed.tags = vec!["new-tag".to_string()];
            self.store.update_server(&changed).await.unwrap();
        }
        AllowEverythingPolicyStore.rules_for(scope).await
    }
}

/// Issue #2104: tags that change while the outgoing preview's rules are read
/// are caught by the re-check after the preview, not only after the original
/// text's evaluation.
#[tokio::test]
async fn test_tags_changed_during_preview_evaluation_gives_confirm() {
    let mut server = ssh_manager_core::testing::ServerBuilder::new().build();
    server.tags = vec!["old-tag".to_string()];
    let id = server.id;
    let store = std::sync::Arc::new(InMemoryProfileStore::default().with_server(server.clone()));
    let armed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut session = test_session_allowing_everything(
        vec![AiEvent::Done],
        MockSshTransport::default().with_response(CMD, output("ok")),
    );
    session.set_server_id_for_tests(id);
    session.set_filter_engine_for_tests(Box::new(ssh_manager_core::filter::FilterEngine::new(
        ChangesTagsOnceArmed {
            store: store.clone(),
            server,
            armed: armed.clone(),
        },
    )));
    session.set_outgoing_transform_for_tests(Some(std::sync::Arc::new(ArmingPreview(armed))));
    let events = propose_on(&session, store.as_ref()).await;
    assert_eq!(
        proposed_decision(&events)["Confirm"]["code"],
        "FILTER_SERVER_TAGS_UNAVAILABLE"
    );
    assert!(events.iter().all(|(n, _)| n != "chat-action-result"));
}

/// Policy store that changes the server's tags while the rules are read:
/// tags and rules change together between the first row read and the rule read.
struct ChangesTagsWhenRead {
    store: std::sync::Arc<InMemoryProfileStore>,
    server: ssh_manager_core::profiles::Server,
}

#[async_trait::async_trait]
impl ssh_manager_core::filter::PolicyStore for ChangesTagsWhenRead {
    async fn rules_for(
        &self,
        scope: &ssh_manager_core::filter::EffectiveScope,
    ) -> ssh_manager_core::filter::PolicyRules {
        let mut changed = self.server.clone();
        changed.tags = vec!["new-tag".to_string()];
        self.store.update_server(&changed).await.unwrap();
        AllowEverythingPolicyStore.rules_for(scope).await
    }
}

/// Issue #2104: the second read returns other tags than the first. The rules
/// may belong to the new tags, so the evaluation with the old tags must be
/// reported as resting on unavailable server data (escalate).
#[tokio::test]
async fn test_tags_changed_between_first_read_and_rules_is_unavailable() {
    let mut server = ssh_manager_core::testing::ServerBuilder::new().build();
    server.tags = vec!["old-tag".to_string()];
    let id = server.id;
    let store = std::sync::Arc::new(InMemoryProfileStore::default().with_server(server.clone()));
    let mut session = test_session_allowing_everything(vec![], MockSshTransport::default());
    session.set_server_id_for_tests(id);
    session.set_filter_engine_for_tests(Box::new(ssh_manager_core::filter::FilterEngine::new(
        ChangesTagsWhenRead {
            store: store.clone(),
            server,
        },
    )));
    let action = AiAction::SuggestCommand {
        command: CMD.to_string(),
    };
    let (trace, unavailable, ctx) = evaluate_action(&session, &action, store.as_ref()).await;
    assert!(matches!(trace.decision, Decision::AutoExec), "{trace:?}");
    assert_eq!(ctx.unwrap().tags, vec!["old-tag".to_string()]);
    assert!(unavailable);
}

/// Counter-check: unchanged tags keep the evaluation available.
#[tokio::test]
async fn test_unchanged_tags_stay_available() {
    let mut server = ssh_manager_core::testing::ServerBuilder::new().build();
    server.tags = vec!["old-tag".to_string()];
    let id = server.id;
    let store = InMemoryProfileStore::default().with_server(server);
    let mut session = test_session_allowing_everything(vec![], MockSshTransport::default());
    session.set_server_id_for_tests(id);
    let action = AiAction::SuggestCommand {
        command: CMD.to_string(),
    };
    let (_, unavailable, _) = evaluate_action(&session, &action, &store).await;
    assert!(!unavailable);
}

/// Counter-check: the local pseudo-server has no row and keeps its decision
/// (auto run).
#[tokio::test]
async fn test_server_not_found_keeps_auto_exec() {
    let store = InMemoryProfileStore::default();
    let events = propose(&store).await;
    assert_eq!(proposed_decision(&events), serde_json::json!("AutoExec"));
}

/// Issue #843: the redaction notice is sent once per flag.
#[test]
fn test_redaction_incomplete_notice_is_sent_once() {
    let session = test_session_allowing_everything(vec![], MockSshTransport::default());
    let emitter = TestEmitter::default();
    let count = |emitter: &TestEmitter| {
        emitter
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, p)| p["code"] == "REDACTION_INCOMPLETE")
            .count()
    };
    announce_second_opinion_setup_failure(&session, Uuid::new_v4(), &emitter);
    assert_eq!(count(&emitter), 0, "no notice without the flag");
    session
        .safety
        .redaction_incomplete_notice_pending
        .store(true, std::sync::atomic::Ordering::SeqCst);
    announce_second_opinion_setup_failure(&session, Uuid::new_v4(), &emitter);
    announce_second_opinion_setup_failure(&session, Uuid::new_v4(), &emitter);
    assert_eq!(count(&emitter), 1);
}
