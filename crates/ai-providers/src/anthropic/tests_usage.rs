//! Final usage line of a completed request (issue #2048).

use super::*;

/// Issue #2048: one usage line per completed request, with the final
/// `output_tokens` from `message_delta` and the cache numbers from
/// `message_start`; fields the provider never sent are absent, and nothing
/// but ids and numbers is logged.
#[tokio::test]
async fn test_final_usage_is_logged_once_with_output_tokens() {
    crate::test_support::install_test_subscriber_once();
    crate::test_support::clear_log_buffer();

    let frames: Pin<Box<dyn Stream<Item = Result<SseFrame, reqwest::Error>> + Send>> = Box::pin(
        futures::stream::iter(vec![
            frame(
                "message_start",
                r#"{"message":{"model":"claude-x","usage":{"input_tokens":50,"cache_creation_input_tokens":5120,"cache_read_input_tokens":7,"output_tokens":1}}}"#,
            ),
            frame(
                "content_block_delta",
                r#"{"index":0,"delta":{"type":"text_delta","text":"SECRET-ANSWER-TEXT"}}"#,
            ),
            frame(
                "message_delta",
                r#"{"delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":321}}"#,
            ),
            frame("message_stop", "{}"),
        ]),
    );
    let request_id = Uuid::new_v4();
    let _: Vec<RawEvent> = frame_stream(frames, true, request_id, String::new(), None)
        .collect()
        .await;

    let lines = crate::test_support::usage_log_fields();
    assert_eq!(lines.len(), 1, "{lines:?}");
    let f = &lines[0];
    assert_eq!(f["request_id"], request_id.to_string());
    assert_eq!(f["provider"], "anthropic");
    assert_eq!(f["input_tokens"], 50);
    assert_eq!(f["output_tokens"], 321);
    assert_eq!(f["cache_read_tokens"], 7);
    assert_eq!(f["cache_write_tokens"], 5120);
    assert_eq!(f["response_model"], "claude-x");
    assert!(!f.contains_key("reasoning_tokens"), "absent, not 0: {f:?}");
    assert!(!f.contains_key("service_tier"));
    for key in f.keys() {
        assert!(
            crate::test_support::USAGE_LOG_FIELD_NAMES.contains(&key.as_str()),
            "unexpected field {key}"
        );
    }
    assert!(!crate::test_support::log_buffer_text().contains("prompt cache visibility"));
    assert!(!format!("{f:?}").contains("SECRET-ANSWER-TEXT"));
}

/// Issue #2048: a stream cut off before the usage is complete (abrupt end →
/// retry path) produces no usage line.
#[tokio::test]
async fn test_cut_off_stream_logs_no_usage() {
    crate::test_support::install_test_subscriber_once();
    crate::test_support::clear_log_buffer();

    let frames: Pin<Box<dyn Stream<Item = Result<SseFrame, reqwest::Error>> + Send>> = Box::pin(
        futures::stream::iter(vec![
            frame(
                "message_start",
                r#"{"message":{"usage":{"input_tokens":50}}}"#,
            ),
            frame(
                "content_block_start",
                r#"{"index":0,"content_block":{"type":"tool_use","id":"t","name":"suggest_command"}}"#,
            ),
        ]),
    );
    let events: Vec<RawEvent> = frame_stream(frames, true, Uuid::new_v4(), String::new(), None)
        .collect()
        .await;
    assert!(!events
        .iter()
        .any(|e| matches!(e, RawEvent::Public(AiEvent::RequestUsage(_)))));
    assert!(crate::test_support::usage_log_fields().is_empty());
}

/// Issue #2048: a refused turn still reports its usage, once.
#[tokio::test]
async fn test_refused_turn_logs_usage_once() {
    crate::test_support::install_test_subscriber_once();
    crate::test_support::clear_log_buffer();
    let frames: Pin<Box<dyn Stream<Item = Result<SseFrame, reqwest::Error>> + Send>> =
        Box::pin(futures::stream::iter(vec![
            frame(
                "message_start",
                r#"{"message":{"usage":{"input_tokens":9}}}"#,
            ),
            frame(
                "message_delta",
                r#"{"delta":{"stop_reason":"refusal"},"usage":{"output_tokens":3}}"#,
            ),
            frame("message_stop", "{}"),
        ]));
    let _: Vec<RawEvent> = frame_stream(frames, true, Uuid::new_v4(), String::new(), None)
        .collect()
        .await;
    let lines = crate::test_support::usage_log_fields();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["output_tokens"], 3);
}

/// Issue #2048: an in-stream error after `message_start` logs no usage line.
#[tokio::test]
async fn test_in_stream_error_logs_no_usage() {
    crate::test_support::install_test_subscriber_once();
    crate::test_support::clear_log_buffer();
    let frames: Pin<Box<dyn Stream<Item = Result<SseFrame, reqwest::Error>> + Send>> =
        Box::pin(futures::stream::iter(vec![
            frame(
                "message_start",
                r#"{"message":{"usage":{"input_tokens":9}}}"#,
            ),
            frame(
                "error",
                r#"{"error":{"type":"overloaded_error","message":"x"}}"#,
            ),
        ]));
    let events: Vec<RawEvent> = frame_stream(frames, true, Uuid::new_v4(), String::new(), None)
        .collect()
        .await;
    assert!(!events
        .iter()
        .any(|e| matches!(e, RawEvent::Public(AiEvent::RequestUsage(_)))));
    assert!(crate::test_support::usage_log_fields().is_empty());
}
