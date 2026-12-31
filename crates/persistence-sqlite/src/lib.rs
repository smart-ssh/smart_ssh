//! SQLite-Persistenzschicht für `ssh-manager-core::profiles`.
//!
//! Setzt `docs/specs/0004-sqlite-persistence.md` um: implementiert den
//! `ProfileStore`-Trait aus `core::profiles` (Spec 0003) gegen eine lokale
//! SQLite-Datenbank via `sqlx`. Bewusst eine eigene Crate statt Teil von
//! `ssh-manager-core` — siehe Spec 0004 Abschnitt 1: `core` bleibt frei von
//! I/O-Abhängigkeiten, austauschbare Storage-Details gehören hierher.

mod ai_provider_store;
mod backup_store;
mod chat_session_store;
/// Spec 0101, A9: der produktive `CredentialStore` — Secrets in der
/// verschlüsselten Datenbank statt im Schlüsselbund.
mod credential_store;
mod data_dir_trust;
/// Names Windows reads as a device or a data stream (Spec 0054, part 4).
pub use data_dir_trust::reserved_component;
/// Spec 0101, A4/A6–A8: Dateizustand erkennen, mit Schlüssel öffnen,
/// Klartext-Datei umwandeln.
mod encryption;
mod error;
mod error_kind;
/// Issue #462: extension-owned tables and migrations (Spec 0038, 2a).
mod extension_db;
/// Issue #673: namespaced key-value and secret store.
mod extension_store;
/// Issue #113: einmalige Umstellung der früher feldweise verschlüsselten
/// Spalten auf Klartext in der verschlüsselten Datei.
mod field_content_decryption;
mod group_cleanup;
/// Issue #19: exklusive Sperre auf das Datenverzeichnis.
mod instance_lock;
mod mapping;
mod paths;
mod policy_store;
mod prompt_history_store;
pub mod runtime_bridge;
/// Issue #1719: security settings and trusted host keys in the database.
mod security_store;
mod server_columns;
mod store;
#[cfg(any(test, feature = "test-support"))]
mod test_exit_guard;
/// Issue #15: Helfer für die End-zu-End-Migrationstests (Release-Fixtures,
/// Abbild von Schema und Inhalt, eine Migration aus der Zukunft). Hinter
/// `test-support`, wie `SqliteProfileStore::connect_plaintext`.
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
mod time_zone;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_action_error;
#[cfg(test)]
mod tests_ai_provider_extension;
#[cfg(test)]
mod tests_backup_store;
#[cfg(test)]
mod tests_concurrent_writes;
/// Spec 0101 — eigene Datei: T10 (Vertrag des
/// Datenbank-`CredentialStore`) und die drei Aufruforte aus §2 Frage 2.
#[cfg(test)]
mod tests_credential_store;
#[cfg(test)]
mod tests_data_changes;
#[cfg(test)]
mod tests_delete_group_cleanup;
#[cfg(test)]
mod tests_delete_server_cleanup;
/// Spec 0101 — eigene Datei: A4, A6–A8 und die Tests T1 (Teil),
/// T4–T6, T19, T20.
#[cfg(test)]
mod tests_encryption;
#[cfg(test)]
mod tests_extension_db;
#[cfg(test)]
mod tests_extension_store;
/// Issue #113: die Umstellung der feldweise verschlüsselten Spalten.
#[cfg(test)]
mod tests_field_content_decryption;
/// Spec 0101, T0 — eigene Datei: erzeugt (einmalig, von Hand) und prüft die
/// eingecheckte Datenbank-Fixture `tests/fixtures/t0-pre-sqlcipher.sqlite3`,
/// Grundlage für T4–T6 (Commit 4).
#[cfg(test)]
mod tests_fixture_t0;
#[cfg(test)]
mod tests_get_server_snapshot;
#[cfg(test)]
mod tests_provider_activity;
/// Spec 0096, A3/A4 — eigene Datei statt in `tests`: der Nachweis liest die
/// Datenbankdateien roh, an SQLite vorbei, und teilt mit der
/// `SqliteProfileStore`-Testsuite dort weder Helfer noch Aufbaumuster.
#[cfg(test)]
mod tests_raw_file;
/// Issue #15: jede Release-Fixture, Migration für Migration aktualisiert.
#[cfg(test)]
mod tests_release_chain;
#[cfg(test)]
mod tests_remove_activity_record;
#[cfg(test)]
mod tests_rule_server_scope;
#[cfg(test)]
mod tests_runtime_bridge_guard;
#[cfg(test)]
mod tests_server_columns;

pub use ai_provider_store::{
    AiProviderConfig, AiProviderConfigUpdate, AiProviderStoreError, SqliteAiProviderStore,
};
pub use backup_store::{
    is_content_secret_ref, AiProviderRow, ArchiveCounts, ArchiveOutcome, BackupStoreError,
    CopyMarked, CopyMarkerScope, DatabaseSnapshot, GroupRow, ImportPlan, NoteRevisionRow, RuleRow,
    SecretRow, SecuritySettingRow, ServerRow, SqliteBackupStore, TagRow, BACKUP_KEY_REF,
};
pub use chat_session_store::{
    ChatFileBackup, ChatSessionRemovalObserver, ChatSessionStoreError, ChatSessionSummary,
    SqliteChatSessionStore,
};
pub use credential_store::SqliteCredentialStore;
pub use encryption::{
    convert_plaintext_database, detect_database_file_state, intermediate_path, ConversionFailure,
    DatabaseFileState, SQLITE_PLAINTEXT_HEADER,
};
pub use error::{ConnectFailureKind, PersistenceError, PersistenceResult};
pub use error_kind::{
    classify, DbFailure, StoreErrorKind, FILTER_RULE_PATTERN_INVALID, FILTER_RULE_SERVER_NOT_FOUND,
    STORE_ERROR_CODES,
};
pub use extension_db::{
    validate_prefix, ExtensionDb, ExtensionMigration, ExtensionMigrationError,
    ExtensionRegistration,
};
pub use extension_store::{
    ExtensionStore, ExtensionStoreError, NamespacedStore, MAX_KEYS_PER_NAMESPACE, MAX_KEY_BYTES,
    MAX_VALUE_BYTES,
};
pub use field_content_decryption::{
    ColumnCounts, FieldContentDecryption, FieldContentDecryptionReport,
};
pub use instance_lock::{DataDirLock, DataDirLockError, DATA_DIR_LOCK_FILE_NAME};
pub use paths::{
    android_cache_dir, android_cache_dir_for, android_files_dir, android_files_dir_for,
    android_user_id_from_uid, data_dir_flag_from, data_dir_override, data_dir_override_from,
    default_db_path, init_data_dir, pointer_file_path, pointer_file_target, resolve_with,
    resolved_data_dir, select_override, set_android_app_id, AndroidAppIdError, DataDirError,
    DataDirSource, HomeUnknown, PointerOs, ResolvedDataDir, ANDROID_APP_ID, DATA_DIR_FLAG,
    DATA_DIR_OVERRIDE_ENV, POINTER_FILE_EXTENSION,
};
pub use policy_store::{PolicyStoreError, SqlitePolicyStore, StoredRule};
pub use prompt_history_store::{PromptHistoryStoreError, SqlitePromptHistoryStore};
pub use security_store::{
    HostKeyRecord, SecurityMigrationState, SqliteSecurityStore, FILE_TYPE_PROGRAMS_KEY,
    MCP_ALLOWED_SERVERS_KEY,
};
pub use store::SqliteProfileStore;
pub use time_zone::{device_time_zone_source, TimeZoneSource};
