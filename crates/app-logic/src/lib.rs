//! `app-logic` (Spec 0084): die Tauri-freie Anwendungslogik von Smart SSH —
//! Chat-Turn-Orchestrierung, Kompaktierung, Bestätigung, Verbindungstest,
//! Server-/Gruppen-/Credential-Verwaltung, DTOs, gemeinsamer App-Zustand.
//! Diese Crate kennt `tauri`/`tauri-plugin-*`/`wry`/`tao`/`rfd` nicht — weder
//! direkt noch transitiv über ein eigenes Feature (A3, geprüft per CI-Schritt
//! in `.github/workflows/community.yml`).
//!
//! `app-shell` hängt von dieser Crate ab, nie umgekehrt. Was hier bleibt und
//! was in `app-shell` bleibt, entscheidet ausschließlich, ob ein Modul Tauri
//! selbst braucht (`tauri::`/`tauri_plugin_*::`/`AppHandle`/`rfd::`/
//! `#[tauri::command]`) — s. `docs/architecture.md`.
//!
//! Der erhöhte SFTP-Kanal (Spec 0067 A) ist die eine bewusste Ausnahme in
//! die andere Richtung: Obwohl er keine Tauri-Abhängigkeit hat, bleibt er in
//! `app-shell` (`elevated_sftp`) — diese Crate (`app-logic`) enthält keinen
//! Typ, keine Funktion und kein Feld, über das er erreichbar ist (A1).

#[cfg(all(test, feature = "ts-export"))]
mod ts_export;

pub mod activities;
pub mod activity;
pub mod ai_provider_decorator;
pub mod ai_provider_factory;
pub mod ai_provider_kind;
pub mod ai_provider_management;
pub mod ai_usage;
pub mod auth_prompt_events;
pub mod auth_prompter;
pub mod auto_reconnect;
pub mod background_keepalive;
pub mod backup;
pub(crate) mod capability_probes;
pub mod chat_content_extension;
pub mod chat_file_backups;
pub mod chat_resync;
pub(crate) mod check_deadline;
pub mod compaction;
pub mod confirmation;
pub mod confirmation_explain;
pub mod confirmation_settled;
pub mod connect;
pub mod connect_attempts;
pub mod credential_slots;
pub mod data_dir_error_messages;
/// Issue #16: die wirksamen Datenpfade für die Anzeige in den Einstellungen.
pub mod data_paths;
/// Spec 0101, A3/A5: Die Entscheidungstabelle für den Datenbankstart und
/// „Neu anfangen" — Tauri-frei und vollständig testbar; `app-shell` liefert
/// nur die nativen Dialoge.
pub mod database_startup;
pub mod diagnostics;
pub mod document_export;
pub mod dto;
pub mod elevation_events;
pub mod ephemeral_credentials;
pub mod error;
pub mod event_names;
pub mod events;
/// Extension API: the documented, supported surface for extension crates.
pub mod ext;
pub mod field_content_decryption;
pub mod file_browser;
pub mod filter_rules;
pub mod folder_upload;
pub mod groups;
pub mod host_key_store;
pub mod identity_file;
pub mod ids;
pub mod key_files;
pub mod local_open;
/// Issue #89: which local paths the file browser may read (upload,
/// overwrite preview, edit-session polling).
pub mod local_path_grants;
pub mod logging;
/// Spec 0101, A13–A17 (E9): die Verpackungsdatei des Master-Passworts und
/// die Vorgänge auf ihr — einrichten, entsperren, ändern, zurück auf den
/// Schlüsselbund.
pub mod master_password;
/// Issue #35: Tauri-freier Kern der lesenden MCP-Tools (Allow-Liste,
/// Redaction → Fencing der Notizen).
pub mod mcp_lookup;
pub mod mcp_sessions;
/// Spec 0101, A12: das MCP-Server-Token im Secret-Speicher.
pub mod mcp_token;
pub(crate) mod note_entries;
pub mod orchestration;
/// Issue #653: owner/group names for the file browser's Owner column.
pub mod owner_names;
pub mod pending_request_notifier;
/// Spec 0084, A5: `NoRulesPolicyStore` ist ein Testdouble, das sowohl
/// innerhalb dieser Crate (`session.rs`, `orchestration::test_support`) als
/// auch von `app-shell`s Tests (`commands::chat`) gebraucht wird — deshalb
/// hinter demselben Feature wie `test_support`, nicht reinem
/// `#[cfg(test)]`.
#[cfg(any(test, feature = "test-support"))]
pub mod policy;
pub mod provider_confirmation;
pub mod provider_events;
pub mod quick_rules_batch;
mod redact_for_server;
pub mod rule_suggestions;
pub mod second_opinion;
/// Spec 0101, A10/A11: der einmalige Umzug der Secrets aus dem
/// Schlüsselbund in die verschlüsselte Datenbank.
pub mod secret_migration;
/// Issue #1719: security settings in the encrypted database.
pub mod security_settings;
pub mod server_credentials;
pub mod server_guards;
pub mod server_paths;
/// Issue #18: Session-Redactor eines Servers und redigierte, gefencte
/// Notizen für das MCP-Tool `get_server_notes`.
pub mod server_redaction;
pub mod servers;
pub mod session;
pub mod session_extension;
pub(crate) mod sftp_open;
pub mod sftp_ops;
pub(crate) mod side_call;
pub mod single_instance;
pub mod ssh_config_import;
/// Spec 0102: Startverzeichnis für Terminal und Dateibrowser.
pub mod start_directory;
/// Spec 0101, A3/A5: Texte der Startdialoge mit Wahl (D1–D5 und die
/// zweiten Bestätigungen).
pub mod startup_choice_dialogs;
pub mod startup_error_messages;
pub mod startup_texts;
pub mod state;
pub mod status;
/// Issue #90: Sitzungs-System-Prompt auf Deutsch und Englisch, gewählt
/// nach der UI-Sprache.
pub mod system_prompt;
/// Issue #879: owner for background tasks (scopes, cancel, shutdown).
pub mod tasks;
pub mod terminal;
pub mod test_connection;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod version;
