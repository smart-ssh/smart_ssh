//! Issue #2120: the conditions under which closing a tab may send the note
//! suggestion request to the AI provider.

use ssh_manager_core::profiles::ProfileStore;

use crate::session::Session;

/// Issue #2120: what `disconnect()` knows about the closed session before the
/// request decision.
#[derive(Debug, Clone, Copy)]
pub struct DisconnectNoteSuggestion {
    /// Read before the session was unregistered (closing removes it from the
    /// MCP registry).
    pub mcp_session: bool,
    /// The user's switch "Suggest note changes when a tab is closed", read at
    /// the close.
    pub enabled: bool,
}

impl DisconnectNoteSuggestion {
    fn allows_request(self) -> bool {
        self.enabled && !self.mcp_session
    }
}

/// Issue #2120: whether the close of `session` may send the note request at
/// all. As a side effect the system prompt of the session is reassembled from
/// the stored note, so the request shows the current text; on `false` nothing
/// is sent.
pub(super) async fn disconnect_request_allowed(
    session: &Session,
    profile_store: &dyn ProfileStore,
    options: DisconnectNoteSuggestion,
) -> bool {
    // Issue #2120: an MCP client can propose note updates itself, so its
    // history never goes to the built-in provider; the user's switch turns
    // the request off for every other session.
    if !options.allows_request() {
        return false;
    }
    // Spec 0010, Abschnitt 3 / Issue #2120: only a session in which a
    // command ran since it started or since the last applied note update
    // asks the AI. The exit code does not matter and a stopped command
    // counts; denied, blocked and never-started commands never set the flag
    // (`Session::ai.commands_since_note_update`).
    if !session
        .ai
        .commands_since_note_update
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        return false;
    }
    // Issue #2120: the request must show the stored note, not the text
    // loaded with the last user message; without it no request is sent.
    if !super::note_result::reload_session_note_context(session, profile_store).await {
        tracing::info!(
            "skipping note-update suggestion on disconnect: the stored note could not be loaded"
        );
        return false;
    }
    true
}
