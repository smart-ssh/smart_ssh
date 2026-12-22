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
    /// They survive a reconnect (the swap only replaces `inner`) and are
    /// masked before the pattern-based redactor runs. Stored without Unicode
    /// format characters, which the match skips in the text as well
    /// (issue #1956).
    literal_secrets: std::sync::RwLock<Vec<Vec<u8>>>,
}

/// How a literal secret is stored: without its Unicode format characters
/// (invisible; issue #1956), or, when it consists of nothing else, as it is, so
/// that it is still masked (as an exact match, see [`match_len`]).
fn stored_form(value: &[u8]) -> Vec<u8> {
    let stripped = without_format_chars(value);
    if stripped.is_empty() {
        value.to_vec()
    } else {
        stripped
    }
}

/// `value` without its Unicode format characters.
fn without_format_chars(value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(value.len());
    let mut i = 0;
    while i < value.len() {
        let skip = ssh_manager_core::ai::format_char_len(&value[i..]);
        if skip == 0 {
            out.push(value[i]);
            i += 1;
        } else {
            i += skip;
        }
    }
    out
}

/// Length of the prefix of `text` that spells `secret` (stored without format
/// characters), if there is one: format characters between its bytes are part
/// of the match, so one inside a secret does not hide it (issue #1956). None
/// of them is taken in front of the first or behind the last byte. A secret
/// that starts with a format character consists of nothing else (see
/// [`stored_form`]) and matches exactly.
fn match_len(text: &[u8], secret: &[u8]) -> Option<usize> {
    if ssh_manager_core::ai::format_char_len(secret) > 0 {
        return text.starts_with(secret).then_some(secret.len());
    }
    let mut at = 0;
    for (n, byte) in secret.iter().enumerate() {
        if n > 0 {
            loop {
                let skip = ssh_manager_core::ai::format_char_len(text.get(at..)?);
                if skip == 0 {
                    break;
                }
                at += skip;
            }
        }
        if text.get(at) != Some(byte) {
            return None;
        }
        at += 1;
    }
    Some(at)
}

impl SwappableRedactor {
    /// Starts with `redactor` and an empty literal secret set.
    pub fn new(redactor: Box<dyn OutputRedactor>) -> Self {
        Self {
            inner: std::sync::RwLock::new(Arc::from(redactor)),
            literal_secrets: std::sync::RwLock::new(Vec::new()),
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
    /// the literal set add-only. Text stored already redacted is not touched.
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
            let value = stored_form(secret.expose_secret().as_bytes());
            if !value.is_empty() && !fresh.contains(&value) {
                fresh.push(value);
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
            let value = stored_form(secret.expose_secret().as_bytes());
            if !value.is_empty() && !known.contains(&value) {
                known.push(value);
            }
        }
        // Longest first, so a secret that contains another is masked whole.
        known.sort_by_key(|k| std::cmp::Reverse(k.len()));
    }

    /// Replaces every literal secret in `bytes` with the redaction placeholder.
    fn mask_literals(&self, bytes: &[u8]) -> Vec<u8> {
        let known = read_tolerating_poison(&self.literal_secrets);
        let placeholder = ssh_manager_core::ai::REDACTED_PLACEHOLDER.as_bytes();
        let mut out = bytes.to_vec();
        for secret in known.iter() {
            let mut next = Vec::with_capacity(out.len());
            let mut i = 0;
            while i < out.len() {
                if let Some(len) = match_len(&out[i..], secret) {
                    next.extend_from_slice(placeholder);
                    i += len;
                } else {
                    next.push(out[i]);
                    i += 1;
                }
            }
            out = next;
        }
        out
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
        self.current().redact(&masked)
    }

    fn redact_text(&self, text: &str) -> String {
        let masked = String::from_utf8_lossy(&self.mask_literals(text.as_bytes())).into_owned();
        self.current().redact_text(&masked)
    }
}

impl AsRef<dyn OutputRedactor> for SwappableRedactor {
    fn as_ref(&self) -> &(dyn OutputRedactor + 'static) {
        self
    }
}

#[cfg(test)]
mod format_char_tests {
    use super::*;
    use secrecy::SecretString;
    use ssh_manager_core::ai::DefaultOutputRedactor;

    fn swappable(secret: &str) -> SwappableRedactor {
        let r = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()));
        r.add_secret_values(&[SecretString::from(secret.to_string())]);
        r
    }

    /// Issue #1956: a format character inside a session secret does not hide
    /// it, in the output and in plain text; neighbours stay readable.
    #[test]
    fn test_session_secret_split_by_format_characters_is_masked() {
        let r = swappable("zq-session-secret-42");
        for c in ['\u{200B}', '\u{AD}', '\u{202E}', '\u{FEFF}', '\u{61C}'] {
            let text = format!("a=zq-{c}session-secret{c}-42 b=keep");
            assert_eq!(r.redact_text(&text), "a=[REDACTED] b=keep", "{c:?}");
            let out = ssh_manager_core::ssh::CommandOutput {
                stdout: text.clone().into_bytes(),
                stderr: text.into_bytes(),
                exit_code: Some(0),
                truncated: false,
            };
            let red = r.redact(&out);
            assert_eq!(red.stdout, b"a=[REDACTED] b=keep", "{c:?}");
            assert_eq!(red.stderr, b"a=[REDACTED] b=keep", "{c:?}");
        }
    }

    #[test]
    fn test_session_secret_with_format_characters_matches_plain_text() {
        let r = swappable("zq-\u{200B}session-secret");
        assert_eq!(r.redact_text("a=zq-session-secret b"), "a=[REDACTED] b");
        assert_eq!(
            r.redact_text("a=zq-session-secre b"),
            "a=zq-session-secre b"
        );
    }

    #[test]
    fn test_session_secret_of_format_characters_only_is_still_masked() {
        let r = swappable("\u{200B}\u{FEFF}");
        assert_eq!(r.redact_text("a \u{200B}\u{FEFF} b"), "a [REDACTED] b");
        assert_eq!(r.redact_text("a \u{200B} b"), "a \u{200B} b");
        let r = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()));
        r.replace_with_literals(
            Box::new(DefaultOutputRedactor::new()),
            &[SecretString::from("\u{200B}\u{200B}".to_string())],
        );
        assert_eq!(r.redact_text("x \u{200B}\u{200B} y"), "x [REDACTED] y");
    }

    #[test]
    fn test_format_characters_next_to_a_session_secret_are_dropped() {
        let r = swappable("zq-session-secret-42");
        assert_eq!(
            r.redact_text("\u{200B}zq-session-secret-42\u{200B}"),
            "[REDACTED]"
        );
        assert_eq!(
            r.redact_text("a\u{200B}b zq-session-secret-42"),
            "a\u{200B}b [REDACTED]"
        );
    }
}
