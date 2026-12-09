//! Chaining never lowers the risk rating: fixed cases the property tests
//! found (`property_tests::chaining_never_lowers_risk_for_arbitrary_text`).

use super::classifier::RuleBasedRiskClassifier;
use super::types::{RiskAssessment, RiskLevel};

fn classify(command: &str) -> RiskAssessment {
    RuleBasedRiskClassifier.classify(command)
}

// --- Issue #374: whitespace-padded segments in a chain -----------------

#[test]
fn chaining_whitespace_padded_segment_never_lowers_risk() {
    // Failing proptest case: `rm  ` alone matches `rm *`, but inside a
    // chain the segment is trimmed to `rm`.
    let alone = classify("rm  ");
    let chained = classify("a ;rm  ");
    assert!(alone.server_risk > RiskLevel::None);
    assert!(chained.server_risk >= alone.server_risk);
    assert!(chained.data_risk >= alone.data_risk);
}

#[test]
fn chaining_trailing_space_glob_commands_never_lower_risk() {
    for word in ["rm", "kill", "env", "printenv"] {
        for sep in [";", "&&", "||", "|", "\n"] {
            let part = format!("{word}  ");
            let alone = classify(&part);
            let chained = classify(&format!("a {sep}{part}"));
            assert!(
                chained.server_risk >= alone.server_risk && chained.data_risk >= alone.data_risk,
                "risk fell for {word:?} after {sep:?}"
            );
        }
    }
}

// --- Issue #433: unsplittable tail (here-doc operator) after a command ---

#[test]
fn chaining_command_with_unterminated_heredoc_never_lowers_risk() {
    let alone = classify("rm");
    assert!(alone.server_risk > RiskLevel::None);
    for tail in ["<<", "<", "<<-"] {
        for sep in [";", "&&", "||", "|", "\n"] {
            let joined = format!("rm{sep}{tail}");
            let chained = classify(&joined);
            assert!(
                chained.server_risk >= alone.server_risk && chained.data_risk >= alone.data_risk,
                "risk fell for {joined:?}: {chained:?}"
            );
        }
    }
}

#[test]
fn heredoc_fragments_never_lower_risk_for_red_commands() {
    let alone = classify("shutdown now");
    let chained = classify("shutdown now;<<");
    assert_eq!(alone.server_risk, RiskLevel::Red);
    assert_eq!(chained.server_risk, RiskLevel::Red);
}

// --- Text of a parameter expansion in a chain ----------------------------

#[test]
fn chaining_into_a_parameter_expansion_never_lowers_risk() {
    // Failing proptest case: `${a;rm;}` was read as one parameter
    // expansion, so the `rm` of `rm;}` was not classified.
    let alone = classify("rm;}");
    assert!(alone.server_risk > RiskLevel::None);
    for head in ["${a", "${a-", "${a:-", "${", "${#a"] {
        for sep in [";", "&&", "||", "|", "\n"] {
            let joined = format!("{head}{sep}rm;}}");
            let chained = classify(&joined);
            assert!(
                chained.server_risk >= alone.server_risk && chained.data_risk >= alone.data_risk,
                "risk fell for {joined:?}: {chained:?}"
            );
        }
    }
}

// --- Issue #1962: commands behind shell syntax ---------------------------

#[test]
fn rating_sees_the_command_behind_reserved_words_and_redirections() {
    for command in [
        "if true; then reboot; fi",
        "! reboot",
        ">/dev/null reboot",
        "<&0 reboot",
        "f ( ) { reboot; }",
        "echo hi &>/dev/null reboot",
        "coproc reboot",
    ] {
        assert_eq!(classify(command).server_risk, RiskLevel::Red, "{command:?}");
    }
}

#[test]
fn rating_is_red_when_the_syntax_exceeds_what_is_read() {
    let padded = format!("{}echo hi", "! ".repeat(100));
    assert_eq!(classify(&padded).server_risk, RiskLevel::Red);
}

#[test]
fn rating_sees_substitutions_in_a_case_body() {
    // The lexer gives up on the whole `case` segment (the `)` of the
    // pattern), so only the body read out of it shows the substitution.
    for command in [
        "case x in x) echo $(reboot) ;; esac",
        "case x in x) echo `reboot` ;; esac",
        "case x in a) :;; x) echo $(reboot) ;; esac",
    ] {
        assert_eq!(classify(command).server_risk, RiskLevel::Red, "{command:?}");
    }
}

/// The commands behind shell syntax are read up to `ANALYSIS_MAX_BYTES`, as
/// in the filter engine; over it the rating reads the text as it does
/// without them, so its run time stays bounded.
#[test]
fn rating_reads_commands_behind_syntax_only_up_to_the_analysis_limit() {
    let limit = crate::filter::ANALYSIS_MAX_BYTES;
    let padded = |len: usize| {
        let head = "! reboot; echo ";
        format!("{head}{}", "a".repeat(len - head.len()))
    };
    assert_eq!(classify(&padded(limit)).server_risk, RiskLevel::Red);
    let over = padded(limit + 1);
    let segments = crate::filter::segment_command(&over);
    assert!(!segments.iter().any(|s| s == "reboot"), "{segments:?}");
    assert!(crate::filter::segment_command(&padded(limit))
        .iter()
        .any(|s| s == "reboot"));
}
