//! The [`OutputRedactor`] trait: what a redactor offers its callers.

use std::ops::Range;

use crate::ssh::CommandOutput;

use super::redactor::REDACTED_PLACEHOLDER;
use super::redactor_apply::mask_literal_values;

/// Läuft über einen [`CommandOutput`], bevor er als
/// `MessageContent::CommandResult` in den Kontext für die nächste
/// KI-Anfrage aufgenommen wird (Spec 0006, Abschnitt 5). Redaction passiert
/// **immer**, unabhängig vom gewählten Provider, auch bei lokalen Modellen.
pub trait OutputRedactor: Send + Sync {
    fn redact(&self, output: &CommandOutput) -> CommandOutput;

    /// Wendet dieselben Muster wie [`Self::redact`] auf eine reine
    /// Textzeichenkette an — für Stellen, die kein `CommandOutput` haben
    /// (z. B. das ausgeführte Kommando selbst).
    fn redact_text(&self, text: &str) -> String;

    /// The redacted form of an untrusted text for display and storage: its
    /// control characters but line break and tab are dropped (see
    /// [`keeps_in_display_text`](super::keeps_in_display_text)), it is
    /// redacted, reshaped as `reshape` says (`None` drops a character) and
    /// redacted again. `known` are literal secret values, masked in front of
    /// each of the two redactions. An implementation may mask more, never
    /// less; a wrapper has to forward this method.
    fn redact_display_text(
        &self,
        text: &str,
        reshape: &dyn Fn(char) -> Option<char>,
        known: &[&[u8]],
    ) -> String {
        let redact = |text: String| {
            let masked = mask_literal_values(text.as_bytes(), known);
            self.redact_text(&String::from_utf8_lossy(&masked))
        };
        let shown: String = text
            .chars()
            .filter(|&c| super::keeps_in_display_text(c))
            .collect();
        redact(redact(shown).chars().filter_map(reshape).collect())
    }

    /// Live view (issue #1956): `false` holds back the lines of `text` up to
    /// the line end `cut`, although their redaction is a prefix of that of
    /// `text`. An implementation that masks overlapping matches as one span
    /// needs this: equal redacted text does not show that no match of `text`
    /// reaches across `cut`. A wrapper has to forward this method.
    fn cut_is_settled(&self, _text: &str, _cut: usize) -> bool {
        true
    }

    /// [`Self::redact`] for one stream, with the byte ranges `marked` of
    /// `data` (sorted, without overlaps) masked on top of what the patterns
    /// find (issue #1956). The patterns see all of `data`, so a marked range
    /// takes no anchor away from them. An implementation that cannot combine
    /// the two keeps this default, which gives nothing of a marked stream
    /// away.
    fn redact_marked(&self, data: &[u8], marked: &[Range<usize>]) -> Vec<u8> {
        if !marked.is_empty() {
            return REDACTED_PLACEHOLDER.as_bytes().to_vec();
        }
        self.redact(&CommandOutput {
            stdout: data.to_vec(),
            stderr: Vec::new(),
            exit_code: None,
            truncated: false,
        })
        .stdout
    }
}
