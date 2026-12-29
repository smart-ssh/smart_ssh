//! Issue #843: a profile-store failure while reading the server tags never
//! lets an `AutoExec` through; "server not stored" keeps today's decision.

use ssh_manager_core::ai::AiEvent;

use crate::events::TestEmitter;
use crate::test_support::log_capture;

use super::super::test_support::*;
use super::tests_activity::{observed, WAIT};
use super::*;
use crate::activity::{ActivityDecisionOutcome, ActivityEventKind};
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
    announce_session_setup_notices(&session, Uuid::new_v4(), &emitter);
    assert_eq!(count(&emitter), 0, "no notice without the flag");
    session
        .safety
        .redaction_incomplete_notice_pending
        .store(true, std::sync::atomic::Ordering::SeqCst);
    announce_session_setup_notices(&session, Uuid::new_v4(), &emitter);
    announce_session_setup_notices(&session, Uuid::new_v4(), &emitter);
    assert_eq!(count(&emitter), 1);
}

// --- Issue #2258: the scope is checked again after the second opinion -------

mod after_second_opinion {
    use std::sync::Arc;

    use ssh_manager_core::ai::{AiProvider, RedactedContext};
    use ssh_manager_core::profiles::ProfileStore;
    use tokio::sync::Notify;

    use super::*;

    /// Answers a harmless verdict, but only once the test releases it: the
    /// server can be changed provably while the second opinion is pending.
    struct GatedProvider {
        entered: Arc<Notify>,
        release: Arc<Notify>,
    }

    impl AiProvider for GatedProvider {
        fn send(
            &self,
            _context: RedactedContext,
        ) -> std::pin::Pin<Box<dyn futures::Stream<Item = AiEvent> + Send>> {
            let entered = self.entered.clone();
            let release = self.release.clone();
            Box::pin(futures::stream::once(async move {
                entered.notify_one();
                release.notified().await;
                AiEvent::TextDelta("yellow: harmless".to_string())
            }))
        }
    }

    #[derive(Clone, Copy)]
    enum Change {
        None,
        Tags,
        Delete,
    }

    struct Outcome {
        events: Vec<(String, serde_json::Value)>,
        escalated: bool,
    }

    fn count(events: &[(String, serde_json::Value)], name: &str) -> usize {
        events.iter().filter(|(n, _)| n == name).count()
    }

    /// Proposes `CMD` on a stored server with a pending second opinion; applies
    /// `change` (and a stop if `stop`) while it waits. After an escalation the
    /// confirmation is answered with `click` right when the event arrives.
    async fn run(change: Change, stop: bool, click: ActionUserDecision) -> Outcome {
        Box::pin(run_as(change, stop, click, ActionOrigin::Internal, false)).await
    }

    async fn run_as(
        change: Change,
        stop: bool,
        click: ActionUserDecision,
        origin: ActionOrigin,
        // The transport lock stays taken until the escalation is shown: only a
        // check made before the run can escalate then.
        hold_transport: bool,
    ) -> Outcome {
        let mut server = ssh_manager_core::testing::ServerBuilder::new().build();
        server.tags = vec!["old-tag".to_string()];
        let id = server.id;
        let store = Arc::new(InMemoryProfileStore::default().with_server(server.clone()));
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let mut session = test_session_allowing_everything(
            vec![AiEvent::Done],
            MockSshTransport::default().with_response(CMD, output("ok")),
        );
        session.set_server_id_for_tests(id);
        session.set_risk_second_opinion_provider_for_tests(Some(Box::new(GatedProvider {
            entered: entered.clone(),
            release: release.clone(),
        })));
        session.set_risk_second_opinion_budget_for_tests(Some(Arc::new(
            ai_providers::ProviderBudgetGuard::new(),
        )));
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
            origin,
            test_fresh_rejection_flag(),
        );
        let transport_guard = if hold_transport {
            Some(session.transport.lock().await)
        } else {
            None
        };
        let driver = async {
            entered.notified().await;
            match change {
                Change::None => {}
                Change::Tags => {
                    let mut changed = server.clone();
                    changed.tags = vec!["new-tag".to_string()];
                    store.update_server(&changed).await.unwrap();
                }
                Change::Delete => {
                    store.delete_server(&id).await.unwrap();
                }
            }
            if stop {
                session.request_auto_continue_stop();
            }
            release.notify_one();
            if matches!(change, Change::None) || stop {
                return;
            }
            loop {
                let escalated = emitter
                    .events
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|(n, _)| n == "action-decision-escalated")
                    .map(|(_, p)| p.clone());
                if let Some(p) = escalated {
                    assert_eq!(p["code"], "FILTER_SERVER_TAGS_UNAVAILABLE", "{p}");
                    confirmations
                        .resolve(&p["actionId"].as_str().unwrap().parse().unwrap(), click)
                        .expect("registered before the event (Spec 0092, A3.2)");
                    drop(transport_guard);
                    return;
                }
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(handled, driver)
        })
        .await
        .expect("must finish");
        let events = emitter.events.lock().unwrap().clone();
        let escalated = count(&events, "action-decision-escalated") == 1;
        Outcome { events, escalated }
    }

    #[tokio::test]
    async fn test_tags_changed_while_second_opinion_pending_needs_confirmation() {
        let out = Box::pin(run(Change::Tags, false, ActionUserDecision::Deny)).await;
        assert!(out.escalated, "{:?}", out.events);
        assert_eq!(
            count(&out.events, "chat-action-result"),
            0,
            "{:?}",
            out.events
        );
    }

    /// The check right after the second opinion, not the one under the run's
    /// locks: the transport lock is taken, so the run could not even start.
    #[tokio::test]
    async fn test_the_check_after_the_second_opinion_escalates_before_the_run_starts() {
        let out = Box::pin(run_as(
            Change::Tags,
            false,
            ActionUserDecision::Deny,
            ActionOrigin::Internal,
            true,
        ))
        .await;
        assert!(out.escalated, "{:?}", out.events);
        assert_eq!(
            count(&out.events, "chat-action-result"),
            0,
            "{:?}",
            out.events
        );
    }

    #[tokio::test]
    async fn test_server_deleted_while_second_opinion_pending_needs_confirmation() {
        let out = Box::pin(run(Change::Delete, false, ActionUserDecision::Deny)).await;
        assert!(out.escalated, "{:?}", out.events);
        assert_eq!(
            count(&out.events, "chat-action-result"),
            0,
            "{:?}",
            out.events
        );
    }

    #[tokio::test]
    async fn test_scope_escalation_can_be_approved_right_after_the_event() {
        let out = Box::pin(run(Change::Tags, false, ActionUserDecision::Approve)).await;
        assert!(out.escalated, "{:?}", out.events);
        assert_eq!(
            count(&out.events, "chat-action-result"),
            1,
            "{:?}",
            out.events
        );
    }

    #[tokio::test]
    async fn test_unchanged_server_runs_after_second_opinion_without_dialog() {
        let out = Box::pin(run(Change::None, false, ActionUserDecision::Deny)).await;
        assert!(!out.escalated, "{:?}", out.events);
        assert_eq!(
            count(&out.events, "chat-action-result"),
            1,
            "{:?}",
            out.events
        );
    }

    #[tokio::test]
    async fn test_stop_during_the_wait_skips_without_confirmation() {
        let out = Box::pin(run(Change::Tags, true, ActionUserDecision::Deny)).await;
        assert!(!out.escalated, "{:?}", out.events);
        let (_, result) = out
            .events
            .iter()
            .find(|(n, _)| n == "chat-action-result")
            .expect("skipped action is reported as cancelled");
        assert_eq!(result["result"]["cancelled"], serde_json::json!(true));
    }

    /// Without a second opinion nothing waits, so an unchanged server runs as before.
    #[tokio::test]
    async fn test_unchanged_server_without_second_opinion_runs() {
        let mut server = ssh_manager_core::testing::ServerBuilder::new().build();
        server.tags = vec!["t".to_string()];
        let id = server.id;
        let store = InMemoryProfileStore::default().with_server(server);
        let mut session = test_session_allowing_everything(
            vec![AiEvent::Done],
            MockSshTransport::default().with_response(CMD, output("ok")),
        );
        session.set_server_id_for_tests(id);
        let events = propose_on(&session, &store).await;
        assert_eq!(proposed_decision(&events), serde_json::json!("AutoExec"));
        assert_eq!(count(&events, "chat-action-result"), 1, "{events:?}");
    }
}

// --- Issue #2258: the scope is checked again with the lock held -------------

/// The automatic run waits for the transport lock (command) or the SFTP lock
/// (file read) after the last check of the decision. The tags change while the
/// lock is held by someone else; nothing may be sent then, and the action
/// takes the confirmation path.
mod with_the_lock_held {
    use std::sync::Arc;

    use ssh_manager_core::profiles::ProfileStore;
    use ssh_manager_core::ssh::mock::MockSftpSession;

    use super::*;

    const PATH: &str = "/etc/app.conf";

    #[derive(Clone, Copy)]
    enum Held {
        Transport,
        Sftp,
    }

    struct Outcome {
        events: Vec<(String, serde_json::Value)>,
        sent: usize,
        sftp_calls: Vec<String>,
        /// The decisions of the activity log (and ledger), in order.
        decisions: Vec<ActivityDecisionOutcome>,
    }

    fn count(events: &[(String, serde_json::Value)], name: &str) -> usize {
        events.iter().filter(|(n, _)| n == name).count()
    }

    async fn run(held: Held, change_tags: bool, click: ActionUserDecision) -> Outcome {
        Box::pin(run_with_stop(held, change_tags, false, click)).await
    }

    /// `stop`: the Stop button is pressed together with the tag change.
    async fn run_with_stop(
        held: Held,
        change_tags: bool,
        stop: bool,
        click: ActionUserDecision,
    ) -> Outcome {
        let mut server = ssh_manager_core::testing::ServerBuilder::new().build();
        server.tags = vec!["old-tag".to_string()];
        let id = server.id;
        let store = Arc::new(InMemoryProfileStore::default().with_server(server.clone()));
        let transport = MockSshTransport::default().with_response(CMD, output("ok"));
        let executed = transport.executed_handle();
        let mut session = test_session_allowing_everything(vec![AiEvent::Done], transport);
        session.set_server_id_for_tests(id);
        let sftp = MockSftpSession::new().with_file(PATH, b"data".to_vec());
        session.set_sftp_for_tests(Box::new(sftp.clone())).await;
        let (session, activity) = observed(session);
        let action = match held {
            Held::Transport => AiAction::SuggestCommand {
                command: CMD.to_string(),
            },
            Held::Sftp => AiAction::ReadRemoteFile {
                path: PATH.to_string(),
            },
        };
        let emitter = TestEmitter::default();
        let confirmations = ConfirmationRegistry::new();
        let handled = handle_action_proposed(
            &session,
            Uuid::new_v4(),
            action,
            &emitter,
            &NoApprovalObserver,
            store.as_ref(),
            &confirmations,
            ActionOrigin::Internal,
            test_fresh_rejection_flag(),
        );
        // Held from before the proposal: the decision's own checks pass, then
        // the run waits for the lock.
        let mut transport_guard = None;
        let mut sftp_guard = None;
        match held {
            Held::Transport => transport_guard = Some(session.transport.lock().await),
            Held::Sftp => sftp_guard = Some(session.lock_sftp().await),
        }
        let driver = async {
            // Single-threaded runtime: once the proposal shows, the call is
            // parked on the lock or about to be.
            while count(&emitter.events.lock().unwrap(), "chat-action-proposed") == 0 {
                tokio::task::yield_now().await;
            }
            for _ in 0..50 {
                tokio::task::yield_now().await;
            }
            let seen = emitter.events.lock().unwrap().clone();
            assert_eq!(
                count(&seen, "chat-action-result"),
                0,
                "the run must still wait for the lock: {seen:?}"
            );
            if change_tags {
                let mut changed = server.clone();
                changed.tags = vec!["new-tag".to_string()];
                store.update_server(&changed).await.unwrap();
            }
            if stop {
                session.request_auto_continue_stop();
            }
            drop((transport_guard, sftp_guard));
            if !change_tags || stop {
                return;
            }
            loop {
                let escalated = emitter
                    .events
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|(n, _)| n == "action-decision-escalated")
                    .map(|(_, p)| p.clone());
                if let Some(p) = escalated {
                    assert_eq!(p["code"], "FILTER_SERVER_TAGS_UNAVAILABLE", "{p}");
                    confirmations
                        .resolve(&p["actionId"].as_str().unwrap().parse().unwrap(), click)
                        .expect("registered before the event (Spec 0092, A3.2)");
                    return;
                }
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(handled, driver)
        })
        .await
        .unwrap_or_else(|_| panic!("must finish: {:?}", emitter.events.lock().unwrap()));
        let events = emitter.events.lock().unwrap().clone();
        let sent = executed.lock().unwrap().len();
        session
            .emit_session_ended(crate::activity::SessionEndReason::Closed)
            .await;
        let mut decisions = Vec::new();
        loop {
            match activity
                .recv_timeout(WAIT)
                .expect("session end arrives")
                .kind
            {
                ActivityEventKind::Decision { outcome, .. } => decisions.push(outcome),
                ActivityEventKind::SessionEnded { .. } => break,
                _ => {}
            }
        }
        Outcome {
            events,
            sent,
            sftp_calls: sftp.calls(),
            decisions,
        }
    }

    #[tokio::test]
    async fn test_tags_changed_while_waiting_for_the_transport_lock_sends_nothing() {
        let out = Box::pin(run(Held::Transport, true, ActionUserDecision::Deny)).await;
        assert_eq!(out.sent, 0, "{:?}", out.events);
        assert_eq!(count(&out.events, "action-decision-escalated"), 1);
        assert_eq!(
            count(&out.events, "chat-action-result"),
            0,
            "{:?}",
            out.events
        );
    }

    #[tokio::test]
    async fn test_tags_changed_while_waiting_for_the_transport_lock_can_be_approved() {
        let out = Box::pin(run(Held::Transport, true, ActionUserDecision::Approve)).await;
        assert_eq!(out.sent, 1, "{:?}", out.events);
        assert_eq!(
            count(&out.events, "chat-action-result"),
            1,
            "{:?}",
            out.events
        );
    }

    #[tokio::test]
    async fn test_tags_changed_while_waiting_for_the_sftp_lock_reads_nothing() {
        let out = Box::pin(run(Held::Sftp, true, ActionUserDecision::Deny)).await;
        assert!(out.sftp_calls.is_empty(), "{:?}", out.sftp_calls);
        assert_eq!(count(&out.events, "action-decision-escalated"), 1);
        assert_eq!(
            count(&out.events, "chat-action-result"),
            0,
            "{:?}",
            out.events
        );
    }

    #[tokio::test]
    async fn test_unchanged_tags_run_after_the_wait_for_either_lock() {
        for held in [Held::Transport, Held::Sftp] {
            let out = Box::pin(run(held, false, ActionUserDecision::Deny)).await;
            assert_eq!(count(&out.events, "action-decision-escalated"), 0);
            assert_eq!(
                count(&out.events, "chat-action-result"),
                1,
                "{:?}",
                out.events
            );
        }
    }

    #[tokio::test]
    async fn test_stop_during_the_lock_wait_skips_without_confirmation() {
        for held in [Held::Transport, Held::Sftp] {
            let out = Box::pin(run_with_stop(held, true, true, ActionUserDecision::Approve)).await;
            assert_eq!(out.sent, 0, "{:?}", out.events);
            assert_eq!(count(&out.events, "action-decision-escalated"), 0);
            let (_, result) = out
                .events
                .iter()
                .find(|(n, _)| n == "chat-action-result")
                .expect("skipped action is reported as cancelled");
            assert_eq!(result["result"]["cancelled"], serde_json::json!(true));
        }
    }

    /// An action turned into a confirmation was never approved automatically:
    /// the log shows the user's decision only; an action that ran shows the
    /// automatic approval once.
    #[tokio::test]
    async fn test_automatic_approval_is_recorded_only_for_a_run_that_started() {
        let lost = Box::pin(run(Held::Transport, true, ActionUserDecision::Deny)).await;
        assert!(
            !lost
                .decisions
                .contains(&ActivityDecisionOutcome::AutoApproved),
            "{:?}",
            lost.decisions
        );
        let approved = Box::pin(run(Held::Transport, true, ActionUserDecision::Approve)).await;
        assert!(
            !approved
                .decisions
                .contains(&ActivityDecisionOutcome::AutoApproved),
            "{:?}",
            approved.decisions
        );
        let held = Box::pin(run(Held::Transport, false, ActionUserDecision::Deny)).await;
        assert_eq!(
            held.decisions
                .iter()
                .filter(|d| **d == ActivityDecisionOutcome::AutoApproved)
                .count(),
            1,
            "{:?}",
            held.decisions
        );
    }

    /// The size check and the read take the SFTP lock one after the other; the
    /// tags change in between, so the read needs its own check.
    #[tokio::test]
    async fn test_tags_changed_between_the_stat_and_the_read_reads_nothing() {
        let mut server = ssh_manager_core::testing::ServerBuilder::new().build();
        server.tags = vec!["old-tag".to_string()];
        let id = server.id;
        let store = Arc::new(InMemoryProfileStore::default().with_server(server.clone()));
        let sftp = {
            let store = store.clone();
            MockSftpSession::new()
                .with_file(PATH, b"data".to_vec())
                .with_on_stat(move || {
                    let mut changed = server.clone();
                    changed.tags = vec!["new-tag".to_string()];
                    futures::executor::block_on(store.update_server(&changed)).unwrap();
                })
        };
        let mut session =
            test_session_allowing_everything(vec![AiEvent::Done], MockSshTransport::default());
        session.set_server_id_for_tests(id);
        session.set_sftp_for_tests(Box::new(sftp.clone())).await;
        let emitter = TestEmitter::default();
        let confirmations = ConfirmationRegistry::new();
        let handled = handle_action_proposed(
            &session,
            Uuid::new_v4(),
            AiAction::ReadRemoteFile {
                path: PATH.to_string(),
            },
            &emitter,
            &NoApprovalObserver,
            store.as_ref(),
            &confirmations,
            ActionOrigin::Internal,
            test_fresh_rejection_flag(),
        );
        let driver = async {
            loop {
                let escalated = emitter
                    .events
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|(n, _)| n == "action-decision-escalated")
                    .map(|(_, p)| p.clone());
                if let Some(p) = escalated {
                    assert_eq!(p["code"], "FILTER_SERVER_TAGS_UNAVAILABLE", "{p}");
                    confirmations
                        .resolve(
                            &p["actionId"].as_str().unwrap().parse().unwrap(),
                            ActionUserDecision::Deny,
                        )
                        .expect("registered before the event (Spec 0092, A3.2)");
                    return;
                }
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(handled, driver)
        })
        .await
        .expect("must finish");
        let events = emitter.events.lock().unwrap().clone();
        assert_eq!(count(&events, "chat-action-result"), 0, "{events:?}");
        assert!(
            sftp.calls().iter().all(|c| !c.starts_with("read")),
            "{:?}",
            sftp.calls()
        );
    }
}
