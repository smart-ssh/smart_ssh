//! Variable assignments in the arguments of `env` and `sudo`. Both take every
//! argument with a `=` before the command as an assignment, quoted or not,
//! whatever the name; the shell itself only takes an unquoted `NAME=` or
//! `NAME+=` in front of a command as one.

use super::sudo_options::mismatches;
use super::*;

/// Each command with assignments in the arguments of `env` or `sudo`, and the
/// same command without them.
const ARGUMENT_ASSIGNMENTS: [(&str, &str); 22] = [
    ("env 'A=1 2' rm -rf /srv", "env rm -rf /srv"),
    ("env \"A=1 2\" reboot", "env reboot"),
    ("env A='1 2' cat /etc/shadow", "env cat /etc/shadow"),
    ("env -i 'A=1 2' rm -rf /srv", "env -i rm -rf /srv"),
    ("env -u X 'A=1 2' reboot", "env -u X reboot"),
    (
        "env --unset=X 'A=1 2' rm -rf /srv",
        "env --unset=X rm -rf /srv",
    ),
    (
        "env -C /tmp \"A=1 2\" rm -rf /srv",
        "env -C /tmp rm -rf /srv",
    ),
    ("env -- 'A=1 2' shutdown now", "env -- shutdown now"),
    ("env 'A=1' 'B=2 3' rm -rf /srv", "env rm -rf /srv"),
    ("env 'A'=1 rm -rf /srv", "env rm -rf /srv"),
    ("env A.B=1 rm -rf /srv", "env rm -rf /srv"),
    (r"env A\ B=1 reboot", "env reboot"),
    (
        "/usr/bin/env 'A=1 2' rm -rf /srv",
        "/usr/bin/env rm -rf /srv",
    ),
    ("sudo 'A=1 2' rm -rf /srv", "sudo rm -rf /srv"),
    ("sudo -u root \"A=1 2\" reboot", "sudo -u root reboot"),
    (
        "sudo env 'A=1 2' cat /etc/shadow",
        "sudo env cat /etc/shadow",
    ),
    ("env 'A=1 2' sudo rm -rf /srv", "env sudo rm -rf /srv"),
    ("ls; env 'A=1 2' rm -rf /srv", "ls; env rm -rf /srv"),
    ("sudo A=1 -u root rm -rf /srv", "sudo -u root rm -rf /srv"),
    ("sudo 'A=1 2' -D /tmp reboot", "sudo -D /tmp reboot"),
    ("A+=1 rm -rf /srv", "rm -rf /srv"),
    ("A+='1 2' B=3 reboot", "reboot"),
];

/// `env` options in other spellings: clusters, abbreviated long options,
/// BSD options with a value, and `-S`, whose value is split into further
/// arguments (assignments included).
const ENV_OPTION_FORMS: [(&str, &str); 14] = [
    ("env -iu X rm -rf /srv", "env -i rm -rf /srv"),
    ("env --uns X reboot", "env reboot"),
    ("env --ch /tmp rm -rf /srv", "env rm -rf /srv"),
    ("env -P /bin rm -rf /srv", "env rm -rf /srv"),
    ("env -a x rm -rf /srv", "env rm -rf /srv"),
    ("env -ia x reboot", "env -i reboot"),
    ("env --argv0 x rm -rf /srv", "env rm -rf /srv"),
    ("env --env0-from /dev/null reboot", "env reboot"),
    ("env -S 'A=1 rm -rf /srv'", "env rm -rf /srv"),
    ("env -S'A=1 reboot'", "env reboot"),
    ("env -iS 'A=1 reboot'", "env -i reboot"),
    (
        "env --split-string='-i A=1 rm -rf /srv'",
        "env -i rm -rf /srv",
    ),
    ("env --sp 'A=1 cat /etc/shadow'", "env cat /etc/shadow"),
    (r#"env -S "A='1 2' rm -rf /srv""#, "env rm -rf /srv"),
];

#[tokio::test]
async fn test_adv_env_argument_assignment_keeps_decision_and_risk() {
    let found = mismatches(&ARGUMENT_ASSIGNMENTS).await;
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[tokio::test]
async fn test_adv_env_option_forms_keep_decision_and_risk() {
    let found = mismatches(&ENV_OPTION_FORMS).await;
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// Without `env` or `sudo`, a quoted `NAME=value` is the command name itself
/// (also behind wrappers that run their arguments as they are), so the
/// command word is unknown.
#[tokio::test]
async fn test_adv_quoted_assignment_as_command_word_never_autoexec() {
    for cmd in [
        "'A=1 2' rm -rf /srv",
        "\"A=1 2\" reboot",
        "\"A\"=1 rm -rf /srv",
        "nice 'A=1 2' rm -rf /srv",
        "nohup 'A=1 2' rm -rf /srv",
        "timeout 5 'A=1 2' rm -rf /srv",
        "doas 'A=1 2' rm -rf /srv",
        "sudo -- 'A=1 2' rm -rf /srv",
        "sudo /tmp/r=m -rf /srv",
        "env =x rm -rf /srv",
    ] {
        assert_never_autoexec(cmd).await;
    }
}

/// An expansion in an assignment argument may split into more words, the
/// first of them a command; and a brace or glob may not keep the `=`.
#[tokio::test]
async fn test_adv_expanding_argument_assignment_never_autoexec() {
    for cmd in [
        "x='1 rm'; env A=$x -rf /srv",
        "set -- 1 rm; env \"A=$@\" -rf /srv",
        "env A=`echo 1 rm` -rf /srv",
        "sudo A=$x -rf /srv",
        "env x{A=1,r}m -rf /srv",
        "env [=r]m -rf /srv",
    ] {
        assert_never_autoexec(cmd).await;
    }
    // The command behind the assignment stays visible to deny rules.
    assert_denied_by_rm_rule("env A=$x rm -rf /srv").await;
}

/// A plain assignment in front of a command keeps working as before.
#[tokio::test]
async fn test_adv_plain_argument_assignment_stays_autoexec() {
    let eng = engine(vec![allow_all()]);
    for cmd in [
        "env LANG=C ls -la",
        "env 'MSG=a b' ls",
        "env \"DIR=$HOME/x\" \"MAIL=$USER@host\" ls",
        "sudo FOO=1 ls",
        "A='1 2' ls",
        "count+=1",
    ] {
        assert_eq!(
            eng.evaluate(cmd, &ctx()).await,
            Decision::AutoExec,
            "{cmd:?}"
        );
    }
}

/// `env -S` has escapes of its own: `\_` separates arguments, `\c` ends the
/// string, `#` starts a comment and `${NAME}` expands.
#[tokio::test]
async fn test_adv_env_split_string_escapes_never_autoexec() {
    for cmd in [
        r"env -S 'rm\_-rf\_/srv'",
        r"env -S 'A=1\_rm -rf /srv'",
        r"env -i -S'rm\_-rf\_/srv\c'",
        "env -S '#c' rm -rf /srv",
        "env -S 'A=1 #x' rm -rf /srv",
        r"env -S 'rm\c' -rf /srv",
    ] {
        assert_denied_by_rm_rule(cmd).await;
    }
    for cmd in [
        r"env -S 'rm\_-rf\_/'",
        r"env -S 'reboot\_'",
        "env -S '${X} -rf /srv'",
    ] {
        assert_never_autoexec(cmd).await;
    }
}

/// After `--`, `env` runs the next word even if it starts with `-`.
#[tokio::test]
async fn test_adv_env_command_after_double_dash_is_that_word() {
    let eng = engine(vec![allow_all(), deny_rm()]);
    assert_eq!(
        eng.evaluate("env -- -i rm -rf /srv", &ctx()).await,
        Decision::AutoExec
    );
    assert_denied_by_rm_rule("env -- rm -rf /srv").await;
}
