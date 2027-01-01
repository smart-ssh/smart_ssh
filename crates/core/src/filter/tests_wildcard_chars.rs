//! `?` and character classes of `Deny` and `Confirm` globs stand for one
//! character, also outside ASCII (Spec 0002, section 2); `Allow` globs are
//! unchanged.

use globset::{Glob, GlobBuilder, GlobMatcher};

use super::adversarial_tests::{ctx, engine};
use super::pattern::{
    allow_glob_regex, is_path_shaped_pattern, normalize_lexical_path, normalize_path_shaped_tokens,
    path_shaped_tokens_contain_shell_metacharacters, path_shaped_tokens_drop_non_plain_segment,
};
use super::*;

/// Two, three and four bytes in UTF-8.
const WIDE_CHARS: [char; 3] = ['é', '日', '🙂'];

const RESTRICTING: [RuleAction; 2] = [RuleAction::Deny, RuleAction::Confirm];

fn matches(glob: &str, text: &str, action: &RuleAction) -> bool {
    Pattern::Glob(glob.to_string()).matches_for_user_rule(text, action)
}

/// The verdict of a `Deny`/`Confirm` glob next to an allow-all rule, so that a
/// missed match shows as `AutoExec`.
fn assert_restricted(decision: &Decision, action: &RuleAction, context: &str) {
    match action {
        RuleAction::Deny => assert!(
            matches!(decision, Decision::Deny { .. }),
            "{context}: {decision:?}"
        ),
        _ => assert!(
            matches!(decision, Decision::Confirm { .. }),
            "{context}: {decision:?}"
        ),
    }
}

fn glob_rule(id: &str, pattern: &str, action: RuleAction) -> Rule {
    Rule {
        id: RuleId(id.to_string()),
        pattern: Pattern::Glob(pattern.to_string()),
        action,
        scope: Scope::Global,
        priority: 0,
        origin: RuleOrigin::User,
    }
}

fn rules_with_allow_all(glob: &str, action: &RuleAction) -> Vec<Rule> {
    vec![
        glob_rule("allow", "**", RuleAction::Allow),
        glob_rule("r", glob, action.clone()),
    ]
}

#[tokio::test]
async fn deny_and_confirm_wildcards_cover_one_wide_character_in_commands_and_file_actions() {
    for action in &RESTRICTING {
        for c in WIDE_CHARS {
            for wildcard in ["?", "[é日🙂]", "[!a]", "[b-\u{10ffff}]"] {
                let command = format!("cat caf{c}");
                let eng = engine(rules_with_allow_all(&format!("cat caf{wildcard}"), action));
                let decision = eng.evaluate(&command, &ctx()).await;
                assert_restricted(&decision, action, &format!("{wildcard} {command}"));

                for verb in ["sftp-read", "sftp-write"] {
                    let text = format!("{verb} /srv/caf{c}");
                    let eng = engine(rules_with_allow_all(
                        &format!("{verb} /srv/caf{wildcard}"),
                        action,
                    ));
                    let trace = eng.evaluate_file_action_explained(&text, &ctx()).await;
                    assert_restricted(&trace.decision, action, &format!("{wildcard} {text}"));
                }
            }
        }
    }
}

/// Each of the three glob matchers of a rule reads characters by itself: the
/// strict one sees the normalised path, and on unsplit text the extra one sees
/// the rule's path normalised as one string.
#[test]
fn every_glob_matcher_of_a_rule_reads_characters() {
    for action in &RESTRICTING {
        for c in WIDE_CHARS {
            // Strict matcher only: `..` has to be resolved first.
            assert!(matches(
                "cat /srv/?",
                &format!("cat /srv/sub/../{c}"),
                action
            ));
            assert!(matches(
                "cat /srv/[é日🙂]",
                &format!("cat /srv/sub/../{c}"),
                action
            ));
        }
    }
    for c in WIDE_CHARS {
        // Strict matcher on unsplit text: the double space keeps the extra
        // matcher out, and the plain one keeps the `//`.
        let strict = Pattern::Glob("sftp-read  /srv//?".to_string());
        assert!(strict.matches_unsplit(&format!("sftp-read /srv/{c}")));
        // Extra matcher only: word by word the rule reads `/srv/old /?`.
        let extra = Pattern::Glob("sftp-read /srv/old dir/../?".to_string());
        assert!(extra.matches_unsplit(&format!("sftp-read /srv/{c}")));
        // Plain matcher on unsplit text.
        let plain = Pattern::Glob("sftp-read a  ?".to_string());
        assert!(plain.matches_unsplit(&format!("sftp-read a  {c}")));
    }
}

#[test]
fn one_wildcard_is_exactly_one_character() {
    for action in &RESTRICTING {
        assert!(matches("rm ??", "rm é日", action));
        assert!(!matches("rm ?", "rm é日", action));
        assert!(!matches("rm [é日]", "rm é日", action));
        assert!(!matches("rm [!é]", "rm é", action));
        assert!(matches("rm [à-ÿ]", "rm é", action));
        assert!(!matches("rm [à-ä]", "rm é", action));
        assert!(matches("rm {x,caf?}", "rm café", action));
        // In a path-shaped glob as elsewhere.
        assert!(matches("rm /srv/?", "rm /srv/é", action));
    }
}

#[test]
fn allow_wildcards_are_unchanged() {
    for c in WIDE_CHARS {
        let command = format!("cat caf{c}");
        for glob in ["cat caf?", "cat caf[é日🙂]", "cat caf[!a]"] {
            assert!(
                !matches(glob, &command, &RuleAction::Allow),
                "{glob} {command}"
            );
        }
        assert!(!matches(
            "cat /srv/?",
            &format!("cat /srv/{c}"),
            &RuleAction::Allow
        ));
    }
}

/// `??*` covers the two bytes of `é` but not the following `/`, and `?` covers
/// no byte pair: only a character-wise strict matcher would match, which
/// `Allow` must not use.
#[test]
fn allow_strict_matcher_does_not_read_characters() {
    assert!(!matches("x /{?/y,??*}", "x /é/y", &RuleAction::Allow));
    assert!(matches("x /{?/y,??*}", "x /é/y", &RuleAction::Deny));
}

#[test]
fn a_character_wise_wildcard_match_crosses_line_breaks() {
    let pattern = Pattern::Glob("*key?".to_string());
    assert!(pattern.matches_unsplit("sftp-read /a\nb/keyé"));
}

/// An escaped backslash followed by `x41` is not an escaped byte.
#[cfg(not(windows))]
#[test]
fn an_escaped_backslash_before_x_stays_literal() {
    for action in &RESTRICTING {
        assert!(matches(r"ls \\x41?", r"ls \x41é", action));
    }
}

/// `\` in the text reads as `/`, as `globset` does on Windows.
#[cfg(windows)]
#[test]
fn a_backslash_reads_as_a_slash_for_wide_characters_too() {
    for action in &RESTRICTING {
        assert!(matches("dir /a/?", r"dir \a\é", action));
    }
}

#[test]
fn ranges_negated_classes_and_escapes_behave_as_before_for_ascii() {
    let mut table = vec![
        ("ls [a-c]", "ls b", true),
        ("ls [a-c]", "ls d", false),
        ("ls [!a-c]", "ls d", true),
        ("ls [!a-c]", "ls b", false),
        ("ls [^a]", "ls b", true),
        ("ls [^a]", "ls a", false),
        ("ls []a]", "ls ]", true),
        ("ls [a-]", "ls -", true),
        ("ls [*]", "ls *", true),
        ("ls [*]", "ls x", false),
        ("ls [?]", "ls ?", true),
        ("ls [?]", "ls x", false),
    ];
    // `\` escapes, except on Windows.
    if cfg!(not(windows)) {
        table.extend([
            (r"ls \?", "ls ?", true),
            (r"ls \?", "ls x", false),
            (r"ls \[a]", "ls [a]", true),
            (r"ls \[a]", "ls a", false),
            (r"ls \\?", r"ls \x", true),
            (r"ls \\?", "ls x", false),
        ]);
    }
    for (glob, command, expected) in table {
        for action in &RESTRICTING {
            assert_eq!(
                matches(glob, command, action),
                expected,
                "{glob} {command} {action:?}"
            );
        }
    }
}

/// A character is a Unicode code point: a decomposed accent is two of them, so
/// one `?` or a class with the precomposed letter does not cover it.
#[test]
fn a_combining_mark_is_a_character_of_its_own() {
    let decomposed = "rm cafe\u{301}";
    for action in &RESTRICTING {
        assert!(!matches("rm caf?", decomposed, action));
        assert!(!matches("rm caf[é]", decomposed, action));
        assert!(matches("rm caf??", decomposed, action));
        assert!(matches("rm cafe?", decomposed, action));
        assert!(matches("rm cafe[\u{300}-\u{36f}]", decomposed, action));
    }
}

#[test]
fn a_glob_with_many_wildcards_still_reads_characters() {
    let glob = format!("rm {}", "?".repeat(1000));
    let command = format!("rm {}", "é".repeat(1000));
    assert!(matches(&glob, &command, &RuleAction::Deny));
}

// --- Generated comparison ----------------------------------------------------

/// The matching of a glob rule with the byte matcher alone, as it was before
/// `?` and classes read characters.
struct ByteOnly {
    plain: GlobMatcher,
    strict: Option<Option<GlobMatcher>>,
    extra: Option<GlobMatcher>,
    allow: Option<regex::bytes::Regex>,
}

fn strict_glob(glob: &str) -> Option<GlobMatcher> {
    GlobBuilder::new(glob)
        .literal_separator(true)
        .build()
        .ok()
        .map(|glob| glob.compile_matcher())
}

impl ByteOnly {
    fn new(glob: &str) -> Option<Self> {
        Some(Self {
            plain: Glob::new(glob).ok()?.compile_matcher(),
            strict: is_path_shaped_pattern(glob)
                .then(|| strict_glob(&normalize_path_shaped_tokens(glob))),
            extra: glob
                .split_once(' ')
                .filter(|(_, path)| path.starts_with('/'))
                .and_then(|(word, path)| {
                    strict_glob(&format!("{word} {}", normalize_lexical_path(path)))
                }),
            allow: allow_glob_regex(glob),
        })
    }

    fn strict_matches(&self, cmd: &str) -> bool {
        !path_shaped_tokens_contain_shell_metacharacters(cmd)
            && matches!(&self.strict, Some(Some(strict))
                if strict.is_match(normalize_path_shaped_tokens(cmd)))
    }

    fn restricts(&self, cmd: &str) -> bool {
        self.strict_matches(cmd) || self.plain.is_match(cmd)
    }

    fn restricts_unsplit(&self, text: &str) -> bool {
        self.plain.is_match(text)
            || matches!(&self.strict, Some(Some(strict)) if strict.is_match(text))
            || self.extra.as_ref().is_some_and(|g| g.is_match(text))
    }

    fn allows(&self, cmd: &str) -> bool {
        let path_shaped = self.strict.is_some();
        let text = if path_shaped {
            normalize_path_shaped_tokens(cmd)
        } else {
            cmd.to_string()
        };
        !(path_shaped && path_shaped_tokens_drop_non_plain_segment(cmd))
            && self
                .allow
                .as_ref()
                .is_some_and(|re| re.is_match(text.as_bytes()))
            && if path_shaped {
                self.strict_matches(cmd)
            } else {
                self.plain.is_match(cmd)
            }
    }
}

/// Every sequence of up to `length` of the `atoms`.
fn sequences(atoms: &[&str], length: usize) -> Vec<String> {
    let mut all = vec![String::new()];
    let mut last = all.clone();
    for _ in 0..length {
        last = last
            .iter()
            .flat_map(|head| atoms.iter().map(move |atom| format!("{head}{atom}")))
            .collect();
        all.extend(last.iter().cloned());
    }
    all
}

#[test]
fn generated_globs_lose_no_deny_or_confirm_match_and_gain_no_allow_match() {
    const GLOB_ATOMS: [&str; 14] = [
        "a", "é", "?", "*", "**", "[é]", "[!a]", "[!é]", "[a-ü]", r"\?", "{a,é?}", "/", " ", "..",
    ];
    const TEXT_ATOMS: [&str; 10] = ["a", "é", "日", "\u{301}", "?", "/", " ", ".", "$", r"\"];
    let mut texts = sequences(&TEXT_ATOMS, 2);
    // Prefixed as the globs below, so that the path-shaped matchers are reached.
    let prefixed: Vec<String> = texts.iter().map(|text| format!("x /{text}")).collect();
    texts.extend(prefixed);

    let mut gained = 0usize;
    for body in sequences(&GLOB_ATOMS, 3) {
        for glob in [body.clone(), format!("x /{body}")] {
            let Some(before) = ByteOnly::new(&glob) else {
                continue;
            };
            let pattern = Pattern::Glob(glob.clone());
            for text in &texts {
                assert_eq!(
                    pattern.matches_for_user_rule(text, &RuleAction::Allow),
                    before.allows(text),
                    "Allow {glob:?} {text:?}"
                );
                for (was, is) in [
                    (
                        before.restricts(text),
                        pattern.matches_for_user_rule(text, &RuleAction::Deny),
                    ),
                    (
                        before.restricts_unsplit(text),
                        pattern.matches_unsplit(text),
                    ),
                ] {
                    assert!(is || !was, "match lost: {glob:?} {text:?}");
                    if text.is_ascii() {
                        assert_eq!(is, was, "ASCII differs: {glob:?} {text:?}");
                    }
                    gained += usize::from(is && !was);
                }
            }
        }
    }
    assert!(gained > 0, "the generator never reaches a wide character");
}
