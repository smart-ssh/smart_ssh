//! Literal matching of the session secrets (issues #464, #1956): which parts
//! of a text the secrets of a session cover.

use std::ops::Range;

use ssh_manager_core::ai::OutputRedactor;

/// A session secret as the masking sees it.
///
/// The byte-exact match of `raw` in [`mask_in_turn`] is what masking did
/// before issue #1956, and the pattern rules run on its result. Everything
/// else a secret matches is masked on top (see [`mask_literals`]).
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Literal {
    /// As given.
    pub(super) raw: Vec<u8>,
    /// What is matched across format characters in the text. A secret without
    /// format characters is its own visible form. One with format characters
    /// has one only with at least [`MIN_VISIBLE_BYTES`] visible bytes, at
    /// least half of it visible and no format character at its start or end:
    /// otherwise a few visible characters would be masked in many places.
    visible: Option<Vec<u8>>,
}

/// Fewest visible bytes a secret with format characters must keep to be
/// matched without them.
const MIN_VISIBLE_BYTES: usize = 4;

impl Literal {
    pub(super) fn new(value: &[u8]) -> Self {
        let stripped = strip_format_chars(value).0;
        let skips = stripped.len() == value.len()
            || (stripped.len() >= MIN_VISIBLE_BYTES
                && stripped.len() * 2 >= value.len()
                && !edge_is_format_char(value));
        Self {
            raw: value.to_vec(),
            visible: (skips && !stripped.is_empty()).then_some(stripped),
        }
    }
}

// Byte comparisons of the literal search on this thread (tests only).
#[cfg(test)]
thread_local! {
    static COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn same_byte(a: u8, b: u8) -> bool {
    #[cfg(test)]
    COMPARISONS.with(|n| n.set(n.get() + 1));
    a == b
}

/// Start of every occurrence of `needle` in `hay`, overlapping ones included,
/// ascending. Linear in both lengths (Knuth-Morris-Pratt), whatever the text
/// repeats. An empty needle occurs nowhere.
fn occurrences(hay: &[u8], needle: &[u8]) -> Vec<usize> {
    let mut found = Vec::new();
    if needle.is_empty() || hay.len() < needle.len() {
        return found;
    }
    // Per prefix of the needle: the longest shorter prefix that also ends it.
    let mut fall = vec![0usize; needle.len()];
    let mut k = 0;
    for i in 1..needle.len() {
        while k > 0 && !same_byte(needle[i], needle[k]) {
            k = fall[k - 1];
        }
        if same_byte(needle[i], needle[k]) {
            k += 1;
        }
        fall[i] = k;
    }
    let mut k = 0;
    for (i, &byte) in hay.iter().enumerate() {
        while k > 0 && !same_byte(byte, needle[k]) {
            k = fall[k - 1];
        }
        if same_byte(byte, needle[k]) {
            k += 1;
        }
        if k == needle.len() {
            found.push(i + 1 - k);
            k = fall[k - 1];
        }
    }
    found
}

/// Every range of `text` that some secret matches: byte for byte, or its
/// visible part with at least one format character in between (none in front
/// of the first or behind the last byte). Overlapping matches are one range,
/// so a secret that cuts another apart leaves no visible rest of it. Sorted.
fn literal_ranges(text: &[u8], known: &[Literal]) -> Vec<Range<usize>> {
    if known.is_empty() {
        return Vec::new();
    }
    // The text without its format characters, built only if it has one.
    let stripped = has_format_char(text).then(|| strip_format_chars(text));
    // Per start position, the furthest end of a match beginning there.
    let mut reach = vec![0usize; text.len()];
    for literal in known {
        for start in occurrences(text, &literal.raw) {
            reach[start] = reach[start].max(start + literal.raw.len());
        }
        let (Some((view, at)), Some(visible)) = (&stripped, &literal.visible) else {
            continue;
        };
        for i in occurrences(view, visible) {
            let (start, end) = (at[i], at[i + visible.len() - 1] + 1);
            // Without a format character in between, this is the visible text
            // as it stands: only a byte-exact match (above) masks that.
            if end - start > visible.len() {
                reach[start] = reach[start].max(end);
            }
        }
    }
    let mut runs: Vec<Range<usize>> = Vec::new();
    for (start, &end) in reach.iter().enumerate().filter(|(_, &end)| end > 0) {
        match runs.last_mut() {
            Some(run) if start < run.end => run.end = run.end.max(end),
            _ => runs.push(start..end),
        }
    }
    runs
}

/// The masking of before issue #1956: one secret after the other (`known` is
/// longest first), each replaced byte for byte in the result of the previous
/// ones.
fn mask_in_turn(text: &[u8], known: &[Literal]) -> InTurn {
    let placeholder = ssh_manager_core::ai::REDACTED_PLACEHOLDER.as_bytes();
    let mut out = text.to_vec();
    let mut origin: Vec<(usize, usize)> = (0..text.len()).map(|i| (i, i + 1)).collect();
    let mut replaced = vec![false; text.len()];
    for literal in known {
        let len = literal.raw.len();
        let found = occurrences(&out, &literal.raw);
        if found.is_empty() {
            continue;
        }
        let mut next = Vec::with_capacity(out.len());
        let mut next_origin = Vec::with_capacity(origin.len());
        let mut copied = 0;
        for start in found {
            // Left to right, one that overlaps the previous one is skipped.
            if start < copied {
                continue;
            }
            next.extend_from_slice(&out[copied..start]);
            next_origin.extend_from_slice(&origin[copied..start]);
            copied = start + len;
            let whole = origin[start..copied]
                .iter()
                .fold((usize::MAX, 0), |(lo, hi), o| (lo.min(o.0), hi.max(o.1)));
            replaced[whole.0..whole.1].fill(true);
            next.extend_from_slice(placeholder);
            next_origin.extend(std::iter::repeat_n(whole, placeholder.len()));
        }
        next.extend_from_slice(&out[copied..]);
        next_origin.extend_from_slice(&origin[copied..]);
        (out, origin) = (next, next_origin);
    }
    InTurn {
        text: out,
        origin,
        replaced,
    }
}

/// Result of [`mask_in_turn`].
struct InTurn {
    text: Vec<u8>,
    /// Per byte of `text`: the range of the input it stands for.
    origin: Vec<(usize, usize)>,
    /// Per byte of the input: replaced by a placeholder.
    replaced: Vec<bool>,
}

/// What the pattern rules get to see (the result of [`mask_in_turn`]) and the
/// ranges of it that are to be masked on top: those standing for a part of a
/// match ([`literal_ranges`]) that the result still shows. The two are a union
/// on the positions of `text`, so what is masked on top takes no anchor away
/// from a pattern rule.
pub(super) fn mask_literals(text: &[u8], known: &[Literal]) -> (Vec<u8>, Vec<Range<usize>>) {
    let runs = literal_ranges(text, known);
    if runs.is_empty() {
        return (text.to_vec(), Vec::new());
    }
    let in_turn = mask_in_turn(text, known);
    // A match that is not fully replaced yet: mark all of it in the result,
    // the placeholders inside it included, so it becomes one.
    let mut open = vec![false; text.len()];
    for run in runs {
        if in_turn.replaced[run.clone()].contains(&false) {
            open[run].fill(true);
        }
    }
    let mut marked: Vec<Range<usize>> = Vec::new();
    for (i, &(lo, hi)) in in_turn.origin.iter().enumerate() {
        if !open[lo..hi].contains(&true) {
            continue;
        }
        match marked.last_mut() {
            Some(last) if last.end == i => last.end = i + 1,
            _ => marked.push(i..i + 1),
        }
    }
    (in_turn.text, marked)
}

/// Whether the live view may show `text[..cut]` while the rest of `text`
/// follows it. Not if a match ([`literal_ranges`]) reaches across `cut`: as one
/// span with an overlapping match it can leave the redacted text of both the
/// same. And not where the check of before issue #1956, `rules` on the result
/// of [`mask_in_turn`], holds the cut back.
pub(super) fn cut_is_settled(
    text: &[u8],
    cut: usize,
    known: &[Literal],
    rules: &dyn OutputRedactor,
) -> bool {
    let runs = literal_ranges(text, known);
    if runs.is_empty() {
        return true;
    }
    if runs.iter().any(|run| run.start < cut && cut < run.end) {
        return false;
    }
    let shown =
        |part: &[u8]| rules.redact_text(&String::from_utf8_lossy(&mask_in_turn(part, known).text));
    let before = shown(&text[..cut]);
    before.ends_with(['\n', '\r']) && shown(text).starts_with(&before)
}

/// True if `bytes` contains a Unicode format character.
fn has_format_char(bytes: &[u8]) -> bool {
    // Every format character is multi-byte, so ASCII is skipped quickly.
    (0..bytes.len())
        .any(|i| bytes[i] >= 0x80 && ssh_manager_core::ai::format_char_len(&bytes[i..]) > 0)
}

/// True if `value` starts or ends with a format character: the match takes
/// none in front of the first or behind the last byte, so the secret could not
/// spell itself.
fn edge_is_format_char(value: &[u8]) -> bool {
    let last = std::str::from_utf8(value)
        .ok()
        .and_then(|s| s.chars().next_back());
    ssh_manager_core::ai::format_char_len(value) > 0
        || last.is_some_and(|c| {
            let mut buf = [0; 4];
            ssh_manager_core::ai::format_char_len(c.encode_utf8(&mut buf).as_bytes()) > 0
        })
}

/// `value` without its Unicode format characters, and per byte of that its
/// position in `value`.
fn strip_format_chars(value: &[u8]) -> (Vec<u8>, Vec<usize>) {
    let mut out = Vec::with_capacity(value.len());
    let mut at = Vec::with_capacity(value.len());
    let mut i = 0;
    while i < value.len() {
        let skip = ssh_manager_core::ai::format_char_len(&value[i..]);
        if skip == 0 {
            out.push(value[i]);
            at.push(i);
            i += 1;
        } else {
            i += skip;
        }
    }
    (out, at)
}

#[cfg(test)]
mod tests;
