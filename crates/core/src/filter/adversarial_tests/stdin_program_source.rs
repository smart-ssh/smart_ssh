//! Every documented way a shell or interpreter reads its code from stdin
//! needs a confirmation, whichever notation the call uses.

use super::super::parser::{program_source, ProgramSource};
use super::*;

const STDIN_CALLS: &[&str] = &[
    // The stdin option letter in every cluster, also with `+`.
    "bash +s",
    "bash -xs",
    "bash +xs",
    "bash +s x",
    "dash +s",
    "ksh +s",
    "zsh -es",
    "csh -s",
    "tcsh -fs",
    // Notations of the path.
    "bash //dev/stdin",
    "bash /dev//stdin",
    "bash /dev/./stdin",
    "bash /dev/fd/../stdin",
    "bash /dev/../dev/stdin",
    "bash /dev/fd/0",
    "bash /dev//fd/0",
    "bash /proc/self/fd/0",
    "bash /proc/self/./fd//0",
    "bash /proc/self/fd/../fd/0",
    "bash --rcfile /dev//stdin",
    "python3 //dev/stdin",
    "python3 /dev/./stdin",
    "perl /dev/../dev/stdin",
    "node /./dev/stdin",
    "source //dev/stdin",
    ". /dev/./stdin",
    "source /dev/fd/../stdin",
    ". /proc/self/fd/../fd/0",
    // Wildcards.
    "bash /dev/std*",
    "bash /dev/stdi?",
    "bash /dev/[s]tdin",
    "bash /dev/st[a-z]in",
    "bash /dev/fd/*",
    "bash /dev/fd/[0-9]",
    "bash /dev/fd/?",
    "bash /dev/{stdin,null}",
    "bash /d*/stdin",
    "bash /dev/@(stdin|null)",
    "bash /proc/*/fd/0",
    "bash /proc/self/fd/*",
    "python3 /dev/std*",
    "ruby /dev/fd/[0-9]",
    "source /dev/std*",
    ". /dev/fd/?",
    // Relative paths and home prefixes that can lead to the root.
    "bash ../../../../dev/stdin",
    "bash x/../../dev/stdin",
    "bash ./../dev/fd/0",
    "bash ~/../../../dev/stdin",
    "bash ~/dev/stdin",
    "bash ~/dev/fd/0",
    "bash $HOME/proc/self/fd/0",
    "bash $HOME/../../dev/stdin",
    "source ../dev/stdin",
    // Prefixes that lead back to the root, and `..` behind a prefix of
    // stdin (it counts as written).
    "bash /proc/self/root/dev/stdin",
    "bash /proc/self/cwd/dev/stdin",
    "bash /proc/1/task/1/root/dev/stdin",
    "bash /proc/self/root/proc/self/root/dev/stdin",
    "bash /proc/self/r*t/dev/stdin",
    "bash /dev/fd/../null",
    "bash /proc/self/fd/../status",
    // More wildcards.
    "bash /dev/fd/[[:digit:]]",
    "bash /dev/std[[:alpha:]]n",
    "bash /proc/*/task/*/fd/0",
    "bash /proc/**/fd/0",
    "bash $x/dev/std*",
    "bash /dev/$x*",
    "source -- /dev/stdin",
    ". -- /dev/std*",
    // csh reads one line of code from stdin with `-t`; the Perl debugger
    // and some Python modules read commands from stdin next to a script.
    "csh -t script.csh",
    "tcsh -ft script.csh",
    "csh -i script.csh",
    "python3 -m asyncio",
    "python3 -m sqlite3",
    "perl -d script.pl",
    "perl -wd script.pl",
    "python3 -m code",
    "python3 -mpdb script.py",
    "python3 -u -m pdb script.py",
    // fish reads stdin without a script or code.
    "fish",
    "fish /dev/./stdin",
    "fish --private //dev/stdin",
    "fish /dev/fd/[0-9]",
    // Python's interactive mode, alone and in a cluster.
    "python3 -i",
    "python3 -i script.py",
    "python3 -iu",
    "python3 -ui script.py",
    "python3 -Ei script.py",
    "python -im http.server",
    // Other interpreters with an interactive mode.
    "node -i",
    "node -i script.js",
    "node --interactive script.js",
    "php -a",
];

#[test]
fn test_stdin_notations_are_stdin() {
    for cmd in STDIN_CALLS {
        assert_eq!(program_source(cmd), Some(ProgramSource::Stdin), "{cmd}");
    }
}

#[test]
fn test_code_with_stdin_carries_both() {
    let both = |code: &str| Some(ProgramSource::CodeAndStdin(vec![code.to_string()]));
    for (cmd, code) in [
        ("python3 -i -c 'rm x'", "rm x"),
        ("python3 -ic 'rm x'", "rm x"),
        ("python3 -c 'rm x' -i", "rm x"),
        ("node -i -e 'rm x'", "rm x"),
        ("node --interactive -p 'rm x'", "rm x"),
        ("php -a -r 'rm x'", "rm x"),
        ("bash +s -c 'rm x'", "rm x"),
        ("bash --rcfile //dev/stdin -c 'rm x'", "rm x"),
    ] {
        assert_eq!(program_source(cmd), both(code), "{cmd}");
    }
}

/// Unclosed bracket expressions repeated across many brace alternatives
/// end quickly and need a confirmation.
#[test]
fn test_unclosed_brackets_in_brace_alternatives_end_quickly() {
    // One long component of unclosed `[[:` with ten two-way brace groups:
    // 1024 alternatives that each need the quadratic scan.
    let word = format!("/dev/{}{}", "[[:".repeat(250), "{a,b}".repeat(10));
    let start = std::time::Instant::now();
    assert_eq!(
        program_source(&format!("bash {word}")),
        Some(ProgramSource::Stdin)
    );
    assert!(start.elapsed() < std::time::Duration::from_secs(10));
}

/// Patterns and brace lists that would take exponential time to expand or
/// match are taken for stdin without being worked through.
#[test]
fn test_huge_patterns_end_quickly() {
    let stars = format!("bash /dev/{}x", "*".repeat(5000));
    let braces = format!("bash /dev/{}", "{a,b}".repeat(60));
    let many = format!("bash /dev/{}", "*a".repeat(300));
    for cmd in [&stars, &braces, &many] {
        assert!(program_source(cmd).is_some(), "{cmd}");
    }
    assert_eq!(program_source(&braces), Some(ProgramSource::Stdin));
}

/// fish: code in an argument stays code, an operand that names stdin does
/// not turn it into a read of stdin.
#[test]
fn test_fish_table() {
    let code = |c: &str| Some(ProgramSource::Code(vec![c.to_string()]));
    assert_eq!(program_source("fish -c 'rm x'"), code("rm x"));
    assert_eq!(program_source("fish --command 'rm x'"), code("rm x"));
    assert_eq!(program_source("fish -c 'rm x' /dev/stdin"), code("rm x"));
    assert_eq!(
        program_source("fish script.fish"),
        Some(ProgramSource::Operand)
    );
}

/// Calls that run a script or code argument and read no stdin keep their
/// reading.
#[test]
fn test_ordinary_calls_keep_their_source() {
    for cmd in [
        "bash deploy.sh",
        "bash ./deploy.sh",
        "bash /opt/app/deploy.sh --verbose",
        "bash deploy.sh -s",
        "bash -e deploy.sh",
        "bash -x ./deploy.sh arg",
        "bash scripts/*.sh",
        "bash /dev/null",
        "bash /dev/fd",
        "bash /devs/stdin",
        "bash dev/stdin",
        "bash x/../dev/stdin",
        "bash /proc/self/status",
        "bash /proc/self/root/etc/passwd",
        "bash x.sh *",
        "source -- ./env.sh",
        "fish script.fish",
        "csh script.csh",
        "perl script.pl",
        "python3 -m http.server",
        "bash /tmp/stdin",
        "python3 deploy.py",
        "python3 -u deploy.py",
        "python3 -m http.server",
        "node app.js",
        "php index.php",
        "source ./env.sh",
        ". /etc/profile",
        "source ~/.profile",
    ] {
        assert_eq!(program_source(cmd), Some(ProgramSource::Operand), "{cmd}");
    }
    assert_eq!(
        program_source("python3 -u -c 'x'"),
        Some(ProgramSource::Code(vec!["x".to_string()]))
    );
}

/// At the end of a pipe, with an allow rule for everything, each of these
/// calls needs a confirmation.
#[tokio::test]
async fn test_stdin_notations_at_the_end_of_a_pipe_need_confirmation() {
    for cmd in STDIN_CALLS {
        let cmd = format!("echo x | {cmd}");
        let decision = engine(vec![allow_all()]).evaluate(&cmd, &ctx()).await;
        assert!(
            matches!(decision, Decision::Confirm { .. }),
            "{cmd:?}: expected Confirm, got {decision:?}"
        );
    }
}

/// A deny rule that matches the content of a here-string still bites.
#[tokio::test]
async fn test_here_string_to_stdin_notations_is_denied() {
    for shell in [
        "bash +s",
        "bash -xs",
        "bash //dev/stdin",
        "bash /dev/./stdin",
        "bash /dev/std*",
        "bash /dev/fd/[0-9]",
        "source /dev//stdin",
        ". /proc/self/fd/../fd/0",
        // Code in an argument next to a read from stdin.
        "bash +s -c 'ls'",
        "bash --rcfile //dev/stdin -c 'ls'",
    ] {
        let cmd = format!("{shell} <<< 'rm -rf /'");
        let decision = engine(vec![allow_all(), deny_rm()])
            .evaluate(&cmd, &ctx())
            .await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: expected Deny, got {decision:?}"
        );
    }
}

/// Code in an argument is still checked when the call also reads stdin.
#[tokio::test]
async fn test_code_argument_with_stdin_is_checked_and_confirmed() {
    for cmd in [
        "python3 -i -c 'rm -rf /'",
        "node -i -e 'rm -rf /'",
        "bash +s -c 'rm -rf /'",
    ] {
        let decision = engine(vec![allow_all(), deny_rm()])
            .evaluate(cmd, &ctx())
            .await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: expected Deny, got {decision:?}"
        );
    }
    for cmd in [
        "python3 -i -c 'print(1)'",
        "node -i -e '1'",
        "bash +s -c 'ls'",
    ] {
        let decision = engine(vec![allow_all()]).evaluate(cmd, &ctx()).await;
        assert!(
            matches!(decision, Decision::Confirm { .. }),
            "{cmd:?}: expected Confirm, got {decision:?}"
        );
    }
}

/// Ordinary script calls keep their decision under an allow rule.
#[tokio::test]
async fn test_ordinary_script_calls_keep_their_decision() {
    for cmd in [
        "bash deploy.sh",
        "bash ./deploy.sh --verbose",
        "bash /opt/app/deploy.sh -s",
        "bash -e deploy.sh",
        "python3 deploy.py",
        "python3 -u deploy.py -i",
    ] {
        let decision = engine(vec![allow_all()]).evaluate(cmd, &ctx()).await;
        assert!(
            matches!(decision, Decision::AutoExec),
            "{cmd:?} is a script call and keeps its own decision, got {decision:?}"
        );
    }
}

/// The reason for a confirmation says that stdin is read only when it is.
#[tokio::test]
async fn test_reason_mentions_stdin_only_when_it_is_read() {
    let reason = |cmd: &'static str| async move {
        match engine(vec![allow_all()]).evaluate(cmd, &ctx()).await {
            Decision::Confirm { reason, .. } => reason,
            other => panic!("{cmd:?}: expected Confirm, got {other:?}"),
        }
    };
    assert!(reason("python3 -i -c 'print(1)'")
        .await
        .contains("Standardeingabe"));
    assert!(!reason("python3 -c 'print(1)'")
        .await
        .contains("Standardeingabe"));
}
