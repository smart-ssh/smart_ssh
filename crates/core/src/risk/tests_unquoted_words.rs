//! Issue #1982: the risk rating matches every word without quotes and
//! escapes, as the shell passes it to the program.

use super::classifier::RuleBasedRiskClassifier;
use super::types::RiskLevel;

#[test]
fn quoted_or_escaped_rm_options_rate_like_the_plain_option() {
    let plain = RuleBasedRiskClassifier.classify("rm -rf /");
    assert_eq!(plain.server_risk, RiskLevel::Red);
    for cmd in [
        "rm -r'f' /",
        "rm -r\"f\" /",
        "rm '-rf' /",
        "rm -\\rf /",
        "rm -r\\f /",
        "rm -$'r'f /",
        "sudo rm -r'f' /",
    ] {
        let rated = RuleBasedRiskClassifier.classify(cmd);
        assert_eq!(rated.data_risk, plain.data_risk, "{cmd:?}");
        assert_eq!(rated.server_risk, plain.server_risk, "{cmd:?}");
    }
}

#[test]
fn every_quoted_rm_spelling_is_red_for_root_and_home() {
    for target in ["/", "~"] {
        let plain = RuleBasedRiskClassifier.classify(&format!("rm -rf {target}"));
        assert_eq!(plain.server_risk, RiskLevel::Red, "{target}");
        for cmd in [
            "rm -r'f' T",
            "rm -r\"f\" T",
            "rm '-rf' T",
            "rm \"-rf\" T",
            "rm -\\rf T",
            "rm -r\\f T",
            "rm -$'r'f T",
            "rm -$'\\x72'f T",
        ] {
            let cmd = cmd.replace('T', target);
            let rated = RuleBasedRiskClassifier.classify(&cmd);
            assert_eq!(rated.server_risk, plain.server_risk, "{cmd:?}");
            assert_eq!(rated.data_risk, plain.data_risk, "{cmd:?}");
        }
    }
}
