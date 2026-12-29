//! AI file actions (Spec 0020, section 4): the pseudo command `sftp-read
//! <path>` / `sftp-write <path>` is evaluated like a command, and `Deny` and
//! `Confirm` rules additionally see it as one unsplit string, the way SFTP
//! opens the path (ADR 0188). Also the pieces both evaluations share.

use super::*;

impl<S: PolicyStore> FilterEngine<S> {
    /// [`FilterEngine::evaluate_explained`] for the pseudo command of a file
    /// action. The command evaluation splits the text into words and segments,
    /// which a path with whitespace runs or operator characters does not
    /// survive; a `Deny` or `Confirm` rule that matches the unsplit text
    /// therefore applies too. `Allow` rules are not matched that way, so this
    /// verdict is never weaker than the command evaluation's.
    pub async fn evaluate_file_action_explained(
        &self,
        pseudo_command: &str,
        ctx: &EvalContext,
    ) -> EvaluationTrace {
        let trace = self
            .evaluate_explained_inner(pseudo_command, ctx, &[], true)
            .await;
        log_decision(pseudo_command, &trace);
        trace
    }
}

/// Raises `trace` to what a `Deny` or `Confirm` rule says about `text` as a
/// whole. Never lowers the decision.
pub(super) fn apply_unsplit_rules(trace: &mut EvaluationTrace, rules: &[Rule], text: &str) {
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

/// The rules with `action` in the order in which they are tried.
pub(super) fn bucket<'a>(rules: &'a [Rule], action: &RuleAction) -> Vec<&'a Rule> {
    let mut bucket: Vec<&Rule> = rules.iter().filter(|r| r.action == *action).collect();
    bucket.sort_by(|a, b| {
        a.origin
            .cmp(&b.origin)
            .then_with(|| scope_rank(&b.scope).cmp(&scope_rank(&a.scope)))
            .then_with(|| b.priority.cmp(&a.priority))
    });
    bucket
}

/// The decision of a matching rule.
pub(super) fn rule_decision(rule: &Rule) -> Decision {
    match rule.action {
        RuleAction::Deny => Decision::Deny {
            reason: format!("Regel '{}' (Deny)", rule.id),
            code: FILTER_RULE_DENY.to_string(),
        },
        RuleAction::Confirm => Decision::Confirm {
            reason: format!("Regel '{}' (Confirm)", rule.id),
            code: FILTER_RULE_CONFIRM.to_string(),
        },
        RuleAction::Allow => Decision::AutoExec,
    }
}

/// The log lines of one evaluation.
pub(super) fn log_decision(command: &str, trace: &EvaluationTrace) {
    // Spec 0094, A1.1: `command` stand hier bis dahin **roh** auf `info`
    // — die schwerste der von BL-0029 gemeldeten Stellen, denn diese
    // Zeile entsteht für jedes Kommando, das überhaupt ausgewertet wird
    // (auch für abgelehnte und für die aus der „Testen"-Ansicht). Statt
    // des Textes nur noch seine Länge.
    //
    // `decision`/`matched_rule`/`matched_hard_blacklist_entry` bleiben:
    // A1.1 nennt sie ausdrücklich, und keines der drei trägt
    // Kommandotext. Nachgesehen statt angenommen — jede `reason`, die
    // `evaluate_explained_inner` erzeugt, ist entweder ein fester Text,
    // enthält das Längenlimit (`self.max_command_length`) oder eine
    // `RuleId`; `matched_rule` ist eine `RuleId`, nicht die `Rule` samt
    // `pattern`; `matched_hard_blacklist_entry` ist der Anzeigetext
    // eines eingebauten Musters. `sub_command_traces` wird bewusst
    // weiterhin nicht geloggt.
    //
    // Nur die Gesamtlänge in Bytes, nicht je Teilkommando oder je
    // Wort: eine Längenreihe verrät die Struktur des Kommandos und damit
    // mittelbar seinen Inhalt. Bytes wie in der Längenprüfung von
    // `evaluate_explained_inner` (Issue #110), damit beide Zahlen
    // dieselbe Einheit haben.
    tracing::info!(
        command_len = command.len(),
        decision = ?trace.decision,
        matched_rule = ?trace.matched_rule,
        matched_hard_blacklist_entry = ?trace.matched_hard_blacklist_entry,
        segments = %segment_summary(trace),
        "filter engine decision",
    );
    // Spec 0094, A2: Inhalt auf `debug` und durch den Redactor. `debug` ist ohne `RUST_LOG` aus (A3).
    //
    // Die Redaction läuft nur, wenn diese Zeile tatsächlich
    // aufgezeichnet wird: `tracing`s Ereignis-Makros werten ihre
    // Feldausdrücke erst innerhalb des `if enabled`-Zweigs aus, den sie
    // selbst erzeugen. Der `redact_text`-Aufruf kostet im Standardfall
    // (kein `debug`) also nichts — genau das verlangt A2.
    tracing::debug!(
        command = %default_log_redactor().redact_text(command),
        "filter engine decision (command text)",
    );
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
}
