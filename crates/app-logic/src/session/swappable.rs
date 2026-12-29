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

/// The pattern-based redactor and the sudo password it was built from. One
/// value, so the two can never describe different builds.
struct InstalledPattern {
    redactor: Arc<dyn OutputRedactor>,
    sudo: Option<secrecy::SecretString>,
}

/// Issue #355: the redactor of a session. Behind a lock so a reconnect can
/// rebuild it with the sudo password read again from the keychain; every
/// reader sees either the old or the new redactor, never none.
pub struct SwappableRedactor {
    inner: std::sync::RwLock<InstalledPattern>,
    /// Issue #464: literal secret values inserted by an outgoing transform.
    /// They survive a reconnect (the swap only replaces the pattern) and are
    /// masked before the pattern-based redactor runs.
    literal_secrets: std::sync::RwLock<Vec<Vec<u8>>>,
}

impl SwappableRedactor {
    /// Starts with `redactor`, built from `pattern_sudo` (`None` = without a
    /// sudo password), and an empty literal secret set.
    pub fn new(
        redactor: Box<dyn OutputRedactor>,
        pattern_sudo: Option<secrecy::SecretString>,
    ) -> Self {
        Self {
            inner: std::sync::RwLock::new(InstalledPattern {
                redactor: Arc::from(redactor),
                sudo: pattern_sudo,
            }),
            literal_secrets: std::sync::RwLock::new(Vec::new()),
        }
    }

    fn current(&self) -> Arc<dyn OutputRedactor> {
        read_tolerating_poison(&self.inner).redactor.clone()
    }

    /// Swaps the pattern-based redactor together with the sudo password it
    /// was built from (`None` = built without one); the literal secret set
    /// stays.
    pub(super) fn replace(
        &self,
        redactor: Box<dyn OutputRedactor>,
        pattern_sudo: Option<secrecy::SecretString>,
    ) {
        *write_tolerating_poison(&self.inner) = InstalledPattern {
            redactor: Arc::from(redactor),
            sudo: pattern_sudo,
        };
    }

    /// The sudo password the installed pattern redactor was built from
    /// (issue #2334: an extend of the literal set rebuilds the pattern from
    /// it, so a password masked now stays masked).
    pub(crate) fn pattern_sudo(&self) -> Option<secrecy::SecretString> {
        read_tolerating_poison(&self.inner).sudo.clone()
    }

    /// Issue #635: replaces the pattern-based redactor (built from
    /// `pattern_sudo`) **and** the literal secret set with exactly `secrets`
    /// (empty values ignored). Only the extension rebuild paths call this;
    /// every other swap (reconnect) keeps the literal set add-only. Text
    /// stored already redacted is not touched.
    pub(super) fn replace_with_literals(
        &self,
        redactor: Box<dyn OutputRedactor>,
        pattern_sudo: Option<secrecy::SecretString>,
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
        self.replace(redactor, pattern_sudo);
    }

    /// The literal secret values masked right now (issue #2334: an extend
    /// keeps them when it swaps in a rebuilt redactor).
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
    /// If a literal lies inside the sudo password of the installed pattern,
    /// that password is replaced here too (issue #2334): otherwise the shorter
    /// literal would cut it apart and the pattern would no longer match the
    /// rest. Decided per call, so it holds whichever of the two came later.
    fn mask_literals(&self, bytes: &[u8]) -> Vec<u8> {
        use secrecy::ExposeSecret;
        let sudo = self.pattern_sudo();
        let known = read_tolerating_poison(&self.literal_secrets);
        let mut known: Vec<&[u8]> = known.iter().map(Vec::as_slice).collect();
        if let Some(sudo) = &sudo {
            let sudo = sudo.expose_secret().as_bytes();
            let cuts_into_sudo = |k: &&[u8]| {
                k.len() < sudo.len() && sudo.windows(k.len()).any(|window| window == *k)
            };
            if known.iter().any(cuts_into_sudo) {
                // Keeps the longest-first order.
                let at = known.partition_point(|k| k.len() >= sudo.len());
                known.insert(at, sudo);
            }
        }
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
