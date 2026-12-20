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
    let cmd = "printf -v x %s a; echo ${y[x]}";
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

/// Forms only completed at run time (brace expansion joining `$` with the
/// next word), every `-v` of `printf`, bundled `wait` options, and
/// `compgen`/`complete` options that take shell code: plain and as code
/// another program runs.
#[tokio::test]
async fn test_adv_runtime_assembled_forms_never_autoexec() {
    for cmd in [
        "echo {$,}{a[x]}",
        "echo {,$}[x]",
        "echo {a$,b}{a[x]}",
        "echo {{$,},}{a[x]}",
        "echo {$,}{!x}",
        "printf -v x %s a; echo {$,}{x@P}",
        "printf -v v -v 'a[x]' %s 1",
        "printf -v v -va[x] %s 1",
        "printf -vv -v \"$n\" %s 1",
        "wait -np 'a[x]'",
        "wait -fnp 'a[x]'",
        "wait -n -pa[x]",
        "compgen -W 'a b' q",
        "compgen -W \"$x\" q",
        "compgen -C 'true' q",
        "compgen -F f q",
        "complete -W 'a b' cmd",
        "complete -C 'true' cmd",
        "complete -F f cmd",
        // An option word that only becomes one at run time.
        "printf \"$o\" 'a[x]' %s 1",
        "printf {-v,} 'a[x]' %s 1",
        "printf -v v \"$o\" 'a[x]' %s 1",
        "printf -v v {-v,} 'a[x]' %s 1",
        "wait \"$o\" 'a[x]'",
        "wait {-p,} 'a[x]'",
        "test \"$o\" 'a[x]'",
        "test {-v,} 'a[x]'",
        "test -n x -a \"$o\" 'a[x]'",
        "test {-v,'a[x]'} = y",
        "test {-v,'a[x]'} -a y",
        "test ! {-v,'a[x]'} = y",
        "test -n x -a {-v,'a[x]'} = y",
        "test $o = y",
        "test $o == y",
        "test $o -a y",
        "test {-v,'a[x]'}",
        "test x -a {-v,'a[x]'}",
        "test ! {-v,'a[x]'}",
        "test $o",
        "test x -a $o",
        "test $a = b",
        "test -f $f",
        "test v*",
        // Only a literal word, a number parameter or `"$name"` is known not
        // to become an option or several arguments.
        "set -- -v 'a[x]'; test \"$@\"",
        "test \"$@\" = y",
        "test x = x -a \"$@\"",
        "test \"${@}\"",
        "test \"$*\" y",
        "test \"$-\" y",
        "command test \"$@\"",
        "builtin test \"$@\"",
        "\\test \"$@\"",
        "printf \"$@\" %s 1",
        "PWD=-v; test ~+ 'a[x]'",
        "OLDPWD=-v; test ~- 'a[x]'",
        "PWD=-v; printf ~+ 'a[x]' %s 1",
        "PWD=-np; wait ~+ 'a[x]'",
        "PWD=-W; compgen ~+ q",
        "PWD=-W; compgen ~+/q",
        "test -d ~/x",
        "compgen \"$o\" q",
        "compgen {-W,} q",
        "complete \"$o\" cmd",
        // A glob operand can expand to a name with a subscript.
        "unset v*",
        "read -r v?",
        "read -a x[ab]",
        // An unquoted number parameter can expand to nothing, so the next
        // word becomes the option.
        "printf $! -v 'a[x]' %s 1",
        "printf $? -v 'a[x]' %s 1",
        "printf $# -v 'a[x]' %s 1",
        // A redirection is not the format; the option after it still counts.
        "printf 2>/dev/null -v 'a[x]' %s 1",
        "printf 2>&1 -v 'a[x]' %s 1",
        "printf >/dev/null -v 'a[x]' %s 1",
        "printf > /dev/null -v 'a[x]' %s 1",
        "printf 2> /dev/null -v 'a[x]' %s 1",
        "printf &>/dev/null -v 'a[x]' %s 1",
        "wait 2>/dev/null -p 'a[x]'",
        "compgen 2>/dev/null -W 'q' x",
        // `--` that is the value of an option is not the end of options.
        "compgen -P -- -W 'q' x",
        "compgen -X -- -C id x",
        "compgen -P -- -F f x",
        "mapfile -d -- -C id",
        "complete -P -- -W q cmd",
        "compgen -P-- -W q x",
        "wait -p -- -p 'a[x]'",
    ] {
        assert_never_autoexec(cmd).await;
        assert_confirm_parse_ambiguous(allow_printf_and_echo(), cmd).await;
        assert_confirm_parse_ambiguous(vec![allow_all()], cmd).await;
        let embedded = format!("watch {}", shell_words::quote(cmd));
        assert_never_autoexec(&embedded).await;
        assert_confirm_parse_ambiguous(vec![allow_all()], &embedded).await;
    }
    for cmd in [
        "echo {\\$,}{a[x]}",
        "echo {\"$\",}{a[x]}",
        "echo {a,b}{c,d}",
        "printf -v x %s a",
        "printf -v x -v y %s a",
        "wait -n",
        "compgen -A file q",
        "complete -o default cmd",
        "test -f \"$f\"",
        "test \"$a\" = \"$b\"",
        "test -z \"$a\" -o -n \"$b\"",
        "test \"$x\"",
        "test $? -eq 0",
        "test $# -gt 0",
        "test \"$?\" = 0",
        "test \"${x}\" = y",
        "wait $!",
        "printf \"$!\" %s 1",
        "printf \"$?\" %s 1",
        "printf 2>/dev/null '%s' a",
        "printf {fd}>/dev/null '%s' a",
        "printf 3<&0 '%s' a",
        "printf '%s' a 2>&1",
        "compgen -- -W x",
        "compgen -A file -- -W",
        "compgen -o default -- -W",
        "printf '%s' \"$x\"",
    ] {
        assert_benign_autoexec(cmd).await;
        assert_benign_autoexec(&format!("watch {}", shell_words::quote(cmd))).await;
    }
}

/// Redirections glued to option words: the redirection is the operator, the
/// word around it still counts.
#[tokio::test]
async fn test_adv_glued_redirection_never_autoexec() {
    for cmd in [
        // A redirection glued to a word does not hide the word.
        "printf -v>/dev/null 'a[x]' %s 1",
        "printf -v'a[x]'>/dev/null %s 1",
        "printf -v 2>/dev/null 'a[x]' %s 1",
        "printf -v<&3 'a[x]' %s 1",
        "printf <&3 -v 'a[x]' %s 1",
        "printf 0<&3 -v 'a[x]' %s 1",
        "printf {fd}>/dev/null -v 'a[x]' %s 1",
        // `{…}` that is not a descriptor name is a word (the option).
        "printf {$x}>/dev/null -v 'a[x]' %s 1",
        "printf {a,b}>/dev/null -v 'a[x]' %s 1",
        // A glued `&>` is the operator, the `&` is not part of the option.
        "printf -v&>/dev/null 'a[x]' %s 1",
        "test -v&>/dev/null 'a[x]'",
        "[ -v&>/dev/null 'a[x]' ]",
        "wait -p&>/dev/null 'a[x]'",
        "compgen -W&>/dev/null q x",
        // The brace word itself expands to the option.
        "printf {-v,}>/dev/null 'a[x]' %s 1",
        "wait {-p,}>/dev/null 'a[x]'",
        "compgen {-W,}>/dev/null q x",
        "complete {-W,}>/dev/null q cmd",
        "mapfile {-C,}>/dev/null id",
        "compgen -P>/dev/null -- -W q x",
        "mapfile -d>/dev/null -- -C id",
        "compgen -P 2>/dev/null -- -W q x",
        // A well-formed redirection in front of a glued one.
        "printf 2>/dev/null -v>/dev/null 'a[x]' %s 1",
        "test >/dev/null -v&>/dev/null 'a[x]'",
        "compgen 2>/dev/null -W>/dev/null q x",
        // A value-taking option in front of a glued redirection.
        "compgen -P -W>/dev/null q x",
        "compgen -o -W&>/dev/null q x",
        "compgen -P -v>/dev/null -W q x",
    ] {
        assert_never_autoexec(cmd).await;
        assert_confirm_parse_ambiguous(allow_printf_and_echo(), cmd).await;
        assert_confirm_parse_ambiguous(vec![allow_all()], cmd).await;
        let embedded = format!("watch {}", shell_words::quote(cmd));
        assert_never_autoexec(&embedded).await;
        assert_confirm_parse_ambiguous(vec![allow_all()], &embedded).await;
    }
}

/// Digits glued to an `&`-started redirection are a word for bash, but zsh and
/// mksh take them as a descriptor: they must not end the `printf` option scan.
#[tokio::test]
async fn test_adv_digits_before_ampersand_redirection_never_autoexec() {
    for cmd in [
        "printf 2&>/dev/null -v 'a[x]' %s 1",
        "printf 2&>>/dev/null -v 'a[x]' %s 1",
        "printf 12&>/dev/null -v 'a[x]' %s 1",
        "printf -v 2&>/dev/null 'a[x]' %s 1",
        "printf -v 2&>>/dev/null 'a[x]' %s 1",
        "printf -v 'a[x]' 2&>/dev/null %s 1",
    ] {
        assert_never_autoexec(cmd).await;
        let embedded = format!("watch {}", shell_words::quote(cmd));
        assert_never_autoexec(&embedded).await;
    }
}
