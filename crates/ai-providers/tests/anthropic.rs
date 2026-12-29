//! Wiremock-basierte Tests für `AnthropicProvider` (Spec 0006, Abschnitt 7,
//! zweiter Block).

use std::sync::Arc;

use ai_providers::{AnthropicProvider, ProviderBudgetGuard};
use futures::StreamExt;
use ssh_manager_core::ai::RedactedContext;
use ssh_manager_core::ai::{default_action_schemas, AiError, AiEvent, AiProvider, SessionContext};
use ssh_manager_core::profiles::AiAction;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// Spec 0087, T13: s. identischer Kommentar in
/// `crates/ai-providers/tests/openai_compatible.rs::BodyContains` — der
/// tatsächlich gesendete `max_tokens`-Wert muss belegt werden, nicht nur
/// die Zahl der Requests.
struct BodyContains(String);

impl wiremock::Match for BodyContains {
    fn matches(&self, request: &Request) -> bool {
        String::from_utf8_lossy(&request.body).contains(self.0.as_str())
    }
}

/// Spec 0061: jeder Test baut seinen eigenen, unabhängigen Wächter — kein
/// geteilter Zustand zwischen Tests nötig, die Identität/Registry-Logik
/// wird eigenständig in `rate_limit_budget`s Unit-Tests geprüft.
fn test_budget() -> Arc<ProviderBudgetGuard> {
    Arc::new(ProviderBudgetGuard::new())
}

fn empty_context() -> SessionContext {
    SessionContext {
        system_context: "Testkontext".to_string(),
        history: Vec::new(),
        available_actions: default_action_schemas(),
        max_tokens_hint: None,
    }
}

async fn mock_server_with_sse_body(sse_body: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse_body.to_string()),
        )
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn test_native_tool_calling_success_yields_action_proposed() {
    let sse_body = "\
event: content_block_start\ndata: {\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
event: content_block_delta\ndata: {\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Klar,\"}}\n\n\
event: content_block_stop\ndata: {\"index\":0}\n\n\
event: content_block_start\ndata: {\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"suggest_command\",\"input\":{}}}\n\n\
event: content_block_delta\ndata: {\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"command\\\": \\\"ls -la\\\"}\"}}\n\n\
event: content_block_stop\ndata: {\"index\":1}\n\n\
event: message_delta\ndata: {\"delta\":{\"stop_reason\":\"tool_use\"}}\n\n\
event: message_stop\ndata: {}\n\n";
    let server = mock_server_with_sse_body(sse_body).await;
    let provider = AnthropicProvider::new(
        server.uri(),
        "claude-test",
        "test-key",
        true,
        test_budget(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert_eq!(events[0], AiEvent::TextDelta("Klar,".to_string()));
    assert_eq!(
        events[1],
        AiEvent::ActionProposed(AiAction::SuggestCommand {
            command: "ls -la".to_string()
        })
    );
    assert_eq!(events[2], AiEvent::Done);
    assert_eq!(events.len(), 3);
}

#[tokio::test]
async fn test_fallback_mode_parses_action_block_after_stream_completes() {
    let sse_body = "\
event: content_block_start\ndata: {\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
event: content_block_delta\ndata: {\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Sicher. \"}}\n\n\
event: content_block_delta\ndata: {\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"<!--ACTION-->{\\\"action\\\": \\\"suggest_command\\\", \\\"parameters\\\": {\\\"command\\\": \\\"df -h\\\"}}<!--/ACTION-->\"}}\n\n\
event: content_block_delta\ndata: {\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\" Fertig.\"}}\n\n\
event: content_block_stop\ndata: {\"index\":0}\n\n\
event: message_delta\ndata: {\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n\
event: message_stop\ndata: {}\n\n";
    let server = mock_server_with_sse_body(sse_body).await;
    let provider = AnthropicProvider::new(
        server.uri(),
        "claude-test",
        "test-key",
        false,
        test_budget(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert_eq!(events.len(), 3);
    let AiEvent::TextDelta(text) = &events[0] else {
        panic!("erwartetes TextDelta, bekam {:?}", events[0]);
    };
    assert!(!text.contains("<!--ACTION-->"));
    assert!(text.contains("Sicher."));
    assert!(text.contains("Fertig."));
    assert_eq!(
        events[1],
        AiEvent::ActionProposed(AiAction::SuggestCommand {
            command: "df -h".to_string()
        })
    );
    assert_eq!(events[2], AiEvent::Done);
}

#[tokio::test]
async fn test_fallback_mode_treats_malformed_action_block_as_plain_text() {
    let full_text = "Text vor <!--ACTION-->{invalid<!--/ACTION--> Text danach";
    let sse_body = format!(
        "event: content_block_start\ndata: {{\"index\":0,\"content_block\":{{\"type\":\"text\",\"text\":\"\"}}}}\n\n\
event: content_block_delta\ndata: {{\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":{}}}}}\n\n\
event: content_block_stop\ndata: {{\"index\":0}}\n\n\
event: message_stop\ndata: {{}}\n\n",
        serde_json::to_string(full_text).unwrap()
    );
    let server = mock_server_with_sse_body(&sse_body).await;
    let provider = AnthropicProvider::new(
        server.uri(),
        "claude-test",
        "test-key",
        false,
        test_budget(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert_eq!(
        events,
        vec![AiEvent::TextDelta(full_text.to_string()), AiEvent::Done]
    );
}

/// Streams `text` as one answer of the fallback mode with the given
/// `stop_reason` and returns the events.
async fn fallback_events(text: &str, stop_reason: &str) -> Vec<AiEvent> {
    let sse_body = format!(
        "event: content_block_start\ndata: {{\"index\":0,\"content_block\":{{\"type\":\"text\",\"text\":\"\"}}}}\n\n\
event: content_block_delta\ndata: {{\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":{}}}}}\n\n\
event: content_block_stop\ndata: {{\"index\":0}}\n\n\
event: message_delta\ndata: {{\"delta\":{{\"stop_reason\":\"{stop_reason}\"}}}}\n\n\
event: message_stop\ndata: {{}}\n\n",
        serde_json::json!(text)
    );
    let server = mock_server_with_sse_body(&sse_body).await;
    let provider = AnthropicProvider::new(
        server.uri(),
        "claude-test",
        "test-key",
        false,
        test_budget(),
        None,
    );
    provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await
}

#[tokio::test]
async fn test_fallback_max_tokens_answer_cuts_unclosed_and_cut_off_marker() {
    for (text, expected) in [
        ("Sure.<!--ACTION-->{\"act", "Sure."),
        ("Sure.<!--ACTI", "Sure."),
        ("a <!-- note", "a <!-- note"),
        (
            "Hi <!--ACTION-->not json<!--/ACTION-->",
            "Hi <!--ACTION-->not json<!--/ACTION-->",
        ),
    ] {
        assert_eq!(
            fallback_events(text, "max_tokens").await,
            vec![
                AiEvent::TextDelta(expected.to_string()),
                AiEvent::TextTruncated
            ],
            "{text}"
        );
    }
}

#[tokio::test]
async fn test_fallback_max_tokens_closed_valid_block_is_not_proposed() {
    let text = "Sure.<!--ACTION-->{\"action\": \"suggest_command\", \"parameters\": {\"command\": \"ls\"}}<!--/ACTION-->";
    assert_eq!(
        fallback_events(text, "max_tokens").await,
        vec![AiEvent::Error(AiError::ResponseTruncated)]
    );
}

#[tokio::test]
async fn test_fallback_normal_finish_keeps_unclosed_block_as_text() {
    let text = "Sure.<!--ACTION-->{\"act";
    assert_eq!(
        fallback_events(text, "end_turn").await,
        vec![AiEvent::TextDelta(text.to_string()), AiEvent::Done]
    );
}

#[tokio::test]
async fn test_fallback_refusal_keeps_unclosed_block_as_text() {
    let text = "Sure.<!--ACTION-->{\"act";
    assert_eq!(
        fallback_events(text, "refusal").await,
        vec![AiEvent::TextDelta(text.to_string()), AiEvent::Refused]
    );
}

#[tokio::test]
async fn test_authentication_failure_maps_401_to_ai_error() {
    let server = MockServer::start().await;
    // Spec-Reviewer-Fund (Spec 0051, Review dieses Schritts): `.expect(1)`
    // beweist, dass nur 429 automatisch wiederholt wird — ohne diese
    // Zählung würde eine Regression zu "jeder Nicht-Erfolgs-Status wird
    // wiederholt" unbemerkt bleiben (die reine Endzustands-Assertion unten
    // wäre in beiden Fällen identisch grün).
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(401).set_body_string("unauthorized"))
        .expect(1)
        .mount(&server)
        .await;
    let provider = AnthropicProvider::new(
        server.uri(),
        "claude-test",
        "bad-key",
        true,
        test_budget(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert_eq!(events, vec![AiEvent::Error(AiError::AuthenticationFailed)]);
}

/// Spec 0051, Teil 1: ein 429 mit `Retry-After` wird automatisch wiederholt
/// und, sobald der Provider wieder antwortet, kehrt `send()` zu einem
/// normalen erfolgreichen Stream zurück — kein Abbruch, kein Hängen. Der
/// Wechsel von "immer 429" auf "danach 200" wird über die
/// Priorität+`up_to_n_times`-Kombination von wiremock simuliert (s.
/// `Mock::with_priority`-Doku: die höher priorisierte, `up_to_n_times(1)`
/// begrenzte 429-Mock hört nach dem ersten Treffer auf zu matchen, danach
/// greift die niedriger priorisierte 200-Mock).
#[tokio::test]
async fn test_429_with_retry_after_retries_and_then_succeeds() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "0")
                .set_body_string("rate limited"),
        )
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    let sse_body = "event: content_block_start\ndata: {\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
event: content_block_delta\ndata: {\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n\
event: content_block_stop\ndata: {\"index\":0}\n\n\
event: message_stop\ndata: {}\n\n";
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse_body.to_string()),
        )
        .with_priority(2)
        .mount(&server)
        .await;
    let provider = AnthropicProvider::new(
        server.uri(),
        "claude-test",
        "test-key",
        true,
        test_budget(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert_eq!(
        events,
        vec![AiEvent::TextDelta("ok".to_string()), AiEvent::Done]
    );
}

/// Spec 0051, Teil 1: bleibt der Provider dauerhaft bei 429, gibt `send()`
/// nach der harten Obergrenze an Versuchen auf — statt endlos zu warten
/// oder zu hängen — und liefert `AiEvent::Error(AiError::RateLimited)`.
/// `Retry-After: 0` hält den Test schnell, ohne die Backoff-Logik selbst
/// zu berühren (die ist in `crate::retry` isoliert unit-getestet).
#[tokio::test]
async fn test_persistent_429_gives_up_after_attempt_cap_with_rate_limited_error() {
    let server = MockServer::start().await;
    // `.expect(4)` (nicht nur der Endzustand `Error(RateLimited)`, den auch
    // der ungefixte Stand ohne jeden Retry sofort liefern würde) ist hier
    // der eigentliche Regressionstest: `MockServer` panickt beim Shutdown,
    // falls nicht exakt `crate::retry::MAX_ATTEMPTS` (4) Requests
    // ankamen — ohne diese Zählung würde dieser Test tautologisch
    // sowohl gegen den gefixten als auch den ungefixten Stand grün sein.
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "0")
                .set_body_string("rate limited"),
        )
        .expect(4)
        .mount(&server)
        .await;
    let provider = AnthropicProvider::new(
        server.uri(),
        "claude-test",
        "test-key",
        true,
        test_budget(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert_eq!(events, vec![AiEvent::Error(AiError::RateLimited)]);
}

/// Spec-Reviewer-Fund (Spec 0051, Review dieses Schritts): ein
/// `Retry-After`, das länger ist als das verbleibende Gesamtzeit-Budget,
/// muss sofort aufgeben statt trotzdem noch einen (zu frühen) Request zu
/// schicken — `.expect(1)` beweist, dass tatsächlich nur der Erstversuch
/// stattfindet, nicht erst nach einem (in einem echten Test unpraktikablen)
/// stundenlangen Warten.
#[tokio::test]
async fn test_retry_after_longer_than_total_budget_gives_up_without_extra_request() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "3600")
                .set_body_string("rate limited"),
        )
        .expect(1)
        .mount(&server)
        .await;
    let provider = AnthropicProvider::new(
        server.uri(),
        "claude-test",
        "test-key",
        true,
        test_budget(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert_eq!(events, vec![AiEvent::Error(AiError::RateLimited)]);
}

/// Spec 0061, Abschnitt 1: die `anthropic-ratelimit-*`-Header werden auf
/// einer ERFOLGREICHEN Antwort gelesen — Integrationstest über den echten
/// `AnthropicProvider`, nicht nur den isolierten Header-Parser (s.
/// `rate_limit_budget`-Unit-Tests). Der Test hält denselben `Arc`, den der
/// Provider intern aktualisiert, und prüft danach dessen Zustand über das
/// öffentliche `wait_duration`-Verhalten (kein direkter Feldzugriff nötig).
#[tokio::test]
async fn test_rate_limit_headers_are_recorded_from_a_successful_response() {
    let server = MockServer::start().await;
    let sse_body = "event: content_block_start\ndata: {\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
event: content_block_delta\ndata: {\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n\
event: content_block_stop\ndata: {\"index\":0}\n\n\
event: message_stop\ndata: {}\n\n";
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .insert_header("anthropic-ratelimit-input-tokens-limit", "1000")
                .insert_header("anthropic-ratelimit-input-tokens-remaining", "50")
                .set_body_string(sse_body.to_string()),
        )
        .mount(&server)
        .await;
    let budget = test_budget();
    let provider = AnthropicProvider::new(
        server.uri(),
        "claude-test",
        "test-key",
        true,
        budget.clone(),
        None,
    );

    let _events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert!(
        budget.wait_duration(0).is_some(),
        "5% Restbudget aus den gelesenen Headern muss den Wächter zum Warten veranlassen"
    );
}

/// Spec 0061, Abschnitt 1: dieselben Header werden AUCH auf einer 429-
/// Antwort gelesen — genau der Fall, den `map_http_status` bisher (vor
/// Spec 0061) unwiederbringlich verworfen hätte.
#[tokio::test]
async fn test_rate_limit_headers_are_recorded_from_a_429_response() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "0")
                .insert_header("anthropic-ratelimit-requests-limit", "50")
                .insert_header("anthropic-ratelimit-requests-remaining", "0")
                .set_body_string("rate limited"),
        )
        .expect(4)
        .mount(&server)
        .await;
    let budget = test_budget();
    let provider = AnthropicProvider::new(
        server.uri(),
        "claude-test",
        "test-key",
        true,
        budget.clone(),
        None,
    );

    let _events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert!(
        budget.wait_duration(0).is_some(),
        "0 verbleibende Requests aus einer 429-Antwort müssen den Wächter zum Warten veranlassen"
    );
}

/// Spec 0065, Teil 3 (spec-reviewer-Fund, Testbarkeit-Lücke, ERHÖHT):
/// Ende-zu-Ende-Test über den echten `send()`-Retry-Mechanismus (nicht nur
/// `process_frame_stream` isoliert) — ein abgeschnittener Tool-Call löst
/// GENAU EINEN zweiten HTTP-Request aus, der (bei Erfolg) normal
/// durchgereicht wird. `.expect(2)` beweist, dass wirklich ein zweiter
/// Request rausging (nicht nur derselbe Body erneut lokal verarbeitet).
#[tokio::test]
async fn test_truncated_tool_call_triggers_exactly_one_retry_request_that_then_succeeds() {
    let server = MockServer::start().await;
    let truncated_body = "\
event: content_block_start\ndata: {\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"suggest_command\",\"input\":{}}}\n\n\
event: content_block_delta\ndata: {\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"command\\\": \\\"rm -rf /var/log/app\\\"}\"}}\n\n\
event: content_block_stop\ndata: {\"index\":0}\n\n\
event: message_delta\ndata: {\"delta\":{\"stop_reason\":\"max_tokens\"}}\n\n\
event: message_stop\ndata: {}\n\n";
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(truncated_body.to_string()),
        )
        .up_to_n_times(1)
        .with_priority(1)
        .expect(1)
        .mount(&server)
        .await;
    let complete_body = "\
event: content_block_start\ndata: {\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_2\",\"name\":\"suggest_command\",\"input\":{}}}\n\n\
event: content_block_delta\ndata: {\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"command\\\": \\\"ls -la\\\"}\"}}\n\n\
event: content_block_stop\ndata: {\"index\":0}\n\n\
event: message_delta\ndata: {\"delta\":{\"stop_reason\":\"tool_use\"}}\n\n\
event: message_stop\ndata: {}\n\n";
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(complete_body.to_string()),
        )
        .with_priority(2)
        .expect(1)
        .mount(&server)
        .await;
    let provider = AnthropicProvider::new(
        server.uri(),
        "claude-test",
        "test-key",
        true,
        test_budget(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    // `.expect(1)` auf beiden Mocks (per Drop-Assertion von wiremock) prüft
    // bereits die Request-Anzahl — hier zusätzlich das sichtbare Ergebnis:
    // der ERSTE (abgeschnittene) Tool-Call taucht NIRGENDS auf, nur der
    // zweite, vollständige.
    assert_eq!(
        events,
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "ls -la".to_string()
            }),
            AiEvent::Done
        ]
    );
}

/// Gegenprobe: scheitert auch der Retry (wieder `max_tokens`), gibt es
/// GENAU ZWEI Requests insgesamt (kein dritter, keine Schleife) und einen
/// sichtbaren `AiError::ResponseTruncated` statt einer Ausführung.
#[tokio::test]
async fn test_truncated_tool_call_that_fails_twice_yields_response_truncated_error_no_third_request(
) {
    let server = MockServer::start().await;
    let truncated_body = "\
event: content_block_start\ndata: {\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"suggest_command\",\"input\":{}}}\n\n\
event: content_block_delta\ndata: {\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"command\\\": \\\"rm -rf /var/log/app\\\"}\"}}\n\n\
event: content_block_stop\ndata: {\"index\":0}\n\n\
event: message_delta\ndata: {\"delta\":{\"stop_reason\":\"max_tokens\"}}\n\n\
event: message_stop\ndata: {}\n\n";
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(truncated_body.to_string()),
        )
        .expect(2)
        .mount(&server)
        .await;
    let provider = AnthropicProvider::new(
        server.uri(),
        "claude-test",
        "test-key",
        true,
        test_budget(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert_eq!(events, vec![AiEvent::Error(AiError::ResponseTruncated)]);
}

/// Spec 0066, §1: bricht der Aufrufer (Stopp) ab, während `send()` gerade
/// in der 429-Backoff-Wartezeit steckt, geht danach KEIN weiterer Request
/// mehr raus. Schützt vor allem dagegen, dass der Retry künftig in einem
/// losgelösten Task (`tokio::spawn`) läuft, der ein Verwerfen des Streams
/// überleben würde — dass der Stopp den Stream tatsächlich verwirft, prüft
/// `app_shell`s `test_stop_aborts_in_flight_ai_stream_immediately`.
#[tokio::test]
async fn test_dropping_stream_during_retry_backoff_sends_no_further_request() {
    let server = MockServer::start().await;
    // `.expect(1)`: wiremock prüft beim Drop des Servers, dass genau ein
    // Request ankam — ein Retry nach dem Abbruch würde das verletzen.
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "1")
                .set_body_string("rate limited"),
        )
        .expect(1)
        .mount(&server)
        .await;
    let provider = AnthropicProvider::new(
        server.uri(),
        "claude-test",
        "test-key",
        true,
        test_budget(),
        None,
    );

    let mut stream = provider.send(RedactedContext::for_tests(empty_context()));
    let polled = tokio::time::timeout(std::time::Duration::from_millis(300), stream.next()).await;
    assert!(
        polled.is_err(),
        "innerhalb der 1s-Backoff-Wartezeit darf noch kein Event kommen"
    );
    drop(stream);

    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
}

/// Spec 0068, Teil 4: eine Antwort mit ZWEI vollständigen `tool_use`-
/// Blöcken liefert zwei getrennte Aktionen in Reihenfolge — die
/// Orchestrierung entscheidet dann jede einzeln.
#[tokio::test]
async fn test_two_complete_tool_calls_yield_two_actions_in_order() {
    let sse_body = "event: content_block_start\ndata: {\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t1\",\"name\":\"suggest_command\"}}\n\n\
event: content_block_delta\ndata: {\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"command\\\": \\\"ls\\\"}\"}}\n\n\
event: content_block_stop\ndata: {\"index\":0}\n\n\
event: content_block_start\ndata: {\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t2\",\"name\":\"suggest_command\"}}\n\n\
event: content_block_delta\ndata: {\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"command\\\": \\\"uptime\\\"}\"}}\n\n\
event: content_block_stop\ndata: {\"index\":1}\n\n\
event: message_delta\ndata: {\"delta\":{\"stop_reason\":\"tool_use\"}}\n\n\
event: message_stop\ndata: {}\n\n";
    let server = mock_server_with_sse_body(sse_body).await;
    let provider = AnthropicProvider::new(
        server.uri(),
        "claude-test",
        "test-key",
        true,
        test_budget(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert_eq!(
        events,
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "ls".to_string()
            }),
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "uptime".to_string()
            }),
            AiEvent::Done,
        ]
    );
}

/// Spec 0087, T13 (A2.1, BL-0265): ein `max_tokens_override` (100 000), der
/// über dem Modell-Maximum von `claude-sonnet-4-5-...` (64 000) liegt, darf
/// der Abschneide-Retry NICHT unterschreiten. *Gegenbeweis (s. Bericht):*
/// vor diesem Fix sendete der Retry `min(200000, 64000) == 64000` — WENIGER
/// als der Override —, hier hätte der zweite Mock also nie getroffen und
/// wiremock beim Server-Drop wegen der `.expect(2)`-Zusage auf dem
/// einzigen (mit `max_tokens=100000` gebundenen) Mock einen fehlenden
/// zweiten Treffer moniert.
#[tokio::test]
async fn test_truncation_retry_never_sends_less_than_an_explicit_max_tokens_override() {
    let server = MockServer::start().await;
    let truncated_body = "\
event: content_block_start\ndata: {\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"suggest_command\"}}\n\n\
event: content_block_delta\ndata: {\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"command\\\": \\\"rm -rf /var/log/app\\\"}\"}}\n\n\
event: content_block_stop\ndata: {\"index\":0}\n\n\
event: message_delta\ndata: {\"delta\":{\"stop_reason\":\"max_tokens\"}}\n\n\
event: message_stop\ndata: {}\n\n";
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(BodyContains("\"max_tokens\":100000".to_string()))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(truncated_body.to_string()),
        )
        .expect(2)
        .mount(&server)
        .await;
    let provider = AnthropicProvider::new(
        server.uri(),
        "claude-sonnet-4-5-20250929",
        "test-key",
        true,
        test_budget(),
        Some(100_000),
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    // `.expect(2)` oben ist der eigentliche Beweis: BEIDE Requests trugen
    // `"max_tokens":100000` — würde der zweite Retry stattdessen 64000
    // (auf das Modell-Maximum gedeckelt statt beibehalten) schicken, träfe
    // der Mock nur einmal, und wiremock ließe den Server-Drop fehlschlagen.
    assert_eq!(events, vec![AiEvent::Error(AiError::ResponseTruncated)]);
}

/// Spec 0087, T11b (A1.1, Negativ): dieselbe 400-Antwort mit dem
/// OpenAI-kompatiblen Kontextgrenzen-Text ("maximum context length is …"),
/// aber gegen den Anthropic-Provider — die Kontext-Erkennung aus BL-0262
/// wirkt nur im OpenAI-kompatiblen Provider, nicht in der geteilten
/// `crate::error::map_http_status`. Genau EINE Anfrage, weiterhin
/// `ProviderUnavailable`. *Scheitert, wenn die Erkennung in der geteilten
/// Abbildungsfunktion liegt statt nur in `openai_compatible.rs`.*
#[tokio::test]
async fn test_context_length_wording_at_anthropic_provider_is_a_rejected_request() {
    let server = MockServer::start().await;
    let error_body = r#"{"error":{"message":"This model's maximum context length is 4096 tokens. However, you requested 8192 tokens.","type":"invalid_request_error"}}"#;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(400).set_body_string(error_body))
        .expect(1)
        .mount(&server)
        .await;
    let provider = AnthropicProvider::new(
        server.uri(),
        "claude-test",
        "test-key",
        true,
        test_budget(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert!(matches!(
        events.as_slice(),
        [AiEvent::Error(AiError::RejectedRequest(_))]
    ));
}

// --- Issue #169: Web-Werkzeuge vom Konto abgelehnt -----------------------

const WEB_SEARCH_DISABLED_BODY: &str = r#"{"type":"error","error":{"type":"invalid_request_error","message":"Web search is not enabled for this organization."}}"#;

async fn mock_server_with_error(status: u16, body: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(status)
                .insert_header("content-type", "application/json")
                .set_body_string(body.to_string()),
        )
        .mount(&server)
        .await;
    server
}

fn web_provider(uri: String, web_research: bool) -> AnthropicProvider {
    AnthropicProvider::new(uri, "claude-test", "test-key", true, test_budget(), None)
        .with_web_research(web_research)
}

fn sent_bodies(requests: &[Request]) -> Vec<String> {
    requests
        .iter()
        .map(|r| String::from_utf8_lossy(&r.body).to_string())
        .collect()
}

/// Die Ablehnung einer Anfrage mit Web-Werkzeug wird als eigener Fehler
/// gemeldet — der Provider selbst wiederholt nicht (das macht der
/// Haupt-Chat, über dieselbe Taktung und dasselbe Rate-Limit-Gate).
#[tokio::test]
async fn test_web_tool_rejection_is_reported_as_web_research_rejected() {
    let server = mock_server_with_error(400, WEB_SEARCH_DISABLED_BODY).await;
    let provider = web_provider(server.uri(), true);

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert_eq!(events.len(), 1, "{events:?}");
    assert!(
        matches!(&events[0], AiEvent::Error(AiError::WebResearchRejected(_))),
        "{events:?}"
    );
    let bodies = sent_bodies(&server.received_requests().await.unwrap());
    assert_eq!(bodies.len(), 1);
    assert!(bodies[0].contains("\"web_search\""));
}

/// Nach `disable_web_research` enthält die nächste Anfrage weder
/// `web_search` noch `web_fetch`; dieselbe Ablehnung ist dann ein normaler
/// Provider-Fehler und kann keinen weiteren Wiederholversuch auslösen.
#[tokio::test]
async fn test_after_disable_the_request_has_no_web_tools_and_cannot_be_rejected_again() {
    let server = mock_server_with_error(400, WEB_SEARCH_DISABLED_BODY).await;
    let provider = web_provider(server.uri(), true);
    let _: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    provider.disable_web_research();
    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    let bodies = sent_bodies(&server.received_requests().await.unwrap());
    assert_eq!(bodies.len(), 2);
    assert!(!bodies[1].contains("web_search"), "{}", bodies[1]);
    assert!(!bodies[1].contains("web_fetch"), "{}", bodies[1]);
    assert!(bodies[1].contains("suggest_command"));
    assert!(
        matches!(&events[..], [AiEvent::Error(AiError::RejectedRequest(_))]),
        "{events:?}"
    );
}

/// Ohne Web-Werkzeug in der Anfrage (Einstellung aus) ist dieselbe Antwort
/// nie eine Web-Ablehnung.
#[tokio::test]
async fn test_rejection_body_without_web_tools_in_request_is_a_plain_error() {
    let server = mock_server_with_error(400, WEB_SEARCH_DISABLED_BODY).await;
    let provider = web_provider(server.uri(), false);

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert!(
        matches!(&events[..], [AiEvent::Error(AiError::RejectedRequest(_))]),
        "{events:?}"
    );
}

type ErrorCheck = fn(&AiError) -> bool;

/// AC 2/3: andere Fehler einer Anfrage MIT Web-Werkzeug bleiben, was sie
/// waren — kein `WebResearchRejected`, also kein Wiederholversuch.
#[tokio::test]
async fn test_other_errors_with_web_tools_keep_their_usual_mapping() {
    let generic_400 = r#"{"type":"error","error":{"type":"invalid_request_error","message":"messages: at least one message is required"}}"#;
    let cases: [(u16, &str, ErrorCheck); 4] = [
        (400, generic_400, |e| {
            matches!(e, AiError::RejectedRequest(_))
        }),
        (401, WEB_SEARCH_DISABLED_BODY, |e| {
            matches!(e, AiError::AuthenticationFailed)
        }),
        (403, WEB_SEARCH_DISABLED_BODY, |e| {
            matches!(e, AiError::AuthenticationFailed)
        }),
        (500, WEB_SEARCH_DISABLED_BODY, |e| {
            matches!(e, AiError::RejectedRequest(_))
        }),
    ];
    for (status, body, expected) in cases {
        let server = mock_server_with_error(status, body).await;
        let provider = web_provider(server.uri(), true);

        let events: Vec<AiEvent> = provider
            .send(RedactedContext::for_tests(empty_context()))
            .collect()
            .await;

        match &events[..] {
            [AiEvent::Error(err)] => assert!(expected(err), "{status}: {err:?}"),
            other => panic!("{status}: {other:?}"),
        }
        assert_eq!(
            server.received_requests().await.unwrap().len(),
            1,
            "{status}"
        );
    }
}

const OK_SSE: &str = "event: content_block_start\ndata: {\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
event: content_block_delta\ndata: {\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n\
event: content_block_stop\ndata: {\"index\":0}\n\n\
event: message_stop\ndata: {}\n\n";

fn overload_provider(uri: String) -> AnthropicProvider {
    AnthropicProvider::new(uri, "claude-test", "test-key", true, test_budget(), None)
}

/// Issue #599: HTTP 529/503 are retried (here with `Retry-After: 0` to keep
/// the test fast); a success on the 2nd or 3rd attempt delivers normally,
/// after one `Retrying` event per retry.
#[tokio::test]
async fn test_issue_599_http_overload_is_retried_until_success() {
    for (status, failures) in [(529u16, 1u64), (503, 2)] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(status)
                    .insert_header("retry-after", "0")
                    .set_body_string(
                        r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
                    ),
            )
            .up_to_n_times(failures)
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(OK_SSE),
            )
            .with_priority(2)
            .mount(&server)
            .await;

        let events: Vec<AiEvent> = overload_provider(server.uri())
            .send(RedactedContext::for_tests(empty_context()))
            .collect()
            .await;

        let retrying = events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    AiEvent::Retrying {
                        max_attempts: 3,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(retrying as u64, failures, "{status}: {events:?}");
        assert_eq!(
            &events[events.len() - 2..],
            [AiEvent::TextDelta("ok".to_string()), AiEvent::Done],
            "{status}"
        );
    }
}

/// Issue #599: after 3 retries (4 requests) the turn ends with
/// `AI_PROVIDER_OVERLOADED`.
#[tokio::test]
async fn test_issue_599_http_529_exhausts_retries_with_overloaded() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(529).insert_header("retry-after", "0"))
        .mount(&server)
        .await;

    let events: Vec<AiEvent> = overload_provider(server.uri())
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert_eq!(server.received_requests().await.unwrap().len(), 4);
    match events.last() {
        Some(AiEvent::Error(err)) => assert_eq!(err.code(), "AI_PROVIDER_OVERLOADED"),
        other => panic!("{other:?}"),
    }
}

/// Issue #599: an in-stream `overloaded_error` before any content is retried
/// (first backoff step ≈ 2 s); the second attempt succeeds.
#[tokio::test]
async fn test_issue_599_in_stream_overload_before_content_is_retried() {
    let server = MockServer::start().await;
    let overloaded = "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n";
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(overloaded),
        )
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(OK_SSE),
        )
        .with_priority(2)
        .mount(&server)
        .await;

    let events: Vec<AiEvent> = overload_provider(server.uri())
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert!(matches!(
        events[0],
        AiEvent::Retrying {
            attempt: 1,
            max_attempts: 3,
            ..
        }
    ));
    assert_eq!(
        &events[1..],
        [AiEvent::TextDelta("ok".to_string()), AiEvent::Done]
    );
}

/// Issue #599: the same error after content was emitted ends at once with
/// `AI_PROVIDER_OVERLOADED`, without a second request.
#[tokio::test]
async fn test_issue_599_in_stream_overload_after_content_is_not_retried() {
    let body = "event: content_block_start\ndata: {\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
event: content_block_delta\ndata: {\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"par\"}}\n\n\
event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n";
    let server = mock_server_with_sse_body(body).await;

    let events: Vec<AiEvent> = overload_provider(server.uri())
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert_eq!(server.received_requests().await.unwrap().len(), 1);
    assert!(!events.iter().any(|e| matches!(e, AiEvent::Retrying { .. })));
    assert!(matches!(
        events.last(),
        Some(AiEvent::Error(AiError::Overloaded { .. }))
    ));
}

/// Issue #599: Anthropic's exhausted credit (HTTP 400) is a billing error and
/// is not retried.
#[tokio::test]
async fn test_issue_599_credit_balance_400_is_billing_and_not_retried() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(400).set_body_string(
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"Your credit balance is too low to access the Anthropic API. Please go to Plans & Billing."}}"#,
        ))
        .mount(&server)
        .await;

    let events: Vec<AiEvent> = overload_provider(server.uri())
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert_eq!(server.received_requests().await.unwrap().len(), 1);
    match events.as_slice() {
        [AiEvent::Error(err)] => assert_eq!(err.code(), "AI_PROVIDER_BILLING"),
        other => panic!("{other:?}"),
    }
}

/// Issue #599: HTTP 400 "prompt is too long" is a too-large context.
#[tokio::test]
async fn test_issue_599_prompt_too_long_400_is_context_too_large() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(400).set_body_string(
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 210000 tokens > 200000 maximum"}}"#,
        ))
        .mount(&server)
        .await;

    let events: Vec<AiEvent> = overload_provider(server.uri())
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert_eq!(events, vec![AiEvent::Error(AiError::ContextTooLarge)]);
}

/// Issue #694: a server that accepts the connection but never sends response
/// headers ends with a timeout error (120 s, virtual time) instead of hanging.
#[tokio::test(start_paused = true)]
async fn test_server_that_never_sends_headers_ends_with_timeout() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let _accept = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((sock, _)) = listener.accept().await {
            held.push(sock);
        }
    });
    let provider = AnthropicProvider::new(
        format!("http://{addr}"),
        "claude-test",
        "k",
        true,
        test_budget(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert!(
        matches!(
            events.last(),
            Some(AiEvent::Error(AiError::Timeout { secs: 120 }))
        ),
        "{events:?}"
    );
}

/// Issue #1308: in a turn with automatic follow-up rounds, every request
/// repeats the previous one up to its history breakpoint byte for byte.
#[tokio::test]
async fn test_follow_up_rounds_share_the_prefix_up_to_the_previous_breakpoint() {
    use ssh_manager_core::ai::{ChatMessage, MessageContent, Role};
    let server = mock_server_with_sse_body("event: message_stop\ndata: {}\n\n").await;
    let provider =
        AnthropicProvider::new(server.uri(), "claude-test", "k", true, test_budget(), None);
    let mut ctx = empty_context();
    let push = |ctx: &mut SessionContext, role, text: &str| {
        ctx.history.push(ChatMessage {
            role,
            content: MessageContent::Text(text.to_string()),
        });
    };
    push(&mut ctx, Role::User, "list files");
    for round in 0..4 {
        let _: Vec<AiEvent> = provider
            .send(RedactedContext::for_tests(ctx.clone()))
            .collect()
            .await;
        push(&mut ctx, Role::Assistant, &format!("step {round}"));
        push(&mut ctx, Role::User, &format!("result {round}"));
    }
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 4);
    let bodies: Vec<serde_json::Value> = requests
        .iter()
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect();
    for pair in bodies.windows(2) {
        let (prev, next) = (
            pair[0]["messages"].as_array().unwrap(),
            pair[1]["messages"].as_array().unwrap(),
        );
        // Prefix up to the previous breakpoint (its last block), markers ignored.
        fn strip(v: &serde_json::Value) -> String {
            fn rm(v: &mut serde_json::Value) {
                match v {
                    serde_json::Value::Object(m) => {
                        m.remove("cache_control");
                        m.values_mut().for_each(rm);
                    }
                    serde_json::Value::Array(a) => a.iter_mut().for_each(rm),
                    _ => {}
                }
            }
            let mut v = v.clone();
            rm(&mut v);
            v.to_string()
        }
        let mut seen_marker = false;
        for (i, m) in prev.iter().enumerate() {
            assert_eq!(strip(m), strip(&next[i]), "message {i} changed");
            seen_marker |= m.to_string().contains("cache_control");
        }
        assert!(seen_marker, "previous request had a history breakpoint");
        assert!(next.last().unwrap().to_string().contains("cache_control"));
    }
}
