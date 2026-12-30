//! Swappable sudo password and redactor of a session (Issue #355).

use ssh_manager_core::sync::{read_tolerating_poison, write_tolerating_poison};
use std::sync::Arc;

use ssh_manager_core::ai::{KnownSecrets, OutputRedactor};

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
    /// Sorted longest first.
    literal_secrets: std::sync::RwLock<Vec<Literal>>,
}

/// One value of the literal secret set.
#[derive(Clone)]
struct Literal {
    value: Arc<secrecy::SecretString>,
    /// Also masked in front of the patterns, in a view of its own (see
    /// [`KnownSecrets::in_front`]): the values added by
    /// [`SwappableRedactor::add_secret_values`] or a complete rebuild. Values
    /// that are only kept must not join that view, where a common word (a
    /// sudo password, say) would hide a key name from the patterns.
    in_front: bool,
}

/// Adds the non-empty `secrets` to `known` and keeps it sorted longest first,
/// so a secret that contains another is masked whole. A value already there
/// only ever gains `in_front`.
fn add_literals(known: &mut Vec<Literal>, secrets: &[secrecy::SecretString], in_front: bool) {
    use secrecy::ExposeSecret;
    for secret in secrets {
        let value = secret.expose_secret();
        if value.is_empty() {
            continue;
        }
        match known.iter_mut().find(|k| k.value.expose_secret() == value) {
            Some(entry) => entry.in_front |= in_front,
            None => known.push(Literal {
                value: Arc::new(secret.clone()),
                in_front,
            }),
        }
    }
    known.sort_by_key(|k| std::cmp::Reverse(k.value.expose_secret().len()));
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
        // Build the complete new set first, then install it with a single
        // assignment under one write guard: a concurrent reader sees either
        // the old or the new set, never an empty one (no fail-open window).
        let mut fresh = Vec::new();
        add_literals(&mut fresh, secrets, true);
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
            .map(|k| (*k.value).clone())
            .collect()
    }

    /// Issue #464: from now on `secrets` are masked wherever this redactor
    /// runs (live output, result, ledger, history, logs). Called before the
    /// command that uses them starts, so its own output is already covered.
    /// Empty values are ignored (they would match everywhere).
    pub fn add_secret_values(&self, secrets: &[secrecy::SecretString]) {
        add_literals(
            &mut write_tolerating_poison(&self.literal_secrets),
            secrets,
            true,
        );
    }

    /// Like [`Self::add_secret_values`] for values that are only kept masked
    /// (issue #2334): they are matched beside the patterns, not in front of
    /// them.
    pub(crate) fn keep_secret_values(&self, secrets: &[secrecy::SecretString]) {
        add_literals(
            &mut write_tolerating_poison(&self.literal_secrets),
            secrets,
            false,
        );
    }

    /// The installed pattern redactor and, read beside it, the values it
    /// masks in addition to its patterns: the literal set and the sudo
    /// password it was built from.
    fn current_with_known(&self) -> (Arc<dyn OutputRedactor>, Vec<Literal>) {
        let (redactor, sudo) = {
            let installed = read_tolerating_poison(&self.inner);
            (installed.redactor.clone(), installed.sudo.clone())
        };
        let mut known = read_tolerating_poison(&self.literal_secrets).clone();
        known.extend(sudo.map(|sudo| Literal {
            value: Arc::new(sudo),
            in_front: false,
        }));
        (redactor, known)
    }

    /// Redacts with the installed pattern redactor alone, without the literal
    /// set, so a test can tell what the pattern itself knows.
    #[cfg(test)]
    pub(crate) fn pattern_redact_text(&self, text: &str) -> String {
        self.current().redact_text(text)
    }
}

/// Runs `redact` with the values of `known` as [`KnownSecrets`].
fn with_known<T>(known: &[Literal], redact: impl FnOnce(KnownSecrets<'_>) -> T) -> T {
    use secrecy::ExposeSecret;
    let values = |all: bool| -> Vec<&str> {
        known
            .iter()
            .filter(|k| all || k.in_front)
            .map(|k| k.value.expose_secret())
            .collect()
    };
    redact(KnownSecrets {
        anywhere: &values(true),
        in_front: &values(false),
    })
}

impl OutputRedactor for SwappableRedactor {
    fn redact(
        &self,
        output: &ssh_manager_core::ssh::CommandOutput,
    ) -> ssh_manager_core::ssh::CommandOutput {
        let (redactor, known) = self.current_with_known();
        with_known(&known, |known| redactor.redact_knowing(output, known))
    }

    fn redact_text(&self, text: &str) -> String {
        let (redactor, known) = self.current_with_known();
        with_known(&known, |known| redactor.redact_text_knowing(text, known))
    }

    fn redact_display_text(
        &self,
        text: &str,
        reshape: &dyn Fn(char) -> Option<char>,
        known: &[&[u8]],
        also_known: &[&[u8]],
    ) -> String {
        use secrecy::ExposeSecret;
        let (redactor, literals) = self.current_with_known();
        fn bytes(k: &Literal) -> &[u8] {
            k.value.expose_secret().as_bytes()
        }
        let mut first: Vec<&[u8]> = literals.iter().filter(|k| k.in_front).map(bytes).collect();
        first.extend_from_slice(known);
        let mut also: Vec<&[u8]> = literals.iter().map(bytes).collect();
        also.extend_from_slice(also_known);
        redactor.redact_display_text(text, reshape, &first, &also)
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
        let redactor = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()), None);
        redactor.add_secret_values(&[
            SecretString::from("plain-secret-42".to_string()),
            SecretString::from("first-line\r\nsecond-line".to_string()),
        ]);
        let display = |text: &str| redactor.redact_display_text(text, &Some, &[], &[]);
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
                &[],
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
        let redactor = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()), None);
        redactor.add_secret_values(&[SecretString::from(secret.clone())]);
        for text in [
            format!("a {secret} b"),
            format!("a {}\u{1b}[31m{} b", &secret[..10], &secret[10..]),
        ] {
            let shown = redactor.redact_display_text(&text, &Some, &[], &[]);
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
        let redactor = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()), None);
        redactor.add_secret_values(&[SecretString::from("sessionvalue42".to_string())]);
        let text = "postgres://session\u{1b}[31mvalue42:pw1234@host/db";
        let shown = redactor.redact_display_text(text, &Some, &[], &[]);
        assert!(!shown.contains("value42"), "{shown:?}");
        assert!(!shown.contains("pw1234"), "{shown:?}");
    }

    /// Issue #2362: an added value that also stands inside the placeholder is
    /// not searched a second time in masked text. That would break the
    /// placeholder up and leave the token characters next to it readable.
    #[test]
    fn test_display_text_redaction_does_not_search_known_values_in_placeholders() {
        let redactor = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()), None);
        redactor.add_secret_values(&[SecretString::from("ACT".to_string())]);
        let text = "x Zm9vACTcXV4 y";
        let shown = redactor.redact_display_text(text, &Some, &[], &[]);
        assert!(
            !shown.contains("Zm9v") && !shown.contains("cXV4"),
            "{shown:?}"
        );
        // The same as two plain redactions of the text.
        assert_eq!(shown, redactor.redact_text(&redactor.redact_text(text)));
    }
}
