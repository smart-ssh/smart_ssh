//! Building a session's redactor and applying it under one process-wide lock.

use secrecy::{ExposeSecret, SecretString};
use ssh_manager_core::ai::{DefaultOutputRedactor, OutputRedactor};

use super::Session;

/// Serialises "swap the redactor, then store the flag" across rebuilds, so
/// the flag always mirrors the last applied swap (issue #1541). Also guards
/// the per-server ledger of applied rebuild generations (issue #2334) and the
/// redactor and literal-set updates of a rebuild, a dropped stale rebuild, a
/// reconnect and the extend after a registration. One lock for all sessions:
/// it is held only around those steps, never across an `.await`.
pub(crate) static REDACTOR_APPLY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// [`redactor_with_secrets`](crate::session_extension::redactor_with_secrets) plus whether every literal was compiled
/// (`false` = "redaction incomplete", issue #843). A literal the default
/// regex size limit rejects (in practice only a value of about a megabyte)
/// is not retried with a larger limit: matching such a regex is far too slow
/// to run on every redaction (measured: minutes for 1 MB). The count and
/// byte length (never the value) are logged; the session's literal secret
/// set (`SwappableRedactor::add_secret_values`) still masks the value by
/// plain text search.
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

/// The sudo password a rebuilt pattern is built from, and the secrets that go
/// into the pattern beside it. A complete read is used as is, with `secrets`.
/// After a failed read the pattern keeps the password the installed pattern
/// was built from (which may differ from the one stored at connect), falling
/// back to the session's own, and `secrets` are joined by the session's
/// literal set and its own stored password: what an earlier rebuild or a
/// failed read kept only there stays in the pattern. Needs the apply lock
/// (`_guard`), so no other swap lands between this and the caller's swap.
pub(crate) fn sudo_after_read(
    session: &Session,
    _guard: &std::sync::MutexGuard<'_, ()>,
    read: Option<SecretString>,
    complete: bool,
    secrets: &[SecretString],
) -> (Option<SecretString>, Vec<SecretString>) {
    let mut secrets = secrets.to_vec();
    if complete {
        return (read, secrets);
    }
    let own = session.safety.sudo_password.get().map(|p| (*p).clone());
    secrets.extend(session.redactor.literal_secret_values());
    secrets.extend(own.clone());
    let pattern = read.or_else(|| session.redactor.pattern_sudo()).or(own);
    (pattern, secrets)
}

/// What a reconnect read for the session's redactor (Spec 0105). The redactor
/// is built from it when the new connection is installed.
pub struct ReconnectRedaction {
    /// The freshly read sudo password the session stores.
    pub(crate) sudo_password: Option<secrecy::SecretString>,
    /// The sudo password read did not fail.
    pub(crate) sudo_complete: bool,
    pub(crate) extension_secrets: Vec<secrecy::SecretString>,
    /// The scope lookup or the extension's secrets were incomplete.
    pub(crate) scope_incomplete: bool,
}

#[cfg(test)]
impl ReconnectRedaction {
    /// A complete read that found no secret at all.
    pub(crate) fn empty_for_tests() -> Self {
        Self {
            sudo_password: None,
            sudo_complete: true,
            extension_secrets: Vec::new(),
            scope_incomplete: false,
        }
    }
}

/// Redactor for a reconnected session (issue #843), built from what the
/// reconnect read. A failed sudo read is resolved as in a rebuild (see
/// [`sudo_after_read`]). The extension's secrets join the session's literal
/// set, after an incomplete lookup also the values masked in front of the
/// patterns. If anything could not be determined (sudo read, scope
/// lookup, literal compile), the secrets that go into the pattern beside the
/// sudo password are added to the session's kept literal set and the session
/// is flagged "redaction incomplete".
///
/// Returns the redactor, the sudo password its patterns were built from and
/// whether the lookup was incomplete. Needs the apply lock (`_guard`); call it
/// before the session's stored sudo password is replaced.
fn redactor_for_reconnect(
    session: &Session,
    guard: &std::sync::MutexGuard<'_, ()>,
    read: &ReconnectRedaction,
) -> (Box<dyn OutputRedactor>, Option<SecretString>, bool) {
    let (sudo, secrets) = sudo_after_read(
        session,
        guard,
        read.sudo_password.clone(),
        read.sudo_complete,
        &read.extension_secrets,
    );
    let (redactor, compiled) = redactor_with_secrets_checked(sudo.as_ref(), &secrets);
    let incomplete = !(read.sudo_complete && compiled) || read.scope_incomplete;
    // Always in the literal set, as after a connect: only there are
    // overlapping occurrences of one value all found. After an incomplete
    // lookup they are masked in front of the patterns too.
    if incomplete {
        session.redactor.add_secret_values(&read.extension_secrets);
        session.redactor.keep_secret_values(&secrets);
    } else {
        session.redactor.keep_secret_values(&read.extension_secrets);
    }
    (redactor, sudo, incomplete)
}

/// Builds the reconnect redactor from what was `read`, swaps it in, stores
/// the freshly read sudo password and, if the lookup was incomplete, raises
/// the "redaction incomplete" flag, all in one locked step (issues #1543 and
/// #2334): a failed sudo read falls back to the pattern installed at that
/// moment. Keeps the session's literal set and never lowers the flag: a
/// reconnect keeps the literal set, so a complete lookup proves nothing.
/// `between` runs after the swap, before the flag (a test hook). Never held
/// across `.await`.
pub(crate) fn apply_reconnect_redactor(
    session: &Session,
    read: ReconnectRedaction,
    between: impl FnOnce(),
) {
    let guard = ssh_manager_core::sync::lock_tolerating_poison(&REDACTOR_APPLY_LOCK);
    let (redactor, pattern_sudo, incomplete) = redactor_for_reconnect(session, &guard, &read);
    session.swap_redactor(redactor, pattern_sudo);
    // One read feeds both: the password sent to `sudo -S` and the redactor.
    session.safety.sudo_password.replace(read.sudo_password);
    between();
    if incomplete {
        session.raise_redaction_incomplete();
    }
}
