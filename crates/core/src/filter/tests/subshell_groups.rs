//! The commands inside a subshell or a `{ ...; }` group are evaluated like
//! any other command: a Deny rule and the hard blacklist apply to them. The
//! compound syntax itself keeps asking for a confirmation.

use super::*;

#[tokio::test]
async fn deny_rule_applies_inside_subshell_and_group() {
    let deny_docker = || {
        engine(vec![glob_rule(
            "deny-docker",
            "docker *",
            RuleAction::Deny,
            Scope::Global,
            0,
        )])
    };
    for command in [
        "(docker rm -f prod)",
        "( docker rm -f prod )",
        "{ docker rm -f prod; }",
        "(true; docker rm -f prod) > /dev/null",
        "(true\ndocker rm -f prod)",
        "((docker rm -f prod))",
        "ls; (cd /tmp && docker rm -f prod)",
    ] {
        let decision = deny_docker().evaluate(command, &ctx("srv", &[])).await;
        assert!(
            matches!(&decision, Decision::Deny { code, .. } if code == "FILTER_RULE_DENY"),
            "{command:?}: {decision:?}"
        );
    }

    // Without a Deny the compound syntax stays at Confirm, also when an
    // Allow rule matches the command inside.
    let allow_docker = engine(vec![glob_rule(
        "allow-docker",
        "docker *",
        RuleAction::Allow,
        Scope::Global,
        0,
    )]);
    let decision = allow_docker.evaluate("(docker ps)", &ctx("srv", &[])).await;
    assert!(matches!(decision, Decision::Confirm { .. }), "{decision:?}");

    let trace = engine(Vec::new())
        .evaluate_explained("(rm -rf /)", &ctx("srv", &[]))
        .await;
    assert!(matches!(trace.decision, Decision::Confirm { .. }));
    assert!(matches_hard_blacklist("(rm -rf /)").await);
}

/// Deeply nested subshells with a substitution in them, repeated up to the
/// length limit, take about as long as the same subshells without one: the
/// commands of each level are evaluated once, not once per text at every
/// level, which took time quadratic in the depth (about eight times as long
/// at this depth). Compared with the plain subshells measured in the same
/// run, so a loaded machine slows both.
#[tokio::test]
async fn nested_subshells_with_substitutions_are_evaluated_quickly() {
    let eng = engine(vec![
        glob_rule(
            "deny-docker",
            "docker *",
            RuleAction::Deny,
            Scope::Global,
            100,
        ),
        glob_rule("allow-ls", "ls *", RuleAction::Allow, Scope::Global, 10),
    ]);
    let mut elapsed = Vec::new();
    for inner in ["ls", "$(a)"] {
        let unit = format!("{}{inner}{}; ", "( ".repeat(31), " )".repeat(31));
        let cmd = unit.repeat(16_000 / unit.len());
        let started = std::time::Instant::now();
        let decision = eng.evaluate(&cmd, &ctx("srv1", &[])).await;
        elapsed.push(started.elapsed());
        assert_confirm(&decision);
    }
    eprintln!("nested subshells without / with substitution: {elapsed:?}");
    assert!(
        elapsed[1] < elapsed[0] * 4 + std::time::Duration::from_secs(1),
        "{elapsed:?}"
    );
}
