//! AI file actions (Spec 0020, section 4): the pseudo command `sftp-read
//! <path>` / `sftp-write <path>` is evaluated like a command, and `Deny` and
//! `Confirm` rules additionally see it as one unsplit string, the way SFTP
//! opens the path (ADR 0188).

use super::shared::{bucket, rule_decision};
use super::*;

impl<S: PolicyStore> FilterEngine<S> {
    /// [`FilterEngine::evaluate_explained`] for the pseudo command of a file
    /// action. A path with a NUL character is refused: an SFTP server may read
    /// it only up to that character, so the rules would be matched against
    /// another path than the opened one.
    ///
    /// The command evaluation splits the text into words and segments, which a
    /// path with whitespace runs or operator characters does not survive; a
    /// `Deny` or `Confirm` rule that matches the unsplit text therefore applies
    /// too. `Allow` rules are not matched that way, so this verdict is never
    /// weaker than the command evaluation's.
    pub async fn evaluate_file_action_explained(
        &self,
        pseudo_command: &str,
        ctx: &EvalContext,
    ) -> EvaluationTrace {
        let trace = if pseudo_command.contains('\0') {
            nul_path_trace()
        } else {
            let (mut trace, rules) = self
                .evaluate_explained_inner(pseudo_command, ctx, &[])
                .await;
            apply_unsplit_rules(&mut trace, &rules, pseudo_command);
            trace
        };
        log_decision(pseudo_command, &trace);
        trace
    }
}

/// The refusal of a file action whose path has a NUL character.
fn nul_path_trace() -> EvaluationTrace {
    EvaluationTrace {
        decision: Decision::Deny {
            reason: "the file path contains a NUL character".to_string(),
            code: FILTER_FILE_PATH_NUL.to_string(),
        },
        matched_rule: None,
        matched_rule_origin: None,
        matched_hard_blacklist_entry: None,
        sub_command_traces: Vec::new(),
        kind: TraceKind::Segment,
        segment_index: None,
        checks: Vec::new(),
    }
}

/// Raises `trace` to what a `Deny` or `Confirm` rule says about `text` as a
/// whole. Never lowers the decision.
fn apply_unsplit_rules(trace: &mut EvaluationTrace, rules: &[Rule], text: &str) {
    let Some(rule) = [RuleAction::Deny, RuleAction::Confirm]
        .iter()
        .flat_map(|action| bucket(rules, action))
        .find(|rule| rule.pattern.matches_unsplit(text))
    else {
        return;
    };
    let found = rule_decision(rule);
    let no_rule_so_far = matches!(
        &trace.decision,
        Decision::Confirm { code, .. } if code == FILTER_NO_RULE_MATCHED
    );
    if severity(&found) > severity(&trace.decision) || no_rule_so_far {
        trace.decision = found;
    } else if severity(&found) == severity(&trace.decision) && trace.matched_rule.is_none() {
        trace.decision = combine(trace.decision.clone(), found);
    } else {
        return;
    }
    trace.matched_rule = Some(rule.id.clone());
    trace.matched_rule_origin = Some(rule.origin);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filter::{Pattern, ServerId};

    struct Stored(PolicyRules);
    #[async_trait::async_trait]
    impl PolicyStore for Stored {
        async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
            self.0.clone()
        }
    }

    fn rule(pattern: Pattern, action: RuleAction) -> Rule {
        Rule {
            id: RuleId("r".to_string()),
            pattern,
            action,
            scope: Scope::Global,
            priority: 0,
            origin: RuleOrigin::User,
        }
    }

    async fn evaluate(rules: PolicyRules, pseudo_command: &str) -> Decision {
        let ctx = EvalContext {
            server_id: ServerId(uuid::Uuid::nil()),
            tags: Vec::new(),
        };
        FilterEngine::new(Stored(rules))
            .evaluate_file_action_explained(pseudo_command, &ctx)
            .await
            .decision
    }

    /// Issue #2330: every pattern kind, a path over the length limit and an
    /// incomplete rule set still refuse on the unsplit text.
    #[tokio::test]
    async fn test_deny_sees_unsplit_text_for_every_pattern_kind_and_branch() {
        let path = "sftp-read /srv/a;b/key";
        let long = format!(
            "sftp-read /srv/a;b/{}",
            "k".repeat(DEFAULT_MAX_COMMAND_LENGTH)
        );
        for pattern in [
            Pattern::Glob("sftp-read /srv/a;b/**".to_string()),
            // Matched only by the strict matcher, whose pattern is normalised.
            Pattern::Glob("sftp-read /srv//a;b/**".to_string()),
            Pattern::Regex("^sftp-read /srv/a;b/.*$".to_string()),
        ] {
            let deny = vec![rule(pattern.clone(), RuleAction::Deny)];
            for text in [path, long.as_str()] {
                for rules in [
                    PolicyRules::complete(deny.clone()),
                    PolicyRules::unavailable(deny.clone()),
                ] {
                    let decision = evaluate(rules, text).await;
                    assert!(
                        matches!(decision, Decision::Deny { .. }),
                        "{pattern:?}, {} bytes: {decision:?}",
                        text.len()
                    );
                }
            }
        }
        let exact = rule(Pattern::Exact(path.to_string()), RuleAction::Deny);
        let decision = evaluate(PolicyRules::complete(vec![exact]), path).await;
        assert!(matches!(decision, Decision::Deny { .. }), "{decision:?}");
    }

    /// Issue #2330: an allow rule is not matched on the unsplit text.
    #[tokio::test]
    async fn test_allow_is_not_matched_on_unsplit_text() {
        let allow = rule(
            Pattern::Glob("sftp-read /srv/a;b/**".to_string()),
            RuleAction::Allow,
        );
        let decision = evaluate(PolicyRules::complete(vec![allow]), "sftp-read /srv/a;b/key").await;
        assert!(matches!(decision, Decision::Confirm { .. }), "{decision:?}");
    }

    /// Issue #2330: next to another reason to confirm, the confirm rule on the
    /// unsplit text is added and named.
    #[tokio::test]
    async fn test_confirm_on_unsplit_text_joins_another_confirm_reason() {
        let confirm = rule(
            Pattern::Glob("sftp-read /srv/a;b/**".to_string()),
            RuleAction::Confirm,
        );
        let ctx = EvalContext {
            server_id: ServerId(uuid::Uuid::nil()),
            tags: Vec::new(),
        };
        let trace = FilterEngine::new(Stored(PolicyRules::unavailable(vec![confirm])))
            .evaluate_file_action_explained("sftp-read /srv/a;b/key", &ctx)
            .await;
        let Decision::Confirm { reason, code } = &trace.decision else {
            panic!("{:?}", trace.decision);
        };
        assert!(reason.contains("could not be loaded"), "{reason}");
        assert!(reason.contains("Regel 'r' (Confirm)"), "{reason}");
        assert_eq!(code, FILTER_RULE_CONFIRM);
        assert_eq!(trace.matched_rule, Some(RuleId("r".to_string())));
    }

    /// Issue #2330: the `.` of a regex `Deny` or `Confirm` rule covers line
    /// breaks on the unsplit text, for a path within and over the length limit.
    #[tokio::test]
    async fn test_regex_rule_covers_line_breaks_in_path() {
        let path = "sftp-read /srv/a\nb/key";
        let long = format!("{path}{}", "k".repeat(DEFAULT_MAX_COMMAND_LENGTH));
        let pattern = Pattern::Regex("^sftp-read /srv/.*/key.*$".to_string());
        for text in [path, long.as_str()] {
            let deny = vec![rule(pattern.clone(), RuleAction::Deny)];
            let decision = evaluate(PolicyRules::complete(deny), text).await;
            assert!(
                matches!(&decision, Decision::Deny { code, .. } if code == FILTER_RULE_DENY),
                "{} bytes: {decision:?}",
                text.len()
            );
            let confirm = vec![rule(pattern.clone(), RuleAction::Confirm)];
            let decision = evaluate(PolicyRules::complete(confirm), text).await;
            let Decision::Confirm { reason, .. } = &decision else {
                panic!("{} bytes: {decision:?}", text.len());
            };
            assert!(reason.contains("Regel 'r' (Confirm)"), "{reason}");
        }
    }

    /// Issue #2330: a glob rule whose path has `..` after a segment with
    /// whitespace applies to the path it names.
    #[tokio::test]
    async fn test_rule_path_is_also_normalised_as_one_string() {
        let deny = rule(
            Pattern::Glob("sftp-read /srv/old dir/../a;b/**".to_string()),
            RuleAction::Deny,
        );
        let decision = evaluate(PolicyRules::complete(vec![deny]), "sftp-read /srv/a;b/key").await;
        assert!(matches!(decision, Decision::Deny { .. }), "{decision:?}");
    }

    /// Issue #2330: a path with a NUL character is refused for read and write,
    /// even when a rule would allow everything.
    #[tokio::test]
    async fn test_path_with_nul_is_refused() {
        for text in ["sftp-read /srv/a\0b", "sftp-write /srv/a\0b"] {
            let allow = rule(Pattern::Glob("**".to_string()), RuleAction::Allow);
            let decision = evaluate(PolicyRules::complete(vec![allow]), text).await;
            assert!(
                matches!(&decision, Decision::Deny { code, .. } if code == FILTER_FILE_PATH_NUL),
                "{text:?}: {decision:?}"
            );
        }
    }
}
