//! A `Deny` rule or the hard blacklist must not be weakened to `Confirm` by
//! a command the splitter rates as ambiguous or by one over the length
//! limit (Spec 0002, 4.4 and 4.7). Both are matched on naive fragments of
//! the text as well.

use super::*;

fn deny_docker() -> Rule {
    rule("deny-docker", "docker *", RuleAction::Deny, 0)
}

/// The commands of `commands` that are not `Deny` under `engine`.
async fn not_denied(
    engine: &FilterEngine<StaticPolicyStore>,
    commands: &[String],
) -> Vec<(String, Decision)> {
    let mut missed = Vec::new();
    for cmd in commands {
        let decision = engine.evaluate(cmd, &ctx()).await;
        if !matches!(decision, Decision::Deny { .. }) {
            missed.push((cmd.chars().take(80).collect(), decision));
        }
    }
    missed
}

/// `docker rm -f prod` behind something the splitter cannot analyse.
fn ambiguous() -> Vec<String> {
    [
        "echo \"<<\"; docker rm -f prod",
        "docker rm -f prod <<< y",
        "bash -c 'true'; docker rm -f prod",
        "ls\u{7}; docker rm -f prod",
        "python3 -c 'pass'; docker rm -f prod",
        "echo 'unclosed; docker rm -f prod",
    ]
    .map(String::from)
    .to_vec()
}

/// `docker rm -f prod` in a command over the default length limit.
fn over_limit() -> Vec<String> {
    let pad = "a".repeat(DEFAULT_MAX_COMMAND_LENGTH);
    vec![
        format!("docker rm -f prod #{pad}"),
        format!(
            "docker rm -f prod{}",
            " ".repeat(DEFAULT_MAX_COMMAND_LENGTH)
        ),
        format!("echo {pad}; docker rm -f prod"),
        format!("docker rm -f {pad}"),
    ]
}

#[tokio::test]
async fn sec01_deny_rule_survives_ambiguous_split() {
    for rules in [vec![deny_docker()], vec![allow_all(), deny_docker()]] {
        let missed = not_denied(&engine(rules), &ambiguous()).await;
        assert!(missed.is_empty(), "{missed:#?}");
    }
}

#[tokio::test]
async fn sec02_overlength_keeps_deny() {
    for rules in [vec![deny_docker()], vec![allow_all(), deny_docker()]] {
        let missed = not_denied(&engine(rules), &over_limit()).await;
        assert!(missed.is_empty(), "{missed:#?}");
    }
}

#[tokio::test]
async fn deny_rule_sees_fragments_behind_wrappers_quotes_and_brackets() {
    let pad = "a".repeat(DEFAULT_MAX_COMMAND_LENGTH);
    let mut commands: Vec<String> = [
        "ls\u{7}; sudo -u root docker rm -f prod",
        "ls\u{7}; sudo -D /tmp -u root docker rm -f prod",
        "ls\u{7}; env A=1 /usr/bin/docker rm -f prod",
        "ls\u{7}; do\\cker rm -f prod",
        "ls\u{7}; \"docker\" rm -f prod",
        "ls\u{7}; echo $(docker rm -f prod)",
        "ls\u{7}; echo `docker rm -f prod`",
        "ls\u{7}; { docker rm -f prod; }",
        "ls\u{7}; if true; then docker rm -f prod; fi",
        "ls\u{7}\ndocker rm -f prod",
        "cat <<EOF\ndocker rm -f prod\nEOF",
        "bash <<-EOF\n\tdocker rm -f prod\nEOF",
        "ls\u{7}; bash -c 'docker rm -f prod'",
        "ls\u{7}; sudo sh -c \"docker rm -f prod\"",
        "ls\u{7}; eval docker rm -f prod",
        "ls\u{7}; trap 'docker rm -f prod' EXIT",
        "ls\u{7}; alias x='docker rm -f prod'",
        "ls\u{7}; su root -c 'docker rm -f prod'",
        "ls\u{7}; find . | xargs sh -c 'docker rm -f prod'",
        "ls\u{7}; bash -lc \"docker rm -f prod\"",
        "ls\u{7}; bash -c \"X=\\\"1 2\\\" docker rm -f prod\"",
        "ls\u{7}; perl -e 'docker rm -f prod'",
        "ls\u{7}; watch -n 5 'docker rm -f prod'",
        "ls\u{7}; ssh host 'docker rm -f prod'",
        "ls\u{7}; bash<<<'docker rm -f prod'",
        "ls\u{7}; sudo -u \"a;b\" docker rm -f prod",
        "ls\u{7}; (docker rm -f prod)",
        "ls\u{7}; bash -c -- 'docker rm -f prod'",
        "ls\u{7}; sh -c -o pipefail +x 'docker rm -f prod'",
        "ls\u{7}; trap -- 'docker rm -f prod' EXIT",
        "ls\u{7}; eval -- 'docker rm -f prod'",
        "ls\u{7}; eval ' '\"docker rm -f prod\"",
        "ls\u{7}; bash -c ''\"docker rm -f prod\"",
        "ls\u{7}; bash -c \"d\"'ocker rm -f prod'",
        "ls\u{7}; watch 'docker rm -f prod'",
        "ls\u{7}; watch \"docker rm -f prod\"",
        "ls\u{7}; if (docker rm -f prod); then :; fi",
        "ls\u{7}; !(docker rm -f prod)",
        "ls\u{7}; f()(docker rm -f prod); f",
        "ls\u{7}; bash -c $'docker rm -f prod'",
        "ls\u{7}; bash <<<$'docker rm -f prod'",
        "ls\u{7}; $SHELL -c 'docker rm -f prod'",
        "ls\u{7}; \"$SHELL\" -c 'docker rm -f prod'",
        "ls\u{7}; $(which bash) -c 'docker rm -f prod'",
        "ls\u{7}; echo 'docker rm -f prod' | sh",
        "ls\u{7}; printf 'docker rm -f prod' | sudo bash",
        "ls\u{7}; bash <(echo 'docker rm -f prod')",
        "ls\u{7}; source <(echo 'docker rm -f prod')",
        "ls\u{7}; eval \"$(echo 'docker rm -f prod')\"",
        "ls\u{7}; echo 'docker rm -f prod' | at now",
        "ls\u{7}; python3 -c 'import os; os.system(\"docker rm -f prod\")'",
        "ls\u{7}; perl -le 'system \"docker rm -f prod\"'",
        "ls\u{7}; node -e 'execSync(\"docker rm -f prod\")'",
        "ls\u{7}; awk 'BEGIN{system(\"docker rm -f prod\")}'",
        "ls\u{7}; php -r 'system(\"docker rm -f prod\");'",
        "ls\u{7}; env -S'docker rm -f prod'",
        "ls\u{7}; env --split-string='docker rm -f prod'",
        "ls\u{7}; tmux new-session -d 'docker rm -f prod'",
        "ls\u{7}; parallel ::: 'docker rm -f prod'",
        "ls\u{7}; fish --command='docker rm -f prod'",
        "ls\u{7}; x=$(docker rm -f prod)",
        "ls\u{7}; cat <(docker rm -f prod)",
        "ls\u{7}; doc\\\nker rm -f prod",
        "ls\u{7}; docker$(true) rm -f prod",
        "ls\u{7}; docker`true` rm -f prod",
        "ls\u{7}; sudo eval docker rm -f prod",
        "ls\u{7}; command eval docker rm -f prod",
    ]
    .map(String::from)
    .to_vec();
    commands.push(format!("echo {pad} && sudo docker rm -f prod"));
    commands.push(format!("echo {pad} | xargs docker rm -f"));
    commands.push(format!("{} docker rm -f prod {pad}", "env ".repeat(20)));
    commands.push(format!("echo {pad}; bash -c 'docker rm -f prod'"));
    // Escaped quotes after code contexts stay linear to evaluate.
    for context in ["watch \"", "ssh h \"", "bash -c \""] {
        commands.push(format!(
            "{context}{}\"; docker rm -f prod",
            "\\\" ".repeat(DEFAULT_MAX_COMMAND_LENGTH * 4)
        ));
    }
    commands.push(format!("echo {pad}; doc\\\nker rm -f prod"));
    commands.push(format!("echo {pad}; docker$(true) rm -f prod"));
    commands.push(format!(
        "{} docker rm -f prod {pad}",
        (0..40).map(|i| format!("V{i}='a b' ")).collect::<String>()
    ));
    let missed = not_denied(&engine(vec![allow_all(), deny_docker()]), &commands).await;
    assert!(missed.is_empty(), "{missed:#?}");
}

#[tokio::test]
async fn hard_blacklist_is_reported_for_ambiguous_and_overlong_commands() {
    let eng = engine(vec![allow_all()]);
    let pad = "a".repeat(DEFAULT_MAX_COMMAND_LENGTH);
    for cmd in [
        "ls\u{7}; rm -rf /".to_string(),
        format!("rm -rf / #{pad}"),
        format!("echo {pad}; sudo shutdown now"),
    ] {
        let trace = eng.evaluate_explained(&cmd, &ctx()).await;
        assert!(
            matches!(trace.decision, Decision::Confirm { .. }),
            "{trace:?}"
        );
        assert!(trace.matched_hard_blacklist_entry.is_some(), "{trace:?}");
        assert!(trace.checks.iter().any(|c| c == "FILTER_HARD_BLACKLIST"));
    }
}

/// Without a matching `Deny` rule or blacklist entry nothing changes:
/// ambiguous and over-long commands stay `Confirm`, also under `Allow "*"`.
#[tokio::test]
async fn without_a_hit_ambiguous_and_overlong_commands_stay_confirm() {
    let pad = "a".repeat(DEFAULT_MAX_COMMAND_LENGTH);
    let commands = [
        "ls\u{7}; podman ps".to_string(),
        "cat <<EOF\nhello\nEOF".to_string(),
        "bash -c 'true'; echo docker rm".to_string(),
        format!("podman ps #{pad}"),
        format!("echo {pad}; ls -la"),
        format!("A={pad} B=1 ls -la"),
        // Many assignment-like words are not a wrapper chain.
        format!(
            "python3 <<EOF\nconfig = dict({})\nEOF",
            (0..30)
                .map(|i| format!("parameter_number_{i}={i}, "))
                .collect::<String>()
        ),
        // Quoted data and prose are not code.
        format!("echo {pad}; git log --grep='docker build'"),
        format!("curl -d '{{\"cmd\": \"docker rm\"}}' http://x #{pad}"),
        "cat <<EOF\nsee (docker docs) for details\nEOF".to_string(),
        "cat <<EOF > notes.md\nUse \"docker compose up\" to start\nEOF".to_string(),
        "grep -e 'docker ps' log.txt <<< x".to_string(),
        format!(
            "cat > .env <<EOF\n{}\nEOF",
            (0..40)
                .map(|i| format!("S{i}=value{i} "))
                .collect::<String>()
        ),
    ];
    for rules in [
        vec![allow_all(), deny_docker()],
        vec![deny_docker()],
        vec![],
    ] {
        let eng = engine(rules);
        for cmd in &commands {
            let d = eng.evaluate(cmd, &ctx()).await;
            assert!(
                matches!(d, Decision::Confirm { .. }),
                "{:?}: {d:?}",
                cmd.chars().take(60).collect::<String>()
            );
        }
    }
}

/// A `<<` inside quotes is text, not a here-doc: the command is split and
/// evaluated per segment like any other.
#[tokio::test]
async fn quoted_heredoc_operator_does_not_make_a_command_ambiguous() {
    let eng = engine(vec![allow_all(), deny_docker()]);
    for cmd in [
        "echo \"<<\"",
        "echo 'a << b'",
        "grep -F \"<<\" file",
        "echo \\<\\<",
    ] {
        let d = eng.evaluate(cmd, &ctx()).await;
        assert_eq!(d, Decision::AutoExec, "{cmd:?}");
    }
    for cmd in [
        "cat <<EOF\nx\nEOF",
        "cat \"$(cat <<EOF\nx\nEOF\n)\"",
        "echo `cat <<EOF\nx\nEOF\n`",
        "bash <<< 'ls'",
        "echo \"<<\" <<EOF\nx\nEOF",
    ] {
        let d = eng.evaluate(cmd, &ctx()).await;
        assert!(matches!(d, Decision::Confirm { .. }), "{cmd:?}: {d:?}");
    }
}

/// A wrapper chain longer than the resolution reads is `Deny` while a `Deny`
/// rule exists (the command behind it is unknown) and stays `Confirm`
/// otherwise. Evaluating it costs linear time, not quadratic.
#[tokio::test]
async fn overlong_wrapper_chain_is_denied_only_with_deny_rules() {
    let cmd = format!("{}docker rm -f prod", "sudo env ".repeat(30_000));
    let d = engine(vec![
        allow_all(),
        rule("deny-x", "x *", RuleAction::Deny, 0),
    ])
    .evaluate(&cmd, &ctx())
    .await;
    assert!(matches!(d, Decision::Deny { .. }), "{d:?}");
    let d = engine(vec![allow_all()]).evaluate(&cmd, &ctx()).await;
    assert!(
        matches!(d, Decision::Confirm { .. }),
        "{:?}: {d:?}",
        cmd.chars().take(60).collect::<String>()
    );
}
