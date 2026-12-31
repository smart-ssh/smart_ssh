//! Removal of terminal escape sequences and Unicode format characters before
//! redaction (issues #1605 and #1956, Spec 0068 Part 1).
//!
//! Colour and cursor codes between a key and its value, inside a PEM header
//! or in front of a token break every redaction pattern. The redactor masks
//! the union of the patterns on the raw text and on the text with the
//! sequences removed ([`redact_escaped`]; with both escape sequences and
//! format characters in the text, also on the two views with only one kind
//! removed), and, in every view, of the ranges of the second redaction pass
//! (issue #1951); the output never carries an escape sequence. Removed: CSI
//! (`ESC [` … final byte `0x40–0x7E`, also the 8-bit `0x9B` form), string
//! sequences (OSC `ESC ]`, DCS, SOS, PM, APC up to
//! `BEL` or `ESC \`), other two- and three-byte `ESC` sequences and a lone
//! `ESC`. SGR (`m`) and erase (`K`) leave no trace; every other sequence
//! (and a lone `ESC`/`0x9B`) becomes one space. A sequence never swallows a
//! line break: it ends in front of `\n` or `\r`, so lines stay line-based for
//! the live redactor. An unterminated sequence is removed up to the end of
//! the text.
//!
//! Texts for display are redacted differently (issue #2362, the
//! `redactor_display` module): they lose only their control characters. The
//! views of the raw text built here serve them too.
//!
//! Unicode format characters ([`is_format_char`], issue #1956) take the same
//! route: they are removed from the stripped view without a trace, but unlike
//! an escape sequence they are written back to the output between two bytes
//! that stay. Inside a masked span and next to a placeholder they are dropped.

/// Decodes `data` as UTF-8 (invalid bytes become U+FFFD, except a raw `0x9B`,
/// which is kept as the 8-bit CSI introducer) and removes terminal escape
/// sequences (`strip_escapes`), format characters (`strip_format`) or both:
/// the text of one of the views of [`redact_escaped`].
pub(crate) fn strip(data: &[u8], strip_escapes: bool, strip_format: bool) -> String {
    let text = decode(data);
    if !needs_strip(&text) {
        return text;
    }
    strip_tracked(&text, strip_escapes, strip_format).text
}

/// `text` without its format characters and, per byte of the result, the byte
/// range of `text` it stands for.
pub(super) fn format_free(text: &str) -> (String, Vec<Range<usize>>) {
    let view = strip_tracked(text, false, true);
    let sources = view.raw.iter().map(|&(lo, hi)| lo..hi).collect();
    (view.text, sources)
}

/// `value` without its format characters, if it has some and what is left is
/// long enough to stand for it: at least four bytes and half of the value.
/// A shorter rest would be masked in many places.
pub fn visible_form(value: &[u8]) -> Option<Vec<u8>> {
    let mut visible = Vec::with_capacity(value.len());
    let mut at = 0;
    while at < value.len() {
        match format_char_len(&value[at..]) {
            0 => {
                visible.push(value[at]);
                at += 1;
            }
            skipped => at += skipped,
        }
    }
    (visible.len() < value.len() && visible.len() >= 4 && visible.len() * 2 >= value.len())
        .then_some(visible)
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
/// without one and without a format character (see [`needs_strip`]) takes the
/// plain redaction path.
pub(crate) fn has_introducer(text: &str) -> bool {
    text.contains(['\u{1B}', '\u{9B}'])
}

/// Every character of the Unicode general category Format (`Cf`, Unicode
/// 16; issue #1956): soft hyphen, Arabic number signs and letter mark,
/// Mongolian vowel separator, zero-width and direction marks, bidi controls,
/// word joiner and invisible operators, BOM, interlinear annotation marks,
/// shorthand and musical format controls, tag characters. They are removed
/// from the view that the patterns also run on, so they cannot cut a secret
/// apart. In the output they stay where they are, except inside a masked span
/// and next to one (in front of or behind a placeholder), where they are
/// dropped.
pub(crate) fn is_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{AD}'
            | '\u{600}'..='\u{605}'
            | '\u{61C}'
            | '\u{6DD}'
            | '\u{70F}'
            | '\u{890}'..='\u{891}'
            | '\u{8E2}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{110BD}'
            | '\u{110CD}'
            | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0001}'
            | '\u{E0020}'..='\u{E007F}'
    )
}

/// [`is_format_char`] as the inside of a regex character class.
pub(crate) const FORMAT_CLASS: &str = r"\x{AD}\x{600}-\x{605}\x{61C}\x{6DD}\x{70F}\x{890}-\x{891}\x{8E2}\x{180E}\x{200B}-\x{200F}\x{202A}-\x{202E}\x{2060}-\x{2064}\x{2066}-\x{206F}\x{FEFF}\x{FFF9}-\x{FFFB}\x{110BD}\x{110CD}\x{13430}-\x{1343F}\x{1BCA0}-\x{1BCA3}\x{1D173}-\x{1D17A}\x{E0001}\x{E0020}-\x{E007F}";

/// Byte length of the format character at the start of `bytes`, 0 if the
/// bytes do not start with one. Literal secret matching outside the redactor
/// skips these characters as well.
pub fn format_char_len(bytes: &[u8]) -> usize {
    (2..=4.min(bytes.len()))
        .find_map(|n| std::str::from_utf8(&bytes[..n]).ok())
        .and_then(|s| s.chars().next())
        .filter(|c| is_format_char(*c))
        .map_or(0, char::len_utf8)
}

/// True if `text` needs the stripped view as well: an escape introducer or a
/// format character. Other text takes the plain redaction path.
pub(crate) fn needs_strip(text: &str) -> bool {
    has_introducer(text) || text.chars().any(is_format_char)
}

use super::redactor_key_names::{Span, SpanFinder};
use std::ops::Range;

/// Redaction rules: pattern and replacement (as for `Regex::replace_all`).
pub(crate) type Rules<'a> = [(&'a regex::Regex, &'a str)];

/// The byte ranges `marked` of `data` (sorted, without overlaps) as ranges of
/// [`decode`]`(data)`. A boundary that falls inside a character or an invalid
/// sequence widens the range to all of it.
pub(super) fn decoded_ranges(data: &[u8], marked: &[Range<usize>]) -> Vec<(usize, usize)> {
    if marked.is_empty() {
        return Vec::new();
    }
    // Where each character or invalid sequence starts, in `data` and decoded.
    let mut starts = Vec::new();
    let (mut raw, mut out) = (0, 0);
    for chunk in data.utf8_chunks() {
        for c in chunk.valid().chars() {
            starts.push((raw, out));
            raw += c.len_utf8();
            out += c.len_utf8();
        }
        let invalid = chunk.invalid();
        if !invalid.is_empty() {
            starts.push((raw, out));
            raw += invalid.len();
            out += decode(invalid).len();
        }
    }
    starts.push((raw, out));
    marked
        .iter()
        .map(|m| {
            let lo = starts.partition_point(|s| s.0 <= m.start).saturating_sub(1);
            let hi = starts.partition_point(|s| s.0 < m.end);
            (starts[lo].1, starts[hi.min(starts.len() - 1)].1)
        })
        .collect()
}

/// One flag per byte: covered by one of `spans` (a guarded span only if
/// `readable` holds for its guard).
pub(super) fn byte_mask(len: usize, spans: &[Span], readable: impl Fn(usize) -> bool) -> Vec<bool> {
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
///
/// `format_chars` (sorted; the input byte each one precedes, and the
/// character) are written back in front of a byte that stays, but only if the
/// byte before it stays too: next to a placeholder, inside a masked run or in
/// front of an input byte that a rule removed, a format character vanishes.
/// One at the end of the text (`before` is `masked.len()`) follows the last
/// byte if that stays.
fn union_text(
    pass: &Tracked,
    masked_copied: &[bool],
    masked: &[bool],
    format_chars: &[(usize, char)],
    placeholder: &str,
) -> String {
    union_tracked(pass, masked_copied, masked, format_chars, placeholder).0
}

/// A byte of the input of a pass that survived it, and whether a rule copied
/// it back from a capture group.
pub(super) type Origin = (usize, bool);

/// [`union_text`] with the [`Origin`] of every byte of the result (`None` for
/// a placeholder or other text that a rule wrote).
pub(super) fn union_tracked(
    pass: &Tracked,
    masked_copied: &[bool],
    masked: &[bool],
    format_chars: &[(usize, char)],
    placeholder: &str,
) -> (String, Vec<Option<Origin>>) {
    let mut out = String::with_capacity(pass.text.len());
    let mut origin = Vec::with_capacity(pass.text.len());
    let mut in_run = false;
    let mut prev_gone = false;
    let mut next_fmt = 0;
    for (b, c) in pass.text.char_indices() {
        if pass.replaced[b] {
            out.push(c);
            origin.resize(out.len(), None);
            in_run = false;
            prev_gone = true;
            continue;
        }
        let o = pass.own[b];
        // Entries in front of an input byte that is gone or masked.
        while format_chars.get(next_fmt).is_some_and(|f| f.0 < o) {
            next_fmt += 1;
        }
        if masked_copied[o] || (!pass.copied[b] && masked[o]) {
            if !in_run && !out.ends_with(placeholder) {
                out.push_str(placeholder);
                origin.resize(out.len(), None);
            }
            in_run = true;
            prev_gone = true;
        } else {
            while let Some(&(_, f)) = format_chars.get(next_fmt).filter(|f| f.0 == o) {
                if !prev_gone {
                    out.push(f);
                    origin.resize(out.len(), None);
                }
                next_fmt += 1;
            }
            out.push(c);
            for i in 0..c.len_utf8() {
                origin.push(Some((pass.own[b + i], pass.copied[b + i])));
            }
            in_run = false;
            prev_gone = false;
        }
    }
    if !prev_gone {
        for &(_, f) in format_chars.iter().filter(|f| f.0 >= masked.len()) {
            out.push(f);
            origin.resize(out.len(), None);
        }
    }
    (out, origin)
}

/// Text after the rules ran, with the origin of every byte.
pub(super) struct Tracked {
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
    pub(super) fn kept(&self, len: usize) -> Vec<bool> {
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
pub(super) fn track(input: &str, rules: &Rules<'_>) -> Tracked {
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

/// Redacts decoded text that contains an escape introducer or a format
/// character (issues #1605, #1956).
///
/// The result masks the union of up to four views of the text, each with the
/// patterns and the second pass (`extra`) run on it: (a) the raw text, as
/// before escape handling existed, so nothing masked there can leak; (b) the
/// text without escape sequences (each but SGR and erase becomes one space)
/// and without format characters, which finds secrets that either cut apart;
/// (c) without escape sequences but with format characters, the view before
/// format characters were handled, so a boundary made of both still counts;
/// (d) without format characters but with escape sequences raw, so a value
/// does not end at the space that stands for a sequence. A match in any view
/// is mapped onto the raw text; the output is written from (b): a match that
/// touches part of a removed sequence masks the whole stripped span it
/// touches. The output carries no escape sequence, and no format character
/// inside or next to a masked span; those elsewhere are written back. The
/// byte ranges `marked` of `raw` are masked on top.
pub(crate) fn redact_escaped(
    raw: &str,
    rules: &Rules<'_>,
    extra: &SpanFinder<'_>,
    marked: &[(usize, usize)],
    placeholder: &str,
) -> String {
    redact_escaped_views(raw, rules, extra, marked, placeholder, false)
}

/// [`redact_escaped`]; `all_views` builds all four views even where one equals
/// another (for the test that leaving them out changes nothing).
pub(crate) fn redact_escaped_views(
    raw: &str,
    rules: &Rules<'_>,
    extra: &SpanFinder<'_>,
    marked: &[(usize, usize)],
    placeholder: &str,
    all_views: bool,
) -> String {
    let stripped = strip_tracked(raw, true, true);
    let mut views = vec![identity_view(raw)];
    // Without a format character, view (c) is the stripped view and (d) the
    // raw one, and nothing needs to be dropped inside a masked span: neither
    // is built. Without an escape sequence, (c) is the raw view and (d) the
    // stripped one: its matches also decide where a format character inside a
    // masked span goes.
    if all_views || raw.chars().any(is_format_char) {
        if all_views || has_introducer(raw) {
            views.push(strip_tracked(raw, true, false));
            views.push(strip_tracked(raw, false, true));
        } else {
            views.push(strip_tracked(raw, false, true));
        }
    }
    let found = view_ranges(&views, rules, extra);
    let rule_ranges = merge_ranges(found.matched.iter().chain(marked));
    let extra_ranges = merge_ranges(found.extra.iter().chain(marked));

    // A byte copied back in the stripped pass whose raw bytes include one
    // that a view's rules removed is masked too, so no view ever shows less
    // than before.
    let pass = track(&stripped.text, rules);
    let kept = pass.kept(stripped.text.len());
    let own = byte_mask(stripped.text.len(), &extra(&stripped.text), |a| kept[a]);
    let masked_copied: Vec<bool> = stripped
        .raw
        .iter()
        .zip(&own)
        .map(|(r, own)| *own || touches(&extra_ranges, *r) || touches(&found.unreadable, *r))
        .collect();
    let masked: Vec<bool> = stripped
        .raw
        .iter()
        .map(|r| touches(&rule_ranges, *r))
        .collect();
    // A format character inside a range that a rule masked goes too.
    let format_chars: Vec<(usize, char)> = stripped
        .format_chars
        .iter()
        .filter(|f| !touches(&rule_ranges, f.raw))
        .map(|f| (f.before, f.c))
        .collect();
    union_text(&pass, &masked_copied, &masked, &format_chars, placeholder)
}

/// Sorted byte ranges without overlaps.
pub(super) type Ranges = Vec<(usize, usize)>;

/// What the patterns find on views of a raw text, as ranges of the raw text.
pub(super) struct ViewRanges {
    /// Everything a match of a rule or of `extra` covers.
    pub(super) matched: Ranges,
    /// The part found by `extra`.
    pub(super) extra: Ranges,
    /// The bytes that a view does not leave readable after its rules.
    pub(super) unreadable: Ranges,
}

pub(super) fn view_ranges(
    views: &[TextView],
    rules: &Rules<'_>,
    extra: &SpanFinder<'_>,
) -> ViewRanges {
    let mut rule_spans: Vec<(usize, usize)> = Vec::new();
    let mut extra_spans: Vec<(usize, usize)> = Vec::new();
    let mut unreadable: Vec<(usize, usize)> = Vec::new();
    for view in views {
        let pass = track(&view.text, rules);
        let kept = pass.kept(view.text.len());
        let to_raw = |lo: usize, hi: usize| (view.raw[lo].0, view.raw[hi - 1].1);
        unreadable.extend(
            view.raw
                .iter()
                .zip(&kept)
                .filter(|(_, kept)| !**kept)
                .map(|(r, _)| *r),
        );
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
    ViewRanges {
        matched: merge_ranges(rule_spans.iter().chain(&extra_spans)),
        extra: merge_ranges(extra_spans.iter()),
        unreadable: merge_ranges(unreadable.iter()),
    }
}

/// The raw text as a view: every byte maps to itself.
pub(super) fn identity_view(raw: &str) -> TextView {
    TextView {
        text: raw.to_string(),
        raw: (0..raw.len()).map(|i| (i, i + 1)).collect(),
        format_chars: Vec::new(),
    }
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
pub(super) fn touches(ranges: &[(usize, usize)], (lo, hi): (usize, usize)) -> bool {
    let i = ranges.partition_point(|s| s.1 <= lo);
    ranges.get(i).is_some_and(|s| s.0 < hi)
}

/// A form of a raw text (as received, or with characters dropped or
/// replaced) with the raw byte range of every byte.
pub(super) struct TextView {
    pub(super) text: String,
    pub(super) raw: Vec<(usize, usize)>,
    /// The format characters that [`strip_with`] removed, in text order.
    pub(super) format_chars: Vec<FormatChar>,
}

/// A format character removed from a view.
pub(super) struct FormatChar {
    /// Byte of the view's text it precedes (its length: at the end).
    before: usize,
    /// Its byte range in the raw text.
    raw: (usize, usize),
    c: char,
}

type Cs = [(usize, char)];

/// The text with the escape sequences (`strip_escapes`) and the format
/// characters (`strip_format`) taken out; what is not taken out stays as is.
fn strip_tracked(text: &str, strip_escapes: bool, strip_format: bool) -> TextView {
    strip_with(text, true, strip_escapes, strip_format)
}

/// The view of `text` without its escape sequences; format characters stay.
/// With `trace` a removed sequence becomes one space, except a complete SGR or
/// erase sequence; without it no removed sequence leaves anything.
pub(super) fn strip_view(text: &str, trace: bool) -> TextView {
    strip_with(text, trace, true, false)
}

fn strip_with(text: &str, trace: bool, strip_escapes: bool, strip_format: bool) -> TextView {
    let cs: Vec<(usize, char)> = text.char_indices().collect();
    let end_of = |k: usize| cs.get(k).map_or(text.len(), |x| x.0);
    let mut out = TextView {
        text: String::with_capacity(text.len()),
        raw: Vec::with_capacity(text.len()),
        format_chars: Vec::new(),
    };
    // With `trace`, one space that carries the whole raw range of the removed
    // sequence. Not called for a complete SGR or erase sequence.
    let sep = |out: &mut TextView, start: usize, end: usize| {
        if trace {
            out.text.push(' ');
            out.raw.push((start, end));
        }
    };
    let mut i = 0;
    while i < cs.len() {
        let (start, c) = cs[i];
        i += 1;
        match c {
            // `0x9B` followed by a parameter byte is a CSI; a bare one is
            // only the introducer, so a secret's first character is never
            // taken for the final byte.
            '\u{9B}' if strip_escapes => {
                if matches!(cs.get(i), Some(&(_, n)) if ('\u{20}'..='\u{3F}').contains(&n)) {
                    if !skip_csi(&cs, &mut i) {
                        sep(&mut out, start, end_of(i));
                    }
                } else {
                    sep(&mut out, start, end_of(i));
                }
            }
            '\u{1B}' if strip_escapes => match cs.get(i).map(|x| x.1) {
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
            c if strip_format && is_format_char(c) => out.format_chars.push(FormatChar {
                before: out.text.len(),
                raw: (start, end_of(i)),
                c,
            }),
            _ => {
                out.text.push(c);
                let end = end_of(i);
                out.raw.extend((start..end).map(|b| (b, b + 1)));
            }
        }
    }
    out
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
    /// The view without escape sequences, format characters kept.
    fn strip(data: &[u8]) -> String {
        super::strip(data, true, false)
    }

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
