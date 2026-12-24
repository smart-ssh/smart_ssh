//! Issue #2333, end to end: an MCP-proposed command that the user edits into
//! one a `Deny` rule blocks is never reported as approved; the MCP client
//! gets the filter rejection.

use app_logic::confirmation::ConfirmationRegistry;
use app_logic::dto::ActionUserDecision;
use app_logic::orchestration::handle_mcp_action_proposed;
use app_logic::state::SessionId;
use app_logic::test_support::InMemoryProfileStore;
use mcp_server::ActionOutcome;
use ssh_manager_core::ai::AiEvent;
use ssh_manager_core::filter::{
    EffectiveScope, FilterEngine, Pattern, PolicyRules, PolicyStore, Rule, RuleAction, RuleId,
    RuleOrigin, Scope,
};
use ssh_manager_core::profiles::AiAction;
use ssh_manager_core::ssh::{CommandOutput, InteractiveShell, PtySize, SshError, SshTransport};

use super::CaptureEmitter;
use crate::test_support::waiting::{expect_within, render_events, NotifyingEmitter};

/// Denies `shutdown *` only; everything else confirms.
struct DenyShutdown;

#[async_trait::async_trait]
impl PolicyStore for DenyShutdown {
    async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
        PolicyRules::complete(vec![Rule {
            id: RuleId("deny-shutdown".to_string()),
            pattern: Pattern::Glob("shutdown *".to_string()),
            action: RuleAction::Deny,
            scope: Scope::Global,
            priority: 0,
            origin: RuleOrigin::User,
        }])
    }
}

/// Nothing may run: the blocked edit must not reach the server.
struct NoTransport;
#[async_trait::async_trait]
impl SshTransport for NoTransport {
    async fn execute(&mut self, _command: &str) -> Result<CommandOutput, SshError> {
        unreachable!("a blocked edit must not run")
    }
    async fn open_shell(&mut self, _size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        unreachable!()
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        Ok(())
    }
}

#[tokio::test]
#[expect(clippy::large_futures, reason = "test future built inline; not boxed")]
async fn test_issue_2333_blocked_edit_of_an_mcp_command_is_rejected_not_approved() {
    let mut session = app_logic::test_support::session_with_ai_and_transport(
        crate::test_support::MockAiProvider::new(vec![AiEvent::Done]),
        Box::new(NoTransport),
    );
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(DenyShutdown)));
    let emitter = NotifyingEmitter::default();
    let (tx, mut rx) = mcp_server::ApprovalSignal::channel();
    let capture = CaptureEmitter::new(&emitter, tx, None);
    let confirmations = ConfirmationRegistry::new();
    let profile_store = InMemoryProfileStore::default();

    let action = handle_mcp_action_proposed(
        &session,
        SessionId::new_v4(),
        AiAction::SuggestCommand {
            command: "ls".to_string(),
        },
        &capture,
        &capture,
        &profile_store,
        &confirmations,
        Some("test-client".to_string()),
    );
    let edit = async {
        let proposed = emitter.wait_for_event("chat-action-proposed").await;
        let id = proposed["actionId"].as_str().unwrap().parse().unwrap();
        confirmations
            .resolve(
                &id,
                ActionUserDecision::EditThenApprove {
                    command: "shutdown now".to_string(),
                    shown_preview_token: None,
                },
            )
            .unwrap();
    };
    expect_within(
        "the MCP proposal ends after the blocked edit",
        || render_events(&emitter.inner),
        async { tokio::join!(action, edit) },
    )
    .await;

    assert!(
        rx.try_recv().is_err(),
        "a blocked edit must not be reported as approved"
    );
    let ActionOutcome::Denied { reason } = capture.into_outcome(false) else {
        panic!("expected the filter rejection");
    };
    assert!(
        reason.contains("von der Filter-Engine blockiert"),
        "{reason}"
    );
}
