//! Issue #2120: which commands arm the note suggestion on disconnect.

use std::sync::atomic::Ordering;

use async_trait::async_trait;
use ssh_manager_core::ai::AiEvent;
use ssh_manager_core::filter::{EffectiveScope, FilterEngine, PolicyRules, PolicyStore, Rule};

use crate::events::TestEmitter;
use crate::orchestration::run_chat_turn;

use super::super::test_support::*;
use super::*;

/// Issue #2120: a denied command leaves a `CommandResult` in the history but
/// never arms the note suggestion on disconnect.
#[tokio::test]
async fn test_denied_command_does_not_arm_the_note_suggestion() {
    struct DenyAllPolicyStore;
    #[async_trait]
    impl PolicyStore for DenyAllPolicyStore {
        async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
            PolicyRules::complete(vec![Rule {
                id: ssh_manager_core::filter::RuleId("deny-all".to_string()),
                pattern: ssh_manager_core::filter::Pattern::Glob("*".to_string()),
                action: ssh_manager_core::filter::RuleAction::Deny,
                scope: ssh_manager_core::filter::Scope::Global,
                priority: 0,
                origin: ssh_manager_core::filter::RuleOrigin::User,
            }])
        }
    }
    let mut session = test_session(
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "echo hi".to_string(),
            }),
            AiEvent::Done,
        ],
        MockSshTransport::default().with_response("echo hi", output("hi")),
    );
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(DenyAllPolicyStore)));
    session
        .ai
        .commands_since_note_update
        .store(false, Ordering::SeqCst);

    run_chat_turn(
        &session,
        Uuid::new_v4(),
        &TestEmitter::default(),
        &InMemoryProfileStore::default(),
        &ConfirmationRegistry::new(),
    )
    .await;

    assert!(!session.ai.commands_since_note_update.load(Ordering::SeqCst));
}

/// Issue #2120: the exit code does not matter, a failing command counts.
#[tokio::test]
async fn test_command_with_non_zero_exit_arms_the_note_suggestion() {
    let mut failing = output("");
    failing.exit_code = Some(1);
    let session = test_session_allowing_everything(
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "false".to_string(),
            }),
            AiEvent::Done,
        ],
        MockSshTransport::default().with_response("false", failing),
    );
    session
        .ai
        .commands_since_note_update
        .store(false, Ordering::SeqCst);

    run_chat_turn(
        &session,
        Uuid::new_v4(),
        &TestEmitter::default(),
        &InMemoryProfileStore::default(),
        &ConfirmationRegistry::new(),
    )
    .await;

    assert!(session.ai.commands_since_note_update.load(Ordering::SeqCst));
}
