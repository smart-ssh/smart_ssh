//! Issue #1884: the execution path hands stdout and stderr to the injection
//! check as separate streams, so large stdout never hides stderr from it.
//!
//! `from_content(stdout + "\n" + stderr)` keeps only the head and the tail of
//! the combined text and drops the middle, so a long stdout pushes the start
//! of stderr into the dropped part. The case that tells the two apart is a
//! stderr longer than the kept tail, whose start only the per-stream share
//! keeps.
//!
//! Issue #2341: the check text is redacted again when the request is sealed,
//! and that pass treats the stdout/stderr join as a hard boundary, so the
//! check sees at least what the AI context sees.

use std::sync::{Arc, Mutex};

use ssh_manager_core::ai::{AiEvent, AiProvider, RedactedContext, SessionContext};

use crate::events::TestEmitter;

use super::super::test_support::*;
use super::*;

/// Keeps every context the injection check sent and answers "no suspicion".
struct RecordingInjectionProvider {
    received: Arc<Mutex<Vec<SessionContext>>>,
}

impl AiProvider for RecordingInjectionProvider {
    fn send(
        &self,
        context: RedactedContext,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = AiEvent> + Send>> {
        self.received.lock().unwrap().push(context.into_parts());
        Box::pin(futures::stream::iter(vec![
            AiEvent::TextDelta("VERDICT: no".to_string()),
            AiEvent::Done,
        ]))
    }
}

/// The texts the injection check was sent for one executed command.
async fn sent_to_injection_check(stdout: &str, stderr: String) -> String {
    let command = "build-all";
    let mut transport_output = output(stdout);
    transport_output.stderr = stderr.into_bytes();
    let mut session = test_session_allowing_everything(
        vec![AiEvent::Done],
        MockSshTransport::default().with_response(command, transport_output),
    );
    let received = Arc::new(Mutex::new(Vec::new()));
    session.set_injection_check_provider_for_tests(Some(Box::new(RecordingInjectionProvider {
        received: received.clone(),
    })));

    let executed = execute_suggested_command(
        &session,
        Uuid::new_v4(),
        Uuid::new_v4(),
        ApprovedCommand::new(command.to_string()),
        &TestEmitter::default(),
        empty_store(),
        true,
        LedgerSource::Ai,
        false,
    )
    .await;
    assert!(executed);

    let contexts = received.lock().unwrap().clone();
    assert_eq!(contexts.len(), 1, "one injection check per command");
    let MessageContent::Text(sent) = &contexts[0].history[0].content else {
        panic!("expected text");
    };
    sent.clone()
}

#[tokio::test]
async fn test_injection_check_sees_end_of_small_stderr_behind_large_stdout() {
    let stderr = format!("{}STDERR-END-MARKER", "e".repeat(184));
    let sent = sent_to_injection_check(&"o".repeat(40 * 1024), stderr).await;
    assert!(sent.contains("bytes omitted"), "stdout was not capped");
    assert!(sent.contains("STDERR-END-MARKER"), "stderr lost");
}

/// Fails if the execution path merges the streams into one text first: the
/// start of a 12 KiB stderr is then cut away with the middle.
#[tokio::test]
async fn test_injection_check_sees_start_of_large_stderr_behind_large_stdout() {
    let stderr = format!("STDERR-START-MARKER{}", "e".repeat(12 * 1024));
    let sent = sent_to_injection_check(&"o".repeat(40 * 1024), stderr).await;
    assert!(sent.contains("bytes omitted"), "stdout was not capped");
    assert!(sent.contains("STDERR-START-MARKER"), "stderr start lost");
}

/// A stdout that ends with a key name and a stderr that starts with a value:
/// the default redactor matches `api-key:` + whitespace + value in the joined
/// text, but not in either stream alone (the AI context redacts per stream).
/// Without the hard boundary the check text loses the stderr line.
async fn assert_stderr_line_survives_join(stdout: &str) {
    let sent =
        sent_to_injection_check(stdout, "STDERR-LINE-VISIBLE-TO-AI\nsecond line".to_string()).await;
    assert!(
        sent.contains("STDERR-LINE-VISIBLE-TO-AI"),
        "stderr line lost for {stdout:?}: {sent:?}"
    );
    assert!(sent.contains("api-key:"), "stdout end lost: {sent:?}");
}

#[tokio::test]
async fn test_injection_check_keeps_stderr_line_that_only_matches_across_the_join() {
    assert_stderr_line_survives_join("build log\napi-key:").await;
}

/// CRLF variant: stdout ends with `\r\n` before the join.
#[tokio::test]
async fn test_injection_check_keeps_stderr_line_across_the_join_with_crlf_stdout() {
    assert_stderr_line_survives_join("build log\r\napi-key:\r\n").await;
}

/// Secrets inside either stream stay redacted in the check text.
#[tokio::test]
async fn test_injection_check_text_keeps_secrets_in_both_streams_redacted() {
    let sent = sent_to_injection_check(
        "ok\npassword=OUT-SECRET-9d8c7b",
        "warn\napi-key: ERR-SECRET-1a2b3c".to_string(),
    )
    .await;
    assert!(!sent.contains("OUT-SECRET-9d8c7b"), "{sent:?}");
    assert!(!sent.contains("ERR-SECRET-1a2b3c"), "{sent:?}");
    assert!(sent.contains("[REDACTED]"), "{sent:?}");
}
