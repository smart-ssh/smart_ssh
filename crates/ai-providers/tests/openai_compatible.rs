//! Wiremock-basierte Tests für `OpenAiCompatibleProvider` (Spec 0006,
//! Abschnitt 7, zweiter Block).

use ai_providers::{OpenAiCompatibleProvider, RateLimitRegistry, StreamOptionsRejections};
use futures::StreamExt;
use ssh_manager_core::ai::RedactedContext;
use ssh_manager_core::ai::{default_action_schemas, AiError, AiEvent, AiProvider, SessionContext};
use ssh_manager_core::profiles::AiAction;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// Spec 0080, T3: prüft den tatsächlich gesendeten `max_tokens`-Wert im
/// Request-Body, statt (wie die übrigen Retry-Tests dieser Datei) nur die
/// Zahl der Requests über `.expect(n)` zu zählen — das allein würde eine
/// falsch verdoppelte Zahl nicht auffangen.
struct BodyContains(String);

impl wiremock::Match for BodyContains {
    fn matches(&self, request: &Request) -> bool {
        String::from_utf8_lossy(&request.body).contains(self.0.as_str())
    }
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
        .and(path("/chat/completions"))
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
    let sse_body = "data: {\"choices\":[{\"delta\":{\"content\":\"Klar,\"}}]}\n\n\
data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"suggest_command\",\"arguments\":\"\"}}]}}]}\n\n\
data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"command\\\": \\\"ls -la\\\"}\"}}]}}]}\n\n\
data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n\
data: [DONE]\n\n";
    let server = mock_server_with_sse_body(sse_body).await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "gpt-test",
        "test-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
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
    let sse_body = "data: {\"choices\":[{\"delta\":{\"content\":\"Sicher. \"}}]}\n\n\
data: {\"choices\":[{\"delta\":{\"content\":\"<!--ACTION-->{\\\"action\\\": \\\"suggest_command\\\", \\\"parameters\\\": {\\\"command\\\": \\\"df -h\\\"}}<!--/ACTION-->\"}}]}\n\n\
data: {\"choices\":[{\"delta\":{\"content\":\" Fertig.\"}}]}\n\n\
data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
data: [DONE]\n\n";
    let server = mock_server_with_sse_body(sse_body).await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "gpt-test",
        "test-key",
        false,
        Vec::new(),
        StreamOptionsRejections::new(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    // Im Fallback-Modus wird nichts inkrementell gestreamt (s. Kommentar in
    // fallback.rs) — genau ein TextDelta mit dem bereinigten Text, dann die
    // Aktion, dann Done.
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
        "data: {{\"choices\":[{{\"delta\":{{\"content\":{}}}}}]}}\n\ndata: [DONE]\n\n",
        serde_json::to_string(full_text).unwrap()
    );
    let server = mock_server_with_sse_body(&sse_body).await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "gpt-test",
        "test-key",
        false,
        Vec::new(),
        StreamOptionsRejections::new(),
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
/// `finish_reason` and returns the events.
async fn fallback_events(text: &str, finish_reason: &str) -> Vec<AiEvent> {
    let sse_body = format!(
        "data: {{\"choices\":[{{\"delta\":{{\"content\":{}}}}}]}}\n\n\
data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"{finish_reason}\"}}]}}\n\n\
data: [DONE]\n\n",
        serde_json::json!(text)
    );
    let server = mock_server_with_sse_body(&sse_body).await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "gpt-test",
        "test-key",
        false,
        Vec::new(),
        StreamOptionsRejections::new(),
        None,
    );
    provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await
}

#[tokio::test]
async fn test_fallback_length_limited_answer_cuts_unclosed_and_cut_off_marker() {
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
            fallback_events(text, "length").await,
            vec![
                AiEvent::TextDelta(expected.to_string()),
                AiEvent::TextTruncated
            ],
            "{text}"
        );
    }
}

#[tokio::test]
async fn test_fallback_length_limited_closed_valid_block_is_not_proposed() {
    let text = "Sure.<!--ACTION-->{\"action\": \"suggest_command\", \"parameters\": {\"command\": \"ls\"}}<!--/ACTION-->";
    let events = fallback_events(text, "length").await;
    assert!(
        events
            .iter()
            .all(|e| !matches!(e, AiEvent::ActionProposed(_))),
        "{events:?}"
    );
}

#[tokio::test]
async fn test_fallback_normal_finish_keeps_unclosed_block_as_text() {
    let text = "Sure.<!--ACTION-->{\"act";
    assert_eq!(
        fallback_events(text, "stop").await,
        vec![AiEvent::TextDelta(text.to_string()), AiEvent::Done]
    );
}

#[tokio::test]
async fn test_fallback_content_filter_keeps_unclosed_block_as_text() {
    let text = "Sure.<!--ACTION-->{\"act";
    assert_eq!(
        fallback_events(text, "content_filter").await,
        vec![AiEvent::TextDelta(text.to_string()), AiEvent::Refused]
    );
}

#[tokio::test]
async fn test_authentication_failure_maps_401_to_ai_error() {
    let server = MockServer::start().await;
    // `.expect(1)`: s. identischer Kommentar in
    // `tests/anthropic.rs::test_authentication_failure_maps_401_to_ai_error`.
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(401).set_body_string("unauthorized"))
        .expect(1)
        .mount(&server)
        .await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "gpt-test",
        "bad-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert_eq!(events, vec![AiEvent::Error(AiError::AuthenticationFailed)]);
}

/// Spec 0051, Teil 1: s. identischer Kommentar in
/// `tests/anthropic.rs::test_429_with_retry_after_retries_and_then_succeeds`
/// — gilt "für alle 429-fähigen KI-Requests", also auch für den
/// OpenAI-kompatiblen Provider.
#[tokio::test]
async fn test_429_with_retry_after_retries_and_then_succeeds() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "0")
                .set_body_string("rate limited"),
        )
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    let sse_body = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n";
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse_body.to_string()),
        )
        .with_priority(2)
        .mount(&server)
        .await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "gpt-test",
        "test-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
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

/// Spec 0051, Teil 1: s. identischer Kommentar in
/// `tests/anthropic.rs::test_persistent_429_gives_up_after_attempt_cap_with_rate_limited_error`.
#[tokio::test]
async fn test_persistent_429_gives_up_after_attempt_cap_with_rate_limited_error() {
    let server = MockServer::start().await;
    // `.expect(4)`: s. identischer Kommentar in
    // `tests/anthropic.rs::test_persistent_429_gives_up_after_attempt_cap_with_rate_limited_error`
    // zur Begründung, warum die reine Endzustands-Assertion allein
    // tautologisch wäre.
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "0")
                .set_body_string("rate limited"),
        )
        .expect(4)
        .mount(&server)
        .await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "gpt-test",
        "test-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert_eq!(events, vec![AiEvent::Error(AiError::RateLimited)]);
}

/// Spec-Reviewer-Fund: s. identischer Kommentar in
/// `tests/anthropic.rs::test_retry_after_longer_than_total_budget_gives_up_without_extra_request`.
#[tokio::test]
async fn test_retry_after_longer_than_total_budget_gives_up_without_extra_request() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "3600")
                .set_body_string("rate limited"),
        )
        .expect(1)
        .mount(&server)
        .await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "gpt-test",
        "test-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert_eq!(events, vec![AiEvent::Error(AiError::RateLimited)]);
}

/// Spec 0068, Teil 4: parallele `tool_calls` (zwei Indizes) liefern zwei
/// getrennte Aktionen in Reihenfolge.
#[tokio::test]
async fn test_parallel_tool_calls_yield_two_actions_in_order() {
    let sse_body = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"type\":\"function\",\"function\":{\"name\":\"suggest_command\",\"arguments\":\"\"}},{\"index\":1,\"id\":\"c2\",\"type\":\"function\",\"function\":{\"name\":\"suggest_command\",\"arguments\":\"\"}}]}}]}\n\n\
data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"command\\\": \\\"ls\\\"}\"}}]}}]}\n\n\
data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,\"function\":{\"arguments\":\"{\\\"command\\\": \\\"uptime\\\"}\"}}]}}]}\n\n\
data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n\
data: [DONE]\n\n";
    let server = mock_server_with_sse_body(sse_body).await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "gpt-test",
        "test-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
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

/// Spec 0068, Teil 4 + 0065: zwei Tool-Calls, Antwort am Längenlimit
/// abgeschnitten (`finish_reason: length`) — KEINE der beiden Aktionen
/// wird freigegeben, auch nicht der vollständige erste Call; nach dem
/// einmaligen Retry mit demselben Ergebnis kommt ein sichtbarer Fehler.
#[tokio::test]
async fn test_parallel_tool_calls_cut_off_at_length_release_no_action() {
    let sse_body = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"type\":\"function\",\"function\":{\"name\":\"suggest_command\",\"arguments\":\"{\\\"command\\\": \\\"ls\\\"}\"}}]}}]}\n\n\
data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,\"id\":\"c2\",\"type\":\"function\",\"function\":{\"name\":\"suggest_command\",\"arguments\":\"{\\\"command\\\": \\\"rm -rf /var/lo\"}}]}}]}\n\n\
data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n\
data: [DONE]\n\n";
    let server = mock_server_with_sse_body(sse_body).await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "gpt-test",
        "test-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AiEvent::ActionProposed(_))),
        "aus einer abgeschnittenen Antwort darf keine Aktion kommen: {events:?}"
    );
    assert_eq!(
        events.last(),
        Some(&AiEvent::Error(AiError::ResponseTruncated))
    );
}

/// T3 (Spec 0080, A1): zwei aufeinanderfolgende leere `length`-Antworten
/// (kein Text, kein Tool-Call) am OpenAI-kompatiblen Provider — ein
/// Nicht-OpenAI-Endpunkt mit unbekanntem Modell, Default 8192 (Spec 0080
/// §8, P1 Variante b). Zwei Requests: der erste mit dem Default (8192), der
/// zweite mit dem verdoppelten Budget (16384, gedeckelt am Modell-Maximum,
/// das hier zufällig ebenfalls 16384 ist). Am Ende `Error(ResponseTruncated)`,
/// nie `TextTruncated` — die leere Runde darf nicht kommentarlos als
/// "abgeschnittener Text" enden, s. Spec 0080 §1.
#[tokio::test]
async fn test_empty_length_round_retries_once_with_doubled_budget_then_errors() {
    let server = MockServer::start().await;
    let empty_length_body =
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n";
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(BodyContains("\"max_tokens\":8192".to_string()))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(empty_length_body),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(BodyContains("\"max_tokens\":16384".to_string()))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(empty_length_body),
        )
        .expect(1)
        .mount(&server)
        .await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "some-unknown-model",
        "test-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    // `.expect(1)` auf beiden Mocks (Drop-Assertion von wiremock) prüft
    // bereits, dass GENAU der erwartete `max_tokens`-Wert in jedem der
    // beiden Requests stand — würde die Verdopplung ausbleiben oder
    // falsch rechnen, träfe keiner der beiden Mocks zweimal, wiremock
    // panickt dann beim Server-Drop.
    assert_eq!(events, vec![AiEvent::Error(AiError::ResponseTruncated)]);
    assert!(
        !events.iter().any(|e| matches!(e, AiEvent::TextTruncated)),
        "eine leere, abgeschnittene Runde darf nicht als TextTruncated enden: {events:?}"
    );
}

/// Spec-reviewer-Fund (ERHÖHT, Spec 0080, Review dieses Schritts): ein
/// `max_tokens_override` (Spec 0065, Teil 4), der bewusst über dem
/// Modell-Maximum liegt, darf der A1-Retry NICHT halbieren. Ohne den Fix
/// hätte `min(verdoppelt, kleineres Modell-Maximum)` den zweiten Request
/// mit WENIGER Budget geschickt als der Nutzer explizit eingestellt hat —
/// gerade in der Reasoning-Modell-Situation, für die Spec 0080 gedacht
/// ist. Modell-Maximum an diesem (Nicht-OpenAI-)Endpunkt ist 16384 (Spec
/// 0080 §8), der Override 32000 liegt bewusst darüber.
#[tokio::test]
async fn test_empty_length_retry_never_sends_less_than_an_explicit_max_tokens_override() {
    let server = MockServer::start().await;
    let empty_length_body =
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n";
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(BodyContains("\"max_tokens\":32000".to_string()))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(empty_length_body),
        )
        .expect(2)
        .mount(&server)
        .await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "some-unknown-model",
        "test-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
        Some(32_000),
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    // `.expect(2)` oben ist der eigentliche Beweis: BEIDE Requests trugen
    // `"max_tokens":32000` — würde der zweite stattdessen 16384 (halbiert
    // statt beibehalten) schicken, träfe der Mock nur einmal, und
    // wiremock ließe den Server-Drop fehlschlagen.
    assert_eq!(events, vec![AiEvent::Error(AiError::ResponseTruncated)]);
}

/// Ein leerer `SessionContext` mit `max_tokens_hint` — für T7/T7b (Spec
/// 0087, A1.2b), die einen Nebenaufruf simulieren.
fn context_with_max_tokens_hint(hint: u32) -> SessionContext {
    let mut context = empty_context();
    context.max_tokens_hint = Some(hint);
    context
}

const SUCCESS_SSE_BODY: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n\
data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";

/// Spec 0087, T1 (A1.2): der vLLM-Fehlertext aus §1
/// (`max_tokens=8192 cannot be greater than max_model_len=4096. ...`) —
/// unbekanntes Modell an einem Nicht-OpenAI-Endpunkt, Default 8192 (Spec
/// 0080 §8). Der Nutzer erhält am Ende die Antwort statt eines Fehlers; die
/// zweite Anfrage trägt `max_tokens: 2048`, die erste 8192. *Gegenbeweis
/// (s. Bericht):* vor diesem Fix landete die erste 400-Antwort unverändert
/// als `AiEvent::Error(ProviderUnavailable(_))`, keine zweite Anfrage.
#[tokio::test]
async fn test_vllm_max_tokens_over_context_error_retries_with_smaller_budget_then_succeeds() {
    let server = MockServer::start().await;
    let error_body = r#"{"error":{"message":"max_tokens=8192 cannot be greater than max_model_len=4096. Please request fewer output tokens.","type":"BadRequestError"}}"#;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(BodyContains("\"max_tokens\":8192".to_string()))
        .respond_with(ResponseTemplate::new(400).set_body_string(error_body))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(BodyContains("\"max_tokens\":2048".to_string()))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(SUCCESS_SSE_BODY),
        )
        .expect(1)
        .mount(&server)
        .await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "some-unknown-model",
        "test-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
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

/// Spec 0087, T2 (A1.1): der OpenAI-Prosa-Text „This model's maximum
/// context length is …“ — derselbe Retry wie T1, anderer Fehlertext.
#[tokio::test]
async fn test_openai_style_context_length_error_retries_with_smaller_budget_then_succeeds() {
    let server = MockServer::start().await;
    let error_body = r#"{"error":{"message":"This model's maximum context length is 4096 tokens. However, you requested 8192 tokens.","type":"invalid_request_error"}}"#;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(BodyContains("\"max_tokens\":8192".to_string()))
        .respond_with(ResponseTemplate::new(400).set_body_string(error_body))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(BodyContains("\"max_tokens\":2048".to_string()))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(SUCCESS_SSE_BODY),
        )
        .expect(1)
        .mount(&server)
        .await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "some-unknown-model",
        "test-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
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

/// Spec 0087, T2b (A1.1): derselbe Fehlertyp wie T2, aber komplett
/// klein geschrieben (OpenRouter-Stil) — belegt, dass die Erkennung
/// case-insensitive arbeitet.
#[tokio::test]
async fn test_lowercase_openrouter_style_context_length_error_retries_then_succeeds() {
    let server = MockServer::start().await;
    let error_body = r#"{"error":{"message":"this endpoint's maximum context length is 4096 tokens. however, you requested about 8192 tokens (100 of text input, 8092 in the output)."}}"#;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(BodyContains("\"max_tokens\":8192".to_string()))
        .respond_with(ResponseTemplate::new(400).set_body_string(error_body))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(BodyContains("\"max_tokens\":2048".to_string()))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(SUCCESS_SSE_BODY),
        )
        .expect(1)
        .mount(&server)
        .await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "some-unknown-model",
        "test-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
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

/// Spec 0087, T3 (A1.1, Negativ): llama.cpps Fehlertext aus §1
/// (`exceed_context_size_error`) — llama.cpp prüft nur die Eingabe, ein
/// kleineres Budget hilft dort nicht (Nicht-Ziel dieser Spec). Genau EINE
/// Anfrage, `ProviderUnavailable`. *Scheitert, wenn die Erkennung auf
/// „context“ allein oder den Status allein reagiert.*
#[tokio::test]
async fn test_llama_cpp_exceed_context_size_error_does_not_retry() {
    let server = MockServer::start().await;
    let error_body = r#"{"error":{"code":400,"message":"request (931 tokens) exceeds the available context size (512 tokens), try increasing it","type":"exceed_context_size_error"}}"#;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(400).set_body_string(error_body))
        .expect(1)
        .mount(&server)
        .await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "some-unknown-model",
        "test-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert!(matches!(
        events.as_slice(),
        [AiEvent::Error(AiError::ProviderUnavailable(_))]
    ));
}

/// Spec 0087, T4 (A1.1, Negativ): ein 400, dessen Körper strukturell als
/// „Modell nicht gefunden“ erkennbar ist (`error.code == "model_not_found"`)
/// UND zusätzlich den Kontextgrenzen-Marker enthält — bleibt
/// `ModelNotFound`, eine Anfrage. Die Modell-nicht-gefunden-Prüfung geht
/// der Kontext-Erkennung vor (s. `crate::error::map_http_status`).
#[tokio::test]
async fn test_400_recognized_as_model_not_found_stays_model_not_found_even_with_context_marker() {
    let server = MockServer::start().await;
    let error_body = r#"{"error":{"code":"model_not_found","message":"maximum context length is 4096 tokens. However, you requested 8192."}}"#;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(400).set_body_string(error_body))
        .expect(1)
        .mount(&server)
        .await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "some-unknown-model",
        "test-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert!(matches!(
        events.as_slice(),
        [AiEvent::Error(AiError::ModelNotFound(_))]
    ));
}

/// Spec 0087, T5 (A1.1, Negativ): derselbe vLLM-Kontexttext, aber mit
/// Status 413 statt 400 — die Erkennung wirkt nur für 400, andere
/// Statuscodes bleiben unverändert `ProviderUnavailable`, keine zweite
/// Anfrage.
#[tokio::test]
async fn test_413_with_context_length_wording_does_not_retry() {
    let server = MockServer::start().await;
    let error_body =
        r#"{"error":{"message":"max_tokens=8192 cannot be greater than max_model_len=4096."}}"#;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(413).set_body_string(error_body))
        .expect(1)
        .mount(&server)
        .await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "some-unknown-model",
        "test-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert!(matches!(
        events.as_slice(),
        [AiEvent::Error(AiError::ProviderUnavailable(_))]
    ));
}

/// Spec 0087, T6 (A1.2a): ein explizit gesetzter `max_tokens_override`
/// (8192) darf der Kontext-Retry nie unterlaufen — genau EINE Anfrage,
/// `ContextTooLarge`. *Scheitert, wenn der Retry den Override unterläuft.*
#[tokio::test]
async fn test_context_error_with_explicit_override_does_not_retry() {
    let server = MockServer::start().await;
    let error_body =
        r#"{"error":{"message":"max_tokens=8192 cannot be greater than max_model_len=4096."}}"#;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(400).set_body_string(error_body))
        .expect(1)
        .mount(&server)
        .await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "some-unknown-model",
        "test-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
        Some(8192),
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert_eq!(events, vec![AiEvent::Error(AiError::ContextTooLarge)]);
}

/// Spec 0087, T7 (A1.2b): ein Nebenaufruf mit `max_tokens_hint` ≤ 2048 —
/// das neue Budget (2048) wäre nicht kleiner als das gesendete, also kein
/// Retry: genau EINE Anfrage, `ContextTooLarge`.
#[tokio::test]
async fn test_context_error_with_side_call_hint_at_or_below_2048_does_not_retry() {
    let server = MockServer::start().await;
    let error_body =
        r#"{"error":{"message":"max_tokens=8192 cannot be greater than max_model_len=4096."}}"#;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(400).set_body_string(error_body))
        .expect(1)
        .mount(&server)
        .await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "some-unknown-model",
        "test-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(context_with_max_tokens_hint(
            1024,
        )))
        .collect()
        .await;

    assert_eq!(events, vec![AiEvent::Error(AiError::ContextTooLarge)]);
}

/// Spec 0087, T7b (A1.2a): `max_tokens_hint` (4096) UND `max_tokens_override`
/// (8192) sind beide gesetzt — der Hint hat Vorrang (s. `build_request_body`),
/// das Budget stammt damit NICHT aus dem Override: Retry mit 2048, die
/// Antwort kommt an. *Scheitert, wenn der Hint fälschlich als
/// Nutzereinstellung behandelt wird.*
#[tokio::test]
async fn test_context_error_with_hint_and_override_both_set_still_retries() {
    let server = MockServer::start().await;
    let error_body =
        r#"{"error":{"message":"max_tokens=8192 cannot be greater than max_model_len=4096."}}"#;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(BodyContains("\"max_tokens\":4096".to_string()))
        .respond_with(ResponseTemplate::new(400).set_body_string(error_body))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(BodyContains("\"max_tokens\":2048".to_string()))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(SUCCESS_SSE_BODY),
        )
        .expect(1)
        .mount(&server)
        .await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "some-unknown-model",
        "test-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
        Some(8192),
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(context_with_max_tokens_hint(
            4096,
        )))
        .collect()
        .await;

    assert_eq!(
        events,
        vec![AiEvent::TextDelta("ok".to_string()), AiEvent::Done]
    );
}

/// Spec 0087, T8 (A1.3): zwei aufeinanderfolgende Kontextgrenzen-Fehler —
/// genau ZWEI Anfragen (der Kontext-Retry mit 2048, dann kein dritter
/// Versuch mehr), `ContextTooLarge`, Stream endet.
#[tokio::test]
async fn test_two_consecutive_context_errors_end_with_context_too_large_after_exactly_two_requests()
{
    let server = MockServer::start().await;
    let error_body =
        r#"{"error":{"message":"max_tokens=8192 cannot be greater than max_model_len=4096."}}"#;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(400).set_body_string(error_body))
        .expect(2)
        .mount(&server)
        .await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "some-unknown-model",
        "test-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert_eq!(events, vec![AiEvent::Error(AiError::ContextTooLarge)]);
}

/// Spec 0087, T9 (A1.4, erster Punkt): 400 Kontextfehler (Retry mit 2048),
/// danach 200 mit `finish_reason: length` ohne Inhalt (die leere,
/// abgeschnittene Runde aus Spec 0080) — genau ZWEI Anfragen,
/// `ResponseTruncated`, kein dritter Request mit `max_tokens > 2048`.
#[tokio::test]
async fn test_context_error_then_empty_length_round_ends_response_truncated_no_third_request() {
    let server = MockServer::start().await;
    let error_body =
        r#"{"error":{"message":"max_tokens=8192 cannot be greater than max_model_len=4096."}}"#;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(BodyContains("\"max_tokens\":8192".to_string()))
        .respond_with(ResponseTemplate::new(400).set_body_string(error_body))
        .expect(1)
        .mount(&server)
        .await;
    let empty_length_body =
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n";
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(BodyContains("\"max_tokens\":2048".to_string()))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(empty_length_body),
        )
        .expect(1)
        .mount(&server)
        .await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "some-unknown-model",
        "test-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    // `.expect(1)` auf beiden Mocks beweist bereits die Request-Anzahl (2,
    // kein dritter Request mit `max_tokens: 4096` — der wäre auf keinem der
    // beiden Mocks gebunden und ließe wiremock beim Server-Drop mangels
    // Treffer fehlschlagen).
    assert_eq!(events, vec![AiEvent::Error(AiError::ResponseTruncated)]);
}

/// Spec 0087, T9b (A1.4, zweiter Punkt): umgekehrte Reihenfolge — zuerst
/// die leere `length`-Runde (Abschneide-Retry auf das verdoppelte Budget
/// 16384), danach ein Kontextfehler auf dieser zweiten Anfrage — genau ZWEI
/// Anfragen, `ResponseTruncated`, keine Anfrage mit `max_tokens: 2048` (der
/// `ContextTooLarge`-Hinweis wäre hier der falsche Rat).
#[tokio::test]
async fn test_empty_length_round_then_context_error_ends_response_truncated_no_2048_request() {
    let server = MockServer::start().await;
    let empty_length_body =
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n";
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(BodyContains("\"max_tokens\":8192".to_string()))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(empty_length_body),
        )
        .expect(1)
        .mount(&server)
        .await;
    let error_body =
        r#"{"error":{"message":"max_tokens=16384 cannot be greater than max_model_len=8192."}}"#;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(BodyContains("\"max_tokens\":16384".to_string()))
        .respond_with(ResponseTemplate::new(400).set_body_string(error_body))
        .expect(1)
        .mount(&server)
        .await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "some-unknown-model",
        "test-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
        None,
    );

    let events: Vec<AiEvent> = provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;

    assert_eq!(events, vec![AiEvent::Error(AiError::ResponseTruncated)]);
}

/// Spec 0087, T10 (A1.2): ein Reasoning-Modell (`o1-mini`, offizielle
/// OpenAI-API) verlangt `max_completion_tokens` statt `max_tokens` — der
/// Kontext-Retry muss dasselbe Feld erneut setzen, nicht das klassische.
#[tokio::test]
async fn test_reasoning_model_context_retry_uses_max_completion_tokens_field() {
    let server = MockServer::start().await;
    let error_body = r#"{"error":{"message":"This model's maximum context length is 4096 tokens. However, you requested 32768 tokens.","type":"invalid_request_error"}}"#;
    // Die Feldnamen-Umschaltung auf `max_completion_tokens` (Spec 0065, Teil
    // 1) greift nur für `base_url.contains("api.openai.com")` — ein
    // literaler Pfadanteil mit diesem Substring macht das wahr, während der
    // Request trotzdem an den lokalen Mock-Server geht (kein echter
    // Netzwerkzugriff auf die offizielle API).
    let base_url = format!("{}/api.openai.com", server.uri());
    Mock::given(method("POST"))
        .and(path("/api.openai.com/chat/completions"))
        .and(BodyContains("\"max_completion_tokens\":32768".to_string()))
        .respond_with(ResponseTemplate::new(400).set_body_string(error_body))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api.openai.com/chat/completions"))
        .and(BodyContains("\"max_completion_tokens\":2048".to_string()))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(SUCCESS_SSE_BODY),
        )
        .expect(1)
        .mount(&server)
        .await;
    let provider = OpenAiCompatibleProvider::new(
        base_url,
        "o1-mini",
        "test-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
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

fn openai_provider(uri: String) -> OpenAiCompatibleProvider {
    OpenAiCompatibleProvider::new(
        uri,
        "gpt-test",
        "test-key",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
        None,
    )
}

async fn error_status_events(status: u16, body: &str) -> (Vec<AiEvent>, usize) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(status).set_body_string(body.to_string()))
        .mount(&server)
        .await;
    let events: Vec<AiEvent> = openai_provider(server.uri())
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;
    (
        events,
        server
            .received_requests()
            .await
            .expect("request recording is enabled")
            .len(),
    )
}

/// Issue #599: OpenAI `insufficient_quota` (HTTP 429) and OpenRouter's HTTP
/// 402 are billing errors; neither is retried.
#[tokio::test]
async fn test_issue_599_insufficient_quota_and_402_are_billing_and_not_retried() {
    let quota = r#"{"error":{"type":"insufficient_quota","code":"insufficient_quota","message":"You exceeded your current quota"}}"#;
    for (status, body) in [
        (429u16, quota),
        (402, r#"{"error":{"message":"Insufficient credits"}}"#),
    ] {
        let (events, requests) = error_status_events(status, body).await;
        assert_eq!(requests, 1, "{status}");
        match events.as_slice() {
            [AiEvent::Error(err)] => assert_eq!(err.code(), "AI_PROVIDER_BILLING", "{status}"),
            other => panic!("{status}: {other:?}"),
        }
    }
}

/// Issue #599: a plain 429 keeps its Spec 0051 behaviour (rate limited).
#[tokio::test]
async fn test_issue_599_plain_429_stays_rate_limited() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "0")
                .set_body_string(r#"{"error":{"message":"slow down"}}"#),
        )
        .mount(&server)
        .await;
    let events: Vec<AiEvent> = openai_provider(server.uri())
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;
    assert_eq!(events, vec![AiEvent::Error(AiError::RateLimited)]);
}

/// Issue #599: HTTP 503 is retried and ends as `AI_PROVIDER_OVERLOADED`.
#[tokio::test]
async fn test_issue_599_http_503_is_retried_then_overloaded() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(503).insert_header("retry-after", "0"))
        .mount(&server)
        .await;
    let events: Vec<AiEvent> = openai_provider(server.uri())
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;
    assert_eq!(server.received_requests().await.unwrap().len(), 4);
    assert!(matches!(
        events.last(),
        Some(AiEvent::Error(AiError::Overloaded { .. }))
    ));
}

/// Issue #599: an in-stream `{"error": {...}}` chunk is mapped (fake stream);
/// after content was emitted it is not retried.
#[tokio::test]
async fn test_issue_599_in_stream_error_chunk_is_mapped() {
    let body = "data: {\"choices\":[{\"delta\":{\"content\":\"par\"}}]}\n\n\
data: {\"error\":{\"type\":\"invalid_request_error\",\"message\":\"bad things\"}}\n\n";
    let server = mock_server_with_sse_body(body).await;
    let events: Vec<AiEvent> = openai_provider(server.uri())
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
    assert!(matches!(
        events.last(),
        Some(AiEvent::Error(AiError::RejectedRequest(m))) if m.contains("bad things")
    ));
}

/// Issue #599: an in-stream overload chunk before any content is retried.
#[tokio::test]
async fn test_issue_599_in_stream_overload_chunk_before_content_is_retried() {
    let server = MockServer::start().await;
    let overloaded = "data: {\"error\":{\"type\":\"server_error\",\"code\":\"server_is_overloaded\",\"message\":\"busy\"}}\n\n";
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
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
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                ),
        )
        .with_priority(2)
        .mount(&server)
        .await;
    let events: Vec<AiEvent> = openai_provider(server.uri())
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await;
    assert!(matches!(events[0], AiEvent::Retrying { attempt: 1, .. }));
    assert!(events.contains(&AiEvent::TextDelta("ok".to_string())));
    assert_eq!(events.last(), Some(&AiEvent::Done));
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
    let provider = OpenAiCompatibleProvider::new(
        format!("http://{addr}"),
        "gpt-test",
        "k",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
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

// ---- Issue #609: token usage -------------------------------------------

fn usage_events(events: &[AiEvent]) -> Vec<ssh_manager_core::ai::AiUsage> {
    events
        .iter()
        .filter_map(|e| match e {
            AiEvent::RequestUsage(u) => Some(u.clone()),
            _ => None,
        })
        .collect()
}

async fn send_to(server: &MockServer) -> Vec<AiEvent> {
    send_to_model(server, "gpt-test").await
}

async fn send_to_model(server: &MockServer, model: &str) -> Vec<AiEvent> {
    send_to_model_with(server, model, StreamOptionsRejections::new()).await
}

async fn send_to_model_with(
    server: &MockServer,
    model: &str,
    rejections: StreamOptionsRejections,
) -> Vec<AiEvent> {
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        model,
        "test-key",
        true,
        Vec::new(),
        rejections,
        None,
    );
    provider
        .send(RedactedContext::for_tests(empty_context()))
        .collect()
        .await
}

#[tokio::test]
async fn test_issue_609_request_carries_include_usage() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(BodyContains(
            r#""stream_options":{"include_usage":true}"#.to_string(),
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string("data: [DONE]\n\n"),
        )
        .expect(1)
        .mount(&server)
        .await;
    let events = send_to(&server).await;
    assert_eq!(events, vec![AiEvent::Done]);
}

#[tokio::test]
async fn test_issue_609_plain_usage_chunk_with_reasoning_and_cache() {
    let body = "data: {\"model\":\"gpt-5-2025\",\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n\
data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
data: {\"model\":\"gpt-5-2025\",\"service_tier\":\"default\",\"choices\":[],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":50,\"prompt_tokens_details\":{\"cached_tokens\":64},\"completion_tokens_details\":{\"reasoning_tokens\":30}}}\n\n\
data: [DONE]\n\n";
    let server = mock_server_with_sse_body(body).await;
    let events = send_to(&server).await;
    assert_eq!(
        usage_events(&events),
        vec![ssh_manager_core::ai::AiUsage {
            input_tokens: Some(100),
            output_tokens: Some(50),
            cache_read_tokens: Some(64),
            reasoning_tokens: Some(30),
            service_tier: Some("default".into()),
            response_model: Some("gpt-5-2025".into()),
            ..Default::default()
        }]
    );
    assert_eq!(events.last(), Some(&AiEvent::Done));
    assert!(matches!(events[events.len() - 2], AiEvent::RequestUsage(_)));
    // Issue #617: cached tokens (64) are inside the 100 prompt tokens, so the
    // real input size is 100 — not 164 and not 36.
    assert!(matches!(
        events[events.len() - 3],
        AiEvent::Usage { input_tokens: 100 }
    ));
}

#[tokio::test]
async fn test_issue_609_openrouter_cost_and_cache_write() {
    let body = "data: {\"choices\":[{\"delta\":{\"content\":\"x\"},\"finish_reason\":\"stop\"}]}\n\n\
data: {\"model\":\"anthropic/claude-x\",\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5,\"cost\":0.00123,\"prompt_tokens_details\":{\"cached_tokens\":2,\"cache_write_tokens\":8},\"cost_details\":{\"upstream_inference_cost\":0.001}}}\n\n\
data: [DONE]\n\n";
    let server = mock_server_with_sse_body(body).await;
    let events = send_to(&server).await;
    assert_eq!(
        usage_events(&events),
        vec![ssh_manager_core::ai::AiUsage {
            input_tokens: Some(10),
            output_tokens: Some(5),
            cache_read_tokens: Some(2),
            cache_write_tokens: Some(8),
            provider_reported_cost_usd: Some(0.00123),
            response_model: Some("anthropic/claude-x".into()),
            ..Default::default()
        }]
    );
}

#[tokio::test]
async fn test_issue_609_minimal_usage_leaves_other_fields_none_and_no_usage_no_event() {
    let body = "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
data: {\"choices\":[],\"usage\":{\"completion_tokens\":3}}\n\n\
data: [DONE]\n\n";
    let server = mock_server_with_sse_body(body).await;
    let events = send_to(&server).await;
    assert_eq!(
        usage_events(&events),
        vec![ssh_manager_core::ai::AiUsage {
            output_tokens: Some(3),
            ..Default::default()
        }]
    );
    let body =
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
    let server = mock_server_with_sse_body(body).await;
    assert!(usage_events(&send_to(&server).await).is_empty());
}

#[tokio::test]
async fn test_issue_609_truncated_text_reports_usage_once_before_text_truncated() {
    let body =
        "data: {\"choices\":[{\"delta\":{\"content\":\"abc\"},\"finish_reason\":\"length\"}]}\n\n\
data: {\"choices\":[],\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":9}}\n\n\
data: [DONE]\n\n";
    let server = mock_server_with_sse_body(body).await;
    let events = send_to(&server).await;
    assert_eq!(usage_events(&events).len(), 1);
    assert_eq!(events.last(), Some(&AiEvent::TextTruncated));
}

#[tokio::test]
async fn test_issue_609_stream_cut_off_without_done_does_not_panic() {
    // Connection ends after the usage chunk, no [DONE].
    let body = "data: {\"choices\":[{\"delta\":{\"content\":\"abc\"}}]}\n\n\
data: {\"choices\":[],\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":9}}\n\n";
    let server = mock_server_with_sse_body(body).await;
    let events = send_to(&server).await;
    assert!(usage_events(&events).len() <= 1);
}

/// Issue #860: the rejection memory belongs to the registry. A provider from
/// the same registry omits `stream_options` up front; one from a fresh
/// registry sends it (and is rejected) again.
#[tokio::test]
async fn test_issue_609_400_on_stream_options_retries_once_without_it_and_remembers_per_registry() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(BodyContains("stream_options".to_string()))
        .respond_with(ResponseTemplate::new(400).set_body_string(
            r#"{"error":{"message":"Unrecognized request argument supplied: stream_options"}}"#,
        ))
        // Request 1 (registry A) and request 3 (registry B).
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                ),
        )
        // The retry of request 1, request 2, the retry of request 3.
        .expect(3)
        .mount(&server)
        .await;

    let registry_a = RateLimitRegistry::new();
    let first = send_to_model_with(
        &server,
        "gpt-no-stream-options",
        registry_a.stream_options_rejections(),
    )
    .await;
    assert_eq!(first, vec![AiEvent::TextDelta("ok".into()), AiEvent::Done]);
    // Same registry, new provider: the option is omitted up front, so the
    // rejecting mock is not hit for this request.
    let second = send_to_model_with(
        &server,
        "gpt-no-stream-options",
        registry_a.stream_options_rejections(),
    )
    .await;
    assert_eq!(second, first);
    // A fresh registry knows nothing: the option is sent and rejected again.
    let registry_b = RateLimitRegistry::new();
    let third = send_to_model_with(
        &server,
        "gpt-no-stream-options",
        registry_b.stream_options_rejections(),
    )
    .await;
    assert_eq!(third, first);
}
