//! Removal of terminal escape sequences before redaction (issue #1605,
//! Spec 0068 Part 1).
//!
//! Colour and cursor codes between a key and its value, inside a PEM header
//! or in front of a token break every redaction pattern. The redactor masks
//! the union of the patterns on the raw text, on the text with the
//! sequences removed and on two more views of it ([`redact_escaped`]), and, in
//! every view, of the ranges of the second redaction pass (issue #1951); the output never carries an
//! escape sequence. Removed: CSI (`ESC [` … final byte `0x40–0x7E`, also the 8-bit
//! `0x9B` form), string sequences (OSC `ESC ]`, DCS, SOS, PM, APC up to
//! `BEL` or `ESC \`), other two- and three-byte `ESC` sequences and a lone
//! `ESC`. SGR (`m`) and erase (`K`) leave no trace; every other sequence
//! (and a lone `ESC`/`0x9B`) becomes one space. A sequence never swallows a
//! line break: it ends in front of `\n` or `\r`, so lines stay line-based for
//! the live redactor. An unterminated sequence is removed up to the end of
//! the text.

/// Decodes `data` as UTF-8 (invalid bytes become U+FFFD, except a raw `0x9B`,
/// which is kept as the 8-bit CSI introducer) and
/// removes terminal escape sequences. Text without any escape introducer is
/// returned unchanged.
pub(crate) fn strip(data: &[u8]) -> String {
    let text = decode(data);
    if !has_introducer(&text) {
        return text;
    }
    strip_tracked(&text).text
}

/// Lossy UTF-8 decoding without removing any escape sequence.
pub(crate) fn decode(data: &[u8]) -> String {
    let mut text = String::with_capacity(data.len());
    for chunk in data.utf8_chunks() {
        text.push_str(chunk.valid());
        let invalid = chunk.invalid();
        if invalid.is_empty() {
            continue;
        }
        // One U+FFFD per invalid sequence, as `from_utf8_lossy`. A raw 0x9B
        // is the 8-bit CSI introducer (a lone continuation byte, so its own
        // chunk); keep it distinguishable from U+FFFD.
        text.push(if invalid == [0x9B] {
            '\u{9B}'
        } else {
            '\u{FFFD}'
        });
    }
    text
}

/// True if `text` contains an escape introducer (`ESC` or `0x9B`). Text
/// without one takes the plain redaction path.
pub(crate) fn has_introducer(text: &str) -> bool {
    text.contains(['\u{1B}', '\u{9B}'])
}

use super::redactor_key_names::{Span, SpanFinder};

/// Redaction rules: pattern and replacement (as for `Regex::replace_all`).
pub(crate) type Rules<'a> = [(&'a regex::Regex, &'a str)];

/// Decodes `data` and applies the rules in order, then masks the ranges that
/// `extra` finds on the original text as well (the union of both). Without
/// an escape introducer and without such a range that is exactly the plain
/// patterns, byte for byte; otherwise see [`redact_escaped`].
pub(crate) fn redact_decoded<'a>(
    data: &[u8],
    rules: impl Iterator<Item = (&'a regex::Regex, &'a str)>,
    extra: &SpanFinder<'_>,
    placeholder: &str,
) -> String {
    let mut text = decode(data);
    let rules: Vec<_> = rules.collect();
    if has_introducer(&text) {
        return redact_escaped(&text, &rules, extra, placeholder);
    }
    let spans = extra(&text);
    if spans.is_empty() {
        for (re, replacement) in rules {
            if re.is_match(&text) {
                text = re.replace_all(&text, replacement).into_owned();
            }
        }
        return text;
    }
    let pass = track(&text, &rules);
    let kept = pass.kept(text.len());
    let masked = byte_mask(text.len(), &spans, |guard| kept[guard]);
    union_text(&pass, &masked, &masked, placeholder)
}

/// One flag per byte: covered by one of `spans` (a guarded span only if
/// `readable` holds for its guard).
fn byte_mask(len: usize, spans: &[Span], readable: impl Fn(usize) -> bool) -> Vec<bool> {
    let mut mask = vec![false; len];
    for s in spans {
        if s.guard.is_none_or(&readable) {
            mask[s.lo.min(len)..s.hi.min(len)].fill(true);
        }
    }
    mask
}

/// The text of `pass` where every byte that no rule wrote itself and whose
/// input byte is flagged is masked. Text a rule copied back from a capture
/// group (`${head}[REDACTED]`, the head stays readable) is masked only where
/// `masked_copied` is set (what the second pass finds); everything else also
/// where `masked` is set. A run of masked bytes becomes one placeholder, none
/// next to a placeholder that a rule wrote.
fn union_text(
    pass: &Tracked,
    masked_copied: &[bool],
    masked: &[bool],
    placeholder: &str,
) -> String {
    let mut out = String::with_capacity(pass.text.len());
    let mut in_run = false;
    for (b, c) in pass.text.char_indices() {
        let o = pass.own[b];
        if !pass.replaced[b] && (masked_copied[o] || (!pass.copied[b] && masked[o])) {
            if !in_run && !out.ends_with(placeholder) {
                out.push_str(placeholder);
            }
            in_run = true;
        } else {
            out.push(c);
            in_run = false;
        }
    }
    out
}

/// Text after the rules ran, with the origin of every byte.
struct Tracked {
    text: String,
    /// Per byte of `text`: the byte range of the input it stems from (the
    /// range of the whole match for everything a rule produced).
    prov: Vec<(usize, usize)>,
    /// Per byte of `text`: written by a rule itself (a placeholder or other
    /// literal text of a replacement).
    replaced: Vec<bool>,
    /// Per byte of `text`: copied back from a capture group by a rule.
    copied: Vec<bool>,
    /// Per byte of `text` that is not `replaced`: the input byte it is.
    own: Vec<usize>,
}

impl Tracked {
    /// Per byte of the input (`len` bytes): still in the text, unreplaced.
    fn kept(&self, len: usize) -> Vec<bool> {
        let mut kept = vec![false; len];
        for (own, replaced) in self.own.iter().zip(&self.replaced) {
            if !replaced {
                kept[*own] = true;
            }
        }
        kept
    }

    fn untouched(input: &str) -> Self {
        Self {
            text: input.to_string(),
            prov: (0..input.len()).map(|i| (i, i + 1)).collect(),
            replaced: vec![false; input.len()],
            copied: vec![false; input.len()],
            own: (0..input.len()).collect(),
        }
    }

    /// Appends `range` of `src` unchanged.
    fn copy(&mut self, src: &Tracked, range: std::ops::Range<usize>, from_group: bool) {
        self.text.push_str(&src.text[range.clone()]);
        self.prov.extend_from_slice(&src.prov[range.clone()]);
        self.replaced
            .extend_from_slice(&src.replaced[range.clone()]);
        self.own.extend_from_slice(&src.own[range.clone()]);
        if from_group {
            self.copied.extend(std::iter::repeat_n(true, range.len()));
        } else {
            self.copied.extend_from_slice(&src.copied[range]);
        }
    }

    /// Appends text that a rule wrote itself for a match covering `whole`.
    fn literal(&mut self, text: &str, whole: (usize, usize)) {
        self.text.push_str(text);
        self.prov.extend(std::iter::repeat_n(whole, text.len()));
        self.replaced.extend(std::iter::repeat_n(true, text.len()));
        self.copied.extend(std::iter::repeat_n(false, text.len()));
        self.own.extend(std::iter::repeat_n(0, text.len()));
    }
}

/// A part of a replacement template (`Regex::replace_all` syntax).
enum Piece {
    Literal(String),
    Group(String),
}

/// Splits a replacement into literal text and capture group references
/// (`$name`, `${name}`, `$$`).
fn template_pieces(template: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut lit = String::new();
    let mut rest = template;
    while let Some(at) = rest.find('$') {
        lit.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let (name, tail) = if let Some(r) = rest.strip_prefix('$') {
            lit.push('$');
            rest = r;
            continue;
        } else if let Some(r) = rest.strip_prefix('{') {
            match r.split_once('}') {
                Some((name, tail)) => (name, tail),
                None => ("", rest),
            }
        } else {
            let n = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            (&rest[..n], &rest[n..])
        };
        if name.is_empty() {
            lit.push('$');
            continue;
        }
        if !lit.is_empty() {
            pieces.push(Piece::Literal(std::mem::take(&mut lit)));
        }
        pieces.push(Piece::Group(name.to_string()));
        rest = tail;
    }
    lit.push_str(rest);
    if !lit.is_empty() {
        pieces.push(Piece::Literal(lit));
    }
    pieces
}

/// Applies the rules in order, exactly like repeated `replace_all`, and
/// records where every output byte comes from.
fn track(input: &str, rules: &Rules<'_>) -> Tracked {
    let mut t = Tracked::untouched(input);
    for (re, replacement) in rules {
        if !re.is_match(&t.text) {
            continue;
        }
        let pieces = template_pieces(replacement);
        let mut next = Tracked {
            text: String::with_capacity(t.text.len()),
            prov: Vec::with_capacity(t.prov.len()),
            replaced: Vec::with_capacity(t.replaced.len()),
            copied: Vec::with_capacity(t.copied.len()),
            own: Vec::with_capacity(t.own.len()),
        };
        let mut last = 0;
        for caps in re.captures_iter(&t.text) {
            let Some(m) = caps.get(0) else { continue };
            next.copy(&t, last..m.start(), false);
            let whole = t.prov[m.start()..m.end()]
                .iter()
                .fold((usize::MAX, 0), |(lo, hi), &(l, h)| (lo.min(l), hi.max(h)));
            let whole = if m.is_empty() { (0, 0) } else { whole };
            for piece in &pieces {
                match piece {
                    Piece::Literal(text) => next.literal(text, whole),
                    Piece::Group(name) => {
                        let group = match name.parse::<usize>() {
                            Ok(i) => caps.get(i),
                            Err(_) => caps.name(name),
                        };
                        if let Some(g) = group {
                            let from = next.text.len();
                            next.copy(&t, g.range(), true);
                            next.prov[from..].fill(whole);
                        }
                    }
                }
            }
            last = m.end();
        }
        next.copy(&t, last..t.text.len(), false);
        t = next;
    }
    t
}

/// Redacts decoded text that contains an escape introducer (issue #1605).
///
/// The result masks the union of four views of the raw text: (a) the raw text
/// itself, as before escape handling existed, so nothing masked there can
/// leak; (b) the stripped text, where a removed sequence leaves one space,
/// which finds secrets that an escape sequence cut apart; (c) the stripped
/// text without that space and with the control characters dropped; (d) the
/// raw text with only the control characters dropped, as a per-character
/// filter leaves it. A secret that any of them joins is masked whichever view
/// the output follows. The second pass (`extra`) runs on every view as well.
/// Matches are mapped back onto the raw text by offsets; a match that touches
/// part of a removed sequence masks the whole stripped span it touches. The
/// output carries no escape sequence.
pub(crate) fn redact_escaped(
    raw: &str,
    rules: &Rules<'_>,
    extra: &SpanFinder<'_>,
    placeholder: &str,
) -> String {
    let views = [
        identity_view(raw),
        drop_controls(strip_view(raw, false)),
        drop_controls(identity_view(raw)),
    ];
    let mut rule_spans: Vec<(usize, usize)> = Vec::new();
    let mut extra_spans: Vec<(usize, usize)> = Vec::new();
    for view in &views {
        let pass = track(&view.text, rules);
        let kept = pass.kept(view.text.len());
        let to_raw = |lo: usize, hi: usize| (view.raw[lo].0, view.raw[hi - 1].1);
        rule_spans.extend(
            pass.prov
                .iter()
                .zip(&pass.replaced)
                .filter(|(&(lo, hi), r)| **r && lo < hi)
                .map(|(&(lo, hi), _)| to_raw(lo, hi)),
        );
        extra_spans.extend(
            extra(&view.text)
                .into_iter()
                .filter(|s| s.lo < s.hi && s.guard.is_none_or(|a| kept[a]))
                .map(|s| to_raw(s.lo, s.hi)),
        );
    }
    let rule_ranges = merge_ranges(rule_spans.iter().chain(&extra_spans));
    let extra_ranges = merge_ranges(extra_spans.iter());

    let stripped = strip_tracked(raw);
    let pass = track(&stripped.text, rules);
    let kept = pass.kept(stripped.text.len());
    let own = byte_mask(stripped.text.len(), &extra(&stripped.text), |a| kept[a]);
    let masked_copied: Vec<bool> = stripped
        .raw
        .iter()
        .zip(&own)
        .map(|(r, own)| *own || touches(&extra_ranges, *r))
        .collect();
    let masked: Vec<bool> = stripped
        .raw
        .iter()
        .map(|r| touches(&rule_ranges, *r))
        .collect();
    union_text(&pass, &masked_copied, &masked, placeholder)
}

/// The raw text as a view: every byte maps to itself.
fn identity_view(raw: &str) -> Stripped {
    Stripped {
        text: raw.to_string(),
        raw: (0..raw.len()).map(|i| (i, i + 1)).collect(),
        payload: false,
    }
}

/// Removes from a view exactly what the provider-text filter removes: every
/// control character but `\n` and `\t` (a carriage return included).
fn drop_controls(view: Stripped) -> Stripped {
    let mut out = Stripped {
        text: String::with_capacity(view.text.len()),
        raw: Vec::with_capacity(view.text.len()),
        payload: view.payload,
    };
    for (b, c) in view.text.char_indices() {
        if !keeps_in_provider_text(c) {
            continue;
        }
        out.text.push(c);
        out.raw.extend_from_slice(&view.raw[b..b + c.len_utf8()]);
    }
    out
}

/// What a provider text keeps of its characters: no control character but the
/// line break and the tab. The one definition for the filter and the views
/// that mirror it.
pub(crate) fn keeps_in_provider_text(c: char) -> bool {
    !c.is_control() || matches!(c, '\n' | '\t')
}

/// The union of byte ranges, sorted and without overlaps.
fn merge_ranges<'a>(ranges: impl Iterator<Item = &'a (usize, usize)>) -> Vec<(usize, usize)> {
    let mut sorted: Vec<(usize, usize)> = ranges.copied().collect();
    sorted.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (lo, hi) in sorted {
        match merged.last_mut() {
            Some(last) if lo <= last.1 => last.1 = last.1.max(hi),
            _ => merged.push((lo, hi)),
        }
    }
    merged
}

/// `true` if `(lo, hi)` overlaps one of the merged `ranges`.
fn touches(ranges: &[(usize, usize)], (lo, hi): (usize, usize)) -> bool {
    let i = ranges.partition_point(|s| s.1 <= lo);
    ranges.get(i).is_some_and(|s| s.0 < hi)
}

/// Stripped text with the raw byte range of every output byte.
struct Stripped {
    text: String,
    raw: Vec<(usize, usize)>,
    /// A removed sequence was more than a plain styling or cursor code (see
    /// [`carries_payload`]).
    payload: bool,
}

type Cs = [(usize, char)];

fn strip_tracked(text: &str) -> Stripped {
    strip_view(text, true)
}

fn strip_view(text: &str, trace: bool) -> Stripped {
    let cs: Vec<(usize, char)> = text.char_indices().collect();
    let end_of = |k: usize| cs.get(k).map_or(text.len(), |x| x.0);
    let mut out = Stripped {
        text: String::with_capacity(text.len()),
        raw: Vec::with_capacity(text.len()),
        payload: false,
    };
    // A removed sequence becomes one space carrying its whole raw range
    // (`trace: false` leaves nothing for the no-trace view of the text).
    let sep = |out: &mut Stripped, start: usize, end: usize| {
        if trace {
            out.text.push(' ');
            out.raw.push((start, end));
        }
        out.payload |= carries_payload(&text[start..end]);
    };
    let mut i = 0;
    while i < cs.len() {
        let (start, c) = cs[i];
        i += 1;
        match c {
            // `0x9B` followed by a parameter byte is a CSI; a bare one is
            // only the introducer, so a secret's first character is never
            // taken for the final byte.
            '\u{9B}' => {
                if matches!(cs.get(i), Some(&(_, n)) if ('\u{20}'..='\u{3F}').contains(&n)) {
                    if !skip_csi(&cs, &mut i) {
                        sep(&mut out, start, end_of(i));
                    }
                } else {
                    sep(&mut out, start, end_of(i));
                }
            }
            '\u{1B}' => match cs.get(i).map(|x| x.1) {
                Some('[') => {
                    i += 1;
                    if !skip_csi(&cs, &mut i) {
                        sep(&mut out, start, end_of(i));
                    }
                }
                Some(']' | 'P' | 'X' | '^' | '_') => {
                    i += 1;
                    skip_string(&cs, &mut i);
                    sep(&mut out, start, end_of(i));
                }
                // `-` and `.` stay out (a PEM header starts with dashes).
                Some(' ' | '#' | '%' | '(' | ')' | '*' | '+') => {
                    // Intermediates (`ESC ( B`), then one final byte.
                    while matches!(
                        cs.get(i),
                        Some(&(_, ' ' | '#' | '%' | '(' | ')' | '*' | '+'))
                    ) {
                        i += 1;
                    }
                    if matches!(cs.get(i), Some(&(_, n)) if ('\u{30}'..='\u{7E}').contains(&n)) {
                        i += 1;
                    }
                    sep(&mut out, start, end_of(i));
                }
                // Lone ESC (end of text, line break, printable character):
                // becomes a space and never eats the character after it,
                // which may be the first character of a secret.
                _ => sep(&mut out, start, end_of(i)),
            },
            _ => {
                out.text.push(c);
                let end = end_of(i);
                out.raw.extend((start..end).map(|b| (b, b + 1)));
            }
        }
    }
    out
}

/// `true` unless a removed sequence is one of a narrow allowlist of plain
/// styling and cursor codes: a CSI with only digits, `;` and `:` as parameters
/// and one of the final letters in [`PLAIN_CSI_FINALS`], the character-set
/// designations `ESC ( B`, `ESC ( 0`, `ESC ) B`, `ESC ) 0`, or a lone
/// introducer that consumed nothing. Everything else may have swallowed
/// printable characters (a final such as `|` or `~`, intermediates, a string
/// sequence's body, an unterminated sequence), so a reader cannot tell what
/// was cut.
fn carries_payload(seq: &str) -> bool {
    let body = if let Some(b) = seq.strip_prefix("\u{1B}[") {
        b
    } else if let Some(b) = seq.strip_prefix('\u{9B}') {
        if b.is_empty() {
            return false;
        }
        b
    } else {
        // A lone introducer consumed nothing; a character-set designation
        // is plain.
        return !(seq == "\u{1B}"
            || matches!(seq, "\u{1B}(B" | "\u{1B}(0" | "\u{1B})B" | "\u{1B})0"));
    };
    let mut chars = body.chars();
    match chars.next_back() {
        Some(f) if PLAIN_CSI_FINALS.contains(f) => {
            chars.any(|c| !(c.is_ascii_digit() || c == ';' || c == ':'))
        }
        _ => true,
    }
}

/// Final letters of the CSI sequences that only style or move the cursor:
/// SGR, erase, cursor movement and position.
const PLAIN_CSI_FINALS: &str = "mKJABCDEFGHf";

/// The text with its escape sequences removed (as [`strip`] does for bytes),
/// and `true` when a removed sequence was not one of the plain styling and
/// cursor codes (see [`carries_payload`]): a caller that shows the cleaned
/// text can tell the user that something was cut.
pub(crate) fn strip_checked(text: &str) -> (String, bool) {
    if !has_introducer(text) {
        return (text.to_string(), false);
    }
    let stripped = strip_tracked(text);
    (stripped.text, stripped.payload)
}

/// CSI body: parameter/intermediate bytes, then a final byte. Any other
/// character (a line break, say) ends the sequence without being consumed.
/// Returns true for an SGR/erase sequence (final byte `m` or `K`), which
/// leaves no trace; every other sequence becomes one space so that it still
/// separates a key from its value.
fn skip_csi(cs: &Cs, i: &mut usize) -> bool {
    while let Some(&(_, c)) = cs.get(*i) {
        match c {
            '\u{20}'..='\u{3F}' => *i += 1,
            '\u{40}'..='\u{7E}' => {
                *i += 1;
                return matches!(c, 'm' | 'K');
            }
            _ => return false,
        }
    }
    false
}

/// String sequence body: up to `BEL` or `ESC \` (both consumed). A line
/// break ends it unconsumed; so does an `ESC` not followed by `\`.
fn skip_string(cs: &Cs, i: &mut usize) {
    while let Some(&(_, c)) = cs.get(*i) {
        match c {
            '\u{7}' => {
                *i += 1;
                return;
            }
            '\u{1B}' => {
                *i += 1;
                if cs.get(*i).map(|x| x.1) == Some('\\') {
                    *i += 1;
                }
                return;
            }
            '\n' | '\r' => return,
            _ => *i += 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::strip;

    #[test]
    fn test_sgr_and_erase_are_removed() {
        assert_eq!(
            strip(b"\x1b[01;31m\x1b[Kpassword \x1b[m\x1b[K= hunter2"),
            "password = hunter2"
        );
    }

    #[test]
    fn test_osc_with_bel_and_st_is_removed() {
        assert_eq!(strip(b"a\x1b]0;title\x07b"), "a b");
        assert_eq!(strip(b"a\x1b]8;;http://x\x1b\\b"), "a b");
    }

    #[test]
    fn test_lone_esc_and_two_byte_sequences_are_removed() {
        assert_eq!(strip(b"a\x1bbcd"), "a bcd");
        assert_eq!(strip(b"a\x1b"), "a ");
        assert_eq!(strip(b"a\x1b\nb"), "a \nb");
        assert_eq!(strip(b"a\x1b(Bb"), "a b");
        assert_eq!(strip("x\u{9b}gsk".as_bytes()), "x gsk");
        assert_eq!(strip(b"x\x1b[2~gsk"), "x gsk");
        assert_eq!(strip(b"x\x1b[@eyJ"), "x eyJ");
    }

    #[test]
    fn test_unterminated_sequences_are_removed_to_the_end() {
        assert_eq!(strip(b"abc\x1b["), "abc ");
        assert_eq!(strip(b"abc\x1b[31"), "abc ");
        assert_eq!(strip(b"abc\x1b]0;title"), "abc ");
    }

    #[test]
    fn test_unterminated_sequence_keeps_the_line_break() {
        assert_eq!(strip(b"a\x1b[3\nsecret"), "a \nsecret");
        assert_eq!(strip(b"a\x1b]0;t\r\nb"), "a \r\nb");
    }

    #[test]
    fn test_c1_csi_is_removed_raw_and_encoded() {
        assert_eq!(strip(b"a\x9b31mb"), "ab");
        assert_eq!(strip("a\u{9b}31mb".as_bytes()), "ab");
    }

    #[test]
    fn test_plain_text_is_unchanged() {
        let s = "grüße ě (0x9B continuation) [31m 日本\n\r\t";
        assert_eq!(strip(s.as_bytes()), s);
        assert_eq!(strip(b"a\xffb"), "a\u{FFFD}b");
    }

    #[test]
    fn test_decode_matches_lossy_without_escape() {
        for data in [
            &b"abc\xE2\x82 def"[..],
            b"\xF0\x9F\x98",
            b"a\xffb\xC3",
            b"\xE2\x82\xE2\x82\xAC",
        ] {
            assert_eq!(
                super::decode(data),
                String::from_utf8_lossy(data),
                "{data:?}"
            );
        }
        assert_eq!(super::decode(b"x\x9by"), "x\u{9b}y");
    }

    // ---- Redaction of coloured output (issue #1605) ----

    use crate::ai::redactor_generators::secret_snippet;
    use crate::ai::redactor_reference::OutputRedactor as ReferenceTrait;
    use crate::ai::{DefaultOutputRedactor, OutputRedactor};
    use proptest::prelude::*;

    static REDACTOR: std::sync::LazyLock<DefaultOutputRedactor> =
        std::sync::LazyLock::new(DefaultOutputRedactor::new);

    fn red(text: &str) -> String {
        REDACTOR.redact_text(text)
    }

    static REFERENCE: std::sync::LazyLock<crate::ai::redactor_reference::DefaultOutputRedactor> =
        std::sync::LazyLock::new(crate::ai::redactor_reference::DefaultOutputRedactor::new);

    #[test]
    fn test_non_sgr_escapes_before_secrets_do_not_leak() {
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcdefghijklmnopqrstuvwxyz";
        let gsk = "gsk_abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJ";
        let inputs = [
            format!("x\x1b{gsk}"),
            format!("x\u{9b}{gsk}"),
            format!("x\x1b[2~{gsk}"),
            format!("x\x1b]0;t\x07{gsk}"),
            format!("x\x1b]8;;http://e\x1b\\{gsk}"),
            format!("x\x1b[@{jwt}"),
            "my\x1b[2~api-key: supersecret123".to_string(),
        ];
        let expected = [
            "x [REDACTED]",
            "x [REDACTED]",
            "x [REDACTED]",
            "x [REDACTED]",
            "x [REDACTED]",
            "x [REDACTED]",
            "my [REDACTED]",
        ];
        for (input, want) in inputs.iter().zip(expected) {
            assert_eq!(red(input), want, "{input:?}");
        }
    }

    #[test]
    fn test_non_sgr_escape_inside_secret_value_does_not_cut_it() {
        for (input, want) in [
            ("password=hun\x1b[2~ter2secret", "[REDACTED]"),
            ("token: abcd\x1b]0;t\x07efghsecretvalue", "[REDACTED]"),
            (
                "https://user:\x1b[2~hunter2pass@host/x",
                // The raw view masks the whole URL, so the union does too.
                "[REDACTED]",
            ),
        ] {
            assert_eq!(red(input), want, "{input:?}");
        }
    }

    /// Any escape sequence (not only SGR) around or in front of a secret.
    fn any_escape() -> impl Strategy<Value = &'static str> {
        proptest::sample::select(vec![
            "\x1b",
            "\u{9b}",
            "\x1b[2~",
            "\x1b[@",
            "\x1b[1;5H",
            "\x1b]0;t\x07",
            "\x1b]8;;http://e\x1b\\",
            "\x1bP1$r\x1b\\",
            "\x1b(B",
            "\x1b[0m",
            "\x1b[K",
            "\x1b ",
            "\x1b(",
            "\x1b[",
            "\x1b[31;",
            "\x1b[ ",
            "\u{9b} ",
        ])
    }

    #[test]
    fn test_incomplete_sequence_before_secret_leaks_nothing() {
        let tok = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
        let akia = "AKIAIOSFODNN7EXAMPLE";
        let cases: Vec<(String, &str)> = vec![
            (format!("x\x1b {tok}"), "[REDACTED]"),
            (format!("x\x1b({tok}"), "[REDACTED]"),
            (format!("x \x1b({akia}"), "x [REDACTED]"),
            (format!("x \x1b[{akia}"), "x [REDACTED]"),
            (format!("x\x1b[{tok}"), "[REDACTED]"),
            ("\x1b[31;password=hunter2secret".to_string(), "[REDACTED]"),
            ("\x1b[ password=hunter2secret".to_string(), "[REDACTED]"),
            ("\u{9b} password=hunter2secret".to_string(), "[REDACTED]"),
        ];
        for (input, expected) in cases {
            assert_eq!(red(&input), expected, "{input:?}");
        }
    }

    #[test]
    fn test_private_use_characters_without_escape_are_unchanged() {
        let s = "\u{E000} icon \u{F101} file \u{E0B0}";
        assert_eq!(red(s), s);
        assert_eq!(red("\u{E000}password=hunter2secret"), "\u{E000}[REDACTED]");
    }

    #[test]
    fn test_introducer_before_secret_keeps_placeholder_and_absorbs_tail() {
        assert_eq!(
            red("id \x1bAKIAIOSFODNN7EXAMPLEtailsecret99 y"),
            "id  [REDACTED] y"
        );
        assert_eq!(
            red("id \u{9b}AKIAIOSFODNN7EXAMPLEtailsecret99 y"),
            "id  [REDACTED] y"
        );
    }

    #[test]
    fn test_sgr_around_secret_leaves_exact_placeholder() {
        assert_eq!(
            red("x \x1b[31mAKIAIOSFODNN7EXAMPLE\x1b[0m y"),
            "x [REDACTED] y"
        );
    }

    #[test]
    fn test_sgr_coloured_tail_is_absorbed() {
        assert_eq!(
            red("k AKIAIOSFODNN7EXAMPLE\x1b[1mtailsecret99"),
            "k [REDACTED]"
        );
    }

    #[test]
    fn test_grep_color_password_value_is_masked() {
        let out = red("\x1b[01;31m\x1b[Kpassword \x1b[m\x1b[K= hunter2\n");
        assert!(!out.contains("hunter2"), "{out:?}");
        assert!(!out.contains('\u{1b}'), "{out:?}");
    }

    #[test]
    fn test_pem_header_with_sgr_masks_the_body() {
        let raw = "\x1b[31m-----BEGIN\x1b[0m \x1b[1mRSA PRIVATE KEY\x1b[0m-----\n\
                   MIIEowIBAAKCAQEAsecretbodyline1\nsecretbodyline2AAAA\n\
                   -----END RSA PRIVATE KEY-----\n";
        let out = red(raw);
        assert!(!out.contains("secretbodyline"), "{out:?}");
        assert!(!out.contains("MIIEowIBAAKCAQEA"), "{out:?}");
    }

    #[test]
    fn test_token_split_by_sgr_is_masked() {
        let out = red("ghp_abcdefghijkl\x1b[0mmnopqrstuvwxyz0123456789");
        assert!(!out.contains("abcdefghijkl"), "{out:?}");
        assert!(!out.contains("mnopqrstuvwxyz"), "{out:?}");
    }

    #[test]
    fn test_secret_right_after_lone_esc_or_c1_csi_is_masked() {
        let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
        for lead in ["\x1b", "\u{9b}"] {
            let out = red(&format!("{lead}{token}"));
            assert!(!out.contains("abcdefghijkl"), "{lead:?}: {out:?}");
        }
        let out = red("\x1bAKIAIOSFODNN7EXAMPLE");
        assert!(!out.contains("IOSFODNN7EXAMPLE"), "{out:?}");
        let pem = "\x1b-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEAsecretbody\n-----END RSA PRIVATE KEY-----";
        let out = red(pem);
        assert!(!out.contains("secretbody"), "{out:?}");
    }

    #[test]
    fn test_key_and_value_coloured_separately_is_masked() {
        let out = red("\x1b[36mpassword\x1b[0m=\x1b[33mhunter2secret\x1b[0m");
        assert!(!out.contains("hunter2secret"), "{out:?}");
    }

    #[test]
    fn test_redact_output_strips_stdout_and_stderr() {
        let o = crate::ssh::CommandOutput {
            stdout: b"\x1b[31mpassword\x1b[0m=hunter2".to_vec(),
            stderr: b"\x1b[31mpassword\x1b[0m=hunter3".to_vec(),
            exit_code: Some(0),
            truncated: false,
        };
        let r = DefaultOutputRedactor::new().redact(&o);
        let all = format!(
            "{}{}",
            String::from_utf8_lossy(&r.stdout),
            String::from_utf8_lossy(&r.stderr)
        );
        assert!(!all.contains("hunter"), "{all:?}");
        assert!(!all.contains('\u{1b}'), "{all:?}");
    }

    fn sgr() -> impl Strategy<Value = &'static str> {
        proptest::sample::select(vec![
            "\x1b[0m",
            "\x1b[01;31m",
            "\x1b[K",
            "\x1b[38;5;196m",
            "\x1b[m",
        ])
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(300))]

        /// Arbitrary (also incomplete) escapes in front of and behind a snippet
        /// never leave a secret the reference masks in the same input.
        #[test]
        fn any_escape_never_leaks_what_reference_masks(
            snip in secret_snippet(), a in any_escape(), c in any_escape(),
        ) {
            let mut text = snip.text.clone();
            for secret in &snip.secrets {
                text = text.replace(secret.as_str(), &format!("{a}{secret}{c}"));
            }
            let text = format!("{a}{text}{c}");
            let reference = ReferenceTrait::redact_text(&*REFERENCE, &text);
            let out = red(&text);
            for secret in snip.secrets.iter().filter(|s| !reference.contains(s.as_str())) {
                prop_assert!(!out.contains(secret.as_str()), "{secret:?} in {out:?} (input {text:?})");
            }
        }

        /// Escapes inserted at any char position (also inside or before a secret)
        /// never leave a literally present secret the reference masks in the
        /// same escaped input.
        #[test]
        fn escapes_at_random_positions_never_leak(
            snip in secret_snippet(),
            inserts in proptest::collection::vec((any::<usize>(), any_escape()), 1..6),
        ) {
            let mut chars: Vec<char> = snip.text.chars().collect();
            // Any insertion slot, including before secrets and in context words.
            let slots: Vec<usize> = (0..=chars.len()).collect();
            // Insert from the back so earlier positions stay valid.
            let mut picks: Vec<(usize, &str)> =
                inserts.iter().map(|(p, e)| (slots[p % slots.len()], *e)).collect();
            picks.sort_by_key(|x| std::cmp::Reverse(x.0));
            for (at, esc) in picks {
                for (i, ch) in esc.chars().enumerate() {
                    chars.insert(at + i, ch);
                }
            }
            let text: String = chars.into_iter().collect();
            let reference = ReferenceTrait::redact_text(&*REFERENCE, &text);
            let out = red(&text);
            for secret in snip
                .secrets
                .iter()
                .filter(|s| text.contains(s.as_str()) && !reference.contains(s.as_str()))
            {
                prop_assert!(!out.contains(secret.as_str()), "{secret:?} in {out:?} (input {text:?})");
            }
        }

        /// SGR-wrapped secret redacts exactly like the plain text.
        #[test]
        fn sgr_wrapped_equals_plain(snip in secret_snippet(), a in sgr(), c in sgr()) {
            let mut wrapped = snip.text.clone();
            for secret in &snip.secrets {
                wrapped = wrapped.replace(secret.as_str(), &format!("{a}{secret}{c}"));
            }
            prop_assert_eq!(red(&wrapped), red(&snip.text), "input {:?}", wrapped);
        }

        /// Random SGR around key, separator and value never lets a secret
        /// through.
        #[test]
        fn coloured_secret_is_still_redacted(
            snip in secret_snippet(),
            a in sgr(), b in sgr(), c in sgr(),
        ) {
            let mut text = String::new();
            for ch in snip.text.chars() {
                if matches!(ch, ' ' | '=' | ':' | '"' | '\'') {
                    text.push_str(a);
                    text.push(ch);
                    text.push_str(b);
                } else {
                    text.push(ch);
                }
            }
            for secret in &snip.secrets {
                text = text.replace(secret.as_str(), &format!("{a}{secret}{c}"));
            }
            // Only secrets the redactor masks in plain text count (some
            // low-entropy values are not masked there either).
            let plain = red(&snip.text);
            let out = red(&text);
            for secret in snip.secrets.iter().filter(|s| !plain.contains(s.as_str())) {
                prop_assert!(!out.contains(secret.as_str()), "{secret:?} in {out:?} (input {text:?})");
            }
        }
    }
}
