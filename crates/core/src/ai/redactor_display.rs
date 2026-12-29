//! Redaction of untrusted texts that are shown to the user and stored
//! (issue #2362).
//!
//! A display text loses its control characters and is redacted, reshaped by
//! the caller (characters dropped or replaced) and redacted again. Only control
//! characters are cut before the first pass, so the printable rest of an escape
//! sequence stays visible. On top of these two passes, what the patterns find
//! on further views of the raw text is masked: as received, with each escape
//! sequence read as a space and read as absent, each also without control
//! characters and reshaped. The further views are applied to the result of the
//! two passes, never before them, so they can only add masking.

use regex::Regex;

use super::keeps_in_display_text;
use super::redactor::{PatternRule, REDACTED_PLACEHOLDER};
use super::redactor_apply::absorb_regex;
use super::redactor_key_names::{secret_spans, Span};
use super::terminal_escapes::{
    byte_mask, has_introducer, identity_view, strip_view, touches, track, union_tracked,
    view_ranges, Origin, Rules, Stripped,
};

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

    /// Applies `rules` and then masks the ranges that `extra` finds on the
    /// text as it was before them.
    fn run(&mut self, rules: &Rules<'_>, extra: &[Span]) {
        let pass = track(&self.text, rules);
        let kept = pass.kept(self.text.len());
        let mask = byte_mask(self.text.len(), extra, |guard| kept[guard]);
        let (text, origin) = union_tracked(&pass, &mask, &mask, REDACTED_PLACEHOLDER);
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
fn reshaped(view: &Stripped, reshape: &dyn Fn(char) -> Option<char>) -> Stripped {
    let mut out = Stripped {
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
    known: &[&str],
) -> String {
    let known: Vec<Regex> = known
        .iter()
        .filter(|k| !k.is_empty())
        .filter_map(|k| Regex::new(&regex::escape(k)).ok())
        .collect();
    let known_rules: Vec<_> = known.iter().map(|r| (r, REDACTED_PLACEHOLDER)).collect();
    let rules: Vec<_> = patterns.iter().map(|r| (&r.regex, r.replacement)).collect();
    let absorb = [(absorb_regex(), REDACTED_PLACEHOLDER)];
    let spans = |text: &str| secret_spans(text, literals);

    let shown: String = raw.chars().filter(|&c| keeps_in_display_text(c)).collect();
    let mut state = State::new(&shown);
    let redact = |state: &mut State| {
        state.run(&known_rules, &[]);
        let extra = spans(&state.text);
        state.run(&rules, &extra);
        state.run(&absorb, &[]);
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
    let view_rules: Vec<_> = known_rules.iter().chain(&rules).copied().collect();
    let (rule_ranges, extra_ranges) = view_ranges(&views, &view_rules, &spans);

    // Where each byte of `shown` sits in `raw`.
    let at = reshaped(&identity_view(raw), &filtered).raw;
    let mut text = String::with_capacity(state.text.len());
    let mut added = false;
    let mut in_run = false;
    for (b, c) in state.text.char_indices() {
        let found = state.origin[b].is_some_and(|(i, copied)| {
            touches(&extra_ranges, at[i]) || (!copied && touches(&rule_ranges, at[i]))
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
    let mut masked = State::new(&text);
    masked.run(&absorb, &[]);
    masked.text
}
