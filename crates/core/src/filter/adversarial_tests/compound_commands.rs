//! A `Deny` rule and the hard blacklist apply to a command behind shell
//! reserved words, inside compound commands and function bodies, and after
//! leading redirections (Spec 0002, 4.9).

use super::*;

fn docker_rules() -> Vec<Rule> {
    vec![
        rule("allow-echo", "echo *", RuleAction::Allow, 10),
        rule("allow-ps", "docker ps", RuleAction::Allow, 10),
        rule("deny-rm", "docker rm *", RuleAction::Deny, 0),
    ]
}

async fn decide(rules: Vec<Rule>, cmd: &str) -> Decision {
    engine(rules).evaluate(cmd, &ctx()).await
}

#[tokio::test]
async fn test_compound_reserved_words_and_bodies_hit_deny_rule() {
    for cmd in [
        "! docker rm -f prod",
        "! ( docker rm -f prod )",
        "time ( docker rm -f prod )",
        "time -p docker rm -f prod",
        "if docker rm -f prod; then :; fi",
        "if true; then docker rm -f prod; fi",
        "if true; then :; else docker rm -f prod; fi",
        "if false; then :; elif docker rm -f prod; then :; fi",
        "if ( docker rm -f prod ); then :; fi",
        "while docker rm -f prod; do :; done",
        "while true; do docker rm -f prod; done",
        "until docker rm -f prod; do :; done",
        "until false; do docker rm -f prod; done",
        "case x in x) docker rm -f prod ;; esac",
        "case x in a) :;; b|x) docker rm -f prod ;; esac",
        "case x in (x) docker rm -f prod ;; esac",
        "coproc docker rm -f prod",
        "coproc NAME { docker rm -f prod; }",
        "f() { docker rm -f prod; }; f",
        "f(){ docker rm -f prod; }; f",
        "function f { docker rm -f prod; }",
        "function f() { docker rm -f prod; }",
        "f() ( docker rm -f prod )",
        "{ docker rm -f prod; }",
        "( docker rm -f prod )",
        "(docker rm -f prod)",
    ] {
        let decision = decide(docker_rules(), cmd).await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
}

#[tokio::test]
async fn test_compound_leading_redirections_hit_deny_rule() {
    for cmd in [
        ">/dev/null docker rm -f prod",
        "2>/dev/null docker rm -f prod",
        "2>&1 docker rm -f prod",
        "</dev/null docker rm -f prod",
        "2>>/tmp/x docker rm -f prod",
        "> /dev/null docker rm -f prod",
        "<>/dev/null docker rm -f prod",
        ">&2 docker rm -f prod",
        "<<<word docker rm -f prod",
        "{fd}>/dev/null docker rm -f prod",
        ">/dev/null 2>&1 </dev/null docker rm -f prod",
        "docker >/dev/null rm -f prod",
        "docker rm 2>/dev/null -f prod",
        "echo ok; >/dev/null docker rm -f prod",
    ] {
        let decision = decide(docker_rules(), cmd).await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
}

#[tokio::test]
async fn test_compound_bash_and_posix_reading_of_ampersand_redirect() {
    for cmd in [
        "echo hi &>/dev/null docker rm -f prod",
        "echo hi &>>/tmp/x docker rm -f prod",
        "echo hi &> /dev/null docker rm -f prod",
    ] {
        let decision = decide(docker_rules(), cmd).await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
    let decision = decide(docker_rules(), "echo hi &>/dev/null").await;
    assert_eq!(decision, Decision::AutoExec);
    // Quoted, `&>` is plain text: no second command.
    let decision = decide(docker_rules(), "echo '&>' docker rm").await;
    assert_eq!(decision, Decision::AutoExec);
}

#[tokio::test]
async fn test_compound_hard_blacklist_behind_syntax() {
    for cmd in [
        "coproc rm -rf /",
        "case x in x) rm -rf / ;; esac",
        ">/dev/null rm -rf /",
        "if true; then rm -rf /; fi",
        "f() { rm -rf /; }; f",
        "echo hi &>/dev/null rm -rf /",
    ] {
        let decision = decide(vec![allow_all()], cmd).await;
        let text = format!("{decision:?}");
        assert!(
            matches!(&decision, Decision::Confirm { .. }) && text.contains("FILTER_HARD_BLACKLIST"),
            "{cmd:?}: {decision:?}"
        );
    }
}

#[tokio::test]
async fn test_compound_controls_keep_their_verdicts() {
    assert_eq!(
        decide(docker_rules(), "docker ps").await,
        Decision::AutoExec
    );
    for cmd in ["2>/dev/null docker ps", "if true; then docker ps; fi"] {
        let decision = decide(docker_rules(), cmd).await;
        assert!(
            !matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
    for cmd in [
        "env docker rm -f prod",
        "nice docker rm -f prod",
        "sudo docker rm -f prod",
    ] {
        let decision = decide(docker_rules(), cmd).await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
}

/// Syntax the filter does not model is never `AutoExec`.
#[tokio::test]
async fn test_compound_unmodelled_syntax_is_never_autoexec() {
    for cmd in [
        "time -z docker ps",
        "for x in a; do docker ps; done",
        "select x in a; do docker ps; done",
        "if true; then docker ps; fi",
        "case x in x) docker ps ;; esac",
    ] {
        let decision = decide(docker_rules(), cmd).await;
        assert!(
            !matches!(decision, Decision::AutoExec),
            "{cmd:?}: {decision:?}"
        );
    }
}

#[tokio::test]
async fn test_compound_input_dup_and_clobber_redirections_hit_deny_rule() {
    for cmd in [
        "<&0 docker rm -f prod",
        "0<&3 docker rm -f prod",
        ">|/tmp/x docker rm -f prod",
        ">| /tmp/x docker rm -f prod",
        "docker <&0 rm -f prod",
        "docker >|x rm -f prod",
    ] {
        let decision = decide(docker_rules(), cmd).await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
}

#[tokio::test]
async fn test_compound_spaced_function_head_hits_deny_rule() {
    for cmd in [
        "f ( ) { docker rm -f prod; }",
        "f ( ) ( docker rm -f prod )",
        "function f ( ) { docker rm -f prod; }",
    ] {
        let decision = decide(docker_rules(), cmd).await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
}

/// The POSIX reading of `&>` starts a command of its own; a command no rule
/// allows needs a confirmation, as it does on dash.
#[tokio::test]
async fn test_compound_posix_reading_of_ampersand_redirect_keeps_confirm() {
    let rules = vec![rule("allow-echo", "echo *", RuleAction::Allow, 10)];
    let decision = decide(rules.clone(), "echo hi &>/dev/null unknown-tool").await;
    assert!(matches!(decision, Decision::Confirm { .. }), "{decision:?}");
    // The same command without a second command stays automatic.
    assert_eq!(
        decide(rules, "echo hi &>/dev/null").await,
        Decision::AutoExec
    );
}

/// A matching `Confirm` rule for a command behind syntax is kept.
#[tokio::test]
async fn test_compound_confirm_rule_behind_syntax_is_kept() {
    let rules = vec![
        allow_all(),
        rule("confirm-rm", "docker rm *", RuleAction::Confirm, 0),
    ];
    for cmd in [">/dev/null docker rm x", "echo a &>/dev/null docker rm x"] {
        let decision = decide(rules.clone(), cmd).await;
        assert!(
            matches!(&decision, Decision::Confirm { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
}

/// Padding the syntax or the number of commands past the bounds is denied: a
/// command in the unread part could be one a `Deny` rule or the hard
/// blacklist stops.
#[tokio::test]
async fn test_compound_overflow_is_denied() {
    let many_steps = format!("{}docker rm -f prod", "! ".repeat(100));
    // Distinct pieces, so every one is a form of its own and the bound on
    // the number of forms is reached.
    let many_forms: String = (0..12)
        .map(|i| format!("echo a{i} &>/dev/null "))
        .collect::<String>()
        + "docker rm -f prod";
    let padded_allowed = format!("{}echo hi", "! ".repeat(100));
    let padded_forms_allowed: String = (0..12)
        .map(|i| format!("echo a{i} &>/dev/null "))
        .collect::<String>()
        + "echo hi";
    for cmd in [
        &many_steps,
        &many_forms,
        &padded_allowed,
        &padded_forms_allowed,
    ] {
        let decision = decide(docker_rules(), cmd).await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
    let decision = decide(vec![allow_all()], &format!("{}rm -rf /", "! ".repeat(100))).await;
    assert!(matches!(decision, Decision::Deny { .. }), "{decision:?}");
}

/// Bash reads `&>file` as one operator, so the command after it is the same
/// command with its arguments behind the redirection.
#[tokio::test]
async fn test_compound_ampersand_redirect_between_arguments_hits_deny_rule() {
    for cmd in [
        "docker &>/dev/null rm -f prod",
        "docker rm &>/dev/null -f prod",
        "docker rm &> /dev/null -f prod",
    ] {
        let decision = decide(docker_rules(), cmd).await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
}

/// A redirection operator without a blank in front of it is read like one
/// with a blank.
#[tokio::test]
async fn test_compound_attached_redirection_operator_hits_deny_rule() {
    for cmd in [
        "docker rm>/tmp/x -f prod",
        "docker rm>>/tmp/x -f prod",
        "docker>/tmp/x rm -f prod",
        "docker rm -f>/tmp/x prod",
        "docker rm 2>/dev/null -f prod",
        "docker rm -f prod>/tmp/x",
        "! docker>/tmp/x rm -f prod",
        "if docker>/tmp/x rm -f prod; then :; fi",
        "echo a>/tmp/x; docker rm>/tmp/x -f prod",
    ] {
        let decision = decide(docker_rules(), cmd).await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
}

/// A command with command substitutions nested many levels deep (each behind
/// a reserved word) is split in time that grows with its length, not with
/// two to the power of it.
#[test]
fn test_compound_nested_substitutions_are_split_in_linear_work() {
    let levels = 18;
    let mut command = String::from("echo hi");
    for _ in 0..levels {
        command = format!("! echo $({command})");
    }
    let segments = crate::filter::segment_command(&command);
    assert!(
        segments.len() <= levels * 8,
        "{} segments for {levels} levels",
        segments.len()
    );
}

#[tokio::test]
async fn test_compound_pipe_ampersand_and_dup_with_word() {
    for cmd in [
        "echo hi |& docker rm -f prod",
        "echo hi |&docker rm -f prod",
        ">&out docker rm -f prod",
        "docker >&out rm -f prod",
        "2>&out docker rm -f prod",
    ] {
        let decision = decide(docker_rules(), cmd).await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
}

/// Bash reads `&>file` as one operator, with a real file as target and glued
/// to the word before it as well; the segmenter ends the segment at the `&`
/// there. The command as bash reads it (the redirection taken out) is not
/// evaluated: such text asks for confirmation (the redirection is a write),
/// never `AutoExec`, also with an allow-all rule, and the hard blacklist and
/// the rules still see what the POSIX reading finds.
#[tokio::test]
async fn test_compound_ampersand_redirect_with_real_target_needs_confirmation() {
    let mut rules = docker_rules();
    rules.push(allow_all());
    for cmd in [
        "docker &>/tmp/x rm -f prod",
        "docker &>>/tmp/x rm -f prod",
        "docker rm &>/tmp/x -f prod",
        "docker rm &> /tmp/x -f prod",
        "docker rm &>\"/tmp/x y\" -f prod",
        "docker&>/tmp/x rm -f prod",
        "docker&>>/tmp/x rm -f prod",
        "docker rm&>/tmp/x -f prod",
        "docker rm&>/dev/null -f prod",
        "docker&>/dev/null rm -f prod",
        "if true; then docker rm&>/tmp/x -f prod; fi",
        "echo $(docker&>/tmp/x rm -f prod)",
        "rm &>/tmp/x -rf /",
        "rm&>/tmp/x -rf /",
        "rm&>/dev/null -rf /",
        "rm -rf&>/tmp/x /",
    ] {
        let decision = decide(rules.clone(), cmd).await;
        assert!(
            matches!(decision, Decision::Confirm { .. } | Decision::Deny { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
    // Controls: without a second command nothing changes, and a quoted `&>`
    // is text.
    for cmd in ["docker ps", "echo hi &>/dev/null", "echo '&>' docker rm"] {
        assert_eq!(
            decide(docker_rules(), cmd).await,
            Decision::AutoExec,
            "{cmd:?}"
        );
    }
    assert!(matches!(
        decide(docker_rules(), "echo hi &>/tmp/x").await,
        Decision::Confirm { .. }
    ));
}

/// A `(` or `{` inside a `${…}` is text: it must not hide the redirection
/// operators after it from the spacer.
#[tokio::test]
async fn test_compound_attached_operator_after_parameter_expansion_with_bracket() {
    for cmd in [
        "X=${a:-(} docker rm>/tmp/x -f prod",
        "X=${a:-{} docker rm>/tmp/x -f prod",
        "X=${a:-\"(\"} docker rm>/tmp/x -f prod",
        "X=${a:-(}${b:-{} docker>/tmp/x rm -f prod",
    ] {
        let decision = decide(docker_rules(), cmd).await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
}

/// Nested command substitutions, each behind syntax that is read as a command
/// of its own, are evaluated in time that grows with their number, not with
/// two to the power of it. (A regression takes hours here, so the limit is
/// generous.)
#[tokio::test]
async fn test_compound_nested_substitutions_are_evaluated_in_linear_work() {
    let levels = 18;
    for (name, wrap) in [
        ("reserved word", "! echo $(INNER)"),
        ("group", "( echo $(INNER) )"),
        ("redirection", ">/dev/null echo $(INNER)"),
        ("function", "f() { echo $(INNER); }"),
        ("case body", "case x in x) echo $(INNER) ;; esac"),
    ] {
        let mut command = String::from("echo hi");
        for _ in 0..levels {
            command = wrap.replace("INNER", &command);
        }
        let started = std::time::Instant::now();
        let decision = decide(vec![allow_all()], &command).await;
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(60),
            "{name}: {elapsed:?} for {levels} levels ({decision:?})"
        );
    }
}

/// Over `ANALYSIS_MAX_BYTES` the commands behind shell syntax are not read:
/// the text needs confirmation (never `AutoExec`, also with an allow-all
/// rule), and the same text just below the limit is read.
#[tokio::test]
async fn test_compound_text_over_the_analysis_limit_needs_confirmation() {
    let limit = crate::filter::compound::ANALYSIS_MAX_BYTES;
    let padded = |hidden: &str, len: usize| {
        let head = format!("{hidden}; echo ");
        format!("{head}{}", "a".repeat(len - head.len()))
    };
    let mut rules = docker_rules();
    rules.push(allow_all());

    let below = padded("! docker rm -f prod", limit);
    assert!(matches!(
        decide(rules.clone(), &below).await,
        Decision::Deny { .. }
    ));

    let above = padded("! docker rm -f prod", limit + 1);
    let decision = decide(rules.clone(), &above).await;
    assert!(matches!(decision, Decision::Confirm { .. }), "{decision:?}");
}

/// Between `ANALYSIS_MAX_BYTES` and the length limit a command is evaluated
/// as in 0.8.0 (without the commands behind shell syntax): every `Deny` and
/// blacklist verdict that 0.8.0 gives at about 3 KB is kept, and what the
/// evaluation does not see is at least `Confirm`.
#[tokio::test]
async fn test_compound_text_between_the_limits_keeps_the_verdicts_of_0_8_0() {
    let padded = |hidden: &str, len: usize| {
        let head = format!("{hidden}; echo ");
        format!("{head}{}", "a".repeat(len - head.len()))
    };
    let mut rules = docker_rules();
    rules.push(allow_all());
    for len in [3000, crate::filter::engine::DEFAULT_MAX_COMMAND_LENGTH] {
        for hidden in [
            "docker rm -f prod",
            "bash -c 'docker rm -f prod'",
            "sh -c \"docker rm -f prod\"",
            "watch docker rm -f prod",
            "bash <<< 'docker rm -f prod'",
            "trap 'docker rm -f prod' EXIT",
            "echo $(docker rm -f prod)",
            "echo `docker rm -f prod`",
            "( docker rm -f prod )",
            "{ docker rm -f prod; }",
            "echo $(bash -c 'docker rm -f prod')",
        ] {
            let command = padded(hidden, len);
            let decision = decide(rules.clone(), &command).await;
            assert!(
                matches!(decision, Decision::Deny { .. }),
                "{len} bytes, {hidden:?}: {decision:?}"
            );
        }
        for hidden in ["rm -rf /", "bash -c 'rm -rf /'", "echo $(rm -rf /)"] {
            let command = padded(hidden, len);
            let trace = engine(rules.clone())
                .evaluate_explained(&command, &ctx())
                .await;
            assert!(
                trace.matched_hard_blacklist_entry.is_some()
                    || trace.sub_command_traces.iter().any(|t| {
                        t.matched_hard_blacklist_entry.is_some()
                            || t.sub_command_traces
                                .iter()
                                .any(|t| t.matched_hard_blacklist_entry.is_some())
                    }),
                "{len} bytes, {hidden:?}: {trace:?}"
            );
            assert!(!matches!(trace.decision, Decision::AutoExec));
        }
        // Behind syntax the evaluation does not read: never `AutoExec`.
        let command = padded("! docker ps", len);
        let decision = decide(rules.clone(), &command).await;
        assert!(matches!(decision, Decision::Confirm { .. }), "{decision:?}");
    }
}
