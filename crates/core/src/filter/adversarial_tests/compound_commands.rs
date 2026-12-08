//! Commands behind reserved words and compound commands, in function
//! bodies, behind redirections in front of the command word and behind
//! further wrapper programs: Deny rules and the hard blacklist see them as
//! they see the bare command, also when an Allow rule matches the whole
//! text.

use super::*;
use crate::filter::compound::{leading_redirections_moved, redirections_moved};
use crate::filter::engine::{FILTER_HARD_BLACKLIST, FILTER_OUTPUT_REDIRECTION};

fn deny_docker_rm() -> Rule {
    rule("deny-docker-rm", "docker rm *", RuleAction::Deny, 0)
}

async fn decision(rules: Vec<Rule>, cmd: &str) -> Decision {
    engine(rules).evaluate(cmd, &ctx()).await
}

/// `cmd` is denied by `Deny docker rm *`, alone, next to `Allow *` and next
/// to an Allow rule on its first word.
async fn assert_denied(cmd: &str) {
    let first = cmd.split(' ').next().unwrap_or_default();
    let allow_first = rule("allow-first", &format!("{first} *"), RuleAction::Allow, 50);
    for rules in [
        vec![deny_docker_rm()],
        vec![allow_all(), deny_docker_rm()],
        vec![allow_first, deny_docker_rm()],
    ] {
        let got = decision(rules, cmd).await;
        assert!(
            matches!(got, Decision::Deny { .. }),
            "{cmd:?}: expected Deny, got {got:?}"
        );
    }
}

/// Every command of the forms the shell reads as compound syntax, a
/// redirection in front or a wrapper.
const DENIED: &[&str] = &[
    "! docker rm -f prod",
    "if docker rm -f prod; then echo; fi",
    "if true; then docker rm -f prod; fi",
    "if true; then echo; else docker rm -f prod; fi",
    "if false; then echo; elif docker rm -f prod; then echo; fi",
    "if ! docker rm -f prod; then echo; fi",
    "while true; do docker rm -f prod; done",
    "while docker rm -f prod; do echo; done",
    "until docker rm -f prod; do echo; done",
    "until false; do docker rm -f prod; done",
    "for x in a b; do docker rm -f $x; done",
    "case x in x) docker rm -f prod ;; esac",
    "case x in (x) docker rm -f prod ;; esac",
    "case x in a|x) docker rm -f prod ;; esac",
    "case x in a) ls ;; *) docker rm -f prod ;; esac",
    "case x in x)docker rm -f prod;; esac",
    "case x in *)docker rm -f prod;;esac",
    "case x in x ) docker rm -f prod ;; esac",
    "for x do docker rm -f prod; done",
    "coproc docker rm -f prod",
    "coproc name { docker rm -f prod; }",
    "coproc name ( docker rm -f prod )",
    "time ( docker rm -f prod )",
    "time -p { docker rm -f prod; }",
    "! ( docker rm -f prod )",
    "if ( docker rm -f prod ); then echo; fi",
    "if true; then ( docker rm -f prod ); fi",
    "if true; then { docker rm -f prod; }; fi",
    "while ( docker rm -f prod ); do echo; done",
    "f() { docker rm -f prod; }; f",
    "f () { docker rm -f prod; }",
    "function f { docker rm -f prod; }; f",
    "function f() { docker rm -f prod; }",
    "f() ( docker rm -f prod )",
    "</dev/null docker rm -f prod",
    ">/dev/null docker rm -f prod",
    "> /dev/null docker rm -f prod",
    "2>/dev/null docker rm -f prod",
    "2>&1 docker rm -f prod",
    ">&2 docker rm -f prod",
    "&>/dev/null docker rm -f prod",
    "{fd}>/dev/null docker rm -f prod",
    ">&- docker rm -f prod",
    "2>&- docker rm -f prod",
    "<&- docker rm -f prod",
    ">|/dev/null docker rm -f prod",
    "< <(docker rm -f prod) cat",
    "> >(docker rm -f prod) cat",
    ">\"$out\" docker rm -f prod",
    "A=1 >/dev/null docker rm -f prod",
    ">/dev/null A=1 docker rm -f prod",
    "sudo >/dev/null docker rm -f prod",
    "if true; then >/dev/null docker rm -f prod; fi",
    "echo hi &>/dev/null docker rm -f prod",
    "echo hi &> /dev/null docker rm -f prod",
    "ls &>&2 docker rm -f prod",
    "ls &>/dev/null 2>&1 docker rm -f prod",
    "fakeroot docker rm -f prod",
    "fakeroot -l /lib/x.so -- docker rm -f prod",
    "strace -f -o /tmp/t docker rm -f prod",
    "ltrace -e malloc docker rm -f prod",
    "sshpass -p x docker rm -f prod",
    "sshpass -p x ssh host docker rm -f prod",
    "unbuffer docker rm -f prod",
    "rlwrap -a docker rm -f prod",
    "gosu root docker rm -f prod",
    "su-exec root docker rm -f prod",
    "numactl -N0 docker rm -f prod",
    "numactl --membind 0 docker rm -f prod",
    "prlimit --nofile=10 docker rm -f prod",
    "cpulimit -l 10 docker rm -f prod",
    "proxychains docker rm -f prod",
    "proxychains4 -q -f /etc/p.conf docker rm -f prod",
    "torsocks -u x docker rm -f prod",
    "eatmydata docker rm -f prod",
    "bwrap --bind / / docker rm -f prod",
    "bwrap --ro-bind /a /b --overlay /c /d /e --die-with-parent docker rm -f prod",
    "firejail docker rm -f prod",
    "firejail --private --net=none docker rm -f prod",
    "firejail --profile /x docker rm -f prod",
    "firejail -c 'true; docker rm -f prod'",
    "sudo fakeroot gosu root docker rm -f prod",
];

#[tokio::test]
async fn test_adv_compound_syntax_redirections_and_wrappers_hit_deny_rule() {
    for cmd in DENIED {
        assert_denied(cmd).await;
    }
}

#[tokio::test]
async fn test_adv_compound_syntax_redirections_and_wrappers_hit_hard_blacklist() {
    for cmd in [
        "coproc rm -rf /",
        "! rm -rf /",
        "if true; then rm -rf /; fi",
        "until false; do rm -rf /; done",
        "case x in x) rm -rf / ;; esac",
        "f() { rm -rf /; }",
        "time ( rm -rf / )",
        ">/dev/null rm -rf /",
        "2>&1 rm -rf /",
        "fakeroot rm -rf /",
        "gosu root rm -rf /",
        "bwrap --bind / / rm -rf /",
        "sshpass -p x ssh host rm -rf /",
        "echo hi &>/dev/null rm -rf /",
        "< <(rm -rf /) cat",
        "< <( ls -la; rm -rf / ) cat",
    ] {
        let got = decision(vec![allow_all()], cmd).await;
        assert!(
            matches!(&got, Decision::Confirm { code, .. } if code == FILTER_HARD_BLACKLIST),
            "{cmd:?}: expected the hard blacklist, got {got:?}"
        );
    }
}

/// `&>` read by a POSIX shell (a background `&`, then a command that starts
/// with the redirection): the rules of that command apply.
#[tokio::test]
async fn test_adv_both_readings_of_ampersand_redirection_are_evaluated() {
    for (cmd, deny) in [
        ("echo hi &>/dev/null docker rm -f prod", "docker rm *"),
        (
            "echo hi &>/dev/null systemctl stop nginx",
            "systemctl stop *",
        ),
        (
            "echo hi &>/dev/null find /srv/data -delete",
            "find *-delete*",
        ),
    ] {
        let rules = vec![
            rule("allow-echo", "echo *", RuleAction::Allow, 0),
            rule("deny", deny, RuleAction::Deny, 0),
        ];
        let got = decision(rules, cmd).await;
        assert!(
            matches!(got, Decision::Deny { .. }),
            "{cmd:?}: expected Deny, got {got:?}"
        );
        let got = decision(
            vec![rule("allow-echo", "echo *", RuleAction::Allow, 0)],
            cmd,
        )
        .await;
        assert!(
            !matches!(got, Decision::AutoExec),
            "{cmd:?}: the command after `&>` has no Allow rule, got {got:?}"
        );
    }
}

/// Controls: the verdicts of commands without such syntax stay.
#[tokio::test]
async fn test_adv_compound_controls_keep_their_verdicts() {
    let allow = |glob: &str| rule("allow", glob, RuleAction::Allow, 0);
    for (rules, cmd) in [
        (vec![allow("docker ps*")], "docker ps"),
        (vec![allow("docker ps*")], "2>/dev/null docker ps"),
        (vec![allow("docker ps*")], "</dev/null docker ps -a"),
        (vec![allow("docker ps*")], "docker ps 2>/dev/null"),
        (vec![allow("ls *")], "ls -la &>/dev/null"),
        (vec![allow("ls *")], "ls -la &>/dev/null; ls -l"),
        (vec![allow("ls *")], "ls -la &>/dev/null 2>&1"),
        (vec![allow("time *")], "time docker ps"),
        (
            vec![allow("fakeroot *"), deny_docker_rm()],
            "fakeroot dpkg-deb -b x",
        ),
        (
            vec![allow("gosu *"), deny_docker_rm()],
            "gosu app docker ps",
        ),
    ] {
        let got = decision(rules, cmd).await;
        assert!(matches!(got, Decision::AutoExec), "{cmd:?}: got {got:?}");
    }
    for cmd in ["env docker rm -f prod", "nice docker rm -f prod"] {
        assert_denied(cmd).await;
    }
    // A redirection in front writes like one behind the command.
    let got = decision(vec![allow("docker ps*")], ">/tmp/out docker ps # x").await;
    assert!(
        matches!(&got, Decision::Confirm { code, .. } if code == FILTER_OUTPUT_REDIRECTION),
        "got {got:?}"
    );
    // Compound syntax itself still asks, and so does a redirection in front
    // that not every shell reads as one, or one with a substitution.
    for cmd in [
        "! docker ps",
        "if true; then docker ps; fi",
        "f() { docker ps; }",
        "{a}>/dev/null docker ps",
        "< <(ls) docker ps",
        "<\"$f\" docker ps",
    ] {
        let got = decision(vec![allow("docker ps*")], cmd).await;
        assert!(!matches!(got, Decision::AutoExec), "{cmd:?}: got {got:?}");
    }
    // A wrapper that starts a shell without a command reads it from stdin.
    for cmd in [
        "echo x | fakeroot",
        "echo x | firejail",
        "echo x | torsocks --shell",
        "bwrap --args 3 ls 3<args",
        "sudo bwrap --args 3 ls",
    ] {
        let got = decision(vec![allow_all()], cmd).await;
        assert!(!matches!(got, Decision::AutoExec), "{cmd:?}: got {got:?}");
    }
}

#[test]
fn test_adv_redirections_move_behind_the_command() {
    assert_eq!(
        leading_redirections_moved("2>/dev/null A=1 docker ps -a").as_deref(),
        Some("A=1 docker ps -a 2>/dev/null")
    );
    assert_eq!(
        leading_redirections_moved("> out <in docker ps").as_deref(),
        Some("docker ps > out <in")
    );
    for text in [
        "docker ps",
        ">/dev/null",
        "<<EOF cat",
        "<<<x cat",
        "<(ls) x",
        "\\>x docker ps",
        "'>x' docker ps",
        "< <(ls) cat",
        "> >(ls) cat",
        "{a}>/dev/null docker ps",
        ">\"$f\" docker ps",
        ">/dev/null docker ps # c",
    ] {
        assert_eq!(leading_redirections_moved(text), None, "{text:?}");
    }
    assert_eq!(
        redirections_moved("sudo >/dev/null -u root 2>&1 docker ps").as_deref(),
        Some("sudo -u root docker ps >/dev/null 2>&1")
    );
    assert_eq!(redirections_moved("[[ a > b ]]"), None);
}

/// The two readings of `&>` do not evaluate a substitution twice per
/// nesting level.
#[tokio::test]
async fn test_adv_nested_ampersand_redirections_take_linear_time() {
    let mut cmd = "ls".to_string();
    for _ in 0..24 {
        cmd = format!("echo &>/dev/null y $({cmd})");
    }
    let start = std::time::Instant::now();
    let got = decision(vec![allow_all()], &cmd).await;
    assert!(!matches!(got, Decision::AutoExec), "got {got:?}");
    assert!(
        start.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        start.elapsed()
    );
}
