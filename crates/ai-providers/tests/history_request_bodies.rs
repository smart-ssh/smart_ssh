//! Issue #1757: the history part of the request bodies of the built-in
//! providers for a history with every `MessageContent` variant and role.
//! The expected values were recorded before `history_entry_text` /
//! `role_label` became public; they must not change with the export.

#[path = "support/history_fixture.rs"]
mod history_fixture;

use std::sync::Arc;

use ai_providers::{
    AnthropicProvider, OpenAiCompatibleProvider, OpenAiResponsesProvider, ProviderBudgetGuard,
    StreamOptionsRejections,
};
use futures::StreamExt;
use serde_json::Value;
use ssh_manager_core::ai::{AiProvider, RedactedContext};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn expected(json: &str) -> Value {
    serde_json::from_str(json).expect("fixture is JSON")
}

async fn server(route: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(route))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(""),
        )
        .mount(&server)
        .await;
    server
}

async fn sent_body(provider: &dyn AiProvider, server: &MockServer) -> Value {
    let events = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        provider
            .send(RedactedContext::for_tests(history_fixture::context()))
            .collect::<Vec<_>>(),
    )
    .await
    .expect("stream must finish");
    drop(events);
    let requests = server.received_requests().await.expect("recording is on");
    assert!(!requests.is_empty());
    let body: Value = serde_json::from_slice(&requests[0].body).expect("request body is JSON");
    body
}

#[tokio::test]
async fn test_anthropic_history_body_is_pinned() {
    let server = server("/v1/messages").await;
    let provider = AnthropicProvider::new(
        server.uri(),
        "claude-test",
        "k",
        true,
        Arc::new(ProviderBudgetGuard::new()),
        None,
    );
    let body = sent_body(&provider, &server).await;
    assert_eq!(
        body["messages"],
        expected(include_str!("fixtures/history_body_anthropic.json"))
    );
}

#[tokio::test]
async fn test_openai_chat_history_body_is_pinned() {
    let server = server("/chat/completions").await;
    let provider = OpenAiCompatibleProvider::new(
        server.uri(),
        "gpt-test",
        "k",
        true,
        Vec::new(),
        StreamOptionsRejections::new(),
        None,
    );
    let body = sent_body(&provider, &server).await;
    assert_eq!(
        body["messages"],
        expected(include_str!("fixtures/history_body_chat.json"))
    );
}

#[tokio::test]
async fn test_openai_responses_history_body_is_pinned() {
    let server = server("/responses").await;
    let provider =
        OpenAiResponsesProvider::new(server.uri(), "gpt-test", "k", true, Vec::new(), None);
    let body = sent_body(&provider, &server).await;
    assert_eq!(
        body["input"],
        expected(include_str!("fixtures/history_body_responses.json"))
    );
}
