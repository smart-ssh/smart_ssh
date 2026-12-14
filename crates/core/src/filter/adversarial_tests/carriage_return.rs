//! Carriage returns. The shell reads a `\r` as part of a word, not as a line
//! break, while a display may show it as one. A command with a `\r` is at
//! least `Confirm`, and `Deny` rules and the hard blacklist apply both to the
//! text split at the `\r` and to the shell's reading.

use super::*;
use crate::filter::engine::FILTER_PARSE_AMBIGUOUS;

fn deny(id: &str, glob: &str) -> Rule {
    rule(id, glob, RuleAction::Deny, 0)
}

fn allow(id: &str, glob: &str) -> Rule {
    rule(id, glob, RuleAction::Allow, 0)
}

async fn decision(rules: Vec<Rule>, cmd: &str) -> Decision {
    engine(rules).evaluate(cmd, &ctx()).await
}

/// The deny rule matches the command only as the shell reads it.
#[tokio::test]
async fn test_adv_carriage_return_deny_applies_to_the_shell_reading() {
    let find_rules = || {
        vec![
            allow("find", "find *"),
            allow("echo", "echo *"),
            deny("find-delete", "find *-delete*"),
            deny("rm", "rm *"),
        ]
    };
    let sudo_rules = || {
        vec![
            allow("sudo", "sudo *"),
            allow("echo", "echo *"),
            deny("docker-rm", "docker rm *"),
            deny("systemctl-stop", "systemctl stop *"),
            deny("truncate", "truncate *"),
        ]
    };
    let cases: [(Vec<Rule>, &str); 10] = [
        (find_rules(), "find /srv/data -name a\recho -o -delete"),
        (sudo_rules(), "sudo X=1\recho docker rm -f prod"),
        (sudo_rules(), "sudo X=1\recho systemctl stop nginx"),
        (sudo_rules(), "sudo X=1\recho truncate -s0 /var/lib/app/db"),
        (sudo_rules(), "sudo X=1\x0becho docker rm -f prod"),
        (sudo_rules(), "echo $(X=1\recho docker rm -f prod)"),
        (sudo_rules(), "(X=1\recho docker rm -f prod)"),
        (sudo_rules(), "{ X=1\recho docker rm -f prod; }"),
        (
            find_rules(),
            "find /srv -name a\recho -o -exec rm -rf /srv ';'",
        ),
        (sudo_rules(), "X=1\recho docker rm -f prod\necho 'x"),
    ];
    for (rules, cmd) in cases {
        let decision = decision(rules, cmd).await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: expected Deny, got {decision:?}"
        );
    }
}

/// The hard blacklist applies to the shell's reading as well.
#[tokio::test]
async fn test_adv_carriage_return_hard_blacklist() {
    for cmd in ["env X=1\recho rm -rf /", "sudo X=1\recho rm -rf /"] {
        assert_never_autoexec(cmd).await;
        let trace = engine(vec![allow_all()])
            .evaluate_explained(cmd, &ctx())
            .await;
        assert!(trace_has_blacklist_entry(&trace), "{cmd:?}: {trace:?}");
    }
}

/// Without a matching deny rule a command with a `\r` anywhere is
/// `Confirm`, never `AutoExec`, also in `\r\n` and inside quotes.
#[tokio::test]
async fn test_adv_carriage_return_is_at_least_confirm() {
    for cmd in [
        "ls -la\recho hi",
        "ls -la\r\necho hi",
        "sudo X=1\r\necho docker rm -f prod",
        "ls -la\r",
        "echo 'a\rb'",
        "echo \"a\rb\"",
    ] {
        assert_never_autoexec(cmd).await;
        let decision = decision(vec![allow_all()], cmd).await;
        assert!(
            matches!(&decision, Decision::Confirm { code, .. } if code == FILTER_PARSE_AMBIGUOUS),
            "{cmd:?}: expected Confirm ({FILTER_PARSE_AMBIGUOUS}), got {decision:?}"
        );
    }
}

/// Any `\r`, also in `\r\n`, makes the parser give up on the text: where it
/// is cut is not what a display shows.
#[test]
fn test_adv_carriage_return_is_ambiguous_for_the_parser() {
    for cmd in [
        "a\rb",
        "a\r\nb",
        "ls\n\rpwd",
        "ls\r\n\r\npwd",
        "echo 'a\rb'",
        "ls\r",
    ] {
        assert!(
            matches!(
                crate::filter::parser::split_command(cmd),
                crate::filter::parser::ParseResult::Ambiguous { .. }
            ),
            "{cmd:?}"
        );
    }
}
