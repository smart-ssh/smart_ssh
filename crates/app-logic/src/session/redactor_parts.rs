//! Construction of a session's pattern redactor (Spec 0038, issue #2105).

use secrecy::{ExposeSecret, SecretString};
use ssh_manager_core::ai::{DefaultOutputRedactor, OutputRedactor};

/// The redactor with the built-in patterns, the sudo password and the extra
/// secrets, plus whether every literal was compiled
/// (`false` = "redaction incomplete", issue #843). A literal the default
/// regex size limit rejects (in practice only a value of about a megabyte)
/// is not retried with a larger limit: matching such a regex is far too slow
/// to run on every redaction (measured: minutes for 1 MB). The count and
/// byte length (never the value) are logged; the session's literal secret
/// set (`SwappableRedactor::add_secret_values`) still masks the value
/// byte-wise.
pub fn redactor_with_secrets_checked(
    sudo_password: Option<&SecretString>,
    extra_secrets: &[SecretString],
) -> (Box<dyn OutputRedactor>, bool) {
    let mut failed = 0usize;
    let mut failed_bytes = 0usize;
    let patterns: Vec<regex::Regex> = sudo_password
        .into_iter()
        .chain(extra_secrets.iter())
        .map(|s| s.expose_secret())
        .filter(|s| !s.is_empty())
        .filter_map(|s| match regex::Regex::new(&regex::escape(s)) {
            Ok(re) => Some(re),
            Err(_) => {
                failed += 1;
                failed_bytes += s.len();
                None
            }
        })
        .collect();
    if failed > 0 {
        tracing::warn!(
            literals = failed,
            bytes = failed_bytes,
            "secret literals could not be compiled for the redactor"
        );
    }
    let redactor: Box<dyn OutputRedactor> = if patterns.is_empty() {
        Box::new(DefaultOutputRedactor::new())
    } else {
        Box::new(DefaultOutputRedactor::with_extra_patterns(patterns))
    };
    (redactor, failed == 0)
}

/// Whether `value` compiles as a literal pattern (see
/// [`redactor_with_secrets_checked`]).
pub(crate) fn compiles_as_pattern(value: &SecretString) -> bool {
    regex::Regex::new(&regex::escape(value.expose_secret())).is_ok()
}

/// What the redactor of an open session is built from. It is built only when
/// it is installed ([`super::SwappableRedactor::install`]), so that it has
/// every value the session masks after its patterns by then (issue #2105).
#[derive(Default, Clone)]
pub struct RedactorParts {
    pub(crate) sudo: Option<SecretString>,
    pub(crate) secrets: Vec<SecretString>,
}

impl RedactorParts {
    /// The redactor with `late` (the values that are also masked after the
    /// patterns) added, and whether every literal was compiled.
    pub(crate) fn build(&self, late: &[SecretString]) -> (Box<dyn OutputRedactor>, bool) {
        let mut patterns = self.secrets.clone();
        patterns.extend(late.iter().cloned());
        redactor_with_secrets_checked(self.sudo.as_ref(), &patterns)
    }
}
