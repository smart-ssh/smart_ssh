//! Issue #1639 (Spec 0006): provider activity notices and provider-requested
//! confirmations in the chat turn.

use std::sync::{Arc, Mutex};

use futures::StreamExt;
use tokio::sync::Notify;
use uuid::Uuid;

use ssh_manager_core::ai::{
    AiEvent, AiProvider, ConfirmationOption, ConfirmationOptionKind, ConfirmationOutcome,
    ProviderActivity, ProviderActivityKind, ProviderActivityStatus, ProviderConfirmation,
};
use ssh_manager_core::profiles::{AiAction, PostIngestPolicy};

use crate::dto::ActionUserDecision;
use crate::events::TestEmitter;
use crate::orchestration::provider_confirmation::ProviderAnswerResult;
use crate::state::ActionId;

use super::super::test_support::*;
use super::*;

const PLANTED_KEY: &str = "AKIAABCDEFGHIJKLMNOP";

type Resolutions = Arc<Mutex<Vec<(String, ConfirmationOutcome)>>>;

/// Streams `events`; then, depending on `end`, finishes, hangs or waits for
/// `release` and finishes. Records every `resolve_confirmation` call.
struct ScriptedProvider {
    events: Vec<AiEvent>,
    end: End,
    resolutions: Resolutions,
    release: Arc<Notify>,
}

#[derive(Clone, Copy)]
enum End {
    /// The stream just ends (no `Done`).
    StreamEnds,
    Hang,
    DoneAfterRelease,
}

impl ScriptedProvider {
    fn new(events: Vec<AiEvent>, end: End) -> (Self, Resolutions, Arc<Notify>) {
        let resolutions = Resolutions::default();
        let release = Arc::new(Notify::new());
        (
            Self {
                events,
                end,
                resolutions: resolutions.clone(),
                release: release.clone(),
            },
            resolutions,
            release,
        )
    }
}

impl AiProvider for ScriptedProvider {
    fn send(
        &self,
        _context: ssh_manager_core::ai::RedactedContext,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = AiEvent> + Send>> {
        let head = futures::stream::iter(self.events.clone());
        match self.end {
            End::StreamEnds => Box::pin(head),
            End::Hang => Box::pin(head.chain(futures::stream::pending())),
            End::DoneAfterRelease => {
                let release = self.release.clone();
                Box::pin(head.chain(futures::stream::once(async move {
                    release.notified().await;
                    AiEvent::Done
                })))
            }
        }
    }

    fn resolve_confirmation(&self, request_id: &str, outcome: ConfirmationOutcome) {
        self.resolutions
            .lock()
            .unwrap()
            .push((request_id.to_string(), outcome));
    }
}

fn activity(id: &str, title: &str, status: ProviderActivityStatus) -> ProviderActivity {
    ProviderActivity {
        id: id.to_string(),
        kind: ProviderActivityKind::Tool,
        title: title.to_string(),
        detail: None,
        status,
    }
}

fn confirmation(request_id: &str) -> ProviderConfirmation {
    ProviderConfirmation {
        request_id: request_id.to_string(),
        title: "Read file?".to_string(),
        detail: None,
        options: vec![
            ConfirmationOption {
                id: "yes".to_string(),
                label: "Allow once".to_string(),
                kind: ConfirmationOptionKind::AllowOnce,
            },
            ConfirmationOption {
                id: "no".to_string(),
                label: "Reject".to_string(),
                kind: ConfirmationOptionKind::Reject,
            },
        ],
    }
}

async fn run_turn(session: &Session, emitter: &TestEmitter) {
    run_chat_turn(
        session,
        Uuid::new_v4(),
        emitter,
        &InMemoryProfileStore::default(),
        &ConfirmationRegistry::new(),
    )
    .await;
}

fn count(emitter: &TestEmitter, name: &str) -> usize {
    emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|(n, _)| n == name)
        .count()
}

async fn wait_for_event(emitter: &TestEmitter, name: &str) {
    while count(emitter, name) == 0 {
        tokio::task::yield_now().await;
    }
}

const TEN_SECS: std::time::Duration = std::time::Duration::from_secs(10);

#[tokio::test]
async fn test_two_updates_of_one_activity_id_store_one_updated_entry_without_followup() {
    let provider = MockAiProvider::with_rounds(vec![vec![
        AiEvent::ProviderActivity(activity(
            "a1",
            "Reading a.txt",
            ProviderActivityStatus::Running,
        )),
        AiEvent::ProviderActivity(activity(
            "a1",
            "Read a.txt",
            ProviderActivityStatus::Completed,
        )),
        AiEvent::Done,
    ]]);
    let sent = provider.received_contexts_handle();
    let transport = MockSshTransport::default();
    let executed = transport.executed_handle();
    let session = session_with_ai_provider(provider, transport);
    let emitter = TestEmitter::default();

    run_turn(&session, &emitter).await;

    assert_eq!(sent.lock().unwrap().len(), 1, "no follow-up round");
    assert!(executed.lock().unwrap().is_empty());
    assert_eq!(count(&emitter, "chat-provider-activity"), 2);
    let history = session.ai.context.lock().await.history.clone();
    assert_eq!(history.len(), 1, "{history:?}");
    let MessageContent::ProviderActivity(stored) = &history[0].content else {
        panic!("{history:?}");
    };
    assert_eq!(stored.title, "Read a.txt");
    assert_eq!(stored.status, ProviderActivityStatus::Completed);
}

#[tokio::test]
async fn test_activity_is_redacted_and_truncated_before_display_and_storage() {
    let long = "x".repeat(5_000);
    let mut event = activity(
        "a1",
        &format!("key {PLANTED_KEY}"),
        ProviderActivityStatus::Running,
    );
    event.detail = Some(long);
    let provider =
        MockAiProvider::with_rounds(vec![vec![AiEvent::ProviderActivity(event), AiEvent::Done]]);
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    let emitter = TestEmitter::default();

    run_turn(&session, &emitter).await;

    let events = emitter.events.lock().unwrap().clone();
    let shown = events
        .iter()
        .find(|(n, _)| n == "chat-provider-activity")
        .unwrap()
        .1
        .clone();
    assert!(!shown.to_string().contains(PLANTED_KEY), "{shown}");
    assert!(
        shown["activity"]["detail"]
            .as_str()
            .unwrap()
            .chars()
            .count()
            <= 4_000
    );
    let history = session.ai.context.lock().await.history.clone();
    let MessageContent::ProviderActivity(stored) = &history[0].content else {
        panic!("{history:?}");
    };
    assert!(!stored.title.contains(PLANTED_KEY), "{stored:?}");
    assert!(stored.detail.as_ref().unwrap().chars().count() <= 4_000);
}

#[tokio::test]
async fn test_provider_receives_exactly_the_option_the_user_chose() {
    let (provider, resolutions, release) = ScriptedProvider::new(
        vec![AiEvent::ConfirmationRequested(confirmation("r1"))],
        End::DoneAfterRelease,
    );
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    let emitter = TestEmitter::default();
    let user = async {
        wait_for_event(&emitter, "chat-provider-confirmation").await;
        assert_eq!(
            session.answer_provider_confirmation("r1", "yes"),
            ProviderAnswerResult::Resolved
        );
        release.notify_one();
    };
    tokio::time::timeout(TEN_SECS, async {
        tokio::join!(run_turn(&session, &emitter), user)
    })
    .await
    .expect("turn ends");

    assert_eq!(
        *resolutions.lock().unwrap(),
        vec![(
            "r1".to_string(),
            ConfirmationOutcome::Chosen("yes".to_string())
        )],
        "exactly one resolution: the chosen option, no later cancel"
    );
}

#[tokio::test]
async fn test_stopping_the_turn_resolves_an_open_confirmation_as_cancelled() {
    let (provider, resolutions, _release) = ScriptedProvider::new(
        vec![AiEvent::ConfirmationRequested(confirmation("r1"))],
        End::Hang,
    );
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    let emitter = TestEmitter::default();
    let stopper = async {
        wait_for_event(&emitter, "chat-provider-confirmation").await;
        session.request_auto_continue_stop();
    };
    tokio::time::timeout(TEN_SECS, async {
        tokio::join!(run_turn(&session, &emitter), stopper)
    })
    .await
    .expect("stop ends the turn");

    assert_eq!(
        *resolutions.lock().unwrap(),
        vec![("r1".to_string(), ConfirmationOutcome::Cancelled)]
    );
    assert_eq!(count(&emitter, "chat-provider-confirmation-settled"), 1);
}

#[tokio::test]
async fn test_closing_the_session_resolves_an_open_confirmation_as_cancelled() {
    let (provider, resolutions, _release) = ScriptedProvider::new(vec![], End::Hang);
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    let emitter = TestEmitter::default();
    super::super::provider_notices::handle_confirmation(
        &session,
        Uuid::new_v4(),
        &emitter,
        confirmation("r1"),
    );
    assert!(resolutions.lock().unwrap().is_empty());

    drop(session);

    assert_eq!(
        *resolutions.lock().unwrap(),
        vec![("r1".to_string(), ConfirmationOutcome::Cancelled)]
    );
}

#[tokio::test]
async fn test_a_stream_that_ends_resolves_an_open_confirmation_as_cancelled() {
    let (provider, resolutions, _release) = ScriptedProvider::new(
        vec![AiEvent::ConfirmationRequested(confirmation("r1"))],
        End::StreamEnds,
    );
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    let emitter = TestEmitter::default();

    tokio::time::timeout(TEN_SECS, run_turn(&session, &emitter))
        .await
        .expect("turn ends");

    assert_eq!(
        *resolutions.lock().unwrap(),
        vec![("r1".to_string(), ConfirmationOutcome::Cancelled)]
    );
    // A late answer for the settled request is ignored.
    assert_eq!(
        session.answer_provider_confirmation("r1", "yes"),
        ProviderAnswerResult::UnknownRequest
    );
    assert_eq!(resolutions.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn test_answer_for_an_unknown_request_or_option_is_ignored() {
    let (provider, resolutions, _release) = ScriptedProvider::new(vec![], End::Hang);
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    let emitter = TestEmitter::default();
    super::super::provider_notices::handle_confirmation(
        &session,
        Uuid::new_v4(),
        &emitter,
        confirmation("r1"),
    );

    assert_eq!(
        session.answer_provider_confirmation("nope", "yes"),
        ProviderAnswerResult::UnknownRequest
    );
    assert_eq!(
        session.answer_provider_confirmation("r1", "not-an-option"),
        ProviderAnswerResult::UnknownOption
    );
    assert!(resolutions.lock().unwrap().is_empty());
    // The request is still open and can be answered properly.
    assert_eq!(
        session.answer_provider_confirmation("r1", "no"),
        ProviderAnswerResult::Resolved
    );
}

#[tokio::test]
async fn test_malformed_confirmation_is_refused_without_being_shown() {
    let (provider, resolutions, _release) = ScriptedProvider::new(vec![], End::Hang);
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    let emitter = TestEmitter::default();
    let mut request = confirmation("r1");
    request.options.clear();

    super::super::provider_notices::handle_confirmation(
        &session,
        Uuid::new_v4(),
        &emitter,
        request,
    );

    assert_eq!(count(&emitter, "chat-provider-confirmation"), 0);
    assert_eq!(
        *resolutions.lock().unwrap(),
        vec![("r1".to_string(), ConfirmationOutcome::Cancelled)]
    );
}

/// A command proposed in the same response as both events still goes through
/// the filter engine and the confirmation: under a `Strict` policy after
/// untrusted content it needs the user's confirmation and does not run.
#[tokio::test]
async fn test_proposed_command_next_to_both_events_still_needs_confirmation() {
    let transport = MockSshTransport::default().with_response("uptime", output("up 3 days"));
    let executed = transport.executed_handle();
    let mut session = session_with_ai_provider_allowing_everything(
        MockAiProvider::with_rounds(vec![vec![
            AiEvent::ProviderActivity(activity("a1", "Planning", ProviderActivityStatus::Running)),
            AiEvent::ConfirmationRequested(confirmation("r1")),
            AiEvent::WebContentIngested,
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "uptime".to_string(),
            }),
            AiEvent::Done,
        ]]),
        transport,
    );
    session.set_post_ingest_policy_for_tests(PostIngestPolicy::Strict);
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    let profile_store = InMemoryProfileStore::default();
    let turn = run_chat_turn(
        &session,
        Uuid::new_v4(),
        &emitter,
        &profile_store,
        &confirmations,
    );
    let responder = async {
        loop {
            let confirm = emitter
                .events
                .lock()
                .unwrap()
                .iter()
                .find_map(|(name, payload)| {
                    (name == "chat-action-proposed"
                        && payload
                            .get("decision")
                            .and_then(|d| d.get("Confirm"))
                            .is_some())
                    .then(|| payload["actionId"].as_str().unwrap().to_string())
                });
            if let Some(id) = confirm {
                assert!(
                    executed.lock().unwrap().is_empty(),
                    "ran before confirmation"
                );
                let action_id: ActionId = id.parse().unwrap();
                let _ = confirmations.resolve(&action_id, ActionUserDecision::Deny);
                return;
            }
            if count(&emitter, "chat-action-result") > 0 {
                return;
            }
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(TEN_SECS, async { tokio::join!(turn, responder) })
        .await
        .expect("turn ends");

    assert!(executed.lock().unwrap().is_empty(), "denied action ran");
    assert_eq!(count(&emitter, "chat-provider-confirmation"), 1);
    assert_eq!(count(&emitter, "chat-provider-activity"), 1);
}
