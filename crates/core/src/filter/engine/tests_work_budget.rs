//! The work one `evaluate()` may do is bounded by a count, not by time.

use super::work_budget::{evaluations_used, BASE_EVALUATIONS, EVALUATIONS_PER_BYTE};
use super::*;

struct NoRules;

#[async_trait]
impl PolicyStore for NoRules {
    async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
        PolicyRules::complete(Vec::new())
    }
}

fn nest(levels: usize, wrap: &str) -> String {
    let mut text = String::from("echo x");
    for _ in 0..levels {
        text = wrap.replace("INNER", &text);
    }
    text
}

/// Evaluations `evaluate()` used for `command`, and its decision.
async fn used_for(command: &str) -> (usize, Decision) {
    let engine = FilterEngine::new(NoRules);
    let decision = engine
        .evaluate(
            command,
            &EvalContext {
                server_id: crate::shared::ServerId::new(),
                tags: Vec::new(),
            },
        )
        .await;
    (evaluations_used(), decision)
}

fn is_too_deep(decision: &Decision) -> bool {
    matches!(decision, Decision::Deny { code, .. } if code == FILTER_SUBSTITUTION_TOO_DEEP)
}

/// A command with `&>` redirections whose reading holds the substitutions of
/// the command again: the work grows by a few evaluations per level, not by
/// a factor.
#[tokio::test]
async fn test_ampersand_reading_does_not_reevaluate_substitutions() {
    let (used, decision) = used_for(&nest(10, "ls &>/tmp/o $(INNER)")).await;
    assert!(!is_too_deep(&decision), "{decision:?}");
    assert!(used <= 200, "used {used} evaluations");
}

/// Code read out of a segment (`-c`, `eval`, runner command lines, `trap`)
/// holds the segment's substitutions again; they are evaluated once.
#[tokio::test]
async fn test_code_read_out_of_a_segment_does_not_reevaluate_substitutions() {
    for wrap in [
        "(bash -c \"ls $(INNER)\")",
        "(eval \"ls $(INNER)\")",
        "(watch \"ls $(INNER)\")",
        "(trap \"ls $(INNER)\" EXIT)",
        "if true; then eval \"ls $(INNER)\"; fi",
        "ls 2>/dev/null; bash -c \"ls $(INNER)\" 2>/dev/null",
        "bash -c \"ls $(INNER)\" 2>/dev/null",
        "eval \"ls $(INNER)\" 2>/dev/null",
    ] {
        let (used, decision) = used_for(&nest(5, wrap)).await;
        assert!(!is_too_deep(&decision), "{wrap}: {decision:?}");
        // Without the skip the same nesting takes thousands.
        assert!(used <= 200, "{wrap}: used {used} evaluations");
    }
}

/// Whatever nesting still multiplies the readings ends in a `Deny` after the
/// budget, never in an unbounded run.
#[tokio::test]
async fn test_work_over_the_budget_is_denied() {
    let command = nest(12, "(ls $(INNER) &>/tmp/o)");
    let (used, decision) = used_for(&command).await;
    assert!(is_too_deep(&decision), "{decision:?}");
    assert_eq!(
        used,
        BASE_EVALUATIONS + EVALUATIONS_PER_BYTE * command.len()
    );
}
