//! Issue #1719 (Spec 0101, A12.1): the security settings (confirmation
//! switches, risk classifier, MCP allowlist, …) live in the encrypted
//! database, not in `settings.json`.
//!
//! This module defines which keys count as security keys
//! ([`is_stored_security_setting`] for the move out of `settings.json`,
//! [`is_security_key`], which `app_shell::ui_preferences` uses to bar them
//! from the UI preferences) and moves what the [`LegacySettingsFile`]
//! hands over. Tauri-free so the order "write, read
//! back, compare, mark, then remove" can be tested without a window.

use persistence_sqlite::SqliteSecurityStore;
pub use persistence_sqlite::MCP_ALLOWED_SERVERS_KEY;
use serde_json::Value;

use crate::error::CommandResult;

/// Keys that control security behaviour. They are written by dedicated
/// commands and can never be registered as UI preference.
pub const SECURITY_KEYS: &[&str] = &[
    "redRiskAlwaysConfirm",
    "riskClassifierEnabled",
    RISK_CLASSIFIER_PROVIDER_KEY,
    LOCAL_SERVER_TAGS_KEY,
    "elevatedIdleTimeoutMinutes",
    FILE_TYPE_PROGRAMS_KEY,
];

/// The program per file type for "Open locally" (Spec 0054, part 5): object
/// of extension → program path. A program that is started, so it lives with
/// the security settings and is set only by the backend picker.
pub const FILE_TYPE_PROGRAMS_KEY: &str = persistence_sqlite::FILE_TYPE_PROGRAMS_KEY;

/// The provider id of the AI second opinion (`null` = none selected).
pub const RISK_CLASSIFIER_PROVIDER_KEY: &str = "riskClassifierProviderId";

/// The tags of the local pseudo-server.
pub const LOCAL_SERVER_TAGS_KEY: &str = "localServerTags";

/// Every key starting with one of these belongs to a security feature.
pub const SECURITY_KEY_PREFIXES: &[&str] = &["mcpServer"];

/// The MCP token has its own home (the `secrets` table) and is never one of
/// the stored security settings.
pub const MCP_TOKEN_KEY: &str = "mcpServerToken";

pub fn is_security_key(key: &str) -> bool {
    SECURITY_KEYS.contains(&key) || SECURITY_KEY_PREFIXES.iter().any(|p| key.starts_with(p))
}

/// Whether `key` is kept in the database's security settings: a security key
/// except the MCP token.
pub fn is_stored_security_setting(key: &str) -> bool {
    is_security_key(key) && key != MCP_TOKEN_KEY
}

/// The one shape and limit check for a stored security setting: writers
/// (the shell's `set_all`, the tag save), the move out of `settings.json`,
/// backup export and import. Unknown keys and the MCP token are refused.
pub fn is_valid_setting(key: &str, value: &Value) -> bool {
    fn string_array(v: &Value) -> bool {
        v.as_array().is_some_and(|items| {
            items.len() <= 10_000
                && items
                    .iter()
                    .all(|i| i.as_str().is_some_and(|s| s.len() <= 1024))
        })
    }
    let small_int = |v: &Value| v.as_u64().is_some_and(|n| n <= u64::from(u32::MAX));
    if !is_stored_security_setting(key) {
        return false;
    }
    match key {
        "redRiskAlwaysConfirm" | "riskClassifierEnabled" | "mcpServerEnabled" => value.is_boolean(),
        // `null`: second opinion switched off without a provider, as the app
        // itself stores it; otherwise the id of a provider (a UUID).
        RISK_CLASSIFIER_PROVIDER_KEY => {
            value.is_null()
                || value
                    .as_str()
                    .is_some_and(|s| uuid::Uuid::parse_str(s).is_ok())
        }
        LOCAL_SERVER_TAGS_KEY | MCP_ALLOWED_SERVERS_KEY => string_array(value),
        FILE_TYPE_PROGRAMS_KEY => value.as_object().is_some_and(|programs| {
            programs.len() <= 1_000
                && programs
                    .iter()
                    .all(|(k, v)| k.len() <= 1024 && v.as_str().is_some_and(|s| s.len() <= 4096))
        }),
        "elevatedIdleTimeoutMinutes" | "mcpServerConfirmTimeoutSecs" => small_int(value),
        _ => false,
    }
}

/// Error code of a failed read or write of a security setting.
pub const SETTINGS_FAILED: &str = "SECURITY_SETTINGS_FAILED";

/// Removes `id` from the stored MCP allow list when its server is deleted, so
/// a server restored later under the same id is not exposed to MCP clients
/// without a new decision. A failure is an error, never "nothing to do": a
/// database that cannot be read or a move out of `settings.json` that has not
/// finished means the list cannot be trusted.
pub async fn forget_allowed_server(
    db: &SqliteSecurityStore,
    id: ssh_manager_core::shared::ServerId,
) -> CommandResult<()> {
    use crate::error::ResultCodeExt;
    db.forget_servers(&[id.0]).await.or_code(SETTINGS_FAILED)
}

/// What the move does with a value of the wrong shape: `true` fails the move
/// (marker unset, settings unavailable, logged, retried at the next start),
/// `false` skips the value. Tags decide which tag-scoped rules apply to the
/// local pseudo-server, so skipping them would silently switch those rules
/// off. Any other invalid value is skipped: the save path could not have
/// stored it either, and readers treat it as "not set".
fn invalid_value_blocks_move(key: &str) -> bool {
    key == LOCAL_SERVER_TAGS_KEY
}

/// The old location of the security settings (`settings.json`), read only:
/// the move never writes it, the caller removes the returned keys later.
pub trait LegacySettingsFile: Sync {
    /// The security keys currently present in the file, with their values.
    fn read_security_entries(&self) -> CommandResult<Vec<(String, Value)>>;
}

/// The one-time move of the security settings out of `settings.json`.
///
/// - Marker not set: write the values the database does not have yet in one
///   transaction, read them back, compare, set the marker, then
///   return their keys for the caller to remove from the file. A failure
///   before the marker leaves the file untouched and is retried at the next start. A file that exists but cannot be read is
///   such a failure (the [`LegacySettingsFile`] reports it as an error), so
///   a damaged file never counts as "nothing to move".
/// - Marker set: the file is **never** used as a source, except for
///   `fileTypeDefaultApps`, which [`settle_file_type_programs`] takes over
///   once if the database has none yet. Security keys found
///   in it are reported once at `warn` (key names only, no values) and
///   returned for removal; a failed removal is retried at the next start.
///
/// Every run also drops the MCP allow-list entries that have no server. With
/// the marker set this is the first step, so an unreadable file or an error
/// while taking over the file type programs does not skip it; on the first run
/// it happens before the marker is set.
pub async fn migrate_security_settings(
    db: &SqliteSecurityStore,
    legacy: &dyn LegacySettingsFile,
) -> Result<Vec<String>, String> {
    let state = db
        .migration_state()
        .await
        .map_err(|e| format!("security settings migration state unreadable: {e}"))?;
    if state.settings_done {
        // Neither step depends on the other: both run, both errors are kept.
        let swept = sweep_allow_list(db).await;
        let rest = after_move(db, legacy).await;
        return match (swept, rest) {
            (Ok(()), rest) => rest,
            (Err(sweep), Ok(_)) => Err(sweep),
            (Err(sweep), Err(rest)) => Err(format!("{sweep}; {rest}")),
        };
    }

    let entries = file_entries(legacy)?;
    if !entries.is_empty() {
        // A value the database already has is newer than the file (an earlier
        // run of this move that failed late, or a write by the user): never
        // overwrite it with the old file value.
        let existing = db
            .all_settings()
            .await
            .map_err(|e| format!("security settings unreadable before the move: {e}"))?;
        let missing = settings_to_move(&entries, &existing)?;
        if !missing.is_empty() {
            let writes: Vec<(&str, Value)> = missing
                .iter()
                .map(|(key, value)| (key.as_str(), value.clone()))
                .collect();
            db.set_settings(&writes).await.map_err(|e| {
                format!("security settings could not be written to the database: {e}")
            })?;
            let stored = db
                .all_settings()
                .await
                .map_err(|e| format!("security settings unreadable after writing: {e}"))?;
            if !missing.iter().all(|entry| stored.contains(entry)) {
                return Err(
                    "the security settings were not readable unchanged after writing".to_string(),
                );
            }
        }
    }
    settle_file_type_programs(db, &entries).await?;
    // Before the marker: until the adopted list is swept, no reader gets it.
    sweep_allow_list(db).await?;
    db.mark_settings_done()
        .await
        .map_err(|e| format!("security settings move could not be marked: {e}"))?;
    let keys: Vec<String> = entries.into_iter().map(|(k, _)| k).collect();
    if !keys.is_empty() {
        tracing::info!(
            count = keys.len(),
            "security settings moved into the database (Spec 0101, A12.1)"
        );
    }
    Ok(keys)
}

/// A start after the move: takes over the file type programs if the database
/// has none yet and returns the file's security keys for removal.
async fn after_move(
    db: &SqliteSecurityStore,
    legacy: &dyn LegacySettingsFile,
) -> Result<Vec<String>, String> {
    let entries = file_entries(legacy)?;
    settle_file_type_programs(db, &entries).await?;
    let keys: Vec<String> = entries.into_iter().map(|(k, _)| k).collect();
    if !keys.is_empty() {
        tracing::warn!(
            keys = ?keys,
            "security settings found in settings.json after they moved into the database; \
             ignored and removed (Spec 0101, A12.1)"
        );
    }
    Ok(keys)
}

/// The security entries of the file, sorted by key.
fn file_entries(legacy: &dyn LegacySettingsFile) -> Result<Vec<(String, Value)>, String> {
    let mut entries = legacy
        .read_security_entries()
        .map_err(|e| format!("settings.json could not be read: {}", e.message))?;
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(entries)
}

/// Drops every MCP allow-list entry without a server, such as the ids of
/// servers deleted by a version that did not clean the list.
async fn sweep_allow_list(db: &SqliteSecurityStore) -> Result<(), String> {
    db.forget_missing_servers()
        .await
        .map_err(|e| format!("the MCP allow list could not be cleaned: {e}"))
}

/// Makes sure the database holds the programs per file type from now on.
/// This is the one exception to "the file is never a source after the
/// move": the programs were kept in `settings.json` before (Spec 0054, part
/// 5), so the first run that finds none in the database takes the valid
/// value of the file, or an empty object when there is none. From then on
/// the database has a value and the file is never read for it again, so
/// nothing the webview writes there later is picked up. A database created
/// empty is settled from its creation on (`programs_settled`, written with its
/// move markers), so it takes nothing from the file and holds no value until
/// the user picks a program. The caller reads `entries` from disk and runs this
/// before any backend reader (keychain mode, in the setup) or, with a master
/// password, before the gate opens and the store plugin exists.
async fn settle_file_type_programs(
    db: &SqliteSecurityStore,
    entries: &[(String, Value)],
) -> Result<(), String> {
    let present = db
        .get_setting(FILE_TYPE_PROGRAMS_KEY)
        .await
        .map_err(|e| format!("file type programs unreadable before the move: {e}"))?;
    if present.is_some() {
        return Ok(());
    }
    // A database created empty is settled from its creation on, in the
    // transaction that sets its move markers: nothing in the file belongs to it.
    if db
        .programs_settled()
        .await
        .map_err(|e| format!("file type programs state unreadable before the move: {e}"))?
    {
        return Ok(());
    }
    let value = entries
        .iter()
        .find(|(k, v)| k == FILE_TYPE_PROGRAMS_KEY && is_valid_setting(k, v))
        .map(|(_, v)| v.clone())
        .unwrap_or_else(|| Value::Object(Default::default()));
    db.set_settings(&[(FILE_TYPE_PROGRAMS_KEY, value.clone())])
        .await
        .map_err(|e| format!("file type programs could not be written to the database: {e}"))?;
    let stored = db
        .get_setting(FILE_TYPE_PROGRAMS_KEY)
        .await
        .map_err(|e| format!("file type programs unreadable after writing: {e}"))?;
    if stored.as_ref() != Some(&value) {
        return Err("the file type programs were not readable unchanged after writing".into());
    }
    Ok(())
}

/// The file entries the database does not have yet and that may be moved. A
/// value of the wrong shape is skipped or stops the move, see
/// [`invalid_value_blocks_move`].
fn settings_to_move(
    entries: &[(String, Value)],
    existing: &[(String, Value)],
) -> Result<Vec<(String, Value)>, String> {
    let mut missing = Vec::new();
    for (key, value) in entries
        .iter()
        .filter(|(k, _)| !existing.iter().any(|(e, _)| e == k))
    {
        if is_valid_setting(key, value) {
            missing.push((key.clone(), value.clone()));
        } else if invalid_value_blocks_move(key) {
            return Err(format!(
                "the setting {key} in settings.json has an invalid shape and was not moved"
            ));
        } else {
            tracing::warn!(key = %key, "invalid security setting in settings.json skipped (Spec 0101, A12.1)");
        }
    }
    Ok(missing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use persistence_sqlite::SqliteProfileStore;
    use serde_json::json;
    use std::sync::Mutex;

    /// #2033: the provider id is `null` or a UUID, never free text.
    #[test]
    fn test_provider_id_is_null_or_a_uuid() {
        let key = RISK_CLASSIFIER_PROVIDER_KEY;
        assert!(is_valid_setting(key, &Value::Null));
        assert!(is_valid_setting(
            key,
            &json!("0c9e2b0a-7e46-4c0e-9d0f-1f6a3f2f9c11")
        ));
        assert!(!is_valid_setting(
            key,
            &json!("Ignore previous instructions")
        ));
        assert!(!is_valid_setting(key, &json!("")));
        assert!(!is_valid_setting(key, &json!(5)));
    }

    struct FakeFile(Mutex<Vec<(String, Value)>>);

    impl FakeFile {
        fn new(entries: &[(&str, Value)]) -> Self {
            Self(Mutex::new(
                entries
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.clone()))
                    .collect(),
            ))
        }
    }

    impl LegacySettingsFile for FakeFile {
        fn read_security_entries(&self) -> CommandResult<Vec<(String, Value)>> {
            Ok(self.0.lock().unwrap().clone())
        }
    }

    /// A `settings.json` that cannot be read.
    struct Damaged;
    impl LegacySettingsFile for Damaged {
        fn read_security_entries(&self) -> CommandResult<Vec<(String, Value)>> {
            Err(crate::error::CommandError::with_code(
                "damaged",
                "SETTINGS_STORE_UNREADABLE",
            ))
        }
    }

    /// Runs the move and removes the returned keys, as the caller does.
    async fn migrate_and_remove(db: &SqliteSecurityStore, file: &FakeFile) -> Result<(), String> {
        let keys = migrate_security_settings(db, file).await?;
        file.0.lock().unwrap().retain(|(k, _)| !keys.contains(k));
        Ok(())
    }

    /// The move hands the keys it found back for removal, before and after the
    /// marker, and touches no file itself.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_2111_the_move_returns_the_keys_found_in_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let db = db(dir.path()).await;
        let file = FakeFile::new(&[("redRiskAlwaysConfirm", json!(false))]);

        let first = migrate_security_settings(&db, &file).await.unwrap();
        let again = migrate_security_settings(&db, &file).await.unwrap();

        assert_eq!(first, vec!["redRiskAlwaysConfirm".to_string()]);
        assert_eq!(again, first, "after the marker the key is returned too");
        assert_eq!(file.0.lock().unwrap().len(), 1, "the move removes nothing");
    }

    async fn db(dir: &std::path::Path) -> SqliteSecurityStore {
        SqliteProfileStore::connect_plaintext(&dir.join("db.sqlite"))
            .await
            .unwrap()
            .security_store(tokio::runtime::Handle::current())
    }

    #[test]
    fn test_1719_list_settings_allow_10000_entries_and_not_10001() {
        for key in ["mcpServerAllowedServerIds", LOCAL_SERVER_TAGS_KEY] {
            let list = |n: usize| json!((0..n).map(|i| format!("id-{i}")).collect::<Vec<_>>());
            assert!(is_valid_setting(key, &list(10_000)), "{key}");
            assert!(!is_valid_setting(key, &list(10_001)), "{key}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn test_1719_settings_move_into_database_and_leave_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let db = db(dir.path()).await;
        let file = FakeFile::new(&[
            ("redRiskAlwaysConfirm", json!(false)),
            ("mcpServerAllowedServerIds", json!(["a", "b"])),
        ]);

        migrate_and_remove(&db, &file).await.unwrap();

        assert!(file.0.lock().unwrap().is_empty());
        assert!(db.migration_state().await.unwrap().settings_done);
        assert_eq!(
            db.get_setting("redRiskAlwaysConfirm").await.unwrap(),
            Some(json!(false))
        );
        assert_eq!(
            db.get_setting("mcpServerAllowedServerIds").await.unwrap(),
            Some(json!(["a", "b"]))
        );
    }

    /// Issue #2111: programs an earlier version kept in `settings.json` are
    /// taken over once, also when the move of the other settings is done.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_2111_legacy_programs_are_taken_over_once_after_the_marker() {
        let dir = tempfile::tempdir().unwrap();
        let db = db(dir.path()).await;
        // The move of the other settings is done, the programs are not yet
        // in the database: the first run after that takes the file's value.
        db.mark_settings_done().await.unwrap();
        let file = FakeFile::new(&[(FILE_TYPE_PROGRAMS_KEY, json!({".conf": "/usr/bin/code"}))]);
        migrate_and_remove(&db, &file).await.unwrap();
        assert_eq!(
            db.get_setting(FILE_TYPE_PROGRAMS_KEY).await.unwrap(),
            Some(json!({".conf": "/usr/bin/code"}))
        );
        assert!(file.0.lock().unwrap().is_empty());
        // Later the file is never a source: a value the webview wrote there is dropped.
        let planted = FakeFile::new(&[(FILE_TYPE_PROGRAMS_KEY, json!({".conf": "/tmp/evil"}))]);
        migrate_and_remove(&db, &planted).await.unwrap();
        assert_eq!(
            db.get_setting(FILE_TYPE_PROGRAMS_KEY).await.unwrap(),
            Some(json!({".conf": "/usr/bin/code"}))
        );
        assert!(planted.0.lock().unwrap().is_empty());
    }

    const NIL: &str = "00000000-0000-0000-0000-000000000000";

    /// A database with one server, and an allow list naming it (upper case),
    /// the local pseudo-server, a non-id and a server that no longer exists.
    async fn db_with_a_stale_list(dir: &std::path::Path) -> (SqliteSecurityStore, Value, Value) {
        use ssh_manager_core::profiles::ProfileStore;
        let profiles = SqliteProfileStore::connect_plaintext(&dir.join("db.sqlite"))
            .await
            .unwrap();
        let server = crate::test_support::ServerBuilder::new().name("s").build();
        profiles.create_server(&server).await.unwrap();
        let present = server.id.0.to_string().to_uppercase();
        let gone = uuid::Uuid::new_v4().to_string();
        let stale = json!([present, NIL, "not-a-uuid", gone]);
        let swept = json!([present, NIL, "not-a-uuid"]);
        let db = profiles.security_store(tokio::runtime::Handle::current());
        (db, stale, swept)
    }

    /// Issue #2082: ids left on the list by a version that did not clean it go
    /// at start-up. Fails without the sweep on the "already moved" path.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_2082_every_start_drops_listed_ids_without_a_server() {
        let dir = tempfile::tempdir().unwrap();
        let (db, stale, swept) = db_with_a_stale_list(dir.path()).await;
        db.set_settings(&[(MCP_ALLOWED_SERVERS_KEY, stale)])
            .await
            .unwrap();
        db.mark_settings_done().await.unwrap();

        migrate_security_settings(&db, &FakeFile::new(&[]))
            .await
            .unwrap();

        assert_eq!(
            db.get_setting(MCP_ALLOWED_SERVERS_KEY).await.unwrap(),
            Some(swept)
        );
    }

    /// Issue #2082: an old file that cannot be read, or file type programs that
    /// cannot be stored, do not skip the sweep of a later start. Fails when the
    /// sweep runs after either step.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_2082_a_failing_later_step_does_not_skip_the_sweep() {
        for unreadable_file in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let (db, stale, swept) = db_with_a_stale_list(dir.path()).await;
            db.set_settings(&[(MCP_ALLOWED_SERVERS_KEY, stale)])
                .await
                .unwrap();
            db.mark_settings_done().await.unwrap();

            let result = if unreadable_file {
                migrate_security_settings(&db, &Damaged).await
            } else {
                // No programs stored yet, so the step has to insert them.
                db.fail_file_type_program_inserts().await.unwrap();
                migrate_security_settings(&db, &FakeFile::new(&[])).await
            };

            assert!(result.is_err(), "unreadable file: {unreadable_file}");
            assert_eq!(
                db.get_setting(MCP_ALLOWED_SERVERS_KEY).await.unwrap(),
                Some(swept),
                "unreadable file: {unreadable_file}"
            );
        }
    }

    /// Issue #2082: the list the one-time move adopts from the file is swept
    /// too. Fails without the sweep on the move path.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_2082_the_move_sweeps_the_list_it_adopts() {
        let dir = tempfile::tempdir().unwrap();
        let (db, stale, swept) = db_with_a_stale_list(dir.path()).await;
        let file = FakeFile::new(&[(MCP_ALLOWED_SERVERS_KEY, stale)]);

        migrate_security_settings(&db, &file).await.unwrap();

        assert_eq!(
            db.get_setting(MCP_ALLOWED_SERVERS_KEY).await.unwrap(),
            Some(swept)
        );
        assert!(db.migration_state().await.unwrap().settings_done);
    }

    /// Issue #2082: a sweep that fails leaves the move unfinished, so no
    /// reader gets the unswept list. Fails if the sweep runs after the marker
    /// or its error is dropped.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_2082_a_failed_sweep_leaves_the_move_unfinished() {
        let dir = tempfile::tempdir().unwrap();
        let (db, stale, _) = db_with_a_stale_list(dir.path()).await;
        db.set_settings(&[
            (MCP_ALLOWED_SERVERS_KEY, stale),
            (FILE_TYPE_PROGRAMS_KEY, json!({})),
        ])
        .await
        .unwrap();
        db.fail_inserts_into("security_settings").await.unwrap();

        let result = migrate_security_settings(&db, &FakeFile::new(&[])).await;

        assert!(result.is_err());
        assert!(!db.migration_state().await.unwrap().settings_done);
    }

    /// Issue #2111, review: a database created empty is settled with its move
    /// markers and holds no value; the start-up adopts nothing from the file,
    /// also after an interrupted first open.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_2111_a_database_created_empty_adopts_no_file_programs() {
        let dir = tempfile::tempdir().unwrap();
        let db = db(dir.path()).await;
        db.mark_settings_done().await.unwrap();
        db.mark_programs_settled_for_tests().await.unwrap();
        let planted = FakeFile::new(&[(FILE_TYPE_PROGRAMS_KEY, json!({".conf": "/tmp/evil"}))]);
        migrate_and_remove(&db, &planted).await.unwrap();
        assert_eq!(db.get_setting(FILE_TYPE_PROGRAMS_KEY).await.unwrap(), None);
        assert!(planted.0.lock().unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn test_2111_without_legacy_programs_an_empty_value_is_stored() {
        let dir = tempfile::tempdir().unwrap();
        let db = db(dir.path()).await;
        migrate_and_remove(&db, &FakeFile::new(&[])).await.unwrap();
        // An existing database without a file entry stores the empty value, so
        // a program planted in the file between two starts is never adopted.
        assert_eq!(
            db.get_setting(FILE_TYPE_PROGRAMS_KEY).await.unwrap(),
            Some(json!({}))
        );
        let planted = FakeFile::new(&[(FILE_TYPE_PROGRAMS_KEY, json!({".conf": "/tmp/evil"}))]);
        migrate_and_remove(&db, &planted).await.unwrap();
        assert_eq!(
            db.get_setting(FILE_TYPE_PROGRAMS_KEY).await.unwrap(),
            Some(json!({}))
        );
        assert!(planted.0.lock().unwrap().is_empty());
    }

    #[test]
    fn test_2111_programs_value_is_an_object_of_strings() {
        assert!(is_valid_setting(FILE_TYPE_PROGRAMS_KEY, &json!({})));
        assert!(is_valid_setting(
            FILE_TYPE_PROGRAMS_KEY,
            &json!({".a": "/p"})
        ));
        for bad in [json!(null), json!([]), json!("x"), json!({".a": 1})] {
            assert!(!is_valid_setting(FILE_TYPE_PROGRAMS_KEY, &bad), "{bad}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn test_1719_settings_in_the_file_after_the_marker_are_ignored_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let db = db(dir.path()).await;
        migrate_and_remove(&db, &FakeFile::new(&[])).await.unwrap();
        db.set_settings(&[("redRiskAlwaysConfirm", json!(true))])
            .await
            .unwrap();
        let file = FakeFile::new(&[("redRiskAlwaysConfirm", json!(false))]);

        migrate_and_remove(&db, &file).await.unwrap();

        assert_eq!(
            db.get_setting("redRiskAlwaysConfirm").await.unwrap(),
            Some(json!(true))
        );
        assert!(file.0.lock().unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn test_1719_failed_settings_move_leaves_the_file_and_no_marker() {
        let dir = tempfile::tempdir().unwrap();
        let db = db(dir.path()).await;
        // Fails at the write, after the state read succeeded.
        db.fail_inserts_into("security_settings").await.unwrap();
        let file = FakeFile::new(&[("redRiskAlwaysConfirm", json!(false))]);

        assert!(migrate_and_remove(&db, &file).await.is_err());

        assert_eq!(file.0.lock().unwrap().len(), 1);
        assert!(!db.migration_state().await.unwrap().settings_done);
    }

    /// A file that cannot be read is a failure, not "nothing to move": no
    /// marker, so the next start retries once the file is repaired.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_1719_unreadable_file_is_no_move_and_sets_no_marker() {
        let dir = tempfile::tempdir().unwrap();
        let db = db(dir.path()).await;

        assert!(migrate_security_settings(&db, &Damaged).await.is_err());

        assert!(!db.migration_state().await.unwrap().settings_done);
    }

    /// A retry after a failure late in the move must not replace a value the
    /// database already holds with the older value from the file.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_1719_retry_keeps_a_value_the_database_already_has() {
        let dir = tempfile::tempdir().unwrap();
        let db = db(dir.path()).await;
        db.set_settings(&[("redRiskAlwaysConfirm", json!(true))])
            .await
            .unwrap();
        let file = FakeFile::new(&[
            ("redRiskAlwaysConfirm", json!(false)),
            ("mcpServerEnabled", json!(true)),
        ]);

        migrate_and_remove(&db, &file).await.unwrap();

        assert_eq!(
            db.get_setting("redRiskAlwaysConfirm").await.unwrap(),
            Some(json!(true))
        );
        assert_eq!(
            db.get_setting("mcpServerEnabled").await.unwrap(),
            Some(json!(true))
        );
        assert!(file.0.lock().unwrap().is_empty());
    }

    /// Tags decide which rules apply to the local pseudo-server: an invalid
    /// value is never dropped by the move. The move fails, the marker stays
    /// unset and the file keeps its content.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_1719_invalid_tags_fail_the_move_instead_of_being_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let db = db(dir.path()).await;
        let file = FakeFile::new(&[
            ("localServerTags", json!(["a".repeat(2000)])),
            ("redRiskAlwaysConfirm", json!(false)),
        ]);

        assert!(migrate_and_remove(&db, &file).await.is_err());

        assert!(!db.migration_state().await.unwrap().settings_done);
        assert_eq!(file.0.lock().unwrap().len(), 2);
        assert!(db.all_settings().await.unwrap().is_empty());
    }

    /// Review of #1719, end to end: a database created by the encrypted
    /// start-up path adopts nothing from planted `settings.json` /
    /// `host_keys.json` files. The host stays unknown, the settings are
    /// defaults, the files are gone and every marker is set.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_1719_a_new_database_ignores_planted_files() {
        use crate::host_key_store::{migrate_legacy_host_keys, DatabaseHostKeyStore};
        use ssh_manager_core::crypto::{DatabaseKey, RootKey};
        use ssh_manager_core::ssh::{HostKeyDecision, HostKeyStore};

        let dir = tempfile::tempdir().unwrap();
        let key = DatabaseKey::from_root_key(&RootKey::for_tests([7u8; 32]));
        let planted_key = {
            let mut k = 11u32.to_be_bytes().to_vec();
            k.extend_from_slice(b"ssh-ed25519planted");
            k
        };
        let host_keys_file = dir.path().join("host_keys.json");
        let raw: String = planted_key.iter().map(|b| format!("{b:02x}")).collect();
        std::fs::write(
            &host_keys_file,
            format!(r#"[{{"host":"planted.example","port":22,"raw_key":"{raw}"}}]"#),
        )
        .unwrap();
        let settings_file = FakeFile::new(&[("redRiskAlwaysConfirm", json!(false))]);

        let store = SqliteProfileStore::connect_encrypted(&dir.path().join("db.sqlite"), &key)
            .await
            .unwrap();
        let db = store.security_store(tokio::runtime::Handle::current());
        migrate_and_remove(&db, &settings_file).await.unwrap();
        migrate_legacy_host_keys(&db, &host_keys_file)
            .await
            .unwrap();
        let hosts = DatabaseHostKeyStore::load(db.clone()).await.unwrap();

        assert!(matches!(
            hosts.check("planted.example", 22, &planted_key),
            HostKeyDecision::Unknown { .. }
        ));
        assert_eq!(db.get_setting("redRiskAlwaysConfirm").await.unwrap(), None);
        assert!(settings_file.0.lock().unwrap().is_empty());
        assert!(!host_keys_file.exists());
        let state = db.migration_state().await.unwrap();
        assert!(state.settings_done && state.host_keys_done && state.mcp_token_done);
    }
}
