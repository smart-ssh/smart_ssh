//! Redactor tests for issue #1956: Unicode format characters (zero-width,
//! soft hyphen, bidi marks, BOM) inside a secret or between a key and its
//! value do not hide it (Spec 0068).

use super::*;
use crate::ai::live_redaction::LiveOutputRedactor;

const FORMAT: [char; 7] = [
    '\u{200B}', '\u{00AD}', '\u{202E}', '\u{2060}', '\u{FEFF}', '\u{180E}', '\u{2069}',
];

fn redact(text: &str) -> String {
    static REDACTOR: std::sync::OnceLock<DefaultOutputRedactor> = std::sync::OnceLock::new();
    REDACTOR
        .get_or_init(DefaultOutputRedactor::new)
        .redact_text(text)
}

#[test]
fn test_format_character_inside_a_token_does_not_hide_it() {
    for c in FORMAT {
        let out = redact(&format!("key AKIAABCD{c}EFGHIJKLMNOP"));
        assert!(!out.contains("EFGHIJKLMNOP"), "{c:?}: {out}");
        assert!(!out.contains("AKIAABCD"), "{c:?}: {out}");
        assert!(out.contains("[REDACTED]"), "{c:?}: {out}");
        assert!(!out.contains(c), "{c:?} inside the span stays: {out}");
    }
}

#[test]
fn test_format_character_between_key_and_value_does_not_hide_the_value() {
    for c in FORMAT {
        for input in [
            format!("password={c}hunter2value"),
            format!("pass{c}word=hunter2value"),
            format!("password{c}=hunter2value"),
            format!("password=hunter{c}2value"),
        ] {
            let out = redact(&input);
            assert!(
                !out.contains("hunter2value") && !out.contains("2value"),
                "{input:?}: {out}"
            );
        }
    }
}

#[test]
fn test_text_with_format_characters_but_no_secret_is_unchanged() {
    for text in [
        "مرحبا\u{200F} بالعالم \u{202B}abc\u{202C} \u{2067}123\u{2069}\n",
        "\u{FEFF}plain text with a soft\u{AD}hyphen\u{200B}\n",
        "\u{200B}",
    ] {
        assert_eq!(redact(text), text);
    }
}

#[test]
fn test_format_characters_outside_a_masked_span_are_kept() {
    let out = redact("\u{200F}key\u{200F} AKIAABCD\u{200B}EFGHIJKLMNOP \u{200E}end\u{200B}");
    assert_eq!(out, "\u{200F}key\u{200F} [REDACTED] \u{200E}end\u{200B}");
}

#[test]
fn test_session_secret_split_by_a_format_character_is_masked() {
    let r = DefaultOutputRedactor::with_extra_patterns(vec![regex::Regex::new(&regex::escape(
        "hunter2-session-secret",
    ))
    .unwrap()]);
    for c in FORMAT {
        let out = r.redact_text(&format!("pw hunter2-{c}session-secret ok"));
        assert!(
            !out.contains("session-secret") && !out.contains("hunter2"),
            "{c:?}: {out}"
        );
        assert!(out.ends_with(" ok"), "{c:?}: {out}");
    }
}

#[test]
fn test_format_character_and_escape_sequence_together() {
    let out = redact("key AKIAABCD\u{200B}\x1b[31mEFGHIJKLMNOP");
    assert!(
        !out.contains("EFGHIJKLMNOP") && !out.contains('\x1b'),
        "{out}"
    );
}

#[test]
fn test_live_redactor_masks_a_split_secret_arriving_in_two_chunks() {
    let r = DefaultOutputRedactor::with_extra_patterns(vec![regex::Regex::new(&regex::escape(
        "hunter2-session-secret",
    ))
    .unwrap()]);
    let mut live = LiveOutputRedactor::new();
    let mut shown = String::new();
    live.push("pw hunter2-\u{200B}".as_bytes());
    shown.push_str(&live.release(&r));
    live.push("session-secret\nAKIAABCD\u{AD}EFGHIJKLMNOP\nnext\nlast\n".as_bytes());
    shown.push_str(&live.release(&r));
    assert!(
        !shown.contains("session-secret") && !shown.contains("EFGHIJKLMNOP"),
        "{shown}"
    );
    assert!(shown.contains("[REDACTED]"), "{shown}");
}

fn without_format_chars(text: &str) -> String {
    text.chars()
        .filter(|c| !super::terminal_escapes::is_format_char(*c))
        .collect()
}

/// Inserts `marks` (position as a fraction of the text, character) into
/// `text` at char boundaries.
fn with_marks(text: &str, marks: &[(usize, char)]) -> String {
    let mut out: Vec<char> = text.chars().collect();
    for (at, c) in marks {
        out.insert(at % (out.len() + 1), *c);
    }
    out.into_iter().collect()
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(200))]

    /// A secret stays masked wherever format characters are put in the text,
    /// also around and at the end of it (issue #1956).
    #[test]
    fn format_characters_at_random_positions_never_unmask(
        template in 0usize..4,
        marks in proptest::collection::vec(
            (0usize..80, proptest::sample::select(
                vec!['\u{200B}', '\u{AD}', '\u{202E}', '\u{FEFF}', '\u{61C}', '\u{2066}', '\u{E0041}'])),
            1..4),
    ) {
        let (text, secret) = [
            ("key AKIAABCDEFGHIJKLMNOP end", "EFGHIJKLMNOP"),
            ("password=hunter2value rest", "hunter2value"),
            ("Authorization: Bearer abcdefghijklmnopqrstuvwxyz0123456789 ok", "abcdefghijklmnopqrstuvwxyz0123456789"),
            ("x ghp_abcdefghijklmnopqrstuvwxyz0123456789ABCD tail", "abcdefghijklmnopqrstuvwxyz0123456789ABCD"),
        ][template];
        let input = with_marks(text, &marks);
        let shown = without_format_chars(&redact(&input));
        proptest::prop_assert!(!shown.contains(secret), "{input:?} -> {shown:?}");
        proptest::prop_assert!(shown.contains("[REDACTED]"), "{input:?} -> {shown:?}");
    }
}

#[test]
fn test_format_character_next_to_a_placeholder_does_not_leave_a_tail() {
    // Behind the secret: the rest of the token must not stay readable.
    for c in FORMAT {
        let out = redact(&format!("key AKIAABCDEFGHIJKLMNOP{c}tailtailtail end"));
        assert!(!out.contains("tailtail"), "{c:?}: {out}");
        let out = redact(&format!("key AKIAABCDEFGHIJKLMNOPab{c}cdtailtail end"));
        assert!(
            !out.contains("tailtail") && !out.contains("cd"),
            "{c:?}: {out}"
        );
        // A rule's own placeholder (rule-written text) as well.
        let out = redact(&format!("password=hunter2value{c}"));
        assert_eq!(out, redact("password=hunter2value"), "{c:?}");
    }
}

#[test]
fn test_every_format_category_character_is_covered() {
    // U+061C (Arabic letter mark), U+06DD, U+110BD, tag characters.
    for c in [
        '\u{61C}',
        '\u{6DD}',
        '\u{600}',
        '\u{110BD}',
        '\u{E0041}',
        '\u{206F}',
    ] {
        let out = redact(&format!("key AKIAABCD{c}EFGHIJKLMNOP"));
        assert!(!out.contains("EFGHIJKLMNOP"), "{c:?}: {out}");
    }
    // The regex class used to absorb token tails is the same set.
    let class =
        regex::Regex::new(&format!("^[{}]$", super::terminal_escapes::FORMAT_CLASS)).unwrap();
    for cp in 0..=0x10FFFFu32 {
        if let Some(c) = char::from_u32(cp) {
            assert_eq!(
                class.is_match(c.encode_utf8(&mut [0; 4])),
                super::terminal_escapes::is_format_char(c),
                "{cp:X}"
            );
        }
    }
}

#[test]
fn test_format_character_beside_a_masked_run_is_dropped_not_moved() {
    // The stripped view finds the secret; the characters touching its ends
    // do not reappear around the placeholder.
    let out = redact("key \u{200B}AKIAABCD\u{200B}EFGHIJKLMNOP\u{200B} end");
    assert!(!out.contains('\u{200B}'), "{out:?}");
    assert!(
        out.contains("[REDACTED]") && out.ends_with(" end"),
        "{out:?}"
    );
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(150))]

    /// Whatever the plain redactor masks in a generated document stays masked
    /// when format characters are put at random places (issue #1956).
    #[test]
    fn documents_with_random_format_characters_mask_what_they_did_before(
        (text, secrets) in super::redactor_generators::document(),
        marks in proptest::collection::vec(
            (0usize..2000, proptest::sample::select(vec!['\u{200B}', '\u{AD}', '\u{202E}', '\u{FEFF}'])),
            1..6),
    ) {
        let plain = redact(&text);
        let marked = without_format_chars(&redact(&with_marks(&text, &marks)));
        for secret in &secrets {
            if !plain.contains(secret.as_str()) {
                proptest::prop_assert!(
                    !marked.contains(secret.as_str()),
                    "{secret:?} shown\ninput: {text:?} {marks:?}\noutput: {marked:?}"
                );
            }
        }
    }
}

/// A byte that a rule copies back in the stripped view (`${head}`) is masked
/// when a raw-view rule replaced it: `\btok\d+` matches behind the format
/// character in the raw text, not in the stripped one.
#[test]
fn test_copied_byte_that_a_raw_view_rule_replaced_is_masked() {
    let raw_rule = regex::Regex::new(r"\btok\d+").unwrap();
    let head_rule = regex::Regex::new(r"(?P<head>tok)\d+").unwrap();
    let rules = [(&raw_rule, "[REDACTED]"), (&head_rule, "${head}[REDACTED]")];
    let none = |_: &str| Vec::new();
    let out =
        super::terminal_escapes::redact_escaped("A\u{200B}tok99", &rules, &none, "[REDACTED]");
    assert!(!out.contains("tok"), "{out:?}");
    assert!(out.contains("[REDACTED]"), "{out:?}");
}

/// Without the absorbing step of the redactor (rules only): a format
/// character next to a placeholder that a rule wrote, or at the end of the
/// text behind it, is not written back.
#[test]
fn test_union_drops_format_characters_next_to_a_rule_placeholder() {
    let rule = regex::Regex::new(r"AKIA[A-Z]{12}").unwrap();
    let rules = [(&rule, "[REDACTED]")];
    let none = |_: &str| Vec::new();
    let run =
        |text: &str| super::terminal_escapes::redact_escaped(text, &rules, &none, "[REDACTED]");
    assert_eq!(
        run("a \u{200B}AKIAABCDEFGHIJKL\u{200B} b"),
        "a [REDACTED] b"
    );
    assert_eq!(run("a AKIAABCDEFGHIJKL\u{200B}"), "a [REDACTED]");
    // Between two bytes that stay: written back.
    assert_eq!(run("a\u{200B}b AKIAABCDEFGHIJKL"), "a\u{200B}b [REDACTED]");
}

/// A boundary that consists of a format character and an escape sequence
/// together: only the view without escapes but with format characters sees
/// it (the view before issue #1956), so the union must include it.
#[test]
fn test_boundary_of_format_character_and_escape_is_still_seen() {
    let rule = regex::Regex::new("\u{200B} tok\\d+").unwrap();
    let rules = [(&rule, "[REDACTED]")];
    let none = |_: &str| Vec::new();
    let out = super::terminal_escapes::redact_escaped(
        "a\u{200B}\x1b[2~tok99 b",
        &rules,
        &none,
        "[REDACTED]",
    );
    assert!(!out.contains("tok"), "{out:?}");
    assert!(out.contains("[REDACTED]"), "{out:?}");
}

/// The value of a key found only after format characters were removed runs
/// across the escape sequence inside it (the view with raw escapes), not up
/// to the space that stands for it in the stripped view.
#[test]
fn test_value_continues_across_an_escape_after_a_format_character_key() {
    let rule = regex::Regex::new(r"key=\S+").unwrap();
    let rules = [(&rule, "[REDACTED]")];
    let none = |_: &str| Vec::new();
    let out = super::terminal_escapes::redact_escaped(
        "ke\u{200B}y=abc\x1b[2~defsecret end",
        &rules,
        &none,
        "[REDACTED]",
    );
    assert!(
        !out.contains("defsecret") && !out.contains("abc"),
        "{out:?}"
    );
    assert!(out.ends_with(" end"), "{out:?}");
    // With the real rules.
    let out = redact("pass\u{200B}word=hun\x1b[2~ter2secretvalue end");
    assert!(!out.contains("ter2secretvalue"), "{out:?}");
}

/// One code point of every format range (first, last and a middle one) is
/// treated alike by the redactor: a token with it inside is masked whole.
#[test]
fn test_every_format_range_is_handled_by_the_redactor() {
    let ranges: [(u32, u32); 21] = [
        (0xAD, 0xAD),
        (0x600, 0x605),
        (0x61C, 0x61C),
        (0x6DD, 0x6DD),
        (0x70F, 0x70F),
        (0x890, 0x891),
        (0x8E2, 0x8E2),
        (0x180E, 0x180E),
        (0x200B, 0x200F),
        (0x202A, 0x202E),
        (0x2060, 0x2064),
        (0x2066, 0x206F),
        (0xFEFF, 0xFEFF),
        (0xFFF9, 0xFFFB),
        (0x110BD, 0x110BD),
        (0x110CD, 0x110CD),
        (0x13430, 0x1343F),
        (0x1BCA0, 0x1BCA3),
        (0x1D173, 0x1D17A),
        (0xE0001, 0xE0001),
        (0xE0020, 0xE007F),
    ];
    for (lo, hi) in ranges {
        for cp in [lo, (lo + hi) / 2, hi] {
            let c = char::from_u32(cp).unwrap();
            let out = redact(&format!("key AKIAABCD{c}EFGHIJKLMNOP end"));
            assert!(
                !out.contains("EFGHIJKLMNOP") && !out.contains("AKIAABCD"),
                "{cp:X}: {out}"
            );
            let out = redact(&format!("password=hunter{c}2value"));
            assert!(!out.contains("2value"), "{cp:X}: {out}");
        }
    }
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(300))]

    /// The extra views are built only where escape sequences and format
    /// characters are both in the text; leaving them out elsewhere changes
    /// nothing (issue #1956): same output as with all four views.
    #[test]
    fn skipping_the_views_that_equal_another_changes_nothing(
        (text, _secrets) in super::redactor_generators::document(),
        marks in proptest::collection::vec(
            (0usize..2000, proptest::sample::select(vec![
                '\u{200B}', '\u{AD}', '\u{202E}', '\u{1B}', '\u{9B}', ' ', '=', 'm'])),
            0..6),
    ) {
        let input = with_marks(&text, &marks);
        let rule_a = regex::Regex::new(r"AKIA[A-Z0-9]{12,}").unwrap();
        let rule_b = regex::Regex::new(r"(?i)(?P<head>password\s*=\s*)\S+").unwrap();
        let rule_c = regex::Regex::new(r"\u{200B} tok\d+").unwrap();
        let rules = [(&rule_a, "[REDACTED]"), (&rule_b, "${head}[REDACTED]"), (&rule_c, "[REDACTED]")];
        let extra = |t: &str| super::redactor_key_names::secret_spans(t, &[]);
        let run = |all| super::terminal_escapes::redact_escaped_views(
            &input, &rules, &extra, "[REDACTED]", all);
        proptest::prop_assert_eq!(run(false), run(true), "{:?}", input);
    }
}
