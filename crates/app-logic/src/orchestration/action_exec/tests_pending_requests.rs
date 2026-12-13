//! Issue #1709: a confirmation that waits for the user is reported to the
//! pending-request notifier exactly once (`request_pending`, then
//! `request_ended`), on every way it can end — and never when nobody is
//! asked (filter deny, automatic run).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ssh_manager_core::ai::AiEvent;
use ssh_manager_core::filter::{
    EffectiveScope, FilterEngine, Pattern, PolicyRules, PolicyStore, Rule, RuleAction, RuleId,
    RuleOrigin, Scope,
};
use ssh_manager_core::profiles::AiAction;

use crate::confirmation::ConfirmationRegistry;
use crate::dto::{ActionOrigin, ActionUserDecision};
use crate::events::TestEmitter;
use crate::pending_request_notifier::{
    ActionCategory, PendingRequestKind, PendingRequestNotifier, PendingRequestReporting,
    RecordingPendingRequestNotifier, RequestSource,
};
use crate::session::Session;
use crate::state::{ActionId, SessionId};

use super::super::test_support::{
    output, test_fresh_rejection_flag, test_session, InMemoryProfileStore, MockSshTransport,
};
use super::{handle_action_proposed, NoApprovalObserver};

const TEST_TIMEOUT: Duration = Duration::from_secs(5);

struct Rules(Vec<Rule>);
#[async_trait]
impl PolicyStore for Rules {
    async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
        PolicyRules::complete(self.0.clone())
    }
}

fn rule(glob: &str, action: RuleAction) -> Rule {
    Rule {
        id: RuleId(format!("r-{glob}")),
        pattern: Pattern::Glob(glob.to_string()),
        action,
        scope: Scope::Global,
        priority: 0,
        origin: RuleOrigin::User,
    }
}

struct Fixture {
    session: Arc<Session>,
    recorder: Arc<RecordingPendingRequestNotifier>,
    emitter: Arc<TestEmitter>,
    profile_store: Arc<InMemoryProfileStore>,
    confirmations: Arc<ConfirmationRegistry<ActionId, ActionUserDecision>>,
    session_id: SessionId,
}

impl Fixture {
    fn with_rules(rules: Vec<Rule>) -> Self {
        let recorder: Arc<RecordingPendingRequestNotifier> = Arc::new(Default::default());
        let notifier: Arc<dyn PendingRequestNotifier> = recorder.clone();
        let mut session = test_session(
            vec![AiEvent::Done],
            MockSshTransport::default().with_response("uptime", output("ok")),
        )
        .with_pending_request_reporting(Some(PendingRequestReporting::new(
            notifier,
            "web-01".to_string(),
        )));
        if !rules.is_empty() {
            session.set_filter_engine_for_tests(Box::new(FilterEngine::new(Rules(rules))));
        }
        Self {
            session: Arc::new(session),
            recorder,
            emitter: Arc::new(TestEmitter::default()),
            profile_store: Arc::new(Default::default()),
            confirmations: Arc::new(ConfirmationRegistry::new()),
            session_id: uuid::Uuid::new_v4(),
        }
    }

    /// Without rules every command needs a confirmation.
    fn new() -> Self {
        Self::with_rules(Vec::new())
    }

    fn spawn(&self, command: &str, origin: ActionOrigin) -> tokio::task::JoinHandle<bool> {
        let session = self.session.clone();
        let profile_store = self.profile_store.clone();
        let confirmations = self.confirmations.clone();
        let emitter = self.emitter.clone();
        let session_id = self.session_id;
        let command = command.to_string();
        tokio::spawn(async move {
            handle_action_proposed(
                &session,
                session_id,
                AiAction::SuggestCommand { command },
                emitter.as_ref(),
                &NoApprovalObserver,
                profile_store.as_ref(),
                confirmations.as_ref(),
                origin,
                test_fresh_rejection_flag(),
            )
            .await
        })
    }

    /// Waits until the confirmation waits (the tab indicator is set).
    async fn waiting_action(&self) -> ActionId {
        tokio::time::timeout(TEST_TIMEOUT, async {
            loop {
                if let Some(id) = *ssh_manager_core::sync::lock_tolerating_poison(
                    &self.session.conn.pending_action,
                ) {
                    return id;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the confirmation never started waiting")
    }

    /// Asserts exactly one pending report followed by exactly one end.
    fn assert_reported_once(&self) -> crate::pending_request_notifier::PendingRequest {
        let pending = self.recorder.pending();
        assert_eq!(pending.len(), 1, "one request_pending");
        assert_eq!(
            self.recorder.ended(),
            vec![pending[0].id],
            "one request_ended"
        );
        pending.into_iter().next().expect("one pending")
    }

    async fn finish(&self, task: tokio::task::JoinHandle<bool>) {
        tokio::time::timeout(TEST_TIMEOUT, task)
            .await
            .expect("the task must end")
            .expect("the task must not panic");
    }
}

#[tokio::test]
async fn test_approved_confirmation_reports_pending_then_ended_once() {
    let fx = Fixture::new();
    let task = fx.spawn("uptime", ActionOrigin::Internal);
    let id = fx.waiting_action().await;
    assert_eq!(fx.recorder.pending().len(), 1);
    assert!(fx.recorder.ended().is_empty(), "still waiting");
    fx.confirmations
        .resolve(&id, ActionUserDecision::Approve)
        .expect("open");
    fx.finish(task).await;
    let request = fx.assert_reported_once();
    assert_eq!(
        request.kind,
        PendingRequestKind::ActionConfirmation(ActionCategory::Command)
    );
    assert_eq!(request.server_name, "web-01");
    assert_eq!(request.source, RequestSource::AiChat);
    assert_eq!(request.tab, Some(fx.session_id));
}

#[tokio::test]
async fn test_denied_confirmation_reports_ended_once() {
    let fx = Fixture::new();
    let task = fx.spawn("uptime", ActionOrigin::Internal);
    let id = fx.waiting_action().await;
    fx.confirmations
        .resolve(&id, ActionUserDecision::Deny)
        .expect("open");
    fx.finish(task).await;
    fx.assert_reported_once();
}

#[tokio::test]
async fn test_reconnect_denial_reports_ended_once() {
    let fx = Fixture::new();
    let task = fx.spawn("uptime", ActionOrigin::Internal);
    let id = fx.waiting_action().await;
    fx.confirmations
        .resolve(&id, ActionUserDecision::DenyReconnect)
        .expect("open");
    fx.finish(task).await;
    fx.assert_reported_once();
}

#[tokio::test]
async fn test_tab_close_reports_ended_once() {
    let fx = Fixture::new();
    let task = fx.spawn("uptime", ActionOrigin::Internal);
    fx.waiting_action().await;
    crate::session::reject_pending_confirmation_on_close(
        fx.session_id,
        Some(&fx.session),
        &crate::mcp_sessions::McpSessionRegistry::new(),
        &fx.confirmations,
    );
    fx.finish(task).await;
    fx.assert_reported_once();
}

#[tokio::test]
async fn test_dropped_future_reports_ended_once() {
    let fx = Fixture::new();
    let task = fx.spawn("uptime", ActionOrigin::Internal);
    fx.waiting_action().await;
    task.abort();
    let _ = task.await;
    fx.assert_reported_once();
}

#[tokio::test(start_paused = true)]
async fn test_timeout_reports_ended_once() {
    let fx = Fixture::new();
    let task = fx.spawn("uptime", ActionOrigin::Internal);
    fx.waiting_action().await;
    tokio::time::advance(super::PENDING_ACTION_CONFIRM_TIMEOUT + Duration::from_secs(1)).await;
    fx.finish(task).await;
    fx.assert_reported_once();
}

#[tokio::test]
async fn test_mcp_confirmation_names_the_client_as_source() {
    let fx = Fixture::new();
    let task = fx.spawn(
        "uptime",
        ActionOrigin::Mcp {
            client_name: Some("agent-x".to_string()),
        },
    );
    let id = fx.waiting_action().await;
    fx.confirmations
        .resolve(&id, ActionUserDecision::Deny)
        .expect("open");
    fx.finish(task).await;
    let request = fx.assert_reported_once();
    assert_eq!(
        request.source,
        RequestSource::Mcp {
            client_name: Some("agent-x".to_string())
        }
    );
}

#[tokio::test]
async fn test_filter_deny_and_automatic_run_report_nothing() {
    let fx = Fixture::with_rules(vec![
        rule("uptime", RuleAction::Allow),
        rule("iptables *", RuleAction::Deny),
    ]);
    let denied = fx.spawn("iptables -F", ActionOrigin::Internal);
    fx.finish(denied).await;
    let allowed = fx.spawn("uptime", ActionOrigin::Internal);
    fx.finish(allowed).await;
    assert!(
        fx.recorder.calls().is_empty(),
        "no request_pending without a confirmation: {:?}",
        fx.recorder.calls()
    );
}
