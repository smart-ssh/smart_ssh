//! User rule patterns and the hard blacklist are matched compiled
//! (`pattern::CompiledPattern`, cached per pattern). These tests compare the
//! compiled matching with the uncompiled reference (`Pattern::matches` and
//! the Spec 0060 strict glob for path-shaped user rules) over the patterns
//! and commands of the existing filter tests.

use regex::Regex;

use super::super::blacklist::{hard_blacklist, matching_entry};
use super::super::pattern::{
    is_path_shaped_pattern, normalize_path_shaped_tokens,
    path_shaped_tokens_contain_shell_metacharacters,
};
use super::*;

const SOURCES: &[&str] = &[
    include_str!("../tests.rs"),
    include_str!("sudo_options.rs"),
    include_str!("unavailable.rs"),
    include_str!("../adversarial_tests.rs"),
    include_str!("../adversarial_tests/env_assignments.rs"),
    include_str!("../adversarial_tests/shell_lexing.rs"),
    include_str!("../adversarial_tests/sudo_options.rs"),
    include_str!("../property_tests.rs"),
];

/// `Pattern::matches_for_user_rule` as it was before patterns were
/// compiled: every glob and regex built anew on each call.
fn reference_user_rule_match(pattern: &Pattern, cmd: &str, action: &RuleAction) -> bool {
    match pattern {
        Pattern::Glob(glob) if is_path_shaped_pattern(glob) => {
            let strict_match = !path_shaped_tokens_contain_shell_metacharacters(cmd)
                && globset::GlobBuilder::new(&normalize_path_shaped_tokens(glob))
                    .literal_separator(true)
                    .build()
                    .map(|glob| {
                        glob.compile_matcher()
                            .is_match(normalize_path_shaped_tokens(cmd))
                    })
                    .unwrap_or(false);
            match action {
                RuleAction::Allow => strict_match,
                RuleAction::Deny | RuleAction::Confirm => strict_match || pattern.matches(cmd),
            }
        }
        _ => pattern.matches(cmd),
    }
}

/// `blacklist::matching_entry` as it was before the blacklist was compiled.
fn reference_blacklist_entry(cmd: &str) -> Option<String> {
    let lower = cmd.to_lowercase();
    hard_blacklist()
        .iter()
        .find(|pattern| pattern.matches(&lower))
        .map(|pattern| pattern.display_text().to_string())
}

/// The value of a Rust string literal as written in a test source.
fn literal_value(literal: &str) -> String {
    if let Some(raw) = literal.strip_prefix('r') {
        let hashes = raw.len() - raw.trim_start_matches('#').len();
        return raw[hashes + 1..raw.len() - hashes - 1].to_string();
    }
    let body = &literal[1..literal.len() - 1];
    let mut out = String::new();
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('0') => out.push('\0'),
            Some('u') => {
                let code: String = chars.by_ref().skip(1).take_while(|c| *c != '}').collect();
                if let Some(c) = u32::from_str_radix(&code, 16).ok().and_then(char::from_u32) {
                    out.push(c);
                }
            }
            // A line continuation in the source: the newline and the
            // indentation after it are not part of the value.
            Some('\n') => while chars.next_if(|c| c.is_whitespace()).is_some() {},
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// The patterns of the rules in the test sources and every string literal
/// in them as a command.
fn corpus() -> (Vec<Pattern>, Vec<String>) {
    const LITERAL: &str = r##"(r#"(?s:.)*?"#|r"[^"]*"|"(?:[^"\\]|\\(?s:.))*")"##;
    let rule_call = Regex::new(&format!(
        r#"(?:glob_rule(?:_with_origin)?|regex_rule|\brule)\(\s*"[^"]*",\s*{LITERAL}"#
    ))
    .unwrap();
    let pattern_call = Regex::new(&format!(r"Pattern::(Glob|Regex|Exact)\(\s*{LITERAL}")).unwrap();
    let literal = Regex::new(LITERAL).unwrap();

    let mut patterns: Vec<Pattern> = Vec::new();
    let mut commands: Vec<String> = Vec::new();
    for source in SOURCES {
        for capture in rule_call.captures_iter(source) {
            patterns.push(Pattern::Glob(literal_value(&capture[1])));
        }
        for capture in pattern_call.captures_iter(source) {
            let value = literal_value(&capture[2]);
            patterns.push(match &capture[1] {
                "Glob" => Pattern::Glob(value),
                "Regex" => Pattern::Regex(value),
                _ => Pattern::Exact(value),
            });
        }
        for found in literal.find_iter(source) {
            let value = literal_value(found.as_str());
            if !value.is_empty() && value.len() <= 512 {
                commands.push(value);
            }
        }
    }
    // Patterns that do not compile never match, compiled or not.
    patterns.push(Pattern::Glob("rm [".to_string()));
    patterns.push(Pattern::Glob("rm /tmp/[".to_string()));
    patterns.push(Pattern::Regex("rm (".to_string()));
    patterns.extend(hard_blacklist().iter().cloned());
    patterns.sort_by_key(|pattern| format!("{pattern:?}"));
    patterns.dedup();
    commands.sort();
    commands.dedup();
    (patterns, commands)
}

#[test]
fn compiled_user_rule_patterns_match_like_the_uncompiled_reference() {
    let (patterns, commands) = corpus();
    assert!(patterns.len() >= 60, "too few patterns: {}", patterns.len());
    assert!(
        commands.len() >= 1000,
        "too few commands: {}",
        commands.len()
    );
    assert!(patterns
        .iter()
        .any(|pattern| matches!(pattern, Pattern::Glob(glob) if is_path_shaped_pattern(glob))));

    let mut mismatches = Vec::new();
    for pattern in &patterns {
        for cmd in &commands {
            for action in [RuleAction::Allow, RuleAction::Confirm, RuleAction::Deny] {
                let expected = reference_user_rule_match(pattern, cmd, &action);
                let actual = pattern.matches_for_user_rule(cmd, &action);
                // Allow rules match more precisely since issue #1726: they
                // may match less than the reference, never more. Deny and
                // confirm rules are unchanged for ASCII; their `?` and classes
                // also cover other characters (see `tests_wildcard_chars`).
                let differs = match action {
                    RuleAction::Allow => actual && !expected,
                    RuleAction::Deny | RuleAction::Confirm if cmd.is_ascii() => actual != expected,
                    RuleAction::Deny | RuleAction::Confirm => expected && !actual,
                };
                if differs {
                    mismatches.push(format!(
                        "{pattern:?} {action:?} {cmd:?}: expected {expected}"
                    ));
                }
            }
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

#[test]
fn compiled_blacklist_matches_like_the_uncompiled_reference() {
    let (_, commands) = corpus();
    for cmd in &commands {
        assert_eq!(
            matching_entry(cmd),
            reference_blacklist_entry(cmd),
            "{cmd:?}"
        );
    }
}

/// More distinct patterns than the cache holds: it is emptied and filled
/// again, and every pattern still matches as before.
#[test]
fn user_pattern_cache_stays_correct_past_its_size() {
    let patterns: Vec<Pattern> = (0..600)
        .map(|i| Pattern::Glob(format!("rm /srv/app{i}/*")))
        .collect();
    for _ in 0..2 {
        for (i, pattern) in patterns.iter().enumerate() {
            let hit = format!("rm /srv/app{i}/log");
            let miss = format!("rm /srv/app{}/log", i + 1);
            assert!(pattern.matches_for_user_rule(&hit, &RuleAction::Allow));
            assert!(!pattern.matches_for_user_rule(&miss, &RuleAction::Allow));
            assert!(
                !pattern.matches_for_user_rule("rm /srv/x/../../etc/passwd", &RuleAction::Allow)
            );
        }
    }
}
