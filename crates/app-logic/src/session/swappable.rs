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
    /// Literal secret values masked beside the pattern redactor: the ones an
    /// outgoing transform inserted (issue #464), the extension's secrets read
    /// at connect, by a rebuild, a reconnect or the registration extend, the
    /// sudo passwords a dropped rebuild or a failed read keeps, and what an
    /// incomplete reconnect could determine. A reconnect keeps them (its swap
    /// only replaces the pattern); only a complete rebuild removes values.
    literal_secrets: std::sync::RwLock<Vec<String>>,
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

    #[cfg(test)]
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
        let mut fresh: Vec<String> = Vec::new();
        for secret in secrets {
            let value = secret.expose_secret();
            if !value.is_empty() && !fresh.iter().any(|k| k == value) {
                fresh.push(value.to_owned());
            }
        }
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
            .map(|v| secrecy::SecretString::from(v.clone()))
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
            let value = secret.expose_secret();
            if !value.is_empty() && !known.iter().any(|k| k == value) {
                known.push(value.to_owned());
            }
        }
    }

    /// The installed pattern redactor and the values it masks beside its
    /// patterns: the literal set and the sudo password it was built from. All
    /// are matched on the same original text, so none can cut another apart
    /// (issue #2334).
    fn current_with_known(&self) -> (Arc<dyn OutputRedactor>, Vec<String>) {
        use secrecy::ExposeSecret;
        let (redactor, sudo) = {
            let installed = read_tolerating_poison(&self.inner);
            (installed.redactor.clone(), installed.sudo.clone())
        };
        let mut known = read_tolerating_poison(&self.literal_secrets).clone();
        known.extend(sudo.map(|s| s.expose_secret().to_owned()));
        (redactor, known)
    }

    /// Redacts with the installed pattern redactor alone, without the literal
    /// set, so a test can tell what the pattern itself knows.
    #[cfg(test)]
    pub(crate) fn pattern_redact_text(&self, text: &str) -> String {
        self.current().redact_text(text)
    }
}

impl OutputRedactor for SwappableRedactor {
    fn redact(
        &self,
        output: &ssh_manager_core::ssh::CommandOutput,
    ) -> ssh_manager_core::ssh::CommandOutput {
        let (redactor, known) = self.current_with_known();
        let known: Vec<&str> = known.iter().map(String::as_str).collect();
        redactor.redact_knowing(output, &known)
    }

    fn redact_text(&self, text: &str) -> String {
        let (redactor, known) = self.current_with_known();
        let known: Vec<&str> = known.iter().map(String::as_str).collect();
        redactor.redact_text_knowing(text, &known)
    }
}

impl AsRef<dyn OutputRedactor> for SwappableRedactor {
    fn as_ref(&self) -> &(dyn OutputRedactor + 'static) {
        self
    }
}
