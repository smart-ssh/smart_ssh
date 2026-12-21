//! Issue #2248: an extension crate runs a complete chat turn against its own
//! `AiProvider` with `ext::test_support::run_chat_turn_with`. Everything
//! below comes from `app_logic::ext` and `ssh_manager_core`.
#![expect(clippy::unwrap_used, reason = "integration test")]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use app_logic::ext::test_support::{
    run_chat_turn_with, ChatTurnOutcome, ChatTurnSetup, ConfirmationChoice,
};
use ssh_manager_core::ai::{
    AiEvent, AiProvider, AiRequestPurpose, ChatRound, MessageContent, RedactedContext,
    RejectionReason, Role, SessionContext,
};
use ssh_manager_core::filter::{Pattern, Rule, RuleAction, RuleId, RuleOrigin, Scope};
use ssh_manager_core::profiles::AiAction;
use ssh_manager_core::ssh::CommandOutput;

/// A provider of an extension crate: one scripted answer per request, and a
/// record of what it was sent.
struct ScriptedProvider {
    rounds: Mutex<VecDeque<Vec<AiEvent>>>,
    seen: Arc<Mutex<Vec<SessionContext>>>,
    purposes: Arc<Mutex<Vec<AiRequestPurpose>>>,
}

impl ScriptedProvider {
    fn new(rounds: Vec<Vec<AiEvent>>) -> (Self, Arc<Mutex<Vec<SessionContext>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let provider = Self {
            rounds: Mutex::new(rounds.into()),
            seen: seen.clone(),
            purposes: Arc::default(),
        };
        (provider, seen)
    }
}

impl AiProvider for ScriptedProvider {
    fn send(
        &self,
        context: RedactedContext,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = AiEvent> + Send>> {
        self.purposes.lock().unwrap().push(context.meta().purpose);
        self.seen.lock().unwrap().push(context.into_parts());
        let events = self
            .rounds
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| vec![AiEvent::Done]);
        Box::pin(futures::stream::iter(events))
    }
}

fn suggest(command: &str) -> Vec<AiEvent> {
    vec![
        AiEvent::ActionProposed(AiAction::SuggestCommand {
            command: command.to_string(),
        }),
        AiEvent::Done,
    ]
}

fn answer(text: &str) -> Vec<AiEvent> {
    vec![AiEvent::TextDelta(text.to_string()), AiEvent::Done]
}

fn stdout(text: &str) -> CommandOutput {
    CommandOutput {
        stdout: text.as_bytes().to_vec(),
        stderr: Vec::new(),
        exit_code: Some(0),
        truncated: false,
    }
}

fn deny_rule(glob: &str) -> Rule {
    Rule {
        id: RuleId("deny".to_string()),
        pattern: Pattern::Glob(glob.to_string()),
        action: RuleAction::Deny,
        scope: Scope::Global,
        priority: 10,
        origin: RuleOrigin::User,
    }
}

async fn run(
    rounds: Vec<Vec<AiEvent>>,
    rules: Vec<Rule>,
    decisions: Vec<ConfirmationChoice>,
) -> (ChatTurnOutcome, Arc<Mutex<Vec<SessionContext>>>) {
    let (provider, seen) = ScriptedProvider::new(rounds);
    let outcome = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        run_chat_turn_with(ChatTurnSetup {
            provider: Box::new(provider),
            user_message: "what is in /tmp?".to_string(),
            command_responses: vec![("ls /tmp".to_string(), stdout("a.txt\n"))],
            filter_rules: rules,
            decisions,
            queued_messages: Vec::new(),
        }),
    )
    .await
    .expect("the turn must end");
    (outcome, seen)
}

fn has_event(outcome: &ChatTurnOutcome, name: &str) -> bool {
    outcome.events.iter().any(|(n, _)| n == name)
}

#[tokio::test]
async fn approved_command_reaches_the_transport_and_its_result_the_provider() {
    let (outcome, seen) = run(
        vec![suggest("ls /tmp"), answer("one file")],
        Vec::new(),
        vec![ConfirmationChoice::Approve],
    )
    .await;

    assert_eq!(outcome.executed_commands, vec!["ls /tmp".to_string()]);
    assert!(has_event(&outcome, "chat-action-proposed"));
    assert!(outcome.history.iter().any(|m| matches!(
        &m.content,
        MessageContent::CommandResult { command, .. } if command == "ls /tmp"
    )));
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2, "one request per round");
    assert!(seen[1].history.iter().any(|m| matches!(
        &m.content,
        MessageContent::CommandResult { command, output, .. }
            if command == "ls /tmp" && output.stdout == b"a.txt\n"
    )));
}

#[tokio::test]
async fn command_denied_by_the_filter_never_reaches_the_transport() {
    let (outcome, seen) = run(
        vec![suggest("ls /tmp"), answer("understood")],
        vec![deny_rule("ls *")],
        Vec::new(),
    )
    .await;

    assert!(outcome.executed_commands.is_empty());
    assert!(outcome.history.iter().any(|m| matches!(
        &m.content,
        MessageContent::ActionRejected {
            reason: RejectionReason::Blocked(_),
            ..
        }
    )));
    assert_eq!(seen.lock().unwrap().len(), 2, "the provider hears of it");
}

#[tokio::test]
async fn command_rejected_by_the_user_never_reaches_the_transport() {
    let (outcome, _seen) = run(
        vec![suggest("ls /tmp"), answer("ok, not running it")],
        Vec::new(),
        vec![ConfirmationChoice::Reject],
    )
    .await;

    assert!(outcome.executed_commands.is_empty());
    assert!(outcome.history.iter().any(|m| matches!(
        &m.content,
        MessageContent::ActionRejected {
            reason: RejectionReason::User,
            ..
        }
    )));
}

#[tokio::test]
async fn stopping_the_chat_during_a_confirmation_ends_the_turn() {
    let (outcome, seen) = run(
        vec![suggest("ls /tmp"), answer("must not be asked for")],
        Vec::new(),
        vec![ConfirmationChoice::StopChat],
    )
    .await;

    assert!(outcome.executed_commands.is_empty());
    assert_eq!(seen.lock().unwrap().len(), 1, "no further round");
}

/// Issue #2277: a message queued while a confirmation is open goes into the
/// next round of the same turn, after the action result, and that request is
/// marked as a follow-up that carries user messages.
#[tokio::test]
async fn queued_message_is_injected_into_the_next_round_and_marked() {
    let (provider, seen) = ScriptedProvider::new(vec![suggest("ls /tmp"), answer("done")]);
    let purposes = provider.purposes.clone();
    let outcome = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        run_chat_turn_with(ChatTurnSetup {
            provider: Box::new(provider),
            user_message: "what is in /tmp?".to_string(),
            command_responses: vec![("ls /tmp".to_string(), stdout("a.txt\n"))],
            filter_rules: Vec::new(),
            decisions: vec![ConfirmationChoice::Approve],
            queued_messages: vec![(0, "only read, please".to_string())],
        }),
    )
    .await
    .expect("the turn must end");

    let kinds: Vec<_> = outcome
        .history
        .iter()
        .map(|m| match &m.content {
            MessageContent::CommandResult { .. } => "result".to_string(),
            MessageContent::Text(t) => format!("{:?}:{t}", m.role),
            _ => format!("{:?}", m.role),
        })
        .collect();
    let result_at = kinds.iter().position(|k| k == "result").unwrap();
    assert_eq!(kinds[result_at + 1], "User:only read, please", "{kinds:?}");
    assert_eq!(kinds[result_at + 2], "Assistant:done", "{kinds:?}");
    assert!(has_event(&outcome, "chat-queued-messages-sent"));
    assert_eq!(
        *purposes.lock().unwrap(),
        vec![
            AiRequestPurpose::ChatTurn(ChatRound::First),
            AiRequestPurpose::ChatTurn(ChatRound::FollowUpWithUserMessages)
        ]
    );
    let seen = seen.lock().unwrap();
    assert!(seen[1].history.iter().any(|m| m.role == Role::User
        && matches!(&m.content, MessageContent::Text(t) if t == "only read, please")));
}

/// Without a queued message the second round stays a plain follow-up.
#[tokio::test]
async fn round_without_queued_messages_stays_a_plain_follow_up() {
    let (provider, _seen) = ScriptedProvider::new(vec![suggest("ls /tmp"), answer("done")]);
    let purposes = provider.purposes.clone();
    run_chat_turn_with(ChatTurnSetup {
        provider: Box::new(provider),
        user_message: "what is in /tmp?".to_string(),
        command_responses: vec![("ls /tmp".to_string(), stdout("a.txt\n"))],
        filter_rules: Vec::new(),
        decisions: vec![ConfirmationChoice::Approve],
        queued_messages: Vec::new(),
    })
    .await;
    assert_eq!(
        *purposes.lock().unwrap(),
        vec![
            AiRequestPurpose::ChatTurn(ChatRound::First),
            AiRequestPurpose::ChatTurn(ChatRound::FollowUp)
        ]
    );
}
