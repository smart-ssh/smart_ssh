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
    /// masked before the pattern-based redactor runs.
    literal_secrets: std::sync::RwLock<Vec<Vec<u8>>>,
    /// Issue #2334: the sudo password the installed pattern redactor was built
    /// from, recorded by a rebuild that applies. `None` = not recorded (the
    /// pattern came from a connect or reconnect, i.e. from the session's own
    /// sudo password); `Some(None)` = built without a sudo password.
    pattern_sudo: std::sync::RwLock<Option<Option<secrecy::SecretString>>>,
}

impl SwappableRedactor {
    /// Starts with `redactor` and an empty literal secret set.
    pub fn new(redactor: Box<dyn OutputRedactor>) -> Self {
        Self {
            inner: std::sync::RwLock::new(Arc::from(redactor)),
            literal_secrets: std::sync::RwLock::new(Vec::new()),
            pattern_sudo: std::sync::RwLock::new(None),
        }
    }

    fn current(&self) -> Arc<dyn OutputRedactor> {
        read_tolerating_poison(&self.inner).clone()
    }

    /// Swaps the pattern-based redactor; the literal secret set stays.
    /// The recorded sudo password of the pattern is dropped: whoever swaps
    /// without recording one built it from the session's own password.
    pub(super) fn replace(&self, redactor: Box<dyn OutputRedactor>) {
        *write_tolerating_poison(&self.pattern_sudo) = None;
        *write_tolerating_poison(&self.inner) = Arc::from(redactor);
    }

    /// Issue #2334: records the sudo password the pattern redactor just
    /// swapped in was built from. Call right after the swap, under the
    /// rebuild apply lock.
    pub(crate) fn record_pattern_sudo(&self, sudo: Option<secrecy::SecretString>) {
        *write_tolerating_poison(&self.pattern_sudo) = Some(sudo);
    }

    /// The sudo password the installed pattern was built from, if a rebuild
    /// recorded it.
    pub(crate) fn recorded_pattern_sudo(&self) -> Option<Option<secrecy::SecretString>> {
        read_tolerating_poison(&self.pattern_sudo).clone()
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

    /// The literal secret values masked right now (issue #2334: the registration
    /// extend keeps them when it swaps in a rebuilt redactor).
    pub(crate) fn literal_secret_values(&self) -> Vec<secrecy::SecretString> {
        read_tolerating_poison(&self.literal_secrets)
            .iter()
            .map(|v| secrecy::SecretString::from(String::from_utf8_lossy(v).into_owned()))
            .collect()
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

    /// Replaces every literal secret in `bytes` with the redaction placeholder.
    fn mask_literals(&self, bytes: &[u8]) -> Vec<u8> {
        let known = read_tolerating_poison(&self.literal_secrets);
        let placeholder = ssh_manager_core::ai::REDACTED_PLACEHOLDER.as_bytes();
        let mut out = bytes.to_vec();
        for secret in known.iter() {
            let mut next = Vec::with_capacity(out.len());
            let mut i = 0;
            while i < out.len() {
                if out[i..].starts_with(secret) {
                    next.extend_from_slice(placeholder);
                    i += secret.len();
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
