//! Swappable sudo password and redactor of a session (Issue #355).

use ssh_manager_core::sync::{read_tolerating_poison, write_tolerating_poison};
use std::sync::Arc;

use ssh_manager_core::ai::{mask_literal_values, OutputRedactor};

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
    /// They survive a reconnect (the swap only replaces `inner`) and are
    /// masked before the pattern-based redactor runs.
    literal_secrets: std::sync::RwLock<Vec<Vec<u8>>>,
    /// Issue #2105: values kept out of `literal_secrets` in favour of the
    /// pattern redactor (removed from it, or never added). Never shrinks: every later rebuild and reconnect adds them to
    /// its patterns, and they are also masked byte-wise *after* the pattern
    /// redactor, so a redactor built without them cannot unmask them.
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
    /// extension rebuild path calls this; every other swap (reconnect) keeps
    /// the literal set add-only. Retained values are not affected. Text stored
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
        use secrecy::ExposeSecret;
        let known = read_tolerating_poison(&self.literal_secrets);
        known
            .iter()
            .filter(|k| {
                values.iter().any(|v| {
                    v.expose_secret()
                        .as_bytes()
                        .windows(k.len())
                        .any(|w| w == k.as_slice())
                })
            })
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
        // Longest first, like the literal set.
        retained.sort_by_key(|r| std::cmp::Reverse(r.expose_secret().len()));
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

    /// Replaces every literal secret in `bytes` with the redaction placeholder.
    fn mask_literals(&self, bytes: &[u8]) -> Vec<u8> {
        mask_literal_values(bytes, &read_tolerating_poison(&self.literal_secrets))
    }

    /// Like [`Self::mask_literals`], for the retained values.
    fn mask_retained(&self, bytes: &[u8]) -> Vec<u8> {
        use secrecy::ExposeSecret;
        let retained = read_tolerating_poison(&self.retained_secrets);
        let values: Vec<&[u8]> = retained
            .iter()
            .map(|r| r.expose_secret().as_bytes())
            .collect();
        mask_literal_values(bytes, &values)
    }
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
        let literals = read_tolerating_poison(&self.literal_secrets).clone();
        let mut all: Vec<&[u8]> = literals.iter().map(Vec::as_slice).collect();
        all.extend_from_slice(known);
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
}
