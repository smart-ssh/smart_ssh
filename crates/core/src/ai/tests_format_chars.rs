//! Redactor tests for issue #1956: Unicode format characters (zero-width,
//! soft hyphen, bidi marks, BOM) inside a secret or between a key and its
//! value do not hide it (Spec 0068).

use super::*;
use crate::ai::live_redaction::LiveOutputRedactor;

const FORMAT: [char; 7] = [
    '\u{200B}', '\u{00AD}', '\u{202E}', '\u{2060}', '\u{FEFF}', '\u{180E}', '\u{2069}',
];

fn redact(text: &str) -> String {
    DefaultOutputRedactor::new().redact_text(text)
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
