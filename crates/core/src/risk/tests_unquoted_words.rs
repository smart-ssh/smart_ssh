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
fn separately_quoted_options_rate_like_the_plain_options() {
    let plain = RuleBasedRiskClassifier.classify("rm -r -f /");
    let rated = RuleBasedRiskClassifier.classify("rm '-r' \"-f\" /");
    assert_eq!(rated.server_risk, plain.server_risk);
    assert_eq!(rated.data_risk, plain.data_risk);
    assert!(rated.server_risk > RiskLevel::None);
}
