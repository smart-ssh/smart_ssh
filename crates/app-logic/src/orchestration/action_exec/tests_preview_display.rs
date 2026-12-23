//! Issue #2123 (Spec 0002 §7, Spec 0038): every place that rates or explains a
//! command uses the stricter of the original and the transform's filter
//! preview. Escalation only; the preview never goes to the AI provider.

use std::sync::{Arc, Mutex};

use ssh_manager_core::ai::{AiEvent, AiProvider, RedactedContext};
use ssh_manager_core::filter::Scope;
use ssh_manager_core::risk::{RiskAssessment, RiskLevel, RuleBasedRiskClassifier};

use crate::events::TestEmitter;

use super::super::test_support::*;
use super::tests_outgoing::{
    first_proposal, preview_session, run_approved_turn, PathPreview, SECRET_PATH,
};
use super::*;

fn assessment(server: RiskLevel, data: RiskLevel, tag: &str) -> RiskAssessment {
    RiskAssessment {
        server_risk: server,
        server_risk_reason: (server != RiskLevel::None).then(|| format!("server {tag}")),
        data_risk: data,
        data_risk_reason: (data != RiskLevel::None).then(|| format!("data {tag}")),
        ai_reviewed: false,
    }
}

#[test]
fn test_stricter_assessment_takes_the_higher_level_per_axis_and_never_lowers() {
    let original = assessment(RiskLevel::Yellow, RiskLevel::Red, "orig");
    let preview = assessment(RiskLevel::Red, RiskLevel::None, "prev");
    let merged = stricter_of(Some(original.clone()), Some(preview.clone())).unwrap();
    assert_eq!(merged.server_risk, RiskLevel::Red);
    assert_eq!(merged.server_risk_reason.as_deref(), Some("server prev"));
    assert_eq!(merged.data_risk, RiskLevel::Red);
    assert_eq!(merged.data_risk_reason.as_deref(), Some("data orig"));
    // Equal levels keep the original's reason; no preview keeps the original.
    let tie = assessment(RiskLevel::Yellow, RiskLevel::Red, "prev");
    assert_eq!(
        stricter_of(Some(original.clone()), Some(tie)),
        Some(original.clone())
    );
    assert_eq!(stricter_of(Some(original.clone()), None), Some(original));
    assert_eq!(stricter_of(None, Some(preview)), None);
}

#[tokio::test]
async fn test_card_badge_shows_the_stricter_rating_of_original_and_preview() {
    let rated = RuleBasedRiskClassifier.classify("rm -rf /var/lib/app");
    assert_ne!(rated.server_risk, RiskLevel::None, "test premise");
    let (mut session, _) = preview_session("echo PLACEHOLDER", None);
    session.set_outgoing_transform_for_tests(Some(PathPreview::whole("rm -rf /var/lib/app")));
    let p = first_proposal(&session, &TestEmitter::default()).await;
    let shown: RiskAssessment = serde_json::from_value(p["riskAssessment"].clone()).unwrap();
    assert_eq!(shown.server_risk, rated.server_risk, "{p}");
    assert_eq!(shown.data_risk, rated.data_risk, "{p}");
    // The other way round the original's rating stays.
    let (mut session, _) = preview_session("rm -rf /var/lib/app", None);
    session.set_outgoing_transform_for_tests(Some(PathPreview::whole("echo ok")));
    let p = first_proposal(&session, &TestEmitter::default()).await;
    let shown: RiskAssessment = serde_json::from_value(p["riskAssessment"].clone()).unwrap();
    assert_eq!(shown.server_risk, rated.server_risk, "{p}");
}

#[tokio::test]
async fn test_card_badge_is_unchanged_without_a_differing_preview() {
    let plain = RuleBasedRiskClassifier.classify("echo PLACEHOLDER");
    for preview in [None, Some("PLACEHOLDER")] {
        let (session, _) = preview_session("echo PLACEHOLDER", preview);
        let p = first_proposal(&session, &TestEmitter::default()).await;
        let shown: RiskAssessment = serde_json::from_value(p["riskAssessment"].clone()).unwrap();
        assert_eq!(shown, plain, "{p}");
    }
}

/// Records what the second opinion is asked.
struct Recording(Arc<Mutex<Vec<String>>>);

impl AiProvider for Recording {
    fn send(
        &self,
        context: RedactedContext,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = AiEvent> + Send>> {
        self.0.lock().unwrap().push(format!("{context:?}"));
        Box::pin(futures::stream::iter(vec![
            AiEvent::TextDelta("none: ok".to_string()),
            AiEvent::Done,
        ]))
    }
}

#[tokio::test]
async fn test_preview_text_is_absent_from_every_second_opinion_request() {
    let (mut session, _) = preview_session("echo PLACEHOLDER", None);
    session.set_outgoing_transform_for_tests(Some(PathPreview::whole("cat /etc/shadow-2123")));
    let seen = Arc::new(Mutex::new(Vec::new()));
    session.set_risk_second_opinion_provider_for_tests(Some(Box::new(Recording(seen.clone()))));
    session.set_risk_second_opinion_budget_for_tests(Some(Arc::new(
        ai_providers::ProviderBudgetGuard::new(),
    )));
    // The whole turn runs, so the second opinion (after the proposal) is asked.
    run_approved_turn(&session, &TestEmitter::default()).await;
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "the second opinion must have been asked");
    assert!(seen[0].contains("echo PLACEHOLDER"), "{}", seen[0]);
    assert!(!seen[0].contains("shadow-2123"), "{}", seen[0]);
}

#[tokio::test]
async fn test_rule_suggestion_verdict_reads_the_preview_escalation() {
    let store = InMemoryProfileStore::default();
    let (session, _) = preview_session("cat PLACEHOLDER", Some("/etc/shadow"));
    let scope = crate::orchestration::outgoing_scope(&session, &store).await;
    let code = |s: &Session, sc: Option<&_>, cmd: &str| {
        crate::orchestration::state_independent_escalation_code(s, cmd, sc)
    };
    assert_eq!(
        code(&session, Some(&scope), "cat PLACEHOLDER"),
        Some(SECRET_PATH)
    );
    // Unchanged: an equal preview, no preview, a harmless preview, no scope.
    for preview in [Some("PLACEHOLDER"), None, Some("/tmp/ok")] {
        let (session, _) = preview_session("cat PLACEHOLDER", preview);
        assert_eq!(code(&session, Some(&scope), "cat PLACEHOLDER"), None);
    }
    assert_eq!(code(&session, None, "cat PLACEHOLDER"), None);
    // The original's own escalation stays under a harmless preview.
    let (session, _) = preview_session("x", Some("/tmp/ok"));
    assert_eq!(
        code(&session, Some(&scope), "cat /etc/shadow PLACEHOLDER"),
        Some(SECRET_PATH)
    );
}

#[tokio::test]
async fn test_confirmation_explanation_reads_and_shows_the_preview() {
    let store = InMemoryProfileStore::default();
    let (session, _) = preview_session("cat PLACEHOLDER", Some("/etc/shadow"));
    let explained = crate::confirmation_explain::explain_confirmation(
        &session,
        &store,
        &[],
        "cat PLACEHOLDER",
        Scope::Global,
        None,
    )
    .await;
    assert_eq!(
        explained.outgoing_preview.as_deref(),
        Some("cat /etc/shadow")
    );
    let reasons: Vec<&str> = explained
        .segments
        .iter()
        .flat_map(|s| s.reasons.iter().map(String::as_str))
        .collect();
    assert!(reasons.contains(&SECRET_PATH), "{explained:?}");
    // No differing preview: nothing shown, nothing escalated.
    let (session, _) = preview_session("cat PLACEHOLDER", Some("PLACEHOLDER"));
    let explained = crate::confirmation_explain::explain_confirmation(
        &session,
        &store,
        &[],
        "cat PLACEHOLDER",
        Scope::Global,
        None,
    )
    .await;
    assert_eq!(explained.outgoing_preview, None);
    assert!(
        !explained
            .segments
            .iter()
            .any(|s| s.reasons.iter().any(|r| r == SECRET_PATH)),
        "{explained:?}"
    );
}

#[tokio::test]
async fn test_confirmation_explanation_preview_is_redacted() {
    const SECRET: &str = "s3cr3t-value-2123";
    let store = InMemoryProfileStore::default();
    let (session, _) = preview_session("echo PLACEHOLDER", Some(SECRET));
    session.swap_redactor(
        crate::session_extension::redactor_with_secrets_checked(
            None,
            &[secrecy::SecretString::from(SECRET.to_string())],
        )
        .0,
    );
    let explained = crate::confirmation_explain::explain_confirmation(
        &session,
        &store,
        &[],
        "echo PLACEHOLDER",
        Scope::Global,
        None,
    )
    .await;
    let shown = explained.outgoing_preview.unwrap_or_default();
    assert!(!shown.is_empty());
    assert!(!shown.contains(SECRET), "{shown}");
}
