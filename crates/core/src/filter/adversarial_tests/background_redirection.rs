//! `&>` is one operator for bash; dash, posh and some ksh versions read a
//! background `&` and then `>`, so the words after the target are a command
//! of their own there (Spec 0002, Abschnitt 4).

use super::*;
use crate::filter::split_top_level_segments;
use crate::risk::{RiskLevel, RuleBasedRiskClassifier};

#[tokio::test]
async fn test_adv_words_after_a_background_redirection_never_autoexec() {
    let eng = engine(vec![rule("all", "*", RuleAction::Allow, 0)]);
    for cmd in [
        "ls &>/dev/null echo a",
        "ls &> /dev/null echo a",
        "ls &>\t/dev/null\techo a",
        "ls&>/dev/null echo a",
        "ls 2&>/dev/null echo a",
        "ls -l &>/dev/null -a",
        "ls &>/dev/null 2>&1 echo a",
        "ls &>/dev/null 2>/dev/null echo a",
        "ls &>/dev/null </dev/null echo a",
        "ls &>/dev/null A=1",
        "ls &>/dev/null \"echo\" a",
        "ls &>/dev/null $X",
        "ls &>/dev/null echo a &>/dev/null",
        "ls &>/dev/null &>/dev/null echo a",
        "&>/dev/null echo a",
        "true; ls &>/dev/null echo a | cat",
        "sudo ls &>/dev/null echo a",
        "watch 'ls &>/dev/null echo a'",
        "ls &>>/dev/null echo a",
        "ls &>/tmp/x echo a",
        "ls >&/dev/null echo a",
    ] {
        let decision = eng.evaluate(cmd, &ctx()).await;
        assert!(
            matches!(decision, Decision::Confirm { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
}

#[tokio::test]
async fn test_adv_words_after_a_background_redirection_hit_deny_rule() {
    for cmd in [
        "ls &>/dev/null rm -rf /srv",
        "ls &> /dev/null rm -rf /srv",
        "ls &>/dev/null 2>&1 rm -rf /srv",
        "ls &>/dev/null echo a &>/dev/null rm -rf /srv",
        "ls &>/dev/null echo a; ls &>/dev/null sudo rm -rf /srv | cat",
        "ls &>/dev/null 'rm' -rf /srv",
        "echo $(ls &>/dev/null rm -rf /srv)",
        "sh -c 'ls &>/dev/null rm -rf /srv'",
        "ls &>>/dev/null rm -rf /srv",
        "ls &>\"/tmp/a b\" rm -rf /srv",
        "ls |& rm -rf /srv",
    ] {
        assert_denied_by_rm_rule(cmd).await;
    }
}

#[tokio::test]
async fn test_adv_words_after_a_background_redirection_hit_blacklist_and_risk() {
    let eng = engine(vec![rule("all", "*", RuleAction::Allow, 0)]);
    for cmd in [
        "ls &>/dev/null rm -rf /",
        "rm -rf / &>/dev/null -v",
        "ls &>>/tmp/x rm -rf /",
    ] {
        let trace = eng.evaluate_explained(cmd, &ctx()).await;
        assert!(trace_has_blacklist_entry(&trace), "{cmd:?}: {trace:?}");
    }
    let risk = RuleBasedRiskClassifier.classify("ls &>/dev/null shutdown -h now");
    assert_eq!(risk.server_risk, RiskLevel::Red);
}

/// Without a word after it, no shell runs anything more: the decision and
/// the segments stay as they are.
#[tokio::test]
async fn test_adv_background_redirection_at_the_end_stays_autoexec() {
    let eng = engine(vec![rule("ls", "ls *", RuleAction::Allow, 0)]);
    for (cmd, segments) in [
        ("ls &>/dev/null", 1),
        ("ls -l &> /dev/null", 1),
        ("ls -l &>/dev/null 2>&1", 1),
        ("ls -l &>/dev/null </dev/null", 1),
        ("ls -l &>/dev/null; ls -a", 2),
        ("ls -l &>/dev/null && ls -a", 2),
        ("ls -l &>/dev/null || ls -a", 2),
        ("ls -l &>/dev/null | ls -a", 2),
        ("ls -l &>/dev/null & ls -a", 2),
        ("ls -l &>/dev/null\nls -a", 2),
        ("ls '&>/dev/null' a", 1),
        ("ls -l >/dev/null -a", 1),
    ] {
        assert_eq!(eng.evaluate(cmd, &ctx()).await, Decision::AutoExec, "{cmd}");
        let found = split_top_level_segments(cmd).unwrap_or_default();
        assert_eq!(found.len(), segments, "{cmd}: {found:?}");
    }
}
