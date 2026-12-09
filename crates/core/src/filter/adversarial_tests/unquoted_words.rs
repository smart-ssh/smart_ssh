//! Issue #1982: rules, the hard blacklist and the risk rating see every word
//! in the form the shell passes to the program (quotes and escapes removed),
//! not only the command word.

use super::*;
use crate::filter::unquote::unquote_all_words;

/// Spellings of `-rf` and `-r -f` with quoting inside the option word.
const QUOTED_RM_OPTIONS: [&str; 8] = [
    "rm -r'f' /",
    "rm -r\"f\" /",
    "rm '-rf' /",
    "rm \"-rf\" /",
    "rm -\\rf /",
    "rm -r\\f /",
    "rm -$'r'f /",
    "rm '-r' '-f' /",
];

#[test]
fn unquote_all_words_removes_quotes_and_escapes_per_word() {
    assert_eq!(unquote_all_words("rm -r'f' \"/\""), "rm -rf /");
    assert_eq!(unquote_all_words("a\\ b c"), "a b c");
    assert_eq!(unquote_all_words("a '' b"), "a b");
    assert_eq!(
        unquote_all_words("echo \"a\\\"b\" 'c\\d'"),
        "echo a\"b c\\d"
    );
    assert_eq!(unquote_all_words("x $'y' $\"z\""), "x y z");
    // An expansion keeps its text; an open quote runs to the end.
    assert_eq!(unquote_all_words("rm -\"$F\" 'a"), "rm -$F a");
}

#[tokio::test]
async fn allow_rm_deny_stays_denied_when_the_option_word_is_quoted() {
    let eng = engine(vec![
        rule("allow-rm", "rm *", RuleAction::Allow, 100),
        rule("deny-rf", "rm -rf *", RuleAction::Deny, 0),
    ]);
    for cmd in QUOTED_RM_OPTIONS
        .iter()
        .filter(|cmd| !cmd.contains("'-r' "))
    {
        let decision = eng.evaluate(cmd, &ctx()).await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
}

#[tokio::test]
async fn hard_blacklist_matches_quoted_rm_options() {
    let eng = engine(vec![allow_all()]);
    for cmd in QUOTED_RM_OPTIONS {
        for target in ["/", "~"] {
            let cmd = cmd.replace('/', target);
            let trace = eng.evaluate_explained(&cmd, &ctx()).await;
            assert!(
                trace.matched_hard_blacklist_entry.is_some(),
                "{cmd:?} missed the blacklist"
            );
            assert!(!matches!(trace.decision, Decision::AutoExec), "{cmd:?}");
        }
    }
}

#[tokio::test]
async fn deny_find_delete_matches_quoted_action() {
    let eng = engine(vec![
        rule("allow-find", "find *", RuleAction::Allow, 100),
        rule("deny-del", "find *-delete*", RuleAction::Deny, 0),
    ]);
    for cmd in [
        "find / -de'lete'",
        "find / -\"delete\"",
        "find / -del\\ete",
        "find / '-delete'",
    ] {
        let decision = eng.evaluate(cmd, &ctx()).await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
    let plain = eng.evaluate("find / -name x", &ctx()).await;
    assert!(matches!(plain, Decision::AutoExec), "{plain:?}");
}

#[tokio::test]
async fn deny_systemctl_stop_matches_quoted_subcommand() {
    let eng = engine(vec![
        allow_all(),
        rule("deny-stop", "systemctl stop *", RuleAction::Deny, 0),
    ]);
    for cmd in [
        "systemctl st'op' nginx",
        "systemctl \"stop\" nginx",
        "systemctl s\\top nginx",
    ] {
        let decision = eng.evaluate(cmd, &ctx()).await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
}

#[tokio::test]
async fn hard_blacklist_matches_quoted_reboot_subcommand() {
    let eng = engine(vec![allow_all()]);
    for cmd in [
        "systemctl re'boot'",
        "systemctl \"reboot\"",
        "systemctl rebo\\ot",
    ] {
        let trace = eng.evaluate_explained(cmd, &ctx()).await;
        assert!(trace.matched_hard_blacklist_entry.is_some(), "{cmd:?}");
    }
}

#[tokio::test]
async fn quoted_arguments_do_not_widen_allow_rules() {
    // Allow rules still see the text as written: a quote that makes the
    // command differ from the rule must not gain an AutoExec.
    let eng = engine(vec![rule("allow", "ls -l", RuleAction::Allow, 0)]);
    let decision = eng.evaluate("ls -'l'", &ctx()).await;
    assert!(!matches!(decision, Decision::AutoExec), "{decision:?}");
}

#[test]
fn unquote_all_words_decodes_ansi_c_escapes() {
    assert_eq!(unquote_all_words("rm -$'\\x72'f /"), "rm -rf /");
    assert_eq!(
        unquote_all_words("$'\\162\\x6d' -rf $'\\u002f'"),
        "rm -rf /"
    );
    assert_eq!(unquote_all_words("a$'\\'b'c"), "a'bc");
    assert_eq!(unquote_all_words("x $'\\q'"), "x \\q");
}

/// Spellings of `rm -rf /` with escapes decoded inside `$'…'`.
const ANSI_C_RM: [&str; 4] = [
    "rm -$'\\x72'f /",
    "rm $'\\055rf' /",
    "$'\\x72m' -rf /",
    "rm -rf $'\\x2f'",
];

#[tokio::test]
async fn ansi_c_escapes_are_matched_decoded_and_stay_confirm() {
    let deny = engine(vec![
        allow_all(),
        rule("deny-rf", "rm -rf *", RuleAction::Deny, 0),
    ]);
    let open = engine(vec![allow_all()]);
    for cmd in ANSI_C_RM {
        let decision = deny.evaluate(cmd, &ctx()).await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: {decision:?}"
        );
        for target in ["/", "~"] {
            let cmd = cmd
                .replace("$'\\x2f'", target)
                .replace(" /", &format!(" {target}"));
            let trace = open.evaluate_explained(&cmd, &ctx()).await;
            assert!(
                trace.matched_hard_blacklist_entry.is_some(),
                "{cmd:?} missed the blacklist"
            );
            assert!(
                matches!(trace.decision, Decision::Confirm { .. }),
                "{cmd:?}"
            );
        }
    }
    // Not analysable text keeps its Confirm floor without a matching rule.
    let decision = open.evaluate("echo $'\\x68i'", &ctx()).await;
    assert!(matches!(decision, Decision::Confirm { .. }), "{decision:?}");
}

#[tokio::test]
async fn overlong_command_is_matched_without_quotes() {
    let padding = "a".repeat(DEFAULT_MAX_COMMAND_LENGTH + 4);
    let deny = engine(vec![
        allow_all(),
        rule("deny-rm", "docker rm *", RuleAction::Deny, 0),
    ]);
    let command = format!("echo {padding}; docker \"rm\" -f prod");
    let decision = deny.evaluate(&command, &ctx()).await;
    assert!(matches!(decision, Decision::Deny { .. }), "{decision:?}");
    let open = engine(vec![allow_all()]);
    let trace = open
        .evaluate_explained(&format!("echo {padding}; rm -r'f' /"), &ctx())
        .await;
    assert!(trace.matched_hard_blacklist_entry.is_some(), "{trace:?}");
}

#[tokio::test]
async fn unclear_command_is_matched_without_quotes() {
    // A control character makes the command ambiguous. The reading with
    // separators inside quotes kept in the word is matched too.
    let deny = engine(vec![
        allow_all(),
        rule("deny-rf", "rm -rf;*", RuleAction::Deny, 0),
    ]);
    let decision = deny.evaluate("ls\u{7}; rm -r\"f;\" /", &ctx()).await;
    assert!(matches!(decision, Decision::Deny { .. }), "{decision:?}");
}
