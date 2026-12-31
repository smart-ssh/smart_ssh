//! Issue #694: total request deadline, wait-state event and request log
//! lines (first content, finish with outcome; no content in the log).

use std::time::Duration;

use uuid::Uuid;

use ssh_manager_core::ai::{AiError, AiEvent, AiProvider};

use crate::events::TestEmitter;
use crate::test_support::log_capture;

use ssh_manager_core::filter::FilterEngine;

use super::super::test_support::*;
use super::*;

const SECRET_TEXT: &str = "SECRET-ANSWER-TEXT";

/// Streams `SECRET_TEXT` deltas every `every` forever.
struct SlowDeltas {
    every: Duration,
}

impl AiProvider for SlowDeltas {
    fn send(
        &self,
        _context: RedactedContext,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = AiEvent> + Send>> {
        let every = self.every;
        Box::pin(futures::stream::unfold((), move |()| async move {
            tokio::time::sleep(every).await;
            Some((AiEvent::TextDelta(SECRET_TEXT.to_string()), ()))
        }))
    }
}

/// Never yields anything.
struct Silent;

impl AiProvider for Silent {
    fn send(
        &self,
        _context: RedactedContext,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = AiEvent> + Send>> {
        Box::pin(futures::stream::pending())
    }
}

async fn session_for(provider: impl AiProvider + 'static) -> Session {
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    session.ai.context.lock().await.history.push(ChatMessage {
        role: Role::User,
        content: MessageContent::Text("hello".to_string()),
    });
    session
}

fn names(emitter: &TestEmitter) -> Vec<(String, serde_json::Value)> {
    emitter.events.lock().unwrap().clone()
}

async fn run(session: &Session, emitter: &TestEmitter) {
    run_chat_turn(
        session,
        Uuid::new_v4(),
        emitter,
        &InMemoryProfileStore::default(),
        &ConfirmationRegistry::new(),
    )
    .await;
}

/// Deltas every 30 s for 11 minutes: the request ends at 10 minutes with the
/// total-deadline error; the text received so far stays (flushed).
#[tokio::test(start_paused = true)]
async fn test_total_deadline_ends_a_request_that_keeps_streaming() {
    log_capture::start_recording();
    let session = session_for(SlowDeltas {
        every: Duration::from_secs(30),
    })
    .await;
    let emitter = TestEmitter::default();
    let start = tokio::time::Instant::now();

    run(&session, &emitter).await;

    assert_eq!(start.elapsed(), TOTAL_REQUEST_DEADLINE);
    let events = names(&emitter);
    let deltas = events
        .iter()
        .filter(|(n, _)| n == "chat-text-delta")
        .count();
    assert_eq!(
        deltas, 19,
        "text received before the deadline stays visible"
    );
    let (_, err) = events.iter().find(|(n, _)| n == "chat-error").unwrap();
    assert_eq!(err["code"], "AI_TOTAL_DEADLINE");
    assert_eq!(err["timeoutSecs"], 600);
    assert_eq!(
        err["providerName"],
        session.chat_provider().unwrap().label.as_str()
    );
    // The history keeps the partial answer.
    let history = session.ai.context.lock().await.history.clone();
    assert!(history.iter().any(|m| matches!(
        &m.content,
        MessageContent::Text(t) if t.contains(SECRET_TEXT)
    )));

    let log = log_capture::recorded_text();
    assert!(log.contains("\"outcome\":\"total_deadline\""), "{log}");
    assert!(log.contains("time_to_first_content_ms"), "{log}");
    let lines = log_capture::recorded_lines_at_info_or_above();
    assert!(
        !lines.iter().any(|l| l.contains(SECRET_TEXT)),
        "answer text must not be logged: {lines:?}"
    );
}

/// The wait state is announced when the request is sent.
#[tokio::test(start_paused = true)]
async fn test_request_started_event_names_the_provider() {
    let session = session_for(SlowDeltas {
        every: Duration::from_secs(30),
    })
    .await;
    let emitter = TestEmitter::recording_request_started();
    run(&session, &emitter).await;
    let events = names(&emitter);
    let (_, started) = events
        .iter()
        .find(|(n, _)| n == "chat-ai-request-started")
        .expect("request-started event");
    assert_eq!(
        started["providerName"],
        session.chat_provider().unwrap().label.as_str()
    );
}

/// A provider error is logged with outcome `error`, a content timeout with
/// `content_timeout`.
#[tokio::test]
async fn test_error_outcomes_are_logged() {
    for (err, outcome) in [
        (AiError::Timeout { secs: 120 }, "content_timeout"),
        (AiError::AuthenticationFailed, "error"),
    ] {
        log_capture::start_recording();
        let session =
            session_for(MockAiProvider::with_rounds(vec![vec![AiEvent::Error(err)]])).await;
        let emitter = TestEmitter::default();
        run(&session, &emitter).await;
        let log = log_capture::recorded_text();
        assert!(log.contains(&format!("\"outcome\":\"{outcome}\"")), "{log}");
    }
}

/// Stop during the wait ends the request and logs `stopped_by_user`.
#[tokio::test(start_paused = true)]
async fn test_stop_during_wait_logs_stopped_by_user() {
    log_capture::start_recording();
    let session = session_for(Silent).await;
    let emitter = TestEmitter::default();
    let stopper = async {
        tokio::time::sleep(Duration::from_secs(7)).await;
        session.request_auto_continue_stop();
    };
    tokio::join!(run(&session, &emitter), stopper);

    let log = log_capture::recorded_text();
    assert!(log.contains("\"outcome\":\"stopped_by_user\""), "{log}");
    assert!(log.contains("\"duration_ms\":7000"), "{log}");
}

/// Issue #2044: the time a person takes to decide on a proposed action does
/// not count toward the total deadline; the rest of the round still runs.
#[tokio::test(start_paused = true)]
async fn test_user_wait_does_not_count_toward_the_total_deadline() {
    let provider = MockAiProvider::with_rounds(vec![
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "rm -rf /data".to_string(),
            }),
            AiEvent::TextDelta("after the decision".to_string()),
            AiEvent::Done,
        ],
        vec![AiEvent::Done],
    ]);
    let session = session_with_ai_provider(
        provider,
        MockSshTransport::default().with_response("rm -rf /data", output("")),
    );
    session.ai.context.lock().await.history.push(ChatMessage {
        role: Role::User,
        content: MessageContent::Text("hello".to_string()),
    });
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
        let id = loop {
            if let Some(id) =
                *ssh_manager_core::sync::lock_tolerating_poison(&session.conn.pending_action)
            {
                break id;
            }
            tokio::task::yield_now().await;
        };
        tokio::time::advance(TOTAL_REQUEST_DEADLINE + Duration::from_secs(100)).await;
        confirmations
            .resolve(&id, ActionUserDecision::Approve)
            .expect("still pending");
    };
    tokio::join!(turn, responder);

    let events = names(&emitter);
    assert!(
        events.iter().all(|(n, _)| n != "chat-error"),
        "no error after a long user wait: {events:?}"
    );
    assert!(events
        .iter()
        .any(|(n, p)| n == "chat-text-delta" && p.to_string().contains("after the decision")));
}

/// Issue #2044: a provider that closes the stream with an error while the
/// user decided does not leave an error card; the approved action still runs
/// and its follow-up round starts (as it does after a short wait too). Without a long wait the error is shown.
#[tokio::test(start_paused = true)]
async fn test_stream_error_after_a_long_user_wait_is_not_an_error_card() {
    let two_days = Duration::from_secs(2 * 24 * 3600);
    let closed = || AiError::NetworkError("stream closed".to_string());
    // (wait, approve, error, error card expected)
    for (wait, approve, error, expect_error) in [
        (two_days, true, closed(), false),
        (Duration::ZERO, true, closed(), true),
        // A denied proposal executes nothing: the error is not hidden.
        (two_days, false, closed(), true),
        // Only transport-class errors count as a closed stream.
        (two_days, true, AiError::AuthenticationFailed, true),
        // ProviderUnavailable is the catch-all of unclassified errors.
        (
            two_days,
            true,
            AiError::ProviderUnavailable("boom".to_string()),
            true,
        ),
    ] {
        let provider = MockAiProvider::with_rounds(vec![
            vec![
                AiEvent::ActionProposed(AiAction::SuggestCommand {
                    command: "rm -rf /data".to_string(),
                }),
                AiEvent::Error(error),
            ],
            vec![AiEvent::Done],
        ]);
        let session = session_with_ai_provider(
            provider,
            MockSshTransport::default().with_response("rm -rf /data", output("")),
        );
        session.ai.context.lock().await.history.push(ChatMessage {
            role: Role::User,
            content: MessageContent::Text("hello".to_string()),
        });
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
            let id = loop {
                if let Some(id) =
                    *ssh_manager_core::sync::lock_tolerating_poison(&session.conn.pending_action)
                {
                    break id;
                }
                tokio::task::yield_now().await;
            };
            tokio::time::advance(wait).await;
            let decision = if approve {
                ActionUserDecision::Approve
            } else {
                ActionUserDecision::Deny
            };
            confirmations.resolve(&id, decision).expect("still pending");
        };
        tokio::join!(turn, responder);

        let events = names(&emitter);
        let has_error = events.iter().any(|(n, _)| n == "chat-error");
        assert_eq!(
            has_error, expect_error,
            "wait {wait:?}, approve {approve}: {events:?}"
        );
        if approve {
            assert!(
                events
                    .iter()
                    .any(|(n, _)| n == "chat-auto-continuation-started"),
                "the approved action's follow-up round starts: wait {wait:?}"
            );
        }
    }
}

/// Issue #2044: the hidden-error flag covers the first event after the wait
/// only; an error later in the same round is shown.
#[tokio::test(start_paused = true)]
async fn test_stream_error_after_the_first_event_is_still_an_error_card() {
    let provider = MockAiProvider::with_rounds(vec![
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "rm -rf /data".to_string(),
            }),
            AiEvent::TextDelta("more".to_string()),
            AiEvent::Error(AiError::NetworkError("late".to_string())),
        ],
        vec![AiEvent::Done],
    ]);
    let session = session_with_ai_provider(
        provider,
        MockSshTransport::default().with_response("rm -rf /data", output("")),
    );
    session.ai.context.lock().await.history.push(ChatMessage {
        role: Role::User,
        content: MessageContent::Text("hello".to_string()),
    });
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
        let id = loop {
            if let Some(id) =
                *ssh_manager_core::sync::lock_tolerating_poison(&session.conn.pending_action)
            {
                break id;
            }
            tokio::task::yield_now().await;
        };
        tokio::time::advance(Duration::from_secs(2 * 24 * 3600)).await;
        confirmations
            .resolve(&id, ActionUserDecision::Approve)
            .expect("still pending");
    };
    tokio::join!(turn, responder);
    assert!(names(&emitter).iter().any(|(n, _)| n == "chat-error"));
}

/// Issue #2044: a quick approval followed by a long command run (the
/// decision wait itself was short) must still show a transport error as an
/// error card: only the confirmation wait counts, not the run.
#[tokio::test(start_paused = true)]
async fn test_quick_approval_then_long_command_run_still_shows_the_error_card() {
    let provider = MockAiProvider::with_rounds(vec![
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "rm -rf /data".to_string(),
            }),
            AiEvent::Error(AiError::NetworkError("stream closed".to_string())),
        ],
        vec![AiEvent::Done],
    ]);
    let session = session_with_ai_provider(
        provider,
        MockSshTransport::default()
            .with_response("rm -rf /data", output(""))
            .with_delay("rm -rf /data", Duration::from_secs(3600)),
    );
    session.ai.context.lock().await.history.push(ChatMessage {
        role: Role::User,
        content: MessageContent::Text("hello".to_string()),
    });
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
        let id = loop {
            if let Some(id) =
                *ssh_manager_core::sync::lock_tolerating_poison(&session.conn.pending_action)
            {
                break id;
            }
            tokio::task::yield_now().await;
        };
        confirmations
            .resolve(&id, ActionUserDecision::Approve)
            .expect("still pending");
    };
    tokio::join!(turn, responder);
    assert!(
        names(&emitter).iter().any(|(n, _)| n == "chat-error"),
        "quick approval, long run: {:?}",
        names(&emitter)
    );
}

/// Issue #2044: an Allow rule auto-runs a long command (no user decision at
/// all); a transport error right after it is still an error card.
#[tokio::test(start_paused = true)]
async fn test_long_rule_approved_auto_run_still_shows_the_error_card() {
    let provider = MockAiProvider::with_rounds(vec![
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "echo long".to_string(),
            }),
            AiEvent::Error(AiError::NetworkError("stream closed".to_string())),
        ],
        vec![AiEvent::Done],
    ]);
    let mut session = session_with_ai_provider(
        provider,
        MockSshTransport::default()
            .with_response("echo long", output(""))
            .with_delay("echo long", Duration::from_secs(3600)),
    );
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowEverythingPolicyStore)));
    session.ai.context.lock().await.history.push(ChatMessage {
        role: Role::User,
        content: MessageContent::Text("hello".to_string()),
    });
    let emitter = TestEmitter::default();
    run_chat_turn(
        &session,
        Uuid::new_v4(),
        &emitter,
        &InMemoryProfileStore::default(),
        &ConfirmationRegistry::new(),
    )
    .await;
    let events = names(&emitter);
    assert!(
        events.iter().any(|(n, _)| n == "chat-error"),
        "auto-run: {events:?}"
    );
}

/// Issue #2044: only the confirmation wait makes an approval "long": a quick
/// approval, a long wait that ended in a denial and a long wait without any
/// approval suppress nothing.
#[test]
fn test_user_approval_counts_only_a_long_approved_confirmation_wait() {
    use super::request_trace::UserApproval;
    use crate::orchestration::ApprovalObserver;
    let long = Duration::from_secs(3600);

    let quick = UserApproval::default();
    quick.confirmation_waited(Duration::from_secs(1));
    quick.action_approved();
    assert!(!quick.approved_after_long_wait());

    let auto_run = UserApproval::default();
    assert!(!auto_run.approved_after_long_wait());

    let denied = UserApproval::default();
    denied.confirmation_waited(long);
    assert!(!denied.approved_after_long_wait());

    let approved = UserApproval::default();
    approved.confirmation_waited(long);
    approved.action_approved();
    assert!(approved.approved_after_long_wait());
}
