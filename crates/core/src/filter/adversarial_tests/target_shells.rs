//! The filter reads a command as a POSIX shell does. An unquoted `(` or `)`
//! inside or as an argument is a syntax error there, while other shells give
//! it a meaning, so such a word needs a confirmation.

use super::*;

async fn assert_confirm_parse_ambiguous(cmd: &str) {
    let decision = engine(vec![allow_all()]).evaluate(cmd, &ctx()).await;
    assert!(
        matches!(&decision, Decision::Confirm { code, .. } if code == "FILTER_PARSE_AMBIGUOUS"),
        "{cmd:?}: expected Confirm (FILTER_PARSE_AMBIGUOUS), got {decision:?}"
    );
}

#[tokio::test]
async fn test_adv_a1_01_parenthesis_in_argument_never_autoexec() {
    for cmd in [
        "ls *(x)",
        "ls (a)",
        "ls a(b)",
        "echo (a)",
        "echo ((a))",
        "echo a)",
        "ls )",
        "ls x=(a)",
        "ls !(a)",
        "ls ${x}(a)",
        "declare -a x=(1 2)",
        "ls; echo (a)",
        "watch 'ls (a)'",
        "watch ls '(a)'",
        "ssh host 'ls (a)'",
    ] {
        assert_confirm_parse_ambiguous(cmd).await;
        assert_never_autoexec(cmd).await;
    }
}

/// Quoted or escaped parentheses are plain text in every shell, and the
/// POSIX constructs the filter already reads keep their verdicts.
#[tokio::test]
async fn test_adv_quoted_parentheses_keep_their_verdicts() {
    for cmd in ["echo '(a)'", "echo \"(a)\"", "echo \\(a\\)", "ls 'a(b)'"] {
        let decision = engine(vec![allow_all()]).evaluate(cmd, &ctx()).await;
        assert_eq!(decision, Decision::AutoExec, "{cmd:?}");
    }
    for cmd in ["(ls)", "ls | (cat)", "echo $(ls)", "diff <(ls) <(ls)"] {
        let decision = engine(vec![allow_all()]).evaluate(cmd, &ctx()).await;
        assert!(
            matches!(decision, Decision::Confirm { .. }),
            "{cmd:?}: {decision:?}"
        );
        let reason = format!("{decision:?}");
        assert!(
            !reason.contains(super::super::shell_lexer::ARGUMENT_PARENTHESIS),
            "{cmd:?}: {reason}"
        );
    }
}
