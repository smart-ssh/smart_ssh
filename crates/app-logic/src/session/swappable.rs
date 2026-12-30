//! Swappable sudo password and redactor of a session (Issue #355).

use ssh_manager_core::sync::{read_tolerating_poison, write_tolerating_poison};
use std::sync::Arc;

use ssh_manager_core::ai::OutputRedactor;

/// Issue #355: the stored sudo password of a session. Behind a lock so a
/// reconnect can replace it together with the redactor.
pub struct SwappableSudoPassword(std::sync::RwLock<Option<Arc<secrecy::SecretString>>>);

impl SwappableSudoPassword {
    pub fn new(value: Option<secrecy::SecretString>) -> Self {
        Self(std::sync::RwLock::new(value.map(Arc::new)))
    }

    /// The current password; the `Arc` stays valid after a later replacement.
    pub fn get(&self) -> Option<Arc<secrecy::SecretString>> {
        read_tolerating_poison(&self.0).clone()
    }

    /// `true` if a sudo password is stored.
    pub fn is_some(&self) -> bool {
        self.get().is_some()
    }

    /// `true` if no sudo password is stored.
    pub fn is_none(&self) -> bool {
        self.get().is_none()
    }

    /// Installs the password read again on a reconnect (`None` clears it).
    pub(super) fn replace(&self, value: Option<secrecy::SecretString>) {
        *write_tolerating_poison(&self.0) = value.map(Arc::new);
    }
}

/// Issue #355: the redactor of a session. Behind a lock so a reconnect can
/// rebuild it with the sudo password read again from the keychain; every
/// reader sees either the old or the new redactor, never none.
pub struct SwappableRedactor {
    inner: std::sync::RwLock<Arc<dyn OutputRedactor>>,
    /// Issue #464: literal secret values inserted by an outgoing transform.
    /// They survive a reconnect. They are masked before the pattern-based
    /// redactor runs, except those lying inside a retained value, which are
    /// masked after it. A rebuild may move values to `retained_secrets`.
    literal_secrets: std::sync::RwLock<Vec<Vec<u8>>>,
    /// Issue #2105: values handed from the byte-wise set to the pattern
    /// redactor. Never shrinks: every redactor installed by a rebuild or
    /// reconnect has them in its patterns, and they are masked byte-wise
    /// *after* the pattern redactor too, so one without them cannot unmask
    /// them. A literal lying inside one of them (also an equal one, added
    /// again) is masked with them, so that it does not cut them in pieces.
    /// Display texts get them as known values beside the literals.
    retained_secrets: std::sync::RwLock<Vec<secrecy::SecretString>>,
}

impl SwappableRedactor {
    /// Starts with `redactor` and an empty literal secret set.
    pub fn new(redactor: Box<dyn OutputRedactor>) -> Self {
        Self {
            inner: std::sync::RwLock::new(Arc::from(redactor)),
            literal_secrets: std::sync::RwLock::new(Vec::new()),
            retained_secrets: std::sync::RwLock::new(Vec::new()),
        }
    }

    fn current(&self) -> Arc<dyn OutputRedactor> {
        read_tolerating_poison(&self.inner).clone()
    }

    /// Swaps the pattern-based redactor; the literal secret set stays.
    pub(super) fn replace(&self, redactor: Box<dyn OutputRedactor>) {
        *write_tolerating_poison(&self.inner) = Arc::from(redactor);
    }

    /// Issue #635: replaces the pattern-based redactor **and** the literal
    /// secret set with exactly `secrets` (empty values ignored). Only the
    /// extension rebuild path calls this; a reconnect keeps the literal set
    /// add-only, an incomplete rebuild only removes values it retains. Retained values are not affected. Text stored
    /// already redacted is not touched.
    pub(super) fn replace_with_literals(
        &self,
        redactor: Box<dyn OutputRedactor>,
        secrets: &[secrecy::SecretString],
    ) {
        use secrecy::ExposeSecret;
        // Build the complete new set first, then install it with a single
        // assignment under one write guard: a concurrent reader sees either
        // the old or the new set, never an empty one (no fail-open window).
        let mut fresh: Vec<Vec<u8>> = Vec::new();
        for secret in secrets {
            let value = secret.expose_secret().as_bytes();
            if !value.is_empty() && !fresh.iter().any(|k| k == value) {
                fresh.push(value.to_vec());
            }
        }
        // Longest first, so a secret that contains another is masked whole.
        fresh.sort_by_key(|k| std::cmp::Reverse(k.len()));
        let mut known = write_tolerating_poison(&self.literal_secrets);
        *known = fresh;
        drop(known);
        self.replace(redactor);
    }

    /// Issue #464: from now on `secrets` are masked wherever this redactor
    /// runs (live output, result, ledger, history, logs). Called before the
    /// command that uses them starts, so its own output is already covered.
    /// Empty values are ignored (they would match everywhere).
    pub fn add_secret_values(&self, secrets: &[secrecy::SecretString]) {
        use secrecy::ExposeSecret;
        let mut known = write_tolerating_poison(&self.literal_secrets);
        for secret in secrets {
            let value = secret.expose_secret().as_bytes();
            if !value.is_empty() && !known.iter().any(|k| k == value) {
                known.push(value.to_vec());
            }
        }
        // Longest first, so a secret that contains another is masked whole.
        known.sort_by_key(|k| std::cmp::Reverse(k.len()));
    }

    /// The literal secrets that are part of (or equal to) one of `values`.
    pub fn literals_within(&self, values: &[secrecy::SecretString]) -> Vec<secrecy::SecretString> {
        let known = read_tolerating_poison(&self.literal_secrets);
        known
            .iter()
            .filter(|k| lies_within_any(k, values))
            .filter_map(|k| String::from_utf8(k.clone()).ok())
            .map(secrecy::SecretString::from)
            .collect()
    }

    /// Adds `secrets` to the retained set and removes any of them from the
    /// literal set (the caller covers them by the pattern redactor first).
    pub fn retain_as_patterns(&self, secrets: &[secrecy::SecretString]) {
        use secrecy::ExposeSecret;
        let mut retained = write_tolerating_poison(&self.retained_secrets);
        for secret in secrets {
            let value = secret.expose_secret();
            if !value.is_empty() && !retained.iter().any(|r| r.expose_secret() == value) {
                retained.push(secret.clone());
            }
        }
        drop(retained);
        // Removed only after they are retained: a reader never misses one.
        let mut known = write_tolerating_poison(&self.literal_secrets);
        known.retain(|k| {
            !secrets
                .iter()
                .any(|s| s.expose_secret().as_bytes() == k.as_slice())
        });
    }

    /// The values every rebuilt redactor must include in its patterns.
    pub fn retained_secrets(&self) -> Vec<secrecy::SecretString> {
        read_tolerating_poison(&self.retained_secrets).clone()
    }

    /// The byte-wise pass before the pattern redactor. Masks every literal
    /// that does not lie inside a retained value, together with whatever
    /// literal or retained value overlaps it.
    fn mask_literals(&self, bytes: &[u8]) -> Vec<u8> {
        use secrecy::ExposeSecret;
        // Literals first: a value moved to the retained set is added there
        // before it is removed here.
        let known = read_tolerating_poison(&self.literal_secrets);
        let retained = read_tolerating_poison(&self.retained_secrets);
        let mut spans = Vec::new();
        for value in known.iter() {
            let selected = !lies_within_any(value, &retained);
            spans.extend(occurrences(bytes, value).map(|(start, end)| (start, end, selected)));
        }
        for value in retained.iter() {
            let value = value.expose_secret().as_bytes();
            spans.extend(occurrences(bytes, value).map(|(start, end)| (start, end, false)));
        }
        mask_spans(bytes, spans)
    }

    /// The byte-wise pass after the pattern redactor: the retained values and
    /// the literals lying inside them. Existing placeholders stay whole.
    fn mask_retained(&self, bytes: &[u8]) -> Vec<u8> {
        use secrecy::ExposeSecret;
        let known = read_tolerating_poison(&self.literal_secrets);
        let retained = read_tolerating_poison(&self.retained_secrets);
        let placeholder = ssh_manager_core::ai::REDACTED_PLACEHOLDER.as_bytes();
        let placeholders: Vec<_> = occurrences(bytes, placeholder).collect();
        let spans = retained
            .iter()
            .map(|r| r.expose_secret().as_bytes())
            .chain(
                known
                    .iter()
                    .map(Vec::as_slice)
                    .filter(|k| lies_within_any(k, &retained)),
            )
            .flat_map(|value| occurrences(bytes, value))
            .filter(|(start, end)| !placeholders.iter().any(|(s, e)| s <= start && end <= e))
            .map(|(start, end)| (start, end, true))
            .collect();
        mask_spans(bytes, spans)
    }
}

/// Whether the non-empty `part` is contained in (or equals) one of `wholes`.
pub(crate) fn lies_within_any(part: &[u8], wholes: &[secrecy::SecretString]) -> bool {
    use secrecy::ExposeSecret;
    !part.is_empty()
        && wholes.iter().any(|w| {
            occurrences(w.expose_secret().as_bytes(), part)
                .next()
                .is_some()
        })
}

/// Every range of `bytes` equal to `value`, overlapping ones included.
fn occurrences<'a>(bytes: &'a [u8], value: &'a [u8]) -> impl Iterator<Item = (usize, usize)> + 'a {
    (0..bytes.len())
        .filter(move |&i| !value.is_empty() && bytes[i..].starts_with(value))
        .map(move |i| (i, i + value.len()))
}

/// The ranges of `bytes` that overlapping places of `values` cover together.
fn overlapping_runs<'a>(bytes: &'a [u8], values: &[&[u8]]) -> Vec<&'a [u8]> {
    let mut spans: Vec<(usize, usize)> = values
        .iter()
        .flat_map(|value| occurrences(bytes, value))
        .collect();
    spans.sort_unstable();
    spans.dedup_by(|next, merged| {
        let overlaps = next.0 < merged.1;
        if overlaps {
            merged.1 = merged.1.max(next.1);
        }
        overlaps
    });
    spans
        .into_iter()
        .map(|(start, end)| &bytes[start..end])
        .collect()
}

/// Merges overlapping spans and replaces each merged range that holds at least
/// one selected span (the third field) with one placeholder.
fn mask_spans(bytes: &[u8], mut spans: Vec<(usize, usize, bool)>) -> Vec<u8> {
    spans.sort_unstable_by_key(|span| span.0);
    spans.dedup_by(|next, merged| {
        let overlaps = next.0 < merged.1;
        if overlaps {
            merged.1 = merged.1.max(next.1);
            merged.2 |= next.2;
        }
        overlaps
    });
    let mut out = Vec::with_capacity(bytes.len());
    let mut done = 0;
    for (start, end, selected) in spans {
        if selected {
            out.extend_from_slice(&bytes[done..start]);
            out.extend_from_slice(ssh_manager_core::ai::REDACTED_PLACEHOLDER.as_bytes());
            done = end;
        }
    }
    out.extend_from_slice(&bytes[done..]);
    out
}

impl OutputRedactor for SwappableRedactor {
    fn redact(
        &self,
        output: &ssh_manager_core::ssh::CommandOutput,
    ) -> ssh_manager_core::ssh::CommandOutput {
        let masked = ssh_manager_core::ssh::CommandOutput {
            stdout: self.mask_literals(&output.stdout),
            stderr: self.mask_literals(&output.stderr),
            exit_code: output.exit_code,
            truncated: output.truncated,
        };
        let mut redacted = self.current().redact(&masked);
        redacted.stdout = self.mask_retained(&redacted.stdout);
        redacted.stderr = self.mask_retained(&redacted.stderr);
        redacted
    }

    fn redact_text(&self, text: &str) -> String {
        let masked = String::from_utf8_lossy(&self.mask_literals(text.as_bytes())).into_owned();
        let redacted = self.current().redact_text(&masked);
        String::from_utf8_lossy(&self.mask_retained(redacted.as_bytes())).into_owned()
    }

    fn redact_display_text(
        &self,
        text: &str,
        reshape: &dyn Fn(char) -> Option<char>,
        known: &[&[u8]],
    ) -> String {
        use secrecy::ExposeSecret;
        // Literals first: a value leaves that set only once it is retained.
        let literals = read_tolerating_poison(&self.literal_secrets).clone();
        let retained = self.retained_secrets();
        let mut all: Vec<&[u8]> = literals.iter().map(Vec::as_slice).collect();
        all.extend_from_slice(known);
        if retained.is_empty() {
            return self.current().redact_display_text(text, reshape, &all);
        }
        // Issue #2105: the known values are masked one after the other. With
        // the longest first, and overlapping places in `text` as one value of
        // their own, none of them cuts a retained value in pieces.
        all.extend(retained.iter().map(|r| r.expose_secret().as_bytes()));
        let runs = overlapping_runs(text.as_bytes(), &all);
        all.extend(runs);
        all.sort_by_key(|value| std::cmp::Reverse(value.len()));
        self.current().redact_display_text(text, reshape, &all)
    }
}

impl AsRef<dyn OutputRedactor> for SwappableRedactor {
    fn as_ref(&self) -> &(dyn OutputRedactor + 'static) {
        self
    }
}

#[cfg(test)]
mod tests {
    use secrecy::SecretString;
    use ssh_manager_core::ai::DefaultOutputRedactor;

    use super::*;

    /// Issue #2362: the session's redactor keeps the escape-aware redaction of
    /// provider texts and masks an added literal that only shows once the control
    /// characters are dropped, or that holds one itself.
    #[test]
    fn test_display_text_redaction_masks_split_and_multiline_secrets() {
        let redactor = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()));
        redactor.add_secret_values(&[
            SecretString::from("plain-secret-42".to_string()),
            SecretString::from("first-line\r\nsecond-line".to_string()),
        ]);
        let display = |text: &str| redactor.redact_display_text(text, &Some, &[]);
        assert_eq!(
            display("a AKIAABCD\u{1b}[31mEFGHIJKLMNOP b"),
            "a [REDACTED] b"
        );
        assert_eq!(display("a plain-\u{0}secret\r-42\u{7} b"), "a [REDACTED] b");
        assert_eq!(display("a first-line\r\nsecond-line b"), "a [REDACTED] b");
        assert_eq!(
            redactor.redact_display_text(
                "a plain-\u{202e}secret-42 b",
                &|c| Some(c).filter(|&c| c != '\u{202e}'),
                &[]
            ),
            "a [REDACTED] b"
        );
    }

    /// Issue #2362: an added value is masked whatever its size. Compiled into a
    /// pattern, this one would exceed the pattern size limit.
    #[test]
    fn test_display_text_redaction_masks_a_very_large_secret() {
        let secret = "q7".repeat(600_000);
        let redactor = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()));
        redactor.add_secret_values(&[SecretString::from(secret.clone())]);
        for text in [
            format!("a {secret} b"),
            format!("a {}\u{1b}[31m{} b", &secret[..10], &secret[10..]),
        ] {
            let shown = redactor.redact_display_text(&text, &Some, &[]);
            assert!(
                !shown.contains("q7q7"),
                "secret left, {} bytes",
                shown.len()
            );
            assert!(shown.starts_with("a [REDACTED]"), "{}", &shown[..20]);
        }
    }

    /// Issue #2362: an added value that an escape sequence splits is masked
    /// also where a rule copies the text around its own match back as readable.
    #[test]
    fn test_display_text_redaction_masks_a_split_secret_in_a_copied_part() {
        let redactor = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()));
        redactor.add_secret_values(&[SecretString::from("sessionvalue42".to_string())]);
        let text = "postgres://session\u{1b}[31mvalue42:pw1234@host/db";
        let shown = redactor.redact_display_text(text, &Some, &[]);
        assert!(!shown.contains("value42"), "{shown:?}");
        assert!(!shown.contains("pw1234"), "{shown:?}");
    }

    /// Issue #2362: an added value that also stands inside the placeholder is
    /// not searched a second time in masked text. That would break the
    /// placeholder up and leave the token characters next to it readable.
    #[test]
    fn test_display_text_redaction_does_not_search_known_values_in_placeholders() {
        let redactor = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()));
        redactor.add_secret_values(&[SecretString::from("ACT".to_string())]);
        let text = "x Zm9vACTcXV4 y";
        let shown = redactor.redact_display_text(text, &Some, &[]);
        assert!(
            !shown.contains("Zm9v") && !shown.contains("cXV4"),
            "{shown:?}"
        );
        // The same as two plain redactions of the text.
        assert_eq!(shown, redactor.redact_text(&redactor.redact_text(text)));
    }

    /// Issue #2105: retained values are masked in display texts as well, also
    /// by a redactor built without them, and no literal cuts them in pieces.
    #[test]
    fn test_display_text_redaction_masks_retained_values_whole() {
        let redactor = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()));
        let retained = SecretString::from("alpha1-bravo2-charlie3".to_string());
        redactor.add_secret_values(std::slice::from_ref(&retained));
        redactor.retain_as_patterns(&[retained]);
        redactor.add_secret_values(&[
            SecretString::from("bravo2".to_string()),
            SecretString::from("charlie3-delta4-echo5-foxtrot6".to_string()),
        ]);
        let display = |text: &str| redactor.redact_display_text(text, &Some, &[]);
        assert_eq!(display("a alpha1-bravo2-charlie3 b"), "a [REDACTED] b");
        assert_eq!(display("a alpha1-bravo2-\u{7}charlie3 b"), "a [REDACTED] b");
        assert_eq!(
            display("a alpha1-bravo2-charlie3-delta4-echo5-foxtrot6 b"),
            "a [REDACTED] b"
        );
    }
}
