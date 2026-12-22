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
