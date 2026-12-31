//! What saving a server profile does to the elevated channels and the open
//! sessions of that server (issues #1194, #2337).

use app_logic::session::SessionManager;
use app_logic::state::SessionId;

use super::ElevatedSftpRegistry;

/// Issue #1194, Spec 0067 A5: the server profile no longer allows elevated
/// rights, or (issue #2337) was set to "File transfer only". Revokes the elevated channel of every session to `server_id`
/// (the same revoke as on disconnect/reconnect) and returns the sessions
/// whose channel was active.
pub(crate) fn revoke_for_server(
    sessions: &SessionManager,
    registry: &ElevatedSftpRegistry,
    server_id: ssh_manager_core::shared::ServerId,
) -> Vec<SessionId> {
    sessions
        .snapshot()
        .into_iter()
        .filter(|entry| entry.server_id == server_id)
        .filter(|entry| registry.revoke_session(entry.session_id))
        .map(|entry| entry.session_id)
        .collect()
}

/// Issue #2337: a profile saved with "File transfer only" on. Every open
/// session to the server stops command execution and the terminal (through
/// the capability channel) and loses an active elevated channel. Returns the
/// sessions whose elevated channel was revoked.
pub(crate) fn apply_file_transfer_only_for_server(
    sessions: &SessionManager,
    registry: &ElevatedSftpRegistry,
    server_id: ssh_manager_core::shared::ServerId,
) -> Vec<SessionId> {
    // First the latch of the server: from here on no request that runs
    // something leaves any of its transports, also not for a connect that is
    // still running. Then the capabilities, then the revoke: an elevation in
    // flight checks the capability after it registers its channel, so a
    // channel is either revoked here or refused there.
    sessions.close_exec_latch(server_id);
    for entry in sessions.snapshot() {
        if entry.server_id == server_id {
            if let Some(session) = sessions.get(entry.session_id) {
                session.apply_file_transfer_only();
            }
        }
    }
    revoke_for_server(sessions, registry, server_id)
}

/// Issue #1194 / #2337: what saving a profile does to the open sessions of
/// its server. Turning "Allow elevated rights" off revokes their elevated
/// channels; turning "File transfer only" on does that and also stops command
/// execution and the terminal. Returns the sessions whose channel was revoked.
pub(crate) fn apply_saved_profile(
    sessions: &SessionManager,
    registry: &ElevatedSftpRegistry,
    server_id: ssh_manager_core::shared::ServerId,
    elevation_allowed: bool,
    file_transfer_only: bool,
) -> Vec<SessionId> {
    if file_transfer_only {
        apply_file_transfer_only_for_server(sessions, registry, server_id)
    } else if !elevation_allowed {
        revoke_for_server(sessions, registry, server_id)
    } else {
        Vec::new()
    }
}

/// [`apply_saved_profile`] plus the `elevation-revoked-by-profile` event for
/// every session whose elevated channel was revoked (issue #1194 / #2337).
pub(crate) fn apply_saved_profile_and_announce(
    sessions: &SessionManager,
    registry: &ElevatedSftpRegistry,
    server_id: ssh_manager_core::shared::ServerId,
    elevation_allowed: bool,
    file_transfer_only: bool,
    emitter: &dyn app_logic::events::EventEmitter,
) {
    for session_id in apply_saved_profile(
        sessions,
        registry,
        server_id,
        elevation_allowed,
        file_transfer_only,
    ) {
        app_logic::elevation_events::emit_elevation_revoked_by_profile(emitter, session_id);
    }
}
