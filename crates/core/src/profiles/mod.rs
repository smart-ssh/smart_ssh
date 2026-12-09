//! Server-Profile, Gruppen, Credentials & LLM-Kontextnotizen.
//!
//! Setzt `docs/specs/0003-server-profile-datenmodell.md` um. Reine
//! Datenmodell-Logik, keine konkrete Persistenz (DB/Keychain) in diesem
//! Schritt — dafür sorgen `CredentialStore`/`ProfileStore` als Traits,
//! analog zu `PolicyStore` in `crate::filter` (Spec 0002).

mod credentials;
mod notes;
/// Spec 0075: `ssh_config` lesen und auf Profile abbilden.
pub mod ssh_config;
/// Spec 0102: optionales Startverzeichnis je Server.
mod start_directory;
mod store;
mod types;

#[cfg(test)]
mod tests;

pub use credentials::{
    trim_credential_value, CredentialError, CredentialResult, CredentialStore,
    INVISIBLE_CREDENTIAL_EDGE_CHARS, KEYCHAIN_ACCESS_FAILED, MCP_SERVER_TOKEN_REF,
    MCP_TOKEN_MARKER_KEY_REF, SECRET_STORE_FAILED,
};
pub use notes::{effective_notes, effective_notes_sections, record_revision};
pub use start_directory::{
    normalize_start_directory, start_directory_cd_command, start_directory_sftp_path,
    StartDirectoryError,
};
pub use store::{
    ProfileError, ProfileResult, ProfileStore, StoreErrorKind, STORE_BUSY, STORE_CONSTRAINT,
    STORE_CORRUPT, STORE_FAILED, STORE_IO,
};
pub use types::{
    ask_user_fallback_text, ask_user_model_text, validate_ask_user, AiAction, AskUserOption,
    AuthMethod, CredentialRef, Group, GroupId, NoteEditor, NoteRevision, NoteTarget,
    NoteTargetSelector, PostIngestPolicy, Server, ServerListing, UnusableReason, UnusableServer,
};
