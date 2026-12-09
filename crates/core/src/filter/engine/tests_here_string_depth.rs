//! Depth cap of the here-string evaluation.

use super::*;

struct NoRules;

#[async_trait]
impl PolicyStore for NoRules {
    async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
        PolicyRules::complete(Vec::new())
    }
}

/// Issue #53: the code behind a here-string is evaluated one level
/// deeper, so at the cap it hits the ADR 0036 `Deny` instead of being
/// evaluated (or silently skipped).
#[test]
fn test_here_string_recursion_counts_towards_depth_cap() {
    let engine = FilterEngine::new(NoRules);
    let trace =
        engine.evaluate_parsed_explained("bash <<< 'ls'", &[], parser::MAX_SUBSTITUTION_DEPTH);
    match &trace.decision {
        Decision::Deny { code, .. } => assert_eq!(code, FILTER_SUBSTITUTION_TOO_DEEP),
        other => panic!("expected the depth-cap Deny, got {other:?}"),
    }
}

/// Counter-check: one level below the cap the here-string code is
/// evaluated normally (`Confirm`, no depth-cap `Deny`).
#[test]
fn test_here_string_recursion_below_depth_cap_evaluates_normally() {
    let engine = FilterEngine::new(NoRules);
    let trace =
        engine.evaluate_parsed_explained("bash <<< 'ls'", &[], parser::MAX_SUBSTITUTION_DEPTH - 1);
    assert!(
        matches!(trace.decision, Decision::Confirm { .. }),
        "expected Confirm, got {:?}",
        trace.decision
    );
    assert_eq!(trace.sub_command_traces.len(), 1);
}
