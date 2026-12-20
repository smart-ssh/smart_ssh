//! Issue #2248: runs one complete chat turn for tests of extension crates
//! (re-exported as `ext::test_support::run_chat_turn_with`). The turn is the
//! real [`run_chat_turn`]: filter, risk check, confirmation and redaction are
//! the production ones; only the AI provider, the transport, the policy store
//! and the user's decisions are doubles.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use ssh_manager_core::ai::{AiProvider, ChatMessage, MessageContent, Role};
use ssh_manager_core::filter::{EffectiveScope, FilterEngine, PolicyRules, PolicyStore, Rule};
use ssh_manager_core::ssh::CommandOutput;
use ssh_manager_core::sync::lock_tolerating_poison;

use super::run_chat_turn;
use super::test_support::{test_session, MockSshTransport};
use crate::confirmation::ConfirmationRegistry;
use crate::dto::ActionUserDecision;
use crate::events::TestEmitter;
use crate::state::ActionId;
use ssh_manager_core::testing::InMemoryProfileStore;

/// What the user does with one open confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmationChoice {
    /// Run the command.
    Approve,
    /// Refuse the command; the turn goes on.
    Reject,
    /// The harness's stop decision: it requests the stop and refuses the open
    /// confirmation, so nothing runs. (In the app a stop leaves the open
    /// dialog for the user to settle, Spec 0066 §1.)
    StopChat,
}

/// Input of [`run_chat_turn_with`].
pub struct ChatTurnSetup {
    /// The provider under test.
    pub provider: Box<dyn AiProvider>,
    /// The user's message that starts the turn.
    pub user_message: String,
    /// Output of the mock transport per exact command line. A command
    /// without an entry fails in the transport.
    pub command_responses: Vec<(String, CommandOutput)>,
    /// Filter rules of the session. Without a matching rule a command needs
    /// a confirmation.
    pub filter_rules: Vec<Rule>,
    /// The user's decision for each confirmation, in the order they open.
    /// A confirmation without an entry fails the test.
    pub decisions: Vec<ConfirmationChoice>,
    /// User messages queued while a confirmation is open, as
    /// `(index of the confirmation, text)`; the index counts confirmations in
    /// the order they open, like `decisions`. The messages are injected into
    /// the next round of the same turn, through the same queue the app uses. An index that
    /// no confirmation reaches is never queued.
    pub queued_messages: Vec<(usize, String)>,
}

/// What a test checks after the turn.
#[derive(Debug)]
pub struct ChatTurnOutcome {
    /// The chat history, starting with the user's message.
    pub history: Vec<ChatMessage>,
    /// Every emitted event as `(name, payload)`, in order.
    pub events: Vec<(String, serde_json::Value)>,
    /// Every command line that reached the transport, in order.
    pub executed_commands: Vec<String>,
}

struct RulesPolicyStore(Vec<Rule>);

#[async_trait]
impl PolicyStore for RulesPolicyStore {
    async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
        PolicyRules::complete(self.0.clone())
    }
}

/// Runs a turn with the real `run_chat_turn` against `setup`.
///
/// # Panics
/// When the turn opens more confirmations than `setup.decisions` has entries.
pub async fn run_chat_turn_with(setup: ChatTurnSetup) -> ChatTurnOutcome {
    let mut transport = MockSshTransport::default();
    for (command, output) in setup.command_responses {
        transport = transport.with_response(command, output);
    }
    let executed = transport.executed_handle();
    let mut session = test_session(Vec::new(), transport);
    session.set_ai_provider_for_tests(setup.provider);
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(RulesPolicyStore(
        setup.filter_rules,
    ))));
    super::push_history(
        &session,
        ChatMessage {
            role: Role::User,
            content: MessageContent::Text(setup.user_message),
        },
    )
    .await;

    let emitter = TestEmitter::default();
    let confirmations: ConfirmationRegistry<ActionId, ActionUserDecision> =
        ConfirmationRegistry::new();
    let profile_store = Arc::new(InMemoryProfileStore::default());
    let turn = run_chat_turn(
        &session,
        uuid::Uuid::new_v4(),
        &emitter,
        profile_store.as_ref(),
        &confirmations,
    );
    let responder = async {
        let mut decisions = setup.decisions.into_iter();
        let mut answered = HashSet::new();
        let mut opened = 0usize;
        loop {
            let open: Vec<String> = lock_tolerating_poison(&emitter.events)
                .iter()
                .filter(|(name, payload)| {
                    name == crate::event_names::CHAT_ACTION_PROPOSED
                        && payload["decision"].get("Confirm").is_some()
                })
                .filter_map(|(_, payload)| payload["actionId"].as_str().map(str::to_string))
                .filter(|id| !answered.contains(id))
                .collect();
            for id in open {
                let Ok(action_id) = id.parse::<ActionId>() else {
                    continue;
                };
                for (_, text) in setup.queued_messages.iter().filter(|(at, _)| *at == opened) {
                    lock_tolerating_poison(&session.conn.chat_turn)
                        .queued
                        .push(text.clone());
                }
                opened += 1;
                let choice = decisions
                    .next()
                    .unwrap_or_else(|| panic!("no decision left for confirmation {id}"));
                answered.insert(id.clone());
                match choice {
                    ConfirmationChoice::Approve => {
                        let _ = confirmations.resolve(&action_id, ActionUserDecision::Approve);
                    }
                    ConfirmationChoice::Reject => {
                        let _ = confirmations.resolve(&action_id, ActionUserDecision::Deny);
                    }
                    ConfirmationChoice::StopChat => {
                        // Like the app: stop first. The open dialog stays
                        // until it is settled, so it is then refused the way
                        // closing the session does (it can never approve).
                        session.request_auto_continue_stop();
                        session.reject_pending_confirmation(&confirmations);
                    }
                }
            }
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {
        _ = turn => {}
        () = responder => unreachable!("the responder loops until the turn ends"),
    };

    let history = session.ai.context.lock().await.history.clone();
    let events = lock_tolerating_poison(&emitter.events).clone();
    let executed_commands = lock_tolerating_poison(&executed).clone();
    ChatTurnOutcome {
        history,
        events,
        executed_commands,
    }
}
