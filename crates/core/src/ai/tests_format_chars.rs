//! Redactor tests for issue #1956: Unicode format characters (zero-width,
//! soft hyphen, bidi marks, BOM) inside a secret or between a key and its
//! value do not hide it (Spec 0068).

use super::redactor::{built_in_patterns, PatternRule};
use super::redactor_display::redact_display;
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
        super::terminal_escapes::redact_escaped("A\u{200B}tok99", &rules, &none, &[], "[REDACTED]");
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
    let run = |text: &str| {
        super::terminal_escapes::redact_escaped(text, &rules, &none, &[], "[REDACTED]")
    };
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
        &[],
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
        &[],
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
            &input, &rules, &extra, &[], "[REDACTED]", all);
        proptest::prop_assert_eq!(run(false), run(true), "{:?}", input);
    }
}

/// Marked ranges are byte positions of the input, also behind invalid UTF-8
/// and a raw `0x9B`, and join what the patterns find: a marked key name does
/// not take the anchor of its value away.
#[test]
#[allow(clippy::single_range_in_vec_init)]
fn test_marked_ranges_join_the_pattern_matches() {
    let redactor = DefaultOutputRedactor::new();
    let mark = |data: &[u8], word: &[u8]| {
        let at = data.windows(word.len()).position(|w| w == word);
        let at = at.expect("word is in the data");
        String::from_utf8_lossy(&redactor.redact_marked(data, &[at..at + word.len()])).into_owned()
    };
    for head in [
        &b"a "[..],
        b"\xff\xfe ",
        b"\x9b1m ",
        b"\xe2\x80 ",
        "\u{200B}ü ".as_bytes(),
    ] {
        let data = [head, b"password=hunter2value zqmark\nend"].concat();
        let out = mark(&data, b"end");
        assert!(out.ends_with("\n[REDACTED]"), "{head:?}: {out:?}");
        assert!(!out.contains("hunter2value"), "{head:?}: {out:?}");
        let out = mark(&data, b"password");
        assert!(!out.contains("password"), "{head:?}: {out:?}");
        assert!(!out.contains("hunter2value"), "{head:?}: {out:?}");
        assert!(out.ends_with("\nend"), "{head:?}: {out:?}");
        // Exactly the marked word, not a neighbour of it.
        let data = [head, b"(end) tail"].concat();
        let unmarked = String::from_utf8_lossy(&redactor.redact_marked(&data, &[])).into_owned();
        let expected = unmarked.replace("end", "[REDACTED]");
        assert_eq!(mark(&data, b"end"), expected, "{head:?}");
    }
}

/// A redactor that cannot combine marked ranges with its patterns gives
/// nothing of a marked stream away.
#[test]
#[allow(clippy::single_range_in_vec_init)]
fn test_default_redact_marked_hides_a_marked_stream_whole() {
    struct Plain;
    impl OutputRedactor for Plain {
        fn redact(&self, output: &crate::ssh::CommandOutput) -> crate::ssh::CommandOutput {
            output.clone()
        }
        fn redact_text(&self, text: &str) -> String {
            text.to_string()
        }
    }
    assert_eq!(Plain.redact_marked(b"keep me", &[]), b"keep me");
    assert_eq!(Plain.redact_marked(b"keep me", &[0..4]), b"[REDACTED]");
}

/// The display form of a provider text (issue #2362) masks a secret that a
/// format character splits as well, also one the bidi removal leaves alone.
#[test]
fn test_display_text_masks_secrets_split_by_format_characters() {
    let redactor = crate::ai::DefaultOutputRedactor::new();
    let display = |text: &str| redactor.redact_display_text(text, &Some, &[b"zqknownvalue42"]);
    for c in ['\u{200B}', '\u{AD}', '\u{2060}', '\u{FEFF}', '\u{202E}'] {
        let shown = display(&format!("key AKIAABCD{c}EFGHIJKLMNOP b"));
        assert!(!shown.contains("EFGHIJKLMNOP"), "{c:?}: {shown:?}");
        let shown = display(&format!("a zqknown{c}value42 b"));
        assert_eq!(shown, "a [REDACTED] b", "{c:?}");
    }
    let harmless = "a zq\u{200B}known b";
    assert_eq!(display(harmless), harmless);
}

/// A known value that holds a format character itself is found in a display
/// text that spells it with another one; a rest too short to stand for the
/// value is not searched.
#[test]
fn test_display_text_searches_a_known_value_with_format_characters_without_them() {
    let redactor = crate::ai::DefaultOutputRedactor::new();
    let display =
        |text: &str, value: &str| redactor.redact_display_text(text, &Some, &[value.as_bytes()]);
    assert_eq!(
        display("a zqknown\u{AD}value b", "zqknown\u{200B}value"),
        "a [REDACTED] b"
    );
    for (text, value) in [
        // Under four visible bytes.
        ("a zq\u{AD}k b", "zq\u{200B}k"),
        // Less than half of the value is visible.
        ("a zq\u{AD}kn b", "zqkn\u{200B}\u{200B}"),
    ] {
        assert_eq!(display(text, value), text, "{value:?}");
    }
}

/// The built-in rules behind one that needs a placeholder and the word next
/// to it. It runs before every rule that writes a placeholder, so only the
/// second pass of a display text can match it, and no further view can.
fn rules_with_an_anchor_behind_a_placeholder() -> &'static [PatternRule] {
    static RULES: std::sync::LazyLock<Vec<PatternRule>> = std::sync::LazyLock::new(|| {
        let mut rules = vec![PatternRule {
            regex: regex::Regex::new(r"(?P<head>\]\x{200B}pin )[0-9]+").unwrap(),
            replacement: "${head}[REDACTED]",
        }];
        rules.extend(built_in_patterns());
        rules
    });
    &RULES
}

fn display(text: &str) -> String {
    let reshape = |c| Some(c).filter(|&c| c != '`');
    redact_display(
        text,
        rules_with_an_anchor_behind_a_placeholder(),
        &[],
        &reshape,
        &[],
    )
}

/// The absorbing step across format characters comes last: run between the
/// two passes it took the word that the second pass needs.
#[test]
fn test_display_text_keeps_the_anchor_behind_a_placeholder() {
    for input in [
        "AKIAABCDEFGHIJKLMNOP\u{200B}pin 4711 end",
        "AKIAABCDEFGHIJKLMNOP\u{200B}pi`n 4711 end",
    ] {
        let shown = display(input);
        assert!(!shown.contains("4711"), "{input:?} -> {shown:?}");
        assert!(shown.ends_with(" end"), "{input:?} -> {shown:?}");
    }
    // And it still runs at the end.
    assert_eq!(
        display("x AKIAABCDEFGHIJKLMNOP\u{200B}tail y"),
        "x [REDACTED] y"
    );
}

/// The two passes of a display text with the absorbing step as it is without
/// format characters, written out here so that it does not follow a change of
/// the redactor's: what stays hidden at least.
fn two_plain_passes(text: &str) -> String {
    static ABSORB: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"[A-Za-z0-9+/.~-]*\[REDACTED\][A-Za-z0-9+/=._~-]*").unwrap()
    });
    let pass = |mut text: String| {
        for rule in rules_with_an_anchor_behind_a_placeholder() {
            text = rule.regex.replace_all(&text, rule.replacement).into_owned();
        }
        ABSORB.replace_all(&text, "[REDACTED]").into_owned()
    };
    let shown = text
        .chars()
        .filter(|&c| super::keeps_in_display_text(c))
        .collect();
    pass(pass(shown).chars().filter(|&c| c != '`').collect())
}

fn is_subsequence(part: &str, of: &str) -> bool {
    let mut rest = of.chars();
    part.chars().all(|c| rest.any(|d| d == c))
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(600))]

    /// Differential test of the display path: nothing is readable that the
    /// two passes alone hide.
    #[test]
    fn display_text_never_shows_more_than_the_two_plain_passes(
        parts in proptest::collection::vec(
            proptest::sample::select(vec![
                "AKIAABCDEFGHIJKLMNOP", "\u{200B}pin ", "4711", "AKIAABCDEFGHIJKLMNOP\u{200B}pin ", "pass", "word", "=", ": ",
                "hunter2geheim", " ", "`", "\u{200B}", "\u{AD}", "\n", "Bearer ", "token",
                "\"", "-", ".", "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            ]),
            1..10,
        ),
    ) {
        let input = parts.concat();
        let visible = |text: &str| without_format_chars(&text.replace("[REDACTED]", ""));
        let (shown, before) = (display(&input), two_plain_passes(&input));
        proptest::prop_assert!(
            is_subsequence(&visible(&shown), &visible(&before)),
            "{input:?}: {shown:?} shows more than {before:?}"
        );
    }
}
