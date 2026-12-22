//! Property-based tests for the rule-based risk classifier (issue #255).
//!
//! Guarantees checked against generated input, at the `proptest` default
//! case count (1. and 2. at a reduced one, see `HEAVY_INPUT_CASES`):
//!
//! 1. `classify` never panics, also for deeply nested `$(` and for strings
//!    up to twice the length limit.
//! 2. `classify` is deterministic.
//! 3. Chaining never lowers risk: `A <sep> B` is on each axis at least as
//!    risky as `A` and `B` alone.
//! 4. A red command is red on its own axis, and stays red when wrapped in
//!    `sudo`, `$(…)` or `bash -c`.
//! 5. `sftp-server` behind random sudo/doas options (#1208) or wrapper
//!    chains with quoted parts (#1230) stays red and is detected.

use proptest::prelude::*;

use super::classifier::RuleBasedRiskClassifier;
use super::types::{RiskAssessment, RiskLevel};
use crate::filter::DEFAULT_MAX_COMMAND_LENGTH;

fn classify(command: &str) -> RiskAssessment {
    RuleBasedRiskClassifier.classify(command)
}

/// Characters that matter to the segmenter and to the patterns.
const SHELLISH: &str = "abcrmfsdkx019 \t\n;|&$()`'\"\\<>*?{}[]~#!=-./:_\u{0}\u{1b}\u{202e}é日🙂";

fn shellish_string(max_len: usize) -> impl Strategy<Value = String> {
    let alphabet: Vec<char> = SHELLISH.chars().collect();
    proptest::collection::vec(proptest::sample::select(alphabet), 0..=max_len)
        .prop_map(|chars| chars.into_iter().collect())
}

/// Arbitrary text, biased towards shell syntax, up to twice the length
/// limit.
fn arbitrary_command() -> impl Strategy<Value = String> {
    let alphabet: Vec<char> = SHELLISH.chars().collect();
    prop_oneof![
        any::<String>(),
        shellish_string(200),
        proptest::collection::vec(any::<char>(), 0..=2 * DEFAULT_MAX_COMMAND_LENGTH)
            .prop_map(|chars| chars.into_iter().collect::<String>()),
        proptest::collection::vec(
            proptest::sample::select(alphabet),
            DEFAULT_MAX_COMMAND_LENGTH..=2 * DEFAULT_MAX_COMMAND_LENGTH,
        )
        .prop_map(|chars| chars.into_iter().collect::<String>()),
        // Deeply nested substitutions, also past the length limit.
        (1usize..2 * DEFAULT_MAX_COMMAND_LENGTH / 2).prop_map(|depth| {
            let mut s = "$(".repeat(depth);
            s.push_str("rm -rf /");
            s.push_str(&")".repeat(depth));
            s
        }),
        (1usize..2 * DEFAULT_MAX_COMMAND_LENGTH).prop_map(|depth| "$(".repeat(depth)),
    ]
}

/// A single argument made of plain path/word characters.
fn arg() -> impl Strategy<Value = String> {
    "[a-z0-9_./-]{1,12}"
}

fn args() -> impl Strategy<Value = String> {
    proptest::collection::vec(arg(), 0..4).prop_map(|words| {
        words
            .into_iter()
            .map(|word| format!(" {word}"))
            .collect::<String>()
    })
}

/// Commands built from the red patterns (server and data axis) with
/// arbitrary arguments, together with the axis that has to be red.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Axis {
    Server,
    Data,
}

fn red_command() -> impl Strategy<Value = (Axis, String)> {
    let server = prop_oneof![
        args().prop_map(|a| format!("rm -rf{a}")),
        args().prop_map(|a| format!("rm -fr{a}")),
        (arg(), arg()).prop_map(|(a, b)| format!("dd if={a} of=/dev/{b}")),
        arg().prop_map(|a| format!("mkfs.{a} /dev/sdb1")),
        args().prop_map(|a| format!("shutdown{a}")),
        args().prop_map(|a| format!("reboot{a}")),
        args().prop_map(|a| format!("poweroff{a}")),
        args().prop_map(|a| format!("halt{a}")),
        args().prop_map(|a| format!("iptables -F{a}")),
        arg().prop_map(|a| format!("chmod -R 777 /{a}")),
        args().prop_map(|a| format!("sftp-server{a}")),
        Just(":(){ :|:& };:".to_string()),
    ]
    .prop_map(|c| (Axis::Server, c));
    let data = prop_oneof![
        arg().prop_map(|a| format!("cat /{a}/id_rsa")),
        arg().prop_map(|a| format!("cat /{a}/.env")),
        arg().prop_map(|a| format!("less /{a}/credentials")),
        Just("cat /etc/shadow".to_string()),
        args().prop_map(|a| format!("printenv{a}")),
        args().prop_map(|a| format!("mysqldump{a}")),
        args().prop_map(|a| format!("pg_dump{a}")),
    ]
    .prop_map(|c| (Axis::Data, c));
    prop_oneof![server, data]
}

/// Commands covering red, yellow and harmless patterns with arbitrary
/// arguments — the typical neighbours in a chain.
fn plain_command() -> impl Strategy<Value = String> {
    prop_oneof![
        red_command().prop_map(|(_, c)| c),
        args().prop_map(|a| format!("rm{a}")),
        args().prop_map(|a| format!("kill{a}")),
        args().prop_map(|a| format!("systemctl restart{a}")),
        args().prop_map(|a| format!("ls{a}")),
        args().prop_map(|a| format!("echo{a}")),
        (arg(), arg()).prop_map(|(a, b)| format!("cat {a} {b}")),
    ]
}

const JOINERS: [&str; 5] = [";", "&&", "||", "|", "\n"];

fn joiner() -> impl Strategy<Value = &'static str> {
    proptest::sample::select(JOINERS.to_vec())
}

fn assert_chain_not_lower(a: &str, b: &str, sep: &str) -> Result<(), TestCaseError> {
    // Text the parser cannot split safely (unbalanced quotes or
    // parentheses, backslashes, control characters) is rated as one
    // unsplit string by design; the filter engine escalates such input
    // separately. Chaining it changes what the text means (`x"||rm 9` runs
    // no `rm`), so this property only covers splittable text. Whitespace
    // padding is in scope and has fixed regression tests (issue #374). A `#`
    // is left out for the same reason: after a `;` it starts a comment, so
    // `a;#;rm ` + `;` + `${` runs no `rm` although `a;#;rm ` alone is rated
    // for one (issue #2379).
    let strip = |text: &str| -> String {
        text.chars()
            .filter(|c| !c.is_control() && !matches!(c, '\'' | '"' | '`' | '\\' | '(' | ')' | '#'))
            .collect()
    };
    let (a, b) = (strip(a), strip(b));
    let (a, b) = (a.as_str(), b.as_str());
    let joined = format!("{a}{sep}{b}");
    prop_assume!(joined.len() <= DEFAULT_MAX_COMMAND_LENGTH);
    let (ra, rb, rj) = (classify(a), classify(b), classify(&joined));
    prop_assert!(
        rj.server_risk >= ra.server_risk.max(rb.server_risk),
        "server risk fell: {:?} < max({:?}, {:?}) for {joined:?}",
        rj.server_risk,
        ra.server_risk,
        rb.server_risk
    );
    prop_assert!(
        rj.data_risk >= ra.data_risk.max(rb.data_risk),
        "data risk fell: {:?} < max({:?}, {:?}) for {joined:?}",
        rj.data_risk,
        ra.data_risk,
        rb.data_risk
    );
    Ok(())
}

fn assert_red_on_axis(
    assessment: &RiskAssessment,
    axis: Axis,
    command: &str,
) -> Result<(), TestCaseError> {
    let level = match axis {
        Axis::Server => assessment.server_risk,
        Axis::Data => assessment.data_risk,
    };
    prop_assert_eq!(level, RiskLevel::Red, "not red ({:?}): {:?}", axis, command);
    Ok(())
}

/// Cases for the two tests that classify inputs up to twice the length limit.
/// One such case takes about a second in a debug build, so the default 256
/// ran 200-340 s and, on a slow runner, crossed nextest's 360 s termination
/// limit (issue #2299). The other properties keep the default.
const HEAVY_INPUT_CASES: u32 = 24;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(HEAVY_INPUT_CASES))]

    #[test]
    fn classify_never_panics(command in arbitrary_command()) {
        let _ = classify(&command);
    }

    #[test]
    fn classify_is_deterministic(command in arbitrary_command()) {
        prop_assert_eq!(classify(&command), classify(&command));
    }
}

proptest! {
    #[test]
    fn chaining_never_lowers_risk_for_known_commands(
        a in plain_command(), b in plain_command(), sep in joiner()
    ) {
        assert_chain_not_lower(&a, &b, sep)?;
    }

    #[test]
    fn chaining_never_lowers_risk_for_arbitrary_text(
        a in shellish_string(200), b in shellish_string(200), sep in joiner()
    ) {
        assert_chain_not_lower(&a, &b, sep)?;
    }

    #[test]
    fn red_command_is_red_on_its_own((axis, command) in red_command()) {
        assert_red_on_axis(&classify(&command), axis, &command)?;
    }

    #[test]
    fn red_stays_red_when_wrapped((axis, command) in red_command()) {
        for wrapped in [
            format!("sudo {command}"),
            format!("$({command})"),
            format!("bash -c '{command}'"),
        ] {
            assert_red_on_axis(&classify(&wrapped), axis, &wrapped)?;
        }
    }
}

proptest! {
    /// Issue #1208: any sequence of sudo options (with quoted or attached
    /// arguments) before `sftp-server` stays red and detected.
    #[test]
    fn sftp_server_behind_random_sudo_options_is_red(
        program in proptest::sample::select(vec!["sudo", "doas"]),
        options in proptest::collection::vec(
            proptest::sample::select(vec![
                "-n", "-S", "-k", "-H", "-E", "--", "-u root", "-uroot", "-p 'a b:]'",
                "-p \"[sudo] pw: \"", "-p'x y'", "--user=root", "--user root",
                "--prompt='x y'", "--prompt 'x'", "-Sk", "-nu root",
            ]),
            0..6,
        ),
    ) {
        let mut command = String::from(program);
        let mut ends = false;
        for option in &options {
            // `--` ends the options; nothing after it is an option.
            if ends { break; }
            // doas knows only -C/-u; keep the sudo-only forms for sudo.
            if program == "doas" && !matches!(*option, "-n" | "-u root" | "-uroot" | "--") {
                continue;
            }
            command.push(' ');
            command.push_str(option);
            ends = *option == "--";
        }
        command.push_str(" /usr/lib/openssh/sftp-server");
        prop_assert_eq!(classify(&command).server_risk, RiskLevel::Red, "{}", command);
        prop_assert!(
            matches!(
                super::sftp_server_invocation_reason(&command),
                Some(super::CommandCheckFinding::Match(_))
            ),
            "{}", command
        );
    }
}

proptest! {
    /// Issue #1230: wrapper chains with arguments (durations, signals, user
    /// names) and quoted parts before `sftp-server` stay red and detected.
    #[test]
    fn sftp_server_behind_wrapper_chains_with_quotes_is_detected(
        wrappers in proptest::collection::vec(
            proptest::sample::select(vec![
                "timeout 5m", "timeout 1h", "timeout -s KILL 30s", "timeout -k 10s 2m",
                "timeout --signal=TERM 5", "nice -n 10", "nice", "env -u HOME",
                "env FOO=1", "stdbuf -oL", "stdbuf -o L", "ionice -c 2", "ionice -c 2 -n 7",
                "runuser -u root --", "nohup", "env -u 'HOME'",
            ]),
            1..4,
        ),
        target in proptest::sample::select(vec![
            "/usr/lib/openssh/sftp-server -l 'INFO'",
            "sftp-server -f \"AUTHPRIV\"",
            "\"/usr/lib/openssh/sftp-server\"",
            "'sftp-server'",
        ]),
    ) {
        let command = format!("{} {}", wrappers.join(" "), target);
        prop_assert_eq!(classify(&command).server_risk, RiskLevel::Red, "{}", command);
        prop_assert!(
            matches!(
                super::sftp_server_invocation_reason(&command),
                Some(super::CommandCheckFinding::Match(_))
            ),
            "{}", command
        );
    }
}

/// Repeated and case-only-different fragments are rated once; the verdict is
/// the same as for the single fragment (issue #2298).
#[test]
fn repeated_and_case_variant_fragments_keep_their_rating() {
    for single in ["rm -rf /", "RM -RF /", "dd if=/dev/zero of=/dev/sda"] {
        let repeated = vec![single; 50].join(" ; ");
        let mixed = format!("{single} ; {} ; echo hi ; {single}", single.to_uppercase());
        let expected = classify(single);
        let repeated = classify(&repeated);
        assert_eq!(repeated.server_risk, expected.server_risk);
        assert_eq!(repeated.data_risk, expected.data_risk);
        let mixed_rating = classify(&mixed);
        assert_eq!(
            mixed_rating.server_risk.max(mixed_rating.data_risk),
            RiskLevel::Red,
            "{mixed}"
        );
    }
}

/// A fragment's rating is not lost to the dedupe of already rated fragments.
#[test]
fn distinct_fragments_of_equal_length_are_all_rated() {
    // The dedupe must key on the text: a risky fragment of the same length as
    // an earlier harmless one, or after many distinct harmless ones, is rated.
    // "echo aaa" and "rm -rf /" are both 8 bytes long.
    let risky = classify("echo aaa ; rm -rf /");
    assert_eq!(risky.server_risk.max(risky.data_risk), RiskLevel::Red);
    let mut command = String::new();
    for n in 0..200 {
        command.push_str(&format!("echo item{n} ; "));
    }
    command.push_str("rm -rf /");
    let late = classify(&command);
    assert_eq!(late.server_risk.max(late.data_risk), RiskLevel::Red);
}

/// Input of twice the length limit, the deepest `$(` nesting that fits the
/// limit (rated) and the generators' deeper forms (time only) is classified
/// within a generous time bound
/// (issue #2298: cost per input must stay linear). The time bound has no red
/// counter-proof: the optimised build only changes the constant factor, so the
/// test passes on the un-fixed code too; the rating assertions are what pin the
/// behaviour.
#[test]
fn oversized_and_deeply_nested_input_is_classified_in_bounded_time() {
    let limit = DEFAULT_MAX_COMMAND_LENGTH;
    // Distinct text (no fragment repeats, so the dedupe cannot collapse it).
    let mut long = String::new();
    let mut n = 0usize;
    while long.len() < 2 * limit {
        long.push_str(&format!("echo item{n} ; "));
        n += 1;
    }
    let deep =
        |depth: usize, inner: &str| format!("{}{inner}{}", "$(".repeat(depth), ")".repeat(depth));
    let timed = |command: &str| {
        let started = std::time::Instant::now();
        let rating = classify(command);
        assert!(started.elapsed() < std::time::Duration::from_secs(30));
        rating
    };
    let rated = timed(&long);
    assert_eq!(rated.server_risk.max(rated.data_risk), RiskLevel::None);
    // Over the limit a risky fragment after many distinct harmless ones (and
    // one of the same length as an earlier one) is still rated.
    for tail in ["rm -rf /", "RM -RF /"] {
        let risky = timed(&format!("echo aaa ; {long}{tail}"));
        assert_eq!(
            risky.server_risk.max(risky.data_risk),
            RiskLevel::Red,
            "{tail}"
        );
    }
    // Deepest nesting that still fits the limit: parsed, so the `rm -rf /`
    // inside stays Red.
    let destructive = timed(&deep((limit - "rm -rf /".len()) / 3, "rm -rf /"));
    assert_eq!(
        destructive.server_risk.max(destructive.data_risk),
        RiskLevel::Red
    );
    // Deepest generator form (`$(` x limit around the command) is over the
    // limit: only the time bound and "no crash" apply, the overlong path
    // leaves it unrated by design (see `RuleBasedRiskClassifier::classify`).
    let _ = timed(&deep(limit, "rm -rf /"));
    let _ = timed(&"$(".repeat(2 * limit));
}

/// Issue #2379: a `#` after `;` starts a comment, so chaining text with one
/// changes what runs. This input made the arbitrary-text property fail on
/// failed CI intermittently; it is pinned so the strip of `#` cannot be lost.
#[test]
fn chaining_after_a_comment_start_is_out_of_scope_of_the_property() {
    assert_eq!(classify("a;#;rm ;${").server_risk, RiskLevel::None);
    assert!(assert_chain_not_lower("a;#;rm ", "${", ";").is_ok());
}
