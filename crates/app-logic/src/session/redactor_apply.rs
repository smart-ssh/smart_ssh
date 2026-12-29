//! Applying a rebuilt redactor to a session under one process-wide lock.

use super::Session;
use crate::connect::session_builder::ReconnectRedaction;
use crate::session_extension::redactor_for_reconnect;

/// Serialises "swap the redactor, then store the flag" across rebuilds, so
/// the flag always mirrors the last applied swap (issue #1541). Also guards
/// the per-server ledger of applied rebuild generations (issue #2334) and the
/// redactor and literal-set updates of a rebuild, a dropped stale rebuild, a
/// reconnect and the extend after a registration. One lock for all sessions: it is held only around
/// those steps, never across an `.await`.
pub(crate) static REDACTOR_APPLY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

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
