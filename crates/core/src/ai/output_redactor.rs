//! The [`OutputRedactor`] trait, implemented by
//! [`DefaultOutputRedactor`](super::DefaultOutputRedactor) and by wrappers
//! around it.

use crate::ssh::CommandOutput;

use super::known_values;
use super::redactor_apply::{mask_literal_values, KnownSecrets};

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

    /// Like [`Self::redact`], and masks the `known` secret values as well,
    /// overlapping ones as one range (issue #2334, see `known_values`). The
    /// default masks `known.anywhere` first and then runs [`Self::redact`].
    fn redact_knowing(&self, output: &CommandOutput, known: KnownSecrets<'_>) -> CommandOutput {
        self.redact(&CommandOutput {
            stdout: known_values::mask(&output.stdout, known.anywhere).into_owned(),
            stderr: known_values::mask(&output.stderr, known.anywhere).into_owned(),
            exit_code: output.exit_code,
            truncated: output.truncated,
        })
    }

    /// [`Self::redact_knowing`] for a plain string.
    fn redact_text_knowing(&self, text: &str, known: KnownSecrets<'_>) -> String {
        let masked = known_values::mask(text.as_bytes(), known.anywhere);
        self.redact_text(&String::from_utf8_lossy(&masked))
    }

    /// The redacted form of an untrusted text for display and storage: its
    /// control characters but line break and tab are dropped (see
    /// [`keeps_in_display_text`](super::keeps_in_display_text)), it is
    /// redacted, reshaped as `reshape` says (`None` drops a character) and
    /// redacted again. `known` are literal secret values, masked in front of
    /// each of the two redactions; `also_known` are masked as well, after
    /// them, so that they only add masking. An implementation may mask more,
    /// never less; a wrapper has to forward this method.
    fn redact_display_text(
        &self,
        text: &str,
        reshape: &dyn Fn(char) -> Option<char>,
        known: &[&[u8]],
        also_known: &[&[u8]],
    ) -> String {
        let redact = |text: String| {
            let masked = mask_literal_values(text.as_bytes(), known);
            self.redact_text(&String::from_utf8_lossy(&masked))
        };
        let shown: String = text
            .chars()
            .filter(|&c| super::keeps_in_display_text(c))
            .collect();
        let redacted = redact(redact(shown).chars().filter_map(reshape).collect());
        let masked = mask_literal_values(redacted.as_bytes(), also_known);
        String::from_utf8_lossy(&masked).into_owned()
    }
}
