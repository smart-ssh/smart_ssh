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
use crate::provider_confirmation::ProviderAnswerResult;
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
        // Tolerates poisoning: a failing assert elsewhere must not turn the
        // session drop into a panic in a destructor.
        ssh_manager_core::sync::lock_tolerating_poison(&self.resolutions)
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

fn open_keys(session: &Session) -> Vec<String> {
    session
        .open_provider_confirmations()
        .into_iter()
        .map(|(key, _)| key)
        .collect()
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
            session.answer_provider_confirmation("0", "yes"),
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
        session.answer_provider_confirmation("0", "yes"),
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
        session.answer_provider_confirmation("0", "not-an-option"),
        ProviderAnswerResult::UnknownOption
    );
    assert!(resolutions.lock().unwrap().is_empty());
    // The request is still open and can be answered properly.
    assert_eq!(
        session.answer_provider_confirmation("0", "no"),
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

/// A secret the session knows (`add_secret_values`) must be gone from the
/// event and the stored entry even when a control character splits it; the
/// default redactor alone would not know it.
#[tokio::test]
async fn test_known_session_secret_split_by_a_control_character_is_redacted() {
    let provider = MockAiProvider::with_rounds(vec![vec![
        AiEvent::ProviderActivity(activity(
            "a1",
            "pw hunter2-\u{7}session-secret",
            ProviderActivityStatus::Running,
        )),
        AiEvent::Done,
    ]]);
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    session
        .redactor
        .add_secret_values(&[secrecy::SecretString::from(
            "hunter2-session-secret".to_string(),
        )]);
    let emitter = TestEmitter::default();

    run_turn(&session, &emitter).await;

    let shown = emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .find(|(n, _)| n == "chat-provider-activity")
        .unwrap()
        .1
        .to_string();
    assert!(!shown.contains("session-secret"), "{shown}");
    let history = session.ai.context.lock().await.history.clone();
    assert!(
        !format!("{history:?}").contains("session-secret"),
        "{history:?}"
    );
}

#[tokio::test]
async fn test_activity_with_an_id_the_redactor_changes_is_dropped() {
    let provider = MockAiProvider::with_rounds(vec![vec![
        AiEvent::ProviderActivity(activity(
            PLANTED_KEY,
            "Reading",
            ProviderActivityStatus::Running,
        )),
        AiEvent::ProviderActivity(activity("", "Reading", ProviderActivityStatus::Running)),
        AiEvent::ProviderActivity(activity(
            &"i".repeat(129),
            "Reading",
            ProviderActivityStatus::Running,
        )),
        AiEvent::Done,
    ]]);
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    let emitter = TestEmitter::default();

    run_turn(&session, &emitter).await;

    assert_eq!(count(&emitter, "chat-provider-activity"), 0);
    assert!(session.ai.context.lock().await.history.is_empty());
}

#[tokio::test]
async fn test_confirmation_with_nine_options_is_refused_not_cut() {
    let mut request = confirmation("r1");
    request.options = (0..9)
        .map(|i| ConfirmationOption {
            id: format!("o{i}"),
            label: "x".to_string(),
            kind: ConfirmationOptionKind::AllowOnce,
        })
        .collect();
    let (provider, resolutions, _release) = ScriptedProvider::new(
        vec![AiEvent::ConfirmationRequested(request)],
        End::StreamEnds,
    );
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    let emitter = TestEmitter::default();

    tokio::time::timeout(TEN_SECS, run_turn(&session, &emitter))
        .await
        .expect("turn ends");

    assert_eq!(count(&emitter, "chat-provider-confirmation"), 0);
    assert_eq!(
        *resolutions.lock().unwrap(),
        vec![("r1".to_string(), ConfirmationOutcome::Cancelled)]
    );
}

/// A reused open id is ignored: the provider gets exactly one outcome for it,
/// the one of the request that is open.
#[tokio::test]
async fn test_reused_open_request_id_is_ignored_without_an_outcome() {
    let (provider, resolutions, _release) = ScriptedProvider::new(vec![], End::Hang);
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    let emitter = TestEmitter::default();
    let handle = super::super::provider_notices::handle_confirmation;
    handle(&session, Uuid::new_v4(), &emitter, confirmation("r1"));
    handle(&session, Uuid::new_v4(), &emitter, confirmation("r1"));

    assert_eq!(count(&emitter, "chat-provider-confirmation"), 1);
    assert!(resolutions.lock().unwrap().is_empty());
    assert_eq!(
        session.answer_provider_confirmation("0", "yes"),
        ProviderAnswerResult::Resolved
    );
    assert_eq!(
        *resolutions.lock().unwrap(),
        vec![(
            "r1".to_string(),
            ConfirmationOutcome::Chosen("yes".to_string())
        )]
    );
}

/// Side calls (title, compaction, notes, second opinion) cannot ask the
/// user: the collector resolves a question as cancelled on the provider.
#[tokio::test]
async fn test_side_call_collector_resolves_a_confirmation_as_cancelled() {
    let (provider, resolutions, _release) = ScriptedProvider::new(
        vec![
            AiEvent::TextDelta("hi".to_string()),
            AiEvent::ConfirmationRequested(confirmation("r1")),
            AiEvent::Done,
        ],
        End::StreamEnds,
    );
    let (text, end) = crate::side_call::collect_side_call_text(
        &provider,
        ssh_manager_core::ai::RedactedContext::for_tests(ssh_manager_core::ai::SessionContext {
            system_context: String::new(),
            history: Vec::new(),
            available_actions: Vec::new(),
            max_tokens_hint: None,
        }),
        |_| std::future::ready(()),
    )
    .await;

    assert_eq!(text, "hi");
    assert!(matches!(end, crate::side_call::SideCallEnd::Done));
    assert_eq!(
        *resolutions.lock().unwrap(),
        vec![("r1".to_string(), ConfirmationOutcome::Cancelled)]
    );
}

fn empty_side_call_context() -> ssh_manager_core::ai::RedactedContext {
    ssh_manager_core::ai::RedactedContext::for_tests(ssh_manager_core::ai::SessionContext {
        system_context: String::new(),
        history: Vec::new(),
        available_actions: Vec::new(),
        max_tokens_hint: None,
    })
}

/// A side call that asks with an id the chat turn holds open gives the
/// provider no outcome for it; the user's answer stays the only one. Another
/// id is still cancelled.
#[tokio::test]
async fn test_side_call_with_an_open_chat_id_gets_no_outcome() {
    let (provider, resolutions, _release) = ScriptedProvider::new(
        vec![
            AiEvent::ConfirmationRequested(confirmation("r1")),
            AiEvent::ConfirmationRequested(confirmation("other")),
            AiEvent::Done,
        ],
        End::StreamEnds,
    );
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    let emitter = TestEmitter::default();
    super::super::provider_notices::handle_confirmation(
        &session,
        Uuid::new_v4(),
        &emitter,
        confirmation("r1"),
    );

    let (_, end) = crate::side_call::collect_session_side_call_text(
        &session,
        &*session.chat_provider().unwrap().provider,
        empty_side_call_context(),
        |_| std::future::ready(()),
    )
    .await;
    assert!(matches!(end, crate::side_call::SideCallEnd::Done));
    assert_eq!(
        *resolutions.lock().unwrap(),
        vec![("other".to_string(), ConfirmationOutcome::Cancelled)]
    );

    assert_eq!(
        session.answer_provider_confirmation("0", "yes"),
        ProviderAnswerResult::Resolved
    );
    assert_eq!(
        *resolutions.lock().unwrap(),
        vec![
            ("other".to_string(), ConfirmationOutcome::Cancelled),
            (
                "r1".to_string(),
                ConfirmationOutcome::Chosen("yes".to_string())
            )
        ]
    );
}

/// A confirmation id that is unusable (control character, secret) is
/// refused as cancelled and never emitted.
#[tokio::test]
async fn test_confirmation_with_an_unusable_id_is_refused_and_not_emitted() {
    let (provider, resolutions, _release) = ScriptedProvider::new(vec![], End::Hang);
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    let emitter = TestEmitter::default();
    let mut bad_option = confirmation("r2");
    bad_option.options[0].id = PLANTED_KEY.to_string();
    for bad in [
        confirmation("r\u{7}1"),
        confirmation(PLANTED_KEY),
        bad_option,
    ] {
        super::super::provider_notices::handle_confirmation(
            &session,
            Uuid::new_v4(),
            &emitter,
            bad,
        );
    }
    assert_eq!(count(&emitter, "chat-provider-confirmation"), 0);
    assert_eq!(resolutions.lock().unwrap().len(), 3);
    assert!(resolutions
        .lock()
        .unwrap()
        .iter()
        .all(|(_, o)| *o == ConfirmationOutcome::Cancelled));
    assert!(session.open_provider_confirmations().is_empty());
}

/// The explicit close path (`reject_pending_confirmation_on_close`) resolves
/// open provider confirmations as cancelled.
#[tokio::test]
async fn test_close_path_resolves_open_confirmations_as_cancelled() {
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

    crate::session::reject_pending_confirmation_on_close(
        Uuid::new_v4(),
        Some(&session),
        &crate::mcp_sessions::McpSessionRegistry::new(),
        &ConfirmationRegistry::new(),
    );

    assert_eq!(
        *resolutions.lock().unwrap(),
        vec![("r1".to_string(), ConfirmationOutcome::Cancelled)]
    );
}

/// The note proposal on disconnect is a side call: a provider question is
/// refused, except for an id that the chat turn holds open.
#[tokio::test]
async fn test_note_proposal_refuses_confirmations_but_not_an_open_chat_id() {
    let (provider, resolutions, _release) = ScriptedProvider::new(
        vec![
            AiEvent::ConfirmationRequested(confirmation("r1")),
            AiEvent::ConfirmationRequested(confirmation("other")),
            AiEvent::Done,
        ],
        End::StreamEnds,
    );
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    session.ai.context.lock().await.history.push(ChatMessage {
        role: Role::ActionResult,
        content: MessageContent::CommandResult {
            command: "uptime".to_string(),
            output: output("up"),
            cancelled: false,
            waiting_for_input: false,
        },
    });
    let emitter = TestEmitter::default();
    super::super::provider_notices::handle_confirmation(
        &session,
        Uuid::new_v4(),
        &emitter,
        confirmation("r1"),
    );

    crate::orchestration::notes::suggest_note_update_on_disconnect(
        &session,
        Uuid::new_v4(),
        &emitter,
        &profile_store_with_server(&session),
        &ConfirmationRegistry::new(),
        &CLOSE_WITH_SWITCH_ON,
    )
    .await;

    assert_eq!(
        *resolutions.lock().unwrap(),
        vec![("other".to_string(), ConfirmationOutcome::Cancelled)]
    );
}

/// The rolling summary and the auto-title run on the session's own provider:
/// a question with an id the chat turn holds open gets no outcome there
/// either (each fails if its call goes back to the plain collector).
#[tokio::test]
async fn test_summary_and_title_side_calls_leave_an_open_chat_id_alone() {
    let events = vec![
        AiEvent::ConfirmationRequested(confirmation("r1")),
        AiEvent::TextDelta("Short title".to_string()),
        AiEvent::Done,
    ];
    let (provider, resolutions, _release) = ScriptedProvider::new(events.clone(), End::StreamEnds);
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    let emitter = TestEmitter::default();
    super::super::provider_notices::handle_confirmation(
        &session,
        Uuid::new_v4(),
        &emitter,
        confirmation("r1"),
    );
    let round = ChatMessage {
        role: Role::User,
        content: MessageContent::Text("list files".to_string()),
    };
    let summary = crate::compaction::generate_rolling_summary_for_tests(
        &session,
        Uuid::new_v4(),
        &emitter,
        &[round],
    )
    .await;
    assert_eq!(summary.as_deref(), Some("Short title"));
    assert!(
        resolutions.lock().unwrap().is_empty(),
        "summary call must not resolve the open id"
    );

    let (provider, resolutions, _release) = ScriptedProvider::new(events, End::StreamEnds);
    let (mut session, chat_store, _id, _tmp) =
        session_with_real_chat_persistence(vec![AiEvent::Done], MockSshTransport::default()).await;
    session.set_ai_provider_for_tests(Box::new(provider));
    session.ai.context.lock().await.history.push(ChatMessage {
        role: Role::User,
        content: MessageContent::Text("list files".to_string()),
    });
    super::super::provider_notices::handle_confirmation(
        &session,
        Uuid::new_v4(),
        &emitter,
        confirmation("r1"),
    );
    crate::orchestration::generate_session_title_on_disconnect(&session, Uuid::new_v4(), &emitter)
        .await;
    assert_eq!(
        chat_store
            .list_sessions_for_server(&session.server_id)
            .await
            .unwrap()[0]
            .title
            .as_deref(),
        Some("Short title")
    );
    assert!(
        resolutions.lock().unwrap().is_empty(),
        "title call must not resolve the open id"
    );
}

#[tokio::test]
async fn test_reused_request_id_is_announced_under_a_new_key() {
    let (provider, resolutions, _release) = ScriptedProvider::new(vec![], End::Hang);
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    let emitter = TestEmitter::default();
    let handle = |emitter: &TestEmitter| {
        super::super::provider_notices::handle_confirmation(
            &session,
            Uuid::new_v4(),
            emitter,
            confirmation("x"),
        )
    };
    handle(&emitter);
    let first = open_keys(&session);
    assert_eq!(first.len(), 1);
    assert_eq!(
        session.answer_provider_confirmation(&first[0], "yes"),
        ProviderAnswerResult::Resolved
    );
    handle(&emitter);
    let second = open_keys(&session);
    assert_eq!(second.len(), 1);
    assert_ne!(first, second);

    // The answer meant for the first question cannot resolve the second.
    assert_eq!(
        session.answer_provider_confirmation(&first[0], "yes"),
        ProviderAnswerResult::UnknownRequest
    );
    assert_eq!(resolutions.lock().unwrap().len(), 1);
    let keys: Vec<String> = emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|(n, _)| n == "chat-provider-confirmation")
        .map(|(_, p)| p["key"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(keys, vec![first[0].clone(), second[0].clone()]);
}
