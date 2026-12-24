//! Extension API of `app-logic` (Spec 0038, "Extension API").
//!
//! This module is the **supported surface for extension crates** that plug
//! into an embedding app through `app_shell::Wiring`. Items in here change
//! only together with a changelog entry and the spec. Everything outside
//! this module (the other `pub mod` of the crate, the public fields of
//! [`AppState`]) may change without notice.
//!
//! Everything is re-exported, nothing is moved: the original paths keep
//! working. The `AppState` fields stay `pub` for `app-shell`; extensions use
//! the accessor functions below instead.
//!
//! Backup import (`open_backup`, `ImportContext`, `PendingImport`, …) and the
//! chat content registry (`ChatContentRegistry`, `seal_extension_parts`) are
//! part of the surface; `SessionManager`/`Session` and the entries
//! `run_chat_turn_with` and `decide_proposed_command` only under `test_support`.
//!
//! Closing a session is not part of this module: the one public way for an
//! extension to close sessions is the session close path of `app-shell`.

use crate::error::StoreResultExt;
use ssh_manager_core::profiles::ProfileStore;
use ssh_manager_core::shared::ServerId;

// --- State ---------------------------------------------------------------
// The type only (for `app.try_state::<AppState>()`); its fields are not part
// of the facade.
pub use crate::state::AppState;

// --- Session extension ---------------------------------------------------
pub use crate::session_extension::{
    check_connect_allowed, rebuild_redactors_for_sessions, rebuild_server_redactors, scope_for_id,
    ConnectRefusal, ServerScope, SessionExtension, CONNECT_REFUSED_CODE,
};
pub use crate::system_prompt::PromptLanguage;

// --- Chat content --------------------------------------------------------
pub use crate::chat_content_extension::{
    seal_extension_parts, ChatContentError, ChatContentExtension, ChatContentRegistry,
    PendingContent, RedactedBlock, ResolvedBlock,
};
pub use crate::orchestration::accept_extension_content;

// --- AI usage ------------------------------------------------------------
pub use crate::ai_usage::{AiUsageObserver, AiUsagePurpose, AiUsageRecord};

// --- Activity observers (issue #1505) --------------------------------------
pub use crate::activity::{
    ActivityDecisionOutcome, ActivityEvent, ActivityEventKind, ActivityObserver,
    ActivitySessionKind, ActivitySource, ConnectFailureStep, ConnectionChange, DisconnectReason,
    RuleSnapshot, ServerSnapshot, SessionEndReason, SessionRef,
};

/// Activity events dropped so far because the delivery queue was full.
pub fn dropped_activity_events(state: &AppState) -> u64 {
    state.activity.dropped_events()
}

// --- AI provider decorators ----------------------------------------------
pub use crate::ai_provider_decorator::{apply_decorators, AiProviderDecorator, AiProviderInfo};
pub use ssh_manager_core::ai::{AiError, AiEvent, AiProvider, ProviderType, RedactedContext};

// --- AI provider kinds ---------------------------------------------------
pub use crate::ai_provider_kind::{
    AiProviderBuildInput, AiProviderBuildPurpose, AiProviderKind, AiProviderKindRegistry,
    AiProviderKindTestFuture, AiProviderKindTestOutcome,
};

// --- Secrets -------------------------------------------------------------
// The type of `AiProviderBuildInput::credential`; a kind reads its key with
// `ExposeSecret` without declaring its own `secrecy` dependency.
pub use secrecy::{ExposeSecret, SecretString};

// --- Backup / snapshot ---------------------------------------------------
pub use crate::backup::{
    apply_changes, apply_changes_expecting, open_backup, start_import_snapshot, BackupKey,
    BackupOpError, Change, ChangeSet, HostKeyRow, ImportContext, ImportPreview, ImportStart,
    ImportSummary, NoSessions, OpenSessions, PendingImport, Snapshot, SnapshotCounts,
    SnapshotToken, KNOWN_SECTIONS,
};
pub use crate::host_key_store::{algorithm_key, DatabaseHostKeyStore};

// --- Background tasks ----------------------------------------------------
// Supervised spawning: an extension obtains the app scope through
// `app_shell::app_scope` and spawns on it; the task ends at app exit.
pub use crate::tasks::{ScopeKey, ShutdownReport, TaskScope, TaskSupervisor};

// --- Events --------------------------------------------------------------
pub use crate::events::{emit_connection_status_changed, ConnectionStatus, EventEmitter};

// --- Chat file backups (issue #1953) ---------------------------------------
pub use persistence_sqlite::ChatFileBackup;

/// The server-side backups the app made in the chat `chat_session_id` before
/// overwriting files, newest first. An unknown chat has none.
///
/// # Errors
/// The chat session store failed.
pub async fn list_chat_file_backups(
    state: &AppState,
    chat_session_id: uuid::Uuid,
) -> Result<Vec<ChatFileBackup>, CommandError> {
    state
        .chat_session_store
        .list_file_backups(chat_session_id)
        .await
        .store_err()
}

// --- Redaction service ---------------------------------------------------
pub use crate::redact_for_server::RedactedText;

// --- Errors and helpers --------------------------------------------------
pub use crate::dto::{is_local, DocumentFormat};
pub use crate::error::CommandError;

/// The profile store (servers, groups, notes).
pub fn profile_store(state: &AppState) -> &dyn ProfileStore {
    state.profile_store.as_ref()
}

/// The backup store: consistent snapshot and backup key access.
pub fn backup_store(state: &AppState) -> &persistence_sqlite::SqliteBackupStore {
    &state.backup_store
}

/// The database-backed store of trusted host keys.
pub fn database_host_keys(state: &AppState) -> &DatabaseHostKeyStore {
    state.database_host_keys.as_ref()
}

/// Ids of the servers that have at least one open session or a connection
/// waiting on a host-key decision, each once, sorted by id.
pub fn open_session_server_ids(state: &AppState) -> Vec<ServerId> {
    state.sessions.server_ids()
}

/// Rebuilds the redactor of every server that has an open session or a
/// connection waiting on a host-key decision (and of no other), e.g. after
/// the secrets an extension knows have changed. Goes through
/// [`rebuild_server_redactors`]; literal secrets only extend the redactor.
pub async fn rebuild_redactors_for_open_sessions(state: &AppState) {
    for server_id in open_session_server_ids(state) {
        rebuild_server_redactors(state, server_id).await;
    }
}

/// Redacts `text` with the **current** redactor of `server_id`, including
/// the secrets session extensions contribute via `known_secrets`. For a
/// deleted server only the generic patterns apply and
/// [`RedactedText::generic_only`] is set.
pub async fn redact_for_server(state: &AppState, server_id: ServerId, text: &str) -> RedactedText {
    crate::redact_for_server::redact_for_server(
        state.profile_store.as_ref(),
        state.credential_store.clone(),
        state.session_extension.as_deref(),
        server_id,
        text,
    )
    .await
}

/// Test doubles, for tests of extension crates.
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    pub use crate::orchestration::{decide_proposed_command, ProposedCommandDecision};
    pub use crate::orchestration::{
        run_chat_turn_with, ChatTurnOutcome, ChatTurnSetup, ConfirmationChoice,
    };
    pub use crate::session::{Session, SessionManager};
    pub use crate::test_support::*;
}

#[cfg(test)]
mod tests {
    // Compile-level check: removing a re-export from the facade fails the build.
    use super::test_support::{
        decide_proposed_command, ProposedCommandDecision, Session, SessionManager,
    };
    #[expect(unused_imports, reason = "reached by sibling tests via `use super::*`")]
    use super::{
        apply_changes, apply_changes_expecting, list_chat_file_backups, open_backup,
        seal_extension_parts, start_import_snapshot, BackupKey, BackupOpError, Change, ChangeSet,
        ChatContentRegistry, ChatFileBackup, HostKeyRow, ImportContext, ImportPreview, ImportStart,
        ImportSummary, NoSessions, OpenSessions, PendingImport, Snapshot, SnapshotCounts,
        SnapshotToken, KNOWN_SECTIONS,
    };

    #[test]
    fn facade_paths_name_the_same_items_as_internal_paths() {
        let _: fn() -> SessionManager = SessionManager::new;
        let _: Option<ChatContentRegistry> = None;
        let _: Option<crate::backup::BackupKey> = None::<BackupKey>;
        let _: Option<crate::session::Session> = None::<Session>;
        let _: Option<crate::orchestration::ProposedCommandDecision> =
            None::<ProposedCommandDecision>;
        let _ = decide_proposed_command;
        let _ = list_chat_file_backups;
        let _: Option<ChatFileBackup> = None;
    }
}

#[cfg(test)]
mod host_key_identity_tests {
    use super::algorithm_key;

    /// SSH wire format: length-prefixed algorithm name, then the key material.
    fn blob(algorithm: &str, rest: &[u8]) -> Vec<u8> {
        let mut key = (algorithm.len() as u32).to_be_bytes().to_vec();
        key.extend_from_slice(algorithm.as_bytes());
        key.extend_from_slice(rest);
        key
    }

    #[test]
    fn well_formed_blobs_yield_their_algorithm_name() {
        assert_eq!(algorithm_key(&blob("ssh-ed25519", b"a")), "ssh-ed25519");
        assert_eq!(algorithm_key(&blob("ssh-rsa", b"b")), "ssh-rsa");
    }

    #[test]
    fn same_algorithm_same_identity_different_algorithm_differs() {
        assert_eq!(
            algorithm_key(&blob("ssh-ed25519", b"one")),
            algorithm_key(&blob("ssh-ed25519", b"two"))
        );
        assert_ne!(
            algorithm_key(&blob("ssh-ed25519", b"x")),
            algorithm_key(&blob("ssh-rsa", b"x"))
        );
    }

    #[test]
    fn unparseable_blob_yields_the_sentinel() {
        let sentinel = algorithm_key(b"");
        assert_eq!(sentinel, "__unparseable__");
        assert_eq!(algorithm_key(&[0, 0, 0, 200, 1]), sentinel);
        assert_ne!(sentinel, algorithm_key(&blob("ssh-rsa", b"")));
    }
}

#[cfg(test)]
mod activity_payload_tests {
    use super::{ActivityEventKind, ConnectFailureStep, ConnectionChange, DisconnectReason};

    /// Matches the connection payload using only `ext` imports.
    fn describe(kind: &ActivityEventKind) -> Option<&'static str> {
        match kind {
            ActivityEventKind::Connection { change } => Some(match change {
                ConnectionChange::Connected => "connected",
                ConnectionChange::Disconnected(DisconnectReason::User) => "user",
                ConnectionChange::Disconnected(_) => "disconnected",
                ConnectionChange::Reconnected => "reconnected",
                ConnectionChange::Failed(ConnectFailureStep::Transport) => "transport",
                ConnectionChange::Failed(_) => "failed",
            }),
            _ => None,
        }
    }

    #[test]
    fn connection_payload_types_are_the_activity_types() {
        let change: crate::activity::ConnectionChange =
            ConnectionChange::Disconnected(DisconnectReason::User);
        let kind = ActivityEventKind::Connection { change };
        assert_eq!(describe(&kind), Some("user"));
        let failed = ActivityEventKind::Connection {
            change: ConnectionChange::Failed(ConnectFailureStep::Transport),
        };
        assert_eq!(describe(&failed), Some("transport"));
    }
}
