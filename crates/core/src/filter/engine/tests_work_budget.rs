//! The work one `evaluate()` may do is bounded by a count, not by time.

use super::work_budget::{evaluations_used, take_evaluation, BASE_EVALUATIONS};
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

/// The budget is a bound, not a count that harmless text can reach: the
/// evaluation after the last one it allows is refused, a new top-level call
/// starts a new budget sized by the text.
#[test]
fn test_budget_refuses_the_evaluation_after_its_last() {
    let text = "ls";
    let budget = BASE_EVALUATIONS + text.len();
    assert!(take_evaluation(text, 0));
    for _ in 1..budget {
        assert!(take_evaluation(text, 1));
    }
    assert_eq!(evaluations_used(), budget);
    assert!(!take_evaluation(text, 1));
    assert!(take_evaluation(text, 0));
    assert_eq!(evaluations_used(), 1);
}

/// Nested commands of about 150 bytes, in the shapes the evaluation reads
/// more than once (groups, substitutions, code, redirections), are not
/// denied by the budget, and cost a number of evaluations that grows by a few
/// per level, not by a factor.
#[tokio::test]
async fn test_harmless_nested_commands_are_not_denied_by_the_budget() {
    for (wrap, levels) in [
        ("( INNER )", 31),
        ("{ INNER; }", 31),
        ("(ls $(INNER))", 12),
        ("(ls $(INNER) 2>/dev/null)", 7),
        ("(ls $(INNER) &>/tmp/o)", 7),
        ("(bash -c \"ls $(INNER)\" &>/tmp/o)", 4),
        ("if true; then ls $(INNER) &>/tmp/o; fi", 3),
    ] {
        let command = nest(levels, wrap);
        let (used, decision) = used_for(&command).await;
        assert!(!is_too_deep(&decision), "{wrap}: {decision:?}");
        assert!(
            used <= command.len() / 2 + 20,
            "{wrap}: {used} evaluations for {} bytes",
            command.len()
        );
    }
}

/// Text over the limit for reading the commands behind shell syntax is
/// evaluated as in 0.8.0: the commands behind syntax are not read (the
/// nested text below costs a handful of evaluations, the same text just below
/// the limit costs many), and the result is at least `Confirm`.
#[tokio::test]
async fn test_text_over_the_analysis_limit_is_not_read_behind_syntax() {
    let limit = crate::filter::compound::ANALYSIS_MAX_BYTES;
    let unit = "! ls $(id) ; ";
    let over = unit.repeat(limit / unit.len() + 1);
    assert!(over.len() > limit);
    let (used_over, decision) = used_for(&over).await;
    assert!(matches!(decision, Decision::Confirm { .. }), "{decision:?}");
    let under = unit.repeat(limit / unit.len());
    assert!(under.len() <= limit);
    let (used_under, _) = used_for(&under).await;
    assert!(
        used_over < used_under,
        "over: {used_over} evaluations, under: {used_under}"
    );
}

/// A command with many groups stays below the budget at the analysis limit
/// and at the length limit: the budget does not deny harmless text.
#[tokio::test]
async fn test_harmless_text_up_to_the_length_limit_is_not_denied_by_the_budget() {
    let unit = "( ls ) ; ";
    for len in [crate::filter::compound::ANALYSIS_MAX_BYTES, 16_000] {
        let command = unit.repeat(len / unit.len());
        assert!(command.len() <= len);
        let (_, decision) = used_for(&command).await;
        assert!(!is_too_deep(&decision), "{len}: {decision:?}");
    }
}
