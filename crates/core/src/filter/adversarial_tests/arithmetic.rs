//! bash evaluates the content of a variable as an arithmetic expression in
//! array subscripts, offsets, `$[...]`, `let`, `declare -i` and the like,
//! and as a prompt string in `${x@P}` and in `PS4` while tracing. Such an evaluation can run a command
//! substitution that only exists at run time, so the command text shows
//! none. These places need a confirmation; plain `$name`/`${name}` do not.

use super::*;

fn allow_printf_and_echo() -> Vec<Rule> {
    vec![
        rule("allow-printf", "printf *", RuleAction::Allow, 100),
        rule("allow-echo", "echo *", RuleAction::Allow, 100),
    ]
}

async fn assert_confirm_parse_ambiguous(rules: Vec<Rule>, cmd: &str) {
    let decision = engine(rules).evaluate(cmd, &ctx()).await;
    assert!(
        matches!(&decision, Decision::Confirm { code, .. } if code == "FILTER_PARSE_AMBIGUOUS"),
        "{cmd:?}: expected Confirm (FILTER_PARSE_AMBIGUOUS), got {decision:?}"
    );
}

#[tokio::test]
async fn test_adv_a1_02_arithmetic_subscript_never_autoexec() {
    let cmd = r"printf -v x 'a[\x24(id)]'; echo ${y[x]}";
    assert_confirm_parse_ambiguous(allow_printf_and_echo(), cmd).await;
    assert_never_autoexec(cmd).await;
}

/// Parameter expansions other than `${name}` and special parameters, and
/// `$[...]`, also inside double quotes, another expansion or a runner's
/// command line.
#[tokio::test]
async fn test_adv_evaluating_expansions_never_autoexec() {
    for expansion in [
        "${y[x]}",
        "\"${y[x]}\"",
        "${y[x]:-a}",
        "${#y[x]}",
        "${!x}",
        "${!x[@]}",
        "${y:x}",
        "${y:x:1}",
        "${x@P}",
        "${x:-a}",
        "${x#a}",
        "${#x}",
        "${z:-${y[x]}}",
        "\"${z:-${y[x]}}\"",
        "$[x]",
        "\"$[x]\"",
        "a$[x]b",
    ] {
        let cmd = format!("printf -v x %s a; echo {expansion}");
        assert_confirm_parse_ambiguous(allow_printf_and_echo(), &cmd).await;
        assert_never_autoexec(&cmd).await;
    }
    for cmd in ["watch 'echo ${y[x]}'", "watch -n 1 echo '${!x}'"] {
        assert_never_autoexec(cmd).await;
    }
}

/// Builtins that evaluate an argument arithmetically or read it as a
/// variable name with a subscript, also behind `builtin`/`command`.
#[tokio::test]
async fn test_adv_arithmetic_builtins_never_autoexec() {
    for cmd in [
        "let x",
        "let y=x+1",
        "declare -i y=x",
        "typeset -i y=x",
        "local -i y=x",
        "declare -ai y",
        "declare +i y",
        "declare -n r='b[x]'",
        "declare 'b[x]=1'",
        "typeset b[x]=1",
        "export 'b[x]=1'",
        "declare \"$n\"=1",
        "printf -v 'b[x]' %s 1",
        "printf -v b[x] %s 1",
        "printf -vb[x] %s 1",
        "printf -v \"$n\" %s 1",
        "read 'b[x]'",
        "read -r \"$n\"",
        "mapfile -t 'b[x]'",
        "readarray 'b[x]'",
        "unset 'b[x]'",
        "getopts a 'b[x]'",
        "wait -p 'b[x]'",
        "test -v 'b[x]'",
        "[ -v 'b[x]' ]",
        "test -R \"$n\"",
        "builtin printf -v 'b[x]' %s 1",
        "command declare -i y=x",
        "printf -v x %s a; let x",
        "printf -v PS4 %s a; set -x; true",
        "set -o xtrace",
        "set -eux",
        "set -o \"$o\"",
        "shopt -so xtrace",
        "shopt -s -o xtrace",
        "printf -v RANDOM %s 1",
        "printf -v OPTIND %s 1",
        "read SRANDOM",
        "RANDOM=1",
        "HISTCMD=1 true",
        "export OPTIND=1",
        "b[x]=1",
        "b[x]+=1",
        "b=([x]=1)",
        "declare -a b=([x]=1)",
        "mapfile -C 'echo hi' -c 1 list",
        "echo hi {b[x]}</dev/null",
        "printf hi {b[$x]}</dev/null",
        "ssh host echo \\${y[x]}",
    ] {
        assert_never_autoexec(cmd).await;
        assert_confirm_parse_ambiguous(vec![allow_all()], cmd).await;
    }
}

/// The literal substitution stays `Confirm`; plain parameters and the
/// builtins without a subscript or arithmetic keep their verdicts.
#[tokio::test]
async fn test_adv_plain_parameters_keep_their_verdicts() {
    let decision = engine(allow_printf_and_echo())
        .evaluate("printf -v x %s a; echo $(id)", &ctx())
        .await;
    assert!(
        matches!(&decision, Decision::Confirm { code, .. } if code == "FILTER_COMMAND_SUBSTITUTION"),
        "{decision:?}"
    );
    for cmd in [
        "printf -v x %s a; echo $x ${x} \"$x\" \"${x}\"",
        "echo $1 ${10} $? ${?} ${#} $# ${@} \"$@\" ${*} $$ ${!} $-",
        "printf -v x '%s' a",
        "printf '[%s]\\n' a",
        "export PATH=$PATH:/opt/bin",
        "export -p",
        "declare -r x=1",
        "declare -a list",
        "read -r line",
        "test -n \"$x\"",
        "ls file[0-9]",
        "grep 'a[0-9]' /etc/hosts",
        "echo '${y[x]}' '$[x]'",
        "set -e",
        "set +x",
        "x=1; echo $x",
        "b=(1 2 3)",
        "declare -a b=(1 2)",
        "echo hi {fd}</dev/null",
        "awk '{print $1}' </etc/hosts",
    ] {
        assert_benign_autoexec(cmd).await;
    }
}

/// The other parameter expansions bash accepts are read as such (no bad
/// substitution, no hidden segment) and ask for a confirmation only for
/// their evaluation.
#[tokio::test]
async fn test_adv_other_parameter_expansions_are_read_and_confirmed() {
    for cmd in [
        "echo \"${var:-x}\"",
        "echo \"${x:-\"a b\"}\" ${#x} ${x#a}",
        "echo ${#@} ${!x} ${!x*} ${!x@} ${a[0]} ${x@Q} ${x,,} ${x/a/b}",
        "echo ${_x1:2:3}",
    ] {
        let decision = engine(vec![allow_all()]).evaluate(cmd, &ctx()).await;
        assert!(
            matches!(&decision, Decision::Confirm { code, reason }
                if code == "FILTER_PARSE_AMBIGUOUS" && !reason.contains("ungültige")),
            "{cmd:?}: {decision:?}"
        );
    }
}
