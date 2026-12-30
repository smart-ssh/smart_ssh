//! Issue #2123 (Spec 0002 §7, Spec 0038): every place that rates or explains a
//! command uses the stricter of the original and the transform's filter
//! preview. Escalation only; the preview never goes to the AI provider.

use std::sync::{Arc, Mutex};

use ssh_manager_core::ai::{AiEvent, AiProvider, RedactedContext};
use ssh_manager_core::filter::{FilterEngine, Scope};
use ssh_manager_core::risk::{RiskAssessment, RiskLevel, RuleBasedRiskClassifier};

use crate::events::TestEmitter;

use super::super::test_support::*;
use super::tests_outgoing::{
    first_proposal, preview_session, run_approved_turn, AllowExceptDenied, PathPreview, SECRET_PATH,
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
        None,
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

const RED_RISK: &str = "FILTER_RED_RISK_REQUIRES_CONFIRM";

fn explained_codes(e: &crate::dto::ConfirmationExplanationDto) -> Vec<String> {
    e.segments
        .iter()
        .flat_map(|s| s.reasons.iter().cloned())
        .chain(
            e.suggestions
                .iter()
                .flat_map(|s| s.verdict.reasons.iter().map(|r| r.code.clone())),
        )
        .collect()
}

/// A harmless original whose preview a rule denies or asks about is not shown
/// as covered or as "would run automatically" (the decision keeps the
/// stricter result of both texts).
#[tokio::test]
async fn test_explanation_and_suggestions_read_the_previews_rule_decision() {
    let store = InMemoryProfileStore::default();
    let explain = |command: &'static str, preview: Option<&'static str>| {
        let store = &store;
        async move {
            let (session, _) = preview_session(command, preview);
            crate::confirmation_explain::explain_confirmation(
                &session,
                store,
                &[],
                command,
                Scope::Global,
                None,
            )
            .await
        }
    };
    let denied = explain("echo PLACEHOLDER", Some("DENIED")).await;
    assert!(
        denied
            .segments
            .iter()
            .all(|s| s.state != crate::dto::SegmentCoverageState::Covered),
        "{denied:?}"
    );
    assert!(
        denied.suggestions.iter().all(|s| !s.verdict.auto_exec),
        "{denied:?}"
    );
    // Unchanged without a differing preview: covered and automatic.
    for preview in [None, Some("PLACEHOLDER")] {
        let same = explain("echo PLACEHOLDER", preview).await;
        assert!(
            same.segments
                .iter()
                .all(|s| s.state == crate::dto::SegmentCoverageState::Covered),
            "{same:?}"
        );
        assert!(
            same.suggestions.iter().all(|s| s.verdict.auto_exec),
            "{same:?}"
        );
    }
}

/// AC1, red-risk case: the original is harmless, its preview is rated red.
#[tokio::test]
async fn test_explanation_and_suggestions_read_a_red_risk_preview() {
    let store = InMemoryProfileStore::default();
    for red in ["iptables -F", "printenv"] {
        let (mut session, _) = preview_session("echo PLACEHOLDER", None);
        session
            .set_outgoing_transform_for_tests(Some(super::tests_outgoing::PathPreview::whole(red)));
        let explained = crate::confirmation_explain::explain_confirmation(
            &session,
            &store,
            &[],
            "echo PLACEHOLDER",
            Scope::Global,
            None,
        )
        .await;
        let codes = explained_codes(&explained);
        assert!(codes.iter().any(|c| c == RED_RISK), "{red}: {explained:?}");
        assert!(
            explained.suggestions.iter().all(|s| !s.verdict.auto_exec),
            "{red}: {explained:?}"
        );
        // The segment-level lookup is judged the same way.
        let seg = crate::confirmation_explain::explain_segment_rules_for_session(
            &session,
            &store,
            "echo PLACEHOLDER",
            0,
            Scope::Global,
            &[],
        )
        .await
        .unwrap();
        assert!(
            seg.blocked_reasons.iter().any(|c| c == RED_RISK)
                || seg.suggestions.iter().all(|s| !s.command_verdict.auto_exec),
            "{red}: {seg:?}"
        );
    }
}

// --- Issue #2123: the edit is bound to the preview the card showed ---

/// Issue #2123: the user edits a pending command to `edited` and approves it,
/// the card having shown `shown_preview_token` for it. Returns what reached the
/// server and every proposal payload.
async fn run_edit_with_shown_preview(
    transform: Arc<PathPreview>,
    edited: &str,
    shown_preview_token: Option<&str>,
) -> (Vec<String>, Vec<serde_json::Value>) {
    run_edit_masking(transform, edited, shown_preview_token, &[]).await
}

/// [`run_edit_with_shown_preview`] with `secrets` registered in the session
/// redactor, so the card's masked preview hides them.
async fn run_edit_masking(
    transform: Arc<PathPreview>,
    edited: &str,
    shown_preview_token: Option<&str>,
    secrets: &[&str],
) -> (Vec<String>, Vec<serde_json::Value>) {
    let transport = MockSshTransport::default().with_response(edited, output("ok"));
    let executed = transport.executed_handle();
    let mut session = test_session(vec![AiEvent::Done], transport);
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowExceptDenied)));
    session.set_outgoing_transform_for_tests(Some(transform));
    if !secrets.is_empty() {
        let secrets: Vec<_> = secrets
            .iter()
            .map(|s| secrecy::SecretString::from(s.to_string()))
            .collect();
        session.swap_redactor(
            crate::session_extension::redactor_with_secrets_checked(None, &secrets).0,
            None,
        );
    }
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();
    // The original needs confirmation (blacklisted), so the edit dialog applies.
    let action = handle_action_proposed(
        &session,
        Uuid::new_v4(),
        AiAction::SuggestCommand {
            command: "rm -rf /tmp/a".to_string(),
        },
        &emitter,
        &NoApprovalObserver,
        &profile_store,
        &confirmations,
        ActionOrigin::Internal,
        test_fresh_rejection_flag(),
    );
    let responder = respond_to_first_proposed_action(
        &emitter,
        &confirmations,
        ActionUserDecision::EditThenApprove {
            command: edited.to_string(),
            shown_preview_token: shown_preview_token.map(preview_token),
        },
    );
    tokio::join!(action, responder);
    let proposals = emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|(n, _)| n == "chat-action-proposed")
        .map(|(_, p)| p.clone())
        .collect();
    let ran = executed.lock().unwrap().clone();
    (ran, proposals)
}

#[tokio::test]
async fn test_edit_runs_only_with_the_preview_the_card_showed() {
    let edit = "echo PLACEHOLDER";
    let (ran, _) = run_edit_with_shown_preview(
        PathPreview::new(Some("/tmp/ok")),
        edit,
        Some("echo /tmp/ok"),
    )
    .await;
    assert_eq!(ran, vec![edit.to_string()]);
    // No preview now and none shown: the same binding.
    let (ran, _) = run_edit_with_shown_preview(PathPreview::new(None), edit, None).await;
    assert_eq!(ran, vec![edit.to_string()]);
    // Shown a different one, or none while there is one now, or one while
    // there is none now: nothing runs and the card says why.
    for (transform, shown) in [
        (PathPreview::new(Some("/tmp/ok")), Some("echo /tmp/other")),
        (PathPreview::new(Some("/tmp/ok")), None),
        (PathPreview::new(None), Some("echo /tmp/ok")),
    ] {
        let (ran, proposals) = run_edit_with_shown_preview(transform, edit, shown).await;
        assert!(ran.is_empty(), "{shown:?}: {ran:?}");
        let card = proposals.last().unwrap();
        assert_eq!(
            card["decision"]["Deny"]["code"], "OUTGOING_PREVIEW_CHANGED",
            "{card}"
        );
    }
}

/// The denied card of a blocked edit shows the preview and the stricter rating.
#[tokio::test]
async fn test_blocked_edit_card_shows_the_preview_and_its_rating() {
    let rated = RuleBasedRiskClassifier.classify("echo DENIED; iptables -F");
    assert_eq!(rated.server_risk, RiskLevel::Red, "test premise");
    let (ran, proposals) = run_edit_with_shown_preview(
        PathPreview::new(Some("DENIED; iptables -F")),
        "echo PLACEHOLDER",
        Some("echo DENIED; iptables -F"),
    )
    .await;
    assert!(ran.is_empty());
    let card = proposals.last().unwrap();
    assert!(card["decision"]["Deny"].is_object(), "{card}");
    assert_eq!(
        card["outgoingPreview"], "echo DENIED; iptables -F",
        "{card}"
    );
    let shown: RiskAssessment = serde_json::from_value(card["riskAssessment"].clone()).unwrap();
    assert_eq!(shown.server_risk, RiskLevel::Red, "{card}");
}

/// Issue #2123: the binding is to the raw preview. A value inside a masked
/// span that changed since the card was shown looks the same on the card but
/// is a different text to send.
#[tokio::test]
async fn test_edit_is_refused_when_only_a_masked_value_changed() {
    const OLD: &str = "s3cr3t-old-2123";
    const NEW: &str = "s3cr3t-new-2123";
    let edit = "echo PLACEHOLDER";
    let masked_alike = {
        let redactor = crate::session_extension::redactor_with_secrets_checked(
            None,
            &[
                secrecy::SecretString::from(OLD.to_string()),
                secrecy::SecretString::from(NEW.to_string()),
            ],
        )
        .0;
        redactor.redact_text(&format!("echo {OLD}")) == redactor.redact_text(&format!("echo {NEW}"))
    };
    assert!(masked_alike, "test premise: both values mask the same");
    // The card was shown the preview with OLD; now the preview holds NEW.
    let (ran, proposals) = run_edit_masking(
        PathPreview::new(Some(NEW)),
        edit,
        Some(&format!("echo {OLD}")),
        &[OLD, NEW],
    )
    .await;
    assert!(ran.is_empty(), "{ran:?}");
    assert_eq!(
        proposals.last().unwrap()["decision"]["Deny"]["code"],
        "OUTGOING_PREVIEW_CHANGED"
    );
    // The same value still runs.
    let (ran, _) = run_edit_masking(
        PathPreview::new(Some(NEW)),
        edit,
        Some(&format!("echo {NEW}")),
        &[OLD, NEW],
    )
    .await;
    assert_eq!(ran.len(), 1, "{ran:?}");
}

/// Issue #2123: the segment-level lookup judges the preview too. A harmless
/// original whose preview is denied gets neither a covered segment nor a
/// suggestion that would run automatically; without the preview it gets both.
#[tokio::test]
async fn test_segment_lookup_reads_a_denied_preview() {
    let store = InMemoryProfileStore::default();
    let lookup = |preview: Option<&'static str>| {
        let store = &store;
        async move {
            let (session, _) = preview_session("echo PLACEHOLDER", preview);
            crate::confirmation_explain::explain_segment_rules_for_session(
                &session,
                store,
                "echo PLACEHOLDER",
                0,
                Scope::Global,
                &[],
            )
            .await
            .unwrap()
        }
    };
    let plain = lookup(None).await;
    assert!(!plain.suggestions.is_empty(), "test premise: {plain:?}");
    assert!(
        plain
            .suggestions
            .iter()
            .any(|s| s.command_verdict.auto_exec && s.segment_verdict.covered),
        "test premise: {plain:?}"
    );
    let denied = lookup(Some("DENIED")).await;
    assert!(
        denied
            .suggestions
            .iter()
            .all(|s| !s.command_verdict.auto_exec && !s.segment_verdict.covered),
        "{denied:?}"
    );
}
