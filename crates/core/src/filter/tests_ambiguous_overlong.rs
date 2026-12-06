//! A Deny rule and the hard blacklist keep applying when the parser gives up:
//! for text it rates as ambiguous and for text over the length limit. Both
//! cases stay at least `Confirm` as before; only a Deny can make them
//! stricter.

use async_trait::async_trait;

use super::parser::{self, ParseResult};
use super::*;

struct Rules(Vec<Rule>);

#[async_trait]
impl PolicyStore for Rules {
    async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
        PolicyRules::complete(self.0.clone())
    }
}

fn rule(id: &str, glob: &str, action: RuleAction) -> Rule {
    Rule {
        id: RuleId(id.to_string()),
        pattern: Pattern::Glob(glob.to_string()),
        action,
        scope: Scope::Global,
        priority: 0,
        origin: RuleOrigin::User,
    }
}

fn ctx() -> EvalContext {
    EvalContext {
        server_id: ServerId::new(),
        tags: Vec::new(),
    }
}

async fn trace(rules: Vec<Rule>, command: &str) -> EvaluationTrace {
    FilterEngine::new(Rules(rules))
        .evaluate_explained(command, &ctx())
        .await
}

fn assert_confirm_with_code(trace: &EvaluationTrace, expected: &str, command: &str) {
    assert!(
        matches!(&trace.decision, Decision::Confirm { code, .. } if code == expected),
        "{command:?}: expected Confirm/{expected}, got {:?}",
        trace.decision
    );
}

const AMBIGUOUS_COMMANDS: [&str; 5] = [
    "echo \"<<\"; docker rm -f prod",
    "docker rm -f prod <<< y",
    "bash -c 'true'; docker rm -f prod",
    "ls\u{7}; docker rm -f prod",
    "python3 -c 'pass'; docker rm -f prod",
];

#[tokio::test]
async fn deny_rule_applies_to_ambiguous_split() {
    for command in AMBIGUOUS_COMMANDS {
        assert!(
            matches!(
                parser::split_command(command),
                ParseResult::Ambiguous { .. }
            ),
            "precondition: {command:?} is ambiguous"
        );
        let deny = trace(
            vec![rule("deny-docker", "docker *", RuleAction::Deny)],
            command,
        )
        .await;
        assert!(
            matches!(&deny.decision, Decision::Deny { code, .. } if code == "FILTER_RULE_DENY"),
            "{command:?}: {:?}",
            deny.decision
        );
        assert_eq!(
            deny.matched_rule,
            Some(RuleId("deny-docker".to_string())),
            "{command:?}"
        );

        // Without a matching Deny rule the result stays the ambiguous
        // Confirm, also when an Allow rule matches a fragment.
        for rules in [
            Vec::new(),
            vec![rule("allow-docker", "docker *", RuleAction::Allow)],
            vec![rule("deny-kubectl", "kubectl *", RuleAction::Deny)],
        ] {
            let confirm = trace(rules, command).await;
            assert_confirm_with_code(&confirm, "FILTER_PARSE_AMBIGUOUS", command);
        }
    }

    // The fragments are evaluated like segments: embedded code and
    // substitutions in them count, also when the ambiguous text is itself
    // embedded.
    for command in [
        "ls\u{7}; bash -c 'docker rm -f prod'",
        "ls\u{7}; echo $(docker rm -f prod)",
        "bash -c 'ls\u{7}; docker rm -f prod'",
        "echo $(bash -c 'true'; docker rm -f prod)",
    ] {
        let deny = trace(
            vec![rule("deny-docker", "docker *", RuleAction::Deny)],
            command,
        )
        .await;
        assert!(
            matches!(deny.decision, Decision::Deny { .. }),
            "{command:?}: {:?}",
            deny.decision
        );
    }

    // The hard blacklist sees the fragments too (the decision stays the
    // ambiguous Confirm, but the entry is reported and found by
    // `matches_hard_blacklist`).
    for command in ["ls\u{7}; rm -rf /", "echo \"<<\"; rm -rf /"] {
        let hit = trace(Vec::new(), command).await;
        assert_confirm_with_code(&hit, "FILTER_PARSE_AMBIGUOUS", command);
        assert!(
            hit.matched_hard_blacklist_entry.is_some(),
            "{command:?}: {hit:?}"
        );
        assert!(hit.checks.iter().any(|c| c == "FILTER_HARD_BLACKLIST"));
        assert!(matches_hard_blacklist(command).await, "{command:?}");
    }
    let clean = trace(Vec::new(), "ls\u{7}; echo hi").await;
    assert!(clean.matched_hard_blacklist_entry.is_none());
    assert!(!matches_hard_blacklist("ls\u{7}; echo hi").await);
}

#[tokio::test]
async fn deny_rule_applies_to_overlong_command() {
    let padding = "a".repeat(DEFAULT_MAX_COMMAND_LENGTH + 4);
    let spaces = " ".repeat(DEFAULT_MAX_COMMAND_LENGTH + 4);
    let deny_docker = || vec![rule("deny-docker", "docker *", RuleAction::Deny)];
    for command in [
        format!("docker rm -f prod #{padding}"),
        format!("docker rm -f prod{spaces}"),
        format!("{spaces}docker rm -f prod"),
        format!("env docker rm -f prod #{padding}"),
        format!("echo {padding}; sudo docker rm -f prod"),
    ] {
        assert!(exceeds_command_length_limit(
            &command,
            DEFAULT_MAX_COMMAND_LENGTH
        ));
        let deny = trace(deny_docker(), &command).await;
        assert!(
            matches!(&deny.decision, Decision::Deny { code, .. } if code == "FILTER_RULE_DENY"),
            "{:?}",
            deny.decision
        );
        assert_eq!(deny.matched_rule, Some(RuleId("deny-docker".to_string())));

        // Without a matching Deny rule: the length-limit Confirm as before,
        // never AutoExec, also with a matching Allow rule.
        for rules in [
            Vec::new(),
            vec![rule("allow-docker", "docker *", RuleAction::Allow)],
            vec![rule("deny-kubectl", "kubectl *", RuleAction::Deny)],
        ] {
            let confirm = trace(rules, &command).await;
            assert_confirm_with_code(&confirm, "FILTER_COMMAND_TOO_LONG", "over-long");
        }
    }

    // The hard blacklist is reported, the decision stays the length-limit
    // Confirm.
    let blacklisted = format!("rm -rf / #{padding}");
    let hit = trace(Vec::new(), &blacklisted).await;
    assert_confirm_with_code(&hit, "FILTER_COMMAND_TOO_LONG", "rm -rf / #...");
    assert!(hit.matched_hard_blacklist_entry.is_some(), "{hit:?}");
    let clean = trace(deny_docker(), &format!("echo hi #{padding}")).await;
    assert_confirm_with_code(&clean, "FILTER_COMMAND_TOO_LONG", "echo hi #...");
    assert!(clean.matched_hard_blacklist_entry.is_none());
}

/// The risk classifier rates the naive fragments of an over-long command
/// instead of giving up with "no risk".
#[test]
fn risk_rating_of_overlong_command_uses_its_fragments() {
    use crate::risk::{RiskLevel, RuleBasedRiskClassifier};

    let padding = "a".repeat(DEFAULT_MAX_COMMAND_LENGTH + 4);
    for command in [
        format!("shutdown -h now #{padding}"),
        format!("echo {padding}; sudo shutdown -h now"),
    ] {
        assert_eq!(
            RuleBasedRiskClassifier.classify(&command).server_risk,
            RiskLevel::Red
        );
    }
    let harmless = RuleBasedRiskClassifier.classify(&format!("echo {padding}"));
    assert_eq!(
        (harmless.server_risk, harmless.data_risk),
        (RiskLevel::None, RiskLevel::None)
    );
}

/// A line continuation joins two lines before the text is split, as the
/// shell does outside single quotes.
#[tokio::test]
async fn deny_rule_applies_to_line_continuation_in_ambiguous_text() {
    let padding = "a".repeat(DEFAULT_MAX_COMMAND_LENGTH + 4);
    for command in [
        "dock\\\ner rm -f prod".to_string(),
        "ls\u{7}; dock\\\ner rm -f prod".to_string(),
        "ls\u{7}; docker \"a\\\nb\" rm".to_string(),
        format!("dock\\\ner rm -f prod #{padding}"),
    ] {
        let deny = trace(
            vec![rule("deny-docker", "docker *", RuleAction::Deny)],
            &command,
        )
        .await;
        assert!(
            matches!(deny.decision, Decision::Deny { .. }),
            "{command:?}: {:?}",
            deny.decision
        );
    }
    // Inside single quotes the shell keeps backslash and newline.
    let quoted = trace(
        vec![rule("deny-docker", "docker *", RuleAction::Deny)],
        "ls\u{7}; echo 'dock\\\ner rm -f prod'",
    )
    .await;
    assert_confirm_with_code(&quoted, "FILTER_PARSE_AMBIGUOUS", "single-quoted");
}

/// Command substitutions in the arguments of an ambiguous call are evaluated
/// like those of any segment.
#[tokio::test]
async fn deny_rule_applies_to_substitution_in_ambiguous_call() {
    for command in [
        "bash -c 'true' \"$(docker rm -f prod)\"",
        "bash -c 'true' `docker rm -f prod`",
        "bash -c 'true' <(docker rm -f prod)",
        "bash <<< 'true' $(docker rm -f prod)",
    ] {
        let deny = trace(
            vec![rule("deny-docker", "docker *", RuleAction::Deny)],
            command,
        )
        .await;
        assert!(
            matches!(deny.decision, Decision::Deny { .. }),
            "{command:?}: {:?}",
            deny.decision
        );
        let confirm = trace(Vec::new(), command).await;
        assert!(
            matches!(confirm.decision, Decision::Confirm { .. }),
            "{command:?}: {:?}",
            confirm.decision
        );
    }
}

/// A separator inside quotes does not cut a word for the Deny rules: the
/// ambiguous text is also split the way the shell reads it, without the
/// characters that made it ambiguous.
#[tokio::test]
async fn deny_rule_applies_to_quoted_separator_in_ambiguous_text() {
    for command in [
        "FOO=\"a;b\" docker rm -f prod <<< y",
        "sudo -p \"x;y\" docker rm -f prod <<< y",
        "echo \"<<\"; FOO=\"a|b\" docker rm -f prod",
        "ls\u{7}; sudo -p 'a&b' docker rm -f prod",
        "FOO=\"a;b\" echo $(docker rm -f prod) <<< y",
        "FOO=\"a;b\"x\u{a0}y docker rm -f prod <<< y",
    ] {
        assert!(
            matches!(
                parser::split_command(command),
                ParseResult::Ambiguous { .. }
            ),
            "precondition: {command:?} is ambiguous"
        );
        let deny = trace(
            vec![rule("deny-docker", "docker *", RuleAction::Deny)],
            command,
        )
        .await;
        assert!(
            matches!(deny.decision, Decision::Deny { .. }),
            "{command:?}: {:?}",
            deny.decision
        );
        for rules in [
            Vec::new(),
            vec![rule("allow-docker", "docker *", RuleAction::Allow)],
        ] {
            let confirm = trace(rules, command).await;
            assert_confirm_with_code(&confirm, "FILTER_PARSE_AMBIGUOUS", command);
        }
    }
    let command = "sudo -p \"x;y\" rm -rf / <<< y";
    let hit = trace(Vec::new(), command).await;
    assert_confirm_with_code(&hit, "FILTER_PARSE_AMBIGUOUS", command);
    assert!(hit.matched_hard_blacklist_entry.is_some(), "{hit:?}");
    assert!(matches_hard_blacklist(command).await);
}

/// Over the length limit, the command in front of trailing blanks or a
/// trailing comment is evaluated in full, and the substitutions, subshells
/// and embedded code of the pieces are matched as well. The result stays at
/// least the length-limit `Confirm`.
#[tokio::test]
async fn deny_rule_applies_to_overlong_command_with_embedded_commands() {
    let spaces = " ".repeat(DEFAULT_MAX_COMMAND_LENGTH + 4);
    let padding = "a".repeat(DEFAULT_MAX_COMMAND_LENGTH + 4);
    let mut commands = Vec::new();
    for denied in [
        "echo $(docker rm -f prod)",
        "echo `docker rm -f prod`",
        "bash -c 'docker rm -f prod'",
        "(docker rm -f prod)",
        "sudo -p \"a;b\" docker rm -f prod",
    ] {
        commands.push(format!("{denied}{spaces}"));
        commands.push(format!("{denied}\n{spaces}# {padding}\n{spaces}"));
        commands.push(format!("{denied}{spaces}x"));
    }
    for command in &commands {
        assert!(exceeds_command_length_limit(
            command,
            DEFAULT_MAX_COMMAND_LENGTH
        ));
        let deny = trace(
            vec![rule("deny-docker", "docker *", RuleAction::Deny)],
            command,
        )
        .await;
        assert!(
            matches!(deny.decision, Decision::Deny { .. }),
            "{:?}: {:?}",
            &command[..40],
            deny.decision
        );
        for rules in [
            Vec::new(),
            vec![rule("allow-docker", "docker *", RuleAction::Allow)],
        ] {
            let confirm = trace(rules, command).await;
            assert_confirm_with_code(&confirm, "FILTER_COMMAND_TOO_LONG", &command[..40]);
        }
    }
    let hit = trace(Vec::new(), &format!("echo $(rm -rf /){spaces}x")).await;
    assert_confirm_with_code(&hit, "FILTER_COMMAND_TOO_LONG", "echo $(rm -rf /)...");
    assert!(hit.matched_hard_blacklist_entry.is_some(), "{hit:?}");
}

/// Code in over-long text whose quote, substitution or bracket only closes
/// past the limit still runs: a command at its start is matched as well.
#[tokio::test]
async fn deny_rule_applies_to_overlong_code_closed_past_the_limit() {
    use crate::risk::{RiskLevel, RuleBasedRiskClassifier};

    let filler = "ls; ".repeat(DEFAULT_MAX_COMMAND_LENGTH / 4 + 1);
    for command in [
        format!("bash -c 'docker rm -f prod; {filler}'"),
        format!("echo \"$(docker rm -f prod; {filler})\""),
        format!("echo `docker rm -f prod; {filler}`"),
        format!("( docker rm -f prod; {filler})"),
    ] {
        assert!(command.len() > DEFAULT_MAX_COMMAND_LENGTH);
        let hit = trace(vec![rule("d", "docker *", RuleAction::Deny)], &command).await;
        assert!(
            matches!(hit.decision, Decision::Deny { .. }),
            "{:?}: {:?}",
            &command[..30],
            hit.decision
        );
    }

    let blacklisted = format!("bash -c 'rm -rf /; {filler}'");
    let hit = trace(Vec::new(), &blacklisted).await;
    assert_confirm_with_code(&hit, "FILTER_COMMAND_TOO_LONG", &blacklisted[..30]);
    assert!(hit.matched_hard_blacklist_entry.is_some());
    assert_eq!(
        RuleBasedRiskClassifier.classify(&blacklisted).server_risk,
        RiskLevel::Red
    );

    let harmless = format!("bash -c 'ls; {filler}'");
    let hit = trace(vec![rule("d", "docker *", RuleAction::Deny)], &harmless).await;
    assert_confirm_with_code(&hit, "FILTER_COMMAND_TOO_LONG", &harmless[..30]);
}

/// The shell runs the command substitutions of text the parser does not
/// split; the risk rating looks into them as the filter engine does.
#[test]
fn risk_rating_of_ambiguous_text_includes_its_substitutions() {
    use crate::risk::{RiskLevel, RuleBasedRiskClassifier};

    for command in [
        "x=<<<$(exec chmod -R 777 /)",
        "x=<<<$(chmod -R 777 /)",
        "x=<<<`chmod -R 777 /`",
    ] {
        assert!(matches!(
            parser::split_command(command),
            ParseResult::Ambiguous { .. }
        ));
        assert_eq!(
            RuleBasedRiskClassifier.classify(command).server_risk,
            RiskLevel::Red,
            "{command:?}"
        );
    }
}
