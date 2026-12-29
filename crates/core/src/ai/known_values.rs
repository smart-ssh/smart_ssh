//! Known secret values that a redaction masks beside its patterns (issue
//! #2334): found on the same original text as the patterns, raw and with
//! terminal escape sequences removed. All occurrences count, overlapping ones
//! too, and their union is masked once, so no value can cut another apart.

use std::borrow::Cow;

use super::redactor::REDACTED_PLACEHOLDER;
use super::redactor_key_names::Span;
use super::terminal_escapes::{decode, has_introducer, redact_decoded, strip};

/// Every occurrence of every value of `known` in `text`, also overlapping
/// ones (Knuth-Morris-Pratt: linear in the text for each value). Empty values
/// are ignored.
pub(super) fn spans(text: &str, known: &[&str]) -> Vec<Span> {
    let mut spans = Vec::new();
    for value in known.iter().map(|v| v.as_bytes()) {
        if value.is_empty() || value.len() > text.len() {
            continue;
        }
        // Per prefix of `value`: the length of its longest proper border.
        let mut border = vec![0; value.len()];
        let mut len = 0;
        for i in 1..value.len() {
            while len > 0 && value[i] != value[len] {
                len = border[len - 1];
            }
            len += usize::from(value[i] == value[len]);
            border[i] = len;
        }
        let mut len = 0;
        for (i, byte) in text.bytes().enumerate() {
            while len > 0 && byte != value[len] {
                len = border[len - 1];
            }
            len += usize::from(byte == value[len]);
            if len == value.len() {
                spans.push(Span::new(i + 1 - len, i + 1));
                len = border[len - 1];
            }
        }
    }
    spans
}

/// `true` if a value of `known` occurs in `data`, in either view.
pub(super) fn occurs(data: &[u8], known: &[&str]) -> bool {
    let text = decode(data);
    !spans(&text, known).is_empty()
        || (has_introducer(&text) && !spans(&strip(data), known).is_empty())
}

/// `data` with the `known` values masked and nothing else; unchanged (the same
/// bytes) if none occurs.
pub(super) fn mask<'a>(data: &'a [u8], known: &[&str]) -> Cow<'a, [u8]> {
    if !occurs(data, known) {
        return Cow::Borrowed(data);
    }
    let find = |text: &str| spans(text, known);
    Cow::Owned(redact_decoded(data, std::iter::empty(), &find, REDACTED_PLACEHOLDER).into_bytes())
}

#[cfg(test)]
mod tests {
    use super::{mask, spans};
    use crate::ai::{DefaultOutputRedactor, OutputRedactor};

    #[test]
    fn test_spans_find_overlapping_occurrences() {
        let found: Vec<_> = spans("aaaa abab", &["aa", "aba", "bab", ""])
            .iter()
            .map(|s| (s.lo, s.hi))
            .collect();
        assert_eq!(found, [(0, 2), (1, 3), (2, 4), (5, 8), (6, 9)]);
    }

    #[test]
    fn test_mask_keeps_the_bytes_without_an_occurrence() {
        let data = b"a\x1b[31mb\xff";
        assert_eq!(mask(data, &["zz"]).as_ref(), data);
    }

    #[test]
    fn test_mask_finds_a_value_split_by_an_escape_sequence() {
        assert_eq!(
            mask(b"x hun\x1b[0mter2 y", &["hunter2", "hun"]).as_ref(),
            b"x [REDACTED] y"
        );
    }

    #[test]
    fn test_known_value_inside_a_key_name_does_not_weaken_the_patterns() {
        assert_both_paths_hide(
            "password = Sup3rS3cretValue99",
            "password",
            "Sup3rS3cretValue99",
        );
    }

    /// The URL rule matches only once the known value with the space is a
    /// placeholder.
    #[test]
    fn test_patterns_run_again_over_a_masked_known_value() {
        assert_both_paths_hide("postgres://bob:pa ss!zz9@db/x", "pa ss", "!zz9");
    }

    fn assert_both_paths_hide(input: &str, known: &str, hidden: &str) {
        let redactor = DefaultOutputRedactor::new();
        let text = redactor.redact_text_knowing(input, &[known]);
        assert!(!text.contains(hidden), "{text:?}");
        let output = redactor.redact_knowing(
            &crate::ssh::CommandOutput {
                stdout: input.into(),
                stderr: input.into(),
                exit_code: Some(0),
                truncated: false,
            },
            &[known],
        );
        for stream in [output.stdout, output.stderr] {
            let stream = String::from_utf8_lossy(&stream);
            assert!(!stream.contains(hidden), "{stream:?}");
        }
    }
}
