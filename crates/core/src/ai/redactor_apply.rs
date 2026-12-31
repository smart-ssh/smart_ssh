//! Applying the redactor's rules to command output and display texts: the
//! ordered rule list and the second pass (issue #1951), then the absorbing of
//! token fragments. Also the masking of literal secret values.

use std::ops::Range;

use regex::Regex;

use super::redactor::{PatternRule, REDACTED_PLACEHOLDER};
use super::redactor_key_names::{secret_spans, Span};
use super::terminal_escapes::{
    byte_mask, decode, decoded_ranges, needs_strip, redact_escaped, track, union_tracked, Origin,
    Rules,
};

/// Applies all `patterns` in order to `data`. Works on a (possibly lossy)
/// UTF-8 reading of the bytes: command output is practically always text, and
/// "replaced by a substitute character, but the secret is still found" suits
/// the fail-safe principle (Spec 0002 section 1) better than skipping the
/// redaction for non-UTF-8 output. Text with an escape introducer or a format
/// character is handled in `terminal_escapes` (issues #1605 and #1956), all
/// other text by [`redact_plain`]. The byte ranges `marked` of `data` (issue
/// #1956, see
/// [`OutputRedactor::redact_marked`](super::OutputRedactor::redact_marked)) are
/// masked on top of what the patterns find.
pub(super) fn redact_bytes(
    data: &[u8],
    patterns: &[PatternRule],
    literals: &[Regex],
    marked: &[Range<usize>],
) -> Vec<u8> {
    let rules: Vec<_> = patterns.iter().map(|r| (&r.regex, r.replacement)).collect();
    let spans = |text: &str| secret_spans(text, literals);
    let text = decode(data);
    let marked = decoded_ranges(data, marked);
    if needs_strip(&text) {
        let text = redact_escaped(&text, &rules, &spans, &marked, REDACTED_PLACEHOLDER);
        return absorb_regex_across_format()
            .replace_all(&text, REDACTED_PLACEHOLDER)
            .into_owned()
            .into_bytes();
    }
    let mut found = spans(&text);
    found.extend(marked.iter().map(|&(lo, hi)| Span {
        lo,
        hi,
        guard: None,
    }));
    redact_plain(text, &rules, &found, false).0.into_bytes()
}

/// The redaction of a text without an escape introducer or format character;
/// display texts use it for each of their two passes, whatever they contain.
///
/// Two passes (issue #1951, ADR 0180): `rules` stay the ordered rule list
/// that applied alone before. Beside it, `spans` (the values of whole secret
/// key names, multi-word passphrases, block scalars and literals, found on the
/// **original text**) are masked; the union of both is masked. A case that the
/// list masks stays masked whatever the second pass does. Token fragments next
/// to a placeholder are absorbed at the end.
///
/// With `with_origin` the result also says, per byte, which byte of `text` it
/// is (`None` for text that a rule or the masking wrote); without it that list
/// is empty. The text is the same either way.
pub(super) fn redact_plain(
    mut text: String,
    rules: &Rules<'_>,
    spans: &[Span],
    with_origin: bool,
) -> (String, Vec<Option<Origin>>) {
    if spans.is_empty() && !with_origin {
        for (re, replacement) in rules {
            if re.is_match(&text) {
                text = re.replace_all(&text, *replacement).into_owned();
            }
        }
        return (absorb_fragments_next_to_placeholders(&text), Vec::new());
    }
    let pass = track(&text, rules);
    let kept = pass.kept(text.len());
    let mask = byte_mask(text.len(), spans, |guard| kept[guard]);
    let (joined, origin) = union_tracked(&pass, &mask, &mask, &[], REDACTED_PLACEHOLDER);
    if !with_origin {
        return (absorb_fragments_next_to_placeholders(&joined), Vec::new());
    }
    let (absorbed, at) = absorb_tracked(&joined);
    let origin = compose(&origin, at);
    (absorbed, origin)
}

/// The origin after two steps: `second` points into the output of `first`.
pub(super) fn compose(
    first: &[Option<Origin>],
    second: Vec<Option<Origin>>,
) -> Vec<Option<Origin>> {
    second
        .into_iter()
        .map(|o| o.and_then(|(i, copied)| first[i].map(|(at, c)| (at, c || copied))))
        .collect()
}

/// Replaces every occurrence of each of the literal `values` in `data`, one
/// value after the other, with [`REDACTED_PLACEHOLDER`]. A plain substring
/// search: no value is too large or of the wrong encoding to be masked. Empty
/// values are ignored (they would match everywhere). Callers pass the longest
/// value first, so a secret that contains another is masked whole.
pub(super) fn mask_literal_values(data: &[u8], values: &[impl AsRef<[u8]>]) -> Vec<u8> {
    mask_values(data, values, |_, range| range, |_| {})
}

/// [`mask_literal_values`] on a text, with the origin of every byte. A match
/// that cuts a character (only a value that is not UTF-8 can) takes it whole.
pub(super) fn mask_literal_values_tracked(
    text: &str,
    values: &[impl AsRef<[u8]>],
) -> (String, Vec<Option<Origin>>) {
    let mut origin: Vec<Option<Origin>> = (0..text.len()).map(|i| Some((i, false))).collect();
    let out = mask_values(text.as_bytes(), values, whole_chars, |found| {
        origin = splice(&origin, found, &[None; REDACTED_PLACEHOLDER.len()]);
    });
    // Whole characters were replaced by ASCII, so nothing is lossy here.
    (String::from_utf8_lossy(&out).into_owned(), origin)
}

/// The masking behind both functions above. `widen` may extend a match,
/// `replaced` is told the ranges that each value takes out.
fn mask_values(
    data: &[u8],
    values: &[impl AsRef<[u8]>],
    widen: impl Fn(&[u8], Range<usize>) -> Range<usize>,
    mut replaced: impl FnMut(&[Range<usize>]),
) -> Vec<u8> {
    let mut out = data.to_vec();
    for value in values {
        let mut found: Vec<Range<usize>> = Vec::new();
        for range in occurrences(&out, value.as_ref()) {
            let range = widen(&out, range);
            match found.last_mut() {
                Some(last) if range.start < last.end => last.end = last.end.max(range.end),
                _ => found.push(range),
            }
        }
        if !found.is_empty() {
            replaced(&found);
            out = splice(&out, &found, REDACTED_PLACEHOLDER.as_bytes());
        }
    }
    out
}

/// Every place where one of `values` stands in `text`, overlapping ones
/// included, as spans for the second pass. Overlapping places of one value are
/// one span, so a repetitive value does not cost quadratic masking time.
pub(super) fn literal_value_spans(text: &str, values: &[impl AsRef<[u8]>]) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    for value in values {
        let value = value.as_ref();
        if value.is_empty() {
            continue;
        }
        let first = spans.len();
        for (start, window) in text.as_bytes().windows(value.len()).enumerate() {
            if window == value {
                let range = whole_chars(text.as_bytes(), start..start + value.len());
                match spans[first..].last_mut() {
                    Some(last) if range.start < last.hi => last.hi = last.hi.max(range.end),
                    _ => spans.push(Span::new(range.start, range.end)),
                }
            }
        }
    }
    spans
}

/// The non-overlapping matches of `value` in `data`, from left to right.
fn occurrences(data: &[u8], value: &[u8]) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut i = 0;
    while !value.is_empty() && i < data.len() {
        if data[i..].starts_with(value) {
            found.push(i..i + value.len());
            i += value.len();
        } else {
            i += 1;
        }
    }
    found
}

/// `range` widened to the character boundaries of the UTF-8 text `data`.
fn whole_chars(data: &[u8], mut range: Range<usize>) -> Range<usize> {
    let inside = |i: usize| data.get(i).is_some_and(|b| b & 0xC0 == 0x80);
    while inside(range.start) {
        range.start -= 1;
    }
    while inside(range.end) {
        range.end += 1;
    }
    range
}

/// `data` with each of the sorted, disjoint `ranges` replaced by `with`.
fn splice<T: Copy>(data: &[T], ranges: &[Range<usize>], with: &[T]) -> Vec<T> {
    let mut out = Vec::with_capacity(data.len());
    let mut last = 0;
    for range in ranges {
        out.extend_from_slice(&data[last..range.start]);
        out.extend_from_slice(with);
        last = range.end;
    }
    out.extend_from_slice(&data[last..]);
    out
}

/// The rule list alone, without the second pass: what the redactor masked
/// before issue #1951. Tests compare the result with it.
#[cfg(test)]
pub(super) fn redact_rules_only(text: &str, patterns: &[PatternRule]) -> String {
    let mut text = text.to_string();
    for rule in patterns {
        text = rule.regex.replace_all(&text, rule.replacement).into_owned();
    }
    absorb_fragments_next_to_placeholders(&text)
}

/// Spec 0068 (dritte Review-Runde, ERHÖHT): hat ein Muster nur einen Teil
/// eines längeren Tokens ersetzt (z. B. ein zufälliges `AKIA…` mitten in
/// einem Base64-Wert, einen Provider-Key mitten in einem Bearer-Token),
/// nimmt jedes spätere Muster, dessen Wert-Klasse kein `[` kennt, den Rest
/// nicht mehr mit — er bliebe im Klartext. Deshalb zum Schluss: jeder
/// Platzhalter schluckt die direkt angrenzenden Token-Zeichen
/// (Base64/URL-sicher). Es entsteht dadurch nie eine neue Redaction ohne
/// vorhandenen Platzhalter; `:`/`@`/Leerzeichen/Quotes begrenzen, so
/// bleiben z. B. Nutzer und Host einer URL lesbar. Links davon zählen `_`
/// und `=` nicht (vierte Review-Runde): so bleiben Schlüsselnamen wie
/// `GITHUB_TOKEN=`/`DB_PASSWORD=` lesbar; ein Rest vor dem Treffer ist der
/// Anfang des Werts, nicht sein Geheimnis-Kern.
fn absorb_fragments_next_to_placeholders(text: &str) -> String {
    if !text.contains(REDACTED_PLACEHOLDER) {
        return text.to_string();
    }
    absorb_regex()
        .replace_all(text, REDACTED_PLACEHOLDER)
        .into_owned()
}

/// [`absorb_fragments_next_to_placeholders`] with the origin of every byte.
pub(super) fn absorb_tracked(text: &str) -> (String, Vec<Option<Origin>>) {
    track_absorb(text, absorb_regex())
}

/// The absorbing step across format characters (issue #1956), for a text that
/// has some. It is only ever the last step: run earlier, it could take away the
/// anchor of a rule that runs afterwards.
pub(super) fn absorb_across_format(text: &str) -> String {
    track_absorb(text, absorb_regex_across_format()).0
}

fn track_absorb(text: &str, regex: &Regex) -> (String, Vec<Option<Origin>>) {
    let absorb = [(regex, REDACTED_PLACEHOLDER)];
    let pass = track(text, &absorb);
    let none = vec![false; text.len()];
    union_tracked(&pass, &none, &none, &[], REDACTED_PLACEHOLDER)
}

/// The placeholder together with the token characters around it.
fn absorb_regex() -> &'static Regex {
    static ABSORB: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    ABSORB.get_or_init(|| absorb_pattern(""))
}

/// [`absorb_regex`] where format characters count as token characters: they
/// are invisible, so a token that one splits is still one token.
fn absorb_regex_across_format() -> &'static Regex {
    static ABSORB: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    ABSORB.get_or_init(|| absorb_pattern(super::terminal_escapes::FORMAT_CLASS))
}

fn absorb_pattern(also: &str) -> Regex {
    Regex::new(&format!(
        r"[A-Za-z0-9+/.~{also}-]*\[REDACTED\][A-Za-z0-9+/=._~{also}-]*"
    ))
    .expect("eingebautes Platzhalter-Muster ist gültig")
}
