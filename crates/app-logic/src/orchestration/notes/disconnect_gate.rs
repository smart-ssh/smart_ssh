//! Issue #2120: the conditions under which closing a tab may send the note
//! suggestion request to the AI provider.

use ssh_manager_core::ai::OutputRedactor;
use ssh_manager_core::profiles::ProfileStore;

use super::NoteTargetSelector;
use crate::session::Session;

/// Issue #2120: what `disconnect()` knows about the closed session before the
/// request decision.
#[derive(Debug, Clone)]
pub struct DisconnectNoteSuggestion {
    /// Read before the session was unregistered (closing removes it from the
    /// MCP registry).
    pub mcp_session: bool,
    /// The user's switch "Suggest note changes when a tab is closed", read at
    /// the close.
    pub enabled: bool,
    /// Name and notes of the local pseudo-server, `Some` only for its tabs: it
    /// has no `servers` row to reload the notes from.
    pub local_notes: Option<LocalNotes>,
}

/// Issue #2120: the notes of the local pseudo-server as the app holds them.
#[derive(Debug, Clone)]
pub struct LocalNotes {
    pub server_name: String,
    /// `None`: the settings store could not be read. That is not "no note":
    /// the request would show an empty note and the answer could overwrite
    /// the real one, so no request is sent.
    pub notes: Option<String>,
}

impl DisconnectNoteSuggestion {
    /// An MCP client can propose note updates itself, so its history never
    /// goes to the built-in provider; the user's switch turns the request off
    /// for every other session.
    fn allows_request(&self) -> bool {
        self.enabled && !self.mcp_session
    }

    /// The hint to shrink a large note (Spec 0057, §4.2) is not shown for an
    /// MCP tab either; the switch does not concern it.
    pub fn allows_shrink_hint(&self) -> bool {
        !self.mcp_session
    }
}

/// Issue #2120: whether the close of `session` may send the note request at
/// all. As a side effect the system prompt of the session is reassembled from
/// the stored note, so the request shows the current text; on `false` nothing
/// is sent.
pub(super) async fn disconnect_request_allowed(
    session: &Session,
    profile_store: &dyn ProfileStore,
    options: &DisconnectNoteSuggestion,
) -> bool {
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
    let local_sections = match &options.local_notes {
        Some(LocalNotes {
            server_name,
            notes: Some(notes),
        }) => Some(crate::connect::session_builder::local_note_sections(
            session.server_id,
            server_name,
            notes,
        )),
        Some(LocalNotes { notes: None, .. }) => {
            tracing::warn!("local notes unreadable, no note suggestion on disconnect");
            return false;
        }
        None => None,
    };
    // A failed reload is logged there, once.
    super::note_result::reload_session_note_context(session, profile_store, local_sections).await
}

/// Issue #2120: whether a note proposal changes nothing. The local
/// pseudo-server has no row; its note comes with the options. A proposal that
/// only echoes a note containing a redactable value comes back redacted, so
/// the redacted stored text counts as the same note.
pub(super) fn proposal_equals_stored_note(
    session: &Session,
    options: &DisconnectNoteSuggestion,
    target: &NoteTargetSelector,
    previewed_note: Option<&str>,
    redacted_proposed: &str,
) -> bool {
    let stored = match (&options.local_notes, target) {
        (Some(local), NoteTargetSelector::CurrentServer) => local.notes.as_deref(),
        _ => previewed_note,
    };
    stored.is_some_and(|stored| {
        stored == redacted_proposed || session.redactor.redact_text(stored) == redacted_proposed
    })
}
