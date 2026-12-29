//! Issue #1638: every provider request carries its purpose and the saved
//! chat session id (metadata only).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use uuid::Uuid;

use ssh_manager_core::ai::{AiProvider, AiRequestPurpose, ChatRound, RequestMeta};
use ssh_manager_core::filter::FilterEngine;
use ssh_manager_core::profiles::AiAction;

use crate::events::TestEmitter;
use crate::orchestration::action_exec::check_for_injected_instructions;
use crate::orchestration::{
    generate_session_title_on_disconnect, start_new_chat, suggest_note_update_on_disconnect,
};

use super::super::test_support::*;
use super::tests_compaction::{command_result_msg, user_msg};
use super::*;

type Seen = Arc<Mutex<Vec<RequestMeta>>>;

/// Records the metadata of every request and replays one event list per call
/// (then `[Done]`).
struct MetaRecorder {
    rounds: Mutex<VecDeque<Vec<AiEvent>>>,
    seen: Seen,
    /// The history of every request, in order.
    histories: Arc<Mutex<Vec<Vec<ChatMessage>>>>,
}

impl MetaRecorder {
    fn new(rounds: Vec<Vec<AiEvent>>) -> (Self, Seen) {
        let seen: Seen = Arc::default();
        (
            Self {
                rounds: Mutex::new(rounds.into()),
                seen: seen.clone(),
                histories: Arc::default(),
            },
            seen,
        )
    }
}

impl AiProvider for MetaRecorder {
    fn send(
        &self,
        context: RedactedContext,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = AiEvent> + Send>> {
        self.seen.lock().unwrap().push(context.meta());
        self.histories
            .lock()
            .unwrap()
            .push(context.history().to_vec());
        let events = self
            .rounds
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| vec![AiEvent::Done]);
        Box::pin(futures::stream::iter(events))
    }
}

fn purposes(seen: &Seen) -> Vec<AiRequestPurpose> {
    seen.lock().unwrap().iter().map(|m| m.purpose).collect()
}

async fn run_turn(session: &Session) {
    run_chat_turn(
        session,
        Uuid::new_v4(),
        &TestEmitter::default(),
        &InMemoryProfileStore::default(),
        &ConfirmationRegistry::new(),
    )
    .await;
}

#[tokio::test]
async fn test_chat_turn_first_and_follow_up_round_purposes() {
    let (provider, seen) = MetaRecorder::new(vec![
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "ls -la".to_string(),
            }),
            AiEvent::Done,
        ],
        vec![AiEvent::TextDelta("fertig".to_string()), AiEvent::Done],
    ]);
    let session = session_with_ai_provider_allowing_everything(
        provider,
        MockSshTransport::default().with_response("ls -la", output("total 0")),
    );

    run_turn(&session).await;

    let got = purposes(&seen);
    assert_eq!(
        &got[..2],
        &[
            AiRequestPurpose::ChatTurn(ChatRound::First),
            AiRequestPurpose::ChatTurn(ChatRound::FollowUp)
        ],
        "{got:?}"
    );
    // No saved chat: no id.
    assert!(seen
        .lock()
        .unwrap()
        .iter()
        .all(|m| m.chat_session_id.is_none()));
}

fn propose(command: &str) -> Vec<AiEvent> {
    vec![
        AiEvent::ActionProposed(AiAction::SuggestCommand {
            command: command.to_string(),
        }),
        AiEvent::Done,
    ]
}

/// Emitter that runs `hook` when an action result is reported, i.e. between
/// two rounds of the turn.
struct ResultHookEmitter<'a> {
    inner: TestEmitter,
    hook: &'a (dyn Fn() + Send + Sync),
}

impl EventEmitter for ResultHookEmitter<'_> {
    fn emit_event(&self, event: &str, payload: serde_json::Value) {
        if event == crate::event_names::CHAT_ACTION_RESULT {
            (self.hook)();
        }
        self.inner.emit_event(event, payload);
    }
}

async fn run_turn_with_hook(session: &Session, hook: &(dyn Fn() + Send + Sync)) {
    run_chat_turn(
        session,
        Uuid::new_v4(),
        &ResultHookEmitter {
            inner: TestEmitter::default(),
            hook,
        },
        &InMemoryProfileStore::default(),
        &ConfirmationRegistry::new(),
    )
    .await;
}

/// Issue #2277: a message queued while the action runs makes the next round
/// of the same turn `FollowUpWithUserMessages`; it carries the action result
/// and the queued message.
#[tokio::test]
async fn test_queued_message_marks_the_next_round() {
    let (provider, seen) = MetaRecorder::new(vec![propose("echo one"), vec![AiEvent::Done]]);
    let histories = provider.histories.clone();
    let session = session_with_ai_provider_allowing_everything(
        provider,
        MockSshTransport::default().with_response("echo one", output("one")),
    );
    session
        .conn
        .chat_turn
        .lock()
        .unwrap()
        .queued
        .push("bitte nur lesen".to_string());

    run_turn(&session).await;

    assert_eq!(
        purposes(&seen),
        vec![
            AiRequestPurpose::ChatTurn(ChatRound::First),
            AiRequestPurpose::ChatTurn(ChatRound::FollowUpWithUserMessages)
        ]
    );
    // The round-2 request itself carries the result, then the queued message.
    let round_two = histories.lock().unwrap()[1].clone();
    let result_at = round_two
        .iter()
        .position(|m| matches!(&m.content, MessageContent::CommandResult { .. }))
        .expect("round-2 request carries the action result");
    assert!(matches!(
        &round_two[result_at + 1].content,
        MessageContent::Text(t) if t == "bitte nur lesen"
    ));
}

/// Issue #2277: a stop between rounds ends the turn; the queued message is
/// then sent as a new turn, which is `First`.
#[tokio::test]
async fn test_new_turn_after_stop_between_rounds_is_first() {
    let (provider, seen) = MetaRecorder::new(vec![propose("echo one"), vec![AiEvent::Done]]);
    let session = session_with_ai_provider_allowing_everything(
        provider,
        MockSshTransport::default().with_response("echo one", output("one")),
    );
    session
        .conn
        .chat_turn
        .lock()
        .unwrap()
        .queued
        .push("bitte nur lesen".to_string());

    run_turn_with_hook(&session, &|| session.request_auto_continue_stop()).await;
    assert_eq!(
        purposes(&seen),
        vec![AiRequestPurpose::ChatTurn(ChatRound::First)],
        "no round after the stop"
    );
    session
        .conn
        .auto_continue_stop
        .store(false, std::sync::atomic::Ordering::SeqCst);
    run_turn(&session).await;

    assert_eq!(
        purposes(&seen),
        vec![
            AiRequestPurpose::ChatTurn(ChatRound::First),
            AiRequestPurpose::ChatTurn(ChatRound::First)
        ]
    );
}

/// Issue #2277: after a disconnect during the action the turn ends; a later
/// turn is `First`.
#[tokio::test]
async fn test_new_turn_after_disconnect_is_first() {
    let (provider, seen) = MetaRecorder::new(vec![propose("echo one"), vec![AiEvent::Done]]);
    let session = session_with_ai_provider_allowing_everything(
        provider,
        MockSshTransport::default().with_response("echo one", output("one")),
    );

    run_turn_with_hook(&session, &|| session.transport.mark_closed()).await;
    assert_eq!(
        purposes(&seen),
        vec![AiRequestPurpose::ChatTurn(ChatRound::First)],
        "no round on a closed session"
    );
    run_turn(&session).await;

    assert_eq!(
        purposes(&seen),
        vec![
            AiRequestPurpose::ChatTurn(ChatRound::First),
            AiRequestPurpose::ChatTurn(ChatRound::First)
        ]
    );
}

/// Issue #2277: when the round limit ends the turn, the next turn is `First`
/// and the rounds before it were plain follow-ups.
#[tokio::test(start_paused = true)]
async fn test_new_turn_after_round_limit_is_first() {
    let rounds = (0..=MAX_AUTO_FOLLOWUP_ROUNDS)
        .map(|_| propose("echo again"))
        .collect();
    let (provider, seen) = MetaRecorder::new(rounds);
    let session = session_with_ai_provider_allowing_everything(
        provider,
        MockSshTransport::default().with_response("echo again", output("again")),
    );

    run_turn(&session).await;
    let first_turn = purposes(&seen);
    assert_eq!(first_turn.len(), MAX_AUTO_FOLLOWUP_ROUNDS);
    assert!(first_turn[1..]
        .iter()
        .all(|p| *p == AiRequestPurpose::ChatTurn(ChatRound::FollowUp)));
    run_turn(&session).await;

    let all = purposes(&seen);
    assert!(all.len() > MAX_AUTO_FOLLOWUP_ROUNDS, "{all:?}");
    assert_eq!(
        all[MAX_AUTO_FOLLOWUP_ROUNDS],
        AiRequestPurpose::ChatTurn(ChatRound::First)
    );
}

#[tokio::test]
async fn test_chat_session_id_changes_after_new_chat() {
    let (mut session, _store, old_id, _tmp) =
        session_with_real_chat_persistence(vec![AiEvent::Done], MockSshTransport::default()).await;
    let (provider, seen) = MetaRecorder::new(Vec::new());
    session.set_ai_provider_for_tests(Box::new(provider));

    run_turn(&session).await;
    let new_id = start_new_chat(&session, Uuid::new_v4(), &TestEmitter::default(), None)
        .await
        .expect("new chat")
        .expect("persisted chat");
    assert_ne!(old_id, new_id);
    seen.lock().unwrap().clear();
    run_turn(&session).await;

    let metas = seen.lock().unwrap().clone();
    assert_eq!(
        metas,
        vec![RequestMeta::new(
            AiRequestPurpose::ChatTurn(ChatRound::First),
            Some(new_id)
        )]
    );
}

#[tokio::test]
async fn test_chat_turn_carries_the_saved_chat_id() {
    let (mut session, _store, id, _tmp) =
        session_with_real_chat_persistence(vec![AiEvent::Done], MockSshTransport::default()).await;
    let (provider, seen) = MetaRecorder::new(Vec::new());
    session.set_ai_provider_for_tests(Box::new(provider));
    run_turn(&session).await;
    assert_eq!(seen.lock().unwrap()[0].chat_session_id, Some(id));
}

#[tokio::test]
async fn test_title_purpose() {
    let (mut session, _store, id, _tmp) =
        session_with_real_chat_persistence(vec![AiEvent::Done], MockSshTransport::default()).await;
    let (provider, seen) = MetaRecorder::new(vec![vec![
        AiEvent::TextDelta("Titel".to_string()),
        AiEvent::Done,
    ]]);
    session.set_ai_provider_for_tests(Box::new(provider));
    push_history(&session, user_msg("räum auf")).await;

    generate_session_title_on_disconnect(&session, Uuid::new_v4(), &TestEmitter::default()).await;

    assert_eq!(
        seen.lock().unwrap().clone(),
        vec![RequestMeta::new(AiRequestPurpose::SessionTitle, Some(id))]
    );
}

#[tokio::test]
async fn test_note_suggestion_purpose() {
    let (provider, seen) = MetaRecorder::new(Vec::new());
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    session
        .ai
        .context
        .lock()
        .await
        .history
        .push(command_result_msg("uptime", "up 3 days"));

    suggest_note_update_on_disconnect(
        &session,
        Uuid::new_v4(),
        &TestEmitter::default(),
        &profile_store_with_server(&session),
        &ConfirmationRegistry::new(),
        &CLOSE_WITH_SWITCH_ON,
    )
    .await;

    assert_eq!(purposes(&seen), vec![AiRequestPurpose::NoteSuggestion]);
}

#[tokio::test]
async fn test_second_opinion_purpose() {
    let (second, seen) = MetaRecorder::new(vec![vec![
        AiEvent::TextDelta("none".to_string()),
        AiEvent::Done,
    ]]);
    let session = session_with_second_opinion(
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "ls -la".to_string(),
            }),
            AiEvent::Done,
        ],
        MockSshTransport::default().with_response("ls -la", output("total 0")),
        second,
    );
    let mut session = session;
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowEverythingPolicyStore)));

    run_turn(&session).await;

    assert_eq!(purposes(&seen), vec![AiRequestPurpose::RiskSecondOpinion]);
}

#[tokio::test]
async fn test_injection_check_purpose() {
    let (checker, seen) = MetaRecorder::new(vec![vec![
        AiEvent::TextDelta("nein".to_string()),
        AiEvent::Done,
    ]]);
    let mut session =
        test_session_allowing_everything(vec![AiEvent::Done], MockSshTransport::default());
    session.set_injection_check_provider_for_tests(Some(Box::new(checker)));

    check_for_injected_instructions(
        &session,
        Uuid::new_v4(),
        &TestEmitter::default(),
        Uuid::new_v4(),
        "x",
        "command_output",
    )
    .await;

    assert_eq!(purposes(&seen), vec![AiRequestPurpose::InjectionCheck]);
}

#[tokio::test]
async fn test_compaction_purpose() {
    let (provider, seen) = MetaRecorder::new(vec![vec![
        AiEvent::TextDelta("Zusammenfassung".to_string()),
        AiEvent::Done,
    ]]);
    let mut session = session_with_ai_provider(provider, MockSshTransport::default());
    session.set_model_context_window_tokens_for_tests(2_000);
    {
        let mut ctx = session.ai.context.lock().await;
        let mut flags = session.safety.mcp_origin_flags.lock().unwrap();
        for i in 0..6 {
            ctx.history.push(user_msg(&format!("Frage {i}")));
            flags.push(false);
            ctx.history
                .push(command_result_msg(&format!("cmd-{i}"), &"x".repeat(5_000)));
            flags.push(false);
        }
    }
    let request_context = session.ai.context.lock().await.clone();
    let parts = session.ai.system_context_parts.lock().await.clone();

    let _ = crate::compaction::compact_for_send(
        &session,
        Uuid::new_v4(),
        &TestEmitter::default(),
        request_context,
        &parts,
        session.ai.model_context_window_tokens,
    )
    .await;

    assert_eq!(purposes(&seen), vec![AiRequestPurpose::Compaction]);
}
