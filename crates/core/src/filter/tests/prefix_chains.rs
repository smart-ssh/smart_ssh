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

/// The deepest inputs under the length limit (long `env -S` chains, nested
/// groups, substitutions, `eval` and `bash -c`) are evaluated on a thread
/// with a 2 MiB stack, the size of an async worker thread, so unbounded
/// recursion fails here instead of passing on a big main thread. None runs
/// unconfirmed under an Allow rule, and each takes well under the bound.
#[test]
fn deep_inputs_are_evaluated_on_a_small_stack() {
    use super::*;

    let split_chain = format!("env {}reboot", "-S ".repeat(3000));
    let quoted_split_chain = format!("env -S '{}reboot'", "-S ".repeat(3000));
    let nested_split = format!("env -S '{}reboot'", "env -S ".repeat(2300));
    let inputs = [
        split_chain,
        quoted_split_chain,
        nested_split,
        format!("{}reboot{}", "( ".repeat(4000), " )".repeat(4000)),
        format!("{}reboot; }}", "{ ".repeat(5000)),
        format!("{}reboot{}", "$(".repeat(4000), ")".repeat(4000)),
        format!("{}reboot", "eval ".repeat(3000)),
        format!("{}reboot", "bash -c ".repeat(1800)),
        format!("{}rm '", "env ".repeat(4000)),
        format!("{}reboot", "\"$(".repeat(5000)),
        format!("{}reboot", "$'\\'".repeat(3000)),
        format!("{}reboot", "${x:-".repeat(3000)),
        format!("{}reboot", "$((".repeat(5000)),
        format!("{}reboot", "<(".repeat(8000)),
        format!("{}reboot", "trap ".repeat(3000)),
        format!("{}reboot", "case x in x) ".repeat(1200)),
        format!(
            "env --split-string='{}reboot'",
            "env --split-string=".repeat(800)
        ),
        format!("env -S {}reboot", "'env -S' ".repeat(1600)),
        format!("env {}reboot", "-S $X ".repeat(2000)),
        format!("env {}reboot", "-S 'sudo -u root env' ".repeat(700)),
        format!("env {} reboot", "-S".repeat(8180)),
        format!("env {} reboot", "-vS".repeat(5450)),
        format!("env {} reboot", "-iS".repeat(5450)),
    ];
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .expect("runtime");
            let eng = engine(vec![glob_rule(
                "allow-all",
                "*",
                RuleAction::Allow,
                Scope::Global,
                10,
            )]);
            for cmd in &inputs {
                assert!(cmd.len() <= crate::filter::DEFAULT_MAX_COMMAND_LENGTH);
                let started = std::time::Instant::now();
                let decision = runtime.block_on(eng.evaluate(cmd, &ctx("srv1", &[])));
                let _ = crate::risk::RuleBasedRiskClassifier.classify(cmd);
                let elapsed = started.elapsed();
                assert!(
                    !matches!(decision, Decision::AutoExec),
                    "{:.40}: {decision:?}",
                    cmd
                );
                assert!(
                    elapsed < std::time::Duration::from_secs(20),
                    "{:.40}: {elapsed:?}",
                    cmd
                );
            }
        })
        .expect("thread")
        .join()
        .expect("no stack overflow or failed assertion");
}

/// Past `MAX_SPLITS` `env -S` values in a row the command counts as unknown
/// and needs confirmation, but a Deny rule and the hard blacklist still
/// apply to it, flat or nested, behind option values and further wrappers.
#[tokio::test]
async fn long_env_split_chains_need_confirmation_and_meet_deny_rules() {
    use super::*;

    let eng = engine(vec![
        glob_rule(
            "deny-reboot",
            "reboot*",
            RuleAction::Deny,
            Scope::Global,
            20,
        ),
        glob_rule("allow-all", "*", RuleAction::Allow, Scope::Global, 10),
    ]);
    for levels in [0, 1, 16, 17, 40] {
        let flat = |cmd: &str| format!("env {}{cmd}", "-S ".repeat(levels));
        let nested = |cmd: &str| format!("env -S '{}{cmd}'", "env -S ".repeat(levels));
        let cmds = [
            flat("reboot"),
            nested("reboot"),
            flat("-u X reboot"),
            flat("-C /tmp reboot"),
            flat("-P /bin reboot"),
            flat("--argv0 x reboot"),
            flat("$X reboot"),
            format!("env {}reboot", "-S".repeat(levels)),
            format!("env {} -u X reboot", "-vS".repeat(levels)),
            flat("-S '' -u X reboot"),
            flat("-S \"\" -C /tmp reboot"),
            flat("-a '' reboot"),
            flat("--argv0 '' reboot"),
            flat("-a \"\" reboot"),
            flat("-S '-a \"\" reboot'"),
            flat("-a '' sudo -D /tmp reboot"),
            format!("env {}-u X reboot", "-S env ".repeat(levels)),
            format!("env -S '{}-u X reboot'", "env -S env ".repeat(levels)),
            format!(
                "env --split-string='{}reboot'",
                "env --split-string=".repeat(levels)
            ),
            format!("env {}reboot", "-S sudo env ".repeat(levels)),
            format!("env {}reboot", "-S 'sudo -u root env' ".repeat(levels)),
        ];
        for cmd in cmds {
            let decision = eng.evaluate(&cmd, &ctx("srv1", &[])).await;
            assert!(
                matches!(decision, Decision::Deny { .. }),
                "{cmd}: {decision:?}"
            );
        }
        for cmd in [
            flat("rm -rf /"),
            nested("rm -rf /"),
            flat("-u X shutdown now"),
            flat("-a '' -u X shutdown now"),
            flat("-S '' -u X shutdown now"),
        ] {
            let trace = eng.evaluate_explained(&cmd, &ctx("srv1", &[])).await;
            assert!(
                trace.matched_hard_blacklist_entry.is_some(),
                "{cmd}: {trace:?}"
            );
        }
        let decision = eng.evaluate(&flat("ls"), &ctx("srv1", &[])).await;
        assert_eq!(
            matches!(decision, Decision::AutoExec),
            levels <= 16,
            "{levels}: {decision:?}"
        );
    }
}
