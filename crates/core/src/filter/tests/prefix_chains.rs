//! `sudo`/`doas`, wrapper and assignment prefixes are stripped in one pass
//! over the words where the text allows it (`parser::strip_prefixes`), so a
//! long chain (`env env … rm`) takes linear time. The result is the same as
//! stripping one prefix after the other and reading the rest again.

use super::super::parser::resolve_effective_command;
use super::super::prefix_strip::{strip_one_elevation_wrapper_or_assignment, strip_prefixes};

/// The prefixes stripped one after the other, the rest read again each time.
fn reference_strip_prefixes(normalized: &str) -> String {
    let mut current = normalized.to_string();
    loop {
        let stripped = strip_one_elevation_wrapper_or_assignment(&current);
        if stripped == current {
            return current;
        }
        current = stripped;
    }
}

const PREFIXES: &[&str] = &[
    "sudo",
    "sudo -u root",
    "sudo -p 'a b'",
    "doas -u root",
    "env",
    "env -i",
    "/usr/bin/env",
    "nice -n 5",
    "timeout 5",
    "FOO=1",
    "A='x y'",
    "B=\"a;b\"",
    "$(true)",
    "--",
    "'sudo'",
    "env 'A=1",
    "sudo -p \"a b",
    "env -u $(x",
    "FOO=`x",
];

const SEPARATORS: &[&str] = &[" ", "  ", "\t", "\u{a0}"];

const TAILS: &[&str] = &[
    "rm -rf /",
    "",
    "  ls  -la ",
    "'rm' x",
    "# rm -rf /",
    "\"unclosed",
    "rm '",
    "rm $(x",
    "rm `x",
];

#[test]
fn strip_prefixes_matches_stripping_one_prefix_after_the_other() {
    let mut inputs = Vec::new();
    for a in PREFIXES {
        for b in PREFIXES {
            for c in ["", "env", "sudo -u root", "X=1"] {
                for sep in SEPARATORS {
                    for tail in TAILS {
                        let words: Vec<&str> = [*a, *b, c, *tail]
                            .into_iter()
                            .filter(|w| !w.is_empty())
                            .collect();
                        inputs.push(words.join(sep));
                        inputs.push(format!("{} {tail}", [*a, *b, c].join(sep)));
                    }
                }
            }
        }
    }
    for input in &inputs {
        assert_eq!(
            strip_prefixes(input),
            reference_strip_prefixes(input),
            "{input:?}"
        );
    }
}

#[test]
fn long_prefix_chain_resolves_to_the_command_behind_it() {
    let cmd = format!("{}'sudo' rm -rf /", "FOO=$( ".repeat(40));
    assert_eq!(strip_prefixes(&cmd), reference_strip_prefixes(&cmd));
    assert_eq!(resolve_effective_command(&cmd), "rm -rf /");
    let cmd = format!("{}rm -rf /", "env ".repeat(20_000));
    assert_eq!(resolve_effective_command(&cmd), "rm -rf /");
    let cmd = format!("{}rm -rf /", "sudo -u root FOO=1 nice -n 5 ".repeat(5_000));
    assert_eq!(resolve_effective_command(&cmd), "rm -rf /");
}

/// A long prefix chain whose text has an unclosed quote or substitution,
/// also inside `bash -c "…"` and over the length limit, is read in linear
/// time by the filter and the risk classifier. Each takes about a second at
/// most in a debug build; stripping one prefix after the other took up to
/// several minutes. The bound is generous so a loaded test machine does not
/// fail it, while the quadratic behaviour still does.
#[tokio::test]
async fn long_prefix_chain_with_unclosed_quote_is_evaluated_quickly() {
    let eng = super::engine(vec![]);
    for prefix in ["env ", "FOO=1 ", "sudo ", "nice ", "x=1 ", "env -u $( "] {
        let chain = prefix.repeat(16_000 / prefix.len() - 2);
        for input in [
            format!("{chain}rm '"),
            format!("{chain}rm $("),
            format!("bash -c \"{chain}rm '\""),
            format!("{chain}'{}", "a".repeat(70_000)),
        ] {
            let started = std::time::Instant::now();
            let _ = eng.evaluate(&input, &super::ctx("srv1", &[])).await;
            let _ = crate::risk::RuleBasedRiskClassifier.classify(&input);
            let elapsed = started.elapsed();
            assert!(
                elapsed < std::time::Duration::from_secs(60),
                "{prefix:?} chain, {} bytes: {elapsed:?}",
                input.len()
            );
        }
    }
}
