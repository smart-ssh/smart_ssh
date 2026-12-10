//! Issue #1982: rules, the hard blacklist and the risk rating see every word
//! in the form the shell passes to the program (quotes and escapes removed),
//! not only the command word.

use super::*;
use crate::filter::prefix_words::AnsiCReading;
use crate::filter::unquote::{unquote_all_words, unquote_words};
use crate::risk::{RiskLevel, RuleBasedRiskClassifier};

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

/// Spellings of `rm -rf /` where bash reads a locale string, masks an octal
/// or braced hex value to a byte, or ends a `$'…'` string at a decoded NUL.
const BASH_QUIRK_RM: [&str; 12] = [
    "rm -$'\\x72f /",
    "rm -r$'\\x66 /",
    "rm $\"-rf\"\\  /",
    "rm -$\"r\"\\f /",
    "rm -$'\\562'f /",
    "rm -r$'\\x{66}' /",
    "rm -r$'f\\0 x' $'\\x{2f}'",
    "rm -$'rf\\x00junk' $'\\x{12f}'",
    "rm -r$'f\\400' $'/\\0 junk'",
    "rm -r$'\\x{66}' $'/\\x00junk'",
    "rm -$'r'$'\\x66' $'/\\400'",
    "rm -$'r\\0'f /",
];

#[test]
fn unquote_all_words_follows_bash_quirks() {
    assert_eq!(unquote_all_words("a $\"b\"\\c"), "a bc");
    assert_eq!(unquote_all_words("$'\\562'"), "r");
    assert_eq!(unquote_all_words("$'\\x{41}'"), "A");
    assert_eq!(unquote_all_words("$'\\x{41'"), "A");
    assert_eq!(unquote_all_words("x$'a\\0b\\'c'd"), "xad");
    assert_eq!(unquote_all_words("$'\\x{4g}'"), "\u{4}g}");
}

#[test]
fn unquoted_forms_contain_the_nul_readings() {
    // bash ends the string at a NUL, zsh and tcsh the whole word, another
    // reading drops the NUL and goes on.
    let forms = crate::filter::unquoted_word_forms(&["x$'a\\0b'y z".to_string()]);
    assert!(forms.contains(&"xaby z".to_string()), "{forms:?}");
    assert!(forms.contains(&"xay z".to_string()), "{forms:?}");
    assert!(forms.contains(&"xa z".to_string()), "{forms:?}");
}

/// Spellings of `rm -rf <target>` per shell whose `$'…'` reading differs from
/// bash, each with the decoded part inside the option word (so the raw text
/// matches no pattern) and a shell that reads it differently from bash.
fn other_shell_rm(target: char) -> Vec<(AnsiCReading, String)> {
    let coded = format!("rm -r$'\\u{{66}}' {target}");
    vec![
        // zsh: `\x` without digits is a NUL, the C string ends there.
        (AnsiCReading::ZSH, format!("rm -rf$'\\x'junk {target}")),
        (AnsiCReading::ZSH, format!("rm -rf$'\\u'junk {target}")),
        // ksh93: nothing for a hex escape without digits, long hex, braces.
        (AnsiCReading::KSH93, format!("rm -r$'f\\x' {target}")),
        (AnsiCReading::KSH93, format!("rm -r$'\\x0066' {target}")),
        (AnsiCReading::KSH93, coded),
        // mksh: the plain letter, an overflowing byte ends the word.
        (AnsiCReading::MKSH, format!("rm -r$'\\x0066' {target}")),
        (
            AnsiCReading::MKSH_OVERFLOW,
            format!("rm -rf$'\\400'x {target}"),
        ),
        // A NUL that is dropped, the string goes on.
        (AnsiCReading::NUL_DROPPED, format!("rm -r$'\\0f' {target}")),
        // tcsh: a NUL ends the word.
        (AnsiCReading::TCSH, format!("rm -rf$'\\0'x {target}")),
    ]
}

#[test]
fn each_other_shell_row_needs_that_shells_reading() {
    for target in ['/', '~'] {
        for (reading, cmd) in other_shell_rm(target) {
            let want = format!("rm -rf {target}");
            assert_eq!(unquote_words(&cmd, reading), want, "{cmd:?}");
            assert_ne!(unquote_words(&cmd, AnsiCReading::BASH), want, "{cmd:?}");
            let forms = crate::filter::unquoted_word_forms(std::slice::from_ref(&cmd));
            assert!(forms.contains(&want), "{cmd:?}: {forms:?}");
        }
    }
}

/// Shells whose `$'…'` drops the backslash of an escape it does not know;
/// bash keeps it (`x\m`), so only these readings give `xm`.
const BACKSLASH_DROPPING: [AnsiCReading; 4] = [
    AnsiCReading::ZSH,
    AnsiCReading::KSH93,
    AnsiCReading::MKSH,
    AnsiCReading::TCSH,
];

#[tokio::test]
async fn unknown_escape_in_an_argument_is_matched_without_its_backslash() {
    let cmd = "rm -rf $'x\\m'";
    for reading in BACKSLASH_DROPPING {
        assert_eq!(unquote_words(cmd, reading), "rm -rf xm");
    }
    assert_eq!(unquote_words(cmd, AnsiCReading::BASH), "rm -rf x\\m");
    let deny = engine(vec![
        allow_all(),
        rule("deny-xm", "rm -rf xm", RuleAction::Deny, 0),
    ]);
    let decision = deny.evaluate(cmd, &ctx()).await;
    assert!(matches!(decision, Decision::Deny { .. }), "{decision:?}");
}

#[tokio::test]
async fn control_escape_does_not_take_the_closing_quote() {
    // `$'\\c'` is a complete string: the quote after `\\c` closes it, so the
    // `-r$'\\x66'` behind it is a word of its own and decodes to `-rf`.
    let deny = engine(vec![
        allow_all(),
        rule("deny-echo-rf", "echo * -rf /", RuleAction::Deny, 0),
    ]);
    let cmd = "echo $'\\c' -r$'\\x66' /";
    let decision = deny.evaluate(cmd, &ctx()).await;
    assert!(matches!(decision, Decision::Deny { .. }), "{decision:?}");
}

#[test]
fn unquoted_forms_contain_the_other_shell_readings() {
    let forms = |text: &str| crate::filter::unquoted_word_forms(&[text.to_string()]);
    let has = |text: &str, want: &str| {
        let forms = forms(text);
        assert!(forms.contains(&want.to_string()), "{text:?}: {forms:?}");
    };
    has("a$'\\q'", "aq");
    has("a$'\\q'", "a\\q");
    has("$'\\x0072m'", "rm");
    has("$'\\u{72}m'", "rm");
    has("a$'\\x'b", "axb");
    has("a$'\\0b'c d", "a d");
    // An unclosed `$'…'` is decoded as far as it is read.
    has("rm -$'\\x72f /", "rm -rf /");
    // The closing quote ends the string, not the `\c` escape.
    assert_eq!(unquote_all_words("x$'\\c'y"), "x\\cy");
    assert_eq!(unquote_all_words("$'a\\\\'b"), "a\\b");
    // A backslash in double quotes protects the quote while a word is dropped.
    assert_eq!(
        unquote_words("a$'\\0'\"\\\" b\" c", AnsiCReading::TCSH),
        "a c"
    );
}

#[tokio::test]
async fn other_shell_spellings_hit_deny_rule_blacklist_and_risk() {
    let deny = engine(vec![
        allow_all(),
        rule("deny-rf", "rm -rf *", RuleAction::Deny, 0),
    ]);
    let open = engine(vec![allow_all()]);
    for target in ['/', '~'] {
        for (_, cmd) in other_shell_rm(target) {
            let decision = deny.evaluate(&cmd, &ctx()).await;
            assert!(
                matches!(decision, Decision::Deny { .. }),
                "{cmd:?}: {decision:?}"
            );
            let trace = open.evaluate_explained(&cmd, &ctx()).await;
            assert!(
                trace.matched_hard_blacklist_entry.is_some(),
                "{cmd:?} missed the blacklist"
            );
            let risk = RuleBasedRiskClassifier.classify(&cmd);
            assert_eq!(risk.server_risk, RiskLevel::Red, "{cmd:?}: {risk:?}");
        }
    }
}

#[tokio::test]
async fn bash_quirk_spellings_hit_deny_rule_blacklist_and_risk() {
    let deny = engine(vec![
        allow_all(),
        rule("deny-rf", "rm -rf *", RuleAction::Deny, 0),
    ]);
    let open = engine(vec![allow_all()]);
    for cmd in BASH_QUIRK_RM {
        let decision = deny.evaluate(cmd, &ctx()).await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: {decision:?}"
        );
        let trace = open.evaluate_explained(cmd, &ctx()).await;
        assert!(
            trace.matched_hard_blacklist_entry.is_some(),
            "{cmd:?} missed the blacklist"
        );
        let risk = RuleBasedRiskClassifier.classify(cmd);
        assert_eq!(risk.server_risk, RiskLevel::Red, "{cmd:?}: {risk:?}");
    }
    let home = "rm -r$'f\\0x' ~";
    let trace = open.evaluate_explained(home, &ctx()).await;
    assert!(trace.matched_hard_blacklist_entry.is_some(), "{home:?}");
}

#[tokio::test]
async fn overlong_command_is_matched_with_the_nul_dropped_reading() {
    let padding = "a".repeat(DEFAULT_MAX_COMMAND_LENGTH + 4);
    let deny = engine(vec![
        allow_all(),
        rule("deny-rf", "rm -rf *", RuleAction::Deny, 0),
    ]);
    let open = engine(vec![allow_all()]);
    let command = format!("echo {padding}; rm -r$'\\0f' /");
    let decision = deny.evaluate(&command, &ctx()).await;
    assert!(matches!(decision, Decision::Deny { .. }), "{decision:?}");
    let trace = open.evaluate_explained(&command, &ctx()).await;
    assert!(trace.matched_hard_blacklist_entry.is_some(), "{trace:?}");
}
