//! Issue #2262: an edited command meets the same fail-closed checks as a new
//! proposal. Without readable rules and unchanged, readable server data it is
//! not run, and the refusal is recorded with a reason and a code.

use async_trait::async_trait;
use ssh_manager_core::ai::AiEvent;
use ssh_manager_core::filter::{EffectiveScope, FilterEngine, PolicyRules, PolicyStore};
use ssh_manager_core::shared::ServerId;
use uuid::Uuid;

use crate::events::TestEmitter;

use super::super::test_support::*;
use super::*;

const EDITED: &str = "echo ok";

/// What the edit produced: the executed commands, the rejection flag and the
/// events.
struct EditResult {
    ran: Vec<String>,
    rejected: bool,
    events: Vec<(String, serde_json::Value)>,
    activity: Vec<crate::activity::ActivityEventKind>,
}

impl EditResult {
    /// The code of the `Deny` the blocked edit was shown with.
    fn blocked_code(&self) -> Option<String> {
        self.events
            .iter()
            .filter(|(n, _)| n == "chat-action-proposed")
            .find_map(|(_, p)| p["decision"]["Deny"]["code"].as_str().map(str::to_string))
    }
    fn blocked_reason(&self) -> String {
        self.events
            .iter()
            .filter(|(n, _)| n == "chat-action-proposed")
            .find_map(|(_, p)| p["decision"]["Deny"]["reason"].as_str().map(str::to_string))
            .unwrap_or_default()
    }
}

async fn edit(
    server_id: Option<ServerId>,
    policy: impl PolicyStore + Send + Sync + 'static,
    store: &dyn ProfileStore,
) -> EditResult {
    let transport = MockSshTransport::default().with_response(EDITED, output("ok"));
    let executed = transport.executed_handle();
    let mut session = test_session(vec![AiEvent::Done], transport);
    if let Some(id) = server_id {
        session.set_server_id_for_tests(id);
    }
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(policy)));
    let (session, probe) = with_activity_probe(session);
    let emitter = TestEmitter::default();
    let rejection = std::sync::atomic::AtomicBool::new(false);
    handle_user_decision(
        &session,
        Uuid::new_v4(),
        Uuid::new_v4(),
        AiAction::SuggestCommand {
            command: "ls".to_string(),
        },
        ActionUserDecision::EditThenApprove {
            command: EDITED.to_string(),
            shown_preview_token: None,
        },
        RejectionReason::User,
        &emitter,
        store,
        ActionOrigin::Internal,
        None,
        None,
        String::new(),
        String::new(),
        false,
        crate::orchestration::outgoing::EvaluatedOutgoing {
            shell: Some(ssh_manager_core::ssh::CommandShell::Posix),
            ..Default::default()
        },
        &rejection,
        ApprovalNotice {
            observer: &NoApprovalObserver,
            waited: std::time::Duration::ZERO,
        },
    )
    .await;
    let ran = executed.lock().unwrap().clone();
    let events = emitter.events.lock().unwrap().clone();
    EditResult {
        ran,
        rejected: rejection.load(std::sync::atomic::Ordering::SeqCst),
        events,
        activity: probe.kinds(),
    }
}

/// Rule set that reports itself as unreadable.
struct UnreadableRules;
#[async_trait]
impl PolicyStore for UnreadableRules {
    async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
        PolicyRules::unavailable(Vec::new())
    }
}

/// Rule set that changes the server's tags while the rules are read.
struct ChangesTagsWhenRead {
    store: std::sync::Arc<InMemoryProfileStore>,
    server: ssh_manager_core::profiles::Server,
}
#[async_trait]
impl PolicyStore for ChangesTagsWhenRead {
    async fn rules_for(&self, scope: &EffectiveScope) -> PolicyRules {
        let mut changed = self.server.clone();
        changed.tags = vec!["changed-during-evaluation".to_string()];
        self.store.update_server(&changed).await.unwrap();
        AllowEverythingPolicyStore.rules_for(scope).await
    }
}

fn assert_refused(r: &EditResult, code: &str) {
    assert!(r.ran.is_empty(), "{:?}", r.ran);
    assert!(r.rejected);
    assert_eq!(r.blocked_code().as_deref(), Some(code), "{:?}", r.events);
    assert!(
        r.blocked_reason().contains("proposed again"),
        "{}",
        r.blocked_reason()
    );
    // Recorded like a blocked edit: the rejected decision carries the code.
    assert!(
        r.activity.iter().any(|k| matches!(
            k,
            crate::activity::ActivityEventKind::Decision { code: Some(c), reason: Some(_), .. }
                if c == code
        )),
        "{:?}",
        r.activity
    );
}

#[tokio::test]
async fn test_edit_is_refused_when_the_rules_cannot_be_read() {
    let r = edit(None, UnreadableRules, &InMemoryProfileStore::default()).await;
    assert_refused(&r, "FILTER_RULES_UNAVAILABLE");
}

#[tokio::test]
async fn test_edit_is_refused_when_the_server_cannot_be_read() {
    let server = ssh_manager_core::testing::ServerBuilder::new().build();
    let id = server.id;
    let store = InMemoryProfileStore::default().with_server(server);
    store
        .fail_get_server
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let r = edit(Some(id), AllowEverythingPolicyStore, &store).await;
    assert_refused(&r, "FILTER_SERVER_TAGS_UNAVAILABLE");
}

#[tokio::test]
async fn test_edit_is_refused_when_the_server_was_deleted() {
    let id = ServerId(Uuid::new_v4());
    let r = edit(
        Some(id),
        AllowEverythingPolicyStore,
        &InMemoryProfileStore::default(),
    )
    .await;
    assert_refused(&r, "FILTER_SERVER_TAGS_UNAVAILABLE");
}

#[tokio::test]
async fn test_edit_is_refused_when_the_tags_change_during_the_evaluation() {
    let server = ssh_manager_core::testing::ServerBuilder::new().build();
    let id = server.id;
    let store = std::sync::Arc::new(InMemoryProfileStore::default().with_server(server.clone()));
    let r = edit(
        Some(id),
        ChangesTagsWhenRead {
            store: store.clone(),
            server,
        },
        store.as_ref(),
    )
    .await;
    assert_refused(&r, "FILTER_SERVER_TAGS_UNAVAILABLE");
}

/// Readable rules and server: a `Confirm` does not stop the edit.
#[tokio::test]
async fn test_edit_with_readable_data_runs_although_the_engine_confirms() {
    let server = ssh_manager_core::testing::ServerBuilder::new().build();
    let id = server.id;
    let store = InMemoryProfileStore::default().with_server(server);
    // No rule matches: the engine answers `Confirm`.
    let r = edit(Some(id), NoRulesPolicyStore, &store).await;
    assert_eq!(r.ran, vec![EDITED.to_string()], "{:?}", r.events);
    assert!(!r.rejected);
}

/// The local pseudo-server has no stored row and keeps working.
#[tokio::test]
async fn test_edit_on_the_local_pseudo_server_runs() {
    let r = edit(
        Some(crate::dto::LOCAL_SERVER_ID),
        AllowEverythingPolicyStore,
        &InMemoryProfileStore::default(),
    )
    .await;
    assert_eq!(r.ran, vec![EDITED.to_string()], "{:?}", r.events);
    assert!(!r.rejected);
}

/// A `Deny` of readable rules still blocks.
#[tokio::test]
async fn test_edit_with_readable_data_is_denied_by_a_deny_rule() {
    let r = edit(None, DenyEverything, &InMemoryProfileStore::default()).await;
    assert!(r.ran.is_empty());
    assert!(r.rejected);
    assert_eq!(
        r.blocked_code()
            .as_deref()
            .map(|c| c.starts_with("FILTER_")),
        Some(true)
    );
}

struct NoRulesPolicyStore;
#[async_trait]
impl PolicyStore for NoRulesPolicyStore {
    async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
        PolicyRules::complete(Vec::new())
    }
}

struct DenyEverything;
#[async_trait]
impl PolicyStore for DenyEverything {
    async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
        PolicyRules::complete(vec![ssh_manager_core::filter::Rule {
            id: ssh_manager_core::filter::RuleId("deny-all".to_string()),
            pattern: ssh_manager_core::filter::Pattern::Glob("*".to_string()),
            action: ssh_manager_core::filter::RuleAction::Deny,
            scope: ssh_manager_core::filter::Scope::Global,
            priority: 0,
            origin: ssh_manager_core::filter::RuleOrigin::User,
        }])
    }
}
