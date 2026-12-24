//! Applying a rebuilt redactor to a session under one process-wide lock.

use ssh_manager_core::ai::OutputRedactor;

use super::Session;

/// Serialises "swap the redactor, then store the flag" across rebuilds, so
/// the flag always mirrors the last applied swap (issue #1541). Also guards
/// the per-server ledger of applied rebuild generations (issue #2334) and the
/// redactor and literal-set updates of a rebuild, a dropped stale rebuild and
/// the extend after a registration. One lock for all sessions: it is held only around
/// those steps, never across an `.await`.
pub(crate) static REDACTOR_APPLY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Swaps in a reconnect redactor and, if its lookup was incomplete, raises
/// the "redaction incomplete" flag in the same locked step (issue #1543).
/// Keeps the session's literal set and never lowers the flag: a reconnect
/// keeps the literal set, so a complete lookup proves nothing. `between` runs
/// after the swap, before the flag (a test hook). `pattern_sudo` is the sudo
/// password the redactor was built from (it can differ from the session's own
/// after a failed sudo read). Never held across `.await`.
pub(crate) fn apply_reconnect_redactor(
    session: &Session,
    redactor: Box<dyn OutputRedactor>,
    pattern_sudo: Option<secrecy::SecretString>,
    incomplete: bool,
    between: impl FnOnce(),
) {
    let _guard = ssh_manager_core::sync::lock_tolerating_poison(&REDACTOR_APPLY_LOCK);
    session.swap_redactor(redactor, pattern_sudo);
    between();
    if incomplete {
        session.raise_redaction_incomplete();
    }
}
