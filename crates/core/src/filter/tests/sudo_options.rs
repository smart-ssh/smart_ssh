//! `sudo`/`doas` prefixes and their options. Issue #1208: an option with a
//! value never changes the filter decision or the risk rating of the command
//! behind it.

use super::*;

#[tokio::test]
async fn test_sudo_prefix_sets_elevated_flag() {
    let (elevated, rest) = super::super::parser::detect_elevation("sudo apt update");
    assert!(elevated);
    assert_eq!(rest, "apt update");

    let (elevated_doas, rest_doas) = super::super::parser::detect_elevation("doas apt update");
    assert!(elevated_doas);
    assert_eq!(rest_doas, "apt update");

    let (elevated_none, rest_none) = super::super::parser::detect_elevation("apt update");
    assert!(!elevated_none);
    assert_eq!(rest_none, "apt update");
}

/// Asserts that `cmd` gets the same filter decision (with a Deny rule
/// `rm *` and with the hard blacklist only) and the same risk rating as
/// `plain`, the same command without the `sudo`/`doas` option.
async fn assert_same_decision_and_risk(pairs: &[(&str, &str)]) {
    use crate::risk::RuleBasedRiskClassifier;

    let deny_rm = engine(vec![glob_rule(
        "deny-rm",
        "rm *",
        RuleAction::Deny,
        Scope::Global,
        100,
    )]);
    let blacklist_only = engine(vec![]);
    for (cmd, plain) in pairs {
        for eng in [&deny_rm, &blacklist_only] {
            assert_eq!(
                eng.evaluate(cmd, &ctx("srv1", &[])).await,
                eng.evaluate(plain, &ctx("srv1", &[])).await,
                "{cmd:?} vs. {plain:?}"
            );
        }
        let with_option = RuleBasedRiskClassifier.classify(cmd);
        let without = RuleBasedRiskClassifier.classify(plain);
        assert_eq!(
            (with_option.server_risk, with_option.data_risk),
            (without.server_risk, without.data_risk),
            "{cmd:?} vs. {plain:?}"
        );
    }
}

/// Every `sudo`/`doas` option that takes a value hides its argument, not the
/// command behind it: Deny rules, the hard blacklist and the risk rating
/// see the same command as without the option.
#[tokio::test]
async fn sudo_option_with_value_keeps_decision_and_risk() {
    assert_same_decision_and_risk(&[
        ("sudo -D /tmp rm -rf /", "sudo rm -rf /"),
        ("sudo -p x rm -rf /", "sudo rm -rf /"),
        ("sudo -h host rm -rf /", "sudo rm -rf /"),
        ("sudo -C 3 rm -rf /", "sudo rm -rf /"),
        ("sudo -R /x rm -rf /", "sudo rm -rf /"),
        ("sudo -T 5 reboot", "sudo reboot"),
        ("sudo --chdir /tmp rm -rf /", "sudo rm -rf /"),
        ("sudo --prompt x shutdown now", "sudo shutdown now"),
        ("doas -C /etc/doas.conf reboot", "doas reboot"),
    ])
    .await;
}

/// Attached arguments, option clusters, `--` and case variants of the
/// options above resolve to the same command as well.
#[tokio::test]
async fn test_sudo_option_variants_keep_decision_and_risk() {
    assert_same_decision_and_risk(&[
        ("sudo -D/tmp rm -rf /", "sudo rm -rf /"),
        ("sudo --chdir=/tmp rm -rf /", "sudo rm -rf /"),
        ("sudo -uroot rm -rf /", "sudo rm -rf /"),
        ("sudo -Su root rm -rf /", "sudo rm -rf /"),
        ("sudo -nD /tmp rm -rf /", "sudo rm -rf /"),
        ("sudo -E -p x -T 5 rm -rf /", "sudo rm -rf /"),
        ("sudo -U alice -u bob reboot", "sudo reboot"),
        ("sudo --command-timeout 5 reboot", "sudo reboot"),
        ("sudo --PROMPT x reboot", "sudo reboot"),
        ("sudo -p x -- rm -rf /", "sudo rm -rf /"),
        ("SUDO -D /tmp rm -rf /", "sudo rm -rf /"),
        ("/usr/bin/sudo -D /tmp rm -rf /", "sudo rm -rf /"),
        ("env sudo -D /tmp rm -rf /", "env sudo rm -rf /"),
        ("sudo -D /tmp sudo -p x rm -rf /", "sudo rm -rf /"),
        ("doas -u root -C /etc/doas.conf rm -rf /", "doas rm -rf /"),
        ("ls && sudo -D /tmp rm -rf /", "ls && sudo rm -rf /"),
    ])
    .await;
}
