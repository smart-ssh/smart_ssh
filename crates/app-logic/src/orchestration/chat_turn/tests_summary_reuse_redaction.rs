//! Issue #2363: a reused rolling summary is re-redacted raw with the current
//! session redactor before it is fenced (the fence escapes `&`, `<`, `>`).

use uuid::Uuid;

use crate::events::TestEmitter;

use super::super::test_support::*;
use super::tests_compaction::push_synthetic_rounds;
use super::*;

const SECRET: &str = "p&<s>ecret_x9";

/// Runs `compact_for_send` with `stored` as the stored summary and returns
/// all texts of the compacted history. `mcp_only` marks every round as MCP
/// traffic, which takes the "advance coverage without an AI call" branch.
async fn compacted_texts(
    stored: &str,
    rounds_covered: usize,
    mcp_only: bool,
    learn: impl FnOnce(&Session),
) -> Vec<String> {
    let mut session = session_with_ai_provider(
        MockAiProvider::new(vec![AiEvent::Done]),
        MockSshTransport::default(),
    );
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

    let request_context = session.ai.context.lock().await.clone();
    let parts = session.ai.system_context_parts.lock().await.clone();
    let result = crate::compaction::compact_for_send(
        &session,
        Uuid::new_v4(),
        &TestEmitter::default(),
        request_context,
        &parts,
        session.ai.model_context_window_tokens,
    )
    .await;
    result
        .history
        .iter()
        .filter_map(|m| match &m.content {
            MessageContent::Text(t) => Some(t.clone()),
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
        "secret leaked into the compacted history: {texts:?}"
    );
}

#[tokio::test]
async fn test_reused_summary_redacts_literal_secret_with_markup_characters() {
    let stored = format!("The password is {SECRET}.");
    let texts = compacted_texts(&stored, 100, false, learn_secret).await;
    assert_no_leak(&texts, "ecret_x9");
}

#[tokio::test]
async fn test_advanced_summary_redacts_literal_secret_with_markup_characters() {
    let stored = format!("The password is {SECRET}.");
    let texts = compacted_texts(&stored, 0, true, learn_secret).await;
    assert_no_leak(&texts, "ecret_x9");
}

#[tokio::test]
async fn test_reused_summary_redacts_database_url_with_ampersand_password() {
    let stored = "Connected via postgres://app:pa&ss1234word@db.internal/main earlier.";
    let texts = compacted_texts(stored, 100, false, |_| {}).await;
    assert_no_leak(&texts, "ss1234word");
    let texts = compacted_texts(stored, 0, true, |_| {}).await;
    assert_no_leak(&texts, "ss1234word");
}

#[tokio::test]
async fn test_reused_summary_without_secrets_is_sent_unchanged() {
    let stored = "Nginx was restarted; disk usage <80% & stable.";
    for (covered, mcp) in [(100, false), (0, true)] {
        let texts = compacted_texts(stored, covered, mcp, learn_secret).await;
        assert!(
            texts
                .iter()
                .any(|t| t.contains("Nginx was restarted; disk usage &lt;80% &amp; stable.")),
            "a summary without secrets keeps its text (fence-escaped): {texts:?}"
        );
        assert!(!texts.iter().any(|t| t.contains("[REDACTED]")), "{texts:?}");
    }
}
