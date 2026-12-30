//! Issue #2363: secrets learned after an entry was fenced (reused rolling
//! summary, remote file, server text, OS banner) are still redacted in the
//! request sent to the provider, although the fence escapes `&`, `<`, `>`.

use uuid::Uuid;

use crate::events::TestEmitter;

use ssh_manager_core::ai::{fence_untrusted, UntrustedKind};

use crate::orchestration::run_chat_turn;

use super::super::test_support::*;
use super::tests_compaction::push_synthetic_rounds;
use super::*;

const SECRET: &str = "p&<s>ecret_x9";

/// Runs a chat turn and returns all texts of the history the provider received
/// in its last request. `stored` is the stored summary, `mcp_only` marks every
/// round as MCP traffic (the "advance coverage without an AI call" branch).
async fn sent_texts(
    stored: &str,
    rounds_covered: usize,
    mcp_only: bool,
    learn: impl FnOnce(&Session),
) -> Vec<String> {
    let provider = MockAiProvider::new(vec![AiEvent::Done]);
    let contexts = provider.received_contexts_handle();
    let mut session = session_with_ai_provider(provider, MockSshTransport::default());
    session.set_model_context_window_tokens_for_tests(2_000);
    push_synthetic_rounds(&session, 8, 5_000).await;
    if mcp_only {
        let mut flags = session.safety.mcp_origin_flags.lock().unwrap();
        flags.iter_mut().for_each(|f| *f = true);
    }
    *session.ai.summary.lock().await = Some(crate::compaction::RollingSummary {
        text: stored.to_string(),
        rounds_covered,
    });
    learn(&session);
    run_chat_turn(
        &session,
        Uuid::new_v4(),
        &TestEmitter::default(),
        &InMemoryProfileStore::default(),
        &ConfirmationRegistry::new(),
    )
    .await;
    texts_of_last_request(&contexts)
}

fn texts_of_last_request(contexts: &std::sync::Mutex<Vec<SessionContext>>) -> Vec<String> {
    let sent = contexts.lock().unwrap();
    sent.last()
        .expect("the provider must have been called")
        .history
        .iter()
        .filter_map(|m| match &m.content {
            MessageContent::Text(t) | MessageContent::ActionError(t) => Some(t.clone()),
            _ => None,
        })
        .collect()
}

fn learn_secret(session: &Session) {
    session
        .redactor
        .add_secret_values(&[secrecy::SecretString::from(SECRET.to_string())]);
}

fn assert_no_leak(texts: &[String], needle: &str) {
    assert!(
        texts.iter().any(|t| t.contains("[REDACTED]")),
        "the summary notice must be present and redacted: {texts:?}"
    );
    assert!(
        !texts.iter().any(|t| t.contains(needle)),
        "secret reached the provider: {texts:?}"
    );
}

#[tokio::test]
async fn test_reused_summary_redacts_literal_secret_with_markup_characters() {
    let stored = format!("The password is {SECRET}.");
    let texts = sent_texts(&stored, 100, false, learn_secret).await;
    assert_no_leak(&texts, "ecret_x9");
}

#[tokio::test]
async fn test_advanced_summary_redacts_literal_secret_with_markup_characters() {
    let stored = format!("The password is {SECRET}.");
    let texts = sent_texts(&stored, 0, true, learn_secret).await;
    assert_no_leak(&texts, "ecret_x9");
}

#[tokio::test]
async fn test_reused_summary_redacts_database_url_with_ampersand_password() {
    let stored = "Connected via postgres://app:pa&ss1234word@db.internal/main earlier.";
    let texts = sent_texts(stored, 100, false, |_| {}).await;
    assert_no_leak(&texts, "ss1234word");
    let texts = sent_texts(stored, 0, true, |_| {}).await;
    assert_no_leak(&texts, "ss1234word");
}

#[tokio::test]
async fn test_reused_summary_without_secrets_is_sent_unchanged() {
    let stored = "Nginx was restarted; disk usage <80% & stable.";
    for (covered, mcp) in [(100, false), (0, true)] {
        let texts = sent_texts(stored, covered, mcp, learn_secret).await;
        assert!(
            texts
                .iter()
                .any(|t| t.contains("Nginx was restarted; disk usage &lt;80% &amp; stable.")),
            "a summary without secrets keeps its text (fence-escaped): {texts:?}"
        );
        assert!(!texts.iter().any(|t| t.contains("[REDACTED]")), "{texts:?}");
    }
}

/// History entries fenced at ingest (remote file read, server-text action
/// error, OS banner) are stored with `&`, `<`, `>` escaped; a secret learned
/// afterwards must still be masked in the request.
#[tokio::test]
async fn test_history_entry_fenced_at_ingest_is_redacted_for_a_later_secret() {
    for kind in [
        UntrustedKind::RemoteFile,
        UntrustedKind::RemoteOsInfo,
        UntrustedKind::CommandStderr,
    ] {
        let provider = MockAiProvider::new(vec![AiEvent::Done]);
        let contexts = provider.received_contexts_handle();
        let session = session_with_ai_provider(provider, MockSshTransport::default());
        let fenced = fence_untrusted(kind, "/etc/app.conf", &format!("token {SECRET} end"));
        assert!(fenced.contains("&amp;"), "the fence must escape: {fenced}");
        push_history(
            &session,
            ChatMessage {
                role: Role::User,
                content: MessageContent::Text(fenced),
            },
        )
        .await;
        learn_secret(&session);
        run_chat_turn(
            &session,
            Uuid::new_v4(),
            &TestEmitter::default(),
            &InMemoryProfileStore::default(),
            &ConfirmationRegistry::new(),
        )
        .await;
        let texts = texts_of_last_request(&contexts);
        assert_no_leak(&texts, "ecret_x9");
    }
}

#[tokio::test]
async fn test_action_error_fenced_at_ingest_is_redacted_for_a_later_secret() {
    let provider = MockAiProvider::new(vec![AiEvent::Done]);
    let contexts = provider.received_contexts_handle();
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    let fenced = fence_untrusted(
        UntrustedKind::CommandStderr,
        "/etc/app.conf",
        &format!("token {SECRET} end"),
    );
    assert!(fenced.contains("&amp;"), "the fence must escape: {fenced}");
    push_history(
        &session,
        ChatMessage {
            role: Role::User,
            content: MessageContent::ActionError(fenced),
        },
    )
    .await;
    learn_secret(&session);
    run_chat_turn(
        &session,
        Uuid::new_v4(),
        &TestEmitter::default(),
        &InMemoryProfileStore::default(),
        &ConfirmationRegistry::new(),
    )
    .await;
    let texts = texts_of_last_request(&contexts);
    assert_no_leak(&texts, "ecret_x9");
}

/// A stored summary that already holds the escaped form of a known secret.
#[tokio::test]
async fn test_summary_holding_the_escaped_form_of_a_secret_is_redacted() {
    let stored = "The password is p&amp;&lt;s&gt;ecret_x9.";
    for (covered, mcp) in [(100, false), (0, true)] {
        let texts = sent_texts(stored, covered, mcp, learn_secret).await;
        assert_no_leak(&texts, "ecret_x9");
    }
}

/// The escaped secret sits next to raw markup (`&`, `<`, `>` not produced by
/// the fence): the decoded pass must not depend on the rest of the segment.
#[tokio::test]
async fn test_summary_with_raw_markup_next_to_the_escaped_secret_is_redacted() {
    let stored = "Raw <b> & >x here. The password is p&amp;&lt;s&gt;ecret_x9. Done & <end>.";
    for (covered, mcp) in [(100, false), (0, true)] {
        let texts = sent_texts(stored, covered, mcp, learn_secret).await;
        assert_no_leak(&texts, "ecret_x9");
    }
}

#[tokio::test]
async fn test_summary_with_raw_markup_next_to_a_database_url_is_redacted() {
    let stored = "a < b & c > d: postgres://app:pa&amp;ss1234word@db.internal/main ok";
    for (covered, mcp) in [(100, false), (0, true)] {
        let texts = sent_texts(stored, covered, mcp, |_| {}).await;
        assert_no_leak(&texts, "ss1234word");
    }
}

/// A model reply holding the escaped secret next to raw markup.
#[tokio::test]
async fn test_model_reply_with_raw_markup_and_escaped_secret_is_redacted() {
    let provider = MockAiProvider::new(vec![AiEvent::Done]);
    let contexts = provider.received_contexts_handle();
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    push_history(
        &session,
        ChatMessage {
            role: Role::Assistant,
            content: MessageContent::Text(
                "Use x < y && z: p&amp;&lt;s&gt;ecret_x9 then <done>".to_string(),
            ),
        },
    )
    .await;
    learn_secret(&session);
    run_chat_turn(
        &session,
        Uuid::new_v4(),
        &TestEmitter::default(),
        &InMemoryProfileStore::default(),
        &ConfirmationRegistry::new(),
    )
    .await;
    let texts = texts_of_last_request(&contexts);
    assert!(
        !texts.iter().any(|t| t.contains("ecret_x9")),
        "secret reached the provider: {texts:?}"
    );
}

// A built-in command-line rule in front of the secret masks only the start of
// its escaped form; the rest must not reach the provider either.

/// Runs a chat turn after storing `message` and learning the secret.
async fn sent_after_storing(role: Role, message: String) -> Vec<String> {
    let provider = MockAiProvider::new(vec![AiEvent::Done]);
    let contexts = provider.received_contexts_handle();
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    push_history(
        &session,
        ChatMessage {
            role,
            content: MessageContent::Text(message),
        },
    )
    .await;
    learn_secret(&session);
    run_chat_turn(
        &session,
        Uuid::new_v4(),
        &TestEmitter::default(),
        &InMemoryProfileStore::default(),
        &ConfirmationRegistry::new(),
    )
    .await;
    texts_of_last_request(&contexts)
}

#[tokio::test]
async fn test_file_with_a_command_line_rule_before_the_secret_is_redacted() {
    let fenced = fence_untrusted(
        UntrustedKind::RemoteFile,
        "/etc/deploy.sh",
        &format!("sshpass -p {SECRET} ssh host"),
    );
    let texts = sent_after_storing(Role::User, fenced).await;
    assert_no_leak(&texts, "ecret_x9");
}

#[tokio::test]
async fn test_summary_with_a_command_line_rule_before_the_secret_is_redacted() {
    let stored = "Ran sshpass -p p&amp;&lt;s&gt;ecret_x9 ssh host.";
    for (covered, mcp) in [(100, false), (0, true)] {
        let texts = sent_texts(stored, covered, mcp, learn_secret).await;
        assert_no_leak(&texts, "ecret_x9");
    }
}

#[tokio::test]
async fn test_model_reply_with_a_command_line_rule_before_the_secret_is_redacted() {
    let reply = "Run sshpass -p p&amp;&lt;s&gt;ecret_x9 ssh host".to_string();
    let texts = sent_after_storing(Role::Assistant, reply).await;
    assert_no_leak(&texts, "ecret_x9");
}
