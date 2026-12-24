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
    transform: Option<std::sync::Arc<dyn ssh_manager_core::outgoing::OutgoingTransform>>,
) -> EditResult {
    edit_with_limit(
        server_id,
        policy,
        store,
        transform,
        ssh_manager_core::filter::DEFAULT_MAX_COMMAND_LENGTH,
    )
    .await
}

async fn edit_with_limit(
    server_id: Option<ServerId>,
    policy: impl PolicyStore + Send + Sync + 'static,
    store: &dyn ProfileStore,
    transform: Option<std::sync::Arc<dyn ssh_manager_core::outgoing::OutgoingTransform>>,
    max_command_length: usize,
) -> EditResult {
    let transport = MockSshTransport::default().with_response(EDITED, output("ok"));
    let executed = transport.executed_handle();
    let mut session = test_session(vec![AiEvent::Done], transport);
    if let Some(id) = server_id {
        session.set_server_id_for_tests(id);
    }
    session.set_filter_engine_for_tests(Box::new(FilterEngine::with_max_command_length(
        policy,
        max_command_length,
    )));
    if transform.is_some() {
        session.set_outgoing_transform_for_tests(transform);
    }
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
    let r = edit(
        None,
        UnreadableRules,
        &InMemoryProfileStore::default(),
        None,
    )
    .await;
    assert_refused(&r, "EDIT_RULES_UNAVAILABLE");
}

/// The engine's over-length path returns early; an unreadable rule set must
/// still refuse the edit there.
#[tokio::test]
async fn test_overlong_edit_is_refused_when_the_rules_cannot_be_read() {
    let r = edit_with_limit(
        None,
        UnreadableRules,
        &InMemoryProfileStore::default(),
        None,
        3,
    )
    .await;
    assert_refused(&r, "EDIT_RULES_UNAVAILABLE");
}

#[tokio::test]
async fn test_edit_is_refused_when_the_server_cannot_be_read() {
    let server = ssh_manager_core::testing::ServerBuilder::new().build();
    let id = server.id;
    let store = InMemoryProfileStore::default().with_server(server);
    store
        .fail_get_server
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let r = edit(Some(id), AllowEverythingPolicyStore, &store, None).await;
    assert_refused(&r, "EDIT_SERVER_DATA_UNAVAILABLE");
}

#[tokio::test]
async fn test_edit_is_refused_when_the_server_was_deleted() {
    let id = ServerId(Uuid::new_v4());
    let r = edit(
        Some(id),
        AllowEverythingPolicyStore,
        &InMemoryProfileStore::default(),
        None,
    )
    .await;
    assert_refused(&r, "EDIT_SERVER_DATA_UNAVAILABLE");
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
        None,
    )
    .await;
    assert_refused(&r, "EDIT_SERVER_DATA_UNAVAILABLE");
}

/// Readable rules and server: a `Confirm` does not stop the edit.
#[tokio::test]
async fn test_edit_with_readable_data_runs_although_the_engine_confirms() {
    let server = ssh_manager_core::testing::ServerBuilder::new().build();
    let id = server.id;
    let store = InMemoryProfileStore::default().with_server(server);
    // No rule matches: the engine answers `Confirm`.
    let r = edit(Some(id), NoRulesPolicyStore, &store, None).await;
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
        None,
    )
    .await;
    assert_eq!(r.ran, vec![EDITED.to_string()], "{:?}", r.events);
    assert!(!r.rejected);
}

/// A `Deny` of readable rules blocks, and it keeps its own code and reason
/// even when the server data is gone too (it is not replaced by the
/// unavailable-data refusal).
#[tokio::test]
async fn test_edit_deny_wins_over_unavailable_server_data() {
    let r = edit(
        Some(ServerId(Uuid::new_v4())),
        DenyEverything,
        &InMemoryProfileStore::default(),
        None,
    )
    .await;
    assert!(r.ran.is_empty());
    assert!(r.rejected);
    let code = r.blocked_code().unwrap_or_default();
    assert!(
        code != "EDIT_SERVER_DATA_UNAVAILABLE" && code.starts_with("FILTER_"),
        "{code}"
    );
    assert!(
        r.activity.iter().any(|k| matches!(
            k,
            crate::activity::ActivityEventKind::Decision { code: Some(c), reason: Some(_), .. }
                if *c == code
        )),
        "{:?}",
        r.activity
    );
}

/// Transform with a differing preview that arms `armed` when it is asked.
struct ArmingPreview(std::sync::Arc<std::sync::atomic::AtomicBool>);

#[async_trait]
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

/// Once armed (by the preview), the rule read deletes the server.
struct DeletesServerOnceArmed {
    store: std::sync::Arc<InMemoryProfileStore>,
    server_id: ServerId,
    armed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
#[async_trait]
impl PolicyStore for DeletesServerOnceArmed {
    async fn rules_for(&self, scope: &EffectiveScope) -> PolicyRules {
        if self.armed.load(std::sync::atomic::Ordering::SeqCst) {
            let _ = self.store.delete_server(&self.server_id).await;
        }
        AllowEverythingPolicyStore.rules_for(scope).await
    }
}

/// The server is deleted only while the preview's rules are read, after the
/// bracket around the original text's evaluation.
#[tokio::test]
async fn test_edit_is_refused_when_the_server_is_deleted_during_the_preview() {
    let server = ssh_manager_core::testing::ServerBuilder::new().build();
    let id = server.id;
    let store = std::sync::Arc::new(InMemoryProfileStore::default().with_server(server));
    let armed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let r = edit(
        Some(id),
        DeletesServerOnceArmed {
            store: store.clone(),
            server_id: id,
            armed: armed.clone(),
        },
        store.as_ref(),
        Some(std::sync::Arc::new(ArmingPreview(armed))),
    )
    .await;
    assert_refused(&r, "EDIT_SERVER_DATA_UNAVAILABLE");
}

/// Only the preview's rule read fails.
struct UnreadableOnceArmed(std::sync::Arc<std::sync::atomic::AtomicBool>);
#[async_trait]
impl PolicyStore for UnreadableOnceArmed {
    async fn rules_for(&self, scope: &EffectiveScope) -> PolicyRules {
        if self.0.load(std::sync::atomic::Ordering::SeqCst) {
            PolicyRules::unavailable(Vec::new())
        } else {
            AllowEverythingPolicyStore.rules_for(scope).await
        }
    }
}

#[tokio::test]
async fn test_edit_is_refused_when_the_rules_of_the_preview_cannot_be_read() {
    let armed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let r = edit(
        None,
        UnreadableOnceArmed(armed.clone()),
        &InMemoryProfileStore::default(),
        Some(std::sync::Arc::new(ArmingPreview(armed))),
    )
    .await;
    assert_refused(&r, "EDIT_RULES_UNAVAILABLE");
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
