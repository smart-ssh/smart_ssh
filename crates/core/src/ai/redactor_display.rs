//! Redaction of untrusted texts that are shown to the user and stored
//! (issue #2362).
//!
//! A display text loses its control characters and is redacted, reshaped by
//! the caller (characters dropped or replaced) and redacted again. Each of the
//! two passes is the plain redaction: the known literal values, then
//! `redactor_apply::redact_plain`, the same functions that redact any other
//! text without an escape introducer, here keeping track of where every byte comes from. Only control
//! characters are cut before the first pass, so the printable rest of an escape
//! sequence stays visible. On top of the two passes, what the patterns and
//! literals find on further views of the raw text is masked: as received, with
//! each escape sequence read as a space and read as absent, each also without
//! control characters and reshaped. The further views are applied to the result
//! of the two passes, never before them, so they can only add masking.

use regex::Regex;

use super::redactor::{PatternRule, REDACTED_PLACEHOLDER};
use super::redactor_apply::{
    absorb_regex, literal_value_spans, mask_literal_values_tracked, redact_plain,
};
use super::redactor_key_names::secret_spans;
use super::terminal_escapes::{
    has_introducer, identity_view, strip_view, touches, track, union_tracked, view_ranges, Origin,
    TextView, ViewRanges,
};

/// What a text shown to the user (and stored) keeps of its characters: no
/// control character but the line break and the tab.
pub fn keeps_in_display_text(c: char) -> bool {
    !c.is_control() || matches!(c, '\n' | '\t')
}

/// The text after some redaction steps and, per byte, the byte of the filtered
/// input it still is (`None` for a placeholder or other text a rule wrote).
struct State {
    text: String,
    origin: Vec<Option<Origin>>,
}

impl State {
    fn new(text: &str) -> Self {
        Self {
            text: text.to_string(),
            origin: (0..text.len()).map(|i| Some((i, false))).collect(),
        }
    }

    /// Takes over the result of a step on `self.text`.
    fn apply(&mut self, (text, origin): (String, Vec<Option<Origin>>)) {
        self.origin = origin
            .into_iter()
            .map(|o| o.and_then(|(i, copied)| self.origin[i].map(|(at, c)| (at, c || copied))))
            .collect();
        self.text = text;
    }

    /// Drops or replaces characters as `reshape` says.
    fn reshape(&mut self, reshape: &dyn Fn(char) -> Option<char>) {
        let mut text = String::with_capacity(self.text.len());
        let mut origin = Vec::with_capacity(self.origin.len());
        for (b, c) in self.text.char_indices() {
            if let Some(new) = reshape(c) {
                text.push(new);
                origin.extend(std::iter::repeat_n(self.origin[b], new.len_utf8()));
            }
        }
        self.text = text;
        self.origin = origin;
    }
}

/// Keeps of `view` what `reshape` keeps, replaced as it says.
fn reshaped(view: &TextView, reshape: &dyn Fn(char) -> Option<char>) -> TextView {
    let mut out = TextView {
        text: String::with_capacity(view.text.len()),
        raw: Vec::with_capacity(view.raw.len()),
    };
    for (b, c) in view.text.char_indices() {
        if let Some(new) = reshape(c) {
            let range = (view.raw[b].0, view.raw[b + c.len_utf8() - 1].1);
            out.text.push(new);
            out.raw.extend(std::iter::repeat_n(range, new.len_utf8()));
        }
    }
    out
}

/// The redacted display form of `raw`, see the module documentation. `known`
/// are literal secret values that are masked in front of the patterns.
pub(super) fn redact_display(
    raw: &str,
    patterns: &[PatternRule],
    literals: &[Regex],
    reshape: &dyn Fn(char) -> Option<char>,
    known: &[&[u8]],
) -> String {
    let rules: Vec<_> = patterns.iter().map(|r| (&r.regex, r.replacement)).collect();
    let spans = |text: &str| {
        let mut spans = secret_spans(text, literals);
        spans.extend(literal_value_spans(text, known));
        spans
    };

    let shown: String = raw.chars().filter(|&c| keeps_in_display_text(c)).collect();
    let mut state = State::new(&shown);
    let redact = |state: &mut State| {
        state.apply(mask_literal_values_tracked(&state.text, known));
        let found = spans(&state.text);
        state.apply(redact_plain(state.text.clone(), &rules, &found, true));
    };
    redact(&mut state);
    state.reshape(reshape);
    redact(&mut state);
    if shown == raw && shown.chars().all(|c| reshape(c) == Some(c)) {
        return state.text;
    }

    let mut views = vec![identity_view(raw)];
    if has_introducer(raw) {
        views.push(strip_view(raw, true));
        views.push(strip_view(raw, false));
    }
    let filtered = |c| Some(c).filter(|&c| keeps_in_display_text(c));
    let without_controls: Vec<_> = views.iter().map(|v| reshaped(v, &filtered)).collect();
    views.extend(without_controls);
    let after_reshape: Vec<_> = views.iter().map(|v| reshaped(v, reshape)).collect();
    views.extend(after_reshape);
    let ViewRanges {
        matched,
        extra,
        unreadable,
    } = view_ranges(&views, &rules, &spans);

    // Where each byte of `shown` sits in `raw`.
    let at = reshaped(&identity_view(raw), &filtered).raw;
    let mut text = String::with_capacity(state.text.len());
    let mut added = false;
    let mut in_run = false;
    for (b, c) in state.text.char_indices() {
        // A match also covers what a rule copies back as readable (`copied`);
        // that stays, unless another rule replaces it on some view.
        let found = state.origin[b].is_some_and(|(i, copied)| {
            touches(&extra, at[i])
                || touches(&unreadable, at[i])
                || (!copied && touches(&matched, at[i]))
        });
        if found {
            if !in_run && !text.ends_with(REDACTED_PLACEHOLDER) {
                text.push_str(REDACTED_PLACEHOLDER);
            }
            added = true;
        } else {
            text.push(c);
        }
        in_run = found;
    }
    if !added {
        return state.text;
    }
    let absorb = [(absorb_regex(), REDACTED_PLACEHOLDER)];
    let pass = track(&text, &absorb);
    let none = vec![false; text.len()];
    union_tracked(&pass, &none, &none, REDACTED_PLACEHOLDER).0
}
