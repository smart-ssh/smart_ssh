//! `sudo`/`doas` options that take a value. The filter used to know only
//! `-u` and `-g`, so the value of any other such option was read as the
//! command and the real command behind it was not checked.

use super::*;
use crate::risk::RuleBasedRiskClassifier;

/// Each command with a value-taking option, and the same command without it.
const WITH_AND_WITHOUT_OPTION: [(&str, &str); 9] = [
    ("sudo -D /tmp rm -rf /", "sudo rm -rf /"),
    ("sudo -p x shutdown now", "sudo shutdown now"),
    ("sudo -h localhost rm -rf /srv", "sudo rm -rf /srv"),
    ("sudo -C 3 cat /etc/shadow", "sudo cat /etc/shadow"),
    ("sudo -R /mnt rm -rf /", "sudo rm -rf /"),
    ("sudo -T 5 reboot", "sudo reboot"),
    ("sudo --chdir /tmp rm -rf /", "sudo rm -rf /"),
    ("sudo --prompt x shutdown now", "sudo shutdown now"),
    ("doas -C /etc/doas.conf reboot", "doas reboot"),
];

/// Other spellings of options: attached values, clusters, abbreviated long
/// options, `--`, and options without a value whose lower-case letter takes
/// one.
const OTHER_OPTION_FORMS: [(&str, &str); 14] = [
    ("sudo -D/tmp rm -rf /", "sudo rm -rf /"),
    ("sudo --chdir=/tmp rm -rf /", "sudo rm -rf /"),
    ("sudo -SD /tmp rm -rf /", "sudo rm -rf /"),
    ("sudo -uD rm -rf /", "sudo rm -rf /"),
    ("sudo -nT 5 reboot", "sudo reboot"),
    ("sudo --chd /tmp rm -rf /", "sudo rm -rf /"),
    ("sudo --prom x shutdown now", "sudo shutdown now"),
    ("sudo --login-class x reboot", "sudo reboot"),
    ("sudo -c x reboot", "sudo reboot"),
    ("sudo -- rm -rf /", "sudo rm -rf /"),
    ("sudo -H rm -rf /", "sudo rm -rf /"),
    ("sudo -A reboot", "sudo reboot"),
    ("sudo -P cat /etc/shadow", "sudo cat /etc/shadow"),
    ("doas -a x reboot", "doas reboot"),
];

/// Quoted or escaped words: a value with a space is one word, and a quoted
/// option or wrapper is still an option or wrapper.
const QUOTED_WORDS: [(&str, &str); 11] = [
    ("sudo -p 'a b' rm -rf /", "sudo rm -rf /"),
    ("sudo --prompt='a b' shutdown now", "sudo shutdown now"),
    ("sudo -p'a b' cat /etc/shadow", "sudo cat /etc/shadow"),
    (r"sudo -p a\ b rm -rf /", "sudo rm -rf /"),
    ("sudo -D \"/tmp/a b\" rm -rf /", "sudo rm -rf /"),
    ("doas -a 'x y' reboot", "doas reboot"),
    ("sudo \"-D\" /tmp rm -rf /", "sudo rm -rf /"),
    ("'sudo' -T 5 reboot", "sudo reboot"),
    ("FOO='a b' rm -rf /", "rm -rf /"),
    ("sudo FOO='a b' rm -rf /", "sudo rm -rf /"),
    ("env FOO=\"a b\" reboot", "env reboot"),
];

/// A substitution or an ANSI-C string as the option value is that value, not
/// a missing one or the command. Such values add a Confirm of their own, so
/// the decision must be at least as strict as without the option.
const OPAQUE_VALUES: [(&str, &str); 15] = [
    ("sudo -D $(echo /tmp) rm -rf /", "sudo rm -rf /"),
    ("sudo -D `pwd` rm -rf /", "sudo rm -rf /"),
    ("sudo -D <(true) rm -rf /", "sudo rm -rf /"),
    ("sudo -u $(whoami) rm -rf /", "sudo rm -rf /"),
    ("sudo -p \"$(hostname): \" reboot", "sudo reboot"),
    (r"sudo -p $'a\' b' reboot", "sudo reboot"),
    ("sudo -D $(echo /tmp) shutdown now", "sudo shutdown now"),
    (
        "sudo -D $(echo /tmp) cat /etc/shadow",
        "sudo cat /etc/shadow",
    ),
    ("sudo -D `echo /tmp` reboot", "sudo reboot"),
    ("ls && sudo -D $(echo /tmp) reboot", "ls && sudo reboot"),
    ("sudo $(true)-D /tmp rm -rf /", "sudo rm -rf /"),
    ("$(true)sudo -D /tmp rm -rf /", "sudo rm -rf /"),
    ("`true`sudo -T 5 shutdown now", "sudo shutdown now"),
    ("sudo $(true)env rm -rf /", "sudo rm -rf /"),
    ("$(true)FOO=1 rm -rf /", "rm -rf /"),
];

/// Compares decision (under three policies) and risk of each pair.
pub(super) async fn mismatches(pairs: &[(&str, &str)]) -> Vec<String> {
    risk_mismatches(pairs, filter_mismatches(pairs).await)
}

/// Like `mismatches`, but compares only the filter decisions, not the risk
/// rating (for pairs the risk classifier deliberately rates differently).
pub(super) async fn filter_mismatches(pairs: &[(&str, &str)]) -> Vec<String> {
    let policies: [(&str, Vec<Rule>); 3] = [
        ("allow-all + deny-rm", vec![allow_all(), deny_rm()]),
        ("allow-all", vec![allow_all()]),
        ("no rules", vec![]),
    ];
    let mut mismatches = Vec::new();
    for &(with_option, without_option) in pairs {
        for (label, rules) in &policies {
            let eng = engine(rules.clone());
            let expected = eng.evaluate(without_option, &ctx()).await;
            let actual = eng.evaluate(with_option, &ctx()).await;
            if actual != expected {
                mismatches.push(format!(
                    "{with_option:?} under policy [{label}]: {actual:?}, expected {expected:?}"
                ));
            }
        }
    }
    mismatches
}

fn risk_mismatches(pairs: &[(&str, &str)], mut mismatches: Vec<String>) -> Vec<String> {
    for &(with_option, without_option) in pairs {
        let expected = RuleBasedRiskClassifier.classify(without_option);
        let actual = RuleBasedRiskClassifier.classify(with_option);
        let expected = (expected.server_risk, expected.data_risk);
        let actual = (actual.server_risk, actual.data_risk);
        if actual != expected {
            mismatches.push(format!(
                "{with_option:?} risk (server, data): {actual:?}, expected {expected:?}"
            ));
        }
    }
    mismatches
}

#[tokio::test]
async fn sec03_sudo_option_keeps_decision_and_risk() {
    let found = mismatches(&WITH_AND_WITHOUT_OPTION).await;
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[tokio::test]
async fn test_adv_sudo_option_forms_keep_decision_and_risk() {
    let found = mismatches(&OTHER_OPTION_FORMS).await;
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[tokio::test]
async fn test_adv_quoted_sudo_words_keep_decision_and_risk() {
    let found = mismatches(&QUOTED_WORDS).await;
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[tokio::test]
async fn test_adv_opaque_sudo_option_value_keeps_decision_and_risk() {
    let eng = engine(vec![allow_all(), deny_rm()]);
    for (with_option, without_option) in OPAQUE_VALUES {
        let decision = eng.evaluate(with_option, &ctx()).await;
        let expected = eng.evaluate(without_option, &ctx()).await;
        assert_eq!(
            decision.clone().stricter(expected),
            decision,
            "{with_option:?}: lower than without the option"
        );
        let risk = RuleBasedRiskClassifier.classify(with_option);
        let expected = RuleBasedRiskClassifier.classify(without_option);
        assert_eq!(
            (risk.server_risk, risk.data_risk),
            (expected.server_risk, expected.data_risk),
            "risk of {with_option:?}"
        );
    }
}
